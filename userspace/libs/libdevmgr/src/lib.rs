//! libdevmgr — 驱动共享内存通道库（M1：RingHeader / FramePool 无锁语义）
//!
//! 布局与 devmgr-design.md §2 一致。两种形态：
//! - `RingHeader`：SPSC 环形缓冲（字节流：串口/HID/音频 PCM）
//! - `FramePoolHeader`：帧池（帧级数据：显示帧/音频块，ready_mask 提交/归还）
//!
//! SPSC 前提：单生产者 + 单消费者（`&mut self` 只出现在一侧）。x86 上
//! u32/u64 对齐访问原子；生产者写 `producer_pos`，消费者写 `consumer_pos`，
//! 顺序性由 x86 TSO + Release/Acquire fence 保证。
//!
//! 共享页由内核提供：`mmap(MAP_SHARED)`（S0）或 `devmgr_shm_create/attach`
//! （358/359，P1）。本库只负责通道头与数据面无锁操作。

#![no_std]

use core::sync::atomic::{fence, Ordering};

/// 环形缓冲魔数（历史线格式值 0x444D_534D；为兼容现有通道保持不变）。
pub const DEVMGR_MAGIC: u32 = 0x444D_534D;
/// 帧池魔数（同 DEVMGR_MAGIC，兼容检测）。
pub const FP_MAGIC: u32 = 0x444D_534D;
/// 通道头大小（两种形态统一 64 字节对齐，数据/帧区从偏移 64 开始）。
pub const CHAN_HEADER: usize = 64;
/// 通道 flag：消费者只读。
pub const DEVMGR_CHAN_RDONLY: u32 = 1;

// ===================== SPSC 环形缓冲 =====================
// 布局（§2.2，64 字节）：
//   [0..4)   magic u32 = DEVMGR_MAGIC
//   [4..8)   version u32 = 1
//   [8..12)  capacity u32（槽数，2 的幂）
//   [12..16) slot_size u32
//   [16..24) producer_pos u64（生产者推进）
//   [24..32) consumer_pos u64（消费者推进）
//   [32..40) seq u64（总写入序号）
//   [40..44) flags u32
//   [44..64) pad
//   [64..)   数据区 [capacity][slot_size]
#[repr(C)]
pub struct RingHeader {
    pub magic: u32,
    pub version: u32,
    pub capacity: u32,
    pub slot_size: u32,
    pub producer_pos: u64,
    pub consumer_pos: u64,
    pub seq: u64,
    pub flags: u32,
    pub pad: [u32; 5],
}

impl RingHeader {
    /// 初始化环形缓冲。`capacity` 必须为 2 的幂且 `64 + capacity*slot_size`
    /// 不超过共享区大小。
    pub fn init(&mut self, capacity: u32, slot_size: u32, flags: u32) -> bool {
        if capacity == 0 || slot_size == 0 || !capacity.is_power_of_two() {
            return false;
        }
        self.magic = DEVMGR_MAGIC;
        self.version = 1;
        self.capacity = capacity;
        self.slot_size = slot_size;
        self.producer_pos = 0;
        self.consumer_pos = 0;
        self.seq = 0;
        self.flags = flags;
        true
    }

    /// 头部有效（magic/version/容量合法性）。
    pub fn valid(&self) -> bool {
        self.magic == DEVMGR_MAGIC && self.version == 1 && self.capacity.is_power_of_two()
    }

    /// 当前可读字节数。
    pub fn readable(&self) -> usize {
        (self.producer_pos.wrapping_sub(self.consumer_pos)) as usize
    }

    /// 生产者 push 一条。满或超槽长返回 false。
    pub fn push(&mut self, src: *const u8, len: usize) -> bool {
        if len > self.slot_size as usize {
            return false;
        }
        if self.producer_pos.wrapping_sub(self.consumer_pos) >= self.capacity as u64 {
            return false; // 满
        }
        let idx = (self.producer_pos & (self.capacity as u64 - 1)) as usize;
        let dst = unsafe { (self as *mut Self as *mut u8).add(CHAN_HEADER + idx * self.slot_size as usize) };
        unsafe {
            core::ptr::copy_nonoverlapping(src, dst, len);
        }
        fence(Ordering::Release);
        self.producer_pos = self.producer_pos.wrapping_add(1);
        self.seq = self.seq.wrapping_add(1);
        true
    }

    /// 消费者 pop 一条。空返回 0，否则返回读出字节数。
    pub fn pop(&mut self, dst: *mut u8, len: usize) -> usize {
        if self.consumer_pos == self.producer_pos {
            return 0; // 空
        }
        let idx = (self.consumer_pos & (self.capacity as u64 - 1)) as usize;
        let src = unsafe { (self as *mut Self as *mut u8).add(CHAN_HEADER + idx * self.slot_size as usize) };
        let n = len.min(self.slot_size as usize);
        unsafe {
            core::ptr::copy_nonoverlapping(src, dst, n);
        }
        fence(Ordering::Acquire);
        self.consumer_pos = self.consumer_pos.wrapping_add(1);
        n
    }
}

// ===================== 帧池 =====================
// 布局（§2.3，**严格 64 字节**，帧区自偏移 CHAN_HEADER=64 起）：
//   [0..4)   magic u32 = FP_MAGIC
//   [4..8)   version u32 = 1
//   [8..12)  count u32（帧槽数，2 的幂，≤32）
//   [12..16) frame_size u32
//   [16..20) write_idx u32（生产者写位，水位）
//   [20..24) read_idx u32（消费者读位，水位）
//   [24..28) ready_mask u32（已提交未归还位图）
//   [28..32) _pad0 u32（seq 的 8 字节对齐填充）
//   [32..40) seq u64（总提交序号）
//   [40..44) flags u32
//   [44..64) pad [u32; 5]
//   [64..)   帧区 [count][frame_size]
//
// 存量修复：此前 seq:u64 紧跟 ready_mask(偏移 28)，repr(C) 会给它补 4 字节
// 对齐 → 尾部 pad 变 72 字节，帧区从 64 开始就与头部最后 8 字节**重叠**。
// 现在把 4 字节对齐填充显式写出来，结构体恰好 64 字节（下方有编译期断言）。
#[repr(C)]
pub struct FramePoolHeader {
    pub magic: u32,
    pub version: u32,
    pub count: u32,
    pub frame_size: u32,
    pub write_idx: u32,
    pub read_idx: u32,
    pub ready_mask: u32,
    pub _pad0: u32,
    pub seq: u64,
    pub flags: u32,
    pub pad: [u32; 5],
}

const _: () = assert!(core::mem::size_of::<FramePoolHeader>() == CHAN_HEADER);

impl FramePoolHeader {
    /// 初始化帧池。`count` 必须为 2 的幂且 ≤32，`64 + count*frame_size`
    /// 不超过共享区大小。
    pub fn init(&mut self, count: u32, frame_size: u32, flags: u32) -> bool {
        if count == 0 || frame_size == 0 || !count.is_power_of_two() || count > 32 {
            return false;
        }
        self.magic = FP_MAGIC;
        self.version = 1;
        self.count = count;
        self.frame_size = frame_size;
        self.write_idx = 0;
        self.read_idx = 0;
        self.ready_mask = 0;
        self._pad0 = 0;
        self.seq = 0;
        self.flags = flags;
        true
    }

    /// 头部有效。
    pub fn valid(&self) -> bool {
        self.magic == FP_MAGIC && self.version == 1 && self.count.is_power_of_two()
    }

    /// 生产者提交一帧。满（全部槽未归还）返回 false；`len` 超过帧大小截断。
    pub fn produce(&mut self, src: *const u8, len: usize) -> bool {
        let mask = self.ready_mask;
        // 满 = 全部 count 个槽均已提交未归还（mask 中 1 的个数 == count）
        if mask.count_ones() as u32 == self.count {
            return false;
        }
        let idx = self.write_idx & (self.count - 1);
        let dst = unsafe { (self as *mut Self as *mut u8).add(CHAN_HEADER + (idx as usize) * self.frame_size as usize) };
        let n = len.min(self.frame_size as usize);
        unsafe {
            core::ptr::copy_nonoverlapping(src, dst, n);
        }
        fence(Ordering::Release);
        self.ready_mask = mask | (1u32 << idx);
        self.write_idx = self.write_idx.wrapping_add(1);
        self.seq = self.seq.wrapping_add(1);
        true
    }

    /// 消费者取一帧并归还（拷出）。无已提交帧返回 false。
    pub fn consume(&mut self, dst: *mut u8, len: usize) -> bool {
        let mask = self.ready_mask;
        if mask == 0 {
            return false;
        }
        let idx = mask.trailing_zeros();
        let src = unsafe { (self as *mut Self as *mut u8).add(CHAN_HEADER + (idx as usize) * self.frame_size as usize) };
        let n = len.min(self.frame_size as usize);
        unsafe {
            core::ptr::copy_nonoverlapping(src, dst, n);
        }
        fence(Ordering::Acquire);
        self.ready_mask = mask & !(1u32 << idx);
        self.read_idx = self.read_idx.wrapping_add(1);
        true
    }
}
