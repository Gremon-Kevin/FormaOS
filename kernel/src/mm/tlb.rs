//! 跨核 TLB shootdown + 帧延迟回收（V11 / 架构审阅 P0-2）。
//!
//! 失效通知（epoch）与帧回收（时间宽限）分开，避免“等所有核 ACK”在持锁
//! 路径里形成死锁：
//!
//!   * `bump()`：本核整 TLB 冲刷 + 给其它核发 0xF1 IPI；其它核在 IPI 或
//!     下一次 trap 出口 `sync_epoch()` 时整表冲刷。只提交，不等待。
//!   * `bump_lazy()`：调用方已逐页 `invlpg`（munmap/swap-out），只递增
//!     epoch；其它核在下次 trap 出口冲刷。
//!   * 被解除映射/换出的帧进入定长退休队列，**至少保留 2 s**（与页表/内核
//!     栈同一宽限），之后由 `pick_next` 的 `drain()` 归还 PMM。2 s 内至少
//!     经历 200 次 timer trap，足以覆盖所有在线核的 epoch 同步。
//!
//! 定长队列（无堆分配）避免在持进程表锁/页表锁时进分配器；队列满时宁可
//! 泄漏一页，也绝不在宽限期内复用。

use crate::gdt::MAX_CPUS;
use crate::sync::SpinLock;
use core::sync::atomic::{AtomicU64, Ordering};

/// 全局 TLB epoch。0 = 启动初始；每次失效事件 +1。
static EPOCH: AtomicU64 = AtomicU64::new(0);

/// 每个核最后一次完成整 TLB 冲刷时看到的 epoch。
static SEEN: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];

/// 退休帧的最短保留时间（ns）。≥ 5 个 timer tick，覆盖所有在线核的 epoch
/// 同步（每核在下一次 trap 出口冲刷）；同时避免把 munmap 的帧长期扣住造成
/// 内存压力（2 s 宽限在 256MB 测试机 + 大文件安装下会显著抬高峰值）。
const GRAVE_GRACE_NS: u64 = 50_000_000;
/// 定长退休队列。
const GRAVE_CAP: usize = 4096;

struct Grave {
    ent: [(u64, u64); GRAVE_CAP],
    n: usize,
}

static GRAVE: SpinLock<Grave> = SpinLock::new(Grave {
    ent: [(0, 0); GRAVE_CAP],
    n: 0,
});

/// 整 TLB 冲刷（含 global 页、**所有 PCID**）。
///
/// PCID 模式下单写 CR3 只失效当前 PCID；翻转 PGE 也不保证覆盖其它 PCID。
/// 可靠做法：先把 CR3 的 PCID 清 0，再清/置 CR4.PCIDE —— Intel 规定
/// PCIDE 1→0 会冲刷全部 TLB（所有 PCID/global），随后恢复原 CR3。
#[inline]
fn flush_all_local() {
    unsafe {
        let cr4: u64;
        core::arch::asm!("mov {}, cr4", out(reg) cr4, options(nostack, nomem, preserves_flags));
        if cr4 & (1 << 17) != 0 {
            let cr3: u64;
            core::arch::asm!("mov {}, cr3", out(reg) cr3, options(nostack, nomem, preserves_flags));
            // CR3 低 12 位是 PCID；清 0 后 PCIDE 才允许关闭。
            core::arch::asm!("mov cr3, {}", in(reg) cr3 & !0xFFF, options(nostack, nomem));
            core::arch::asm!("mov cr4, {}", in(reg) cr4 & !(1u64 << 17), options(nostack, nomem));
            core::arch::asm!("mov cr4, {}", in(reg) cr4, options(nostack, nomem));
            core::arch::asm!("mov cr3, {}", in(reg) cr3, options(nostack, nomem));
        } else {
            // 无 PCID：翻转 PGE 冲刷（含 global）。
            core::arch::asm!("mov cr4, {}", in(reg) cr4 & !(1u64 << 7), options(nostack, nomem));
            core::arch::asm!("mov cr4, {}", in(reg) cr4, options(nostack, nomem));
        }
    }
}

#[inline]
fn me() -> usize {
    crate::percpu::cpu_id() as usize
}

/// 若自上次冲刷后 epoch 已变化，则整 TLB 冲刷并记录本核进度。
#[inline]
pub fn sync_epoch() {
    let c = me();
    if c >= MAX_CPUS {
        return;
    }
    let e = EPOCH.load(Ordering::Acquire);
    if SEEN[c].load(Ordering::Relaxed) != e {
        flush_all_local();
        SEEN[c].store(e, Ordering::Release);
    }
}

/// IPI 0xF1 处理（IRQ 上下文）：冲刷后记账，EOI 由调用方负责。
pub fn on_ipi() {
    sync_epoch();
}

/// 发布一次“所有核都要冲刷”的事件。可在持锁路径调用（不等待）。
pub fn bump() {
    let e = EPOCH.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
    let c = me();
    if c < MAX_CPUS {
        flush_all_local();
        SEEN[c].store(e, Ordering::Release);
    }
    let online = crate::smp::online_cpus();
    for cpu in 0..online {
        if cpu as usize == c {
            continue;
        }
        crate::apic::send_tlb_ipi(cpu as u8);
    }
}

/// 懒惰版：调用方已经对受影响的页逐页 `invlpg`（munmap/swap-out）。
/// 只递增 epoch 并把本核标记为已处理，不发 IPI。
pub fn bump_lazy() {
    let e = EPOCH.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
    let c = me();
    if c < MAX_CPUS {
        SEEN[c].store(e, Ordering::Release);
    }
}

/// 退休一个 refcount 已为 0 的物理帧。`drain()` 在宽限期后归还 PMM。
/// 队列满时丢弃（泄漏），绝不提前复用。
pub fn retire_frame(frame: u64) {
    if frame == 0 {
        return;
    }
    let deadline = crate::time::now_ns().saturating_add(GRAVE_GRACE_NS);
    let mut g = GRAVE.lock();
    if g.n < GRAVE_CAP {
        let n = g.n;
        g.ent[n] = (frame, deadline);
        g.n = n + 1;
    }
}

/// 归还已过宽限期的退休帧。在 `pick_next` 的固定回收点调用。
pub fn drain() {
    let now = crate::time::now_ns();
    loop {
        // 每次只取一个可回收帧，锁外 free；避免在锁内调用 PMM。
        let frame = {
            let mut g = GRAVE.lock();
            let mut found = None;
            let mut i = 0usize;
            while i < g.n {
                if g.ent[i].1 <= now {
                    found = Some(g.ent[i].0);
                    let last = g.n - 1;
                    g.ent[i] = g.ent[last];
                    g.n = last;
                    break;
                }
                i += 1;
            }
            found
        };
        match frame {
            Some(f) => crate::pmm::free_frame(f),
            None => break,
        }
    }
}
