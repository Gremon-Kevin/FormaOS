// src/sched.rs — Preemptive round-robin scheduler
//
// The PIT fires IRQ0 at 100 Hz.  The IRQ0 handler (in idt.rs) calls
// sched::tick() on each interrupt.  Every QUANTUM ticks we call
// sched::schedule() to switch to the next runnable thread.
//
// Context switch (kernel threads only for now):
//   - On entry to IRQ0 the CPU has pushed EIP/CS/EFLAGS (and for ring-3
//     user tasks: also ESP/SS).
//   - We manually save/restore the general-purpose registers.
//
// User-mode transitions:
//   To jump into ring-3 the first time, sched::enter_user() uses iret
//   with ring-3 CS/SS to drop privilege.
//
// The kernel (PID 0) always remains in ring-0 and is never preempted out
// while running this scheduler code (it disables interrupts for the
// critical section).

use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

/// Total idle-hlt iterations across all CPUs (for /proc/stat).
static IDLE_TICKS: AtomicU64 = AtomicU64::new(0);
/// Total voluntary/involuntary context switches (for /proc/stat).
static CTX_SWITCHES: AtomicU64 = AtomicU64::new(0);

pub fn idle_ticks() -> u64 { IDLE_TICKS.load(Ordering::Relaxed) }
pub fn context_switches() -> u64 { CTX_SWITCHES.load(Ordering::Relaxed) }
pub fn incr_context_switch() { CTX_SWITCHES.fetch_add(1, Ordering::Relaxed); }
use crate::{gdt, process, time, vmm};
use core::cell::UnsafeCell;
use crate::sync::SpinLock;
use process::{FpuState, ProcState, ThreadState};

// -----------------------------------------------------------------------
// Per-CPU run queue (P2).
//
// The scheduler no longer scans the process table for the next runnable
// thread.  Each CPU owns a run queue of *user* threads; a thread is in the
// queue exactly while it is Runnable, leaves it when selected (Running) or
// blocked/exited, and re-enters when made Runnable again.  The queue is
// protected by interrupt-off on its owning CPU (per-CPU state, lock level 1
// in docs/CONCURRENCY.md): no lock is taken; single-core this is exact, and
// SMP only adds cross-CPU IPIs for wakeups (phase 4, documented).
//
// Shape: 8 priority bands (u8 priority >> 5), FIFO inside a band, one
// 64-bit mask of non-empty bands.  Selection is O(1): highest non-empty
// band at its head. Band 7 holds realtime/media priorities, so a single
// 64-bit compare selects them before anything else.
// -----------------------------------------------------------------------

const RUNQ_BANDS: usize = 8;
const RUNQ_CPUS: usize = 64;

struct RqItem {
    pid: u32,
    tid: u32,
    /// CFS：按 vruntime 排序选最小者；vruntime 增量按 nice/优先级加权。
    /// FIFO/RR：不按 vruntime 排序，FIFO 头先出；RR 按 QUANTUM 轮转。
    vruntime: u64,
    /// SCHED_DEADLINE：绝对截止时间（纳秒）。band 7 内按 deadline 升序排。
    /// 非 DEADLINE 线程此字段为 0，不参与 deadline 排序。
    deadline: u64,
}

struct RunQueue {
    mask: u64,
    count: u32,
    buckets: [Vec<RqItem>; RUNQ_BANDS],
}

impl RunQueue {
    const fn new() -> Self {
        RunQueue {
            mask: 0,
            count: 0,
            buckets: [
                Vec::new(),
                Vec::new(),
                Vec::new(),
                Vec::new(),
                Vec::new(),
                Vec::new(),
                Vec::new(),
                Vec::new(),
            ],
        }
    }

    /// Priority band: (prio >> 5) maps 0..=255 onto 0..=7.
    #[inline]
    fn band(prio: u8) -> usize {
        (prio >> 5) as usize
    }

    /// vruntime 归一化：新线程取当前 min_vruntime，避免饿死老线程。
    /// SCHED_OTHER 用 vruntime；FIFO/RR 不更新 vruntime（保持 0）。
    /// 唤醒的线程经 prio_boost 临时提优先级，衰减后归基线。
    /// 同一线程在一条就绪队列里最多一份。
    ///
    /// 重复条目会让两个核先后认领同一条线程（第二个只能丢弃），也会让
    /// 「出队 → 拒绝 → 入队」的空转被放大——现场就是 Sched 1/4/5 反复
    /// 自愈。入队是"提示"，去重后仍然以 `Thread.state` 为准。
    fn contains(&self, pid: u32, tid: u32) -> bool {
        (0..RUNQ_BANDS)
            .any(|b| self.buckets[b].iter().any(|it| it.pid == pid && it.tid == tid))
    }

    fn enqueue(&mut self, pid: u32, tid: u32, prio: u8, vruntime: u64) {
        if self.contains(pid, tid) {
            crate::diag::record(
                crate::diag::Domain::Sched,
                30,
                ((pid as u64) << 32) | tid as u64,
                prio as u64,
                vruntime,
            );
            return;
        }
        let b = Self::band(prio);
        let v = &mut self.buckets[b];
        // CFS：vruntime==0 时取 min_vruntime 作起点。
        // 同优先级按 vruntime 升序；vruntime 回绕用有符号差比较。
        // OTHER 唤醒提优先级避免惊群；RR/FIFO 唤醒插队首。
        // SCHED_DEADLINE (band 7)：按 vruntime（实际为 deadline 近似）升序。
        // 注意：不在 enqueue 内查 deadline 以避免 rq lock → proc table lock
        // 的锁序反转；deadline 值由调用方经 rq_enqueue_dl 传入。
        let vr = if vruntime == 0 { current_min_vruntime() } else { vruntime };
        let pos = v.partition_point(|x| x.vruntime <= vr);
        v.insert(pos, RqItem { pid, tid, vruntime: vr, deadline: 0 });
        self.mask |= 1u64 << b;
        self.count += 1;
    }

    /// O(1) 出队：按 band 取最高优先级就绪线程。
    fn dequeue_highest(&mut self) -> Option<(u32, u32)> {
        if self.mask == 0 {
            return None;
        }
        let b = (63 - self.mask.leading_zeros()) as usize;
        let item = self.buckets[b].remove(0);
        if self.buckets[b].is_empty() {
            self.mask &= !(1u64 << b);
        }
        self.count -= 1;
        Some((item.pid, item.tid))
    }

    /// P4.5 steal：从最忙核偷一个就绪线程到本核，按 band 优先级选。
    /// 偷窃跨核迁移线程，更新 last_cpu 与亲和；目标核 idle 则 IPI 唤醒。
    fn dequeue_highest_band(&mut self) -> Option<(u32, u32, usize, u64)> {
        if self.mask == 0 {
            return None;
        }
        let b = (63 - self.mask.leading_zeros()) as usize;
        let item = self.buckets[b].remove(0);
        if self.buckets[b].is_empty() {
            self.mask &= !(1u64 << b);
        }
        self.count -= 1;
        Some((item.pid, item.tid, b, item.vruntime))
    }

    /// P4.5 steal 实现（见上）。
    fn enqueue_band(&mut self, pid: u32, tid: u32, band: usize, vruntime: u64) {
        if self.contains(pid, tid) {
            return;
        }
        let v = &mut self.buckets[band];
        let vr = if vruntime == 0 { current_min_vruntime() } else { vruntime };
        let pos = v.partition_point(|x| x.vruntime <= vr);
        v.insert(pos, RqItem { pid, tid, vruntime: vr, deadline: 0 });
        self.mask |= 1u64 << band;
        self.count += 1;
    }

    /// S1 (SCHED_FIFO): same-priority FIFO preempted by a higher band returns
    /// to the head of its band (POSIX: FIFO threads keep their order).
    fn enqueue_front(&mut self, pid: u32, tid: u32, prio: u8, vruntime: u64) {
        if self.contains(pid, tid) {
            return;
        }
        let b = Self::band(prio);
        self.buckets[b].insert(0, RqItem { pid, tid, vruntime: 0, deadline: 0 });
        self.mask |= 1u64 << b;
        self.count += 1;
    }

    /// Highest non-empty band (None when empty). S1 FIFO hold uses band
    /// granularity as a "higher priority ready?" approximation.
    fn highest_band(&self) -> Option<usize> {
        if self.mask == 0 {
            return None;
        }
        Some((63 - self.mask.leading_zeros()) as usize)
    }

    /// Remove a specific thread (block/exit). Order inside a band is not
    /// observable, so swap_remove is fine.
    fn remove(&mut self, pid: u32, tid: u32) -> bool {
        for b in 0..RUNQ_BANDS {
            let v = &mut self.buckets[b];
            if let Some(i) = v.iter().position(|it| it.pid == pid && it.tid == tid) {
                // 必须保序删除:带内是 FIFO,且入队用 partition_point 按
                // vruntime 二分插入(要求有序)。swap_remove 会把队尾提到
                // 洞上,同时破坏 FIFO 与 vruntime 排序。
                v.remove(i);
                if v.is_empty() {
                    self.mask &= !(1u64 << b);
                }
                self.count -= 1;
                return true;
            }
        }
        false
    }
}

struct RunQueueCell {
    lock: core::sync::atomic::AtomicBool,
    q: UnsafeCell<RunQueue>,
}
unsafe impl Sync for RunQueueCell {}

static RUNQUEUES: [RunQueueCell; RUNQ_CPUS] = [const {
    RunQueueCell {
        lock: core::sync::atomic::AtomicBool::new(false),
        q: UnsafeCell::new(RunQueue::new()),
    }
}; RUNQ_CPUS];

    /// irq-safe：唤醒路径关中断保护，避免与 IRQ0 tick 竞争就绪队列。
    /// 唤醒必入队目标核 + 跨核 IPI（idle 核 hlt 才能被打断）。
fn with_rq<T>(cpu: u32, f: impl FnOnce(&mut RunQueue) -> T) -> T {
    let flags = irq_save_cli();
    let cell = &RUNQUEUES[cpu as usize];
    while cell.lock.swap(true, core::sync::atomic::Ordering::Acquire) {
        core::hint::spin_loop();
    }
    let r = f(unsafe { &mut *cell.q.get() });
    cell.lock.store(false, core::sync::atomic::Ordering::Release);
    irq_restore(flags);
    r
}

/// 非阻塞版 `with_rq`：拿不到就返回 None。
///
/// 定时器 IRQ（`tick`）里**绝不能阻塞**在任何锁上：被打断的线程可能正持着
/// 那把锁，而它要等 IRQ 返回才可能放锁 —— 立刻互锁。`with_rq` 用 cli 保护
/// 自己核的持有窗口，所以跨核等待通常很短；但"很短"在启动期会被高频 tick
/// 放大成整机停摆（0005 §12.11.11 现场：`[SCHED]` 快照打完最后一行后卡住）。
/// 诊断路径拿不到就跳过，比卡住整机好。
fn try_with_rq<T>(cpu: u32, f: impl FnOnce(&mut RunQueue) -> T) -> Option<T> {
    let flags = irq_save_cli();
    let cell = &RUNQUEUES[cpu as usize];
    if cell
        .lock
        .compare_exchange(
            false,
            true,
            core::sync::atomic::Ordering::Acquire,
            core::sync::atomic::Ordering::Relaxed,
        )
        .is_err()
    {
        irq_restore(flags);
        return None;
    }
    let r = f(unsafe { &mut *cell.q.get() });
    cell.lock.store(false, core::sync::atomic::Ordering::Release);
    irq_restore(flags);
    Some(r)
}

/// Make (pid, tid) runnable on this CPU (effective priority at enqueue).
pub(crate) fn rq_enqueue(pid: u32, tid: u32, prio: u8, vruntime: u64) {
    with_rq(crate::percpu::cpu_id(), |q| q.enqueue(pid, tid, prio, vruntime));
}

    /// S1: FIFO 抢占：唤醒的 FIFO 线程立即抢占当前，不入队直接切。
    /// vruntime 在切出时更新；OTHER 不抢占同优先级，等时间片。
pub(crate) fn rq_enqueue_front(pid: u32, tid: u32, prio: u8) {
    with_rq(crate::percpu::cpu_id(), |q| q.enqueue_front(pid, tid, prio, 0));
}

pub(crate) fn rq_enqueue_on(cpu: u32, pid: u32, tid: u32, prio: u8, vruntime: u64) {
    with_rq(cpu, |q| q.enqueue(pid, tid, prio, vruntime));
}

/// 取证：打印每核就绪队列（band → 条目 pid/tid）与计数。
/// 用来区分"线程丢出队列"与"在队列里但没被选中"。
pub fn rq_dump() {
    for cpu in 0..RUNQ_CPUS {
        let (mask, count, vals) = with_rq(cpu as u32, |q| {
            let mut v: [(u32, u32, usize); 8] = [(0, 0, 0); 8];
            let mut n = 0usize;
            for b in 0..RUNQ_BANDS {
                for it in q.buckets[b].iter() {
                    if n < 8 {
                        v[n] = (it.pid, it.tid, b);
                        n += 1;
                    }
                }
            }
            (q.mask, q.count, (v, n))
        });
        if count == 0 {
            continue;
        }
        crate::idt::serial_hex_line("[RQ] cpu=", cpu as u64);
        crate::idt::serial_hex_line("[RQ]  count=", count as u64);
        crate::idt::serial_hex_line("[RQ]  mask=", mask);
        for (pid, tid, b) in vals.0.iter().take(vals.1) {
            crate::idt::serial_hex_line("[RQ]   band=", *b as u64);
            crate::idt::serial_hex_line("[RQ]    pid=", *pid as u64);
            crate::idt::serial_hex_line("[RQ]    tid=", *tid as u64);
        }
    }
}

/// Enqueue with explicit deadline (for SCHED_DEADLINE threads).
/// Caller must already hold the process table lock (to read deadline safely).
pub(crate) fn rq_enqueue_dl(pid: u32, tid: u32, prio: u8, vruntime: u64, deadline: u64) {
    with_rq(crate::percpu::cpu_id(), |q| {
        let b = RunQueue::band(prio);
        let v = &mut q.buckets[b];
        let vr = if vruntime == 0 { current_min_vruntime() } else { vruntime };
        // band 7: 按 deadline 升序插入（deadline=0 排在最前）。
        let pos = v.partition_point(|x| x.deadline == 0 || (deadline != 0 && x.deadline <= deadline));
        v.insert(pos, RqItem { pid, tid, vruntime: vr, deadline });
        q.mask |= 1u64 << b;
        q.count += 1;
    });
}

/// Enqueue on a specific CPU with explicit deadline (for SCHED_DEADLINE).
pub(crate) fn rq_enqueue_dl_on(cpu: u32, pid: u32, tid: u32, prio: u8, vruntime: u64, deadline: u64) {
    with_rq(cpu, |q| {
        let b = RunQueue::band(prio);
        let v = &mut q.buckets[b];
        let vr = if vruntime == 0 { current_min_vruntime() } else { vruntime };
        let pos = v.partition_point(|x| x.deadline == 0 || (deadline != 0 && x.deadline <= deadline));
        v.insert(pos, RqItem { pid, tid, vruntime: vr, deadline });
        q.mask |= 1u64 << b;
        q.count += 1;
    });
}

pub(crate) fn rq_count_current() -> u32 {
    /// spawn：新线程入队，默认优先级 128，唤醒亲和按 last_cpu。
    with_rq(crate::percpu::cpu_id(), |q| q.count)
}

    /// P6：tickless，BSP 的 LAPIC one-shot 到期后在此重装。
#[inline]
pub fn affinity_ok(aff: u64, cpu: u32) -> bool {
    aff == 0 || ((aff >> cpu) & 1) == 1
}

    /// P6：见上，AP 由 IPI 唤醒后同样重装 one-shot。
    /// `fallback`：LAPIC 不可用时降级到 PIT 固定 tick。
#[inline]
pub fn first_affine_cpu(aff: u64, fallback: u32) -> u32 {
    if aff != 0 {
        for c in 0..crate::smp::online_cpus() {
            if (aff >> c) & 1 == 1 {
                return c;
            }
        }
    }
    fallback
}

pub(crate) fn rq_enqueue_balance(pid: u32, tid: u32, prio: u8, vruntime: u64) -> u32 {
    let me = crate::percpu::cpu_id();
    let mut best = me;
    let mut best_count = u32::MAX;
    // P4.5：只扫在线核（..online_cpus），未上线核永远无人调度。
    for c in 0..crate::smp::online_cpus() {
        let n = with_rq(c, |q| q.count);
        if n < best_count {
            best_count = n;
            best = c;
        }
    }
    rq_enqueue_on(best, pid, tid, prio, vruntime);
    if best != me {
        crate::apic::send_ipi(best as u8);
    }
    best
}

/// Pop the highest-priority runnable thread off this CPU's queue.
fn rq_dequeue_highest() -> Option<(u32, u32)> {
    with_rq(crate::percpu::cpu_id(), |q| q.dequeue_highest())
}

/// Pop the highest-priority runnable thread together with its band and
/// vruntime, so callers can re-enqueue it in place (rather than losing it)
/// when a taken thread turns out not to be runnable.
fn rq_dequeue_highest_band() -> Option<(u32, u32, usize, u64)> {
    with_rq(crate::percpu::cpu_id(), |q| q.dequeue_highest_band())
}

/// Remove (pid, tid) from this CPU's queue (block/exit). Idempotent.
pub(crate) fn rq_remove(pid: u32, tid: u32) -> bool {
    with_rq(crate::percpu::cpu_id(), |q| q.remove(pid, tid))
}

/// Remove (pid, tid) from every online CPU's queue. Used by fork: spawn 宸?
/// 把子进程入队。最核心（可能跨核），fork 需在子进程完全初始化前把
/// 它从所有核摈除，避免另一核调度到半初始化子进程（带未复制/kstack 未设）。
pub(crate) fn rq_remove_all(pid: u32, tid: u32) -> bool {
    // 2026-10-28：不再从就绪队列里摘条目——队列条目只是「可能可运行」的
    // 提示，`Thread.state` 才是权威。
    //
    // 旧实现被用在「持表锁把线程置 Blocked → 放锁 → rq_remove_all」之间。
    // 这个窗口里另一个核可以完成唤醒（置 Runnable + 入队），随后这里的出队
    // 把刚入队的条目删掉：线程停在 Runnable 却不在任何队列，永远不会再被
    // 调度。启动期实测 pid 2/3/4/5 同时卡在该状态（Runnable、kstack_rsp 已
    // 保存、但四个核的队列里一个都没有），登录提示符因此永不出现。
    //
    // 现在出队方（next_runnable / yield_current / idle）一律以状态为准：
    // Blocked/Exited 的残留条目在出队时 O(1) 丢弃，重复条目由认领（claim）
    // 去重。唤醒与阻塞之间不再有「谁先谁后」的窗口。
    let _ = (pid, tid);
    false
}

#[repr(C)]
#[derive(Clone, Copy)]
struct KernelContext {
    rsp: u64,
    rip: u64,
    rbp: u64,
    rbx: u64,
    r12: u64,    r13: u64,
    r14: u64,
    r15: u64,
}

impl KernelContext {
    const fn empty() -> Self {
        Self { rsp: 0, rip: 0, rbp: 0, rbx: 0, r12: 0, r13: 0, r14: 0, r15: 0 }
    }
}

core::arch::global_asm!(
    ".global sched_kernel_switch",
    "sched_kernel_switch:",
    "mov [rdi+0], rsp",
    "lea rax, [rip + .Lsched_kernel_resume]",
    "mov [rdi+8], rax",
    "mov [rdi+16], rbp",
    "mov [rdi+24], rbx",
    "mov [rdi+32], r12",
    "mov [rdi+40], r13",
    "mov [rdi+48], r14",
    "mov [rdi+56], r15",
    "mov rsp, [rsi+0]",
    "mov rbp, [rsi+16]",
    "mov rbx, [rsi+24]",
    "mov r12, [rsi+32]",
    "mov r13, [rsi+40]",
    "mov r14, [rsi+48]",
    "mov r15, [rsi+56]",
    "jmp [rsi+8]",
    ".Lsched_kernel_resume:",
    "ret",
);

extern "C" {
    fn sched_kernel_switch(from: *mut KernelContext, to: *const KernelContext);
}

static mut WORKER_BOOTSTRAP: KernelContext = KernelContext::empty();
static mut WORKER_CONTEXT: KernelContext = KernelContext::empty();
static mut WORKER_STACK_PHYS: u64 = 0;

pub extern "C" fn kernel_worker_return() -> ! {
    unsafe { sched_kernel_switch(&raw mut WORKER_CONTEXT, &raw const WORKER_BOOTSTRAP); }
    loop { unsafe { core::arch::asm!("cli", "hlt", options(nomem, nostack)); } }
}

/// Run one kernel-only bootstrap worker on an independent stack.  The worker
/// never receives a synthetic user iret frame; it returns through the saved
/// kernel context and the caller resumes on its original bootstrap stack.
pub fn run_kernel_worker(entry: extern "C" fn() -> ()) -> Result<(), ()> {
    let phys = crate::pmm::alloc_kind(crate::pmm::FrameKind::Contig(process::KSTACK_FRAMES)).ok_or(())?;
    crate::pmm::kstack_mark(phys, process::KSTACK_FRAMES);
    let top = crate::vmm::phys_win(phys) as u64 + process::KSTACK_FRAMES as u64 * 4096;
    unsafe {
        WORKER_STACK_PHYS = phys;
        WORKER_CONTEXT = KernelContext {
            rsp: top - 8,
            rip: entry as usize as u64,
            ..KernelContext::empty()
        };
        *((top - 8) as *mut u64) = 0;
        sched_kernel_switch(&raw mut WORKER_BOOTSTRAP, &raw const WORKER_CONTEXT);
        crate::pmm::kstack_unmark(WORKER_STACK_PHYS, process::KSTACK_FRAMES);
        crate::pmm::free_frames(WORKER_STACK_PHYS, process::KSTACK_FRAMES);
        WORKER_STACK_PHYS = 0;
    }
    Ok(())
}

// -----------------------------------------------------------------------
// Scheduler constants
// -----------------------------------------------------------------------
pub const QUANTUM: u64 = 2; // ticks between preemptions (20 ms @ 100 Hz)

    /// CFS：选 vruntime 最小的就绪线程。
    /// 同优先级按入队顺序；跨 band 高优先级先。
static MIN_VRUNTIME: core::sync::atomic::AtomicU64 =
    core::sync::atomic::AtomicU64::new(0);

pub fn current_min_vruntime() -> u64 {
    MIN_VRUNTIME.load(core::sync::atomic::Ordering::Relaxed)
}

fn note_vruntime(v: u64) {
    // 单调不减下限(存量修复:原 fetch_min 从初始 0 起恒为 0——新线程
    // 拿 vr=0 插队首可饿死同 band 老线程,CFS 公平性度量整体失效)。
    // 语义近似 CFS 的 min_vruntime 下限:只升不降,新线程/唤醒线程从
    // 观测到的最大累计运行量起步,不可能抢在老线程前面。
    MIN_VRUNTIME.fetch_max(v, core::sync::atomic::Ordering::Relaxed);
}

// S1: POSIX scheduling classes (values match Linux SCHED_*).
pub const SCHED_OTHER: u8 = 0;
pub const SCHED_FIFO: u8 = 1;
pub const SCHED_RR: u8 = 2;
pub const SCHED_DEADLINE: u8 = 3;
pub const SCHED_SPORADIC: u8 = 4;

/// 查询线程的 deadline（纳秒）。0 = 非 DEADLINE 线程。
fn deadline_of(pid: u32, tid: u32) -> u64 {
    process::with_table(|procs| {
        procs.iter()
            .find(|p| p.pid == pid)
            .and_then(|p| p.threads.iter().find(|t| t.tid == tid))
            .filter(|t| t.deadline_active)
            .map(|t| t.deadline_ns)
            .unwrap_or(0)
    })
}
    // P5 负载均衡：周期检查（不等 idle、不等 spawn），本核就绪数
    // 显著少于最忙核时，从最忙核迁移一个最高优先级线程。
const BALANCE_PERIOD: u64 = 25; // 25 tick = 250 ms
const BALANCE_THRESHOLD: u32 = 2;

static BALANCE_TICKS: [core::sync::atomic::AtomicU64; 64] =
    [const { core::sync::atomic::AtomicU64::new(0) }; 64];

fn balance_tick(period: u64) -> bool {
    let me = crate::percpu::cpu_id() as usize;
    let next = BALANCE_TICKS[me].fetch_add(1, core::sync::atomic::Ordering::Relaxed) + 1;
    if next >= period {
        BALANCE_TICKS[me].store(0, core::sync::atomic::Ordering::Relaxed);
        true
    } else {
        false
    }
}

// -----------------------------------------------------------------------
// Current running task
// -----------------------------------------------------------------------
pub fn current_pid() -> u32 {
    crate::percpu::current_pid()
}
pub fn current_tid() -> u32 {
    crate::percpu::current_tid()
}

/// 有界等待完成槽：clock_nanosleep 与有界 poll 都由 timer/signal 结算。
fn is_timed_pending(t: &process::Thread) -> bool {
    if t.pending_completion == 0 {
        return false;
    }
    matches!(
        crate::completion::kind(t.pending_completion),
        crate::completion::KIND_CLOCK_SLEEP
            | crate::completion::KIND_POLL
            | crate::completion::KIND_PORT_WAIT
    )
}

fn complete_pending(t: &mut process::Thread, result: i64) {
    if is_timed_pending(t) {
        crate::completion::complete(t.pending_completion, result);
    }
}

/// V8：调度出口结算 clock_nanosleep 完成槽。
/// 返回 false 表示“未完成且未到点”：线程必须继续 Blocked，等 timer/信号。
///
/// `deliverable` 是进程上"未被屏蔽的待投递信号"位图。端口读等待（READ
/// 完成槽）被信号唤醒时必须**结束本次读**（返回 EINTR）而不是塞回
/// Blocked：否则信号处理要一直拖到端口下一次有数据，用户态的 trap 动作
/// 永远不执行（现场：`kill -USR1 $$` 的 `GOT-USR1` 永不出现，直到下一次
/// 按键）。
fn settle_pending(t: &mut process::Thread, pid: u32, deliverable: u64) -> bool {
    if t.pending_completion == 0 {
        return true;
    }
    let token = t.pending_completion;
    let kind = crate::completion::kind(token);
    if kind == crate::completion::KIND_PORT_READ {
        if let Some(result) = crate::completion::try_take(token) {
            if t.kstack_rsp != 0 {
                unsafe {
                    (*(t.kstack_rsp as *mut crate::idt::TrapFrame)).rax = result as u64;
                }
            }
            t.pending_completion = 0;
            t.sleep_until = 0;
            t.nanosleep_deadline_ns = 0;
            t.ipc_wait_kind = 0;
            t.ipc_wait_id = 0;
            crate::completion::free(token);
            return true;
        }
        if deliverable != 0 {
            if t.kstack_rsp != 0 {
                unsafe {
                    (*(t.kstack_rsp as *mut crate::idt::TrapFrame)).rax =
                        crate::syscall::EINTR as u64;
                }
            }
            t.pending_completion = 0;
            t.sleep_until = 0;
            t.nanosleep_deadline_ns = 0;
            t.ipc_wait_kind = 0;
            t.ipc_wait_id = 0;
            crate::completion::free(token);
            return true;
        }
        t.state = ThreadState::Blocked;
        clear_owner(t, pid, 1);
        return false;
    }
    // 限时端口等待：定时器到期（结果 0）直接返回 EAGAIN，**不重放**；消息
    // 到达（无结果）退回 RIP 让 syscall 重放一次去取消息；信号给 EINTR。
    if kind == crate::completion::KIND_PORT_WAIT {
        if let Some(result) = crate::completion::try_take(token) {
            if t.kstack_rsp != 0 {
                unsafe {
                    (*(t.kstack_rsp as *mut crate::idt::TrapFrame)).rax =
                        if result == 0 { crate::syscall::EAGAIN as u64 } else { result as u64 };
                }
            }
        } else if deliverable != 0 {
            if t.kstack_rsp != 0 {
                unsafe {
                    (*(t.kstack_rsp as *mut crate::idt::TrapFrame)).rax =
                        crate::syscall::EINTR as u64;
                }
            }
        } else if t.kstack_rsp != 0 {
            unsafe {
                let fr = t.kstack_rsp as *mut crate::idt::TrapFrame;
                if (*fr).cs == crate::gdt::USER_CODE_SEL as u64 {
                    (*fr).rip = (*fr).rip.wrapping_sub(2);
                }
            }
        }
        t.pending_completion = 0;
        t.sleep_until = 0;
        t.nanosleep_deadline_ns = 0;
        t.ipc_wait_kind = 0;
        t.ipc_wait_id = 0;
        crate::completion::free(token);
        return true;
    }
    if kind == crate::completion::KIND_POLL {
        if let Some(result) = crate::completion::try_take(token) {
            // 超时/信号：直接以结果返回用户态（不重放）。
            if t.kstack_rsp != 0 {
                unsafe {
                    (*(t.kstack_rsp as *mut crate::idt::TrapFrame)).rax = result as u64;
                }
            }
            t.poll_deadline_ns = 0;
        } else if t.kstack_rsp != 0 {
            // 就绪唤醒：把用户 RIP 退回 syscall 指令，重放整条 poll 重新
            // 扫描 pollfd（readiness 不是单值结果，必须重扫）。
            unsafe {
                let fr = t.kstack_rsp as *mut crate::idt::TrapFrame;
                if (*fr).cs == crate::gdt::USER_CODE_SEL as u64 {
                    (*fr).rip = (*fr).rip.wrapping_sub(2);
                }
            }
        }
        t.pending_completion = 0;
        t.sleep_until = 0;
        t.nanosleep_deadline_ns = 0;
        t.ipc_wait_kind = 0;
        t.ipc_wait_id = 0;
        crate::completion::free(token);
        return true;
    }
    if kind != crate::completion::KIND_CLOCK_SLEEP {
        t.pending_completion = 0;
        crate::completion::free(token);
        return true;
    }
    if crate::completion::try_take(token).is_none() {
        if crate::time::now_ns() < t.sleep_until {
            t.state = ThreadState::Blocked;
            clear_owner(t, pid, 2);
            return false;
        }
        // 定时器落账丢失的兜底：到点直接补 0。
        crate::completion::complete(token, 0);
    }
    if let Some(result) = crate::completion::try_take(token) {
        if t.kstack_rsp != 0 {
            unsafe {
                (*(t.kstack_rsp as *mut crate::idt::TrapFrame)).rax = result as u64;
            }
        }
    }
    t.pending_completion = 0;
    t.sleep_until = 0;
    t.nanosleep_deadline_ns = 0;
    crate::completion::free(token);
    true
}

fn set_current(pid: u32, tid: u32) {    // 不变量：同一个线程绝不能同时是两个核的 `current`。一旦成立，两个核
    // 就共用同一条内核栈，trap 帧互相覆盖 → iretq 弹野 RIP（0x8001）。
    // 这是唯一能把“双核共栈”在发生当场抓住的判据（崩溃 dump 只是事后）。
    if pid != 0 {
        let me = crate::percpu::cpu_id();
        for c in 0..crate::gdt::MAX_CPUS {
            if c as u32 == me {
                continue;
            }
            if crate::percpu::current_task_of(c as u32) == (pid, tid) {
                static N: core::sync::atomic::AtomicU32 =
                    core::sync::atomic::AtomicU32::new(0);
                if N.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 8 {
                    crate::idt::serial_line("[SCHED] DOUBLE-CURRENT: same thread on two cpus");
                    crate::idt::serial_hex_line("[SCHED] pid|tid=", packed_tid(pid, tid));
                    crate::idt::serial_hex_line(
                        "[SCHED] me|cpu=",
                        ((me as u64) << 8) | c as u64,
                    );
                }
            }
        }
    }
    crate::percpu::set_current_task(pid, tid);
    // V8：把目标进程凭据发布到本核缓存（PROCS 忙时跳过；reader 会回退）。
    if pid != 0 {
        if let Some(Some(creds)) = crate::process::try_with_table(|procs| {
            procs.iter().find(|p| p.pid == pid).map(|p| p.creds)
        }) {
            crate::percpu::publish_creds(pid, creds);
        }
    }
}

// -----------------------------------------------------------------------
// Tick counter for quantum management
// -----------------------------------------------------------------------
// -----------------------------------------------------------------------
    // Watchdog：监测 tick 间隔，若超过阈值（中断被关太久）累计 strike。
    // 数据源：当前运行线程的 CPU runtime 统计。
    // strike 达上限则 panic（soft lockup）。
    // 用 APIC + NMI watchdog 双保险（P-4）。
const WATCHDOG_MAX_GAP: u64 = 5; // >50ms tick 间隔即视为 stall
const WATCHDOG_PANIC_AFTER: u32 = 3;

static WATCHDOG_LAST_TICK: core::sync::atomic::AtomicU64 =
    core::sync::atomic::AtomicU64::new(0);
static WATCHDOG_STRIKES: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(0);

/// 输入/控制台活性取证的**总开关**（默认关：修好后不再每 5 s 刷串口）。
/// 复现"登录静默/控制台停摆"时改成 true，即可拿到 ticks/mono/apic_cur/
/// uart/线程状态/ISR 自愈计数的一整条时间线。
const DIAG_INPUT_LIVENESS: bool = false;

/// 输入/控制台活性取证（每 500 次 tick 一次；最多 24 次 ≈ 120 s）。
///
/// B 类静默（提示符已进 pty、串口不出字）的判据就是四个时间量一起看：
///   - `rdtsc`/`mono_ms` 涨、`ticks` 不涨 → `time::tick()` 的 5 ms 节流；
///   - 三者都不涨 → one-shot 没重臂 / 该核停摆；
///   - `ticks` 涨、tty 仍不醒 → 唤醒或输出路径。
/// 另配 `uart push|pop`（字节到底进没进内核）与每线程 `in_rq`（是否丢出队列）。
fn dbg_input_liveness(call_n: u64) {
    let tks = time::ticks();
    let mono_ms = time::now_ns() / 1_000_000;
    let cur = crate::apic::timer_current() as u64;
    let pushed = crate::driver::uartchan::UART_PUSHED.load(Ordering::Relaxed);
    let popped = crate::driver::uartchan::UART_POPPED.load(Ordering::Relaxed);
    crate::idt::serial_hex_line("[DBG] n|ticks=", (call_n << 32) | (tks & 0xffff_ffff));
    crate::idt::serial_hex_line("[DBG] mono_ms=", mono_ms);
    crate::idt::serial_hex_line("[DBG] apic_cur=", cur);
    crate::idt::serial_hex_line("[DBG] uart p|p=", (pushed << 32) | (popped & 0xffff_ffff));
    {
        let mut inh = 0u64;
        for c in 0..crate::gdt::MAX_CPUS {
            if crate::apic::TIMER_IN_HANDLER[c].load(Ordering::Relaxed) {
                inh |= 1 << c;
            }
        }
        crate::idt::serial_hex_line("[DBG] tmr in_handler=", inh);
        for c in 0..crate::gdt::MAX_CPUS.min(8) {
            let en = crate::apic::TIMER_ENTER[c].load(Ordering::Relaxed);
            let ex = crate::apic::TIMER_EXIT[c].load(Ordering::Relaxed);
            crate::idt::serial_hex_line(
                "[DBG] tmr en|ex=",
                ((c as u64) << 48) | ((en & 0xffff) << 24) | ((ex & 0xffff) << 8),
            );
            // 该核 tick() 停在哪个阶段（0=不在 tick）。en>ex 且 stage!=0 就是
            // "进了 tick 没出来"，stage 直接指认卡点（§12.72）。
            crate::idt::serial_hex_line(
                "[DBG] tick_stage=",
                ((c as u64) << 32) | TICK_STAGE[c].load(Ordering::Relaxed),
            );
        }
    }
    let _ = process::try_with_table(|procs| {
        for p in procs.iter() {
            if !p.is_alive() {
                continue;
            }
            let n = (p.name_len as usize).min(p.name.len());
            let name = &p.name[..n];
            if !(name == b"tty"
                || name == b"login"
                || name == b"sh"
                || name == b"sysmgr"
                || name == b"init")
            {
                continue;
            }
            for t in p.threads.iter() {
                if !t.is_alive() {
                    continue;
                }
                crate::idt::serial_hex_line("[DBG] pid|tid=", packed_tid(p.pid, t.tid));
                crate::idt::serial_hex_line(
                    "[DBG] st|own|kind|inw=",
                    (t.state as u8 as u64)
                        | ((t.owner_cpu as u64) << 8)
                        | ((t.ipc_wait_kind as u64) << 16)
                        | ((t.stdin_waiting as u64) << 24),
                );
                crate::idt::serial_hex_line(
                    "[DBG] sleep_left_ms=",
                    t.sleep_until.saturating_sub(time::now_ns()) / 1_000_000,
                );
                let mut inrq = 0u64;
                for c in 0..crate::gdt::MAX_CPUS {
                    let hit = try_with_rq(c as u32, |q| {
                        (0..RUNQ_BANDS).any(|b| {
                            q.buckets[b].iter().any(|it| it.pid == p.pid && it.tid == t.tid)
                        })
                    });
                    if hit == Some(true) {
                        inrq |= 1 << c;
                    }
                }
                crate::idt::serial_hex_line("[DBG] in_rq=", inrq);
            }
        }
        // 控制台 pty（slot 0）两端水位：master 可读 = shell/login 的输出
        // 没被 tty 取走；slave 可读 = tty 投给 shell 的输入没被读走。
        crate::idt::serial_hex_line(
            "[DBG] pty m|s=",
            ((crate::pty::pty_master_available(0) as u64) << 32)
                | (crate::pty::pty_slave_available(0) as u64 & 0xffff_ffff),
        );
        // 长时间没被调度的线程（0005 §12.64）：上面的名字过滤只覆盖服务进程，
        // 测试程序/新服务会被漏掉——而"等一个没有兜底超时的唤醒"正是偶发
        // 挂起的主角。不再按状态过滤：`Runnable`（丢在队列外）和 `Running`
        // （在别的核上自旋/卡住）同样是嫌疑，判据统一成"距上次被调度 >2 s"。
        let now_t = time::ticks();
        let mut shown = 0u32;
        for p in procs.iter() {
            if !p.is_alive() {
                continue;
            }
            for t in p.threads.iter() {
                if !t.is_alive() {
                    continue;
                }
                if now_t.saturating_sub(t.last_sched_tick) < 20 {
                    continue;
                }
                if shown >= 12 {
                    break;
                }
                shown += 1;
                crate::idt::serial_hex_line("[DBG] stuck pid|tid=", packed_tid(p.pid, t.tid));
                crate::idt::serial_hex_line(
                    "[DBG] stuck st|own|kind|inw=",
                    (t.state as u8 as u64)
                        | ((t.owner_cpu as u64) << 8)
                        | ((t.ipc_wait_kind as u64) << 16)
                        | ((t.stdin_waiting as u64) << 24),
                );
                crate::idt::serial_hex_line(
                    "[DBG] stuck sleep_left_ms=",
                    t.sleep_until.saturating_sub(time::now_ns()) / 1_000_000,
                );
                crate::idt::serial_hex_line("[DBG] stuck futex=", t.futex_addr);
                crate::idt::serial_hex_line("[DBG] stuck wait_id=", t.ipc_wait_id as u64);
                crate::idt::serial_hex_line("[DBG] stuck block_nr=", t.block_nr);
                // 名字前 8 字节：pid≥7 的线程（测试程序、新服务）不在上面的
                // 名字过滤里，只靠 pid 认不出是谁。
                let mut nm = 0u64;
                let n = (p.name_len as usize).min(8);
                for (i, b) in p.name[..n].iter().enumerate() {
                    nm |= (*b as u64) << (i * 8);
                }
                crate::idt::serial_hex_line("[DBG] stuck name=", nm);
            }
        }
    });
}

/// 从 IPI 上下文调用：自愈卡住的定时器 ISR。
///
/// **不要**在这里无条件重臂 one-shot：IPI 是每次跨核唤醒都发的，无条件把
/// 定时器改到 10 ms 会把 tickless 的空闲节拍从 ~1 s 拉到 100 Hz，整机明显
/// 变慢（实测 bootprobe 31 s → 120 s）。`heal_stuck_timer_eoi` 在**真的**
/// 清掉残留 ISR 位时才重臂，这就够了。
pub fn ap_timer_heal() {
    heal_stuck_timer_eoi();
}

/// 空闲前自愈：如果 LAPIC 的 ISR 里还有向量（某次中断没 EOI），补一次 EOI。
///
/// 现场：`info lapic` 显示 cpu0 `ISR=68`（xHCI MSI）、`IRR=40`（定时器）
/// 被 `PPR=0x40` 挡住 —— 只盯 vector 40 的自愈救不了它。空闲点（trap 出口，
/// 已不在任何 handler 里）任何 ISR 位都是残留，EOI 一次清掉最高那位，
/// 挂起的定时器/其它中断会立即重新投递。正常路径 ISR 为空，不写 EOI。
fn heal_stuck_timer_eoi() {
    // 判据必须是**软件簿记**，不能是 LAPIC ISR：
    //
    //  · x2APIC 模式（本机就是）下 ISR/IRR 没有 MSR，读 xAPIC 的 MMIO 页得到
    //    全 1 —— `any_in_service()` 永远返回 0xff，于是每个空闲点都"命中"，
    //    补一次 EOI + 重臂 10ms，把 tickless 打成 100Hz 风暴（开机 APIC/XHCI/
    //    compd 段一起变慢的元凶）。
    //  · 真正的"卡住"形态是：进了 timer handler（`timer_enter` 置了 in_handler）
    //    却再没走到 `timer_exit`。这个标志在软件里是准的，不受 x2APIC 影响。
    if !crate::apic::timer_handler_leaked() {
        return;
    }
    let vec = crate::apic::AP_TIMER_VECTOR;
    {
        let c = crate::percpu::cpu_id() as usize;
        static N: AtomicU64 = AtomicU64::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        // 取证（0005 §12.59）：**哪颗核、正在跑谁、该核 timer 计数是否成对**。
        // 只看 vec 无法区分"handler 漏 EOI"（en≠ex/in_handler=1）与
        // "投递层把位留下"（en==ex/不在 handler 内）；采样按 2 的幂，
        // 既能看出频率又不刷屏。
        if n < 8 || n.is_power_of_two() {
            crate::idt::serial_line("[APIC] stuck IRQ EOI (self-heal)");
            crate::idt::serial_hex_line("[APIC] vec=", vec as u64);
            if c < crate::gdt::MAX_CPUS {
                let en = crate::apic::TIMER_ENTER[c].load(Ordering::Relaxed);
                let ex = crate::apic::TIMER_EXIT[c].load(Ordering::Relaxed);
                let inh = crate::apic::TIMER_IN_HANDLER[c].load(Ordering::Relaxed) as u64;
                crate::idt::serial_hex_line(
                    "[APIC] heal cpu|n=",
                    ((c as u64) << 32) | (n + 1),
                );
                crate::idt::serial_hex_line(
                    "[APIC] heal pid|tid=",
                    ((current_pid() as u64) << 32) | current_tid() as u64,
                );
                crate::idt::serial_hex_line("[APIC] heal tmr en=", en);
                crate::idt::serial_hex_line("[APIC] heal tmr ex=", ex);
                crate::idt::serial_hex_line("[APIC] heal inh=", inh);
                // 原始 LAPIC 状态：ISR/IRR 只打非零字，PPR + timer 计数附后。
                // 判据（§12.61）：
                //   ISR=40 且 en==ex 且 inh=0 → 交付了但 handler 一次没进；
                //   ISR=40 且 IRR=40            → 被 PPR 挡住（旧的 68 挡住 40 形态）；
                //   ISR=0 但自愈打印过          → 读到的是瞬态（采样窗口）。
                for i in 0..8u32 {
                    let w = crate::apic::isr_word(i);
                    if w != 0 {
                        crate::idt::serial_hex_line(
                            "[APIC] heal isr[i]|v=",
                            ((i as u64) << 32) | w as u64,
                        );
                    }
                }
                crate::idt::serial_hex_line(
                    "[APIC] heal irr1|2=",
                    ((crate::apic::irr_word(1) as u64) << 32)
                        | crate::apic::irr_word(2) as u64,
                );
                crate::idt::serial_hex_line("[APIC] heal ppr=", crate::apic::ppr() as u64);
                crate::idt::serial_hex_line(
                    "[APIC] heal tmict|tmcct=",
                    ((crate::apic::timer_initial() as u64) << 32)
                        | crate::apic::timer_current() as u64,
                );
                // 本核最近一次 trap（向量 + 被中断的 RIP），与 timer 计数对照：
                // 若最近 trap 不是 40 而 ISR 里有 40，就是"交付未入口"。
                crate::idt::serial_hex_line(
                    "[APIC] heal lastvec|rip=",
                    (crate::idt::LAST_TRAP_INT[c].load(Ordering::Relaxed) << 32)
                        | (crate::idt::LAST_TRAP_RIP[c].load(Ordering::Relaxed) & 0xffff_ffff),
                );
            }
        }
        crate::apic::eoi();
        // **清位之后必须重新武装 one-shot**（0005 §12.74）。
        //
        // 本函数是"timer handler 没跑完/没来得及重臂"的最后兜底：LAPIC timer
        // 是**一次性**的，只清 ISR 位而不重臂 = 该核永久收不到定时器中断
        // （现场：`isr[1]=0x100`（vec 40 在服务中）、`irr` 里还挂着下一次、
        // tick 计数停止、`en==ex`、shell 在那一核上永远醒不过来）。
        // 重臂 10 ms 是 tickless 的默认空闲节拍，之后正常 tick 会按需改成
        // slice 或更长的死线。
        crate::sched::arm_timer_deadline_ns(crate::time::now_ns().saturating_add(10_000_000));
    }
}

fn watchdog_tick(now: u64) {    use core::sync::atomic::Ordering;
    let last = WATCHDOG_LAST_TICK.swap(now, Ordering::Relaxed);
    if last == 0 {
        return; // 首次调用，初始化基准。
    }
    let gap = now.wrapping_sub(last);
    if gap > WATCHDOG_MAX_GAP {
        let strikes = WATCHDOG_STRIKES.fetch_add(1, Ordering::Relaxed) + 1;
        crate::dmesg::log(
            crate::dmesg::LOG_WARN,
            "watchdog: tick stall (interrupts masked too long?)",
        );
        if strikes >= WATCHDOG_PANIC_AFTER {
            crate::dmesg::log(crate::dmesg::LOG_EMERG, "watchdog: soft lockup, panicking");
            panic!("watchdog: soft lockup (tick stall)");
        }
    } else {
        WATCHDOG_STRIKES.store(0, Ordering::Relaxed);
    }
}

// -----------------------------------------------------------------------
// Called by IRQ0 handler every 10 ms
// -----------------------------------------------------------------------
/// 本核当前线程的 tick 簿记(存量修复:此前仅在 BSP tick() 里做——AP 上
/// 运行的线程 prio_boost 永不衰减,恒以提升级抢占;SCHED_DEADLINE 线程
/// 永不消耗 runtime_budget,绕过带宽节流长期独占 AP 核)。
fn tick_current_thread_bookkeeping(now: u64) {
    let cur_pid = crate::percpu::current_pid();
    let cur_tid = crate::percpu::current_tid();
    let tick_ns = 10_000_000u64; // 10ms per tick
    let now_ns = crate::time::now_ns();
    // IRQ 上下文(tick/tick_ap):表锁被本核被打断的持有者占用时,阻塞
    // 自旋 = 整机死锁(持有者要等 IRQ 返回才能放锁)。簿记可跳过一轮,
    // prio_boost 多保持 10ms、budget 多扣一期,无害。
    if process::try_with_table(|procs| {
        for p in procs.iter_mut() {
            if p.pid == cur_pid {
                for t in p.threads.iter_mut() {
                    if t.tid == cur_tid {
                        t.runtime_ticks = t.runtime_ticks.wrapping_add(1);
                        // IPC prio_boost 衰减：每 5 tick（50ms）减 1，
                        // 约 50ms 衰减完 boost=8、80ms 衰减完 boost=16。
                        if t.prio_boost > 0 && now % 5 == 0 {
                            t.prio_boost = t.prio_boost.saturating_sub(1);
                        }
                        // SCHED_DEADLINE：消耗 runtime_budget。
                        if t.deadline_active {
                            t.runtime_budget_ns = t.runtime_budget_ns.saturating_sub(tick_ns);
                            // budget 归零 → 阻塞到下个 period。
                            if t.runtime_budget_ns == 0 {
                                // SCHED_SPORADIC：预算耗尽 → 降 low_priority 等补充期。
                                if t.sched_class == SCHED_SPORADIC && t.sporadic_low != 0 {
                                    t.priority = t.sporadic_low;
                                }
                                t.state = ThreadState::Blocked;
                                rq_remove_all(cur_pid, cur_tid);
                            }
                            // 超过 deadline 仍 runnable → 降级 SCHED_OTHER（惩罚）。
                            // 只对 SCHED_DEADLINE 做「超期降级」。SCHED_SPORADIC 的
                            // 超期由补充期处理：若这里也把它降成 SCHED_OTHER，会清掉
                            // `deadline_active`，补充期循环随后 `continue` 永不唤醒，
                            // 线程就永久 Blocked（实测整机挂死）。
                            if t.sched_class == SCHED_DEADLINE
                                && t.deadline_ns != 0
                                && now_ns > t.deadline_ns
                            {
                                t.sched_class = SCHED_OTHER;
                                t.deadline_active = false;
                                t.priority = 128;
                                t.prio_boost = 0;
                            }
                        }
                    }
                }
                // RLIMIT_CPU：runtime_ticks 是 10ms tick；soft 到点发
                // SIGXCPU，hard 到点发 SIGKILL（投递在 trap 出口）。
                // 每秒检查一次即可，别在每个 10ms tick 里遍历全部线程。
                if now % 100 == 0 {
                    let cpu_ticks: u64 = p.threads.iter().map(|t| t.runtime_ticks).sum();
                    let soft = p.rlimits[abi::resource::RLIMIT_CPU as usize].cur;
                    if soft != abi::resource::RLIM_INFINITY
                        && cpu_ticks >= soft.saturating_mul(100)
                    {
                        p.sig_pending |= 1u64 << crate::process::SIGXCPU;
                    }
                    let hard = p.rlimits[abi::resource::RLIMIT_CPU as usize].max;
                    if hard != abi::resource::RLIM_INFINITY
                        && cpu_ticks >= hard.saturating_mul(100)
                    {
                        p.sig_pending |= 1u64 << crate::process::SIGKILL;
                    }
                }
                break;
            }
        }
    })
    .is_none()
    {
        // 表锁被占用:本轮簿记跳过(见上)。
    }
}

/// Per-CPU heartbeat: tick counter at the last timer tick (detects a CPU that
/// stopped taking timer interrupts entirely).
pub static LAST_TICK: [core::sync::atomic::AtomicU64; crate::gdt::MAX_CPUS] =
    [const { core::sync::atomic::AtomicU64::new(0) }; crate::gdt::MAX_CPUS];

/// Per-CPU flag: 1 = currently parked in the idle `sti; hlt`.
/// Lets the watchdog tell "idle and waiting" from "stuck with IF=0".
pub static IN_IDLE: [core::sync::atomic::AtomicU64; crate::gdt::MAX_CPUS] =
    [const { core::sync::atomic::AtomicU64::new(0) }; crate::gdt::MAX_CPUS];

/// CPU 霸占取证（0005 §12.84）：每秒采样一次各核当前线程，用于识别
/// "某核连续在用户态跑同一条线程"（用户态死循环 → 命令回显后静默）。
static HOG_PID: [core::sync::atomic::AtomicU32; crate::gdt::MAX_CPUS] =
    [const { core::sync::atomic::AtomicU32::new(0) }; crate::gdt::MAX_CPUS];
static HOG_STREAK: [core::sync::atomic::AtomicU32; crate::gdt::MAX_CPUS] =
    [const { core::sync::atomic::AtomicU32::new(0) }; crate::gdt::MAX_CPUS];

/// 本核最近一次定时器中断**打断时**的 RIP（用户态就是正在执行的指令）。
/// `Sched 41` 用它给出"死循环卡在哪条指令"，比 `LAST_TRAP_RIP`（最后一次
/// syscall 的地址）精确得多。
pub static TICK_RIP: [core::sync::atomic::AtomicU64; crate::gdt::MAX_CPUS] =
    [const { core::sync::atomic::AtomicU64::new(0) }; crate::gdt::MAX_CPUS];

#[inline]
pub fn note_tick_rip(rip: u64) {
    let c = crate::percpu::cpu_id() as usize;
    if c < crate::gdt::MAX_CPUS {
        TICK_RIP[c].store(rip, Ordering::Relaxed);
    }
}

#[inline]
fn idle_mark(v: u64) {
    let c = crate::percpu::cpu_id() as usize;
    if c < crate::gdt::MAX_CPUS {
        IN_IDLE[c].store(v, core::sync::atomic::Ordering::Relaxed);
    }
}

/// tick() 分段阶段号（0005 §12.72）：`0` = 不在 tick；1..=6 见调用点。
/// 只用于诊断（一次原子写，可忽略开销）。
static TICK_STAGE: [AtomicU64; crate::gdt::MAX_CPUS] =
    [const { AtomicU64::new(0) }; crate::gdt::MAX_CPUS];

#[inline]
fn tick_stage_set(stage: u64) {
    let c = crate::percpu::cpu_id() as usize;
    if c < crate::gdt::MAX_CPUS {
        TICK_STAGE[c].store(stage, Ordering::Relaxed);
    }
}

pub fn tick() {
    // 分段阶段号（0005 §12.72）：某核"进了 timer handler 再没出来"时，
    // 由别的核/自愈路径把阶段号打出来，指认是 tick() 里哪一段吞了出口。
    // 0=不在 tick，1..=9 见 tick_stage_set 的调用点。
    tick_stage_set(1);
    // 帧 quarantine 到期排空（独立时间驱动口；见 pmm::drain_frame_quarantine）。
    crate::pmm::drain_frame_quarantine();
    time::tick(); // advance wall clock
    LAST_TICK[crate::percpu::cpu_id() as usize]
        .store(time::ticks(), core::sync::atomic::Ordering::Relaxed);
    // 输入/控制台静默取证：用**调用计数**采样（TICKS 可能被两个时钟源 +2 跳过）。
    // 默认关闭；复现静默时把 DIAG_INPUT_LIVENESS 改 true。
    if DIAG_INPUT_LIVENESS {
        static DBG_CALLS: AtomicU64 = AtomicU64::new(0);
        let dn = DBG_CALLS.fetch_add(1, Ordering::Relaxed) + 1;
        if (dn % 100 == 0 && dn <= 16_000) || (dn % 1000 == 0 && dn <= 40_000) {
            dbg_input_liveness(dn);
        }
    }
    // 系统调用看门狗：检查**别的核**上是否有 syscall 挂住超时（本核若卡在
    // syscall 里 IF=0，自己的定时器也进不来，所以必须由其他核报告）。
    crate::syscall::watchdog_check(crate::percpu::cpu_id());
    // 输入链路停滞取证（唯一的四段计数）：串口环里有字节没人 pop、
    // 或 pty 里有输入没人读，连续 3s 才报一条 `Input 0x10/0x11`。
    if time::ticks() % 100 == 0 {
        crate::driver::uartchan::watchdog(time::ticks());
    }
    // 状态不变量：**Running 必须有属主**（owner_cpu = cpu+1，0 = 无主）。
    // `Running + owner=0` 的线程不会进就绪自愈（它只看 Runnable），也不会被
    // 任何核认领，等于永久失联。现场：tty 服务就是这个状态，卡 170 s 不再
    // 读串口输入（`Input 0x10` 一直报 pending 但 popped 不动）。
    // 只报一次每 (pid,tid)，正常路径不应出现（pid0 的内核 idle 线程除外）。
    if time::ticks() % 100 == 0 {
        let _ = process::try_with_table(|procs| {
            for p in procs.iter() {
                if p.pid == 0 || !p.is_alive() {
                    continue;
                }
                for t in p.threads.iter() {
                    if t.state == ThreadState::Running && t.owner_cpu == 0 {
                        static G: core::sync::atomic::AtomicU32 =
                            core::sync::atomic::AtomicU32::new(0);
                        let n = G.fetch_add(1, Ordering::Relaxed);
                        if n < 16 {
                            crate::diag::emit(
                                crate::diag::Domain::Sched,
                                0x7b,
                                ((p.pid as u64) << 32) | t.tid as u64,
                                t.last_cpu as u64,
                                t.last_sched_tick,
                            );
                        }
                    }
                }
            }
        });
    }
    // CPU 霸占取证（0005 §12.84）：某核连续 5 秒在**用户态**跑同一条线程，
    // 多半是用户态死循环（poll 立即返回 0 / read 反复 EAGAIN）——现象正是
    // "命令已回显、提示符不回、串口静默"，而 dump 里那核 CPL=3。每秒采样
    // 一次，只报"同一条线程连续 5 次"的情况，避免给正常计算型用例刷屏。
    //
    // 判据必须用 `TICK_RIP`（定时器**打断时**的 RIP），不能用
    // `LAST_TRAP_RIP`：线程 park 在 `hlt` 时后者仍是它上一次 syscall 的用户
    // RIP，会把"空闲核"误报成霸占（实测 devmgr/sysmgr/usbdrv 全被误报）。
    // `Sched 41`：a = cpu<<32 | tid，b = 被打断的用户 RIP，c = pid。
    if time::ticks() % 100 == 0 {
        for c in 0..crate::smp::online_cpus() {
            if c == crate::percpu::cpu_id() {
                continue;
            }
            let ci = c as usize;
            let exact = TICK_RIP[ci].load(Ordering::Relaxed);
            if exact < crate::vmm::USER_BASE {
                continue; // 内核态（含 parked 在 hlt）：不是用户态霸占
            }
            let (pid, tid) = crate::percpu::current_task_of(c);
            if pid <= 1 {
                continue;
            }
            let prev = HOG_PID[ci].swap(pid, Ordering::Relaxed);
            let streak = if prev == pid {
                HOG_STREAK[ci].fetch_add(1, Ordering::Relaxed) + 1
            } else {
                HOG_STREAK[ci].store(0, Ordering::Relaxed);
                0
            };
            if streak == 5 {
                // 取进程名（拿不到表就跳过），并给出**精确**的用户 RIP。
                let mut name = [0u8; 24];
                let mut nlen = 0usize;
                let _ = crate::process::try_with_table(|procs| {
                    if let Some(p) = procs.iter().find(|p| p.pid == pid) {
                        let n = (p.name_len as usize).min(name.len());
                        name[..n].copy_from_slice(&p.name[..n]);
                        nlen = n;
                    }
                });
                crate::diag::emit(
                    crate::diag::Domain::Sched,
                    41,
                    ((c as u64) << 32) | (packed_tid(pid, tid) & 0xffff_ffff),
                    exact,
                    pid as u64,
                );
                crate::idt::serial_text("[HOG] exe=");
                if let Ok(nm) = core::str::from_utf8(&name[..nlen]) {
                    crate::idt::serial_text(nm);
                }
                crate::idt::serial_text(" rip=");
                crate::idt::serial_hex_value(exact);
                crate::idt::serial_text("\r\n");
            }
        }
    }
    crate::prof::tick(); // 临时:syscall/PF top 榜
    tick_stage_set(2);
    crate::prof::tick_begin(); // 临时:tick 分段计时
    // 输入 IRQ 撞上进程表锁时被推迟的 stdin/poll 唤醒（0005 §12.82）。
    // 放在 irq_wake_flush 之前：本步新寄存的延迟唤醒能在同一个 tick 冲掉。
    crate::syscall::flush_input_wakes();
    // IRQ 延迟唤醒冲刷(见 wake_thread_irq_safe):xhci/ahci 等设备 IRQ
    // 里撞上表锁被占用的唤醒都寄存在这里,tick 开头 try 冲掉。
    irq_wake_flush();
    // P4 xHCI:端口扫描/事件环轮询(worker 线程外的轮询通道)。
    // virtio-net:net0-tx 出站帧排空 + MSI 兜底 + demux 记录转交。
    // 两者均已迁出内核镜像,经 kmod exports 空判调用。
    crate::kmod::driver_tick();
    tick_stage_set(3);
    crate::prof::tick_mark(0); // 临时:driver_tick 段
    let now = time::ticks();
    // SSM watchdog 数据源：当前运行线程的 CPU runtime 统计。
    //  ж      ģ      percpu pid/tid         ·  timer    ѹ   ͬһ  ??
    tick_current_thread_bookkeeping(now);
    watchdog_tick(now);
    tick_stage_set(4);
    // 兜底重调度：BSP 用 PIT 驱动，若某次跨核唤醒 IPI 未达/被吞，队列
    // 中已就绪线程也必须每 tick 可见（hlt 空闲核靠 pick_next 切入）。
    // S1: SCHED_FIFO hold: do not yield on tick unless a higher band is ready.
    if !fifo_holds_cpu() {
        set_resched(true);
    } else {
        // FIFO 长期独占兜底（0005 §12.87）：`fifo_holds_cpu` 的语义是
        // "没有更高带就绪就不抢占"，于是一条 FIFO 线程只要不阻塞就能永久
        // 占住本核，低优先级的 sh/tty 全部饿死（现场：sh `Runnable
        // own=cpu0` 静止上百秒，而该核一直"在切换"——切换的只是 FIFO 线程
        // 自己）。这里给 FIFO 一个 2 s 的强制让出上限：只影响交互延迟，
        // 不会让 RT 线程失去实时性（2 s 远超其周期）。
        let me = crate::percpu::cpu_id() as usize;
        if me < crate::gdt::MAX_CPUS {
            let last = LAST_SWITCH_TICK[me].load(Ordering::Relaxed);
            if last != 0 && time::ticks().saturating_sub(last) > 200 {
                set_resched(true);
            }
        }
    }
    // P3.5：定时器堆驱动睡眠唤醒（替代 O(N) 全进程表扫描）。
    // IRQ0 上下文:堆锁/表锁都可能被本核被打断的持有者占用——阻塞自旋
    // = 整机死锁(持有者要等 IRQ 返回才可能放锁)。两段式无丢失协议:
    // peek(try 窥视,不出堆) → try 拿表唤醒 → remove_top_if 确认堆顶
    // 仍是被窥视的那条才出堆;任何一步撞占用就留给下个 tick,条目不丢。
    loop {
        let Some(due) = crate::timer::peek_due_try(crate::time::now_ns()) else {
            break;
        };
        // V8 拆表：只锁到期线程所在的槽位；其他槽位的 syscall 并发不受影响。
        match process::try_with_thread(due.pid, due.tid, |t| match t {
            Some(t) if t.sleep_until == due.deadline => {
                // 世代校验:线程当前睡眠死线与堆条目一致才唤醒——
                // 过期条目(线程已被端口唤醒重挂/重睡)不得清掉新死线,
                // 也不得把 Runnable 线程二次入队(存量 stale-timer 修复)。
                t.sleep_until = 0;
                complete_pending(t, 0);
                if t.state == ThreadState::Blocked {
                    t.state = ThreadState::Runnable;
                    // P4.5：唤醒亲和——入队线程上次运行的核，
                    // 跨核补 IPI 让该核（若 idle）立即取走。
                    let prio = t.priority.saturating_add(t.prio_boost);
                    let target_cpu = t.last_cpu as u32;
                    rq_enqueue_on(target_cpu, due.pid, t.tid, prio, t.vruntime);
                    if target_cpu != crate::percpu::cpu_id() {
                        crate::apic::send_ipi(target_cpu as u8);
                    }
                }
                true
            }
            _ => false,
        }) {
            // 唤醒/淘汰完成:确认消费堆条目。堆锁被(本核被打断的)持有者
            // 占用或堆顶已被并发插入的更早条目顶替时不移除——条目留在堆
            // 里,下个 tick 重窥(世代校验把已唤醒的当 stale 淘汰,幂等),
            // 绝不在 IRQ0 里阻塞等堆锁。
            //
            // None = 门/槽位忙（本核被打断的持有者）：条目留在堆里重试；
            // 线程已不存在则回调收到 None，按 false 淘汰条目。
            Some(_matched) => {
                if !crate::timer::remove_top_if(due) {
                    break;
                }
            }
            None => break,
        }
    }
    // 丢失唤醒自愈:Blocked 且 sleep_until 已过期 >50ms 的线程,说明定时器
    // 唤醒丢了(堆竞态/入队丢失)。只打点(原实现)等于看着它永久睡死——
    // 现场就是"控制台停止回显、shell 再也不出提示符"。
    // 这里直接**强制唤醒**:置 Runnable + 重新入队,该线程的阻塞 syscall
    // 会重放/recheck,反复睡是幂等的。每 16 tick(160ms)扫一次表,代价可接受。
    {
        static mut OVERDUE_DIV: u32 = 0;
        unsafe {
            OVERDUE_DIV = OVERDUE_DIV.wrapping_add(1);
        }
        if unsafe { OVERDUE_DIV } % 16 == 0 {
            check_parked_stuck();
            let now_ns = crate::time::now_ns();
            let now_t = crate::time::ticks();
            let mut victims: [(u32, u32, u64); 8] = [(0, 0, 0); 8];
            let mut n = 0usize;
            // IRQ 内不阻塞:表锁被占就留给下一轮。
            if process::try_with_table(|procs| {
                for p in procs.iter_mut() {
                    if matches!(p.state, process::ProcState::Free | process::ProcState::Zombie) {
                        continue;
                    }
                    for t in p.threads.iter_mut() {
                        let overdue = t.sleep_until != 0 && now_ns > t.sleep_until + 50_000_000;
                        // 无截止点的阻塞（sleep_until == 0）若已经 2 s 没被调度，
                        // 说明唤醒彻底丢了：这类等待没有兜底定时器（waitpid、
                        // 部分 IPC），不强制唤醒就永久睡死（§12.66）。
                        let stale = t.sleep_until == 0
                            && now_t.saturating_sub(t.last_sched_tick) > 200;
                        if t.state == ThreadState::Blocked && (overdue || stale) {
                            crate::flight::trace(35, ((p.pid as u64) << 32) | t.tid as u64);
                            if n < victims.len() {
                                victims[n] = (p.pid, t.tid, if overdue { 1 } else { 2 });
                                n += 1;
                            }
                        }
                    }
                }
            })
            .is_some()
            {
                for (pid, tid, why) in victims.iter().take(n) {
                    // 取证（§12.66）：why=1 定时器到期没醒，why=2 无截止点且
                    // 已 2 s 没被调度。最多前 8 条上串口，避免长睡线程刷屏。
                    static REPORTED: core::sync::atomic::AtomicU64 =
                        core::sync::atomic::AtomicU64::new(0);
                    let k = REPORTED.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
                    if k < 8 {
                        crate::diag::emit(
                            crate::diag::Domain::Sched,
                            5,
                            ((*pid as u64) << 32) | *tid as u64,
                            *why,
                            0,
                        );
                    }
                    // 表外唤醒：tick 是 IRQ 上下文，必须用非阻塞版本；
                    // 目标门/槽位忙时进入延迟环，由下个 tick 冲刷。
                    crate::sched::wake_thread_irq_safe(*pid, *tid);
                }
            }
        }
        // 就绪态丢失自愈（0005 §12.66）：`Runnable` + `owner_cpu == 0` +
        // **不在任何核的就绪队列** 的线程，没有任何路径会再认领它——现场是
        // tty/login/init 出现这个状态后整机静默（§12.59/§12.66）。扫描在表
        // 锁内做，`next_runnable` 的"出队→认领"窗口也在表锁内，不会误判。
        // 只在该线程确实不在任何队列时才补入队；任何一个核的队列读不到
        //（try 失败）就跳过，避免重复入队。
        static mut LOST_DIV: u32 = 0;
        unsafe {
            LOST_DIV = LOST_DIV.wrapping_add(1);
        }
        if unsafe { LOST_DIV } % 16 == 0 {
            let now_t = crate::time::ticks();
            // (pid, tid, owner_cpu, last_cpu, in_transit, last_sched_tick)
            let mut healed: [(u32, u32, u8, u8, bool, u64); 8] =
                [(0, 0, 0, 0, false, 0); 8];
            let mut hn = 0usize;
            if process::try_with_table(|procs| {
                for p in procs.iter_mut() {
                    if !p.is_alive() {
                        continue;
                    }
                    for t in p.threads.iter_mut() {
                        // **幽灵 Running**：状态是 Running，但没有任何核真正在跑它。
                        //   * 某个核的 PARKED_ON 指着它 → 它的栈停在那核上，只能
                        //     送回那核恢复（跨核跑会双核共栈）；
                        //   * owner 指向的核不是它的 current（或那核在 idle，
                        //     current 是陈旧值）且已超过 2s → 认领残留；
                        //   * owner==0 → 同上。
                        // 不处理时：条目在 next_runnable 里因"非 Runnable"被丢弃，
                        // 自愈又只扫 Runnable，最终永久失联（现场：console
                        // `Running+owner=CPU1` 被 handoff 反复送回，sysmgr 拿不到
                        // CPU 重启 netdrv）。
                        if p.pid != 0 && t.state == ThreadState::Running && !t.in_transit {
                            let packed = packed_tid(p.pid, t.tid);
                            let age = now_t.saturating_sub(t.last_sched_tick);
                            let mut parked: Option<u32> = None;
                            for c in 0..crate::gdt::MAX_CPUS {
                                if PARKED_ON[c].load(Ordering::Acquire) == packed {
                                    parked = Some(c as u32);
                                    break;
                                }
                            }
                            if let Some(c) = parked {
                                // 栈停在 c 上：置 Runnable 并**只**入 c 的队列，
                                // 由 c 在原地恢复；IPI 叫醒它的 hlt。
                                t.state = ThreadState::Runnable;
                                t.owner_cpu = 0;
                                let tid = t.tid;
                                let ep = t.priority.saturating_add(t.prio_boost);
                                rq_remove_all(p.pid, tid);
                                rq_enqueue_on(c, p.pid, tid, ep, t.vruntime);
                                crate::apic::send_ipi(c as u8);
                                crate::diag::emit(
                                    crate::diag::Domain::Sched,
                                    0x7c,
                                    packed,
                                    ((c as u64) << 8) | 1,
                                    age,
                                );
                                continue;
                            }
                            let mut is_current = false;
                            for c in 0..crate::smp::online_cpus() {
                                let ci = c as usize;
                                if ci < crate::gdt::MAX_CPUS
                                    && IN_IDLE[ci].load(Ordering::Relaxed) == 0
                                    && crate::percpu::current_task_of(c) == (p.pid, t.tid)
                                {
                                    is_current = true;
                                    break;
                                }
                            }
                            if is_current || age <= 200 {
                                continue;
                            }
                            crate::diag::emit(
                                crate::diag::Domain::Sched,
                                0x7c,
                                packed,
                                2,
                                age,
                            );
                            t.state = ThreadState::Runnable;
                            t.owner_cpu = 0;
                        }
                        if t.state != ThreadState::Runnable || t.in_transit {
                            continue;
                        }
                        let mut queued = false;
                        let mut known = true;
                        for c in 0..crate::gdt::MAX_CPUS {
                            match try_with_rq(c as u32, |q| {
                                (0..RUNQ_BANDS).any(|b| {
                                    q.buckets[b]
                                        .iter()
                                        .any(|it| it.pid == p.pid && it.tid == t.tid)
                                })
                            }) {
                                Some(true) => {
                                    queued = true;
                                    break;
                                }
                                Some(false) => {}
                                None => {
                                    known = false;
                                    break;
                                }
                            }
                        }
                        if queued || !known {
                            // 已在某个核的队列里 —— 但如果它已经 >2 s 没被调度，
                            // 那条队列所在的核多半已经停摆（0005 §12.81 现场：
                            // sh `Runnable own=cpu1`，条目卡在一个不再取队列的
                            // 核上，自愈看到"已入队"就永远跳过它）。此时强制
                            // 迁到本核：先跨全部 CPU 出队去重，再本地入队。
                            let stale = now_t.saturating_sub(t.last_sched_tick) > 200;
                            if !queued || !stale || !known {
                                continue;
                            }
                            crate::sched::rq_remove_all(p.pid, t.tid);
                        }
                        // 线程 Runnable 且**不在任何队列**：`owner_cpu` 只可能是
                        // 失效的认领残留（真在跑的线程是 Running）。旧实现把它
                        // 当作过滤条件，于是这条线程既不在队列、又被自愈跳过，
                        // 永远没人再认领它（现场：sh `Runnable + owner=cpu1 +
                        // 不在队列`，提示符再也不回）。这里清掉残留并补入队。
                        //
                        // 例外：还没有内核栈的线程是**正在构造**（见
                        // process::spawn，0005 §12.78）。把它入队只会在
                        // activate 时被丢弃（没有帧不可恢复），然后自愈再入队
                        // —— 就是 boot 卡死时每秒几十条 Sched 1 的来源。
                        if t.kernel_stack_top == 0 || t.kstack_rsp == 0 {
                            // 没有可恢复的帧：入队只会在激活时被丢弃（Sched 1
                            // reason=1），然后自愈再入队——就是启动期 init 的
                            // `Sched 1` 刷屏。构造中的线程由构造者负责置
                            // Runnable；真正在跑的线程切出时会写入 kstack_rsp。
                            continue;
                        }
                        let tid = t.tid;
                        let ep = t.priority.saturating_add(t.prio_boost);
                        let snap = (p.pid, tid, t.owner_cpu, t.last_cpu, t.in_transit, t.last_sched_tick);
                        clear_owner(t, p.pid, 3);
                        rq_enqueue(p.pid, tid, ep, t.vruntime);
                        if hn < healed.len() {
                            healed[hn] = snap;
                            hn += 1;
                        }
                    }
                }
            })
            .is_some()
            {
                // 采样：同一个"Runnable 但不在队列"的线程会被反复补入队
                // （每 160 ms 一次），每次都打 4 行会把串口刷满（§12.70 实测
                // 40 s / 150 KiB）。只报前 8 次 + 2 的幂 + 1/64 采样。
                static HEAL_N: core::sync::atomic::AtomicU64 =
                    core::sync::atomic::AtomicU64::new(0);
                let k = HEAL_N.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
                if k < 8 || k.is_power_of_two() || (k % 64) == 0 {
                    for (pid, tid, owner, last_cpu, transit, last_tick) in healed.iter().take(hn) {
                        // a=pid|tid
                        // b=(owner<<8)|last_cpu  c=(in_transit<<63)|(now-last_sched_tick)
                        crate::diag::emit(
                            crate::diag::Domain::Sched,
                            4,
                            ((*pid as u64) << 32) | *tid as u64,
                            ((*owner as u64) << 8) | *last_cpu as u64,
                            (if *transit { 1u64 << 63 } else { 0 })
                                | now_t.saturating_sub(*last_tick).min(0x7fff_ffff),
                        );
                    }
                }
            }
        }
    }
    // 停摆核看门狗（0005 §12.86）：每 16 tick 一次。
    {
        static mut STALL_DIV: u32 = 0;
        unsafe { STALL_DIV = STALL_DIV.wrapping_add(1); }
        if unsafe { STALL_DIV } % 16 == 0 {
            stall_watchdog(crate::time::ticks());
        }
    }
    // SCHED_DEADLINE period 到期检查：budget 耗尽阻塞的线程在 period 到期时
    // 重置 budget + deadline 并重新唤醒。这里做 O(N) 全表扫描，但 DEADLINE
    // 线程数量极少（实时媒体/AI 线程），实际成本可忽略。
    {
        let now_ns = crate::time::now_ns();
        let me = crate::percpu::cpu_id();
        // 表锁被占用就跳过本轮(period 重置顺延 10ms,DEADLINE 线程
        // budget 顺延一期;绝不在 IRQ0 里阻塞等表锁)。
        if process::try_with_table(|procs| {
            for p in procs.iter_mut() {
                for t in p.threads.iter_mut() {
                    if !t.deadline_active || t.period_ns == 0 {
                        continue;
                    }
                    // period 到期：重置 budget + deadline。
                    if now_ns >= t.deadline_ns {
                        t.runtime_budget_ns = t.budget_orig_ns;
                        t.deadline_ns = now_ns + t.period_ns;
                        // SCHED_SPORADIC：补充期恢复高优先级。
                        if t.sched_class == SCHED_SPORADIC && t.sporadic_prio != 0 {
                            t.priority = t.sporadic_prio;
                        }
                        if t.state == ThreadState::Blocked {
                            t.state = ThreadState::Runnable;
                            let target_cpu = t.last_cpu as u32;
                            rq_enqueue_dl_on(target_cpu, p.pid, t.tid, 240, 0, t.deadline_ns);
                            if target_cpu != me {
                                crate::apic::send_ipi(target_cpu as u8);
                            }
                        }
                    }
                }
            }
        })
        .is_none()
        {
        }
    }
    if balance_tick(BALANCE_PERIOD) {
        periodic_balance();
    }
    crate::prof::tick_mark(1); // 临时:定时器堆+全表扫描段
    tick_stage_set(5);
    // P6 tickless：BSP 的 LAPIC one-shot 到期后在此重装（有就绪线程走 slice；
    // 空闲→10ms,保输入 drain 延迟)。PIT 已停用（8259 屏蔽、IRQ0 不路由
    // IOAPIC），若不重装 BSP 只响一次，此后时间片/睡眠唤醒全部失效。
    if crate::percpu::cpu_id() == 0 {
        let busy = with_rq(0, |q| q.count) > 0;
        arm_default_or_deadline(busy);
    }
    if crate::percpu::tick_slice(QUANTUM) {
        // S1: SCHED_FIFO 线程时间片到期也不 位——除非有更 ??band 就绪 ?
        // OTHER/RR 保 ??QUANTUM 载 。band 粒度近似（  highest_band 注释） ?
        if !fifo_holds_cpu() {
            tick_stage_set(6);
            // **不要**在 IRQ 里直接换栈（0005 §12.72）：本文件的纪律是
            // "切换只由 trap 出口的 pick_next 完成，Rust 代码只标记"。
            // 在 timer handler 里 `schedule()` 会当场切走当前线程，TIMER_EXIT
            // 记账丢失（现场 tmr en 比 ex 多 1），极端情况下该核再也回不到
            // tick —— 之后所有"睡一会儿重试"的兜底全部失效（login 不打印）。
            // 标记 NEED_RESCHED 即可，trap 出口会用同一份 trap 帧做切换。
            set_resched(true);
        }
    }
    crate::prof::tick_end(); // 临时:tick 总耗时
    tick_stage_set(0);
}

// -----------------------------------------------------------------------
// Round-robin thread selection.
//
// Context switching is driven entirely from the trap stub (idt.rs).  Rust
// code that wants to reschedule (timer tick, yield, exit, blocking wait)
// only *marks* thread states here and sets a "reschedule needed" request.
// The actual ESP/CR3 switch happens in `pick_next`, called from the stub
// just before it restores registers, because swapping the kernel stack is
// only safe at that outermost frame.
// -----------------------------------------------------------------------

// Set by schedule()/yield to ask the stub to switch away from current.
fn set_resched(v: bool) {
    crate::percpu::set_need_resched(v);
}
fn need_resched() -> bool {
    crate::percpu::need_resched()
}

/// `pick_next` is also called for interrupts nested while kernel code is
/// running (notably an AHCI completion during a syscall).  Such a frame must
/// return to ring 0 and therefore must keep the kernel page table; restoring a
/// user CR3 there leaves the interrupted kernel handler unable to access
/// MMIO.
#[inline]
fn frame_returns_to_user(cur_rsp: u64) -> bool {
    if cur_rsp == 0 {
        return false;
    }
    // 帧布局的唯一事实来源是 `TrapFrame`：这里曾硬编码 `add(17)`（旧 21
    // qword 布局里的 cs）。TrapFrame 增加 err 槽后它变成 rip，内核帧的
    // RIP 低两位可能恰好是 3 → 内核帧被当成用户帧 → pick_next 走调度 →
    // 引导上下文(pid 0，无线程条目)被换出 → 整机停在 idle。
    let cs_off = core::mem::offset_of!(crate::idt::TrapFrame, cs) as usize / 8;
    unsafe { *((cur_rsp as *const u64).add(cs_off)) & 3 == 3 }
}

/// Trap entry switches user-originated work to the kernel page table. Every
/// return that keeps the same thread must therefore restore its process page
/// table before iretq, including a scheduler pass with no alternate task.
fn restore_current_address_space() {
    let pid = current_pid();
    let pd = process::with_process(pid, |p| p.page_dir).unwrap_or(vmm::UserPageDir::invalid());
    if pd.is_valid() {
        vmm::switch_pd(&pd);
    }
}

/// Request a reschedule at the next trap-stub boundary.
/// 致命模式断言：持有进程表锁时进入调度/IPC 等待。
///
/// 这是"整机双向锁死"的经典形态：本核握着 PROCS 去等（另一个核/事件），
/// 而另一个核要 PROCS → 两个核都停在 `PROCS::lock` 的 `pause` 上，谁也
/// 不会推进。现场见 0005 §12.11.8。用无锁串口打印，site 用来区分入口。
pub(crate) fn check_procs_held(site: u64) {
    if !crate::process::procs_held_here() {
        return;
    }
    static N: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
    if N.fetch_add(1, core::sync::atomic::Ordering::Relaxed) >= 8 {
        return;
    }
    let cpu = crate::percpu::cpu_id() as usize;
    let rip = if cpu < crate::gdt::MAX_CPUS {
        crate::idt::LAST_TRAP_RIP[cpu].load(core::sync::atomic::Ordering::Relaxed)
    } else {
        0
    };
    crate::diag::emit(
        crate::diag::Domain::Sched,
        0x0001,
        site,
        cpu as u64,
        rip,
    );
}

/// 本核当前内核栈基址（物理），供 trap 出口校验栈底哨兵（§12.13.5）。
pub static CUR_KSTACK: [core::sync::atomic::AtomicU64; crate::gdt::MAX_CPUS] =
    [const { core::sync::atomic::AtomicU64::new(0) }; crate::gdt::MAX_CPUS];

/// 每核最近一次**真正发生**线程切换的 tick（0005 §12.86）。
///
/// 就绪自愈原先用"线程的 last_sched_tick 旧"作判据，但那个字段由
/// `tick_current_thread_bookkeeping` 每 tick 刷新——一个卡在内核里、
/// 仍被当作 `current` 的线程会永远显得"刚被调度过"，自愈因此完全看不到它
/// （isolation 现场：sh `Runnable own=cpu0` 静止 130 s，`Sched 4` 一次都没有）。
/// 每核一个"最后一次切换"时间戳不会被这种伪更新污染。
pub static LAST_SWITCH_TICK: [core::sync::atomic::AtomicU64; crate::gdt::MAX_CPUS] =
    [const { core::sync::atomic::AtomicU64::new(0) }; crate::gdt::MAX_CPUS];

pub fn note_switch(cpu: u32) {
    if (cpu as usize) < crate::gdt::MAX_CPUS {
        LAST_SWITCH_TICK[cpu as usize].store(crate::time::ticks(), Ordering::Relaxed);
    }
}

/// 停摆核看门狗：某核 >2 s 没有发生切换，且它的 `current` 是一条
/// Runnable（不在运行、也不在途）线程 → 把该线程迁到本核队列并 IPI 过去。
///
/// 这是 `isolation`/启动期"整机静默但串口仍在出心跳"的兜底：那个核可能
/// 卡在内核自旋里再也回不到调度点，但它名下的线程不能跟着一起饿死。
fn stall_watchdog(now_t: u64) {
    let me = crate::percpu::cpu_id();
    let _ = me;
    for c in 0..crate::gdt::MAX_CPUS as u32 {
        // 不跳过本核：BSP 的 PIT tick 是唯一稳定的定时源，AP 可能 tickless
        // hlt；若停摆发生在 BSP 自己身上，跳过 me 就永远没人发现它。
        // 误报由 state==Runnable 挡住（本核正在执行的线程是 Running）。
        let last = LAST_SWITCH_TICK[c as usize].load(Ordering::Relaxed);
        if last == 0 || now_t.saturating_sub(last) < 200 {
            continue;
        }
        let (pid, tid) = crate::percpu::current_task_of(c);
        if pid == 0 {
            continue;
        }
        // 取证（§12.87）：只有 Runnable 才算"被搁置"；Blocked 且停在
        // 本核 hlt 上是**正常的空闲态**（等待中断把它唤醒），不是停摆。
        {
            static NS: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
            let st_now = process::try_with_table(|procs| {
                procs
                    .iter()
                    .find(|p| p.pid == pid)
                    .and_then(|p| p.threads.iter().find(|t| t.tid == tid))
                    .map(|t| t.state as u8)
                    .unwrap_or(0xff)
            })
            .unwrap_or(0xfe);
            if st_now == ThreadState::Runnable as u8
                && NS.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 8
            {
                let bn = process::try_with_table(|procs| {
                    procs
                        .iter()
                        .find(|p| p.pid == pid)
                        .and_then(|p| p.threads.iter().find(|t| t.tid == tid))
                        .map(|t| t.block_nr)
                        .unwrap_or(0)
                })
                .unwrap_or(0);
                crate::diag::emit(
                    crate::diag::Domain::Sched,
                    26,
                    packed_tid(pid, tid),
                    c as u64 | ((st_now as u64) << 8),
                    bn,
                );
            }
        }
        let migrated = process::try_with_table(|procs| {
            let Some(t) = procs
                .iter_mut()
                .find(|p| p.pid == pid)
                .and_then(|p| p.threads.iter_mut().find(|t| t.tid == tid))
            else {
                return false;
            };
            if t.state != ThreadState::Runnable || t.in_transit {
                return false;
            }
            rq_remove_all(pid, tid);
            clear_owner(t, pid, 4);
            let ep = t.priority.saturating_add(t.prio_boost);
            rq_enqueue(pid, tid, ep, t.vruntime);
            true
        })
        .unwrap_or(false);
        if migrated {
            crate::diag::emit(
                crate::diag::Domain::Sched,
                25,
                packed_tid(pid, tid),
                c as u64,
                now_t.saturating_sub(last),
            );
            crate::apic::send_ipi(c as u8);
        }
    }
}

/// 是否还有核把这个物理地址当"当前内核栈"（含停在该栈上 hlt 的核）。
///
/// 用**当前线程的 kernel_stack_phys**（进程表权威记录）而不是 `CUR_KSTACK`
/// 数组：后者在切走线程后仍保留旧值（§12.33.7），会把早已空闲的栈误判为
/// 占用，导致退休栈永远回收不了（sigrepro 50 轮 fork 在第 15 轮 ENOMEM）。
pub fn kstack_in_use_anywhere(phys: u64) -> bool {
    for c in 0..crate::gdt::MAX_CPUS {
        let (pid, tid) = crate::percpu::current_task_of(c as u32);
        if pid == 0 {
            continue;
        }
        let packed = packed_tid(pid, tid);
        // 停在 hlt 的核一定在用它自己那条栈（PARKED_ON 是唯一精确判据）。
        let parked = PARKED_ON[c].load(Ordering::Acquire) == packed;
        let hit = crate::process::try_with_table(|procs| {
            procs
                .iter()
                .find(|p| p.pid == pid)
                .and_then(|p| p.threads.iter().find(|t| t.tid == tid))
                .map(|t| {
                    // 只有"正在这条栈上跑"或"停在这条栈上"才算占用。
                    //
                    // 不能只看 `current_task_of(c)`：线程退出后，它跑过的那个
                    // 核会一直把 `current` 留成它（idle 循环不改 current），
                    // 于是"已死线程"会被当成永久占用——退休栈永远回收不了，
                    // forktest 的 `B FAIL: repeated fork/exit reclaimed frames`
                    // 就是这么来的（0005 §12.87）。
                    t.kernel_stack_phys == phys
                        && (parked || matches!(t.state, ThreadState::Running))
                })
                .unwrap_or(false)
        })
        .unwrap_or(true); // 拿不到表就保守认为在用
        if hit {
            return true;
        }
    }
    false
}

pub fn schedule() {
    check_procs_held(1);
    crate::prof::sched_enter(); // 临时:调度次数
    set_resched(true);
}

/// Find the next runnable (pid, tid) after the current one, round-robin.
///
/// Priority-aware since the P1 concurrency work: the highest *effective*
/// priority (`priority + prio_boost`) wins; ties keep the existing
/// round-robin order (scan starts at the current position, so the first
/// candidate of equal priority is the next turn).
///
/// PID 0 (the kernel idle/bootstrap task) is deliberately skipped: it entered
/// Ring 3 processes via `enter_user`/iret and never parked a resumable trap
/// frame on a kernel stack, so it has no valid `kstack_esp` to switch *into*.
/// Treating it as a scheduling target would load ESP=0 and crash.  Idle simply
    /// keeps running (we return None — no switch) whenever nothing else is ready.
fn next_runnable() -> Option<(u32, u32)> {
    // Per-CPU run queue (P2): O(1) band selection, no process-table scan.
    // Only live *user* threads are ever enqueued (spawn / yield / wake /
    // sleep expiry); kernel threads (PID 0) never enter the queue.
    //
    // 出队的线程若已非 Runnable（被另一路径 Blocked/Exited），丢弃；
    // Exited 的线程不应在队列，丢弃是自愈。
    // 扫描上限 4096 防病态队列（实际队列长度远小于此）。
    // 唤醒入队是唯一入口；出队后状态可能已变，需重检。
    // 同一线程可能在多核队列各一份，出队后按亲和决定目标核。
    let me = crate::percpu::cpu_id();
    let mut scanned = 0u32;
    loop {
        let Some((pid, tid, _band, _vr)) = rq_dequeue_highest_band() else {
            return None;
        };
        scanned = scanned.saturating_add(1);
        // 认领（claim）：Runnable → Running 必须在**同一次**持表内完成。
        //
        // 此前这里是「出队 → 持表查一次状态 → 放锁 → 稍后在 pick_next 里
        // 再持表置 Running」。两个核可以同时通过 Runnable 检查，然后把同一个
        // 线程放到两个核上跑：两边共用同一个内核栈，各自在栈顶压自己的 trap
        // 帧，后压的覆盖先压的 → iretq 弹出别人的 RIP/CS（现场：error 0x580，
        // 同一 PID/TID 同时出现在两个 CPU，RSP 相差不到 0x100）。
        // 认领把这个 check-then-set 合成一个原子步骤。
        let info = process::with_table(|procs| {
            let t = procs
                .iter_mut()
                .find(|p| p.pid == pid)
                .and_then(|p| p.threads.iter_mut().find(|t| t.tid == tid))?;
            if !matches!(t.state, ThreadState::Runnable) {
                // 幽灵 Running（owner 指向的核并不是它的 current，且已超时）：
                // 条目已经被出队，直接丢弃会让它永久失联（见自愈处注释）。
                // 本核若正停在它的栈上，留给 idle/pick_next 的 claim_current。
                if t.state == ThreadState::Running && !t.in_transit {
                    let packed = packed_tid(pid, tid);
                    if PARKED_ON[me as usize].load(Ordering::Acquire) != packed {
                        let oc = (t.owner_cpu as u32).wrapping_sub(1);
                        let owner_here = t.owner_cpu != 0
                            && (oc as usize) < crate::gdt::MAX_CPUS
                            && IN_IDLE[oc as usize].load(Ordering::Relaxed) == 0
                            && crate::percpu::current_task_of(oc) == (pid, tid);
                        let now = crate::time::ticks();
                        let age = now.saturating_sub(t.last_sched_tick);
                        if !owner_here && age > 200 {
                            t.state = ThreadState::Runnable;
                            t.owner_cpu = 0;
                            crate::diag::emit(
                                crate::diag::Domain::Sched,
                                0x7c,
                                packed,
                                3,
                                age,
                            );
                        }
                    }
                }
                if !matches!(t.state, ThreadState::Runnable) {
                    return None;
                }
            }
            // 切换途中（还压在原核栈上、尚未真正离开）：认领会双核共栈。
            // 放回队列，等原核在下一次调度点清位后再试。
            if t.in_transit {
                let ep = t.priority.saturating_add(t.prio_boost);
                rq_enqueue(pid, tid, ep, t.vruntime);
                return None;
            }
            // 另一核正停在这条线程的内核栈上（pick_next/yield_current 的
            // hlt）。只能送回那个核、由它原地恢复；在本核 iret 进它的
            // trap 帧就是两核共用一条栈。
            if let Some(c) = parked_elsewhere(packed_tid(pid, tid), me) {
                let ep = t.priority.saturating_add(t.prio_boost);
                rq_enqueue_on(c, pid, tid, ep, t.vruntime);
                // 那个核可能正 hlt（tickless 下 one-shot 可能已撤）——必须
                // 主动叫醒它，否则线程会一直躺在它的队列里没人跑。
                crate::apic::send_ipi(c as u8);
                static N: core::sync::atomic::AtomicU32 =
                    core::sync::atomic::AtomicU32::new(0);
                if N.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 4 {
                    crate::idt::serial_line("[SCHED] parked-stack handoff (not claiming)");
                    crate::idt::serial_hex_line("[SCHED] pid|tid=", packed_tid(pid, tid));
                    crate::idt::serial_hex_line("[SCHED] parked_cpu=", c as u64);
                }
                return None;
            }
            // 仍是别的核的 current（还没 park 的窗口）：此刻认领会两核共栈。
            // **不要**把线程丢给那个核——它可能正卡在内核里，丢过去就是饿死。
            // 放回本核队列下一轮再试；连续 8 次仍被占着就丢弃，交给就绪
            // 自愈（§12.66）重新入队。
            if current_elsewhere(packed_tid(pid, tid), me).is_some() {
                let ep = t.priority.saturating_add(t.prio_boost);
                if !noactivate_should_drop(packed_tid(pid, tid), 6) {
                    rq_enqueue(pid, tid, ep, t.vruntime);
                }
                return None;
            }
            t.state = ThreadState::Running;
            // 与状态在同一次持表内落 owner：认领是原子的，owner 才不会落后。
            t.owner_cpu = (me as u8).saturating_add(1);
            Some((t.affinity, t.priority, t.prio_boost, t.vruntime))
        });
        let Some((aff, prio, boost, vruntime)) = info else {
            if scanned >= 4096 {
                return None;
            }
            continue;
        };
        if !affinity_ok(aff, me) {
            // 退认领再交给亲和核：否则线程会停在 Running 而没人运行它。
            process::with_table(|procs| {
                if let Some(t) = procs
                    .iter_mut()
                    .find(|p| p.pid == pid)
                    .and_then(|p| p.threads.iter_mut().find(|t| t.tid == tid))
                {
                    if matches!(t.state, ThreadState::Running) {
                        t.state = ThreadState::Runnable;
                    }
                }
            });
            let target = first_affine_cpu(aff, me);
            rq_enqueue_on(target, pid, tid, prio.saturating_add(boost), vruntime);
            if target != me {
                crate::apic::send_ipi(target as u8);
            }
            continue;
        }
        return Some((pid, tid));
    }
}

/// Called from the trap stub (idt.rs) with the current thread's saved
/// kernel-stack RSP.  Returns the RSP to restore.  If a switch is needed,
/// saves `cur_rsp` into the current thread, activates the target thread's
/// address space + TSS, and returns the target's saved kernel-stack RSP.
/// 临时标记：信号帧已装填、handler 待执行（正式版可保留为调度提示）。
static SIG_ARMED: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
pub fn mark_sig_armed(pid: u32) {
    SIG_ARMED.store(pid, core::sync::atomic::Ordering::Relaxed);
}

/// 前任"每核一个在途槽"已删除（0005 §12.68）：`SWITCHED_FROM[cpu]` 只有
/// 一格，后一次切出会覆盖前一条线程的记录，被覆盖的那条 `in_transit`
/// 永远没人清 → 谁都不敢认领它。现在标记直接落在 `Thread::transit_cpu`
/// 上，由该核在调度点按标记**扫描**清理（见 `clear_in_transit`）。

/// 不可激活条目的观测与上限（0005 §12.60）。
///
/// `pick_next` 选中的目标线程若无法恢复（没有保存帧 / 仍被别的核占着），
/// 旧实现**无条件**把它再入队。当 `kstack_rsp` 永远补不上时（线程其实还
/// 在别的核上跑，或这条队列条目本身就是坏的），就形成
/// 「出队 → 拒绝 → 入队」的永久循环：本核的空闲路径变成空转，其它线程
/// 永远拿不到 CPU（§12.59 的现场：一条 init 的坏条目占住核，login 连
/// 提示符都打不出来，看上去像输入链路静默）。
///
/// 按 (cpu, pid|tid, 原因) 记连续次数：
///   * 原因 1 = kstack 未就绪 —— **立即丢弃**：没有保存帧就不可能恢复，
///     再入队只是把下一次拒绝排进日程；
///   * 原因 2 = 仍被别的核占着 —— 瞬态，允许重排，但连续 8 次后同样丢弃
///     （到那时已经不是竞态了）。
static NOACT_LAST: [core::sync::atomic::AtomicU64; crate::gdt::MAX_CPUS] =
    [const { core::sync::atomic::AtomicU64::new(0) }; crate::gdt::MAX_CPUS];
static NOACT_HITS: [core::sync::atomic::AtomicU32; crate::gdt::MAX_CPUS] =
    [const { core::sync::atomic::AtomicU32::new(0) }; crate::gdt::MAX_CPUS];
const NOACT_LIMIT: u32 = 8;

/// 记录一次"目标不可激活"，返回 `true` 表示应当**丢弃**该队列条目。
fn noactivate_should_drop(packed: u64, reason: u64) -> bool {
    let c = crate::percpu::cpu_id() as usize;
    let key = packed ^ (reason << 56);
    let hits = if c < crate::gdt::MAX_CPUS {
        if NOACT_LAST[c].load(Ordering::Acquire) == key {
            NOACT_HITS[c]
                .fetch_add(1, Ordering::Relaxed)
                .saturating_add(1)
        } else {
            NOACT_LAST[c].store(key, Ordering::Release);
            NOACT_HITS[c].store(1, Ordering::Relaxed);
            1
        }
    } else {
        1
    };
    let drop = reason == 1 || hits >= NOACT_LIMIT;
    // 结构化事件（唯一出口）：Domain::Sched code=1，a=pid|tid，b=连续次数，
    // c=原因（1=kstack 未就绪，2=仍被别的核占着，3=非 Runnable，4=in_transit，
    // 5=停在别的核栈上）。
    //
    // **采样**：绝不能"每次 drop 都打"。reason==1 的线程（Runnable 但没有
    // 保存帧）会被就绪自愈反复入队、每次都被 drop——现场 4 核启动阶段实测
    // 40 s 内刷出 **150 KiB** 串口，把诊断本身和整机都拖慢。这里改成：
    //   * 同一核上**新出现的 key**（hits==1）立即报一次；
    //   * 其余按 1/64 采样（每 256 次报 4 次），既有时间线又不刷屏。
    static REPORTED: AtomicU64 = AtomicU64::new(0);
    let n = REPORTED.fetch_add(1, Ordering::Relaxed);
    let sampled = (n % 256) < 4;
    // 只入环、不上串口：这是调度热路径事件，串口留给测试的文本断言
    //（逐次打印会把命令行输出冲出窗口）。真正停摆由 Sched 25/26/27 上报，
    // 崩溃时 `diag::dump_tail` 会把这里的事件一起倒出来。
    if hits == 1 || n < 8 || n.is_power_of_two() || sampled {
        crate::diag::record(
            crate::diag::Domain::Sched,
            1,
            packed,
            hits as u64,
            reason,
        );
    }
    if drop && c < crate::gdt::MAX_CPUS {
        // 丢弃一条 Runnable 条目是"线程可能永久不跑"的起点；把原因打出来。
        // 只在这一刻（连续第 8 次失败）报一次，不会刷屏。
        crate::diag::emit(
            crate::diag::Domain::Sched,
            0x79,
            packed,
            reason,
            (c as u64) << 32 | hits as u64,
        );
        NOACT_LAST[c].store(0, Ordering::Release);
        NOACT_HITS[c].store(0, Ordering::Relaxed);
    }
    drop
}

/// 清掉本核上一次切换的"在途"标记，并把该线程放回就绪队列。
///
/// 必须在**新的**调度点调用（pick_next / activate_and_restore / idle）：
/// 此时 CPU 已执行在别的线程的栈上，原线程确实离开了本核。
/// 用 try 锁：调用点可能已持有进程表锁，拿不到就留给下一个调度点。
fn clear_in_transit(me: u32) {
    let i = me as usize;
    if i >= crate::gdt::MAX_CPUS {
        return;
    }
    let tag = (me as u8).saturating_add(1);
    // **先**确认表锁拿到了再做任何清理：try 失败就整体留给下一个调度点
    // （每一步都可重入，重复执行是幂等的）。按**线程上的核标记**扫描，
    // 而不是每核一个槽——槽会被下一次切出覆盖，被覆盖的线程就永远没人清
    // （§12.68：现场 activate 连续命中"in_transit 未清"）。
    let _ = process::try_with_table(|procs| {
        for p in procs.iter_mut() {
            if !p.is_alive() {
                continue;
            }
            for t in p.threads.iter_mut() {
                if !t.in_transit || t.transit_cpu != tag {
                    continue;
                }
                // `pick_next` 先把出场线程标成 Runnable+in_transit，若随后发现
                // 目标不可用（kstack_rsp 未就绪 / owner 不符）就 `return cur_rsp`
                // 回到它——本核**其实没有离开这条栈**。这种情况下绝不能把它
                // 入队：它还在本核上跑，入队后别的核会认领它，两核共用同一
                // 内核栈（现场：CPU3 的 PID=3/TID=0 又被 CPU0 set_current）。
                let still_mine =
                    p.pid == crate::percpu::current_pid() && t.tid == crate::percpu::current_tid();
                t.in_transit = false;
                t.transit_cpu = 0;
                if still_mine {
                    if matches!(t.state, ThreadState::Runnable) {
                        t.state = ThreadState::Running;
                        t.owner_cpu = (crate::percpu::cpu_id() as u8).saturating_add(1);
                        t.last_cpu = crate::percpu::cpu_id() as u8;
                        t.last_sched_tick = crate::time::ticks();
                    }
                    continue;
                }
                // 只有它仍然是 Runnable 且不在队列里时才需要放回队列。
                if matches!(t.state, ThreadState::Runnable) {
                    let ep = t.priority.saturating_add(t.prio_boost);
                    rq_enqueue(p.pid, t.tid, ep, t.vruntime);
                }
            }
        }
    });
}

/// 本核此刻正停在**哪条线程的内核栈上**（`pid<<32|tid`，0 = 没停）。
///
/// `pick_next` / `yield_current` 在"本核没有可切目标"时会直接在当前线程的
/// 内核栈上 `sti;hlt`（这样醒来可以原地继续）。问题在于：线程一旦变成
/// Blocked 就可以被 `wake_thread` 唤醒并入队，另一核认领它以后会用它的
/// trap 帧 iret 进用户态——于是**两个核同时占用同一条 1 MiB 内核栈**：
/// 一个在用户态跑、另一个还压在内核栈深处；下一次 syscall 在栈顶压帧就
/// 覆盖了另一核的现场（现场：同一 PID/TID 出现在 CPU1/CPU2，RSP 都在
/// 0x8fe6000..0x90e6000，iretq 弹出 0x8001 / 用户态地址）。
///
/// 这个数组是"这条栈被占着"的唯一判据：认领方看到别的核停在该线程栈上，
/// 就把它入队到那个核、由那个核自己恢复，绝不跨核复用。
static PARKED_ON: [AtomicU64; crate::gdt::MAX_CPUS] =
    [const { AtomicU64::new(0) }; crate::gdt::MAX_CPUS];

/// 清属主（唯一入口）。Running 线程不允许无属主：那会让它既不进
/// Runnable 自愈、也不会被任何核认领（幽灵态）。违规时上报写入点，
/// `Sched 0x7e`：a=pid|tid，b=site，c=last_sched_tick。
pub(crate) fn clear_owner(t: &mut process::Thread, pid: u32, site: u16) {
    if t.state == ThreadState::Running {
        static N: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
        if N.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 16 {
            crate::diag::emit(
                crate::diag::Domain::Sched,
                0x7e,
                ((pid as u64) << 32) | t.tid as u64,
                site as u64,
                t.last_sched_tick,
            );
        }
    }
    t.owner_cpu = 0;
}

/// 把**当前线程**从 Blocked/Runnable 拉回 Running 的唯一入口（自唤醒/
/// 丢失唤醒防线用）。Running 必须带本核属主：只置 state 不置 owner 会留下
/// `Running + owner=0` 的幽灵线程（tty 170s 不读串口就是这么来的）。
/// 调用点必须确实是当前线程；否则会制造双核共栈，这里留证 `Sched 0x7f`。
pub(crate) fn resume_current(t: &mut process::Thread, pid: u32, site: u16) {
    let cpu = crate::percpu::cpu_id();
    if crate::percpu::current_pid() != pid || crate::percpu::current_tid() != t.tid {
        static N: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
        if N.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 8 {
            crate::diag::emit(
                crate::diag::Domain::Sched,
                0x7f,
                ((pid as u64) << 32) | t.tid as u64,
                site as u64,
                cpu as u64,
            );
        }
    }
    t.state = ThreadState::Running;
    t.owner_cpu = (cpu as u8).saturating_add(1);
    t.last_cpu = cpu as u8;
    t.last_sched_tick = crate::time::ticks();
}

#[inline]
fn packed_tid(pid: u32, tid: u32) -> u64 {
    ((pid as u64) << 32) | tid as u64
}

fn park_on_stack(pid: u32, tid: u32, me: u32) {
    let i = me as usize;
    if i < crate::gdt::MAX_CPUS {
        PARKED_ON[i].store(packed_tid(pid, tid), Ordering::Release);
    }
}

fn unpark(me: u32) {
    let i = me as usize;
    if i < crate::gdt::MAX_CPUS {
        PARKED_ON[i].store(0, Ordering::Release);
    }
}

/// 这条线程是否已经是**别的核的 `current`**（两核共栈的前兆）。
///
/// `parked_elsewhere` 只覆盖"已经停在 `hlt`"的窗口；从 `set_current` 到
/// 真正停驻之间还有一段（正在切换、或刚切到它的栈上还没 park）。这段时间
/// `PARKED_ON` 还没打标，但那个核**已经在这条线程的栈上**了。此时本核若
/// 认领/激活它，就是两核共用同一条 1 MiB 内核栈 → 栈顶 trap 帧被覆盖 →
/// iretq 弹野 RIP（现场 `[SCHED] DOUBLE-CURRENT pid=3 tid=0 me=0 c=1`
/// 紧接内核 #GP）。
fn current_elsewhere(packed: u64, me: u32) -> Option<u32> {
    if packed == 0 {
        return None;
    }
    let want = ((packed >> 32) as u32, packed as u32);
    for c in 0..crate::gdt::MAX_CPUS as u32 {
        if c != me && crate::percpu::current_task_of(c) == want {
            return Some(c);
        }
    }
    None
}

/// 这条线程的内核栈是否正被**别的**核停着；是则返回那个核。
fn parked_elsewhere(packed: u64, me: u32) -> Option<u32> {
    if packed == 0 {
        return None;
    }
    for c in 0..crate::gdt::MAX_CPUS {
        if c as u32 != me && PARKED_ON[c].load(Ordering::Acquire) == packed {
            return Some(c as u32);
        }
    }
    None
}

// -----------------------------------------------------------------------
// 停摆取证（V12 诊断）：PARKED_ON 指向某条线程，但该核已经不在 idle。
//
// 正常窗口只有“unpark 前后到真正切走”的几条指令；持续 >50 tick 说明
// 那个核卡在 IF=0 的自旋/锁里，或 IPI/定时器再也进不来。打印每核的
// LAST_TRAP_RIP / EPI 阶段 / 当前线程 / CUR_KSTACK，直接定位停在哪一步。
// -----------------------------------------------------------------------
static PARK_STUCK_SINCE: [AtomicU64; crate::gdt::MAX_CPUS] =
    [const { AtomicU64::new(0) }; crate::gdt::MAX_CPUS];

fn check_parked_stuck() {
    let now = crate::time::ticks();
    let mut hits: [(u32, u64); crate::gdt::MAX_CPUS] = [(0, 0); crate::gdt::MAX_CPUS];
    let mut n = 0usize;
    for c in 0..crate::gdt::MAX_CPUS {
        let packed = PARKED_ON[c].load(Ordering::Acquire);
        let idle = IN_IDLE[c].load(Ordering::Relaxed) != 0;
        if packed == 0 || idle {
            PARK_STUCK_SINCE[c].store(0, Ordering::Relaxed);
            continue;
        }
        let since = PARK_STUCK_SINCE[c].load(Ordering::Relaxed);
        if since == 0 {
            PARK_STUCK_SINCE[c].store(now, Ordering::Relaxed);
        } else if now.saturating_sub(since) > 50 && n < hits.len() {
            hits[n] = (c as u32, packed);
            n += 1;
        }
    }
    if n == 0 {
        return;
    }
    static REPORTED: AtomicU64 = AtomicU64::new(0);
    if REPORTED.fetch_add(1, Ordering::Relaxed) >= 8 {
        return;
    }
    for (c, packed) in hits.iter().take(n) {
        let c = *c as usize;
        let pid = (*packed >> 32) as u32;
        let tid = *packed as u32;
        let (cur_pid, cur_tid) = crate::percpu::current_task_of(c as u32);
        // 结构化事件（唯一诊断出口）：
        //   40: a=pid|tid, b=(cpu<<32)|epi, c=trap_rip
        //   41: a=pid|tid, b=(state<<8)|owner, c=(last_cpu<<32)|(ipc_kind<<8)|in_transit
        //   42: a=pid|tid, b=kstack_top, c=kstack_rsp
        //   43: a=cpu, b=current pid|tid
        crate::diag::emit(
            crate::diag::Domain::Sched,
            40,
            *packed,
            ((c as u64) << 32)
                | crate::idt::EPI_STAGE[c].load(Ordering::Relaxed),
            crate::idt::LAST_TRAP_RIP[c].load(Ordering::Relaxed),
        );
        crate::diag::emit(
            crate::diag::Domain::Sched,
            43,
            c as u64,
            packed_tid(cur_pid, cur_tid),
            0,
        );
        let snap = process::try_with_table(|procs| {
            procs
                .iter()
                .find(|p| p.pid == pid)
                .and_then(|p| p.threads.iter().find(|t| t.tid == tid))
                .map(|t| {
                    (
                        t.state as u8 as u64,
                        t.owner_cpu as u64,
                        t.last_cpu as u64,
                        t.kernel_stack_top,
                        t.kstack_rsp,
                        t.ipc_wait_kind as u64,
                        t.in_transit as u64,
                    )
                })
        });
        if let Some(Some(s)) = snap {
            crate::diag::emit(
                crate::diag::Domain::Sched,
                41,
                *packed,
                (s.0 << 8) | s.1,
                (s.2 << 32) | (s.5 << 8) | s.6,
            );
            crate::diag::emit(
                crate::diag::Domain::Sched,
                42,
                *packed,
                s.3,
                s.4,
            );
        }
    }
}

/// 回到"当前线程"之前重新认领。
///
/// 停驻期间它可能已被 `wake_thread` 置为 Runnable 并入队。恢复执行前必须
/// 走和 `next_runnable` 相同的原子认领（Runnable → Running + owner），
/// 否则本核 iret 回去、另一个核又从队列里认领它 = 双核共栈。
/// 返回 false 表示本核无权再回到它（已阻塞/已被别的核拿走），调用方必须
/// 继续选别的目标。
fn claim_current(pid: u32, tid: u32) -> bool {
    let me = crate::percpu::cpu_id();
    let owner = (me as u8).saturating_add(1);
    process::with_table(|procs| {
        let Some(t) = procs
            .iter_mut()
            .find(|p| p.pid == pid)
            .and_then(|p| p.threads.iter_mut().find(|t| t.tid == tid))
        else {
            return false;
        };
        if matches!(t.state, ThreadState::Running) {
            return t.owner_cpu == owner;
        }
        if matches!(t.state, ThreadState::Runnable) && !t.in_transit {
            t.state = ThreadState::Running;
            t.owner_cpu = owner;
            t.last_cpu = me as u8;
            t.last_switch_ticks = crate::time::ticks();
            // 唤醒方可能已把它入队（甚至入到别的核）；本核接管后必须撤掉，
            // 否则它会以 Runnable 出现在队列里被第三个核再认领一次。
            rq_remove_all(pid, tid);
            return true;
        }
        false
    })
}

/// 记录"正在本核用户态运行"的线程的恢复帧（trap frame 指针）。
/// 只在 `pick_next` 因自唤醒/重新认领而**直接 iret 回本线程**时调用：
/// 该路径没有走切出保存，若不补记，线程首次阻塞后 `kstack_rsp` 会一直是 0，
/// 之后被任何核选中都只能按 "target kstack unset" 丢弃（自愈也跳过它，
/// 因为它看起来像"构造中的线程"）——init 永久停摆就是这么来的。
fn save_kstack_rsp(pid: u32, tid: u32, rsp: u64) {
    let _ = process::try_with_table(|procs| {
        if let Some(p) = procs.iter_mut().find(|p| p.pid == pid) {
            if let Some(t) = p.threads.iter_mut().find(|t| t.tid == tid) {
                if t.kstack_rsp != rsp {
                    t.kstack_rsp = rsp;
                }
            }
        }
    });
}

pub extern "C" fn pick_next(cur_rsp: u64) -> u64 {
    check_procs_held(2);
    // 已经离开上一线程的栈：清它的"在途"标记并放回就绪队列（§12.36.7）。
    clear_in_transit(crate::percpu::cpu_id());
    // 内核栈延迟释放：退休的栈要等本核确实离开它之后才还给 PMM
    // （见 process_table::retire_kstack —— 提前释放会让堆把栈覆盖成数据）。
    crate::process::drain_kstack_graveyard();
    // 页表同样延迟 2s 退休（防止另一核还持有该 CR3）；退休队列必须有独立
    // 的时间驱动排空口，否则最后一批退出的页表帧永远不还 PMM（forktest
    // 实测 30 次 fork/exit 稳定残留 960 KiB）。
    crate::pmm::drain_table_graveyard();
    // 帧 quarantine 的到期排空放在 tick（100Hz），不能放 pick_next：后者
    // 每个 syscall/trap 都要跑，给它加一次 PMM 锁会把最热的路径串行化。
    // 页后备 heap extent 同样延迟 2 s 回收（见 heap::retire_extent）：
    // 这里只排空到期的，真正的 free_frames 在锁外做。
    crate::heap::drain_extents();
    // V11：先让本核跟上 TLB epoch，再回收过了宽限期的退休帧。
    crate::tlb::sync_epoch();
    crate::tlb::drain();
    let returns_to_user = frame_returns_to_user(cur_rsp);
    if returns_to_user {
        // 外层 trap（真实用户帧）：本核已经站在当前线程的栈上，上一段
        // "停在某条线程栈上"到此结束。嵌套内核帧不能清——那正是停驻本身。
        unpark(crate::percpu::cpu_id());
    }
    // A timer/AHCI IRQ can nest inside a syscall or other kernel code.  The
    // user scheduler cannot switch CR3 while that ring-0 frame is live: the
    // interrupted kernel path may immediately access MMIO or kernel data.
    // Defer the pending reschedule until the outer user-originated trap.
    if !returns_to_user {
        return cur_rsp;
    }
    // 信号 handler 帧刚装填：立即继续本线程执行 handler，不允许切走。
    // 否则装填帧会被挂起的 resched 竞态推迟到不知何时（SIGCHLD 已消费，
    // handler 不跑 = sudo-rs event loop 永久挂死）。handler 执行完后由
    // sigreturn 恢复原上下文，被推迟的切换由后续 tick 完成。
    //
    // 必须放在内核帧早退之后：IF=1 后嵌套中断也会进本函数，内核帧上
    // swap 掉 SIG_ARMED 会把"刚装填的用户 handler"标记提前吞掉。
    let armed = SIG_ARMED.swap(0, core::sync::atomic::Ordering::Relaxed);
    if armed != 0 && armed == current_pid() {
        restore_current_address_space();
        return cur_rsp;
    }
    if !need_resched() {
        // Trap handling runs on the kernel page table. Restore the current
        // process page table before returning to ring 3 even when no task
        // switch was requested.
        if returns_to_user {
            restore_current_address_space();
        }
        return cur_rsp;
    }
    set_resched(false);

    // SCHED_FIFO：同优先级不轮转。
    //
    // POSIX 规定 FIFO 线程只在三种情况下让出 CPU：自己阻塞/退出、被更高
    // 优先级抢占、显式 sched_yield。此前这里只要 need_resched 就从运行队列
    // 队头取一个线程——同优先级的另一个 FIFO 线程因此会顶掉当前线程，
    // 表现成 RR 语义（rtstress 实证：B 先于 A 完成，FIFO 排序被破坏）。
    //
    // 在真正切换前挡一道：当前是 FIFO、自身仍可运行、且队里没有更高
    // 优先级的 band，就继续跑当前线程。
    if let Some((class, eff)) = current_class_and_prio_try() {
        if class == SCHED_FIFO {
            let cur_band = (eff >> 5) as usize;
            let higher_pending = with_rq(crate::percpu::cpu_id(), |q| {
                q.highest_band().is_some_and(|b| b > cur_band)
            });
            if !higher_pending {
                let pid = current_pid();
                let tid = current_tid();
                let cur_alive = process::try_with_table(|procs| {
                    procs
                        .iter()
                        .find(|p| p.pid == pid)
                        .and_then(|p| p.threads.iter().find(|t| t.tid == tid))
                        .is_some_and(|t| {
                            matches!(t.state, ThreadState::Runnable | ThreadState::Running)
                        })
                })
                .unwrap_or(false);
                if cur_alive {
                    if returns_to_user {
                        restore_current_address_space();
                    }
                    return cur_rsp;
                }
            }
        }
    }

    let target = loop {
        if let Some(t) = next_runnable() {
            break t;
        }
        // 已阻塞退出且没有后继。执行 sti;hlt 睡到下一个中断（PIT 100Hz
        // 周期醒来），醒来重选：中断处理可能唤醒了睡眠线程、或 tick 报
        // 到期睡眠者放归队列。嵌套中断（在内核帧上进入）用
        // frame_returns_to_user 按在 pick_next 入口之外，只会 iret 回 hlt。
        //
        // **这段 hlt 睡在当前线程自己的内核栈上**（为了能原地醒来继续）。
        // 因此停驻期间必须让别的核无法认领这条线程：wake_thread 会把它从
        // Blocked 置回 Runnable 并入队，另一个核若不看 PARKED_ON 就会用它
        // 的 trap 帧 iret 进用户态——两个核共用一条 1 MiB 栈，下一次
        // syscall 在栈顶压帧就盖掉本核的现场（野跳 RIP=0x8001）。
        let (cur_pid, cur_tid) = (current_pid(), current_tid());
        if claim_current(cur_pid, cur_tid) {
            unpark(crate::percpu::cpu_id());
            if returns_to_user {
                // 重新认领的是**本核正在跑的线程**：它可能刚被定时器唤醒
                // （首次阻塞后 kstack_rsp 还是 0），但本核直接 iret 回它，
                // 没有走下面的切出保存。必须把当前 trap 帧记成恢复点，
                // 否则别的核以后选中它时只能按 "kstack unset" 丢弃。
                save_kstack_rsp(cur_pid, cur_tid, cur_rsp);
                restore_current_address_space();
            }
            return cur_rsp;
        }
        park_on_stack(cur_pid, cur_tid, crate::percpu::cpu_id());
        // 与 `idle_loop` 同一纪律：本核已经不在**上一条**线程的栈上，必须把
        // 该核负责清的 `in_transit` 标记清掉。缺这一步时，一条"切出后直接
        // 阻塞、本核又无后继"的线程会永远带着 in_transit：任何核认领它都
        // 只会把它重新入队（`next_runnable` 的 in_transit 分支），于是
        // `next_runnable` 反复"出队→入队"，本核 IF=0 空转、整机停摆
        // （现场：RIP 落在 `next_runnable+0x9ec` 的入队路径，串口静默）。
        // 当前停驻线程若是 Blocked，这里只清标记不动状态；PARKED_ON 仍
        // 阻止别的核在它的栈上跑（认领方会把它送回本核恢复）。
        clear_in_transit(crate::percpu::cpu_id());
        // 进 hlt 前自愈卡住的定时器 EOI（否则这一睡就再没人 tick）。
        heal_stuck_timer_eoi();
        // P2 halt-on-idle  ʡ  ȴ   ģʽ??zombie_reschedule          
        // 若线程已被唤醒（IPI / timer 直接切走，idle_wakeup_check），
        // 鍚﹀垯鍥炲埌寰幆閲嶉€夈€?
        crate::percpu::set_in_idle(true);
        // 入 hlt 前复查本核队列：IPI 若在 set_in_idle 之前到达，
        // idle_wakeup_check 会直接返回；这里看到活就撤销停机重选。
        if with_rq(crate::percpu::cpu_id(), |q| q.count) > 0 {
            crate::percpu::set_in_idle(false);
            continue;
        }
        idle_mark(1);
        unsafe { core::arch::asm!("sti", "hlt", options(nomem, nostack)); }
        idle_mark(0);
        crate::percpu::set_in_idle(false);
    };
    let (from_pid, from_tid) = (current_pid(), current_tid());
    let (to_pid, to_tid) = target;
    // 不打 flight::trace(7)：上下文切换频率会瞬间冲掉整个飞行环，
    // 使记录器对其他诊断失效（2026-09-29 fsmod 快照调试期间确认）。
    if from_pid == to_pid && from_tid == to_tid {
        // next_runnable 已把当前线程重新认领为 Running/owner=本核；停驻
        // 标记到此结束（本核仍站在它的栈上，但所有权已经落账）。
        unpark(crate::percpu::cpu_id());
        if returns_to_user {
            // 同 claim_current：自唤醒直接 iret 回本线程，必须补记恢复帧。
            save_kstack_rsp(from_pid, from_tid, cur_rsp);
            restore_current_address_space();
        }
        return cur_rsp;
    }

    let mut procs = process::table_locked();

    // Save current thread's kernel RSP; make it eligible for a later
    // round-robin turn. Blocking syscalls set ThreadState::Blocked before
    // requesting a schedule, so they remain excluded without changing the
    // process-level lifecycle state.
    // Also save FPU state for the outgoing thread while TS is still clear.
    if let Some(p) = procs.iter_mut().find(|p| p.pid == from_pid) {
        if let Some(t) = p.threads.iter_mut().find(|t| t.tid == from_tid) {
            t.kstack_rsp = cur_rsp;
            // 诊断：帧在切出时就已经坏了吗？
            crate::idt::note_bad_ss(2, cur_rsp as *const crate::idt::TrapFrame);
            // P4.5：切出线程回就绪队列，唤醒亲和按 last_cpu。
t.last_cpu = crate::percpu::cpu_id() as u8;
            // CFS：更新 vruntime（运行段增量），记录 min_vruntime。
            // FIFO/RR：vruntime 保持 0，不参与 CFS 排序。
            if t.sched_class != SCHED_FIFO {
                let now = crate::time::ticks();
                let base = if t.vruntime == 0 { current_min_vruntime() } else { t.vruntime };
                // 运行段增量要钳制:线程创建时 last_switch_ticks=0,若它
                // 一直未被切出,第一次切出会把"整机 uptime"计入 vruntime,
                // 该线程随即被排到队尾而饿死数十秒(单核实测 20s 级停顿)。
                let delta = now.saturating_sub(t.last_switch_ticks).min(2);
                t.vruntime = base.wrapping_add(delta);
                note_vruntime(t.vruntime);
            }
            if matches!(t.state, ThreadState::Running | ThreadState::Runnable) {
                t.state = ThreadState::Runnable;
                // 交出 CPU：清 owner（否则下一个核会误判"已在别处运行"）。
                clear_owner(t, from_pid, 7);
                // P2：出场的可运行线程回到就绪队列，等下一轮轮转
                // （dequeue 时移出并置 Running）。
                // S1: FIFO 被抢占后回到队首以保持次序；OTHER/RR 回到队尾轮转。
                let ep = t.priority.saturating_add(t.prio_boost);
                if t.sched_class == SCHED_FIFO {
                    rq_enqueue_front(from_pid, from_tid, ep);
                } else {
                    rq_enqueue(from_pid, from_tid, ep, t.vruntime);
                }
            } else if matches!(t.state, ThreadState::Blocked) {
                // A thread can be preempted onto the queue (Runnable) and then
                // block before it runs again; remove the stale entry so it is
                // not dequeued while Blocked.
                rq_remove_all(from_pid, from_tid);
            }
            // 本线程此刻仍在**本核**上跑（还没换栈）：无论它现在是
            // Runnable 还是 Blocked，都必须置在途标记 —— 任何核都不得在
            // 本次切换完成前认领它（否则双核共栈）。
            //
            // 旧实现只在 Running|Runnable 分支里打标：Blocked 线程被唤醒后
            // （enqueue_woken 清 owner、入队）可能在本核执行完
            // `set_current(target)` 到真正 `mov rsp,to_rsp` 之间被另一核
            // 认领并 iret —— 此时 current_task_of(本核) 已是 target，
            // `current_elsewhere` 兜不住，两核共用同一条内核栈，trap 帧
            // 互相覆盖 → iretq 弹坏帧（`error_code` 指向不存在的 SS）。
            // 标记放在线程上并记下"由本核负责清"（§12.68）。
            t.in_transit = true;
            t.transit_cpu = (crate::percpu::cpu_id() as u8).saturating_add(1);
            // Only save FPU state if CR0.TS is clear (i.e. the outgoing
            // thread has actually used the FPU since it was last restored).
            // If TS=1 the thread never touched the FPU this quantum; its
            // saved state is still valid from the last context switch.
            // Calling fpu_save with TS=1 would fault (#NM) and, since we
            // already hold the process table lock, cause a deadlock.
            let cr0: u64;
            unsafe { core::arch::asm!("mov {}, cr0", out(reg) cr0, options(nostack, nomem)); }
            if cr0 & 8 == 0 {
                unsafe { fpu_save(&mut t.fpu_state); }
                t.fpu_valid = true;
            }
        }
    }

    // Activate target thread.
    let mut to_rsp = cur_rsp;
    let mut to_fs_base = 0u64;
    let mut target_pd = vmm::UserPageDir::invalid();
    if let Some(p) = procs.iter_mut().find(|p| p.pid == to_pid) {
        // 信号唤醒判定：端口读等待被信号打断时必须结束本次读（见
        // settle_pending），否则 trap 动作会一直拖到端口下次有数据。
        let deliverable = p.sig_pending & !p.sig_blocked;
        if let Some(t) = p.threads.iter_mut().find(|t| t.tid == to_tid) {
            if t.kstack_rsp == 0 || t.kernel_stack_top == 0 {
                // 没有保存帧 = **不可能恢复**（kstack_rsp 只在线程切走时
                // 写入）。旧实现把它再入队，结果本核反复"出队→拒绝→入队"
                // 空转，其它线程（login）永远拿不到 CPU（§12.59/§12.60）。
                let _ = noactivate_should_drop(packed_tid(to_pid, to_tid), 1);
                // 已被 next_runnable 认领为 Running；丢弃条目前退回 Runnable，
                // 让该线程自己的切换/唤醒路径重新入队（如果它还活着）。
                // **必须同时清 owner_cpu**：`next_runnable` 的认领把 owner 写成了
                // 本核，但本核已经放弃它；留着会让"就绪态丢失自愈"（§12.66，
                // 条件是 owner==0 且不在任何队列）接不住这条线程。
                t.state = ThreadState::Runnable;
                clear_owner(t, to_pid, 5);
                static NK: core::sync::atomic::AtomicU32 =
                    core::sync::atomic::AtomicU32::new(0);
                if NK.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 4 {
                    crate::idt::serial_line("[SCHED] no-switch: target kstack unset (drop entry)");
                    crate::idt::serial_hex_line("[SCHED] from pid|tid=", packed_tid(from_pid, from_tid));
                    crate::idt::serial_hex_line("[SCHED] to   pid|tid=", packed_tid(to_pid, to_tid));
                }
                return cur_rsp;
            }
            // 双核共栈防线（最后一道）：若另一核仍标记它在跑（owner≠本核且
            // 状态已经是 Running，说明认领归属不干净），绝不切过去——两个核
            // 共用一个内核栈会让 trap 帧互相覆盖、iretq 弹出垃圾 CS。
            // 判断用的是**赋值前**的状态，避免把合法 Runnable 线程误拒。
            let me = (crate::percpu::cpu_id() as u8).saturating_add(1);
            let owner = t.owner_cpu;
            if t.state == ThreadState::Running && owner != 0 && owner != me {
                static N: core::sync::atomic::AtomicU32 =
                    core::sync::atomic::AtomicU32::new(0);
                if N.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 4 {
                    crate::dmesg::log(
                        crate::dmesg::LOG_ERR,
                        "[SCHED] double-run refused (thread already running on another cpu)",
                    );
                    crate::idt::serial_line("[SCHED] no-switch: target owned by another cpu");
                    crate::idt::serial_hex_line("[SCHED] from pid|tid=", packed_tid(from_pid, from_tid));
                    crate::idt::serial_hex_line("[SCHED] to   pid|tid=", packed_tid(to_pid, to_tid));
                }
                t.state = ThreadState::Runnable;
                // 瞬态（另一核可能马上放掉）→ 允许重排；但同一条目连续
                // 8 次仍被占着就不是竞态了，丢弃免得本核空转（§12.60）。
                if !noactivate_should_drop(packed_tid(to_pid, to_tid), 2) {
                    let ep2 = t.priority.saturating_add(t.prio_boost);
                    rq_enqueue(to_pid, to_tid, ep2, t.vruntime);
                } else {
                    // 丢弃时同样要清 owner，交给"就绪态丢失自愈"（§12.66）
                    // 兜底；否则 owner 还指着本核，自愈扫描不会被触发。
                    clear_owner(t, to_pid, 6);
                }
                return cur_rsp;
            }
            t.state = ThreadState::Running;
            // owner 统一编码为 cpu+1（0 = 无属主）；本函数开头已把 me 定义成
            // 该标签（与下面的双认领检查同一含义）。这里不能再 +1。
            t.owner_cpu = me;
            if !settle_pending(t, to_pid, deliverable) {
                return cur_rsp;
            }
            t.last_switch_ticks = crate::time::ticks();
            // 活性信号：每次被调度器选中运行都刷新。轻负载服务每次运行
            // 不足一个 10ms tick，runtime_ticks 不推进，但 last_sched_tick
            // 必推进；init 看门狗以此判僵死（不误杀）。
            t.last_sched_tick = crate::time::ticks();
            // P4.5：切出线程回就绪队列（同 740）。
t.last_cpu = crate::percpu::cpu_id() as u8;
            to_rsp = t.kstack_rsp;
            // 诊断：帧在激活取出时坏了吗？（可与 tag=2 对比定位区间）
            crate::idt::note_bad_ss(3, to_rsp as *const crate::idt::TrapFrame);
            to_fs_base = t.user_fs_base;
            let kstk = t.kernel_stack_top;
            if kstk != 0 {
                gdt::set_kernel_stack(kstk);
                // 用户态 trap 帧在本线程内核栈的**固定**位置（栈顶往下
                // 一个 TrapFrame）。切线程时必须把 per-CPU 的
                // `current_trapframe` 一起换掉：
                //
                // 旧实现只在 trap 入口写它，切到别的线程后仍指向"上一个
                // 被中断的线程"的帧。被切走的线程在内核里恢复执行时（阻塞型
                // syscall 重放）调用 `block_and_restart_syscall()`，会对**别人
                // 的栈**做 `(*fr).rip -= 2` —— 直接改写别的线程栈上的返回地址，
                // 随后 `ret` 弹出一个野地址（现场：RIP 落在镜像外几 GB，
                // 值与纳秒时刻同量级，栈上成对出现相差 2 的地址）。
                crate::syscall::set_current_trapframe(
                    kstk - core::mem::size_of::<crate::idt::TrapFrame>() as u64,
                );
            }
        }
        p.state = ProcState::Running;
        target_pd = p.page_dir;
    }

    drop(procs);
    if target_pd.is_valid() {
        vmm::switch_pd(&target_pd);
    }

    set_current(to_pid, to_tid);
    unsafe {
        // **总是**让 FS_BASE 等于该线程记录的 `user_fs_base`（含 0）。
        //
        // 旧行为在 `user_fs_base == 0` 时"保留 CPU 当前值"，理由是"用户态
        // wrfsbase 设置的内核未记录"——但**全仓库没有用户态 wrfsbase**；
        // 代价是 exec 后/内核线程切入时带着上一个进程的 FS 基址（CR3 已换，
        // 要么未映射 #PF，要么撞进别人内存）。§12.71
        if to_fs_base != crate::percpu::rdmsr(crate::percpu::IA32_FS_BASE) {
            crate::percpu::wrmsr(crate::percpu::IA32_FS_BASE, to_fs_base);
        }
        // Lazy FPU restore: set CR0.TS so the first FPU instruction in the
        // new thread triggers #NM, at which point we FXRSTOR its saved state.
        cr0_set_ts();
    }

    // 切到另一条线程前复位本核 lockdep 状态：新线程不能继承上一个
    // 线程的持锁栈/IRQ 深度；若上一个线程确实带着锁切换（违反
    // CONCURRENCY.md 铁律 2），on_context_switch 会先报现场。
    if to_rsp != cur_rsp {
        crate::sync::lockdep::on_context_switch();
    }
    to_rsp
}

// -----------------------------------------------------------------------
// Enter user mode for the first time (iretq into ring 3)
// Called after ELF is loaded.
// -----------------------------------------------------------------------
pub fn enter_user(
    entry: u64,
    user_stack: u64,
    kern_stack: u64,
    pd: &vmm::UserPageDir,
    pid: u32,
    tid: u32,
) -> ! {
    // Make syscalls issued by this process resolve to the right proc entry.
    set_current(pid, tid);
    // 从这里开始这条线程**确实在本核上跑**：必须落成 Running + owner。
    // spawn() 只把它置 Runnable（不入队），若就让它这样跑，任何认领路径
    // （next_runnable / activate_and_restore）都会把它当就绪线程再跑一遍
    // ——两个核共用同一条内核栈（boot 期 init 的野跳就是这么来的）。
    let me = crate::percpu::cpu_id();
    crate::process::with_table(|procs| {
        if let Some(p) = procs.iter_mut().find(|p| p.pid == pid) {
            if let Some(t) = p.threads.iter_mut().find(|t| t.tid == tid) {
                let now = crate::time::ticks();
                t.state = ThreadState::Running;
                t.owner_cpu = (me as u8).saturating_add(1);
                t.last_cpu = me as u8;
                // CFS：更新 last_switch 为本核就绪队列最小值，供新线程起步。
                t.last_switch_ticks = now;
                t.last_sched_tick = now;
            }
        }
    });
    // 同一线程可能在别的核队列里留过条目：进入用户态前必须清掉，否则它
    // 会以 Runnable 被第三个核认领。
    rq_remove_all(pid, tid);

    // Set TSS rsp0 = kernel stack (so interrupts from ring-3 land here)
    gdt::set_kernel_stack(kern_stack);
    let fs_base = process::with_thread(pid, tid, |t| t.user_fs_base).unwrap_or(0);
    unsafe {
        crate::percpu::wrmsr(crate::percpu::IA32_FS_BASE, fs_base);
    }

    // Switch to the process address space.  The user PML4 shares the kernel's
    // low-memory identity map (PML4[0]), so the kernel code/stack we run below
    // remain accessible after the CR3 switch.
    vmm::switch_pd(pd);

    // 存量修复:与 pick_next/activate_and_restore 对齐,首次进入用户态前
    // 置 CR0.TS——新线程首次 FPU 访问走 #NM → fresh 线程恢复硬件 init
    // 默认态,不继承引导/前一进程的遗留寄存器。
    unsafe { cr0_set_ts() };

    // 初始 TrapFrame + 统一出口（KPTI：出口会把帧复制到入口栈、切到该进程
    // 的用户 CR3 再 iretq；用户 CR3 里只有入口页白名单，没有内核映射）。
    crate::kti::enter_user(entry, user_stack)
}

// -----------------------------------------------------------------------
// Yield: block current thread and request a reschedule.  The actual switch
// happens when control returns to the trap stub (pick_next).
// -----------------------------------------------------------------------

/// 把当前线程标记为 Blocked 并移出就绪队列。
///
/// **必须在发布到任何等待队列之前调用**（且最好在释放"保护唤醒者"的
/// 那把锁之前），否则唤醒者在这个窗口里 `wake_thread` 只会看到 Running，
/// 唤醒丢失 → 互斥锁/条件变量永久卡死。
///
/// 若窗口内已经发生过一次唤醒（`wake_pending`），本函数放弃阻塞并
/// 返回 `false`，调用方应当直接重试而不是让出。
pub fn park_current_prepare() -> bool {
    let cur_pid = current_pid();
    let cur_tid = current_tid();
    let park = process::with_thread(cur_pid, cur_tid, |t| {
        if matches!(t.state, ThreadState::Running) {
            // 只有 Running（正在本核运行、主动让出）才降级为 Blocked。
            // 已 Blocked/Exited 的不得覆盖：覆盖会让 rq_remove_all 清掉
            // 刚入队的条目 -> 唤醒丢失 -> 服务线程停滞 -> watchdog 误杀。
            t.state = ThreadState::Blocked;
            // 主动让出：清 owner，唤醒方才能重新调度它。
            clear_owner(t, cur_pid, 8);
            true
        } else {
            false
        }
    })
    .unwrap_or(false);
    // 阻塞线程必须离开就绪队列（防饿死；yield 时线程通常本就不在队列）。
    if park {
        rq_remove_all(cur_pid, cur_tid);
    }
    park
}

pub fn yield_current() {
    let _ = park_current_prepare();
    // 直接切走（noreturn）前必须把**当前**用户 trap 帧记成恢复点：本路径
    // 绕过了 pick_next 里 `t.kstack_rsp = cur_rsp` 的那一步。缺这一步时，
    // 首次运行就 blocking（enter_user 之后第一个 syscall 走 poll/锁等待）
    // 的线程 kstack_rsp 仍是 0，之后被选中时只能被 "target kstack unset"
    // 丢弃 → 出队/丢弃循环，init/fpmd 停摆。
    //
    // 这里**无条件**写（不再要求 park_current_prepare 返回 true）：线程可能
    // 已经在锁内被标记 Blocked（poll/mutex 的 in-lock park），随后才调用本
    // 函数；那条路径同样会从这里切走、同样需要恢复帧。内核工作线程没有用户
    // 帧，靠 cs 检查排除。
    {
        let fr = crate::percpu::current_trapframe();
        if fr != 0 {
            let user_frame = unsafe { (*(fr as *const crate::idt::TrapFrame)).cs & 3 == 3 };
            if user_frame {
                let pid = current_pid();
                let tid = current_tid();
                let _ = process::with_thread(pid, tid, |t| {
                    t.kstack_rsp = fr;
                });
            }
        }
    }
    // P6：内核态显式让出。pick_next 只在 trap 返回用户态时切换。
    // 若阻塞点位于内核循环（如 ptrace syscall-stop 自旋、同步等待等），
    // 仅置 resched 标志会永远不被消费，同步就绪线程饿死。这里直接从
    // 本核队列激活下一个就绪线程（noreturn 切走）；队列空才 hlt 等中断。
    let mut next = None;
    {
        let procs = process::table_locked();
        let mut scanned = 0u32;
        loop {
            let Some((pid, tid, _band, _vr)) = rq_dequeue_highest_band() else { break };
            scanned = scanned.saturating_add(1);
            let (found, runnable) = procs
                .iter()
                .find(|p| p.pid == pid)
                .map_or((false, false), |p| {
                    p.threads
                        .iter()
                        .find(|t| t.tid == tid)
                        .map_or((false, false), |t| {
                            (true, matches!(t.state, ThreadState::Runnable))
                        })
                });
            if !found {
                // Thread already gone from the table: stale entry, drop it.
                if scanned >= 4096 {
                    break;
                }
                continue;
            }
            if !runnable {
                // stale non-Runnable residue dropped here; wake_thread re-enqueues
                if scanned >= 4096 {
                    break;
                }
                continue;
            }
            next = Some((pid, tid));
            break;
        }
    }
    if let Some((pid, tid)) = next {
        // 自切换防护：park 期间被唤醒会把自己重新入队。若选中的正是
        // 当前线程，直接返回让调用方重试（绝不能 activate_and_restore
        // 自己——那会重放当前 trap frame，把系统调用再执行一遍）。
        if pid == current_pid() && tid == current_tid() {
            return;
        }
        activate_and_restore(pid, tid); // noreturn
    }
    // 本核队列空：短暂 idle（sti;hlt）等中断唤醒（PIT/IPI 打断后返回）。
    // 这里必须循环处理：唤醒可能发生在“扫描之后、置 in_idle 之前”，
    // 只 hlt 一次就返回会让已入队的线程等到本线程下一次 trap。
    let (cur_pid, cur_tid) = (current_pid(), current_tid());
    let cpu = crate::percpu::cpu_id();
    loop {
        // 先认领本核队列里的目标（可能是上一轮扫描之后才入队的）。
        if let Some((pid, tid)) = next_runnable() {
            if pid != cur_pid || tid != cur_tid {
                activate_and_restore(pid, tid);
            }
        }
        if claim_current(cur_pid, cur_tid) {
            unpark(cpu);
            return;
        }
        park_on_stack(cur_pid, cur_tid, cpu);
        crate::percpu::set_in_idle(true);
        // 入 hlt 前复查：IPI 在 set_in_idle 之前到达时 handler 会直接返回，
        // 队列里可能已经有活；看到就撤销停机并重新调度。
        if with_rq(cpu, |q| q.count) > 0 {
            crate::percpu::set_in_idle(false);
            unpark(cpu);
            continue;
        }
        heal_stuck_timer_eoi();
        crate::prof::idle_halt();
        idle_mark(1);
        unsafe { core::arch::asm!("sti; hlt", options(nomem, nostack)); }
        idle_mark(0);
        crate::percpu::set_in_idle(false);
        unpark(cpu);
    }
}

/// 内核栈内阻塞：保存当前内核上下文并切到下一个就绪线程；被唤醒后从
/// 本函数返回，调用点继续执行（**不重放 syscall**）。
///
/// 与 `yield_current()` 的区别：不把用户 TrapFrame 写成恢复点，而是把
/// 内核 RSP 存进一个 `cs=0x08` 的合成 TrapFrame，唤醒时经同一出口 iretq
/// 回来（`kti_return_frame` 对 ring0 帧不切 CR3）。
///
/// 调用前必须：
///   * `park_current_prepare()` 成功（state=Blocked、已出队）；
///   * 等待条件已登记（端口等待的 kind/wait_id）；
///   * `mark_transit_switch()` 已标在本线程上（防止别的核在切换完成前用它
///     的旧 TrapFrame 恢复）。
pub fn park_kernel_switch() {
    let (pid, tid) = (current_pid(), current_tid());
    let own_frame = match process::with_thread(pid, tid, |t| {
        if t.kernel_stack_top != 0 {
            t.kernel_stack_top - core::mem::size_of::<crate::idt::TrapFrame>() as u64
        } else {
            0
        }
    }) {
        Some(f) => f,
        None => return,
    };
    if own_frame == 0 {
        return;
    }
    let cpu = crate::percpu::cpu_id();
    loop {
        if let Some((to_pid, to_tid)) = next_runnable() {
            if to_pid == pid && to_tid == tid {
                // 自己被重新认领：撤回停驻，按 Running 继续。
                unpark(cpu);
                cancel_transit_switch();
                return;
            }
            if activate_kernel_switch(own_frame, to_pid, to_tid) {
                return;
            }
            continue;
        }
        // 本核没有就绪线程：睡到下一个中断再选（与 idle 同一纪律）。
        if claim_current(pid, tid) {
            unpark(cpu);
            cancel_transit_switch();
            return;
        }
        park_on_stack(pid, tid, cpu);
        crate::percpu::set_in_idle(true);
        if with_rq(cpu, |q| q.count) > 0 {
            crate::percpu::set_in_idle(false);
            unpark(cpu);
            continue;
        }
        heal_stuck_timer_eoi();
        unsafe { core::arch::asm!("sti; hlt", options(nomem, nostack)); }
        crate::percpu::set_in_idle(false);
        unpark(cpu);
    }
}

/// 标记"本核正切出这条线程"（§12.68 的 in_transit）：别的核在切换完成前
/// 不得用它的旧帧恢复。必须在 park 之前调用。
pub fn mark_transit_switch() {
    let me = crate::percpu::cpu_id();
    clear_in_transit(me);
    let pid = current_pid();
    let tid = current_tid();
    let _ = process::with_thread(pid, tid, |t| {
        t.in_transit = true;
        t.transit_cpu = (me as u8).saturating_add(1);
    });
}

/// 撤回 `mark_transit_switch`（没有真正切走时）。
pub fn cancel_transit_switch() {
    let me = (crate::percpu::cpu_id() as u8).saturating_add(1);
    let pid = current_pid();
    let tid = current_tid();
    let _ = process::with_thread(pid, tid, |t| {
        if t.in_transit && t.transit_cpu == me {
            t.in_transit = false;
            t.transit_cpu = 0;
        }
    });
}

/// 激活一个线程并把当前内核上下文切走。返回 true = 本线程被恢复后从
/// `park_kernel_switch` 继续；false = 目标不可用，调用方重试。
fn activate_kernel_switch(own_frame: u64, pid: u32, tid: u32) -> bool {
    let mut procs = process::table_locked();
    // 切出线程的 FPU 状态（与 activate_and_restore 一致）。
    {
        let (out_pid, out_tid) = (current_pid(), current_tid());
        if out_pid == pid && out_tid == tid {
            return false;
        }
        let cr0: u64;
        unsafe { core::arch::asm!("mov {}, cr0", out(reg) cr0, options(nostack, nomem)); }
        if cr0 & 8 == 0 {
            if let Some(p) = procs.iter_mut().find(|p| p.pid == out_pid) {
                if let Some(t) = p.threads.iter_mut().find(|t| t.tid == out_tid) {
                    unsafe { fpu_save(&mut t.fpu_state); }
                    t.fpu_valid = true;
                }
            }
        }
    }
    let mut to_frame: u64 = 0;
    let mut to_fs_base: u64 = 0;
    let mut target_pd = vmm::UserPageDir::invalid();
    if let Some(p) = procs.iter_mut().find(|p| p.pid == pid) {
        let deliverable = p.sig_pending & !p.sig_blocked;
        let _ = deliverable;
        if let Some(t) = p.threads.iter_mut().find(|t| t.tid == tid) {
            let me_tag = (crate::percpu::cpu_id() as u8).saturating_add(1);
            let claimed_by_me =
                matches!(t.state, ThreadState::Running) && t.owner_cpu == me_tag;
            if !matches!(t.state, ThreadState::Runnable) && !claimed_by_me {
                return false;
            }
            if t.in_transit {
                return false;
            }
            if let Some(c) = parked_elsewhere(packed_tid(pid, tid), crate::percpu::cpu_id()) {
                let ep = t.priority.saturating_add(t.prio_boost);
                rq_enqueue_on(c, pid, tid, ep, t.vruntime);
                crate::apic::send_ipi(c as u8);
                return false;
            }
            if current_elsewhere(packed_tid(pid, tid), crate::percpu::cpu_id()).is_some() {
                let ep = t.priority.saturating_add(t.prio_boost);
                rq_enqueue(pid, tid, ep, t.vruntime);
                return false;
            }
            if t.state == ThreadState::Running && t.owner_cpu != 0 && t.owner_cpu != me_tag {
                let ep = t.priority.saturating_add(t.prio_boost);
                rq_enqueue(pid, tid, ep, t.vruntime);
                return false;
            }
            if t.kstack_rsp == 0 || t.kernel_stack_top == 0 {
                return false;
            }
            {
                let fr = t.kstack_rsp as *const crate::idt::TrapFrame;
                let (rip, cs) = unsafe { ((*fr).rip, (*fr).cs) };
                if !crate::idt::code_ptr_valid(rip, cs) {
                    let ep = t.priority.saturating_add(t.prio_boost);
                    rq_enqueue(pid, tid, ep, t.vruntime);
                    return false;
                }
            }
            t.state = ThreadState::Running;
            t.owner_cpu = me_tag;
            t.last_switch_ticks = crate::time::ticks();
            t.last_sched_tick = crate::time::ticks();
            t.last_cpu = crate::percpu::cpu_id() as u8;
            to_frame = t.kstack_rsp;
            crate::idt::note_bad_ss(3, to_frame as *const crate::idt::TrapFrame);
            to_fs_base = t.user_fs_base;
            let kstk = t.kernel_stack_top;
            if kstk != 0 {
                gdt::set_kernel_stack(kstk);
                crate::syscall::set_current_trapframe(
                    kstk - core::mem::size_of::<crate::idt::TrapFrame>() as u64,
                );
            }
            let c = crate::percpu::cpu_id() as usize;
            if c < crate::gdt::MAX_CPUS {
                CUR_KSTACK[c].store(t.kernel_stack_phys, core::sync::atomic::Ordering::Relaxed);
            }
        }
        p.state = ProcState::Running;
        target_pd = p.page_dir;
    }
    drop(procs);
    if to_frame == 0 || !target_pd.is_valid() {
        return false;
    }
    if target_pd.is_valid() {
        vmm::switch_pd(&target_pd);
    }
    set_current(pid, tid);
    unsafe {
        if to_fs_base != crate::percpu::rdmsr(crate::percpu::IA32_FS_BASE) {
            crate::percpu::wrmsr(crate::percpu::IA32_FS_BASE, to_fs_base);
        }
        cr0_set_ts();
    }
    crate::sync::lockdep::on_context_switch();
    unsafe { crate::kti::forma_kernel_switch_to_frame(own_frame, to_frame) };
    true
}


/// 阻塞当前线程到 dl ticks(带兜底定时器唤醒)。供"内核态等待事件"的
/// 阻塞路径使用(MSC 传输完成、blkcache 门等):进程表锁内标记 Blocked +
/// 注册定时器(无丢失唤醒窗口),出队后直接切走。定时器到期或显式
/// wake_thread(其会撤定时器/重入队)恢复运行。仅限进程上下文。
pub fn block_current_ticks(dl: u64) {
    // tick(10ms 粒度)→ 单调 ns:定时器堆/睡眠死线统一用 ns
    // (pop_due(now_ns) 对齐;裸 tick 计数当死线会永远"已到期")。
    let deadline_ns = crate::time::deadline_ns_from_ticks(dl);
    let cur_pid = current_pid();
    let cur_tid = current_tid();
    {
        let _ = process::with_thread(cur_pid, cur_tid, |t| {
            t.sleep_until = deadline_ns;
            t.state = ThreadState::Blocked;
            clear_owner(t, cur_pid, 9);
            // 锁序 2->3:槽锁内注册定时器,无丢失唤醒窗口
            crate::timer::add(deadline_ns, cur_pid, cur_tid);
        });
    }
    // 阻塞线程必须离开就绪队列(同 yield_current,防饿死/空转)
    rq_remove_all(cur_pid, cur_tid);
    // tickless 关键:把 LAPIC one-shot 重臂到最近死线。重臂链只在
    // sched::tick 里延续——若链已断(空闲期无人重臂),阻塞等待会
    // 既没有兜底唤醒也没有 tick drain,USB MSC 阻塞读曾因此死等 10s
    // 超时(事件就躺在事件环里没人消费)。
    arm_timer_deadline_ns(deadline_ns);
    // 只置 need_resched:真正的切换在 trap 出口/下一个调度点。**不要**换成
    // yield_current——它会在任意调用点现场切走(BlockGate 的调用链里可能
    // 仍持有文件系统/块层内部状态),实测在 boot/login 阶段触发内核 GP。
    schedule();
}

/// tickless:把 LAPIC one-shot 重臂到 ns 死线(阻塞注册定时器后调用,
/// 保证兜底唤醒/死线 tick 必然发生)。进程上下文专用。
/// 全局最早登记截止点：定时器中断收尾时用它决定下一次 one-shot，
/// 避免「默认周期重臂」把更近的截止点盖掉（那会固定多等一个 tick）。
pub static ARMED_DL: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

fn note_armed_deadline(deadline_ns: u64) {
    let now = crate::time::now_ns();
    let cur = ARMED_DL.load(core::sync::atomic::Ordering::Relaxed);
    let next = if cur > now { cur.min(deadline_ns) } else { deadline_ns };
    ARMED_DL.store(next, core::sync::atomic::Ordering::Relaxed);
}

/// LAPIC one-shot 到期（vector 40）：排空定时器堆 + 重臂。
/// 不做时间/配额记账——那是 PIT 那个 100Hz tick 的职责，两个源都记会 2x。
/// 排空到期的定时器堆并唤醒睡眠线程（IRQ 安全：peek(try) → try 拿表 → 确认）。
pub fn drain_due_timers() {
    loop {
        let Some(due) = crate::timer::peek_due_try(crate::time::now_ns()) else {
            break;
        };
        match process::try_with_thread(due.pid, due.tid, |t| match t {
            Some(t) if t.sleep_until == due.deadline => {
                t.sleep_until = 0;
                complete_pending(t, 0);
                if t.state == ThreadState::Blocked {
                    t.state = ThreadState::Runnable;
                    let prio = t.priority.saturating_add(t.prio_boost);
                    let target_cpu = t.last_cpu as u32;
                    rq_enqueue_on(target_cpu, due.pid, t.tid, prio, t.vruntime);
                    if target_cpu != crate::percpu::cpu_id() {
                        crate::apic::send_ipi(target_cpu as u8);
                    }
                }
                true
            }
            _ => false,
        }) {
            Some(_matched) => {
                if !crate::timer::remove_top_if(due) {
                    break;
                }
            }
            None => break,
        }
    }
}

pub fn on_apic_timer() {
    if crate::time::ticks() % 512 == 0 {
        crate::iommu::poll_faults();
    }
    // 只排空：**不在这里重臂**。重臂由 PIT 的 tick() 统一做（min(默认, 最早
    // 截止点)）。若 APIC 自己也不断重臂，一个"刚好差几十微秒"的截止点会
    // 形成 50µs 级的中断风暴，启动阶段直接把机器拖死（实测）。
    drain_due_timers();
}

/// tick 收尾重臂：min(默认周期, 本核最早截止点)。
fn arm_default_or_deadline(busy: bool) {
    let default_ns = if busy {
        (QUANTUM as u64).saturating_mul(10_000_000)
    } else {
        10_000_000
    };
    let now = crate::time::now_ns();
    let mut arm_ns = default_ns;
    let pending = ARMED_DL.load(core::sync::atomic::Ordering::Relaxed);
    if pending > now {
        let delta = (pending - now).max(50_000);
        if delta < default_ns {
            arm_ns = delta;
        }
    }
    crate::apic::arm_ap_timer(crate::apic::ns_to_count(arm_ns));
}

pub fn arm_timer_deadline_ns(deadline_ns: u64) {
    note_armed_deadline(deadline_ns);
    let now = crate::time::now_ns();
    let delta = deadline_ns.saturating_sub(now).max(50_000); // ≥50µs
    crate::apic::arm_ap_timer(crate::apic::ns_to_count(delta));
}

/// Voluntarily give another runnable thread a turn without blocking this one.
///
/// This is intentionally separate from `yield_current`: exit and blocking
/// paths must mark the current thread unavailable, while SYS_SCHED_YIELD must
/// leave it eligible for the next round-robin pass.
pub fn sched_yield_current() {
    // Leave the thread Running until pick_next() saves the current trap frame
    // and changes it to Runnable.  Marking it early loses the live kstack_rsp.
    schedule();
}

/// Switch directly to the next runnable thread from an `x86-interrupt` exception
/// handler that just zombie-ified the current process (e.g. #PF/#GP ring-3 kill).
///
/// `x86-interrupt` handlers bypass `trap_common`, so the normal `pick_next`
/// path is never reached on their return.  After marking the process a zombie,
/// the handler must either:
///   (a) iretq back to the faulting user RIP — triggers the same fault again, or
///   (b) call this function, which directly restores the next thread's saved
///       `trap_common` frame and iretq's into it — identical to what `trap_common`
///       does after `trap_handler` returns a new RSP.
///
/// Safety: must only be called after the current process is already Zombie/Exited
/// and interrupts are still disabled (the x86-interrupt ABI guarantees this).
pub fn zombie_reschedule_from_exception() -> ! {
    set_resched(false);
    // 循环重试：旧实现只在入口查一次 `next_runnable()`，查不到就 `sti;hlt`
    // **永远空转**，醒来也不再查。现场（0005 §12.88）：isotest 被 #PF 杀死后
    // 它仍是 cpu0 的 `current`，第一次查询恰好没有可运行线程 → 本核永久停
    // 在 hlt 循环里；之后 sh 被唤醒、入队，也没有任何路径把本核拉回来，
    // 于是"提示符再也不回"。每次 hlt 返回都必须重新选目标。
    loop {
        if let Some((to_pid, to_tid)) = next_runnable() {
            // 成功切走（noreturn）；失败（帧不可用等）继续等下一轮。
            if activate_and_restore(to_pid, to_tid) {
                unreachable!()
            }
            // 失败也要留痕并让出一点时间，避免"出队→拒绝→再出队"把本核
            // 烧成忙循环、串口彻底静默（0005 §12.90）。
            {
                static NF: core::sync::atomic::AtomicU32 =
                    core::sync::atomic::AtomicU32::new(0);
                if NF.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 8 {
                    crate::diag::emit(
                        crate::diag::Domain::Sched,
                        27,
                        packed_tid(to_pid, to_tid),
                        0,
                        0,
                    );
                }
            }
            for _ in 0..10_000 {
                core::hint::spin_loop();
            }
        }
        idle_mark(1);
        // 与 idle_loop/pick_next 同一纪律：入睡前清掉残留 ISR，否则这一睡
        // 可能再也收不到定时器/IPI（0005 §12.80）。
        heal_stuck_timer_eoi();
        unsafe { core::arch::asm!("sti; hlt", options(att_syntax)) };
        idle_mark(0);
    }
}
/// Called from IRQ context (e.g. AHCI completion handler) to make the
/// owning thread runnable again so the scheduler can resume it.
///
/// 存量修复(整机冻结根因之一):PROCS 是自旋锁,IRQ 上下文在锁被「本核
/// 被打断的持有者」占用时阻塞自旋 = 整机死锁(持有者要等 IRQ 返回才能
/// 放锁)。本函数因此改为:先 try,拿不到再退回阻塞等待——退回只对
/// 「持有者在别的核上继续推进」的场景成立,即只允许进程上下文调用;
/// 中断上下文(设备 IRQ/xhci tick)必须改用 wake_thread_irq_safe。
pub fn wake_thread(pid: u32, tid: u32) {
    let now = crate::time::ticks();
    // V8 拆表：只锁目标线程的槽位，不再拿整表。
    if let Some(local_wake) = process::try_with_thread(pid, tid, |t| {
        t.map(|t| wake_one_thread(t, now, pid)).unwrap_or(false)
    }) {
        if local_wake {
            schedule();
        }
        return;
    }
    // 槽位/读门被占用：进程上下文阻塞等待是安全的（持锁者持续推进）。
    let local_wake = process::with_thread(pid, tid, |t| wake_one_thread(t, now, pid)).unwrap_or(false);
    if local_wake {
        schedule();
    }
}

/// 唤醒公共尾（唯一实现）：线程已置 `Runnable` 后统一入队。
///
/// 目标核**不能**一律取 `last_cpu`：那个核可能正处于停摆/丢 IPI 状态，
/// 被唤醒者就永远躺在它的队列里（isolation 现场：子进程被 #PF 杀死后
/// sh 再也不跑）。亲和允许时落在执行唤醒的本核，把跨核依赖从唤醒路径上
/// 拿掉；只有亲和不允许时才回退到 `last_cpu` + IPI。
///
/// `wake_one_thread` 与 `wake_port_waiters` 必须共用这一份实现——同一个
/// "唤醒"两个实现（旧版 port 唤醒仍用 last_cpu）正是 flake 的来源。
pub(crate) fn enqueue_woken(t: &mut process::Thread, pid: u32, me: u32) -> bool {
    // 被唤醒 = 进就绪队列，状态必须是 Runnable。这里强制落账：曾经有调用方
    // 在状态仍是 Running 时进本函数，owner 被清成 0 而状态没变，线程就成了
    // "Running + 无主"——不进就绪自愈、也不被任何核认领，永久失联
    // （现场：tty 服务卡 170s 不读串口）。
    if t.state == ThreadState::Running {
        static NF: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
        if NF.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 8 {
            crate::diag::emit(
                crate::diag::Domain::Sched,
                0x7d,
                ((pid as u64) << 32) | t.tid as u64,
                t.owner_cpu as u64,
                t.last_sched_tick,
            );
        }
    }
    t.state = ThreadState::Runnable;
    // 唤醒后不归属任何核：留着旧 owner 会让认领/激活路径把它当成
    // "另一核正在跑"，现场就是 `Runnable + owner=cpuN + 不在队列` 的丢失。
    clear_owner(t, pid, 10);
    let prio = t.priority.saturating_add(t.prio_boost);
    let target_cpu = if affinity_ok(t.affinity, me) {
        me
    } else {
        t.last_cpu as u32
    };
    if t.deadline_active {
        rq_enqueue_dl_on(target_cpu, pid, t.tid, prio, t.vruntime, t.deadline_ns);
    } else {
        rq_enqueue_on(target_cpu, pid, t.tid, prio, t.vruntime);
    }
    if target_cpu == me {
        true
    } else {
        crate::apic::send_ipi(target_cpu as u8);
        false
    }
}

/// wake_thread 的槽内主体:置 Runnable/入队/跨核 IPI,返回是否本核唤醒。
fn wake_one_thread(t: &mut process::Thread, now: u64, pid: u32) -> bool {
    let mut local_wake = false;
    let me = crate::percpu::cpu_id();
    let tid = t.tid;
    if t.state == process::ThreadState::Blocked {
                // IPC 优先级提升：若线程在 IPC 等待中阻塞（ipc_block_tick>0），
                // 按等待时长给临时 prio_boost。
                if t.ipc_block_tick > 0 {
                    let dt = now.saturating_sub(t.ipc_block_tick);
                    let boost = if dt < 1 {
                        16u8
                    } else if dt < 5 {
                        8u8
                    } else {
                        0u8
                    };
                    if boost > t.prio_boost {
                        t.prio_boost = boost;
                    }
                    t.ipc_block_tick = 0;
                }
                if is_timed_pending(t) {
                    let result = if crate::time::now_ns() >= t.sleep_until {
                        0
                    } else {
                        crate::syscall::EINTR as i64
                    };
                    complete_pending(t, result);
                }
                t.state = process::ThreadState::Runnable;
                if t.ipc_wait_kind == 3 {
                    static NWK: core::sync::atomic::AtomicU32 =
                        core::sync::atomic::AtomicU32::new(0);
                    if NWK.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 32 {
                        crate::diag::emit(
                            crate::diag::Domain::Sched,
                            24,
                            ((pid as u64) << 32) | tid as u64,
                            me as u64,
                            t.last_cpu as u64,
                        );
                    }
                }
                local_wake = enqueue_woken(t, pid, me);
    }
    local_wake
}

// -----------------------------------------------------------------------
// IRQ 上下文安全唤醒(延迟环)
//
// 设备中断(xhci/ahci 完成)要唤醒等待线程,但表锁/堆锁可能被本核
// 被打断的持有者占用——IRQ 里阻塞自旋 = 整机死锁。协议:
//   1. (可选)try 撤定时器兜底
//   2. try 拿表唤醒(本核命中 → 只置 resched 标志,由 tick 尾部统一切换)
//   3. 任何一步撞占用 → (pid,tid,cancel) 寄存延迟环,tick 开头冲刷
// 环自身用叶子自旋锁:持有者只有 IRQ 处理器(IF 已关、不可再被打断、
// 锁内绝不取其他锁)和 BSP tick 冲刷(锁内只有数组搬运),持有人必然
// 快速推进,IRQ 内等它是有限的、安全的。
// -----------------------------------------------------------------------

struct IrqWakeRing {
    entries: [(u32, u32, bool); 64], // (pid, tid, 需先撤定时器)
    count: usize,
}

static IRQ_WAKES: SpinLock<IrqWakeRing> = SpinLock::new(IrqWakeRing {
    entries: [(0, 0, false); 64],
    count: 0,
});

fn defer_irq_wake(pid: u32, tid: u32, cancel_timer: bool) {
    let mut ring = IRQ_WAKES.lock();
    if ring.count >= ring.entries.len() {
        // 满则丢(唤醒方有兜底定时器/轮询自愈),打点供飞行环取证。
        crate::flight::trace(37, ((pid as u64) << 32) | tid as u64);
        return;
    }
    let idx = ring.count;
    ring.entries[idx] = (pid, tid, cancel_timer);
    ring.count = idx + 1;
}

/// IRQ 上下文安全唤醒:xhci/ahci 完成路径专用。cancel_timer=true 时先
/// try 撤销兜底定时器(防双份唤醒/双入队),堆锁被占用同样延迟重试。
pub fn wake_thread_irq_safe(pid: u32, tid: u32) {
    wake_thread_irq_full(pid, tid, false);
}

pub fn cancel_and_wake_irq_safe(pid: u32, tid: u32) {
    wake_thread_irq_full(pid, tid, true);
}

fn wake_thread_irq_full(pid: u32, tid: u32, cancel_timer: bool) {
    if cancel_timer && !crate::timer::cancel_for_try(pid, tid) {
        defer_irq_wake(pid, tid, cancel_timer);
        return;
    }
    let now = crate::time::ticks();
    match process::try_with_thread(pid, tid, |t| {
        t.map(|t| wake_one_thread(t, now, pid)).unwrap_or(false)
    }) {
        Some(local_wake) => {
            // IRQ 里不直接 schedule(依赖 tick 尾部/下个 tick 的统一切换;
            // 跨核目标核已补 IPI,idle 核经 idle_wakeup_check 立即取走)。
            if local_wake {
                set_resched(true);
            }
        }
        None => defer_irq_wake(pid, tid, cancel_timer),
    }
}

/// tick 开头冲刷延迟环(IRQ0 上下文,IF 已关):逐条 try 唤醒,任何一步
/// 仍撞占用就停(条目留队首,下个 tick 继续冲)。
fn irq_wake_flush() {
    loop {
        let (pid, tid, cancel) = {
            let ring = IRQ_WAKES.lock();
            if ring.count == 0 {
                return;
            }
            ring.entries[0]
        };
        if cancel && !crate::timer::cancel_for_try(pid, tid) {
            return; // 堆锁仍被占用:下个 tick 再冲
        }
        let now = crate::time::ticks();
        match process::try_with_thread(pid, tid, |t| {
            t.map(|t| wake_one_thread(t, now, pid)).unwrap_or(false)
        }) {
            Some(local_wake) => {
                if local_wake {
                    set_resched(true);
                }
                let mut ring = IRQ_WAKES.lock();
                let cnt = ring.count;
                ring.entries.copy_within(1..cnt, 0);
                ring.count = cnt - 1;
            }
            None => return, // 表锁仍被占用:留在队首,下个 tick 再冲
        }
    }
}

// -----------------------------------------------------------------------
// Priority inheritance (P1) — single-level.
//
// Lock order note (docs/CONCURRENCY.md): these helpers take the process
// table lock (level 2). Callers holding a Mutex inner lock (level 0) may
// call them; the reverse (holding the process table lock and then taking a
// Mutex inner lock) is forbidden.
// -----------------------------------------------------------------------

/// Effective scheduling priority of a thread (`priority + prio_boost`,
/// saturating). Returns the base priority if the thread is not found.
pub fn effective_priority_of(pid: u32, tid: u32) -> u8 {
    process::with_thread(pid, tid, |t| t.priority.saturating_add(t.prio_boost)).unwrap_or(128)
}

/// Effective priority of the currently executing thread.
pub fn current_effective_priority() -> u8 {
    effective_priority_of(current_pid(), current_tid())
}

/// Raise `owner`'s effective priority to at least `min_prio` (PI). Only
/// ever raises; never lowers below the thread's base priority.
pub fn boost_owner(pid: u32, tid: u32, min_prio: u8) {
    let _ = process::with_thread(pid, tid, |t| {
        let eff = t.priority.saturating_add(t.prio_boost);
        if eff < min_prio {
            t.prio_boost = min_prio - t.priority;
        }
    });
}

/// Clear any PI boost on `owner` (called on unlock).
pub fn clear_boost(pid: u32, tid: u32) {
    let _ = process::with_thread(pid, tid, |t| {
        t.prio_boost = 0;
    });
}

/// Set a thread's base priority. Returns false if (pid, tid) is unknown.
/// Band policy (0..=255) is validated by the caller (syscall layer).
pub fn current_sched_class() -> u8 {
    /// 唤醒目标线程（置 Running、更新亲和、切 TSS/CR3/FS）的内部入口。
    let pid = current_pid();
    let tid = current_tid();
    sched_class_of(pid, tid).unwrap_or(SCHED_OTHER)
}

pub fn sched_class_of(pid: u32, tid: u32) -> Option<u8> {
    /// 唤醒必入队目标核 + 跨核 IPI（与 wake_thread 同语义）。
    process::with_thread(pid, tid, |t| t.sched_class)
}

pub fn set_sched_class(pid: u32, tid: u32, class: u8) -> bool {
    /// 唤醒多个线程（广播），每个走 wake_thread 路径。
    process::with_thread(pid, tid, |t| {
        t.sched_class = class;
    })
    .is_some()
}

/// IRQ 上下文专用的非阻塞取值:一次拿到 (sched_class, effective_priority)。
/// 取不到进程表锁时返回 None —— 调用方按"本 tick 不抢占"处理。
/// 绝不能在中断里用阻塞式 `with_table`:若本核被打断的持有者正持锁,
/// 就会在关中断状态下无限自旋 = 整机死锁。
fn current_class_and_prio_try() -> Option<(u8, u8)> {
    let pid = current_pid();
    let tid = current_tid();
    process::try_with_thread(pid, tid, |t| {
        t.map(|t| (t.sched_class, t.priority.saturating_add(t.prio_boost)))
    })
    .flatten()
}

fn fifo_holds_cpu() -> bool {
    /// S1：tick 到期检查 FIFO 抢占与时间片耗尽；OTHER/RR 按量子轮转。
    let Some((class, eff)) = current_class_and_prio_try() else {
        // 表锁被占用(另一 CPU 正在改进程表):本 tick 跳过抢占判断。
        return false;
    };
    if class != SCHED_FIFO {
        return false;
    }
    let cur_band = (eff >> 5) as usize;
    with_rq(crate::percpu::cpu_id(), |q| {
        q.highest_band().is_none_or(|b| b <= cur_band)
    })
}

pub fn set_thread_priority(pid: u32, tid: u32, prio: u8) -> bool {
    process::with_thread(pid, tid, |t| {
        t.priority = prio;
        t.prio_boost = 0;
    })
    .is_some()
}

/// Which mutex (address) is (pid, tid) currently parked on?  Chain-PI
/// bookkeeping: None when the thread is not waiting on a Mutex.
pub fn pi_waiting_on_of(pid: u32, tid: u32) -> Option<u64> {
    process::with_thread(pid, tid, |t| t.pi_waiting_on).flatten()
}

/// Record that (pid, tid) is parked on the Mutex at `lock` (or None when it
/// acquired the lock / stopped waiting).  Chain-PI bookkeeping.
pub fn set_pi_waiting_on(pid: u32, tid: u32, lock: Option<u64>) {
    let _ = process::with_thread(pid, tid, |t| {
        t.pi_waiting_on = lock;
    });
}

// -----------------------------------------------------------------------
// FPU state helpers (XSAVE/XRSTOR 覆盖 AVX/AVX-512;无 XSAVE 的 CPU 回退
// FXSAVE/FXRSTOR) + CR0.TS lazy flag。启用见 core/arch/fpu.rs。
// -----------------------------------------------------------------------

/// Save FPU state into `dst` (XSAVE with the boot-time XCR0 mask, or
/// FXSAVE fallback). Caller must ensure CR0.TS is clear and that `dst`
/// is 64-byte aligned (guaranteed by FpuState's repr).
#[inline]
pub unsafe fn fpu_save(dst: &mut FpuState) {
    if crate::fpu::xsave_enabled() && crate::fpu::osxsave_on() {
        let mask = crate::fpu::xsave_mask();
        core::arch::asm!(
            "xsave64 [{0}]",
            in(reg) dst.bytes.as_mut_ptr(),
            in("eax") mask as u32,
            in("edx") (mask >> 32) as u32,
            options(nostack, preserves_flags),
        );
    } else {
        core::arch::asm!(
            "fxsave64 [{0}]",
            in(reg) dst.bytes.as_mut_ptr(),
            options(nostack, preserves_flags),
        );
    }
}

/// Restore FPU state from `src`.
///
/// The XSAVE path validates the image before `XRSTOR`: the instruction raises
/// #GP (which on this kernel is a machine-wide panic) when the operand is not
/// 64-byte aligned, when the standard-format header (XCOMP_BV / reserved bytes)
/// is non-zero, or when XSTATE_BV has a component bit outside XCR0.  Real save
/// images produced by `xsave` always pass; a corrupted slot or a malformed
/// signal frame does not, and is reset to the architectural init state instead
/// of taking the kernel down.
#[inline]
pub unsafe fn fpu_restore(src: &FpuState) {
    if crate::fpu::xsave_enabled() && crate::fpu::osxsave_on() {
        let ptr = src.bytes.as_ptr();
        if !xsave_image_ok(ptr) {
            fpu_reset_fresh();
            return;
        }
        let mask = crate::fpu::xsave_mask();
        core::arch::asm!(
            "xrstor64 [{0}]",
            in(reg) ptr,
            in("eax") mask as u32,
            in("edx") (mask >> 32) as u32,
            options(nostack, preserves_flags),
        );
    } else {
        core::arch::asm!(
            "fxrstor64 [{0}]",
            in(reg) src.bytes.as_ptr(),
            options(nostack, preserves_flags),
        );
    }
}

/// Validate an XSAVE-area image against the exact conditions under which
/// `XRSTOR` raises #GP (see `fpu_restore`).
#[inline]
unsafe fn xsave_image_ok(ptr: *const u8) -> bool {
    if (ptr as u64) & 63 != 0 {
        return false;
    }
    let load = |off: usize| core::ptr::read_unaligned(ptr.add(off) as *const u64);
    let xstate_bv = load(512);
    let xcomp_bv = load(520);
    let reserved = load(528);
    if xcomp_bv != 0 || reserved != 0 {
        return false;
    }
    // Compare against the CPU's live XCR0, not the cached mask: a per-CPU
    // mismatch is exactly one of the ways XRSTOR can fault.
    xstate_bv & !crate::fpu::read_xcr0() == 0
}

/// Reset the current CPU's FPU/SSE(/AVX) registers to the architectural
/// power-on initial state.
///
/// Used for threads that have never saved an FPU context.  This deliberately
/// avoids fabricating an XSAVE image and `XRSTOR`ing it: the architectural
/// init instructions are the same state without any header/alignment/XCR0
/// preconditions, so this path cannot #GP.
pub unsafe fn fpu_reset_fresh() {
    // x87: FCW=0x037F, FSW=0, empty tag word, FOP/IP/DP cleared.
    core::arch::asm!("fninit", options(nostack));
    // SSE: MXCSR = 0x1F80 (all exceptions masked, round-to-nearest).
    let mxcsr: u32 = 0x1F80;
    core::arch::asm!(
        "ldmxcsr [{0}]",
        in(reg) &mxcsr as *const u32,
        options(nostack, readonly),
    );
    // Clear the vector registers.  AVX is part of the enabled mask on CPUs
    // that support it, so the upper YMM halves must not leak either; zero
    // only XMM/SSE-width state on the plain-SSE fallback.
    if crate::fpu::avx_enabled() {
        core::arch::asm!("vzeroall", options(nostack));
    } else {
        core::arch::asm!(
            "xorps xmm0, xmm0",
            "xorps xmm1, xmm1",
            "xorps xmm2, xmm2",
            "xorps xmm3, xmm3",
            "xorps xmm4, xmm4",
            "xorps xmm5, xmm5",
            "xorps xmm6, xmm6",
            "xorps xmm7, xmm7",
            "xorps xmm8, xmm8",
            "xorps xmm9, xmm9",
            "xorps xmm10, xmm10",
            "xorps xmm11, xmm11",
            "xorps xmm12, xmm12",
            "xorps xmm13, xmm13",
            "xorps xmm14, xmm14",
            "xorps xmm15, xmm15",
            options(nostack),
        );
    }
}

/// Set CR0.TS (task-switched) to trigger #NM on the next FPU instruction.
#[inline]
pub unsafe fn cr0_set_ts() {
    core::arch::asm!(
        "mov {tmp}, cr0",
        "or {tmp}, 8",   // bit 3 = TS
        "mov cr0, {tmp}",
        tmp = out(reg) _,
        options(nostack, preserves_flags),
    );
}

/// Clear CR0.TS (CLTS) so FPU instructions proceed without #NM.
#[inline]
pub unsafe fn cr0_clts() {
    core::arch::asm!("clts", options(nostack, preserves_flags));
}

/// #NM handler body: restore FPU state for the current thread, clear CR0.TS.
/// Called from idt_traps::exc_nm.
///
/// 进程表锁覆盖整个恢复过程:fpu_state 指针不再脱离锁使用(修复旧实现的
/// drop 后裸指针在 SMP 下被 reap/clone 复用槽位的竞态)。FPU 指令(含
/// xrstor/fxrstor)都在锁内执行,但 `fpu_restore` 会先校验 XSAVE 映像,
/// 非法映像退化为架构初始态重置,不会把 #GP 变成整机 panic。
pub fn nm_restore_fpu() {
    let pid = current_pid();
    let tid = current_tid();
    let mut procs = process::table_locked();
    let thread = procs
        .iter_mut()
        .find(|p| p.pid == pid)
        .and_then(|p| p.threads.iter_mut().find(|t| t.tid == tid));
    unsafe {
        cr0_clts();
        match thread {
            Some(t) if t.fpu_valid => {
                fpu_restore(&t.fpu_state);
            }
            // Fresh thread (any FPU backend): start from the architectural
            // init state instead of inheriting the previous thread's live
            // registers.
            Some(_) => fpu_reset_fresh(),
            _ => {}
        }
    }
}

// -----------------------------------------------------------------------
// SMP：per-CPU 状态（need_resched / current_trapframe / tick_slice）
// 与 GDT+TSS、APIC timer 重装路径的协作说明。
//  - need_resched / current_trapframe / tick_slice：per-CPU 标志，trap 返回路径消费。
//  - per-CPU GDT+TSS：每个核独立的 TSS，内核栈切换按本核 TSS.rsp0。
//  - APIC timer：每核 LAPIC one-shot，tickless 下由 tick 重装。
//  - IPI 唤醒：hand 位图 + 跨核 IPI，idle 核 hlt 才能被打断。
//    若目标核非 idle，IPI 仅置 need_resched，返回路径才切。
//    唤醒亲和：优先入队 last_cpu，减少缓存失效。
// 关中断原语统一来自 crate::irqsave（2026-10-21 去重：本地手抄删除）。

use crate::irqsave::{restore as irq_restore, save_cli as irq_save_cli};

    /// AP 的本地 APIC 定时器 tick：驱动本核时间片、运行期负载均衡，并重装
    /// one-shot timer（tickless）。全局单调时钟仍由 BSP 的 PIT 推进。
/// （time::tick 只跑在 IRQ0/BSP。）
pub fn tick_ap() {
    crate::pmm::drain_frame_quarantine();
    LAST_TICK[crate::percpu::cpu_id() as usize]
        .store(crate::time::ticks(), core::sync::atomic::Ordering::Relaxed);
    // 系统调用看门狗（同 tick()）：由其他核报告挂住的 syscall。
    crate::syscall::watchdog_check(crate::percpu::cpu_id());
    // 存量修复:AP 本核当前线程簿记(优先级衰减/DEADLINE 预算),与 BSP
    // tick() 对齐——此前这些只在 BSP 跑,AP 线程绕过全部节流。
    tick_current_thread_bookkeeping(crate::time::ticks());
    // 输入唤醒只在 BSP tick 冲刷会漏掉"BSP 恰好不在 tick"的窗口:AP 也补一次。
    crate::syscall::flush_input_wakes();
    if crate::percpu::tick_slice(QUANTUM) && !fifo_holds_cpu() {
        set_resched(true);
    }
    if balance_tick(BALANCE_PERIOD) {
        periodic_balance();
    }
    // tickless 重装：有就绪线程→一个 slice；空闲→长兜底（~1s，防任何
    //     ·    ©       ó ˯    BSP ??PIT          ر ??
    if crate::percpu::cpu_id() != 0 {
        let busy = with_rq(crate::percpu::cpu_id(), |q| q.count) > 0;
        arm_default_or_deadline(busy);
    }
}

    /// P5 运行期负载均衡：周期性检查（不等 idle、不等 spawn），本核就绪数
    /// 显著少于最忙核时，从最忙核迁移一个最高优先级线程（band 级队列操作）。
/// ??steal_work ͬһ      Ǩ     壬   򣺵  rq            ̱     ??
fn periodic_balance() {
    let me = crate::percpu::cpu_id();
    let my_count = with_rq(me, |q| q.count);
    let mut best: Option<u32> = None;
    let mut best_count = my_count;
    for c in 0..crate::smp::online_cpus() {
        if c == me {
            continue;
        }
        let n = with_rq(c, |q| q.count);
        if n > best_count {
            best_count = n;
            best = Some(c);
        }
    }
    if let Some(src) = best {
        if best_count >= my_count + BALANCE_THRESHOLD {
            if let Some((pid, tid, band, vrt)) = with_rq(src, |q| q.dequeue_highest_band()) {
                with_rq(me, |q| q.enqueue_band(pid, tid, band, vrt));
                crate::dmesg::log(crate::dmesg::LOG_INFO, "smp: periodic balance migrated");
            }
        }
    }
}

pub fn idle_loop() -> ! {
    loop {
        // 本核已不在上一条线程的栈上：清它的"在途"标记（与 pick_next 同一
        // 纪律）。缺这一步时，如果某核在切出线程后直接进 idle_loop，该线程
        // 的 in_transit 会一直为真（下一次 clear 要等它被唤醒才有机会），
        // 于是谁都认领不了它——§12.66 的"Runnable 但不在队列"来源之一。
        clear_in_transit(crate::percpu::cpu_id());
        let stole = steal_work();
        let me = crate::percpu::cpu_id();
        let has_local = with_rq(me, |q| q.count) > 0;
        // 先置 in_idle，再检查队列：唤醒方在“检查之后、hlt 之前”发 IPI 时，
        // idle_wakeup_check 能看到 in_idle 并立即激活；在“置位之前”到达的
        // 唤醒则已经入队，被下面的 has_local 接住。顺序反过来就是丢唤醒。
        crate::percpu::set_in_idle(true);
        if stole || has_local {
            // P-fix (watchdog 误杀)：拿到活后不能直接 hlt。tickless 下 idle 核
            // 可能长时间没有定时中断；立即走 idle_wakeup_check 激活。
            idle_wakeup_check();
        }
        IDLE_TICKS.fetch_add(1, Ordering::Relaxed);
        idle_mark(1);
    // 空闲回收：只有队列为空时（stole/has_local 均假）才对换出池做一轮
    // 水线驱动的后台换出。它自己会做速率限制与单 pass 互斥。
    if !stole && !has_local {
        crate::vmm::reclaim_if_low();
        // 协作式异步文件 I/O：空闲 CPU 执行一条待处理请求，完成后经
        // completion port 唤醒提交者。POSIX read/write 不受影响。
        crate::aio::run_one();
    }
    // 入睡前清掉残留的 LAPIC ISR 位（0005 §12.79）：定时器一旦被"接受了但
    // 没进 handler"地留在 ISR 里，后续 one-shot 全被挡在 IRR；本核接着
    // `hlt` 就再也收不到定时器，只能等设备中断——启动期表现为某些 10ms
    // 重试循环拖成数秒、登录提示 300s 才出现。空闲点已经不在任何 handler
    // 内，这里 EOI 是安全的；heal 内部只在真有残留时才 EOI + 重臂 10ms，
    // 不会覆盖调度器更近的截止点。
    heal_stuck_timer_eoi();
    unsafe { core::arch::asm!("sti; hlt", options(att_syntax)) };
    idle_mark(0);
        crate::percpu::set_in_idle(false);
    }
}

    /// 唤醒目标线程（置 Running、更新亲和、切 TSS/CR3/FS）并 iret 到其
    /// trap_common 用户帧（布局与 zombie_reschedule 相同）。成功时 noreturn。
fn steal_work() -> bool {
    let me = crate::percpu::cpu_id();
    if with_rq(me, |q| q.count) > 0 {
        return false;
    }
    let mut best: Option<u32> = None;
    let mut best_count = 0u32;
    for c in 0..crate::smp::online_cpus() {
        if c == me {
            continue;
        }
        let n = with_rq(c, |q| q.count);
        if n > best_count {
            best_count = n;
            best = Some(c);
        }
    }
    if let Some(src) = best {
        if let Some((pid, tid, band, vrt)) = with_rq(src, |q| q.dequeue_highest_band()) {
            with_rq(me, |q| q.enqueue_band(pid, tid, band, vrt));
            crate::dmesg::log(crate::dmesg::LOG_INFO, "smp: steal load-balanced");
            return true;
        }
    }
    false
}

    /// 本核正睡在 idle 时被唤醒（vector 40：one-shot timer / 唤醒 IPI），且队
    /// 列里刚好有线程：直接从本核队列取最高优先级线程激活并 iret 到用户帧。
    /// 当前带是 ring0 的 idle 睡眠点、无调度器上上下文可保存，所以不起 pick_next
    /// 的 ring-3 帧检查；成功切走（noreturn），失败则回到被中断的 idle 继续睡。
pub fn idle_wakeup_check() {
    if !crate::percpu::in_idle() {
        return;
    }
    // 本核此刻在 idle 栈上，已离开上一线程的栈：清它的在途标记并放回队列。
    // （下面队列为空时会直接 return，所以必须在这里清。）
    clear_in_transit(crate::percpu::cpu_id());
    // ??next_runnable              ̶߳     Ŀ    ֹ       Exited  ߳ ??
    let (to_pid, to_tid) = loop {
        let Some((pid, tid, _band, _vr)) = rq_dequeue_highest_band() else {
            return;
        };
        let (found, runnable) = process::with_table(|procs| {
            procs
                .iter()
                .find(|p| p.pid == pid)
                .map_or((false, false), |p| {
                    p.threads
                        .iter()
                        .find(|t| t.tid == tid)
                        .map_or((false, false), |t| {
                            (true, matches!(t.state, ThreadState::Runnable))
                        })
                })
        });
        if !found {
            continue; // stale entry: drop
        }
        if !runnable {
            // stale non-Runnable residue dropped here; wake_thread re-enqueues
            continue;
        }
        break (pid, tid);
    };
    crate::percpu::set_in_idle(false);
    activate_and_restore(to_pid, to_tid);
}

    /// 激活目标线程（置 Running、更新亲和、切 TSS/CR3/FS）并 iret 到其
    /// trap_common 用户帧（布局与 zombie_reschedule 相同）。成功时 noreturn。
    /// 帧无效返回 false，由调用方决定回退。
fn activate_and_restore(pid: u32, tid: u32) -> bool {
    crate::flight::trace(6, pid as u64);
    // 已离开上一线程的栈：清在途标记（与 pick_next 入口同一纪律）。
    clear_in_transit(crate::percpu::cpu_id());
    let mut procs = process::table_locked();
    // 保存**切出线程**的 FPU 状态。本路径（wake/idle/阻塞唤醒）此前完全没有
    // 这一步：只有 pick_next 会 xsave，于是任何经 activate_and_restore 切走
    // 的线程，其 XMM/x87 都不会落到自己的槽位，唤醒后 #NM 惰性恢复拿到的是
    // 旧值或 fresh 初始态 —— 长 SSE 计算（SHA-NI、memcpy）被随机截断。
    // TS==1 表示自上次恢复后没用过 FPU，槽位里的状态仍是最新的，无需重存。
    {
        let (out_pid, out_tid) = (current_pid(), current_tid());
        if out_pid != pid || out_tid != tid {
            let cr0: u64;
            unsafe { core::arch::asm!("mov {}, cr0", out(reg) cr0, options(nostack, nomem)); }
            if cr0 & 8 == 0 {
                if let Some(p) = procs.iter_mut().find(|p| p.pid == out_pid) {
                    if let Some(t) = p.threads.iter_mut().find(|t| t.tid == out_tid) {
                        unsafe { fpu_save(&mut t.fpu_state); }
                        t.fpu_valid = true;
                    }
                }
            }
        }
    }
    let mut to_rsp: u64 = 0;
    let mut to_fs_base: u64 = 0;
    let mut target_pd = vmm::UserPageDir::invalid();
    if let Some(p) = procs.iter_mut().find(|p| p.pid == pid) {
        // 同 pick_next：信号可打断端口读等待。
        let deliverable = p.sig_pending & !p.sig_blocked;
        if let Some(t) = p.threads.iter_mut().find(|t| t.tid == tid) {
            // 认领（2026-10-28）：只有 Runnable 才能被激活。若状态已是 Running，
            // 说明另一个核已经认领/正在跑它；此时切过去就等于两个核共用同一
            // 内核栈（trap 帧互相覆盖 → iretq 弹垃圾 → #GP 0x580 / RIP=0x800a）。
            //
            // **例外**（0005 §12.91）：本函数的两个调用者（idle 循环 /
            // zombie_reschedule_from_exception）都先调 `next_runnable()`，
            // 而它已经**把线程认领成 Running 并把 owner 写成本核**。旧检查
            // 只认 Runnable，于是每一次激活都被自己判成"另一核在跑"并丢弃
            // （`Sched 1 reason=3` 刷屏，实测 7942 条），故障/空闲路径永远
            // 切不出去——这就是"某个核停摆、串口静默"的根因。这里放行
            // "Running 且 owner 是本核"的合法认领。
            let me_tag = (crate::percpu::cpu_id() as u8).saturating_add(1);
            let claimed_by_me =
                matches!(t.state, ThreadState::Running) && t.owner_cpu == me_tag;
            if !matches!(t.state, ThreadState::Runnable) && !claimed_by_me {
                let _ = noactivate_should_drop(packed_tid(pid, tid), 3);
                return false;
            }
            // 切换途中（仍压在原核栈上）：切过去就是双核共栈。
            if t.in_transit {
                // 条目已由调用方出队，这里返回 false 就会把线程丢在
                // "Runnable 但不在队列"——§12.66 的现场。留证：原因 4。
                let _ = noactivate_should_drop(packed_tid(pid, tid), 4);
                return false;
            }
            // 另一核正停在这条线程的栈上：把它送回那个核，别在本核跑。
            if let Some(c) = parked_elsewhere(packed_tid(pid, tid), crate::percpu::cpu_id()) {
                let ep = t.priority.saturating_add(t.prio_boost);
                rq_enqueue_on(c, pid, tid, ep, t.vruntime);
                crate::apic::send_ipi(c as u8);
                let _ = noactivate_should_drop(packed_tid(pid, tid), 5);
                return false;
            }
            // 双核共栈防线：状态仍是 Runnable 才走到这里，但它若已被别的核
            // 认领（owner≠本核且已 Running），绝不激活。此处用**赋值前**的
            // 状态判断，合法 Runnable 线程不会被误拒。
            let me = (crate::percpu::cpu_id() as u8).saturating_add(1);
            let owner = t.owner_cpu;
            // 仍是别的核的 `current`（还没 park 的窗口）：它的栈正被那个核
            // 使用，在本核激活就是两核共栈（§12.86）。放回本核队列重试，
            // 不丢给那个核（它可能正卡住）。
            if current_elsewhere(packed_tid(pid, tid), crate::percpu::cpu_id()).is_some() {
                let ep = t.priority.saturating_add(t.prio_boost);
                if !noactivate_should_drop(packed_tid(pid, tid), 6) {
                    rq_enqueue(pid, tid, ep, t.vruntime);
                }
                return false;
            }
            if t.state == ThreadState::Running && owner != 0 && owner != me {
                let ep = t.priority.saturating_add(t.prio_boost);
                rq_enqueue(pid, tid, ep, t.vruntime);
                return false;
            }
            // 注（0005 §12.33.7）：曾在此加过"用 CUR_KSTACK[owner_cpu] 交叉
            // 校验栈是否仍被另一核占用"的实证防线。实测它**会误报**：
            // CUR_KSTACK[oc] 只在 oc 激活新线程时才被覆盖，线程被切走后仍
            // 保留它的栈地址；oc 短暂离开 idle（IN_IDLE 0/1 抖动）时就会
            // 命中，于是合法线程被反复拒绝激活 → 启动直接卡死
            // （现场：DOUBLE-CLAIM=3、[tty]/[login] 一行都没打）。
            // 该防线已移除；双核共栈要另找无歧义的判据。
            if !settle_pending(t, pid, deliverable) {
                return false;
            }
            if t.kstack_rsp == 0 || t.kernel_stack_top == 0 {
                // 同 pick_next：没有保存帧就不可能恢复（§12.60）。条目已由
                // 调用方出队，这里只留证据，不再重排。
                {
                    static ND: core::sync::atomic::AtomicU32 =
                        core::sync::atomic::AtomicU32::new(0);
                    if ND.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 8 {
                        crate::diag::emit(
                            crate::diag::Domain::Sched,
                            20,
                            t.kstack_rsp,
                            t.kernel_stack_top,
                            (t.state as u8 as u64)
                                | ((t.owner_cpu as u64) << 8)
                                | ((t.in_transit as u64) << 16),
                        );
                    }
                }
                let _ = noactivate_should_drop(packed_tid(pid, tid), 1);
                return false;
            }
            if t.kstack_rsp != 0 && t.kernel_stack_top != 0 {
                // 激活路径（阻塞让出 / 唤醒恢复 / 异常重调度）**不经过**
                // trap_handler 的出口校验：坏帧在这里必须挡住，否则直接
                // iretq 到数据/野地址（现场 0x8001/0x8002，整机随后停摆）。
                {
                    let fr = t.kstack_rsp as *const crate::idt::TrapFrame;
                    let (rip, cs) = unsafe { ((*fr).rip, (*fr).cs) };
                    if !crate::idt::code_ptr_valid(rip, cs) {
                        static NBAD: core::sync::atomic::AtomicU32 =
                            core::sync::atomic::AtomicU32::new(0);
                        if NBAD.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 8 {
                            crate::idt::serial_line(
                                "[IRET] bad frame on activate: requeue, do not iret",
                            );
                            crate::idt::serial_hex_line(
                                "[IRET] pid|tid=",
                                ((pid as u64) << 32) | tid as u64,
                            );
                            crate::idt::serial_hex_line("[IRET] bad rip=", rip);
                            crate::idt::serial_hex_line("[IRET] bad cs=", cs);
                        }
                        let ep = t.priority.saturating_add(t.prio_boost);
                        rq_enqueue(pid, tid, ep, t.vruntime);
                        return false;
                    }
                }
                t.state = ThreadState::Running;
                // 同 pick_next：owner 一律 cpu+1（0=无属主）。
                t.owner_cpu = (crate::percpu::cpu_id() as u8).saturating_add(1);
                t.last_switch_ticks = crate::time::ticks();
                t.last_cpu = crate::percpu::cpu_id() as u8;
                to_rsp = t.kstack_rsp;
                to_fs_base = t.user_fs_base;
                let kstk = t.kernel_stack_top;
                if kstk != 0 {
                    gdt::set_kernel_stack(kstk);
                    // 同 pick_next：per-CPU 的 current_trapframe 必须跟着
                    // 线程走，否则阻塞型 syscall 重放会改写别的线程的栈。
                    crate::syscall::set_current_trapframe(
                        kstk - core::mem::size_of::<crate::idt::TrapFrame>() as u64,
                    );
                }
                // 记录本核当前内核栈基址，供 trap 出口校验栈底哨兵
                // （0005 §12.13.5）。
                let c = crate::percpu::cpu_id() as usize;
                if c < crate::gdt::MAX_CPUS {
                    CUR_KSTACK[c].store(t.kernel_stack_phys, core::sync::atomic::Ordering::Relaxed);
                }
            }
        }
        p.state = ProcState::Running;
        target_pd = p.page_dir;
    }
    drop(procs);
    if to_rsp == 0 {
        return false;
    }
    // V8 IF=1 后本函数可能在内核态（yield_current）被调用，进入时 IF 可能
    // 是开的。切换临界区（in_transit 清理、CR3/GS/栈更换）必须原子：这里
    // 关中断，直到 iretq 用目标帧的 RFLAGS 恢复用户态中断。
    unsafe {
        core::arch::asm!("cli", options(nomem, nostack));
    }
    // 本核即将 iret 到另一条线程（离开当前栈）：停驻标记到这里失效。
    // 放在所有校验之后、真正换栈之前，避免校验失败时把栈让出去。
    unpark(crate::percpu::cpu_id());

    set_current(pid, tid);
    // 信号必须在**回到用户态之前**装好 handler 帧。trap 出口只对"被中断的
    // 那条线程"调 deliver_signals；调度器直接激活另一条线程时没人替它投递，
    // 于是 EINTR 返回后用户态看不到 handler（现场：`kill -USR1 $$` 的
    // `has_pending()` 仍是 false，trap 要等下一次按键）。这里补上。
    crate::syscall::deliver_signals(to_rsp as *mut crate::idt::TrapFrame);
    note_switch(crate::percpu::cpu_id());
    if target_pd.is_valid() {
        vmm::switch_pd(&target_pd);
    }
    unsafe {
        // 同上：FS 基址必须等于线程记录值（含 0），理由见 pick_next。
        if to_fs_base != crate::percpu::rdmsr(crate::percpu::IA32_FS_BASE) {
            crate::percpu::wrmsr(crate::percpu::IA32_FS_BASE, to_fs_base);
        }
        // 存量修复(重要):与 pick_next:936 对齐,激活路径必须置 CR0.TS。
        // 缺失时被唤醒线程以 TS=0 运行,#NM 不触发,惰性恢复被跳过——
        // 线程直接使用上一个 FPU 使用者的遗留寄存器,该混合态随后又被
        // xsave 进自己的槽位(FPU 状态跨线程污染;fputest T2 抓到)。
        cr0_set_ts();
    }
    // Restore the target thread's trap_common frame and iretq into it via the
    // single exit (KPTI 出口会按帧 CS 决定是否切回用户 CR3).
    //
    // 这条路径是 noreturn：IRQ/tick 里直接切到新线程时，当前 IRQ 的
    // `irq_exit` 永远不会执行。这里显式复位本核 lockdep 状态，避免新线程
    // 带着“IRQ 深度 > 0 / 上一个线程的持锁栈”运行。
    crate::sync::lockdep::on_context_switch();
    unsafe { crate::kti::return_to_frame(to_rsp) }
}
