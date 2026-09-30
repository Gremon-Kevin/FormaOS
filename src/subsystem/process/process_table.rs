// -----------------------------------------------------------------------
use super::*;
use crate::println;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

// Global process table (purely in RAM)
// -----------------------------------------------------------------------
use crate::sync::{SpinLock, SpinLockGuard};

static PROCS: SpinLock<Vec<Process>> = SpinLock::new(Vec::new());
static NEXT_PID: AtomicU32 = AtomicU32::new(1);

/// Locked process-table access for scheduler and syscall code.
pub fn table_locked() -> SpinLockGuard<'static, Vec<Process>> {
    PROCS.lock()
}


/// Execute a short process-table operation while holding the SMP lock.
pub fn with_table<R>(f: impl FnOnce(&mut Vec<Process>) -> R) -> R {
    let mut guard = PROCS.lock();
    f(&mut *guard)
}

fn alloc_pid() -> u32 {
    NEXT_PID.fetch_add(1, Ordering::Relaxed)
}

// -----------------------------------------------------------------------
// Public API
// -----------------------------------------------------------------------

/// Initialise: create the idle/kernel process (PID 0).
pub fn init() {
    with_table(|t| {
        t.clear();
        t.push(Process::empty());
        t[0].threads.push(Thread::empty());
        t[0].pid = 0;
        t[0].ppid = 0;
        t[0].state = ProcState::Running;
        t[0].name_len = 4;
        t[0].name[..4].copy_from_slice(b"idle");
        t[0].threads[0].tid = 0;
        t[0].threads[0].kind = ThreadKind::Kernel;
        t[0].threads[0].state = ThreadState::Running;
        t[0].env_seed_defaults();
    });
    // Set up stdin/stdout/stderr for kernel process slot 0
    crate::syscall::init_stdio(0).expect("initialize kernel stdio");
    println!("[PROC] Process table initialised (dynamic slots)");
}

/// Spawn a new process entry.  Returns PID.
/// (In bare-metal: no actual code loading yet — records the descriptor.)
pub fn spawn(name: &str, ppid: u32) -> Result<u32, &'static str> {
    let nb = name.as_bytes();
    if nb.len() > PROC_NAME_LEN {
        return Err("name too long");
    }
    let (pid, slot) = with_table(|t| {
        let slot = match t.iter().position(|p| p.state == ProcState::Free) {
            Some(slot) => slot,
            None => {
                t.try_reserve(1).map_err(|_| "out of memory")?;
                t.push(Process::empty());
                t.len() - 1
            }
        };
        let pid = alloc_pid();
        // 作业控制继承：子进程进入父进程的进程组与会话；父进程尚未
        // 成 ??成会话时，各自以自 ??pid 成 ??成会话（POSIX 语义） ?        // （先只读收集父进程属性，避免对表的同时可 ?不可变借用。 ??
        let (pg, sd, tt) = t
            .iter()
            .find(|q| q.pid == ppid && q.is_alive())
            .map(|q| (q.pgid, q.sid, q.tty))
            .unwrap_or((0, 0, 0));
        let p = &mut t[slot];
        p.pid = pid;
        p.ppid = ppid;
        p.pgid = if pg != 0 { pg } else { pid };
        p.sid = if sd != 0 { sd } else { pid };
        p.tty = tt;
        p.state = ProcState::Sleeping;
        p.creds = if ppid == 0 {
            crate::security::Credentials::root()
        } else {
            crate::security::Credentials::user()
        };
        let l = nb.len();
        p.name[..l].copy_from_slice(nb);
        p.name_len = l as u8;
        p.threads.push(Thread::empty());
        p.threads[0].tid = 0;
        p.threads[0].kind = ThreadKind::User;
        p.threads[0].state = ThreadState::Runnable;
        p.env_seed_defaults();
        Ok((pid, slot))
    })?;
    // Inherit stdio from parent (syscall layer will clone if needed)
    if crate::syscall::init_stdio(slot).is_err() {
        let mut table = table_locked();
        table[slot] = Process::empty();
        return Err("out of memory");
    }

    // pick_next 自愈更新；此刻表锁已释放，不回写） ?
    Ok(pid)
}

/// Mark a process as zombie (exited).
pub fn exit(pid: u32, code: i32) -> Result<(), &'static str> {
    // Claim the live slot under the table lock before touching fd/resources.
    // A second concurrent exit must observe Zombie and cannot reuse the slot.
    let (slot, ppid) = with_table(|t| {
        let slot = t
            .iter()
            .position(|p| p.pid == pid && p.is_alive())
            .ok_or("process not found")?;
        let p = &mut t[slot];
        let ppid = p.ppid;
        p.state = ProcState::Exiting;
        p.exit_code = code;
        for thread in p.threads.iter_mut() {
            if thread.state != ThreadState::Free {
                thread.state = ThreadState::Exited;
            }
        }
        Ok::<_, &'static str>((slot, ppid))
    })?;
    crate::syscall::free_fds(slot);
    // Collect parent thread IDs before releasing the lock so we can wake
    // them after. The parent may be blocked in waitpid(); setting sig_pending
    // alone is not sufficient — the blocked thread must be made Runnable so
    // the scheduler can resume it and re-check for zombie children.
    let wake_list = with_table(|t| {
        t[slot].state = ProcState::Zombie;
        let mut list = alloc::vec::Vec::new();
        if let Some(parent) = t
            .iter_mut()
            .find(|parent| parent.pid == ppid && parent.is_alive())
        {
            parent.sig_pending |= 1u64 << SIGCHLD;
            for thread in parent.threads.iter() {
                if thread.state == ThreadState::Blocked {
                    list.push((parent.pid, thread.tid));
                }
            }
        }
        list
    });
    for (wpid, wtid) in wake_list {
        crate::sched::wake_thread(wpid, wtid);
    }
    crate::flight::trace(8, slot as u64);
    Ok(())
}

/// Reap a zombie process (free its slot).
///
/// This is where a process's kernel-owned resources are finally released:
///   * the user address space (page directory, page tables, and user frames
///     — `free_user_pd` `dec_refcount`s each frame so COW-shared frames are
///     only freed when the last owner goes away), and
///   * every live thread's kernel stack (`KSTACK_FRAMES` contiguous frames,
///     allocated by fork/exec via `pmm::alloc_frames`).
/// `exit()` only marks the process a zombie; it must NOT free these, because
/// the parent may still `wait()` on the zombie and the scheduler may still
/// touch the slot until it is reaped.
pub fn reap(pid: u32) -> Result<i32, &'static str> {
    let mut procs = table_locked();
    let p = procs
        .iter_mut()
        .find(|p| p.pid == pid && p.state == ProcState::Zombie)
        .ok_or("no zombie with that pid")?;
    let code = p.exit_code;

    // Release the user address space (skips PID 0 / kernel which has none).
    if p.page_dir.is_valid() {
        crate::vmm::free_user_pd(&p.page_dir);
    }
    crate::ipc_shm::shm_release_process_mappings(pid);

    // Release each thread's kernel stack.  fork/exec set kernel_stack_top to
    // base + KSTACK_FRAMES*4096, so the base is top - KSTACK_FRAMES*4096.
    for t in p.threads.iter() {
        if t.kernel_stack_phys != 0 {
            crate::pmm::free_frames(t.kernel_stack_phys, KSTACK_FRAMES);
        }
    }

    *p = Process::empty();
    // 兜底清理：SIGKILL 等信号终止不经过 exit 系统调用路径，注册 ??
    crate::driver::driver_cleanup_pid(pid);
    // 用户态驱动槽位在此回收（防槽位泄 ?+ 广 ??Removed） ??
    Ok(code)
}

/// Release a partially initialized process after fork/exec setup fails.
pub fn discard(pid: u32) -> Result<(), &'static str> {
    let mut procs = table_locked();
    let p = procs
        .iter_mut()
        .find(|p| p.pid == pid && p.state != ProcState::Free)
        .ok_or("process not found")?;
    if p.page_dir.is_valid() {
        crate::vmm::free_user_pd(&p.page_dir);
    }
    crate::ipc_shm::shm_release_process_mappings(pid);
    for t in p.threads.iter() {
        if t.kernel_stack_phys != 0 {
            crate::pmm::free_frames(t.kernel_stack_phys, KSTACK_FRAMES);
        }
    }
    *p = Process::empty();
    Ok(())
}
