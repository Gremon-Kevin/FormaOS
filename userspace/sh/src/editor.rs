use crate::io;
use crate::history;
use crate::utils;

pub const MAX_LEN: usize = 256;

pub struct LineEditor {
    pub buf: [u8; MAX_LEN],
    pub len: usize,
    pub cursor: usize,
    /// 历史导航状态：None=自由编辑，Some(i)=正在查看第 i 条历史（0=最新）
    hist_idx: Option<usize>,
    /// 进入历史导航前保存的编辑内容
    saved_buf: [u8; MAX_LEN],
    saved_len: usize,
}

impl LineEditor {
    pub fn new() -> Self {
        Self {
            buf: [0; MAX_LEN],
            len: 0,
            cursor: 0,
            hist_idx: None,
            saved_buf: [0; MAX_LEN],
            saved_len: 0,
        }
    }

    pub fn insert(&mut self, c: u8) {
        if self.len >= MAX_LEN || self.cursor >= MAX_LEN {
            return;
        }
        if self.cursor < self.len {
            self.buf.copy_within(self.cursor..self.len, self.cursor + 1);
            self.len += 1;
        } else {
            self.len = self.cursor + 1;
        }
        self.buf[self.cursor] = c;
        self.cursor += 1;
    }

    pub fn backspace(&mut self) {
        if self.cursor == 0 {
            return;
        }
        if self.cursor < self.len {
            self.buf.copy_within(self.cursor..self.len, self.cursor - 1);
        }
        self.cursor -= 1;
        self.len -= 1;
    }

    /// 光标左移一格，返回移动的格数（0=已到行首）
    pub fn cursor_left(&mut self) -> usize {
        if self.cursor == 0 {
            return 0;
        }
        self.cursor -= 1;
        1
    }

    /// 光标右移一格，返回移动的格数（0=已到行尾）
    pub fn cursor_right(&mut self) -> usize {
        if self.cursor >= self.len {
            return 0;
        }
        self.cursor += 1;
        1
    }

    /// 用 \r + 打印 prompt+buffer 重绘当前行
    pub fn redraw(&self, prompt: &[u8]) {
        io::puts(b"\r");
        io::puts(prompt);
        io::puts(&self.buf[..self.len]);
        // 用 \r + prompt + buffer 再画一次，清掉行尾残留
        io::puts(b"\r");
        io::puts(prompt);
        io::puts(&self.buf[..self.len]);
        // 光标移回正确位置
        let back = (self.len - self.cursor) as isize;
        for _ in 0..back {
            io::puts(b"\x08");
        }
    }

    /// 清空当前行并重绘（用于历史导航切换）
    fn clear_and_redraw(&self, prompt: &[u8]) {
        // 用 \r + 行尾清除 ESC[2K + \r 彻底清行
        io::puts(b"\r\x1b[2K\r");
        io::puts(prompt);
        io::puts(&self.buf[..self.len]);
        // 光标位置调整
        let back = (self.len - self.cursor) as isize;
        for _ in 0..back {
            io::puts(b"\x08");
        }
    }

    /// 上键：回到上一条历史
    fn history_prev(&mut self, prompt: &[u8]) {
        let count = history::hist_count();
        if count == 0 {
            return;
        }
        if self.hist_idx.is_none() {
            // 首次进入历史：保存当前编辑内容
            self.saved_buf[..self.len].copy_from_slice(&self.buf[..self.len]);
            self.saved_len = self.len;
        }
        let cur = self.hist_idx.unwrap_or(usize::MAX);
        let next = if cur == 0 {
            0
        } else if cur == usize::MAX {
            0 // 首次：跳到第 0 条（最新）
        } else {
            cur + 1
        };
        // 不超过历史总数
        let idx = if next >= count { count - 1 } else { next };
        self.hist_idx = Some(idx);
        // 加载历史内容
        let mut tmp = [0u8; MAX_LEN];
        let n = history::hist_get(idx, &mut tmp);
        self.len = n;
        self.cursor = n;
        self.buf[..n].copy_from_slice(&tmp[..n]);
        self.clear_and_redraw(prompt);
    }

    /// 下键：回到下一条历史
    fn history_next(&mut self, prompt: &[u8]) {
        let Some(cur) = self.hist_idx else { return };
        if cur == 0 {
            // 已回到最新，恢复原始编辑内容
            self.len = self.saved_len;
            self.cursor = self.saved_len;
            self.buf[..self.saved_len].copy_from_slice(&self.saved_buf[..self.saved_len]);
            self.hist_idx = None;
        } else {
            let idx = cur - 1;
            self.hist_idx = Some(idx);
            let mut tmp = [0u8; MAX_LEN];
            let n = history::hist_get(idx, &mut tmp);
            self.len = n;
            self.cursor = n;
            self.buf[..n].copy_from_slice(&tmp[..n]);
        }
        self.clear_and_redraw(prompt);
    }

    /// 用户输入普通字符时，退出历史导航模式
    fn exit_history(&mut self) {
        self.hist_idx = None;
    }
}

pub fn read_line(ed: &mut LineEditor, prompt: &[u8]) -> usize {
    ed.len = 0;
    ed.cursor = 0;
    ed.hist_idx = None;
    ed.saved_len = 0;
    io::puts(prompt);
    loop {
        let mut ch = [0u8; 1];
        let n = unsafe { libc::read(0, ch.as_mut_ptr() as *mut libc::c_void, 1) };
        if n == 0 {
            return usize::MAX; // EOF（pty 关闭）：通知调用者退出，避免 len==0→continue 死循环
        }
        if n < 0 {
            let ts = libc::timespec { tv_sec: 0, tv_nsec: 2_000_000 };
            unsafe { libc::nanosleep(&ts as *const libc::timespec, core::ptr::null_mut()) };
            continue;
        }
        let c = ch[0];
        match c {
            b'\n' | b'\r' => {
                io::puts(b"\r\n");
                break;
            }
            0x09 => crate::completion::tab_complete(ed, prompt),
            8 | 127 => {
                if ed.cursor > 0 {
                    ed.backspace();
                    io::puts(b"\x08 \x08");
                }
            }
            // ESC：读取后续字节判断方向键/快捷键
            0x1b => {
                // 读取转义序列的后续字符
                let mut esc2 = [0u8; 2];
                let n2 = unsafe { libc::read(0, esc2.as_mut_ptr() as *mut libc::c_void, 2) };
                if n2 >= 2 && esc2[0] == b'[' {
                    match esc2[1] {
                        // 上键 \x1b[A → 历史前一条
                        b'A' => ed.history_prev(prompt),
                        // 下键 \x1b[B → 历史后一条
                        b'B' => ed.history_next(prompt),
                        // 右移 \x1b[C
                        b'C' => {
                            let moved = ed.cursor_right();
                            for _ in 0..moved {
                                io::puts(b"\x1b[C");
                            }
                        }
                        // 左移 \x1b[D
                        b'D' => {
                            let moved = ed.cursor_left();
                            for _ in 0..moved {
                                io::puts(b"\x08");
                            }
                        }
                        _ => {}
                    }
                } else if n2 >= 1 {
                    // 非方向键的 ESC 序列（如 \x1bOH 等），忽略
                }
            }
            c if (0x20..=0x7E).contains(&c) => {
                ed.exit_history();
                ed.insert(c);
                io::puts(&[c]);
            }
            _ => {}
        }
    }
    ed.len
}
