//! FormaOS random-byte backend (fork of getrandom 0.3.4).
//!
//! Forma 内核实现了 `SYS_getrandom`，`userspace/libs/libc` 的 forma 垫片直接
//! 转发该 syscall，因此这里只需要一个按 EINTR 重试的填充循环。

use crate::Error;
use core::mem::MaybeUninit;

pub use crate::util::{inner_u32, inner_u64};

#[inline]
pub fn fill_inner(dest: &mut [MaybeUninit<u8>]) -> Result<(), Error> {
    let mut filled = 0usize;
    while filled < dest.len() {
        let remaining = dest.len() - filled;
        let n = unsafe {
            libc::getrandom(
                dest.as_mut_ptr().add(filled).cast::<core::ffi::c_void>(),
                remaining,
                0,
            )
        };
        if n < 0 {
            // EINTR 时重试（垫片里 errno 存在进程私有变量里）。
            let errno = unsafe { libc::__errno_location().read() };
            if errno == libc::EINTR {
                continue;
            }
            return Err(Error::new_custom(1));
        }
        filled += n as usize;
    }
    Ok(())
}
