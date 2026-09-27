//! Random-related operations.

#[cfg(linux_kernel)]
mod getrandom;

#[cfg(linux_kernel)]
pub use getrandom::{getrandom, GetRandomFlags};

// FormaOS：内核熵源直读（libc::getrandom 经 libsystem.so）。
#[cfg(target_os = "forma")]
mod getrandom_forma;

#[cfg(target_os = "forma")]
pub use getrandom_forma::{getrandom, GetRandomFlags};
