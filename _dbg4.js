const fs = require('fs');
const p = 'D:/formasrc/userspace/sh/src/main.rs';
let s = fs.readFileSync(p, 'utf8');
const re = /    let mut tio: libc::termios = unsafe \{ core::mem::zeroed\(\) \};[\s\S]*?crate::io::puts\(b"\\r\\n"\);/;
const neu = `    let mut tio: libc::termios = unsafe { core::mem::zeroed() };
    unsafe { libc::ioctl(0, 0x5401 as _, &mut tio as *mut _ as *mut libc::c_void) };
    crate::io::puts(b"\\r\\n[DBG] lf=");
    let mut lf = tio.c_lflag;
    for _ in 0..8 { let d = ((lf >> 28) & 0xF) as u8; crate::io::puts(&[if d<10 {b'0'+d} else {b'a'+d-10}]); lf <<= 4; }
    tio.c_lflag &= !(libc::ICANON | libc::ECHO | libc::ISIG);
    let r = unsafe { libc::ioctl(0, 0x5402 as _, &tio as *const _ as *const libc::c_void) };
    crate::io::puts(if r==0 { b" ok\\r\\n" } else { b" FAIL\\r\\n" });`;
s = s.replace(re, neu);
fs.writeFileSync(p, s);
console.log('done');
