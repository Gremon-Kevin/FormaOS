const fs = require('fs');
const p = 'D:/formasrc/userspace/libsystem/sys/src/lib.rs';
let s = fs.readFileSync(p, 'utf8');
const old = '        pub fn forma_last_sched(pid: c_int) -> u64;';
const nw = old + '\n        pub fn forma_boot_log_dump(buf: *mut u8, len: size_t) -> ssize_t;';
if (s.includes(old) && !s.includes('forma_boot_log_dump')) {
    s = s.replace(old, nw);
    fs.writeFileSync(p, s, 'utf8');
    console.log('decl added');
} else { console.log('NOT FOUND or exists'); }
