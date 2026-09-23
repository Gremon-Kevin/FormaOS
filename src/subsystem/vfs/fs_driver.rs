// src/subsystem/vfs/fs_driver.rs — 文件系统驱动抽象层
//
// 定义 VFS 与具体文件系统实现之间的契约（trait FsDriver），以及
// 静态多路复用器（FsBackend），在 no_std 环境下不依赖 dyn/vtable/堆。
//
// 分层关系：
//
//   syscall.rs
//       ↓
//   vfs.rs  (POSIX 语义：fd 表、路径解析、权限检查)
//       ↓
//   fs_driver.rs  ← 本模块：trait FsDriver + FsBackend 路由
//      ├─ RedoxFs → persistent RedoxFS root
//      └─ ProcFs  → synthetic /proc
//
// FsBackend routes VFS requests through the FileSystem trait.
//          subsystem/vfs ↓ FileSystem trait ↓ modules/filesystem

use crate::filesystem::FileSystem;
use crate::procfs::{is_procfs, ProcFs};
#[cfg(feature = "redoxfs")]
use crate::redoxfs_fs;
use crate::vfs::{Errno, Stat};

use crate::service_fs as svc;

// -----------------------------------------------------------------------
// FsDriver trait
//
// 所有方法都接收 &str 格式的绝对路径（由 vfs 层已经 resolve 好）。
// 返回类型尽量复用 vfs::Errno，屏蔽底层错误细节。
// -----------------------------------------------------------------------
pub trait FsDriver {
    // --- 存在性与元数据 ---
    fn exists(&self, abs: &str) -> bool;
    fn stat(&self, abs: &str) -> Result<Stat, Errno>;

    // --- 文件读写（字节流语义） ---
    fn read_at(&self, abs: &str, offset: u64, buf: &mut [u8]) -> Result<usize, Errno>;
    fn write_at(&self, abs: &str, offset: u64, data: &[u8]) -> Result<(), Errno>;
    fn append(&self, abs: &str, data: &[u8]) -> Result<(), Errno>;
    fn truncate(&self, abs: &str, len: u64) -> Result<(), Errno>;

    // --- node-id 访问（文件系统无关抽象；不支持的 FS 默认 ENOSYS） ---
    // 供内核 mmap 文件映射 / 共享帧写回使用，避免调用方直接依赖具体 FS。
    // node id 由 fd 表在 open 时缓存（vfs_fd），换文件系统只需本 trait 换实现。
    fn read_at_node_id(&self, _node: u64, _offset: u64, _buf: &mut [u8]) -> Result<usize, Errno> {
        Err(Errno::EINVAL)
    }
    fn write_at_node_id(&self, _node: u64, _offset: u64, _data: &[u8]) -> Result<usize, Errno> {
        Err(Errno::EINVAL)
    }
    fn resolve_node_id(&self, _abs: &str) -> u64 {
        0
    }

    // --- 文件/目录创建与删除 ---
    fn create(&self, abs: &str) -> Result<(), Errno>;
    fn unlink(&self, abs: &str) -> Result<(), Errno>;
    fn mkdir(&self, abs: &str) -> Result<(), Errno>;
    fn rmdir(&self, abs: &str) -> Result<(), Errno>;
    fn rename(&self, old: &str, new: &str) -> Result<(), Errno>;
    fn chmod(&self, abs: &str, mode: u16) -> Result<(), Errno>;
    fn set_times(&self, abs: &str, atime: (u64, u32), mtime: (u64, u32)) -> Result<(), Errno>;
    fn chown(&self, _abs: &str, _uid: u32, _gid: u32) -> Result<(), Errno> {
        Err(Errno::EINVAL)
    }
    fn symlink(&self, _target: &str, _link: &str) -> Result<(), Errno> {
        Err(Errno::EINVAL)
    }
    fn readlink(&self, _abs: &str, _out: &mut [u8]) -> Result<usize, Errno> {
        Err(Errno::EINVAL)
    }
    fn mkfifo(&self, _abs: &str, _mode: u16) -> Result<(), Errno> {
        Err(Errno::EINVAL)
    }
    fn hardlink(&self, _old: &str, _new: &str) -> Result<(), Errno> {
        Err(Errno::EINVAL)
    }

    // --- 目录枚举 ---
    /// 枚举目录 abs 的第 start 项起的条目，写 "name\n" 到 out。
    /// 返回 (写入字节数, 发出条目数)。
    fn readdir(&self, abs: &str, start: usize, out: &mut [u8]) -> (usize, usize);

    fn readdir_typed(&self, abs: &str, start: usize, out: &mut [u8]) -> (usize, usize);

    /// 判断 abs 是否为目录。
    fn is_dir(&self, abs: &str) -> bool;
}

// -----------------------------------------------------------------------
// Errno ↔ FsError 转换辅助
// -----------------------------------------------------------------------
use crate::filesystem::FsError;

fn fs_err_to_errno(e: FsError) -> Errno {
    match e {
        FsError::NotFound => Errno::ENOENT,
        FsError::NotDir => Errno::ENOTDIR,
        FsError::IsDir => Errno::EISDIR,
        FsError::Exists => Errno::EEXIST,
        FsError::NoSpace => Errno::ENOSPC,
        FsError::Io => Errno::EIO,
        FsError::InvalidArg => Errno::EINVAL,
        FsError::NameTooLong => Errno::ENAMETOOLONG,
        FsError::NotEmpty => Errno::ENOTEMPTY,
        FsError::ReadOnly => Errno::EROFS,
        FsError::OperationNotPermitted => Errno::EPERM,
        FsError::PermDenied => Errno::EACCES,
    }
}

// -----------------------------------------------------------------------
// FsBackend — 静态多路复用器（no_std，无堆分配）
//
// 实现 FsDriver trait，内部通过 FileSystem trait 分派到具体模块。
// 每个 Fd 存储自己的 FsBackend 变体，VFS 通过 backend.xxx() 调用。
// -----------------------------------------------------------------------
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FsBackend {
    /// RedoxFS persistent root filesystem (all paths except `/State/proc`).
    Redox,
    /// 合成只读文件系统（挂载点 /State/proc，兼容别名 /proc）
    Proc,
    /// /dev：转发给 devmgr（设备服务管理器，共享通道 devmgr-io）
    Dev,
    /// /sys：转发给 sysmgr（系统服务管理器，共享通道 sysmgr-io）
    Sys,
}

impl FsBackend {
    /// 根据已 resolve 的绝对路径自动选择后端。
    pub fn for_path(abs: &str) -> Self {
        if is_procfs(abs) {
            FsBackend::Proc
        } else if abs == "/dev" || abs.starts_with("/dev/") {
            FsBackend::Dev
        } else if abs == "/sys" || abs.starts_with("/sys/") {
            FsBackend::Sys
        } else {
            FsBackend::Redox
        }
    }

    /// 是否为只读后端。
    pub fn readonly(&self) -> bool {
        matches!(self, FsBackend::Proc | FsBackend::Dev | FsBackend::Sys)
    }

    /// 是否为服务转发后端（/dev→devmgr、/sys→sysmgr）。
    pub fn is_service(&self) -> bool {
        matches!(self, FsBackend::Dev | FsBackend::Sys)
    }

    /// 服务后端 open 检查：单次 OP_OPEN rpc 合并 exists+is_dir。
    /// 服务端 err=0 可打开 / err=1 不存在；is_dir 语义在响应位。
    pub fn svc_open_check(&self, abs: &str) -> Result<Stat, Errno> {
        match svc::rpc(self.svc_which(), svc::OP_OPEN, abs.as_bytes(), 0, &mut []) {
            Ok((st, _)) => Ok(Stat {
                ino: 0,
                size: st.size,
                is_dir: st.is_dir,
                ctime: st.ctime,
                mtime: st.mtime,
                uid: 0,
                gid: 0,
                mode: st.mode,
            }),
            Err(e) => Err(e),
        }
    }
    /// 调用 FileSystem trait 方法，分派到对应后端。
    pub fn with_fs<R, F: FnOnce(&dyn FileSystem) -> R>(&self, f: F) -> R {
        match self {
            FsBackend::Proc => f(&ProcFs),
            #[cfg(feature = "redoxfs")]
            FsBackend::Redox => f(&redoxfs_fs::RedoxFs),
            #[cfg(not(feature = "redoxfs"))]
            FsBackend::Redox => f(&ProcFs),
            // Dev/Sys 不走 FileSystem trait：FsDriver 方法直接转发（见下）。
            FsBackend::Dev | FsBackend::Sys => f(&ProcFs),
        }
    }

    /// Dev/Sys 的固定通道槽位（0=devmgr，1=sysmgr）。
    fn svc_which(&self) -> usize {
        match self {
            FsBackend::Dev => svc::SVC_DEV,
            FsBackend::Sys => svc::SVC_SYS,
            _ => usize::MAX,
        }
    }

    fn svc_exists(&self, abs: &str) -> bool {
        svc::rpc(self.svc_which(), svc::OP_EXISTS, abs.as_bytes(), 0, &mut [])
            .is_ok()
    }

    fn svc_stat(&self, abs: &str) -> Result<Stat, Errno> {
        match svc::rpc(self.svc_which(), svc::OP_STAT, abs.as_bytes(), 0, &mut []) {
            Ok((st, _)) => Ok(Stat {
                ino: 0,
                size: st.size,
                is_dir: st.is_dir,
                ctime: st.ctime,
                mtime: st.mtime,
                uid: 0,
                gid: 0,
                mode: st.mode,
            }),
            Err(e) => Err(e),
        }
    }

    fn svc_read(&self, abs: &str, offset: u64, buf: &mut [u8]) -> Result<usize, Errno> {
        match svc::rpc(self.svc_which(), svc::OP_READ, abs.as_bytes(), offset, buf) {
            Ok((_, n)) => Ok(n),
            Err(e) => Err(e),
        }
    }

    fn svc_readdir(&self, abs: &str, start: usize, out: &mut [u8]) -> (usize, usize) {
        let mut all = [0u8; svc::RSP_DATA_MAX];
        match svc::rpc(self.svc_which(), svc::OP_READDIR, abs.as_bytes(), 0, &mut all) {
            Ok((_, n)) => {
                // Parse "name\n" entry list; skip first `start` entries.
                // Output matches Redox readdir_typed: [dtype(1B)][name]\n.
                // Service entries are device files: dtype=8 (DT_REG).
                let mut written = 0usize;
                let mut count = 0usize;
                let mut skipped = 0usize;
                let mut i = 0usize;
                while i < n {
                    let e_start = i;
                    while i < n && all[i] != b'\n' {
                        i += 1;
                    }
                    let e_len = i - e_start;
                    if e_len > 0 {
                        if skipped < start {
                            skipped += 1;
                        } else {
                            if written + e_len + 2 > out.len() {
                                break;
                            }
                            out[written] = 8; // DT_REG
                            written += 1;
                            out[written..written + e_len].copy_from_slice(&all[e_start..i]);
                            written += e_len;
                            out[written] = b'\n';
                            written += 1;
                            count += 1;
                        }
                    }
                    if i < n {
                        i += 1;
                    }
                }
                (written, count)
            }
            Err(_) => (0, 0),
        }
    }

    fn svc_is_dir(&self, abs: &str) -> bool {
        svc::rpc(self.svc_which(), svc::OP_IS_DIR, abs.as_bytes(), 0, &mut [])
            .map(|(st, _)| st.is_dir)
            .unwrap_or(false)
    }
}

// -----------------------------------------------------------------------
// FsDriver impl for FsBackend — 通过 FileSystem trait 路由
// -----------------------------------------------------------------------
impl FsDriver for FsBackend {
    fn exists(&self, abs: &str) -> bool {
        if matches!(self, FsBackend::Dev | FsBackend::Sys) {
            return self.svc_exists(abs);
        }
        self.with_fs(|fs| fs.exists(abs))
    }

    fn stat(&self, abs: &str) -> Result<Stat, Errno> {
        if matches!(self, FsBackend::Dev | FsBackend::Sys) {
            return self.svc_stat(abs);
        }
        self.with_fs(|fs| {
            fs.lookup(abs)
                .map(|inode| Stat {
                    ino: inode.ino,
                    size: inode.size,
                    is_dir: inode.is_dir(),
                    ctime: inode.ctime,
                    mtime: inode.mtime,
                    uid: inode.uid,
                    gid: inode.gid,
                    mode: inode.mode,
                })
                .map_err(fs_err_to_errno)
        })
    }

    fn read_at(&self, abs: &str, offset: u64, buf: &mut [u8]) -> Result<usize, Errno> {
        if matches!(self, FsBackend::Dev | FsBackend::Sys) {
            return self.svc_read(abs, offset, buf);
        }
        self.with_fs(|fs| fs.read_at(abs, offset, buf).map_err(fs_err_to_errno))
    }

    fn write_at(&self, abs: &str, offset: u64, data: &[u8]) -> Result<(), Errno> {
        if matches!(self, FsBackend::Dev | FsBackend::Sys) {
            return Err(Errno::EROFS);
        }

        self.with_fs(|fs| {
            fs.write_at(abs, offset, data)
                .map(|_| ())
                .map_err(fs_err_to_errno)
        })
    }

    fn append(&self, abs: &str, data: &[u8]) -> Result<(), Errno> {
        if matches!(self, FsBackend::Dev | FsBackend::Sys) {
            return Err(Errno::EROFS);
        }

        self.with_fs(|fs| fs.append(abs, data).map(|_| ()).map_err(fs_err_to_errno))
    }

    fn truncate(&self, abs: &str, len: u64) -> Result<(), Errno> {
        if matches!(self, FsBackend::Dev | FsBackend::Sys) {
            return Err(Errno::EROFS);
        }

        self.with_fs(|fs| fs.truncate(abs, len).map_err(fs_err_to_errno))
    }

    fn create(&self, abs: &str) -> Result<(), Errno> {
        if matches!(self, FsBackend::Dev | FsBackend::Sys) {
            return Err(Errno::EROFS);
        }

        self.with_fs(|fs| fs.create(abs).map_err(fs_err_to_errno))
    }

    fn unlink(&self, abs: &str) -> Result<(), Errno> {
        if matches!(self, FsBackend::Dev | FsBackend::Sys) {
            return Err(Errno::EROFS);
        }

        self.with_fs(|fs| fs.unlink(abs).map_err(fs_err_to_errno))
    }

    fn mkdir(&self, abs: &str) -> Result<(), Errno> {
        if matches!(self, FsBackend::Dev | FsBackend::Sys) {
            return Err(Errno::EROFS);
        }

        self.with_fs(|fs| fs.mkdir(abs).map_err(fs_err_to_errno))
    }

    fn rmdir(&self, abs: &str) -> Result<(), Errno> {
        if matches!(self, FsBackend::Dev | FsBackend::Sys) {
            return Err(Errno::EROFS);
        }

        self.with_fs(|fs| fs.rmdir(abs).map_err(fs_err_to_errno))
    }

    fn rename(&self, old: &str, new: &str) -> Result<(), Errno> {
        if matches!(self, FsBackend::Dev | FsBackend::Sys) {
            return Err(Errno::EROFS);
        }

        self.with_fs(|fs| fs.rename(old, new).map_err(fs_err_to_errno))
    }

    fn chmod(&self, abs: &str, mode: u16) -> Result<(), Errno> {
        if matches!(self, FsBackend::Dev | FsBackend::Sys) {
            return Err(Errno::EROFS);
        }

        self.with_fs(|fs| fs.chmod(abs, mode).map_err(fs_err_to_errno))
    }

    fn set_times(&self, abs: &str, atime: (u64, u32), mtime: (u64, u32)) -> Result<(), Errno> {
        if matches!(self, FsBackend::Dev | FsBackend::Sys) { return Err(Errno::EROFS); }
        self.with_fs(|fs| fs.set_times(abs, atime, mtime).map_err(fs_err_to_errno))
    }

    fn chown(&self, abs: &str, uid: u32, gid: u32) -> Result<(), Errno> {
        if matches!(self, FsBackend::Dev | FsBackend::Sys) {
            return Err(Errno::EROFS);
        }
        self.with_fs(|fs| fs.chown(abs, uid, gid).map_err(fs_err_to_errno))
    }

    fn symlink(&self, target: &str, link: &str) -> Result<(), Errno> {
        self.with_fs(|fs| fs.symlink(target, link).map_err(fs_err_to_errno))
    }

    fn readlink(&self, abs: &str, out: &mut [u8]) -> Result<usize, Errno> {
        self.with_fs(|fs| fs.readlink(abs, out).map_err(fs_err_to_errno))
    }

    fn mkfifo(&self, abs: &str, mode: u16) -> Result<(), Errno> {
        self.with_fs(|fs| fs.mkfifo(abs, mode).map_err(fs_err_to_errno))
    }

    fn hardlink(&self, old: &str, new: &str) -> Result<(), Errno> {
        self.with_fs(|fs| fs.hardlink(old, new).map_err(fs_err_to_errno))
    }

    fn readdir(&self, abs: &str, start: usize, out: &mut [u8]) -> (usize, usize) {
        if matches!(self, FsBackend::Dev | FsBackend::Sys) {
            return self.svc_readdir(abs, start, out);
        }
        self.with_fs(|fs| fs.readdir(abs, start, out))
    }

    fn readdir_typed(&self, abs: &str, start: usize, out: &mut [u8]) -> (usize, usize) {
        if matches!(self, FsBackend::Dev | FsBackend::Sys) {
            return self.svc_readdir(abs, start, out);
        }
        self.with_fs(|fs| fs.readdir_typed(abs, start, out))
    }

    fn is_dir(&self, abs: &str) -> bool {
        if matches!(self, FsBackend::Dev | FsBackend::Sys) {
            return self.svc_is_dir(abs);
        }
        self.with_fs(|fs| fs.is_dir(abs))
    }

    // RedoxFS 提供 node-id 直读直写（mmap 文件映射 / 共享帧写回用）。
    // Proc 等合成只读后端维持默认 ENOSYS。文件系统无关：调用方只依赖本
    // trait 的 node-id 接口，换文件系统只需换实现。
    #[cfg(feature = "redoxfs")]
    fn read_at_node_id(&self, node: u64, offset: u64, buf: &mut [u8]) -> Result<usize, Errno> {
        match crate::redoxfs_fs::read_at_by_node_id(node, offset, buf) {
            Some(Ok(n)) => Ok(n),
            Some(Err(_)) => Err(Errno::EIO),
            None => Err(Errno::EINVAL),
        }
    }

    #[cfg(not(feature = "redoxfs"))]
    fn read_at_node_id(&self, _node: u64, _offset: u64, _buf: &mut [u8]) -> Result<usize, Errno> {
        Err(Errno::EINVAL)
    }

    #[cfg(feature = "redoxfs")]
    fn write_at_node_id(&self, node: u64, offset: u64, data: &[u8]) -> Result<usize, Errno> {
        match crate::redoxfs_fs::write_at_by_node_id(node, offset, data) {
            Some(Ok(n)) => Ok(n),
            Some(Err(_)) => Err(Errno::EIO),
            None => Err(Errno::EINVAL),
        }
    }

    #[cfg(not(feature = "redoxfs"))]
    fn write_at_node_id(&self, _node: u64, _offset: u64, _data: &[u8]) -> Result<usize, Errno> {
        Err(Errno::EINVAL)
    }

    #[cfg(feature = "redoxfs")]
    fn resolve_node_id(&self, abs: &str) -> u64 {
        crate::redoxfs_fs::resolve_node_id(abs)
    }

    #[cfg(not(feature = "redoxfs"))]
    fn resolve_node_id(&self, _abs: &str) -> u64 {
        0
    }
}

// -----------------------------------------------------------------------
// FileSystem trait impl for FsBackend — adapter（委托给 FsDriver）
// -----------------------------------------------------------------------
use crate::inode::Inode as VfsInode;

impl FileSystem for FsBackend {
    fn exists(&self, path: &str) -> bool {
        FsDriver::exists(self, path)
    }

    fn lookup(&self, path: &str) -> Result<VfsInode, FsError> {
        if matches!(self, FsBackend::Redox) {
            return self.with_fs(|fs| fs.lookup(path));
        }
        FsDriver::stat(self, path)
            .map(|s| {
                use crate::inode::InodeKind;
                let kind = if s.is_dir {
                    InodeKind::Directory
                } else {
                    InodeKind::File
                };
                VfsInode {
                    ino: 0,
                    kind,
                    size: s.size,
                    nlink: 1,
                    uid: s.uid,
                    gid: s.gid,
                    mode: s.mode,
                    ctime: s.ctime,
                    mtime: s.mtime,
                }
            })
            .map_err(FsError::from)
    }

    fn readonly(&self) -> bool {
        FsBackend::readonly(self)
    }

    fn read_at(&self, path: &str, offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
        FsDriver::read_at(self, path, offset, buf).map_err(FsError::from)
    }

    fn write_at(&self, path: &str, offset: u64, data: &[u8]) -> Result<usize, FsError> {
        FsDriver::write_at(self, path, offset, data)
            .map(|()| data.len())
            .map_err(FsError::from)
    }

    fn append(&self, path: &str, data: &[u8]) -> Result<usize, FsError> {
        FsDriver::append(self, path, data)
            .map(|()| data.len())
            .map_err(FsError::from)
    }

    fn truncate(&self, path: &str, len: u64) -> Result<(), FsError> {
        FsDriver::truncate(self, path, len).map_err(FsError::from)
    }

    fn create(&self, path: &str) -> Result<(), FsError> {
        FsDriver::create(self, path).map_err(FsError::from)
    }
    fn unlink(&self, path: &str) -> Result<(), FsError> {
        FsDriver::unlink(self, path).map_err(FsError::from)
    }
    fn mkdir(&self, path: &str) -> Result<(), FsError> {
        FsDriver::mkdir(self, path).map_err(FsError::from)
    }
    fn rmdir(&self, path: &str) -> Result<(), FsError> {
        FsDriver::rmdir(self, path).map_err(FsError::from)
    }
    fn rename(&self, old: &str, new: &str) -> Result<(), FsError> {
        FsDriver::rename(self, old, new).map_err(FsError::from)
    }
    fn chmod(&self, path: &str, mode: u16) -> Result<(), FsError> {
        FsDriver::chmod(self, path, mode).map_err(FsError::from)
    }
    fn set_times(&self, path: &str, atime: (u64, u32), mtime: (u64, u32)) -> Result<(), FsError> {
        FsDriver::set_times(self, path, atime, mtime).map_err(FsError::from)
    }
    fn chown(&self, path: &str, uid: u32, gid: u32) -> Result<(), FsError> {
        FsDriver::chown(self, path, uid, gid).map_err(FsError::from)
    }
    fn symlink(&self, target: &str, link: &str) -> Result<(), FsError> {
        FsDriver::symlink(self, target, link).map_err(FsError::from)
    }
    fn readlink(&self, path: &str, out: &mut [u8]) -> Result<usize, FsError> {
        FsDriver::readlink(self, path, out).map_err(FsError::from)
    }
    fn mkfifo(&self, path: &str, mode: u16) -> Result<(), FsError> {
        FsDriver::mkfifo(self, path, mode).map_err(FsError::from)
    }
    fn hardlink(&self, old: &str, new: &str) -> Result<(), FsError> {
        FsDriver::hardlink(self, old, new).map_err(FsError::from)
    }

    fn readdir(&self, path: &str, start: usize, out: &mut [u8]) -> (usize, usize) {
        FsDriver::readdir(self, path, start, out)
    }

    fn readdir_typed(&self, path: &str, start: usize, out: &mut [u8]) -> (usize, usize) {
        FsDriver::readdir_typed(self, path, start, out)
    }
}
