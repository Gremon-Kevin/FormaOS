//! kmod 共享运行时（ksupport）——静态链接进每个 .kmod 的支撑层。
//!
//! 职责（全部围绕「零符号解析」铁律展开）：
//!   1. [`set_api`] 存放装载器传入的 [`KmodApi`] 指针——kmod 对内核的
//!      一切服务访问都经 [`api()`] 走函数表，不引用任何内核符号；
//!   2. [`ApiAlloc`]：kmod 的 `#[global_allocator]`，alloc 堆转发到
//!      内核 LockedHeap；
//!   3. `#[panic_handler]`：串口尽力打印 + 永久自旋（panic=abort 但
//!      freestanding 仍需 lang item）；
//!   4. 镜像模块：与内核同名同签名的 `io/pmm/vmm/sched/time/apic/
//!      flight/idt/blkcache/volumes/socket/vga/driver` 门面——驱动代码
//!      从内核树迁到 kmod crate 只需把 `crate::` 改成 `ksupport::`，
//!      函数体零改动。
//!
//! 本 crate 允许被多个 kmod 静态链接（各自带一份拷贝，无全局冲突——
//! 每个 .kmod 都在自己的固定槽位 VA 区内自包含）。

#![no_std]
#![allow(static_mut_refs)]

use core::alloc::{GlobalAlloc, Layout};
use core::sync::atomic::{AtomicPtr, Ordering};

extern crate alloc;

pub use abi::kmod::KmodApi;

// ---------------------------------------------------------------------------
// API 单元
// ---------------------------------------------------------------------------

static API: AtomicPtr<KmodApi> = AtomicPtr::new(core::ptr::null_mut());

/// kmod_main 入口第一步调用；此后 api() 恒活（内核 .text 指针永驻）。
pub fn set_api(api: *const KmodApi) {
    API.store(api as *mut KmodApi, Ordering::Release);
}

/// 把结构化事件报进内核的统一中枢（diag）。域编号见 `abi::kmod`/`diag::Domain`。
#[inline]
pub fn diag_record(domain: u32, code: u32, a: u64, b: u64, c: u64) {
    unsafe { (api().diag_record)(domain, code, a, b, c) }
}

#[inline(always)]
pub fn api() -> &'static KmodApi {    let p = API.load(Ordering::Acquire);
    if p.is_null() {
        // kmod_main 未运行就触达内核服务 = 装载序破坏。除了停机没有
        // 安全出口（连串口都在 api 表里）。
        loop {
            core::hint::spin_loop();
        }
    }
    unsafe { &*p }
}

#[panic_handler]
fn kmod_panic(info: &core::panic::PanicInfo<'_>) -> ! {
    // 尽力而为：panic 消息直接按 UTF-8 原始字节打到串口，再自旋。
    // （api 未初始化时 serial 调用会落进上面的 park 循环，可接受。）
    let p = API.load(Ordering::Acquire);
    if !p.is_null() {
        unsafe {
            let a = &*p;
            (a.serial_line)(b"kmod panic: ".as_ptr(), 12);
            if let Some(loc) = info.location() {
                // 只打文件名尾段与行号，避免 core::fmt 依赖（fmt 拉入
                // 整套 formatting 机器且可能再 alloc）。
                let file = loc.file().as_bytes();
                let name = file.split(|&b| b == b'/' || b == b'\\').last().unwrap_or(file);
                (a.serial_line)(name.as_ptr(), name.len());
                (a.serial_hex_line)(b" line=".as_ptr(), 6, loc.line() as u64);
            }
            if let Some(m) = info.message().as_str() {
                (a.serial_line)(m.as_ptr(), m.len());
            }
        }
    }
    loop {
        core::hint::spin_loop();
    }
}

// ---------------------------------------------------------------------------
// 堆分配：转发到内核 LockedHeap
// ---------------------------------------------------------------------------

pub struct ApiAlloc;

unsafe impl GlobalAlloc for ApiAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let a = api();
        (a.alloc)(layout.size(), layout.align())
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        let a = api();
        (a.free)(ptr, layout.size(), layout.align())
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let p = self.alloc(layout);
        if !p.is_null() {
            core::ptr::write_bytes(p, 0, layout.size());
        }
        p
    }
}

// ---------------------------------------------------------------------------
// mem：裸机内存函数（与内核 kernel/src/mm/mem.rs 同构）。
// .kmod 用 -nostdlib 链接且不引用内核符号 → 每个 kmod 经 ksupport 自带
// 一份，链接器在本镜像内自解析。pub mod 保证 no_mangle 符号可达。
// ---------------------------------------------------------------------------

pub mod mem {
    #![allow(dead_code)]

    #[no_mangle]
    pub unsafe extern "C" fn memcpy(dest: *mut u8, src: *const u8, n: usize) -> *mut u8 {
        for i in 0..n {
            *dest.add(i) = *src.add(i);
        }
        dest
    }

    #[no_mangle]
    pub unsafe extern "C" fn memmove(dest: *mut u8, src: *const u8, n: usize) -> *mut u8 {
        if dest as usize <= src as usize || dest as usize >= src as usize + n {
            for i in 0..n {
                *dest.add(i) = *src.add(i);
            }
        } else {
            let mut i = n;
            while i > 0 {
                i -= 1;
                *dest.add(i) = *src.add(i);
            }
        }
        dest
    }

    #[no_mangle]
    pub unsafe extern "C" fn memset(dest: *mut u8, c: i32, n: usize) -> *mut u8 {
        for i in 0..n {
            *dest.add(i) = c as u8;
        }
        dest
    }

    #[no_mangle]
    pub unsafe extern "C" fn memcmp(s1: *const u8, s2: *const u8, n: usize) -> i32 {
        for i in 0..n {
            let a = *s1.add(i);
            let b = *s2.add(i);
            if a != b {
                return a as i32 - b as i32;
            }
        }
        0
    }
}

// ---------------------------------------------------------------------------
// io：x86 端口 I/O（与内核 core/arch/io.rs 逐字节同构）
// ---------------------------------------------------------------------------

pub mod io {
    use core::arch::asm;

    #[inline(always)]
    pub unsafe fn outb(port: u16, val: u8) {
        asm!("out dx, al", in("dx") port, in("al") val, options(nomem, nostack, preserves_flags));
    }
    #[inline(always)]
    pub unsafe fn outw(port: u16, val: u16) {
        asm!("out dx, ax", in("dx") port, in("ax") val, options(nomem, nostack, preserves_flags));
    }
    #[inline(always)]
    pub unsafe fn outl(port: u16, val: u32) {
        asm!("out dx, eax", in("dx") port, in("eax") val, options(nomem, nostack, preserves_flags));
    }
    #[inline(always)]
    pub unsafe fn inb(port: u16) -> u8 {
        let ret: u8;
        asm!("in al, dx", out("al") ret, in("dx") port, options(nomem, nostack, preserves_flags));
        ret
    }
    #[inline(always)]
    pub unsafe fn inw(port: u16) -> u16 {
        let ret: u16;
        asm!("in ax, dx", out("ax") ret, in("dx") port, options(nomem, nostack, preserves_flags));
        ret
    }
    #[inline(always)]
    pub unsafe fn inl(port: u16) -> u32 {
        let ret: u32;
        asm!("in eax, dx", out("eax") ret, in("dx") port, options(nomem, nostack, preserves_flags));
        ret
    }
    #[inline(always)]
    pub unsafe fn io_wait() {
        outb(0x80, 0);
    }
}

// ---------------------------------------------------------------------------
// sync：IF 保存自旋锁（与内核 SpinLock 同语义；去掉内核侧长持锁探针）
// ---------------------------------------------------------------------------

pub mod sync {
    use core::cell::UnsafeCell;
    use core::ops::{Deref, DerefMut};
    use core::sync::atomic::{AtomicBool, Ordering};

    pub struct SpinLock<T> {
        locked: AtomicBool,
        data: UnsafeCell<T>,
    }

    unsafe impl<T: Send> Sync for SpinLock<T> {}
    unsafe impl<T: Send> Send for SpinLock<T> {}

    pub struct SpinLockGuard<'a, T> {
        lock: &'a SpinLock<T>,
        saved_flags: u64,
    }

    impl<T> SpinLock<T> {
        pub const fn new(value: T) -> Self {
            Self {
                locked: AtomicBool::new(false),
                data: UnsafeCell::new(value),
            }
        }

        pub fn try_lock(&self) -> Option<SpinLockGuard<'_, T>> {
            let saved_flags: u64;
            unsafe {
                core::arch::asm!(
                    "pushfq",
                    "pop {flags}",
                    "cli",
                    flags = out(reg) saved_flags,
                );
            }
            if self
                .locked
                .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
                .is_ok()
            {
                Some(SpinLockGuard { lock: self, saved_flags })
            } else {
                // Restore the caller's interrupt state — never a bare `sti`.
                // try_lock is also used from IRQ handlers (virtio-gpu drains
                // the used ring only if the lock is free). Unconditionally
                // enabling interrupts there lets a still-asserted level IRQ
                // re-enter the handler, nesting until the kernel stack is
                // exhausted (#DF).
                unsafe {
                    core::arch::asm!(
                        "push {flags}",
                        "popfq",
                        flags = in(reg) saved_flags,
                    );
                }
                None
            }
        }

        pub fn lock(&self) -> SpinLockGuard<'_, T> {
            let saved_flags: u64;
            unsafe {
                core::arch::asm!(
                    "pushfq",
                    "pop {flags}",
                    "cli",
                    flags = out(reg) saved_flags,
                );
            }
            let mut backoff = 1u32;
            while self
                .locked
                .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
                .is_err()
            {
                for _ in 0..backoff {
                    core::hint::spin_loop();
                }
                backoff = backoff.saturating_mul(2).min(64);
            }
            SpinLockGuard { lock: self, saved_flags }
        }
    }

    impl<T> Deref for SpinLockGuard<'_, T> {
        type Target = T;
        fn deref(&self) -> &T {
            unsafe { &*self.lock.data.get() }
        }
    }

    impl<T> DerefMut for SpinLockGuard<'_, T> {
        fn deref_mut(&mut self) -> &mut T {
            unsafe { &mut *self.lock.data.get() }
        }
    }

    impl<T> Drop for SpinLockGuard<'_, T> {
        fn drop(&mut self) {
            self.lock.locked.store(false, Ordering::Release);
            unsafe {
                core::arch::asm!(
                    "push {flags}",
                    "popfq",
                    flags = in(reg) self.saved_flags,
                );
            }
        }
    }

    // -- BlockGate：与内核 core/sync/gate.rs 同语义（进程上下文串行化门；
    // 持有者睡眠等 I/O 时等待者也睡眠，IRQ/tick 正常运行）。--
    // release 走 cancel_and_wake_irq_safe：内核侧 timer::cancel_for +
    // sched::wake_thread 的组合在 KmodApi 中合并为该单一入口（IRQ 安全
    // 变体在进程上下文同样成立，且表锁被占时由调度延迟环兜底）。
    use alloc::vec::Vec;

    pub struct BlockGate {
        state: SpinLock<(bool, Vec<(u32, u32)>)>,
    }

    impl BlockGate {
        pub const fn new() -> Self {
            BlockGate { state: SpinLock::new((false, Vec::new())) }
        }

        /// 获取门（阻塞；重入自死锁——调用方不得嵌套获取同一把门）。
        pub fn acquire(&self) {
            let me = (super::sched::current_pid(), super::sched::current_tid());
            loop {
                {
                    let mut s = self.state.lock();
                    if !s.0 {
                        s.0 = true;
                        return;
                    }
                    if !s.1.contains(&me) {
                        s.1.push(me);
                    }
                }
                super::sched::block_current_ticks(super::time::ticks().saturating_add(5));
            }
        }

        /// 释放门并唤醒全部等待者。
        pub fn release(&self) {
            let waiters = {
                let mut s = self.state.lock();
                s.0 = false;
                core::mem::take(&mut s.1)
            };
            for (pid, tid) in waiters {
                super::sched::cancel_and_wake_irq_safe(pid, tid);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// pmm / vmm：物理帧与映射原语
// ---------------------------------------------------------------------------

pub mod pmm {
    pub const PAGE_SIZE: usize = 4096;
    /// 与内核 pmm::PhysAddr 同型（物理帧地址）。
    pub type PhysAddr = u64;

    pub use abi::kmod::FrameKindTag;

    /// 唯一的帧分配入口，与内核 `pmm::alloc_kind` 一一对应。
    pub fn alloc_kind(kind: FrameKindTag, a: u64, b: u64) -> Option<u64> {
        let v = unsafe { (super::api().alloc_kind)(kind, a, b) };
        (v != 0).then_some(v)
    }
    pub fn inc_refcount(phys: u64) {
        unsafe { (super::api().inc_refcount)(phys) }
    }
    pub fn free_frame(phys: u64) {
        unsafe { (super::api().free_frame)(phys) }
    }
    pub fn free_frames(phys: u64, n: usize) {
        unsafe { (super::api().free_frames)(phys, n) }
    }
}

pub mod vmm {
    pub const PTE_PRESENT: u64 = 1 << 0;
    pub const PTE_WRITABLE: u64 = 1 << 1;
    pub const PTE_PWT: u64 = 1 << 3;
    pub const PTE_PCD: u64 = 1 << 4;
    /// 内核物理窗口基址（PML4[256]，与内核 vmm.rs 一致；驱动用它判
    /// 「phys_win 指针 → 物理地址」换算）。
    pub const PHYS_MAP_BASE: u64 = 0xFFFF_8000_0000_0000;
    /// 引导期恒等映射上限（与内核 vmm.rs 一致；DMA 指针合法性判定）。
    pub const BOOTSTRAP_IDENTITY_LIMIT: u64 = 0x4000_0000;

    pub fn phys_win(phys: u64) -> *mut u8 {
        unsafe { (super::api().phys_win)(phys) }
    }
    pub fn phys_win_high(phys: u64) -> *mut u8 {
        unsafe { (super::api().phys_win_high)(phys) }
    }
    pub fn map_physical_range(phys: u64, len: usize) -> bool {
        unsafe { (super::api().map_physical_range)(phys, len) != 0 }
    }
    pub fn map_mmio_high(phys: u64, len: usize) -> *mut u8 {
        unsafe { (super::api().map_mmio_high)(phys, len) }
    }
    pub fn map_mmio_2m(phys: u64) -> *mut u8 {
        unsafe { (super::api().map_mmio_2m)(phys) }
    }
    pub fn map_phys_pages(phys: u64, len: usize, flags: u64) -> *mut u8 {
        unsafe { (super::api().map_phys_pages)(phys, len, flags) }
    }
    pub fn anon_shm_alloc_id() -> u64 {
        unsafe { (super::api().anon_shm_alloc_id)() }
    }
    /// Ok(()) = 插入成功；Err(existing) = 该页已有帧。
    pub fn anon_shm_frame_insert(shm: u64, page: u64, frame: u64) -> Result<(), u64> {
        let r = unsafe { (super::api().anon_shm_frame_insert)(shm, page, frame) };
        if r == 0 { Ok(()) } else { Err(r) }
    }
    pub fn anon_shm_name_register(shm: u64, name: &[u8]) -> bool {
        unsafe { (super::api().anon_shm_name_register)(shm, name.as_ptr(), name.len()) != 0 }
    }
}

// ---------------------------------------------------------------------------
// sched / time / apic / flight
// ---------------------------------------------------------------------------

pub mod sched {
    pub fn current_pid() -> u32 {
        unsafe { (super::api().current_pid)() }
    }
    pub fn current_tid() -> u32 {
        unsafe { (super::api().current_tid)() }
    }
    pub fn wake_thread_irq_safe(pid: u32, tid: u32) {
        unsafe { (super::api().wake_thread_irq_safe)(pid, tid) }
    }
    pub fn block_current_ticks(deadline_ticks: u64) {
        unsafe { (super::api().block_current_ticks)(deadline_ticks) }
    }
    pub fn cancel_and_wake_irq_safe(pid: u32, tid: u32) {
        unsafe { (super::api().cancel_and_wake_irq_safe)(pid, tid) }
    }
}

pub mod time {
    pub fn now_ns() -> u64 {
        unsafe { (super::api().now_ns)() }
    }
    pub fn ticks() -> u64 {
        unsafe { (super::api().ticks)() }
    }
}

pub mod apic {
    pub fn lapic_id() -> u32 {
        unsafe { (super::api().lapic_id)() }
    }
}

pub mod flight {
    pub fn trace(code: u64, arg: u64) {
        unsafe { (super::api().flight_trace)(code, arg) }
    }
}

// ---------------------------------------------------------------------------
// idt：串口输出门面（名字保留内核旧路径，驱动体零改动）
// ---------------------------------------------------------------------------

pub mod idt {
    pub fn serial_line(s: &str) {
        let a = super::api();
        unsafe { (a.serial_line)(s.as_ptr(), s.len()) }
    }
    pub fn serial_hex_line(s: &str, value: u64) {
        let a = super::api();
        unsafe { (a.serial_hex_line)(s.as_ptr(), s.len(), value) }
    }

    /// 向内核登记本 kmod 的中断钩子（idt_entry 41..43/64..69 分支查表
    /// 分发）。true = 登记成功；装载后永不变（无卸载语义）。
    pub fn register_irq(vector: u8, handler: unsafe extern "sysv64" fn()) -> bool {
        unsafe { (super::api().register_irq)(vector, handler) != 0 }
    }
}

// ---------------------------------------------------------------------------
// blkcache / volumes：存储注册与卷对账
// ---------------------------------------------------------------------------

pub mod blkcache {
    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    #[repr(u32)]
    pub enum StoreKind {
        Root = 0,
        Ahci = 1,
        Usb = 2,
    }

    /// 返回 store id；usize::MAX = 注册失败（与内核语义一致）。
    pub fn store_register(kind: StoreKind, backend: usize) -> usize {
        let r = unsafe { (super::api().store_register)(kind as u32, backend) };
        if r < 0 { usize::MAX } else { r as usize }
    }
    pub fn store_detach(id: usize) {
        if id != usize::MAX {
            unsafe { (super::api().store_detach)(id as i32) };
        }
    }
}

pub mod volumes {
    pub fn register_pending(disk: usize) {
        unsafe { (super::api().vol_register_pending)(disk) }
    }
    pub fn usb_detached(disk: usize) {
        unsafe { (super::api().vol_usb_detached)(disk) }
    }
}

// ---------------------------------------------------------------------------
// socket：netstack 解复用回投（同步调用期暂存 pop 指针）
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// vga：framebuffer 接管（回调类型 = abi 的 Kfn_gpu_cb_*，双向同型）
// ---------------------------------------------------------------------------

pub mod vga {
    use abi::kmod::{
        Kfn_gpu_cb_cursor, Kfn_gpu_cb_cursor_img, Kfn_gpu_cb_flush, Kfn_gpu_cb_flush_rect,
        Kfn_gpu_cb_gbuf, Kfn_gpu_cb_prewrite, Kfn_gpu_cb_scanout_bind, Kfn_gpu_cb_scanout_flush,
        Kfn_gpu_cb_scanout_unbind,
    };

    #[allow(clippy::too_many_arguments)]
    pub fn enable_virtio_framebuffer(
        pixels: usize,
        pixels2: usize,
        width: usize,
        height: usize,
        stride: usize,
        bgr: bool,
        flush: Kfn_gpu_cb_flush,
        flush_rect: Kfn_gpu_cb_flush_rect,
        cursor_move: Kfn_gpu_cb_cursor,
        prewrite: Kfn_gpu_cb_prewrite,
        cursor_img: Kfn_gpu_cb_cursor_img,
        scanout_bind: Kfn_gpu_cb_scanout_bind,
        scanout_flush: Kfn_gpu_cb_scanout_flush,
        scanout_unbind: Kfn_gpu_cb_scanout_unbind,
        gbuf: Kfn_gpu_cb_gbuf,
    ) -> bool {
        unsafe {
            (super::api().fb_enable_virtio)(
                pixels,
                pixels2,
                width,
                height,
                stride,
                bgr as u8,
                flush,
                flush_rect,
                cursor_move,
                prewrite,
                cursor_img,
                scanout_bind,
                scanout_flush,
                scanout_unbind,
                gbuf,
            ) != 0
        }
    }
}

// ---------------------------------------------------------------------------
// driver（devmgr 设备表）：类别/状态枚举与注册门面
// ---------------------------------------------------------------------------

pub mod driver {
    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    #[repr(u32)]
    pub enum DeviceClass {
        Console = 0,
        Keyboard = 1,
        Block = 2,
        Display = 3,
        Timer = 4,
        Network = 5,
        Audio = 6,
        Terminal = 7,
        Mouse = 8,
    }

    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    #[repr(u32)]
    pub enum DriverState {
        Present = 0,
        Bound = 1,
        Ready = 2,
        Faulted = 3,
    }

    /// 返回设备表槽位；usize::MAX = 注册失败。
    pub fn driver_register(name: &[u8], class: DeviceClass) -> usize {
        let r = unsafe { (super::api().driver_register)(name.as_ptr(), name.len(), class as u32) };
        if r < 0 { usize::MAX } else { r as usize }
    }
    pub fn driver_set_state(slot: usize, state: DriverState) {
        if slot != usize::MAX {
            unsafe { (super::api().driver_set_state)(slot as i32, state as u32) };
        }
    }
}
