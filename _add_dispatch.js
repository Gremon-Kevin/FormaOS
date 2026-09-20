const fs = require('fs');
const p = 'D:/formasrc/src/subsystem/syscall/syscall.rs';
let s = fs.readFileSync(p, 'utf8');
const NL = s.includes('\r\n') ? '\r\n' : '\n';

const old = '    383 => return sys_timerfd_gettime(a as u32, b) as i64 as u64,' + NL + '        _ => ENOSYS,';
const nw =
'    383 => return sys_timerfd_gettime(a as u32, b) as i64 as u64,' + NL +
'    385 => return sys_fs::sys_boot_log_dump(a as u64, b as u32) as i64 as u64,' + NL +
'        _ => ENOSYS,';

if (s.includes(old)) {
    s = s.replace(old, nw);
    fs.writeFileSync(p, s, 'utf8');
    console.log('dispatch 385 added');
} else { console.log('NOT FOUND'); }
