//! POSIX 驻留保证：`mlock` / `munlock` / `mlockall` / `munlockall`。
//!
//! 机制：把覆盖区间的 VMA 打上 `VMA_PINNED` 位，`swap_out_pass` 见到即跳过
//! （见 `mm/swap.rs`）。不是新的内存类型，也不需要额外内核对象。
//! `RLIMIT_MEMLOCK` 是唯一配额点：超出返回 `ENOMEM`（POSIX 行为）。

use super::{current_proc_slot, EINVAL, ENOMEM, ESRCH};
use crate::process;
use crate::vmm;
use abi::resource as rl;

/// `mlockall` 标志（POSIX）。
const MCL_CURRENT: u32 = 1;
const MCL_FUTURE: u32 = 2;

fn page_range(addr: u64, len: u64) -> Result<(u64, u64), i32> {
    if len == 0 {
        return Err(EINVAL);
    }
    let Some(raw_end) = addr.checked_add(len) else {
        return Err(EINVAL);
    };
    let start = addr & !0xFFF;
    let end = (raw_end + 0xFFF) & !0xFFF;
    if start < vmm::USER_BASE || end > vmm::USER_MAX || end <= start {
        return Err(EINVAL);
    }
    Ok((start, end))
}

fn pinned_bytes(p: &process::Process) -> u64 {
    p.vmas
        .iter()
        .filter(|v| v.prot & vmm::VMA_PINNED != 0)
        .map(|v| v.end - v.base)
        .sum()
}

/// 覆盖区间里已经 pinned 的部分（避免重复计费）。
fn already_pinned(p: &process::Process, start: u64, end: u64) -> u64 {
    p.vmas
        .iter()
        .filter(|v| v.prot & vmm::VMA_PINNED != 0)
        .map(|v| {
            let s = v.base.max(start);
            let e = v.end.min(end);
            if e > s { e - s } else { 0 }
        })
        .sum()
}

/// 650 — mlock(addr, len)：锁定区间，禁止换出。
pub(super) fn sys_mlock(addr: u64, len: u64) -> i32 {
    let (start, end) = match page_range(addr, len) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let mut procs = process::table_locked();
    let p = &mut procs[slot];
    let limit = p.rlimits[rl::RLIMIT_MEMLOCK as usize].cur;
    let want = (end - start) - already_pinned(p, start, end);
    if limit != rl::RLIM_INFINITY && pinned_bytes(p) + want > limit {
        return ENOMEM;
    }
    let mut hit = false;
    for v in p.vmas.iter_mut() {
        if v.base < end && start < v.end {
            v.prot |= vmm::VMA_PINNED;
            hit = true;
        }
    }
    // 区间内没有任何映射（或只有 guard）：POSIX 允许，但这里明确报 ENOMEM，
    // 避免调用方以为"锁住了"其实是空操作。
    if hit { 0 } else { ENOMEM }
}

/// 651 — munlock(addr, len)：解除区间锁定。
pub(super) fn sys_munlock(addr: u64, len: u64) -> i32 {
    let (start, end) = match page_range(addr, len) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let mut procs = process::table_locked();
    for v in procs[slot].vmas.iter_mut() {
        if v.base < end && start < v.end {
            v.prot &= !vmm::VMA_PINNED;
        }
    }
    0
}

/// 652 — mlockall(flags)。
pub(super) fn sys_mlockall(flags: u32) -> i32 {
    if flags == 0 || flags & !(MCL_CURRENT | MCL_FUTURE) != 0 {
        return EINVAL;
    }
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    if flags & MCL_CURRENT != 0 {
        let mut procs = process::table_locked();
        let p = &mut procs[slot];
        let limit = p.rlimits[rl::RLIMIT_MEMLOCK as usize].cur;
        let total: u64 = p.vmas.iter().map(|v| v.end - v.base).sum();
        if limit != rl::RLIM_INFINITY && total > limit {
            return ENOMEM;
        }
        for v in p.vmas.iter_mut() {
            v.prot |= vmm::VMA_PINNED;
        }
    }
    if flags & MCL_FUTURE != 0 {
        process::table_locked()[slot].mlock_future = true;
    }
    0
}

/// 653 — munlockall()。
pub(super) fn sys_munlockall() -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let mut procs = process::table_locked();
    let p = &mut procs[slot];
    p.mlock_future = false;
    for v in p.vmas.iter_mut() {
        v.prot &= !vmm::VMA_PINNED;
    }
    0
}
