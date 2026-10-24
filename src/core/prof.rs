// src/core/prof.rs — 临时 syscall / 缺页采样器（单核满核归因用）。
//
// 目的：单核空闲时 CPU 被吃满，RIP 采样只能看到"内核在很多地方跑"，
// 无法指名道姓。这里在 syscall 入口按 nr 计数、并记下最近一次调用者 pid，
// 每 2 秒把 top 8 打到串口；缺页(top 3)同样统计。
//
// 诊断用完即删（或把 ENABLED 置 false 留作现场工具）。

use core::sync::atomic::{AtomicU64, Ordering};

use crate::sync::SpinLock;

/// 打开即采样（现场归因时置 true）。false 时所有 hook 都是 inline 空操作，
/// 编译器整段消除，零开销。**注意：开启后每 2s 会向串口打上百行（含
/// syscall 环形记录），串口是逐字节轮询的慢通道，长时间开启本身会拖慢整机
/// 甚至造成测试超时——只在定向取证时开。**
pub const ENABLED: bool = false;

// ---------------------------------------------------------------------
// syscall 环形记录（卡死取证）：最近 256 次系统调用，带 pid/tid/nr/首参。
// 卡死时（没人再调 syscall）环里就是"最后发生了什么"——比逐个假设快得多。
// ---------------------------------------------------------------------
const RING_LEN: usize = 256;

#[derive(Clone, Copy)]
struct RingEnt {
    pid: u32,
    tid: u32,
    nr: u32,
    a0: u64,
    t_ns: u64,
}

impl RingEnt {
    const fn zero() -> Self {
        RingEnt { pid: 0, tid: 0, nr: 0, a0: 0, t_ns: 0 }
    }
}

static RING: SpinLock<([RingEnt; RING_LEN], usize)> =
    SpinLock::new(([RingEnt::zero(); RING_LEN], 0));

fn ring_push(nr: u64, a0: u64) {
    let mut g = RING.lock();
    let idx = g.1 % RING_LEN;
    g.0[idx] = RingEnt {
        pid: crate::percpu::current_pid(),
        tid: crate::percpu::current_tid(),
        nr: (nr & 0xffff_ffff) as u32,
        a0,
        t_ns: crate::time::now_ns(),
    };
    g.1 = idx + 1;
}

/// 打印最近 `want` 条 syscall 记录（按时间顺序，附相对现在的毫秒数）。
fn ring_dump(want: usize) {
    let (snap, total) = {
        let g = RING.lock();
        let mut snap = [RingEnt::zero(); RING_LEN];
        snap.copy_from_slice(&g.0);
        (snap, g.1)
    };
    if total == 0 {
        return;
    }
    let n = want.min(if total < RING_LEN { total } else { RING_LEN });
    let now = crate::time::now_ns();
    crate::idt::serial_hex_line("[RING] entries=", total as u64);
    for k in 0..n {
        // 从最旧到最新
        let idx = (total + RING_LEN - n + k) % RING_LEN;
        let e = snap[idx];
        let age_ms = now.saturating_sub(e.t_ns) / 1_000_000;
        crate::idt::serial_hex_line("[RING] age_ms=", age_ms);
        crate::idt::serial_hex_line("[RING]   pid=", e.pid as u64);
        crate::idt::serial_hex_line("[RING]   tid=", e.tid as u64);
        crate::idt::serial_hex_line("[RING]   nr=", e.nr as u64);
        crate::idt::serial_hex_line("[RING]   a0=", e.a0);
    }
}

const MAXNR: usize = 512;

static HITS: [AtomicU64; MAXNR] = [const { AtomicU64::new(0) }; MAXNR];
static LAST_PID: [AtomicU64; MAXNR] = [const { AtomicU64::new(0) }; MAXNR];
static PF_HITS: AtomicU64 = AtomicU64::new(0);
static PF_PID: AtomicU64 = AtomicU64::new(0);
static TICKS: AtomicU64 = AtomicU64::new(0);
static DUMP_ID: AtomicU64 = AtomicU64::new(0);

// tick 分段计时（ns）：0=driver_tick 段，1=定时器堆+扫描段，2=尾部。
static TICK_T0: AtomicU64 = AtomicU64::new(0);
static TICK_LAST: AtomicU64 = AtomicU64::new(0);
static TICK_SUM: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
static TICK_MAX: AtomicU64 = AtomicU64::new(0);
static TICK_TOTAL: AtomicU64 = AtomicU64::new(0);
static TICK_N: AtomicU64 = AtomicU64::new(0);

// 单次 syscall 最长耗时（诊断"少而超长"的调用：卷扫描/块 I/O）
static SLOW_MAX: AtomicU64 = AtomicU64::new(0);
static SLOW_NR: AtomicU64 = AtomicU64::new(0);
static SLOW_PID: AtomicU64 = AtomicU64::new(0);

// 空闲 halt 次数 / 调度次数：区分"中断风暴"与"有线程一直可运行"
static IDLE_N: AtomicU64 = AtomicU64::new(0);
static SCHED_N: AtomicU64 = AtomicU64::new(0);
static SCHED_PID: AtomicU64 = AtomicU64::new(0);
static SCHED_TID: AtomicU64 = AtomicU64::new(0);
static LAST_NR: AtomicU64 = AtomicU64::new(0);
static LAST_NR_PID: AtomicU64 = AtomicU64::new(0);

#[inline]
pub fn idle_halt() {
    if ENABLED {
        IDLE_N.fetch_add(1, Ordering::Relaxed);
    }
}

#[inline]
pub fn sched_enter() {
    if ENABLED {
        SCHED_N.fetch_add(1, Ordering::Relaxed);
        // 廉价 percpu 读（不走进程表扫描）：1M/s 的频率下不能再用 current_pid()。
        SCHED_PID.store(crate::percpu::current_pid() as u64, Ordering::Relaxed);
        SCHED_TID.store(crate::percpu::current_tid() as u64, Ordering::Relaxed);
    }
}

pub fn syscall_enter(_nr: u64) -> u64 {
    if !ENABLED {
        return 0;
    }
    LAST_NR.store(_nr, Ordering::Relaxed);
    LAST_NR_PID.store(crate::percpu::current_pid() as u64, Ordering::Relaxed);
    crate::time::now_ns()
}

pub fn syscall_exit(nr: u64, t0: u64) {
    if !ENABLED || t0 == 0 {
        return;
    }
    let d = crate::time::now_ns().saturating_sub(t0);
    if d > SLOW_MAX.load(Ordering::Relaxed) {
        SLOW_MAX.store(d, Ordering::Relaxed);
        SLOW_NR.store(nr, Ordering::Relaxed);
        SLOW_PID.store(crate::sched::current_pid() as u64, Ordering::Relaxed);
    }
}

pub fn tick_begin() {
    if !ENABLED {
        return;
    }
    let now = crate::time::now_ns();
    TICK_T0.store(now, Ordering::Relaxed);
    TICK_LAST.store(now, Ordering::Relaxed);
}

pub fn tick_mark(idx: usize) {
    if !ENABLED {
        return;
    }
    if idx >= 3 {
        return;
    }
    let now = crate::time::now_ns();
    let last = TICK_LAST.swap(now, Ordering::Relaxed);
    TICK_SUM[idx].fetch_add(now.saturating_sub(last), Ordering::Relaxed);
}

pub fn tick_end() {
    if !ENABLED {
        return;
    }
    let now = crate::time::now_ns();
    let tail = now.saturating_sub(TICK_LAST.load(Ordering::Relaxed));
    TICK_SUM[2].fetch_add(tail, Ordering::Relaxed);
    let total = now.saturating_sub(TICK_T0.load(Ordering::Relaxed));
    TICK_TOTAL.fetch_add(total, Ordering::Relaxed);
    TICK_N.fetch_add(1, Ordering::Relaxed);
    if total > TICK_MAX.load(Ordering::Relaxed) {
        TICK_MAX.store(total, Ordering::Relaxed);
    }
}

#[inline]
pub fn syscall_hit(nr: u64) {
    if !ENABLED {
        return;
    }
    let n = nr as usize;
    if n >= MAXNR {
        return;
    }
    HITS[n].fetch_add(1, Ordering::Relaxed);
    LAST_PID[n].store(crate::sched::current_pid() as u64, Ordering::Relaxed);
}

/// 记录一次 syscall（环形取证）。与 syscall_hit 分开，避免热路径上多取锁；
/// 诊断期两者都开，开销可接受。
#[inline]
pub fn syscall_ring(nr: u64, a0: u64) {
    if !ENABLED {
        return;
    }
    ring_push(nr, a0);
}

#[inline]
pub fn page_fault() {
    if !ENABLED {
        return;
    }
    PF_HITS.fetch_add(1, Ordering::Relaxed);
    PF_PID.store(crate::sched::current_pid() as u64, Ordering::Relaxed);
}

/// 10ms tick 尾部调用；每 200 tick（2s）打一次 top 榜并清零。
pub fn tick() {
    if !ENABLED {
        return;
    }
    let t = TICKS.fetch_add(1, Ordering::Relaxed);
    if t % 200 != 199 {
        return;
    }
    let id = DUMP_ID.fetch_add(1, Ordering::Relaxed);
    crate::idt::serial_hex_line("[PROF] window=", id);
    // 找 top 8（每轮选最大值，简单且不占栈）
    let mut used = [false; MAXNR];
    for _ in 0..16 {
        let mut best = usize::MAX;
        let mut bestv = 0u64;
        for i in 0..MAXNR {
            if used[i] {
                continue;
            }
            let v = HITS[i].load(Ordering::Relaxed);
            if v > bestv {
                bestv = v;
                best = i;
            }
        }
        if best == usize::MAX || bestv == 0 {
            break;
        }
        used[best] = true;
        let pid = LAST_PID[best].load(Ordering::Relaxed);
        crate::idt::serial_hex_line("[PROF] nr=", best as u64);
        crate::idt::serial_hex_line("[PROF]   cnt=", bestv);
        crate::idt::serial_hex_line("[PROF]   pid=", pid);
        HITS[best].store(0, Ordering::Relaxed);
    }
    let pf = PF_HITS.swap(0, Ordering::Relaxed);
    if pf != 0 {
        crate::idt::serial_hex_line("[PROF] pf cnt=", pf);
        crate::idt::serial_hex_line("[PROF] pf pid=", PF_PID.load(Ordering::Relaxed));
    }
    // tick 分段：总耗时/段0(driver_tick)/段1(定时器堆+扫描)/段2(尾部)/最大
    let n = TICK_N.swap(0, Ordering::Relaxed);
    let total = TICK_TOTAL.swap(0, Ordering::Relaxed);
    let d0 = TICK_SUM[0].swap(0, Ordering::Relaxed);
    let d1 = TICK_SUM[1].swap(0, Ordering::Relaxed);
    let d2 = TICK_SUM[2].swap(0, Ordering::Relaxed);
    let mx = TICK_MAX.swap(0, Ordering::Relaxed);
    crate::idt::serial_hex_line("[PROF] tick n=", n);
    crate::idt::serial_hex_line("[PROF] tick total_ns=", total);
    crate::idt::serial_hex_line("[PROF] tick max_ns=", mx);
    crate::idt::serial_hex_line("[PROF] tick drv_ns=", d0);
    crate::idt::serial_hex_line("[PROF] tick tim_ns=", d1);
    crate::idt::serial_hex_line("[PROF] tick tail_ns=", d2);
    crate::idt::serial_hex_line("[PROF] idle_n=", IDLE_N.swap(0, Ordering::Relaxed));
    crate::idt::serial_hex_line("[PROF] sched_n=", SCHED_N.swap(0, Ordering::Relaxed));
    crate::idt::serial_hex_line("[PROF] sched_pid=", SCHED_PID.load(Ordering::Relaxed));
    crate::idt::serial_hex_line("[PROF] sched_tid=", SCHED_TID.load(Ordering::Relaxed));
    crate::idt::serial_hex_line("[PROF] last_nr=", LAST_NR.load(Ordering::Relaxed));
    crate::idt::serial_hex_line("[PROF] last_nr_pid=", LAST_NR_PID.load(Ordering::Relaxed));
    // 每 4 个窗口(8s)打一次 syscall 环形记录：卡死时这就是现场。
    if id % 4 == 0 {
        ring_dump(48);
    }
    let slow = SLOW_MAX.swap(0, Ordering::Relaxed);
    if slow != 0 {
        crate::idt::serial_hex_line("[PROF] slow_ns=", slow);
        crate::idt::serial_hex_line("[PROF] slow_nr=", SLOW_NR.load(Ordering::Relaxed));
        crate::idt::serial_hex_line("[PROF] slow_pid=", SLOW_PID.load(Ordering::Relaxed));
    }
}
