// sys_fs.rs — Filesystem syscalls:
//   read / write / open / close / creat / unlink / chdir / mknod /
//   rename / mkdir / rmdir / getcwd / rtc_read

use super::*;

/// Rights granted to a file descriptor at open time.  The capability table is
/// the enforcement point for read/write; deriving rights from the access mode
/// keeps O_RDONLY/O_WRONLY/O_RDWR meaningful even after cap_restrict.
fn file_rights(vfs_flags: u8) -> u32 {
    let mut rights = process::CAP_DUP | process::CAP_TRANSFER;
    if vfs_flags & 0x03 != O_WRONLY {
        rights |= process::CAP_READ;
    }
    if vfs_flags & 0x03 != O_RDONLY {
        rights |= process::CAP_WRITE;
    }
    rights
}

fn read_right_mask(object: &CapObject) -> u32 {
    match object {
        CapObject::File(_)
        | CapObject::PtyMaster(_)
        | CapObject::PtySlave(_)
        | CapObject::TimerFd(_)
        | CapObject::Socket(_)
        | CapObject::PortRecv(_)
        | CapObject::Stdin => process::CAP_READ,
        _ => 0,
    }
}

fn write_right_mask(object: &CapObject) -> u32 {
    match object {
        CapObject::File(_)
        | CapObject::PtyMaster(_)
        | CapObject::PtySlave(_)
        | CapObject::Socket(_)
        | CapObject::PortSend(_)
        | CapObject::Stdout
        | CapObject::Stderr => process::CAP_WRITE,
        _ => 0,
    }
}
use crate::sync::mutex::Mutex;
use crate::sync::condvar::Condvar;
use alloc::collections::BTreeMap;
use alloc::vec::Vec;

// File reads use a stack-local 4KiB chunk buffer (see sys_read File arm):
// a global buffer would have to be locked across vfs::read, and service
// backends can ERESTART-replay the whole syscall — the abandoned frame
// would leak the guard forever (存量修复).

fn map_vfs_errno(err: vfs::Errno) -> i32 {
    match err {
        vfs::Errno::ENOENT => ENOENT,
        vfs::Errno::EACCES => EACCES,
        vfs::Errno::EPERM => EPERM,
        vfs::Errno::EEXIST => EEXIST,
        vfs::Errno::EISDIR => EISDIR,
        vfs::Errno::ENOTDIR => ENOTDIR,
        vfs::Errno::ELOOP => ELOOP,
        vfs::Errno::EBADF => EBADF,
        vfs::Errno::EINVAL => EINVAL,
        vfs::Errno::ENOSPC => ENOSPC,
        vfs::Errno::ENAMETOOLONG => ENAMETOOLONG,
        vfs::Errno::EFBIG => EFBIG,
        vfs::Errno::ENOTEMPTY => ENOTEMPTY,
        vfs::Errno::EROFS => EROFS,
        vfs::Errno::EBUSY => EBUSY,
        vfs::Errno::EAGAIN => EAGAIN,
        vfs::Errno::EXDEV => EXDEV,
        vfs::Errno::EMFILE => EMFILE,
        vfs::Errno::ENODEV => ENODEV,
        _ => EIO,
    }
}

const AT_FDCWD: i32 = -100;
const AT_REMOVEDIR: u32 = 0x200;
const AT_SYMLINK_NOFOLLOW: u32 = 0x100;

fn resolve_at_path(dirfd: i32, path_ptr: u64, out: &mut [u8; vfs::MAX_PATH]) -> Result<usize, i32> {
    let mut raw = [0u8; vfs::MAX_PATH];
    copy_user_str(path_ptr, &mut raw).map_err(|_| EFAULT)?;
    let path = str_from_buf(&raw);
    if path.starts_with('/') || dirfd == AT_FDCWD {
        return vfs::resolve_into(path, out).map_err(map_vfs_errno);
    }
    let Some(slot) = current_proc_slot() else { return Err(ESRCH); };
    if dirfd < 0 || fd_entry(slot, dirfd as usize).is_free() {
        return Err(EBADF);
    }
    let entry = fd_entry(slot, dirfd as usize);
    let vfd = match entry.object {
        CapObject::File(v) if v >= 0 => v,
        _ => return Err(ENOTDIR),
    };
    if !vfs::fd_is_dir(vfd as usize) {
        return Err(ENOTDIR);
    }
    let mut base = [0u8; vfs::MAX_PATH];
    let base_len = vfs::fd_path(vfd as usize, &mut base).map_err(map_vfs_errno)?;
    let mut joined = [0u8; vfs::MAX_PATH];
    let mut len = base_len;
    if len > 1 && base[len - 1] != b'/' {
        if len >= joined.len() {
            return Err(ENAMETOOLONG);
        }
        joined[len] = b'/';
        len += 1;
    }
    if len + path.len() > joined.len() {
        return Err(ENAMETOOLONG);
    }
    joined[..base_len].copy_from_slice(&base[..base_len]);
    joined[len..len + path.len()].copy_from_slice(path.as_bytes());
    let joined = core::str::from_utf8(&joined[..len + path.len()]).map_err(|_| EINVAL)?;
    vfs::resolve_into(joined, out).map_err(map_vfs_errno)
}

/// 用户 fd → 全局 FDS 索引(cap 表翻译)。
///
/// 全局 FDS 是跨进程共享的单表,用户 fd 只是本进程 cap 表的槽号;漏翻译
/// 的调用会作用到**其它进程的同号全局槽**——槽空闲则 EBADF("seek errno=-9"),
/// 占用则静默挪走他人文件偏移(读错位 → header/digest mismatch/EOF 轮转,
/// 即 exec 间歇失败风暴的总根因)。
pub(super) fn resolve_vfd(fd: u32) -> Result<usize, i32> {
    let Some(slot) = current_proc_slot() else { return Err(ESRCH); };
    let entry = fd_entry(slot, fd as usize);
    match entry.object {
        CapObject::File(v) if v >= 0 => Ok(v as usize),
        _ => Err(EBADF),
    }
}

pub(super) fn sys_lseek(fd: u32, offset: i64, whence: u32) -> i64 {
    if whence > u8::MAX as u32 {
        return EINVAL as i64;
    }
    let vfd = match resolve_vfd(fd) {
        Ok(v) => v,
        Err(e) => return e as i64,
    };
    match vfs::lseek(vfd, offset, whence as u8) {
        Ok(pos) if pos <= i64::MAX as u64 => pos as i64,
        Ok(_) => EFBIG as i64,
        Err(e) => map_vfs_errno(e) as i64,
    }
}

pub(super) fn sys_ftruncate(fd: u32, len: u64) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let entry = fd_entry(slot, fd as usize);
    if !entry.has(process::CAP_WRITE) {
        return EPERM;
    }
    // POSIX：命名内存对象用 ftruncate 决定长度（shm_open 初值为一页占位）。
    if let CapObject::ShmRegion(shm_id) = entry.object {
        return match crate::ipc_shm::shm_resize(shm_id, len) {
            Ok(()) => 0,
            Err(e) => e,
        };
    }
    let vfd = match resolve_vfd(fd) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let r = vfs::truncate_fd(vfd, len);
    if r.is_ok() {
        let mut pbuf = [0u8; vfs::MAX_PATH];
        if let Ok(n) = vfs::fd_path(vfd, &mut pbuf) {
            if let Ok(name) = core::str::from_utf8(&pbuf[..n]) {
                drop_setid_on_write(name);
            }
        }
    }
    r.map_or_else(map_vfs_errno, |_| 0)
}

/// 非 root 截断一个 set-id 文件时清掉 setuid/setgid 位。
///
/// POSIX 不强制（Linux 语义），但这堵住了"改内容后仍保留提权位"的经典提权路径。
/// 只在 truncate/带 O_TRUNC 的 open 上做：普通 write 每次都 stat 代价太高，
/// 而"先截断再写"已经覆盖了绝大多数真实替换流程。
fn drop_setid_on_write(path: &str) {
    let cred = crate::security::current();
    if cred.is_root() {
        return;
    }
    if let Ok(st) = vfs::stat(path) {
        if st.mode & 0o6000 != 0 {
            let _ = vfs::chmod(path, st.mode & !0o6000);
        }
    }
}

// ---- 存储宗卷管理(P1:/Volumes 自动挂载体系,root 权限) ----

fn vol_root_guard() -> i32 {
    if crate::security::current().is_root() {
        0
    } else {
        EPERM
    }
}

/// mount(disk):挂载 AHCI 数据盘到 /Volumes/diskN(名字自动分配)。
pub(super) fn sys_vol_mount(disk: u32) -> i32 {
    if let Some(e) = non_zero_or(vol_root_guard()) {
        return e;
    }
    crate::volumes::mount(disk as usize).map_or_else(map_fs_error, |_| 0)
}

/// umount(name):按名卸载(/Volumes/<name>),先冲块缓存。
pub(super) fn sys_vol_umount(name_ptr: u64) -> i32 {
    if let Some(e) = non_zero_or(vol_root_guard()) {
        return e;
    }
    let mut name = [0u8; 64];
    if unsafe { copy_user_str(name_ptr, &mut name) }.is_err() {
        return EFAULT;
    }
    let name = str_from_buf(&name);
    crate::volumes::unmount(name).map_or_else(map_fs_error, |_| 0)
}

/// vol_name(disk, buf, max):查询该盘登记卷的挂载点名(不含 /Volumes/)。
/// 返回名字长度;-1=未登记。mount 后的名字由登记顺序/持久名决定。
pub(super) fn sys_vol_name(disk: u32, buf: u64, max: u32) -> i32 {
    let Some(name) = crate::volumes::vol_name(disk as usize) else {
        return -1;
    };
    if buf == 0 || max == 0 {
        return -1;
    }
    let n = (name.len() + 1).min(max as usize);
    if check_user_ptr(buf, n as u64).is_err() {
        return EFAULT;
    }
    let mut out = alloc::vec![0u8; n];
    out[..name.len()].copy_from_slice(name.as_bytes());
    if copy_to_user(buf, &out).is_err() {
        return EFAULT;
    }
    name.len() as i32
}

/// scan():USB 热插拔对账。devmgr 周期调用(root)。把新插 MSC 盘登记为
/// 占位卷、拔出的盘摘除卷登记。调用纪律:必须在进程上下文——含 root 卷
/// FS 写(建/删占位目录),绝不可从 IRQ 上下文跑(曾放在 sched tick 直接
/// 执行,撞上持 redoxfs/blkcache 锁的线程即 IRQ 内自旋冻结全机)。
pub(super) fn sys_vol_scan() -> i32 {
    if let Some(e) = non_zero_or(vol_root_guard()) {
        return e;
    }
    // USB MSC 盘与 AHCI 数据盘一视同仁:卷登记/摘除在本调用(devmgr 进程
    // 上下文)执行——含 root 卷 FS 写,IRQ 上下文禁入。
    crate::kmod::usb_reconcile_volumes();
    0
}

/// mkfs(disk, kind):格式化数据盘。kind 经 b 寄存器:b'x'=exFAT,
/// 其余(含 0)=FAT32(默认)。
pub(super) fn sys_fs_mkfs(disk: u32, kind: u64) -> i32 {
    if let Some(e) = non_zero_or(vol_root_guard()) {
        return e;
    }
    if disk == 0 {
        return EINVAL;
    }
    match crate::volumes::mkfs_kind(disk as usize, kind as u8) {
        Ok(()) => 0,
        Err(_) => EIO,
    }
}

/// mount(path, kind)：V7 运行期挂载点（kind: 0=Redox 1=Proc 2=Dev 3=Sys）。
/// 只允许 root，且挂载点必须在 rootfs 既有顶层目录内。
pub(super) fn sys_mount(path_ptr: u64, kind: u64) -> i32 {
    if !crate::security::current().is_root() {
        return EPERM;
    }
    let mut raw = [0u8; vfs::MAX_PATH];
    let n = match copy_user_str(path_ptr, &mut raw) {
        Ok(n) => n,
        Err(e) => return e,
    };
    let path = str_from_buf(&raw[..n]);
    let backend = match kind {
        0 => crate::fs_driver::FsBackend::Redox,
        1 => crate::fs_driver::FsBackend::Proc,
        2 => crate::fs_driver::FsBackend::Dev,
        3 => crate::fs_driver::FsBackend::Sys,
        _ => return EINVAL,
    };
    match crate::vfs::mount::mount(path, backend) {
        Ok(()) => 0,
        Err(e) => map_vfs_errno(e),
    }
}

/// umount(path)：删除动态挂载点；内置基线不可卸载。
pub(super) fn sys_umount(path_ptr: u64) -> i32 {
    if !crate::security::current().is_root() {
        return EPERM;
    }
    let mut raw = [0u8; vfs::MAX_PATH];
    let n = match copy_user_str(path_ptr, &mut raw) {
        Ok(n) => n,
        Err(e) => return e,
    };
    let path = str_from_buf(&raw[..n]);
    match crate::vfs::mount::umount(path) {
        Ok(()) => 0,
        Err(e) => map_vfs_errno(e),
    }
}

fn map_fs_error(e: crate::filesystem::FsError) -> i32 {
    use crate::filesystem::FsError;
    match e {
        FsError::NotFound => ENOENT,
        FsError::NotDir => ENOTDIR,
        FsError::IsDir => EISDIR,
        FsError::Exists => EEXIST,
        FsError::NoSpace => ENOSPC,
        FsError::Io => EIO,
        FsError::InvalidArg => EINVAL,
        FsError::NameTooLong => ENAMETOOLONG,
        FsError::NotEmpty => ENOTEMPTY,
        FsError::ReadOnly => EROFS,
        FsError::OperationNotPermitted => EPERM,
        FsError::PermDenied => EACCES,
        FsError::NoDevice => ENODEV,
    }
}

fn non_zero_or(v: i32) -> Option<i32> {
    if v == 0 {
        None
    } else {
        Some(v)
    }
}

pub(super) fn sys_access(path_ptr: u64, mode: u32) -> i32 {
    if mode > 7 {
        return EINVAL;
    }
    let mut pbuf = [0u8; vfs::MAX_PATH];
    if copy_user_str(path_ptr, &mut pbuf).is_err() {
        return EFAULT;
    }
    // POSIX access(2): real uid/gid, not effective.
    vfs::access(str_from_buf(&pbuf), mode as u8, false).map_or_else(map_vfs_errno, |_| 0)
}

pub(super) fn sys_umask(mask: u32) -> i32 {
    if mask & !0o7777 != 0 {
        return EINVAL;
    }
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    process::with_slot(slot, |p| {
        let old = p.creds.umask;
        p.creds.umask = mask as u16;
        old as i32
    })
    .unwrap_or(ESRCH)
}

pub(super) fn sys_fstatat(dirfd: i32, path_ptr: u64, out_ptr: u64, flags: u32) -> i32 {
    // 旧 40 字节接口保留兼容；AT_SYMLINK_NOFOLLOW 走 lstat 语义。
    if flags & !AT_SYMLINK_NOFOLLOW != 0 {
        return EINVAL;
    }
    let mut path = [0u8; vfs::MAX_PATH];
    let len = match resolve_at_path(dirfd, path_ptr, &mut path) {
        Ok(n) => n,
        Err(e) => return e,
    };
    let name = core::str::from_utf8(&path[..len]).unwrap_or("");
    let r = if flags & AT_SYMLINK_NOFOLLOW != 0 {
        vfs::lstat(name)
    } else {
        vfs::stat(name)
    };
    match r {
        // The Forma libc passes a 40-byte FileMeta scratch buffer here, then
        // expands it into its public libc::stat layout itself.
        Ok(st) => copy_meta(out_ptr, st),
        Err(e) => map_vfs_errno(e),
    }
}

pub(super) fn sys_mkdirat(dirfd: i32, path_ptr: u64, mode: u32) -> i32 {
    if mode & !0o7777 != 0 {
        return EINVAL;
    }
    let mut path = [0u8; vfs::MAX_PATH];
    let len = match resolve_at_path(dirfd, path_ptr, &mut path) {
        Ok(n) => n,
        Err(e) => return e,
    };
    let name = core::str::from_utf8(&path[..len]).unwrap_or("");
    match vfs::mkdir(name) {
        Ok(()) => {
            let r = vfs::chmod(
                name,
                ((mode as u16) & 0o7777) & !crate::security::current().umask,
            );
            vfs::set_creator_owner(name);
            vfs::inherit_parent_sgid(name, true);
            r.map_or_else(map_vfs_errno, |_| 0)
        }
        Err(e) => map_vfs_errno(e),
    }
}

pub(super) fn sys_faccessat(dirfd: i32, path_ptr: u64, mode: u32, flags: u32) -> i32 {
    const AT_EACCESS: u32 = 0x200;
    if flags & !AT_EACCESS != 0 {
        return EINVAL;
    }
    let mut path = [0u8; vfs::MAX_PATH];
    let len = match resolve_at_path(dirfd, path_ptr, &mut path) {
        Ok(n) => n,
        Err(e) => return e,
    };
    let name = core::str::from_utf8(&path[..len]).unwrap_or("");
    vfs::access(name, mode as u8, flags & AT_EACCESS != 0).map_or_else(map_vfs_errno, |_| 0)
}

/// POSIX chmod 权限：必须是文件 owner 或 root（否则 EPERM）。
fn chmod_permitted(name: &str) -> bool {
    let cred = crate::security::current();
    if cred.is_root() {
        return true;
    }
    match vfs::stat(name) {
        Ok(st) => st.uid == cred.euid,
        // 路径不存在/不可读：放行给 vfs::chmod，由它返回正确 errno（ENOENT 等）。
        Err(_) => true,
    }
}

pub(super) fn sys_fchmodat(dirfd: i32, path_ptr: u64, mode: u32, _flags: u32) -> i32 {
    if mode & !0o7777 != 0 {
        return EINVAL;
    }
    let mut path = [0u8; vfs::MAX_PATH];
    let len = match resolve_at_path(dirfd, path_ptr, &mut path) {
        Ok(n) => n,
        Err(e) => return e,
    };
    let name = core::str::from_utf8(&path[..len]).unwrap_or("");
    // POSIX：只有 owner 或 root 能改 mode。
    if !chmod_permitted(name) {
        return EPERM;
    }
    vfs::chmod(name, mode as u16).map_or_else(map_vfs_errno, |_| 0)
}

pub(super) fn sys_fchownat(dirfd: i32, path_ptr: u64, owner: u32, gid: u32, _flags: u32) -> i32 {
    let mut path = [0u8; vfs::MAX_PATH];
    let len = match resolve_at_path(dirfd, path_ptr, &mut path) {
        Ok(n) => n,
        Err(e) => return e,
    };
    let name = core::str::from_utf8(&path[..len]).unwrap_or("");
    vfs::chown(name, owner, gid).map_or_else(map_vfs_errno, |_| 0)
}

pub(super) fn sys_unlinkat(dirfd: i32, path_ptr: u64, flags: u32) -> i32 {
    if flags & !AT_REMOVEDIR != 0 {
        return EINVAL;
    }
    let mut path = [0u8; vfs::MAX_PATH];
    let len = match resolve_at_path(dirfd, path_ptr, &mut path) {
        Ok(n) => n,
        Err(e) => return e,
    };
    let name = core::str::from_utf8(&path[..len]).unwrap_or("");
    let was_fifo = if flags & AT_REMOVEDIR == 0 {
        fifo_unlink_mark(name)
    } else {
        None
    };
    let result = if flags & AT_REMOVEDIR != 0 {
        vfs::rmdir(name)
    } else {
        vfs::unlink(name)
    };
    match result {
        Ok(_) => {
            if let Some(ino) = was_fifo {
                crate::ipc_fifo::remove(ino);
            }
            0
        }
        Err(e) => map_vfs_errno(e),
    }
}

pub(super) fn sys_renameat(old_dirfd: i32, old_ptr: u64, new_dirfd: i32, new_ptr: u64) -> i32 {
    let mut old = [0u8; vfs::MAX_PATH];
    let mut new = [0u8; vfs::MAX_PATH];
    let old_len = match resolve_at_path(old_dirfd, old_ptr, &mut old) {
        Ok(n) => n,
        Err(e) => return e,
    };
    let new_len = match resolve_at_path(new_dirfd, new_ptr, &mut new) {
        Ok(n) => n,
        Err(e) => return e,
    };
    let old_name = core::str::from_utf8(&old[..old_len]).unwrap_or("");
    let new_name = core::str::from_utf8(&new[..new_len]).unwrap_or("");
    vfs::rename(old_name, new_name).map_or_else(map_vfs_errno, |_| 0)
}

pub(super) fn sys_symlink(target_ptr: u64, link_dirfd: i32, link_ptr: u64) -> i32 {
    let mut target = [0u8; vfs::MAX_PATH];
    if copy_user_str(target_ptr, &mut target).is_err() {
        return EFAULT;
    }
    let target_str = str_from_buf(&target);
    let mut link = [0u8; vfs::MAX_PATH];
    let llen = match resolve_at_path(link_dirfd, link_ptr, &mut link) {
        Ok(n) => n,
        Err(e) => return e,
    };
    let link_str = core::str::from_utf8(&link[..llen]).unwrap_or("");
    vfs::symlink(target_str, link_str).map_or_else(map_vfs_errno, |_| 0)
}

pub(super) fn sys_link(old_dirfd: i32, old_ptr: u64, new_dirfd: i32, new_ptr: u64) -> i32 {
    let mut old = [0u8; vfs::MAX_PATH];
    let olen = match resolve_at_path(old_dirfd, old_ptr, &mut old) {
        Ok(n) => n,
        Err(e) => return e,
    };
    let mut new = [0u8; vfs::MAX_PATH];
    let nlen = match resolve_at_path(new_dirfd, new_ptr, &mut new) {
        Ok(n) => n,
        Err(e) => return e,
    };
    let old_str = core::str::from_utf8(&old[..olen]).unwrap_or("");
    let new_str = core::str::from_utf8(&new[..nlen]).unwrap_or("");
    vfs::hardlink(old_str, new_str).map_or_else(map_vfs_errno, |_| 0)
}

fn resolve_proc_exe(rest: &[u8]) -> Option<alloc::string::String> {
    let slash = rest.iter().position(|&b| b == b'/')?;
    let id = &rest[..slash];
    if &rest[slash + 1..] != b"exe" {
        return None;
    }
    let pid: u32 = if id == b"self" {
        crate::sched::current_pid()
    } else {
        core::str::from_utf8(id).ok()?.parse().ok()?
    };
    let exe = crate::process::with_process(pid, |p| {
        if p.exe.is_empty() {
            None
        } else {
            Some(p.exe.clone())
        }
    })?;
    exe
}

/// Resolve a kernel-generated procfs exe symlink target. Accepts both the
/// canonical `/State/proc/...` tree and the POSIX-compat `/proc/...` alias.
fn proc_exe_target(raw: &[u8]) -> Option<alloc::string::String> {
    if let Some(rest) = raw.strip_prefix(b"/State/proc/") {
        return resolve_proc_exe(rest);
    }
    if let Some(rest) = raw.strip_prefix(b"/proc/") {
        return resolve_proc_exe(rest);
    }
    None
}

pub(super) fn sys_readlink(dirfd: i32, path_ptr: u64, buf_ptr: u64, buf_len: u32) -> i32 {
    if buf_len == 0 {
        return 0;
    }
    if check_user_ptr(buf_ptr, buf_len as u64).is_err() {
        return EFAULT;
    }

    // Synthetic procfs exe links are kernel-generated; readlink returns the
    // target string directly and must never follow the link.
    let mut raw = [0u8; vfs::MAX_PATH];
    if copy_from_user(path_ptr, &mut raw).is_ok() {
        let nul = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
        if let Some(target) = proc_exe_target(&raw[..nul]) {
            let bytes = target.as_bytes();
            let n = bytes.len().min(buf_len as usize);

            if copy_to_user(buf_ptr, &bytes[..n]).is_err() {
                return EFAULT;
            }
            return n as i32;
        }
    }

    let mut path = [0u8; vfs::MAX_PATH];
    let len = match resolve_at_path(dirfd, path_ptr, &mut path) {
        Ok(n) => n,
        Err(e) => return e,
    };
    let name = core::str::from_utf8(&path[..len]).unwrap_or("");
    let mut tmp = [0u8; vfs::MAX_PATH];
    let n = match vfs::readlink(name, &mut tmp) {
        Ok(n) => n,
        Err(e) => return map_vfs_errno(e),
    };
    let n = core::cmp::min(n, buf_len as usize);
    
    if copy_to_user(buf_ptr, &tmp[..n]).is_err() {
        return EFAULT;
    }
    n as i32
}

fn copy_meta(out_ptr: u64, stat: vfs::Stat) -> i32 {
    if check_user_ptr(out_ptr, 40).is_err() {
        return EFAULT;
    }
    let mut out = [0u8; 40];
    out[0..8].copy_from_slice(&stat.size.to_le_bytes());
    out[8..12].copy_from_slice(&(stat.is_dir as u32).to_le_bytes());
    out[12..20].copy_from_slice(&stat.ctime.to_le_bytes());
    out[20..28].copy_from_slice(&stat.mtime.to_le_bytes());
    out[28..32].copy_from_slice(&stat.uid.to_le_bytes());
    out[32..36].copy_from_slice(&(stat.gid as u32).to_le_bytes());
    out[36..40].copy_from_slice(&(stat.mode as u32).to_le_bytes());
    
    if copy_to_user(out_ptr, &out).is_err() {
        return EFAULT;
    }
    0
}

/// 读返回 0 的取证出口（0005 §12.70）。
///
/// `read()` 返回 0 会让 login/shell **静默结束会话**，但只有 pty slave 有
/// 专门的 EOF 探针。这里给其余能返回 0 的 cap 统一打一条事件，用于指认
/// "fdN 到底是哪种对象给出的 EOF"——现场（`sh` 打一半命令就退出、
/// `login exited code=0`）必须先排除"fd0 不是 pty"。
fn note_read_eof(fd: u32, kind: u64, id: u64) {
    // 只关心标准 fd：`cat`/`read_to_string` 之类在第 0 字节读到 0 是**正常**
    // EOF，每次都报 4 行会把串口刷满。真正要抓的是"fd0/1/2 被当成文件/端口
    // 返回 EOF"——那会让会话静默结束。
    if fd > 2 {
        return;
    }
    crate::diag::emit(
        crate::diag::Domain::Tty,
        7,
        ((kind & 0xffff_ffff) << 32) | fd as u64,
        id,
        0,
    );
}

pub(super) fn sys_read(fd: u32, buf_ptr: u64, len: u32) -> i32 {
    if len == 0 {
        return 0;
    }
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let entry = fd_entry(slot, fd as usize);
    if !entry.has(read_right_mask(&entry.object)) {
        return EACCES;
    }

    match entry.object {
        CapObject::None => EBADF,
        CapObject::Stdin => {
            if check_user_ptr(buf_ptr, 1).is_err() {
                return EFAULT;
            }
            // 本调用先??stdin_waiting（ERESTART 重跑时会重新走到这里）；
            {
            // 若下方确实无数据而阻塞，再置位，供键 ?IRQ 精确唤醒??
                let cur_pid = crate::sched::current_pid();
                let cur_tid = crate::sched::current_tid();
                let _ = crate::process::with_thread(cur_pid, cur_tid, |t| {
                    t.stdin_waiting = false;
                });
            }
            // First drain any pending VT100 escape sequence bytes.
            if let Some(b) = pop_escape_byte(slot) {
                
                if copy_to_user(buf_ptr, &[b]).is_err() {
                    return EFAULT;
                }
                return 1;
            }

            // 串口输入优先（调试台 / -serial stdio 直连）：IRQ4 已 push 进 uartchan 环。
            if let Some(b) = crate::driver::uartchan::pop() {
                if copy_to_user(buf_ptr, &[b]).is_err() {
                    return EFAULT;
                }
                return 1;
            }

            {
                let cur_pid = crate::sched::current_pid();
                // 无数据可读：标记正在 ?stdin 后阻塞，键 ??IRQ 精确唤醒??
                let cur_tid = crate::sched::current_tid();
                let _ = crate::process::with_thread(cur_pid, cur_tid, |t| {
                    t.stdin_waiting = true;
                });
            }
            // 有界阻塞(100ms)：串口 stdin 与**所有**以 Stdin 为 fd0 的进程
            // 共享同一个 uart 环。poll 报 POLLIN 之后、read 真正取字节之前，
            // 字节可能被别的读端拿走 → read 在这里无限阻塞，tty 就再也不回
            // 自己的主循环（现场取证：tty st=Blocked kind=0 无定时器，
            // shell 侧 pty 读每 100ms 空转、提示符永不出现）。
            // 带超时阻塞 = 最坏 100ms 后自己重跑一次 read，字节真到了立刻返回。
            let dl = crate::time::now_ns().saturating_add(100_000_000);
            let r = super::sys_time::sleep_until_deadline_restart(dl, true);
            // 信号打断：把"重放整条 syscall"的回退撤掉，EINTR 交回用户态，
            // 否则 read 会被核内无限重启、trap 动作永远等不到（V13）。
            if let Some(e) = crate::syscall::interrupted_restart(r) {
                return e;
            }
            return r;
        }
        CapObject::Stdout | CapObject::Stderr => EBADF,
        CapObject::File(vfd) => {
            if vfd < 0 {
                return EBADF;
            }
            let want = len.min(32 * 1024) as usize;
            if check_user_ptr(buf_ptr, want as u64).is_err() {
                return EFAULT;
            }
            // 分段读:栈上 4KiB 缓冲,不持任何全局锁跨 vfs::read——service
            // 后端 read_at 可走 svc_wait 触发 ERESTART 重放,重放会放弃整个
            // 内核栈,跨 rpc 持锁的守卫永不 Drop → 锁永久泄漏(存量 bug,
            // 此前整机 File read 随之挂死)。栈帧被放弃无泄漏,重放后重新
            // 分段执行即可。短读即停:管道/设备"返回当前可用量"的语义
            // 不会被凑满循环改变。
            //
            // 段大小 4K(2026-10-20 32K 实验因栈深 132KiB > 128KiB 回滚;
            // 8K 实测栈用量已达 113KiB/128KiB,余量仅 ~15KiB,而窗口
            // 缓存命中后每段开销已可忽略——不值得冒险,维持 4K)。
            // 大段需求走窗口页缓存(静态 FILE_CACHE_WIN_BUF,不吃内核栈)。
            let mut kbuf = [0u8; 4096];
            let mut total = 0usize;
            while total < want {
                let chunk = (want - total).min(4096);
                // 取证（0005 §12.33.6 的下一步）：这条是最深的读路径，A 形态的
                // 现场是"栈上返回地址被写成文件/字体数据"。在**请求长度之后**
                // 的整段填 0x5A，读完回查——只要 `vfs::read` 越过 `buf.len()`
                // 写，就立刻现形（而不是等几百次调用后才野跳）。
                kbuf[chunk..].fill(0x5A);
                match vfs::read(vfd as usize, &mut kbuf[..chunk]) {
                    Ok(0) => break,
                    Ok(r) => {
                        if kbuf[chunk..].iter().any(|&b| b != 0x5A) {
                            static N: core::sync::atomic::AtomicU32 =
                                core::sync::atomic::AtomicU32::new(0);
                            if N.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 4 {
                                crate::idt::serial_line(
                                    "[STACK] sys_read: vfs::read wrote past buf.len()",
                                );
                                crate::idt::serial_hex_line("[STACK] chunk=", chunk as u64);
                                crate::idt::serial_hex_line("[STACK] ret=", r as u64);
                                crate::idt::serial_hex_line("[STACK] want=", want as u64);
                            }
                            return EIO;
                        }
                        if copy_to_user(buf_ptr + total as u64, &kbuf[..r]).is_err() {
                            return if total > 0 { total as i32 } else { EFAULT };
                        }
                        total += r;
                        if r < chunk {
                            break;
                        }
                    }
                    Err(_) => {
                        return if total > 0 { total as i32 } else { EIO };
                    }
                }
            }
            if total == 0 {
                note_read_eof(fd, 1, vfd as u64);
            }
            total as i32
        }
        CapObject::PortRecv(idx) => {
            let n = len.min(4096) as usize;
            if check_user_ptr(buf_ptr, n as u64).is_err() {
                return EFAULT;
            }
            // fd 被 fcntl(F_SETFL, O_NONBLOCK) 置为非阻塞时，空读必须返回
            // EAGAIN 让调用方回去 poll，不能在 syscall 里睡死。
            let nonblock = {
                let Some(s) = current_proc_slot() else { return ESRCH; };
                fd_entry(s, fd as usize).rights & process::CAP_NONBLOCK != 0
            };
            let mut kbuf = [0u8; 4096];
            loop {
                match crate::ipc_port::port_stream_read(idx as u32, &mut kbuf[..n]) {
                    // POSIX pipe EOF: once every writer is closed, an empty
                    // read completes with 0 rather than sleeping forever.
                    Ok(0) if crate::ipc_port::port_send_refs(idx as u32) == 0 => {
                        note_read_eof(fd, 2, idx as u64);
                        crate::syscall::cancel_syscall_replay(); // §12.71 回滚：见 syscall.rs
                        return 0;
                    }
                    Ok(0) => {
                        if nonblock {
                            return EAGAIN;
                        }
                    }
                    Ok(r) => {
                        crate::syscall::cancel_syscall_replay(); // §12.71 回滚：见 syscall.rs
                        if copy_to_user(buf_ptr, &kbuf[..r]).is_err() {
                            return EFAULT;
                        }
                        return r as i32;
                    }
                    // 空 + 写端存活 → EAGAIN：阻塞重放，不是错误。此前被误
                    // 映射为 EIO——std spawn 的 CLOEXEC 握手首读必然为空
                    // （子进程尚未写）→ EIO → panic（spawntest 实证）。
                    Err(e) if e == EAGAIN => {
                        if nonblock {
                            return EAGAIN;
                        }
                    }
                    Err(_) => return EIO,
                }
                let pid = crate::sched::current_pid();
                let tid = crate::sched::current_tid();
                let pd_phys = {
                    let Some(pd) = crate::process::with_process(pid, |p| {
                        let pages = ((buf_ptr & 0xFFF) as usize + n + 4095) / 4096;
                        for i in 0..pages {
                            let va = (buf_ptr & !0xFFF) + (i as u64) * 4096;
                            if !crate::vmm::ensure_user_writable(&p.page_dir, &p.vmas, va) {
                                return None;
                            }
                        }
                        Some(p.page_dir.phys)
                    }) else {
                        return ESRCH;
                    };
                    let Some(pd) = pd else {
                        return EFAULT;
                    };
                    pd
                };
                let Some(token) = crate::completion::alloc_read(
                    crate::completion::KIND_PORT_READ,
                    pid,
                    tid,
                    pd_phys,
                    buf_ptr,
                    n as u32,
                    idx as u32,
                ) else {
                    return ENOMEM;
                };
                let _ = crate::process::with_thread(pid, tid, |t| {
                    t.ipc_wait_kind = 2;
                    t.ipc_wait_id = idx as u32;
                    t.state = crate::process::ThreadState::Blocked;
                    t.pending_completion = token;
                    t.sleep_until = 0;
                });
                if crate::ipc_port::port_stream_available(idx as u32) > 0
                    && crate::ipc_port::try_complete_read_token(token)
                {
                    crate::sched::rq_remove_all(pid, tid);
                    let _ = crate::process::with_thread(pid, tid, |t| {
                        if t.pending_completion == token {
                            t.pending_completion = 0;
                        }
                        t.ipc_wait_kind = 0;
                        t.ipc_wait_id = 0;
                        t.state = crate::process::ThreadState::Running;
                    });
                    let r = crate::completion::try_take(token).unwrap_or(0);
                    crate::completion::free(token);
                    return r as i32;
                }
                loop {
                    crate::sched::yield_current();
                    if let Some(r) = crate::completion::try_take(token) {
                        let fr = crate::percpu::current_trapframe();
                        if fr != 0 {
                            unsafe {
                                (*(fr as *mut crate::idt::TrapFrame)).rax = r as u64;
                            }
                        }
                        let _ = crate::process::with_thread(pid, tid, |t| {
                            if t.pending_completion == token {
                                t.pending_completion = 0;
                            }
                            t.ipc_wait_kind = 0;
                            t.ipc_wait_id = 0;
                        });
                        crate::completion::free(token);
                        return r as i32;
                    }
                }
            }
        }

        CapObject::PortSend(_) => EBADF,
        CapObject::Socket(idx) => {
            // 流 socket:read → TCP 接收(rx 记录端口,块 = 一段连续字节;
            // 阻塞模式同 PortRecv:挂 ipc_wait 到 rx 端口,入队即唤醒)
            if check_user_ptr(buf_ptr, len.min(4096) as u64).is_err() {
                return EFAULT;
            }
            if crate::socket::socket_shutdown_flags(idx) & 1 != 0 {
                note_read_eof(fd, 3, idx as u64);
                return 0;
            }
            let Some(rx) = crate::socket::socket_rx_port(idx) else {
                return EBADF;
            };
            if let Some(data) = crate::socket::tcp_recv_record(idx) {
                let n = (data.len() as u32).min(len) as usize;
                if n > 0 && copy_to_user(buf_ptr, &data[..n]).is_err() {
                    return EFAULT;
                }
                if n == 0 {
                    note_read_eof(fd, 3, idx as u64);
                }
                return n as i32;
            }
            let pid = crate::sched::current_pid();
            let tid = crate::sched::current_tid();
            {
                let _ = crate::process::with_thread(pid, tid, |t| {
                    t.ipc_wait_kind = 2;
                    t.ipc_wait_id = rx;
                    t.state = crate::process::ThreadState::Blocked;
                });
            }
            // 双检:记录已在「置 Blocked 前」入队、唤醒已跑过——直接交付
            if let Some(data) = crate::socket::tcp_recv_record(idx) {
                // 自醒守卫:摘除双检窗口内 wake 可能挂上的队列项
                crate::sched::rq_remove_all(pid, tid);
                let _ = crate::process::with_thread(pid, tid, |t| {
                    t.ipc_wait_kind = 0;
                    t.ipc_wait_id = 0;
                    t.state = crate::process::ThreadState::Running;
                });
                let n = (data.len() as u32).min(len) as usize;
                if n > 0 && copy_to_user(buf_ptr, &data[..n]).is_err() {
                    return EFAULT;
                }
                return n as i32;
            }
            block_and_restart_syscall()
        }
        CapObject::TimerFd(idx) => {
            if check_user_ptr(buf_ptr, len as u64).is_err() {
            // timerfd read: 未到期阻塞 ??deadline 后重放本 syscall;disarm 后返 ?0 (EOF)??
                return EFAULT;
            }
            let idx = idx as usize;
            let now = crate::time::now_ns();
            if crate::timerfd::timerfd_readable(idx, now) {
                return match crate::timerfd::timerfd_check_and_take(idx, now) {
                    Ok(n) if n > 0 => {
                        let val = n as u64;
                        
                        if copy_to_user(buf_ptr, &val.to_ne_bytes()).is_err() {
                            return EFAULT;
                        }
                        8
                    }
                    Ok(_) => {
                        note_read_eof(fd, 4, idx as u64);
                        0
                    }
                    Err(e) => e,
                };
            }
            if let Ok(deadline) = crate::timerfd::timerfd_deadline(idx) {
            // 未到期：睡到 next_deadline（timer 堆唤醒）后重 ?syscall，届时可读则返回??
                if deadline > 0 {
                    crate::syscall::sys_time::sleep_until_deadline(deadline, 0);
                    return block_and_restart_syscall();
                }
            }
            // ??armed（disarm / 初始状态）：EOF
            note_read_eof(fd, 4, idx as u64);
            0
        }
        CapObject::PtyMaster(idx) => {
            let n = len.min(4096) as usize;
            if check_user_ptr(buf_ptr, n as u64).is_err() {
                return EFAULT;
            }
            // 与 PortRecv 一致：fcntl(F_SETFL, O_NONBLOCK) 之后空读必须返回
            // EAGAIN 而不是在 syscall 里睡死。控制台 tty 靠这条把主循环变成
            // 全非阻塞——否则"poll 说可读、read 却阻塞"会让 tty 永久卡在
            // read(master) 上，它待投递的输入写不出去、shell 输出也没人读，
            // 双向管道互锁（bootprobe/sudo2 偶发整块控制台死的真因）。
            let nonblock = {
                let Some(s) = current_proc_slot() else { return ESRCH; };
                fd_entry(s, fd as usize).rights & process::CAP_NONBLOCK != 0
            };
            let mut kbuf = [0u8; 4096];
            loop {
                match crate::pty::pty_read_master(idx as usize, &mut kbuf[..n]) {
                    Ok(0) if crate::pty::pty_slave_refs(idx as usize) == 0 => return 0, // EOF
                    Ok(0) => {
                        if nonblock {
                            return EAGAIN;
                        }
                    }
                    Ok(r) => {
                        // 在内核里等到数据：撤销重放意图（§12.70），否则用户态
                        // 会拿字节数当 syscall 号再执行一次（1 → SYS_EXIT(0)）。
                        crate::syscall::cancel_syscall_replay(); // §12.71 回滚：见 syscall.rs
                        if copy_to_user(buf_ptr, &kbuf[..r]).is_err() {
                            return EFAULT;
                        }
                        return r as i32;
                    }
                    Err(crate::pty::PtyError::WouldBlock) => {
                        if nonblock {
                            return EAGAIN;
                        }
                    }
                    Err(_) => return EIO,
                }
                let pid = crate::sched::current_pid();
                let tid = crate::sched::current_tid();
                // 空且 ?EOF：注 ?port waiter（kind=2）后阻塞；写 ?                // port_stream_write ??wake_port_waiters 精确唤醒本线程 ?
                let port_id = crate::pty::pty_master_rx_port(idx as usize);
                {
                    let _ = crate::process::with_thread(pid, tid, |t| {
                        t.ipc_wait_kind = 2;
                        t.ipc_wait_id = port_id;
                        t.state = crate::process::ThreadState::Blocked;
                    });
                }
                if crate::pty::pty_master_available(idx as usize) > 0 {
                // 双检：注册与阻塞之间数据可能已到达（写端已跑 ?wake??
                // 自醒守卫：同 PortRecv 读路径（rq_remove_all + Running）。
                    crate::sched::rq_remove_all(pid, tid);
                    let _ = crate::process::with_thread(pid, tid, |t| {
                        t.ipc_wait_kind = 0;
                        t.ipc_wait_id = 0;
                        t.state = crate::process::ThreadState::Running;
                    });
                    continue;
                }
                // 兜底定时器(100ms):理由同 PtySlave 分支(丢唤醒自愈)。
                let dl = crate::time::now_ns().saturating_add(100_000_000);
                let r = super::sys_time::sleep_until_deadline_restart(dl, true);
                if let Some(e) = crate::syscall::interrupted_restart(r) {
                    return e;
                }
                continue;
            }
        }

        CapObject::PtySlave(idx) => {
            let n = len.min(4096) as usize;
            if check_user_ptr(buf_ptr, n as u64).is_err() {
                return EFAULT;
            }
            // 同 PtyMaster：非阻塞时空读返回 EAGAIN（见上方注释）。
            let nonblock = {
                let Some(s) = current_proc_slot() else { return ESRCH; };
                fd_entry(s, fd as usize).rights & process::CAP_NONBLOCK != 0
            };
            let mut kbuf = [0u8; 4096];
            loop {
                match crate::pty::pty_read_slave(idx as usize, &mut kbuf[..n]) {
                    Ok(0) if crate::pty::pty_master_refs(idx as usize) == 0 => {
                        // 已经拿到 EOF 结果：撤销重放意图（§12.70）。
                        crate::syscall::cancel_syscall_replay(); // §12.71 回滚：见 syscall.rs
                        // 取证：slave 读到 EOF 会让 login/shell **立刻退出**
                        // （现场 `[sysmgr] login exited code=0 restart=yes`）。
                        // 真正的 EOF 只应发生在 master 全关；把当时的引用计数
                        // 打出来，才能区分"真关闭"与"refs 被算成 0"。
                        static N: core::sync::atomic::AtomicU32 =
                            core::sync::atomic::AtomicU32::new(0);
                        if N.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 8 {
                            crate::idt::serial_hex_line("[pty] slave EOF idx=", idx as u64);
                            crate::idt::serial_hex_line(
                                "[pty] master_refs=",
                                crate::pty::pty_master_refs(idx as usize) as u64,
                            );
                            crate::idt::serial_hex_line(
                                "[pty] slave_refs=",
                                crate::pty::pty_slave_refs(idx as usize) as u64,
                            );
                            crate::idt::serial_hex_line(
                                "[pty] pid=",
                                crate::sched::current_pid() as u64,
                            );
                        }
                        return 0;
                    } // EOF
                    Ok(0) => {
                        if nonblock {
                            return EAGAIN;
                        }
                    }
                    Ok(r) => {
                        // 在内核里等到数据：撤销重放意图（§12.70），否则用户态
                        // 会拿字节数当 syscall 号再执行一次（1 → SYS_EXIT(0)）。
                        crate::syscall::cancel_syscall_replay(); // §12.71 回滚：见 syscall.rs
                        if copy_to_user(buf_ptr, &kbuf[..r]).is_err() {
                            return EFAULT;
                        }
                        return r as i32;
                    }
                    Err(crate::pty::PtyError::WouldBlock) => {
                        if nonblock {
                            return EAGAIN;
                        }
                    }
                    Err(_) => return EIO,
                }
                let pid = crate::sched::current_pid();
                let tid = crate::sched::current_tid();
                let port_id = crate::pty::pty_slave_rx_port(idx as usize);
                {
                    let _ = crate::process::with_thread(pid, tid, |t| {
                        t.ipc_wait_kind = 2;
                        t.ipc_wait_id = port_id;
                        t.state = crate::process::ThreadState::Blocked;
                    });
                }
                if crate::pty::pty_slave_available(idx as usize) > 0 {
                    // 自醒守卫：同 PortRecv 读路径（rq_remove_all + Running）。
                    crate::sched::rq_remove_all(pid, tid);
                    let _ = crate::process::with_thread(pid, tid, |t| {
                        t.ipc_wait_kind = 0;
                        t.ipc_wait_id = 0;
                        t.state = crate::process::ThreadState::Running;
                    });
                    continue;
                }
                // 兜底定时器(100ms):pty 读是控制台链上最后一个"无超时阻塞点",
                // 唤醒一旦丢失就是 shell 永久不读键盘/serial(表现为命令已回显
                // 但永不执行、提示符不回;单核也复现)。带超时阻塞 = 丢唤醒最多
                // 100ms 后自己重放一次 read,数据到了立刻返回。
                let dl = crate::time::now_ns().saturating_add(100_000_000);
                let r = super::sys_time::sleep_until_deadline_restart(dl, true);
                if let Some(e) = crate::syscall::interrupted_restart(r) {
                    return e;
                }
                continue;
            }
        }
        _ => EBADF,
    }
}

/// SYS_console_write: render user bytes into the kernel text
/// console (ANSI-parsed), which mirrors to the active GPU framebuffer.
/// Used by the tty service to present terminal output on the display.
pub(super) fn sys_console_write(buf_ptr: u64, len: u32) -> i32 {
    if len == 0 {
        return 0;
    }
    let n = len.min(4096) as usize;
    let mut kbuf = [0u8; 4096];
    if copy_from_user(buf_ptr, &mut kbuf[..n]).is_err() {
        return EFAULT;
    }
    // 每次 console 镜像写都打事件会把串口刷满（登录/回显期间实测
    // 20KB/5s）；慢速串口反过来拖慢整机。这里不再逐写上报。
    crate::vga::console_write(&kbuf[..n]);
    n as i32
}

/// SYS_FB_INFO:显示几何报告(48B,布局见 abi::SYS_FB_INFO 注释)。
/// 用户态 console 渲染器用它对齐格子/光标几何并续显内核光标位置。
pub(super) fn sys_fb_info(buf_ptr: u64, len: u32) -> i32 {
    if (len as usize) < 48 {
        return -22; // EINVAL:调用方缓冲不足 48B
    }
    let mut kbuf = [0u8; 48];
    let r = crate::vga::fb_info(&mut kbuf);
    if r < 0 {
        return r;
    }
    if copy_to_user(buf_ptr, &kbuf).is_err() {
        return EFAULT;
    }
    0
}

/// SYS_FB_BLIT:把用户态合成好的 u32 像素块写入 framebuffer(纯像素
/// 搬运,内核零字体知识)。a=x|y<<32 | b=w|h<<32 | c=pixels 指针。
///
/// 分块搬运:按"整行组"切块,每块 ≤ 32 KiB,用**栈缓冲**而不是
/// `Vec` 一次装下整屏(控制台整屏 ~4 MB):
///   - 单核 TCG 下 4 MB 的内核堆分配/首次触碰是秒级开销(实测接管
///     阶段的最大单项);
///   - 不持任何全局锁跨拷贝,中断保持开启(静态全局缓冲要么持自旋锁
///     跨 4 MB 拷贝,要么引入跨线程覆盖风险);
///   - 块大小按行宽动态计算,宽度不同自动适配。
/// 单行超过 32 KiB(>8192 px)的极端矩形退回一次性堆缓冲路径。
pub(super) fn sys_fb_blit(packed_xy: u64, packed_wh: u64, pixels_ptr: u64) -> i64 {
    let x = (packed_xy & 0xFFFFFFFF) as u32;
    let y = (packed_xy >> 32) as u32;
    let w = (packed_wh & 0xFFFFFFFF) as u32;
    let h = (packed_wh >> 32) as u32;
    let n = w as usize * h as usize;
    if n == 0 || n > (1 << 21) {
        return -22i64; // EINVAL(2M 像素 = 8MB 上限)
    }
    let row_bytes = w as usize * 4;

    if row_bytes > 32 * 1024 {
        // 极宽矩形(>8192 px/行):回落整块堆缓冲(无控制台会走这里)。
        let mut kbuf: alloc::vec::Vec<u8> = alloc::vec::Vec::new();
        if kbuf.try_reserve_exact(n * 4).is_err() {
            return -12i64; // ENOMEM
        }
        unsafe { kbuf.set_len(n * 4) };
        if copy_from_user(pixels_ptr, &mut kbuf[..]).is_err() {
            return -14i64; // EFAULT
        }
        let px: &[u32] =
            unsafe { core::slice::from_raw_parts(kbuf.as_ptr() as *const u32, n) };
        let r = crate::vga::fb_blit(x, y, w, h, px);
        crate::vga::fb_present();
        return r as i64;
    }

    const CHUNK: usize = 32 * 1024;
    let mut kbuf = [0u8; CHUNK];
    let rows_per_chunk = (CHUNK / row_bytes).max(1);
    let mut r0 = 0usize;
    while r0 < h as usize {
        let rows = rows_per_chunk.min(h as usize - r0);
        let bytes = rows * row_bytes;
        if copy_from_user(pixels_ptr + (r0 * row_bytes) as u64, &mut kbuf[..bytes]).is_err() {
            return -14i64; // EFAULT
        }
        let px: &[u32] =
            unsafe { core::slice::from_raw_parts(kbuf.as_ptr() as *const u32, bytes / 4) };
        if crate::vga::fb_blit(x, y + r0 as u32, w, rows as u32, px) < 0 {
            return -22i64;
        }
        r0 += rows;
    }
    crate::vga::fb_present();
    0
}

/// SYS_FB_MAP:把扫描输出的 DMA 后备缓冲映射进当前进程（RW、可缓存）。只有
/// 显示属主能拿到：写进这块内存等于写进 GPU 正在扫描的帧缓冲，因此必须先
/// 是 `SYS_FB_TAKEOVER` 的成功者，否则任何进程都能篡改整屏。
/// 返回用户 VA；无 framebuffer -1；非属主 -16(EBUSY)；映射失败 -12。
pub(super) fn sys_fb_map(_flags: u64) -> i64 {
    let pid = crate::sched::current_pid();
    let owner = crate::vga::takeover_owner();
    if owner == 0 || owner != pid {
        return -16i64;
    }
    let Some((phys, bytes, _w, _h, _stride)) = crate::vga::fb_dma() else {
        return -1i64;
    };
    if bytes == 0 {
        return -22i64;
    }
    let pages = (bytes + 4095) / 4096;
    // 帧缓冲是**普通客机 RAM**（virtio 2D 的 TRANSFER 从这块物理页读，宿主与
    // 客机 CPU 走同一套 cache 一致性），必须映射成**可缓存**。之前这里按 MMIO
    // 的习惯给了 `uc=true`，结果合成器每个像素都是一次 UC 写：实测 980×648
    // 的一块从 3.2ms 涨到 48ms（`[compd] scanout=direct-fb` 那轮）。真正的
    // MMIO 帧缓冲（线性 FB BAR）是另一条路径，不走这里。
    match super::sys_udrv::map_user_range(phys, pages, false) {
        Some(va) => va as i64,
        None => -12i64,
    }
}

/// SYS_FB_FLUSH:像素已经在 framebuffer（属主直写映射），只把这块推给 GPU。
/// SYS_FB_VBLANK:合成器的显示时钟（24B 出参，见 abi::SYS_FB_VBLANK）。
pub(super) fn sys_fb_vblank(buf_ptr: u64, len: u32, period_ns: u64) -> i32 {
    if (len as usize) < 24 {
        return -22;
    }
    let mut kbuf = [0u8; 24];
    let r = crate::vga::fb_vblank(&mut kbuf, period_ns);
    if r < 0 {
        return r;
    }
    if copy_to_user(buf_ptr, &kbuf).is_err() {
        return EFAULT;
    }
    0
}

/// SYS_FB_CURSOR:把一张 64×64 位图送进硬件光标平面（见 abi 注释）。
/// 用户缓冲 16KB，内核栈不吃这么多，走一次性堆缓冲。
pub(super) fn sys_fb_cursor(buf_ptr: u64, len: u32, hot_x: u32, hot_y: u32) -> i32 {
    if (len as usize) != 64 * 64 * 4 {
        return -22;
    }
    if check_user_ptr(buf_ptr, len as u64).is_err() {
        return EFAULT;
    }
    let mut kbuf = alloc::vec![0u8; len as usize];
    if copy_from_user(buf_ptr, &mut kbuf).is_err() {
        return EFAULT;
    }
    crate::vga::fb_cursor_image(&kbuf, hot_x, hot_y)
}

/// SYS_FB_CURSOR_MOVE:只搬平面位置，不碰 scanout。
pub(super) fn sys_fb_cursor_move(packed_xy: u64, visible: u64) -> i64 {
    let x = (packed_xy & 0xFFFFFFFF) as u32;
    let y = (packed_xy >> 32) as u32;
    crate::vga::fb_cursor_move(x, y, visible != 0) as i64
}

pub(super) fn sys_fb_flush(packed_xy: u64, packed_wh: u64) -> i64 {
    let x = (packed_xy & 0xFFFFFFFF) as u32;
    let y = (packed_xy >> 32) as u32;
    let w = (packed_wh & 0xFFFFFFFF) as u32;
    let h = (packed_wh >> 32) as u32;
    crate::vga::fb_flush(x, y, w, h) as i64
}

/// SYS_SCANOUT_BIND（§6.23）：把一块**客户端 shm** attach 成 scanout 0 的源，
/// 之后上屏不再经过 framebuffer（省掉合成器那次整块 memcpy）。
///
/// 权限同 `SYS_FB_MAP`：只有显示属主能改"屏幕在显示谁的内存"。
/// 只支持**连续物理帧**的区域；散页返回 -95(EOPNOTSUPP)，调用方退回 memcpy。
pub(super) fn sys_scanout_bind(cap_fd: u32, stride: u32) -> i64 {
    let pid = crate::sched::current_pid();
    let owner = crate::vga::takeover_owner();
    if owner == 0 || owner != pid {
        return -16i64;
    }
    let Some(slot) = current_proc_slot() else {
        return -3i64;
    };
    let entry = super::sys_ipc::cap_entry(slot, cap_fd as usize);
    let crate::process::CapObject::ShmRegion(shm_id) = entry.object else {
        return -9i64;
    };    let Some((phys, bytes, scatter)) = crate::ipc::shm::shm_scanout_phys(shm_id) else {
        return -9i64;
    };
    // 取证（§6.23）：绑定失败最常见的原因是"这块 surface shm 是散页"。
    // 只打前 8 次，避免刷屏。
    {
        static N: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
        if N.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 8 {
            crate::idt::serial_hex_line("[compd] bind shm id=", shm_id as u64);
            crate::idt::serial_hex_line("[compd] bind phys=", phys);
            crate::idt::serial_hex_line("[compd] bind bytes=", bytes);
            crate::idt::serial_hex_line("[compd] bind scatter=", scatter as u64);
            crate::idt::serial_hex_line("[compd] bind stride=", stride as u64);
        }
    }
    if scatter || phys == 0 || bytes == 0 {
        return -95i64;
    }
    crate::vga::scanout_bind(phys, bytes as usize, stride) as i64
}

/// SYS_SCANOUT_FLUSH：只把这块矩形从绑定的客户端缓冲推到宿主纹理。
pub(super) fn sys_scanout_flush(packed_xy: u64, packed_wh: u64) -> i64 {
    let x = (packed_xy & 0xFFFFFFFF) as u32;
    let y = (packed_xy >> 32) as u32;
    let w = (packed_wh & 0xFFFFFFFF) as u32;
    let h = (packed_wh >> 32) as u32;
    crate::vga::scanout_flush(x, y, w, h) as i64
}

/// SYS_SCANOUT_UNBIND：scanout 0 还给 framebuffer 资源（调用方随后整屏重画）。
pub(super) fn sys_scanout_unbind() -> i64 {
    let pid = crate::sched::current_pid();
    let owner = crate::vga::takeover_owner();
    if owner != 0 && owner != pid {
        return -16i64;
    }
    crate::vga::scanout_unbind() as i64
}

/// SYS_GBUF（§6.28）：把客户端的一块 shm 挂成**独立**纹理资源，只推变化
/// 矩形上屏。与 `SYS_SCANOUT_BIND` 的分工：那条是"整块屏幕的源，全局唯一"，
/// 这条是"一个窗口的一块 surface，可以有很多块并存"，互不排斥。
///
/// `op=0`：`a` = shm cap、`b` = `w | h<<32`、`c` = `stride | format<<32`，
/// 返回资源 id（>0）；`op=1`：`a` = rid、`b` = `x | y<<32`、`c` = `w | h<<32`；
/// `op=2`：`a` = rid。权限同 scanout：只有显示属主能建/推/销毁。
pub(super) fn sys_gbuf(op: u32, a: u64, b: u64, c: u64, _d: u64) -> i64 {
    let pid = crate::sched::current_pid();
    let owner = crate::vga::takeover_owner();
    // 与 `SYS_SCANOUT_UNBIND` 同一判据：**还没人接管**时放行（合成器往往在
    // `SYS_FB_TAKEOVER` 之前就先把客户端的首批 surface 建好了，严格按属主
    // 卡会把 panel/dock 那两块挡掉，表现为 `rc=-16`、静默降级）；一旦有人
    // 接管，就只有属主能建/推/销毁。
    if owner != 0 && owner != pid {
        return -16i64;
    }
    match op {
        0 => {
            let Some(slot) = current_proc_slot() else {
                return -3i64;
            };
            let entry = super::sys_ipc::cap_entry(slot, a as usize);
            let crate::process::CapObject::ShmRegion(shm_id) = entry.object else {
                return -9i64;
            };
            let Some((phys, bytes, scatter)) = crate::ipc::shm::shm_scanout_phys(shm_id) else {
                return -9i64;
            };
            if scatter || phys == 0 || bytes == 0 {
                return -95i64;
            }
            crate::vga::gbuf(0, phys, bytes as u64, b, c) as i64
        }
        1 => crate::vga::gbuf(1, a, b, c, 0) as i64,
        2 => crate::vga::gbuf(2, a, 0, 0, 0) as i64,
        _ => -22i64,
    }
}

/// SYS_FB_TAKEOVER:用户态 console 渲染器独占接管显示(内核 GPU 镜像/
/// 硬件光标/指针 sprite 停用,串口与 boot log 照旧)。已被其他进程
/// 接管返回 -16(EBUSY);接管进程退出时内核自动释放归属。
/// arg0 非 0 = 允许抢占现存属主(会话合成器启动用)。
pub(super) fn sys_fb_takeover(force: bool) -> i64 {
    crate::vga::fb_takeover(crate::sched::current_pid(), force) as i64
}

/// SYS_FB_RELEASE:接管方主动归还显示归属(字体加载失败回退内核
/// 维护 console 的路径);非属主调用为无害 no-op。
pub(super) fn sys_fb_release() -> i64 {
    crate::vga::release_takeover(crate::sched::current_pid());
    0
}

/// SYS_FB_SNAPSHOT:导出内核 console cells(码点+attr,每格 8B,
/// 80*24 格)。接管方种子历史网格——接管不清屏,CJK 流式续显。
pub(super) fn sys_fb_snapshot(buf_ptr: u64, len: u32) -> i32 {
    if (len as usize) < 80 * 24 * 8 {
        return -22;
    }
    // 内核栈不吃 15KB:一次性堆缓冲(syscall 上下文,alloc 可用)。
    let mut kbuf = alloc::vec![0u8; 80 * 24 * 8];
    let r = crate::vga::fb_snapshot(&mut kbuf);
    if r < 0 {
        return r;
    }
    if copy_to_user(buf_ptr, &kbuf).is_err() {
        return EFAULT;
    }
    0
}

pub(super) fn sys_boot_log_dump(buf_ptr: u64, len: u32) -> i32 {
    let log = crate::vga::boot_log_take();
    let n = len.min(log.len() as u32) as usize;
    if n == 0 { return 0; }
    if copy_to_user(buf_ptr, &log[..n]).is_err() {
        return EFAULT;
    }
    n as i32
}

pub(super) fn sys_write(fd: u32, buf_ptr: u64, len: u32) -> i32 {
    if len == 0 {
        return 0;
    }
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let entry = fd_entry(slot, fd as usize);
    // 取证（0005 §12.82）：isolation 第二个子进程的 stdout 消失。记录每个
    // 非 shell 进程的 write 目标（cap 类型 + fd + 长度），一次就能分清
    // "根本没调用 write" / "cap 类型不对" / "写到了别处"。
    {
        let pid = crate::sched::current_pid();
        if pid > 7 {
            static NW: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
            if NW.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 16 {
                let kind = if entry.is_free() {
                    8u64 // 空闲槽位（stale 对象仍在）：EBADF 的前兆
                } else {
                    match entry.object {
                    CapObject::Stdout => 1u64,
                    CapObject::Stderr => 2,
                    CapObject::Stdin => 3,
                    CapObject::File(_) => 4,
                    CapObject::PtyMaster(_) => 5,
                    CapObject::PtySlave(_) => 6,
                    CapObject::PortSend(_) => 7,
                    _ => 9,
                    }
                };
                crate::diag::emit(
                    crate::diag::Domain::Vfs,
                    16,
                    pid as u64,
                    (fd as u64) << 8 | kind,
                    len as u64,
                );
            }
        }
    }
    if entry.is_free() {
        // stdio 槽位是空闲的（exec/降权路径没装回来）：不要静默 EBADF。
        // 现场（0005 §12.82）：isolation 第二个子进程的 fd1 cap 槽位是
        // free、但残留着 stale `PtySlave(0)` 对象，写被判 EBADF，程序确实
        // 跑了却一个字都没有。fd 0/1/2 一律回退到控制台语义。
        if fd <= 2 {
            let mut kbuf = [0u8; 4096];
            let n = (len as usize).min(4096);
            if copy_from_user(buf_ptr, &mut kbuf[..n]).is_err() {
                return EFAULT;
            }
            if let Ok(s) = core::str::from_utf8(&kbuf[..n]) {
                crate::print!("{}", s);
            }
            return n as i32;
        }
        return EBADF;
    }
    if !entry.has(write_right_mask(&entry.object)) {
        {
            static NA: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
            if NA.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 16 {
                crate::diag::emit(
                    crate::diag::Domain::Vfs,
                    17,
                    crate::sched::current_pid() as u64,
                    (fd as u64) << 32 | entry.rights as u64,
                    write_right_mask(&entry.object) as u64,
                );
            }
        }
        return EACCES;
    }
    match entry.object {
        CapObject::None => EBADF,
        CapObject::Stdout | CapObject::Stderr => {
            // 存量修复:此前固定只写 4096 字节就返回——POSIX 要求 write()
            // 写满请求量,而本内核 libc 的 write 包装**不重试**短写,
            // >4K 的输出被静默截断(数据丢失)。改为循环写完;分块处按
            // UTF-8 字符边界切(不劈开多字节字符)。
            let mut kbuf = [0u8; 4096];
            let mut total = 0usize;
            let want = len as usize;
            while total < want {
                let chunk = (want - total).min(4096);
                if copy_from_user(buf_ptr + total as u64, &mut kbuf[..chunk]).is_err() {
                    {
                        static NE: core::sync::atomic::AtomicU32 =
                            core::sync::atomic::AtomicU32::new(0);
                        if NE.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 8 {
                            crate::diag::emit(
                                crate::diag::Domain::Vfs,
                                15,
                                crate::sched::current_pid() as u64,
                                buf_ptr + total as u64,
                                chunk as u64,
                            );
                        }
                    }
                    return if total > 0 { total as i32 } else { EFAULT };
                }
                // 末尾若是半个字符且后面还有数据,退到字符边界(剩余字节
                // 留到下一块与后续数据拼成完整字符)。
                let mut n = chunk;
                if let Err(e) = core::str::from_utf8(&kbuf[..chunk]) {
                    if e.error_len().is_none() && total + chunk < want && e.valid_up_to() > 0 {
                        n = e.valid_up_to();
                    }
                }
                match core::str::from_utf8(&kbuf[..n]) {
                    Ok(s) => {
                        // Single lock acquisition for the whole line
                        crate::print!("{}", s);
                        // (was per-char print!, which interleaved across CPUs)
                    }
                    Err(_) => {
                        let hex: alloc::string::String = kbuf[..n].iter().map(|b| alloc::format!("{:02x}", b)).collect();
                        crate::print!("{}", hex);
                    }
                }
                total += n;
            }
            total as i32
        }
        CapObject::Stdin => EBADF,
        CapObject::File(vfd) => {
            if vfd < 0 {
                return EBADF;
            }
            // 存量修复:此前固定只写 4096 字节就返回(静默截断)。POSIX
            // 要求 write() 写满请求量,而本内核 libc 的 write 包装不重试
            // 短写——>4K 的写直接丢数据。
            //
            // 运行速度关键:redoxfs 的**每次** `vfs::write` 都是一个完整
            // 事务,事务提交点会触发提交屏障(把脏块刷到设备)。按 4 KiB
            // 分段 = 一次 1 MiB 写要 256 次事务/256 次落盘,实测只有
            // 333 KiB/s。改用 64 KiB 堆缓冲把事务数降到 1/16
            // (分配失败时退回 4 KiB 栈缓冲,不改变正确性)。
            const BIG_CHUNK: usize = 64 * 1024;
            let want = len as usize;
            let mut heap: alloc::vec::Vec<u8> = alloc::vec::Vec::new();
            let big_ok = want > 4096 && heap.try_reserve_exact(BIG_CHUNK.min(want)).is_ok();
            let mut stack_buf = [0u8; 4096];
            let buf: &mut [u8] = if big_ok {
                heap.resize(BIG_CHUNK.min(want), 0);
                &mut heap[..]
            } else {
                &mut stack_buf[..]
            };
            let chunk_max = buf.len();
            let mut total = 0usize;
            while total < want {
                let chunk = (want - total).min(chunk_max);
                if copy_from_user(buf_ptr + total as u64, &mut buf[..chunk]).is_err() {
                    return if total > 0 { total as i32 } else { EFAULT };
                }
                match vfs::write(vfd as usize, &buf[..chunk]) {
                    Ok(0) => break,
                    Ok(r) => {
                        total += r;
                        if r < chunk {
                            break; // 后端短写:POSIX 允许,按已写量返回
                        }
                    }
                    Err(e) => {
                        // 保留 POSIX errno（EFBIG/ENOSPC…）；此前一律折叠成
                        // EIO，RLIMIT_FSIZE 的 EFBIG 永远到不了用户。
                        return if total > 0 {
                            total as i32
                        } else {
                            map_vfs_errno(e)
                        };
                    }
                }
            }
            total as i32
        }
        CapObject::PortSend(idx) => {
            let n = len.min(4096) as usize;
            let mut kbuf = [0u8; 4096];
            if copy_from_user(buf_ptr, &mut kbuf[..n]).is_err() {
                return EFAULT;
            }
            let r = crate::ipc_port::port_stream_write(idx as u32, &kbuf[..n]);
            match r {
                Ok(r) => r as i32,
                Err(_) => {
                    // POSIX：写无读端的管道要投递 SIGPIPE（默认动作终止，
                    // 忽略时仅返回 EPIPE），shell 管道依赖这一点。
                    crate::syscall::sys_signal::raise_sigpipe();
                    EPIPE
                }
            }
        }
        CapObject::PortRecv(_) => EBADF,
        CapObject::Socket(idx) => {
            // AF_UNIX socketpair：本地投递，不经过 netstack。
            if crate::socket::socket_domain(idx) == crate::socket::AF_UNIX {
                let n = len.min(4096) as usize;
                let mut kbuf = [0u8; 4096];
                if copy_from_user(buf_ptr, &mut kbuf[..n]).is_err() {
                    return EFAULT;
                }
                return match crate::socket::unix_send(idx, &kbuf[..n]) {
                    Ok(()) => n as i32,
                    Err(e) => e,
                };
            }
            // 流 socket:write → TCP 发送(netstack 数据面)
            if !crate::socket::tcp_established(idx) {
                return crate::syscall::ENOTCONN;
            }
            let n = len.min(4096) as usize;
            let mut kbuf = [0u8; 4096];
            if copy_from_user(buf_ptr, &mut kbuf[..n]).is_err() {
                return EFAULT;
            }
            match crate::socket::tcp_send_req(idx, &kbuf[..n]) {
                Ok(()) => n as i32,
                Err(e) => e,
            }
        }
        CapObject::PtyMaster(idx) => {
            let n = len.min(4096) as usize;
            let mut kbuf = [0u8; 4096];
            if copy_from_user(buf_ptr, &mut kbuf[..n]).is_err() {
                return EFAULT;
            }
            match crate::pty::pty_write_master(idx as usize, &kbuf[..n]) {
                Ok(r) => r as i32,
                Err(crate::pty::PtyError::BrokenPipe) => EPIPE,
                Err(crate::pty::PtyError::WouldBlock) => {
                    // 对端队列满：阻塞写语义 = 睡一小段后重放整条 syscall。
                    // 绝不能返回 EIO——用户态 `print!` 遇到写错误会 panic，
                    // 进程静默消失（0005 §12.94）。
                    let dl = crate::time::now_ns().saturating_add(10_000_000);
                    super::sys_time::sleep_until_deadline_restart(dl, true)
                }
                Err(_) => EIO,
            }
        }
        CapObject::PtySlave(idx) => {
            let n = len.min(4096) as usize;
            let mut kbuf = [0u8; 4096];
            if copy_from_user(buf_ptr, &mut kbuf[..n]).is_err() {
                return EFAULT;
            }
            let rc = crate::pty::pty_write_slave(idx as usize, &kbuf[..n]);
            // 成功写是每个字符都会走的热路径，逐次上报会把串口刷满；
            // 只在上报真正失败（非 WouldBlock）时留一条事件。
            if let Err(e) = &rc {
                if !matches!(e, crate::pty::PtyError::WouldBlock) {
                    crate::diag::emit(
                        crate::diag::Domain::Vfs,
                        19,
                        crate::sched::current_pid() as u64,
                        idx as u64,
                        n as u64,
                    );
                }
            }
            match rc {
                Ok(r) => r as i32,
                Err(crate::pty::PtyError::BrokenPipe) => EPIPE,
                Err(crate::pty::PtyError::WouldBlock) => {
                    // 同 PtyMaster：满时阻塞重放，不返回 EIO（0005 §12.94）。
                    let dl = crate::time::now_ns().saturating_add(10_000_000);
                    super::sys_time::sleep_until_deadline_restart(dl, true)
                }
                Err(_) => EIO,
            }
        }
        _ => EBADF,
    }
}

pub(super) fn sys_open(path_ptr: u64, flags: u32, mode: u32) -> i32 {
    let mut pbuf = [0u8; vfs::MAX_PATH];
    if copy_user_str(path_ptr, &mut pbuf).is_err() {
        return EFAULT;
    }
    let path = str_from_buf(&pbuf);

    // K4：按 bundle 权限策略强制文件系统授权（同一次解析内完成，避免 TOCTOU）。
    // K4：按 bundle 权限策略强制文件系统授权（同一次解析内完成，避免 TOCTOU）。
    // 关中断的进程表锁内只复制栈数据、克隆 Arc（不做堆分配）；所有 String
    // 构造与授权判断都在锁外、中断开启的上下文进行。
    let (cwd_buf, cwd_len, bid_buf, bid_len, policy) = {
        let Some(slot) = current_proc_slot() else { return ESRCH; };
        let Some(data) = process::with_slot(slot, |p| {
            let cwd = p.cwd.as_str().as_bytes();
            let mut cbuf = [0u8; 512];
            let cl = cwd.len().min(cbuf.len());
            cbuf[..cl].copy_from_slice(&cwd[..cl]);
            let bid = p.bundle_id.as_bytes();
            let mut bbuf = [0u8; 128];
            let bl = bid.len().min(bbuf.len());
            bbuf[..bl].copy_from_slice(&bid[..bl]);
            (cbuf, cl, bbuf, bl, p.bundle_policy.clone())
        }) else {
            return ESRCH;
        };
        data
    };
    {
        let cwd = core::str::from_utf8(&cwd_buf[..cwd_len]).unwrap_or("/");
        let bid = core::str::from_utf8(&bid_buf[..bid_len]).unwrap_or("");
        let abs = if path.starts_with('/') {
            alloc::string::String::from(path)
        } else if cwd == "/" {
            alloc::format!("/{}", path)
        } else {
            alloc::format!("{}/{}", cwd, path)
        };
        let write = (flags & 0x0003) != 0 || (flags & 0x0040) != 0 || (flags & 0x0200) != 0;
        if !policy.authorize_fs(write, &abs, bid) {
            return EPERM;
        }
    }

    // PendingUninstall 阻塞规则：待卸载 bundle 不允许创建新文件/目录。
    if flags & 0x0040 != 0 && crate::bundle::syscalls::current_instance_pending() {
        return EPERM;
    }

    // Sandbox: /dev and /sys are control/device surfaces, not ordinary files.
    if crate::security::sandbox_denied(abi::security::SB_NO_DEV)
        && (path == "/dev"
            || path.starts_with("/dev/")
            || path == "/sys"
            || path.starts_with("/sys/"))
    {
        return EPERM;
    }

    let mut vfs_flags: u8 = 0;
    match flags & 0x0003 {
        0 => vfs_flags |= O_RDONLY,
        1 => vfs_flags |= O_WRONLY,
        2 => vfs_flags |= O_RDWR,
        _ => return EINVAL,
    }
    if flags & 0x0040 != 0 {
        vfs_flags |= O_CREAT;
    }
    if flags & 0x0080 != 0 {
        vfs_flags |= vfs::O_EXCL;
    }
    if flags & 0x0200 != 0 {
        vfs_flags |= O_TRUNC;
    }
    if flags & 0x0400 != 0 {
        vfs_flags |= O_APPEND;
    }
    // POSIX O_DIRECTORY / O_NOFOLLOW（Linux 数值 0o200000 / 0o100000）。
    if flags & 0o200000 != 0 {
        vfs_flags |= vfs::O_DIRECTORY;
    }
    if flags & 0o100000 != 0 {
        vfs_flags |= vfs::O_NOFOLLOW;
    }

    // 内 ??VFS 已彻底移 ?/dev 概念：pty slave ??POSIX 兼容层（forma-libc

    // pty slave 设备节点：/dev/pts/N（严格形态，内核 pty 池）。
    // slave 端以 O_RDWR 打开；unlockpt 前 locked 拒绝（EACCES）。
    if path.starts_with("/dev/pts") {
    }
    if let Some(idx) = crate::pty::pty_parse_pts(path) {
        // 记录前台 pid（login exec sh 后 pid 不变）：信号字符 kill 目标。
        let opener = crate::sched::current_pid();
        match crate::pty::pty_slave_open(idx, opener) {
            Ok(()) => {}
            // 存量修复:一切 pty 错误统一 EACCES——open("/dev/pts/99")
            // 不存在的槽位应返 ENOENT,与 sys_pty_open_slave 的区分一致。
            Err(e) => {
                // 取证（0005 §12.62）：open("/dev/pts/N") 失败时的槽位实况。
                // a=idx，b=used|locked<<8|master_refs<<16，c=slave_refs。
                let (used, locked, mr, sr) = crate::pty::pty_state(idx);
                crate::diag::emit(
                    crate::diag::Domain::Tty,
                    3,
                    idx as u64,
                    (used as u64) | ((locked as u64) << 8) | ((mr as u64) << 16),
                    sr as u64,
                );
                return match e {
                    crate::pty::PtyError::Locked => EACCES,
                    crate::pty::PtyError::BadIndex => ENOENT,
                    crate::pty::PtyError::WouldBlock => EAGAIN,
                    crate::pty::PtyError::BrokenPipe => EIO,
                };
            }
        }
        let Some(slot) = current_proc_slot() else { return ESRCH; };
        let userfd = match alloc_fd(slot) {
            Some(f) => f,
            None => {
                crate::pty::pty_close_slave(idx, false);
                return EMFILE;
            }
        };
        set_fd_entry(
            slot,
            userfd,
            CapEntry {
                object: CapObject::PtySlave(idx),
                rights: process::CAP_READ | process::CAP_WRITE | process::CAP_DUP,
            },
        );
        return userfd as i32;
    }

    // FIFO 节点:mkfifo/mknod(S_IFIFO) 登记过 → 铸造端口端 fd。
    // 登记表非空才查(常态零开销);O_RDWR 单 fd 持不了两端能力,EINVAL。
    if crate::ipc_fifo::has_any() {
        if let Ok(st) = vfs::stat(&path) {
            if let Some(port) = crate::ipc_fifo::lookup(st.ino) {
                match flags & 0x0003 {
                    1 => return fifo_mint_fd(port, true),
                    0 => return fifo_mint_fd(port, false),
                    _ => return EINVAL,
                }
            }
        }
    }

    let vfs_fd = match vfs::open(path, vfs_flags, mode) {
    // ??open()）拦 ?"/dev/pts/N" 并转 ?SYS_PTY_OPEN_SLAVE(738)??
        Ok(f) => f,
        Err(e) => {
            return map_vfs_errno(e);
        }
    };
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let userfd = match alloc_fd(slot) {
        Some(f) => f,
        None => {
            let _ = vfs::close(vfs_fd);
            return EMFILE;
        }
    };
    set_fd_entry(
        slot,
        userfd,
        CapEntry {
            object: CapObject::File(vfs_fd as i32),
            rights: file_rights(vfs_flags),
        },
    );
    // O_CLOEXEC（0o2000000）：std 的 open 全程携带该位，exec 提交点关闭。
    if flags & 0o2000000 != 0 {
        fd_set_cloexec_bit(slot, userfd, true);
    }
    userfd as i32
}

pub(super) fn sys_openat(dirfd: i32, path_ptr: u64, flags: u32, mode: u32) -> i32 {
    if dirfd == -100 {
        return sys_open(path_ptr, flags, mode);
    } // AT_FDCWD
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    if dirfd < 0 || fd_entry(slot, dirfd as usize).is_free() {
        return EBADF;
    }
    if crate::security::sandbox_denied(abi::security::SB_NO_DEV) {
        if let CapObject::File(vfd) = fd_entry(slot, dirfd as usize).object {
            if vfd >= 0 {
                let mut dir = [0u8; vfs::MAX_PATH];
                if let Ok(n) = vfs::fd_path(vfd as usize, &mut dir) {
                    if let Ok(s) = core::str::from_utf8(&dir[..n]) {
                        if s == "/dev" || s.starts_with("/dev/") || s == "/sys" || s.starts_with("/sys/") {
                            return EPERM;
                        }
                    }
                }
            }
        }
    }
    let mut pbuf = [0u8; vfs::MAX_PATH];
    if copy_user_str(path_ptr, &mut pbuf).is_err() {
        return EFAULT;
    }
    let path = str_from_buf(&pbuf);
    if crate::security::sandbox_denied(abi::security::SB_NO_DEV)
        && (path == "/dev"
            || path.starts_with("/dev/")
            || path == "/sys"
            || path.starts_with("/sys/"))
    {
        return EPERM;
    }
    // PendingUninstall 阻塞规则：待卸载 bundle 不允许创建新文件/目录。
    if flags & 0x40 != 0 && crate::bundle::syscalls::current_instance_pending() {
        return EPERM;
    }
    let mut vfs_flags = 0u8;
    match flags & 3 {
        0 => vfs_flags |= O_RDONLY,
        1 => vfs_flags |= O_WRONLY,
        2 => vfs_flags |= O_RDWR,
        _ => return EINVAL,
    }
    if flags & 0x40 != 0 {
        vfs_flags |= O_CREAT;
    }
    if flags & 0x80 != 0 {
        vfs_flags |= vfs::O_EXCL;
    }
    if flags & 0x200 != 0 {
        vfs_flags |= O_TRUNC;
    }
    if flags & 0x400 != 0 {
        vfs_flags |= O_APPEND;
    }
    if flags & 0o200000 != 0 {
        vfs_flags |= vfs::O_DIRECTORY;
    }
    if flags & 0o100000 != 0 {
        vfs_flags |= vfs::O_NOFOLLOW;
    }
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let entry = fd_entry(slot, dirfd as usize);
    let dir_vfd = match entry.object {
        CapObject::File(v) if v >= 0 => v,
        _ => return EBADF,
    };
    let vfs_fd = match vfs::open_at(dir_vfd as usize, path, vfs_flags, mode) {
        Ok(fd) => fd,
        Err(e) => return map_vfs_errno(e),
    };
    let userfd = match alloc_fd(slot) {
        Some(fd) => fd,
        None => {
            let _ = vfs::close(vfs_fd);
            return EMFILE;
        }
    };
    set_fd_entry(
        slot,
        userfd,
        CapEntry {
            object: CapObject::File(vfs_fd as i32),
            rights: file_rights(vfs_flags),
        },
    );
    // O_CLOEXEC（0o2000000）：std 的 open 全程携带该位，exec 提交点关闭。
    if flags & 0o2000000 != 0 {
        fd_set_cloexec_bit(slot, userfd, true);
    }
    userfd as i32
}

pub(super) fn sys_close(fd: u32) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let entry = fd_entry(slot, fd as usize);
    let obj_desc = match &entry.object {
        CapObject::None => 0u32,
        CapObject::File(v) => { if *v >= 0 { 1u32 } else { 2u32 } }
        CapObject::Stdin | CapObject::Stdout | CapObject::Stderr => 3u32,
        _ => 4u32,
    };
    match entry.object {
        CapObject::None => return EBADF,
        CapObject::Stdin | CapObject::Stdout | CapObject::Stderr => {}
        CapObject::File(vfd) => {
            if vfd >= 0 {
                // POSIX 记录锁：close 该文件的任一 fd 释放本进程对该文件
                // 的全部锁。先取文件身份（close 会清空 fd 项）再释放。
                let pid = crate::sched::current_pid();
                if let Some(key) = fd_file_key(vfd as usize) {
                    vfs::release_file_locks(pid, key);
                }
                let _ = vfs::close(vfd as usize);
            }
        }
        CapObject::PortRecv(idx) => crate::ipc_port::port_close_recv(idx as u32),
        CapObject::PortSend(idx) => crate::ipc_port::port_close_send(idx as u32),
        CapObject::PtyMaster(idx) => crate::pty::pty_close_master(idx as usize, true),
        CapObject::PtySlave(idx) => crate::pty::pty_close_slave(idx as usize, true),
        // 每个端口 cap 只关自己的一面(存量修复:第二个 PortSend/PortRecv
        // arm 不可达死代码,且 recv 连带关 send 的语义与引用计数矛盾——
        // cap_clone 只 addref 单面,双面 close 会把 send_refs 减到下溢,
        // 端口永释放不了)。
        CapObject::Signal(id) => crate::ipc_signal::signal_close(id),
        CapObject::ShmRegion(id) => crate::ipc_shm::shm_close(id),
        CapObject::Mq(id) => crate::ipc_mq::mq_close(id),
        CapObject::Namespace(id) => crate::ipc_namespace::ns_close(id),
        CapObject::TimerFd(idx) => crate::timerfd::timerfd_close(idx as usize),
        CapObject::Socket(idx) => crate::socket::socket_close(idx),
        CapObject::Sandbox(id) => crate::security::sandbox::close(id),
    }
    set_fd_entry(slot, fd as usize, CapEntry::free());
    0
}

/// close_range(2)（SYS_CLOSE_RANGE=726）：批量关闭 [first,last] fd，或
/// CLOSE_RANGE_CLOEXEC 只置 exec-关闭位。sudo-rs mark_fds_as_cloexec
/// 先带 CLOSE_RANGE_CLOEXEC 调用，内核不支持时会退回逐 fd 路径。
pub(super) fn sys_close_range(first: u32, last: u32, flags: u32) -> i32 {
    const CLOSE_RANGE_CLOEXEC: u32 = 4;
    if first > last || flags & !CLOSE_RANGE_CLOEXEC != 0 {
        return EINVAL;
    }
    let hi = (last as usize).min(crate::syscall::FD_LIMIT - 1);
    if flags & CLOSE_RANGE_CLOEXEC != 0 {
        let Some(slot) = current_proc_slot() else { return ESRCH; };
        for fd in first as usize..=hi {
            fd_set_cloexec_bit(slot, fd, true);
        }
        return 0;
    }
    for fd in first as usize..=hi {
        // 未打开的 fd（EBADF）按 POSIX 跳过。
        let _ = sys_close(fd as u32);
    }
    0
}

// ---------------------------------------------------------------------------
// fcntl（SYS_FCNTL=92）：FD/FL 命令 + POSIX 记录锁（F_GETLK/F_SETLK/
// F_SETLKW，F_GETLK64 族与 F_OFD_* 同路径处理）。
//
// 记录锁语义（进程关联锁，见 vfs_lock.rs）：shadow-utils 的账号文件锁经
// rustix fcntl_lock 走 F_SETLK/F_WRLCK 落在这里。F_OFD_* 暂按进程关联
// 语义处理（本系统单进程持有场景一致，差异不影响 shadow/sudo-rs 用法）。
// ---------------------------------------------------------------------------

// Linux x86_64 ABI 的 fcntl 命令值（libsystem/libc 透传，不再转换）。
const F_DUPFD: u32 = 0;
const F_GETFD: u32 = 1;
const F_SETFD: u32 = 2;
const F_GETFL: u32 = 3;
const F_SETFL: u32 = 4;
const F_GETLK: u32 = 5;
const F_SETLK: u32 = 6;
const F_SETLKW: u32 = 7;
const F_GETLK64: u32 = 12;
const F_SETLK64: u32 = 13;
const F_SETLKW64: u32 = 14;
const F_OFD_GETLK: u32 = 36;
const F_OFD_SETLK: u32 = 37;
const F_OFD_SETLKW: u32 = 38;
const F_DUPFD_CLOEXEC: u32 = 1030;

// `struct flock` wire format = Forma libc 声明（userspace/libc forma/mod.rs，
// BSD 序，24 字节）：l_start i64@0, l_len i64@8, l_pid i32@16,
// l_type i16@20, l_whence i16@22。rustix fcntl_lock → libsystem fcntl →
// 本内核全链使用同一布局，不得改序。
const FLOCK_SIZE: usize = 24;

const L_UNLCK: i16 = 0;
const L_RDLCK: i16 = 1;
const L_WRLCK: i16 = 2;

/// 内核 open flags → user ABI flags（sys_open 正向映射的逆）。
fn kernel_flags_to_user(k: u8) -> u32 {
    let mut u = (k & 0x03) as u32; // 访问位同值
    if k & 0x04 != 0 { u |= 0x0040; } // O_CREAT
    if k & 0x08 != 0 { u |= 0x0200; } // O_TRUNC
    if k & 0x10 != 0 { u |= 0x0400; } // O_APPEND
    if k & 0x20 != 0 { u |= 0x0080; } // O_EXCL
    u
}

/// user F_SETFL arg → (置位, 清位) 的内核 flags。仅 O_APPEND 可动态改；
/// O_NONBLOCK/O_ASYNC 等内核暂无语义，接受并忽略。
fn user_setfl_to_kernel(arg: u32) -> (u8, u8) {
    let mut add = 0u8;
    let mut rem = 0u8;
    if arg & 0x0400 != 0 { add |= 0x10; } else { rem |= 0x10; }
    (add, rem)
}

/// 解析 fd 上的 whence 基准：SEEK_SET=0 / SEEK_CUR=1（fd 当前偏移）/
/// SEEK_END=2（文件大小）。
fn whence_base(vfd: usize, whence: i16) -> Result<u64, vfs::Errno> {
    match whence {
        0 => Ok(0),
        1 => vfs::lseek(vfd, 0, 1).map(|v| v), // SEEK_CUR：读当前偏移不移动
        2 => vfs::fstat(vfd).map(|st| st.size),
        _ => Err(vfs::Errno::EINVAL),
    }
}

/// 从用户 flock 结构解析 (l_type, l_whence, l_start, l_len)。
fn parse_flock(buf: &[u8; FLOCK_SIZE]) -> (i16, i16, i64, i64) {
    let le16 = |o: usize| i16::from_le_bytes([buf[o], buf[o + 1]]);
    let le64 = |o: usize| {
        let mut b = [0u8; 8];
        b.copy_from_slice(&buf[o..o + 8]);
        i64::from_le_bytes(b)
    };
    (le16(20), le16(22), le64(0), le64(8))
}

/// flock 起始区间换算（负 l_start 不支持；l_len<0 不支持，shadow 全程
/// 用 l_len=0 整文件锁）。
fn flock_range(
    vfd: usize,
    l_whence: i16,
    l_start: i64,
    l_len: i64,
) -> Result<(u64, u64), i32> {
    if l_start < 0 || l_len < 0 {
        return Err(EINVAL);
    }
    let base = whence_base(vfd, l_whence).map_err(map_vfs_errno)?;
    Ok((base.saturating_add(l_start as u64), l_len as u64))
}

fn fd_file_key(vfd: usize) -> Option<vfs::FileKey> {
    let mut pbuf = [0u8; vfs::MAX_PATH];
    let n = vfs::fd_path(vfd, &mut pbuf).ok()?;
    Some(vfs::file_key(vfs::fd_node_id(vfd), &pbuf[..n]))
}

pub(super) fn sys_fcntl(fd: u32, cmd: u32, arg: u64) -> i32 {
    match cmd {
        F_GETFL => {
            // 管道/pty/socket 这类 cap 不是 vfs fd：只能回答 O_NONBLOCK
            // （存在 CapEntry.rights 里），其余位无意义。
            if resolve_vfd(fd).is_err() {
                let Some(slot) = current_proc_slot() else { return ESRCH; };
                let e = fd_entry(slot, fd as usize);
                if e.is_free() {
                    return EBADF;
                }
                return if e.rights & process::CAP_NONBLOCK != 0 { 0x0800 } else { 0 }; // O_NONBLOCK(Linux ABI, libc O_NONBLOCK=0x800)
            }
            match resolve_vfd(fd).and_then(|v| vfs::get_flags(v).map_err(map_vfs_errno)) {
                Ok(k) => kernel_flags_to_user(k) as i32,
                Err(e) => e,
            }
        }
        F_SETFL => {
            let (add, rem) = user_setfl_to_kernel(arg as u32);
            match resolve_vfd(fd) {
                Ok(v) => match vfs::set_flags(v, add, rem).map_err(map_vfs_errno) {
                    Ok(()) => 0,
                    Err(e) => e,
                },
                Err(_) => {
                    // 非 vfs fd（管道/端口/pty/socket）：O_NONBLOCK 记在
                    // CapEntry.rights 上，读路径据此返回 EAGAIN 而不是阻塞。
                    let Some(slot) = current_proc_slot() else { return ESRCH; };
                    let mut e = fd_entry(slot, fd as usize);
                    if e.is_free() {
                        return EBADF;
                    }
                    let supported = matches!(
                        e.object,
                        CapObject::PortRecv(_)
                            | CapObject::PortSend(_)
                            | CapObject::PtyMaster(_)
                            | CapObject::PtySlave(_)
                            | CapObject::Socket(_)
                            | CapObject::Signal(_)
                            | CapObject::TimerFd(_)
                    );
                    if !supported {
                        return EBADF;
                    }
                    if arg & 0x0800 != 0 {
                        e.rights |= process::CAP_NONBLOCK;
                    } else {
                        e.rights &= !process::CAP_NONBLOCK;
                    }
                    if !set_fd_entry(slot, fd as usize, e) {
                        return EMFILE;
                    }
                    0
                }
            }
        }
        // FD_CLOEXEC：存于 CapEntry.rights 高位（CAP_CLOEXEC），对任意
        // cap 类型（File/Port/pty…）统一生效；exec 提交点统一关闭。
        F_GETFD => {
            let Some(slot) = current_proc_slot() else { return ESRCH; };
            let entry = fd_entry(slot, fd as usize);
            if entry.is_free() {
                return EBADF;
            }
            entry.cloexec() as i32
        }
        F_SETFD => {
            let Some(slot) = current_proc_slot() else { return ESRCH; };
            if fd_entry(slot, fd as usize).is_free() {
                return EBADF;
            }
            fd_set_cloexec_bit(slot, fd as usize, arg & 1 != 0);
            0
        }
        F_DUPFD | F_DUPFD_CLOEXEC => {
            let Some(slot) = current_proc_slot() else { return ESRCH; };
            let entry = fd_entry(slot, fd as usize);
            if entry.is_free() {
                return EBADF;
            }
            if entry.rights & process::CAP_DUP == 0 {
                return EPERM;
            }
            // 任意 cap 类型都可 dup（POSIX F_DUPFD）。此前只允许 File：
            // login 在「open("/dev/pts/N") 恰好返回 0/1/2」时会用
            // fcntl(F_DUPFD,3) 把 pty slave 挪出标准 fd 区，EINVAL 让这次
            // 挪动静默失败，随后 dup2(sfd,sfd) 变成 no-op、close(sfd) 反而
            // 关掉标准 fd —— 会话退化成「shell 抢内核 Stdin」，pty 的
            // slave_refs 掉到 0，tty 拿到 POLLHUP 空转，登录提示符永不出现。
            if matches!(entry.object, CapObject::File(v) if v < 0) {
                return EBADF;
            }
            // 存量修复(安全):arg 是用户给的裸偏移——此前 set_fd_entry 会把
            // fd 表一次性扩到 arg+1 项(100 万 ≈ 10MB),普通用户反复调用即
            // 耗尽内核内存;且扩容失败时静默跳过安装,函数却返回 newfd
            // (幽灵 fd,newfd as i32 还可能为负)。与 dup2 同款:受 FD_LIMIT
            // 约束,越界返 EINVAL;安装失败返 EMFILE。
            let nofile = super::sys_resource::nofile_limit(slot);
            if arg as usize >= nofile {
                return EINVAL;
            }
            let mut newfd = arg as usize;
            loop {
                if fd_entry(slot, newfd).is_free() {
                    break;
                }
                newfd += 1;
                if newfd >= nofile {
                    return EMFILE;
                }
            }
            if !set_fd_entry(slot, newfd, entry.clone()) {
                return EMFILE;
            }
            super::sys_io::cap_dup(&entry.object);
            // POSIX:F_DUPFD 清 FD_CLOEXEC;F_DUPFD_CLOEXEC 置位。
            fd_set_cloexec_bit(slot, newfd, cmd == F_DUPFD_CLOEXEC);
            newfd as i32
        }
        F_GETLK | F_GETLK64 | F_OFD_GETLK => {
            let mut buf = [0u8; FLOCK_SIZE];
            if copy_from_user(arg, &mut buf).is_err() {
                return EFAULT;
            }
            let (_, l_whence, l_start, l_len) = parse_flock(&buf);
            let Ok(vfd) = resolve_vfd(fd) else {
                return EBADF;
            };
            let Some(key) = fd_file_key(vfd) else {
                return EBADF;
            };
            let Ok((start, len)) = flock_range(vfd, l_whence, l_start, l_len) else {
                return EINVAL;
            };
            let pid = crate::sched::current_pid();
            match vfs::get_conflicting_lock(pid, key, start, len) {
                Some((t, s, l, owner)) => {
                    buf[0..8].copy_from_slice(&s.to_le_bytes()); // l_start
                    buf[8..16].copy_from_slice(&(l as i64).to_le_bytes()); // l_len
                    buf[16..20].copy_from_slice(&owner.to_le_bytes()); // l_pid
                    buf[20..22].copy_from_slice(&t.to_le_bytes()); // l_type
                }
                None => {
                    buf[20..22].copy_from_slice(&0i16.to_le_bytes()); // F_UNLCK
                }
            }
            match copy_to_user(arg, &buf) {
                Ok(()) => 0,
                Err(_) => EFAULT,
            }
        }
        F_SETLK | F_SETLK64 | F_OFD_SETLK | F_SETLKW | F_SETLKW64 | F_OFD_SETLKW => {
            let wait = matches!(cmd, F_SETLKW | F_SETLKW64 | F_OFD_SETLKW);
            let mut buf = [0u8; FLOCK_SIZE];
            if copy_from_user(arg, &mut buf).is_err() {
                return EFAULT;
            }
            let (l_type, l_whence, l_start, l_len) = parse_flock(&buf);
            let Ok(vfd) = resolve_vfd(fd) else {
                return EBADF;
            };
            let Some(key) = fd_file_key(vfd) else {
                return EBADF;
            };
            let Ok((start, len)) = flock_range(vfd, l_whence, l_start, l_len) else {
                return EINVAL;
            };
            let pid = crate::sched::current_pid();
            if l_type == L_UNLCK {
                vfs::unlock_record_lock(pid, key, start, len);
                return 0;
            }
            match vfs::set_record_lock(pid, key, l_type, start, len, wait) {
                Ok(()) => 0,
                Err(e) => map_vfs_errno(e),
            }
        }
        _ => EINVAL,
    }
}

pub(super) fn sys_creat(path_ptr: u64) -> i32 {
    sys_open(path_ptr, 0x0041, 0o666) // O_WRONLY | O_CREAT, default creat(2) mode
}

pub(super) fn sys_unlink(path_ptr: u64) -> i32 {
    let mut pbuf = [0u8; vfs::MAX_PATH];
    if copy_user_str(path_ptr, &mut pbuf).is_err() {
        return EFAULT;
    }
    let path = str_from_buf(&pbuf);
    let was_fifo = fifo_unlink_mark(path);
    match vfs::unlink(path) {
        Ok(_) => {
            if let Some(ino) = was_fifo {
                crate::ipc_fifo::remove(ino);
            }
            0
        }
        Err(e) => map_vfs_errno(e),
    }
}

pub(super) fn sys_chdir(path_ptr: u64) -> i32 {
    let mut pbuf = [0u8; vfs::MAX_PATH];
    if copy_user_str(path_ptr, &mut pbuf).is_err() {
        return EFAULT;
    }
    match vfs::chdir(str_from_buf(&pbuf)) {
        Ok(_) => 0,
        Err(e) => map_vfs_errno(e),
    }
}

pub(super) fn sys_fchdir(fd: u32) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let entry = fd_entry(slot, fd as usize);
    let vfd = match entry.object {
        CapObject::File(v) if v >= 0 => v,
        _ => return EBADF,
    };
    if !vfs::fd_is_dir(vfd as usize) {
        return ENOTDIR;
    }
    let mut path = [0u8; vfs::MAX_PATH];
    let len = match vfs::fd_path(vfd as usize, &mut path) {
        Ok(len) => len,
        Err(err) => return map_vfs_errno(err),
    };
    let path = match core::str::from_utf8(&path[..len]) {
        Ok(path) => path,
        Err(_) => return EINVAL,
    };
    vfs::chdir(path).map_or_else(map_vfs_errno, |_| 0)
}

/// SYS_MKNOD:a = dirfd(AT_FDCWD=-100 或目录 fd),b = path,c = mode。
/// mknod/mkfifo/mknodat/mkfifoat 统一落点。S_IFIFO → FIFO 节点(建节点
/// + 内核登记流式端口);无类型位 = 普通文件(BSD 语义);S_IFCHR/
/// S_IFBLK/S_IFSOCK 无设备号/AF_UNIX 文件面,返 ENODEV。
pub(super) fn sys_mknod(dirfd: i32, path_ptr: u64, mode: u32) -> i32 {
    const S_IFMT: u32 = 0o170000;
    const S_IFIFO: u32 = 0o010000;
    const S_IFCHR: u32 = 0o020000;
    const S_IFBLK: u32 = 0o060000;
    const S_IFSOCK: u32 = 0o140000;
    if mode & !(0o7777 | S_IFMT) != 0 {
        return EINVAL;
    }
    match mode & S_IFMT {
        S_IFCHR | S_IFBLK | S_IFSOCK => return ENODEV,
        _ => {}
    }
    let mut pbuf = [0u8; vfs::MAX_PATH];
    let len = match resolve_at_path(dirfd, path_ptr, &mut pbuf) {
        Ok(n) => n,
        Err(e) => return e,
    };
    let path = core::str::from_utf8(&pbuf[..len]).unwrap_or("");
    let is_fifo = mode & S_IFMT == S_IFIFO;
    let vfs_fd = match vfs::open(path, O_WRONLY | O_CREAT, 0o644) {
        Ok(f) => f,
        Err(_) => return EIO,
    };
    let _ = vfs::close(vfs_fd);
    if mode & 0o7777 != 0 {
        let actual = (mode as u16 & 0o7777) & !crate::security::current().umask;
        let _ = vfs::chmod(path, actual);
    }
    vfs::set_creator_owner(path);
    if is_fifo {
        match vfs::stat(path) {
            Ok(st) => {
                if !crate::ipc_fifo::register(st.ino) {
                    let _ = vfs::unlink(path);
                    return ENOSPC;
                }
            }
            Err(_) => {
                let _ = vfs::unlink(path);
                return EIO;
            }
        }
    }
    0
}

/// FIFO open 铸端:write=true 铸 PortSend(补铸写端),否则 PortRecv。
/// 返回 fd(>=0)或负 errno。
fn fifo_mint_fd(port: u32, write: bool) -> i32 {
    if write {
        crate::ipc_port::port_send_addref(port);
    } else {
        crate::ipc_port::port_recv_addref(port);
    }
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let Some(userfd) = alloc_fd(slot) else {
        if write {
            crate::ipc_port::port_close_send(port);
        } else {
            crate::ipc_port::port_close_recv(port);
        }
        return EMFILE;
    };
    let (object, rights) = if write {
        (
            CapObject::PortSend(port),
            process::CAP_WRITE | process::CAP_DUP,
        )
    } else {
        (
            CapObject::PortRecv(port),
            process::CAP_READ | process::CAP_DUP,
        )
    };
    set_fd_entry(slot, userfd, CapEntry { object, rights });
    userfd as i32
}

/// unlink 前标记:路径若是登记在案的 FIFO,返回其 ino(成功后移除登记)。
fn fifo_unlink_mark(path: &str) -> Option<u64> {
    if !crate::ipc_fifo::has_any() {
        return None;
    }
    vfs::stat(path)
        .ok()
        .and_then(|st| crate::ipc_fifo::lookup(st.ino).map(|_| st.ino))
}

pub(super) fn sys_rename(old_ptr: u64, new_ptr: u64) -> i32 {
    let mut ob = [0u8; vfs::MAX_PATH];
    let mut nb = [0u8; vfs::MAX_PATH];
    if copy_user_str(old_ptr, &mut ob).is_err() {
        return EFAULT;
    }
    if copy_user_str(new_ptr, &mut nb).is_err() {
        return EFAULT;
    }
    match vfs::rename(str_from_buf(&ob), str_from_buf(&nb)) {
        Ok(_) => 0,
        Err(e) => map_vfs_errno(e),
    }
}

pub(super) fn sys_mkdir(path_ptr: u64, mode: u32) -> i32 {
    if mode & !0o7777 != 0 {
        return EINVAL;
    }
    let mut pbuf = [0u8; vfs::MAX_PATH];
    if copy_user_str(path_ptr, &mut pbuf).is_err() {
        return EFAULT;
    }
    let path = str_from_buf(&pbuf);
    if crate::bundle::syscalls::current_instance_pending() {
        return EPERM;
    }
    match vfs::mkdir(path) {
        Ok(_) => {
            let actual = (mode as u16 & 0o7777) & !crate::security::current().umask;
            let r = vfs::chmod(path, actual);
            vfs::set_creator_owner(path);
            vfs::inherit_parent_sgid(path, true);
            r.map_or_else(map_vfs_errno, |_| 0)
        }
        Err(e) => map_vfs_errno(e),
    }
}

pub(super) fn sys_rmdir(path_ptr: u64) -> i32 {
    let mut pbuf = [0u8; vfs::MAX_PATH];
    if copy_user_str(path_ptr, &mut pbuf).is_err() {
        return EFAULT;
    }
    match vfs::rmdir(str_from_buf(&pbuf)) {
        Ok(_) => 0,
        Err(e) => map_vfs_errno(e),
    }
}

pub(super) fn sys_getcwd(buf_ptr: u64, size: u32) -> i32 {
    if size == 0 {
        return EINVAL;
    }
    if check_user_ptr(buf_ptr, size as u64).is_err() {
        return EFAULT;
    }
    let cwd_data = vfs::getcwd();
    let cwd = cwd_data.as_str();
    let bytes = cwd.as_bytes();
    let len = bytes.len().min((size as usize).saturating_sub(1));
    
    if copy_to_user(buf_ptr, &bytes[..len]).is_err() {
        return EFAULT;
    }
    if copy_to_user(buf_ptr + len as u64, b"\0").is_err() {
        return EFAULT;
    }
    len as i32
}

pub(super) fn sys_rtc_read(buf_ptr: u64, buf_len: u32) -> i32 {
    const RTC_STR_LEN: usize = 20; // "YYYY-MM-DD HH:MM:SS\n"
    if buf_len < RTC_STR_LEN as u32 {
        return EINVAL;
    }
    if check_user_ptr(buf_ptr, buf_len as u64).is_err() {
        return EFAULT;
    }

    let dt = crate::time::DateTime::read();

    let mut out = [0u8; RTC_STR_LEN];
    fn write_u16(buf: &mut [u8], pos: usize, v: u16, digits: usize) {
        let mut tmp = [b'0'; 4];
        let mut n = v;
        for i in (0..digits).rev() {
            tmp[i] = b'0' + (n % 10) as u8;
            n /= 10;
        }
        buf[pos..pos + digits].copy_from_slice(&tmp[..digits]);
    }
    fn write_u8_2(buf: &mut [u8], pos: usize, v: u8) {
        buf[pos] = b'0' + (v / 10);
        buf[pos + 1] = b'0' + (v % 10);
    }
    write_u16(&mut out, 0, dt.year, 4);
    out[4] = b'-';
    write_u8_2(&mut out, 5, dt.month);
    out[7] = b'-';
    write_u8_2(&mut out, 8, dt.day);
    out[10] = b' ';
    write_u8_2(&mut out, 11, dt.hour);
    out[13] = b':';
    write_u8_2(&mut out, 14, dt.minute);
    out[16] = b':';
    write_u8_2(&mut out, 17, dt.second);
    out[19] = b'\n';

    
    if copy_to_user(buf_ptr, &out).is_err() {
        return EFAULT;
    }
    RTC_STR_LEN as i32
}

/// Stable user-facing metadata layout: size:u64, is_dir:u32, ctime:u64,
/// mtime:u64, uid:u32, gid:u32, mode:u32.
fn copy_stat(out_ptr: u64, stat: vfs::Stat) -> i32 {
    if check_user_ptr(out_ptr, 40).is_err() {
        return EFAULT;
    }
    let mut out = [0u8; 40];
    out[0..8].copy_from_slice(&stat.size.to_le_bytes());
    out[8..12].copy_from_slice(&(stat.is_dir as u32).to_le_bytes());
    out[12..20].copy_from_slice(&stat.ctime.to_le_bytes());
    out[20..28].copy_from_slice(&stat.mtime.to_le_bytes());
    out[28..32].copy_from_slice(&stat.uid.to_le_bytes());
    out[32..36].copy_from_slice(&(stat.gid as u32).to_le_bytes());
    out[36..40].copy_from_slice(&(stat.mode as u32).to_le_bytes());
    
    if copy_to_user(out_ptr, &out).is_err() {
        return EFAULT;
    }
    0
}

fn statx_kind(kind: crate::inode::InodeKind) -> u32 {
    use crate::inode::InodeKind;
    match kind {
        InodeKind::File => abi::STATX_KIND_FILE,
        InodeKind::Directory => abi::STATX_KIND_DIR,
        InodeKind::Symlink => abi::STATX_KIND_SYMLINK,
        InodeKind::Fifo => abi::STATX_KIND_FIFO,
        InodeKind::Virtual => abi::STATX_KIND_VIRTUAL,
    }
}

fn copy_statx(out_ptr: u64, stat: vfs::Stat) -> i32 {
    let sx = abi::Statx {
        ino: stat.ino,
        size: stat.size,
        blocks: if stat.size == 0 { 0 } else { (stat.size + 511) / 512 },
        dev: stat.dev,
        rdev: stat.rdev,
        nlink: stat.nlink as u32,
        mode: stat.mode as u32,
        kind: statx_kind(stat.kind),
        blksize: 4096,
        uid: stat.uid,
        gid: stat.gid as u32,
        atime_sec: 0,
        atime_nsec: 0,
        mtime_sec: stat.mtime as i64,
        mtime_nsec: 0,
        ctime_sec: stat.ctime as i64,
        ctime_nsec: 0,
        flags: 0,
        _reserved: [0; 4],
    };
    let bytes = unsafe {
        core::slice::from_raw_parts(
            &sx as *const abi::Statx as *const u8,
            core::mem::size_of::<abi::Statx>(),
        )
    };
    if check_user_ptr(out_ptr, bytes.len() as u64).is_err() {
        return EFAULT;
    }
    if copy_to_user(out_ptr, bytes).is_err() {
        return EFAULT;
    }
    0
}

pub(super) fn sys_statx(path_ptr: u64, out_ptr: u64) -> i32 {
    let mut pbuf = [0u8; vfs::MAX_PATH];
    if copy_user_str(path_ptr, &mut pbuf).is_err() {
        return EFAULT;
    }
    match vfs::stat(str_from_buf(&pbuf)) {
        Ok(stat) => copy_statx(out_ptr, stat),
        Err(e) => map_vfs_errno(e),
    }
}

pub(super) fn sys_fstatx(fd: u32, out_ptr: u64) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let entry = fd_entry(slot, fd as usize);
    if let CapObject::ShmRegion(shm_id) = entry.object {
        let size = crate::ipc_shm::shm_attrs(shm_id).map(|(_, s)| s).unwrap_or(0);
        let stat = vfs::Stat::synthetic(
            shm_id as u64,
            size,
            false,
            crate::time::realtime_secs(),
            0,
            0,
            0o600,
        );
        return copy_statx(out_ptr, stat);
    }
    let vfd = match entry.object {
        CapObject::File(v) if v >= 0 => v,
        _ => return EBADF,
    };
    match vfs::fstat(vfd as usize) {
        Ok(stat) => copy_statx(out_ptr, stat),
        Err(e) => map_vfs_errno(e),
    }
}

pub(super) fn sys_fstatatx(dirfd: i32, path_ptr: u64, out_ptr: u64, flags: u32) -> i32 {
    if flags & !AT_SYMLINK_NOFOLLOW != 0 {
        return EINVAL;
    }
    let mut path = [0u8; vfs::MAX_PATH];
    let len = match resolve_at_path(dirfd, path_ptr, &mut path) {
        Ok(n) => n,
        Err(e) => return e,
    };
    let name = core::str::from_utf8(&path[..len]).unwrap_or("");
    let r = if flags & AT_SYMLINK_NOFOLLOW != 0 {
        vfs::lstat(name)
    } else {
        vfs::stat(name)
    };
    match r {
        Ok(stat) => copy_statx(out_ptr, stat),
        Err(e) => map_vfs_errno(e),
    }
}

pub(super) fn sys_stat(path_ptr: u64, out_ptr: u64) -> i32 {
    let mut pbuf = [0u8; vfs::MAX_PATH];
    if copy_user_str(path_ptr, &mut pbuf).is_err() {
        return EFAULT;
    }
    match vfs::stat(str_from_buf(&pbuf)) {
        Ok(stat) => copy_stat(out_ptr, stat),
        Err(vfs::Errno::ENOENT) => ENOENT,
        Err(vfs::Errno::ENOTDIR) => ENOTDIR,
        Err(_) => EIO,
    }
}

pub(super) fn sys_stat_meta(path_ptr: u64, out_ptr: u64) -> i32 {
    let mut pbuf = [0u8; vfs::MAX_PATH];
    if copy_user_str(path_ptr, &mut pbuf).is_err() {
        return EFAULT;
    }
    let sp = str_from_buf(&pbuf);
    match vfs::stat(sp) {
        Ok(stat) => copy_meta(out_ptr, stat),
        Err(e) => map_vfs_errno(e),
    }
}

pub(super) fn sys_utimensat(dirfd: i32, path_ptr: u64, times_ptr: u64, flags: u32) -> i32 {
    // 存量修复四连:①UTIME_OMIT 此前映成 (0,0)=epoch——`touch -m` 把 atime
    // 清成 1970,现读现有值保持不变;②set_times 错误除 ENOENT/EACCES 外
    // 全部 `Err(_) => 0` 假成功,现统一 map_vfs_errno;③dirfd 此前被完全
    // 忽略,现走 resolve_at_path;④错误不再吞。
    let mut path_buf = [0u8; vfs::MAX_PATH];
    let path_len = match resolve_at_path(dirfd, path_ptr, &mut path_buf) {
        Ok(n) => n,
        Err(e) => return e,
    };
    let path = core::str::from_utf8(&path_buf[..path_len]).map_err(|_| EINVAL).unwrap_or("");
    let mut raw = [0u8; 32];
    if times_ptr != 0 && copy_from_user(times_ptr, &mut raw).is_err() {
        return EFAULT;
    }
    let now = crate::time::now_ns();
    let now_tv = (now / 1_000_000_000, (now % 1_000_000_000) as u32);
    // decode 返回 None 表示 UTIME_OMIT(保持现有时间)。
    let decode = |off: usize| -> Result<Option<(u64, u32)>, ()> {
        let sec = i64::from_le_bytes(raw[off..off + 8].try_into().unwrap());
        let nsec = i64::from_le_bytes(raw[off + 8..off + 16].try_into().unwrap());
        if nsec == 0x3fffffff { return Ok(Some(now_tv)); } // UTIME_NOW
        if nsec == 0x3ffffffe { return Ok(None); }         // UTIME_OMIT
        if sec < 0 || nsec < 0 || nsec >= 1_000_000_000 { return Err(()); }
        Ok(Some((sec as u64, nsec as u32)))
    };
    // `explicit_time`：任一时间戳是显式值（既非 NOW 也非 OMIT）。
    let mut explicit_time = false;
    let (atime, mtime) = if times_ptr == 0 {
        (now_tv, now_tv)
    } else {
        let a = match decode(0) { Ok(v) => v, Err(_) => return EINVAL };
        let m = match decode(16) { Ok(v) => v, Err(_) => return EINVAL };
        // UTIME_NOW 编码在 nsec 里，decode 已归一成现在；剩下能确定的显式值：
        // NOW/OMIT 都会让 raw 的 nsec 等于哨兵值，这里据此判定。
        let a_nsec = i64::from_le_bytes(raw[8..16].try_into().unwrap());
        let m_nsec = i64::from_le_bytes(raw[24..32].try_into().unwrap());
        let sentinel = |v: i64| v == 0x3fff_ffff || v == 0x3fff_fffe;
        explicit_time = !sentinel(a_nsec) || !sentinel(m_nsec);
        // OMIT 字段以文件当前时间填充(set_times 无 per-field 语义)。
        match vfs::stat(path) {
            Ok(st) => (
                a.unwrap_or((st.ctime / 1_000_000_000, (st.ctime % 1_000_000_000) as u32)),
                m.unwrap_or((st.mtime / 1_000_000_000, (st.mtime % 1_000_000_000) as u32)),
            ),
            // stat 失败(如 O_PATH 场景)时退回 now,保持可操作性。
            Err(_) => (a.unwrap_or(now_tv), m.unwrap_or(now_tv)),
        }
    };
    // POSIX 权限：
    //  - times 为 NULL、或全部是 UTIME_NOW/UTIME_OMIT → 需要写权限或 owner；
    //  - 任意显式时间戳 → 需要 owner 或 root。
    let cred = crate::security::current();
    let owner_or_root = cred.is_root()
        || vfs::stat(path).map(|st| st.uid == cred.euid).unwrap_or(false);
    if !owner_or_root {
        if explicit_time {
            return EPERM;
        }
        if vfs::check_access(path, crate::security::Access::Write).is_err() {
            return EACCES;
        }
    }
    match vfs::set_times(path, atime, mtime) {
        Ok(()) => 0,
        Err(e) => map_vfs_errno(e),
    }
}

pub(super) fn sys_futimens(fd: u32, times_ptr: u64) -> i32 {
    // 存量修复:此前忽略 times_ptr 恒写当前时间——touch 的 explicit 时间
    // 经 futimens 路径时丢失。现与 utimensat 同一解码语义。
    let mut path = [0u8; vfs::MAX_PATH];
    let vfd = match resolve_vfd(fd) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let len = match vfs::fd_path(vfd, &mut path) { Ok(n) => n, Err(_) => return EBADF };
    let path = match core::str::from_utf8(&path[..len]) { Ok(s) => s, Err(_) => return EINVAL };
    let mut raw = [0u8; 32];
    if times_ptr != 0 && copy_from_user(times_ptr, &mut raw).is_err() {
        return EFAULT;
    }
    let now = crate::time::now_ns();
    let now_tv = (now / 1_000_000_000, (now % 1_000_000_000) as u32);
    let decode = |off: usize| -> Result<Option<(u64, u32)>, ()> {
        let sec = i64::from_le_bytes(raw[off..off + 8].try_into().unwrap());
        let nsec = i64::from_le_bytes(raw[off + 8..off + 16].try_into().unwrap());
        if nsec == 0x3fffffff { return Ok(Some(now_tv)); } // UTIME_NOW
        if nsec == 0x3ffffffe { return Ok(None); }         // UTIME_OMIT
        if sec < 0 || nsec < 0 || nsec >= 1_000_000_000 { return Err(()); }
        Ok(Some((sec as u64, nsec as u32)))
    };
    // `explicit_time`：任一时间戳是显式值（既非 NOW 也非 OMIT）。
    let mut explicit_time = false;
    let (atime, mtime) = if times_ptr == 0 {
        (now_tv, now_tv)
    } else {
        let a = match decode(0) { Ok(v) => v, Err(_) => return EINVAL };
        let m = match decode(16) { Ok(v) => v, Err(_) => return EINVAL };
        // UTIME_NOW 编码在 nsec 里，decode 已归一成现在；剩下能确定的显式值：
        // NOW/OMIT 都会让 raw 的 nsec 等于哨兵值，这里据此判定。
        let a_nsec = i64::from_le_bytes(raw[8..16].try_into().unwrap());
        let m_nsec = i64::from_le_bytes(raw[24..32].try_into().unwrap());
        let sentinel = |v: i64| v == 0x3fff_ffff || v == 0x3fff_fffe;
        explicit_time = !sentinel(a_nsec) || !sentinel(m_nsec);
        match vfs::stat(path) {
            Ok(st) => (
                a.unwrap_or((st.ctime / 1_000_000_000, (st.ctime % 1_000_000_000) as u32)),
                m.unwrap_or((st.mtime / 1_000_000_000, (st.mtime % 1_000_000_000) as u32)),
            ),
            Err(_) => (a.unwrap_or(now_tv), m.unwrap_or(now_tv)),
        }
    };
    match vfs::set_times(path, atime, mtime) {
        Ok(()) => 0,
        Err(e) => map_vfs_errno(e),
    }
}

pub(super) fn sys_fstat(fd: u32, out_ptr: u64) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let entry = fd_entry(slot, fd as usize);
    // POSIX：shm_open 返回的 fd 参与 fstat（普通内存对象视图）。
    if let CapObject::ShmRegion(shm_id) = entry.object {
        let size = crate::ipc_shm::shm_attrs(shm_id).map(|(_, s)| s).unwrap_or(0);
        let stat = vfs::Stat::synthetic(
            shm_id as u64,
            size,
            false,
            crate::time::realtime_secs(),
            0,
            0,
            0o600,
        );
        return copy_stat(out_ptr, stat);
    }
    let vfd = match entry.object {
        CapObject::File(v) if v >= 0 => v,
        _ => return EBADF,
    };
    match vfs::fstat(vfd as usize) {
        Ok(stat) => copy_stat(out_ptr, stat),
        Err(vfs::Errno::ENOENT) => ENOENT,
        Err(_) => EIO,
    }
}

pub(super) fn sys_fstat_meta(fd: u32, out_ptr: u64) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let entry = fd_entry(slot, fd as usize);
    // POSIX：shm_open 返回的 fd 参与 fstat（libc 的 fstat 走 fstat_meta）。
    if let CapObject::ShmRegion(shm_id) = entry.object {
        let size = crate::ipc_shm::shm_attrs(shm_id).map(|(_, s)| s).unwrap_or(0);
        let stat = vfs::Stat::synthetic(
            shm_id as u64,
            size,
            false,
            crate::time::realtime_secs(),
            0,
            0,
            0o600,
        );
        return copy_meta(out_ptr, stat);
    }
    let vfd = match entry.object {
        CapObject::File(v) if v >= 0 => v,
        _ => return EBADF,
    };
    match vfs::fstat(vfd as usize) {
        Ok(stat) => copy_meta(out_ptr, stat),
        Err(e) => map_vfs_errno(e),
    }
}

pub(super) fn sys_chmod(path_ptr: u64, mode: u32) -> i32 {
    if mode > 0o7777 {
        return EINVAL;
    }
    let mut pbuf = [0u8; vfs::MAX_PATH];
    if copy_user_str(path_ptr, &mut pbuf).is_err() {
        return EFAULT;
    }
    let name = str_from_buf(&pbuf);
    if !chmod_permitted(name) {
        return EPERM;
    }
    vfs::chmod(name, mode as u16).map_or_else(map_vfs_errno, |_| 0)
}

pub(super) fn sys_chown(path_ptr: u64, uid: u32, gid: u32) -> i32 {
    let mut pbuf = [0u8; vfs::MAX_PATH];
    if copy_user_str(path_ptr, &mut pbuf).is_err() {
        return EFAULT;
    }
    let name = str_from_buf(&pbuf);
    // POSIX：改 owner 需要 root；改 group 需要 owner 或 root。
    let cred = crate::security::current();
    if !cred.is_root() {
        let is_owner = vfs::stat(name).map(|st| st.uid == cred.euid).unwrap_or(false);
        if !is_owner {
            return EPERM;
        }
        // 非 root 改 owner 一律拒绝（POSIX 用 -1 表示"不变"）。
        if uid != u32::MAX && uid != cred.euid {
            return EPERM;
        }
    }
    vfs::chown(name, uid, gid).map_or_else(map_vfs_errno, |_| 0)
}

/// fsync(2):块层回写全部脏块 + 设备 FLUSH CACHE——与文件系统解耦,
/// 任何 FS 的数据经 blkcache 写路径都会在此保真。fdatasync 同语义(从宽)。
pub(super) fn sys_fsync(fd: u32) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let entry = fd_entry(slot, fd as usize);
    match entry.object {
        CapObject::File(vfd) => {
            // 先把本 fd 的写后缓冲落成真正的写事务，再写回该文件的
            // MAP_SHARED 页，最后做块层回写。
            if vfd >= 0 {
                if crate::vfs::flush_fd(vfd as usize).is_err() {
                    return EIO;
                }
                let node = crate::vfs::fd_node_id(vfd as usize);
                if node != 0 {
                    crate::syscall::sys_mm::shared_file_cache_writeback_node_range(
                        node,
                        0,
                        u64::MAX,
                    );
                }
            }
            crate::blkcache::flush().map_or(EIO, |_| 0)
        }
        _ => EBADF,
    }
}

/// flock(2) advisory file locks. Blocking-queue resolver keyed by vfd.
/// LOCK_SH=0, LOCK_EX=2, LOCK_UN=8, LOCK_NB=4.
const LOCK_SH: u32 = 0;
const LOCK_EX: u32 = 2;
const LOCK_UN: u32 = 8;
const LOCK_NB: u32 = 4;

struct FlockEntry { mode: u8, holders: Vec<u32> } // mode: 0=none,1=SH,2=EX
static FLOCKS: Mutex<BTreeMap<usize, FlockEntry>> = Mutex::new(BTreeMap::new());
static FLOCK_CV: Condvar = Condvar::new();

pub(super) fn sys_flock(fd: u32, op: u32) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let entry = fd_entry(slot, fd as usize);
    let vfd = match entry.object {
        CapObject::File(v) if v >= 0 => v as usize,
        _ => return EBADF,
    };
    let pid = crate::sched::current_pid();
    let nb = (op & LOCK_NB) != 0;
    let op = op & !LOCK_NB;

    let mut guard = loop {
        match FLOCKS.lock() {
            crate::sync::mutex::MutexAcquire::Acquired(g) => break g,
            crate::sync::mutex::MutexAcquire::Parked => crate::sched::yield_current(),
        }
    };

    match op {
        LOCK_UN => {
            if let Some(e) = guard.get_mut(&vfd) {
                e.holders.retain(|&h| h != pid);
                if e.holders.is_empty() { e.mode = 0; }
            }
            FLOCK_CV.notify_all();
            0
        }
        LOCK_SH | LOCK_EX => {
            let want = if op == LOCK_EX { 2u8 } else { 1u8 };
            loop {
                let conflict = match guard.get(&vfd) {
                    None => false,
                    Some(e) => {
                        if e.mode == 2 && !e.holders.contains(&pid) { true }
                        else if e.mode == 1 && want == 2 && e.holders.iter().any(|&h| h != pid) { true }
                        else { false }
                    }
                };
                if !conflict { break; }
                if nb { return EAGAIN; }
                guard = FLOCK_CV.wait(&FLOCKS, guard);
            }
            let e = guard.entry(vfd).or_insert(FlockEntry { mode: 0, holders: Vec::new() });
            e.holders.retain(|&h| h != pid);
            e.holders.push(pid);
            if want == 2 { e.mode = 2; }
            else if e.mode == 0 { e.mode = 1; }
            0
        }
        _ => EINVAL,
    }
}

/// 存量修复:flock(2) 锁此前不随 close(fd)/进程退出释放——进程 LOCK_EX
/// 后崩溃或 exit,条目永留 FLOCKS,后续 flock 死等(阻塞)或永久 EAGAIN。
pub(super) fn flock_release_vfd(vfd: usize) {
    let pid = crate::sched::current_pid();
    let mut guard = loop {
        match FLOCKS.lock() {
            crate::sync::mutex::MutexAcquire::Acquired(g) => break g,
            crate::sync::mutex::MutexAcquire::Parked => crate::sched::yield_current(),
        }
    };
    if let Some(e) = guard.get_mut(&vfd) {
        e.holders.retain(|&h| h != pid);
        if e.holders.is_empty() {
            e.mode = 0;
        }
    }
    FLOCK_CV.notify_all();
}

/// 进程退出时释放其全部 flock(free_fds 路径调用)。
pub(super) fn flock_release_pid(pid: u32) {
    let mut guard = loop {
        match FLOCKS.lock() {
            crate::sync::mutex::MutexAcquire::Acquired(g) => break g,
            crate::sync::mutex::MutexAcquire::Parked => crate::sched::yield_current(),
        }
    };
    for e in guard.values_mut() {
        e.holders.retain(|&h| h != pid);
        if e.holders.is_empty() {
            e.mode = 0;
        }
    }
    FLOCK_CV.notify_all();
}

/// fchmod(2): change mode of an open file by fd.
pub(super) fn sys_fchmod(fd: u32, mode: u32) -> i32 {
    if mode > 0o7777 { return EINVAL; }
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let entry = fd_entry(slot, fd as usize);
    let vfd = match entry.object {
        CapObject::File(v) if v >= 0 => v,
        _ => return EBADF,
    };
    let mut path = [0u8; vfs::MAX_PATH];
    match vfs::fd_path(vfd as usize, &mut path) {
        Ok(len) => vfs::chmod(str::from_utf8(&path[..len]).unwrap_or(""), mode as u16).map_or_else(map_vfs_errno, |_| 0),
        Err(_) => ENOENT,
    }
}

/// fchown(2): change owner/group of an open file by fd.
pub(super) fn sys_fchown(fd: u32, uid: u32, gid: u32) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let entry = fd_entry(slot, fd as usize);
    let vfd = match entry.object {
        CapObject::File(v) if v >= 0 => v,
        _ => return EBADF,
    };
    let mut path = [0u8; vfs::MAX_PATH];
    match vfs::fd_path(vfd as usize, &mut path) {
        Ok(len) => vfs::chown(str::from_utf8(&path[..len]).unwrap_or(""), uid, gid).map_or_else(map_vfs_errno, |_| 0),
        Err(_) => ENOENT,
    }
}

pub(super) fn sys_getdents(fd: u32, buf_ptr: u64, len: u32) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let entry = fd_entry(slot, fd as usize);
    if !entry.has(process::CAP_READ) {
        return EACCES;
    }
    let vfd = match entry.object {
        CapObject::File(v) if v >= 0 => v,
        _ => return EBADF,
    };
    // Keep the two transformation buffers below within the 16 KiB kernel
    // stack. Userspace may call repeatedly until the directory is exhausted.
    let n = len.min(1024) as usize;
    if n == 0 {
        return 0;
    }
    if check_user_ptr(buf_ptr, n as u64).is_err() {
        return EFAULT;
    }
    let mut kbuf = [0u8; 1024];

    // 目录绝对路径（用于稳定 inode），每次 getdents 只解析一次。
    let mut dpath = [0u8; vfs::MAX_PATH];
    let dpath_len = vfs::fd_path(vfd as usize, &mut dpath).unwrap_or(0);
    let dir_path: &[u8] = &dpath[..dpath_len];
    match vfs::readdir_fd_typed(vfd as usize, &mut kbuf[..n]) {
        Ok((written, emitted)) => {

            // Linux dirent64 ABI: ino(u64), off(i64), reclen(u16), type(u8), name(nul).
            let mut out = [0u8; 1024];
            let mut src = 0usize;
            let mut dst = 0usize;
            let mut entry_index = 0u64;
            let mut serialized = 0usize;
            while src < written {
                let dtype = kbuf[src];
                src += 1;
                if src + 8 > written {
                    break;
                }
                let stable_ino = u64::from_le_bytes(kbuf[src..src + 8].try_into().unwrap());
                src += 8;
                let end = kbuf[src..written]
                    .iter()
                    .position(|&b| b == b'\n')
                    .map(|i| src + i)
                    .unwrap_or(written);
                let name = &kbuf[src..end];
                src = end.saturating_add(1);
                if name.is_empty() {
                    continue;
                }
                let raw = 19 + name.len() + 1;
                let reclen = (raw + 7) & !7;
                if dst + reclen > n {
                    break;
                }
                // readdir_typed 直接带稳定 inode（RedoxFS 已带卷标签）；
                // 仅当后端明确给出 0（FAT/服务目录）时退回路径哈希。
                let mut ino = stable_ino;
                if ino == 0 {
                    ino = 0xcbf2_9ce4_8422_2325;
                    for b in dir_path.iter() {
                        ino ^= *b as u64;
                        ino = ino.wrapping_mul(0x0000_0100_0000_01b3);
                    }
                    if !dir_path.ends_with(b"/") {
                        ino ^= b'/' as u64;
                        ino = ino.wrapping_mul(0x0000_0100_0000_01b3);
                    }
                    for b in name.iter() {
                        ino ^= *b as u64;
                        ino = ino.wrapping_mul(0x0000_0100_0000_01b3);
                    }
                }
                out[dst + 0..dst + 8].copy_from_slice(&ino.to_le_bytes());
                out[dst + 8..dst + 16].copy_from_slice(&((entry_index + 1) as i64).to_le_bytes());
                out[dst + 16..dst + 18].copy_from_slice(&(reclen as u16).to_le_bytes());
                // dtype 原样输出：4=目录、10=符号链接、8=普通文件。
                out[dst + 18] = dtype;
                out[dst + 19..dst + 19 + name.len()].copy_from_slice(name);

                dst += reclen;
                entry_index += 1;
                serialized += 1;
            }
            // `readdir_fd` advances the VFS offset for every flat entry it
            // supplied.  A small user dirent buffer may hold only a prefix;
            // restore the unencoded suffix so a later getdents64 call sees it.
            if serialized < emitted {
                let _ = vfs::rewind_readdir_fd(vfd as usize, emitted - serialized);
            }

            
            if copy_to_user(buf_ptr, &out[..dst]).is_err() {
                return EFAULT;
            }
            dst as i32
        }
        Err(vfs::Errno::ENOENT) => ENOENT,
        Err(vfs::Errno::ENOTDIR) => ENOTDIR,
        Err(_) => EIO,
    }
}

/// SYS_PTY_ALLOC(736): 分配一个 pty，创建 master fd，并把 slave 路径
/// （"/dev/pts/N"）写入用户缓冲。返回 master fd（O_RDWR 语义）。
pub(super) fn sys_pty_alloc(path_ptr: u64, max_len: u32, flags: u32) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let pid = crate::sched::current_pid();
    let idx = match crate::pty::pty_alloc(pid, flags & 1 != 0) {
        Ok(i) => i,
        // 控制台槽位 0 被 tty 占用 = 双 tty 防呆 → EBUSY；池满 → ENOSPC
        Err(_) if flags & 1 != 0 => return EBUSY,
        Err(_) => return ENOSPC,
    };
    let userfd = match alloc_fd(slot) {
        Some(f) => f,
        None => {
            crate::pty::pty_abort(idx);
            return EMFILE;
        }
    };
    if max_len == 0 || max_len > 64 {
        crate::pty::pty_abort(idx);
        return EINVAL;
    }
    let mut path = [0u8; 64];
    let n = crate::pty::pty_slave_path(idx, &mut path);
    if (n as u32) > max_len {
        crate::pty::pty_abort(idx);
        return EINVAL;
    }
    
    if copy_to_user(path_ptr, &path[..n]).is_err() {
        crate::pty::pty_abort(idx);
        return EFAULT;
    }
    set_fd_entry(
        slot,
        userfd,
        CapEntry {
            object: CapObject::PtyMaster(idx),
            rights: process::CAP_READ | process::CAP_WRITE | process::CAP_DUP,
        },
    );
    userfd as i32
}

/// SYS_PTY_QUERY(737): 枚举 pty 槽位状态（tty 崩溃恢复对齐池表）。
/// 每槽 20B：used u32, gen u32, owner u32, master_refs u32, slave_refs u32。
/// 返回写入字节数；buffer 不足截断。
pub(super) fn sys_pty_query(buf_ptr: u64, max_len: u32, _flags: u32) -> i32 {
    if max_len == 0 || max_len > 4096 {
        return EINVAL;
    }
    let mut buf = [0u8; 4096];
    let n = crate::pty::pty_query(&mut buf[..max_len as usize]);
    
    if copy_to_user(buf_ptr, &buf[..n]).is_err() {
        return EFAULT;
    }
    n as i32
}

/// SYS_PTY_OPEN_SLAVE(738): 打开 pty slave 端。
/// 经 VFS 兼容层 /dev 前缀（POSIX 兼容），forma-libc open()
/// 解析 "/dev/pts/N" 后把 N 经本 syscall 打开 slave 端。
/// 槽位被锁（OCSPTLCK）时返回 EACCES；不存在返回 ENOENT。
pub(super) fn sys_pty_open_slave(idx: u32, _flags: u32) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let opener = crate::sched::current_pid();
    let r = crate::pty::pty_slave_open(idx as usize, opener);
    match r {
        Ok(()) => {}
        Err(e) => {
            match e {
                crate::pty::PtyError::Locked => return EACCES,
                _ => return ENOENT,
            }
        }
    }
    let userfd = match alloc_fd(slot) {
        Some(f) => f,
        None => {
            crate::pty::pty_close_slave(idx as usize, false);
            return EMFILE;
        }
    };
    set_fd_entry(
        slot,
        userfd,
        CapEntry {
            object: CapObject::PtySlave(idx as usize),
            rights: process::CAP_READ | process::CAP_WRITE | process::CAP_DUP,
        },
    );
    userfd as i32
}

/// sys_resize: resize the root filesystem to new_size bytes.
/// VFS-agnostic: routes through the FsBackend facade into FileSystem::resize().
pub fn sys_resize(new_size: u64) -> i32 {
    use crate::fs_driver::FsBackend;
    let backend = FsBackend::for_path("/");
    backend.resize(new_size)
        .map(|_| 0)
        .unwrap_or_else(|_| EIO)
}
