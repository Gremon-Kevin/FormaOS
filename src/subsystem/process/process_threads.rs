/// Spawn a new thread in an existing process.  Returns TID.
use super::*;

pub fn spawn_thread(pid: u32) -> Result<u32, &'static str> {
    let mut procs = table_locked();
    let proc = procs
        .iter_mut()
        .find(|p| p.pid == pid && p.is_alive())
        .ok_or("process not found")?;
    let slot = match proc
        .threads
        .iter()
        .position(|t| t.state == ThreadState::Free)
    {
        Some(slot) => slot,
        None => {
            proc.threads.try_reserve(1).map_err(|_| "out of memory")?;
            proc.threads.push(Thread::empty());
            proc.threads.len() - 1
        }
    };
    let tid = slot as u32;
    proc.threads[slot].tid = tid;
    proc.threads[slot].state = ThreadState::Runnable;
    // P4.5: 鏂扮嚎绋嬪叆闃熸渶闂叉牳锛堥粯璁や紭鍏堢骇 128锛夛紝璁?last_cpu 渚涘敜閱掍翰鍜屻€?
    let prio = proc.threads[slot].priority.saturating_add(proc.threads[slot].prio_boost);
    let cpu = crate::sched::rq_enqueue_balance(pid, tid, prio, proc.threads[slot].vruntime);
    proc.threads[slot].last_cpu = cpu as u8;
    Ok(tid)
}

/// Exit a specific thread.
pub fn exit_thread(pid: u32, tid: u32) -> Result<(), &'static str> {
    let mut procs = table_locked();
    let proc = procs
        .iter_mut()
        .find(|p| p.pid == pid && p.is_alive())
        .ok_or("process not found")?;
    let t = proc
        .threads
        .iter_mut()
        .find(|t| t.tid == tid && t.is_alive())
        .ok_or("thread not found")?;
    t.state = ThreadState::Exited;
    // P2: 閫€鍑虹嚎绋嬬寮€灏辩华闃熷垪锛堥槻寰℃€у箓绛夛級銆?
    crate::sched::rq_remove(pid, tid);
    Ok(())
}

/// Find a process by PID.
pub fn find(pid: u32) -> Option<Process> {
    with_table(|t| {
        t.iter()
            .find(|p| p.pid == pid && p.state != ProcState::Free)
            .cloned()
    })
}

/// Lightweight liveness check by PID (no clone; for hot paths such as
/// procfs path resolution).
pub fn alive(pid: u32) -> bool {
    table_locked()
        .iter()
        .any(|p| p.pid == pid && p.state != ProcState::Free)
}

/// Iterate alive processes via callback.
pub fn list<F: FnMut(&Process)>(mut f: F) {
    let procs = table_locked();
    for p in procs.iter() {
        if p.state != ProcState::Free {
            f(p);
        }
    }
}

/// Count of live processes (including kernel idle).
pub fn count() -> usize {
    table_locked()
        .iter()
        .filter(|p| p.state != ProcState::Free)
        .count()
}

/// Set process state to Running / Sleeping.
pub fn set_state(pid: u32, state: ProcState) -> Result<(), &'static str> {
    let mut procs = table_locked();
    let p = procs
        .iter_mut()
        .find(|p| p.pid == pid && p.state != ProcState::Free)
        .ok_or("process not found")?;
    p.state = state;
    Ok(())
}
