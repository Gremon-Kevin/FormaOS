// ipc/shm.rs — 零拷贝共享内存区域
//
// 用法：
//   shm_create(size) → fd (CapObject::ShmRegion(id))
//   shm_map(fd, addr_hint) → user VA（通过 vmm 映射）
//   shm_unmap(fd)
//   shm_close(fd)
//
// 内核分配一段连续物理帧，调用者通过 syscall 333(shm_map) 将其映射到用户地址空间。
//
// 生命周期：`refs` 记 fd 引用，`maps` 记活跃映射数。只有两者都归零才释放物理帧，
// 避免「close 释放帧但映射仍指向已释放物理内存」的 UAF，也避免未映射时误释放。

use crate::sync::SpinLock;
use core::sync::atomic::{AtomicU32, Ordering};
use alloc::vec::Vec;

/// Allocation properties for audio/data-plane shared memory. Physical pages in
/// FormaOS has no pager today, so all PMM-backed regions are non-swappable.
/// `huge_pages` requests 2-MiB physical allocation and huge-PDE mappings.
#[derive(Clone, Copy)]
pub struct ShmAttrs {
    pub unswappable: bool,
    pub huge_pages: bool,
    pub numa_node: u8,
    pub contiguous: bool,
}

impl ShmAttrs {
    pub const fn default_for(size: u64) -> Self {
        let _ = size;
        Self { unswappable: true, huge_pages: false, numa_node: 0, contiguous: true }
    }
    pub const fn from_bits(bits: u32, _size: u64) -> Self {
        Self {
            unswappable: bits & 1 != 0,
            huge_pages: bits & 2 != 0,
            numa_node: ((bits >> 8) & 0xff) as u8,
            contiguous: true,
        }
    }
    pub const fn bits(self) -> u32 {
        (self.unswappable as u32) | ((self.huge_pages as u32) << 1) | ((self.numa_node as u32) << 8) | ((self.contiguous as u32) << 16)
    }
}

pub struct ShmRegion {
    pub id: u32,
    /// Physical base address of the region. 0 for scattered regions (see
    /// `scatter`); only valid when `scatter` is empty.
    pub phys: u64,
    /// Scattered帧表：非空表示该区域不是一段连续物理内存，`phys` 无效，
    /// 第 i 帧在 `scatter[i]`。只在连续分配失败时启用（见 `shm_create_with_attrs`）。
    pub scatter: Vec<u64>,
    /// Size in bytes (rounded up to 4 KiB).
    pub size: u64,
    pub attrs: ShmAttrs,
    /// fd 引用计数。
    pub refs: AtomicU32,
    /// 活跃映射计数。
    pub maps: AtomicU32,
    /// One mapping per process. A descriptor-only unmap syscall needs this
    /// process-qualified address; a single global VA corrupts other processes.
    pub mappings: Vec<ShmMapping>,
    pub used: bool,
}

pub struct ShmMapping {
    pub pid: u32,
    pub va: u64,
}

/// `mappings[].va` 的"映射进行中"哨兵。0 曾是失败值，第二映射者会把它
/// 当成失败立即返回 0；u64::MAX 超出 USER_MAX，可安全区分。
const SHM_VA_IN_PROGRESS: u64 = u64::MAX;

impl ShmRegion {
    const fn empty() -> Self {
        ShmRegion {
            id: 0,
            phys: 0,
            scatter: Vec::new(),
            size: 0,
            attrs: ShmAttrs::default_for(0),
            refs: AtomicU32::new(0),
            maps: AtomicU32::new(0),
            mappings: Vec::new(),
            used: false,
        }
    }
}

const SHM_SHARDS: usize = 8;
static REGION_TABLES: [SpinLock<Vec<ShmRegion>>; SHM_SHARDS] = [
    SpinLock::new(Vec::new()), SpinLock::new(Vec::new()),
    SpinLock::new(Vec::new()), SpinLock::new(Vec::new()),
    SpinLock::new(Vec::new()), SpinLock::new(Vec::new()),
    SpinLock::new(Vec::new()), SpinLock::new(Vec::new()),
];
// 单调递增 shm id：slot 复用但 id 不复用。
static NEXT_SHM_ID: AtomicU32 = AtomicU32::new(1);

fn alloc_shm_id() -> u32 {
    let id = NEXT_SHM_ID.fetch_add(1, Ordering::Relaxed);
    if id == 0 { NEXT_SHM_ID.fetch_add(1, Ordering::Relaxed) } else { id }
}

#[inline]
fn region_table(id: u32) -> &'static SpinLock<Vec<ShmRegion>> {
    &REGION_TABLES[(id as usize) % SHM_SHARDS]
}

/// 在锁内判定是否应释放物理帧。返回待归还的帧清单：
/// `(连续的 phys, frames, 散页表)`——散页表非空时 `phys` 无意义。
/// 必须在持有 REGIONS 锁时调用。
fn shm_try_free(r: &mut ShmRegion) -> Option<(u64, usize, Vec<u64>)> {
    if r.refs.load(Ordering::Relaxed) == 0 && r.maps.load(Ordering::Relaxed) == 0 {
        r.used = false;
        let frames = (r.size / 0x1000) as usize;
        Some((r.phys, frames, core::mem::take(&mut r.scatter)))
    } else {
        None
    }
}

/// The region itself owns one PMM reference per frame. User mappings take
/// additional references; release the ownership references before returning
/// frames to the allocator.
fn shm_free_frames(phys: u64, frames: usize) {
    // §6.23：池内租借的整段连续帧不进通用分配器，只还租借标记。
    if crate::pmm::scanout_arena_owns(phys) {
        for i in 0..frames {
            crate::pmm::dec_refcount(phys + (i * 0x1000) as u64);
        }
        crate::pmm::scanout_arena_free(phys, frames);
        return;
    }
    for i in 0..frames {
        let frame = phys + (i * 0x1000) as u64;
        // 只归还最后一个引用（镜像 vmm_user::unmap_user_pages 的 dec→free）。
        // 无条件 free 会把仍被映射引用的帧交还 PMM（free_frame 会拒绝，
        // 但账面引用会在这里被多减）。
        if crate::pmm::dec_refcount(frame) == 0 {
            crate::pmm::free_frame(frame);
        }
    }
}

/// 归还一整个区域（连续或散页）。散页表非空时按帧表逐帧归还。
fn shm_reclaim(phys: u64, frames: usize, scatter: Vec<u64>) {
    if scatter.is_empty() {
        shm_free_frames(phys, frames);
    } else {
        for frame in scatter {
            if crate::pmm::dec_refcount(frame) == 0 {
                crate::pmm::free_frame(frame);
            }
        }
    }
}

/// 第 `i` 帧的物理地址（连续区域与散页区域统一入口）。
#[inline]
fn region_frame(phys: u64, scatter: &[u64], i: usize) -> u64 {
    if scatter.is_empty() { phys + (i * 0x1000) as u64 } else { scatter[i] }
}

/// 释放一个映射引用；若引用与映射都归零，则归还物理帧。
fn shm_release_map(id: u32, pid: u32) {
    let to_free = {
        let mut g = region_table(id).lock();
        match g.iter_mut().find(|r| r.used && r.id == id) {
            Some(r) => {
                if let Some(index) = r.mappings.iter().position(|m| m.pid == pid) {
                    r.mappings.swap_remove(index);
                    r.maps.fetch_sub(1, Ordering::Relaxed);
                }
                shm_try_free(r)
            }
            None => None,
        }
    };
    if let Some((phys, frames, scatter)) = to_free {
        shm_reclaim(phys, frames, scatter);
    }
}

/// Allocate a shared memory region of `size` bytes. Returns kernel id.
pub fn shm_create(size: u64) -> Option<u32> {
    shm_create_with_attrs(size, ShmAttrs::default_for(size))
}

pub fn shm_create_with_attrs(size: u64, attrs: ShmAttrs) -> Option<u32> {
    if size == 0 || size > 256 * 1024 * 1024 {
        return None; // max 256 MiB
    }
    let huge_frames = crate::pmm::HUGE_PAGE_FRAMES;
    let frames = if attrs.huge_pages {
        ((size as usize + crate::pmm::HUGE_PAGE_SIZE - 1) / crate::pmm::HUGE_PAGE_SIZE) * huge_frames
    } else { ((size + 0xFFF) / 0x1000) as usize };
    // A huge-page request requires both 2-MiB physical alignment and a PDE
    // mapping. Regular regions keep the established 4-KiB path.
    // `phys` 与 `scatter` 一荣俱荣：散页时 `phys == 0`、帧表逐帧记录。
    let (phys, mut scatter): (u64, Vec<u64>) = if attrs.huge_pages {
        let p = crate::pmm::alloc_kind(crate::pmm::FrameKind::HugeOnNode(
            frames / huge_frames,
            attrs.numa_node,
        ))?;
        (p, Vec::new())
    } else {
        // 连续 4-KiB 段的分配带三级回退。现场（2026-12-09，纯 virtio-gpu、
        // 1G 内存）：workbench 首个 1920×1080 帧缓冲（2028 帧 ≈ 8.29MB）拿不到，
        // 而 `[SHM] free frames=0x2f85a / largest run=0x7c9` 说明还有 760MB 空闲、
        // 最大连续段 1993 帧——只差 35 帧，纯碎片化。
        let contiguous =
            crate::pmm::alloc_kind(crate::pmm::FrameKind::ContigOnNode(frames, attrs.numa_node))
                .or_else(|| crate::pmm::alloc_kind(crate::pmm::FrameKind::Contig(frames)))
                .or_else(|| {
                    crate::pmm::alloc_kind(crate::pmm::FrameKind::ContigBelow(frames, 0x1_0000_0000))
                })
                // §6.23：碎片化之后启动期留下的 scanout 连续池是唯一还能
                // 给出整段连续物理的地方（scanout 直挂要求 phys 连续）。
                .or_else(|| crate::pmm::scanout_arena_alloc(frames));
        match contiguous {
            Some(p) => (p, Vec::new()),
            None => {
                // 碎片化回退：逐帧分配，帧表随区域保存。用户态映射本来就是
                // 逐帧 `map_user_frame`，所以对上层的唯一差别是"物理不连续"，
                // 虚拟地址仍然线性，程序无感。
                let (free, largest) = crate::pmm::free_run_summary();
                crate::idt::serial_hex_line("[SHM] contig fail frames=", frames as u64);
                crate::idt::serial_hex_line("[SHM] free frames=", free as u64);
                crate::idt::serial_hex_line("[SHM] largest run frames=", largest as u64);
                let mut list: Vec<u64> = Vec::new();
                if list.try_reserve(frames).is_err() {
                    return None;
                }
                while list.len() < frames {
                    match crate::pmm::alloc_kind(crate::pmm::FrameKind::Any) {
                        Some(p) => list.push(p),
                        None => {
                            for f in list {
                                if crate::pmm::dec_refcount(f) == 0 {
                                    crate::pmm::free_frame(f);
                                }
                            }
                            return None;
                        }
                    }
                }
                crate::idt::serial_hex_line("[SHM] scatter fallback frames=", frames as u64);
                (0, list)
            }
        }
    };
    if scatter.is_empty() {
        for i in 0..frames { crate::pmm::inc_refcount(region_frame(phys, &[], i)); }
    } else {
        for f in 0..frames { crate::pmm::inc_refcount(scatter[f]); }
    }
    let id = alloc_shm_id();
    let mut g = region_table(id).lock();
    if let Some(r) = g.iter_mut().find(|r| !r.used) {
        r.id = id;
        r.phys = phys;
        r.scatter = scatter.clone();
        r.size = (frames as u64) * 0x1000;
        r.attrs = attrs;
        r.refs.store(1, Ordering::Relaxed);
        r.maps.store(0, Ordering::Relaxed);
        r.mappings.clear();
        r.used = true;
        return Some(id);
    }
    if g.try_reserve(1).is_err() {
        drop(g);
        shm_reclaim(phys, frames, scatter);
        return None;
    }
    let mut r = ShmRegion::empty();
    r.id = id;
    r.phys = phys;
    r.scatter = scatter;
    r.size = (frames as u64) * 0x1000;
    r.attrs = attrs;
    r.refs.store(1, Ordering::Relaxed);
    r.maps.store(0, Ordering::Relaxed);
    r.mappings.clear();
    r.used = true;
    g.push(r);
    Some(id)
}

pub fn shm_addref(id: u32) {
    let g = region_table(id).lock();
    if let Some(r) = g.iter().find(|r| r.used && r.id == id) {
        r.refs.fetch_add(1, Ordering::Relaxed);
    }
}

pub fn shm_close(id: u32) {
    let to_free = {
        let mut g = region_table(id).lock();
        match g.iter_mut().find(|r| r.used && r.id == id) {
            Some(r) => {
                // 下溢防护：0 上 fetch_sub 会回绕到 u32::MAX -> 区域与帧永久泄漏。
                if r.refs.load(Ordering::Relaxed) == 0 {
                    None
                } else {
                    r.refs.fetch_sub(1, Ordering::Relaxed);
                    shm_try_free(r)
                }
            }
            None => None,
        }
    };
    if let Some((phys, frames, scatter)) = to_free {
        shm_reclaim(phys, frames, scatter);
    }
}

/// Return (phys_base, size_bytes) for an allocated region.
/// 散页区域的物理基址不成立，返回 0（调用方据此判定"不可直接当 DMA 缓冲"）。
pub fn shm_attrs(id: u32) -> Option<(u64, u64)> {
    let g = region_table(id).lock();
    g.iter()
        .find(|r| r.used && r.id == id)
        .map(|r| (r.phys, r.size))
}

pub fn shm_attrs_extended(id: u32) -> Option<(u64, u64, ShmAttrs)> {
    let g = region_table(id).lock();
    g.iter().find(|r| r.used && r.id == id).map(|r| (r.phys, r.size, r.attrs))
}

/// §6.23：把一块 shm 当作**外部扫描源**时需要的物理信息。
/// 返回 `(连续物理基址, 字节数, 是否散页)`；散页时基址为 0（当前只支持连续，
/// 客户端缓冲走 `SYS_SHM_CREATE` 默认就是连续分配）。
pub fn shm_scanout_phys(id: u32) -> Option<(u64, u64, bool)> {
    let g = region_table(id).lock();
    g.iter()
        .find(|r| r.used && r.id == id)
        .map(|r| (if r.scatter.is_empty() { r.phys } else { 0 }, r.size, !r.scatter.is_empty()))
}

/// Map a ShmRegion into the current process's address space.
/// Returns the user VA on success, or 0 on failure.
///
/// 在锁内先增加 `maps` 计数，再执行映射；映射失败时回退计数。
/// 这样在映射尚未完成时，close 也不会把物理帧释放掉（TOCTOU 修复）。
pub fn shm_map_current(id: u32, addr_hint: u64) -> u64 {
    let pid = crate::sched::current_pid();
    // 已有映射（已完成或正在由另一线程建立）？完成则直接返回 VA；进行中
    // 则短暂等待首个映射者写回（旧实现用 va=0 占位，第二映射者会当成
    // 失败返回 0，用户态看到随机失败）。
    let existing = {
        let mut g = region_table(id).lock();
        match g.iter_mut().find(|r| r.used && r.id == id) {
            Some(r) => {
                if let Some(mapping) = r.mappings.iter().find(|m| m.pid == pid) {
                    Some(mapping.va)
                } else {
                    if r.mappings.try_reserve(1).is_err() { return 0; }
                    r.maps.fetch_add(1, Ordering::Relaxed);
                    // Reserve the process slot before mapping, so close cannot
                    // free the frames between this point and map_user_frame.
                    r.mappings.push(ShmMapping { pid, va: SHM_VA_IN_PROGRESS });
                    None
                }
            }
            None => return 0,
        }
    };
    if let Some(va) = existing {
        if va != SHM_VA_IN_PROGRESS {
            return va;
        }
        // 并发第二映射者：等首个映射完成（有界自旋，失败交给调用方重试）。
        for _ in 0..10_000 {
            unsafe { core::arch::asm!("pause", options(nomem, nostack)); }
            let cur = {
                let g = region_table(id).lock();
                g.iter()
                    .find(|r| r.used && r.id == id)
                    .and_then(|r| r.mappings.iter().find(|m| m.pid == pid).map(|m| m.va))
            };
            match cur {
                Some(v) if v != SHM_VA_IN_PROGRESS => return v,
                Some(_) => continue,
                None => return 0,
            }
        }
        return 0;
    }
    let (phys, size, huge, scatter) = {
        let g = region_table(id).lock();
        match g.iter().find(|r| r.used && r.id == id) {
            Some(r) => (r.phys, r.size, r.attrs.huge_pages, r.scatter.clone()),
            None => {
                shm_release_map(id, pid);
                return 0;
            }
        }
    };
    let procs = crate::process::table_locked();
    let pd = match procs.iter().find(|p| p.pid == pid) {
        Some(p) => p.page_dir,
        None => {
            shm_release_map(id, pid);
            return 0;
        }
    };
    drop(procs);
    let frames = (size / 0x1000) as usize;
    let va = if huge {
        let span = frames.saturating_add(crate::pmm::HUGE_PAGE_FRAMES - 1);
        crate::vmm::find_free_user_range(&pd, addr_hint, span, crate::vmm::USER_MAX)
            .map(|base| (base + (crate::pmm::HUGE_PAGE_SIZE as u64 - 1)) & !(crate::pmm::HUGE_PAGE_SIZE as u64 - 1)).unwrap_or(0)
    } else { crate::vmm::find_free_user_range(&pd, addr_hint, frames, crate::vmm::USER_MAX).unwrap_or(0) };
    if va == 0 {
        shm_release_map(id, pid);
        return 0;
    }
    if huge {
        for offset in (0..frames).step_by(crate::pmm::HUGE_PAGE_FRAMES) {
            if !crate::vmm::map_user_huge_frame(&pd, va + (offset as u64) * 0x1000, phys + (offset as u64) * 0x1000) {
                if offset != 0 { crate::vmm::unmap_user_pages(&pd, va, offset); }
                shm_release_map(id, pid);
                return 0;
            }
        }
    } else {
    // Map each frame individually（散页区域按帧表取物理页）。
    for i in 0..frames {
        let virt = va + (i as u64) * 0x1000;
        let frame = region_frame(phys, &scatter, i);
        if !crate::vmm::map_user_frame(&pd, virt, frame, false) {
            for j in 0..i {
                let v = va + (j as u64) * 0x1000;
                crate::vmm::unmap_user_pages(&pd, v, 1);
            }
            shm_release_map(id, pid);
            return 0;
        }
    }
    }
    // Record the VA for unmap lookup.
    {
        let mut g = region_table(id).lock();
        if let Some(r) = g.iter_mut().find(|r| r.used && r.id == id) {
            if let Some(mapping) = r.mappings.iter_mut().find(|m| m.pid == pid) {
                mapping.va = va;
            }
        }
    }
    va
}

pub fn shm_unmap_current(id: u32) -> bool {
    let (va, size) = {
        let g = region_table(id).lock();
        match g.iter().find(|r| r.used && r.id == id) {
            Some(r) => match r.mappings.iter().find(|m| m.pid == crate::sched::current_pid()) {
                Some(mapping) => (mapping.va, r.size),
                None => return false,
            },
            None => return false,
        }
    };
    if va == 0 || va == SHM_VA_IN_PROGRESS {
        return false;
    }
    let pid = crate::sched::current_pid();
    let procs = crate::process::table_locked();
    let pd = match procs.iter().find(|p| p.pid == pid) {
        Some(p) => p.page_dir,
        None => return false,
    };
    drop(procs);
    let frames = (size / 0x1000) as usize;
    crate::vmm::unmap_user_pages(&pd, va, frames);
    shm_release_map(id, pid);
    true
}

/// Forget mappings belonging to a dying process after its page directory has
/// been torn down.  `free_user_pd` releases the per-PTE PMM references first;
/// this pass releases only the IPC region's mapping lifetime, so a closed
/// descriptor cannot keep a region permanently allocated after process exit.
pub fn shm_release_process_mappings(pid: u32) {
    // reclaim 元素： (连续 phys, frames, 散页表)
    let mut reclaim: Vec<(u64, usize, Vec<u64>)> = Vec::new();
    for table in &REGION_TABLES {
        let mut g = table.lock();
        for region in g.iter_mut().filter(|r| r.used) {
            let before = region.mappings.len();
            region.mappings.retain(|mapping| mapping.pid != pid);
            let released = before - region.mappings.len();
            if released != 0 {
                region.maps.fetch_sub(released as u32, Ordering::Relaxed);
                if let Some(frames) = shm_try_free(region) {
                    reclaim.push(frames);
                }
            }
        }
    }
    for (phys, frames, scatter) in reclaim {
        shm_reclaim(phys, frames, scatter);
    }
}

pub fn init() {
    for table in &REGION_TABLES { table.lock().clear(); }
}

// -----------------------------------------------------------------------
// resize（Phase E）：增长 = 新连续块 + 拷贝 + 释放旧块；缩短 = 释放尾部帧。
// 仅当无活跃映射（maps==0）时允许；已有映射进程需重新 shm_map 才见新尺寸。
// 大页区域不支持（物理约束不同，媒体池用 4KiB 区域即可）。
// -----------------------------------------------------------------------
pub fn shm_resize(id: u32, new_size: u64) -> Result<(), i32> {
    use crate::syscall::{EBADF, EBUSY, EINVAL, ENOMEM};
    let rounded = (new_size + 0xFFF) & !0xFFF;
    if rounded == 0 || rounded > 256 * 1024 * 1024 {
        return Err(EINVAL);
    }

    // H-55：先在不持区域锁（level 5）时读快照并分配（PMM = level 3），
    // 锁内只复核/换指针/拷贝，杜绝 level 5 → level 3 的锁序反转。
    let (old_phys, cur_size, huge, node, scattered) = {
        let g = region_table(id).lock();
        match g.iter().find(|r| r.used && r.id == id) {
            Some(r) => (
                r.phys,
                r.size,
                r.attrs.huge_pages,
                r.attrs.numa_node,
                !r.scatter.is_empty(),
            ),
            None => return Err(EBADF),
        }
    };
    if huge {
        return Err(EINVAL);
    }
    let old_frames = (cur_size / 0x1000) as usize;
    let new_frames = (rounded / 0x1000) as usize;

    // 散页区域（连续分配失败时的回退形态）：增长=尾部追加散帧、缩短=尾部
    // 弹帧，都**不搬内容**（原帧原地保留），比连续块那次"新块+拷贝"更省。
    if scattered {
        if new_frames == old_frames {
            let mut g = region_table(id).lock();
            let r = match g.iter_mut().find(|r| r.used && r.id == id) {
                Some(r) => r,
                None => return Err(EBADF),
            };
            if r.maps.load(Ordering::Relaxed) != 0 {
                return Err(EBUSY);
            }
            r.size = rounded;
            return Ok(());
        }
        if new_frames > old_frames {
            let mut add: Vec<u64> = Vec::new();
            if add.try_reserve(new_frames - old_frames).is_err() {
                return Err(ENOMEM);
            }
            while add.len() < new_frames - old_frames {
                match crate::pmm::alloc_kind(crate::pmm::FrameKind::Any) {
                    Some(p) => {
                        crate::pmm::inc_refcount(p);
                        add.push(p);
                    }
                    None => {
                        for f in add {
                            if crate::pmm::dec_refcount(f) == 0 {
                                crate::pmm::free_frame(f);
                            }
                        }
                        return Err(ENOMEM);
                    }
                }
            }
            let adopted = {
                let mut g = region_table(id).lock();
                match g.iter_mut().find(|r| r.used && r.id == id) {
                    Some(r)
                        if r.maps.load(Ordering::Relaxed) == 0
                            && r.scatter.len() == old_frames
                            && r.size == cur_size =>
                    {
                        r.scatter.extend(add.drain(..));
                        r.size = rounded;
                        true
                    }
                    _ => false,
                }
            };
            if !adopted {
                for f in add {
                    if crate::pmm::dec_refcount(f) == 0 {
                        crate::pmm::free_frame(f);
                    }
                }
                return Err(EBUSY);
            }
            return Ok(());
        }
        let tail = {
            let mut g = region_table(id).lock();
            let r = match g.iter_mut().find(|r| r.used && r.id == id) {
                Some(r) => r,
                None => return Err(EBADF),
            };
            if r.maps.load(Ordering::Relaxed) != 0 {
                return Err(EBUSY);
            }
            if r.scatter.len() != old_frames || r.size != cur_size {
                return Err(EBUSY);
            }
            r.size = rounded;
            r.scatter.split_off(new_frames)
        };
        for f in tail {
            if crate::pmm::dec_refcount(f) == 0 {
                crate::pmm::free_frame(f);
            }
        }
        return Ok(());
    }

    if new_frames == old_frames {
        let mut g = region_table(id).lock();
        let r = match g.iter_mut().find(|r| r.used && r.id == id) {
            Some(r) => r,
            None => return Err(EBADF),
        };
        if r.maps.load(Ordering::Relaxed) != 0 {
            return Err(EBUSY);
        }
        r.size = rounded;
        return Ok(());
    }

    if new_frames > old_frames {
        // 增长：锁外分配新连续块（投机分配；状态变化则归还）。
        let Some(nphys) = crate::pmm::alloc_kind(crate::pmm::FrameKind::ContigOnNode(new_frames, node)) else {
            return Err(ENOMEM);
        };
        // 区域所有权引用先记在新帧上（inc_refcount 会取 PMM 锁，必须在
        // 区域锁之外完成；失败路径用 shm_free_frames 成对 dec→free）。
        for i in 0..new_frames {
            crate::pmm::inc_refcount(nphys + (i * 0x1000) as u64);
        }
        let outcome: Result<(u64, usize), i32> = {
            let mut g = region_table(id).lock();
            match g.iter_mut().find(|r| r.used && r.id == id) {
                Some(r)
                    if r.maps.load(Ordering::Relaxed) == 0
                        && !r.attrs.huge_pages
                        && r.phys == old_phys
                        && r.size == cur_size =>
                {
                    // 拷贝旧内容（纯内存访问，不取任何锁；旧块在本锁内不会被释放）。
                    if old_frames > 0 {
                        unsafe {
                            let src = crate::vmm::phys_ptr::<u8>(r.phys);
                            let dst = crate::vmm::phys_ptr::<u8>(nphys);
                            core::ptr::copy_nonoverlapping(src, dst, (old_frames * 0x1000) as usize);
                        }
                    }
                    let reclaim = (r.phys, old_frames);
                    r.phys = nphys;
                    r.size = rounded;
                    Ok(reclaim)
                }
                // 复核快照：分配期间区域被别的 resize/close 换掉或开始映射。
                Some(_) => Err(EBUSY),
                None => Err(EBADF),
            }
        };
        match outcome {
            Ok(reclaim) => {
                // 锁外归还旧帧（帧释放可能触发 PMM 唤醒等待者）。
                shm_free_frames(reclaim.0, reclaim.1);
                Ok(())
            }
            Err(e) => {
                // 投机分配未被采用：成对 dec→free 归还。
                shm_free_frames(nphys, new_frames);
                Err(e)
            }
        }
    } else {

    // 缩短：释放尾部帧，区域头帧保持不变。
    let reclaim = {
        let mut g = region_table(id).lock();
        let r = match g.iter_mut().find(|r| r.used && r.id == id) {
            Some(r) => r,
            None => return Err(EBADF),
        };
        if r.maps.load(Ordering::Relaxed) != 0 {
            return Err(EBUSY);
        }
        if r.attrs.huge_pages {
            return Err(EINVAL);
        }
        if r.phys != old_phys || r.size != cur_size {
            return Err(EBUSY);
        }
        r.size = rounded;
        (r.phys + rounded, old_frames - new_frames)
    };
    // 锁外归还帧（帧释放可能触发 PMM 唤醒等待者）。
    shm_free_frames(reclaim.0, reclaim.1);
    Ok(())
    }
}

// -----------------------------------------------------------------------
// POSIX 命名共享内存对象（shm_open / shm_unlink）
//
// 名字只存在于核内小表，**不经过文件系统**——文件 unlink-open 在本 VFS 里
// 语义不成立（fd 会随路径失效），所以不能拿文件模拟内存对象。
// 对象本体仍是 `ShmRegion` cap：unlink 只删名字，fd 与既有映射继续有效。
// -----------------------------------------------------------------------

pub const SHM_NAME_MAX: usize = 64;

pub struct ShmNameEntry {
    pub name: Vec<u8>,
    pub id: u32,
    pub mode: u16,
    pub uid: u32,
    pub gid: u32,
}

static SHM_NAMES: SpinLock<Vec<ShmNameEntry>> = SpinLock::new(Vec::new());

/// POSIX 名字：以 '/' 开头，其后不含 '/'，长度 1..=SHM_NAME_MAX。
fn shm_name_ok(name: &[u8]) -> bool {
    name.len() >= 2 && name.len() <= SHM_NAME_MAX && name[0] == b'/' && !name[1..].contains(&b'/')
}

fn shm_perm_ok(entry: &ShmNameEntry, uid: u32, gid: u32, want: u16) -> bool {
    if uid == 0 {
        return true; // root 绕过 DAC（与文件一致）
    }
    let bits = if uid == entry.uid {
        (entry.mode >> 6) & 7
    } else if gid == entry.gid {
        (entry.mode >> 3) & 7
    } else {
        entry.mode & 7
    };
    bits & want == want
}

/// 打开/创建命名对象，返回 `ShmRegion` id（调用方负责分配 cap 并持有引用）。
pub fn shm_open_named(name: &[u8], flags: u32, mode: u16, uid: u32, gid: u32) -> Result<u32, i32> {
    const O_CREAT: u32 = 0o100;
    const O_EXCL: u32 = 0o200;
    const EINVAL: i32 = -22;
    const EEXIST: i32 = -17;
    const ENOENT: i32 = -2;
    const EACCES: i32 = -13;
    const ENOMEM: i32 = -12;

    if !shm_name_ok(name) {
        return Err(EINVAL);
    }
    let create = flags & O_CREAT != 0;
    let excl = flags & O_EXCL != 0;
    {
        let names = SHM_NAMES.lock();
        if let Some(entry) = names.iter().find(|e| e.name == name) {
            if create && excl {
                return Err(EEXIST);
            }
            // 读写：shm_open 一律至少要求读写（POSIX 不允许 O_RDONLY 打开内存对象）
            if !shm_perm_ok(entry, uid, gid, 6) {
                return Err(EACCES);
            }
            let id = entry.id;
            drop(names);
            shm_addref(id);
            return Ok(id);
        }
        if !create {
            return Err(ENOENT);
        }
    }
    // 新建：先给一页占位，实际长度由 ftruncate 决定（POSIX 初值 0）。
    let id = shm_create(0x1000).ok_or(ENOMEM)?;
    // 名字持有一份引用，unlink 只释放这一份（fd/映射继续有效）。
    shm_addref(id);
    let mut names = SHM_NAMES.lock();
    if let Some(entry) = names.iter().find(|e| e.name == name) {
        // 并发创建竞态：采用先到者的对象，归还自己这份。
        let existing = entry.id;
        drop(names);
        shm_close(id);
        if create && excl {
            return Err(EEXIST);
        }
        shm_addref(existing);
        return Ok(existing);
    }
    let mut owned = Vec::new();
    if owned.try_reserve(name.len()).is_err() || names.try_reserve(1).is_err() {
        drop(names);
        shm_close(id);
        return Err(ENOMEM);
    }
    owned.extend_from_slice(name);
    names.push(ShmNameEntry {
        name: owned,
        id,
        mode: mode & 0o777,
        uid,
        gid,
    });
    Ok(id)
}

/// 删除名字。对象本体与已打开的 fd/映射不受影响（正确 unlink-open 语义）。
pub fn shm_unlink_named(name: &[u8], uid: u32, gid: u32) -> i32 {
    const EINVAL: i32 = -22;
    const ENOENT: i32 = -2;
    const EACCES: i32 = -13;
    if !shm_name_ok(name) {
        return EINVAL;
    }
    let mut names = SHM_NAMES.lock();
    let Some(index) = names.iter().position(|e| e.name == name) else {
        return ENOENT;
    };
    if !shm_perm_ok(&names[index], uid, gid, 2) {
        return EACCES;
    }
    let entry = names.remove(index);
    drop(names);
    // 名字持有的一份引用随 unlink 释放；fd/映射仍持有各自的引用。
    shm_close(entry.id);
    0
}

/// 名字表用量（诊断用，不进 ABI）。
pub fn shm_named_count() -> usize {
    SHM_NAMES.lock().len()
}

// -----------------------------------------------------------------------
// 单元回归测试（cargo test — hosted environment only）
// 注：shm_create 依赖 PMM，这里通过直接操作 REGIONS 绕过 PMM 进行纯逻辑测试。
// -----------------------------------------------------------------------
#[cfg(test)]
mod tests {
    use super::*;

    fn reset() { for table in &REGION_TABLES { table.lock().clear(); } }

    /// 直接向 REGIONS 插入一个测试记录，绕过 PMM 依赖。
    fn insert_test_region(id: u32, phys: u64, size: u64) {
        let mut g = region_table(id).lock();
        // 确保槽位足够
        while g.len() < id as usize {
            g.push(ShmRegion::empty());
        }
        let idx = (id - 1) as usize;
        if idx < g.len() {
            let r = &mut g[idx];
            r.id = id;
            r.phys = phys;
            r.scatter.clear();
            r.size = size;
            r.refs.store(1, Ordering::Relaxed);
            r.maps.store(0, Ordering::Relaxed);
            r.used = true;
        } else {
            let mut r = ShmRegion::empty();
            r.id = id;
            r.phys = phys;
            r.size = size;
            r.refs.store(1, Ordering::Relaxed);
            r.maps.store(0, Ordering::Relaxed);
            r.used = true;
            g.push(r);
        }
    }

    #[test]
    fn shm_attrs_returns_correct_values() {
        reset();
        insert_test_region(1, 0x1000_0000, 0x4000);
        let (phys, size) = shm_attrs(1).unwrap();
        assert_eq!(phys, 0x1000_0000);
        assert_eq!(size, 0x4000);
    }

    #[test]
    fn shm_attrs_none_for_unknown_id() {
        reset();
        assert!(shm_attrs(99).is_none());
    }

    #[test]
    fn shm_addref_keeps_alive() {
        reset();
        insert_test_region(1, 0x2000, 0x1000);
        shm_addref(1);  // refs = 2
        // First close decrements to 1 — should NOT mark unused.
        // We can't call shm_close because it calls pmm::free_contiguous.
        // Instead, verify refs counter directly.
        {
            let g = region_table(1).lock();
            let r = g.iter().find(|r| r.used && r.id == 1).unwrap();
            assert_eq!(r.refs.load(Ordering::Relaxed), 2);
        }
        // Simulate one ref drop manually.
        {
            let g = region_table(1).lock();
            let r = g.iter().find(|r| r.used && r.id == 1).unwrap();
            r.refs.fetch_sub(1, Ordering::Relaxed);
        }
        // Still alive.
        assert!(shm_attrs(1).is_some());
    }

    #[test]
    fn shm_unique_ids_via_insert() {
        reset();
        insert_test_region(1, 0x1000, 0x1000);
        insert_test_region(2, 0x2000, 0x2000);
        let (p1, _) = shm_attrs(1).unwrap();
        let (p2, _) = shm_attrs(2).unwrap();
        assert_ne!(p1, p2);
    }
}
