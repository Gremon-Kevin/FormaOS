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
use crate::println;
use crate::sync::SpinLock;
use alloc::alloc::alloc;
use alloc::vec::Vec;
use core::alloc::Layout;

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
// there is only `alloc_frame` for generic frames.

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

struct PmmState {
    regions: Vec<PmmRegion>,
    pending_regions: Vec<BootMemoryRegion>,
    stats: (usize, usize), // (total_frames, free_frames)
}

static PMM: SpinLock<PmmState> = SpinLock::new(PmmState {
    regions: Vec::new(),
    pending_regions: Vec::new(),
    stats: (0, 0),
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
        state.stats.1 -= 1;
    }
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

/// 持锁状态下直接读帧引用计数(不许再锁 PMM)。
fn frame_refs(state: &PmmState, frame: usize) -> u32 {
    let index = match region_index(state, frame) {
        Some(index) => index,
        None => return 0,
    };
    let region = state.regions[index];
    unsafe { *((region.refcounts_addr as *const u32).add(frame - region.first_frame)) }
}

/// 探测器:发放仍带引用的帧 = 活帧二卖。位图对自由帧是唯一事实源,
/// 引用>0 的帧位图位不可能经 free_frame 清除(会被拒)——除非位图被
/// 外部写穿或复用窗口漏洞。在分配点直接报出帧号+调用点。
/// 在 PMM 锁内格式化调用点，**绝不分配**。
///
/// 曾经这里用 `alloc::format!`：那会在持有 PMM 自旋锁时去拿堆锁，而
/// `heap::alloc` 又会在持有堆锁时调 `pmm::alloc_frames` —— PMM→heap 与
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

/// Allocate one physical frame.  Returns physical address or None.
#[track_caller]
pub fn alloc_frame() -> Option<PhysAddr> {
    alloc_frame_below(PhysAddr::MAX)
}

/// Allocate one frame below an exclusive physical-address limit. DMA users
/// with a 32-bit descriptor format must request this explicitly.
#[track_caller]
pub fn alloc_frame_below(limit: PhysAddr) -> Option<PhysAddr> {
    let caller = core::panic::Location::caller();
    let mut state = PMM.lock();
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
    crate::oom::note_alloc_failure(1);
    None
}

/// Allocate `n` contiguous frames (used for kernel stacks).
#[track_caller]
pub fn alloc_frames(n: usize) -> Option<PhysAddr> {
    alloc_frames_on_node(n, None)
}

/// Allocate contiguous frames from a requested NUMA node. `None` retains the
/// historic first-available policy; `Some(node)` never silently falls back.
#[track_caller]
pub fn alloc_frames_on_node(n: usize, node: Option<u8>) -> Option<PhysAddr> {
    if n == 0 {
        return None;
    }
    let caller = core::panic::Location::caller();
    let mut state = PMM.lock();
    for region_index in 0..state.regions.len() {
        let region = state.regions[region_index];
        if node.is_some() && node != Some(region.numa_node) { continue; }
        let mut start = 0usize;
        let mut count = 0usize;
        for offset in 0..region.frame_count {
            let frame = region.first_frame + offset;
            if !is_used(&state, frame) {
                if count == 0 {
                    start = frame;
                }
                count += 1;
                if count == n {
                    for f in start..start + n {
                        mark_used(&mut state, f);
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
    crate::oom::note_alloc_failure(n);
    None
}

/// Allocate `n` physically-contiguous 2-MiB units with a 2-MiB-aligned base.
/// This is intentionally separate from `alloc_frames`: a contiguous but
/// unaligned run cannot be installed as an x86_64 huge PDE.
#[track_caller]
pub fn alloc_huge_frames(n: usize) -> Option<PhysAddr> {
    alloc_huge_frames_on_node(n, None)
}

/// NUMA-aware 2-MiB allocator. See `alloc_frames_on_node` for node policy.
#[track_caller]
pub fn alloc_huge_frames_on_node(n: usize, node: Option<u8>) -> Option<PhysAddr> {
    let caller = core::panic::Location::caller();
    let frames = n.checked_mul(HUGE_PAGE_FRAMES)?;
    if frames == 0 { return None; }
    let mut state = PMM.lock();
    for region_index in 0..state.regions.len() {
        let region = state.regions[region_index];
        if node.is_some() && node != Some(region.numa_node) { continue; }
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
    crate::oom::note_alloc_failure(frames);
    None
}

/// Allocate `n` contiguous frames below an exclusive physical address limit.
#[track_caller]
pub fn alloc_frames_below(n: usize, limit: PhysAddr) -> Option<PhysAddr> {
    if n == 0 {
        return None;
    }
    let caller = core::panic::Location::caller();
    let mut state = PMM.lock();
    for region_index in 0..state.regions.len() {
        let region = state.regions[region_index];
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
    crate::oom::note_alloc_failure(n);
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
    let refs = unsafe { *((region.refcounts_addr as *const u32).add(frame - region.first_frame)) };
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
    mark_free(&mut state, frame);
}

/// Free `n` contiguous frames starting at physical address `phys`.
/// Pairs with `alloc_frames(n)` (used for kernel stacks).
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
/// 取代"按名字分裂"的一套 API（0005 §12.18.2 第 2 步）。
///
/// 这是唯一入口的骨架：迁移期 `alloc()` 内部暂时调用既有实现，等全部调用点
/// 切换完成后，第 3 步会把 `alloc_frame_below` / `alloc_frames` /
/// `alloc_frames_below` / `alloc_table_frame` **全部删除**（不留转发）。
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
    /// 页表页：分配后 refcount=1，释放必须走页表协议。
    Table,
    /// 分配后清零。
    Zeroed,
}

/// 帧分配的唯一入口（迁移中；名字带 _kind 以避免与 lloc::alloc::alloc 冲突）。
pub fn alloc_kind(kind: FrameKind) -> Option<PhysAddr> {
    match kind {
        FrameKind::Any => alloc_frame(),
        FrameKind::Below(limit) => alloc_frame_below(limit),
        FrameKind::Contig(n) => alloc_frames(n),
        FrameKind::ContigBelow(n, limit) => alloc_frames_below(n, limit),
        FrameKind::Table => alloc_table_frame(),
        FrameKind::Zeroed => {
            let phys = alloc_frame()?;
            crate::vmm::phys_slice_mut(phys, PAGE_SIZE).fill(0);
            Some(phys)
        }
    }
}

#[track_caller]
pub fn alloc_table_frame() -> Option<PhysAddr> {
    let phys = alloc_frame_below(0x4000_0000)?;
    inc_refcount(phys);
    Some(phys)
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

/// 退休一张页表帧（等 2 s 再还 PMM）。
pub fn retire_table_frame(phys: PhysAddr) {
    if phys == 0 {
        return;
    }
    let now = crate::time::now_ns();
    let mut expired = [0u64; 16];
    let mut ne = 0usize;
    {
        let mut g = TABLE_GRAVE.lock();
        // 先把到期项摘出来（free 需要 PMM 锁，不能在本锁内做）
        let mut i = 0;
        while i < g.n {
            if g.ent[i].1 <= now {
                if ne < expired.len() {
                    expired[ne] = g.ent[i].0;
                    ne += 1;
                }
                g.n -= 1;
                g.ent[i] = g.ent[g.n];
            } else {
                i += 1;
            }
        }
        if g.n < g.ent.len() {
            let n = g.n;
            g.ent[n] = (phys, now.saturating_add(2_000_000_000));
            g.n = n + 1;
        } else if ne < expired.len() {
            expired[ne] = phys;
            ne += 1;
        }
    }
    for p in expired.iter().take(ne) {
        free_table_frame(*p);
    }
}/// Track live page-table pages (clone +1, free -1) to detect fork/exec table leaks.
pub fn count_table_page(delta: isize) {
    TABLE_PAGES.fetch_add(delta, core::sync::atomic::Ordering::Relaxed);
}

// -----------------------------------------------------------------------
// 内核栈帧标记表
//
// 内核栈用 alloc_frames 直接拿连续帧、不参与 refcount（COW 用的是另一套），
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

pub fn kstack_guard_ok(phys: u64) -> bool {
    if phys == 0 {
        return true;
    }
    unsafe {
        let p = crate::vmm::phys_win(phys) as *const u64;
        core::ptr::read_volatile(p) == KSTACK_GUARD_MAGIC
            && core::ptr::read_volatile(p.add(1)) == !KSTACK_GUARD_MAGIC
    }
}

pub fn kstack_mark(phys: u64, frames: usize) {    // 同时摘掉这几页的恒等别名：如果残余崩溃的写者是经恒等映射写的，
    // 它会在这里 #PF，RIP 就是写者（见 vmm_kernel::IDENTITY_GUARD）。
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
pub fn frame_in_use(phys: u64) -> bool {
    let state = PMM.lock();
    is_used(&state, (phys / PAGE_SIZE as u64) as usize)
}

pub fn total_kb() -> usize {    let state = PMM.lock();
    state.stats.0 * PAGE_SIZE / 1024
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
    let mut state = PMM.lock();
    let frame = phys as usize / PAGE_SIZE;
    let index = match region_index(&state, frame) {
        Some(index) => index,
        None => return,
    };
    let region = state.regions[index];
    let r = unsafe { &mut *((region.refcounts_addr as *mut u32).add(frame - region.first_frame)) };
    if *r < u32::MAX {
        *r += 1;
    }
}

/// Decrement the reference count of a physical frame.
/// Returns the new refcount.  If 0, the frame should be freed.
pub fn dec_refcount(phys: PhysAddr) -> u32 {
    let mut state = PMM.lock();
    let frame = phys as usize / PAGE_SIZE;
    let index = match region_index(&state, frame) {
        Some(index) => index,
        None => return 0,
    };
    let region = state.regions[index];
    let r = unsafe { &mut *((region.refcounts_addr as *mut u32).add(frame - region.first_frame)) };
    if *r > 0 {
        *r -= 1;
    } else {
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
    }
    *r
}

/// Get reference count of a frame.
pub fn get_refcount(phys: PhysAddr) -> u32 {
    let state = PMM.lock();
    let frame = phys as usize / PAGE_SIZE;
    let index = match region_index(&state, frame) {
        Some(index) => index,
        None => return 0,
    };
    let region = state.regions[index];
    unsafe { *((region.refcounts_addr as *const u32).add(frame - region.first_frame)) }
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
    let total = state.stats.0 * PAGE_SIZE / 1024;
    let free = state.stats.1 * PAGE_SIZE / 1024;
    let frames = state.stats.1;
    drop(state);
    publish_lockfree_snapshot();
    println!(
        "[PMM] {} KiB early, {} KiB free ({} frames)",
        total, free, frames
    );
}

/// Add all usable memory above the bootstrap identity map after the sparse
/// physical mapper is live. Each region carries its own metadata in that
/// region, so no allocation scales with the highest physical address.
pub fn enable_high_memory() {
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
    let state = PMM.lock();
    println!(
        "[PMM] {} KiB total, {} KiB free ({} regions)",
        state.stats.0 * PAGE_SIZE / 1024,
        state.stats.1 * PAGE_SIZE / 1024,
        state.regions.len(),
    );
    drop(state);
    publish_lockfree_snapshot();
}

/// 枚举全部管理帧范围 (起始物理地址, 帧数)——供 VMM 启动预映射使用。
/// **先快照后遍历**:回调内允许 pmm 分配(预映射建页表页要用),持锁
/// 执行回调会自死锁。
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
            unsafe { *(r.refcounts_addr as *const u32).add(frame) }
        }
        None => 0,
    }
}
