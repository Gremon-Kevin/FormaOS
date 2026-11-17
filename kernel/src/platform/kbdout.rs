// kernel/src/platform/kbdout.rs — 键盘驱动数据面(内核态设备)
//
// 架构(D4:键盘=devmgr 管理的普通设备):
//   usb-kbd(xHCI HID) → hid_to_ps2 还原 Set-1 扫描码 → feed()
//   → 内核解码(keyboard::decode,带 shift/caps/ctrl/e0 状态)
//   → 解码字节流写 "kbdout" 共享环(内核创建,devmgr 设备视图)
//   → tty 直读(布局与旧 keybdmgr 版本一致:head@0 tail@4 cap@8 data@16)
//
// PS/2(IRQ1/8042/keybdmgr) 已整体删除:usb-kbd 是唯一键盘通路。
//
// 布局注:head=消费者(tty)推进,tail=生产者(内核)推进;cap=2048(2 的幂)。

use core::sync::atomic::{AtomicU64, Ordering};

use crate::sync::SpinLock;

/// 帧物理地址 init 后不变;feed()/feed_utf8() 可能来自 IRQ 上下文,
/// 用原子量避免 spin lock 自死锁。
static KBD_FRAME: AtomicU64 = AtomicU64::new(0);
static KBD_SHM: SpinLock<u64> = SpinLock::new(0);

const HEADER: usize = 16;
const KBD_BUF_SIZE: usize = 2048;

/// 面向行规程的字节输出(与旧 keybdmgr emit 一致:VT100 序列逐字节)。
fn emit_bytes(frame: u64, data: &[u8]) {
    let ptr = frame as *mut u8;
    unsafe {
        let mut tail = core::ptr::read_volatile((ptr as *const u32).add(1));
        let head = core::ptr::read_volatile(ptr as *const u32);
        for &b in data {
            let next = (tail + 1) & (KBD_BUF_SIZE as u32 - 1);
            if next == head {
                return; // 满,丢弃(tty 消费慢时避免覆盖)
            }
            core::ptr::write_volatile(
                ptr.add(HEADER + (tail & (KBD_BUF_SIZE as u32 - 1)) as usize),
                b,
            );
            tail = next;
        }
        core::ptr::write_volatile((ptr as *mut u32).add(1), tail);
    }
}

/// IRQ 上下文:消费一个原始 scancode,内核解码后写 kbdout 环。
/// 诊断：内核侧收到的扫描码数 / 解出的字节数（PS/2 IRQ1 与 usb-kbd 都汇到
/// 这里再进 kbdout 环）。
pub static FEED_SCANCODES: AtomicU64 = AtomicU64::new(0);
pub static FEED_BYTES: AtomicU64 = AtomicU64::new(0);

/// `(consumer_head, producer_tail)` —— 只读快照。
///
/// 环的**唯一所有者**是本模块（消费者是 tty，通过共享内存推进 head，没有
/// 系统调用）。统一中枢要回答"输入到底有没有被消费"，只需采样这两个游标，
/// 不必让 tty 再开一条上报通道（AGENTS.md 单一职责）。
pub fn positions() -> (u32, u32) {
    let frame = KBD_FRAME.load(Ordering::Acquire);
    if frame == 0 {
        return (0, 0);
    }
    unsafe {
        let p = frame as *const u32;
        (
            core::ptr::read_volatile(p),
            core::ptr::read_volatile(p.add(1)),
        )
    }
}

pub fn feed(sc: u8) {    FEED_SCANCODES.fetch_add(1, Ordering::Relaxed);
    // 统一中枢：输入链路第 1 段（只入环，不打印；§12.17.5）。
    crate::diag::record(crate::diag::Domain::Input, 1, sc as u64, 0, 0);
    let frame = KBD_FRAME.load(Ordering::Acquire);
    if frame == 0 {
        return;
    }
    let Some(ev) = crate::keyboard::decode(sc) else { return };
    // 字节输出缓冲(单事件最多 4 字节:Delete/PageUp/Down 的 VT100 序列)
    let mut out = [0u8; 8];
    let mut n = 0usize;
    use crate::keyboard::KeyEvent;
    match ev {
        KeyEvent::Char(seq) => {
            let mut off = 0usize;
            if crate::keyboard::alt_down() {
                out[0] = 0x1b;
                off = 1;
            }
            let len = seq.len().min(out.len() - off);
            out[off..off + len].copy_from_slice(&seq[..len]);
            n = off + len;
        }
        KeyEvent::Escape => {
            out[0] = 0x1b;
            n = 1;
        }
        KeyEvent::ArrowUp => {
            if crate::keyboard::shift_down() {
                out[..6].copy_from_slice(b"\x1b[1;2A");
                n = 6;
            } else {
                out[..3].copy_from_slice(b"\x1b[A");
                n = 3;
            }
        }
        KeyEvent::ArrowDown => {
            if crate::keyboard::shift_down() {
                out[..6].copy_from_slice(b"\x1b[1;2B");
                n = 6;
            } else {
                out[..3].copy_from_slice(b"\x1b[B");
                n = 3;
            }
        }
        KeyEvent::ArrowRight => {
            if crate::keyboard::shift_down() {
                out[..6].copy_from_slice(b"\x1b[1;2C");
                n = 6;
            } else {
                out[..3].copy_from_slice(b"\x1b[C");
                n = 3;
            }
        }
        KeyEvent::ArrowLeft => {
            if crate::keyboard::shift_down() {
                out[..6].copy_from_slice(b"\x1b[1;2D");
                n = 6;
            } else {
                out[..3].copy_from_slice(b"\x1b[D");
                n = 3;
            }
        }
        KeyEvent::Home => {
            if crate::keyboard::shift_down() {
                out[..6].copy_from_slice(b"\x1b[1;2H");
                n = 6;
            } else {
                out[..3].copy_from_slice(b"\x1b[H");
                n = 3;
            }
        }
        KeyEvent::End => {
            if crate::keyboard::shift_down() {
                out[..6].copy_from_slice(b"\x1b[1;2F");
                n = 6;
            } else {
                out[..3].copy_from_slice(b"\x1b[F");
                n = 3;
            }
        }
        KeyEvent::Delete => {
            out[..4].copy_from_slice(b"\x1b[3~");
            n = 4;
        }
        KeyEvent::PageUp => {
            if crate::keyboard::shift_down() {
                out[..6].copy_from_slice(b"\x1b[5;2~");
                n = 6;
            } else {
                out[..4].copy_from_slice(b"\x1b[5~");
                n = 4;
            }
        }
        KeyEvent::PageDown => {
            if crate::keyboard::shift_down() {
                out[..6].copy_from_slice(b"\x1b[6;2~");
                n = 6;
            } else {
                out[..4].copy_from_slice(b"\x1b[6~");
                n = 4;
            }
        }
        KeyEvent::Func(k) => {
            let seq: &[u8] = match k {
                1 => b"\x1bOP",
                2 => b"\x1bOQ",
                3 => b"\x1bOR",
                4 => b"\x1bOS",
                5 => b"\x1b[15~",
                6 => b"\x1b[17~",
                7 => b"\x1b[18~",
                8 => b"\x1b[19~",
                9 => b"\x1b[20~",
                10 => b"\x1b[21~",
                11 => b"\x1b[23~",
                12 => b"\x1b[24~",
                _ => b"",
            };
            let len = seq.len().min(out.len());
            out[..len].copy_from_slice(&seq[..len]);
            n = len;
        }
        KeyEvent::Insert => {
            out[..4].copy_from_slice(b"\x1b[2~");
            n = 4;
        }
        KeyEvent::BackTab => {
            out[..3].copy_from_slice(b"\x1b[Z");
            n = 3;
        }
        KeyEvent::ShiftEscape => {
            out[..7].copy_from_slice(b"\x1b[27;2u");
            n = 7;
        }
        KeyEvent::CtrlShiftChar(c) => {
            // CSI <codepoint> ; 6 u(6 = Ctrl+Shift);tty 用作剪贴板快捷键。
            out[0] = 0x1b;
            out[1] = b'[';
            let v = c as u32;
            out[2] = b'0' + ((v / 100) % 10) as u8;
            out[3] = b'0' + ((v / 10) % 10) as u8;
            out[4] = b'0' + (v % 10) as u8;
            out[5] = b';';
            out[6] = b'6';
            out[7] = b'u';
            n = 8;
        }
        KeyEvent::CtrlChar(c) => {
            out[0] = c - b'a' + 1;
            n = 1;
        }
        KeyEvent::Unknown => {}
    }
    if n > 0 {
        FEED_BYTES.fetch_add(n as u64, Ordering::Relaxed);
        emit_bytes(frame, &out[..n]);
        // 控制台输入到了:kbdout 是共享环(无 poll 语义),必须显式叫醒
        // 正在做有界超时 poll 的消费者(tty),否则它要等满 poll 超时才
        // 来消费——单核下单字符延迟就是这个超时。stdin 读端同理。
        // IRQ 上下文:只 try 表锁,拿不到就由 tick 重扫（0005 §12.82）。
        crate::syscall::wake_input_waiters();
    }
}

/// UTF-8 字节流直接入环:IME 服务/自动化注入用,绕过 scancode 解码。
/// 与 feed() 同语义(写 kbdout 环 + 唤醒 stdin 读端),仅数据来源不同。
/// len 上限 64 字节(一次 IME commit 的合理上界;环 2048B 天然背压)。
pub fn feed_utf8(data: &[u8]) {
    let frame = KBD_FRAME.load(Ordering::Acquire);
    if frame == 0 {
        return;
    }
    if data.is_empty() || data.len() > 64 {
        return;
    }
    emit_bytes(frame, data);
    crate::syscall::wake_input_waiters();
}

/// boot 时创建 "kbdout" 共享环(tty 按名 lookup+attach,与旧协议一致)。
pub fn init() {
    let Some(frame) = crate::pmm::alloc_kind(crate::pmm::FrameKind::Below(0x4000_0000)) else {
        crate::dmesg::log(crate::dmesg::LOG_ERR, "[kbdout] no low frame");
        return;
    };
    crate::pmm::inc_refcount(frame);
    let shm = crate::vmm::anon_shm_alloc_id();
    let frame = match crate::vmm::anon_shm_frame_insert(shm, 0, frame) {
        Ok(()) => frame,
        Err(existing) => {
            if crate::pmm::dec_refcount(frame) == 0 {
                unsafe { crate::pmm::free_frames(frame, 1) };
            }
            crate::pmm::inc_refcount(existing);
            existing
        }
    };
    crate::vmm::anon_shm_name_register(shm, b"kbdout");
    *KBD_SHM.lock() = shm;
    let ptr = frame as *mut u8;
    // 低 1GiB 恒等映射:IRQ 上下文直访物理地址,不经 phys_win。
    unsafe {
        core::ptr::write_bytes(ptr, 0, crate::pmm::PAGE_SIZE);
        *(ptr.add(8) as *mut u32) = KBD_BUF_SIZE as u32;
    }
    KBD_FRAME.store(frame, Ordering::Release);
}
// PS/2 已删除:8042 tick 兜底轮询(tick_drain)随 IRQ1 路径一并移除,
// usb-kbd(xHCI HID)经 feed() 是唯一键盘通路。
