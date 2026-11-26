//! 终端生命周期：alternate screen、raw termios、尺寸、标题与光标。

use crate::event::{self, Event, Key};
use crate::style::RenderMode;

pub struct Terminal {
    saved: libc::termios,
    active: bool,
    cols: usize,
    rows: usize,
    pub mode: RenderMode,
}

fn ioctl_winsize(fd: i32) -> Option<(usize, usize)> {
    let mut ws: libc::winsize = unsafe { core::mem::zeroed() };
    if unsafe { libc::ioctl(fd, libc::TIOCGWINSZ as _, &mut ws as *mut _ as *mut libc::c_void) } == 0
        && ws.ws_col > 0
        && ws.ws_row > 0
    {
        Some((ws.ws_col as usize, ws.ws_row as usize))
    } else {
        None
    }
}

impl Terminal {
    pub fn enter(mode: RenderMode) -> Option<Terminal> {
        if unsafe { libc::isatty(0) } == 0 || unsafe { libc::isatty(1) } == 0 {
            return None;
        }
        let mut saved: libc::termios = unsafe { core::mem::zeroed() };
        if unsafe { libc::ioctl(0, 0x5401 as _, &mut saved as *mut _ as *mut libc::c_void) } < 0 {
            return None;
        }
        let mut raw = saved;
        raw.c_lflag &= !(libc::ICANON | libc::ECHO | libc::ISIG);
        raw.c_iflag &= !(libc::IXON | libc::ICRNL);
        raw.c_cc[libc::VMIN as usize] = 1;
        raw.c_cc[libc::VTIME as usize] = 0;
        if unsafe { libc::ioctl(0, 0x5402 as _, &raw as *const _ as *const libc::c_void) } < 0 {
            return None;
        }
        let (cols, rows) = ioctl_winsize(1).unwrap_or((80, 24));
        event::install_interrupt_handler();
        let term = Terminal { saved, active: true, cols, rows, mode };
        term.raw("\x1b[?1049h\x1b[?25l\x1b[?7l\x1b[2J\x1b[H\x1b[?1003h\x1b[?1006h");
        Some(term)
    }

    pub fn leave(&mut self) {
        if !self.active {
            return;
        }
        self.raw("\x1b[?1003l\x1b[?1006l\x1b[0m\x1b[?25h\x1b[?7h\x1b[?1049l");
        unsafe {
            let _ = libc::ioctl(0, 0x5402 as _, &self.saved as *const _ as *const libc::c_void);
        }
        self.active = false;
    }

    pub fn cols(&self) -> usize {
        self.cols
    }

    pub fn rows(&self) -> usize {
        self.rows
    }

    pub fn size(&self) -> (usize, usize) {
        (self.cols, self.rows)
    }

    pub fn refresh_size(&mut self) -> bool {
        if let Some((cols, rows)) = ioctl_winsize(1) {
            if cols >= 20 && rows >= 6 && (cols != self.cols || rows != self.rows) {
                self.cols = cols;
                self.rows = rows;
                return true;
            }
        }
        false
    }

    pub fn resize(&mut self, cols: usize, rows: usize) {
        if cols >= 20 && rows >= 6 {
            self.cols = cols;
            self.rows = rows;
        }
    }

    pub fn set_title(&self, title: &str) {
        let clean: String = title
            .chars()
            .filter(|ch| *ch != '\x07' && *ch != '\x1b')
            .collect();
        self.raw(&format!("\x1b]2;{clean}\x07"));
    }

    pub fn write(&self, text: &str) {
        self.raw(text);
    }

    pub fn read_event(&mut self, timeout_ms: Option<i32>) -> Option<Event> {
        event::read(timeout_ms)
    }

    pub fn read_key(&mut self) -> Key {
        loop {
            if let Some(Event::Key(key)) = self.read_event(None) {
                return key;
            }
        }
    }

    fn raw(&self, text: &str) {
        use std::io::Write;
        let mut out = std::io::stdout();
        let _ = out.write_all(text.as_bytes());
        let _ = out.flush();
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        self.leave();
    }
}
