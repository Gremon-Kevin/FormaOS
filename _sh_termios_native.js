const fs = require('fs');
const p = 'D:/formasrc/userspace/sh/src/main.rs';
let s = fs.readFileSync(p, 'utf8');
// regex: match the 6-line block regardless of CRLF
const re = /let mut tio = \[0u8; 60\];[\s\S]*?ioctl\(0, 0x5402, tio\.as_ptr\(\) as \*const libc::c_void\) \};/;
const neu = `let mut tio: libc::termios = unsafe { core::mem::zeroed() };
    unsafe { libc::ioctl(0, 0x5401 as _, &mut tio as *mut _ as *mut libc::c_void) };
    tio.c_lflag &= !(libc::ICANON | libc::ECHO | libc::ISIG);
    unsafe { libc::ioctl(0, 0x5402 as _, &tio as *const _ as *const libc::c_void) };`;
if (!re.test(s)) { console.log('re no match'); process.exit(1); }
s = s.replace(re, neu);
fs.writeFileSync(p, s);
console.log('done');
