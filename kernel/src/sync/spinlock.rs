use core::cell::UnsafeCell;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

/// 慢获取阈值：自旋这么多次还没拿到，就报一次现场。
///
/// 每轮至少一次 `spin_loop`（退避后可达 64 次），1<<17 轮量级是几十毫秒——
/// 正常的锁持有是微秒级，能到这儿说明**对方卡住了或者自己死等**。
const SLOW_SPINS: u32 = 1 << 17;

/// 真正"从 idle 偷锁"的阈值：比 `report_slow` 再晚 64 倍（秒级）。
///
/// 原来的偷锁发生在 `SLOW_SPINS`（几十毫秒），但 `IN_IDLE=1` **并不等于
/// "该核不在临界区"**：idle 核的 IRQ handler（`idle_wakeup_check` 等）会在
/// `sti`→`hlt` 的窗口里合法地持锁。几十毫秒的误判足以让偷锁在两个核上
/// 同时打开临界区，`Vec<Process>` 被并发改写，随后整机停摆（0005 §12.83）。
/// 秒级阈值下，任何"handler 短暂持锁"都不可能被误判，而真正的
/// "持锁者睡死在 hlt" 仍能被回收。
const STEAL_SPINS: u32 = SLOW_SPINS * 64;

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
    /// 获取时的 CPU（lockdep 注销用；Drop 里不再 rdmsr）。
    cpu: u32,
}

impl<T> SpinLock<T> {
    pub const fn new(value: T) -> Self {
        Self {
            locked: AtomicBool::new(false),
            owner: AtomicU32::new(0),
            data: UnsafeCell::new(value),
        }
    }

    /// 哨兵校验：`owner` 只可能是 0（无人持有）或 `cpu+1`（≤ MAX_CPUS+1）。
    ///
    /// 现场（0005 §12.13.2）：smp=4 的 `[LOCK] slow` 里 `owner` 读出来是
    /// `0xffff8000` —— 内核栈地址的**高半**，典型"8 字节指针写进了 4 字节
    /// 字段"。这里在每次加锁/查持有者时用一次 Relaxed load 做区间校验，
    /// 一旦越界就把**当前 trap 的 int/rip 与 epi 阶段**打出来 —— 这比等到
    /// 事后崩溃干净得多，能直接指认"是在哪条路径上被写坏的"。
    #[inline]
    fn check_owner_sane(&self, me: u32) {
        let v = self.owner.load(Ordering::Relaxed);
        if v <= crate::gdt::MAX_CPUS as u32 + 1 {
            return;
        }
        static N: AtomicU32 = AtomicU32::new(0);
        if N.fetch_add(1, Ordering::Relaxed) >= 8 {
            return;
        }
        crate::idt::serial_raw_hex_line("[OWNER] bad addr=", self as *const Self as u64);
        crate::idt::serial_raw_hex_line("[OWNER] bad val=", v as u64);
        crate::idt::serial_raw_hex_line("[OWNER] cpu=", me as u64);
        let c = me as usize;
        if c < crate::gdt::MAX_CPUS {
            crate::idt::serial_raw_hex_line(
                "[OWNER] int=",
                crate::idt::LAST_TRAP_INT[c].load(Ordering::Relaxed),
            );
            crate::idt::serial_raw_hex_line(
                "[OWNER] rip=",
                crate::idt::LAST_TRAP_RIP[c].load(Ordering::Relaxed),
            );
            crate::idt::serial_raw_hex_line(
                "[OWNER] epi=",
                crate::idt::EPI_STAGE[c].load(Ordering::Relaxed),
            );
        }
    }

    /// 当前持有者 CPU（None = 无人持有）。仅诊断用。
    #[inline]
    pub fn holder(&self) -> Option<u32> {
        let v = self.owner.load(Ordering::Relaxed);
        if v == 0 {
            None
        } else {
            Some(v - 1)
        }
    }

    /// 无条件放锁。**仅限致命路径**（即将强杀线程/跳过一帧）：强杀会绕过
    /// `SpinLockGuard::drop`，锁的 owner 会永远留在本核，之后任何一次
    /// 加锁都是同核重入 → 自旋到死（现场：`[LOCK] REENTRY addr=vga::WRITER`，
    /// IF=0，串口/屏幕全静）。
    ///
    /// 安全性：调用方必须保证"此刻已经没有别的核/中断在依赖这把锁"，且
    /// 宁可让本次临界区不完整也不能让整机停摆。
    #[inline]
    pub fn force_unlock(&self) {
        let addr = self as *const Self as u64;
        if let Some(cpu) = self.holder() {
            crate::sync::lockdep::forget(cpu, addr);
        }
        self.owner.store(0, Ordering::Release);
        self.locked.store(false, Ordering::Release);
    }

    /// 同核重入：本核已经持有这把锁。
    ///
    /// 重入必然自旋到死，所以必须在进入自旋**之前**报出来。判断只用
    /// `owner` 字段（一次 Relaxed load），不加任何额外开销。报告的细节
    /// （持锁栈 / IRQ 上下文）统一交给 `sync::lockdep`。
    #[inline]
    #[track_caller]
    fn check_reentry(&self, me: u32) {
        if self.owner.load(Ordering::Relaxed) != me + 1 {
            return;
        }
        crate::sync::lockdep::report_reentry(
            me,
            self as *const Self as u64,
            core::panic::Location::caller(),
        );
    }

    #[track_caller]
    pub fn try_lock(&self) -> Option<SpinLockGuard<'_, T>> {
        let me = crate::percpu::cpu_id();
        let loc = core::panic::Location::caller();
        self.check_owner_sane(me);
        self.check_reentry(me);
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
            self.owner.store(me + 1, Ordering::Relaxed);
            let addr = self as *const Self as u64;
            let class =
                crate::sync::lockdep::class_of(addr, core::any::type_name::<T>(), loc);
            crate::sync::lockdep::on_acquire(me, addr, class, loc);
            Some(SpinLockGuard {
                lock: self,
                saved_flags,
                cpu: me,
            })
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
    #[track_caller]
    pub fn lock(&self) -> SpinLockGuard<'_, T> {
        let me = crate::percpu::cpu_id();
        let loc = core::panic::Location::caller();
        self.check_owner_sane(me);
        self.check_reentry(me);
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
            if spins < STEAL_SPINS {
                spins += 1;
                if spins == SLOW_SPINS {
                    self.report_slow(me);
                }
                if spins == STEAL_SPINS {
                    self.steal_from_idle();
                }
            }
        }
        self.owner.store(me + 1, Ordering::Relaxed);
        let addr = self as *const Self as u64;
        let class = crate::sync::lockdep::class_of(addr, core::any::type_name::<T>(), loc);
        crate::sync::lockdep::on_acquire(me, addr, class, loc);
        SpinLockGuard {
            lock: self,
            saved_flags,
            cpu: me,
        }
    }

    /// 等锁超过阈值时的现场取证（无锁输出，绝不会再被串口锁兜住）。
    fn report_slow(&self, me: u32) {
        let owner = self.owner.load(Ordering::Relaxed);
        // 自愈**先于**打印限流：`locked=true` 但 `owner==0` 是无歧义的
        // 残留（没人能推进临界区），必须无条件回收。旧实现把它放在
        // `REPORTS >= 12` 之后——限流用完后连回收一起关掉，锁永远留在
        // `locked=true`，整机停摆（0005 §12.83.D）。
        if owner == 0 {
            self.locked.store(false, Ordering::Release);
            crate::idt::serial_raw_hex_line("[LOCK] freed_stale addr=", self as *const Self as u64);
            return;
        }
        static REPORTS: AtomicU32 = AtomicU32::new(0);
        // 全局限流：一次卡死通常有多把锁排队，前几条足够定位。
        if REPORTS.fetch_add(1, Ordering::Relaxed) >= 12 {
            return;
        }
        let owner_cpu = owner.wrapping_sub(1);
        // 统一中枢（Sync 域）：慢获取/重入都进同一棵树，崩溃时能倒出时间线。
        crate::diag::record(
            crate::diag::Domain::Sync,
            0x0001,
            self as *const Self as u64,
            owner_cpu as u64,
            me as u64,
        );
        crate::diag::emit(
            crate::diag::Domain::Sync,
            0x0001,
            self as *const Self as u64,
            ((owner_cpu as u64) << 32) | (me as u64),
            crate::idt::LAST_TRAP_RIP[me as usize].load(Ordering::Relaxed),
        );
        let oc = owner_cpu as usize;
        if oc < crate::gdt::MAX_CPUS {
            crate::idt::serial_raw_hex_line("[LOCK] slow owner_cpu=", oc as u64);
            crate::idt::serial_raw_hex_line(
                "[LOCK] slow owner_rip=",
                crate::idt::LAST_TRAP_RIP[oc].load(Ordering::Relaxed),
            );
        }
    }

    /// 秒级等待后仍拿不到、且持有者**确实**睡在 `hlt` 里：主动放锁。
    ///
    /// 必须等到 `STEAL_SPINS`（而不是 `report_slow` 的几十毫秒）：`IN_IDLE=1`
    /// 期间 idle 核的 IRQ handler 可以合法持锁（`idle_wakeup_check` 就在
    /// `sti`→`hlt` 窗口里跑），秒级阈值才能把这种短暂持有排除掉。
    fn steal_from_idle(&self) {
        let owner = self.owner.load(Ordering::Relaxed);
        if owner == 0 || owner > crate::gdt::MAX_CPUS as u32 {
            return;
        }
        let oc = (owner - 1) as usize;
        if crate::sched::IN_IDLE[oc].load(Ordering::Relaxed) != 1 {
            return;
        }
        // 二次确认：连续两次观测到"睡在 hlt"才动手。
        core::hint::spin_loop();
        if crate::sched::IN_IDLE[oc].load(Ordering::Relaxed) != 1 {
            return;
        }
        crate::idt::serial_raw_hex_line("[LOCK] stole_from_idle owner=", oc as u64);
        crate::idt::serial_raw_hex_line(
            "[LOCK] stole holder rip=",
            crate::idt::LAST_TRAP_RIP[oc].load(Ordering::Relaxed),
        );
        crate::diag::record(
            crate::diag::Domain::Sync,
            0x0004,
            self as *const Self as u64,
            oc as u64,
            0,
        );
        self.owner.store(0, Ordering::Relaxed);
        self.locked.store(false, Ordering::Release);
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
        crate::sync::lockdep::on_release(self.cpu, self.lock as *const SpinLock<T> as u64);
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
