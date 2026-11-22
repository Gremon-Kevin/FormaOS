//! bundle-core — 包管理器的纯逻辑层（no_std + alloc）。
//!
//! 归属（MODULE-TREE.md D3）：FPM 正在迁出内核。类型、manifest 解析、
//! 记录编解码、策略/ABI 校验属于**同一份**实现，内核与用户态 fpmd 都
//! 必须复用它；不允许任何一侧再写第二份。
//!
//! 不包含：文件系统遍历/哈希（integrity 依赖内核 FsBackend）、Ed25519
//! 信任根读取（trust 依赖内核 FS）、注册表事务（transaction）。

#![no_std]

extern crate alloc;

pub mod codec;
pub mod entry;
pub mod errno;
pub mod fs;
pub mod integrity;
pub mod json;
pub mod manifest;
pub mod policy;
pub mod record;
pub mod trust;
pub mod tx;
