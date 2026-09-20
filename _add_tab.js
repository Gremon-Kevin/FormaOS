const fs = require('fs');
const p = 'D:/formasrc/userspace/sh/src/editor.rs';
let s = fs.readFileSync(p, 'utf8');
const NL = s.includes('\r\n') ? '\r\n' : '\n';

const oldRL =
`/// 从标准输入读一整行（canonical 行编辑由 tty 进程行规程完成，
/// 本程序只消费交付的行）。返回行长度（不含换行）。
pub(crate) fn read_line(ed: &mut LineEditor, prompt: &[u8]) -> usize {
    utils::print_prompt(prompt);
    let mut i = 0usize;
    loop {
        let mut ch = [0u8; 1];
        let n = unsafe { libc::read(0, ch.as_mut_ptr() as *mut libc::c_void, 1) };
        if n <= 0 {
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
}`;

const newRL =
`/// 从 kbdout 共享环读一整行（shell 自己做行编辑，tty 行规程不参与）。
pub(crate) fn read_line(ed: &mut LineEditor, prompt: &[u8]) -> usize {
    utils::print_prompt(prompt);
    let mut i = 0usize;
    loop {
        while let Some(c) = crate::kbd::kbd_char() {
            match c {
                b'\n' | b'\r' => break,
                0x09 => crate::completion::tab_complete(ed, prompt),
                8 | 127 => {
                    if i > 0 {
                        i -= 1;
                        crate::io::put_byte(0x08);
                        crate::io::put_byte(b' ');
                        crate::io::put_byte(0x08);
                    }
                }
                c if (0x20..=0x7E).contains(&c) => {
                    if i < LINE_MAX - 1 {
                        ed.buf[i] = c;
                        i += 1;
                        crate::io::put_byte(c);
                    }
                }
                _ => {}
            }
        }
        crate::kbd::kbd_nsleep();
    }
    ed.buf[i] = 0;
    ed.len = i;
    ed.pos = i;
    i
}`;

// normalize line endings
function norm(x) { return x.replace(/\n/g, NL); }

if (s.includes(norm(oldRL))) {
  s = s.replace(norm(oldRL), norm(newRL));
  fs.writeFileSync(p, s, 'utf8');
  console.log('tab completion restored');
} else {
  console.log('old read_line not found, trying flexible match');
  // find the function and replace it entirely
  const start = s.indexOf('pub(crate) fn read_line');
  const end = s.indexOf('\n}', start) + 2;
  if (start >= 0 && end > start) {
    s = s.slice(0, start) + norm(newRL) + s.slice(end);
    fs.writeFileSync(p, s, 'utf8');
    console.log('read_line replaced (flexible)');
  } else {
    console.log('cannot find read_line');
  }
}
