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
const SLOTS: usize = 16384;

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

/// 记录一次**批量写**，只关心"目的地落在内核栈帧上"的那些（0005 §12.45.6）。
///
/// 野跳的指纹是"栈上的返回地址被写成数据"（rodata/GDTS/HEAP 地址）。与其
/// 猜写入者，这里把所有落在内核栈帧上的 bulk copy 记进飞行环：崩溃时
/// `dump_tail_serial()` 会打印最后 N 条，`site` 指出是哪条拷贝，`len` 是
/// 长度——正常 `kbuf` 分段 ≤4096，出现更大的值即锁定越界写。
///
/// arg 打包：`phys[29:0] | len[45:32] | site[63:48]`。
pub fn trace_bulk(dst: u64, len: usize, site: u16) {
    // 只用最省的换算（这条路径每次 read 都会走，不能做页表走查）：
    // 高端 phys 窗口 = 直接减基址；低端恒等映射 = 地址本身。
    let p = if dst >= crate::vmm::PHYS_MAP_BASE {
        dst - crate::vmm::PHYS_MAP_BASE
    } else if dst < 0x4000_0000 {
        dst
    } else {
        return;
    };
    if !crate::pmm::kstack_frame_marked_in(p) {
        return;
    }
    let arg = (p & 0x3FFF_FFFF)
        | (((len as u64) & 0xFFFF) << 32)
        | (((site as u64) & 0xFFFF) << 48);
    // 注意：50/51/52 已被 redoxfs 写路径占用，这里用 90/91/92。
    trace(90, arg);
    // **关键判据**：这次写是否**跨过本核内核栈顶**（`gdt::kernel_stack()` 就是
    // 当前线程的内核栈顶 rsp0）。栈自顶向下生长，栈顶以上是别的内存；
    // 一旦 `p < top < p+len`，这次拷贝就直接写进了栈顶之外——正是
    // "栈上返回地址被写成数据"的最短路径。
    //
    // 注意：`kernel_stack()` 是**高端直映射虚拟地址**，必须先换算成物理
    // 地址再和 `p` 比（第一版漏了这一步，判据恒不成立）。
    let top_va = crate::gdt::kernel_stack();
    let top = if top_va >= crate::vmm::PHYS_MAP_BASE {
        top_va - crate::vmm::PHYS_MAP_BASE
    } else {
        top_va
    };
    if top != 0 && p < top && p + len as u64 > top {
        trace(91, arg);
        trace(92, top);
    }
}

/// 把飞行环最后 `n` 条记录打到串口（崩溃路径专用，不分配内存）。
pub fn dump_tail_serial(n: usize) {
    // 先单独扫全环找 code=51（批量写跨过内核栈顶）：这类记录一旦被
    // code=50 的正常拷贝淹没就白记了。
    let mut alarms = 0u32;
    crate::idt::serial_line("[FL] stack-overrun begin");
    for i in 0..SLOTS {
        let slot = &FLIGHT_RING[i];
        if slot[0].load(Ordering::Acquire) == 0 {
            continue;
        }
        if slot[1].load(Ordering::Relaxed) == 91 {
            crate::idt::serial_hex_line("[FL] OVERRUN seq=", slot[0].load(Ordering::Relaxed));
            crate::idt::serial_hex_line("[FL] OVERRUN a=", slot[2].load(Ordering::Relaxed));
            alarms += 1;
            if alarms >= 16 {
                break;
            }
        } else if slot[1].load(Ordering::Relaxed) == 92 {
            crate::idt::serial_hex_line("[FL] OVERRUN top=", slot[2].load(Ordering::Relaxed));
        }
    }
    crate::idt::serial_line("[FL] stack-overrun end");
    let cur = CURSOR.load(Ordering::Relaxed);
    let start = cur.saturating_sub(n as u64);
    crate::idt::serial_line("[FL] tail begin");
    for s in start..cur {
        let i = (s as usize) % SLOTS;
        let slot = &FLIGHT_RING[i];
        if slot[0].load(Ordering::Acquire) != s {
            continue;
        }
        crate::idt::serial_hex_line("[FL] c=", slot[1].load(Ordering::Relaxed));
        crate::idt::serial_hex_line("[FL] a=", slot[2].load(Ordering::Relaxed));
    }
    crate::idt::serial_line("[FL] tail end");
}

/// 打包 buffer 前 8 字节为 u64（不足补 0，小端），用作块数据指纹。
/// 用于 second-boot-corruption 取证：对比 PID 0 vs PID 1 sync 写出的块内容。
pub fn first8(buf: &[u8]) -> u64 {
    let mut v = 0u64;
    let n = buf.len().min(8);
    for i in 0..n {
        v |= (buf[i] as u64) << (i * 8);
    }
    v
}

/// 读 buffer 偏移 off 起 8 字节为小端 u64（越界返 0）。
pub fn read8(buf: &[u8], off: usize) -> u64 {
    if off + 8 > buf.len() {
        return 0;
    }
    let mut v = 0u64;
    for i in 0..8 {
        v |= (buf[off + i] as u64) << (i * 8);
    }
    v
}

/// redoxfs Header 魔数 "RedoxFS\0" 的小端 u64（signature 字段）。
pub const HEADER_MAGIC: u64 = 0x0053_4678_6f64_6552;

/// 整块 4096 字节的 64 位指纹（xor-fold + 旋转乘法混淆）。
/// 用于对比 write 侧（首次启动准备的数据）vs read 侧（第二次启动盘上读到的）
/// 同一块的 hash，定位 NVMe 写路径把哪个块的深层字节写坏了。
pub fn hash64(buf: &[u8]) -> u64 {
    let mut h = 0u64;
    let n = buf.len() / 8;
    for i in 0..n {
        let mut w = 0u64;
        for j in 0..8 {
            w |= (buf[i * 8 + j] as u64) << (j * 8);
        }
        h ^= w.wrapping_mul(0x9E37_79B9_7F4A_7C15).rotate_left(13);
    }
    h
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
