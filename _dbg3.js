const fs = require('fs');
const p = 'D:/formasrc/userspace/sh/src/main.rs';
let s = fs.readFileSync(p, 'utf8');
const re = /    let mut tio: libc::termios = unsafe \{ core::mem::zeroed\(\) \};[\s\S]*?eprintln!\("\[DBG\] TCSETS ret=\{\}", r\);/;
const neu = `    let mut tio: libc::termios = unsafe { core::mem::zeroed() };
    unsafe { libc::ioctl(0, 0x5401 as _, &mut tio as *mut _ as *mut libc::c_void) };
    crate::io::puts(b"\\r\\n[DBG] lflag_before=0x");
    for shift in (0..8).rev() { let d = (tio.c_lflag >> (shift*4)) & 0xF; crate::io::puts(&[if d<10 {b'0'+d} else {b'a'+d-10}]); }
    tio.c_lflag &= !(libc::ICANON | libc::ECHO | libc::ISIG);
    crate::io::puts(b" lflag_after=0x");
    for shift in (0..8).rev() { let d = (tio.c_lflag >> (shift*4)) & 0xF; crate::io::puts(&[if d<10 {b'0'+d} else {b'a'+d-10}]); }
    let r = unsafe { libc::ioctl(0, 0x5402 as _, &tio as *const _ as *const libc::c_void) };
    crate::io::puts(b" tcset_ret=");
    crate::io::puts(if r==0 { b"0" } else { b"-1" });
    crate::io::puts(b"\\r\\n");`;
s = s.replace(re, neu);
fs.writeFileSync(p, s);
console.log('io::puts dbg');
