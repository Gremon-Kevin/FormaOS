const fs = require('fs');
const p = 'D:/formasrc/src/subsystem/syscall/sys_fs.rs';
let s = fs.readFileSync(p, 'utf8');
const NL = s.includes('\r\n') ? '\r\n' : '\n';

const anchor = 'pub(super) fn sys_write(fd: u32, buf_ptr: u64, len: u32) -> i32 {';
const add =
'pub(super) fn sys_boot_log_dump(buf_ptr: u64, len: u32) -> i32 {' + NL +
'    let log = crate::vga::boot_log_take();' + NL +
'    let n = len.min(log.len() as u32) as usize;' + NL +
'    if n == 0 { return 0; }' + NL +
'    if unsafe { copy_to_user(buf_ptr, &log[..n]) }.is_err() { return EFAULT; }' + NL +
'    n as i32' + NL +
'}' + NL +
NL;

if (s.includes(anchor)) {
    s = s.replace(anchor, add + anchor);
    fs.writeFileSync(p, s, 'utf8');
    console.log('sys_boot_log_dump added');
} else { console.log('NOT FOUND'); }
