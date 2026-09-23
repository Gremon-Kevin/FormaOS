// POSIX-facing VFS facade. Keep the public API here stable; implementations
// are split by responsibility in the sibling vfs_*.rs modules.
use crate::fs_driver::FsDriver;

pub const O_RDONLY: u8 = 0x00;
pub const O_WRONLY: u8 = 0x01;
pub const O_RDWR: u8 = 0x02;
pub const O_CREAT: u8 = 0x04;
pub const O_TRUNC: u8 = 0x08;
pub const O_APPEND: u8 = 0x10;
pub const O_EXCL: u8 = 0x20;

pub const SEEK_SET: u8 = 0;
pub const SEEK_CUR: u8 = 1;
pub const SEEK_END: u8 = 2;

pub const MAX_PATH: usize = 128;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Errno {
    ENOENT,
    EBADF,
    EACCES,
    EPERM,
    EEXIST,
    EISDIR,
    EINVAL,
    ENOSPC,
    ENAMETOOLONG,
    EFBIG,
    EIO,
    ENOTDIR,
    ENOTEMPTY,
    EROFS,
    EBUSY,
    EAGAIN,
    EXDEV,
}

impl Errno {
    pub fn as_str(self) -> &'static str {
        match self {
            Errno::ENOENT => "no such file or directory",
            Errno::EBADF => "bad file descriptor",
            Errno::EACCES => "permission denied",
            Errno::EPERM => "operation not permitted",
            Errno::EEXIST => "file exists",
            Errno::EISDIR => "is a directory",
            Errno::EINVAL => "invalid argument",
            Errno::ENOSPC => "no space left",
            Errno::ENAMETOOLONG => "name too long",
            Errno::EFBIG => "file too large",
            Errno::EIO => "I/O error",
            Errno::ENOTDIR => "not a directory",
            Errno::ENOTEMPTY => "directory not empty",
            Errno::EROFS => "read-only file system",
            Errno::EBUSY => "device or resource busy",
            Errno::EAGAIN => "resource temporarily unavailable",
            Errno::EXDEV => "invalid cross-device link",
        }
    }
}

#[derive(Clone, Copy)]
pub struct Stat {
    pub ino: u64,
    pub size: u64,
    pub is_dir: bool,
    pub ctime: u64,
    pub mtime: u64,
    pub uid: u32,
    pub gid: u16,
    pub mode: u16,
}

impl Stat {
    pub fn new(size: u64, is_dir: bool, ctime: u64, mtime: u64) -> Self {
        Stat {
            ino: 0,
            size,
            is_dir,
            ctime,
            mtime,
            uid: 0,
            gid: 0,
            mode: if is_dir { 0o755 } else { 0o644 },
        }
    }
}

#[path = "vfs_dir.rs"]
mod dir;
#[path = "vfs_fd.rs"]
mod fd;
#[path = "vfs_io.rs"]
mod io;
#[path = "vfs_path.rs"]
mod path;

pub use self::dir::{
    fd_is_dir, hardlink, mkdir, readdir_fd_typed, readlink, rename, rewind_readdir_fd, rmdir, symlink, unlink,
};
pub use self::fd::{close, dup, fd_node_id, fd_path, open, open_at};
pub use self::io::{fstat, lseek, read, stat, truncate_fd, write};
pub use self::path::{chdir, getcwd, lexical_resolve_into, resolve_into};

/// The system image is immutable independently of POSIX ownership.  This is
/// intentionally enforced in VFS so root cannot modify boot-critical files.
pub(crate) fn ensure_mutable_path(path: &str) -> Result<(), Errno> {
    if (path == "/System" || path.starts_with("/System/"))
        && !crate::security::current().can_write_system()
    {
        Err(Errno::EROFS)
    } else {
        Ok(())
    }
}

pub fn check_access(path: &str, access: crate::security::Access) -> Result<(), Errno> {
    let mut abs_buf = [0u8; MAX_PATH];
    let len = resolve_into(path, &mut abs_buf)?;
    let abs = core::str::from_utf8(&abs_buf[..len]).map_err(|_| Errno::EINVAL)?;
    if matches!(access, crate::security::Access::Write) {
        ensure_mutable_path(abs)?;
    }
    let stat = crate::fs_driver::FsBackend::for_path(abs).stat(abs)?;
    let pid = crate::sched::current_pid();
    let creds = crate::process::table_locked()
        .iter()
        .find(|p| p.pid == pid)
        .map(|p| p.creds)
        .unwrap_or(crate::security::Credentials::root());
    if crate::security::allows(creds, stat.uid, stat.gid, stat.mode, access) {
        Ok(())
    } else {
        Err(Errno::EACCES)
    }
}

pub fn check_parent_access(path: &str) -> Result<(), Errno> {
    let mut abs_buf = [0u8; MAX_PATH];
    let len = resolve_into(path, &mut abs_buf)?;
    let mut parent_len = len;
    while parent_len > 1 && abs_buf[parent_len - 1] != b'/' {
        parent_len -= 1;
    }
    if parent_len > 1 {
        parent_len -= 1;
    }
    let parent = core::str::from_utf8(&abs_buf[..parent_len.max(1)]).map_err(|_| Errno::EINVAL)?;
    check_access(parent, crate::security::Access::Write)?;
    check_access(parent, crate::security::Access::Execute)
}

pub fn check_parent_search(path: &str) -> Result<(), Errno> {
    let mut abs_buf = [0u8; MAX_PATH];
    let len = resolve_into(path, &mut abs_buf)?;
    if len <= 1 {
        return Ok(());
    }
    let mut parent_len = len;
    while parent_len > 1 && abs_buf[parent_len - 1] != b'/' {
        parent_len -= 1;
    }
    if parent_len > 1 {
        parent_len -= 1;
    }
    let parent = core::str::from_utf8(&abs_buf[..parent_len.max(1)]).map_err(|_| Errno::EINVAL)?;
    check_access(parent, crate::security::Access::Execute)
}

pub fn chmod(path: &str, mode: u16) -> Result<(), Errno> {
    if mode & !0o7777 != 0 {
        return Err(Errno::EINVAL);
    }
    let mut abs_buf = [0u8; MAX_PATH];
    let len = resolve_into(path, &mut abs_buf)?;
    let abs = core::str::from_utf8(&abs_buf[..len]).map_err(|_| Errno::EINVAL)?;
    ensure_mutable_path(abs)?;
    check_parent_search(abs)?;
    let backend = crate::fs_driver::FsBackend::for_path(abs);
    let stat = backend.stat(abs)?;
    let creds = crate::security::current();
    if !creds.is_root() && creds.uid != stat.uid {
        return Err(Errno::EPERM);
    }
    FsDriver::chmod(&backend, abs, mode)
}

pub fn set_times(path: &str, atime: (u64, u32), mtime: (u64, u32)) -> Result<(), Errno> {
    let mut abs_buf = [0u8; MAX_PATH];
    let len = resolve_into(path, &mut abs_buf)?;
    let abs = core::str::from_utf8(&abs_buf[..len]).map_err(|_| Errno::EINVAL)?;
    ensure_mutable_path(abs)?;
    check_parent_search(abs)?;
    let backend = crate::fs_driver::FsBackend::for_path(abs);
    FsDriver::set_times(&backend, abs, atime, mtime)
}

pub fn chown(path: &str, uid: u32, gid: u32) -> Result<(), Errno> {
    let mut abs_buf = [0u8; MAX_PATH];
    let len = resolve_into(path, &mut abs_buf)?;
    let abs = core::str::from_utf8(&abs_buf[..len]).map_err(|_| Errno::EINVAL)?;
    ensure_mutable_path(abs)?;
    check_parent_search(abs)?;
    let backend = crate::fs_driver::FsBackend::for_path(abs);
    let creds = crate::security::current();
    if !creds.is_root() {
        return Err(Errno::EPERM);
    }
    FsDriver::chown(&backend, abs, uid, gid)
}

pub fn access(path: &str, mode: u8) -> Result<(), Errno> {
    if mode & !0x07 != 0 {
        return Err(Errno::EINVAL);
    }
    if mode == 0 {
        return stat(path).map(|_| ());
    }
    if mode & 4 != 0 {
        check_access(path, crate::security::Access::Read)?;
    }
    if mode & 2 != 0 {
        check_access(path, crate::security::Access::Write)?;
    }
    if mode & 1 != 0 {
        check_access(path, crate::security::Access::Execute)?;
    }
    Ok(())
}
