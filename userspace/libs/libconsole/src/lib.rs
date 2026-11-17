// libconsole — tty ⇄ console 服务的共享环(唯一实现)。
//
// 环布局与 kbdout/usbmouse 一致,便于沿用既有的 volatile 读写纪律:
//   +0  head u32   消费者推进
//   +4  tail u32   生产者推进
//   +8  cap  u32   数据容量(2 的幂)
//   +12 cols u16   console 当前网格列数(0 = 未接管)
//   +14 rows u16   console 当前网格行数
//   +16 data[cap]
//
// 三个发送方向:
//   consout : tty  → console   pty 输出字节
//   consin  : console → tty    鼠标上报 / 粘贴 / DSR-DA 回复
//   consctl : tty  → console   控制记录(定长 16B)
//
// 单一职责:所有环的内存序、容量校验、控制记录编解码只在本文件实现。
#![no_std]

use core::ffi::c_char;
use core::sync::atomic::{fence, Ordering};

use libsystem::api;

pub const HEAD: usize = 0;
pub const TAIL: usize = 4;
pub const CAP: usize = 8;
pub const SIZE_COLS: usize = 12;
pub const SIZE_ROWS: usize = 14;
pub const DATA_OFF: usize = 16;

/// 控制记录固定 16 字节:op(1) + pad(3) + a(i32 LE) + b(i32 LE) + pad(4)。
pub const CTL_REC: usize = 16;

pub const CTL_SCROLL: u8 = 1;
pub const CTL_COPY: u8 = 2;
pub const CTL_CUT: u8 = 3;
pub const CTL_PASTE: u8 = 4;
pub const CTL_SEL_LEFT: u8 = 5;
pub const CTL_SEL_RIGHT: u8 = 6;
pub const CTL_SEL_HOME: u8 = 7;
pub const CTL_SEL_END: u8 = 8;
pub const CTL_SEL_CANCEL: u8 = 9;
pub const CTL_SEL_ALL: u8 = 10;

/// 环占用的页数(1 页头 + 数据页)。
pub fn pages_for(cap: usize) -> u64 {
    let cap = cap.next_power_of_two();
    ((DATA_OFF + cap + 4095) / 4096) as u64
}

pub struct Ring {
    ptr: *mut u8,
    cap: usize,
}

// 单生产者/单消费者跨进程共享;裸指针由内核映射固定,生命周期 = 进程。
unsafe impl Send for Ring {}

impl Ring {
    /// 已存在则复用(重启场景),否则创建并初始化。
    pub fn create_or_attach(name: &[u8], cap: usize) -> Option<Ring> {
        if let Some(r) = Self::attach(name) {
            return Some(r);
        }
        Self::create(name, cap)
    }

    /// 创建命名共享对象并映射到本进程。
    pub fn create(name: &[u8], cap: usize) -> Option<Ring> {
        let cap = cap.next_power_of_two();
        if cap < 64 || cap > (1 << 20) {
            return None;
        }
        let pages = pages_for(cap);
        let shm = unsafe { api::shm_create(name.as_ptr() as *const c_char, pages) };
        if shm <= 0 {
            // 同名已存在(另一实例刚创建):退回 attach。
            return Self::attach(name);
        }
        let va = unsafe { api::devmgr_attach(shm as u64) };
        if va <= 0 {
            return None;
        }
        let ptr = va as *mut u8;
        unsafe {
            core::ptr::write_volatile(ptr as *mut u32, 0);
            core::ptr::write_volatile((ptr as *mut u32).add(1), 0);
            core::ptr::write_volatile((ptr as *mut u32).add(2), cap as u32);
            core::ptr::write_volatile((ptr as *mut u16).add(6), 0);
            core::ptr::write_volatile((ptr as *mut u16).add(7), 0);
        }
        Some(Ring { ptr, cap })
    }

    /// 按名查找并映射(不存在返回 None)。
    pub fn attach(name: &[u8]) -> Option<Ring> {
        let shm = unsafe { api::devmgr_lookup(name.as_ptr() as *const c_char) };
        if shm <= 0 {
            return None;
        }
        let va = unsafe { api::devmgr_attach(shm as u64) };
        if va <= 0 {
            return None;
        }
        let ptr = va as *mut u8;
        let cap = unsafe { core::ptr::read_volatile((ptr as *const u32).add(2)) } as usize;
        if cap < 64 || cap > (1 << 20) || !cap.is_power_of_two() {
            return None;
        }
        Some(Ring { ptr, cap })
    }

    pub fn capacity(&self) -> usize {
        self.cap
    }

    fn head(&self) -> usize {
        unsafe { core::ptr::read_volatile(self.ptr as *const u32) as usize }
    }

    fn tail(&self) -> usize {
        unsafe { core::ptr::read_volatile((self.ptr as *const u32).add(1)) as usize }
    }

    fn slot(&self, pos: usize) -> usize {
        DATA_OFF + (pos & (self.cap - 1))
    }

    /// 写入字节,返回实际写入数(< len 表示环满)。
    pub fn write(&self, data: &[u8]) -> usize {
        let cap = self.cap;
        let head = self.head();
        let tail = self.tail();
        let used = (head + cap - tail) % cap;
        let free = cap - 1 - used;
        let n = data.len().min(free);
        for (i, &b) in data[..n].iter().enumerate() {
            unsafe { core::ptr::write_volatile(self.ptr.add(self.slot(head + i)), b) };
        }
        fence(Ordering::Release);
        unsafe {
            core::ptr::write_volatile(
                self.ptr as *mut u32,
                ((head + n) & (cap - 1)) as u32,
            )
        };
        n
    }

    /// 读取字节,返回实际读取数(0 = 空)。
    pub fn read(&self, out: &mut [u8]) -> usize {
        let cap = self.cap;
        let head = self.head();
        let mut tail = self.tail();
        let used = (head + cap - tail) % cap;
        let n = used.min(out.len());
        for i in 0..n {
            out[i] = unsafe { core::ptr::read_volatile(self.ptr.add(self.slot(tail + i))) };
        }
        fence(Ordering::Acquire);
        tail = (tail + n) & (cap - 1);
        unsafe { core::ptr::write_volatile((self.ptr as *mut u32).add(1), tail as u32) };
        n
    }

    pub fn is_empty(&self) -> bool {
        self.head() == self.tail()
    }

    /// console 发布当前网格尺寸(tty 同步 pty winsize)。
    pub fn set_size(&self, cols: u16, rows: u16) {
        unsafe {
            core::ptr::write_volatile((self.ptr as *mut u16).add(6), cols);
            core::ptr::write_volatile((self.ptr as *mut u16).add(7), rows);
        }
    }

    pub fn size(&self) -> (u16, u16) {
        unsafe {
            (
                core::ptr::read_volatile((self.ptr as *const u16).add(6)),
                core::ptr::read_volatile((self.ptr as *const u16).add(7)),
            )
        }
    }
}

/// 编码一条定长控制记录。
pub fn encode_ctl(op: u8, a: i32, b: i32) -> [u8; CTL_REC] {
    let mut rec = [0u8; CTL_REC];
    rec[0] = op;
    rec[4..8].copy_from_slice(&a.to_le_bytes());
    rec[8..12].copy_from_slice(&b.to_le_bytes());
    rec
}

pub fn decode_ctl(rec: &[u8; CTL_REC]) -> (u8, i32, i32) {
    let a = i32::from_le_bytes([rec[4], rec[5], rec[6], rec[7]]);
    let b = i32::from_le_bytes([rec[8], rec[9], rec[10], rec[11]]);
    (rec[0], a, b)
}
