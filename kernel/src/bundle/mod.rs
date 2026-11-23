// kernel/src/fpm/mod.rs — 内核只读 Bundle 快照（C3）
//
// C3 后内核不再持有注册表写引擎、事务日志、验签或包管理策略：
//   * registry.db 由镜像构建期烘焙，fpmd 是唯一写者；
//   * 内核只在 boot/写入后解码一份**只读快照**，供 exec 门与实例 refcount 使用；
//   * 所有变更型 SYS_BUNDLE_* 都转发到 fpmd（svc:fpm），内核不再落盘。
//
// 纯逻辑层（类型/JSON/manifest/记录编解码/策略）仍来自 shared/bundle，
// 与 fpmd 共用同一实现（MODULE-TREE.md D3，单一 owner）。
pub use bundle_core::{codec, entry, json, manifest, policy, record};

pub mod fs;
pub mod syscalls;

use crate::sync::RwLock;
use crate::fs_driver::FsBackend;
use alloc::vec::Vec;

/// FPM 内核 ABI 契约（manifest 校验与 exec 门共用）。
pub use abi::{
    KERNEL_ABI_MIN_COMPAT, KERNEL_ABI_VERSION, KERNEL_PERMISSION_SCHEMA, TARGET_ARCH,
};

/// 注册表权威文件（只读；写者是 fpmd）。
pub const REGISTRY_PATH: &str = "/Config/fpm/registry.db";

/// 全局只读快照。RwLock 用于 boot/reload 的原子替换与读者一致视图。
pub static BUNDLE_REGISTRY: RwLock<entry::BundleRegistry> =
    RwLock::new(entry::BundleRegistry::new());

fn read_registry_stage(stage: &mut u64) -> Option<entry::BundleRegistry> {
    *stage = 0;
    let backend = FsBackend::for_path(REGISTRY_PATH);
    let st = match backend.stat(REGISTRY_PATH) {
        Ok(st) => st,
        Err(_) => {
            *stage = 1;
            return None;
        }
    };
    if st.is_dir || st.size == 0 {
        return Some(entry::BundleRegistry::new());
    }
    let size = st.size as usize;
    let mut buf = Vec::new();
    buf.resize(size, 0u8);
    let mut off = 0usize;
    while off < size {
        match backend.read_at(REGISTRY_PATH, off as u64, &mut buf[off..]) {
            Ok(0) => break,
            Ok(n) => off += n,
            Err(_) => {
                *stage = 2;
                return None;
            }
        }
    }
    if off != size {
        // 刚 rename 的新文件可能与 stat 的大小有短暂不一致：这也是一种
        // 可重试的可见性窗口（不是内容错误）。
        *stage = 4;
    }
    match codec::decode_registry(&buf[..off]) {
        Ok(reg) => Some(reg),
        Err(_) => {
            *stage = 3;
            None
        }
    }
}

fn read_registry() -> Option<entry::BundleRegistry> {
    let mut stage = 0u64;
    read_registry_stage(&mut stage)
}

/// 启动加载：根 FS 挂载后调用。文件缺失 → 空表；解码失败 → 空表。
/// 无论 fpmd 是否可用都不阻塞启动（exec 门对未知路径保持宽松）。
pub fn load_boot() {
    match read_registry() {
        Some(reg) => {
            let n = reg.count;
            *BUNDLE_REGISTRY.write() = reg;
            crate::println!("[fpm] registry loaded count={}", n);
        }
        None => {
            crate::println!("[fpm] registry unavailable; running with empty snapshot");
        }
    }
}

/// 重新读取磁盘注册表并替换内存快照（fpmd 写入后调用）。
/// 保留运行中的 `process_refcount`（磁盘只保存 0，内核负责运行时计数）。
///
/// fpmd 的 `persist` 是 write(tmp)+rename：RPC 回复到达时内核立刻重读，
/// RedoxFS 的 stat 大小/页缓存可见性有一个极短窗口，偶发读到旧的/短的
/// 文件（现场：`fpm install` 偶发 `kernel commit failed: EIO`，fpmd 已
/// 写完并回复）。这里做 3 次有界重试；全部失败才回 EIO，并上报失败阶段：
/// `Vfs 0x55`（1=stat 2=read 3=decode 4=短读）。
pub fn reload() -> Result<(), i32> {
    let mut stage = 0u64;
    for attempt in 0..3u32 {
        if attempt > 0 {
            // 2ms 的有界退避（syscall 上下文，IF=1；不睡眠/不阻塞调度）。
            for _ in 0..40_000 {
                core::hint::spin_loop();
            }
        }
        let mut s = 0u64;
        let Some(mut next) = read_registry_stage(&mut s) else {
            stage = s;
            continue;
        };
        {
            let mut cur = BUNDLE_REGISTRY.write();
            for slot in next.entries.iter_mut() {
                let Some(entry) = slot.as_mut() else { continue };
                if let Some(Some(old)) = cur.entries.iter().find(|s| {
                    s.as_ref().is_some_and(|o| o.id == entry.id)
                }) {
                    entry.process_refcount = old.process_refcount;
                }
            }
            *cur = next;
        }
        return Ok(());
    }
    crate::diag::emit(crate::diag::Domain::Vfs, 0x55, stage, 0, 0);
    Err(crate::syscall::EIO)
}
