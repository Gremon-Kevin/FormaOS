// shared/bundle/src/errno.rs — 引擎内部错误码（与内核 syscall errno 数值一致）。
pub const EPERM: i32 = -1;
pub const ENOENT: i32 = -2;
pub const EIO: i32 = -5;
pub const ENOMEM: i32 = -12;
pub const EBUSY: i32 = -16;
pub const EINVAL: i32 = -22;
pub const ENAMETOOLONG: i32 = -36;
