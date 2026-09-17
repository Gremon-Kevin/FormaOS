use crate::utils;
use crate::config::LINE_MAX;
use libc;

pub(crate) struct LineEditor {
    pub(crate) buf: [u8; LINE_MAX],
    pub(crate) len: usize,
    pub(crate) pos: usize,
    hidx: usize,
    save: [u8; LINE_MAX],
    save_len: usize,
}

impl LineEditor {
    pub(crate) fn new() -> Self { LineEditor { buf: [0; LINE_MAX], len: 0, pos: 0, hidx: 0, save: [0; LINE_MAX], save_len: 0 } }
}

/// 从标准输入读一整行（canonical 行编辑由 tty 进程行规程完成，
/// 本程序只消费交付的行）。返回行长度（不含换行）。
pub(crate) fn read_line(ed: &mut LineEditor, prompt: &[u8]) -> usize {
    utils::print_prompt(prompt);
    let mut i = 0usize;
    loop {
        let mut ch = [0u8; 1];
        let n = unsafe { libc::read(0, ch.as_mut_ptr() as *mut libc::c_void, 1) };
        if n <= 0 {
            // EOF（终端关闭/master 死亡）：返回哨兵让 shell 退出，
            // 否则登录会话永不释放 pty slave，tty 崩溃后无法重启。
            return usize::MAX;
        }
        let c = ch[0];
        match c {
            b'\n' | b'\r' => break,
            8 | 127 => {
                if i > 0 { i -= 1; }
            }
            c if (0x20..=0x7E).contains(&c) => {
                if i < LINE_MAX - 1 {
                    ed.buf[i] = c;
                    i += 1;
                }
            }
            _ => {}
        }
    }
    ed.buf[i] = 0;
    ed.len = i;
    ed.pos = i;
    i
}
