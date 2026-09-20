const fs = require('fs');
const p = 'D:/formasrc/userspace/libsystem/src/lib.rs';
let s = fs.readFileSync(p, 'utf8');
const NL = s.includes('\r\n') ? '\r\n' : '\n';

const anchor = 'pub unsafe extern "C" fn forma_last_sched(pid: i32) -> u64 {';
const add =
'pub unsafe extern "C" fn forma_boot_log_dump(buf: *mut u8, len: usize) -> isize {' + NL +
'    let ret: isize;' + NL +
'    core::arch::asm!(' + NL +
'        "syscall",' + NL +
'        inlateout("rax") 385u64 => ret,' + NL +
'        in("rdi") buf as u64,' + NL +
'        in("rsi") len as u64,' + NL +
'        lateout("rcx") _, lateout("r11") _,' + NL +
'        options(nostack)' + NL +
'    );' + NL +
'    ret' + NL +
'}' + NL +
NL;

if (s.includes(anchor) && !s.includes('forma_boot_log_dump')) {
    s = s.replace(anchor, add + anchor);
    fs.writeFileSync(p, s, 'utf8');
    console.log('forma_boot_log_dump added');
} else { console.log('NOT FOUND or already exists'); }
