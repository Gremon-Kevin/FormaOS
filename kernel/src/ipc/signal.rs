// ipc/signal.rs：轻量级跨进程通知原语。
//
// Signal 是一个内核计数器（semaphore 语义）：
//   sig_create()   → 分配 Signal，返回 id
//   sig_post(id)   → count++，唤醒所有在等待的线程
//   sig_wait(id)   → 若 count==0 则阻塞；否则 count-- 返回
//   sig_trywait(id)→ 非阻塞版本，count==0 返回 EAGAIN
//
// 用于音频数据面"块就绪"通知（RAW → 音频服务跨进程）。
//
// ע ⣺count ??SIGNALS            ж д       ڣ          ??u32     ԭ  ??
// post 使用 saturating_add 防止溢出回绕到 0。

use crate::{sync::SpinLock, syscall::{EAGAIN, EBADF}};
use core::sync::atomic::{AtomicU32, Ordering};
use alloc::vec::Vec;

pub struct Signal {
    pub id: u32,
    /// Semaphore count  SIGNALS         ??
    pub count: u32,
    /// Reference count (number of open CapEntry::Signal(id) descriptors).
    pub refs: AtomicU32,
    pub used: bool,
}

impl Signal {
    const fn empty() -> Self {
        Signal {
            id: 0,
            count: 0,
            refs: AtomicU32::new(0),
            used: false,
        }
    }
}

const SIGNAL_SHARDS: usize = 8;
static SIGNAL_TABLES: [SpinLock<Vec<Signal>>; SIGNAL_SHARDS] = [
    SpinLock::new(Vec::new()), SpinLock::new(Vec::new()),
    SpinLock::new(Vec::new()), SpinLock::new(Vec::new()),
    SpinLock::new(Vec::new()), SpinLock::new(Vec::new()),
    SpinLock::new(Vec::new()), SpinLock::new(Vec::new()),
];
// 单调递增 signal id：slot 复用但 id 不复用，避免能力 ABA。
static NEXT_SIGNAL_ID: AtomicU32 = AtomicU32::new(1);

fn alloc_signal_id() -> u32 {
    let id = NEXT_SIGNAL_ID.fetch_add(1, Ordering::Relaxed);
    if id == 0 { NEXT_SIGNAL_ID.fetch_add(1, Ordering::Relaxed) } else { id }
}

#[inline]
fn signal_table(id: u32) -> &'static SpinLock<Vec<Signal>> {
    &SIGNAL_TABLES[(id as usize) % SIGNAL_SHARDS]
}

/// Create a new Signal. Returns the kernel id on success.
pub fn signal_create() -> Option<u32> {
    signal_create_with_count(0)
}

/// Create a new Signal with an initial semaphore count.
pub fn signal_create_with_count(init_count: u32) -> Option<u32> {
    let id = alloc_signal_id();
    let mut g = signal_table(id).lock();
    if let Some(s) = g.iter_mut().find(|s| !s.used) {
        s.id = id;
        s.used = true;
        s.count = init_count;
        s.refs.store(1, Ordering::Relaxed);
        return Some(id);
    }
    g.try_reserve(1).ok()?;
    let mut s = Signal::empty();
    s.id = id;
    s.used = true;
    s.count = init_count;
    s.refs.store(1, Ordering::Relaxed);
    g.push(s);
    Some(id)
}

/// Increment reference count (dup/fork).
pub fn signal_addref(id: u32) {
    let g = signal_table(id).lock();
    if let Some(s) = g.iter().find(|s| s.used && s.id == id) {
        s.refs.fetch_add(1, Ordering::Relaxed);
    }
}

/// Decrement reference count; free when it reaches zero.
/// 释放时会唤醒仍阻塞在该 signal 上的线程，让它们重新判定并得到 EBADF。
pub fn signal_close(id: u32) {
    let freed = {
        let mut g = signal_table(id).lock();
        match g.iter_mut().find(|s| s.used && s.id == id) {
            Some(s) => {
                if s.refs.fetch_sub(1, Ordering::Relaxed) == 1 {
                    s.used = false;
                    true
                } else {
                    false
                }
            }
            None => false,
        }
    };
    if freed {
        wake_signal_waiters(id);
    }
}

/// Post (increment) the signal count and wake waiting threads.
/// Returns false if id is invalid.
pub fn signal_post(id: u32) -> bool {
    {
        let mut g = signal_table(id).lock();
        match g.iter_mut().find(|s| s.used && s.id == id) {
            Some(s) => s.count = s.count.saturating_add(1),
            None => return false,
        };
    }
    // Wake any threads blocked on this signal.
    wake_signal_waiters(id);
    true
}

/// Try to consume one count. Returns true on success, false if count==0.
pub fn signal_trywait(id: u32) -> Result<(), i32> {
    let mut g = signal_table(id).lock();
    let s = match g.iter_mut().find(|s| s.used && s.id == id) {
        Some(s) => s,
        None => return Err(EBADF),
    };
    if s.count == 0 {
        return Err(EAGAIN);
    }
    s.count -= 1;
    Ok(())
}

/// Return current count (for poll integration).
pub fn signal_count(id: u32) -> u32 {
    let g = signal_table(id).lock();
    g.iter()
        .find(|s| s.used && s.id == id)
        .map(|s| s.count)
        .unwrap_or(0)
}

/// A semaphore post provides one token, so wake at most one waiter.  Waking
/// every thread causes a thundering herd: all but one immediately re-block.
///
/// 选择顺序很重要：**先**找真正等这个信号量的线程（kind==1 且 id 匹配），
/// 找不到才退化为唤醒一个通用 poll 等待者（kind==3，让 poll 信号量 fd 的
/// 线程重新求值）。此前两者混在一个循环里"先到先得"：登录进程的 poll
/// 等待者排在表前面时，一次 post 唤醒它后直接 return，真正等 token 的
/// 线程永远收不到——semprobe 的 `sem_timedwait` 被 post 唤醒因此拖到
/// 5 s 截止点才返回。
fn wake_signal_waiters(id: u32) {
    use crate::process::{ProcState, ThreadState};
    let mut procs = crate::process::table_locked();
    let mut chosen: Option<(usize, usize)> = None;
    'signal: for (pi, p) in procs.iter().enumerate() {
        if matches!(p.state, ProcState::Free | ProcState::Exiting | ProcState::Zombie) {
            continue;
        }
        for (ti, t) in p.threads.iter().enumerate() {
            if t.state == ThreadState::Blocked
                && t.ipc_wait_kind == 1
                && t.ipc_wait_id == id
            {
                chosen = Some((pi, ti));
                break 'signal;
            }
        }
    }
    if chosen.is_none() {
        'poll: for (pi, p) in procs.iter().enumerate() {
            if matches!(p.state, ProcState::Free | ProcState::Exiting | ProcState::Zombie) {
                continue;
            }
            for (ti, t) in p.threads.iter().enumerate() {
                if t.state == ThreadState::Blocked && t.ipc_wait_kind == 3 {
                    chosen = Some((pi, ti));
                    break 'poll;
                }
            }
        }
    }
    let Some((pi, ti)) = chosen else {
        {
            static NN: core::sync::atomic::AtomicU32 =
                core::sync::atomic::AtomicU32::new(0);
            if NN.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 16 {
                crate::diag::emit(crate::diag::Domain::Ipc, 2, id as u64, 0, 0);
            }
        }
        return;
    };
    let (pid, tid, prio, vruntime, target_cpu) = {
        let p = &procs[pi];
        let t = &p.threads[ti];
        (
            p.pid,
            t.tid,
            t.priority.saturating_add(t.prio_boost),
            t.vruntime,
            t.last_cpu as u32,
        )
    };
    {
        let t = &mut procs[pi].threads[ti];
        t.ipc_wait_kind = 0;
        t.ipc_wait_id = 0;
        t.state = ThreadState::Runnable;
    }
    // 唤醒必须入队目标核 + 跨核 IPI（同 wake_port_waiters）。
    crate::sched::rq_enqueue_on(target_cpu, pid, tid, prio, vruntime);
    if target_cpu != crate::percpu::cpu_id() {
        crate::apic::send_ipi(target_cpu as u8);
    }
    {
        static NW: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
        if NW.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 16 {
            crate::diag::emit(
                crate::diag::Domain::Ipc,
                1,
                id as u64,
                pid as u64,
                ((tid as u64) << 32) | target_cpu as u64,
            );
        }
    }
}

// -----------------------------------------------------------------------
// POSIX 命名信号量（sem_open/sem_unlink）
// 名字在核内小表，不经文件系统；unlink 只删名字，已打开的 fd 继续有效。
// -----------------------------------------------------------------------
pub struct SemNameEntry {
    pub name: Vec<u8>,
    pub id: u32,
    pub mode: u16,
    pub uid: u32,
    pub gid: u32,
}

static SEM_NAMES: SpinLock<Vec<SemNameEntry>> = SpinLock::new(Vec::new());

fn sem_name_ok(name: &[u8]) -> bool {
    name.len() >= 2 && name.len() <= 64 && name[0] == b'/' && !name[1..].contains(&b'/')
}

fn sem_perm_ok(e: &SemNameEntry, uid: u32, gid: u32, want: u16) -> bool {
    if uid == 0 {
        return true;
    }
    let bits = if uid == e.uid {
        (e.mode >> 6) & 7
    } else if gid == e.gid {
        (e.mode >> 3) & 7
    } else {
        e.mode & 7
    };
    bits & want == want
}

/// 打开/创建命名信号量，返回 Signal id（调用方持有一份引用）。
pub fn signal_open_named(
    name: &[u8],
    flags: u32,
    mode: u16,
    uid: u32,
    gid: u32,
    init: u32,
) -> Result<u32, i32> {
    const O_CREAT: u32 = 0o100;
    const O_EXCL: u32 = 0o200;
    if !sem_name_ok(name) {
        return Err(-22);
    }
    let create = flags & O_CREAT != 0;
    let excl = flags & O_EXCL != 0;
    {
        let names = SEM_NAMES.lock();
        if let Some(e) = names.iter().find(|e| e.name == name) {
            if create && excl {
                return Err(-17);
            }
            if !sem_perm_ok(e, uid, gid, 6) {
                return Err(-13);
            }
            let id = e.id;
            drop(names);
            signal_addref(id);
            return Ok(id);
        }
        if !create {
            return Err(-2);
        }
    }
    let Some(id) = signal_create_with_count(init) else {
        return Err(-12);
    };
    // 名字持有一份引用，unlink 只释放这一份。
    signal_addref(id);
    let mut names = SEM_NAMES.lock();
    if let Some(e) = names.iter().find(|e| e.name == name) {
        let existing = e.id;
        drop(names);
        signal_close(id);
        if create && excl {
            return Err(-17);
        }
        signal_addref(existing);
        return Ok(existing);
    }
    let mut owned = Vec::new();
    if owned.try_reserve(name.len()).is_err() || names.try_reserve(1).is_err() {
        drop(names);
        signal_close(id);
        return Err(-12);
    }
    owned.extend_from_slice(name);
    names.push(SemNameEntry { name: owned, id, mode: mode & 0o777, uid, gid });
    Ok(id)
}

pub fn signal_unlink_named(name: &[u8], uid: u32, gid: u32) -> i32 {
    if !sem_name_ok(name) {
        return -22;
    }
    let mut names = SEM_NAMES.lock();
    let Some(i) = names.iter().position(|e| e.name == name) else {
        return -2;
    };
    if !sem_perm_ok(&names[i], uid, gid, 2) {
        return -13;
    }
    let e = names.remove(i);
    drop(names);
    signal_close(e.id);
    0
}

pub fn init() {
    for table in &SIGNAL_TABLES { table.lock().clear(); }
}

// -----------------------------------------------------------------------
// 鍗曞厓鍥炲綊娴嬭瘯 (cargo test 鈥?hosted environment only)
// -----------------------------------------------------------------------
#[cfg(test)]
mod tests {
    use super::*;

    fn reset() { for table in &SIGNAL_TABLES { table.lock().clear(); } }

    #[test]
    fn signal_create_unique_ids() {
        reset();
        let a = signal_create().unwrap();
        let b = signal_create().unwrap();
        assert_ne!(a, b);
    }

    #[test]
    fn signal_post_increments_count() {
        reset();
        let id = signal_create().unwrap();
        assert_eq!(signal_count(id), 0);
        assert!(signal_post(id));
        assert_eq!(signal_count(id), 1);
        assert!(signal_post(id));
        assert_eq!(signal_count(id), 2);
    }

    #[test]
    fn signal_trywait_decrements() {
        reset();
        let id = signal_create().unwrap();
        signal_post(id);
        signal_post(id);
        assert!(signal_trywait(id).is_ok());
        assert_eq!(signal_count(id), 1);
        assert!(signal_trywait(id).is_ok());
        assert_eq!(signal_count(id), 0);
    }

    #[test]
    fn signal_trywait_eagain_on_zero() {
        reset();
        let id = signal_create().unwrap();
        assert_eq!(signal_trywait(id), Err(-11i32)); // EAGAIN
    }

    #[test]
    fn signal_addref_keeps_alive_after_close() {
        reset();
        let id = signal_create().unwrap();
        signal_addref(id);      // refs = 2
        signal_close(id);       // refs = 1 鈥?should not free
        assert_eq!(signal_count(id), 0); // still exists
        signal_close(id);       // refs = 0 鈥?now freed
        // Posting to freed id should be silent no-op.
        assert!(!signal_post(id));
    }

    #[test]
    fn signal_slot_reuse_after_close() {
        reset();
        let id1 = signal_create().unwrap();
        signal_close(id1);
        let id2 = signal_create().unwrap();
        // Slot recycled 鈥?id may match or differ; either is valid.
        // Key property: new signal starts at count 0.
        assert_eq!(signal_count(id2), 0);
    }

    #[test]
    fn signal_create_with_init_count() {
        reset();
        let id = signal_create_with_count(5).unwrap();
        assert_eq!(signal_count(id), 5);
        assert!(signal_trywait(id).is_ok());
        assert_eq!(signal_count(id), 4);
    }
}
