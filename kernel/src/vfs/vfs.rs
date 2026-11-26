// POSIX-facing VFS facade. Keep the public API here stable; implementations
// are split by responsibility in the sibling vfs_*.rs modules.

pub const O_RDONLY: u8 = 0x00;
pub const O_WRONLY: u8 = 0x01;
pub const O_RDWR: u8 = 0x02;
pub const O_CREAT: u8 = 0x04;
pub const O_TRUNC: u8 = 0x08;
pub const O_APPEND: u8 = 0x10;
pub const O_EXCL: u8 = 0x20;
/// 内部 flag：调用方要求打开结果必须是目录（POSIX O_DIRECTORY）。
pub const O_DIRECTORY: u8 = 0x40;
/// 内部 flag：末段是符号链接时返回 ELOOP（POSIX O_NOFOLLOW）。
pub const O_NOFOLLOW: u8 = 0x80;

pub const SEEK_SET: u8 = 0;
pub const SEEK_CUR: u8 = 1;
pub const SEEK_END: u8 = 2;

pub const MAX_PATH: usize = 4096;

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
    ELOOP,
    ENOTEMPTY,
    EROFS,
    EBUSY,
    EAGAIN,
    EXDEV,
    EMFILE,
    /// 后端不存在/已摘除（注册表中无实现）。V3：绝不回退到别家实现。
    ENODEV,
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
            Errno::ELOOP => "too many symbolic links",
            Errno::ENOTEMPTY => "directory not empty",
            Errno::EROFS => "read-only file system",
            Errno::EBUSY => "device or resource busy",
            Errno::EAGAIN => "resource temporarily unavailable",
            Errno::EXDEV => "invalid cross-device link",
            Errno::EMFILE => "too many open files",
            Errno::ENODEV => "no such device",
        }
    }
}

#[derive(Clone, Copy)]
pub struct Stat {
    pub ino: u64,
    pub size: u64,
    /// 兼容旧 40 字节 wire 的布尔字段；新代码用 `kind`。
    pub is_dir: bool,
    pub kind: crate::inode::InodeKind,
    pub nlink: u16,
    /// 挂载实例 id（跨设备判断用；根卷=1）。
    pub dev: u32,
    pub rdev: u32,
    pub ctime: u64,
    pub mtime: u64,
    pub uid: u32,
    pub gid: u16,
    pub mode: u16,
}

impl Stat {
    /// 供只有 is_dir/size 的合成节点（procfs、shm、service）使用。
    pub fn synthetic(
        ino: u64,
        size: u64,
        is_dir: bool,
        mtime: u64,
        uid: u32,
        gid: u16,
        mode: u16,
    ) -> Self {
        Stat {
            ino,
            size,
            is_dir,
            kind: if is_dir {
                crate::inode::InodeKind::Directory
            } else {
                crate::inode::InodeKind::File
            },
            nlink: 1,
            dev: 0,
            rdev: 0,
            ctime: 0,
            mtime,
            uid,
            gid,
            mode,
        }
    }
}

#[path = "vfs_dir.rs"]
mod dir;
#[path = "vfs_fd.rs"]
mod fd;
#[path = "vfs_io.rs"]
mod io;
#[path = "vfs_lock.rs"]
mod lock;
#[path = "vfs_wbuf.rs"]
mod wbuf;
#[path = "vfs_path.rs"]
mod path;
#[path = "vfs_mount.rs"]
pub mod mount;

pub use self::dir::{
    fd_is_dir, hardlink, mkdir, readdir_fd_typed, readlink, rename, rewind_readdir_fd, rmdir, symlink, unlink,
};
pub use self::fd::{close, dup, fd_node_id, fd_path, get_flags, open, open_at, set_flags};
pub(crate) use self::fd::init_table;
pub use self::io::{fstat, lseek, lstat, pread, pwrite, read, stat, truncate_fd, write};
pub use self::lock::{
    file_key, get_conflicting_lock, release_file_locks, release_pid_locks, set_record_lock,
    unlock_record_lock, FileKey, F_RDLCK, F_UNLCK, F_WRLCK,
};
pub use self::path::{chdir, getcwd, lexical_resolve_into, resolve_into};
pub use self::wbuf::{flush_all, flush_fd};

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
    check_access_as(path, access, false)
}

/// `real == true` implements POSIX access(2): real uid/gid are used.
/// `real == false` uses effective ids (open/exec/faccessat AT_EACCESS).
pub fn check_access_as(
    path: &str,
    access: crate::security::Access,
    real: bool,
) -> Result<(), Errno> {
    let mut abs_buf = [0u8; MAX_PATH];
    let len = resolve_into(path, &mut abs_buf)?;
    let abs = core::str::from_utf8(&abs_buf[..len]).map_err(|_| Errno::EINVAL)?;
    if matches!(access, crate::security::Access::Write) {
        ensure_mutable_path(abs)?;
    }
    let stat = crate::fs_driver::FsBackend::for_path(abs).stat(abs)?;
    // V8：凭据走 per-CPU 缓存，避免每笔 open/access 再取全局 PROCS。
    let mut creds = crate::security::current();
    if real {
        creds = creds.as_real();
    }
    if crate::security::allows(creds, stat.uid, stat.gid, stat.mode, access) {
        Ok(())
    } else {
        crate::audit::record("access", abs, false, "EACCES");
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

/// Directory-name portion of an absolute path ("/" for the root itself).
pub(crate) fn parent_of(abs: &str) -> &str {
    match abs.rfind('/') {
        Some(0) => "/",
        Some(i) => &abs[..i],
        None => "/",
    }
}

/// Sticky-bit (S_ISVTX) restriction: inside a sticky directory only root,
/// the directory owner, or the owner of the entry being removed/replaced
/// may remove or rename it.  Service backends never carry S_ISVTX (their
/// chmod is a stub), so they are skipped to avoid extra rpc points.
pub(crate) fn check_sticky(parent_abs: &str, entry_abs: &str) -> Result<(), Errno> {
    let creds = crate::security::current();
    if creds.is_root() {
        return Ok(());
    }
    let backend = crate::fs_driver::FsBackend::for_path(parent_abs);
    if backend.is_service() {
        return Ok(());
    }
    let pst = backend.stat(parent_abs)?;
    if pst.mode & crate::security::S_ISVTX == 0 || creds.euid == pst.uid {
        return Ok(());
    }
    if let Ok(est) = backend.stat(entry_abs) {
        if creds.euid == est.uid {
            return Ok(());
        }
    }
    crate::audit::record("sticky", entry_abs, false, "EPERM");
    Err(Errno::EPERM)
}

pub fn chmod(path: &str, mode: u16) -> Result<(), Errno> {
    if mode & !0o7777 != 0 {
        return Err(Errno::EINVAL);
    }
    let mut abs_buf = [0u8; MAX_PATH];
    let len = resolve_into(path, &mut abs_buf)?;
    let abs = core::str::from_utf8(&abs_buf[..len]).map_err(|_| Errno::EINVAL)?;
    ensure_mutable_path(abs)?;
    let backend = crate::fs_driver::FsBackend::for_path(abs);
    // Service backends: skip the parent-search stat (extra rpc point beside
    // the chmod/stat rpcs below; replay could ping-pong between them).
    if !backend.is_service() {
        check_parent_search(abs)?;
    }
    let stat = backend.stat(abs)?;
    let creds = crate::security::current();
    if !creds.is_root() && creds.euid != stat.uid {
        crate::audit::record("chmod", abs, false, "EPERM");
        return Err(Errno::EPERM);
    }
    let r = backend.chmod(abs, mode);
    if r.is_ok() {
        crate::audit::record("chmod", abs, true, "");
    }
    r
}

pub fn set_times(path: &str, atime: (u64, u32), mtime: (u64, u32)) -> Result<(), Errno> {
    let mut abs_buf = [0u8; MAX_PATH];
    let len = resolve_into(path, &mut abs_buf)?;
    let abs = core::str::from_utf8(&abs_buf[..len]).map_err(|_| Errno::EINVAL)?;
    ensure_mutable_path(abs)?;
    check_parent_search(abs)?;
    let backend = crate::fs_driver::FsBackend::for_path(abs);
    backend.set_times(abs, atime, mtime)
}

pub fn chown(path: &str, uid: u32, gid: u32) -> Result<(), Errno> {
    let mut abs_buf = [0u8; MAX_PATH];
    let len = resolve_into(path, &mut abs_buf)?;
    let abs = core::str::from_utf8(&abs_buf[..len]).map_err(|_| Errno::EINVAL)?;
    ensure_mutable_path(abs)?;
    let backend = crate::fs_driver::FsBackend::for_path(abs);
    // Service backends: the parent-search stat would be a second rpc point
    // beside the chown rpc itself (replay could ping-pong between them);
    // /dev /sys roots are traversable for everyone, so skip it.
    if !backend.is_service() {
        check_parent_search(abs)?;
    }
    let creds = crate::security::current();
    if !creds.is_root() {
        // Owner may keep the uid and move the file into one of their groups.
        let st = backend.stat(abs)?;
        if creds.euid != st.uid {
            crate::audit::record("chown", abs, false, "EPERM");
            return Err(Errno::EPERM);
        }
        let new_gid = if gid == u32::MAX { st.gid as u32 } else { gid };
        if new_gid as u16 != st.gid && !creds.in_group(new_gid as u16) {
            crate::audit::record("chown", abs, false, "EPERM");
            return Err(Errno::EPERM);
        }
        if uid != u32::MAX && uid != st.uid {
            crate::audit::record("chown", abs, false, "EPERM");
            return Err(Errno::EPERM);
        }
        // A chown (even a group-only one) drops the privileged bits.
        if st.mode & (crate::security::S_ISUID | crate::security::S_ISGID) != 0 {
            backend.chmod(abs, st.mode & !(crate::security::S_ISUID | crate::security::S_ISGID))?;
        }
        let r = backend.chown(abs, uid, gid);
        if r.is_ok() {
            crate::audit::record("chown", abs, true, "");
        }
        return r;
    }
    let r = backend.chown(abs, uid, gid);
    if r.is_ok() {
        crate::audit::record("chown", abs, true, "");
    }
    r
}

/// POSIX: a newly created node is owned by the creator (euid/egid).
/// redoxfs inherits the parent's owner on create, so the ownership is
/// corrected right after creation; S_ISGID inheritance
/// (`inherit_parent_sgid`) may override the gid again afterwards.
pub(crate) fn set_creator_owner(path: &str) {
    let creds = crate::security::current();
    if creds.is_root() {
        return; // root-owned files are the correct default for root
    }
    let backend = crate::fs_driver::FsBackend::for_path(path);
    if backend.is_service() {
        return;
    }
    if let Ok(st) = backend.stat(path) {
        if st.uid != creds.euid {
            let _ = backend.chown(path, creds.euid, creds.egid as u32);
        }
    }
}

/// S_ISGID directory inheritance, applied after create/mkdir: when the
/// parent directory carries S_ISGID the new node adopts the parent's gid
/// (instead of the creator's egid), and a new directory additionally keeps
/// the S_ISGID bit (this runs after the umask chmod, so umask cannot strip
/// it).  Best effort: failures leave the default ownership in place.
pub(crate) fn inherit_parent_sgid(path: &str, is_dir: bool) {
    let mut abs_buf = [0u8; MAX_PATH];
    let Ok(len) = resolve_into(path, &mut abs_buf) else {
        return;
    };
    let abs = match core::str::from_utf8(&abs_buf[..len]) {
        Ok(a) => a,
        Err(_) => return,
    };
    let backend = crate::fs_driver::FsBackend::for_path(abs);
    if backend.is_service() {
        return;
    }
    let Ok(pst) = backend.stat(parent_of(abs)) else {
        return;
    };
    if pst.mode & crate::security::S_ISGID == 0 {
        return;
    }
    if let Ok(st) = backend.stat(abs) {
        if st.gid != pst.gid {
            let _ = backend.chown(abs, st.uid, pst.gid as u32);
        }
        if is_dir && st.mode & crate::security::S_ISGID == 0 {
            let _ = backend.chmod(abs, st.mode | crate::security::S_ISGID);
        }
    }
}

/// POSIX: a successful write by a non-root caller clears the setuid/setgid
/// bits of the written file (the write path already proves write access, so
/// this bypasses the chmod ownership check on purpose).
pub(crate) fn clear_priv_bits_on_write(path: &str) {
    let creds = crate::security::current();
    if creds.is_root() {
        return;
    }
    let backend = crate::fs_driver::FsBackend::for_path(path);
    if backend.is_service() {
        return;
    }
    if let Ok(st) = backend.stat(path) {
        if st.mode & (crate::security::S_ISUID | crate::security::S_ISGID) != 0 {
            let _ = backend.chmod(
                path,
                st.mode & !(crate::security::S_ISUID | crate::security::S_ISGID),
            );
        }
    }
}

/// POSIX access(2) / faccessat(2).  `effective == false` selects real ids
/// (access/faccessat without AT_EACCESS); true selects effective ids.
pub fn access(path: &str, mode: u8, effective: bool) -> Result<(), Errno> {
    if mode & !0x07 != 0 {
        return Err(Errno::EINVAL);
    }
    if mode == 0 {
        return stat(path).map(|_| ());
    }
    if mode & 4 != 0 {
        check_access_as(path, crate::security::Access::Read, !effective)?;
    }
    if mode & 2 != 0 {
        check_access_as(path, crate::security::Access::Write, !effective)?;
    }
    if mode & 1 != 0 {
        check_access_as(path, crate::security::Access::Execute, !effective)?;
    }
    Ok(())
}
