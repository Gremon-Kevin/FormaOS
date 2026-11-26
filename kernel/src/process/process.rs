//! Process subsystem facade. Details are split by state, table lifecycle, and threads.

#[path = "process_table.rs"]
mod table;
#[path = "process_threads.rs"]
mod threads;
#[path = "process_types.rs"]
mod types;

pub use table::{
    discard, drain_kstack_graveyard, exit, for_each_process, init, procs_held_here,
    reclaim_retired_kstacks, reap, retire_kstack, slot_of, snapshot_for_audit, spawn, table_locked,
    try_for_each_process, try_with_process, try_with_slot, try_with_table, try_with_thread,
    with_process, with_slot, with_table, with_thread, AuditProc, MAX_PROC_SLOTS, TRACED_PROCS,
};
pub use threads::{alive, list};
pub use types::*;

/// 当前进程的某个资源软上限。内核线程/未登记进程视为无限。
pub fn current_rlimit(resource: u32) -> u64 {
    let pid = crate::sched::current_pid();
    with_process(pid, |p| p.rlimits[resource as usize].cur)
        .unwrap_or(abi::resource::RLIM_INFINITY)
}

/// 给当前进程投递一个标准信号（置 pending 位，trap 出口统一分发）。
/// SIGXFSZ 等由资源限制产生的信号走这里，不直接调调度器。
pub fn raise_current_signal(sig: u32) {
    if sig == 0 || sig as usize >= NSIG {
        return;
    }
    let pid = crate::sched::current_pid();
    let _ = with_process(pid, |p| p.sig_pending |= 1u64 << sig);
}
