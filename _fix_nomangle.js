const fs = require('fs');
const p = 'D:/formasrc/userspace/libsystem/src/lib.rs';
let s = fs.readFileSync(p, 'utf8');
const old = 'pub unsafe extern "C" fn forma_last_sched(pid: i32) -> u64 {';
const nw = '#[no_mangle]\npub unsafe extern "C" fn forma_last_sched(pid: i32) -> u64 {';
if (s.includes(old) && !s.includes('#[no_mangle]\npub unsafe extern "C" fn forma_last_sched')) {
    s = s.replace(old, nw);
    fs.writeFileSync(p, s, 'utf8');
    console.log('no_mangle added to forma_last_sched');
} else { console.log('NOT FOUND or exists'); }
