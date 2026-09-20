use crate::io;
use crate::utils;

pub const MAX_LEN: usize = 256;

pub struct LineEditor {
    pub buf: [u8; MAX_LEN],
    pub len: usize,
    pub cursor: usize,
}

impl LineEditor {
    pub fn new() -> Self {
        Self { buf: [0; MAX_LEN], len: 0, cursor: 0 }
    }

    pub fn insert(&mut self, c: u8) {
        if self.len >= MAX_LEN || self.cursor >= MAX_LEN { return; }
        if self.cursor < self.len {
            let tail = self.len - self.cursor;
            self.buf.copy_within(self.cursor..self.len, self.cursor + 1);
            self.len += 0;
            // 上面 copy_within 后 len 不变，手动调整
        }
        self.buf[self.cursor] = c;
        self.cursor += 1;
        if self.cursor > self.len { self.len = self.cursor; }
    }

    pub fn backspace(&mut self) {
        if self.cursor == 0 { return; }
        if self.cursor < self.len {
            self.buf.copy_within(self.cursor..self.len, self.cursor - 1);
        }
        self.cursor -= 1;
        self.len -= 1;
    }

    pub fn redraw(&self, prompt: &[u8]) {
        io::puts(prompt);
        io::puts(&self.buf[..self.len]);
        // 清掉光标后的残留
        for _ in self.cursor..self.len {
            io::puts(b" ");
        }
        // 光标移回正确位置
        let back = (self.len - self.cursor) as isize;
        for _ in 0..back { io::puts(b"\x08"); }
    }
}

pub fn read_line(ed: &mut LineEditor, prompt: &[u8]) -> usize {
    ed.len = 0;
    ed.cursor = 0;
    io::puts(prompt);
    loop {
        let mut ch = [0u8; 1];
        let n = unsafe { libc::read(0, ch.as_mut_ptr() as *mut libc::c_void, 1) };
        if n == 0 { break; }
        if n < 0 {
            // EAGAIN：无数据，让出 CPU
            let ts = libc::timespec { tv_sec: 0, tv_nsec: 2_000_000 };
            unsafe { libc::nanosleep(&ts as *const libc::timespec, core::ptr::null_mut()) };
            continue;
        }
        let c = ch[0];
        match c {
            b'\n' | b'\r' => { io::puts(b"\r\n"); break; }
            0x09 => crate::completion::tab_complete(ed, prompt),
            8 | 127 => {
                if ed.cursor > 0 {
                    ed.backspace();
                    io::puts(b"\x08 \x08");
                }
            }
            c if (0x20..=0x7E).contains(&c) => {
                ed.insert(c);
                io::puts(&[c]);
            }
            _ => {}
        }
    }
    ed.len
}
