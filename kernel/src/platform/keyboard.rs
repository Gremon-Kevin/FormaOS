// src/keyboard.rs — Set-1 scancode 解码(PS/2 已删除,USB 键盘经 kbdout::feed 复用)
//
// 支持：US QWERTY Set-1 scancode（BIOS 默认）

use core::sync::atomic::{AtomicBool, Ordering};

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

/// 解码器状态（全局）。decode() 在 IRQ 上下文调用（kbdout::feed 由
/// xHCI 中断路径进入），因此不能用 spin lock：若中断打断了同 CPU 上
/// 正持锁的 decode()，会自死锁。改原子布尔——键盘事件单生产者，
/// Relaxed 足够保证状态可见性（顺序由同一执行流保证）。
static SHIFT: AtomicBool = AtomicBool::new(false);
static CAPSLOCK: AtomicBool = AtomicBool::new(false);
static CTRL: AtomicBool = AtomicBool::new(false);
/// Alt(左 Alt 0x38;右 Alt 走 E0 0x38)。Alt+字符编码为 ESC 前缀。
static ALT: AtomicBool = AtomicBool::new(false);
/// 上一字节是 0xE0 前缀
static E0: AtomicBool = AtomicBool::new(false);

/// 将 scancode 转换为 KeyEvent。在主循环中调用（不在 IRQ 中调用）。
#[derive(Debug, Clone, Copy)]
pub enum KeyEvent {
    /// 解码出的字符(1-4 字节 UTF-8 序列)。美式硬布局只产单字节 ASCII;
    /// 多字节留给未来用户态 IME(经 kbdout::feed_utf8 直注入,不走
    /// scancode 解码)。
    Char(&'static [u8]),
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
    /// F1..F12。
    Func(u8),
    /// Insert。
    Insert,
    /// Shift+Tab。
    BackTab,
    /// Shift+Esc:取消终端选区(tty 消费)。
    ShiftEscape,
    /// Ctrl+Shift+<letter> (小写 ASCII):供 tty 剪贴板快捷键使用。
    CtrlShiftChar(u8),
    CtrlChar(u8), // Ctrl+<letter>, letter = lowercase ascii
    Unknown,
}

pub fn decode(sc: u8) -> Option<KeyEvent> {
    // E0 prefix → next byte is extended scancode
    if sc == SC_E0 {
        E0.store(true, Ordering::Relaxed);
        return None;
    }

    // Handle extended (E0-prefixed) scancodes
    if E0.swap(false, Ordering::Relaxed) {
        // 右 Ctrl / 右 Alt 的 make/break。
        if sc == 0x9D {
            CTRL.store(false, Ordering::Relaxed);
            return None;
        }
        if sc == 0xB8 {
            ALT.store(false, Ordering::Relaxed);
            return None;
        }
        if sc == 0x1D {
            CTRL.store(true, Ordering::Relaxed);
            return None;
        }
        if sc == 0x38 {
            ALT.store(true, Ordering::Relaxed);
            return None;
        }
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
            0x52 => KeyEvent::Insert,
            0x49 => KeyEvent::PageUp,
            0x51 => KeyEvent::PageDown,
            _ => KeyEvent::Unknown,
        });
    }

    // Break codes
    if sc == SC_LSHIFT_BREAK || sc == SC_RSHIFT_BREAK {
        SHIFT.store(false, Ordering::Relaxed);
        return None;
    }
    if sc == SC_LCTRL_BREAK {
        CTRL.store(false, Ordering::Relaxed);
        return None;
    }
    if sc == 0xB8 {
        ALT.store(false, Ordering::Relaxed);
        return None;
    }
    if sc & 0x80 != 0 {
        return None;
    }

    // Make codes
    match sc {
        SC_LSHIFT_MAKE | SC_RSHIFT_MAKE => {
            SHIFT.store(true, Ordering::Relaxed);
            return None;
        }
        SC_CAPS_MAKE => {
            CAPSLOCK.fetch_xor(true, Ordering::Relaxed);
            return None;
        }
        SC_LCTRL_MAKE => {
            CTRL.store(true, Ordering::Relaxed);
            return None;
        }
        0x38 => {
            ALT.store(true, Ordering::Relaxed);
            return None;
        }
        0x01 => {
            // Shift+Esc:终端选区取消(与普通 Esc 区分)。
            if SHIFT.load(Ordering::Relaxed) {
                return Some(KeyEvent::ShiftEscape);
            }
            return Some(KeyEvent::Escape);
        }
        // F1..F10(0x3B..0x44)、F11/F12(0x57/0x58)。
        0x3B..=0x44 => return Some(KeyEvent::Func(sc - 0x3B + 1)),
        0x57 => return Some(KeyEvent::Func(11)),
        0x58 => return Some(KeyEvent::Func(12)),
        // Shift+Tab = backtab。
        0x0F if SHIFT.load(Ordering::Relaxed) => return Some(KeyEvent::BackTab),
        _ => {}
    }

    // 两张布局表必须同时越界检查：此前只查 MAP_NORMAL.len()，等于把
    // “MAP_SHIFT 与 MAP_NORMAL 等长”当成隐式前提；任一表改动就会在 IRQ
    // 上下文里 panic（键盘解码跑在中断里）。
    if (sc as usize) >= MAP_NORMAL.len() || (sc as usize) >= MAP_SHIFT.len() {
        return Some(KeyEvent::Unknown);
    }

    let ch = if SHIFT.load(Ordering::Relaxed) {
        MAP_SHIFT[sc as usize]
    } else {
        MAP_NORMAL[sc as usize]
    };
    if ch == 0 {
        return Some(KeyEvent::Unknown);
    }

    // Ctrl+Shift+letter → 剪贴板快捷键(tty 消费),否则 CtrlChar。
    if CTRL.load(Ordering::Relaxed) && SHIFT.load(Ordering::Relaxed) && ch.is_ascii_alphabetic() {
        return Some(KeyEvent::CtrlShiftChar(ch.to_ascii_lowercase()));
    }
    if CTRL.load(Ordering::Relaxed) && ch.is_ascii_alphabetic() {
        return Some(KeyEvent::CtrlChar(ch.to_ascii_lowercase()));
    }

    // CapsLock 只影响字母
    let ch = if CAPSLOCK.load(Ordering::Relaxed) && ch.is_ascii_alphabetic() {
        if SHIFT.load(Ordering::Relaxed) {
            ch.to_ascii_lowercase()
        } else {
            ch.to_ascii_uppercase()
        }
    } else {
        ch
    };

    // 静态 UTF-8 单字节包装:布局表只产 ASCII,返回 &'static [u8] 语义统一,
    // 未来 IME 层可返回多字节序列。128 项字节数组编译期直表。
    static SCHARS: [[u8; 1]; 128] = {
        let mut t = [[0u8]; 128];
        let mut i = 1usize;
        while i < 128 {
            t[i] = [i as u8];
            i += 1;
        }
        t
    };
    if (ch as usize) >= SCHARS.len() {
        return Some(KeyEvent::Unknown);
    }
    Some(KeyEvent::Char(&SCHARS[ch as usize]))
}

/// Shift 当前是否按下(kbdout 用它把 Shift+方向键/PgUp/PgDn 编码成
/// 带修饰的 CSI,供 shell 的 console 回滚使用)。
pub fn shift_down() -> bool {
    SHIFT.load(Ordering::Relaxed)
}

/// Alt 当前是否按下(Alt+字符编码为 ESC 前缀)。
pub fn alt_down() -> bool {
    ALT.load(Ordering::Relaxed)
}
