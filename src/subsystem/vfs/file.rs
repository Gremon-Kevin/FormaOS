// src/subsystem/vfs/file.rs — VFS File 对象
//
// File 是进程打开的文件描述符所持有的内核对象。
// 它保存打开状态（路径、偏移量、后端类型）并提供统一的读写接口。
//
// 与 vfs.rs 的 Fd 结构体关系：
//   Fd（vfs.rs）= 进程 fd 槽（fd 号 → File）
//   File（本模块）= 实际打开的内核文件对象，将来支持 dup/共享引用计数

use crate::inode::Inode;

pub const MAX_PATH: usize = 128;

/// 后端类型：决定 read/write 路由到哪个文件系统
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FileBackend {
    /// Persistent RedoxFS root
    Redox,
    /// 合成 /proc 文件系统
    Proc,
    /// 匿名管道读端
    PipeRead(usize),
    /// 匿名管道写端
    PipeWrite(usize),
    /// 标准输入（键盘）
    Stdin,
    /// 标准输出（VGA/串口）
    Stdout,
}

/// VFS 文件对象（内核态，不含权限检查）
#[derive(Clone, Copy)]
pub struct File {
    /// 后端路由
    pub backend: FileBackend,
    /// 绝对路径（用于 re-lookup、stat 等）
    pub path: [u8; MAX_PATH],
    pub path_len: usize,
    /// 当前读写偏移（字节）
    pub offset: u64,
    /// 打开标志（O_RDONLY / O_WRONLY / O_APPEND 等）
    pub flags: u8,
    /// 槽是否在使用
    pub used: bool,
    /// 关联 inode（open 时填入，用于 fstat）
    pub inode: Option<Inode>,
}

impl File {
    pub const fn empty() -> Self {
        File {
            backend: FileBackend::Stdin,
            path: [0u8; MAX_PATH],
            path_len: 0,
            offset: 0,
            flags: 0,
            used: false,
            inode: None,
        }
    }

    pub fn path_str(&self) -> &str {
        core::str::from_utf8(&self.path[..self.path_len]).unwrap_or("")
    }
}
