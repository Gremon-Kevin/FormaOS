// src/core/sync/rwlock.rs — 内核读写锁
//
// 允许多个并发读者，或一个独占写者。
// 当前阶段：基于 SpinLock 实现引用计数，不会真正睡眠。

use crate::sync::spinlock::SpinLock;
use core::cell::UnsafeCell;
use core::ops::{Deref, DerefMut};

pub struct RwLock<T> {
    inner: SpinLock<RwState>,
    data: UnsafeCell<T>,
}

struct RwState {
    readers: u32,
    writer: bool,
    waiting_writers: u32,
}

unsafe impl<T: Send> Sync for RwLock<T> {}
unsafe impl<T: Send> Send for RwLock<T> {}

pub struct ReadGuard<'a, T> {
    lock: &'a RwLock<T>,
}
pub struct WriteGuard<'a, T> {
    lock: &'a RwLock<T>,
}

impl<T> RwLock<T> {
    pub const fn new(val: T) -> Self {
        RwLock {
            inner: SpinLock::new(RwState {
                readers: 0,
                writer: false,
                waiting_writers: 0,
            }),
            data: UnsafeCell::new(val),
        }
    }

    pub fn read(&self) -> ReadGuard<T> {
        loop {
            if let Some(guard) = self.try_read() {
                return guard;
            }
            core::hint::spin_loop();
        }
    }

    /// Acquire a shared guard without waiting. Once a writer is queued, new
    /// readers are refused so write-side cache invalidation cannot starve.
    pub fn try_read(&self) -> Option<ReadGuard<T>> {
        let mut g = self.inner.lock();
        if !g.writer && g.waiting_writers == 0 && g.readers != u32::MAX {
            g.readers += 1;
            Some(ReadGuard { lock: self })
        } else {
            None
        }
    }

    pub fn write(&self) -> WriteGuard<T> {
        {
            let mut g = self.inner.lock();
            g.waiting_writers = g.waiting_writers.saturating_add(1);
        }
        loop {
            let mut g = self.inner.lock();
            if !g.writer && g.readers == 0 {
                g.writer = true;
                g.waiting_writers -= 1;
                return WriteGuard { lock: self };
            }
            drop(g);
            core::hint::spin_loop();
        }
    }

    /// Acquire an exclusive guard only when no reader or writer is active.
    /// Unlike `write`, this never queues the caller.
    pub fn try_write(&self) -> Option<WriteGuard<T>> {
        let mut g = self.inner.lock();
        if !g.writer && g.readers == 0 && g.waiting_writers == 0 {
            g.writer = true;
            Some(WriteGuard { lock: self })
        } else {
            None
        }
    }
}

impl<T> Deref for ReadGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        unsafe { &*self.lock.data.get() }
    }
}

impl<T> Drop for ReadGuard<'_, T> {
    fn drop(&mut self) {
        let mut g = self.lock.inner.lock();
        g.readers -= 1;
    }
}

impl<T> Deref for WriteGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        unsafe { &*self.lock.data.get() }
    }
}

impl<T> DerefMut for WriteGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        unsafe { &mut *self.lock.data.get() }
    }
}

impl<T> Drop for WriteGuard<'_, T> {
    fn drop(&mut self) {
        let mut g = self.lock.inner.lock();
        g.writer = false;
    }
}

#[cfg(test)]
mod tests {
    use super::RwLock;

    #[test]
    fn readers_share_and_writer_waits() {
        let lock = RwLock::new(7u32);
        let first = lock.try_read().unwrap();
        let second = lock.try_read().unwrap();
        assert_eq!(*first, 7);
        assert!(lock.try_write().is_none());
        drop(first);
        drop(second);
        let mut writer = lock.try_write().unwrap();
        *writer = 9;
        drop(writer);
        assert_eq!(*lock.try_read().unwrap(), 9);
    }
}
