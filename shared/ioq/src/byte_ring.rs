//! 统一字节流环（V1）。
//!
//! 布局：
//!   +0  write u32（生产者推进）
//!   +4  read  u32（消费者推进）
//!   +8  cap   u32（2 的幂）
//!   +12 pad u32
//!   +16 data[cap]
//!
//! 唯一实现，服务 kbdout / uartchan / libconsole。SPSC；保留一个空槽区分满/空。
#![allow(clippy::missing_safety_doc)]

pub const HEADER: usize = 16;

pub fn pages_for(cap: usize) -> u64 {
    let cap = cap.next_power_of_two();
    ((HEADER + cap + 4095) / 4096) as u64
}

pub struct ByteRing {
    ptr: *mut u8,
    cap: u32,
}

unsafe impl Send for ByteRing {}
unsafe impl Sync for ByteRing {}

impl ByteRing {
    /// 初始化新环（调用方保证内存已清零/可写）。
    pub unsafe fn init(ptr: *mut u8, cap: usize) -> Option<ByteRing> {
        let cap = cap.next_power_of_two();
        if !(64..=(1 << 20)).contains(&cap) {
            return None;
        }
        core::ptr::write_volatile(ptr as *mut u32, 0);
        core::ptr::write_volatile((ptr as *mut u32).add(1), 0);
        core::ptr::write_volatile((ptr as *mut u32).add(2), cap as u32);
        core::ptr::write_volatile((ptr as *mut u32).add(3), 0);
        Some(ByteRing { ptr, cap: cap as u32 })
    }

    /// 挂接已初始化的环。
    pub unsafe fn attach(ptr: *mut u8) -> Option<ByteRing> {
        let cap = core::ptr::read_volatile((ptr as *const u32).add(2));
        if cap < 64 || cap > (1 << 20) || !cap.is_power_of_two() {
            return None;
        }
        Some(ByteRing { ptr, cap })
    }

    pub fn capacity(&self) -> usize {
        self.cap as usize
    }
    pub fn write_pos(&self) -> u32 {
        unsafe { core::ptr::read_volatile((self.ptr as *const u32).add(1)) }
    }
    pub fn read_pos(&self) -> u32 {
        unsafe { core::ptr::read_volatile(self.ptr as *const u32) }
    }

    fn slot(&self, pos: u32) -> usize {
        HEADER + (pos & (self.cap - 1)) as usize
    }

    pub fn used(&self) -> usize {
        let cap = self.cap;
        ((self.write_pos() + cap - self.read_pos()) % cap) as usize
    }
    pub fn free(&self) -> usize {
        self.cap as usize - 1 - self.used()
    }
    pub fn is_empty(&self) -> bool {
        self.write_pos() == self.read_pos()
    }

    /// 写入一段字节；返回实际写入数（< len 表示环满）。
    pub fn write(&self, data: &[u8]) -> usize {
        let n = data.len().min(self.free());
        let mut pos = self.write_pos();
        for &byte in &data[..n] {
            unsafe { core::ptr::write_volatile(self.ptr.add(self.slot(pos)), byte) };
            pos = (pos + 1) & (self.cap - 1);
        }
        core::sync::atomic::fence(core::sync::atomic::Ordering::Release);
        unsafe { core::ptr::write_volatile((self.ptr as *mut u32).add(1), pos) };
        n
    }

    /// 写入单字节；满返回 false。
    pub fn push(&self, byte: u8) -> bool {
        let write = self.write_pos();
        let next = (write + 1) & (self.cap - 1);
        if next == self.read_pos() {
            return false;
        }
        unsafe {
            core::ptr::write_volatile(self.ptr.add(self.slot(write)), byte);
            core::sync::atomic::fence(core::sync::atomic::Ordering::Release);
            core::ptr::write_volatile((self.ptr as *mut u32).add(1), next);
        }
        true
    }

    /// 读取一段字节；返回实际读取数（0 = 空）。
    pub fn read(&self, out: &mut [u8]) -> usize {
        let n = out.len().min(self.used());
        let mut pos = self.read_pos();
        for slot in out.iter_mut().take(n) {
            *slot = unsafe { core::ptr::read_volatile(self.ptr.add(self.slot(pos))) };
            pos = (pos + 1) & (self.cap - 1);
        }
        if n > 0 {
            core::sync::atomic::fence(core::sync::atomic::Ordering::Acquire);
            unsafe { core::ptr::write_volatile(self.ptr as *mut u32, pos) };
        }
        n
    }

    /// 读取单字节；空返回 None。
    pub fn pop(&self) -> Option<u8> {
        let read = self.read_pos();
        if read == self.write_pos() {
            return None;
        }
        let byte = unsafe { core::ptr::read_volatile(self.ptr.add(self.slot(read))) };
        core::sync::atomic::fence(core::sync::atomic::Ordering::Acquire);
        unsafe {
            core::ptr::write_volatile(
                self.ptr as *mut u32,
                (read + 1) & (self.cap - 1),
            )
        };
        Some(byte)
    }
}
