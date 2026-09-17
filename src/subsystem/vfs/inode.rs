// src/subsystem/vfs/inode.rs — VFS inode 抽象
//
// Inode 是 VFS 层对文件系统对象（文件/目录/设备）的统一描述符。
// 具体文件系统（RedoxFS、ProcFS）将自身的节点映射到此类型。
//
// 字段语义与 POSIX stat(2) 对齐：
//   ino    : 文件系统内唯一编号（RedoxFS inode 号，ProcFS 用虚拟号）
//   kind   : 节点类型
//   size   : 文件字节大小（目录为 0）
//   nlink  : 硬链接计数

/// Inode 类型
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum InodeKind {
    File,
    Directory,
    Symlink,
    Fifo,
    /// 合成/虚拟节点（procfs 等）
    Virtual,
}

/// VFS inode 描述符（按值传递，轻量 Copy 结构）
#[derive(Clone, Copy, Debug)]
pub struct Inode {
    /// 节点编号（在所属文件系统内唯一）
    pub ino: u64,
    /// 节点类型
    pub kind: InodeKind,
    /// 文件字节大小
    pub size: u64,
    /// 硬链接计数
    pub nlink: u16,
    pub uid: u32,
    pub gid: u16,
    pub mode: u16,
    pub ctime: u64,
    pub mtime: u64,
}

impl Inode {
    pub const fn file(ino: u64, size: u64) -> Self {
        Inode {
            ino,
            kind: InodeKind::File,
            size,
            nlink: 1,
            uid: 0,
            gid: 0,
            mode: 0o644,
            ctime: 0,
            mtime: 0,
        }
    }

    pub const fn dir(ino: u64) -> Self {
        Inode {
            ino,
            kind: InodeKind::Directory,
            size: 0,
            nlink: 2,
            uid: 0,
            gid: 0,
            mode: 0o755,
            ctime: 0,
            mtime: 0,
        }
    }

    pub const fn virtual_file(ino: u64) -> Self {
        Inode {
            ino,
            kind: InodeKind::Virtual,
            size: 0,
            nlink: 1,
            uid: 0,
            gid: 0,
            mode: 0o444,
            ctime: 0,
            mtime: 0,
        }
    }

    pub const fn symlink(ino: u64, size: u64) -> Self {
        Inode {
            ino,
            kind: InodeKind::Symlink,
            size,
            nlink: 1,
            uid: 0,
            gid: 0,
            mode: 0o777,
            ctime: 0,
            mtime: 0,
        }
    }

    pub const fn fifo(ino: u64) -> Self {
        Inode {
            ino,
            kind: InodeKind::Fifo,
            size: 0,
            nlink: 1,
            uid: 0,
            gid: 0,
            mode: 0o644,
            ctime: 0,
            mtime: 0,
        }
    }

    pub fn is_dir(&self) -> bool {
        self.kind == InodeKind::Directory
    }
    pub fn is_file(&self) -> bool {
        self.kind == InodeKind::File || self.kind == InodeKind::Virtual
    }
    pub fn is_symlink(&self) -> bool {
        self.kind == InodeKind::Symlink
    }
    pub fn is_fifo(&self) -> bool {
        self.kind == InodeKind::Fifo
    }
}
