// src/core/oom.rs — OOM（物理内存耗尽）压力监测与最小裁决
//
// 动机（FormaOS 基础设施硬化）：
//   此前物理帧分配失败只静默返回 None，调用方各自 ENOMEM，系统层面
//   没有「内存正在耗尽」的可见信号，也没有统一的故障登记。
//
// 最小集（本次落地）：
//   - 分配失败登记：PMM 每条失败路径调用 note_alloc_failure，记录计数、
//     最后失败 tick，并写 dmesg（ERROR 级）。
//   - 压力等级：按剩余帧数给出 0 正常 / 1 低 / 2 危急，供诊断与后续
//     策略接入。
//
// 明确不做（诚实边界，见 docs/SYSTEM-HARDENING.md）：
//   - 不主动杀进程：安全 kill 需要在退出/信号路径的专用 pass 中执行，
//     不能在 PMM 锁内或中断上下文进行；且无 swap 时匿名页回收无后备
//     存储，LRU 回收与 OOM killer 都依赖阶段 4 的内存子系统扩展。
//   - 不在这里取进程表锁（锁序 3→2 反序），victim 提名留待专用 pass。

use core::sync::atomic::{AtomicU64, Ordering};

/// 累计物理帧分配失败次数。
static ALLOC_FAILURES: AtomicU64 = AtomicU64::new(0);
/// 最近一次失败发生的单调纳秒。
static LAST_FAILURE_TICK: AtomicU64 = AtomicU64::new(0);

/// PMM 分配失败登记。可在持 PMM 锁（level 3）内调用：
/// 全部操作是原子/无锁（dmesg 为关中断写，不取锁），无锁序问题。
pub fn note_alloc_failure(frames: usize) {
    ALLOC_FAILURES.fetch_add(1, Ordering::Relaxed);
    let now = crate::time::now_ns();
    LAST_FAILURE_TICK.store(now, Ordering::Relaxed);
    if frames <= 1 {
        crate::dmesg::log(crate::dmesg::LOG_ERR, "oom: frame allocation failed");
    } else {
        crate::dmesg::log(crate::dmesg::LOG_ERR, "oom: contiguous frame allocation failed");
    }
}

/// 累计失败次数。
pub fn alloc_failures() -> u64 {
    ALLOC_FAILURES.load(Ordering::Relaxed)
}

/// 最近失败时间（单调纳秒；0 = 从未失败）。
pub fn last_failure_tick() -> u64 {
    LAST_FAILURE_TICK.load(Ordering::Relaxed)
}

/// 内存压力等级：0 正常、1 低、2 危急（按剩余可用 KiB 粗判）。
pub fn pressure_level() -> u8 {
    let free = crate::pmm::free_kb();
    if free < 2 * 1024 {
        2
    } else if free < 16 * 1024 {
        1
    } else {
        0
    }
}
