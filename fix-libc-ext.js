// fix-libc-ext.js — 修复 posix_std_ext 重复定义/宏/导出路径
const fs = require('fs');
const path = require('path');
const enc = { encoding: 'utf8' };
const fmt = (p) => path.join('D:/formasrc/userspace/libc/src', p);

// 1. mod.rs: remove pub use posix_std_ext, keep pub mod
{
  const p = fmt('forma/mod.rs');
  let t = fs.readFileSync(p, enc).toString();
  t = t.replace('pub mod posix_std_ext;\r\npub use posix_std_ext::*;', 'pub mod posix_std_ext;');
  fs.writeFileSync(p, t, enc);
  console.log('mod.rs ok');
}

// 2. posix_std_ext.rs
{
  const p = fmt('forma/posix_std_ext.rs');
  let t = fs.readFileSync(p, enc).toString();
  // update use list
  t = t.replace(
    'use crate::{c_char, c_double, c_float, c_int, c_long, c_longlong, c_short, c_uchar, c_uint, c_ulong, c_ushort, c_void, clockid_t, dirent, dirent64, id_t, idtype_t, iovec, mode_t, off_t, passwd, pid_t, siginfo_t, sighandler_t, sigset_t, size_t, socklen_t, ssize_t, stat, stat64, time_t, timespec, uid_t, gid_t};',
    'use crate::{c_char, c_double, c_float, c_int, c_long, c_longlong, c_short, c_uchar, c_uint, c_ulong, c_ushort, c_void, clockid_t, dirent, dirent64, id_t, idtype_t, iovec, mode_t, off_t, passwd, pid_t, sa_family_t, siginfo_t, sighandler_t, sigset_t, size_t, sockaddr, socklen_t, ssize_t, stat, stat64, time_t, timespec, uid_t, gid_t};'
  );
  // remove local sockaddr + sa_family_t (defined in mod.rs)
  t = t.replace(
    /#\[repr\(C\)\]\r?\npub struct sockaddr \{\r?\n    pub sa_family: sa_family_t,\r?\n    pub sa_data: \[c_char; 14\],\r?\n\}\r?\ncrate::impl_copy_clone!\(sockaddr\);\r?\n\r?\npub type sa_family_t = u16;\r?\n/g,
    ''
  );
  // macro rename
  t = t.split('crate::impl_copy_clone!;').join('impl_cc!;');
  // add local macro after header comment
  t = t.replace(
    '// FormaOS libc — std 编译所需的 POSIX 补充声明（新增 target_os=forma 适配）',
    '// FormaOS libc — std 编译所需的 POSIX 补充声明（新增 target_os=forma 适配）\n' +
    'macro_rules! impl_cc {\n' +
    '    ($t:ty) => {\n' +
    '        impl core::clone::Clone for $t {\n' +
    '            #[inline]\n' +
    '            fn clone(&self) -> Self { *self }\n' +
    '        }\n' +
    '        impl core::marker::Copy for $t {}\n' +
    '    };\n' +
    '}\n'
  );
  fs.writeFileSync(p, t, enc);
  console.log('posix_std_ext.rs ok');
  // sanity
  const left = (t.match(/impl_cc!\(/g) || []).length;
  const localSock = t.includes('pub struct sockaddr {');
  console.log(`impl_cc uses=${left}, local sockaddr=${localSock}`);
}
