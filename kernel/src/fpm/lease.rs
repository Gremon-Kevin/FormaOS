// kernel/src/fpm/lease.rs — 系统升级租约（install_system 授权）
//
// 仅 PID 1 可授予/撤销。租约绑定 (pid, spawn_serial)，避免 PID 复用窗口；
// 默认 10 分钟过期，目标进程退出时由 reaper 清理。
use crate::sync::SpinLock;
use alloc::string::String;
use alloc::vec::Vec;

const LEASE_NS: u64 = 10 * 60 * 1_000_000_000;

struct Lease {
    pid: u32,
    spawn_serial: u64,
    update_id: String,
    expires_ns: u64,
}

struct PendingGrant {
    parent_pid: u32,
    update_id: String,
    expires_ns: u64,
}

static LEASES: SpinLock<Vec<Lease>> = SpinLock::new(Vec::new());
static PENDING_GRANTS: SpinLock<Vec<PendingGrant>> = SpinLock::new(Vec::new());

fn current_serial(pid: u32) -> Option<u64> {
    crate::process::with_table(|table| {
        table
            .iter()
            .find(|process| process.pid == pid && process.is_alive())
            .map(|process| process.spawn_serial)
    })
}

/// 授予租约。调用方必须是 PID 1（由 syscall 层校验）。
/// `target_pid == 0` 表示"授予 PID 1 的下一个 fork 子进程"（init 在 fork
/// 前调用，避免先 fork 再授权之间的竞态）。
pub fn grant(target_pid: u32, update_id: &str) -> Result<(), i32> {
    let expires_ns = crate::time::now_ns().saturating_add(LEASE_NS);
    if target_pid == 0 {
        let mut pending = PENDING_GRANTS.lock();
        pending.retain(|grant| grant.expires_ns > crate::time::now_ns());
        pending.push(PendingGrant {
            parent_pid: 1,
            update_id: String::from(update_id),
            expires_ns,
        });
        return Ok(());
    }
    let spawn_serial = current_serial(target_pid).ok_or(crate::syscall::ESRCH)?;
    let mut leases = LEASES.lock();
    leases.retain(|lease| lease.pid != target_pid);
    leases.push(Lease {
        pid: target_pid,
        spawn_serial,
        update_id: String::from(update_id),
        expires_ns,
    });
    Ok(())
}

/// fork 完成后绑定 pending grant（由 process_table::spawn 调用，持锁外）。
pub fn on_spawn(child_pid: u32, parent_pid: u32, spawn_serial: u64) {
    let mut pending = PENDING_GRANTS.lock();
    let now = crate::time::now_ns();
    pending.retain(|grant| grant.expires_ns > now);
    if let Some(at) = pending
        .iter()
        .position(|grant| grant.parent_pid == parent_pid)
    {
        let grant = pending.remove(at);
        LEASES.lock().push(Lease {
            pid: child_pid,
            spawn_serial,
            update_id: grant.update_id,
            expires_ns: grant.expires_ns,
        });
    }
}

/// 撤销目标进程的租约（PID 1 或目标进程退出时调用）。
pub fn revoke(target_pid: u32) {
    if target_pid == 0 {
        PENDING_GRANTS.lock().clear();
    }
    LEASES.lock().retain(|lease| lease.pid != target_pid);
}

/// 当前进程是否持有未过期升级租约。
pub fn caller_holds_lease() -> bool {
    let pid = crate::sched::current_pid();
    let Some(serial) = current_serial(pid) else {
        return false;
    };
    let now = crate::time::now_ns();
    let mut leases = LEASES.lock();
    leases.retain(|lease| lease.expires_ns > now);
    leases
        .iter()
        .any(|lease| lease.pid == pid && lease.spawn_serial == serial)
}

/// 目标进程退出时清理（reaper 调用）。
pub fn forget(pid: u32) {
    revoke(pid);
}

/// 诊断/测试用：当前租约数量。
pub fn count() -> usize {
    let now = crate::time::now_ns();
    let mut leases = LEASES.lock();
    leases.retain(|lease| lease.expires_ns > now);
    leases.len()
}
