#![feature(restricted_std)]


// userspace/edit/src/main.rs  ?全屏文本编辑 ?//
// 控制键：
//   方向 ?       移动光标
//   Ctrl-S        保存文件
//   Ctrl-Q        退出（有未保存修改时需按两次）
//   Ctrl-K        删除当前 ?//   Home/End      行首/行尾
//   Backspace     删除光标前字 ?//   Delete        删除光标处字 ?//   Enter         换行

use std::vec::Vec;
use libc;

// -----------------------------------------------------------------------
// VT100 / ANSI 终端控制序列
// -----------------------------------------------------------------------
fn tty_write(s: &[u8]) { unsafe { libc::write(1 as i32, (s).as_ptr() as *const libc::c_void, (s).len() as usize) }; }

fn tty_clear()        { tty_write(b"\x1b[2J"); }
fn tty_cursor_home()  { tty_write(b"\x1b[H"); }
fn tty_cursor_hide()  { tty_write(b"\x1b[?25l"); }
fn tty_cursor_show()  { tty_write(b"\x1b[?25h"); }
fn tty_clear_line()   { tty_write(b"\x1b[2K"); }
fn tty_bold()         { tty_write(b"\x1b[1m"); }
fn tty_dim()          { tty_write(b"\x1b[2m"); }
fn tty_reset_attr()   { tty_write(b"\x1b[0m"); }
fn tty_fg_green()     { tty_write(b"\x1b[32m"); }
fn tty_fg_red()       { tty_write(b"\x1b[31m"); }

// 进入/退出备用屏幕（保存/恢复 shell 主屏幕，退出后不残留编辑器画面）。
fn tty_enter_alt()    { tty_write(b"\x1b[?1049h"); }
fn tty_exit_alt()     { tty_write(b"\x1b[?1049l"); }

// 全屏编辑器必须自己接管行规程：默认的 ICANON 会把按键攒到回车才交付，
// Ctrl-S/Ctrl-Q/方向键全都到不了这里（现象：输入没反应、Ctrl-Q 退不出）。
// 进入 raw 模式（cfmakeraw：关 ICANON/ECHO/ISIG，VMIN=1/VTIME=0），退出时
// 原样还原，避免把 shell 的终端留在 raw 状态。
fn tty_raw_mode() -> Option<libc::termios> {
    let mut saved: libc::termios = unsafe { core::mem::zeroed() };
    if unsafe { libc::tcgetattr(0, &mut saved) } != 0 {
        return None;
    }
    let mut raw = saved;
    unsafe { libc::cfmakeraw(&mut raw) };
    if unsafe { libc::tcsetattr(0, libc::TCSANOW, &raw) } != 0 {
        return None;
    }
    Some(saved)
}

fn tty_restore_mode(saved: &Option<libc::termios>) {
    if let Some(t) = saved {
        unsafe { libc::tcsetattr(0, libc::TCSANOW, t) };
    }
}

// OSC 2：设置窗口标题为文件名。
fn tty_set_title(name: &[u8]) {
    tty_write(b"\x1b]2;");
    tty_write(name);
    tty_write(b"\x07");
}

// 真彩深蓝底 + 白字（现代状态栏）。
fn tty_status_colors() { tty_write(b"\x1b[48;2;32;40;64;97m"); }

fn tty_move(row: usize, col: usize) {
    let mut buf = [0u8; 24];
    let n = write_esc_pos(&mut buf, row, col);
    tty_write(&buf[..n]);
}

fn write_esc_pos(buf: &mut [u8], row: usize, col: usize) -> usize {
    buf[0] = b'\x1b'; buf[1] = b'[';
    let mut n = 2;
    n += u32_to_dec(row as u32, &mut buf[n..]);
    buf[n] = b';'; n += 1;
    n += u32_to_dec(col as u32, &mut buf[n..]);
    buf[n] = b'H'; n += 1;
    n
}

fn u32_to_dec(mut v: u32, buf: &mut [u8]) -> usize {
    if v == 0 { buf[0] = b'0'; return 1; }
    let mut tmp = [0u8; 10];
    let mut i = 0usize;
    while v > 0 { tmp[i] = b'0' + (v % 10) as u8; v /= 10; i += 1; }
    for j in 0..i { buf[j] = tmp[i - 1 - j]; }
    i
}

// -----------------------------------------------------------------------
// 终端尺寸
// -----------------------------------------------------------------------
const TERM_COLS: usize = 80;
const TERM_ROWS: usize = 24;
const EDIT_ROWS: usize = TERM_ROWS - 2;
// 行号槽宽度（右对齐行号 + 一个空格），正文区从其后开始。
const GUTTER_W: usize = 4;
const TEXT_COLS: usize = TERM_COLS - GUTTER_W;

// -----------------------------------------------------------------------
// 编辑器状 ?// -----------------------------------------------------------------------
struct Editor {
    lines:    Vec<Vec<u8>>,
    cy:       usize,
    cx:       usize,
    row_off:  usize,
    col_off:  usize,
    dirty:    bool,
    filename: Vec<u8>,
    msg:      [u8; 80],
    msg_len:  usize,
    // 消息着色：0=普通，1=成功(绿)，2=错误(红)
    msg_kind: u8,
}

impl Editor {
    fn new() -> Self {
        Editor {
            lines:    Vec::new(),
            cy:       0,
            cx:       0,
            row_off:  0,
            col_off:  0,
            dirty:    false,
            filename: Vec::new(),
            msg:      [0u8; 80],
            msg_len:  0,
            msg_kind: 0,
        }
    }

    fn set_msg(&mut self, s: &[u8]) {
        self.msg_kind = 0;
        let n = s.len().min(79);
        self.msg[..n].copy_from_slice(&s[..n]);
        self.msg_len = n;
    }
    fn set_msg_ok(&mut self, s: &[u8]) {
        self.set_msg(s);
        self.msg_kind = 1;
    }
    fn set_msg_err(&mut self, s: &[u8]) {
        self.set_msg(s);
        self.msg_kind = 2;
    }

    fn num_lines(&self) -> usize { self.lines.len().max(1) }

    fn cur_line_len(&self) -> usize {
        if self.lines.is_empty() { 0 } else { self.lines[self.cy].len() }
    }

    fn clamp_cx(&mut self) {
        let max = self.cur_line_len();
        if self.cx > max { self.cx = max; }
    }

    // -----------------------------------------------------------------------
    // 文件操作
    // -----------------------------------------------------------------------
    fn load(&mut self, path: &[u8]) {
        let mut pb = [0u8; 256];
        let n = path.len().min(255);
        pb[..n].copy_from_slice(&path[..n]);
        pb[n] = 0;

        self.filename.clear();
        for &b in &pb[..n + 1] { self.filename.push(b); }

        let fd = unsafe { libc::open((&pb).as_ptr() as *const libc::c_char, 0 as libc::c_int, 0) };
        if fd < 0 {
            self.lines.push(Vec::new());
            self.set_msg(b"New file");
            return;
        }

        let mut raw: Vec<u8> = Vec::new();
        let mut buf = [0u8; 512];
        loop {
            let r = unsafe { libc::read(fd as u32 as i32, (&mut buf).as_mut_ptr() as *mut libc::c_void, (&mut buf).len() as usize) };
            if r <= 0 { break; }
            for &b in &buf[..r as usize] { raw.push(b); }
        }
        unsafe { libc::close(fd as u32 as i32) };

        let mut line: Vec<u8> = Vec::new();
        for &b in &raw {
            if b == b'\n' {
                self.lines.push(line);
                line = Vec::new();
            } else {
                line.push(b);
            }
        }
        if !line.is_empty() || self.lines.is_empty() {
            self.lines.push(line);
        }
        self.set_msg(b"Ctrl-S save  Ctrl-Q quit  Ctrl-K del-line");
    }

    fn save(&mut self) {
        if self.filename.is_empty() { self.set_msg(b"No filename"); return; }
        let flags = libc::O_WRONLY | libc::O_CREAT | libc::O_TRUNC;
        let fd = unsafe { libc::open((&self.filename).as_ptr() as *const libc::c_char, flags as libc::c_int, 0) };
        if fd < 0 { self.set_msg_err(b"Save failed"); return; }
        for (i, line) in self.lines.iter().enumerate() {
            unsafe { libc::write(fd as u32 as i32, (line).as_ptr() as *const libc::c_void, (line).len() as usize) };
            if i + 1 < self.lines.len() { unsafe { libc::write(fd as u32 as i32, (b"\n").as_ptr() as *const libc::c_void, (b"\n").len() as usize) }; }
        }
        unsafe { libc::close(fd as u32 as i32) };
        self.dirty = false;
        self.set_msg_ok(b"Saved");
    }

    // -----------------------------------------------------------------------
    // 光标移动
    // -----------------------------------------------------------------------
    fn move_up(&mut self) {
        if self.cy > 0 { self.cy -= 1; self.clamp_cx(); }
    }
    fn move_down(&mut self) {
        if self.cy + 1 < self.num_lines() { self.cy += 1; self.clamp_cx(); }
    }
    fn move_left(&mut self) {
        if self.cx > 0 {
            self.cx -= 1;
        } else if self.cy > 0 {
            self.cy -= 1;
            self.cx = self.cur_line_len();
        }
    }
    fn move_right(&mut self) {
        if self.cx < self.cur_line_len() {
            self.cx += 1;
        } else if self.cy + 1 < self.num_lines() {
            self.cy += 1; self.cx = 0;
        }
    }
    fn move_home(&mut self)  { self.cx = 0; }
    fn move_end(&mut self)   { self.cx = self.cur_line_len(); }
    fn page_up(&mut self) {
        let s = EDIT_ROWS;
        self.cy = self.cy.saturating_sub(s);
        self.clamp_cx();
    }
    fn page_down(&mut self) {
        let max = self.num_lines().saturating_sub(1);
        self.cy = (self.cy + EDIT_ROWS).min(max);
        self.clamp_cx();
    }

    // -----------------------------------------------------------------------
    // 编辑操作
    // -----------------------------------------------------------------------
    fn insert_char(&mut self, c: u8) {
        if self.lines.is_empty() { self.lines.push(Vec::new()); }
        let cx = self.cx;
        self.lines[self.cy].insert(cx, c);
        self.cx += 1;
        self.dirty = true;
    }

    fn insert_newline(&mut self) {
        if self.lines.is_empty() { self.lines.push(Vec::new()); }
        let cx = self.cx;
        let rest: Vec<u8> = self.lines[self.cy][cx..].to_vec();
        self.lines[self.cy].truncate(cx);
        self.cy += 1;
        self.lines.insert(self.cy, rest);
        self.cx = 0;
        self.dirty = true;
    }

    fn backspace(&mut self) {
        if self.lines.is_empty() { return; }
        if self.cx > 0 {
            let cx = self.cx;
            self.lines[self.cy].remove(cx - 1);
            self.cx -= 1;
            self.dirty = true;
        } else if self.cy > 0 {
            let line = self.lines.remove(self.cy);
            self.cy -= 1;
            self.cx = self.lines[self.cy].len();
            for b in line { self.lines[self.cy].push(b); }
            self.dirty = true;
        }
    }

    fn delete_char(&mut self) {
        if self.lines.is_empty() { return; }
        let cx = self.cx;
        if cx < self.lines[self.cy].len() {
            self.lines[self.cy].remove(cx);
            self.dirty = true;
        } else if self.cy + 1 < self.lines.len() {
            let next = self.lines.remove(self.cy + 1);
            for b in next { self.lines[self.cy].push(b); }
            self.dirty = true;
        }
    }

    fn delete_line(&mut self) {
        if self.lines.len() <= 1 {
            if !self.lines.is_empty() { self.lines[0].clear(); }
            else { self.lines.push(Vec::new()); }
        } else {
            self.lines.remove(self.cy);
            if self.cy >= self.lines.len() { self.cy = self.lines.len() - 1; }
        }
        self.cx = 0;
        self.dirty = true;
    }

    // -----------------------------------------------------------------------
    // 渲染
    // -----------------------------------------------------------------------
    fn scroll(&mut self) {
        if self.cy < self.row_off { self.row_off = self.cy; }
        if self.cy >= self.row_off + EDIT_ROWS { self.row_off = self.cy - EDIT_ROWS + 1; }
        if self.cx < self.col_off { self.col_off = self.cx; }
        if self.cx >= self.col_off + TEXT_COLS { self.col_off = self.cx - TEXT_COLS + 1; }
    }

    fn render(&mut self) {
        self.scroll();
        tty_cursor_hide();
        tty_cursor_home();

        for screen_row in 0..EDIT_ROWS {
            let file_row = screen_row + self.row_off;
            tty_move(screen_row + 1, 1);
            tty_clear_line();

            // 行号槽：当前行 bold 高亮，其余 dim；右对齐，末格留空格分隔。
            if file_row == self.cy { tty_bold(); } else { tty_dim(); }
            let mut gbuf = [b' '; GUTTER_W];
            let mut nb = [0u8; 10];
            let nd = u32_to_dec((file_row + 1) as u32, &mut nb);
            let base = GUTTER_W - 1 - nd;
            for k in 0..nd { gbuf[base + k] = nb[k]; }
            tty_write(&gbuf);
            tty_reset_attr();

            // 正文从行号槽之后开始。
            tty_move(screen_row + 1, GUTTER_W + 1);
            if file_row < self.lines.len() {
                let line = &self.lines[file_row];
                let start = self.col_off.min(line.len());
                let end   = (start + TEXT_COLS).min(line.len());
                tty_write(&line[start..end]);
            } else {
                tty_dim();
                tty_write(b"~");
                tty_reset_attr();
            }
        }

        // 状态栏（第 EDIT_ROWS+1 行）：真彩深蓝底 + 白字
        tty_move(EDIT_ROWS + 1, 1);
        tty_status_colors(); tty_bold();
        let fname: &[u8] = if self.filename.is_empty() {
            b"[No Name]"
        } else {
            let n = self.filename.iter().position(|&b| b == 0).unwrap_or(self.filename.len());
            &self.filename[..n]
        };
        tty_write(fname);
        if self.dirty { tty_write(b" [+]"); }

        let mut rbuf = [0u8; 24];
        let mut rn = 0usize;
        rbuf[rn] = b' '; rn += 1;
        rn += u32_to_dec((self.cy + 1) as u32, &mut rbuf[rn..]);
        rbuf[rn] = b':'; rn += 1;
        rn += u32_to_dec((self.cx + 1) as u32, &mut rbuf[rn..]);
        let fname_len = fname.len() + if self.dirty { 4 } else { 0 };
        let pad = TERM_COLS.saturating_sub(fname_len + rn);
        for _ in 0..pad { tty_write(b" "); }
        tty_write(&rbuf[..rn]);
        tty_reset_attr();

        // 消息栏（第 EDIT_ROWS+2 行）：按类型着色
        tty_move(EDIT_ROWS + 2, 1);
        tty_clear_line();
        if self.msg_len > 0 {
            if self.msg_kind == 1 { tty_fg_green(); }
            else if self.msg_kind == 2 { tty_fg_red(); }
            tty_write(&self.msg[..self.msg_len]);
            tty_reset_attr();
        }

        // 移动光标到实际位置（正文列需加行号槽偏移）
        let cur_col = self.cx.saturating_sub(self.col_off) + 1 + GUTTER_W;
        let cur_row = self.cy.saturating_sub(self.row_off) + 1;
        tty_move(cur_row, cur_col);
        tty_cursor_show();
    }
}

// -----------------------------------------------------------------------
// 按键类型
// -----------------------------------------------------------------------
enum Key {
    Char(u8),
    Ctrl(u8),
    ArrowUp, ArrowDown, ArrowLeft, ArrowRight,
    Home, End, Delete, PageUp, PageDown,
    Enter, Backspace,
}

fn read_key() -> Key {
    loop {
        let mut buf = [0u8; 1];
        if unsafe { libc::read(0 as i32, (&mut buf).as_mut_ptr() as *mut libc::c_void, (&mut buf).len() as usize) } <= 0 { continue; }
        let c = buf[0];
        match c {
            b'\x1b' => {
                let mut b1 = [0u8; 1];
                let mut b2 = [0u8; 1];
                if unsafe { libc::read(0 as i32, (&mut b1).as_mut_ptr() as *mut libc::c_void, (&mut b1).len() as usize) } <= 0 { return Key::Ctrl(b'['); }
                if b1[0] != b'[' && b1[0] != b'O' { return Key::Ctrl(b'['); }
                if unsafe { libc::read(0 as i32, (&mut b2).as_mut_ptr() as *mut libc::c_void, (&mut b2).len() as usize) } <= 0 { return Key::Ctrl(b'['); }
                match b2[0] {
                    b'A' => return Key::ArrowUp,
                    b'B' => return Key::ArrowDown,
                    b'C' => return Key::ArrowRight,
                    b'D' => return Key::ArrowLeft,
                    b'H' => return Key::Home,
                    b'F' => return Key::End,
                    b'3' => { let mut x=[0u8;1]; let _=unsafe { libc::read(0 as i32, (&mut x).as_mut_ptr() as *mut libc::c_void, (&mut x).len() as usize) }; return Key::Delete; }
                    b'5' => { let mut x=[0u8;1]; let _=unsafe { libc::read(0 as i32, (&mut x).as_mut_ptr() as *mut libc::c_void, (&mut x).len() as usize) }; return Key::PageUp; }
                    b'6' => { let mut x=[0u8;1]; let _=unsafe { libc::read(0 as i32, (&mut x).as_mut_ptr() as *mut libc::c_void, (&mut x).len() as usize) }; return Key::PageDown; }
                    _    => return Key::Ctrl(b'['),
                }
            }
            b'\r' | b'\n' => return Key::Enter,
            8 | 127       => return Key::Backspace,
            1..=26        => return Key::Ctrl(c - 1 + b'a'),
            _             => return Key::Char(c),
        }
    }
}

// -----------------------------------------------------------------------
// main
// -----------------------------------------------------------------------
fn main() {
    let mut ed = Editor::new();

    if let Some(arg) = std::env::args().nth(1) {
        ed.load(arg.as_bytes());
    } else {
        ed.lines.push(Vec::new());
        ed.set_msg(b"Ctrl-S save  Ctrl-Q quit  Ctrl-K del-line");
    }

    // 进入备用屏幕（保存 shell 画面）并设置窗口标题。
    tty_enter_alt();
    tty_clear();
    let saved_tio = tty_raw_mode();
    let title_n = ed.filename.iter().position(|&b| b == 0).unwrap_or(ed.filename.len());
    if title_n > 0 { tty_set_title(&ed.filename[..title_n]); }
    ed.render();

    let mut want_quit = false;

    loop {
        let key = read_key();

        match key {
            Key::Ctrl(b'q') => {
                if ed.dirty && !want_quit {
                    want_quit = true;
                    ed.set_msg(b"Unsaved changes! Ctrl-Q again to quit.");
                    ed.render();
                    continue;
                }
                tty_reset_attr();
                tty_cursor_show();
                tty_set_title(b"FormaOS");
                tty_exit_alt();
                tty_restore_mode(&saved_tio);
                return;
            }
            Key::Ctrl(b's') => { ed.save(); }
            Key::ArrowUp    => { ed.move_up(); }
            Key::ArrowDown  => { ed.move_down(); }
            Key::ArrowLeft  => { ed.move_left(); }
            Key::ArrowRight => { ed.move_right(); }
            Key::Home       => { ed.move_home(); }
            Key::End        => { ed.move_end(); }
            Key::PageUp     => { ed.page_up(); }
            Key::PageDown   => { ed.page_down(); }
            Key::Enter      => { ed.insert_newline(); }
            Key::Backspace  => { ed.backspace(); }
            Key::Delete     => { ed.delete_char(); }
            Key::Ctrl(b'k') => { ed.delete_line(); }
            Key::Char(c)    => {
                if (0x20..=0x7E).contains(&c) { ed.insert_char(c); }
            }
            _ => {}
        }

        want_quit = false;
        ed.render();
    }
}
