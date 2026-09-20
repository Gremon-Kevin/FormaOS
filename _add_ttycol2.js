const fs = require('fs');
const p = 'D:/formasrc/userspace/libc/src/x86_64.rs';
let s = fs.readFileSync(p, 'utf8');
const old = '    pub fn pthread_cond_timedwait(cond: *mut pthread_cond_t, mutex: *mut pthread_mutex_t, abstime: *const timespec) -> c_int;\r\n}';
const newStr = '    pub fn pthread_cond_timedwait(cond: *mut pthread_cond_t, mutex: *mut pthread_mutex_t, abstime: *const timespec) -> c_int;\r\n    pub fn tty_col() -> c_int;\r\n}';
if (s.includes(old)) {
  s = s.replace(old, newStr);
  fs.writeFileSync(p, s, 'utf8');
  console.log('added');
} else {
  console.log('still not found');
}
