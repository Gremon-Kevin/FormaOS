// kernel/src/fpm/syscalls.rs — Bundle syscall 的纯逻辑层
//
// 不直接触碰用户指针（copy_to_user 属 syscall 模块私有）：本模块在锁内构造
// ABI 记录字节、完成内存变更与持久化，由 syscall.rs 做指针校验和用户拷贝。
//
// ABI 记录（小端，单条，前置 total_len 便于用户态逐条步进）：
//   total_len u32 | id u32 | type u8 | flags u32 | ver_maj/min/pat u16x3
//   | dep_count u32 | source u8 | min_kernel_abi u16 | name[64]
//   | bundle_id: u32 len + bytes | path: u32 len + bytes | manifest_hash[32]
use crate::fpm::entry::*;
use crate::fpm::{persist_current, BUNDLE_REGISTRY};
use alloc::vec::Vec;

/// 单条 Bundle 记录的固定头部大小（不含两个变长字符串）。
/// 4+4+1+4+6+4+1+2+64+32 = 122，加上两个 len 前缀与 total_len 自身。
fn encode_record(e: &BundleEntry) -> Vec<u8> {
    let mut out = Vec::new();
    let body_start = out.len();
    // 占位 total_len，最后回填。
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&e.id.to_le_bytes());
    out.push(e.type_);
    out.extend_from_slice(&e.flags.to_le_bytes());
    out.extend_from_slice(&e.version_major.to_le_bytes());
    out.extend_from_slice(&e.version_minor.to_le_bytes());
    out.extend_from_slice(&e.version_patch.to_le_bytes());
    out.extend_from_slice(&e.dep_count.to_le_bytes());
    out.push(e.source_type);
    out.extend_from_slice(&e.min_kernel_abi.to_le_bytes());
    out.extend_from_slice(&e.name);
    out.extend_from_slice(&(e.bundle_id.len() as u32).to_le_bytes());
    out.extend_from_slice(e.bundle_id.as_bytes());
    out.extend_from_slice(&(e.path.len() as u32).to_le_bytes());
    out.extend_from_slice(e.path.as_bytes());
    out.extend_from_slice(&e.integrity.manifest_hash);
    let total = (out.len() - body_start) as u32;
    out[0..4].copy_from_slice(&total.to_le_bytes());
    out
}

/// 按实例 ID 查询，返回单条记录字节；不存在返回 None。
pub fn query_by_id(id: u32) -> Option<Vec<u8>> {
    let reg = BUNDLE_REGISTRY.read();
    reg.by_id(id).map(encode_record)
}

/// 按名称或 bundle_id（用户态传入的原始 UTF-8 字节）查询，返回记录字节。
pub fn query_by_key(key: &[u8]) -> Option<Vec<u8>> {
    let key_str = core::str::from_utf8(key).ok()?;
    let reg = BUNDLE_REGISTRY.read();
    reg.resolve(key_str).map(encode_record)
}

/// 枚举所有已注册条目，按记录顺序拼接；返回总字节。
pub fn list_all() -> Vec<u8> {
    let reg = BUNDLE_REGISTRY.read();
    let mut out = Vec::new();
    for e in reg.iter() {
        out.extend_from_slice(&encode_record(e));
    }
    out
}

/// 卸载条目：SYSTEM 拒绝；runtime 须 dep_count==0；app 递减所绑 runtime 引用。
/// 返回成功（不删文件）。持久化在锁外由 persist_current 完成。
pub fn uninstall(id: u32) -> Result<(), i32> {
    {
        let mut reg = BUNDLE_REGISTRY.write();
        let entry = reg.by_id(id).ok_or(crate::syscall::ENOENT)?;
        if entry.is_system() {
            return Err(crate::syscall::EPERM);
        }
        let runtime_ids = entry.resolved_runtime_ids.clone();
        let type_ = entry.type_;
        let dep = entry.dep_count;
        if type_ == TYPE_RUNTIME && dep != 0 {
            return Err(crate::syscall::EBUSY);
        }
        // app：在同一写锁临界区对所绑 runtime 做 dep_count-1。
        if type_ == TYPE_APP {
            for rid in runtime_ids {
                if let Some(rt) = reg.by_id_mut(rid) {
                    rt.dep_count = rt.dep_count.saturating_sub(1);
                }
            }
        }
        if !reg.remove(id) {
            return Err(crate::syscall::ENOENT);
        }
    } // 写锁释放；之后才做持久化 I/O。
    persist_current()
}

/// 注册条目数（健康检查/测试用）。
pub fn count() -> usize {
    BUNDLE_REGISTRY.read().count
}

/// exec 凭证解析：按可执行文件绝对路径定位所属 bundle（路径位于其安装目录下，
/// 或匹配其 command 的 entry_path）。返回 (bundle_id, instance, policy)。
pub fn resolve_by_exe(
    exe: &str,
) -> Option<(alloc::string::String, u32, alloc::sync::Arc<PermissionPolicy>)> {
    let reg = BUNDLE_REGISTRY.read();
    let entry = reg.iter().find(|e| {
        if exe.starts_with(e.path.as_str()) {
            // 须在目录边界内（前缀后紧跟 '/' 或恰为目录）。
            let rest = &exe[e.path.len()..];
            rest.is_empty() || rest.starts_with('/')
        } else {
            e.commands.iter().any(|c| c.entry_path == exe)
        }
    })?;
    Some((entry.bundle_id.clone(), entry.id, entry.policy.clone()))
}

/// 校验单条实例（读锁）：检查安装路径、manifest 与所绑 runtime 实例是否存在。
/// 返回 ABI 字节：total_len u32 | id u32 | valid u8 | reason_len u32 | reason bytes。
/// 注：规范化 manifest_hash 与逐文件 checksum 比对随 prepare 事务落地后在此扩展。
pub fn verify_bundle(id: u32) -> Vec<u8> {
    use crate::fs_driver::FsBackend;
    let reg = BUNDLE_REGISTRY.read();
    let reason = match reg.by_id(id) {
        None => "no such bundle",
        Some(entry) => {
            let backend = FsBackend::for_path(entry.path.as_str());
            if backend.stat(entry.path.as_str()).is_err() {
                "missing install path"
            } else {
                let manifest = alloc::format!("{}/manifest.json", entry.path);
                match backend.stat(manifest.as_str()) {
                    Ok(st) if !st.is_dir => {
                        // 检查每个绑定 runtime 实例仍存在。
                        let missing_rt = entry
                            .resolved_runtime_ids
                            .iter()
                            .any(|rid| reg.by_id(*rid).is_none());
                        if missing_rt {
                            "missing runtime"
                        } else {
                            "ok"
                        }
                    }
                    _ => "missing manifest",
                }
            }
        }
    };
    let valid = if reason == "ok" { 1u8 } else { 0u8 };
    let mut out = Vec::new();
    out.extend_from_slice(&0u32.to_le_bytes()); // total_len 占位
    out.extend_from_slice(&id.to_le_bytes());
    out.push(valid);
    out.extend_from_slice(&(reason.len() as u32).to_le_bytes());
    out.extend_from_slice(reason.as_bytes());
    let total = out.len() as u32;
    out[0..4].copy_from_slice(&total.to_le_bytes());
    out
}
