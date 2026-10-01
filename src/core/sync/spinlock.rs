use core::cell::UnsafeCell;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicBool, Ordering};

pub struct SpinLock<T> {
    locked: AtomicBool,
    data: UnsafeCell<T>,
}

unsafe impl<T: Send> Sync for SpinLock<T> {}
unsafe impl<T: Send> Send for SpinLock<T> {}

pub struct SpinLockGuard<'a, T> {
    lock: &'a SpinLock<T>,
    saved_flags: u64,
    /// 获取时刻(ns)。持锁时长探测器用:IF=1 时获取的锁若持有时长
    /// 超阈,说明存在长 IF 关窗——IRQ 边沿丢失(QEMU PS/2 队列溢出丢键)
    /// 与调度抖动的直接来源。串口节流打点 + 锁数据地址(可经 nm 对位)。
    held_since: u64,
}

impl<T> SpinLock<T> {
    pub const fn new(value: T) -> Self {
        Self {
            locked: AtomicBool::new(false),
            data: UnsafeCell::new(value),
        }
    }

    pub fn try_lock(&self) -> Option<SpinLockGuard<'_, T>> {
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
            Some(SpinLockGuard { lock: self, saved_flags, held_since: crate::time::now_ns() })
        } else {
            unsafe { core::arch::asm!("sti") };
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
        while self
            .locked
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            for _ in 0..backoff {
                core::hint::spin_loop();
            }
            backoff = backoff.saturating_mul(2).min(64);
        }
        SpinLockGuard {
            lock: self,
            saved_flags,
            held_since: crate::time::now_ns(),
        }
    }

    /// Initialize statically allocated state before interrupts or secondary
    /// CPUs can observe it. Normal callers must use `lock`.
    pub unsafe fn bootstrap_init(&self, f: impl FnOnce(&mut T)) {
        f(&mut *self.data.get());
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
        // 持锁时长探测器:仅在 IF=1 上下文获取的锁才会压中断,IRQ 上下文
        // (IF=0 获取)不计。阈值 50ms;节流 16 次。held_since 的时基开销
        // 一次 now_ns 可忽略(获取频率人类/内核量级)。
        const IF_FLAG: u64 = 0x200;
        const LONG_HOLD_NS: u64 = 50_000_000;
        if self.saved_flags & IF_FLAG != 0 {
            let held = crate::time::now_ns().saturating_sub(self.held_since);
            if held > LONG_HOLD_NS {
                static COUNT: core::sync::atomic::AtomicU64 =
                    core::sync::atomic::AtomicU64::new(0);
                let n = COUNT.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
                if n < 16 {
                    crate::idt::serial_line("[LOCK] long hold (IF-off window)");
                    crate::idt::serial_hex_line("[LOCK] lock addr=",
                        self.lock as *const _ as usize as u64);
                    crate::idt::serial_hex_line("[LOCK] held ns=", held);
                }
                crate::flight::trace(44, held.min(0xFFFFFFF) | 0x2C000000_00000000);
            }
        }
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
