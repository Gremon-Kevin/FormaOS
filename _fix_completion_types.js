const fs = require('fs');
const p = 'D:/formasrc/userspace/sh/src/completion.rs';
let s = fs.readFileSync(p, 'utf8');

// getcwd returns *mut c_char, compare to null
s = s.replace(
  "if unsafe { libc::getcwd(dir_buf.as_mut_ptr() as *mut libc::c_char, dir_buf.len()) } < 0 { return; }",
  "if unsafe { libc::getcwd(dir_buf.as_mut_ptr() as *mut libc::c_char, dir_buf.len()) }.is_null() { return; }"
);

// getdents64 expects *mut dirent64
s = s.replace(
  "buf.as_mut_ptr() as *mut libc::c_void",
  "buf.as_mut_ptr() as *mut libc::dirent64"
);

fs.writeFileSync(p, s, 'utf8');
console.log('completion.rs type fixes applied');
