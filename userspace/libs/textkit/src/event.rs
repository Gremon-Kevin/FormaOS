//! 键盘、鼠标与滚轮事件解析（SGR 1006：`ESC [ < b ; x ; y M|m`）。

use core::sync::atomic::{AtomicBool, Ordering};

static INTERRUPTED: AtomicBool = AtomicBool::new(false);

extern "C" fn on_sigint(_: libc::c_int) {
    INTERRUPTED.store(true, Ordering::SeqCst);
}

/// 即使 tty 行规程仍把 ^C 变成 SIGINT，也让 TUI 能把这次按键当成
/// `Key::CtrlC` 处理，而不是被默认信号处理直接杀掉（那样不会恢复屏幕）。
pub fn install_interrupt_handler() {
    unsafe {
        libc::signal(libc::SIGINT, on_sigint as libc::sig_t);
    }
}

fn take_interrupt() -> bool {
    INTERRUPTED.swap(false, Ordering::SeqCst)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseKind {
    Press,
    Release,
    Drag,
    Move,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MouseEvent {
    pub x: usize,
    pub y: usize,
    pub button: u8,
    pub kind: MouseKind,
    pub wheel: i8,
    pub shift: bool,
    pub alt: bool,
    pub ctrl: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Up,
    Down,
    Left,
    Right,
    Enter,
    Esc,
    Backspace,
    Home,
    End,
    Insert,
    Delete,
    PageUp,
    PageDown,
    Tab,
    BackTab,
    F(u8),
    CtrlC,
    Ctrl(u8),
    Alt(char),
    Char(char),
    Mouse(MouseEvent),
    Other,
}

impl Key {
    pub fn is_tab(self) -> bool {
        matches!(self, Key::Tab | Key::Ctrl(b'i'))
    }

    /// 返回上一层：`Esc` / `Backspace` / `←`（0009 起 `←` 只做层级）。
    pub fn is_back(self) -> bool {
        matches!(self, Key::Esc | Key::Backspace | Key::Left)
    }

    /// 主动作。`Space` 自 0009 起不再是 `Enter` 的别名。
    pub fn is_enter(self) -> bool {
        matches!(self, Key::Enter)
    }

    /// 退出程序：`q` 自 0008 起不再退出。
    pub fn is_quit(self) -> bool {
        matches!(self, Key::CtrlC)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Key(Key),
    Resize,
    Tick,
    Unknown,
}

pub fn read(timeout_ms: Option<i32>) -> Option<Event> {
    if take_interrupt() {
        return Some(Event::Key(Key::CtrlC));
    }
    if !poll_in(timeout_ms) {
        if take_interrupt() {
            return Some(Event::Key(Key::CtrlC));
        }
        return None;
    }
    read_key().map(Event::Key)
}

pub fn read_key() -> Option<Key> {
    let first = read_byte()?;
    Some(match first {
        0x03 => Key::CtrlC,
        b'\r' | b'\n' => Key::Enter,
        b'\t' => Key::Tab,
        0x7f | 0x08 => Key::Backspace,
        0x1b => read_escape(),
        0x00 => Key::Ctrl(b' '),
        b @ 0x01..=0x1a => Key::Ctrl(b - 1 + b'a'),
        b @ 0x1c..=0x1f => Key::Ctrl(b + 0x40),
        b if b < 0x80 => Key::Char(b as char),
        b => read_utf8(b),
    })
}

pub fn poll_in(timeout_ms: Option<i32>) -> bool {
    let mut pfd = libc::pollfd { fd: 0, events: libc::POLLIN, revents: 0 };
    let timeout = timeout_ms.unwrap_or(-1);
    loop {
        let ready = unsafe { libc::poll(&mut pfd, 1, timeout) };
        if ready > 0 {
            return pfd.revents & libc::POLLIN != 0;
        }
        if ready == 0 {
            return false;
        }
        let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
        if errno != 4 {
            return false;
        }
        if INTERRUPTED.load(Ordering::SeqCst) {
            return false;
        }
    }
}

fn read_byte() -> Option<u8> {
    let mut byte = [0u8; 1];
    loop {
        let n = unsafe { libc::read(0, byte.as_mut_ptr() as *mut libc::c_void, 1) };
        if n == 1 {
            return Some(byte[0]);
        }
        if n == 0 {
            return None;
        }
        let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
        if errno != 4 {
            return None;
        }
    }
}

fn read_escape() -> Key {
    if !poll_in(Some(40)) {
        return Key::Esc;
    }
    let Some(second) = read_byte() else {
        return Key::Esc;
    };
    match second {
        b'[' => read_csi(),
        b'O' => read_ss3(),
        b if b.is_ascii_graphic() || b == b' ' => Key::Alt(b as char),
        0x1b => Key::Esc,
        _ => Key::Other,
    }
}

fn read_csi() -> Key {
    let mut params = String::new();
    let final_byte;
    loop {
        let Some(byte) = read_byte() else {
            return Key::Other;
        };
        if (b'@'..=b'~').contains(&byte) {
            final_byte = byte;
            break;
        }
        if params.len() < 32 {
            params.push(byte as char);
        }
    }
    if params.starts_with('<') && (final_byte == b'M' || final_byte == b'm') {
        return read_sgr_mouse(&params[1..], final_byte == b'm');
    }
    let first = params
        .split(';')
        .next()
        .and_then(|part| part.parse::<u32>().ok())
        .unwrap_or(0);
    match final_byte {
        b'A' => Key::Up,
        b'B' => Key::Down,
        b'C' => Key::Right,
        b'D' => Key::Left,
        b'H' => Key::Home,
        b'F' => Key::End,
        b'Z' => Key::BackTab,
        b'~' => match first {
            1 | 7 => Key::Home,
            2 => Key::Insert,
            3 => Key::Delete,
            4 | 8 => Key::End,
            5 => Key::PageUp,
            6 => Key::PageDown,
            11 => Key::F(1),
            12 => Key::F(2),
            13 => Key::F(3),
            14 => Key::F(4),
            15 => Key::F(5),
            17 => Key::F(6),
            18 => Key::F(7),
            19 => Key::F(8),
            20 => Key::F(9),
            21 => Key::F(10),
            23 => Key::F(11),
            24 => Key::F(12),
            _ => Key::Other,
        },
        _ => Key::Other,
    }
}

fn read_ss3() -> Key {
    match read_byte() {
        Some(b'A') => Key::Up,
        Some(b'B') => Key::Down,
        Some(b'C') => Key::Right,
        Some(b'D') => Key::Left,
        Some(b'H') => Key::Home,
        Some(b'F') => Key::End,
        Some(b'P') => Key::F(1),
        Some(b'Q') => Key::F(2),
        Some(b'R') => Key::F(3),
        Some(b'S') => Key::F(4),
        _ => Key::Other,
    }
}

fn read_sgr_mouse(params: &str, release: bool) -> Key {
    let mut nums = [0usize; 3];
    let mut index = 0usize;
    for part in params.split(';') {
        if index < nums.len() {
            nums[index] = part.parse().unwrap_or(0);
            index += 1;
        }
    }
    let bits = nums[0];
    let wheel = match bits & 0x41 {
        0x40 => 1,
        0x41 => -1,
        _ => 0,
    };
    let motion = bits & 0x20 != 0;
    let kind = if release {
        MouseKind::Release
    } else if wheel != 0 {
        MouseKind::Press
    } else if motion {
        if bits & 3 == 3 { MouseKind::Move } else { MouseKind::Drag }
    } else {
        MouseKind::Press
    };
    Key::Mouse(MouseEvent {
        x: nums[1].saturating_sub(1),
        y: nums[2].saturating_sub(1),
        button: (bits & 3) as u8,
        kind,
        wheel,
        shift: bits & 4 != 0,
        alt: bits & 8 != 0,
        ctrl: bits & 16 != 0,
    })
}

fn read_utf8(first: u8) -> Key {
    let need = if first & 0b1110_0000 == 0b1100_0000 {
        1
    } else if first & 0b1111_0000 == 0b1110_0000 {
        2
    } else if first & 0b1111_1000 == 0b1111_0000 {
        3
    } else {
        return Key::Other;
    };
    let mut bytes = [0u8; 4];
    bytes[0] = first;
    for slot in bytes.iter_mut().skip(1).take(need) {
        let Some(next) = read_byte() else {
            return Key::Other;
        };
        *slot = next;
    }
    std::str::from_utf8(&bytes[..need + 1])
        .ok()
        .and_then(|text| text.chars().next())
        .map(Key::Char)
        .unwrap_or(Key::Other)
}
