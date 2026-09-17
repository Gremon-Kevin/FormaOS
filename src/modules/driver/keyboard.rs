// src/keyboard.rs — PS/2 键盘 scancode 解码 + 环形输入缓冲区
//
// 支持：US QWERTY Set-1 scancode（BIOS 默认）
// IRQ1 处理器把原始 scancode push 进 RING_BUF，shell 从中 poll。

use crate::sync::SpinLock;
use core::sync::atomic::{AtomicUsize, Ordering};

// -----------------------------------------------------------------------
// 环形缓冲区（无锁单生产者单消费者）
// -----------------------------------------------------------------------
const BUF_SIZE: usize = 64; // 必须是 2 的幂

struct RingBuf {
    buf: [u8; BUF_SIZE],
    head: AtomicUsize, // 读指针（consumer）
    tail: AtomicUsize, // 写指针（producer = IRQ handler）
}

impl RingBuf {
    const fn new() -> Self {
        RingBuf {
            buf: [0u8; BUF_SIZE],
            head: AtomicUsize::new(0),
            tail: AtomicUsize::new(0),
        }
    }

    /// IRQ 上下文调用，push 一个字节。满则丢弃。
    fn push(&self, val: u8) {
        let tail = self.tail.load(Ordering::Relaxed);
        let next = (tail + 1) & (BUF_SIZE - 1);
        if next == self.head.load(Ordering::Acquire) {
            return; // 满，丢弃
        }
        // Safety: tail 只由 IRQ（单线程保护模式）写入
        unsafe {
            let ptr = self.buf.as_ptr() as *mut u8;
            ptr.add(tail).write(val);
        }
        self.tail.store(next, Ordering::Release);
    }

    /// 主循环 poll。无数据返回 None。
    fn pop(&self) -> Option<u8> {
        let head = self.head.load(Ordering::Relaxed);
        if head == self.tail.load(Ordering::Acquire) {
            return None;
        }
        let val = unsafe { *self.buf.as_ptr().add(head) };
        self.head
            .store((head + 1) & (BUF_SIZE - 1), Ordering::Release);
        Some(val)
    }
}

static RING_BUF: RingBuf = RingBuf::new();

/// 由 IRQ1 处理器调用
pub fn push_scancode(sc: u8) {
    RING_BUF.push(sc);
}

/// 由 shell 主循环调用（非阻塞）
pub fn pop_scancode() -> Option<u8> {
    RING_BUF.pop()
}

pub fn pending_scancodes() -> usize {
    let head = RING_BUF.head.load(Ordering::Acquire);
    let tail = RING_BUF.tail.load(Ordering::Acquire);
    (tail + BUF_SIZE - head) & (BUF_SIZE - 1)
}

// -----------------------------------------------------------------------
// Scancode Set-1 → ASCII 映射（仅 make codes，忽略 break = sc | 0x80）
// -----------------------------------------------------------------------
// 普通映射表（无 Shift）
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

// Shift 映射表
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

// Scancode 常量
const SC_LSHIFT_MAKE: u8 = 0x2A;
const SC_RSHIFT_MAKE: u8 = 0x36;
const SC_LSHIFT_BREAK: u8 = 0xAA;
const SC_RSHIFT_BREAK: u8 = 0xB6;
const SC_CAPS_MAKE: u8 = 0x3A;
const SC_LCTRL_MAKE: u8 = 0x1D;
const SC_LCTRL_BREAK: u8 = 0x9D;
const SC_E0: u8 = 0xE0; // extended prefix

/// 解码器状态（全局）
struct Decoder {
    shift: bool,
    capslock: bool,
    ctrl: bool,
    e0: bool, // last byte was 0xE0 prefix
}

impl Decoder {
    const fn new() -> Self {
        Decoder {
            shift: false,
            capslock: false,
            ctrl: false,
            e0: false,
        }
    }
}

static DECODER: SpinLock<Decoder> = SpinLock::new(Decoder::new());

/// 将 scancode 转换为 KeyEvent。在主循环中调用（不在 IRQ 中调用）。
#[derive(Debug, Clone, Copy)]
pub enum KeyEvent {
    Char(u8), // 可打印字符或控制字符（如 \n \t \x08）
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
    CtrlChar(u8), // Ctrl+<letter>, letter = lowercase ascii
    Unknown,
}

pub fn decode(sc: u8) -> Option<KeyEvent> {
    let mut dec = DECODER.lock();

    // E0 prefix → next byte is extended scancode
    if sc == SC_E0 {
        dec.e0 = true;
        return None;
    }

    // Handle extended (E0-prefixed) scancodes
    if dec.e0 {
        dec.e0 = false;
        // Break codes for extended keys (sc | 0x80)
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
                dec.ctrl = true;
                return None;
            } // right ctrl make
            0x9D => {
                dec.ctrl = false;
                return None;
            } // right ctrl break
            _ => KeyEvent::Unknown,
        });
    }

    // Break codes
    if sc == SC_LSHIFT_BREAK || sc == SC_RSHIFT_BREAK {
        dec.shift = false;
        return None;
    }
    if sc == SC_LCTRL_BREAK {
        dec.ctrl = false;
        return None;
    }
    if sc & 0x80 != 0 {
        return None;
    }

    // Make codes
    match sc {
        SC_LSHIFT_MAKE | SC_RSHIFT_MAKE => {
            dec.shift = true;
            return None;
        }
        SC_CAPS_MAKE => {
            dec.capslock = !dec.capslock;
            return None;
        }
        SC_LCTRL_MAKE => {
            dec.ctrl = true;
            return None;
        }
        0x01 => return Some(KeyEvent::Escape),
        _ => {}
    }

    if (sc as usize) >= MAP_NORMAL.len() {
        return Some(KeyEvent::Unknown);
    }

    let ch = if dec.shift {
        MAP_SHIFT[sc as usize]
    } else {
        MAP_NORMAL[sc as usize]
    };
    if ch == 0 {
        return Some(KeyEvent::Unknown);
    }

    // Ctrl+key → CtrlChar
    if dec.ctrl && ch.is_ascii_alphabetic() {
        return Some(KeyEvent::CtrlChar(ch.to_ascii_lowercase()));
    }

    // CapsLock 只影响字母
    let ch = if dec.capslock && ch.is_ascii_alphabetic() {
        if dec.shift {
            ch.to_ascii_lowercase()
        } else {
            ch.to_ascii_uppercase()
        }
    } else {
        ch
    };

    Some(KeyEvent::Char(ch))
}
