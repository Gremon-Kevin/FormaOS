use super::{
    resolve_into, Errno, MAX_PATH, O_APPEND, O_CREAT, O_EXCL, O_RDONLY, O_RDWR, O_TRUNC, O_WRONLY,
};
use crate::fs_driver::FsBackend;
use crate::sync::SpinLock;

#[derive(Clone, Copy)]
pub(super) struct Fd {
    pub(super) used: bool,
    pub(super) refcnt: u16,
    pub(super) flags: u8,
    pub(super) offset: u64,
    pub(super) backend: FsBackend,
    /// Cached RedoxFS node id (TreePtr block id). 0 = not cached / not applicable.
    /// Set at open time for FsBackend::Redox regular files; avoids path re-resolution
    /// on every read syscall.
    pub(super) node_id: u64,
    pub(super) path: [u8; MAX_PATH],
    pub(super) pathlen: u16,
}

impl Fd {
    const fn empty() -> Self {
        Fd {
            used: false,
            refcnt: 0,
            flags: 0,
            offset: 0,
            backend: FsBackend::Redox,
            node_id: 0,
            path: [0u8; MAX_PATH],
            pathlen: 0,
        }
    }
    pub(super) fn path_bytes(&self) -> &[u8] {
        &self.path[..self.pathlen as usize]
    }
    pub(super) fn path_str(&self) -> &str {
        core::str::from_utf8(self.path_bytes()).unwrap_or("")
    }
}

use alloc::vec::Vec;

static FDS: SpinLock<Vec<Fd>> = SpinLock::new(Vec::new());

/// Access one shared open-file description while holding the table lock.
pub(super) fn with_fd<R>(
    fd: usize,
    f: impl FnOnce(&mut Fd) -> Result<R, Errno>,
) -> Result<R, Errno> {
    let mut table = FDS.lock();
    if !table.get(fd).map(|f| f.used).unwrap_or(false) {
        return Err(Errno::EBADF);
    }
    f(table.get_mut(fd).expect("checked fd entry"))
}

fn alloc_fd(table: &mut Vec<Fd>) -> Result<usize, Errno> {
    if table.len() < 4 {
        table
            .try_reserve(4 - table.len())
            .map_err(|_| Errno::ENOSPC)?;
        table.resize(4, Fd::empty());
    }
    for i in 3..table.len() {
        if !table[i].used {
            return Ok(i);
        }
    }
    table.try_reserve(1).map_err(|_| Errno::ENOSPC)?;
    table.push(Fd::empty());
    Ok(table.len() - 1)
}

pub fn open(path: &str, flags: u8) -> Result<usize, Errno> {
    let mut abs_buf = [0u8; MAX_PATH];
    let abs_len = resolve_into(path, &mut abs_buf)?;
    let abs = core::str::from_utf8(&abs_buf[..abs_len]).map_err(|_| Errno::EINVAL)?;
    let backend = FsBackend::for_path(abs);
    // Service backends (/dev /sys): parent-search check would issue
    // a stat rpc that collides with the OP_OPEN rpc below on replay;
    // they are readonly and OP_OPEN already checks existence, so
    // skip the parent-search check for them.
    if !backend.is_service() {
        super::check_parent_search(abs)?;
    }
    let access = flags & 0x03;
    if access != O_RDONLY && access != O_WRONLY && access != O_RDWR {
        return Err(Errno::EINVAL);
    }
    if access != O_RDONLY || flags & (O_CREAT | O_TRUNC | O_APPEND) != 0 {
        super::ensure_mutable_path(abs)?;
    }
    // 服务后端(/dev /sys)不做内核侧只读拦截:可写性由服务端响应的
    // mode(0666/0444)+ check_access 决定,写操作经 OP_WRITE 转发。
    if backend.readonly() && !backend.is_service() && access != O_RDONLY {
        return Err(Errno::EROFS);
    }
    // 服务后端（/dev→devmgr、/sys→sysmgr）：单次 OP_OPEN rpc 合并
    // exists+is_dir 校验。open 内不再出现多个 rpc 调用点——每个 rpc
    // 等待（睡 1 tick + 回退 RIP 重启 syscall）后重跑时，多调用点会
    // 互相踩 LAST_HEAD 导致无限提交；单次 rpc 则重跑幂等收敛。
    if backend.is_service() {
        let st = backend.svc_open_check(abs)?; // Err(ENOENT)
        if st.is_dir && (access == O_WRONLY || access == O_RDWR) {
            return Err(Errno::EISDIR);
        }
        // 服务端只读（readonly 已拦写）；目录/设备以 O_RDONLY 打开，
        // offset 恒 0（O_APPEND 无意义）。O_CREAT 由 readonly 拒绝。
        let mut table = FDS.lock();
        let fd = alloc_fd(&mut *table)?;
        let f = &mut table[fd];
        f.used = true;
        f.refcnt = 1;
        f.flags = flags;
        f.offset = 0;
        f.backend = backend;
        f.path = [0u8; MAX_PATH];
        f.path[..abs_len].copy_from_slice(&abs_buf[..abs_len]);
        f.pathlen = abs_len as u16;
        f.node_id = 0;
        return Ok(fd);
    }

    // 单次解析复用：exists/is_dir/DAC 检查/node-id 缓存全部由同一次
    // lookup 的 inode 元数据推导。此前每个 open 触发 5-7 次独立路径
    // 解析（exists、is_dir、check_access×2-3、resolve_node_id），每次
    // resolve 都是完整 redoxfs htree 遍历（QEMU TCG 下 ~4ms/次）。
    let ino = match backend.lookup(abs) {
        Ok(i) => Some(i),
        Err(_) => None,
    };
    let creds = {
        let pid = crate::sched::current_pid();
        crate::process::table_locked()
            .iter()
            .find(|p| p.pid == pid)
            .map(|p| p.creds)
            .unwrap_or(crate::security::Credentials::root())
    };
    // 与 check_access 同语义的 DAC 判定（含拒绝审计），但复用已解析 inode。
    let check = |ino: &crate::inode::Inode, acc: crate::security::Access| -> Result<(), Errno> {
        if crate::security::allows(creds, ino.uid, ino.gid, ino.mode, acc) {
            Ok(())
        } else {
            crate::audit::record("access", abs, false, "EACCES");
            Err(Errno::EACCES)
        }
    };
    if ino.is_none() {
        if flags & O_CREAT != 0 && !backend.readonly() {
            super::check_parent_access(abs)?;
            backend.create(abs)?;
            super::set_creator_owner(abs);
            super::inherit_parent_sgid(abs, false);
        } else {
            return Err(Errno::ENOENT);
        }
    } else {
        let ino = ino.as_ref().unwrap();
        if flags & O_CREAT != 0 && flags & O_EXCL != 0 {
            return Err(Errno::EEXIST);
        }
        let is_dir = matches!(ino.kind, crate::inode::InodeKind::Directory);
        if is_dir {
            if access == O_WRONLY || access == O_RDWR {
                return Err(Errno::EISDIR);
            }
            check(ino, crate::security::Access::Read)?;
            check(ino, crate::security::Access::Execute)?;
        }
        if flags & O_TRUNC != 0 && access != O_RDONLY {
            check(ino, crate::security::Access::Write)?;
        }
        if access != O_RDONLY {
            check(ino, crate::security::Access::Write)?;
        } else {
            check(ino, crate::security::Access::Read)?;
        }
    }
    if flags & O_TRUNC != 0 && access != O_RDONLY {
        backend.truncate(abs, 0)?;
        super::clear_priv_bits_on_write(abs);
    }
    let offset = if flags & O_APPEND != 0 {
        match ino.as_ref() {
            Some(i) => i.size,
            // O_CREAT 新建：size 恒 0。
            None => backend.stat(abs).map(|s| s.size).unwrap_or(0),
        }
    } else {
        0
    };
    let mut table = FDS.lock();
    let fd = alloc_fd(&mut *table)?;
    let f = &mut table[fd];
    f.used = true;
    f.refcnt = 1;
    f.flags = flags;
    f.offset = offset;
    f.backend = backend;
    f.path = [0u8; MAX_PATH];
    f.path[..abs_len].copy_from_slice(&abs_buf[..abs_len]);
    f.pathlen = abs_len as u16;
    // Cache the RedoxFS node id for regular readable files to avoid re-resolving
    // the path on every read syscall.
    // 缓存 RedoxFS node id 供 mmap / read 快速路径使用。
    // 文件系统无关：经 FileSystem 的 node-id 接口解析，换文件系统只需换实现。
    // 已由单次 lookup 拿到 inode 时直接复用，不再二次 resolve。
    let ino_is_dir = ino
        .as_ref()
        .map(|i| matches!(i.kind, crate::inode::InodeKind::Directory));
    f.node_id = if backend == FsBackend::Redox && ino_is_dir != Some(true) {
        match ino.as_ref() {
            Some(i) if !matches!(i.kind, crate::inode::InodeKind::Directory) => i.ino,
            // O_CREAT 新建路径：lookup 未命中，仍需解析一次。
            _ => backend.resolve_node_id(abs),
        }
    } else {
        0
    };
    Ok(fd)
}

/// Open `path` relative to an already-open directory description.
pub fn open_at(dirfd: usize, path: &str, flags: u8) -> Result<usize, Errno> {
    if path.starts_with('/') {
        return open(path, flags);
    }
    let dir = with_fd(dirfd, |f| Ok(*f))?;
    if !dir.backend.is_dir(dir.path_str()) {
        return Err(Errno::ENOTDIR);
    }
    let mut joined = [0u8; MAX_PATH];
    let base = dir.path_bytes();
    let mut len = base.len();
    if len >= MAX_PATH {
        return Err(Errno::ENAMETOOLONG);
    }
    joined[..len].copy_from_slice(base);
    if len > 1 && joined[len - 1] != b'/' {
        joined[len] = b'/';
        len += 1;
    }
    if len + path.len() > MAX_PATH {
        return Err(Errno::ENAMETOOLONG);
    }
    joined[len..len + path.len()].copy_from_slice(path.as_bytes());
    let joined = core::str::from_utf8(&joined[..len + path.len()]).map_err(|_| Errno::EINVAL)?;
    open(joined, flags)
}

pub fn close(fd: usize) -> Result<(), Errno> {
    with_fd(fd, |f| {
        if f.refcnt > 1 {
            f.refcnt -= 1;
        } else {
            *f = Fd::empty();
        }
        Ok(())
    })
}

pub fn dup(fd: usize) -> Result<usize, Errno> {
    with_fd(fd, |f| {
        f.refcnt = f.refcnt.saturating_add(1);
        Ok(fd)
    })
}

pub fn fd_path(fd: usize, out: &mut [u8; MAX_PATH]) -> Result<usize, Errno> {
    with_fd(fd, |f| {
        let n = f.pathlen as usize;
        out[..n].copy_from_slice(f.path_bytes());
        Ok(n)
    })
}

/// 返回 fd 缓存的 node id（open 时解析）；非 Redox 或目录为 0。
/// 文件系统无关：node id 仅作为不透明句柄传给 FileSystem 的 node-id 接口。
/// Cached node id for the fd (parsed at open); 0 = not cached / not applicable.
pub fn fd_node_id(fd: usize) -> u64 {
    with_fd(fd, |f| Ok::<u64, Errno>(f.node_id)).unwrap_or(0)
}

/// fcntl F_GETFL：返回 fd 的内核 open flags（user ABI 值由调用层转换）。
pub fn get_flags(fd: usize) -> Result<u8, Errno> {
    with_fd(fd, |f| Ok(f.flags))
}

/// fcntl F_SETFL：置/清内核 open flags 位（调用层只传 O_APPEND 这类
/// 可动态改的位；O_NONBLOCK 内核暂无语义，调用层不传入）。
pub fn set_flags(fd: usize, add: u8, remove: u8) -> Result<(), Errno> {
    with_fd(fd, |f| {
        f.flags = (f.flags | add) & !remove;
        Ok(())
    })
}

/// Snapshot of copyable fd fields for backend calls outside the FDS lock.
/// Service backends (/dev /sys) rpc yields; calling them while holding
/// the lock would deadlock on re-entry.
pub(super) struct FdSnap {
    pub backend: FsBackend,
    pub path: [u8; MAX_PATH],
    pub pathlen: u16,
    pub offset: u64,
    pub node_id: u64,
    pub flags: u8,
}

pub(super) fn snapshot_fd(fdno: usize) -> Result<FdSnap, Errno> {
    let mut table = FDS.lock();
    let f = table.get(fdno).ok_or(Errno::EBADF)?;
    if !f.used {
        return Err(Errno::EBADF);
    }
    let mut p = [0u8; MAX_PATH];
    let n = f.pathlen as usize;
    p[..n].copy_from_slice(f.path_bytes());
    Ok(FdSnap {
        backend: f.backend,
        path: p,
        pathlen: f.pathlen,
        offset: f.offset,
        node_id: f.node_id,
        flags: f.flags,
    })
}

pub(super) fn set_offset(fdno: usize, off: u64) -> Result<(), Errno> {
    let mut table = FDS.lock();
    let f = table.get_mut(fdno).ok_or(Errno::EBADF)?;
    if !f.used {
        return Err(Errno::EBADF);
    }
    f.offset = off;
    Ok(())
}
