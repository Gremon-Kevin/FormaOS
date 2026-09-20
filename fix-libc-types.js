const fs = require('fs');
const log = [];

// 1. posix_std_ext.rs CMSG_SPACE/LEN -> c_uint official-compatible
{
  const p = 'D:/formasrc/userspace/libc/src/forma/posix_std_ext.rs';
  let t = fs.readFileSync(p, 'utf8');
  const old = `#[inline]
pub const fn CMSG_SPACE(length: size_t) -> size_t {
cmsg_alignment_next(core::mem::size_of::<cmsghdr>() as size_t) + cmsg_alignment_next(length)
}

#[inline]
pub const fn CMSG_LEN(length: size_t) -> size_t {
cmsg_alignment_next(core::mem::size_of::<cmsghdr>() as size_t) + length
}`;
  const neu = `#[inline]
pub const unsafe fn CMSG_SPACE(length: c_uint) -> c_uint {
(cmsg_alignment_next(core::mem::size_of::<cmsghdr>() as size_t) + cmsg_alignment_next(length as usize)) as c_uint
}

#[inline]
pub const unsafe fn CMSG_LEN(length: c_uint) -> c_uint {
(cmsg_alignment_next(core::mem::size_of::<cmsghdr>() as size_t) + length as usize) as c_uint
}`;
  if (t.includes(old)) { t = t.replace(old, neu); log.push('OK CMSG c_uint'); }
  else log.push('MISS CMSG');
  fs.writeFileSync(p, t, 'utf8');
}

// 2. mod.rs siginfo_t: add si_addr method into existing impl block
{
  const p = 'D:/formasrc/userspace/libc/src/forma/mod.rs';
  let t = fs.readFileSync(p, 'utf8');
  const anchor = `pub unsafe fn si_pid(&self) -> c_int {
self._pad
}`;
  const add = `pub unsafe fn si_pid(&self) -> c_int {
self._pad
}
pub unsafe fn si_addr(&self) -> *mut c_void {
#[repr(C)]
struct siginfo_sigfault {
_si_signo: c_int,
_si_errno: c_int,
_si_code: c_int,
si_addr: *mut c_void,
}
(*(self as *const siginfo_t).cast::<siginfo_sigfault>()).si_addr
}`;
  if (t.includes(anchor)) { t = t.replace(anchor, add); log.push('OK si_addr'); }
  else log.push('MISS si_addr anchor');
  fs.writeFileSync(p, t, 'utf8');
}
console.log(log.join('\n'));
