const fs = require('fs');
const p = 'D:/formasrc/userspace/sh/src/main.rs';
let s = fs.readFileSync(p, 'utf8');
// revert the debug block to simple version
const re = /    let mut tio: libc::termios = unsafe \{ core::mem::zeroed\(\) \};[\s\S]*?crate::io::puts\(b"\\r\\n"\);/;
const neu = `    let mut tio: libc::termios = unsafe { core::mem::zeroed() };
    unsafe { libc::ioctl(0, 0x5401 as _, &mut tio as *mut _ as *mut libc::c_void) };
    eprintln!("[DBG] lflag before=0x{:x}", tio.c_lflag);
    tio.c_lflag &= !(libc::ICANON | libc::ECHO | libc::ISIG);
    eprintln!("[DBG] lflag after=0x{:x}", tio.c_lflag);
    let r = unsafe { libc::ioctl(0, 0x5402 as _, &tio as *const _ as *const libc::c_void) };
    eprintln!("[DBG] TCSETS ret={}", r);`;
s = s.replace(re, neu);
fs.writeFileSync(p, s);
console.log('dbg simplified');
