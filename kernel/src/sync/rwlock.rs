// kernel/src/sync/rwlock.rs — 内核读写锁（自旋、关中断、IRQ 安全）
//
// 状态字 state: AtomicU32 单字编码
//   bit 31 (WRITE_BIT)：写者持有（同一时刻至多一个写者）
//   bits 0..30        ：读者计数（最多 2^31-1 个并发读者）
//   0                 ：空闲
//
// 语义：
//   - read()：写位为 0 时 CAS 把读者计数 +1；写位被占则自旋，允许多核并发读。
//   - write()：CAS 把写位置 1；若已有读者先登记写意图，再等读者计数归零。
//   - 与 SpinLock 一致，进入即关中断并保存 RFLAGS，Guard 释放时恢复，保证可在
//     IRQ 上下文使用；不支持睡眠（睡眠版在后续调度原语中另立）。
//
// 不支持的用法（误用即诊断/死锁，调用方须避免）：
//   - 同核写锁重入、写锁内再取读锁（锁升级）；
//   - 读锁内再取写锁（降级反向）。
//   这些在 syscall 入口"最外层取一次锁"的协议下不会出现（见 fpm-registry.md）。
use core::cell::UnsafeCell;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicU32, Ordering};

/// 写者标志位（state 最高位）。
const WRITE_BIT: u32 = 1 << 31;
/// 读者计数掩码（低 31 位）。
const READER_MASK: u32 = WRITE_BIT - 1;

/// 慢获取阈值，与 SpinLock 对齐（几十毫秒量级，正常临界区为微秒级）。
const SLOW_SPINS: u32 = 1 << 17;

pub struct RwLock<T> {
    state: AtomicU32,
    /// 诊断：持写锁 CPU 的 id + 1（0 = 无写者）。仅取证，不参与互斥语义。
    writer_owner: AtomicU32,
    data: UnsafeCell<T>,
}

unsafe impl<T: Send + Sync> Sync for RwLock<T> {}
unsafe impl<T: Send> Send for RwLock<T> {}

/// 读守卫：释放时读者计数 -1。
pub struct RwReadGuard<'a, T> {
    lock: &'a RwLock<T>,
    saved_flags: u64,
}

/// 写守卫：释放时清写位。
pub struct RwWriteGuard<'a, T> {
    lock: &'a RwLock<T>,
    saved_flags: u64,
}

impl<T> RwLock<T> {
    pub const fn new(value: T) -> Self {
        Self {
            state: AtomicU32::new(0),
            writer_owner: AtomicU32::new(0),
            data: UnsafeCell::new(value),
        }
    }

    /// 当前读者数（诊断用）。
    #[inline]
    pub fn reader_count(&self) -> u32 {
        self.state.load(Ordering::Acquire) & READER_MASK
    }

    /// 是否正被写者持有（诊断用）。
    #[inline]
    pub fn is_write_locked(&self) -> bool {
        self.state.load(Ordering::Acquire) & WRITE_BIT != 0
    }

    /// 是否有任何持有者（写者或至少一名读者，诊断用）。
    #[inline]
    pub fn is_locked(&self) -> bool {
        self.state.load(Ordering::Acquire) != 0
    }

    /// 当前持写锁 CPU（None = 无写者）。仅诊断用。
    #[inline]
    pub fn writer(&self) -> Option<u32> {
        let v = self.writer_owner.load(Ordering::Relaxed);
        if v == 0 { None } else { Some(v - 1) }
    }

    /// 同核写重入检测：本核已持写锁还来取锁，必然自死，先报现场。
    #[inline]
    fn check_write_reentry(&self, me: u32) {
        if self.writer_owner.load(Ordering::Relaxed) != me + 1 {
            return;
        }
        static N: AtomicU32 = AtomicU32::new(0);
        if N.fetch_add(1, Ordering::Relaxed) >= 8 {
            return;
        }
        crate::idt::serial_raw_hex_line("[RWLOCK] W REENTRY cpu=", me as u64);
        crate::idt::serial_raw_hex_line("[RWLOCK] addr=", self as *const Self as u64);
        let c = me as usize;
        if c < crate::gdt::MAX_CPUS {
            crate::idt::serial_raw_hex_line(
                "[RWLOCK] rip=",
                crate::idt::LAST_TRAP_RIP[c].load(Ordering::Relaxed),
            );
        }
    }

    #[inline]
    fn disable_interrupts() -> u64 {
        let saved_flags: u64;
        unsafe {
            core::arch::asm!(
                "pushfq",
                "pop {flags}",
                "cli",
                flags = out(reg) saved_flags,
            );
        }
        saved_flags
    }

    #[inline]
    unsafe fn restore_flags(saved_flags: u64) {
        core::arch::asm!(
            "push {flags}",
            "popfq",
            flags = in(reg) saved_flags,
        );
    }

    /// 非阻塞读获取：写位为 0 且读者计数未溢出时登记一名读者。
    pub fn try_read(&self) -> Option<RwReadGuard<'_, T>> {
        let saved_flags = Self::disable_interrupts();
        let cur = self.state.load(Ordering::Acquire);
        if cur & WRITE_BIT == 0 && cur & READER_MASK < READER_MASK {
            if self
                .state
                .compare_exchange(cur, cur + 1, Ordering::Acquire, Ordering::Relaxed)
                .is_ok()
            {
                return Some(RwReadGuard { lock: self, saved_flags });
            }
        }
        unsafe { Self::restore_flags(saved_flags) };
        None
    }

    /// 获取读锁：写者在场时自旋退避，写者释放后登记读者。
    pub fn read(&self) -> RwReadGuard<'_, T> {
        let saved_flags = Self::disable_interrupts();
        let mut backoff = 1u32;
        let mut spins: u32 = 0;
        loop {
            let cur = self.state.load(Ordering::Acquire);
            if cur & WRITE_BIT == 0 && cur & READER_MASK < READER_MASK {
                if self
                    .state
                    .compare_exchange(cur, cur + 1, Ordering::Acquire, Ordering::Relaxed)
                    .is_ok()
                {
                    return RwReadGuard { lock: self, saved_flags };
                }
            }
            for _ in 0..backoff {
                core::hint::spin_loop();
            }
            backoff = backoff.saturating_mul(2).min(64);
            if spins < SLOW_SPINS {
                spins += 1;
                if spins == SLOW_SPINS {
                    let owner = self.writer_owner.load(Ordering::Relaxed);
                    crate::idt::serial_raw_hex_line("[RWLOCK] slow read addr=", self as *const Self as u64);
                    crate::idt::serial_raw_hex_line("[RWLOCK] writer=", owner.wrapping_sub(1) as u64);
                }
            }
        }
    }

    /// 非阻塞写获取：仅当 state==0（无读者、无写者）时一次成功。
    pub fn try_write(&self) -> Option<RwWriteGuard<'_, T>> {
        let me = crate::percpu::cpu_id();
        self.check_write_reentry(me);
        let saved_flags = Self::disable_interrupts();
        if self
            .state
            .compare_exchange(0, WRITE_BIT, Ordering::Acquire, Ordering::Relaxed)
            .is_ok()
        {
            self.writer_owner.store(me + 1, Ordering::Relaxed);
            return Some(RwWriteGuard { lock: self, saved_flags });
        }
        unsafe { Self::restore_flags(saved_flags) };
        None
    }

    /// 获取写锁：先置写位（阻挡新读者），再等所有在途读者计数归零。
    pub fn write(&self) -> RwWriteGuard<'_, T> {
        let me = crate::percpu::cpu_id();
        self.check_write_reentry(me);
        let saved_flags = Self::disable_interrupts();
        let mut backoff = 1u32;
        let mut spins: u32 = 0;
        // 阶段一：把写位从 0 置 1（若已有读者，保留读者计数；若其他写者占着则自旋）。
        loop {
            let cur = self.state.load(Ordering::Acquire);
            if cur & WRITE_BIT == 0 {
                if self
                    .state
                    .compare_exchange(cur, cur | WRITE_BIT, Ordering::Acquire, Ordering::Relaxed)
                    .is_ok()
                {
                    break;
                }
            }
            for _ in 0..backoff {
                core::hint::spin_loop();
            }
            backoff = backoff.saturating_mul(2).min(64);
            if spins < SLOW_SPINS {
                spins += 1;
                if spins == SLOW_SPINS {
                    let owner = self.writer_owner.load(Ordering::Relaxed);
                    crate::idt::serial_raw_hex_line("[RWLOCK] slow write (waiting writer) addr=", self as *const Self as u64);
                    crate::idt::serial_raw_hex_line("[RWLOCK] current writer=", owner.wrapping_sub(1) as u64);
                }
            }
        }
        // 阶段二：写位已持有，等待在途读者全部退出。退避重新从最小开始。
        backoff = 1;
        spins = 0;
        while self.state.load(Ordering::Acquire) & READER_MASK != 0 {
            for _ in 0..backoff {
                core::hint::spin_loop();
            }
            backoff = backoff.saturating_mul(2).min(64);
            if spins < SLOW_SPINS {
                spins += 1;
                if spins == SLOW_SPINS {
                    crate::idt::serial_raw_hex_line("[RWLOCK] slow write addr=", self as *const Self as u64);
                    crate::idt::serial_raw_hex_line("[RWLOCK] readers=", self.reader_count() as u64);
                }
            }
        }
        self.writer_owner.store(me + 1, Ordering::Relaxed);
        RwWriteGuard { lock: self, saved_flags }
    }
}

impl<T> Deref for RwReadGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        unsafe { &*self.lock.data.get() }
    }
}

impl<T> Deref for RwWriteGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        unsafe { &*self.lock.data.get() }
    }
}

impl<T> DerefMut for RwWriteGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        unsafe { &mut *self.lock.data.get() }
    }
}

impl<T> Drop for RwReadGuard<'_, T> {
    fn drop(&mut self) {
        // 读者退出：计数 -1（写位保持不变）。
        self.lock.state.fetch_sub(1, Ordering::Release);
        unsafe { RwLock::<T>::restore_flags(self.saved_flags) };
    }
}

impl<T> Drop for RwWriteGuard<'_, T> {
    fn drop(&mut self) {
        // 正常协议下写者退出时在途读者应已全部离开：state 恰好只剩写位。
        debug_assert_eq!(
            self.lock.state.load(Ordering::Acquire) & READER_MASK,
            0,
            "RwLock write released while readers still present",
        );
        self.lock.writer_owner.store(0, Ordering::Relaxed);
        // 写者退出：清写位（此刻读者计数应为 0，state 回到 0）。
        self.lock.state.fetch_and(!WRITE_BIT, Ordering::Release);
        unsafe { RwLock::<T>::restore_flags(self.saved_flags) };
    }
}
