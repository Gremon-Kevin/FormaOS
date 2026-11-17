#![no_std]
#![feature(c_variadic)]
#![feature(naked_functions)]
extern crate alloc;
pub const RTLD_DEFAULT: *mut u8 = core::ptr::null_mut();
pub const RTLD_NEXT: *mut u8 = usize::MAX as *mut u8;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use core::{
    alloc::{GlobalAlloc, Layout},
    arch::asm,
    cell::UnsafeCell,
    panic::PanicInfo,
};
use unwinding::custom_eh_frame_finder::{self, EhFrameFinder, FrameInfo, FrameInfoKind};
// ABI 编号来自独立 crate（阶段一收敛）。
pub(crate) use abi;
const SYS_READ: u64 = abi::SYS_READ as u64;
const SYS_WRITE: u64 = abi::SYS_WRITE as u64;
const SYS_OPEN: u64 = abi::SYS_OPEN as u64;
const SYS_CLOSE: u64 = abi::SYS_CLOSE as u64;
const SYS_GETPID: u64 = abi::SYS_GETPID as u64;
const SYS_MMAP: u64 = abi::SYS_MMAP as u64;
const SYS_MUNMAP: u64 = abi::SYS_MUNMAP as u64;
const PAGE_SIZE: usize = 4096;
extern "C" {
    fn __dynlinker_dlopen(path: *const u8, flags: u64) -> u64;
    fn __dynlinker_dlsym(handle: u64, name: *const u8) -> u64;
    #[cfg(target_arch = "x86_64")]
    fn __dynlinker_dlsym_capture(handle: u64, name: *const u8) -> u64;
    fn __dynlinker_dlclose(handle: u64) -> i32;
    fn __dynlinker_dlerror() -> *const u8;
    fn __dynlinker_dladdr(address: *const u8, info: *mut DlInfo) -> i32;
    fn __dynlinker_dlinfo(handle: u64, request: i32, out: *mut u8) -> i32;
    fn __dynlinker_audit_register(load: u64, unload: u64, bind: u64) -> i32;
}
#[cfg(target_arch = "x86_64")]
core::arch::global_asm!(
    r#"
        .att_syntax prefix
        .text
        .p2align 4
        .global __dynlinker_dlsym_capture
        .type __dynlinker_dlsym_capture,@function
__dynlinker_dlsym_capture:
        # dlsym is a tail jump into this entry, so the caller return address
        # is at 0(%rsp), not behind an intermediate libsystem frame.
        # Tail-call the three-argument loader ABI so the original return frame
        # remains untouched.
        movq 0(%rsp), %rdx
        jmp __dynlinker_dlsym_with_caller
        .size __dynlinker_dlsym_capture, .-__dynlinker_dlsym_capture
        .intel_syntax noprefix
    "#
);
#[cfg(target_arch = "x86_64")]
#[unsafe(naked)]
#[no_mangle]
pub unsafe extern "C" fn dlsym(_handle: *mut u8, _name: *const u8) -> *mut u8 {
    core::arch::naked_asm!("jmp __dynlinker_dlsym_capture");
}
#[cfg(not(target_arch = "x86_64"))]
#[no_mangle]
unsafe extern "C" fn __dynlinker_dlsym_capture(handle: u64, name: *const u8) -> u64 {
    // Other architectures must provide a caller-aware ABI before RTLD_NEXT
    // can be exposed. Keep ordinary dlsym functional without guessing a PC.
    __dynlinker_dlsym(handle, name)
}
#[cfg(not(target_arch = "x86_64"))]
#[no_mangle]
pub unsafe extern "C" fn dlsym(handle: *mut u8, name: *const u8) -> *mut u8 {
    __dynlinker_dlsym(handle as u64, name) as *mut u8
}
#[repr(C)]
pub struct DlInfo {
    pub dli_fname: *const u8,
    pub dli_fbase: *mut u8,
    pub dli_sname: *const u8,
    pub dli_saddr: *mut u8,
}
#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    loop {}
}
#[inline(always)]
unsafe fn syscall0(nr: u64) -> i32 {
    let ret: u64;
    asm!("syscall", inlateout("rax") nr => ret, lateout("rcx") _, lateout("r11") _, options(nostack));
    ret as i32
}
#[inline(always)]
unsafe fn syscall1(nr: u64, a: u64) -> i32 {
    let ret: u64;
    asm!("syscall", inlateout("rax") nr => ret, in("rdi") a, lateout("rcx") _, lateout("r11") _, options(nostack));
    ret as i32
}
#[inline(always)]
unsafe fn syscall2(nr: u64, a: u64, b: u64) -> i32 {
    let ret: u64;
    asm!("syscall", inlateout("rax") nr => ret, in("rdi") a, in("rsi") b, lateout("rcx") _, lateout("r11") _, options(nostack));
    ret as i32
}
#[inline(always)]
unsafe fn syscall3(nr: u64, a: u64, b: u64, c: u64) -> i32 {
    let ret: u64;
    asm!("syscall", inlateout("rax") nr => ret, in("rdi") a, in("rsi") b, in("rdx") c, lateout("rcx") _, lateout("r11") _, options(nostack));
    ret as i32
}
#[inline(always)]
unsafe fn syscall2_raw(nr: u64, a: u64, b: u64) -> u64 {
    let ret: u64;
    asm!("syscall", inlateout("rax") nr => ret, in("rdi") a, in("rsi") b, lateout("rcx") _, lateout("r11") _, options(nostack));
    ret
}
#[inline(always)]
unsafe fn syscall6_raw(nr: u64, a: u64, b: u64, c: u64, d: u64, e: u64, f: u64) -> u64 {
    let ret: u64;
    asm!("syscall", inlateout("rax") nr => ret, in("rdi") a, in("rsi") b, in("rdx") c, in("r10") d, in("r8") e, in("r9") f, lateout("rcx") _, lateout("r11") _, options(nostack));
    ret
}
// 与内核 sys_mm.rs 判定一致的匿名映射位:唯一来源是 api.rs 的
// MAP_ANONYMOUS(0x20)。曾有第二份 MAP_ANONYMOUS_SYS 常量且值不同。
const MAP_ANON: u64 = MAP_ANONYMOUS as u64;
// Keep these in the base shared ABI. `libsystem.so` itself uses memory
// operations, so relying on copies emitted into each executable makes its
// relocations depend on non-exported compiler-builtins symbols.
#[inline(never)]
#[no_mangle]
pub unsafe extern "C" fn memcpy(dst: *mut u8, src: *const u8, len: usize) -> *mut u8 {
    for index in 0..len {
        core::ptr::write_volatile(dst.add(index), core::ptr::read_volatile(src.add(index)));
    }
    dst
}
#[inline(never)]
#[no_mangle]
pub unsafe extern "C" fn memmove(dst: *mut u8, src: *const u8, len: usize) -> *mut u8 {
    if (dst as usize) <= (src as usize) || (dst as usize) >= (src as usize).saturating_add(len) {
        return memcpy(dst, src, len);
    }
    for index in (0..len).rev() {
        core::ptr::write_volatile(dst.add(index), core::ptr::read_volatile(src.add(index)));
    }
    dst
}
#[inline(never)]
#[no_mangle]
pub unsafe extern "C" fn memset(dst: *mut u8, value: i32, len: usize) -> *mut u8 {
    for index in 0..len {
        core::ptr::write_volatile(dst.add(index), value as u8);
    }
    dst
}
// ---------------------------------------------------------------------------
// Dynamic heap allocator
//
// Small allocations (size <= SMALL_MAX, alignment <= 16) are carved from
// mmap-backed arena blocks and recycled through per-size-class free lists, so
// steady-state allocation performs no syscall at all. Large or over-aligned
// allocations still own a dedicated mmap mapping. Both paths carry the same
// 32-byte header immediately before the payload, which lets free() identify
// the owner regardless of which independently linked module allocated it.
// ---------------------------------------------------------------------------
const HEADER_SIZE: usize = 32;
const ARENA_BLOCK: usize = 1 << 20; // 1 MiB mapped at a time
const SMALL_MAX: usize = 2048;
const SMALL_ALIGN_MAX: usize = 16;
const MAGIC_LARGE: u64 = 0x464f524d_41414c4c; // "FORM AALL"
const MAGIC_SMALL: u64 = 0x464f524d_534d4c4c; // "FORM SMLL"
/// 已归还的小块:magic 换成它,再次 free 时可以直接拒绝(不重复入链)。
/// 存量修复:此前已释放块的 magic 仍为 MAGIC_SMALL,双重释放会把同一个
/// 节点插进空闲链表两次 → 链表成环,两个活跃分配拿到同一块内存。
const MAGIC_SMALL_FREE: u64 = 0x464f524d_53465245; // "FORM SFRE"

#[repr(C, align(16))]
struct BlockHeader {
    magic: u64,
    requested: u64, // user requested size
    arg0: u64,      // large: mmap base address; small: size-class index
    arg1: u64,      // large: mmap length;       small: class payload capacity
}

#[inline]
fn align_up(value: usize, alignment: usize) -> Option<usize> {
    value
        .checked_add(alignment - 1)
        .map(|value| value & !(alignment - 1))
}

// Payload capacity for each size class. Every value is a multiple of 16.
const CLASSES: [usize; 19] = [
    16, 32, 48, 64, 80, 96, 128, 160, 192, 256, 320, 384, 512, 640, 768, 1024, 1280, 1536, 2048,
];

struct FreeNode {
    next: *mut FreeNode,
}

struct HeapState {
    free_lists: [*mut FreeNode; CLASSES.len()],
    cursor: usize,
    end: usize,
}
unsafe impl Sync for HeapState {}
// UnsafeCell itself is always !Sync; wrap it in a newtype whose Sync safety
// is provided by HEAP_LOCK.
struct Heap(UnsafeCell<HeapState>);
unsafe impl Sync for Heap {}
impl HeapState {
    const fn new() -> Self {
        Self {
            free_lists: [core::ptr::null_mut(); CLASSES.len()],
            cursor: 0,
            end: 0,
        }
    }
}

static HEAP_LOCK: AtomicBool = AtomicBool::new(false);
static HEAP: Heap = Heap(UnsafeCell::new(HeapState::new()));

#[inline(always)]
unsafe fn heap_lock() {
    while HEAP_LOCK
        .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        core::hint::spin_loop();
    }
}
#[inline(always)]
unsafe fn heap_unlock() {
    HEAP_LOCK.store(false, Ordering::Release);
}

// Carve one small cell (header + cap payload) from the current arena block,
// mapping a fresh block first when the current one is exhausted. Caller holds
// HEAP_LOCK. Block bases and cell strides are 16-aligned so the payload (base
// + HEADER_SIZE) is always 16-aligned.
//
// A cell may never straddle a page boundary: free()/realloc() classify a
// pointer as foreign when its offset within a page is < HEADER_SIZE, and a
// straddling cell would place a payload in the first HEADER_SIZE bytes of
// the next page — free() would silently leak it and realloc() would return
// NULL (observed as "memory allocation of 832 bytes failed" in ls once its
// allocation pattern hit such an offset).
unsafe fn arena_cell(cap: usize) -> *mut u8 {
    let heap = &mut *HEAP.0.get();
    let page = PAGE_SIZE;
    let cell = HEADER_SIZE + cap;
    let cursor = heap.cursor;
    let (base, new_cursor, new_end) =
        if cursor == 0 || cursor.checked_add(cell).map_or(true, |next| next > heap.end) {
            let want = ARENA_BLOCK.max(cell + page);
            let mapped = syscall6_raw(
                SYS_MMAP,
                0,
                want as u64,
                3, /*RW*/
                MAP_ANON,
                (-1i64) as u64,
                0,
            ) as usize;
            if (mapped as isize) < 0 || mapped == 0 {
                return core::ptr::null_mut();
            }
            (mapped, mapped + cell, mapped + want)
        } else {
            // Advance past a page boundary when the cell would straddle one;
            // if the skipped remainder no longer fits in the block, map a
            // fresh one instead.
            if cursor % page + cell > page {
                let aligned = (cursor + page) & !(page - 1);
                if aligned.checked_add(cell).map_or(true, |next| next > heap.end) {
                    let want = ARENA_BLOCK.max(cell + page);
                    let mapped = syscall6_raw(
                        SYS_MMAP,
                        0,
                        want as u64,
                        3, /*RW*/
                        MAP_ANON,
                        (-1i64) as u64,
                        0,
                    ) as usize;
                    if (mapped as isize) < 0 || mapped == 0 {
                        return core::ptr::null_mut();
                    }
                    (mapped, mapped + cell, mapped + want)
                } else {
                    (aligned, aligned + cell, heap.end)
                }
            } else {
                (cursor, cursor + cell, heap.end)
            }
        };
    heap.cursor = new_cursor;
    heap.end = new_end;
    let payload = base + HEADER_SIZE;
    let header = (payload - HEADER_SIZE) as *mut BlockHeader;
    *header = BlockHeader {
        magic: MAGIC_SMALL,
        requested: 0,
        arg0: 0,
        arg1: cap as u64,
    };
    payload as *mut u8
}

unsafe fn allocate_small(size: usize) -> *mut u8 {
    let idx = match CLASSES.iter().position(|&cap| cap >= size) {
        Some(idx) => idx,
        None => return core::ptr::null_mut(),
    };
    let cap = CLASSES[idx];
    heap_lock();
    let heap = &mut *HEAP.0.get();
    let mut payload: *mut u8 = heap.free_lists[idx] as *mut u8;
    if !payload.is_null() {
        let node = payload as *mut FreeNode;
        heap.free_lists[idx] = (*node).next;
        // 出链即恢复"在用"magic,double free 才能被 free() 识别。
        let header = (payload as usize - HEADER_SIZE) as *mut BlockHeader;
        (*header).magic = MAGIC_SMALL;
    } else {
        payload = arena_cell(cap);
    }
    heap_unlock();
    if payload.is_null() {
        return core::ptr::null_mut();
    }
    let header = (payload as usize - HEADER_SIZE) as *mut BlockHeader;
    (*header).requested = size as u64;
    (*header).arg0 = idx as u64;
    payload
}

// Large or over-aligned allocation: one dedicated mmap per allocation, header
// parked immediately before an alignment-correct payload (legacy behaviour).
unsafe fn allocate_large(size: usize, alignment: usize) -> *mut u8 {
    if alignment == 0 || !alignment.is_power_of_two() {
        return core::ptr::null_mut();
    }
    let requested = size.max(1);
    // One extra page when the alignment exceeds the page size: the aligned
    // payload would otherwise land at page offset 0 and be classified as a
    // foreign pointer by free()/realloc() (offset < HEADER_SIZE).
    let total = match HEADER_SIZE
        .checked_add(requested)
        .and_then(|value| value.checked_add(alignment - 1))
        .and_then(|value| align_up(value, PAGE_SIZE))
        .and_then(|value| value.checked_add(if alignment > PAGE_SIZE { PAGE_SIZE } else { 0 }))
    {
        Some(value) => value,
        None => return core::ptr::null_mut(),
    };
    let mapping =
        syscall6_raw(SYS_MMAP, 0, total as u64, 3 /*RW*/, MAP_ANON, (-1i64) as u64, 0)
            as *mut u8;
    if (mapping as isize) < 0 || mapping.is_null() {
        return core::ptr::null_mut();
    }
    let mut payload = match align_up(mapping as usize + HEADER_SIZE, alignment) {
        Some(value) => value,
        None => return core::ptr::null_mut(),
    };
    if payload % PAGE_SIZE < HEADER_SIZE {
        payload += PAGE_SIZE;
    }
    let header = (payload - HEADER_SIZE) as *mut BlockHeader;
    *header = BlockHeader {
        magic: MAGIC_LARGE,
        requested: requested as u64,
        arg0: mapping as u64,
        arg1: total as u64,
    };
    payload as *mut u8
}

#[inline]
unsafe fn allocate(size: usize, alignment: usize) -> *mut u8 {
    if alignment.is_power_of_two() && alignment <= SMALL_ALIGN_MAX && size <= SMALL_MAX {
        // A transient VMA collision or exhausted arena must not turn a small
        // allocation into an immediate OOM. Fall back to the same dedicated
        // mapping used by large allocations; this also keeps std's short
        // lived Vec/String allocations independent of arena fragmentation.
        let payload = allocate_small(size.max(1));
        if !payload.is_null() { payload } else { allocate_large(size, alignment) }
    } else {
        allocate_large(size, alignment)
    }
}

struct SystemAllocator;
unsafe impl GlobalAlloc for SystemAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        allocate(layout.size(), layout.align())
    }
    unsafe fn dealloc(&self, ptr: *mut u8, _layout: Layout) {
        free(ptr)
    }
}
#[global_allocator]
static SYSTEM_ALLOCATOR: SystemAllocator = SystemAllocator;

#[no_mangle]
pub extern "C" fn malloc(size: usize) -> *mut u8 {
    unsafe { allocate(size, 16) }
}

#[no_mangle]
pub extern "C" fn free(ptr: *mut u8) {
    if ptr.is_null() {
        return;
    }
    unsafe {
        // Foreign pointers (raw mmap results, stack/global addresses that land
        // at a page boundary) carry no header; never dereference before it.
        if (ptr as usize) & (PAGE_SIZE - 1) < HEADER_SIZE {
            return;
        }
        let header = (ptr as usize - HEADER_SIZE) as *mut BlockHeader;
        match (*header).magic {
            MAGIC_LARGE => {
                // 大块:先废掉 magic,再 munmap;若映射仍可读(典型情况是
                // 重复 free 同一指针,munmap 已把页还掉则读到的是新映射,
                // 无法可靠判定),至少不会二次 unmap 同一个区间。
                (*header).magic = 0;
                let _ = syscall2_raw(SYS_MUNMAP, (*header).arg0, (*header).arg1);
            }
            MAGIC_SMALL => {
                let idx = (*header).arg0 as usize;
                if idx >= CLASSES.len() {
                    return;
                }
                heap_lock();
                // 锁内复核 magic:并发/递归双重释放时只有第一次能入链,
                // 后续一律拒绝(否则空闲链表成环 → 两个活跃分配别名)。
                if (*header).magic != MAGIC_SMALL {
                    heap_unlock();
                    return;
                }
                (*header).magic = MAGIC_SMALL_FREE;
                let heap = &mut *HEAP.0.get();
                let node = ptr as *mut FreeNode;
                (*node).next = heap.free_lists[idx];
                heap.free_lists[idx] = node;
                heap_unlock();
            }
            MAGIC_SMALL_FREE => {
                // 双重释放:静默拒绝(保持 C 语义不 abort,但不再破坏堆)。
                return;
            }
            _ => {}
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn calloc(count: usize, size: usize) -> *mut u8 {
    let total = match count.checked_mul(size) {
        Some(value) => value,
        None => return core::ptr::null_mut(),
    };
    let ptr = malloc(total);
    if !ptr.is_null() {
        core::ptr::write_bytes(ptr, 0, total);
    }
    ptr
}

// FormaOS runtime: libc patch version probe (resolved via -lsystem).
// 2026-10-21 符号统一：原 forma_libc_version_patch 前缀已删。
#[no_mangle]
pub extern "C" fn libc_version_patch() -> u32 {
    189
}

// Shared realloc core. `align` is the alignment the new block must satisfy
// (C realloc always uses 16; Rust passes the original layout alignment).
unsafe fn realloc_aligned(ptr: *mut u8, align: usize, new_size: usize) -> *mut u8 {
    if ptr.is_null() {
        return allocate(new_size, align);
    }
    if new_size == 0 {
        free(ptr);
        return core::ptr::null_mut();
    }
    if (ptr as usize) & (PAGE_SIZE - 1) < HEADER_SIZE {
        return core::ptr::null_mut();
    }
    let header = (ptr as usize - HEADER_SIZE) as *mut BlockHeader;
    if (*header).magic == MAGIC_SMALL
        && align <= SMALL_ALIGN_MAX
        && new_size <= SMALL_MAX
    {
        let idx = (*header).arg0 as usize;
        if idx < CLASSES.len() && new_size <= CLASSES[idx] {
            // Existing cell already has enough capacity: reuse in place.
            (*header).requested = new_size as u64;
            return ptr;
        }
    } else if (*header).magic != MAGIC_SMALL && (*header).magic != MAGIC_LARGE {
        return core::ptr::null_mut();
    }
    let replacement = allocate(new_size, align);
    if replacement.is_null() {
        return core::ptr::null_mut();
    }
    let old_len = (*header).requested as usize;
    core::ptr::copy_nonoverlapping(ptr, replacement, old_len.min(new_size));
    free(ptr);
    replacement
}

#[no_mangle]
pub unsafe extern "C" fn realloc(ptr: *mut u8, size: usize) -> *mut u8 {
    realloc_aligned(ptr, 16, size)
}

// Rust's dynamically linked std shim uses these symbols instead of the C
// allocator entry points. Keep both ABIs on the same Forma allocator so a
// Vec/String allocation is never released through an unrelated runtime.
#[no_mangle]
pub unsafe extern "C" fn __rust_alloc(size: usize, align: usize) -> *mut u8 {
    allocate(size, align)
}

#[no_mangle]
pub unsafe extern "C" fn __rust_alloc_zeroed(size: usize, align: usize) -> *mut u8 {
    let ptr = allocate(size, align);
    if !ptr.is_null() {
        core::ptr::write_bytes(ptr, 0, size);
    }
    ptr
}

#[no_mangle]
pub unsafe extern "C" fn __rust_dealloc(ptr: *mut u8, _size: usize, _align: usize) {
    free(ptr);
}

#[no_mangle]
pub unsafe extern "C" fn __rust_realloc(
    ptr: *mut u8,
    _old_size: usize,
    align: usize,
    new_size: usize,
) -> *mut u8 {
    realloc_aligned(ptr, align, new_size)
}

#[no_mangle]
pub unsafe extern "C" fn aligned_alloc(alignment: usize, size: usize) -> *mut u8 {
    if alignment == 0 || !alignment.is_power_of_two() || size % alignment != 0 {
        return core::ptr::null_mut();
    }
    allocate(size, alignment)
}

#[no_mangle]
pub unsafe extern "C" fn posix_memalign(out: *mut *mut u8, alignment: usize, size: usize) -> i32 {
    if out.is_null() || alignment < core::mem::size_of::<usize>() || !alignment.is_power_of_two() {
        return 22;
    }
    let ptr = allocate(size, alignment);
    if ptr.is_null() {
        return 12;
    }
    *out = ptr;
    0
}
/// Stable FormaOS platform ABI version. This is independent of kernel builds.
#[no_mangle]
pub extern "C" fn system_abi_version() -> u32 {
    1
}
// 2026-10-21 符号精简：原裸 syscall 家族 system_read/forma_sys_write/
// system_open/system_close/system_getpid 全部零调用者(dynrt 有自己的
// 自举 syscall 层)，已删除。控制台写闸 system_write(enable) 见
// impl_x86_64.rs(SYS_SYSTEM_WRITE=743)。
#[no_mangle]
pub unsafe extern "C" fn dlopen(path: *const u8, flags: i32) -> *mut u8 {
    __dynlinker_dlopen(path, flags as u64) as *mut u8
}
#[no_mangle]
pub unsafe extern "C" fn dlclose(handle: *mut u8) -> i32 {
    __dynlinker_dlclose(handle as u64)
}
#[no_mangle]
pub unsafe extern "C" fn dlerror() -> *const u8 {
    __dynlinker_dlerror()
}
#[no_mangle]
pub unsafe extern "C" fn dladdr(address: *const u8, info: *mut DlInfo) -> i32 {
    __dynlinker_dladdr(address, info)
}
#[no_mangle]
pub unsafe extern "C" fn dlinfo(handle: *mut u8, request: i32, out: *mut u8) -> i32 {
    __dynlinker_dlinfo(handle as u64, request, out)
}
#[no_mangle]
pub unsafe extern "C" fn dl_audit_register(
    load: u64, unload: u64, bind: u64,
) -> i32 {
    __dynlinker_audit_register(load, unload, bind)
}
static EH_FRAME_FINDER_READY: AtomicBool = AtomicBool::new(false);
static EH_FRAME_FINDER_LOCK: AtomicBool = AtomicBool::new(false);
/// Small writer-preferring lock for loader-owned process-global registries.
///
/// It deliberately does not sleep: these registries can be reached from the
/// unwinder and teardown paths where no scheduler contract is available. The
/// read side lets exception lookup proceed concurrently with other lookups;
/// writers are never held while invoking user callbacks.
struct RegistryLock<T> {
    writer: AtomicBool,
    readers: AtomicUsize,
    waiting_writers: AtomicUsize,
    values: UnsafeCell<Vec<T>>,
}
unsafe impl<T: Send> Sync for RegistryLock<T> {}
impl<T> RegistryLock<T> {
    const fn new() -> Self {
        Self {
            writer: AtomicBool::new(false),
            readers: AtomicUsize::new(0),
            waiting_writers: AtomicUsize::new(0),
            values: UnsafeCell::new(Vec::new()),
        }
    }
    fn with_read<R>(&self, f: impl FnOnce(&Vec<T>) -> R) -> R {
        loop {
            while self.writer.load(Ordering::Acquire)
                || self.waiting_writers.load(Ordering::Acquire) != 0
            {
                core::hint::spin_loop();
            }
            self.readers.fetch_add(1, Ordering::Acquire);
            if !self.writer.load(Ordering::Acquire)
                && self.waiting_writers.load(Ordering::Acquire) == 0
            {
                let result = unsafe { f(&*self.values.get()) };
                self.readers.fetch_sub(1, Ordering::Release);
                return result;
            }
            self.readers.fetch_sub(1, Ordering::Release);
        }
    }
    fn with_write<R>(&self, f: impl FnOnce(&mut Vec<T>) -> R) -> R {
        self.waiting_writers.fetch_add(1, Ordering::AcqRel);
        while self
            .writer
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            core::hint::spin_loop();
        }
        while self.readers.load(Ordering::Acquire) != 0 {
            core::hint::spin_loop();
        }
        self.waiting_writers.fetch_sub(1, Ordering::Release);
        let result = unsafe { f(&mut *self.values.get()) };
        self.writer.store(false, Ordering::Release);
        result
    }
}
struct EhFrameRegistry;
unsafe impl Sync for EhFrameRegistry {}
// The dynamic loader supplies the mapped image range with each header. This
// keeps a PC lookup confined to its owning image before gimli reads DWARF.
#[repr(C)]
struct EhFrameRegistration {
    header: usize,
    text_start: usize,
    text_end: usize,
}
static EH_FRAME_REGISTRATIONS: RegistryLock<EhFrameRegistration> = RegistryLock::new();
unsafe impl EhFrameFinder for EhFrameRegistry {
    fn find(&self, pc: usize) -> Option<FrameInfo> {
        EH_FRAME_REGISTRATIONS.with_read(|registrations| {
            for registration in registrations.iter().rev() {
                let address = registration.header;
                if address == 0 {
                    continue;
                }
                // gimli validates the header and rejects non-matching PCs. Returning
                // candidates avoids duplicating DWARF parsing in the dynamic loader.
                if pc != 0 {
                    let start = registration.text_start;
                    let end = registration.text_end;
                    if pc >= start && pc < end {
                        let text_base = if start == 0 && end == usize::MAX {
                            None
                        } else {
                            Some(start)
                        };
                        return Some(FrameInfo {
                            text_base,
                            kind: FrameInfoKind::EhFrameHdr(address),
                        });
                    }
                }
            }
            None
        })
    }
}
static EH_FRAME_REGISTRY: EhFrameRegistry = EhFrameRegistry;
fn ensure_eh_frame_finder() {
    if EH_FRAME_FINDER_READY.load(Ordering::Acquire) {
        return;
    }
    while EH_FRAME_FINDER_LOCK
        .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        core::hint::spin_loop();
    }
    if !EH_FRAME_FINDER_READY.load(Ordering::Relaxed) {
        let _ = custom_eh_frame_finder::set_custom_eh_frame_finder(&EH_FRAME_REGISTRY);
        EH_FRAME_FINDER_READY.store(true, Ordering::Release);
    }
    EH_FRAME_FINDER_LOCK.store(false, Ordering::Release);
}
#[inline(never)]
unsafe fn dbg(msg: &[u8]) {
    // 直接走裸 syscall(SYS_WRITE)：forma_sys_write 死包装删除后的内联形态。
    syscall3(SYS_WRITE, 2, msg.as_ptr() as u64, msg.len() as u64);
}
// The loader calls these for every PT_GNU_EH_FRAME mapping. `unwinding`
// performs the DWARF parsing and implements the complete `_Unwind_*` ABI.
#[no_mangle]
pub unsafe extern "C" fn __register_frame(begin: *const u8) {
    __register_frame_range(begin, 0, usize::MAX);
}
/// FormaOS extension used by dynlinker. It preserves the standard
/// `__register_frame` ABI while allowing the DWARF finder to reject headers
/// belonging to another shared object before parsing them.
#[no_mangle]
pub unsafe extern "C" fn __register_frame_range(
    begin: *const u8,
    text_start: usize,
    text_end: usize,
) {
    if begin.is_null() {
        return;
    }
    ensure_eh_frame_finder();
    EH_FRAME_REGISTRATIONS.with_write(|registrations| {
        if let Some(registration) = registrations
            .iter_mut()
            .find(|entry| entry.header == begin as usize)
        {
            registration.text_start = text_start;
            registration.text_end = text_end;
        } else {
            registrations.push(EhFrameRegistration {
                header: begin as usize,
                text_start,
                text_end,
            });
        }
    });
}
#[no_mangle]
pub unsafe extern "C" fn __deregister_frame(begin: *const u8) {
    if begin.is_null() {
        return;
    }
    EH_FRAME_REGISTRATIONS.with_write(|registrations| {
        registrations.retain(|registration| registration.header != begin as usize);
    });
}
// ---------------------------------------------------------------------------
// __cxa_* : Itanium ABI destructor registration. rustc-generated code emits
// calls to these by name with the C ABI, so entry points must use `extern
// "C"` (a Rust ABI keyword, not C code). Entries are owned by a locked,
// dynamically growing registry.
// ---------------------------------------------------------------------------
type AtexitFn = extern "C" fn(*mut u8);
struct AtexitEntry {
    func: AtexitFn,
    arg: usize,
    dso: usize,
    ran: bool,
}
static ATEXIT_ENTRIES: RegistryLock<AtexitEntry> = RegistryLock::new();
static ACTIVE_ATEXIT_CALLBACKS: AtomicUsize = AtomicUsize::new(0);
/// `__dso_handle`: unique non-null address identifying the main image.
/// Callers only take its address; the value is never read.
#[no_mangle]
pub static __dso_handle: u8 = 0;
#[no_mangle]
pub extern "C" fn __cxa_atexit(func: AtexitFn, arg: *mut u8, dso: *mut u8) -> i32 {
    ATEXIT_ENTRIES.with_write(|entries| {
        if entries.try_reserve(1).is_err() {
            return -1;
        }
        entries.push(AtexitEntry {
            func,
            arg: arg as usize,
            dso: dso as usize,
            ran: false,
        });
        0
    })
}
#[no_mangle]
pub extern "C" fn __cxa_thread_atexit_impl(func: AtexitFn, arg: *mut u8, _dso: *mut u8) -> i32 {
    // No per-thread TLS dtor hook yet; register globally and run at exit.
    __cxa_atexit(func, arg, core::ptr::null_mut())
}
#[no_mangle]
pub extern "C" fn __cxa_finalize(dso: *mut u8) {
    loop {
        let entry = ATEXIT_ENTRIES.with_write(|entries| {
            entries
                .iter_mut()
                .rev()
                .find(|entry| !entry.ran && (dso.is_null() || entry.dso == dso as usize))
                .map(|entry| {
                    entry.ran = true;
                    (entry.func, entry.arg as *mut u8)
                })
        });
        match entry {
            Some((func, arg)) => {
                ACTIVE_ATEXIT_CALLBACKS.fetch_add(1, Ordering::AcqRel);
                func(arg);
                ACTIVE_ATEXIT_CALLBACKS.fetch_sub(1, Ordering::Release);
            }
            None => return,
        }
    }
}
#[no_mangle]
pub extern "C" fn __finalize_image(start: usize, end: usize) -> i32 {
    loop {
        let entry = ATEXIT_ENTRIES.with_write(|entries| {
            entries
                .iter_mut()
                .rev()
                .find(|entry| {
                    !entry.ran && (entry.func as usize) >= start && (entry.func as usize) < end
                })
                .map(|entry| {
                    entry.ran = true;
                    (entry.func, entry.arg as *mut u8)
                })
        });
        match entry {
            Some((func, arg)) => {
                ACTIVE_ATEXIT_CALLBACKS.fetch_add(1, Ordering::AcqRel);
                func(arg);
                ACTIVE_ATEXIT_CALLBACKS.fetch_sub(1, Ordering::Release);
            }
            None => break,
        }
    }
    if ACTIVE_ATEXIT_CALLBACKS.load(Ordering::Acquire) != 0 {
        -16
    } else {
        0
    }
}
/// Triggered by the dynlinker's `run_finalizers` at process exit.
extern "C" fn cxa_finalize_all() {
    __cxa_finalize(core::ptr::null_mut());
}
#[used]
#[link_section = ".fini_array"]
static FINI_CXA: extern "C" fn() = cxa_finalize_all;
// ---------------------------------------------------------------------------
// Forma libc surface + syscall/POSIX implementations merged from the legacy
// standalone libc.so. Single-runtime model: every dynamic symbol lives in
// libsystem.so (mirrors macOS libSystem).
// ---------------------------------------------------------------------------
mod api;
pub use api::*;
mod clipboard;
pub mod system;
mod fpm;
mod entry;
pub mod fbconsole;
pub mod font;
mod font_sparse;
mod impl_x86_64;
mod posix;
pub use impl_x86_64::{read, write, open, openat, close, exp, log, fork, vfork, execve, wait4, exit, getpid, getppid, getuid, geteuid, getgid, getegid, kill, sigqueue, shm_open, shm_unlink, mlock, munlock, mlockall, munlockall,
sem_timedwait, sem_getvalue, sem_open, sem_close, sem_unlink, pselect,
aio_read, aio_write, aio_error, aio_return, aio_suspend, aio_cancel, aio_fsync,
mq_open, mq_send, mq_timedsend, mq_receive, mq_timedreceive, mq_notify, mq_unlink, mq_getattr, sigaltstack, sched_setscheduler_sporadic, getcwd, chdir, unlink, rename, mkdir, rmdir, dup, dup2, pipe, pipe2, lseek, ftruncate, fstat, fstatat, stat, fchmod, fchown, brk, mmap, munmap, mprotect, msync, ioctl, select, poll, TIOCGWINSZ, FIONREAD, winsize, clock_gettime, clock_getres, timer_create, timer_settime, timer_delete, nanosleep, sigaction, sigprocmask, sigreturn, getrlimit, setrlimit, getrandom, sysconf, sched_yield, fcntl, arch_prctl, getdents64, set_tid_address, gettid, reboot, clone, prlimit64, access, umask, mkdirat, fchdir, setuid, setgid, seteuid, setegid, setreuid, setregid, setresuid, setresgid, getresuid, getresgid, futex, S_IFMT, S_IFIFO, S_IFCHR, S_IFDIR, S_IFBLK, S_IFREG, S_IFLNK, S_IFSOCK, S_IRWXU, S_IRUSR, S_IWUSR, S_IXUSR, S_IRWXG, S_IRGRP, S_IWGRP, S_IXGRP, S_IRWXO, S_IROTH, S_IWOTH, S_IXOTH, S_ISUID, S_ISGID, S_ISVTX, S_ISDIR, S_ISREG, S_ISLNK, S_ISFIFO, S_ISBLK, S_ISCHR, S_ISSOCK, abort, _exit, opendir, closedir, readdir_r, fdopendir, dirfd, fsync, chmod, chown, lchown, faccessat, fchmodat, fchownat, mkfifo, readlink, realpath, symlink, linkat, unlinkat, utimensat, futimens, pread, pwrite, readv, writev, lstat, setenv, unsetenv, getenv, gethostname, getaddrinfo, freeaddrinfo, gai_strerror, socketpair, socket, connect, bind, listen, accept, send, recv, sendto, recvfrom, shutdown, getsockname, getpeername, getsockopt, setsockopt, strlen, strnlen, strerror_r, waitpid, killpg, setpgid, setsid, setgroups, execvp, getpgrp, getpgid, getsid, tcgetpgrp, tcsetpgrp, vol_mount, vol_umount, vol_scan, vol_name, pointer_poll,
udrv_hid_read, udrv_input_inject, udrv_dbg_print,
devmgr_lookup, devmgr_attach, redoxfs_resize, pty_alloc, pty_query, driver_register, driver_heartbeat, driver_set_state, port_recv_timeout, ns_watch, ns_set_info, shm_resize, kstat, proc_info, proc_env, rtc_read, ns_list_ex, port_create_ex, port_send_ex, signal, chroot, pthread_attr_init, pthread_attr_destroy, pthread_attr_setstacksize, pthread_attr_getstacksize, telldir, pthread_mutexattr_init, pthread_mutexattr_destroy, pthread_mutexattr_settype, pthread_condattr_init, pthread_condattr_destroy, pthread_condattr_setclock, pthread_mutex_trylock, pthread_key_delete, pthread_cond_timedwait, pthread_create, pthread_join, pthread_detach, pthread_key_create, pthread_getspecific, pthread_setspecific, pthread_self, pthread_setname_np, pthread_equal, __errno_location, errno_location, set_errno, pthread_mutex_init, pthread_mutex_lock, pthread_mutex_unlock, pthread_mutex_destroy, pthread_cond_init, pthread_cond_wait, pthread_cond_signal, pthread_cond_broadcast, pthread_cond_destroy, pthread_rwlock_rdlock, pthread_rwlock_wrlock, pthread_rwlock_unlock, pthread_spin_init, pthread_spin_lock, pthread_spin_trylock, pthread_spin_unlock, pthread_spin_destroy, sbrk, isatty, uname, sysinfo, clock_nanosleep, fd_set, FD_SETSIZE, FD_ZERO, FD_SET, FD_CLR, FD_ISSET};
pub use posix::*;
// Forma extensions: process table query / scheduler stats (used by init).
#[no_mangle]
pub unsafe extern "C" fn getprocs(buf: *mut u8, len: usize) -> i64 {
    unsafe { syscall6_raw(crate::abi::SYS_GETPROCS as u64, buf as u64, len as u64, 0, 0, 0, 0) as i64 }
}
#[no_mangle]
pub unsafe extern "C" fn schedstat(pid: i32) -> u64 {
    last_sched(pid)
}
#[no_mangle]
pub unsafe extern "C" fn boot_log_dump(buf: *mut u8, len: usize) -> isize {
    unsafe { syscall6_raw(crate::abi::SYS_BOOT_LOG_DUMP as u64, buf as u64, len as u64, 0, 0, 0, 0) as isize }
}
#[no_mangle]
pub unsafe extern "C" fn last_sched(pid: i32) -> u64 {
    unsafe { syscall6_raw(crate::abi::SYS_LAST_SCHED as u64, pid as u64, 0, 0, 0, 0, 0) }
}
pub use posix::sendfile;

// Forma's dynamic ABI also supplies the compiler-runtime symbols emitted by
// optimized uutils builds. These implementations are self-contained so LTO
// does not pull in a Linux or host libgcc/libm.
#[inline(never)]
pub extern "C" fn udivti3(n: u128, d: u128) -> u128 {
    if d == 0 { return 0; }
    let mut q = 0u128;
    let mut r = 0u128;
    for bit in (0..128).rev() {
        r = (r << 1) | ((n >> bit) & 1);
        if r >= d { r -= d; q |= 1u128 << bit; }
    }
    q
}
#[inline(never)]
pub extern "C" fn umodti3(n: u128, d: u128) -> u128 {
    if d == 0 { return 0; }
    let mut r = 0u128;
    for bit in (0..128).rev() {
        r = (r << 1) | ((n >> bit) & 1);
        if r >= d { r -= d; }
    }
    r
}
#[inline(never)]
pub extern "C" fn floatuntidf(value: u128) -> f64 {
    let hi = (value >> 64) as u64;
    let lo = value as u64;
    (hi as f64) * 18446744073709551616.0 + lo as f64
}
#[inline(never)]
pub extern "C" fn powidf2(mut base: f64, mut exp: i32) -> f64 {
    if exp < 0 { return 1.0 / powidf2(base, -exp); }
    let mut result = 1.0;
    while exp != 0 {
        if exp & 1 != 0 { result *= base; }
        base *= base;
        exp >>= 1;
    }
    result
}
#[inline]
fn floor_impl(x: f64) -> f64 {
    if !x.is_finite() || x == 0.0 { return x; }
    let i = x as i64;
    let y = i as f64;
    if x < y { y - 1.0 } else { y }
}
#[inline(never)]
#[no_mangle]
pub extern "C" fn floor(x: f64) -> f64 { floor_impl(x) }
#[inline(never)]
#[no_mangle]
pub extern "C" fn ceil(x: f64) -> f64 { -floor_impl(-x) }
#[inline(never)]
#[no_mangle]
pub extern "C" fn trunc(x: f64) -> f64 {
    if !x.is_finite() { x } else if x >= 0.0 { floor_impl(x) } else { -floor_impl(-x) }
}
#[inline(never)]
#[no_mangle]
pub extern "C" fn round(x: f64) -> f64 {
    if !x.is_finite() { x } else if x >= 0.0 { floor_impl(x + 0.5) } else { -floor_impl(-x + 0.5) }
}
#[inline(never)]
#[no_mangle]
pub extern "C" fn truncf(x: f32) -> f32 { trunc(x as f64) as f32 }

// Keep the compiler-runtime ABI visible from the shared object. These entry
// points are called by separately linked LTO objects, so no local reference
// exists that would otherwise prevent section garbage collection.
#[used] static FORMA_KEEP_MEMCPY: unsafe extern "C" fn(*mut u8, *const u8, usize) -> *mut u8 = memcpy;
#[used] static FORMA_KEEP_MEMMOVE: unsafe extern "C" fn(*mut u8, *const u8, usize) -> *mut u8 = memmove;
#[used] static FORMA_KEEP_MEMSET: unsafe extern "C" fn(*mut u8, i32, usize) -> *mut u8 = memset;
#[used] static FORMA_KEEP_UDIV: extern "C" fn(u128, u128) -> u128 = udivti3;
#[used] static FORMA_KEEP_UMOD: extern "C" fn(u128, u128) -> u128 = umodti3;
#[used] static FORMA_KEEP_FLOAT: extern "C" fn(u128) -> f64 = floatuntidf;
#[used] static FORMA_KEEP_POW: extern "C" fn(f64, i32) -> f64 = powidf2;
#[used] static FORMA_KEEP_FLOOR: extern "C" fn(f64) -> f64 = floor;
#[used] static FORMA_KEEP_CEIL: extern "C" fn(f64) -> f64 = ceil;
#[used] static FORMA_KEEP_TRUNC: extern "C" fn(f64) -> f64 = trunc;
#[used] static FORMA_KEEP_ROUND: extern "C" fn(f64) -> f64 = round;
#[used] static FORMA_KEEP_TRUNCF: extern "C" fn(f32) -> f32 = truncf;

// 导出别名(唯一目的:绕过 rustc/LTO 对已知 libcall 名的内部化)。
// `memcpy`/`floor`/`__udivti3` 这类名字若直接作为 cdylib 导出符号,
// LTO 会把定义收成 LOCAL/HIDDEN,连 --export-dynamic-symbol 也救不回。
// 这里用 libsystem_ 前缀(非 libcall 名)定义薄包装,build.js 的
// post_build.export_symbols 再把 .dynsym 里的名字改成 ABI 名。
// 别名不进入 C 语义层(crate 内调用仍走原名),因此不存在双实现。
macro_rules! export_shim {
    ($shim:ident, $target:ident, ($($arg:ident: $ty:ty),*), $ret:ty, $body:expr) => {
        #[inline(never)]
        #[no_mangle]
        pub unsafe extern "C" fn $shim($($arg: $ty),*) -> $ret { $body }
    };
}
export_shim!(libsystem_memcpy, memcpy,
    (dst: *mut u8, src: *const u8, len: usize), *mut u8, memcpy(dst, src, len));
export_shim!(libsystem_memmove, memmove,
    (dst: *mut u8, src: *const u8, len: usize), *mut u8, memmove(dst, src, len));
export_shim!(libsystem_memset, memset,
    (dst: *mut u8, value: i32, len: usize), *mut u8, memset(dst, value, len));
export_shim!(libsystem_udivti3, udivti3,
    (n: u128, d: u128), u128, udivti3(n, d));
export_shim!(libsystem_umodti3, umodti3,
    (n: u128, d: u128), u128, umodti3(n, d));
export_shim!(libsystem_floatuntidf, floatuntidf,
    (value: u128), f64, floatuntidf(value));
export_shim!(libsystem_powidf2, powidf2,
    (base: f64, exp: i32), f64, powidf2(base, exp));
export_shim!(libsystem_floor, floor, (x: f64), f64, floor(x));
export_shim!(libsystem_ceil, ceil, (x: f64), f64, ceil(x));
export_shim!(libsystem_trunc, trunc, (x: f64), f64, trunc(x));
export_shim!(libsystem_round, round, (x: f64), f64, round(x));
export_shim!(libsystem_truncf, truncf, (x: f32), f32, truncf(x));
