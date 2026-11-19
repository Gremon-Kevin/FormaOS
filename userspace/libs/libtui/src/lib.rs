//! 全屏 TUI 基础设施：alternate screen + raw termios + 键盘/鼠标事件。
//!
//! 所有全屏 TUI 程序共用这里的终端进入/退出、按键解析和鼠标解析：
//! - `?1049h` 期间自动开启 `?1002h` + `?1006h`（SGR 鼠标点击/拖动）；
//! - 鼠标事件统一为 `Key::Mouse`（0 基单元格坐标）；
//! - `Button`/`hit`/`buttons` 提供底栏按钮的渲染位置与命中测试。

use std::io::Write;

pub mod i18n;
pub mod table;
pub use table::{Align, ColWidth, Column, Row, Table, TableRender};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MouseEvent {
    /// 0 基单元格列/行。
    pub x: usize,
    pub y: usize,
    /// 0=左,1=中,2=右。
    pub button: u8,
    pub release: bool,
    /// >0 滚轮上，<0 滚轮下。
    pub wheel: i8,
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
    Delete,
    PageUp,
    PageDown,
    CtrlC,
    Ctrl(u8),
    Char(char),
    Mouse(MouseEvent),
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
        tui.raw("\x1b[?1049h\x1b[?25l\x1b[2J\x1b[H\x1b[?1002h\x1b[?1006h");
        Some(tui)
    }

    pub fn cols(&self) -> usize {
        self.cols
    }

    pub fn rows(&self) -> usize {
        self.rows
    }

    /// 用控制台真实网格覆盖 ioctl 回退值（QEMU/串口终端常报 80x24）。
    pub fn resize(&mut self, cols: usize, rows: usize) {
        if cols >= 20 && rows >= 6 {
            self.cols = cols;
            self.rows = rows;
        }
    }

    pub fn leave(&mut self) {
        if !self.active {
            return;
        }
        self.raw("\x1b[?1002l\x1b[?1006l\x1b[0m\x1b[?25h\x1b[?1049l");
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
            out.push_str(&truncate(&rendered, cols));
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

    /// 模态确认框：Yes/No 按钮，方向键/鼠标选择，Enter 确认，Esc 取消。
    /// 默认选中 No；`title`/`message` 由调用者本地化。
    pub fn confirm_dialog(&self, title: &str, message: &str) -> bool {
        let cols = self.cols.max(24);
        let rows = self.rows.max(8);
        let text_w = width(title).max(width(message)).clamp(12, cols.saturating_sub(10));
        let box_w = text_w + 6;
        let box_h = 6usize;
        let x = (cols - box_w) / 2;
        let y = (rows - box_h) / 2;
        let yes = "[ Yes ]";
        let no = "[ No ]";
        let gap = 2usize;
        let buttons_w = width(yes) + gap + width(no);
        let bx = x + (box_w.saturating_sub(buttons_w)) / 2;
        let by = y + box_h - 2;
        let mut selected = 1usize; // 默认 No
        loop {
            let mut out = String::new();
            let line = |row: usize, text: &str| {
                format!("\x1b[{};{}H{}\x1b[0m", row + 1, x + 1, text)
            };
            out.push_str(&format!("\x1b[{};{}H┌", y + 1, x + 1));
            out.push_str(&"─".repeat(box_w.saturating_sub(2)));
            out.push_str("┐");
            out.push_str(&format!("\x1b[{};{}H│", y + 2, x + 1));
            out.push_str(&" ".repeat(box_w.saturating_sub(2)));
            out.push_str("│");
            out.push_str(&line(y + 1, &format!("│ {}", pad_to(&truncate(title, text_w), text_w))));
            out.push_str(&line(y + 2, &format!("│ {}", pad_to(&truncate(message, text_w), text_w))));
            // 空行 + 分隔
            out.push_str(&line(y + 3, &format!("│ {}", " ".repeat(text_w))));
            out.push_str(&line(y + 4, &format!("│ {}", " ".repeat(text_w))));
            // 按钮行（整行反显选中项）
            let yes_text = if selected == 0 {
                format!("\x1b[7m{yes}\x1b[27m")
            } else {
                yes.to_string()
            };
            let no_text = if selected == 1 {
                format!("\x1b[7m{no}\x1b[27m")
            } else {
                no.to_string()
            };
            let pad = box_w
                .saturating_sub(4)
                .saturating_sub(width(yes) + gap + width(no));
            let buttons = format!("{}{}{}{}", yes_text, " ".repeat(gap), no_text, " ".repeat(pad));
            out.push_str(&line(by, &format!("│ {} │", buttons)));
            out.push_str(&format!("\x1b[{};{}H└", y + box_h - 1, x + 1));
            out.push_str(&"─".repeat(box_w.saturating_sub(2)));
            out.push('┘');
            out.push_str("\x1b[0m");
            self.raw(&out);
            match self.read_key() {
                Key::Left | Key::Right | Key::Char('\t') => selected ^= 1,
                Key::Enter => return selected == 0,
                Key::Esc | Key::CtrlC => return false,
                Key::Char('y') | Key::Char('Y') => return true,
                Key::Char('n') | Key::Char('N') => return false,
                Key::Mouse(event) if !event.release && event.wheel == 0 => {
                    if event.y == by {
                        if event.x >= bx && event.x < bx + width(yes) {
                            return true;
                        }
                        if event.x >= bx + width(yes) + gap
                            && event.x < bx + width(yes) + gap + width(no)
                        {
                            return false;
                        }
                    }
                }
                _ => {}
            }
        }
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
            b @ 0x01..=0x1a => Key::Ctrl(b - 1 + b'a'),
            b @ 0x1c..=0x1f => Key::Ctrl(b + 0x40),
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
    let left_width = width(left);
    let right_width = width(right);
    if left_width + right_width + 1 >= cols {
        let available = cols.saturating_sub(right_width + 1);
        let clipped = truncate(left, available);
        let mut out = String::with_capacity(cols);
        out.push_str(&clipped);
        let used = width(&clipped) + right_width;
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
        b'H' => Key::Home,
        b'F' => Key::End,
        b'3' | b'5' | b'6' => {
            let final_byte = read_byte();
            match (third, final_byte) {
                (b'3', Some(b'~')) => Key::Delete,
                (b'5', Some(b'~')) => Key::PageUp,
                (b'6', Some(b'~')) => Key::PageDown,
                _ => Key::Other,
            }
        }
        b'<' => read_sgr_mouse(),
        _ => {
            // 吞掉其余 CSI/OSC 应答，避免残留字节污染下一次按键。
            consume_csi();
            Key::Other
        }
    }
}

/// SGR 鼠标：`ESC [ < b ; x ; y M|m`（x/y 1 基）。
fn read_sgr_mouse() -> Key {
    let mut nums = [0usize; 3];
    let mut index = 0usize;
    let mut digit = 0usize;
    let mut have_digit = false;
    loop {
        let Some(byte) = read_byte() else { return Key::Other; };
        match byte {
            b'0'..=b'9' => {
                digit = digit.saturating_mul(10).saturating_add((byte - b'0') as usize);
                have_digit = true;
            }
            b';' => {
                if index < nums.len() {
                    nums[index] = digit;
                    index += 1;
                }
                digit = 0;
                have_digit = false;
            }
            b'M' | b'm' => {
                if index < nums.len() {
                    nums[index] = digit;
                }
                let wheel = match nums[0] & 0x41 {
                    0x40 => 1,
                    0x41 => -1,
                    _ => 0,
                };
                return Key::Mouse(MouseEvent {
                    x: nums[1].saturating_sub(1),
                    y: nums[2].saturating_sub(1),
                    button: (nums[0] & 3) as u8,
                    release: byte == b'm',
                    wheel,
                });
            }
            _ => return Key::Other,
        }
        if !have_digit && byte != b';' && byte != b'M' && byte != b'm' {
            return Key::Other;
        }
    }
}

fn consume_csi() {
    loop {
        let Some(byte) = read_byte() else { return; };
        if (b'@'..=b'~').contains(&byte) {
            return;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Button {
    /// 0 基显示列。
    pub start: usize,
    pub end: usize,
    pub key: Key,
}

/// 在已渲染的底栏文本里定位按钮标签；标签不存在则跳过。
pub fn buttons(text: &str, specs: &[(&str, Key)]) -> Vec<Button> {
    let mut out = Vec::new();
    for (label, key) in specs {
        if let Some(offset) = text.find(label) {
            let start = width(&text[..offset]);
            out.push(Button {
                start,
                end: start + width(label),
                key: *key,
            });
        }
    }
    out
}

pub fn hit(buttons: &[Button], x: usize) -> Option<Key> {
    buttons
        .iter()
        .find(|button| x >= button.start && x < button.end)
        .map(|button| button.key)
}

pub fn width(text: &str) -> usize {
    text.chars().map(char_width).sum()
}

fn pad_to(text: &str, target: usize) -> String {
    let used = width(text);
    format!("{}{}", text, " ".repeat(target.saturating_sub(used)))
}

pub fn char_width(ch: char) -> usize {
    let c = ch as u32;
    if c == 0 {
        return 0;
    }
    if (0x0300..=0x036f).contains(&c) {
        return 0;
    }
    if (0x1100..=0x115f).contains(&c)
        || (0x2e80..=0xa4cf).contains(&c)
        || (0xac00..=0xd7a3).contains(&c)
        || (0xf900..=0xfaff).contains(&c)
        || (0xfe30..=0xfe4f).contains(&c)
        || (0xff00..=0xff60).contains(&c)
        || (0xffe0..=0xffe6).contains(&c)
        || (0x1f300..=0x1f64f).contains(&c)
        || (0x1f900..=0x1f9ff).contains(&c)
    {
        2
    } else {
        1
    }
}

/// ANSI 感知的截断：转义序列原样保留、不占宽度。
pub fn truncate(text: &str, target: usize) -> String {
    let mut out = String::new();
    let mut used = 0usize;
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            out.push(ch);
            if chars.peek() == Some(&'[') {
                out.push(chars.next().unwrap());
                while let Some(next) = chars.next() {
                    out.push(next);
                    if ('@'..='~').contains(&next) {
                        break;
                    }
                }
            }
            continue;
        }
        let w = char_width(ch);
        if used + w > target {
            break;
        }
        out.push(ch);
        used += w;
    }
    out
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
