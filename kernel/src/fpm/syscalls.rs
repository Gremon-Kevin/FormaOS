// kernel/src/fpm/syscalls.rs — Bundle syscall 的纯逻辑层
//
// 不直接触碰用户指针（copy_to_user 属 syscall 模块私有）：本模块在锁内构造
// ABI 记录字节、完成内存变更与持久化，由 syscall.rs 做指针校验和用户拷贝。
//
// ABI 记录（小端，单条，前置 total_len 便于用户态逐条步进）：
//   total_len u32 | id u32 | type u8 | flags u32 | ver_maj/min/pat u16x3
//   | dep_count u32 | process_refcount u32 | source u8 | min_kernel_abi u16
//   | name[64] | bundle_id: u32 len + bytes | path: u32 len + bytes
//   | manifest_hash[32]
use crate::fpm::entry::*;
use crate::fpm::{persist_current, BUNDLE_REGISTRY};
use alloc::vec::Vec;

/// 单条 Bundle 记录的固定头部大小（不含两个变长字符串）。
/// 4+4+1+4+6+4+4+1+2+64+32 = 126，加上两个 len 前缀与 total_len 自身。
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
    out.extend_from_slice(&e.process_refcount.to_le_bytes());
    out.push(e.source_type);
    out.extend_from_slice(&e.min_kernel_abi.to_le_bytes());
    out.extend_from_slice(&e.name);
    out.extend_from_slice(&(e.bundle_id.len() as u32).to_le_bytes());
    out.extend_from_slice(e.bundle_id.as_bytes());
    out.extend_from_slice(&(e.path.len() as u32).to_le_bytes());
    out.extend_from_slice(e.path.as_bytes());
    out.extend_from_slice(&e.integrity.manifest_hash);
    // 追加 receipt 绑定（migrate-runtimes / rollback / gc 需要）。
    out.extend_from_slice(&(e.resolved_runtime_ids.len() as u32).to_le_bytes());
    for id in &e.resolved_runtime_ids {
        out.extend_from_slice(&id.to_le_bytes());
    }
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

/// 卸载条目：SYSTEM 拒绝；runtime 须 dep_count==0。
/// app 仍有进程时置 PendingUninstall 并返回 1（待卸载）；否则立即收尾并返回 0。
/// 持久化在锁外由 persist_current 完成。
/// 返回 (状态, 变为孤儿的 runtime 实例 ID)；0=已移除，1=待卸载。
pub fn uninstall(id: u32) -> Result<(i32, Vec<u32>), i32> {
    let (status, orphans) = {
        let mut reg = BUNDLE_REGISTRY.write();
        let entry = reg.by_id(id).ok_or(crate::syscall::ENOENT)?;
        if entry.is_system() {
            return Err(crate::syscall::EPERM);
        }
        if entry.type_ == TYPE_RUNTIME && entry.dep_count != 0 {
            return Err(crate::syscall::EBUSY);
        }
        if entry.type_ == TYPE_APP && entry.process_refcount != 0 {
            if let Some(target) = reg.by_id_mut(id) {
                target.flags |= FLAG_PENDING_UNINSTALL;
            }
            (1, Vec::new())
        } else {
            match crate::fpm::reaper::finalize(&mut reg, id) {
                Some(orphans) => (0, orphans),
                None => return Err(crate::syscall::EBUSY),
            }
        }
    };
    // pending 标志也要落盘，重启后 boot 对账可收尾。
    persist_current()?;
    Ok((status, orphans))
}

/// 修改标志位（ENABLED/AUTOSTART）。调用方授权由 syscall 层校验。
pub fn set_flags(id: u32, mask: u32, value: u32) -> Result<(), i32> {
    {
        let mut reg = BUNDLE_REGISTRY.write();
        if !reg.set_flags(id, mask, value) {
            return Err(crate::syscall::ENOENT);
        }
    }
    persist_current()
}

/// 注册条目数（健康检查/测试用）。
pub fn count() -> usize {
    BUNDLE_REGISTRY.read().count
}

/// 实例是否已标记 PendingUninstall。
pub fn instance_pending(instance: u32) -> bool {
    BUNDLE_REGISTRY
        .read()
        .by_id(instance)
        .is_some_and(|entry| entry.is_pending_uninstall())
}

/// 当前进程所属实例是否已标记 PendingUninstall。
pub fn current_instance_pending() -> bool {
    let pid = crate::sched::current_pid();
    let instance = crate::process::with_table(|table| {
        table
            .iter()
            .find(|process| process.pid == pid)
            .map(|process| process.bundle_instance)
    })
    .unwrap_or(0);
    instance != 0 && instance_pending(instance)
}

/// 显式切换 app 的 active 实例（fpm update --rollback）。
pub fn set_active(id: u32) -> Result<(), i32> {
    {
        let mut reg = BUNDLE_REGISTRY.write();
        let entry = reg.by_id(id).ok_or(crate::syscall::ENOENT)?;
        if entry.type_ != TYPE_APP || entry.is_system() {
            return Err(crate::syscall::EPERM);
        }
        let bundle_id = entry.bundle_id.clone();
        reg.set_active(&bundle_id, id);
    }
    persist_current()
}

/// 重绑 app 的 runtime 实例，并在同一写锁内维护 dep_count / ORPHANED。
pub fn set_runtime_binding(app_id: u32, new_ids: &[u32]) -> Result<(), i32> {
    {
        let mut reg = BUNDLE_REGISTRY.write();
        let (old_ids, type_) = match reg.by_id(app_id) {
            Some(entry) => (entry.resolved_runtime_ids.clone(), entry.type_),
            None => return Err(crate::syscall::ENOENT),
        };
        if type_ != TYPE_APP {
            return Err(crate::syscall::EINVAL);
        }
        for id in new_ids {
            match reg.by_id(*id) {
                Some(entry) if entry.type_ == TYPE_RUNTIME => {}
                _ => return Err(crate::syscall::ENOENT),
            }
        }
        if new_ids.len() > 32 {
            return Err(crate::syscall::EINVAL);
        }
        for id in &old_ids {
            if let Some(runtime) = reg.by_id_mut(*id) {
                let was = runtime.dep_count;
                runtime.dep_count = runtime.dep_count.saturating_sub(1);
                if was > 0 && runtime.dep_count == 0 {
                    runtime.flags |= FLAG_ORPHANED;
                }
            }
        }
        for id in new_ids {
            if let Some(runtime) = reg.by_id_mut(*id) {
                runtime.dep_count = runtime.dep_count.saturating_add(1);
                runtime.flags &= !FLAG_ORPHANED;
            }
        }
        if let Some(entry) = reg.by_id_mut(app_id) {
            entry.resolved_runtime_ids.clear();
            entry.resolved_runtime_ids.extend_from_slice(new_ids);
        }
    }
    persist_current()
}

/// exec 前检查：目标路径所属条目是否被 PendingUninstall 或 ABI 门拒绝。
pub fn exec_blocked(exe: &str) -> bool {
    let reg = BUNDLE_REGISTRY.read();
    let blocked = reg.iter().any(|entry| {
        let matched = if exe.starts_with(entry.path.as_str()) {
            let rest = &exe[entry.path.len()..];
            rest.is_empty() || rest.starts_with('/')
        } else {
            entry.commands.iter().any(|c| c.entry_path == exe)
        };
        matched && (entry.is_pending_uninstall() || !BundleRegistry::abi_compatible(entry))
    });
    blocked
}

/// 进程绑定实例时 +1（fork/exec）。无 I/O，可在进程表锁内调用。
pub fn attach_instance(instance: u32) {
    if instance == 0 {
        return;
    }
    if let Some(entry) = BUNDLE_REGISTRY.write().by_id_mut(instance) {
        entry.process_refcount = entry.process_refcount.saturating_add(1);
    }
}

/// 进程脱离实例时 -1；返回"已归零且待卸载"（调用方在锁外调用 reaper::run）。
pub fn detach_instance(instance: u32) -> bool {
    if instance == 0 {
        return false;
    }
    let mut reg = BUNDLE_REGISTRY.write();
    let Some(entry) = reg.by_id_mut(instance) else {
        return false;
    };
    entry.process_refcount = entry.process_refcount.saturating_sub(1);
    entry.process_refcount == 0 && entry.is_pending_uninstall()
}

/// 向某实例的全部存活进程发送信号；返回命中进程数。
pub fn signal_instance(instance: u32, signal: u32) -> usize {
    let mut wake = alloc::vec::Vec::new();
    let count = {
        let mut procs = crate::process::table_locked();
        let mut count = 0usize;
        for proc in procs
            .iter_mut()
            .filter(|proc| proc.is_alive() && proc.bundle_instance == instance)
        {
            count += 1;
            proc.sig_pending |= 1u64 << signal;
            for thread in proc.threads.iter() {
                if thread.state == crate::process::ThreadState::Blocked {
                    wake.push((proc.pid, thread.tid));
                }
            }
        }
        count
    };
    for (pid, tid) in wake {
        crate::sched::wake_thread(pid, tid);
    }
    count
}

/// exec 凭证解析：按可执行文件绝对路径定位所属 bundle（路径位于其安装目录下，
/// 或匹配其 command 的 entry_path）。ABI 门与 PendingUninstall 在入口处生效。
/// 返回 (bundle_id, instance, policy)。
pub fn resolve_by_exe(
    exe: &str,
) -> Option<(alloc::string::String, u32, alloc::sync::Arc<PermissionPolicy>)> {
    let reg = BUNDLE_REGISTRY.read();
    let mut best: Option<(&BundleEntry, Option<&alloc::sync::Arc<PermissionPolicy>>)> = None;
    for entry in reg.iter() {
        if entry.is_pending_uninstall() || !BundleRegistry::abi_compatible(entry) {
            continue;
        }
        let mut command_policy = None;
        let matched = if exe.starts_with(entry.path.as_str()) {
            let rest = &exe[entry.path.len()..];
            rest.is_empty() || rest.starts_with('/')
        } else {
            match entry.commands.iter().find(|c| c.entry_path == exe) {
                Some(command) => {
                    command_policy = command.policy.as_ref();
                    true
                }
                None => false,
            }
        };
        if matched && best.is_none_or(|(candidate, _)| entry.id < candidate.id) {
            best = Some((entry, command_policy));
        }
    }
    best.map(|(entry, command_policy)| {
        (
            entry.bundle_id.clone(),
            entry.id,
            command_policy
                .cloned()
                .unwrap_or_else(|| entry.policy.clone()),
        )
    })
}

/// 校验单条实例：锁内只拷贝条目，锁外重读 manifest 并做全量哈希校验。
/// 返回 ABI 字节：total_len u32 | id u32 | valid u8 | reason_len u32 | reason bytes。
pub fn verify_bundle(id: u32) -> Vec<u8> {
    let entry = BUNDLE_REGISTRY.read().by_id(id).cloned();
    let reason = match entry {
        None => alloc::string::String::from("no such bundle"),
        Some(entry) => match crate::fpm::transaction::verify_installed(&entry) {
            Ok(()) => alloc::string::String::from("ok"),
            Err((reason, path)) => alloc::format!("{}: {}", reason, path),
        },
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
