const fs = require('fs');
const p = 'D:/formasrc/userspace/sh/src/main.rs';
let s = fs.readFileSync(p, 'utf8');
const old =
'    let mut tio = unsafe { core::mem::zeroed::<libc::termios>() };' + '\n' +
'    unsafe { libc::ioctl(0, 0x5401, &mut tio as *mut libc::termios) };' + '\n' +
'    tio.c_lflag &= !(libc::ICANON | libc::ECHO | libc::ISIG);' + '\n' +
'    unsafe { libc::ioctl(0, 0x5402, &tio as *const libc::termios) };';
const nw =
'    let mut tio = [0u8; 60];' + '\n' +
'    unsafe { libc::ioctl(0, 0x5401, tio.as_mut_ptr() as *mut libc::c_void) };' + '\n' +
'    // lflag@12: clear ICANON(0x100) | ECHO(0x8) | ISIG(0x80)' + '\n' +
'    let lflag = u32::from_le_bytes([tio[12], tio[13], tio[14], tio[15]]);' + '\n' +
'    let lflag = lflag & !(0x100 | 0x8 | 0x80);' + '\n' +
'    tio[12..16].copy_from_slice(&lflag.to_le_bytes());' + '\n' +
'    unsafe { libc::ioctl(0, 0x5402, tio.as_ptr() as *const libc::c_void) };';
if (s.includes(old)) {
    s = s.replace(old, nw);
    fs.writeFileSync(p, s, 'utf8');
    console.log('sh termios fixed to raw 60-byte buffer');
} else { console.log('NOT FOUND'); }
