use core::cell::UnsafeCell;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use crate::sync::held;

/// 慢获取阈值：自旋这么多次还没拿到，就报一次现场。
///
/// 每轮至少一次 `spin_loop`（退避后可达 64 次），1<<17 轮量级是几十毫秒——
/// 正常的锁持有是微秒级，能到这儿说明**对方卡住了或者自己死等**。
const SLOW_SPINS: u32 = 1 << 17;

pub struct SpinLock<T> {
    locked: AtomicBool,
    /// 诊断：持锁 CPU 的 id + 1（0 = 没人持有）。
    ///
    /// 只用于"谁卡住了"的现场取证，不参与互斥语义；因此用 Relaxed 存取，
    /// 不影响正确性，最坏只是读到过期的持有者。
    owner: AtomicU32,
    data: UnsafeCell<T>,
}

unsafe impl<T: Send> Sync for SpinLock<T> {}
unsafe impl<T: Send> Send for SpinLock<T> {}

pub struct SpinLockGuard<'a, T> {
    lock: &'a SpinLock<T>,
    saved_flags: u64,
}

impl<T> SpinLock<T> {
    pub const fn new(value: T) -> Self {
        Self {
            locked: AtomicBool::new(false),
            owner: AtomicU32::new(0),
            data: UnsafeCell::new(value),
        }
    }

    /// 同核重入检测（只报一次/每 8 次限流，无锁串口）。
    fn check_reentry(&self) {
        let me = crate::percpu::cpu_id() as usize;
        let addr = self as *const Self as u64;
        if held::has(me, addr) {
            static N: AtomicU32 = AtomicU32::new(0);
            if N.fetch_add(1, Ordering::Relaxed) < 8 {
                crate::idt::serial_raw_hex_line("[LOCK] REENTRY cpu=", me as u64);
                crate::idt::serial_raw_hex_line("[LOCK] REENTRY addr=", addr);
                let rip = if me < crate::gdt::MAX_CPUS {
                    crate::idt::LAST_TRAP_RIP[me].load(Ordering::Relaxed)
                } else {
                    0
                };
                crate::idt::serial_raw_hex_line("[LOCK] REENTRY rip=", rip);
            }
        }
    }

    pub fn try_lock(&self) -> Option<SpinLockGuard<'_, T>> {
        // 重入在 try_lock 上不会死锁（拿不到就返回 None），但仍值得报一次：
        // 同一核持有这把锁期间再来拿，说明上层的临界区设计有问题。
        self.check_reentry();
        let saved_flags: u64;
        unsafe {
            core::arch::asm!(
                "pushfq",
                "pop {flags}",
                "cli",
                flags = out(reg) saved_flags,
            );
        }
        if self
            .locked
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_ok()
        {
            let me = crate::percpu::cpu_id();
            self.owner.store(me + 1, Ordering::Relaxed);
            held::push(me as usize, self as *const Self as u64);
            Some(SpinLockGuard { lock: self, saved_flags })
        } else {
            // 恢复进入时的中断状态,而不是无条件 sti。try_lock 的调用方
            // 可能来自 IRQ 上下文(try_with_table/peek_due_try/...):裸 sti
            // 会让定时器 IRQ 嵌套进设备 IRQ 处理程序,在中断处理程序中间
            // 切换 CR3/TSS/内核栈。
            unsafe {
                core::arch::asm!(
                    "push {flags}",
                    "popfq",
                    flags = in(reg) saved_flags,
                );
            }
            None
        }
    }
    pub fn lock(&self) -> SpinLockGuard<'_, T> {
        let saved_flags: u64;
        unsafe {
            core::arch::asm!(
                "pushfq",
                "pop {flags}",
                "cli",
                flags = out(reg) saved_flags,
            );
        }
        let mut backoff = 1u32;
        let mut spins: u32 = 0;
        // 同核重入：本核已经持有这把锁，再拿必然自旋到死。必须在进入自旋
        // **之前**报出来（拿到之后就不可能是重入了）。
        self.check_reentry();
        while self
            .locked
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            for _ in 0..backoff {
                core::hint::spin_loop();
            }
            backoff = backoff.saturating_mul(2).min(64);
            // 只报一次：卡住之后每次循环都打印会把串口刷爆，也没新信息。
            if spins < SLOW_SPINS {
                spins += 1;
                if spins == SLOW_SPINS {
                    self.report_slow();
                }
            }
        }
        self.check_reentry();
        let me = crate::percpu::cpu_id();
        self.owner.store(me + 1, Ordering::Relaxed);
        held::push(me as usize, self as *const Self as u64);
        SpinLockGuard {
            lock: self,
            saved_flags,
        }
    }
    /// 等锁超过阈值时的现场取证（无锁输出，绝不会再被串口锁兜住）。
    fn report_slow(&self) {
        static REPORTS: AtomicU32 = AtomicU32::new(0);
        // 全局限流：一次卡死通常有多把锁排队，前几条足够定位。
        if REPORTS.fetch_add(1, Ordering::Relaxed) >= 12 {
            return;
        }
        let me = crate::percpu::cpu_id();
        let owner = self.owner.load(Ordering::Relaxed);
        let owner_cpu = owner.wrapping_sub(1) as usize;
        crate::idt::serial_raw_hex_line(
            "[LOCK] slow addr=",
            self as *const Self as u64,
        );
        crate::idt::serial_raw_hex_line("[LOCK] waiter_cpu=", me as u64);
        crate::idt::serial_raw_hex_line("[LOCK] owner_cpu=", owner_cpu as u64);
        crate::idt::serial_raw_hex_line(
            "[LOCK] locked=",
            self.locked.load(Ordering::Relaxed) as u64,
        );
        // 等锁的这个核自己还拿着哪些锁（锁序反转时能直接看出来）。
        held::dump(me as usize, "[LOCK] waiter_holds=");
        if owner != 0 && owner_cpu < crate::gdt::MAX_CPUS {
            held::dump(owner_cpu, "[LOCK] owner_holds=");
            crate::idt::serial_raw_hex_line(
                "[LOCK] owner_epi=",
                crate::idt::EPI_STAGE[owner_cpu].load(Ordering::Relaxed),
            );
            crate::idt::serial_raw_hex_line(
                "[LOCK] owner_int=",
                crate::idt::LAST_TRAP_INT[owner_cpu].load(Ordering::Relaxed),
            );
            crate::idt::serial_raw_hex_line(
                "[LOCK] owner_rip=",
                crate::idt::LAST_TRAP_RIP[owner_cpu].load(Ordering::Relaxed),
            );
            // 自愈：持有者就睡在 idle 的 `sti; hlt` 里 —— 它不可能正在
            // 临界区执行（持锁期间 IF=0，halt 后永远醒不来）。这种"锁被
            // 闲置核永久占住"只能主动放掉，否则整机就此停摆。
            if crate::sched::IN_IDLE[owner_cpu].load(Ordering::Relaxed) == 1 {
                self.owner.store(0, Ordering::Relaxed);
                self.locked.store(false, Ordering::Release);
                crate::idt::serial_raw_hex_line(
                    "[LOCK] stole_from_idle owner=",
                    owner_cpu as u64,
                );
            }
        } else if owner == 0 {
            // locked=true 却没有任何持有者：标志残留（守护者已消失）。
            self.locked.store(false, Ordering::Release);
            crate::idt::serial_raw_hex_line("[LOCK] freed_stale addr=", self as *const Self as u64);
        }
    }

    /// Initialize statically allocated state before interrupts or secondary
    /// CPUs can observe it. Normal callers must use `lock`.
    pub unsafe fn bootstrap_init(&self, f: impl FnOnce(&mut T)) {
        f(&mut *self.data.get());
        self.owner.store(0, Ordering::Relaxed);
        self.locked.store(false, Ordering::Release);
    }
}

impl<T> Deref for SpinLockGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        unsafe { &*self.lock.data.get() }
    }
}

impl<T> DerefMut for SpinLockGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        unsafe { &mut *self.lock.data.get() }
    }
}

impl<T> Drop for SpinLockGuard<'_, T> {
    fn drop(&mut self) {
        let addr = self.lock as *const SpinLock<T> as u64;
        let me = crate::percpu::cpu_id();
        held::remove(me as usize, addr);
        self.lock.owner.store(0, Ordering::Relaxed);
        self.lock.locked.store(false, Ordering::Release);
        unsafe {
            core::arch::asm!(
                "push {flags}",
                "popfq",
                flags = in(reg) self.saved_flags,
            );
        }
    }
}
