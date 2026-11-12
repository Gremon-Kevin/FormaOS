// src/core/oom.rs — OOM（物理内存耗尽）压力监测与最小裁决
//
// 动机（FormaOS 基础设施硬化）：
//   此前物理帧分配失败只静默返回 None，调用方各自 ENOMEM，系统层面
//   没有「内存正在耗尽」的可见信号，也没有统一的故障登记。
//
// 最小集（本次落地）：
//   - 分配失败登记：PMM 每条失败路径调用 note_alloc_failure，记录计数、
//     最后失败 tick，并写 dmesg（ERROR 级）。
//   - 现场快照：失败时按需统计"空闲帧数 / 最大连续段 / 各阈值连续段个数"
//     （见 `pmm::FreeRunStats`），区分**总量耗尽**与**碎片化**——两者的
//     修法完全不同（省内存 vs 按段分级放池）。
//   - 压力等级：按剩余帧数给出 0 正常 / 1 低 / 2 危急，供诊断与后续
//     策略接入。
//
// 明确不做（诚实边界，见 docs/SYSTEM-HARDENING.md）：
//   - 不主动杀进程：安全 kill 需要在退出/信号路径的专用 pass 中执行，
//     不能在 PMM 锁内或中断上下文进行；且无 swap 时匿名页回收无后备
//     存储，LRU 回收与 OOM killer 都依赖阶段 4 的内存子系统扩展。
//   - 不在这里取进程表锁（锁序 3→2 反序），victim 提名留待专用 pass。

use core::sync::atomic::{AtomicU64, Ordering};

use crate::diag::{self, Domain};
use crate::pmm::FreeRunStats;

/// 累计物理帧分配失败次数。
static ALLOC_FAILURES: AtomicU64 = AtomicU64::new(0);
/// 最近一次失败发生的单调纳秒。
static LAST_FAILURE_TICK: AtomicU64 = AtomicU64::new(0);

/// PMM 分配失败登记。**在持 PMM 锁（level 3）内调用**：全部操作是原子/
/// 无锁（dmesg 为关中断写，diag 为无锁环形缓冲），无锁序问题。
///
/// `snapshot` 是现场统计闭包：只有本次失败值得详记时才执行，避免 OOM
/// 风暴里每条失败都扫一遍位图。闭包不得再取任何锁（它已经持有 PMM 锁）。
pub fn note_alloc_failure(frames: usize, snapshot: impl FnOnce() -> FreeRunStats) {
    let n = ALLOC_FAILURES.fetch_add(1, Ordering::Relaxed);
    let now = crate::time::now_ns();
    LAST_FAILURE_TICK.store(now, Ordering::Relaxed);
    if frames <= 1 {
        crate::dmesg::log(crate::dmesg::LOG_ERR, "oom: frame allocation failed");
    } else {
        crate::dmesg::log(crate::dmesg::LOG_ERR, "oom: contiguous frame allocation failed");
    }
    // 采样策略：前 8 次每次都记，之后按 2 的幂（8/16/32/…）。OOM 风暴里
    // 既能看清"第一次失败时是什么样"，又能看出恶化速度，且不会刷屏。
    if n < 8 || n.is_power_of_two() {
        let s = snapshot();
        // code 1 = 单帧失败，code 2 = 连续帧失败。
        // a = 请求帧数, b = 空闲帧数, c = 最大连续段帧数。
        diag::emit(
            Domain::Mm,
            if frames <= 1 { 1 } else { 2 },
            frames as u64,
            s.free_frames as u64,
            s.largest_run as u64,
        );
        // code 3 = 空闲段分布：a = ≥2 帧段数, b = ≥8 帧段数, c = ≥33 帧段数。
        diag::emit(
            Domain::Mm,
            3,
            s.runs_ge_2 as u64,
            s.runs_ge_8 as u64,
            s.runs_ge_33 as u64,
        );
        // code 4 = 记账脱节：a = 记账空闲帧, b = 位图扫描空闲帧。只有不
        // 相等时才发——"有内存却 OOM"的第一嫌疑就是记账/位图不一致。
        if s.scanned_free != s.free_frames {
            diag::emit(
                Domain::Mm,
                4,
                s.free_frames as u64,
                s.scanned_free as u64,
                0,
            );
        }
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
