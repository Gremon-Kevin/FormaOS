//! libioq — IOQ 统一 I/O 提交原语的用户态安全封装(平台契约)。
//!
//! 模型:批量控制操作(cookie 关联)+ 完成事件以 CQE 消息发回
//! completion_port(端口 = 统一等待/唤醒原语)。数据面走 SHM 无锁环
//! (libdevmgr),IOQ 只碰控制与门铃。no_std;ioq_submit 声明走 libsystem-sys
//! 声明层(2026-10-21 起不手抄 extern)。
#![no_std]

// V1：环布局唯一实现在 shared/ioq（内核与用户态共用）。
pub use ioq::{byte_ring, ring};

use core::sync::atomic::{AtomicU64, Ordering};

/// IoqOpV2(40 字节,与内核 sys_ioq.rs 布局一致)。
#[repr(C)]
#[derive(Clone, Copy)]
pub struct IoqOp {
    pub kind: u8,
    pub flags: u8,
    pub _pad: u16,
    pub port_fd: u32,
    pub cookie: u64,
    pub ptr: u64,
    pub len: u32,
    pub _pad2: u32,
}

pub const OP_SEND: u8 = 0;
pub const OP_RECV: u8 = 1;
pub const OP_DOORBELL: u8 = 2;
pub const MAX_BATCH: usize = 16;

static NEXT_COOKIE: AtomicU64 = AtomicU64::new(1);

impl IoqOp {
    pub fn send(port_fd: u32, ptr: u64, len: u32) -> Self {
        Self::new(OP_SEND, port_fd, ptr, len)
    }
    pub fn recv(port_fd: u32, ptr: u64, len: u32) -> Self {
        Self::new(OP_RECV, port_fd, ptr, len)
    }
    pub fn doorbell(port_fd: u32) -> Self {
        Self::new(OP_DOORBELL, port_fd, 0, 0)
    }
    fn new(kind: u8, port_fd: u32, ptr: u64, len: u32) -> Self {
        IoqOp {
            kind,
            flags: 0,
            _pad: 0,
            port_fd,
            cookie: NEXT_COOKIE.fetch_add(1, Ordering::Relaxed),
            ptr,
            len,
            _pad2: 0,
        }
    }
}

// ioq_submit 走 libsystem-sys 声明层(单一符号源)。
use libsystem::api::ioq_submit;

/// 批量提交。cqe_port_fd = 完成端口 fd(0 = 不要 CQE)。
/// 返回实际成功数(负数 = 内核 errno)。
pub fn submit(ops: &mut [IoqOp], cqe_port_fd: u32) -> i64 {
    if ops.is_empty() || ops.len() > MAX_BATCH {
        return -22; // EINVAL
    }
    unsafe { ioq_submit(ops.as_ptr() as u64, ops.len() as u32, cqe_port_fd) }
}

/// CQE(16 字节,内核端口消息负载)。
#[derive(Clone, Copy)]
pub struct Cqe {
    pub submitted: u32,
    pub fail_mask: u16,
    pub cookie0: u64,
}

/// 从 CQE 消息负载解析。
pub fn parse_cqe(data: &[u8]) -> Option<Cqe> {
    if data.len() < 16 {
        return None;
    }
    Some(Cqe {
        submitted: u32::from_le_bytes(data[0..4].try_into().ok()?),
        fail_mask: u16::from_le_bytes(data[4..6].try_into().ok()?),
        cookie0: u64::from_le_bytes(data[8..16].try_into().ok()?),
    })
}
