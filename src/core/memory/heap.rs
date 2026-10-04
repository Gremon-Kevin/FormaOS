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
            while !cur.is_null() {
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
        unsafe {
            // Physical-address prefix (8 bytes) precedes the size/flags header
            // so dealloc can return the whole extent to PMM.
            *(block_addr as *mut u64) = phys;
        }
        let payload_addr = round_up(block_addr + 8 + HEADER, align);
        let header_addr = payload_addr - HEADER;
        let usable = frames * crate::pmm::PAGE_SIZE - (payload_addr - block_addr);
        unsafe {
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
            // address lives in the 8-byte prefix before the size/flags header.
            let phys = unsafe { *(ptr as *const u64).sub(2) };
            let frames = ((flags >> 16) & 0xFFFF) as usize;
            if frames != 0 {
                crate::pmm::free_frames(phys, frames);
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

unsafe impl GlobalAlloc for LockedHeap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // 大分配打点:≥1MB 的单笔分配逐笔上串口(定位偶发 OOM 的请求方;
        // 频率低,不构成串口流量问题)
        if layout.size() >= 1 << 20 {
            crate::idt::serial_hex_line("[HEAP] big alloc size=", layout.size() as u64);
        }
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
