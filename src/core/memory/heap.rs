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
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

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

fn round_up(n: usize, align: usize) -> usize {
    (n + align - 1) & !(align - 1)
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
                    unsafe { *prev = node.next; }
                    let ptr = (cur as usize + HEADER) as *mut u8;
                    unsafe {
                        let h = cur as *mut u32;
                        *h = node.size as u32;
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
            return payload_addr as *mut u8;
        }

        if !EXPANSION_ENABLED.load(Ordering::Acquire) {
            return ptr::null_mut();
        }

        // PMM pages are accessed through the permanent physical-memory window.
        // For over-aligned requests we allocate extra frames so we can align
        // the payload within the returned block.
        let frames = (8 + HEADER + align + need + crate::pmm::PAGE_SIZE - 1) / crate::pmm::PAGE_SIZE;
        let (block_addr, phys) = match crate::pmm::alloc_frames(frames) {
            Some(p) => (crate::vmm::phys_win(p) as usize, p),
            None => return ptr::null_mut(),
        };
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

    fn dealloc(&mut self, ptr: *mut u8) {
        if ptr.is_null() {
            return;
        }
        let header = (ptr as usize - HEADER) as *const u32;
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
                crate::pmm::free_frames(phys, frames);
            } else {
                static REPORTED: AtomicBool = AtomicBool::new(false);
                if !REPORTED.swap(true, Ordering::Relaxed) {
                    crate::println!(
                        "[HEAP] corrupt expansion header ptr={:#x} phys={:#x} frames={}",
                        ptr as usize, phys, frames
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
                crate::println!("[HEAP] double free ignored ptr={:#x}", ptr as usize);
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
    crate::println!("[HEAP] Bootstrap heap ready (2 MiB @ {:p})", unsafe {
        (*HEAP_MEM.0.get()).0.as_ptr()
    });
}

/// PMM is now initialized, so allocations beyond the bootstrap BSS can use
/// page-backed extents. This transition is one-way and happens before SMP.
pub fn enable_expansion() {
    EXPANSION_ENABLED.store(true, Ordering::Release);
    crate::println!("[HEAP] Page-backed expansion enabled");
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
    crate::println!("[HEAP] selftest ok (align 8..4096, expansion free)");
}

unsafe impl GlobalAlloc for LockedHeap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        self.0.lock().alloc(layout)
    }
    unsafe fn dealloc(&self, ptr: *mut u8, _layout: Layout) {
        self.0.lock().dealloc(ptr);
    }
}

/// OOM handler — kernel panic
#[alloc_error_handler]
fn alloc_error(layout: Layout) -> ! {
    panic!("kernel OOM: {:?}", layout);
}
