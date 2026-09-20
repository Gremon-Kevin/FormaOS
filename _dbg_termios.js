const fs = require('fs');
const p = 'D:/formasrc/userspace/sh/src/main.rs';
let s = fs.readFileSync(p, 'utf8');
const old = `    let mut tio: libc::termios = unsafe { core::mem::zeroed() };
    unsafe { libc::ioctl(0, 0x5401 as _, &mut tio as *mut _ as *mut libc::c_void) };
    tio.c_lflag &= !(libc::ICANON | libc::ECHO | libc::ISIG);
    unsafe { libc::ioctl(0, 0x5402 as _, &tio as *const _ as *const libc::c_void) };`;
const neu = `    let mut tio: libc::termios = unsafe { core::mem::zeroed() };
    let r1 = unsafe { libc::ioctl(0, 0x5401 as _, &mut tio as *mut _ as *mut libc::c_void) };
    crate::io::puts(b"\\r\\n[DBG] TCGETS ret=");
    let mut b = [0u8;16]; let mut n=0; let mut v = r1 as u32; if v==0 { b[0]=b'0';n=1; } else { while v>0 { b[n]=b'0'+(v%10) as u8; n+=1; v/=10; } }
    for i in (0..n).rev() { crate::io::puts(&[b[i]]); }
    crate::io::puts(b" lflag=0x");
    let mut lf = tio.c_lflag;
    for shift in (0..8).rev() { let d = (lf >> (shift*4)) & 0xF; crate::io::puts(&[if d<10 {b'0'+d} else {b'a'+d-10}]); }
    tio.c_lflag &= !(libc::ICANON | libc::ECHO | libc::ISIG);
    let r2 = unsafe { libc::ioctl(0, 0x5402 as _, &tio as *const _ as *const libc::c_void) };
    crate::io::puts(b" TCSETS ret=");
    v = r2 as u32; if v==0 { b[0]=b'0';n=1; } else { n=0; while v>0 { b[n]=b'0'+(v%10) as u8; n+=1; v/=10; } }
    for i in (0..n).rev() { crate::io::puts(&[b[i]]); }
    crate::io::puts(b"\\r\\n");`;
if (!s.includes(old)) { console.log('old not found'); process.exit(1); }
s = s.replace(old, neu);
fs.writeFileSync(p, s);
console.log('dbg added');
