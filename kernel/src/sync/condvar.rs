// kernel/src/sync/condvar.rs — 条件变量（P1）
//
// 与 Mutex 配套：`wait()` 原子地"释放 mutex + 挂起当前线程"，被
// `notify_one`/`notify_all` 唤醒后重新获取 mutex 再返回。经典
// lost-wakeup 防护：登记进等待队列必须在释放 mutex **之前**完成
// （wait 在持有 guard 时入队，然后才 drop(guard)）。
//
// 语义与 Pthread/C11 一致；等待者挂起复用 Mutex 的 park 设施
// （sched::yield_current 置 Blocked + schedule），唤醒复用
// sched::wake_thread。
//
// 锁序：本模块只持 Condvar 内部 SpinLock（level 0），不取进程表锁；
// 唤醒路径经 wake_thread（其内部自取进程表锁，与本模块无嵌套）。

use crate::sync::mutex::{Mutex, MutexAcquire, MutexGuard};
use crate::sync::spinlock::SpinLock;
use alloc::vec::Vec;

pub struct Condvar {
    waiters: SpinLock<Vec<(u32, u32)>>,
}

impl Condvar {
    pub const fn new() -> Self {
        Condvar {
            waiters: SpinLock::new(Vec::new()),
        }
    }

    /// Atomically release `guard`'s mutex and block until notified.
    /// Returns a fresh guard on wakeup (re-acquired with the same
    /// park/retry semantics as Mutex::lock).
    pub fn wait<'a, T>(&self, mutex: &'a Mutex<T>, guard: MutexGuard<'a, T>) -> MutexGuard<'a, T> {
        let me = (crate::sched::current_pid(), crate::sched::current_tid());
        // Enqueue *before* releasing the mutex (lost-wakeup prevention).
        let parked = {
            let mut w = self.waiters.lock();
            if !w.iter().any(|x| *x == me) {
                w.push(me);
            }
            // 仍持有 waiters 锁时置 Blocked:notify_one 必须先拿这把锁才能
            // 取走我们,因此它一定看得到 Blocked,唤醒不会丢。
            crate::sched::park_current_prepare()
        };
        // Release the mutex (this also wakes any *mutex* waiters).
        drop(guard);
        if parked {
            crate::sched::yield_current();
        }
        // Re-acquire. Parked means we lost the race and must wait again;
        // the waker guarantees we are in the queue until acquisition.
        loop {
            match mutex.lock() {
                MutexAcquire::Acquired(g) => return g,
                MutexAcquire::Parked => crate::sched::yield_current(),
            }
        }
    }

    /// Wake one waiting thread (FIFO). No-op if none wait.
    pub fn notify_one(&self) {
        let w = {
            let mut g = self.waiters.lock();
            if g.is_empty() {
                None
            } else {
                Some(g.remove(0))
            }
        };
        if let Some((pid, tid)) = w {
            crate::sched::wake_thread(pid, tid);
        }
    }

    /// Wake all waiting threads. Order is not specified beyond eventual
    /// wakeup; each woken thread re-contends for the mutex.
    pub fn notify_all(&self) {
        let ws = {
            let mut g = self.waiters.lock();
            core::mem::take(&mut *g)
        };
        for (pid, tid) in ws {
            crate::sched::wake_thread(pid, tid);
        }
    }
}

unsafe impl Sync for Condvar {}
