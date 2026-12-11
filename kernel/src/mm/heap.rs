// src/heap.rs — Kernel heap allocator
//
// Provides a global allocator so the kernel can use Box, Vec, String etc.
//
// Implementation: a simple free-list allocator over a fixed 2 MiB BSS region.
//
// The allocator is lock-free (single-CPU, interrupts off during alloc/free via
// the UnsafeCell pattern we use everywhere else). Each allocation is prefixed
// by an 8-byte header containing the block size.
//
// Alignment: all allocations are rounded up to 8-byte alignment.
//
// The heap region is placed in BSS so it's zero-initialised at boot.

use crate::sync::SpinLock;
use core::alloc::{GlobalAlloc, Layout};
use core::cell::UnsafeCell;
use core::ptr;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

// -----------------------------------------------------------------------
// Bootstrap heap region (2 MiB, in BSS)
// -----------------------------------------------------------------------
// This region is required before PMM exists. Once PMM is initialized the
// allocator grows with page-backed extents, so it is not a runtime limit.
const HEAP_SIZE: usize = 2 * 1024 * 1024; // 2 MiB

#[repr(align(8))]
struct HeapMem([u8; HEAP_SIZE]);

struct SyncHeapMem(UnsafeCell<HeapMem>);
unsafe impl Sync for SyncHeapMem {}

static HEAP_MEM: SyncHeapMem = SyncHeapMem(UnsafeCell::new(HeapMem([0u8; HEAP_SIZE])));
static EXPANSION_ENABLED: AtomicBool = AtomicBool::new(false);
static EXPANSION_ALLOCS: AtomicUsize = AtomicUsize::new(0);

// -----------------------------------------------------------------------
// Free-list node (stored inline at the start of each free block)
// -----------------------------------------------------------------------
// Header layout (8 bytes):
//   [size: u32] [flags: u32]  — flags bit 0: 0=free, 1=used
//
// The allocatable payload starts immediately after the header.
// Minimum block size = 8 bytes (room for next pointer when free).

const HEADER: usize = 8;
const ALIGN: usize = 8;
/// Expansion blocks carry an 8-byte physical-address prefix and the
/// EXPANSION_BIT flag in the header. `dealloc` returns them to PMM instead
/// of parking them in the free list, so kernel-heap growth cannot consume
/// physical memory forever.
const EXPANSION_BIT: u32 = 1 << 1;

// -----------------------------------------------------------------------
// KASAN-lite（堆）：redzone + quarantine
//
// 目标是抓 FormaOS 最常见的两类堆错误：
//   * **越界写**：每个块的用户数据之后保留 `REDZONE` 字节图案，free 时
//     校验；越界 1 字节就能定位到分配点（释放点的调用栈 + 块地址）。
//   * **use-after-free**：free 后不立刻回空闲链/杂志，先放进每核 quarantine
//     环；环满/超预算才真正回收。回收前再校验 payload 是否仍是 poison
//     图案 —— 有人在 free 之后写过，就是 UAF 写。
//
// 只用定长数组 + 关中断保护本核槽位，不引入新锁；开销只在分配/释放路径。
// -----------------------------------------------------------------------
/// 用户数据之后预留的 redzone 字节数。
const REDZONE: usize = 16;
const REDZONE_BYTE: u8 = 0xAB;
const POISON_BYTE: u8 = 0xFB;
/// 头 flags 的 quarantine 位：块已 free、但还在 quarantine 环里。
const QUARANTINE_BIT: u32 = 1 << 2;

/// 每核 quarantine 环容量。
const HQ_N: usize = 32;
/// 每核 quarantine 字节预算（4 核合计 ≤128 KiB）。
const HQ_BYTES: usize = 32 * 1024;
/// 只 quarantine 这个尺寸以下的块；更大的交给页后备 extent 的检疫期。
const HQ_MAX_BLOCK: usize = 4096;

#[derive(Clone, Copy)]
struct HeapQEnt {
    ptr: usize,
    user: usize,
    block: usize,
    align: usize,
}

impl HeapQEnt {
    const EMPTY: Self = HeapQEnt {
        ptr: 0,
        user: 0,
        block: 0,
        align: 0,
    };
}

struct HeapQCell {
    ent: [HeapQEnt; HQ_N],
    head: usize,
    len: usize,
    bytes: usize,
}

impl HeapQCell {
    const fn empty() -> Self {
        HeapQCell {
            ent: [HeapQEnt::EMPTY; HQ_N],
            head: 0,
            len: 0,
            bytes: 0,
        }
    }
}

struct HeapQ(UnsafeCell<HeapQCell>);
unsafe impl Sync for HeapQ {}

static HEAP_Q: [HeapQ; crate::gdt::MAX_CPUS] =
    [const { HeapQ(UnsafeCell::new(HeapQCell::empty())) }; crate::gdt::MAX_CPUS];

/// 在环里放一条；放不下时把最老的条目交给调用方去真正释放。
/// 调用方必须已关中断（本核槽位无锁）。
unsafe fn hq_try_push(cpu: usize, e: HeapQEnt) -> Result<(), Option<HeapQEnt>> {
    let q = &mut *HEAP_Q[cpu].0.get();
    if q.len == HQ_N || q.bytes.saturating_add(e.block) > HQ_BYTES {
        if q.len == 0 || e.block > HQ_BYTES {
            return Err(None);
        }
        let old = q.ent[q.head];
        q.head = (q.head + 1) % HQ_N;
        q.len -= 1;
        q.bytes -= old.block;
        return Err(Some(old));
    }
    let tail = (q.head + q.len) % HQ_N;
    q.ent[tail] = e;
    q.len += 1;
    q.bytes += e.block;
    Ok(())
}

#[inline]
fn hq_cpu() -> Option<usize> {
    let cpu = crate::percpu::cpu_id() as usize;
    if cpu < crate::gdt::MAX_CPUS {
        Some(cpu)
    } else {
        None
    }
}

/// 用户数据之后的 redzone 是否完好；坏了就报一次（带偏移）。
unsafe fn check_redzone(ptr: *mut u8, user: usize) -> bool {
    let p = ptr.add(user);
    for off in 0..REDZONE {
        if *p.add(off) != REDZONE_BYTE {
            static N: AtomicU32 = AtomicU32::new(0);
            if N.fetch_add(1, Ordering::Relaxed) < 8 {
                crate::diag::record(
                    crate::diag::Domain::Mm,
                    0x0020,
                    ptr as u64,
                    user as u64,
                    off as u64,
                );
                crate::idt::serial_raw_hex_line("[HEAP] redzone overflow ptr=", ptr as u64);
                crate::idt::serial_raw_hex_line("[HEAP] user_size=", user as u64);
                crate::idt::serial_raw_hex_line("[HEAP] first_bad_off=", off as u64);
            }
            return false;
        }
    }
    true
}

/// 回收前校验 payload 仍是 poison；不是 = free 之后有人写过（UAF 写）。
unsafe fn check_poison(ptr: *mut u8, user: usize) -> bool {
    let mut off = 0usize;
    while off + 8 <= user {
        if *(ptr.add(off) as *const u64) != 0xFBFB_FBFB_FBFB_FBFBu64 {
            break;
        }
        off += 8;
    }
    while off < user {
        if *ptr.add(off) != POISON_BYTE {
            static N: AtomicU32 = AtomicU32::new(0);
            if N.fetch_add(1, Ordering::Relaxed) < 8 {
                crate::diag::record(
                    crate::diag::Domain::Mm,
                    0x0021,
                    ptr as u64,
                    user as u64,
                    off as u64,
                );
                crate::idt::serial_raw_hex_line("[HEAP] UAF write ptr=", ptr as u64);
                crate::idt::serial_raw_hex_line("[HEAP] user_size=", user as u64);
                crate::idt::serial_raw_hex_line("[HEAP] first_bad_off=", off as u64);
            }
            return false;
        }
        off += 1;
    }
    true
}

// -----------------------------------------------------------------------
// 页后备 extent 的**延迟**回收（0005 §12.36.5）
//
// 立即 `free_frames` 的现场：同一 extent 被二次 free（或某条路径仍持有
// 指向它的指针）时，那些帧会被 PMM 再次发出去，随后被别的数据结构复用；
// 崩溃 dump 里"trap 帧的 rip 槽等于内核栈物理基址 / 帧里出现 Thread 字段"
// 就是这个形态。这里改成退休 2 s 再还，并做幂等去重。
// -----------------------------------------------------------------------
const EXTENT_GRAVE_N: usize = 64;
/// (phys, frames, deadline_ns)；deadline 为 0 表示空槽。
static EXTENT_GRAVE: SpinLock<[(u64, u32, u64); EXTENT_GRAVE_N]> =
    SpinLock::new([(0, 0, 0); EXTENT_GRAVE_N]);

// -----------------------------------------------------------------------
// 退休 extent 的**堆内**复用池（0005 §12.56）
//
// 旧策略（§12.50）是"永不归还 PMM"：安全（帧不会再发给内核栈/页表），
// 但每次 free 一个页后备块就漏掉整块（典型 33 帧 = 132 KiB）。256 MiB
// 下启动期 1200+ 次 free 就 OOM。
//
// 新策略：帧**永远不回到 PMM**（保住 §12.50 的安全性），只把 extent 留在
// 本池里；后续堆扩展优先取"够大且已过检疫期"的块。检疫期用于让任何
// use-after-free 的迟到写先结束；取回时清零，避免把旧指针当数据。
// 池满则退回旧的"泄漏"行为，绝不阻塞、不回收。
// -----------------------------------------------------------------------
const EXTENT_POOL_N: usize = 256;
const EXTENT_QUARANTINE_NS: u64 = 1_000_000_000;
/// (phys, frames, ready_at_ns)；phys==0 表示空槽。
static EXTENT_POOL: SpinLock<[(u64, u32, u64); EXTENT_POOL_N]> =
    SpinLock::new([(0, 0, 0); EXTENT_POOL_N]);

/// 插入一块退休 extent。
///
/// 池满时**淘汰最小的条目**，而不是把新块直接漏掉：碎片化时大块才是
/// 稀缺资源（33 帧 heap extent、256 帧内核栈），"先来后到占满 256 槽"
/// 会让池子全被小残块占据，后来真正有用的大块反而在 `pool_insert`
/// 失败时被永久丢弃（256 MiB 样本：累计漏了 928 块 ≈ 120 MiB）。
fn pool_insert(p: &mut [(u64, u32, u64); EXTENT_POOL_N], phys: u64, frames: u32, ready: u64) -> bool {
    for i in 0..EXTENT_POOL_N {
        if p[i].0 == 0 {
            p[i] = (phys, frames, ready);
            return true;
        }
    }
    let mut victim = 0usize;
    for i in 1..EXTENT_POOL_N {
        if (p[i].1, p[i].0) < (p[victim].1, p[victim].0) {
            victim = i;
        }
    }
    if (frames, phys) <= (p[victim].1, p[victim].0) {
        return false;
    }
    // code 7: a = 被淘汰条目帧数, b = 新条目帧数（取证：淘汰是否在做好事）。
    crate::diag::emit(
        crate::diag::Domain::Mm,
        7,
        p[victim].1 as u64,
        frames as u64,
        EXTENT_POOL_N as u64,
    );
    p[victim] = (phys, frames, ready);
    true
}

/// 在池里挑一块 ≥`frames` 的条目（best-fit：最小够用，避免大块被切碎）。
fn pool_pick(
    p: &[(u64, u32, u64)],
    frames: usize,
    now: u64,
    require_ready: bool,
) -> Option<usize> {
    let mut best: Option<usize> = None;
    for i in 0..p.len() {
        let (phys, f, ready) = p[i];
        if phys == 0 || (f as usize) < frames {
            continue;
        }
        if require_ready && now < ready {
            continue;
        }
        best = match best {
            Some(b) if (p[b].1, p[b].0) <= (f, phys) => Some(b),
            _ => Some(i),
        };
    }
    best
}

/// 取一块 ≥frames 的 extent；多余部分按检疫期放回池里。
///
/// 先按"已过检疫期"挑（best-fit）；**一块就绪的都没有时，退而在未过
/// 检疫期的条目里挑同样的 best-fit**。原因（0005 §12.58 的实测）：
/// 一个分配/释放风暴（加载一个 ELF、刷满页缓存就是上千次 128 KiB 块）
/// 整体只持续几百毫秒，**比 1 s 检疫期还短**——风暴期间每次堆扩展都
/// miss 池子、转而向 PMM 要新帧（1025 次 miss ≈ 138 MiB），把系统自己
/// 推到 OOM/碎片化。而 §12.50 的安全性（帧永不回 PMM，不会被再发给
/// 内核栈/页表）**不依赖检疫期**：取回时清零，帧始终留在堆的控制下。
fn extent_pool_take(frames: usize, now: u64) -> Option<(u64, u32)> {
    let page = crate::pmm::PAGE_SIZE as u64;
    let mut p = EXTENT_POOL.lock();
    let (idx, unready) = match pool_pick(&p[..], frames, now, true) {
        Some(i) => (Some(i), false),
        None => (pool_pick(&p[..], frames, now, false), true),
    };
    if let Some(i) = idx {
        if unready {
            // code 8: a = 请求帧数, b = 实际取出的块帧数, c = 未就绪取用次数。
            static UNREADY: AtomicU64 = AtomicU64::new(0);
            let n = UNREADY.fetch_add(1, Ordering::Relaxed);
            if n < 8 || n.is_power_of_two() {
                crate::diag::emit(
                    crate::diag::Domain::Mm,
                    8,
                    frames as u64,
                    p[i].1 as u64,
                    n + 1,
                );
            }
        }
        let (phys, f, _) = p[i];
        p[i] = (0, 0, 0);
        let want = frames as u32;
        if f > want {
            let rem = phys + want as u64 * page;
            let _ = pool_insert(&mut p, rem, f - want, now + EXTENT_QUARANTINE_NS);
        }
        return Some((phys, want));
    }
    // 探针（0005 §12.58）：池非空却取不到 = 唯一会继续"漏帧"的口子。
    // 池满（256 槽）仍 miss 只有两种可能：条目都在检疫期（跨 CPU 时钟/
    // 时间域差异），或者条目全部小于请求（请求被切大）。二者修法不同，
    // 所以把"条目数 / 已就绪数 / 池内最大段 / 已就绪最大段"打出来。
    static MISSES: AtomicU64 = AtomicU64::new(0);
    let miss = MISSES.fetch_add(1, Ordering::Relaxed);
    if miss < 8 || miss.is_power_of_two() {
        let (mut entries, mut ready, mut max_f, mut max_ready_f) = (0u64, 0u64, 0u64, 0u64);
        for i in 0..EXTENT_POOL_N {
            let (phys, f, rd) = p[i];
            if phys == 0 {
                continue;
            }
            entries += 1;
            if f as u64 > max_f {
                max_f = f as u64;
            }
            if now >= rd {
                ready += 1;
                if f as u64 > max_ready_f {
                    max_ready_f = f as u64;
                }
            }
        }
        if entries != 0 {
            // code 5: a = 请求帧数, b = 池内条目, c = 已过检疫期条目。
            crate::diag::emit(crate::diag::Domain::Mm, 5, frames as u64, entries, ready);
            // code 6: a = 池内最大段, b = 已就绪最大段, c = miss 次数。
            crate::diag::emit(crate::diag::Domain::Mm, 6, max_f, max_ready_f, miss + 1);
        }
    }
    None
}

/// 退休一个页后备 extent：**永不归还 PMM**（0005 §12.50）。
///
/// 现场（T CG 写断点，RDI=0x5281010 / RDX=0x300000）：一块 3 MiB 的堆
/// extent 一直"在用"，但它的帧被当空闲又发出去了一次——init 的内核栈
/// （0x52a5000..0x53a5000）就被放进了这块 extent 的区间里，随后堆往
/// extent 里 memcpy 3 MiB，**直接把 init 栈顶的 trap 帧整块盖掉**，
/// 下一次 `ret`/`iretq` 就跳野地址。
///
/// 延迟 2 s 只能把窗口推后，不能消除：只要 extent 被二次 free
/// （或某条路径仍持有它），归还的帧迟早会被重新发出去。extent 只在
/// 堆增长时产生、数量有界（启动期十几块，几 MiB），**泄漏远好于
/// 复用正在使用的内存**。
fn retire_extent(phys: u64, frames: usize) {
    if phys == 0 || frames == 0 {
        return;
    }
    // 帧永不回 PMM；放进堆内复用池。池满时退回旧行为（泄漏，但安全）。
    let now = crate::time::now_ns();
    let pooled = {
        let mut p = EXTENT_POOL.lock();
        pool_insert(&mut p, phys, frames as u32, now + EXTENT_QUARANTINE_NS)
    };
    static LEAKED: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
    if !pooled {
        let n = LEAKED.fetch_add(1, Ordering::Relaxed) + 1;
        if n <= 8 || n % 16 == 0 {
            crate::idt::serial_hex_line("[HEAP] extent retired (pool full, leaked) phys=", phys);
            crate::idt::serial_hex_line("[HEAP] retired count=", n);
        }
    }
}

/// 排空到期的 extent（调度点调用）。现在没有可归还的 extent（见上）。
pub fn drain_extents() {}

/// 立即回收**所有**退休 extent。现在没有可归还的 extent（见上）。
pub fn drain_extents_all() {}

fn round_up(n: usize, align: usize) -> usize {
    (n + align - 1) & !(align - 1)
}

/// 地址 → 物理地址（只做最省的换算，堆的每次 alloc/free 都要用）。
#[inline]
fn phys_of(v: usize) -> u64 {
    let p = v as u64;
    if p >= crate::vmm::PHYS_MAP_BASE {
        p - crate::vmm::PHYS_MAP_BASE
    } else {
        p
    }
}

/// 这个地址是否落在某个内核栈帧里。
///
/// 堆块**永远**不应该落在内核栈上：出现即说明空闲链/块头被写坏（或被
/// 误 free），继续按堆块处理就会把块头 / FreeNode 写进栈里，直接改写
/// 返回地址 —— 现场"高 32 位是小整数"的野跳正是这样来的。
#[inline]
fn in_kstack(v: usize) -> bool {
    crate::pmm::kstack_frame_marked_in(phys_of(v))
}

// -----------------------------------------------------------------------
// Allocator state: just a bump pointer with free-list recycling
//
// We keep a simple best-effort free list:
//   - alloc: scan free list for first-fit; if none, bump NEXT forward
//   - free:  prepend block to free list
// -----------------------------------------------------------------------
struct FreeNode {
    size: usize, // usable bytes (excl. header)
    next: *mut FreeNode,
}

struct KernHeap {
    // base of heap region
    base: usize,
    // bump pointer (offset from base, past the already-used area)
    bump: usize,
    // head of free list
    free_head: *mut FreeNode,
}

impl KernHeap {
    const fn uninit() -> Self {
        KernHeap {
            base: 0,
            bump: 0,
            free_head: ptr::null_mut(),
        }
    }

    fn init(&mut self) {
        self.base = unsafe { (*HEAP_MEM.0.get()).0.as_ptr() as usize };
        self.bump = 0;
        self.free_head = ptr::null_mut();
    }

    fn alloc(&mut self, layout: Layout) -> *mut u8 {
        // Honour the requested alignment (must be at least ALIGN).
        let align = layout.align().max(ALIGN);
        let need = round_up(layout.size().max(core::mem::size_of::<FreeNode>()), align);

        // --- Try free list first (first-fit) ---
        // NOTE: free-list entries are only 8-byte aligned; they cannot satisfy
        // alignments > 8 reliably, so skip the free list for over-aligned requests.
        if align <= ALIGN {
            let mut prev: *mut *mut FreeNode = &mut self.free_head;
            let mut cur = self.free_head;
            // 防御:被破坏的 next(重复释放成环)会让 first-fit 永不返回。
            // 上限远超正常节点数;超限直接放弃空闲链,走 bump/expansion。
            let mut visited = 0usize;
            const MAX_WALK: usize = 1 << 20;
            while !cur.is_null() && visited < MAX_WALK {
                visited += 1;
                let node = unsafe { &mut *cur };
                if node.size >= need {
                    // 空闲链节点落在内核栈上 = 链被写坏：绝不把它当块发出去。
                    if in_kstack(cur as usize) {
                        static N: core::sync::atomic::AtomicU32 =
                            core::sync::atomic::AtomicU32::new(0);
                        if N.fetch_add(1, Ordering::Relaxed) < 8 {
                            crate::idt::serial_hex_line(
                                "[HEAP] freelist node in KSTACK addr=",
                                cur as u64,
                            );
                            crate::idt::serial_hex_line("[HEAP] need=", need as u64);
                        }
                        return ptr::null_mut();
                    }
                    // **切分**（P1 大对象尺寸类的前提）：旧实现整块发出，
                    // 块头 size 记录的是整块，4 KiB 请求可能拿到 64 KiB 块，
                    // 于是"按尺寸类缓存"永远对不上（dealloc 只认精确大小）。
                    // 剩余部分 ≥ 8 字节载荷即可独立成链（FreeNode 占
                    // header 8 + 载荷 8）。
                    let next = node.next;
                    let rest_size = node.size - need - HEADER;
                    let rest = if node.size >= need + HEADER + ALIGN {
                        Some((cur as usize + HEADER + need) as *mut FreeNode)
                    } else {
                        None
                    };
                    unsafe { *prev = match rest { Some(r) => r, None => next }; }
                    if let Some(r) = rest {
                        unsafe {
                            (*r).size = rest_size;
                            (*r).next = next;
                        }
                    }
                    let ptr = (cur as usize + HEADER) as *mut u8;
                    unsafe {
                        let h = cur as *mut u32;
                        *h = if rest.is_some() { need as u32 } else { node.size as u32 };
                        *h.add(1) = 1;
                    }
                    return ptr;
                }
                prev = &mut node.next;
                cur = node.next;
            }
        }

        // --- Bump allocate ---
        // Align the payload (not the header) to the requested alignment.
        // Layout: [header 8 bytes][padding 0..align-8][payload need bytes]
        // We compute where the payload must start, then back-fill the header.
        let base = self.base;
        let bump_start = base + round_up(self.bump, ALIGN);
        // Payload must be at an address ≡ 0 (mod align).
        let payload_addr = round_up(bump_start + HEADER, align);
        let header_addr = payload_addr - HEADER;
        let total = (payload_addr - bump_start) + need;

        if bump_start - base + total <= HEAP_SIZE {
            self.bump = (payload_addr - base) + need;
            unsafe {
                let h = header_addr as *mut u32;
                *h = need as u32;
                *h.add(1) = 1;
            }
            if in_kstack(payload_addr) {
                static N: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
                if N.fetch_add(1, Ordering::Relaxed) < 8 {
                    crate::idt::serial_hex_line("[HEAP] bump block in KSTACK addr=", payload_addr as u64);
                }
            }
            return payload_addr as *mut u8;
        }

        if !EXPANSION_ENABLED.load(Ordering::Acquire) {
            return ptr::null_mut();
        }

        // PMM pages are accessed through the permanent physical-memory window.
        // For over-aligned requests we allocate extra frames so we can align
        // the payload within the returned block.
        let mut frames = (8 + HEADER + align + need + crate::pmm::PAGE_SIZE - 1) / crate::pmm::PAGE_SIZE;
        // 内存压力：extent 退休池里的页先尝试复用（帧永不回 PMM）。
        // 这里在堆锁内，**不能**用 format!/任何分配（会重入死锁）。
        let now = crate::time::now_ns();
        let (block_addr, phys) = if let Some((p, f)) = extent_pool_take(frames, now) {
            // 复用前清零：旧分配可能留下指针/长度，不能当新块的数据。
            let va = crate::vmm::phys_win(p);
            frames = f as usize;
            unsafe {
                core::ptr::write_bytes(va, 0, frames * crate::pmm::PAGE_SIZE);
            }
            (va as usize, p)
        } else {
            let mut got = crate::pmm::alloc_kind(crate::pmm::FrameKind::Contig(frames));
            if got.is_none() {
                crate::dmesg::log(
                    crate::dmesg::LOG_WARN,
                    "[HEAP] expansion alloc failed: retry after pool check",
                );
                drain_extents_all();
                got = crate::pmm::alloc_kind(crate::pmm::FrameKind::Contig(frames));
            }
            match got {
                Some(p) => (crate::vmm::phys_win(p) as usize, p),
                None => return ptr::null_mut(),
            }
        };
        if in_kstack(phys as usize) {
            static N: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
            if N.fetch_add(1, Ordering::Relaxed) < 8 {
                crate::idt::serial_hex_line("[HEAP] extent frame in KSTACK phys=", phys);
            }
            crate::pmm::free_frames(phys, frames);
            return ptr::null_mut();
        }
        EXPANSION_ALLOCS.fetch_add(1, Ordering::Relaxed);
        let payload_addr = round_up(block_addr + 8 + HEADER, align);
        let header_addr = payload_addr - HEADER;
        let usable = frames * crate::pmm::PAGE_SIZE - (payload_addr - block_addr);
        unsafe {
            // 物理地址前缀必须紧贴 size/flags 头(header-8):dealloc 用
            // ptr-16 定位它。align>16 时 payload 会远离 block_addr,旧实现
            // 把前缀写在 block_addr,dealloc 读到的是对齐填充(0) →
            // free_frames(0, n) 直接毒化 PMM 空闲链,后续任意分配
            // (如 RedoxFS add_dir_entry 的排序 Vec)拿到废页/越界指针。
            *((header_addr - 8) as *mut u64) = phys;
            let h = header_addr as *mut u32;
            *h = usable as u32;
            *h.add(1) = 1 | EXPANSION_BIT | ((frames as u32) << 16);
        }
        payload_addr as *mut u8
    }

    #[track_caller]
    fn dealloc(&mut self, ptr: *mut u8) {
        if ptr.is_null() {
            return;
        }
        let header = (ptr as usize - HEADER) as *const u32;
        // **根因防线**（2026-11-10）：不在这里挡，就会把块头写进内核栈。
        //
        // 现场指纹（0005 §12.45.2）：崩溃帧里某些 u64 变成
        // `0x00000002_3c532ab5` / `RBP=0x00000001_00000000` —— **高 32 位是
        // 小整数、低 32 位保持原值**。这正是本文件的块头布局：
        //   `*h = size as u32`（偏移 +0）、`*h.add(1) = 1`（偏移 +4）。
        // 头落在 8 字节槽位的 +4 处时，槽位就变成 `(size << 32) | 旧低半`；
        // size 是 2/4 字节的小分配时，正好得到 0x2_/0x4_ 这种值。
        //
        // 也就是说：**有人 free 了一个不是堆块的指针**（或空闲链里的 next
        // 被写坏指进栈帧），`dealloc` 按栈上的数据当 size/flags，再把
        // FreeNode 写回栈里 —— 直接改写返回地址。
        if in_kstack(ptr as usize) {
            static N: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
            if N.fetch_add(1, Ordering::Relaxed) < 8 {
                crate::idt::serial_hex_line("[HEAP] dealloc of KSTACK pointer ptr=", ptr as u64);
                // 不能在持堆锁时 format!/分配（重入死锁）：只打裸内存。
                // 顺带把这附近的 8 个 qword 打出来：通常能看出这个"堆指针"
                // 原本是什么对象（字符串/栈上局部/结构体）。
                for k in 0..8u64 {
                    let a = (ptr as u64).wrapping_sub(16).wrapping_add(k * 8);
                    let v = unsafe { core::ptr::read_volatile(a as *const u64) };
                    crate::idt::serial_hex_line("[HEAP] kfree mem=", v);
                }
            }
            return; // 绝不把栈地址当堆块处理
        }
        let flags = unsafe { *header.add(1) };
        if flags & EXPANSION_BIT != 0 {
            // Page-backed extent: return the frames to PMM.  The physical
            // address lives in the 8-byte prefix immediately before the
            // size/flags header (alloc writes it at header-8).
            let phys = unsafe { *(ptr as *const u64).sub(2) };
            let frames = ((flags >> 16) & 0xFFFF) as usize;
            // 头被破坏时 free_frames(垃圾) 会毒化 PMM 空闲链,把后续
            // 分配(RedoxFS 的 Vec 等)引到废页。非法头只泄漏本 extent,
            // 并在首次发生时留一条串口取证。
            let page = crate::pmm::PAGE_SIZE as u64;
            let sane = frames != 0
                && phys != 0
                && phys % page == 0
                && phys.checked_add(frames as u64 * page).is_some();
            if sane {
                // 先把 flags 清 0：同一 extent 被二次 free 时会命中上面的
                // `flags & 1 == 0` 检查，不再把已复用的帧还回 PMM。
                unsafe {
                    *(header as *mut u32).add(1) = 0;
                }
                // 延迟 2 s 再还 PMM（见 retire_extent 的现场说明）。
                retire_extent(phys, frames);
            } else {
                static REPORTED: AtomicBool = AtomicBool::new(false);
                if !REPORTED.swap(true, Ordering::Relaxed) {
                    crate::dmesg::log(
                        crate::dmesg::LOG_ERR,
                        "[HEAP] corrupt expansion header (ptr/phys/frames dropped)",
                    );
                }
            }
            return;
        }
        // 已释放块(flags bit0=0)再次释放会往空闲链插重复节点/成环,
        // 之后两次分配拿到同一块 → 两方互相踩内存。只泄漏,不扩大破坏。
        if flags & 1 == 0 {
            static REPORTED: AtomicBool = AtomicBool::new(false);
            if !REPORTED.swap(true, Ordering::Relaxed) {
                crate::dmesg::log(
                    crate::dmesg::LOG_WARN,
                    "[HEAP] double free ignored (ptr dropped, leak to avoid corruption)",
                );
            }
            return;
        }
        let block = header as *mut FreeNode;
        // Read size from header
        let size = unsafe { *header as usize };
        // Prepend to free list
        let node = unsafe { &mut *block };
        node.size = size;
        node.next = self.free_head;
        // Write flags = 0 (free)
        unsafe {
            *(header as *mut u32).add(1) = 0;
        }
        self.free_head = block;
    }
}

// -----------------------------------------------------------------------
// per-CPU slab（L3 / 架构审阅 C3、P1-9c）
//
// 全局 `LockedHeap` 每次分配都要 `cli` + 抢一把自旋锁；启动期 4 个核同时
// 做 fork/exec/VFS 时这把锁是热点。这里给 **小对象**（≤256 B、align ≤ 8）
// 增加 per-CPU 杂志缓存：
//
//   * 命中时只关中断、动本核的单链表，不碰全局锁；
//   * 空/满时按 BATCH 个向全局堆批量进货/退货，全局锁只在批量路径出现；
//   * 大对象、超额对齐、页后备扩展块（EXPANSION_BIT）一律走全局堆，
//     语义与诊断（重复释放/头损坏）完全不变。
//
// 分配出去的块仍由全局堆的 8 字节头记录大小，所以两种来源的块可以自由
// 归还（dealloc 只看头里的 size/flags 决定回杂志还是回全局堆）。
// -----------------------------------------------------------------------
// 快速路径开关：alse = 所有分配/释放都走全局堆（用于二分定位）。
// 快速路径开关。	rue = 小对象走 per-CPU 杂志；alse = 全部走全局堆。
//
// 2026-10-28：功能已实现并通过 hello/fsmod/lockstress/stdthread，但启动期
// 仍有一次 #GP 落在 lloc::string::String::fmt，无法排除是本机制引入的
// 内存破坏。**默认关闭**：先保证正确性，等专门的压力验证（多核并发
// alloc/free + 内存校验）通过后再打开。
const SLAB_ENABLED: bool = true;
const SLAB_MAX: usize = 8192;
const SLAB_CLASSES: usize = 11; // 8,16,32,64,128,256,512,1024,2048,4096,8192
/// 小对象（≤256 B）一次批量进货 16 块、每核最多留 64 块。
const SLAB_BATCH: usize = 16;
const SLAB_MAG_CAP: usize = 64;
/// 大对象（512 B..8 KiB）每核只留很少几块：尺寸类缓存不能把物理内存
/// 长期扣在各核手里（4 块 × 5 类 ≈ 63 KiB/核）。
const LARGE_BATCH: usize = 2;
const LARGE_MAG_CAP: usize = 4;

#[inline]
fn slab_batch(blk: usize) -> usize {
    if blk <= 256 { SLAB_BATCH } else { LARGE_BATCH }
}

#[inline]
fn slab_cap(blk: usize) -> usize {
    if blk <= 256 { SLAB_MAG_CAP } else { LARGE_MAG_CAP }
}

/// 杂志命中率统计（§11.3.2）。全部是 Relaxed 的 per-CPU 计数，热路径上
/// 只是本核缓存行上的一次加，不跨核抢同一行。
///
/// - `hits`：直接从本核杂志拿到的次数（零全局锁）；
/// - `misses`：杂志为空、被迫进货的次数（进货一次批量 `SLAB_BATCH` 块）；
/// - `refills`：实际从全局堆拿到的块数；`returns`：退回全局的块数。
///
/// 命中率 = hits / (hits + misses)。misses 计"事件"而不是"块"，才能和
/// hits 同量纲。
static SLAB_HITS: [[AtomicU64; SLAB_CLASSES]; crate::gdt::MAX_CPUS] =
    [const { [const { AtomicU64::new(0) }; SLAB_CLASSES] }; crate::gdt::MAX_CPUS];
static SLAB_MISSES: [[AtomicU64; SLAB_CLASSES]; crate::gdt::MAX_CPUS] =
    [const { [const { AtomicU64::new(0) }; SLAB_CLASSES] }; crate::gdt::MAX_CPUS];
static SLAB_REFILLS: [[AtomicU64; SLAB_CLASSES]; crate::gdt::MAX_CPUS] =
    [const { [const { AtomicU64::new(0) }; SLAB_CLASSES] }; crate::gdt::MAX_CPUS];
static SLAB_RETURNS: [[AtomicU64; SLAB_CLASSES]; crate::gdt::MAX_CPUS] =
    [const { [const { AtomicU64::new(0) }; SLAB_CLASSES] }; crate::gdt::MAX_CPUS];

/// 每尺寸类的块大小（索引即 class）。
#[inline]
pub fn slab_class_size(i: usize) -> usize {
    let mut blk = ALIGN;
    for _ in 0..i {
        blk <<= 1;
    }
    blk
}

pub const SLAB_CLASS_COUNT: usize = SLAB_CLASSES;

/// 汇总各核的 (hits, misses, refills, returns)，按尺寸类。
pub fn slab_stats() -> [(u64, u64, u64, u64); SLAB_CLASSES] {
    let mut out = [(0u64, 0u64, 0u64, 0u64); SLAB_CLASSES];
    for cpu in 0..crate::gdt::MAX_CPUS {
        for c in 0..SLAB_CLASSES {
            out[c].0 += SLAB_HITS[cpu][c].load(Ordering::Relaxed);
            out[c].1 += SLAB_MISSES[cpu][c].load(Ordering::Relaxed);
            out[c].2 += SLAB_REFILLS[cpu][c].load(Ordering::Relaxed);
            out[c].3 += SLAB_RETURNS[cpu][c].load(Ordering::Relaxed);
        }
    }
    out
}

#[inline]
fn slab_class(size: usize) -> Option<(usize, usize)> {
    // 返回 (class index, 该类块大小)：8/16/32/64/128/256 的 2 的幂。
    let mut blk = ALIGN;
    let mut i = 0;
    while blk < size {
        blk <<= 1;
        i += 1;
    }
    if i >= SLAB_CLASSES {
        None
    } else {
        Some((i, blk))
    }
}

struct SlabMag {
    head: *mut u8,
    len: usize,
}

impl SlabMag {
    const fn empty() -> Self {
        SlabMag {
            head: ptr::null_mut(),
            len: 0,
        }
    }
    #[inline]
    unsafe fn pop(&mut self) -> Option<*mut u8> {
        if self.head.is_null() {
            return None;
        }
        let p = self.head;
        self.head = *(p as *mut *mut u8);
        self.len -= 1;
        Some(p)
    }
    #[inline]
    unsafe fn push(&mut self, p: *mut u8, cap: usize) -> bool {
        if self.len >= cap {
            return false;
        }
        *(p as *mut *mut u8) = self.head;
        self.head = p;
        self.len += 1;
        true
    }
}

struct SlabCell {
    mags: UnsafeCell<[SlabMag; SLAB_CLASSES]>,
}
unsafe impl Sync for SlabCell {}

static SLABS: [SlabCell; crate::gdt::MAX_CPUS] = [const {
    SlabCell {
        mags: UnsafeCell::new([const { SlabMag::empty() }; SLAB_CLASSES]),
    }
}; crate::gdt::MAX_CPUS];

/// 关中断守卫：杂志是 per-CPU 的，但 IRQ 处理器也会分配内存，必须互斥。
struct IrqOff(u64);
impl IrqOff {
    #[inline]
    fn new() -> Self {
        let flags: u64;
        unsafe {
            core::arch::asm!("pushfq", "pop {f}", "cli", f = out(reg) flags);
        }
        IrqOff(flags)
    }
}
impl Drop for IrqOff {
    #[inline]
    fn drop(&mut self) {
        unsafe {
            core::arch::asm!("push {f}", "popfq", f = in(reg) self.0);
        }
    }
}

// -----------------------------------------------------------------------
// Global allocator wrapper
// -----------------------------------------------------------------------
struct LockedHeap(SpinLock<KernHeap>);
unsafe impl Sync for LockedHeap {}

impl LockedHeap {
    fn init(&self) {
        // The bootstrap heap is initialized before IRQ delivery and SMP.
        // Avoid depending on the global lock's prior BSS state at the first
        // PIE entry; all later allocator access goes through `lock`.
        unsafe {
            self.0.bootstrap_init(KernHeap::init);
        }
    }
}

#[global_allocator]
static ALLOCATOR: LockedHeap = LockedHeap(SpinLock::new(KernHeap::uninit()));

/// Must be called once from kernel_main before any heap use.
pub fn init() {
    ALLOCATOR.init();
}

/// PMM is now initialized, so allocations beyond the bootstrap BSS can use
/// page-backed extents. This transition is one-way and happens before SMP.
pub fn enable_expansion() {
    EXPANSION_ENABLED.store(true, Ordering::Release);
}

/// 启动自检:覆盖空闲链复用、bump 与页后备扩展三条路径,以及
/// align>16 的扩展块释放(物理前缀必须紧贴头)。RedoxFS 首次写目录项
/// 会大量分配；扩展块头布局若有误会在这里明确 panic，而不是等到
/// FS 写入时以 #PF 的形式暴露成随机崩溃。
pub fn selftest() {
    for &align in &[8usize, 16, 32, 64, 256, 4096] {
        // 3 MiB 超过 2 MiB bootstrap 区，强制走页后备扩展路径。
        for &size in &[1usize, 24, 260, 4096, 7000, 130 * 1024, 3 * 1024 * 1024] {
            let layout = Layout::from_size_align(size, align).expect("heap selftest layout");
            let p = unsafe { ALLOCATOR.alloc(layout) };
            if p.is_null() {
                panic!("heap selftest: alloc(size={}, align={}) returned null", size, align);
            }
            if (p as usize) % align != 0 {
                panic!("heap selftest: alloc(size={}, align={}) misaligned", size, align);
            }
            unsafe {
                for i in 0..size {
                    p.add(i).write((i as u8) ^ 0xA5);
                }
                for i in 0..size {
                    if p.add(i).read() != (i as u8) ^ 0xA5 {
                        panic!("heap selftest: data mismatch at size={} align={}", size, align);
                    }
                }
                ALLOCATOR.dealloc(p, layout);
            }
        }
    }
}

impl LockedHeap {
    /// 真正把块交回分配器（杂志 / 全局空闲链 / 页后备 extent）。
    /// 这是原来的 `GlobalAlloc::dealloc` 主体；quarantine 到期后才走到这里。
    unsafe fn release_raw(&self, ptr: *mut u8, layout: Layout) {
        // 小对象回本核杂志；头里的 size/flags 是权威（块可能来自批量进货）。
        if SLAB_ENABLED && layout.align() <= ALIGN {
            let h = (ptr as *mut u32).sub(2);
            let size = *h as usize;
            let flags = *h.add(1);
            if size >= ALIGN && size <= SLAB_MAX && flags & 1 == 1 && flags & EXPANSION_BIT == 0 && size & (size - 1) == 0 {
                if let Some((class, blk)) = slab_class(size) {
                    if blk == size {
                        let cpu = crate::percpu::cpu_id() as usize;
                        if cpu < crate::gdt::MAX_CPUS {
                            let _irq = IrqOff::new();
                            let mags = &mut *SLABS[cpu].mags.get();
                            // 杂志满：小对象按批退货（最多 BATCH 个）；大对象
                            // 只把当前这一块还回全局堆，避免一次锁里搬 2 块
                            // 以上的大块、也避免把内存长期扣在本核。
                            if mags[class].push(ptr, slab_cap(blk)) {
                                SLAB_RETURNS[cpu][class].fetch_add(1, Ordering::Relaxed);
                            } else if slab_cap(blk) == SLAB_MAG_CAP {
                                let mut heap = self.0.lock();
                                heap.dealloc(ptr);
                                let mut back = 0u64;
                                for _ in 0..SLAB_BATCH {
                                    match mags[class].pop() {
                                        Some(p) => {
                                            heap.dealloc(p);
                                            back += 1;
                                        }
                                        None => break,
                                    }
                                }
                                SLAB_RETURNS[cpu][class].fetch_add(back, Ordering::Relaxed);
                            } else {
                                self.0.lock().dealloc(ptr);
                            }
                            return;
                        }
                    }
                }
            }
        }
        self.0.lock().dealloc(ptr);
    }

    /// quarantine 到期/被淘汰：清位 → 校验 UAF 写 → 真正回收。
    unsafe fn release_quarantined(&self, e: HeapQEnt) {
        let header = (e.ptr as *mut u32).sub(2);
        let flags = *header.add(1);
        *header.add(1) = flags & !QUARANTINE_BIT;
        // 检疫期内被写：redzone（越界）和 payload（UAF 写）都要查。
        if e.user.saturating_add(REDZONE) <= e.block {
            check_redzone(e.ptr as *mut u8, e.user);
        }
        check_poison(e.ptr as *mut u8, e.user);
        let layout = Layout::from_size_align_unchecked(e.user, e.align);
        self.release_raw(e.ptr as *mut u8, layout);
    }
}

/// 在用户数据之后写上 redzone 图案（块尾至少还有 REDZONE 字节）。
#[inline]
unsafe fn fill_redzone(ptr: *mut u8, user: usize) {
    let block = *(ptr as *const u32).sub(2) as usize;
    if user.saturating_add(REDZONE) <= block {
        core::ptr::write_bytes(ptr.add(user), REDZONE_BYTE, REDZONE);
    }
}

unsafe impl GlobalAlloc for LockedHeap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let user = layout.size();
        // 内部按 `user + REDZONE` 申请：块尾一定留得下 redzone。
        let want = match user.checked_add(REDZONE) {
            Some(w) if w <= (isize::MAX as usize).saturating_sub(layout.align()) => w,
            _ => return core::ptr::null_mut(),
        };
        // 小对象走本核杂志（关中断，无全局锁）。
        if SLAB_ENABLED && layout.align() <= ALIGN {
            if let Some((class, blk)) = slab_class(want.max(ALIGN)) {
                let cpu = crate::percpu::cpu_id() as usize;
                if cpu < crate::gdt::MAX_CPUS {
                    let _irq = IrqOff::new();
                    let mags = &mut *SLABS[cpu].mags.get();
                    let mag = &mut mags[class];
                    if let Some(p) = mag.pop() {
                        SLAB_HITS[cpu][class].fetch_add(1, Ordering::Relaxed);
                        fill_redzone(p, user);
                        return p;
                    }
                    SLAB_MISSES[cpu][class].fetch_add(1, Ordering::Relaxed);
                    // 批量进货：一次拿 BATCH 个，只付一次全局锁。
                    let batch = slab_batch(blk);
                    let l = Layout::from_size_align_unchecked(blk, ALIGN);
                    let mut first: *mut u8 = core::ptr::null_mut();
                    let mut got = 0usize;
                    {
                        let mut heap = self.0.lock();
                        for _ in 0..batch {
                            let p = heap.alloc(l);
                            if p.is_null() {
                                break;
                            }
                            if got == 0 {
                                first = p;
                            } else {
                                mag.push(p, slab_cap(blk));
                            }
                            got += 1;
                        }
                    }
                    if got > 0 {
                        SLAB_REFILLS[cpu][class].fetch_add(got as u64, Ordering::Relaxed);
                        fill_redzone(first, user);
                        return first;
                    }
                }
            }
        }
        let aug = Layout::from_size_align_unchecked(want, layout.align());
        let p = self.0.lock().alloc(aug);
        if !p.is_null() {
            fill_redzone(p, user);
        }
        p
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if ptr.is_null() {
            return;
        }
        let user = layout.size();
        // 与 KernHeap::dealloc 同一条根因防线：脏指针绝不能按堆块处理。
        if in_kstack(ptr as usize) {
            static N: AtomicU32 = AtomicU32::new(0);
            if N.fetch_add(1, Ordering::Relaxed) < 8 {
                crate::idt::serial_raw_hex_line("[HEAP] dealloc of KSTACK pointer ptr=", ptr as u64);
            }
            return;
        }
        let header = (ptr as *mut u32).sub(2);
        let block = *header as usize;
        let flags = *header.add(1);

        // 已在 quarantine 里又 free 一次：直接报，不再入环（否则会重复回收）。
        if flags & QUARANTINE_BIT != 0 {
            static N: AtomicU32 = AtomicU32::new(0);
            if N.fetch_add(1, Ordering::Relaxed) < 8 {
                crate::diag::record(
                    crate::diag::Domain::Mm,
                    0x0022,
                    ptr as u64,
                    user as u64,
                    block as u64,
                );
                crate::idt::serial_raw_hex_line("[HEAP] double free (quarantined) ptr=", ptr as u64);
            }
            return;
        }

        // 头看起来像活动块时才做 redzone / quarantine；否则交给旧路径的
        // double-free / kstack / expansion 检查。
        if flags & 1 == 1 && block >= core::mem::size_of::<FreeNode>() && block <= 64 * 1024 * 1024 {
            if user.saturating_add(REDZONE) <= block {
                check_redzone(ptr, user);
            }
            if SLAB_ENABLED
                && flags & EXPANSION_BIT == 0
                && block <= HQ_MAX_BLOCK
                && user <= HQ_MAX_BLOCK
            {
                // free 之后先 poison：读到的是 0xFB，写到会被回收时抓住。
                core::ptr::write_bytes(ptr, POISON_BYTE, user);
                if let Some(cpu) = hq_cpu() {
                    *header.add(1) = flags | QUARANTINE_BIT;
                    let ent = HeapQEnt {
                        ptr: ptr as usize,
                        user,
                        block,
                        align: layout.align(),
                    };
                    let _irq = IrqOff::new();
                    let mut pending = ent;
                    loop {
                        match hq_try_push(cpu, pending) {
                            Ok(()) => return,
                            Err(Some(victim)) => self.release_quarantined(victim),
                            Err(None) => {
                                // 单块就超过预算：撤销 quarantine 标记，直接回收。
                                *header.add(1) = flags;
                                self.release_raw(ptr, layout);
                                return;
                            }
                        }
                    }
                }
            }
        }
        self.release_raw(ptr, layout);
    }
}

/// 校验一个块的内容是否仍是写入时的图案，返回不匹配字节数。
unsafe fn verify_block(p: *mut u8, size: usize, tag: u8) -> usize {
    let mut bad = 0;
    for i in 0..size {
        if p.add(i).read() != tag ^ (i as u8) {
            bad += 1;
        }
    }
    bad
}

/// 启动期多核分配压力自检开关。
///
/// 默认关：这是诊断设施，每个核 3000 轮分配/释放 + 数据图案校验，在 TCG
/// 下会显著拉长启动（BSP + 每个 AP 各跑一遍）。需要复现 per-CPU 杂志 /
/// 内存破坏问题时再打开。
pub const BOOT_HEAP_STRESS: bool = false;

/// 多核并发分配压力（用于验证 per-CPU 杂志是否破坏内存）。
///
/// 每个上线 CPU 跑一遍：随机大小（8..256 B，覆盖杂志的全部尺寸类）、
/// 随机对齐（8/16/32/64，>8 的走全局堆作对照）、数据图案与块偏移绑定，
/// 每轮随机回收一个旧块并校验一个存活块。任何一次分配拿到别人正在用的
/// 内存都会在图案校验时暴露。
///
/// 结果只打两行，**不匹配即 panic**：这是启动自检，宁可开机失败也不要
/// 带着内存破坏继续跑。
pub fn slab_stress(rounds: usize, cpu: u32) {
    const SLOTS: usize = 24;
    let mut ptrs = [core::ptr::null_mut::<u8>(); SLOTS];
    let mut sizes = [0usize; SLOTS];
    let mut aligns = [8usize; SLOTS];
    let mut tags = [0u8; SLOTS];
    let mut state = 0x9E37_79B9_7F4A_7C15u64 ^ ((cpu as u64) << 32) ^ 0x1234_5678;
    let mut bad = 0usize;
    for _ in 0..rounds {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let pick = (state >> 33) as usize % SLOTS;
        if !ptrs[pick].is_null() {
            unsafe {
                bad += verify_block(ptrs[pick], sizes[pick], tags[pick]);
                let l = Layout::from_size_align_unchecked(sizes[pick], aligns[pick]);
                alloc::alloc::dealloc(ptrs[pick], l);
            }
            ptrs[pick] = core::ptr::null_mut();
        }
        // 一半轮次覆盖小对象（含超额对齐，走全局堆作对照），一半覆盖
        // 大对象尺寸类（512 B..8 KiB，验证新的 per-CPU 大对象杂志）。
        let (size, align) = if ((state >> 7) & 1) == 0 {
            (
                8 + ((state >> 17) as usize % 249),
                [8usize, 8, 8, 16, 32, 64][((state >> 11) as usize) % 6],
            )
        } else {
            const LARGE: [usize; 8] = [300, 512, 700, 1024, 2048, 4096, 5000, 8192];
            (LARGE[((state >> 17) as usize) % LARGE.len()], 8)
        };
        let layout = match Layout::from_size_align(size, align) {
            Ok(l) => l,
            Err(_) => continue,
        };
        let p = unsafe { alloc::alloc::alloc(layout) };
        if p.is_null() {
            crate::dmesg::log(crate::dmesg::LOG_WARN, "[HEAP] stress: allocator returned null");
            return;
        }
        let tag = ((state >> 41) as u8) | 1;
        unsafe {
            for i in 0..size {
                p.add(i).write(tag ^ (i as u8));
            }
        }
        ptrs[pick] = p;
        sizes[pick] = size;
        aligns[pick] = align;
        tags[pick] = tag;
        let chk = (state >> 23) as usize % SLOTS;
        if !ptrs[chk].is_null() {
            unsafe {
                bad += verify_block(ptrs[chk], sizes[chk], tags[chk]);
            }
        }
    }
    for i in 0..SLOTS {
        if ptrs[i].is_null() {
            continue;
        }
        unsafe {
            bad += verify_block(ptrs[i], sizes[i], tags[i]);
            let l = Layout::from_size_align_unchecked(sizes[i], aligns[i]);
            alloc::alloc::dealloc(ptrs[i], l);
        }
    }
    // 启动自检：不匹配即 panic（宁可开机失败也不要带内存破坏继续跑）。
    // 统计明细不再打串口；命中/未命中可经 slab_stats() 按需取。
    if bad != 0 {
        panic!("heap stress: {} corrupted bytes on cpu {}", bad, cpu);
    }
    // 大对象杂志自检（每核一条，只入环）：压力测试显式分配了 512 B..8 KiB
    // 且 align=8，若一次都没命中，说明尺寸类/切分/退还有一处断了——直接
    // 开机失败，别等到运行期悄悄退回全局锁。
    if cpu == 0 {
        let st = slab_stats();
        let mut hits = 0u64;
        let mut misses = 0u64;
        for c in 6..SLAB_CLASSES {
            hits += st[c].0;
            misses += st[c].1;
        }
        crate::diag::record(
            crate::diag::Domain::Mm,
            11,
            hits,
            misses,
            SLAB_CLASSES as u64,
        );
        if hits == 0 {
            panic!(
                "heap stress: large-object magazine never hit (misses={})",
                misses
            );
        }
    }
}

/// OOM handler — kernel panic
#[alloc_error_handler]
fn alloc_error(layout: Layout) -> ! {
    panic!("kernel OOM: {:?}", layout);
}
