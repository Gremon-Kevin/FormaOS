//! POSIX resource limits: getrlimit(2) / prlimit64(2).
//!
//! Limits are per-process, inherited across fork and preserved across exec.
//! Enforced: RLIMIT_NOFILE (fd allocation), RLIMIT_NPROC (fork),
//! RLIMIT_DATA (anonymous private mmap), RLIMIT_STACK (exec stack size),
//! RLIMIT_CPU (scheduler tick: soft SIGXCPU / hard SIGKILL), RLIMIT_AS
//! (mmap) and RLIMIT_MEMLOCK (mlock).

use super::{check_user_ptr, copy_from_user, copy_to_user, current_proc_slot, EFAULT, EINVAL, EPERM, ESRCH};
use crate::process::{self, Rlimit};
use abi::resource as rl;

fn read_limit(ptr: u64) -> Result<Rlimit, i32> {
    if check_user_ptr(ptr, rl::RLIMIT_WIRE_SIZE as u64).is_err() {
        return Err(EFAULT);
    }
    let mut raw = [0u8; rl::RLIMIT_WIRE_SIZE];
    if copy_from_user(ptr, &mut raw).is_err() {
        return Err(EFAULT);
    }
    Ok(Rlimit {
        cur: u64::from_le_bytes(raw[0..8].try_into().unwrap()),
        max: u64::from_le_bytes(raw[8..16].try_into().unwrap()),
    })
}

fn write_limit(ptr: u64, limit: Rlimit) -> i32 {
    if check_user_ptr(ptr, rl::RLIMIT_WIRE_SIZE as u64).is_err() {
        return EFAULT;
    }
    let mut raw = [0u8; rl::RLIMIT_WIRE_SIZE];
    raw[0..8].copy_from_slice(&limit.cur.to_le_bytes());
    raw[8..16].copy_from_slice(&limit.max.to_le_bytes());
    if copy_to_user(ptr, &raw).is_err() {
        EFAULT
    } else {
        0
    }
}

/// 144 — getrlimit(resource, rlim).
pub(super) fn sys_getrlimit(resource: u32, out_ptr: u64) -> i32 {
    if resource as usize >= rl::RLIMIT_NLIMITS {
        return EINVAL;
    }
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let limit = process::with_slot(slot, |p| p.rlimits[resource as usize])
        .unwrap_or(Rlimit { cur: 0, max: 0 });
    write_limit(out_ptr, limit)
}

/// 668 — prlimit64(pid, resource, new, old).
/// v1 only permits pid 0 (current process); cross-process limit changes are
/// deliberately deferred until the ptrace/permission story is complete.
pub(super) fn sys_prlimit64(pid: i32, resource: u32, new_ptr: u64, old_ptr: u64) -> i32 {
    if resource as usize >= rl::RLIMIT_NLIMITS {
        return EINVAL;
    }
    let current = crate::sched::current_pid() as i32;
    if pid != 0 && pid != current {
        return EPERM;
    }
    let Some(slot) = current_proc_slot() else { return ESRCH; };

    let old = process::with_slot(slot, |p| p.rlimits[resource as usize])
        .unwrap_or(Rlimit { cur: 0, max: 0 });
    if old_ptr != 0 {
        let e = write_limit(old_ptr, old);
        if e != 0 {
            return e;
        }
    }
    if new_ptr == 0 {
        return 0;
    }
    let new = match read_limit(new_ptr) {
        Ok(v) => v,
        Err(e) => return e,
    };
    // POSIX: rlim_cur must not exceed rlim_max.  Unprivileged callers cannot
    // raise the hard limit; they may lower either value and raise cur up to max.
    if new.max != rl::RLIM_INFINITY && new.cur > new.max {
        return EINVAL;
    }
    if !crate::security::current().is_root() {
        if old.max != rl::RLIM_INFINITY && (new.max == rl::RLIM_INFINITY || new.max > old.max) {
            return EPERM;
        }
        if old.max != rl::RLIM_INFINITY && new.cur > old.max {
            return EPERM;
        }
    }
    let _ = process::with_slot(slot, |p| p.rlimits[resource as usize] = new);
    0
}

/// Enforced by alloc_fd/alloc_cap and dup paths.
pub fn nofile_limit(slot: usize) -> usize {
    let limit = process::with_slot(slot, |p| p.rlimits[rl::RLIMIT_NOFILE as usize].cur)
        .unwrap_or(rl::RLIM_INFINITY);
    if limit == rl::RLIM_INFINITY {
        crate::syscall::FD_LIMIT
    } else {
        (limit as usize).min(crate::syscall::FD_LIMIT)
    }
}

pub fn nproc_limit(slot: usize) -> u64 {
    process::with_slot(slot, |p| p.rlimits[rl::RLIMIT_NPROC as usize].cur)
        .unwrap_or(rl::RLIM_INFINITY)
}
