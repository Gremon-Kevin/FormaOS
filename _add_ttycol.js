const fs = require('fs');
const p = 'D:/formasrc/userspace/libc/src/x86_64.rs';
let s = fs.readFileSync(p, 'utf8');
const old = '    pub fn pthread_cond_timedwait(cond: *mut pthread_cond_t, mutex: *mut pthread_mutex_t, abstime: *const timespec) -> c_int;\n}';
const newStr = '    pub fn pthread_cond_timedwait(cond: *mut pthread_cond_t, mutex: *mut pthread_mutex_t, abstime: *const timespec) -> c_int;\n    pub fn tty_col() -> c_int;\n}';
if (s.includes(old)) {
  s = s.replace(old, newStr);
  fs.writeFileSync(p, s, 'utf8');
  console.log('tty_col extern decl added');
} else {
  console.log('not found');
}
