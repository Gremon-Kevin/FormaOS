//! FormaOS `getrandom` — 内核熵源直读（libc::getrandom 经 libsystem.so）。

#![allow(unsafe_code)]

use crate::buffer::Buffer;
use crate::io;

/// `getrandom` flags — FormaOS 无 flags 语义（占位类型，仅 `::empty()`）。
#[derive(Clone, Copy, Debug, Default)]
pub struct GetRandomFlags(u8);

impl GetRandomFlags {
    pub const fn empty() -> Self {
        Self(0)
    }
}

/// `getrandom(buf, flags)` — 内核熵源直读，填满 `buf` 或失败。
#[inline]
pub fn getrandom<Buf: Buffer<u8>>(mut buf: Buf, _flags: GetRandomFlags) -> io::Result<Buf::Output> {
    let (ptr, len) = buf.parts_mut();
    // SAFETY: ptr/len 来自 Buffer 的可写区，getrandom 只写该区间。
    let n = unsafe { libc::getrandom(ptr.cast(), len, 0) };
    if n >= 0 && (n as usize) == len {
        // SAFETY: 前 len 字节已由内核填充。
        unsafe { Ok(buf.assume_init(len)) }
    } else {
        Err(io::Errno::NOSYS)
    }
}
