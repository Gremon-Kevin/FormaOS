// kernel/src/sync/mutex.rs — 内核睡眠互斥锁（可阻塞，P2 版）
//
// 与 SpinLock 区别：持有者等待时调度出去而不是自旋；适合持有时间较长的
// 临界区。`lock()` 是 syscall/trap 路径的睡眠获取接口：竞争者登记后由
// 调度器停放，Guard 释放时移交（handoff）或按优先级唤醒一个。`lock_spin()`
// 只用于启动和 IRQ 等没有可恢复 trap frame 的不可调度上下文。
//
// P1（docs/CONCURRENCY.md）：
//   - owner 记录：持锁线程 (pid, tid)，供优先级继承与调试超时检测使用。
//   - 自适应前缀自旋（FreeBSD/XNU adaptive）：`lock()` 先短暂自旋
//     ADAPTIVE_SPINS 次，抢不到才登记停放，省一次调度往返。
//   - 锁交接 handoff（XNU）：unlock 时若队首等待者存在，锁不释放而是
//     直接预留给队首，唤醒后零争抢拿到；省唤醒→重抢乒乓。
//   - 调试超时检测：`cfg(debug_assertions)` 下 lock_spin 自旋超阈值即
//     panic 并打印持锁者，死锁当场暴露。
//
// P2（turnstile + 链式 PI）：
//   - 等待队列 turnstile 化：不再 FIFO，而按登记时 effective priority
//     降序排列（同优先级保持 FIFO）——handoff 总是交给当前最高优先的
//     等待者（XNU turnstile / illumos 同款语义）。
//   - 链式优先级继承：等待者登记时沿 owner 链向上传播优先级需求
//     （propagate_boost）；owner 自身若停在另一把锁上，需求继续上溯，
//     深度上限 PI_CHAIN_MAX_DEPTH 防环。降级随链上各锁逐个释放自然
//     消退（unlock 时 demote_propagate 重传已降低的优先级）。
//   - 全局锁登记表 LOCK_OWNERS（锁地址 → 当前 owner）：链式传播需要
//     从"owner 正在等待的锁"反查该锁的 owner。
//
// 注意：不可在中断处理器（IRQ handler）中使用 Mutex，那里必须用
// SpinLock。lock_spin 虽可在 IRQ 使用，但不会设置 owner/不参与 PI。
//
// 锁序：本模块持有的锁都在 level 0（同步原语内部），固定顺序为
// Mutex inner → LOCK_OWNERS；二者之下允许取进程表锁（level 2，经
// sched::boost_owner/clear_boost/pi_waiting_on_of）；反序禁止。
// propagate_boost 内部先取进程表锁（返回即释放）再取 LOCK_OWNERS，
// 两者不嵌套，不违反锁序。
use crate::sync::spinlock::SpinLock;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::ops::{Deref, DerefMut};

/// 等待环检测：waiter 等 owner，owner 可能又在等另一把锁的 owner。
/// 沿 `pi_waiting_on → lock_owner` 链上溯，回到 waiter 或重复节点即环。
fn detect_wait_cycle(waiter: (u32, u32), owner: (u32, u32)) {
    let mut cur = owner;
    let mut seen = [(0u32, 0u32); PI_CHAIN_MAX_DEPTH as usize];
    for depth in 0..PI_CHAIN_MAX_DEPTH {
        if cur == waiter || seen[..depth as usize].contains(&cur) {
            crate::sync::lockdep::report_wait_cycle(waiter, cur, depth);
            return;
        }
        seen[depth as usize] = cur;
        let Some(id) = crate::sched::pi_waiting_on_of(cur.0, cur.1) else {
            return;
        };
        let Some(next) = lock_owner_of(id) else {
            return;
        };
        cur = next;
    }
}

/// Adaptive spin budget: try this many fast acquisitions before parking.
const ADAPTIVE_SPINS: u32 = 1024;

/// Debug timeout for the non-sleeping `lock_spin` path (iterations).
const SPIN_TIMEOUT: u32 = 64_000_000;

/// Chain-PI recursion cap (cycle guard).
const PI_CHAIN_MAX_DEPTH: u32 = 8;

/// Global lock registry: lock address (`*const Mutex as u64`) → current
/// owner.  Chain PI looks up "the lock this owner is waiting on" here to
/// find that lock's owner.  Entries are never removed (owner = None means
/// free); the lock count is small, so linear search is fine.
static LOCK_OWNERS: SpinLock<Vec<(u64, Option<(u32, u32)>)>> = SpinLock::new(Vec::new());

fn lock_id<T>(m: &Mutex<T>) -> u64 {
    m as *const Mutex<T> as u64
}

fn lock_owners_set(id: u64, owner: Option<(u32, u32)>) {
    let mut reg = LOCK_OWNERS.lock();
    match reg.iter_mut().find(|(lid, _)| *lid == id) {
        Some(e) => e.1 = owner,
        None => reg.push((id, owner)),
    }
}

fn lock_owner_of(id: u64) -> Option<(u32, u32)> {
    let reg = LOCK_OWNERS.lock();
    reg.iter().find(|(lid, _)| *lid == id).and_then(|(_, o)| *o)
}

/// Chain PI: forward a priority demand (min_prio) up the owner chain.  If
/// the owner is itself parked on another lock, recursively boost that
/// lock's owner; the depth cap breaks cycles.
fn propagate_boost(owner: (u32, u32), min_prio: u8, depth: u32) {
    if depth > PI_CHAIN_MAX_DEPTH {
        return;
    }
    crate::sched::boost_owner(owner.0, owner.1, min_prio);
    if let Some(id) = crate::sched::pi_waiting_on_of(owner.0, owner.1) {
        if let Some(next) = lock_owner_of(id) {
            propagate_boost(next, min_prio, depth + 1);
        }
    }
}

/// Demotion after unlock: the owner no longer holds the lock and its boost
/// was cleared.  If it is still parked on another lock, re-forward its (now
/// lower) effective priority down the chain so stale boosts fade out.
fn demote_propagate(owner: (u32, u32)) {
    if let Some(id) = crate::sched::pi_waiting_on_of(owner.0, owner.1) {
        if let Some(next) = lock_owner_of(id) {
            let eff = crate::sched::effective_priority_of(owner.0, owner.1);
            propagate_boost(next, eff, 1);
        }
    }
}

pub struct Mutex<T> {
    inner: SpinLock<MutexInner>,
    data: UnsafeCell<T>,
}

struct MutexInner {
    locked: bool,
    /// Current owner (pid, tid). Set only on the scheduler-aware paths
    /// (`lock`/`lock_or_park`); `lock_spin` leaves it None so IRQ-context
    /// unlock never touches the process table (no PI in IRQ context).
    owner: Option<(u32, u32)>,
    /// Turnstile of threads parked at a syscall/trap boundary waiting for
    /// the mutex: (pid, tid, effective priority at enqueue), sorted by
    /// priority descending (ties keep FIFO).  The head is therefore the
    /// highest-priority waiter and always wins the next handoff.  Protected
    /// only briefly by `inner`.
    waiters: Vec<(u32, u32, u8)>,
    /// When Some((pid, tid)) the lock is *reserved* for that waiter after an
    /// unlock handoff: `locked` stays true, the named waiter acquires with
    /// zero contention on its next `lock()` attempt.
    handoff_to: Option<(u32, u32)>,
}

unsafe impl<T: Send> Sync for Mutex<T> {}
unsafe impl<T: Send> Send for Mutex<T> {}

pub struct MutexGuard<'a, T> {
    mutex: &'a Mutex<T>,
}

/// Result of the scheduler-aware acquisition path. A `Parked` caller must
/// return through its trap boundary (usually by restarting the syscall); it
/// will be woken by the unlocking guard and retries acquisition then.
pub enum MutexAcquire<'a, T> {
    Acquired(MutexGuard<'a, T>),
    Parked,
}

impl<T> Mutex<T> {
    pub const fn new(val: T) -> Self {
        Mutex {
            inner: SpinLock::new(MutexInner {
                locked: false,
                owner: None,
                waiters: Vec::new(),
                handoff_to: None,
            }),
            data: UnsafeCell::new(val),
        }
    }

    /// Fast acquisition attempt (shared by `lock`, `lock_spin`, adaptive
    /// loop): takes the lock if free, or consumes a handoff reserved for the
    /// current thread. Returns true when acquired.
    #[inline]
    fn try_acquire(&self, inner: &mut MutexInner) -> bool {
        let me = (crate::sched::current_pid(), crate::sched::current_tid());
        // Handoff: the previous owner reserved the lock for us.
        if inner.handoff_to == Some(me) {
            inner.handoff_to = None;
            inner.owner = Some(me);
            lock_owners_set(lock_id(self), Some(me));
            // We now hold the lock: no longer parked on it (chain-PI bookkeeping).
            crate::sched::set_pi_waiting_on(me.0, me.1, None);
            // Re-evaluate PI: the waiter set may have changed since we were
            // enqueued; keep the owner boosted to the current maximum and
            // forward that demand up our own waiting chain.
            if let Some(max) = inner.waiters.iter().map(|w| w.2).max() {
                propagate_boost(me, max, 0);
            }
            return true;
        }
        if !inner.locked {
            inner.locked = true;
            inner.owner = Some(me);
            lock_owners_set(lock_id(self), Some(me));
            crate::sched::set_pi_waiting_on(me.0, me.1, None);
            if let Some(max) = inner.waiters.iter().map(|w| w.2).max() {
                propagate_boost(me, max, 0);
            }
            return true;
        }
        false
    }

    /// Scheduler-aware acquisition. Adaptive: briefly spin (fast path for
    /// short critical sections), then park on contention. On contention the
    /// result is `Parked`; the caller returns through its trap boundary and
    /// retries after wakeup.
    pub fn lock(&self) -> MutexAcquire<T> {
        // IRQ 上下文绝不能 park（没有可恢复的 trap frame）。这里不是
        // “顺手兼容”：真在 IRQ 里走到 lock() 已经是规则违反，先报出来，
        // 再退到纯自旋路径保证不把中断处理程序切走。
        if crate::sync::lockdep::in_irq() {
            crate::sync::lockdep::report_blocking_in_irq(
                crate::percpu::cpu_id(),
                lock_id(self),
                "Mutex::lock",
            );
            return MutexAcquire::Acquired(self.lock_spin());
        }
        // Adaptive prefix (FreeBSD/XNU style): saves a scheduling
        // round-trip when the critical section is short.
        let mut spins = 0u32;
        while spins < ADAPTIVE_SPINS {
            let mut g = self.inner.lock();
            if self.try_acquire(&mut g) {
                return MutexAcquire::Acquired(MutexGuard { mutex: self });
            }
            drop(g);
            core::hint::spin_loop();
            spins += 1;
        }
        self.lock_or_park()
    }

    /// Non-sleeping fallback for early boot and IRQ code. Callers in ordinary
    /// syscall paths must use `lock()` so contention cannot burn a CPU.
    /// Debug builds panic after SPIN_TIMEOUT iterations, printing the owner.
    pub fn lock_spin(&self) -> MutexGuard<T> {
        let mut spins = 0u32;
        loop {
            let mut g = self.inner.lock();
            let me = (crate::sched::current_pid(), crate::sched::current_tid());
            if g.handoff_to == Some(me) {
                g.handoff_to = None;
                // IRQ/bootstrap path: no PI (no process-table access here).
                g.owner = None;
                return MutexGuard { mutex: self };
            }
            if !g.locked {
                g.locked = true;
                g.owner = None; // no PI bookkeeping on the spin path
                return MutexGuard { mutex: self };
            }
            drop(g);
            core::hint::spin_loop();
            spins = spins.wrapping_add(1);
            if cfg!(debug_assertions) && spins > SPIN_TIMEOUT {
                crate::dmesg::log(
                    crate::dmesg::LOG_ERR,
                    "mutex: lock_spin timeout (possible deadlock)",
                );
                panic!("Mutex::lock_spin timeout (possible deadlock)");
            }
        }
    }

    /// Scheduler-aware acquisition for code entered through a user trap.
    /// On contention this never spins: it queues the current thread, marks it
    /// blocked, and lets the trap exit switch to another runnable thread.
    ///
    /// This is deliberately separate from `lock()`: bootstrap and interrupt
    /// code has no resumable user trap frame and therefore must not park.
    pub fn lock_or_park(&self) -> MutexAcquire<T> {
        if crate::sync::lockdep::in_irq() {
            crate::sync::lockdep::report_blocking_in_irq(
                crate::percpu::cpu_id(),
                lock_id(self),
                "Mutex::lock_or_park",
            );
            return MutexAcquire::Acquired(self.lock_spin());
        }
        let mut inner = self.inner.lock();
        if self.try_acquire(&mut inner) {
            return MutexAcquire::Acquired(MutexGuard { mutex: self });
        }
        let waiter = (crate::sched::current_pid(), crate::sched::current_tid());
        let wprio = crate::sched::current_effective_priority();
        if !inner.waiters.iter().any(|candidate| {
            candidate.0 == waiter.0 && candidate.1 == waiter.1
        }) {
            if inner.waiters.try_reserve(1).is_err() {
                // Allocation failure cannot safely park an unqueued waiter.
                // Keep the synchronous path available as a correctness-safe
                // fallback for this exceptional condition.
                drop(inner);
                return MutexAcquire::Acquired(self.lock_spin());
            }
            // P2 turnstile: insert by priority descending (ties keep FIFO).
            // The head is the highest-priority waiter and wins the next
            // handoff.
            let pos = inner
                .waiters
                .iter()
                .position(|w| w.2 < wprio)
                .unwrap_or(inner.waiters.len());
            inner.waiters.insert(pos, (waiter.0, waiter.1, wprio));
        }
        // P2 chain PI: record that we are parked on this lock, then forward
        // the priority demand up the owner chain (recursively if the owner
        // is itself parked elsewhere).
        crate::sched::set_pi_waiting_on(waiter.0, waiter.1, Some(lock_id(self)));
        if let Some(owner) = inner.owner {
            detect_wait_cycle(waiter, owner);
            propagate_boost(owner, wprio, 0);
        }
        // 仍在持有 inner 时置 Blocked。owner 必须先拿到 inner 才能 unlock,
        // 因此它随后的 wake_thread 一定看得到 Blocked —— 否则唤醒会落进
        // "已登记但仍是 Running" 的窗口被丢弃,这把锁永久锁死。
        // park_current_prepare 返回 false 表示窗口内已经来过一次唤醒,
        // 此时不要让出,直接返回让调用方重试获取。
        let parked = crate::sched::park_current_prepare();
        drop(inner);
        if parked {
            crate::sched::yield_current();
        }
        MutexAcquire::Parked
    }
}

impl<T> Deref for MutexGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        unsafe { &*self.mutex.data.get() }
    }
}

impl<T> DerefMut for MutexGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        unsafe { &mut *self.mutex.data.get() }
    }
}

impl<T> Drop for MutexGuard<'_, T> {
    fn drop(&mut self) {
        let mut inner = self.mutex.inner.lock();
        // Clear the owner's PI boost (owner is only set on scheduler-aware
        // paths; lock_spin guards have owner=None and never touch the
        // process table from IRQ context).  P2: also drop the registry entry
        // and, if the owner is itself parked on another lock, re-forward its
        // now-lower priority down the chain so stale boosts fade.
        if let Some(owner) = inner.owner.take() {
            crate::sched::clear_boost(owner.0, owner.1);
            lock_owners_set(lock_id(self.mutex), None);
            demote_propagate(owner);
        }
        if inner.waiters.is_empty() {
            inner.locked = false;
            inner.handoff_to = None;
        } else {
            // Handoff: reserve the lock for the turnstile head (highest-
            // priority waiter) instead of releasing it. The woken waiter
            // acquires with zero contention.
            let (wpid, wtid, _) = inner.waiters.remove(0);
            inner.handoff_to = Some((wpid, wtid));
            drop(inner);
            crate::sched::wake_thread(wpid, wtid);
            crate::sched::schedule();
            return;
        }
        drop(inner);
    }
}
