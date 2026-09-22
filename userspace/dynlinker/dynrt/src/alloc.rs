// userspace/dynrt/src/alloc.rs — 用户态堆分配器
//
// 演进路线（与需求一致）：
//   第一步 bump：brk/mmap 拿一块 heap region，指针线性前进，不回收。
//   第二步 free-list：本文件实现。支持 dealloc + 相邻空闲块合并，
//                     于是 Box::new / drop / Vec 增删都能真正复用内存。
//
// 结构：
//   - 懒初始化：首次 alloc 时 mmap 一块 HEAP_BYTES 大堆。
//   - 每个块（无论空闲/占用）都带一个 16 字节头 `Header{ size, free_next }`：
//       size      = 该块的**载荷**字节数（不含头），按 ALIGN 对齐
//       free_next = 空闲链表下一块的头地址（0=nil）；占用块此字段无意义
//   - 空闲链表按**块头地址升序**串联，dealloc 时据此合并物理相邻块。
//   - alloc：first-fit 找到够大的空闲块；过大则 split 出剩余部分回链表；
//            找不到则从堆尾 bump 一段新内存作为新块。
//   - dealloc：把块按地址插回链表，与前后物理相邻的空闲块合并。
//
// 用户态是单线程协作式，无并发；GlobalAlloc 要求 Sync，用 UnsafeCell 包裹
// 并以 “单线程、分配路径不重入” 为安全前提。

use core::alloc::{GlobalAlloc, Layout};
use core::cell::UnsafeCell;
use core::ptr;
use crate::syscall as sc;

const HEAP_BYTES: usize = 4 * 1024 * 1024; // 4 MiB
const ALIGN: usize = 8;                    // 最小对齐 / 头大小
const HEADER: usize = core::mem::size_of::<Header>(); // = 16
const ALLOCATED_MARKER: usize = usize::MAX;

#[inline]
fn align_up(v: usize, a: usize) -> usize { (v + a - 1) & !(a - 1) }

/// 块头。放在每个块（载荷）的正前方。
#[repr(C)]
struct Header {
    size: usize,      // 载荷字节数（不含本头），已按 ALIGN 对齐
    free_next: usize, // 空闲链表下一块的**头地址**；0 = 链尾
}

struct Heap {
    free_head: usize, // 空闲链表头（块头地址），0 = 空
    brk: usize,       // 已从堆区“划出”的游标（堆尾）
    end: usize,       // 堆区上界
    init: bool,
}

impl Heap {
    const fn new() -> Self {
        Heap { free_head: 0, brk: 0, end: 0, init: false }
    }

    unsafe fn ensure_init(&mut self) -> bool {
        if self.init { return true; }
        let addr = sc::mmap(HEAP_BYTES);
        if addr <= 0 { return false; }
        let a = addr as usize;
        self.brk = a;
        self.end = a + HEAP_BYTES;
        self.free_head = 0;
        self.init = true;
        true
    }

    #[inline]
    unsafe fn hdr(p: usize) -> *mut Header { p as *mut Header }

    /// 从堆尾 bump 一个至少能放 `need` 载荷的新块，返回块头地址（0=失败）。
    unsafe fn bump_new(&mut self, need: usize) -> usize {
        let hdr_at = align_up(self.brk, ALIGN);
        let payload = hdr_at + HEADER;
        let new_brk = payload + need;
        if new_brk > self.end { return 0; }
        self.brk = new_brk;
        let h = Self::hdr(hdr_at);
        (*h).size = need;
        (*h).free_next = ALLOCATED_MARKER;
        hdr_at
    }

    /// 从空闲链表摘除 `target`（块头地址）。prev=0 表示 target 是链表头。
    unsafe fn unlink(&mut self, prev: usize, target: usize) {
        let nxt = (*Self::hdr(target)).free_next;
        if prev == 0 { self.free_head = nxt; }
        else { (*Self::hdr(prev)).free_next = nxt; }
    }

    unsafe fn alloc(&mut self, size: usize, align: usize) -> *mut u8 {
        if !self.ensure_init() { return ptr::null_mut(); }
        // 载荷需满足请求对齐；因为块头 8 字节且堆按 8 对齐，align<=8 时载荷天然对齐。
        // 对更大对齐，向上取整载荷大小以留出腾挪空间（简单稳妥）。
        let a = align.max(ALIGN);
        let need = align_up(size.max(1), ALIGN);

        // first-fit 遍历空闲链表
        let mut prev = 0usize;
        let mut cur = self.free_head;
        while cur != 0 {
            let csize = (*Self::hdr(cur)).size;
            let payload = cur + HEADER;
            if payload % a == 0 && csize >= need {
                // 命中。够大则 split。
                self.unlink(prev, cur);
                (*Self::hdr(cur)).free_next = ALLOCATED_MARKER;
                self.try_split(cur, need);
                return payload as *mut u8;
            }
            prev = cur;
            cur = (*Self::hdr(cur)).free_next;
        }

        // 空闲链表无合适块。将 header 放在能使 payload 满足对齐的位置，
        // 跳过的前缀属于未使用的 bump 空间，不伪装成可释放块。
        let payload_base = match self.brk.checked_add(HEADER) {
            Some(value) => value,
            None => return ptr::null_mut(),
        };
        let payload = align_up(payload_base, a);
        let hdr_at = match payload.checked_sub(HEADER) {
            Some(value) => value,
            None => return ptr::null_mut(),
        };
        let new_brk = match payload.checked_add(need) {
            Some(value) => value,
            None => return ptr::null_mut(),
        };
        if new_brk > self.end { return ptr::null_mut(); }
        self.brk = new_brk;
        let h = Self::hdr(hdr_at);
        (*h).size = need;
        (*h).free_next = ALLOCATED_MARKER;
        payload as *mut u8
    }

    /// 若块 `hdr_at` 的 size 明显大于 `need`，切出尾部作为新空闲块入链。
    unsafe fn try_split(&mut self, hdr_at: usize, need: usize) {
        let total = (*Self::hdr(hdr_at)).size;
        // 尾部至少要能放下 头 + 一个最小载荷 才值得切
        if total >= need + HEADER + ALIGN {
            let rest_hdr = hdr_at + HEADER + need;
            let rest_size = total - need - HEADER;
            (*Self::hdr(hdr_at)).size = need;
            let rh = Self::hdr(rest_hdr);
            (*rh).size = rest_size;
            (*rh).free_next = 0;
            self.insert_free(rest_hdr);
        }
    }

    /// 按地址升序把块 `hdr_at` 插回空闲链表，并与物理相邻块合并。
    unsafe fn insert_free(&mut self, hdr_at: usize) {
        // 找到插入位置：prev < hdr_at < cur（按地址）
        let mut prev = 0usize;
        let mut cur = self.free_head;
        while cur != 0 && cur < hdr_at {
            prev = cur;
            cur = (*Self::hdr(cur)).free_next;
        }
        // 链入
        (*Self::hdr(hdr_at)).free_next = cur;
        if prev == 0 { self.free_head = hdr_at; }
        else { (*Self::hdr(prev)).free_next = hdr_at; }

        // 与后继合并：hdr_at 尾 == cur 头？
        if cur != 0 && hdr_at + HEADER + (*Self::hdr(hdr_at)).size == cur {
            (*Self::hdr(hdr_at)).size += HEADER + (*Self::hdr(cur)).size;
            (*Self::hdr(hdr_at)).free_next = (*Self::hdr(cur)).free_next;
        }
        // 与前驱合并：prev 尾 == hdr_at 头？
        if prev != 0 && prev + HEADER + (*Self::hdr(prev)).size == hdr_at {
            (*Self::hdr(prev)).size += HEADER + (*Self::hdr(hdr_at)).size;
            (*Self::hdr(prev)).free_next = (*Self::hdr(hdr_at)).free_next;
        }
    }

    unsafe fn dealloc(&mut self, payload: usize) {
        if payload == 0 { return; }
        let heap_base = self.end.saturating_sub(HEAP_BYTES);
        // A stale or foreign pointer must not become a free-list node. This
        // keeps allocator metadata intact when ownership is released twice.
        if !self.init
            || payload < heap_base.saturating_add(HEADER)
            || payload >= self.brk
            || payload % ALIGN != 0
        {
            return;
        }
        let hdr_at = payload - HEADER;
        let header = Self::hdr(hdr_at);
        let size = (*header).size;
        if (*header).free_next != ALLOCATED_MARKER {
            return;
        }
        if size == 0
            || size % ALIGN != 0
            || hdr_at
                .checked_add(HEADER)
                .and_then(|start| start.checked_add(size))
                .map_or(true, |end| end > self.brk)
        {
            return;
        }
        (*header).free_next = 0;
        let mut free = self.free_head;
        while free != 0 {
            if free == hdr_at {
                return;
            }
            free = (*Self::hdr(free)).free_next;
        }
        self.insert_free(hdr_at);
    }
}

pub struct FreeListAlloc {
    heap: UnsafeCell<Heap>,
}

// 单线程用户态：无并发访问。
unsafe impl Sync for FreeListAlloc {}

impl FreeListAlloc {
    pub const fn new() -> Self {
        FreeListAlloc { heap: UnsafeCell::new(Heap::new()) }
    }
}

unsafe impl GlobalAlloc for FreeListAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        (*self.heap.get()).alloc(layout.size(), layout.align())
    }
    unsafe fn dealloc(&self, ptr: *mut u8, _layout: Layout) {
        (*self.heap.get()).dealloc(ptr as usize)
    }
}

// std 程序（feature std-entry）用 std 自带的全局分配器，这里不注册。
#[cfg(not(feature = "std-entry"))]
#[global_allocator]
static GLOBAL_ALLOC: FreeListAlloc = FreeListAlloc::new();

/// 返回已从堆区“划出”的字节数（brk - 堆起点）。用于验证复用：
/// 反复 alloc→free→alloc 同尺寸时，此值应保持稳定而非持续增长。
#[cfg(not(feature = "std-entry"))]
pub fn heap_used() -> usize {
    unsafe {
        let h = &*GLOBAL_ALLOC.heap.get();
        if !h.init { 0 } else { h.brk - (h.end - HEAP_BYTES) }
    }
}
