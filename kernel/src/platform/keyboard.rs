// src/keyboard.rs — Set-1 scancode 解码(PS/2 已删除,USB 键盘经 kbdout::feed 复用)
//
// 支持：US QWERTY Set-1 scancode（BIOS 默认）

use core::sync::atomic::{AtomicBool, AtomicU8, Ordering};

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

/// 第三、四张表：Dvorak（(§6.17) 键位表可切换的验证布局）。
///
/// 为什么先做 Dvorak 而不是德语 QWERTZ：`KeyEvent::Char` 只吃
/// `&'static [u8]`，德语要发 `ä/ö/ü/ß` 得多字节，得把解码结果从
/// 静态切片改成带缓冲的形态，牵动 kbdout/tty 一整条链路。
/// Dvorak 是纯 ASCII，"键位表可切换"这件事本身能完整落地并验收，
/// 多字节布局留给 IME（已明确不做）之外的后续工作。
static MAP_DV_NORMAL: [u8; 89] = [
    0, 0x1B, b'1', b'2', b'3', b'4', b'5', b'6', b'7', b'8', // 0x00-0x09
    b'9', b'0', b'[', b']', 0x08, b'\t', b'\'', b',', b'.', b'p', // 0x0A-0x13
    b'y', b'f', b'g', b'c', b'r', b'l', b'/', b'=', b'\n', 0, // 0x14-0x1D
    b'a', b'o', b'e', b'u', b'i', b'd', b'h', b't', b'n', b's', // 0x1E-0x27
    b'-', b'`', 0, b'\\', b';', b'q', b'j', b'k', b'x', b'b', // 0x28-0x31
    b'm', b'w', b'v', b'z', 0, b'*', 0, b' ', 0, 0, // 0x32-0x3B
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, // 0x3C-0x45
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, // 0x46-0x4F
    0, 0, 0, 0, 0, 0, 0, 0, 0, // 0x50-0x58
];

static MAP_DV_SHIFT: [u8; 89] = [
    0, 0x1B, b'!', b'@', b'#', b'$', b'%', b'^', b'&', b'*', // 0x00-0x09
    b'(', b')', b'{', b'}', 0x08, b'\t', b'"', b'<', b'>', b'P', // 0x0A-0x13
    b'Y', b'F', b'G', b'C', b'R', b'L', b'?', b'+', b'\n', 0, // 0x14-0x1D
    b'A', b'O', b'E', b'U', b'I', b'D', b'H', b'T', b'N', b'S', // 0x1E-0x27
    b'_', b'~', 0, b'|', b':', b'Q', b'J', b'K', b'X', b'B', // 0x28-0x31
    b'M', b'W', b'V', b'Z', 0, b'*', 0, b' ', 0, 0, // 0x32-0x3B
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, // 0x3C-0x45
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, // 0x46-0x4F
    0, 0, 0, 0, 0, 0, 0, 0, 0, // 0x50-0x58
];

/// 第三张布局：德语 QWERTZ（ISO，Set-1 物理键位）。
///
/// 这张表**必须**是多字节形态：`ü/ö/ä/Ü/Ö/Ä/ß/§/°` 在 UTF-8 里都是两字节，
/// 装不进 `[u8; 89]`。表项直接是 `&'static [u8]`（1–3 字节的 UTF-8 序列），
/// `&[]` = 这个物理键在本布局下不出字符。`KeyEvent::Char` 的形状不用动——
/// 它本来就是 `&'static [u8]`，只是以前只有 ASCII 布局会喂它单字节。
static DE_UE: &[u8] = "\u{fc}".as_bytes(); // ü
static DE_UE_SH: &[u8] = "\u{dc}".as_bytes(); // Ü
static DE_OE: &[u8] = "\u{f6}".as_bytes(); // ö
static DE_OE_SH: &[u8] = "\u{d6}".as_bytes(); // Ö
static DE_AE: &[u8] = "\u{e4}".as_bytes(); // ä
static DE_AE_SH: &[u8] = "\u{c4}".as_bytes(); // Ä
static DE_SS: &[u8] = "\u{df}".as_bytes(); // ß
static DE_PARA: &[u8] = "\u{a7}".as_bytes(); // §
static DE_DEG: &[u8] = "\u{b0}".as_bytes(); // °
static DE_ACUTE: &[u8] = "\u{b4}".as_bytes(); // ´（死键，这里当普通字符吐）

#[rustfmt::skip]
static MAP_DE_NORMAL: [&[u8]; 89] = [
    &[], b"\x1b", b"1", b"2", b"3", b"4", b"5", b"6", b"7", b"8", // 0x00-0x09
    b"9", b"0", DE_SS, DE_ACUTE, b"\x08", b"\t", b"q", b"w", b"e", b"r", // 0x0A-0x13
    b"t", b"z", b"u", b"i", b"o", b"p", DE_UE, b"+", b"\n", &[], // 0x14-0x1D
    b"a", b"s", b"d", b"f", b"g", b"h", b"j", b"k", b"l", DE_OE, // 0x1E-0x27
    DE_AE, b"^", &[], b"#", b"y", b"x", b"c", b"v", b"b", b"n", // 0x28-0x31
    b"m", b",", b".", b"-", &[], b"*", &[], b" ", &[], &[], // 0x32-0x3B
    &[], &[], &[], &[], &[], &[], &[], &[], &[], &[], // 0x3C-0x45
    &[], &[], &[], &[], &[], &[], &[], &[], &[], &[], // 0x46-0x4F
    &[], &[], &[], &[], &[], &[], &[], &[], &[], // 0x50-0x58
];

#[rustfmt::skip]
static MAP_DE_SHIFT: [&[u8]; 89] = [
    &[], b"\x1b", b"!", b"\"", DE_PARA, b"$", b"%", b"&", b"/", b"(", // 0x00-0x09
    b")", b"=", b"?", b"`", b"\x08", b"\t", b"Q", b"W", b"E", b"R", // 0x0A-0x13
    b"T", b"Z", b"U", b"I", b"O", b"P", DE_UE_SH, b"*", b"\n", &[], // 0x14-0x1D
    b"A", b"S", b"D", b"F", b"G", b"H", b"J", b"K", b"L", DE_OE_SH, // 0x1E-0x27
    DE_AE_SH, DE_DEG, &[], b"'", b"Y", b"X", b"C", b"V", b"B", b"N", // 0x28-0x31
    b"M", b";", b":", b"_", &[], b"*", &[], b" ", &[], &[], // 0x32-0x3B
    &[], &[], &[], &[], &[], &[], &[], &[], &[], &[], // 0x3C-0x45
    &[], &[], &[], &[], &[], &[], &[], &[], &[], &[], // 0x46-0x4F
    &[], &[], &[], &[], &[], &[], &[], &[], &[], // 0x50-0x58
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

/// 当前布局（0 = US QWERTY，1 = Dvorak，2 = 德语 QWERTZ）。Alt+Shift 循环切换。
///
/// 放原子是因为解码跑在中断上下文，不能持锁；单写者（键盘中断）+
/// Relaxed 足够——和上面几个修饰键状态同一套理由。
static LAYOUT: AtomicU8 = AtomicU8::new(0);

/// 布局名（日志与 `SYS_KBD_LAYOUT` 回应都用它）。
pub fn layout_name(index: u8) -> &'static str {
    match index {
        1 => "dvorak",
        2 => "de-qwertz",
        _ => "us",
    }
}

/// 当前布局下标（tty / 合成器询问用）。
pub fn layout() -> u8 {
    LAYOUT.load(Ordering::Relaxed)
}

/// 强制选一个布局（`SYS_KBD_LAYOUT` 用；越界按取模落到合法值）。
pub fn set_layout(index: u8) {
    LAYOUT.store(index % 3, Ordering::Relaxed);
}

fn map_normal(shift: bool) -> &'static [u8; 89] {
    match LAYOUT.load(Ordering::Relaxed) {
        1 => {
            if shift {
                &MAP_DV_SHIFT
            } else {
                &MAP_DV_NORMAL
            }
        }
        _ => {
            if shift {
                &MAP_SHIFT
            } else {
                &MAP_NORMAL
            }
        }
    }
}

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
            // Alt+Shift = 切布局（(§6.17) 2.2 键位表可切换）。
            // 按下 Shift 时 Alt 已经按住才算——这样平时按右键选字的
            // Shift 不受影响；切换后仍然记 SHIFT 为按下，不是"吃掉"这次按键。
            if ALT.load(Ordering::Relaxed) {
                let next = (LAYOUT.load(Ordering::Relaxed) + 1) % 3;
                LAYOUT.store(next, Ordering::Relaxed);
                crate::println!("[kbd] layout -> {}", layout_name(next));
            }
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
    // 上下文里 panic（键盘解码跑在中断里）。布局可切换后同理，按**当前
    // 布局**的 shift/normal 两张表各查一次。
    let shifted = SHIFT.load(Ordering::Relaxed);

    // 多字节布局（德语 QWERTZ）：表项本身就是 UTF-8 序列，1–3 字节原样交给
    // `KeyEvent::Char`。Ctrl 组合只对单字节 ASCII 有意义（`ü` 上没有 Ctrl 语义），
    // 所以 Ctrl 判定只在这条分支里对 `len == 1` 的表项做。
    if LAYOUT.load(Ordering::Relaxed) == 2 {
        let table: &'static [&'static [u8]; 89] =
            if shifted { &MAP_DE_SHIFT } else { &MAP_DE_NORMAL };
        if (sc as usize) >= table.len() {
            return Some(KeyEvent::Unknown);
        }
        let ch: &'static [u8] = table[sc as usize];
        if ch.is_empty() {
            return Some(KeyEvent::Unknown);
        }
        if ch.len() == 1 {
            let b = ch[0];
            if CTRL.load(Ordering::Relaxed) && SHIFT.load(Ordering::Relaxed) && b.is_ascii_alphabetic() {
                return Some(KeyEvent::CtrlShiftChar(b.to_ascii_lowercase()));
            }
            if CTRL.load(Ordering::Relaxed) && b.is_ascii_alphabetic() {
                return Some(KeyEvent::CtrlChar(b.to_ascii_lowercase()));
            }
        }
        return Some(KeyEvent::Char(ch));
    }

    let table = map_normal(shifted);
    let other = map_normal(!shifted);
    if (sc as usize) >= table.len() || (sc as usize) >= other.len() {
        return Some(KeyEvent::Unknown);
    }

    let ch = table[sc as usize];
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

/// Ctrl 当前是否按下(kbdout 用它把 Ctrl+方向键编码成 `\x1b[1;5C/D`，
/// 这样终端模拟器能区分"切标签"和 shell 里的普通方向键)。
pub fn ctrl_down() -> bool {
    CTRL.load(Ordering::Relaxed)
}
