// kernel/src/fpm/syscalls.rs — 内核侧 Bundle 快照读者 + fpmd 转发垫片（C3）
//
// 内核不再解析 manifest、不验签、不写注册表、不做事务：
//   * exec 门/实例 refcount 只读内存快照；
//   * 变更型操作一律经 svc:fpm 的 RPC 交给 fpmd，成功后再 reload 快照。
//
// ABI 记录（小端，单条，前置 total_len 便于用户态逐条步进）：
//   total_len u32 | id u32 | type u8 | flags u32 | ver_maj/min/pat u16x3
//   | dep_count u32 | process_refcount u32 | source u8 | min_kernel_abi u16
//   | name[64] | bundle_id: u32 len + bytes | path: u32 len + bytes
//   | manifest_hash[32]
use crate::bundle::entry::*;
use crate::bundle::BUNDLE_REGISTRY;
use alloc::vec::Vec;

/// 待 fpmd 收尾的 PendingUninstall 实例（进程退出后 refcount 归零）。
static REAP_QUEUE: crate::sync::SpinLock<Vec<u32>> = crate::sync::SpinLock::new(Vec::new());

fn fpm_req(
    path: &[u8],
    arg0: u64,
    arg1: u64,
) -> Option<([u8; core::mem::size_of::<abi::ipc::SvcFpmReq>()], usize)> {
    if path.len() > abi::ipc::SVC_FPM_PATH_MAX {
        return None;
    }
    let mut req = abi::ipc::SvcFpmReq {
        path_len: path.len() as u32,
        _pad: 0,
        arg0,
        arg1,
        path: [0u8; abi::ipc::SVC_FPM_PATH_MAX],
    };
    req.path[..path.len()].copy_from_slice(path);
    let mut raw = [0u8; core::mem::size_of::<abi::ipc::SvcFpmReq>()];
    unsafe {
        core::ptr::copy_nonoverlapping(
            &req as *const abi::ipc::SvcFpmReq as *const u8,
            raw.as_mut_ptr(),
            raw.len(),
        );
    }
    Some((raw, raw.len()))
}

fn rpc(
    op: u32,
    path: &[u8],
    arg0: u64,
    arg1: u64,
    out: &mut [u8],
) -> Result<(u32, usize), i32> {
    if !crate::service_fs::channel_ready(abi::ipc::SVC_FPM) {
        return Err(crate::syscall::ENOSYS);
    }
    let Some((req, len)) = fpm_req(path, arg0, arg1) else {
        return Err(crate::syscall::ENAMETOOLONG);
    };
    // verify/install 会遍历整棵 bundle 树：uutils 是 Windows 硬链接的
    // 独立副本，100 个命令 ≈ 数百 MB，TCG 下需要分钟级预算。
    crate::service_fs::rpc_payload_timeout(abi::ipc::SVC_FPM, op, &req[..len], out, 12_000)
        .map_err(|_| crate::syscall::EIO)
}

/// QUERY：唯一实现是 fpmd（svc:fpm）；服务不在时 ENOSYS。
pub fn query_into(key: &[u8], id: u32, out: &mut [u8]) -> i32 {
    if !crate::service_fs::channel_ready(abi::ipc::SVC_FPM) {
        return crate::syscall::ENOSYS;
    }
    let mut written = 0usize;
    loop {
        if written >= out.len() {
            return crate::syscall::ENOMEM;
        }
        match crate::service_fs::rpc_native(
            abi::ipc::SVC_FPM,
            abi::ipc::SVC_OP_BUNDLE_QUERY,
            key,
            id as u64,
            written as u64,
            &mut out[written..],
        ) {
            Ok((total, n)) => {
                written += n;
                if written as u32 >= total || n == 0 {
                    return written as i32;
                }
            }
            Err(_) => return crate::syscall::EIO,
        }
    }
}

/// LIST：唯一实现是 fpmd（svc:fpm）；服务不在时 ENOSYS。
pub fn list_into(out: &mut [u8]) -> i32 {
    if !crate::service_fs::channel_ready(abi::ipc::SVC_FPM) {
        return crate::syscall::ENOSYS;
    }
    let mut written = 0usize;
    loop {
        if written >= out.len() {
            return crate::syscall::ENOMEM;
        }
        match crate::service_fs::rpc_native(
            abi::ipc::SVC_FPM,
            abi::ipc::SVC_OP_BUNDLE_LIST,
            &[],
            written as u64,
            0,
            &mut out[written..],
        ) {
            Ok((total, n)) => {
                written += n;
                if written as u32 >= total || n == 0 {
                    return written as i32;
                }
            }
            Err(_) => return crate::syscall::EIO,
        }
    }
}

pub fn prepare_via_service(path: &[u8]) -> Result<u64, i32> {
    let mut out = [0u8; 8];
    let (total, n) = rpc(abi::ipc::SVC_OP_BUNDLE_PREPARE, path, 0, 0, &mut out)?;
    if total != 8 || n != 8 {
        return Err(short_reply(abi::ipc::SVC_OP_BUNDLE_PREPARE, total, n, 8));
    }
    crate::bundle::reload()?;
    Ok(u64::from_le_bytes(out))
}

pub fn commit_via_service(token: u64, path: &[u8]) -> Result<u32, i32> {
    let mut out = [0u8; 4];
    let (total, n) = rpc(abi::ipc::SVC_OP_BUNDLE_COMMIT, path, token, 0, &mut out)?;
    if total != 4 || n != 4 {
        return Err(short_reply(abi::ipc::SVC_OP_BUNDLE_COMMIT, total, n, 4));
    }
    crate::bundle::reload()?;
    Ok(u32::from_le_bytes(out))
}

/// 服务应答长度与调用方期望不符：这是协议层错误（EIO 的一个来源）。
/// 打进统一事件通道，避免 CLI 只打印 "Input/output error" 时无法定位。
fn short_reply(op: u32, total: u32, n: usize, want: usize) -> i32 {
    crate::diag::emit(
        crate::diag::Domain::Vfs,
        0x54,
        ((op as u64) << 32) | total as u64,
        n as u64,
        want as u64,
    );
    crate::syscall::EIO
}

fn status_only(op: u32, path: &[u8], arg0: u64, arg1: u64) -> Result<(), i32> {
    let mut out = [0u8; 4];
    let (total, n) = rpc(op, path, arg0, arg1, &mut out)?;
    if total != 4 || n != 4 {
        return Err(short_reply(op, total, n, 4));
    }
    let status = i32::from_le_bytes(out);
    if status < 0 {
        return Err(status);
    }
    crate::bundle::reload()?;
    Ok(())
}

/// 卸载条目：SYSTEM 拒绝；runtime 须 dep_count==0。
/// app 仍有进程时由 fpmd 置 PendingUninstall 并返回 1；否则立即收尾并返回 0。
/// 返回 (状态, 变为孤儿的 runtime 实例 ID)。
pub fn uninstall(id: u32, process_refcount: u32) -> Result<(i32, Vec<u32>), i32> {
    let mut out = [0u8; 8 + 32 * 4];
    let (total, n) = rpc(
        abi::ipc::SVC_OP_BUNDLE_UNINSTALL,
        &[],
        id as u64,
        process_refcount as u64,
        &mut out,
    )?;
    if n < 8 || total as usize > out.len() {
        return Err(short_reply(abi::ipc::SVC_OP_BUNDLE_UNINSTALL, total, n, 8));
    }
    let status = i32::from_le_bytes(out[0..4].try_into().unwrap());
    if status < 0 {
        return Err(status);
    }
    let count = u32::from_le_bytes(out[4..8].try_into().unwrap()) as usize;
    let mut orphans = Vec::with_capacity(count);
    for index in 0..count {
        let at = 8 + index * 4;
        if at + 4 > n {
            break;
        }
        orphans.push(u32::from_le_bytes(out[at..at + 4].try_into().unwrap()));
    }
    crate::bundle::reload()?;
    Ok((status, orphans))
}

pub fn set_flags(id: u32, mask: u32, value: u32) -> Result<(), i32> {
    let packed = ((mask as u64) << 32) | value as u64;
    status_only(abi::ipc::SVC_OP_BUNDLE_SET_FLAGS, &[], id as u64, packed)
}

pub fn set_active(id: u32) -> Result<(), i32> {
    status_only(abi::ipc::SVC_OP_BUNDLE_SET_ACTIVE, &[], id as u64, 0)
}

pub fn set_runtime_binding(app_id: u32, ids: &[u32]) -> Result<(), i32> {
    if ids.len() > 32 {
        return Err(crate::syscall::EINVAL);
    }
    let mut raw = [0u8; 32 * 4];
    for (i, id) in ids.iter().enumerate() {
        raw[i * 4..i * 4 + 4].copy_from_slice(&id.to_le_bytes());
    }
    status_only(
        abi::ipc::SVC_OP_BUNDLE_SET_RUNTIME,
        &raw[..ids.len() * 4],
        app_id as u64,
        0,
    )
}

/// 校验单条实例：内核只读快照 + 只读文件树（C3 后写路径全在 fpmd）。
pub fn verify_bundle(id: u32) -> Vec<u8> {
    let entry = BUNDLE_REGISTRY.read().by_id(id).cloned();
    let reason = match entry {
        None => alloc::string::String::from("no such bundle"),
        Some(entry) => {
            let reg = BUNDLE_REGISTRY.read();
            match bundle_core::tx::verify_installed(&crate::bundle::fs::KernelFs, &reg, &entry) {
                Ok(()) => alloc::string::String::from("ok"),
                Err((reason, path)) => alloc::format!("{}: {}", reason, path),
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

pub fn install_system(path: &[u8], caller_pid: u32) -> Result<u32, i32> {
    let mut out = [0u8; 4];
    let (total, n) = rpc(
        abi::ipc::SVC_OP_BUNDLE_INSTALL_SYSTEM,
        path,
        caller_pid as u64,
        0,
        &mut out,
    )?;
    if total != 4 || n != 4 {
        return Err(short_reply(abi::ipc::SVC_OP_BUNDLE_INSTALL_SYSTEM, total, n, 4));
    }
    crate::bundle::reload()?;
    Ok(u32::from_le_bytes(out))
}

pub fn install_system_index(path: &[u8], caller_pid: u32) -> Result<u32, i32> {
    let mut out = [0u8; 4];
    let (total, n) = rpc(
        abi::ipc::SVC_OP_BUNDLE_INSTALL_INDEX,
        path,
        caller_pid as u64,
        0,
        &mut out,
    )?;
    if total != 4 || n != 4 {
        return Err(short_reply(abi::ipc::SVC_OP_BUNDLE_INSTALL_INDEX, total, n, 4));
    }
    crate::bundle::reload()?;
    Ok(u32::from_le_bytes(out))
}

/// 系统升级租约（持有者与过期时间由 fpmd 维护）。
pub fn lease(op: u32, target_pid: u32, update_id: &[u8]) -> Result<(), i32> {
    status_only(
        abi::ipc::SVC_OP_BUNDLE_LEASE,
        update_id,
        op as u64,
        target_pid as u64,
    )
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

/// 进程脱离实例时 -1；refcount 归零且待卸载时登记到收尾队列。
pub fn detach_instance(instance: u32) -> bool {
    if instance == 0 {
        return false;
    }
    let mut reg = BUNDLE_REGISTRY.write();
    let Some(entry) = reg.by_id_mut(instance) else {
        return false;
    };
    entry.process_refcount = entry.process_refcount.saturating_sub(1);
    let reap = entry.process_refcount == 0 && entry.is_pending_uninstall();
    drop(reg);
    if reap {
        // V8：单向事件通知 fpmd（无回复、不阻塞）。fpmd 在 prepare→commit
        // 事务期间只入队、事务关闭后再落地，因此不会改到进行中的注册表。
        // 通知发不出去（fpmd 未启动/端口满）时才进同步队列，由下一次
        // FPM syscall 的 reap_flush 兜底。
        if !crate::service_fs::notify_fpm_reap(instance) {
            REAP_QUEUE.lock().push(instance);
        }
    }
    reap
}

/// 在任一 FPM syscall 入口调用：把已归零的 PendingUninstall 交给 fpmd 收尾。
pub fn reap_flush() {
    let ids: Vec<u32> = {
        let mut q = REAP_QUEUE.lock();
        if q.is_empty() {
            return;
        }
        core::mem::take(&mut *q)
    };
    for id in ids {
        let _ = uninstall(id, 0);
    }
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

/// exec 凭证解析：按可执行文件绝对路径定位所属 bundle。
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
