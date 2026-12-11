// src/pmm.rs — Physical Memory Manager (bitmap allocator)
//
// At boot, the loader-neutral memory map tells us which physical regions are
// usable RAM vs reserved. We build a bitmap: 1 bit per 4-KiB page frame.
//
// Frame 0 = address 0x0000_0000, frame N = 0x0000_0000 + N*4096.
//
// The loader supplies the actual physical kernel range, which is reserved
// before frames become available to the rest of the kernel.

use crate::boot_info::{BootInfo, BootMemoryRegion, MEMORY_USABLE};
use crate::sync::SpinLock;
use alloc::alloc::alloc;
use alloc::vec::Vec;
use core::alloc::Layout;
use core::sync::atomic::AtomicU32;

pub const PAGE_SIZE: usize = 4096;
pub const HUGE_PAGE_SIZE: usize = 2 * 1024 * 1024;
pub const HUGE_PAGE_FRAMES: usize = HUGE_PAGE_SIZE / PAGE_SIZE;
pub type PhysAddr = u64;

// -----------------------------------------------------------------------
// Physical zoning — RETIRED under 4-level paging (see bugs.md, BUG-015)
// -----------------------------------------------------------------------
// The 32-bit build carved physical 4–8 MiB into a "user zone" because 2-level
// PSE paging forced the user code base (VA 4 MiB) into PDE[1], which shadowed
// the kernel's 4-MiB identity page for physical 4–8 MiB in every user PD.
//
// With 4-level paging the kernel identity map lives under PML4[0]→PDPT[0]→PD
// (2-MiB huge pages) and user pages get their OWN PDPT/PD/PT subtrees; a user
// leaf PTE no longer overwrites the kernel identity map (they diverge deep in
// the tree, not at the top).  The zone therefore adds no value and is removed:
// generic frames are requested as `FrameKind::Any`.

// Keep the entire low 8 MiB permanently out of the dynamic allocator. The
// bootloader, kernel image, static page tables, and early DMA buffers all live
// below this point. A compile-time floor cannot itself be corrupted by an
// early driver or filesystem write, unlike a mutable allocator cursor.
const DYNAMIC_ALLOC_FLOOR_FRAME: usize = 0x0080_0000 / PAGE_SIZE;
const EARLY_ACCESS_LIMIT: PhysAddr = 0x4000_0000;

#[derive(Clone, Copy)]
struct PmmRegion {
    first_frame: usize,
    frame_count: usize,
    bitmap_addr: usize,
    bitmap_words: usize,
    refcounts_addr: usize,
    metadata_in_region: bool,
    /// Next-fit cursor: bitmap word index to start scanning from.
    next_word: usize,
    numa_node: u8,
}

// -----------------------------------------------------------------------
// KASAN-lite（PMM）：帧 quarantine
//
// 物理帧一旦 free 就立刻回到位图，下一位主人可能是页表/内核栈/堆 extent；
// 原属主的迟到写（UAF / DMA 未停）会直接改坏新主人，现场往往只剩
// “随机坏帧”。这里让 free 的帧先进入退休环，过一小段时间才真正
// `mark_free`：把“同一帧两个主人”的窗口拉开到可观测。
//
// 环满或分配失败时强制排空（绝不因为检疫期把系统推到 OOM）。
// -----------------------------------------------------------------------
const FRAME_Q_N: usize = 256;
/// 帧检疫期（tick，100 Hz → 20 tick = 200 ms）。用 tick 而不是 now_ns：
/// 每个 free_frame 都取一次纳秒会让全局单调时钟的 fetch_max 进入热路径。
const FRAME_Q_TICKS: u64 = 20;
/// 覆盖 2 GiB 物理内存（与 KSTACK_MAP 同口径）；更低的帧不参与检疫。
const FRAME_Q_BITS: usize = 512 * 1024;
const FRAME_Q_WORDS: usize = FRAME_Q_BITS / 64;

static FRAME_Q_MAP: [core::sync::atomic::AtomicU64; FRAME_Q_WORDS] =
    [const { core::sync::atomic::AtomicU64::new(0) }; FRAME_Q_WORDS];

#[inline]
fn frame_q_marked(frame: usize) -> bool {
    frame < FRAME_Q_BITS
        && FRAME_Q_MAP[frame / 64].load(core::sync::atomic::Ordering::Relaxed)
            & (1u64 << (frame % 64))
            != 0
}

#[inline]
fn frame_q_mark(frame: usize) {
    if frame < FRAME_Q_BITS {
        FRAME_Q_MAP[frame / 64].fetch_or(
            1u64 << (frame % 64),
            core::sync::atomic::Ordering::Relaxed,
        );
    }
}

#[inline]
fn frame_q_clear(frame: usize) {
    if frame < FRAME_Q_BITS {
        FRAME_Q_MAP[frame / 64].fetch_and(
            !(1u64 << (frame % 64)),
            core::sync::atomic::Ordering::Relaxed,
        );
    }
}

/// FIFO 退休队列（由 PMM 锁保护）。
struct FrameQueue {
    ent: [(usize, u64); FRAME_Q_N],
    head: usize,
    len: usize,
}

impl FrameQueue {
    const fn empty() -> Self {
        FrameQueue {
            ent: [(0, 0); FRAME_Q_N],
            head: 0,
            len: 0,
        }
    }
}

struct PmmState {
    regions: Vec<PmmRegion>,
    pending_regions: Vec<BootMemoryRegion>,
    stats: (usize, usize), // (total_frames, free_frames)
    fq: FrameQueue,
}

static PMM: SpinLock<PmmState> = SpinLock::new(PmmState {
    regions: Vec::new(),
    pending_regions: Vec::new(),
    stats: (0, 0),
    fq: FrameQueue::empty(),
});

#[inline]
unsafe fn bitmap_word(region: &PmmRegion, index: usize) -> *mut u32 {
    (region.bitmap_addr as *mut u32).add(index)
}

fn region_index(state: &PmmState, frame: usize) -> Option<usize> {
    state.regions.iter().position(|region| {
        frame >= region.first_frame && frame - region.first_frame < region.frame_count
    })
}

fn mark_free(state: &mut PmmState, frame: usize) {
    let index = match region_index(state, frame) {
        Some(index) => index,
        None => return,
    };
    let region = &mut state.regions[index];
    let offset = frame - region.first_frame;
    let (word, bit) = (offset / 32, offset % 32);
    if unsafe { *bitmap_word(region, word) } & (1u32 << bit) != 0 {
        unsafe { *bitmap_word(region, word) &= !(1u32 << bit) };
        state.stats.1 += 1;
    }
}

// -----------------------------------------------------------------------
// 帧 quarantine（见 FrameQueue 的说明）
// -----------------------------------------------------------------------

fn fq_release_locked(state: &mut PmmState, frame: usize) {
    frame_q_clear(frame);
    mark_free(state, frame);
}

fn fq_pop_locked(state: &mut PmmState) -> Option<(usize, u64)> {
    if state.fq.len == 0 {
        return None;
    }
    let e = state.fq.ent[state.fq.head];
    state.fq.ent[state.fq.head] = (0, 0);
    state.fq.head = (state.fq.head + 1) % FRAME_Q_N;
    state.fq.len -= 1;
    Some(e)
}

/// 释放已过检疫期的帧（FIFO，deadline 单调）。
fn fq_drain_expired_locked(state: &mut PmmState, now: u64) {
    while state.fq.len != 0 {
        let (frame, deadline) = state.fq.ent[state.fq.head];
        if deadline > now {
            break;
        }
        let _ = fq_pop_locked(state);
        fq_release_locked(state, frame);
    }
}

/// 分配失败/环满时强制排空：检疫期不能变成 OOM 的帮凶。
fn fq_force_drain_locked(state: &mut PmmState) {
    while let Some((frame, _)) = fq_pop_locked(state) {
        fq_release_locked(state, frame);
    }
}

fn fq_push_locked(state: &mut PmmState, frame: usize, now: u64) {
    fq_drain_expired_locked(state, now);
    if state.fq.len >= FRAME_Q_N {
        if let Some((old, _)) = fq_pop_locked(state) {
            fq_release_locked(state, old);
        }
    }
    let tail = (state.fq.head + state.fq.len) % FRAME_Q_N;
    state.fq.ent[tail] = (frame, now.saturating_add(FRAME_Q_TICKS));
    state.fq.len += 1;
    frame_q_mark(frame);
}

/// 分配点探针：位图说“空闲”但 quarantine 标记还在 = 有人越过检疫期
/// 把帧提前放回了位图。
fn probe_q_handout(frame: usize) {
    if !frame_q_marked(frame) {
        return;
    }
    static N: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
    if N.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 8 {
        crate::diag::emit(
            crate::diag::Domain::Mm,
            0x0030,
            (frame * PAGE_SIZE) as u64,
            0,
            0,
        );
        crate::idt::serial_raw_hex_line("[PMM] handout of quarantined frame=", (frame * PAGE_SIZE) as u64);
    }
}

fn mark_used(state: &mut PmmState, frame: usize) {
    let index = match region_index(state, frame) {
        Some(index) => index,
        None => return,
    };
    let region = &mut state.regions[index];
    let offset = frame - region.first_frame;
    let (word, bit) = (offset / 32, offset % 32);
    if unsafe { *bitmap_word(region, word) } & (1u32 << bit) == 0 {
        unsafe { *bitmap_word(region, word) |= 1u32 << bit };
        if state.stats.1 == 0 {
            // 记账下溢点（0005 §12.78）：位图还有空闲帧，但 `stats.1` 已经
            // 是 0。减一之后会回绕成 usize::MAX，`/proc/meminfo` 的 MemFree
            // 变成一个 u32 解析不了的巨值（forktest B 的 `108240 -> 0`）。
            // 采样前 8 次，把第一次的帧/区域号留住。
            static UNDERFLOW: core::sync::atomic::AtomicU32 =
                core::sync::atomic::AtomicU32::new(0);
            let n = UNDERFLOW.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
            if n < 8 {
                crate::diag::emit(
                    crate::diag::Domain::Mm,
                    9,
                    frame as u64,
                    region.first_frame as u64,
                    region.frame_count as u64,
                );
            }
        }
        state.stats.1 = state.stats.1.saturating_sub(1);
    }
}

// -----------------------------------------------------------------------
// OOM 探针：空闲帧数 vs 最大连续段（0005 §12.57）
//
// `note_alloc_failure` 只知道"失败了"。到底是**总量耗尽**（空闲帧本来就
// 不够）还是**碎片化**（空闲帧够，但没有一段够长），决定的是两条完全
// 不同的修法：前者要省内存/扩容量，后者要按连续段大小分级放池。
//
// 这里在**持 PMM 锁**的失败点顺手扫一遍位图（不再取锁、不分配）。扫描
// 成本 O(帧数)：256 MiB = 64K 帧、1 GiB = 256K 帧，且只在需要详情的
// 失败上做（策略在 `oom::note_alloc_failure`，不是每条失败都扫）。
//
// 阈值取本仓库真实需求：2（成对页表/扩展）、8（小 extent）、33（典型
// 页后备 heap extent，132 KiB）、`KSTACK_FRAMES`=256（内核栈 1 MiB，
// 最大连续需求——最大段是否 ≥256 由 `largest_run` 本身即可判定）。
#[derive(Clone, Copy, Default)]
pub struct FreeRunStats {
    /// PMM 记账的空闲帧总数（`stats.1`，权威口径）。
    pub free_frames: usize,
    /// 逐帧扫描得到的空闲帧数；与 `free_frames` 不等 = 位图/记账脱节。
    pub scanned_free: usize,
    /// 最大空闲连续段（帧）。
    pub largest_run: usize,
    /// ≥2 / ≥8 / ≥33 帧的空闲连续段个数。
    pub runs_ge_2: usize,
    pub runs_ge_8: usize,
    pub runs_ge_33: usize,
}

impl FreeRunStats {
    fn account(&mut self, run: usize) {
        if run > self.largest_run {
            self.largest_run = run;
        }
        if run >= 2 {
            self.runs_ge_2 += 1;
        }
        if run >= 8 {
            self.runs_ge_8 += 1;
        }
        if run >= 33 {
            self.runs_ge_33 += 1;
        }
    }
}

/// 诊断入口：空闲帧总数与最大连续段（帧数）。
///
/// 只给分配失败路径打日志用（`ipc/shm.rs` 的连续段失败），调用时**不得**
/// 已持有 PMM 锁。
pub fn free_run_summary() -> (usize, usize) {
    let state = PMM.lock();
    let s = free_run_stats_locked(&state);
    (s.free_frames, s.largest_run)
}

// -----------------------------------------------------------------------
// §6.23 scanout 连续池
//
// 现场（2026-12-09 / 12-11，纯 virtio-gpu、1G 内存）：首个 1920×1080
// surface shm（2025 帧 ≈ 7.9 MiB）在启动碎片化之后**永远**拿不到连续段
// （`largest run=0x7c9` = 1993 帧，差 32 帧），于是 `SYS_SCANOUT_BIND`
// 只能返回 -95、退回合成器那次整块 memcpy——真零拷贝形同虚设。
//
// 处理方式：启动期（`init` 末尾，内存还近乎完整）一次性从 PMM 里留下
// 64 MiB 整段连续帧，专供 scanout 直挂的 shm 取用。池内自带位图子分配
// （first-fit），可以同时租给多个 surface：桌面底板（1920×1080 = 2025 帧）
// 和全屏客户端缓冲（1920×1088 = 2040 帧）都要连续物理，一次性 "@一家"
// 的租借在第二个缓冲上就会把全屏直挂顶回 memcpy。
//
// 这些帧在 PMM 位图里永久是"已用"，不进通用分配/回收路径；`free_frame`
// 对落在池内的帧一律拒绝（见该函数的探针），避免谁把它们误还给通用分配器
// 之后池子被复写。
//
// 64 MiB = 16384 帧，装得下 8 个 1920×1088 缓冲（或 2 个 4K 缓冲）。
// -----------------------------------------------------------------------

/// 池容量（帧）。
pub const SCANOUT_ARENA_FRAMES: usize = 16384;
/// 池位图字数（64 位/字）。
const ARENA_WORDS: usize = SCANOUT_ARENA_FRAMES / 64;

static ARENA_BASE: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static ARENA_FRAMES: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);
/// 1 = 已分配（与 PMM 位图相反，位图里这些帧恒为"已用"，此处只记池内租户）。
static ARENA_BITS: SpinLock<[u64; ARENA_WORDS]> = SpinLock::new([0u64; ARENA_WORDS]);

/// 启动期留池。必须在 `init` 里、`reserve_kernel_image` 之后调用一次。
pub fn scanout_arena_init() {
    use core::sync::atomic::Ordering;
    if ARENA_BASE.load(Ordering::Relaxed) != 0 {
        return;
    }
    // 整段拿不到就逐级减半（内存紧的配置下宁可池小也要有）。
    let mut want = SCANOUT_ARENA_FRAMES;
    let mut got = None;
    while want >= 2048 {
        if let Some(base) = alloc_contig(want, None, PhysAddr::MAX) {
            got = Some((base, want));
            break;
        }
        want /= 2;
    }
    let Some((base, frames)) = got else {
        crate::idt::serial_line("[PMM] scanout arena: no contiguous run");
        return;
    };
    ARENA_BASE.store(base, Ordering::Relaxed);
    ARENA_FRAMES.store(frames, Ordering::Relaxed);
    crate::idt::serial_hex_line("[PMM] scanout arena base=", base);
    crate::idt::serial_hex_line("[PMM] scanout arena frames=", frames as u64);
}

/// 从池里取一段连续 `frames` 帧（first-fit，可多租户）。池满返回 None。
pub fn scanout_arena_alloc(frames: usize) -> Option<PhysAddr> {
    use core::sync::atomic::Ordering;
    let cap = ARENA_FRAMES.load(Ordering::Relaxed);
    let base = ARENA_BASE.load(Ordering::Relaxed);
    if base == 0 || cap == 0 || frames == 0 || frames > cap {
        return None;
    }
    let mut bits = ARENA_BITS.lock();
    let mut run = 0usize;
    let mut start = 0usize;
    for i in 0..cap {
        if bits[i / 64] & (1u64 << (i % 64)) != 0 {
            run = 0;
            continue;
        }
        if run == 0 {
            start = i;
        }
        run += 1;
        if run == frames {
            for j in start..start + frames {
                bits[j / 64] |= 1u64 << (j % 64);
            }
            drop(bits);
            let phys = base + (start * PAGE_SIZE) as u64;
            crate::idt::serial_hex_line("[PMM] scanout arena lease phys=", phys);
            crate::idt::serial_hex_line("[PMM] scanout arena lease frames=", frames as u64);
            return Some(phys);
        }
    }
    None
}

/// `phys` 是否落在池内（`free_frame` 的拒绝判定也走这里，锁自由）。
pub fn scanout_arena_owns(phys: u64) -> bool {
    use core::sync::atomic::Ordering;
    let base = ARENA_BASE.load(Ordering::Relaxed);
    let cap = ARENA_FRAMES.load(Ordering::Relaxed);
    if base == 0 || cap == 0 {
        return false;
    }
    phys >= base && phys < base + (cap as u64) * PAGE_SIZE as u64
}

/// 归还池内一段连续帧。帧本身在位图里一直是"已用"，不回通用分配器。
pub fn scanout_arena_free(phys: u64, frames: usize) {
    use core::sync::atomic::Ordering;
    let base = ARENA_BASE.load(Ordering::Relaxed);
    let cap = ARENA_FRAMES.load(Ordering::Relaxed);
    if base == 0 || cap == 0 || phys < base {
        return;
    }
    let start = ((phys - base) / PAGE_SIZE as u64) as usize;
    if frames == 0 || start >= cap || start + frames > cap {
        return;
    }
    let mut bits = ARENA_BITS.lock();
    for j in start..start + frames {
        bits[j / 64] &= !(1u64 << (j % 64));
    }
    drop(bits);
    crate::idt::serial_hex_line("[PMM] scanout arena free phys=", phys);
}

/// 持 PMM 锁时的空闲段统计。逐区扫位图，不分配、不加锁。
fn free_run_stats_locked(state: &PmmState) -> FreeRunStats {
    let mut s = FreeRunStats {
        free_frames: state.stats.1,
        ..FreeRunStats::default()
    };
    for region in state.regions.iter() {
        let mut run = 0usize;
        for offset in 0..region.frame_count {
            let used = unsafe { *bitmap_word(region, offset / 32) } & (1u32 << (offset % 32)) != 0;
            if used {
                if run != 0 {
                    s.account(run);
                    run = 0;
                }
            } else {
                s.scanned_free += 1;
                run += 1;
            }
        }
        if run != 0 {
            s.account(run);
        }
    }
    s
}

/// 失败登记的唯一入口：把"要多少帧 / 还剩多少 / 最大连续段"交给 OOM
/// 中枢（`core/oom.rs`）。统计闭包**按需**执行——OOM 风暴里不是每条失败
/// 都值得扫位图——且始终在本锁内完成，不会二次加锁。
fn note_alloc_failure_locked(state: &PmmState, frames: usize) {
    crate::oom::note_alloc_failure(frames, || free_run_stats_locked(state));
}

fn is_used(state: &PmmState, frame: usize) -> bool {
    let index = match region_index(state, frame) {
        Some(index) => index,
        None => return true,
    };
    let region = &state.regions[index];
    let offset = frame - region.first_frame;
    unsafe { *bitmap_word(region, offset / 32) & (1u32 << (offset % 32)) != 0 }
}

#[inline]
fn refcount_cell(region: &PmmRegion, frame: usize) -> &'static AtomicU32 {
    unsafe { &*((region.refcounts_addr as *const AtomicU32).add(frame - region.first_frame)) }
}

/// 持锁状态下直接读帧引用计数(不许再锁 PMM)。
fn frame_refs(state: &PmmState, frame: usize) -> u32 {
    let index = match region_index(state, frame) {
        Some(index) => index,
        None => return 0,
    };
    let region = state.regions[index];
    refcount_cell(&region, frame).load(core::sync::atomic::Ordering::Relaxed)
}

/// 探测器:发放仍带引用的帧 = 活帧二卖。位图对自由帧是唯一事实源,
/// 引用>0 的帧位图位不可能经 free_frame 清除(会被拒)——除非位图被
/// 外部写穿或复用窗口漏洞。在分配点直接报出帧号+调用点。
/// 在 PMM 锁内格式化调用点，**绝不分配**。
///
/// 曾经这里用 `alloc::format!`：那会在持有 PMM 自旋锁时去拿堆锁，而
/// `heap::alloc` 又会在持有堆锁时调 `pmm::alloc_kind` —— PMM→heap 与
/// heap→PMM 的 AB-BA 死锁。改为写入栈上定长缓冲。
fn fmt_caller(buf: &mut [u8], prefix: &str, caller: &core::panic::Location<'_>) -> usize {
    struct Sink<'a> {
        buf: &'a mut [u8],
        len: usize,
    }
    impl core::fmt::Write for Sink<'_> {
        fn write_str(&mut self, s: &str) -> core::fmt::Result {
            let room = self.buf.len().saturating_sub(self.len);
            let n = s.len().min(room);
            self.buf[self.len..self.len + n].copy_from_slice(&s.as_bytes()[..n]);
            self.len += n;
            Ok(())
        }
    }
    let mut sink = Sink { buf, len: 0 };
    let _ = core::fmt::write(
        &mut sink,
        format_args!("{} caller={}:{}", prefix, caller.file(), caller.line()),
    );
    sink.len
}

/// 探测器：把**已标记为内核栈**的帧发给别人 = 栈会被新主人写坏。
///
/// 内核栈不参与 refcount，所以 `probe_handout`（refs>0 才报）抓不到它；
/// 这里用 `kstack_mark` 的位图。现场：栈页仍显示"已占用"，但连打印控制台
/// 文本的缓冲区都落在栈帧上（坏帧里出现整段串口文本）。
fn probe_kstack_handout(frame: usize, caller: &core::panic::Location<'_>) {
    if !kstack_frame_marked(frame) {
        return;
    }
    static N: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
    if N.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 8 {
        crate::idt::serial_line("[PMM] handout of KSTACK frame");
        crate::idt::serial_hex_line("[PMM] kf frame=", (frame * PAGE_SIZE) as u64);
        let mut buf = [0u8; 160];
        let k = fmt_caller(&mut buf, "[PMM] kf alloc", caller);
        crate::idt::serial_line(core::str::from_utf8(&buf[..k]).unwrap_or("[PMM] kf caller=?"));
    }
}

fn probe_handout(phys: PhysAddr, refs: u32, caller: &core::panic::Location<'_>) {
    static HANDOUT: core::sync::atomic::AtomicU64 =
        core::sync::atomic::AtomicU64::new(0);
    let n = HANDOUT.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    if n < 8 {
        crate::flight::trace(43, phys | ((refs as u64) << 32));
        crate::idt::serial_line("[PMM] HANDOUT of live frame (bit clear, refs>0)");
        crate::idt::serial_hex_line("[PMM] frame phys=", phys);
        crate::idt::serial_hex_line("[PMM] refs=", refs as u64);
        let mut buf = [0u8; 160];
        let n = fmt_caller(&mut buf, "[PMM] alloc", caller);
        crate::idt::serial_line(core::str::from_utf8(&buf[..n]).unwrap_or("[PMM] alloc caller=?"));
    }
}

/// Single-frame search below an exclusive physical-address limit.
///
/// Private on purpose: callers describe what the frame is *for* via
/// [`FrameKind`], so the limit cannot be forgotten at a DMA call site.
#[track_caller]
fn alloc_one(limit: PhysAddr) -> Option<PhysAddr> {
    let caller = core::panic::Location::caller();
    let mut state = PMM.lock();
    if state.fq.len != 0 {
        fq_drain_expired_locked(&mut state, crate::time::ticks());
    }
    // Next-fit: try each region starting from its saved cursor, wrapping once.
    for region_index in 0..state.regions.len() {
        let start_word = state.regions[region_index].next_word;
        let bitmap_words = state.regions[region_index].bitmap_words;
        let first_frame = state.regions[region_index].first_frame;
        let frame_count = state.regions[region_index].frame_count;
        // Two passes: from cursor to end, then from 0 to cursor.
        for pass in 0..2usize {
            let (w_start, w_end) = if pass == 0 {
                (start_word, bitmap_words)
            } else {
                (0, start_word)
            };
            for w in w_start..w_end {
                let region = state.regions[region_index];
                if unsafe { *bitmap_word(&region, w) } == 0xFFFF_FFFF {
                    continue;
                }
                for b in 0..32 {
                    let offset = w * 32 + b;
                    if offset >= frame_count {
                        break;
                    }
                    let frame = first_frame + offset;
                    if (frame as PhysAddr) * PAGE_SIZE as PhysAddr >= limit {
                        break;
                    }
                    if !is_used(&state, frame) {
                        mark_used(&mut state, frame);
                        probe_q_handout(frame);
                        let refs = frame_refs(&state, frame);
                        if refs != 0 {
                            probe_handout((frame * PAGE_SIZE) as PhysAddr, refs, caller);
                        }
                        probe_kstack_handout(frame, caller);
                        // Advance cursor past this word for the next call.
                        state.regions[region_index].next_word =
                            if w + 1 < bitmap_words { w + 1 } else { 0 };
                        return Some((frame * PAGE_SIZE) as PhysAddr);
                    }
                }
            }
        }
    }
    // 分配失败：把 quarantine 里的帧全部收回，给上层重试（heap 扩展会
    // 立刻重试一次）留出内存；检疫期绝不能变成 OOM 的帮凶。
    fq_force_drain_locked(&mut state);
    note_alloc_failure_locked(&state, 1);
    None
}

/// Single contiguous-run search behind `alloc_kind`. `node` pins a NUMA node
/// (shm only); `limit` is an exclusive physical-address ceiling.
#[track_caller]
fn alloc_contig(n: usize, node: Option<u8>, limit: PhysAddr) -> Option<PhysAddr> {
    if n == 0 {
        return None;
    }
    let caller = core::panic::Location::caller();
    let mut state = PMM.lock();
    if state.fq.len != 0 {
        fq_drain_expired_locked(&mut state, crate::time::ticks());
    }
    for region_index in 0..state.regions.len() {
        let region = state.regions[region_index];
        if node.is_some() && node != Some(region.numa_node) { continue; }
        let mut start = 0usize;
        let mut count = 0usize;
        for offset in 0..region.frame_count {
            let frame = region.first_frame + offset;
            if (frame as PhysAddr) * PAGE_SIZE as PhysAddr >= limit {
                break;
            }
            if !is_used(&state, frame) {
                if count == 0 {
                    start = frame;
                }
                count += 1;
                if count == n {
                    for f in start..start + n {
                        mark_used(&mut state, f);
                    }
                    for f in start..start + n {
                        probe_q_handout(f);
                    }
                    // 取证（0005 §12.53）：所有 ≥8 帧的连续分配（内核栈/堆
                    // extent/大缓冲）都留一行，配合 region 打印即可判定
                    // "extent 与栈是否真的重叠，以及 PMM 认为它们是否 free"。
                    if n >= 8 {
                        crate::idt::serial_hex_line("[PMM] contig phys=", (start * PAGE_SIZE) as u64);
                        crate::idt::serial_hex_line("[PMM] contig frames=", n as u64);
                    }
                    let refs = frame_refs(&state, start);
                    if refs != 0 {
                        probe_handout((start * PAGE_SIZE) as PhysAddr, refs, caller);
                    }
                    for f in start..start + n {
                        probe_kstack_handout(f, caller);
                    }
                    return Some((start * PAGE_SIZE) as PhysAddr);
                }
            } else {
                count = 0;
            }
        }
    }
    fq_force_drain_locked(&mut state);
    note_alloc_failure_locked(&state, n);
    None
}

/// 2-MiB 对齐的连续大页。只有 `FrameKind::HugeOnNode` 调用；节点必选，
/// 避免"钉核失败静默回退"。
#[track_caller]
fn alloc_huge_units(n: usize, node: u8) -> Option<PhysAddr> {
    let caller = core::panic::Location::caller();
    let frames = n.checked_mul(HUGE_PAGE_FRAMES)?;
    if frames == 0 { return None; }
    let mut state = PMM.lock();
    if state.fq.len != 0 {
        fq_drain_expired_locked(&mut state, crate::time::ticks());
    }
    for region_index in 0..state.regions.len() {
        let region = state.regions[region_index];
        if region.numa_node != node { continue; }
        let first = region.first_frame;
        let end = first.checked_add(region.frame_count)?;
        let mut start = (first + HUGE_PAGE_FRAMES - 1) & !(HUGE_PAGE_FRAMES - 1);
        while start.checked_add(frames)? <= end {
            if (start..start + frames).all(|frame| !is_used(&state, frame)) {
                for frame in start..start + frames { mark_used(&mut state, frame); }
                let refs = frame_refs(&state, start);
                if refs != 0 {
                    probe_handout((start * PAGE_SIZE) as PhysAddr, refs, caller);
                }
                return Some((start * PAGE_SIZE) as PhysAddr);
            }
            start = start.checked_add(HUGE_PAGE_FRAMES)?;
        }
    }
    fq_force_drain_locked(&mut state);
    note_alloc_failure_locked(&state, frames);
    None
}

/// Free a single frame at physical address.
#[track_caller]
pub fn free_frame(phys: PhysAddr) {
    let caller = core::panic::Location::caller();
    let mut state = PMM.lock();
    let frame = phys as usize / PAGE_SIZE;
    // 内核栈帧打标：任何非属主释放都拒绝。内核栈不参与 refcount，所以
    // 过去任何"算错的 phys/frames"都能把它悄悄还给 PMM，随后被堆/页缓存
    // 复写——trap 帧就在栈上，iretq 于是弹出垃圾（现场见 0005 §12.6）。
    // 属主释放前会先 unmark（见 process::retire_kstack），所以这里能区分。
    if kstack_frame_marked(frame) {
        static N: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
        if N.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 8 {
            crate::idt::serial_line("[PMM] refused free of kstack frame");
            crate::idt::serial_hex_line("[PMM] kf phys=", phys);
            let mut buf = [0u8; 160];
            let k = fmt_caller(&mut buf, "[PMM] kf", caller);
            crate::idt::serial_line(core::str::from_utf8(&buf[..k]).unwrap_or("[PMM] kf caller=?"));
        }
        return;
    }
    // §6.23 scanout 池：池内帧在位图里恒为"已用"，任何 free 都是记账错，
    // 拒绝并留一行（真放回去，下一个通用分配就会复写正在扫描输出的像素）。
    if scanout_arena_owns(frame as u64 * PAGE_SIZE as u64) {
        static AF: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
        if AF.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 8 {
            crate::idt::serial_line("[PMM] refused free of scanout arena frame");
            crate::idt::serial_hex_line("[PMM] af phys=", phys);
        }
        return;
    }
    if !is_used(&state, frame) {
        return;
    }
    // Mapped user pages carry a refcount in addition to the allocation
    // bitmap. A direct free while references remain returns a live frame to
    // the allocator and aliases unrelated user mappings.
    let Some(index) = region_index(&state, frame) else {
        return;
    };
    let region = state.regions[index];
    let refs = refcount_cell(&region, frame).load(core::sync::atomic::Ordering::Relaxed);
    if refs != 0 {
        // 探测器:带引用释放 = 调用方未先 dec(或引用记账洞)。静默吞掉
        // 会让账面与实际脱节。
        static REF_FREE: core::sync::atomic::AtomicU64 =
            core::sync::atomic::AtomicU64::new(0);
        let n = REF_FREE.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        if n < 8 {
            crate::flight::trace(41, phys | ((refs as u64) << 32));
            crate::idt::serial_line("[PMM] free with refs>0");
            crate::idt::serial_hex_line("[PMM] frame phys=", phys);
            crate::idt::serial_hex_line("[PMM] refs=", refs as u64);
            let mut buf = [0u8; 160];
            let n = fmt_caller(&mut buf, "[PMM] free", caller);
            crate::idt::serial_line(core::str::from_utf8(&buf[..n]).unwrap_or("[PMM] free caller=?"));
        }
        return;
    }
    // 已经在 quarantine 里的帧再次 free：属主在重复释放。若再入环，同一帧
    // 会被回收两次，第二次 mark_free 时它可能已经有新主人 —— 直接报并拒绝。
    if frame_q_marked(frame) {
        static N: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
        if N.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 8 {
            crate::diag::emit(
                crate::diag::Domain::Mm,
                0x0031,
                phys,
                0,
                0,
            );
            crate::idt::serial_text("[PMM] double free of quarantined frame\r\n");
            crate::idt::serial_raw_hex_line("[PMM] frame phys=", phys);
            let mut buf = [0u8; 160];
            let n = fmt_caller(&mut buf, "[PMM] qfree", caller);
            let msg = core::str::from_utf8(&buf[..n]).unwrap_or("[PMM] qfree caller=?");
            crate::idt::serial_text(msg);
            crate::idt::serial_text("\r\n");
        }
        return;
    }
    if frame < FRAME_Q_BITS {
        fq_push_locked(&mut state, frame, crate::time::ticks());
    } else {
        // 超出检疫表覆盖范围（>2 GiB）：退回原行为，但绝不重复记账。
        mark_free(&mut state, frame);
    }
}

/// Free `n` contiguous frames starting at physical address `phys`.
/// Pairs with `FrameKind::Contig(n)` (used for kernel stacks).
pub fn free_frames(phys: PhysAddr, n: usize) {
    for i in 0..n {
        free_frame(phys + (i * PAGE_SIZE) as PhysAddr);
    }
}

// -----------------------------------------------------------------------
// 页表页专用分配/释放:表页终身持 refs=1。
//
// 2026-10-10 崩溃取证(_serial_54944):shell 的 PD 表页被写成 rtld 符号
// 字符串暂存、正文页被原地清零——PMM 把仍被活页表引用的帧再次发放。
// 表页此前 refs 恒 0:任何错配的 free_frame(活表页)都会**静默**归还
// PMM(两个探针都抓不到),alloc 随即改发给新主人,ensure_table 清零/
// loader 写内容直接踩穿原属主的页表与数据。改为 refs=1 后:
//   * 错配 free_frame(活表页) → "[PMM] free with refs>0" 探针拒绝;
//   * 位图被外部清位后改发   → HANDOUT 探针(refs>0 发放)在分配点报出;
//   * 正常释放必须走 free_table_frame(唯一属主:dec→0→free)。
// -----------------------------------------------------------------------
/// 帧的**用途**：把"低于 4 GiB / 连续 / 页表记账 / 清零"这些契约编码进类型，
/// 取代"按名字分裂"的一套 API（0005 §12.18.2）。
///
/// 这是帧分配的**唯一**入口；旧的分名 API 已全部删除，不留转发。
#[derive(Clone, Copy, Debug)]
pub enum FrameKind {
    /// 任意普通帧。
    Any,
    /// 必须低于给定物理上限（32 位 DMA 描述符的设备）。
    Below(PhysAddr),
    /// 连续 n 帧（内核栈等）。
    Contig(usize),
    /// 连续 n 帧且低于上限。
    ContigBelow(usize, PhysAddr),
    /// 连续 n 帧，钉在 NUMA 节点（shm）。
    ContigOnNode(usize, u8),
    /// 页表页：分配后 refcount=1，释放必须走页表协议。
    Table,
    /// 分配后清零。
    Zeroed,
    /// 连续 n 个 2-MiB 单元，钉在 NUMA 节点（shm huge pages）。
    HugeOnNode(usize, u8),
}

/// 帧分配的唯一入口（名字带 _kind 以避免与 `alloc::alloc::alloc` 冲突）。
#[track_caller]
pub fn alloc_kind(kind: FrameKind) -> Option<PhysAddr> {
    match kind {
        FrameKind::Any => alloc_one(PhysAddr::MAX),
        FrameKind::Below(limit) => alloc_one(limit),
        FrameKind::Contig(n) => alloc_contig(n, None, PhysAddr::MAX),
        FrameKind::ContigBelow(n, limit) => alloc_contig(n, None, limit),
        FrameKind::ContigOnNode(n, node) => alloc_contig(n, Some(node), PhysAddr::MAX),
        FrameKind::Table => {
            let phys = alloc_one(0x4000_0000)?;
            inc_refcount(phys);
            Some(phys)
        }
        FrameKind::Zeroed => {
            let phys = alloc_one(PhysAddr::MAX)?;
            crate::vmm::phys_slice_mut(phys, PAGE_SIZE).fill(0);
            Some(phys)
        }
        FrameKind::HugeOnNode(n, node) => alloc_huge_units(n, node),
    }
}

#[track_caller]
pub fn free_table_frame(phys: PhysAddr) {
    if dec_refcount(phys) == 0 {
        free_frame(phys);
    }
}

static TABLE_PAGES: core::sync::atomic::AtomicIsize = core::sync::atomic::AtomicIsize::new(0);

/// 延迟释放的页表帧（0005 §12.13）。
///
/// 现场：smp>=3 启动期偶发坏帧/内存破坏（`RIP=0x800a` 类）。进程退出时
/// `vmm_user::free_subtree` 把整棵页表**立即**还给 PMM；若此时另一个核仍
/// 持有该地址空间的 CR3（还没切走）或正在走这张表，帧被立刻复用就会把别人
/// 写坏 —— 与当年"内核栈在使用中被 free"同一类问题。
///
/// 处理方式与内核实栈一致：**先退休，2 s 后再真正释放**。退休表满时保底
/// 立即释放，绝不泄漏。
struct TableGrave {
    ent: [(u64, u64); 256],
    n: usize,
}

static TABLE_GRAVE: SpinLock<TableGrave> = SpinLock::new(TableGrave {
    ent: [(0, 0); 256],
    n: 0,
});

/// 排空已到期的退休页表帧。
///
/// **必须由独立的时间驱动路径调用**：此前只有 `retire_table_frame` 在插入
/// 新条目时顺手清理，于是"最后一批退出"的页表会永远留在队列里——fork/exit
/// 30 次后 MemFree 稳定少 960 KiB（= 240 张表 ≈ 8 张/次），看起来像泄漏，
/// 实际是没人来收尸。
pub fn drain_table_graveyard() {
    let now = crate::time::now_ns();
    let mut expired = [0u64; 32];
    let mut ne = 0usize;
    {
        let mut g = TABLE_GRAVE.lock();
        let mut i = 0;
        while i < g.n && ne < expired.len() {
            if g.ent[i].1 <= now {
                expired[ne] = g.ent[i].0;
                ne += 1;
                g.n -= 1;
                g.ent[i] = g.ent[g.n];
            } else {
                i += 1;
            }
        }
    }
    // free_table_frame 需要 PMM 锁，绝不能在本锁内做。
    for p in expired.iter().take(ne) {
        free_table_frame(*p);
    }
}

/// 排空到期的帧 quarantine（时间驱动路径调用，见 sched::tick / tick_ap）。
pub fn drain_frame_quarantine() {
    // tick/IRQ 路径调用：拿不到 PMM 锁就跳过，绝不在中断里等进程上下文
    // 释放 PMM（V8 分发期间 IF=1，等锁就是潜在同核死锁）。
    let Some(mut state) = PMM.try_lock() else {
        return;
    };
    if state.fq.len != 0 {
        fq_drain_expired_locked(&mut state, crate::time::ticks());
    }
}

/// 退休一张页表帧（等 2 s 再还 PMM）。
pub fn retire_table_frame(phys: PhysAddr) {
    if phys == 0 {
        return;
    }
    let now = crate::time::now_ns();
    {
        let mut g = TABLE_GRAVE.lock();
        if g.n < g.ent.len() {
            let n = g.n;
            g.ent[n] = (phys, now.saturating_add(2_000_000_000));
            g.n = n + 1;
        } else {
            // 队列满时保底立即释放，绝不泄漏。
            drop(g);
            free_table_frame(phys);
            return;
        }
    }
    drain_table_graveyard();
}

/// Track live page-table pages (clone +1, free -1) to detect fork/exec table leaks.
pub fn count_table_page(delta: isize) {
    TABLE_PAGES.fetch_add(delta, core::sync::atomic::Ordering::Relaxed);
}

// -----------------------------------------------------------------------
// 内核栈帧标记表
//
// 内核栈用 FrameKind::Contig 直接拿连续帧、不参与 refcount（COW 用的是另一套），
// 所以任何"phys/frames 算错"的 free_frames 都能悄悄把**正在使用的栈**还给
// PMM；随后堆/页缓存经 phys_win 复写它，trap 帧（就在栈上）被写坏，iretq
// 弹出垃圾 CS/RIP。表现是随机崩溃、且坏帧所在页仍显示"已占用"。
//
// 这里给内核栈帧打标：free_frame 遇到带标的帧直接拒绝并取证；属主释放前
// 先 unmark（process::retire_kstack）。覆盖 2 GiB 物理内存（64K 位 = 8 KiB）。
// -----------------------------------------------------------------------
const KSTACK_MAP_BITS: usize = 512 * 1024;
const KSTACK_MAP_WORDS: usize = KSTACK_MAP_BITS / 64;
static KSTACK_MAP: [core::sync::atomic::AtomicU64; KSTACK_MAP_WORDS] =
    [const { core::sync::atomic::AtomicU64::new(0) }; KSTACK_MAP_WORDS];

/// 标记一段内核栈帧（alloc 之后立刻调用）。
/// 内核栈底部哨兵（0005 §12.13.5）。
///
/// 内核栈自顶向下生长：top = base + KSTACK_FRAMES*4096，越界就是往 `base`
/// 以下写。这里在 `base` 起始的 16 字节写一对固定图案，trap 出口回读校验
/// —— 能直接抓到"栈溢出把 trap 帧/邻近结构写坏"这种形态。
pub const KSTACK_GUARD_MAGIC: u64 = 0x4755_4152_444b_5354; // "GUARDKST"

pub fn kstack_guard_init(phys: u64) {
    if phys == 0 {
        return;
    }
    unsafe {
        let p = crate::vmm::phys_win(phys) as *mut u64;
        core::ptr::write_volatile(p, KSTACK_GUARD_MAGIC);
        core::ptr::write_volatile(p.add(1), !KSTACK_GUARD_MAGIC);
    }
}

pub fn kstack_mark(phys: u64, frames: usize) {    // 同时摘掉这几页的恒等别名：如果残余崩溃的写者是经恒等映射写的，
    // 它会在这里 #PF，RIP 就是写者（见 vmm_kernel::IDENTITY_GUARD）。
    // 栈底哨兵在同一入口初始化：所有内核栈都带固定图案，崩溃后可经
    // 飞行环/pmemsave 取证判断是否发生栈溢出。
    kstack_guard_init(phys);
    crate::vmm::identity_unmap(phys, frames as u64 * PAGE_SIZE as u64);
    for i in 0..frames {
        let f = (phys / PAGE_SIZE as u64) as usize + i;
        if f < KSTACK_MAP_BITS {
            KSTACK_MAP[f / 64].fetch_or(1u64 << (f % 64), core::sync::atomic::Ordering::Relaxed);
        }
    }
}

/// 清除标记（属主释放前调用，之后 free_frames 才放行）。
pub fn kstack_unmark(phys: u64, frames: usize) {
    // 先清标记（随后的 free_frames 才放行），再恢复恒等别名。
    for i in 0..frames {
        let f = (phys / PAGE_SIZE as u64) as usize + i;
        if f < KSTACK_MAP_BITS {
            KSTACK_MAP[f / 64].fetch_and(!(1u64 << (f % 64)), core::sync::atomic::Ordering::Relaxed);
        }
    }
    crate::vmm::identity_restore(phys, frames as u64 * PAGE_SIZE as u64);
}

fn kstack_frame_marked(frame: usize) -> bool {
    frame < KSTACK_MAP_BITS
        && KSTACK_MAP[frame / 64].load(core::sync::atomic::Ordering::Relaxed) & (1u64 << (frame % 64)) != 0
}

/// 供页表页使用：该物理地址所在帧是否被标记为内核栈帧。
pub fn kstack_frame_marked_in(phys: u64) -> bool {
    kstack_frame_marked((phys / PAGE_SIZE as u64) as usize)
}

/// 诊断：某物理页当前是否仍被 PMM 视为「已占用」。///
/// 用于确认"栈被提前还回去"：坏帧所在的页如果已经是 FREE，说明这块内存
/// 已经被还给了 PMM（随后被堆/页缓存复用），而不是被谁原地写坏。
///
/// **崩溃路径专用**：用 `try_lock`——如果崩溃恰好发生在"本核正持 PMM 锁"
/// 的代码里（实测 `[LOCK] REENTRY addr=pmm::PMM`），自旋就是死锁，连
/// crash dump 都打不出来。拿不到锁时按"已占用"返回（保守、不改变判读）。
pub fn frame_in_use(phys: u64) -> bool {
    match PMM.try_lock() {
        Some(state) => is_used(&state, (phys / PAGE_SIZE as u64) as usize),
        None => true,
    }
}

pub fn total_kb() -> usize {    let state = PMM.lock();
    state.stats.0 * PAGE_SIZE / 1024
}

// -----------------------------------------------------------------------
// 内核栈分配（0005 §12.79）
//
// 现场：`sigrepro` 跑到第 6 轮 fork 失败，`Mm 2` 显示请求 256 帧（1 MiB）
// 时**空闲 25661 帧（≈100 MiB）但最大连续段只有 165 帧**——碎片化，不是
// 内存耗尽（§12.57）。内核栈是唯一硬要求大块连续的分配，于是它成为第一个
// 被碎片打死的调用者，表现为"fork 随机返回 ENOMEM"。
//
// 处理方式（不缓存、不隐藏内存）：
//   * 先正常 `alloc_kind(Contig)`；
//   * 失败时把退休队列里**没有任何核停在上面**的栈提前收回 PMM（这些栈
//     本来就是 512 KiB 连续块，回到 PMM 立刻就能满足下一次请求），重试；
//   * 仍失败才返回 None（真正耗尽）。
// 不在空闲时保留池：forktest B 断言"fork/exit 后帧归还"，长期占用会把它
// 误判成泄漏（实测保留 12 条 = 5.5 MiB）。
// -----------------------------------------------------------------------
// 内核栈 arena（0005 §12.92）
//
// 现场：`schedstress`（48 线程）与 `stress` 报
// `failed to spawn thread: Os { code: 12 }`。OOM 事件显示空闲 ~100 MiB，
// 但最大连续段只有 165 帧（660 KiB）——碎片化让 512 KiB 的栈再也分配不到。
//
// 修法：**启动早期**（PMM 尚未被堆/页缓存切碎）一次性预留一段连续区，
// 之后所有内核栈都从 arena 切，分配是 O(1)、永不失败；arena 用尽才回退
// 到 `alloc_kind`。退役的栈回到 arena 复用（仍走退休队列的宽限期）。
const KSTACK_ARENA_SLOTS: usize = 64;

static KSTACK_ARENA_BASE: core::sync::atomic::AtomicU64 =
    core::sync::atomic::AtomicU64::new(0);
static KSTACK_ARENA_FREE: crate::sync::SpinLock<([u8; KSTACK_ARENA_SLOTS], usize)> =
    crate::sync::SpinLock::new(([0; KSTACK_ARENA_SLOTS], 0));

/// 启动早期调用一次（`main` 在 `pmm::enable_high_memory` 之后）。
pub fn kstack_arena_init() {
    let stride = crate::process::KSTACK_FRAMES;
    let frames = match KSTACK_ARENA_SLOTS.checked_mul(stride) {
        Some(v) => v,
        None => return,
    };
    let Some(base) = alloc_kind(FrameKind::Contig(frames)) else {
        crate::idt::serial_line("[PMM] kstack arena unavailable; per-stack alloc");
        return;
    };
    let stride_bytes = (stride * PAGE_SIZE) as u64;
    for i in 0..KSTACK_ARENA_SLOTS {
        kstack_mark(base + i as u64 * stride_bytes, stride);
    }
    KSTACK_ARENA_BASE.store(base, core::sync::atomic::Ordering::Release);
    let mut f = KSTACK_ARENA_FREE.lock();
    for i in 0..KSTACK_ARENA_SLOTS {
        f.0[i] = (KSTACK_ARENA_SLOTS - 1 - i) as u8;
    }
    f.1 = KSTACK_ARENA_SLOTS;
}

fn kstack_arena_slot(phys: PhysAddr) -> Option<usize> {
    let base = KSTACK_ARENA_BASE.load(core::sync::atomic::Ordering::Acquire);
    if base == 0 {
        return None;
    }
    let stride = (crate::process::KSTACK_FRAMES * PAGE_SIZE) as u64;
    let total = stride * KSTACK_ARENA_SLOTS as u64;
    if phys < base || phys >= base + total || (phys - base) % stride != 0 {
        return None;
    }
    Some(((phys - base) / stride) as usize)
}

/// 取一条内核栈：优先 arena，arena 空才走碎片化回退路径。
pub fn kstack_alloc() -> Option<PhysAddr> {
    if KSTACK_ARENA_BASE.load(core::sync::atomic::Ordering::Acquire) != 0 {
        let mut f = KSTACK_ARENA_FREE.lock();
        if f.1 != 0 {
            f.1 -= 1;
            let slot = f.0[f.1] as u64;
            let base = KSTACK_ARENA_BASE.load(core::sync::atomic::Ordering::Acquire);
            return Some(base + slot * (crate::process::KSTACK_FRAMES * PAGE_SIZE) as u64);
        }
    }
    if let Some(p) = alloc_kind(FrameKind::Contig(crate::process::KSTACK_FRAMES)) {
        return Some(p);
    }
    if crate::process::reclaim_retired_kstacks() != 0 {
        return alloc_kind(FrameKind::Contig(crate::process::KSTACK_FRAMES));
    }
    None
}

/// 退休一条内核栈：arena 内的回槽复用，其余还给 PMM。
///
/// 调用方（退休队列 drain / 碎片化回收）会先 `kstack_unmark`，所以 arena
/// 帧回槽前必须**重新打标**——否则 PMM 会把它当空闲帧发给别人，而它仍在
/// arena 里等着复用（双份所有权）。
pub fn kstack_free(phys: PhysAddr) {
    if let Some(slot) = kstack_arena_slot(phys) {
        kstack_mark(phys, crate::process::KSTACK_FRAMES);
        let mut f = KSTACK_ARENA_FREE.lock();
        if f.1 < KSTACK_ARENA_SLOTS {
            let n = f.1;
            f.0[n] = slot as u8;
            f.1 = n + 1;
        }
        return;
    }
    free_frames(phys, crate::process::KSTACK_FRAMES);
}

pub fn free_kb() -> usize {
    let state = PMM.lock();
    state.stats.1 * PAGE_SIZE / 1024
}

// -----------------------------------------------------------------------
// Per-frame reference counts (used by COW fork)
// -----------------------------------------------------------------------
/// Increment the reference count of a physical frame.
/// Called when a page is shared (COW clone).
pub fn inc_refcount(phys: PhysAddr) {
    let frame = phys as usize / PAGE_SIZE;
    let region = {
        let state = PMM.lock();
        match region_index(&state, frame) {
            Some(index) => state.regions[index],
            None => return,
        }
    };
    let _ = refcount_cell(&region, frame).fetch_update(
        core::sync::atomic::Ordering::Relaxed,
        core::sync::atomic::Ordering::Relaxed,
        |r| if r < u32::MAX { Some(r + 1) } else { None },
    );
}

/// 同 `inc_refcount`，但只在帧确实有引用（用户页）时加一，返回是否成功。
///
/// 用户拷贝用它把物理页钉住：MMIO/表页等 refcount=0 的帧不参与，
/// 调用方在 false 时只能做无钉住的尽力拷贝（不能事后 dec，否则会误释放）。
pub fn try_inc_refcount(phys: PhysAddr) -> bool {
    let frame = phys as usize / PAGE_SIZE;
    let region = {
        let state = PMM.lock();
        match region_index(&state, frame) {
            Some(index) => state.regions[index],
            None => return false,
        }
    };
    let cell = refcount_cell(&region, frame);
    let mut r = cell.load(core::sync::atomic::Ordering::Relaxed);
    loop {
        if r == 0 || r == u32::MAX {
            return false;
        }
        match cell.compare_exchange_weak(
            r,
            r + 1,
            core::sync::atomic::Ordering::AcqRel,
            core::sync::atomic::Ordering::Relaxed,
        ) {
            Ok(_) => return true,
            Err(cur) => r = cur,
        }
    }
}

/// Decrement the reference count of a physical frame.
/// Returns the new refcount.  If 0, the frame should be freed.
pub fn dec_refcount(phys: PhysAddr) -> u32 {
    let frame = phys as usize / PAGE_SIZE;
    let region = {
        let state = PMM.lock();
        match region_index(&state, frame) {
            Some(index) => state.regions[index],
            None => return 0,
        }
    };
    let cell = refcount_cell(&region, frame);
    let mut r = cell.load(core::sync::atomic::Ordering::Relaxed);
    loop {
        if r == 0 {
            // 探测器:对 0 计数 dec = 某处多 dec(引用记账有洞的指纹)。
            // 静默吞掉会让洞以"帧提前释放→复用为页表"的形式在别处爆发。
            static ZERO_DEC: core::sync::atomic::AtomicU64 =
                core::sync::atomic::AtomicU64::new(0);
            let n = ZERO_DEC.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
            if n < 8 {
                crate::flight::trace(40, phys);
                crate::idt::serial_line("[PMM] dec on zero-ref frame");
                crate::idt::serial_hex_line("[PMM] frame phys=", phys);
            }
            return 0;
        }
        match cell.compare_exchange_weak(
            r,
            r - 1,
            core::sync::atomic::Ordering::AcqRel,
            core::sync::atomic::Ordering::Relaxed,
        ) {
            Ok(_) => return r - 1,
            Err(cur) => r = cur,
        }
    }
}

/// Get reference count of a frame.
pub fn get_refcount(phys: PhysAddr) -> u32 {
    let frame = phys as usize / PAGE_SIZE;
    let region = {
        let state = PMM.lock();
        match region_index(&state, frame) {
            Some(index) => state.regions[index],
            None => return 0,
        }
    };
    refcount_cell(&region, frame).load(core::sync::atomic::Ordering::Relaxed)
}

fn align_up(value: u64) -> u64 {
    value.saturating_add(PAGE_SIZE as u64 - 1) & !(PAGE_SIZE as u64 - 1)
}

fn align_down(value: u64) -> u64 {
    value & !(PAGE_SIZE as u64 - 1)
}

fn region_layout(region: BootMemoryRegion) -> Option<(usize, usize, usize)> {
    let raw_end = region.base.checked_add(region.length)?;
    let first = align_up(region.base).max(DYNAMIC_ALLOC_FLOOR_FRAME as u64 * PAGE_SIZE as u64);
    let end = align_down(raw_end);
    if end <= first {
        return None;
    }
    let frames = ((end - first) / PAGE_SIZE as u64).min(usize::MAX as u64) as usize;
    let bitmap_words = (frames + 31) / 32;
    let bitmap_bytes = bitmap_words.checked_mul(core::mem::size_of::<u32>())?;
    let refcount_bytes = frames.checked_mul(core::mem::size_of::<u32>())?;
    let metadata_bytes = align_up(bitmap_bytes.checked_add(refcount_bytes)? as u64) as usize;
    if metadata_bytes as u64 > end - first {
        return None;
    }
    Some((first as usize / PAGE_SIZE, bitmap_words, metadata_bytes))
}

unsafe fn initialise_region(
    region: BootMemoryRegion,
    metadata_addr: usize,
    metadata_in_region: bool,
) -> Option<PmmRegion> {
    let (first_frame, bitmap_words, _) = region_layout(region)?;
    let frame_count = ((align_down(region.base.saturating_add(region.length))
        - first_frame as u64 * PAGE_SIZE as u64)
        / PAGE_SIZE as u64) as usize;
    let bitmap_bytes = bitmap_words * core::mem::size_of::<u32>();
    core::ptr::write_bytes(metadata_addr as *mut u8, 0, bitmap_bytes);
    core::ptr::write_bytes((metadata_addr + bitmap_bytes) as *mut u8, 0, frame_count * core::mem::size_of::<u32>());
    Some(PmmRegion {
        first_frame,
        frame_count,
        bitmap_addr: metadata_addr,
        bitmap_words,
        refcounts_addr: metadata_addr + bitmap_bytes,
        metadata_in_region,
        next_word: 0,
        numa_node: region.numa_node(),
    })
}

fn reserve_region_metadata(state: &mut PmmState, region: PmmRegion) {
    let bytes = region.bitmap_words * core::mem::size_of::<u32>() + region.frame_count * core::mem::size_of::<u32>();
    let frames = (bytes + PAGE_SIZE - 1) / PAGE_SIZE;
    for frame in region.first_frame..region.first_frame + frames {
        mark_used(state, frame);
    }
}

fn install_region(state: &mut PmmState, region: PmmRegion) {
    state.stats.0 += region.frame_count;
    state.stats.1 += region.frame_count;
    state.regions.push(region);
    state.regions.sort_by_key(|region| region.first_frame);
    if region.metadata_in_region {
        reserve_region_metadata(state, region);
    }
}

fn reserve_bootstrap_ranges(state: &mut PmmState, info: &BootInfo) {
    for frame in 0..DYNAMIC_ALLOC_FLOOR_FRAME {
        mark_used(state, frame);
    }
    let k_start = (info.kernel_phys_start as usize) / PAGE_SIZE;
    let k_end = ((info.kernel_phys_end as usize) + PAGE_SIZE - 1) / PAGE_SIZE;
    for frame in k_start..k_end {
        mark_used(state, frame);
    }
    // GOP framebuffer: allocated by UEFI firmware, must never be handed out
    // by PMM (otherwise DMA/console writes corrupt boot-screen memory or land
    // in a frame the allocator believes is free).
    if info.loader_flags & crate::boot_info::BOOT_INFO_FRAMEBUFFER_VALID != 0
        && info.framebuffer_base != 0
        && info.framebuffer_size != 0
    {
        let f_start = info.framebuffer_base as usize / PAGE_SIZE;
        let f_end = ((info.framebuffer_base as usize + info.framebuffer_size as usize)
            + PAGE_SIZE
            - 1)
            / PAGE_SIZE;
        for frame in f_start..f_end {
            mark_used(state, frame);
        }
    }
}

pub fn init(info: &BootInfo) {
    // 注意：本函数只在单线程启动窗口调用。它会**在持 PMM 锁时**从堆分配
    // 区域元数据/Pending Vec（PMM→heap），而运行时堆扩展是 heap→PMM。
    // 两者都是真实依赖，但此窗口无并发、PMM 扩展尚未开启，不会互等；
    // `lockdep::arm_order_graph` 因此在 premap 之后才启用，排除该窗口。
    // 若未来要在运行期复用这里的路径，必须先把分配移到锁外。
    let regions = unsafe { info.memory_regions() };
    // This is the first PMM access, before IRQ delivery and SMP. Explicitly
    // establish both static locks for a relocated PIE image, then use the
    // normal locking path for the remainder of initialization and runtime.
    unsafe {
        PMM.bootstrap_init(|state| {
            // Do not assign here: assignment would first drop a possibly
            // stale Vec header left by firmware-era memory. This is the sole
            // construction point before PMM state becomes observable.
            core::ptr::write(
                state,
                PmmState {
                    regions: Vec::new(),
                    pending_regions: Vec::new(),
                    stats: (0, 0),
                    fq: FrameQueue::empty(),
                },
            );
        });
    }
    let mut state = PMM.lock();
    for region in regions {
        if region.kind != MEMORY_USABLE || region.length == 0 {
            continue;
        }
        let Some(end) = region.base.checked_add(region.length) else {
            continue;
        };
        let early_end = end.min(EARLY_ACCESS_LIMIT);
        if early_end > region.base {
            let early = BootMemoryRegion {
                base: region.base,
                length: early_end - region.base,
                kind: region.kind,
                reserved: region.reserved,
            };
            if let Some((_, bitmap_words, metadata_bytes)) = region_layout(early) {
                let layout = Layout::from_size_align(metadata_bytes, PAGE_SIZE)
                    .expect("invalid early PMM metadata layout");
                let metadata_addr = unsafe { alloc(layout) } as usize;
                if metadata_addr == 0 {
                    panic!("out of bootstrap heap for PMM metadata");
                }
                let active = unsafe { initialise_region(early, metadata_addr, false) }
                    .expect("invalid early PMM region");
                debug_assert_eq!(active.bitmap_words, bitmap_words);
                install_region(&mut state, active);
            }
        }
        if end > EARLY_ACCESS_LIMIT {
            state.pending_regions.push(BootMemoryRegion {
                base: region.base.max(EARLY_ACCESS_LIMIT),
                length: end - region.base.max(EARLY_ACCESS_LIMIT),
                kind: region.kind,
                reserved: region.reserved,
            });
        }
    }
    reserve_bootstrap_ranges(&mut state, info);
    // 记账自检（0005 §12.78）：`stats.1` 必须等于位图里 0 位的个数。启动时
    // 就已经不等 = 某个 reserve 落在了尚未 install 的区域（mark_used 早退）
    // 或区域重叠，后续任一 alloc 都会把计数推向回绕。
    {
        let s = free_run_stats_locked(&state);
        crate::diag::emit(
            crate::diag::Domain::Mm,
            10,
            s.free_frames as u64,
            s.scanned_free as u64,
            s.largest_run as u64,
        );
    }
    // 取证：区域划分（first_frame/frame_count）。alloc_contig 按 region
    // 逐个扫描，如果存在重叠/断裂的区域，同一帧就可能在两个位图里。
    for (i, r) in state.regions.iter().enumerate() {
        if i >= 8 {
            break;
        }
        crate::idt::serial_hex_line("[PMM] region first=", (r.first_frame * PAGE_SIZE) as u64);
        crate::idt::serial_hex_line("[PMM] region frames=", r.frame_count as u64);
    }
    drop(state);
    // 镜像/bss 必须在任何分配之前从**已安装的**区域里剔除（见
    // reserve_kernel_image 的说明）。enable_high_memory 里再兜一次。
    reserve_kernel_image();
    // §6.23：一口气留出 scanout 连续池（此时内存还近乎完整，之后必然碎片化）。
    scanout_arena_init();
    publish_lockfree_snapshot();
}

/// Add all usable memory above the bootstrap identity map after the sparse
/// physical mapper is live. Each region carries its own metadata in that
/// region, so no allocation scales with the highest physical address.
extern "C" {
    static __kti_text_start: u8;
    static _bss_end: u8;
}

/// 把 `[phys, phys+len)` 从 PMM 的空闲位图里剔除（已占用的帧不受影响）。
pub fn reserve_phys_range(phys: u64, len: u64) {
    if len == 0 {
        return;
    }
    let page = PAGE_SIZE as u64;
    let first = (phys / page) as usize;
    let last = ((phys + len + page - 1) / page) as usize;
    // 不分配（这里可能早于堆扩容完成）：直接按下标遍历区域，边遍历边记账。
    let mut state = PMM.lock();
    for i in 0..state.regions.len() {
        let (first_frame, frame_count) = {
            let r = &state.regions[i];
            (r.first_frame, r.frame_count)
        };
        let lo = first_frame.max(first);
        let hi = (first_frame + frame_count).min(last);
        for f in lo..hi {
            mark_used(&mut state, f);
        }
    }
}

/// 内核镜像 + bss 必须从 PMM 排除。
///
/// 加载器只登记**文件映像**（kernel_phys_end），而 .bss 尾巴（GDT/TSS/IST、
/// 入口栈、per-CPU 块、KPTI 共享入口页表……）落在后面，可能仍被标记为
/// "可用"。PMM 把这些帧发给页表/数据 → 内核静态数据被随机覆盖，表现为
/// 随机 RIP 的 #PF/#DF。KPTI 新增静态数组后 bss 越过保留边界，问题暴露。
pub fn reserve_kernel_image() {
    let (boot_start, boot_end) = crate::boot_info::kernel_image();
    let text = (&raw const __kti_text_start) as u64;
    let bss_end = (&raw const _bss_end) as u64;
    let start = if boot_start != 0 { boot_start.min(text) } else { text };
    let end = boot_end.max(bss_end);
    if end <= start {
        return;
    }
    reserve_phys_range(start, end - start);
    crate::diag::emit(crate::diag::Domain::Mm, 0x21, start, end, bss_end);
}

pub fn enable_high_memory() {
    // 启动窗口专用：`install_region` 在持 PMM 锁时 push 到 `regions` Vec，
    // 可能从堆分配（PMM→heap）。见 `init` 上的锁序说明。
    let pending = {
            let mut state = PMM.lock();
        core::mem::take(&mut state.pending_regions)
    };
    for region in pending {
        let (first_frame, _, metadata_bytes) = match region_layout(region) {
            Some(layout) => layout,
            None => continue,
        };
        let metadata_phys = first_frame as u64 * PAGE_SIZE as u64;
        // Map every metadata page before acquiring the PMM lock. Creating a new
        // sparse mapping may allocate low page-table frames through the PMM.
        for offset in (0..metadata_bytes).step_by(PAGE_SIZE) {
            crate::vmm::phys_win(metadata_phys + offset as u64);
        }
        let metadata_addr = crate::vmm::phys_win(metadata_phys) as usize;
        let active = unsafe { initialise_region(region, metadata_addr, true) }
            .expect("invalid high PMM region");
            let mut state = PMM.lock();
        install_region(&mut state, active);
    }
    reserve_kernel_image();
    let state = PMM.lock();
    drop(state);
    publish_lockfree_snapshot();
}

/// 枚举全部管理帧范围 (起始物理地址, 帧数)——供 VMM 启动预映射使用。
/// **先快照后遍历**:回调内允许 pmm 分配(预映射建页表页要用),持锁
/// 执行回调会自死锁。
///
/// 启动窗口专用：快照 `.collect()` 在持 PMM 锁时可能从堆分配
/// （PMM→heap）。运行期不得调用；见 `init` 上的锁序说明。
pub fn for_each_frame_range(mut f: impl FnMut(PhysAddr, usize)) {
    let ranges: Vec<(PhysAddr, usize)> = {
        let state = PMM.lock();
        state
            .regions
            .iter()
            .map(|r| (r.first_frame as PhysAddr * PAGE_SIZE as PhysAddr, r.frame_count))
            .collect()
    };
    for (first_phys, frame_count) in ranges {
        f(first_phys, frame_count);
    }
}

// -----------------------------------------------------------------------
// IRQ 取证只读快照(无锁)。
//
// 周期页表审计运行在 IRQ0 上下文:那里不能拿 PMM 锁——被打断的任务
// 若正持锁分配,IRQ 内自旋即死锁。regions 的结构(范围 + 元数据地址)
// 在 init/enable_high_memory 之后不再变动,发布成只读快照即可安全
// 直读:分配位/引用计数与持锁写者的竞争最多读到瞬态旧值,不影响
// 腐败判定(腐败是持续态,不是单帧瞬态)。
// -----------------------------------------------------------------------
#[derive(Clone, Copy)]
struct LfRegion {
    first_phys: u64,
    frame_count: u64,
    bitmap_addr: usize,
    refcounts_addr: usize,
}

const LF_REGIONS_MAX: usize = 16;
const LF_EMPTY: LfRegion = LfRegion {
    first_phys: 0,
    frame_count: 0,
    bitmap_addr: 0,
    refcounts_addr: 0,
};
static LF_REGIONS: SpinLock<[LfRegion; LF_REGIONS_MAX]> =
    SpinLock::new([LF_EMPTY; LF_REGIONS_MAX]);

/// 把当前 regions 发布进无锁快照。boot 期调用两次:init 末尾与
/// enable_high_memory 末尾(锁序恒为 PMM → LF,读取方只碰 LF)。
pub fn publish_lockfree_snapshot() {
    let state = PMM.lock();
    let mut lf = LF_REGIONS.lock();
    for slot in lf.iter_mut() {
        *slot = LfRegion { first_phys: 0, frame_count: 0, bitmap_addr: 0, refcounts_addr: 0 };
    }
    for (slot, region) in lf.iter_mut().zip(state.regions.iter()) {
        *slot = LfRegion {
            first_phys: region.first_frame as u64 * PAGE_SIZE as u64,
            frame_count: region.frame_count as u64,
            bitmap_addr: region.bitmap_addr,
            refcounts_addr: region.refcounts_addr,
        };
    }
}

#[inline]
fn lf_lookup(phys: u64) -> Option<LfRegion> {
    let lf = LF_REGIONS.try_lock()?;
    lf.iter()
        .find(|r| {
            r.frame_count != 0
                && phys >= r.first_phys
                && phys - r.first_phys < r.frame_count * PAGE_SIZE as u64
        })
        .copied()
}

/// 无锁:帧是否落在 PMM 管理区内(任何 RAM 区域)。
pub fn frame_is_managed_relaxed(phys: u64) -> bool {
    lf_lookup(phys).is_some()
}

/// 无锁:帧分配位(false = 已归还空闲池)。未管理帧返回 true(保守不告警)。
pub fn frame_in_use_relaxed(phys: u64) -> bool {
    match lf_lookup(phys) {
        Some(r) => {
            let frame = ((phys - r.first_phys) / PAGE_SIZE as u64) as usize;
            let (word, bit) = (frame / 32, frame % 32);
            unsafe { *(r.bitmap_addr as *const u32).add(word) & (1u32 << bit) != 0 }
        }
        None => true,
    }
}

/// 无锁:帧引用计数(取证)。未管理帧返回 0。
pub fn get_refcount_relaxed(phys: u64) -> u32 {
    match lf_lookup(phys) {
        Some(r) => {
            let frame = ((phys - r.first_phys) / PAGE_SIZE as u64) as usize;
            unsafe {
                (*(r.refcounts_addr as *const AtomicU32).add(frame))
                    .load(core::sync::atomic::Ordering::Relaxed)
            }
        }
        None => 0,
    }
}
