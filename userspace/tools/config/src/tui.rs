//! 全屏 TUI 底座：alternate screen + raw termios + 方向键/数字/Enter。
//!
//! 约束：
//! - 只依赖 libc；不引入 ncurses/termion；
//! - 每次重绘用一个 String 整帧写出，避免 UTF-8 多字节被拆到多次 write；
//! - Drop 时恢复 termios 与主屏幕，异常退出也不留下烂终端。

use std::io::Write;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Up,
    Down,
    Left,
    Right,
    Enter,
    Esc,
    Backspace,
    CtrlC,
    Char(char),
    Other,
}

pub struct Tui {
    saved: libc::termios,
    active: bool,
    cols: usize,
    rows: usize,
}

impl Tui {
    pub fn enter() -> Option<Tui> {
        if unsafe { libc::isatty(0) } == 0 || unsafe { libc::isatty(1) } == 0 {
            return None;
        }
        let mut saved: libc::termios = unsafe { core::mem::zeroed() };
        if unsafe { libc::ioctl(0, 0x5401 as _, &mut saved as *mut _ as *mut libc::c_void) } < 0 {
            return None;
        }
        let mut raw = saved;
        raw.c_lflag &= !(libc::ICANON | libc::ECHO | libc::ISIG);
        raw.c_cc[libc::VMIN as usize] = 1;
        raw.c_cc[libc::VTIME as usize] = 0;
        if unsafe { libc::ioctl(0, 0x5402 as _, &raw as *const _ as *const libc::c_void) } < 0 {
            return None;
        }
        let (cols, rows) = terminal_size();
        let tui = Tui { saved, active: true, cols, rows };
        tui.raw("\x1b[?1049h\x1b[?25l\x1b[2J\x1b[H");
        Some(tui)
    }

    pub fn cols(&self) -> usize {
        self.cols
    }

    pub fn rows(&self) -> usize {
        self.rows
    }

    pub fn leave(&mut self) {
        if !self.active {
            return;
        }
        self.raw("\x1b[0m\x1b[?25h\x1b[?1049l");
        unsafe {
            let _ = libc::ioctl(0, 0x5402 as _, &self.saved as *const _ as *const libc::c_void);
        }
        self.active = false;
    }

    fn raw(&self, text: &str) {
        let mut out = std::io::stdout();
        let _ = out.write_all(text.as_bytes());
        let _ = out.flush();
    }

    /// 画一整帧：内容区 + 底部常驻菜单栏 + 底部状态栏。
    /// `italic` 中的行号对应“已修改但未保存”的项，渲染为斜体。
    pub fn frame(
        &self,
        lines: &[String],
        selected: Option<usize>,
        italic: &[usize],
        menu: &str,
        status: &str,
    ) {
        let mut out = String::with_capacity(4096);
        // 关自动换行；不铺全局背景色，保持终端默认底色。
        out.push_str("\x1b[?7l\x1b[2J\x1b[H");
        let rows = self.rows.max(6);
        let cols = self.cols.max(20);
        let content_rows = rows.saturating_sub(1);
        for (index, line) in lines.iter().enumerate().take(content_rows) {
            let focused = Some(index) == selected;
            let staged = italic.binary_search(&index).is_ok();
            if focused {
                out.push_str("\x1b[7m");
            }
            if staged {
                out.push_str("\x1b[3m");
            }
            let rendered = if focused { mark_selected(line) } else { line.clone() };
            out.push_str(&crate::truncate(&rendered, cols));
            if focused || staged {
                out.push_str("\x1b[0m");
            }
            out.push_str("\r\n");
        }

        // 唯一一条底栏：左侧键位，右侧上下文；editor 同款深蓝底 + 白字。
        out.push_str(&format!("\x1b[{};1H", rows));
        out.push_str("\x1b[48;2;32;40;64;97m");
        out.push_str(&bar_two(menu, status, cols));
        out.push_str("\x1b[0m\x1b[?7h");
        self.raw(&out);
    }

    /// 底部栏单行输入：Enter 确认，Esc 取消，Backspace 删除。
    pub fn prompt(&self, label: &str, initial: &str) -> Option<String> {
        let mut value = initial.to_string();
        loop {
            let text = format!("  {}: {}█", label, value);
            self.draw_bar(&text);
            match self.read_key() {
                Key::Enter => return Some(value),
                Key::Esc | Key::CtrlC => return None,
                Key::Backspace => {
                    value.pop();
                }
                Key::Char(ch) => value.push(ch),
                _ => {}
            }
        }
    }

    /// 底部栏确认：只接受 y/Y；Enter 视为默认 No。
    pub fn confirm(&self, text: &str) -> bool {
        self.draw_bar(&format!("  {} [y/N]", text));
        matches!(self.read_key(), Key::Char('y') | Key::Char('Y'))
    }

    fn draw_bar(&self, text: &str) {
        let rows = self.rows.max(6);
        let cols = self.cols.max(20);
        let mut out = String::with_capacity(cols * 2);
        out.push_str(&format!("\x1b[{};1H", rows));
        out.push_str("\x1b[48;2;32;40;64;97m");
        out.push_str(&bar_two(text, "", cols));
        out.push_str("\x1b[0m");
        self.raw(&out);
    }

    pub fn read_key(&self) -> Key {
        let Some(first) = read_byte() else {
            return Key::Other;
        };
        match first {
            0x03 => Key::CtrlC,
            b'\r' | b'\n' => Key::Enter,
            0x7f | 0x08 => Key::Backspace,
            0x1b => read_escape(),
            b if b < 0x80 => Key::Char(b as char),
            b => read_utf8(b),
        }
    }
}

impl Drop for Tui {
    fn drop(&mut self) {
        self.leave();
    }
}

/// 选中行：整行反显，并把第一个前导空格换成 `▸`，不改变行宽。
fn mark_selected(line: &str) -> String {
    let mut out = String::with_capacity(line.len() + 4);
    out.push('>');
    out.push_str(line.strip_prefix(' ').unwrap_or(line));
    out
}

/// 底栏：左键位、右上下文，中间补空格到整行宽度。
fn bar_two(left: &str, right: &str, cols: usize) -> String {
    let left_width = crate::width(left);
    let right_width = crate::width(right);
    if left_width + right_width + 1 >= cols {
        let available = cols.saturating_sub(right_width + 1);
        let clipped = crate::truncate(left, available);
        let mut out = String::with_capacity(cols);
        out.push_str(&clipped);
        let used = crate::width(&clipped) + right_width;
        if used < cols {
            out.push_str(&" ".repeat(cols - used));
        }
        out.push_str(right);
        return out;
    }
    let pad = cols - left_width - right_width;
    let mut out = String::with_capacity(cols);
    out.push_str(left);
    out.push_str(&" ".repeat(pad));
    out.push_str(right);
    out
}

fn terminal_size() -> (usize, usize) {
    let mut ws: libc::winsize = unsafe { core::mem::zeroed() };
    if unsafe { libc::ioctl(1, libc::TIOCGWINSZ as _, &mut ws as *mut _ as *mut libc::c_void) } == 0
        && ws.ws_col > 0
        && ws.ws_row > 0
    {
        (ws.ws_col as usize, ws.ws_row as usize)
    } else {
        (80, 24)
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
    let mut pfd = libc::pollfd { fd: 0, events: libc::POLLIN, revents: 0 };
    let ready = unsafe { libc::poll(&mut pfd, 1, 30) };
    if ready <= 0 {
        return Key::Esc;
    }
    let Some(second) = read_byte() else { return Key::Esc; };
    if second != b'[' {
        return Key::Esc;
    }
    let Some(third) = read_byte() else { return Key::Esc; };
    match third {
        b'A' => Key::Up,
        b'B' => Key::Down,
        b'C' => Key::Right,
        b'D' => Key::Left,
        _ => Key::Other,
    }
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
        let Some(next) = read_byte() else { return Key::Other; };
        *slot = next;
    }
    let text = std::str::from_utf8(&bytes[..need + 1]).ok();
    text.and_then(|s| s.chars().next()).map(Key::Char).unwrap_or(Key::Other)
}
