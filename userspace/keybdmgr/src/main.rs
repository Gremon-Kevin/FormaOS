#![feature(restricted_std)]


// ===== keybdmgr：键盘用户态驱动服务（M4：中断→用户态 + 共享内存通路） =====
//
// 链路：IRQ1 → 内核 kbdchan 共享页（原始 scancode）
//       → keybdmgr attach（SYS_DSM_KBD_ATTACH=358）轮询
//       → 用户态解码（scancode → ASCII/VT100，逻辑自内核 keyboard.rs 迁出）
//       → 写 stdout 管道 → login/shell stdin（sysmgr dup2 重定向）
//
// 本服务同时是 DSM 用户态驱动：注册 Keyboard 类 + 心跳（sysmgr 故障恢复）。
//
// 注意：stdout(fd1) 被 sysmgr 重定向为键盘输出管道；诊断日志写 stderr(fd2)。
use libc;

fn syscall0(n: u64) -> i64 {
    let r: i64;
    unsafe {
        core::arch::asm!("syscall", inlateout("rax") n => r, lateout("rcx") _, lateout("r11") _);
    }
    r
}
fn syscall1(n: u64, a: u64) -> i64 {
    let r: i64;
    unsafe {
        core::arch::asm!("syscall", inlateout("rax") n => r, in("rdi") a, lateout("rcx") _, lateout("r11") _);
    }
    r
}
fn syscall2(n: u64, a: u64, b: u64) -> i64 {
    let r: i64;
    unsafe {
        core::arch::asm!("syscall", inlateout("rax") n => r, in("rdi") a, in("rsi") b, lateout("rcx") _, lateout("r11") _);
    }
    r
}
fn dsm_register(name: &[u8], class: u32) -> i64 {
    syscall2(352, name.as_ptr() as u64, class as u64)
}
fn dsm_heartbeat(slot: u64) -> i64 {
    syscall1(353, slot)
}
/// 通用 DSM 共享内存 API（P1）：按名查 kbdchan 通道 → attach 映射。
fn dsm_shm_lookup(name: &[u8]) -> i64 {
    syscall1(360, name.as_ptr() as u64)
}
fn dsm_shm_attach(shm: u64) -> i64 {
    syscall1(359, shm)
}
fn dsm_shm_create(name: &[u8], pages: u64) -> i64 {
    syscall2(358, name.as_ptr() as u64, pages)
}

// ===== 驱动输出数据面（共享内存零拷贝）：keybdmgr 创建 "kbdout" 环 =====
// 布局同 kbdchan：head=consumer(login 推进) tail=producer(本服务推进)
// cap 固定 2048（2 的幂）。login 按名 lookup+attach 后轮询消费。
fn kbdout_push(ptr: *mut u8, data: &[u8]) {
    if ptr.is_null() {
        return;
    }
    unsafe {
        let mut tail = core::ptr::read_volatile((ptr as *const u32).add(1));
        let head = core::ptr::read_volatile(ptr as *const u32);
        let cap = core::ptr::read_volatile((ptr as *const u32).add(2)) as u32;
        for &b in data {
            let next = (tail + 1) & (cap - 1);
            if next == head {
                break; // 满，丢弃（login 消费慢时避免覆盖）
            }
            core::ptr::write_volatile(ptr.add(16 + (tail & (cap - 1)) as usize), b);
            tail = next;
        }
        core::ptr::write_volatile((ptr as *mut u32).add(1), tail);
    }
}
fn exit(code: i64) -> ! {
    unsafe { core::arch::asm!("syscall", in("rax") 1u64, in("rdi") code as u64, options(noreturn)); }
}

// ===== 日志（fd2 = stderr，stdout 是键盘输出管道） =====
fn log(s: &str) {
    let _ = unsafe { libc::write(2 as i32, s.as_bytes().as_ptr() as *const libc::c_void, s.as_bytes().len() as usize) };
}
fn log_u64(v: u64) {
    if v == 0 {
        log("0");
        return;
    }
    let mut buf = [0u8; 20];
    let mut n = v;
    let mut i = 19;
    while n > 0 {
        buf[i] = b'0' + (n % 10) as u8;
        n /= 10;
        i -= 1;
    }
    let _ = unsafe { libc::write(2 as i32, (&buf[i + 1..]).as_ptr() as *const libc::c_void, (&buf[i + 1..]).len() as usize) };
}

// ===== scancode 解码（自内核 keyboard.rs 迁出，逻辑一致） =====
static MAP_NORMAL: [u8; 89] = [
    0, 0x1B, b'1', b'2', b'3', b'4', b'5', b'6', b'7', b'8', // 0x00-0x09
    b'9', b'0', b'-', b'=', 0x08, b'\t', b'q', b'w', b'e', b'r', // 0x0A-0x13
    b't', b'y', b'u', b'i', b'o', b'p', b'[', b']', b'\n', 0, // 0x14-0x1D
    b'a', b's', b'd', b'f', b'g', b'h', b'j', b'k', b'l', b';', // 0x1E-0x27
    b'\'', b'`', 0, b'\\', b'z', b'x', b'c', b'v', b'b', b'n', // 0x28-0x31
    b'm', b',', b'.', b'/', 0, b'*', 0, b' ', 0, 0, // 0x32-0x3B
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, // 0x3C-0x45
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, // 0x46-0x4F
    0, 0, 0, 0, 0, 0, 0, 0, 0, // 0x50-0x58
];
static MAP_SHIFT: [u8; 89] = [
    0, 0x1B, b'!', b'@', b'#', b'$', b'%', b'^', b'&', b'*', // 0x00-0x09
    b'(', b')', b'_', b'+', 0x08, b'\t', b'Q', b'W', b'E', b'R', // 0x0A-0x13
    b'T', b'Y', b'U', b'I', b'O', b'P', b'{', b'}', b'\n', 0, // 0x14-0x1D
    b'A', b'S', b'D', b'F', b'G', b'H', b'J', b'K', b'L', b':', // 0x1E-0x27
    b'"', b'~', 0, b'|', b'Z', b'X', b'C', b'V', b'B', b'N', // 0x28-0x31
    b'M', b'<', b'>', b'?', 0, b'*', 0, b' ', 0, 0, // 0x32-0x3B
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, // 0x3C-0x45
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, // 0x46-0x4F
    0, 0, 0, 0, 0, 0, 0, 0, 0, // 0x50-0x58
];
const SC_LSHIFT_MAKE: u8 = 0x2A;
const SC_RSHIFT_MAKE: u8 = 0x36;
const SC_LSHIFT_BREAK: u8 = 0xAA;
const SC_RSHIFT_BREAK: u8 = 0xB6;
const SC_CAPS_MAKE: u8 = 0x3A;
const SC_LCTRL_MAKE: u8 = 0x1D;
const SC_LCTRL_BREAK: u8 = 0x9D;
const SC_E0: u8 = 0xE0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum KeyEvent {
    Char(u8),
    Escape,
    ArrowUp,
    ArrowDown,
    ArrowLeft,
    ArrowRight,
    Delete,
    Home,
    End,
    PageUp,
    PageDown,
    CtrlChar(u8),
    Unknown,
}

struct Decoder {
    shift: bool,
    capslock: bool,
    ctrl: bool,
    e0: bool,
}

impl Decoder {
    fn new() -> Self {
        Decoder { shift: false, capslock: false, ctrl: false, e0: false }
    }
    fn decode(&mut self, sc: u8) -> Option<KeyEvent> {
        if sc == SC_E0 {
            self.e0 = true;
            return None;
        }
        if self.e0 {
            self.e0 = false;
            if sc & 0x80 != 0 {
                return None;
            }
            return Some(match sc {
                0x48 => KeyEvent::ArrowUp,
                0x50 => KeyEvent::ArrowDown,
                0x4B => KeyEvent::ArrowLeft,
                0x4D => KeyEvent::ArrowRight,
                0x47 => KeyEvent::Home,
                0x4F => KeyEvent::End,
                0x53 => KeyEvent::Delete,
                0x49 => KeyEvent::PageUp,
                0x51 => KeyEvent::PageDown,
                0x1D => {
                    self.ctrl = true;
                    return None;
                }
                0x9D => {
                    self.ctrl = false;
                    return None;
                }
                _ => KeyEvent::Unknown,
            });
        }
        if sc == SC_LSHIFT_BREAK || sc == SC_RSHIFT_BREAK {
            self.shift = false;
            return None;
        }
        if sc == SC_LCTRL_BREAK {
            self.ctrl = false;
            return None;
        }
        if sc & 0x80 != 0 {
            return None;
        }
        match sc {
            SC_LSHIFT_MAKE | SC_RSHIFT_MAKE => {
                self.shift = true;
                return None;
            }
            SC_CAPS_MAKE => {
                self.capslock = !self.capslock;
                return None;
            }
            SC_LCTRL_MAKE => {
                self.ctrl = true;
                return None;
            }
            0x01 => return Some(KeyEvent::Escape),
            _ => {}
        }
        if (sc as usize) >= MAP_NORMAL.len() {
            return Some(KeyEvent::Unknown);
        }
        let ch = if self.shift { MAP_SHIFT[sc as usize] } else { MAP_NORMAL[sc as usize] };
        if ch == 0 {
            return Some(KeyEvent::Unknown);
        }
        if self.ctrl && ch.is_ascii_alphabetic() {
            return Some(KeyEvent::CtrlChar(ch.to_ascii_lowercase()));
        }
        let ch = if self.capslock && ch.is_ascii_alphabetic() {
            if self.shift {
                ch.to_ascii_lowercase()
            } else {
                ch.to_ascii_uppercase()
            }
        } else {
            ch
        };
        Some(KeyEvent::Char(ch))
    }
}

/// 把 KeyEvent 转成字节流写入 stdout（VT100 序列逐字节输出）。
fn emit(ev: KeyEvent, out: &mut [u8; 8], n: &mut usize) {
    match ev {
        KeyEvent::Char(ch) => {
            out[*n] = ch;
            *n += 1;
        }
        KeyEvent::Escape => {
            out[*n] = 0x1B;
            *n += 1;
        }
        KeyEvent::ArrowUp => {
            out[*n..*n + 3].copy_from_slice(b"\x1b[A");
            *n += 3;
        }
        KeyEvent::ArrowDown => {
            out[*n..*n + 3].copy_from_slice(b"\x1b[B");
            *n += 3;
        }
        KeyEvent::ArrowRight => {
            out[*n..*n + 3].copy_from_slice(b"\x1b[C");
            *n += 3;
        }
        KeyEvent::ArrowLeft => {
            out[*n..*n + 3].copy_from_slice(b"\x1b[D");
            *n += 3;
        }
        KeyEvent::Home => {
            out[*n..*n + 3].copy_from_slice(b"\x1b[H");
            *n += 3;
        }
        KeyEvent::End => {
            out[*n..*n + 3].copy_from_slice(b"\x1b[F");
            *n += 3;
        }
        KeyEvent::Delete => {
            out[*n..*n + 4].copy_from_slice(b"\x1b[3~");
            *n += 4;
        }
        KeyEvent::PageUp => {
            out[*n..*n + 4].copy_from_slice(b"\x1b[5~");
            *n += 4;
        }
        KeyEvent::PageDown => {
            out[*n..*n + 4].copy_from_slice(b"\x1b[6~");
            *n += 4;
        }
        KeyEvent::CtrlChar(c) => {
            out[*n] = c - b'a' + 1;
            *n += 1;
        }
        KeyEvent::Unknown => {}
    }
}

fn main() {
    // 注册用户态驱动（Keyboard 类）
    let slot = dsm_register(b"keybdmgr\0", 1);
    if slot < 0 {
        log("[keybdmgr] register failed err=");
        log_u64((-slot) as u64);
        log("\n");
        exit(1);
    }

    // 2) attach 键盘共享通道（通用 DSM 共享内存 API：按名查 → 映射）
    let shm = dsm_shm_lookup(b"kbdchan\0");
    if shm <= 0 {
        log("[keybdmgr] lookup kbdchan failed err=");
        log_u64((-shm) as u64);
        log("\n");
        exit(1);
    }
    let chan = dsm_shm_attach(shm as u64);
    if chan <= 0 {
        log("[keybdmgr] attach failed err=");
        log_u64((-chan) as u64);
        log("\n");
        exit(1);
    }
    // 3) 创建键盘输出共享环（驱动 -> 业务数据面）
    let kbdout: *mut u8 = {
        let shm = dsm_shm_create(b"kbdout\0", 1);
        if shm <= 0 {
            log("[keybdmgr] kbdout create failed err=");
            log_u64((-shm) as u64);
            log("\n");
            core::ptr::null_mut()
        } else {
            let va = dsm_shm_attach(shm as u64);
            if va <= 0 {
                log("[keybdmgr] kbdout attach failed err=");
                log_u64((-va) as u64);
                log("\n");
                core::ptr::null_mut()
            } else {
                unsafe {
                    // 环容量固定 2048（2 的幂）
                    core::ptr::write_volatile((va as *mut u8).add(8) as *mut u32, 2048);
                }
                log("[keybdmgr] ready slot=");
                log_u64(slot as u64);
                log(" chan=0x");
                log_u64(chan as u64);
                log("\n");
                va as *mut u8
            }
        }
    };

    // 3) 事件循环：轮询 scancode → 解码 → 写 stdout
    let chan_ptr = chan as *const u8;
    // 3.5) 串口输入共享通道（IRQ4 RX）：ASCII 字节直接进 kbdout。
    //      与 kbdchan 对称；失败仅告警（键盘仍是主输入）。
    let uart_ptr = {
        let shm = dsm_shm_lookup(b"uartchan\0");
        if shm <= 0 {
            log("[keybdmgr] lookup uartchan failed err=");
            log_u64((-shm) as u64);
            log("\n");
            0usize
        } else {
            let va = dsm_shm_attach(shm as u64);
            if va <= 0 {
                log("[keybdmgr] uartchan attach failed err=");
                log_u64((-va) as u64);
                log("\n");
                0usize
            } else {
                va as usize
            }
        }
    };
    let mut dec = Decoder::new();
    let mut hb_count: u64 = 0;
    let mut last_hb_ticks: u64 = 0;
    loop {
        // 心跳（每 ~500ms 一次，由 tick 计数节流）
        hb_count += 1;
        if hb_count % 20 == 0 {
            let _ = dsm_heartbeat(slot as u64);
        }
        let _ = last_hb_ticks;

        let head = unsafe { core::ptr::read_volatile(chan_ptr as *const u32) };
        let tail = unsafe { core::ptr::read_volatile((chan_ptr as *const u32).add(1)) };
        if head == tail {
            // 键盘无输入：轮询串口输入（非阻塞；IRQ4 已把字节写入 uartchan）
            if uart_ptr != 0 {
                let uh = unsafe { core::ptr::read_volatile(uart_ptr as *const u32) };
                let ut = unsafe { core::ptr::read_volatile((uart_ptr as *const u32).add(1)) };
                if uh != ut {
                    let uidx = (uh & (256 - 1)) as usize;
                    let mut b = unsafe {
                        core::ptr::read_volatile((uart_ptr as *const u8).add(16 + uidx))
                    };
                    unsafe {
                        core::ptr::write_volatile(uart_ptr as *mut u32, uh.wrapping_add(1));
                    }
                    // 串口回车是 CR（0x0D），行规程/登录期待 LF（0x0A）
                    if b == b'\r' {
                        b = b'\n';
                    }
                    let out = [b];
                    kbdout_push(kbdout, &out);
                    continue;
                }
            }
            let req = libc::timespec { tv_sec: 0, tv_nsec: 20_000_000 };
            let _ = unsafe { libc::nanosleep(&req as *const libc::timespec, core::ptr::null_mut()) };
            continue;
        }
        // 消费一个 scancode
        let idx = (head & (256 - 1)) as usize;
        let sc = unsafe { core::ptr::read_volatile(chan_ptr.add(16 + idx)) };
        // advance head（consumer 写）
        unsafe {
            core::ptr::write_volatile(chan_ptr as *mut u32, head.wrapping_add(1));
        }
        let mut out = [0u8; 8];
        let mut n = 0usize;
        if let Some(ev) = dec.decode(sc) {
            emit(ev, &mut out, &mut n);
        }
        if n > 0 {
            kbdout_push(kbdout, &out[..n]);
        }
    }
}
