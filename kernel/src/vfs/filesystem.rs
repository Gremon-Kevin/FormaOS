// kernel/src/vfs/filesystem.rs — FileSystem trait
//
// 所有文件系统实现（RedoxFS、ProcFS、未来的 tmpfs/devfs）都必须实现此 trait。
//
// 模块名（通过 main.rs #[path] 注册）：crate::filesystem
// 依赖：crate::inode（VFS inode 抽象）/ crate::vfs::Errno（错误码）
//
// 这是 VFS 与具体文件系统之间的唯一契约；FsBackend（fs_driver.rs）经
// with_fs 把请求路由到本 trait 的实现者。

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
    NoDevice,              // ENODEV（后端未注册/已摘除；只报错，不回退）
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
            Errno::ENODEV => FsError::NoDevice,
            _ => FsError::Io,
        }
    }
}

impl From<FsError> for Errno {
    fn from(e: FsError) -> Self {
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
            FsError::NoDevice => Errno::ENODEV,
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
    /// 不跟随最后一段符号链接的 lookup（lstat/AT_SYMLINK_NOFOLLOW）。
    /// 不支持的 FS 默认退化为普通 lookup（无符号链接的 FS 语义相同）。
    fn lookup_no_follow(&self, path: &str) -> Result<Inode, FsError> {
        self.lookup(path)
    }
    /// 按 open-file 的稳定 node id 取元数据（unlink 后的 fstat）。
    fn stat_node_id(&self, _node: u64) -> Result<Inode, FsError> {
        Err(FsError::InvalidArg)
    }
    fn is_dir(&self, path: &str) -> bool {
        self.lookup(path).map(|i| i.is_dir()).unwrap_or(false)
    }
    fn readonly(&self) -> bool {
        false
    }

    fn read_at(&self, path: &str, offset: u64, buf: &mut [u8]) -> Result<usize, FsError>;
    fn write_at(&self, path: &str, offset: u64, data: &[u8]) -> Result<usize, FsError>;

    /// 同 `write_at`，但把本次写入后该路径的节点 id 一并带回来。
    ///
    /// RedoxFS 在写事务里本来就已经 `resolve` 出了节点，顺手返回即可；
    /// 这样调用方刷新 fd 的 `node_id` 时就不必再开一个"只做 resolve"的
    /// 事务。实测每次 `write` 有近一半时间耗在那第二个事务上。
    /// 返回 0 表示该后端不提供（调用方退回 `refresh_nodes_for_path`）。
    fn write_at_tracked(
        &self,
        path: &str,
        offset: u64,
        data: &[u8],
    ) -> Result<(usize, u64), FsError> {
        Ok((self.write_at(path, offset, data)?, 0))
    }

    /// 同 `append`，附带节点 id 与**写入后的文件大小**（语义同 [`write_at_tracked`]）。
    ///
    /// 第三项是 O_APPEND 的落点：调用方据此把 fd 偏移设成真实 EOF。旧实现
    /// 用 `fetch_add(n)` 推进，只在"没有别的 fd 同时追加"时才恰好等于 EOF。
    fn append_tracked(&self, path: &str, data: &[u8]) -> Result<(usize, u64, u64), FsError> {
        // 默认实现拿不到"写入后的真实大小"（trait 未要求 stat），返回 0 表示
        // 未知，调用方会回退到 offset + n。RedoxFS 实现提供精确值。
        Ok((self.append(path, data)?, 0, 0))
    }

    fn append(&self, path: &str, data: &[u8]) -> Result<usize, FsError>;
    fn truncate(&self, path: &str, len: u64) -> Result<(), FsError>;

    /// 创建普通文件。mode = 权限位(已由 VFS 层应用 umask);
    /// 不带权限位的 FS(FAT 族)可忽略。
    fn create(&self, path: &str, mode: u32) -> Result<(), FsError>;
    fn unlink(&self, path: &str) -> Result<(), FsError>;
    fn mkdir(&self, path: &str) -> Result<(), FsError>;
    fn rmdir(&self, path: &str) -> Result<(), FsError>;
    fn rename(&self, old: &str, new: &str) -> Result<(), FsError>;
    fn chmod(&self, path: &str, mode: u16) -> Result<(), FsError>;

    // --- node-id 访问（文件系统无关抽象；不支持的 FS 默认 InvalidArg） ---
    // 供内核 mmap 文件映射 / 共享帧写回使用，避免调用方直接依赖具体 FS。
    // node id 由 fd 表在 open 时缓存（vfs_fd），换文件系统只需本 trait 换实现。
    fn read_at_node_id(&self, _node: u64, _offset: u64, _buf: &mut [u8]) -> Result<usize, FsError> {
        Err(FsError::InvalidArg)
    }
    fn write_at_node_id(&self, _node: u64, _offset: u64, _data: &[u8]) -> Result<usize, FsError> {
        Err(FsError::InvalidArg)
    }
    /// Resolve a path to a backend-specific node id for fd-table caching.
    /// Returns 0 when unsupported or not cachable (directories, errors).
    fn resolve_node_id(&self, _path: &str) -> u64 {
        0
    }

    /// Open-file 生命周期（POSIX）：同一次 open 到最后一次 close 之间，
    /// 即使路径被 unlink，按 node id 的读写仍必须有效。
    ///
    /// 后端可选择实现（RedoxFS 用 node_usages + release list 延迟回收）；
    /// 默认无操作 = 该后端不提供“已删除仍打开”身份。
    fn open_node(&self, _node: u64) {}
    fn close_node(&self, _node: u64) {}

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

    /// Like `readdir`, but prefixes each record with its POSIX `d_type` and
    /// its stable inode: `[dtype:1][ino:u64 LE][name]\n`. ino=0 means the
    /// backend has no stable id (the VFS falls back to a path hash).
    /// The default keeps older filesystems compatible and reports unknown.
    fn readdir_typed(&self, path: &str, start: usize, out: &mut [u8]) -> (usize, usize) {
        if out.is_empty() {
            return (0, 0);
        }
        // 原始缓冲按 out.len() 分配(此前固定 1024 字节:out 更大时
        // 目录尾部条目被截掉;out 更小时浪费)。
        let mut raw = alloc::vec![0u8; out.len()];
        let (written, emitted) = self.readdir(path, start, &mut raw[..]);
        let mut src = 0usize;
        let mut dst = 0usize;
        let mut converted = 0usize;
        while src < written {
            // 只处理完整的 '\n' 结尾记录(尾部残缺记录丢弃,绝不输出
            // 半截文件名)。
            let Some(rel) = raw[src..written].iter().position(|&b| b == b'\n') else {
                break;
            };
            let end = src + rel;
            let name_len = end - src;
            if dst + name_len + 10 > out.len() { break; }
            out[dst] = 0;
            dst += 1;
            out[dst..dst + 8].copy_from_slice(&0u64.to_le_bytes());
            dst += 8;
            out[dst..dst + name_len].copy_from_slice(&raw[src..end]);
            dst += name_len;
            out[dst] = b'\n';
            dst += 1;
            src = end + 1;
            converted += 1;
        }
        (dst, emitted.min(converted))
    }
}
