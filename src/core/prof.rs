// src/core/prof.rs — 现场归因采样器（syscall 计数 / 耗时 / 调度 / 环形记录）。
//
// 用途：满核、缺页风暴、控制台卡死这类"没有崩溃信息"的问题，靠这里把
// 现场搬到串口。全部 hook 在 ENABLED=false 时是 inline 空操作，编译器整段
// 消除，零开销。
//
// 注意：开启后每 2s 打一批统计、每 8s 打 48 条 syscall 环形记录、每 32s
// 打一次进程/线程状态快照。串口是逐字节轮询的慢通道，长时间开启本身会
// 拖慢整机（实测能把测试拖到超时）——只在定向取证时开。

use crate::sync::SpinLock;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

pub const ENABLED: bool = false;

/// 分项开关：只留最小开销的一项，避免诊断本身改变时序把 bug 藏起来。
/// 环形记录要每次 syscall 取锁+读时钟，开销最大；统计 dump 每 2s 打几十行
/// 串口，也会显著放慢系统。定向取证时按需只开一项。
const RING_ON: bool = false;
const STATS_ON: bool = false;
const PST_ON: bool = true;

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

// 单次 syscall 最长耗时（"少而超长"的调用：卷扫描/块 I/O）。
static SLOW_MAX: AtomicU64 = AtomicU64::new(0);
static SLOW_NR: AtomicU64 = AtomicU64::new(0);
static SLOW_PID: AtomicU64 = AtomicU64::new(0);

// 空闲 halt 次数 / 调度次数 / 最近一次调度的 pid。
static IDLE_N: AtomicU64 = AtomicU64::new(0);
static SCHED_N: AtomicU64 = AtomicU64::new(0);
static SCHED_PID: AtomicU64 = AtomicU64::new(0);
static SCHED_TID: AtomicU64 = AtomicU64::new(0);
static LAST_NR: AtomicU64 = AtomicU64::new(0);
static LAST_NR_PID: AtomicU64 = AtomicU64::new(0);

/// 每 pid 的 syscall 计数（pid & 15 取模，仅用于"谁还活着"的判读）。
/// 每次 syscall 一次原子加，开销可忽略——比环形记录安全得多。
static PID_SYS: [AtomicU32; 16] = [const { AtomicU32::new(0) }; 16];

// ---------------------------------------------------------------------
// syscall 环形记录：最近 RING_LEN 次系统调用（pid/tid/nr/首参/时间）。
// 卡死时没人再调 syscall，环里就是"最后发生了什么"。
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
    let have = if total < RING_LEN { total } else { RING_LEN };
    let n = want.min(have);
    let now = crate::time::now_ns();
    crate::idt::serial_hex_line("[RING] entries=", total as u64);
    for k in 0..n {
        let idx = (total + RING_LEN - n + k) % RING_LEN;
        let e = snap[idx];
        crate::idt::serial_hex_line("[RING] age_ms=", now.saturating_sub(e.t_ns) / 1_000_000);
        crate::idt::serial_hex_line("[RING]   pid=", e.pid as u64);
        crate::idt::serial_hex_line("[RING]   tid=", e.tid as u64);
        crate::idt::serial_hex_line("[RING]   nr=", e.nr as u64);
        crate::idt::serial_hex_line("[RING]   a0=", e.a0);
    }
}

// ---------------------------------------------------------------------
// 入口 hook
// ---------------------------------------------------------------------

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
    // 每 pid 一次原子加（判读"谁还在跑"）。
    let pid = crate::percpu::current_pid() as usize;
    PID_SYS[pid & 15].fetch_add(1, Ordering::Relaxed);
}

#[inline]
pub fn syscall_ring(nr: u64, a0: u64) {
    if !ENABLED {
        return;
    }
    ring_push(nr, a0);
}

pub fn syscall_enter(nr: u64) -> u64 {
    if !ENABLED {
        return 0;
    }
    LAST_NR.store(nr, Ordering::Relaxed);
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

#[inline]
pub fn page_fault() {
    if !ENABLED {
        return;
    }
    PF_HITS.fetch_add(1, Ordering::Relaxed);
    PF_PID.store(crate::sched::current_pid() as u64, Ordering::Relaxed);
}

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
        SCHED_PID.store(crate::percpu::current_pid() as u64, Ordering::Relaxed);
        SCHED_TID.store(crate::percpu::current_tid() as u64, Ordering::Relaxed);
    }
}

// ---------------------------------------------------------------------
// tick 分段计时
// ---------------------------------------------------------------------

pub fn tick_begin() {
    if !ENABLED {
        return;
    }
    let now = crate::time::now_ns();
    TICK_T0.store(now, Ordering::Relaxed);
    TICK_LAST.store(now, Ordering::Relaxed);
}

pub fn tick_mark(idx: usize) {
    if !ENABLED || idx >= 3 {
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
    TICK_SUM[2].fetch_add(
        now.saturating_sub(TICK_LAST.load(Ordering::Relaxed)),
        Ordering::Relaxed,
    );
    let total = now.saturating_sub(TICK_T0.load(Ordering::Relaxed));
    TICK_TOTAL.fetch_add(total, Ordering::Relaxed);
    TICK_N.fetch_add(1, Ordering::Relaxed);
    if total > TICK_MAX.load(Ordering::Relaxed) {
        TICK_MAX.store(total, Ordering::Relaxed);
    }
}

// ---------------------------------------------------------------------
// 周期 dump（tick 尾部，每 2s 一个窗口）
// ---------------------------------------------------------------------

pub fn tick() {
    if !ENABLED || (!STATS_ON && !PST_ON && !RING_ON) {
        return;
    }
    let t = TICKS.fetch_add(1, Ordering::Relaxed);
    // PST 周期更长（32s）；统计/环形按 2s 窗口。
    let want_pst = PST_ON && t % 3200 == 3199;
    let want_stats = STATS_ON && t % 200 == 199;
    let want_ring = RING_ON && STATS_ON && t % 800 == 799;
    if !want_pst && !want_stats {
        return;
    }
    let id = DUMP_ID.fetch_add(1, Ordering::Relaxed);
    if !want_stats {
        // 只打 PST
        pst_dump();
        return;
    }
    crate::idt::serial_hex_line("[PROF] window=", id);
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
        crate::idt::serial_hex_line("[PROF] nr=", best as u64);
        crate::idt::serial_hex_line("[PROF]   cnt=", bestv);
        crate::idt::serial_hex_line("[PROF]   pid=", LAST_PID[best].load(Ordering::Relaxed));
        HITS[best].store(0, Ordering::Relaxed);
    }
    let pf = PF_HITS.swap(0, Ordering::Relaxed);
    if pf != 0 {
        crate::idt::serial_hex_line("[PROF] pf cnt=", pf);
        crate::idt::serial_hex_line("[PROF] pf pid=", PF_PID.load(Ordering::Relaxed));
    }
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

    let slow = SLOW_MAX.swap(0, Ordering::Relaxed);
    if slow != 0 {
        crate::idt::serial_hex_line("[PROF] slow_ns=", slow);
        crate::idt::serial_hex_line("[PROF] slow_nr=", SLOW_NR.load(Ordering::Relaxed));
        crate::idt::serial_hex_line("[PROF] slow_pid=", SLOW_PID.load(Ordering::Relaxed));
    }

    // 每 16 个窗口(32s)打一次进程/线程状态快照：卡死时直接看出目标线程是
    // Blocked(哪种 wait kind / 还有没有定时器) 还是 Runnable 没被调度。
    if id % 16 == 0 {
        pst_dump();
    }

    // 每 4 个窗口(8s)打一次 syscall 环形记录。
    if RING_ON && id % 4 == 0 {
        ring_dump(48);
    }
}

/// 定点取证：I/O 门等待超过 ~1s 时调用（只前 3 次）：打印持有者、当前线程
/// 与全部线程状态。**无周期性输出**，几乎不改变时序（这是卡死类问题取证
/// 的关键：周期性串口输出会把 bug 藏起来）。
pub fn stuck_gate_report(owner: u64) {
    static REPORTED: AtomicU64 = AtomicU64::new(0);
    let n = REPORTED.fetch_add(1, Ordering::Relaxed);
    if n >= 3 {
        return;
    }
    crate::idt::serial_hex_line("[STUCK] report=", n);
    crate::idt::serial_hex_line("[STUCK] owner=", owner);
    crate::idt::serial_hex_line(
        "[STUCK] me=",
        ((crate::percpu::current_pid() as u64) << 32) | crate::percpu::current_tid() as u64,
    );
    pst_dump();
}

/// 进程/线程状态快照：卡死时直接看出目标线程是 Blocked(哪种 wait kind /
/// 还有没有定时器) 还是 Runnable 没被调度。
fn pst_dump() {
    let now = crate::time::now_ns();
    // 每 pid 的 syscall 计数（自上次 dump 起）：判断"谁还活着/在重放"。
    for i in 0..16 {
        let c = PID_SYS[i].swap(0, Ordering::Relaxed);
        if c != 0 {
            crate::idt::serial_hex_line("[PSYS] slot=", i as u64);
            crate::idt::serial_hex_line("[PSYS]  count=", c as u64);
        }
    }
    // 就绪队列内容：区分"线程丢出队列"与"在队列里但没被选中"。
    crate::sched::rq_dump();
    // I/O 门持有者：gate 卡死取证的关键——"谁拿着门不放"。
    let owners = crate::blkcache::io_gate_owners();
    for (i, o) in owners.iter().enumerate() {
        if *o != 0 {
            crate::idt::serial_hex_line("[GATE] slot=", i as u64);
            crate::idt::serial_hex_line("[GATE]  owner=", *o);
        }
    }
    crate::process::try_with_table(|procs| {
        for p in procs.iter() {
            if matches!(p.state, crate::process::ProcState::Free) {
                continue;
            }
            for th in p.threads.iter() {
                if matches!(th.state, crate::process::ThreadState::Free) {
                    continue;
                }
                crate::idt::serial_hex_line("[PST] pid=", p.pid as u64);
                crate::idt::serial_hex_line("[PST]  tid=", th.tid as u64);
                crate::idt::serial_hex_line("[PST]  st=", th.state as u64);
                crate::idt::serial_hex_line("[PST]  kind=", th.ipc_wait_kind as u64);
                crate::idt::serial_hex_line("[PST]  wait_id=", th.ipc_wait_id as u64);
                crate::idt::serial_hex_line(
                    "[PST]  sleep_left_ms=",
                    th.sleep_until.saturating_sub(now) / 1_000_000,
                );
            }
        }
    });
}
