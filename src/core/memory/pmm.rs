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
// `alloc_user_frame` is now a plain alias of `alloc_frame`.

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

/// Allocate one physical frame.  Returns physical address or None.
pub fn alloc_frame() -> Option<PhysAddr> {
    alloc_frame_below(PhysAddr::MAX)
}

/// Allocate one frame below an exclusive physical-address limit. DMA users
/// with a 32-bit descriptor format must request this explicitly.
pub fn alloc_frame_below(limit: PhysAddr) -> Option<PhysAddr> {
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
pub fn alloc_frames(n: usize) -> Option<PhysAddr> {
    alloc_frames_on_node(n, None)
}

/// Allocate contiguous frames from a requested NUMA node. `None` retains the
/// historic first-available policy; `Some(node)` never silently falls back.
pub fn alloc_frames_on_node(n: usize, node: Option<u8>) -> Option<PhysAddr> {
    if n == 0 {
        return None;
    }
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
pub fn alloc_huge_frames(n: usize) -> Option<PhysAddr> {
    alloc_huge_frames_on_node(n, None)
}

/// NUMA-aware 2-MiB allocator. See `alloc_frames_on_node` for node policy.
pub fn alloc_huge_frames_on_node(n: usize, node: Option<u8>) -> Option<PhysAddr> {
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
                return Some((start * PAGE_SIZE) as PhysAddr);
            }
            start = start.checked_add(HUGE_PAGE_FRAMES)?;
        }
    }
    crate::oom::note_alloc_failure(frames);
    None
}

/// Allocate `n` contiguous frames below an exclusive physical address limit.
pub fn alloc_frames_below(n: usize, limit: PhysAddr) -> Option<PhysAddr> {
    if n == 0 {
        return None;
    }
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

/// User-frame allocator.  Under 4-level paging there is no PDE[1] collision,
/// so this is simply an alias of `alloc_frame` (the "user zone" is retired).
#[inline]
pub fn alloc_user_frame() -> Option<PhysAddr> {
    alloc_frame()
}

/// Free a single frame at physical address.
pub fn free_frame(phys: PhysAddr) {
    let mut state = PMM.lock();
    let frame = phys as usize / PAGE_SIZE;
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

static TABLE_PAGES: core::sync::atomic::AtomicIsize = core::sync::atomic::AtomicIsize::new(0);
/// Track live page-table pages (clone +1, free -1) to detect fork/exec table leaks.
pub fn count_table_page(delta: isize) {
    TABLE_PAGES.fetch_add(delta, core::sync::atomic::Ordering::Relaxed);
}

pub fn total_kb() -> usize {
    let state = PMM.lock();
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
