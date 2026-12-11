// console — 终端渲染器 / 鼠标 / 选区 / 指针(独立服务)。
//
// 职责(唯一所有者):
//   * 用户态 console 渲染器(UCR):framebuffer 接管、字形合成、光标;
//   * usbmouse 绝对定位设备:鼠标指针、选区、鼠标上报;
//   * 剪贴板交互:选区复制/剪切、Ctrl+Shift+V 粘贴;
//   * 键盘选区(Shift+方向/Home/End/Ctrl+Shift+A)由 tty 经 consctl 转发。
//
// 数据面(与 tty 的唯一接口,布局见 libconsole):
//   consout : tty → console   pty 输出字节(console 负责 GPU 渲染 + 串口镜像)
//   consin  : console → tty   鼠标上报 / 粘贴 / DSR-DA 回复
//   consctl : tty → console   控制记录(滚动/复制/剪切/粘贴/选区键)
//
// 鼠标默认开启;`/State/mouse.disabled` 存在即关闭(用户可选)。
// 关闭时仍排空 usbmouse 环(丢弃),保证重新开启后拿到的都是新报表。
use std::io::Write as _;

use libconsole::{self as ring, Ring};

const CONS_OUT: &[u8] = b"consout\0";
const CONS_IN: &[u8] = b"consin\0";
const CONS_CTL: &[u8] = b"consctl\0";
const MOUSE_SHM: &[u8] = b"usbmouse\0";
const MOUSE_OFF: &[u8] = b"/State/mouse.disabled\0";

const OUT_CAP: usize = 32768;
const IN_CAP: usize = 32768;
const CTL_CAP: usize = 4096;

fn nsleep(ms: u64) {
    let req = libc::timespec { tv_sec: 0, tv_nsec: (ms * 1_000_000) as i64 };
    let _ = unsafe { libc::nanosleep(&req, core::ptr::null_mut()) };
}

fn devmgr_attach(shm: u64) -> i64 {
    unsafe { libsystem::api::devmgr_attach(shm) }
}
fn devmgr_lookup(name: &[u8]) -> i64 {
    unsafe { libsystem::api::devmgr_lookup(name.as_ptr() as *const libc::c_char) }
}

fn path_exists(path: &[u8]) -> bool {
    unsafe {
        let fd = libc::open(path.as_ptr() as *const libc::c_char, libc::O_RDONLY);
        if fd >= 0 {
            libc::close(fd);
            true
        } else {
            false
        }
    }
}

// ===== usbmouse 环(8 字节定长记录;布局与内核 hidmouse 一致) =====

/// 引导目标(0=GUI/1=TTY/2=VGA),来自 `SYS_FB_INFO` flags bit1..2。
fn console_boot_target() -> u32 {
    let mut info = [0u8; 48];
    if unsafe { libsystem::api::fb_info(info.as_mut_ptr(), 48) } != 0 {
        return 0;
    }
    (u32::from_le_bytes([info[36], info[37], info[38], info[39]]) >> 1) & 3
}

struct MouseRing {
    ptr: *mut u8,
    cap: u32,
}

impl MouseRing {
    fn attach() -> Option<MouseRing> {
        let shm = devmgr_lookup(MOUSE_SHM);
        if shm <= 0 {
            return None;
        }
        let va = devmgr_attach(shm as u64);
        if va <= 0 {
            return None;
        }
        let ptr = va as *mut u8;
        let cap = unsafe { core::ptr::read_volatile((ptr as *const u32).add(2)) };
        if cap < 16 || cap > (1 << 20) || !cap.is_power_of_two() {
            return None;
        }
        Some(MouseRing { ptr, cap })
    }

    fn next(&mut self) -> Option<(u16, u16, u8, i8)> {
        unsafe {
            let head = core::ptr::read_volatile(self.ptr as *const u32);
            let tail = core::ptr::read_volatile((self.ptr as *const u32).add(1));
            if head == tail {
                return None;
            }
            let mask = self.cap - 1;
            let rd = |i: u32| {
                core::ptr::read_volatile(self.ptr.add(16 + ((head + i) & mask) as usize))
            };
            let btn = rd(0);
            let x = rd(1) as u16 | ((rd(2) as u16) << 8);
            let y = rd(3) as u16 | ((rd(4) as u16) << 8);
            let dz = rd(5) as i8;
            core::ptr::write_volatile(self.ptr as *mut u32, (head + 8) & mask);
            Some((x, y, btn, dz))
        }
    }
}

// ===== 剪贴板(存储实现唯一在 libsystem::clipboard) =====

fn copy_selection() {
    let mut buf = vec![0u8; 65536];
    let n = unsafe { libsystem::api::console_selection_copy(buf.as_mut_ptr(), buf.len()) };
    if n > 0 {
        unsafe { libsystem::api::clipboard_set(buf.as_ptr(), n as usize) };
    }
}

fn cut_selection() {
    copy_selection();
    let _ = unsafe { libsystem::api::console_selection_delete() };
}

fn paste_into(inp: &Ring) {
    let mut buf = vec![0u8; 65536];
    let n = unsafe { libsystem::api::clipboard_get(buf.as_mut_ptr(), buf.len()) };
    if n <= 0 {
        return;
    }
    let n = n as usize;
    // bracketed paste:多行内容按字面插入,不被 shell 立即执行。
    let mut payload = Vec::with_capacity(n + 12);
    payload.extend_from_slice(b"\x1b[200~");
    payload.extend_from_slice(&buf[..n]);
    payload.extend_from_slice(b"\x1b[201~");
    let mut off = 0usize;
    while off < payload.len() {
        let w = inp.write(&payload[off..]);
        if w == 0 {
            break; // 环满:本次粘贴截断,避免 console 主循环卡死
        }
        off += w;
    }
}

/// DSR/DA 等终端回复:tty 需要把它们写回 pty 输入侧。
fn flush_replies(inp: &Ring) {
    let mut buf = [0u8; 256];
    loop {
        let n = unsafe { libsystem::api::console_reply(buf.as_mut_ptr(), buf.len()) };
        if n <= 0 {
            break;
        }
        let mut off = 0usize;
        while off < n as usize {
            let w = inp.write(&buf[off..n as usize]);
            if w == 0 {
                break;
            }
            off += w;
        }
    }
}

/// 用户态渲染器未接管时,鼠标/选区/指针无意义;第一次需要时再激活
/// (字体加载开销不进启动关键路径,失败也不影响 tty 的文本输出)。
fn ensure_active() -> bool {
    if unsafe { libsystem::api::console_activate() } == 1 {
        return true;
    }
    false
}

fn sel_key(op: u8) -> isize {
    if !ensure_active() {
        return 0;
    }
    unsafe { libsystem::api::console_selection_key(op) }
}

fn handle_ctl(ctl: &Ring, inp: &Ring) {
    let mut rec = [0u8; ring::CTL_REC];
    while ctl.read(&mut rec) == ring::CTL_REC {
        let (op, a, b) = ring::decode_ctl(&rec);
        match op {
            ring::CTL_SCROLL => {
                if ensure_active() {
                    let _ = unsafe { libsystem::api::console_scroll(a, b) };
                }
            }
            ring::CTL_COPY => copy_selection(),
            ring::CTL_CUT => cut_selection(),
            ring::CTL_PASTE => paste_into(inp),
            ring::CTL_SEL_LEFT => { sel_key(0); }
            ring::CTL_SEL_RIGHT => { sel_key(1); }
            ring::CTL_SEL_HOME => { sel_key(2); }
            ring::CTL_SEL_END => { sel_key(3); }
            ring::CTL_SEL_CANCEL => { sel_key(4); }
            ring::CTL_SEL_ALL => { sel_key(5); }
            _ => {}
        }
        flush_replies(inp);
    }
}

fn main() {
    if !libservice::require("console") {
        std::process::exit(1);
    }
    // 1. 建立与 tty 的共享环(tty 按名 lookup + attach)。
    let Some(out) = Ring::create_or_attach(CONS_OUT, OUT_CAP) else {
        let _ = std::io::stdout().write_all(b"[console] consout ring create failed\n");
        unsafe { libc::exit(1) };
    };
    let Some(inp) = Ring::create_or_attach(CONS_IN, IN_CAP) else {
        let _ = std::io::stdout().write_all(b"[console] consin ring create failed\n");
        unsafe { libc::exit(1) };
    };
    let Some(ctl) = Ring::create_or_attach(CONS_CTL, CTL_CAP) else {
        let _ = std::io::stdout().write_all(b"[console] consctl ring create failed\n");
        unsafe { libc::exit(1) };
    };

    // 2. 鼠标是可选输入源;缺失不阻断终端。
    //    usbmouse 环是单读者:GUI 模式下指针归 compd(seat)消费,这里连 attach
    //    都不能做——否则哪怕只是"排空丢弃"也会推进 head,把报表吃掉。
    let gui_mode = console_boot_target() == 0;
    let mut mouse = if gui_mode { None } else { MouseRing::attach() };
    if gui_mode {
        let _ = std::io::stdout().write_all(b"[console] GUI target, pointer owned by compd\n");
    }
    let mut mouse_on = !gui_mode && !path_exists(MOUSE_OFF);
    let mut marker_round = 0u32;

    // 3. 显示所有权：本服务是**唯一**渲染方（tty 在外部 console 模式下
    //    不接管 framebuffer）。指针图标必须由显示所有者合成——内核不画
    //    指针，改指针样式不需要重启内核。接管失败（无 fb/字体缺失/被其他
    //    渲染器占用）时回退内核 Terminus，界面仍可用但没有指针图标。
    if unsafe { libsystem::api::font_warm() } == 1 {
        if unsafe { libsystem::api::console_activate() } != 1 {
            let _ = std::io::stdout()
                .write_all(b"[console] renderer activate failed, Terminus fallback\n");
        }
    } else {
        let _ = std::io::stdout()
            .write_all(b"[console] font unavailable, Terminus fallback\n");
    }

    // 调试:验证 fb_blit 在文本区外也能上屏(临时)。
    // (已移除)

    let mut buf = [0u8; 8192];
    loop {
        // ---- 输出:pty 字节 → UCR(未接管时由内核 console 渲染) + 串口 ----
        loop {
            let n = out.read(&mut buf);
            if n == 0 {
                break;
            }
            let data = &buf[..n];
            // console_write:返回 1=用户态 UCR 已渲染;0=未接管(纯 ASCII 或
            // 字体不可用),此时内核 console 负责 GPU + 串口。
            let _ = unsafe { libsystem::api::console_write(data.as_ptr(), data.len()) };
            // 串口镜像/兜底渲染走内核 console 入口:它内部对控制台锁做
            // 有界获取 + 8KiB 暂存,锁竞争时不会把整段文本静默丢掉
            // (fd1 的 print! 路径在锁被占时直接放弃)。
            let mut off = 0usize;
            while off < data.len() {
                let chunk = (data.len() - off).min(4096);
                let _ = unsafe {
                    libsystem::api::console_write_kernel(data[off..].as_ptr(), chunk)
                };
                off += chunk;
            }
            if n < buf.len() {
                break;
            }
        }

        // 网格尺寸发布给 tty(它据此设置 pty winsize / SIGWINCH)。
        let mut cols = 0u16;
        let mut rows = 0u16;
        let active = unsafe { libsystem::api::console_size(&mut cols, &mut rows) } == 1;
        if active {
            out.set_size(cols, rows);
        }

        // ---- 控制记录:tty 的滚动/复制/粘贴/键盘选区 ----
        handle_ctl(&ctl, &inp);

        // ---- 鼠标:默认开启,可用 /State/mouse.disabled 关闭 ----
        marker_round = marker_round.wrapping_add(1);
        if marker_round % 50 == 0 {
            let want = !path_exists(MOUSE_OFF);
            if want != mouse_on {
                mouse_on = want;
                // 关闭时擦除旧指针;开启时立即按最后位置恢复指针。
                let _ = unsafe {
                    libsystem::api::console_pointer_visible(if want { 1 } else { 0 })
                };
            }
        }
        // 鼠标报表由 console 服务**独占消费**（它是指针图标的唯一渲染方）。
        // 未接管时 console_mouse 只是记录位置，不画任何像素；内核不再
        // 消费该环（SYS_POINTER_POLL 仅做无人消费时的环清理）。
        if let Some(m) = mouse.as_mut() {
            let mut n = 0;
            // 每轮最多消费 64 条,避免鼠标洪泛饿死输出。
            while n < 64 {
                let Some((x, y, btn, dz)) = m.next() else { break };
                n += 1;
                if !mouse_on {
                    continue;
                }
                let r = unsafe { libsystem::api::console_mouse(x, y, btn, dz) };
                if r == 2 {
                    // 鼠标选区完成:自动复制(与 Ctrl+Shift+C 同一路径)。
                    copy_selection();
                }
            }
            if n > 0 {
                // 指针按本轮**最后**位置合成一次：逐报表现会导致
                // present 数量等于鼠标上报速率（120Hz+）。
                if mouse_on {
                    let _ = unsafe { libsystem::api::console_pointer_sync() };
                }
                flush_replies(&inp);
            }
        }

        // DSR/DA 回复即使本轮没有鼠标事件也要及时转给 tty。
        flush_replies(&inp);

        // SGR blink + 键盘光标闪烁心跳(500ms 内部节流)。
        let _ = unsafe { libsystem::api::console_blink() };

        // 空闲 2ms:有输出时下一轮立即继续,不影响吞吐。
        nsleep(2);
    }
}
