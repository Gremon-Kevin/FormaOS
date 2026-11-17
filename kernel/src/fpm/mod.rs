// kernel/src/fpm/mod.rs — 内核 BundleRegistry 主入口
//
// 全局 BUNDLE_REGISTRY 由 RwLock 保护；启动期 load_boot 一次性装入，syscall
// 走标准读/写锁协议。持久化遵循两阶段提交：写锁内只改内存并编码字节，锁外
// 由 REGISTRY_COMMIT 串行执行 tmp→write→rename（写锁内禁止 FS I/O）。
pub mod codec;
pub mod entry;
pub mod integrity;
pub mod json;
pub mod lease;
pub mod manifest;
pub mod policy;
pub mod reaper;
pub mod syscalls;
pub mod transaction;
pub mod trust;

use crate::sync::{RwLock, SpinLock};
use crate::fs_driver::FsBackend;
use alloc::vec::Vec;

/// FPM 内核 ABI 契约（manifest 校验与 exec 门共用）。
pub use abi::{
    KERNEL_ABI_MIN_COMPAT, KERNEL_ABI_VERSION, KERNEL_PERMISSION_SCHEMA, TARGET_ARCH,
};

/// 注册表权威文件与临时文件路径。
pub const REGISTRY_PATH: &str = "/Config/fpm/registry.db";
pub const REGISTRY_TMP: &str = "/Config/fpm/registry.db.tmp";

/// 全局权威注册表。RwLock::new 为 const fn，可直接静态初始化。
pub static BUNDLE_REGISTRY: RwLock<entry::BundleRegistry> =
    RwLock::new(entry::BundleRegistry::new());

/// 阶段二提交互斥量：串行化所有锁外磁盘写，保证磁盘顺序 = 序列号顺序。
static REGISTRY_COMMIT: SpinLock<()> = SpinLock::new(());

/// 启动加载：根 FS 挂载后调用。文件缺失 → 空表；解码失败 → 记日志并保留空表。
/// 任何情况都不阻塞启动（与用户态 load 缺失返回 default 的降级语义一致）。
pub fn load_boot() {
    // 信任链快照在 boot 阶段预热：prepare 只读内存，不依赖锁内 FS I/O。
    let package_keys = trust::prime();
    crate::idt::serial_line(&alloc::format!(
        "[fpm] trust snapshot package_keys={}",
        package_keys
    ));
    let backend = FsBackend::for_path(REGISTRY_PATH);
    let size = match backend.stat(REGISTRY_PATH) {
        Ok(st) if !st.is_dir && st.size > 0 => st.size as usize,
        Ok(st) => {
            crate::idt::serial_line(
                if st.is_dir { "[fpm] registry path is dir" } else { "[fpm] registry empty file" },
            );
            return;
        }
        Err(e) => {
            crate::idt::serial_line("[fpm] registry stat failed");
            crate::flight::trace(61, e as u64);
            return;
        }
    };
    let mut buf = Vec::new();
    buf.resize(size, 0u8);
    let mut off = 0usize;
    while off < size {
        match backend.read_at(REGISTRY_PATH, off as u64, &mut buf[off..]) {
            Ok(0) => break,
            Ok(n) => off += n,
            Err(_) => {
                crate::idt::serial_line("[fpm] registry read failed");
                return;
            }
        }
    }
    match codec::decode_registry(&buf[..off]) {
        Ok(mut reg) => {
            // boot 对账：启动时尚无进程，PendingUninstall 条目直接完成卸载。
            let reconciled = reaper::reconcile_boot(&mut reg);
            let n = reg.count;
            *BUNDLE_REGISTRY.write() = reg;
            crate::idt::serial_line(
                &alloc::format!("[fpm] registry loaded count={}", n),
            );
            crate::flight::trace(60, n as u64);
            if reconciled > 0 {
                crate::idt::serial_line(
                    &alloc::format!("[fpm] pending uninstall reconciled={}", reconciled),
                );
                if persist_current().is_err() {
                    crate::idt::serial_line("[fpm] reconcile persist failed");
                }
            }
        }
        Err(codec::CodecError::BadChecksum) => {
            crate::idt::serial_line("[fpm] registry checksum bad");
        }
        Err(_) => {
            crate::idt::serial_line("[fpm] registry decode failed");
        }
    }
}

/// 阶段二：在不持有 registry 写锁的前提下，串行把已编码帧原子落盘。
/// 返回 Ok 表示 rename 完成；失败时磁盘保留旧 registry.db。
pub fn commit_bytes(bytes: &[u8]) -> Result<(), i32> {
    let _g = REGISTRY_COMMIT.lock();
    let backend = FsBackend::for_path(REGISTRY_TMP);
    // 建 tmp（已存在则忽略），随后 truncate 防止旧长文件残留尾部。
    match backend.create(REGISTRY_TMP, 0o600) {
        Ok(()) => {}
        Err(_) if backend.exists(REGISTRY_TMP) => {}
        Err(_) => return Err(crate::syscall::EIO),
    }
    if backend.truncate(REGISTRY_TMP, 0).is_err() {
        return Err(crate::syscall::EIO);
    }
    if backend.write_at(REGISTRY_TMP, 0, bytes).is_err() {
        return Err(crate::syscall::EIO);
    }
    let target = FsBackend::for_path(REGISTRY_PATH);
    if target.rename(REGISTRY_TMP, REGISTRY_PATH).is_err() {
        return Err(crate::syscall::EIO);
    }
    Ok(())
}

/// 便捷封装：在写锁内用当前注册表编码一帧，释放锁后原子落盘。
/// 调用方必须已完成内存变更；本函数负责编码与阶段二提交。
pub fn persist_current() -> Result<(), i32> {
    let frame = {
        let mut reg = BUNDLE_REGISTRY.write();
        reg.sequence = reg.sequence.saturating_add(1);
        codec::encode_registry(&reg)
    }; // 写锁在此释放，之后才做 FS I/O。
    commit_bytes(&frame)
}
