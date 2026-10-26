//! 飞行记录器：零扰动的内核事件环形缓冲。
//!
//! 事件以 (seq, code, arg) 三字写入静态 ring,无串口 I/O、无锁,
//! 冻结后经 QMP pmemsave 抓取物理内存解码。ring 在内核 identity 映射区
//! (<1GiB),物理地址 == 虚拟地址,符号可由 nm kernel.elf 查得。
#![allow(dead_code)]
#![allow(static_mut_refs)]

use core::sync::atomic::{AtomicU64, Ordering};
/// 事件槽数(每槽 3 字:seq, code, arg)。341→4096:输入链路取证需要
/// 在同一窗口里容纳启动事件 + 数百条原始 scancode(code 30)。
const SLOTS: usize = 4096;

// 每字段原子：多核并发 trace 时不会写出撕裂/乱序记录。布局仍是
// [seq, code, arg] 各 8 字节，宿主 pmemsave 解码器无需改动。
#[no_mangle]
pub static FLIGHT_RING: [[AtomicU64; 3]; SLOTS] =
    [const { [const { AtomicU64::new(0) }; 3] }; SLOTS];
static CURSOR: AtomicU64 = AtomicU64::new(0);

/// 记录一个事件。任意上下文安全(无锁,原子游标)。
pub fn trace(code: u64, arg: u64) {
    let seq = CURSOR.fetch_add(1, Ordering::Relaxed);
    let i = (seq as usize) % SLOTS;
    let slot = &FLIGHT_RING[i];
    // 先清 seq 再写载荷，最后 Release 发布 seq：读者以 Acquire 读到
    // seq==期望值时才信任 code/arg（seqlock 语义，防观察到半条记录）。
    slot[0].store(0, Ordering::Relaxed);
    slot[1].store(code, Ordering::Relaxed);
    slot[2].store(arg, Ordering::Relaxed);
    slot[0].store(seq, Ordering::Release);
}

/// ring 的物理地址(identity 映射,<1GiB)。
pub fn ring_phys() -> u64 {
    core::ptr::addr_of!(FLIGHT_RING) as u64
}

/// 解码校验魔数。
pub fn magic() -> u64 {
    0x464F524D_4149524E
}

/// ring 槽数(供解码器)。
pub fn slots() -> u64 {
    SLOTS as u64
}

/// 最近事件序号(供解码器校验)。
pub fn last_seq() -> u64 {
    CURSOR.load(Ordering::Acquire)
}
