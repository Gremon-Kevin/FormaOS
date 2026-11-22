//! 统一 SPSC 记录环（V1）。
//!
//! 布局（64B 头 + 槽区），全仓库唯一实现：
//!   u32 head（写者推进） | u32 tail（读者推进） | u32 cap | u32 slot_size
//!   头保留到 64B；槽区每槽 `[u32 len][payload]`，序号单调，槽 = seq % cap。
//!
//! 同一布局服务：net0-rx/tx/req/res、console 的 consout/consin/consctl，
//! 以及内核 kbdout/uartchan 的 typed event ring（内核侧使用相同头）。
#![allow(clippy::missing_safety_doc)]

pub const RING_HDR: usize = 64;

/// 共享环视图。`base` 指向映射到本进程的环头起始地址。
#[derive(Clone, Copy)]
pub struct Ring {
    base: usize,
    cap: u32,
    slot_size: u32,
}

unsafe impl Send for Ring {}
unsafe impl Sync for Ring {}

impl Ring {
    /// 创建/初始化新环。调用方保证 `base..base+RING_HDR+cap*slot` 可写。
    pub unsafe fn init(base: usize, cap: u32, slot_size: u32) -> Option<Ring> {
        if cap == 0 || slot_size < 4 {
            return None;
        }
        let p = base as *mut u32;
        p.add(0).write_volatile(0);
        p.add(1).write_volatile(0);
        p.add(2).write_volatile(cap);
        p.add(3).write_volatile(slot_size);
        Some(Ring { base, cap, slot_size })
    }

    /// 挂接已存在的环（头必须已由创建者初始化）。
    pub unsafe fn attach(base: usize) -> Option<Ring> {
        let p = base as *const u32;
        let cap = p.add(2).read_volatile();
        let slot_size = p.add(3).read_volatile();
        if cap == 0 || slot_size < 4 {
            return None;
        }
        Some(Ring { base, cap, slot_size })
    }

    pub fn base(&self) -> usize {
        self.base
    }
    pub fn cap(&self) -> u32 {
        self.cap
    }
    pub fn slot_size(&self) -> u32 {
        self.slot_size
    }
    pub fn head(&self) -> u32 {
        unsafe { (self.base as *const u32).add(0).read_volatile() }
    }
    pub fn tail(&self) -> u32 {
        unsafe { (self.base as *const u32).add(1).read_volatile() }
    }
    pub fn set_head(&self, v: u32) {
        unsafe { (self.base as *mut u32).add(0).write_volatile(v) }
    }
    pub fn set_tail(&self, v: u32) {
        unsafe { (self.base as *mut u32).add(1).write_volatile(v) }
    }
    pub fn slot_ptr(&self, seq: u32) -> *mut u8 {
        (self.base + RING_HDR + (seq % self.cap) as usize * self.slot_size as usize) as *mut u8
    }

    /// 写一条记录；满/超长返回 false（调用方决定丢弃或背压）。
    pub fn push(&self, data: &[u8]) -> bool {
        if data.len() + 4 > self.slot_size as usize {
            return false;
        }
        let (head, tail) = (self.head(), self.tail());
        if head.wrapping_sub(tail) >= self.cap {
            return false;
        }
        unsafe {
            let slot = self.slot_ptr(head);
            (slot as *mut u32).write_volatile(data.len() as u32);
            core::ptr::copy_nonoverlapping(data.as_ptr(), slot.add(4), data.len());
            core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        }
        self.set_head(head.wrapping_add(1));
        true
    }

    /// 读一条记录（可截断到 buf 长度，返回实际复制字节数）。
    pub fn pop(&self, buf: &mut [u8]) -> Option<usize> {
        let (head, tail) = (self.head(), self.tail());
        if head == tail {
            return None;
        }
        unsafe {
            let slot = self.slot_ptr(tail);
            let len = (slot as *const u32).read_volatile() as usize;
            let n = len.min(buf.len());
            core::ptr::copy_nonoverlapping(slot.add(4), buf.as_mut_ptr(), n);
            core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
            self.set_tail(tail.wrapping_add(1));
            Some(n)
        }
    }

    /// 已入队记录数。
    pub fn len(&self) -> u32 {
        self.head().wrapping_sub(self.tail())
    }

    pub fn is_empty(&self) -> bool {
        self.head() == self.tail()
    }
}
