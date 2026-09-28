//! DSM/VFS 服务通道线格式（内核 ↔ 用户态服务共享内存协议）。
//!
//! 唯一定义：内核 service_fs.rs 与用户态服务（devmgr/sysmgr 等）共享此模块。
//! 修改任何偏移/大小必须同步两端并通过 devfstest 回归。

/// 通道槽位：0=devmgr, 1=sysmgr, 2=ctl。
pub const SVC_DEV: usize = 0;
pub const SVC_SYS: usize = 1;
pub const SVC_CTL: usize = 2;
pub const SVC_CHANNELS: usize = 3;

/// VFS 服务操作码。
pub const OP_EXISTS: u8 = 1;
pub const OP_STAT: u8 = 2;
pub const OP_READ: u8 = 3;
pub const OP_READDIR: u8 = 4;
pub const OP_IS_DIR: u8 = 5;
/// open 专用：一次 rpc 合并 exists+is_dir。
pub const OP_OPEN: u8 = 6;
/// 写服务节点(数据不经通道:语义由服务端决定,如 /dev/null 丢弃)。
/// 请求 offset 字段携带逻辑写入长度,响应 err=0 即确认。
pub const OP_WRITE: u8 = 7;

/// 共享内存环参数。
pub const HEADER: usize = 16;
pub const SLOT: usize = 256;
pub const RING_CAP: usize = (4096 - HEADER) / SLOT; // 15
pub const PATH_LEN: usize = 128;
pub const RSP_DATA_MAX: usize = 80;

/// 槽内偏移。
pub const REQ_OP: usize = 0;
pub const REQ_PATH: usize = 1;
pub const REQ_OFF: usize = 129;
pub const REQ_LEN: usize = 137;
pub const RSP_ERR: usize = 139;
pub const RSP_SIZE: usize = 143;
pub const RSP_ISDIR: usize = 151;
pub const RSP_MODE: usize = 155;
pub const RSP_CTIME: usize = 157;
pub const RSP_MTIME: usize = 165;
pub const RSP_DLEN: usize = 173;
pub const RSP_DATA: usize = 175;

/// 服务端 stat 返回结构（与 POSIX stat 字段子集对齐）。
/// 不加 derive：libc 经 #[path] 包含本文件时处于 #![no_core] 上下文，
/// derive 宏不可用；SvcStat 是纯 POD，内核按值返回无需 trait。
#[repr(C)]
pub struct SvcStat {
    pub size: u64,
    pub is_dir: bool,
    pub mode: u16,
    pub ctime: u64,
    pub mtime: u64,
}
