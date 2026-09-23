// src/subsystem/vfs/filesystem.rs — FileSystem trait
//
// 所有文件系统实现（RedoxFS、ProcFS、未来的 tmpfs/devfs）都必须实现此 trait。
//
// 模块名（通过 main.rs #[path] 注册）：crate::filesystem
// 依赖：crate::inode（VFS inode 抽象）/ crate::vfs::Errno（错误码）
//
// 与 FsDriver trait（fs_driver.rs）的关系：
//   FsDriver  = 旧接口（保留，FsBackend 继续实现）
//   FileSystem = 新接口（inode 语义 + 静态分派，渐进迁移）

use crate::inode::Inode;
use crate::vfs::Errno;

/// 通用文件系统错误码（映射到 POSIX errno）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FsError {
    NotFound,              // ENOENT
    NotDir,                // ENOTDIR
    IsDir,                 // EISDIR
    Exists,                // EEXIST
    NoSpace,               // ENOSPC
    Io,                    // EIO
    InvalidArg,            // EINVAL
    NameTooLong,           // ENAMETOOLONG
    NotEmpty,              // ENOTEMPTY
    ReadOnly,              // EROFS
    OperationNotPermitted, // EPERM
    PermDenied,            // EACCES
}

impl From<Errno> for FsError {
    fn from(e: Errno) -> Self {
        match e {
            Errno::ENOENT => FsError::NotFound,
            Errno::ENOTDIR => FsError::NotDir,
            Errno::EISDIR => FsError::IsDir,
            Errno::EEXIST => FsError::Exists,
            Errno::ENOSPC => FsError::NoSpace,
            Errno::EIO => FsError::Io,
            Errno::EINVAL => FsError::InvalidArg,
            Errno::ENAMETOOLONG => FsError::NameTooLong,
            Errno::ENOTEMPTY => FsError::NotEmpty,
            Errno::EROFS => FsError::ReadOnly,
            Errno::EPERM => FsError::OperationNotPermitted,
            Errno::EACCES => FsError::PermDenied,
            _ => FsError::Io,
        }
    }
}

/// 每个文件系统实现此 trait。
///
/// 所有路径参数均为 VFS 层已 resolve 的绝对路径（"/" 开头）。
/// 目录 readdir 输出 "name\n" 格式（零分配）。
pub trait FileSystem {
    fn exists(&self, path: &str) -> bool;
    fn lookup(&self, path: &str) -> Result<Inode, FsError>;
    fn is_dir(&self, path: &str) -> bool {
        self.lookup(path).map(|i| i.is_dir()).unwrap_or(false)
    }
    fn readonly(&self) -> bool {
        false
    }

    fn read_at(&self, path: &str, offset: u64, buf: &mut [u8]) -> Result<usize, FsError>;
    fn write_at(&self, path: &str, offset: u64, data: &[u8]) -> Result<usize, FsError>;
    fn append(&self, path: &str, data: &[u8]) -> Result<usize, FsError>;
    fn truncate(&self, path: &str, len: u64) -> Result<(), FsError>;

    fn create(&self, path: &str) -> Result<(), FsError>;
    fn unlink(&self, path: &str) -> Result<(), FsError>;
    fn mkdir(&self, path: &str) -> Result<(), FsError>;
    fn rmdir(&self, path: &str) -> Result<(), FsError>;
    fn rename(&self, old: &str, new: &str) -> Result<(), FsError>;
    fn chmod(&self, path: &str, mode: u16) -> Result<(), FsError>;
    fn set_times(&self, _path: &str, _atime: (u64, u32), _mtime: (u64, u32)) -> Result<(), FsError> {
        Err(FsError::InvalidArg)
    }
    fn chown(&self, _path: &str, _uid: u32, _gid: u32) -> Result<(), FsError> {
        Err(FsError::InvalidArg)
    }

    /// Optional POSIX namespace operations. Backends that do not persist
    /// these inode kinds keep the default error until they implement them.
    fn symlink(&self, _target: &str, _link: &str) -> Result<(), FsError> {
        Err(FsError::InvalidArg)
    }
    fn readlink(&self, _path: &str, _out: &mut [u8]) -> Result<usize, FsError> {
        Err(FsError::InvalidArg)
    }
    fn mkfifo(&self, _path: &str, _mode: u16) -> Result<(), FsError> {
        Err(FsError::InvalidArg)
    }
    fn hardlink(&self, _old: &str, _new: &str) -> Result<(), FsError> {
        Err(FsError::InvalidArg)
    }

    /// 枚举目录 path 第 start 项起的条目，写 "name\n" 到 out。
    /// 返回 (写入字节数, 发出条目数)。
    fn readdir(&self, path: &str, start: usize, out: &mut [u8]) -> (usize, usize);

    /// Resize the filesystem to new_size bytes. Filesystem-agnostic;
    /// backends that do not support online resize return InvalidArg.
    fn resize(&self, _new_size: u64) -> Result<(), FsError> {
        Err(FsError::InvalidArg)
    }

    /// Like `readdir`, but prefixes each record with its POSIX `d_type`.
    /// The default keeps older filesystems compatible and reports unknown.
    fn readdir_typed(&self, path: &str, start: usize, out: &mut [u8]) -> (usize, usize) {
        let mut raw = [0u8; 1024];
        let (written, emitted) = self.readdir(path, start, &mut raw[..out.len().min(1024)]);
        let mut src = 0usize;
        let mut dst = 0usize;
        let mut converted = 0usize;
        while src < written {
            let end = raw[src..written].iter().position(|&b| b == b'\n')
                .map(|i| src + i).unwrap_or(written);
            let name_len = end.saturating_sub(src);
            if dst + name_len + 2 > out.len() { break; }
            out[dst] = 0;
            dst += 1;
            out[dst..dst + name_len].copy_from_slice(&raw[src..end]);
            dst += name_len;
            out[dst] = b'\n';
            dst += 1;
            src = end.saturating_add(1);
            converted += 1;
        }
        (dst, emitted.min(converted))
    }
}
