//! Kmod 装载器与注册中心：内核态驱动（.kmod）的运行时设施。
//!
//! .kmod 是固定基址静态 ELF（见 `abi::kmod` 模块头注释）：
//!   - 引导关键模块（ahci/virtio_blk）由 forma-boot 从 ESP 读进内存、
//!     经 BootInfo v4 交接，本模块在挂盘 worker 里装载；
//!   - 其余模块（xhci/virtio_gpu/virtio_net）在根文件系统挂载后由
//!     [`load_manifest_modules`] 按 `/System/drivers/kernel/kmods.manifest`
//!     装载；kmod 驱动包是普通 fpm 系统包内容，统一位于
//!     `/System/drivers/kernel/`，版本随系统镜像/系统更新走。
//!
//! 本模块职责：
//!   1. 构造 [`KmodApi`]（内核 → kmod 服务函数表，全部 sysv64 桥接）；
//!   2. ELF 解析 + PMM 取帧 + `map_kernel_aperture` 映射（可执行，无 NX）
//!      + 段拷贝 + 调入口拿 [`KmodExports`]；
//!   3. IRQ hook 表（kmod init 经 api.register_irq 注册，idt_entry 查表分发）；
//!   4. exports 访问器：blkcache/sys_udrv/sched/socket 等内核消费者
//!      从这里拿驱动出口（未装载 = None，消费者按 absent 降级）。
//!
//! 布局纪律：桥接函数只做 ABI 转换，不夹业务逻辑；KmodApi 在 const
//! 上下文构造一次（函数指针全是内核 .text 静址）。

use core::fmt::Write as _;
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU8, Ordering};

use alloc::string::{String, ToString};
use alloc::vec::Vec;
use abi::kmod::*;

use crate::sync::SpinLock;

// 编译期信任根：由 build.js 从 boot/image/.formaos-package-key.pem 生成。
include!("kmod_pubkey.rs");

// ---------------------------------------------------------------------------
// sysv64 桥接：console / port I/O
// ---------------------------------------------------------------------------

unsafe extern "sysv64" fn b_serial_line(ptr: *const u8, len: usize) {
    if len != 0 {
        crate::idt::serial_line(unsafe { core::str::from_utf8_unchecked(core::slice::from_raw_parts(ptr, len)) });
    }
}

/// 模块 → 统一事件中枢。域编号与 `diag::Domain` 一致（见 shared/abi）。
unsafe extern "sysv64" fn b_diag_record(domain: u32, code: u32, a: u64, b: u64, c: u64) {
    let d = match domain {
        1 => crate::diag::Domain::Boot,
        2 => crate::diag::Domain::Sched,
        3 => crate::diag::Domain::Mm,
        4 => crate::diag::Domain::Vmm,
        5 => crate::diag::Domain::Irq,
        6 => crate::diag::Domain::Ipc,
        7 => crate::diag::Domain::Vfs,
        8 => crate::diag::Domain::Usb,
        9 => crate::diag::Domain::Input,
        10 => crate::diag::Domain::Tty,
        11 => crate::diag::Domain::Security,
        12 => crate::diag::Domain::Sync,
        13 => crate::diag::Domain::Power,
        _ => crate::diag::Domain::Diag,
    };
    crate::diag::record(d, code as u16, a, b, c);
}

unsafe extern "sysv64" fn b_serial_hex_line(ptr: *const u8, len: usize, value: u64) {    if len != 0 {
        crate::idt::serial_hex_line(
            unsafe { core::str::from_utf8_unchecked(core::slice::from_raw_parts(ptr, len)) },
            value,
        );
    }
}

unsafe extern "sysv64" fn b_inb(port: u16) -> u8 {
    unsafe { crate::io::inb(port) }
}
unsafe extern "sysv64" fn b_inw(port: u16) -> u16 {
    unsafe { crate::io::inw(port) }
}
unsafe extern "sysv64" fn b_inl(port: u16) -> u32 {
    unsafe { crate::io::inl(port) }
}
unsafe extern "sysv64" fn b_outb(port: u16, value: u8) {
    unsafe { crate::io::outb(port, value) }
}
unsafe extern "sysv64" fn b_outw(port: u16, value: u16) {
    unsafe { crate::io::outw(port, value) }
}
unsafe extern "sysv64" fn b_outl(port: u16, value: u32) {
    unsafe { crate::io::outl(port, value) }
}

// ---------------------------------------------------------------------------
// sysv64 桥接：heap / PMM
// ---------------------------------------------------------------------------

unsafe extern "sysv64" fn b_alloc(size: usize, align: usize) -> *mut u8 {
    use alloc::alloc::{alloc, Layout};
    let align = align.max(1) & !(align.max(1) - 1); // 0 → 1，非 2 幂防御
    let align = if align.is_power_of_two() { align } else { 1 };
    if size == 0 {
        return core::ptr::null_mut();
    }
    match unsafe { Layout::from_size_align(size, align) } {
        Ok(layout) => unsafe { alloc(layout) },
        Err(_) => core::ptr::null_mut(),
    }
}

unsafe extern "sysv64" fn b_free(ptr: *mut u8, size: usize, align: usize) {
    use alloc::alloc::{dealloc, Layout};
    if ptr.is_null() || size == 0 {
        return;
    }
    let align = if align.is_power_of_two() { align.max(1) } else { 1 };
    if let Ok(layout) = unsafe { Layout::from_size_align(size, align) } {
        unsafe { dealloc(ptr, layout) }
    }
}

unsafe extern "sysv64" fn b_alloc_kind(kind: FrameKindTag, a: u64, b: u64) -> u64 {
    use crate::pmm::FrameKind;
    let kind = match kind {
        FrameKindTag::Any => FrameKind::Any,
        FrameKindTag::Below => FrameKind::Below(a),
        FrameKindTag::Contig => FrameKind::Contig(a as usize),
        FrameKindTag::ContigBelow => FrameKind::ContigBelow(a as usize, b),
        FrameKindTag::ContigOnNode => FrameKind::ContigOnNode(a as usize, b as u8),
        FrameKindTag::Table => FrameKind::Table,
        FrameKindTag::Zeroed => FrameKind::Zeroed,
        FrameKindTag::HugeOnNode => FrameKind::HugeOnNode(a as usize, b as u8),
    };
    crate::pmm::alloc_kind(kind).unwrap_or(0)
}

unsafe extern "sysv64" fn b_inc_refcount(phys: u64) {
    crate::pmm::inc_refcount(phys)
}

unsafe extern "sysv64" fn b_free_frame(phys: u64) {
    crate::pmm::free_frame(phys)
}

unsafe extern "sysv64" fn b_free_frames(phys: u64, n: usize) {
    crate::pmm::free_frames(phys, n)
}

// ---------------------------------------------------------------------------
// sysv64 桥接：VMM
// ---------------------------------------------------------------------------

unsafe extern "sysv64" fn b_phys_win(phys: u64) -> *mut u8 {
    crate::vmm::phys_win(phys)
}

unsafe extern "sysv64" fn b_map_physical_range(phys: u64, len: usize) -> u8 {
    crate::vmm::map_physical_range(phys, len) as u8
}

unsafe extern "sysv64" fn b_map_mmio_high(phys: u64, len: usize) -> *mut u8 {
    crate::vmm::map_mmio_high(phys, len)
}

unsafe extern "sysv64" fn b_phys_win_high(phys: u64) -> *mut u8 {
    crate::vmm::phys_win_high(phys)
}

unsafe extern "sysv64" fn b_map_mmio_2m(phys: u64) -> *mut u8 {
    crate::vmm::map_mmio_2m(phys)
}

unsafe extern "sysv64" fn b_map_phys_pages(phys: u64, len: usize, flags: u64) -> *mut u8 {
    crate::vmm::map_phys_pages(phys, len, flags)
}

unsafe extern "sysv64" fn b_shm_alloc_id() -> u64 {
    crate::vmm::anon_shm_alloc_id()
}

unsafe extern "sysv64" fn b_shm_insert(shm: u64, page: u64, frame: u64) -> u64 {
    match crate::vmm::anon_shm_frame_insert(shm, page, frame) {
        Ok(()) => 0,
        Err(existing) => existing,
    }
}

unsafe extern "sysv64" fn b_shm_name(shm: u64, name: *const u8, len: usize) -> u8 {
    if name.is_null() || len == 0 {
        return 0;
    }
    let name = unsafe { core::slice::from_raw_parts(name, len) };
    crate::ipc_namespace::shm_register(name, shm) as u8
}

// ---------------------------------------------------------------------------
// sysv64 桥接：scheduler / time / apic / flight
// ---------------------------------------------------------------------------

unsafe extern "sysv64" fn b_current_pid() -> u32 {
    crate::sched::current_pid()
}
unsafe extern "sysv64" fn b_current_tid() -> u32 {
    crate::sched::current_tid()
}
unsafe extern "sysv64" fn b_wake_thread_irq_safe(pid: u32, tid: u32) {
    crate::sched::wake_thread_irq_safe(pid, tid)
}
unsafe extern "sysv64" fn b_block_current_ticks(deadline_ticks: u64) {
    crate::sched::block_current_ticks(deadline_ticks)
}
unsafe extern "sysv64" fn b_cancel_and_wake_irq_safe(pid: u32, tid: u32) {
    crate::sched::cancel_and_wake_irq_safe(pid, tid)
}
unsafe extern "sysv64" fn b_now_ns() -> u64 {
    crate::time::now_ns()
}
unsafe extern "sysv64" fn b_ticks() -> u64 {
    crate::time::ticks()
}
unsafe extern "sysv64" fn b_lapic_id() -> u32 {
    crate::apic::lapic_id() as u32
}
unsafe extern "sysv64" fn b_flight_trace(code: u64, arg: u64) {
    crate::flight::trace(code, arg)
}

// ---------------------------------------------------------------------------
// sysv64 桥接：devmgr 设备表 / blkcache store / 卷管理
// ---------------------------------------------------------------------------

pub fn class_from_u32(class: u32) -> Option<crate::driver::DeviceClass> {
    use crate::driver::DeviceClass;
    match class {
        KMOD_CLASS_CONSOLE => Some(DeviceClass::Console),
        KMOD_CLASS_KEYBOARD => Some(DeviceClass::Keyboard),
        KMOD_CLASS_BLOCK => Some(DeviceClass::Block),
        KMOD_CLASS_DISPLAY => Some(DeviceClass::Display),
        KMOD_CLASS_TIMER => Some(DeviceClass::Timer),
        KMOD_CLASS_NETWORK => Some(DeviceClass::Network),
        KMOD_CLASS_TERMINAL => Some(DeviceClass::Terminal),
        KMOD_CLASS_MOUSE => Some(DeviceClass::Mouse),
        _ => None,
    }
}

unsafe extern "sysv64" fn b_driver_register(name: *const u8, len: usize, class: u32) -> i32 {
    let Some(class) = class_from_u32(class) else { return -1 };
    if name.is_null() || len == 0 {
        return -1;
    }
    let name = unsafe { core::slice::from_raw_parts(name, len) };
    let slot = crate::driver::driver_register(name, class);
    if slot == usize::MAX {
        -1
    } else {
        slot as i32
    }
}

unsafe extern "sysv64" fn b_driver_set_state(slot: i32, state: u32) {
    use crate::driver::DriverState;
    let state = match state {
        KMOD_STATE_PRESENT => DriverState::Present,
        KMOD_STATE_BOUND => DriverState::Bound,
        KMOD_STATE_READY => DriverState::Ready,
        KMOD_STATE_FAULTED => DriverState::Faulted,
        _ => return,
    };
    if slot >= 0 {
        crate::driver::driver_set_state(slot as usize, state);
    }
}

pub fn store_kind_from_u32(kind: u32) -> Option<crate::blkcache::StoreKind> {
    use crate::blkcache::StoreKind;
    match kind {
        KMOD_STORE_ROOT => Some(StoreKind::Root),
        KMOD_STORE_AHCI => Some(StoreKind::Ahci),
        KMOD_STORE_USB => Some(StoreKind::Usb),
        KMOD_STORE_NVME => Some(StoreKind::Nvme),
        _ => None,
    }
}

unsafe extern "sysv64" fn b_store_register(kind: u32, backend: usize) -> i32 {
    let Some(kind) = store_kind_from_u32(kind) else { return -1 };
    crate::blkcache::store_register(kind, backend) as i32
}

unsafe extern "sysv64" fn b_store_detach(store: i32) {
    if store >= 0 {
        crate::blkcache::store_detach(store as usize);
    }
}

unsafe extern "sysv64" fn b_vol_register_pending(disk: usize) {
    crate::volumes::register_pending(disk);
}

unsafe extern "sysv64" fn b_vol_usb_detached(disk: usize) {
    crate::volumes::usb_detached(disk);
}

// ---------------------------------------------------------------------------
// sysv64 桥接：framebuffer 接管 / IRQ 注册
// ---------------------------------------------------------------------------

unsafe extern "sysv64" fn b_fb_enable_virtio(
    pixels: usize,
    pixels2: usize,
    width: usize,
    height: usize,
    stride: usize,
    bgr: u8,
    flush: Kfn_gpu_cb_flush,
    flush_rect: Kfn_gpu_cb_flush_rect,
    cursor_move: Kfn_gpu_cb_cursor,
    prewrite: Kfn_gpu_cb_prewrite,
    cursor_img: Kfn_gpu_cb_cursor_img,
    scanout_bind: Kfn_gpu_cb_scanout_bind,
    scanout_flush: Kfn_gpu_cb_scanout_flush,
    scanout_unbind: Kfn_gpu_cb_scanout_unbind,
    gbuf: Kfn_gpu_cb_gbuf,
) -> u8 {
    crate::vga::enable_virtio_framebuffer(
        pixels,
        pixels2,
        width,
        height,
        stride,
        bgr != 0,
        flush,
        flush_rect,
        cursor_move,
        prewrite,
        cursor_img,
        scanout_bind,
        scanout_flush,
        scanout_unbind,
        gbuf,
    ) as u8
}

/// IRQ hook 表：kmod init 经 api.register_irq 登记，条目记录所属 kmod
/// slot，供运行时卸载时注销。
const IRQ_HOOK_MAX: usize = 16;
static IRQ_HOOKS: SpinLock<(usize, [(u8, unsafe extern "sysv64" fn(), u8); IRQ_HOOK_MAX])> =
    SpinLock::new((0, [(0, b_irq_nop, 0xFF); IRQ_HOOK_MAX]));

/// 正在执行 entry/init 的 kmod slot（0xFF = 无）。`driver_register` 与
/// `register_irq` 用它记录归属，卸载时据此判断占用。
static CURRENT_LOAD_SLOT: AtomicU8 = AtomicU8::new(0xFF);

pub fn current_loading_slot() -> u8 {
    CURRENT_LOAD_SLOT.load(Ordering::Acquire)
}

unsafe extern "sysv64" fn b_irq_nop() {}

/// IRQ 分发入口（idt_entry 驱动向量分支调用）。关中断上下文执行。
pub fn irq_dispatch(vector: u8) {
    // 锁内只取出匹配的 handler 地址,释放锁后再调用。若中断打断的
    // 正是同 CPU 上的 b_register_irq(持有同一把锁),在锁内调用
    // handler 会自死锁。
    let mut handlers: [Option<unsafe extern "sysv64" fn()>; IRQ_HOOK_MAX] = [None; IRQ_HOOK_MAX];
    let mut n = 0usize;
    {
        let hooks = IRQ_HOOKS.lock();
        for i in 0..hooks.0 {
            let (v, f, _) = hooks.1[i];
            if v == vector && n < IRQ_HOOK_MAX {
                handlers[n] = Some(f);
                n += 1;
            }
        }
    }
    for f in handlers.iter().take(n).flatten() {
        unsafe { f() };
    }
}

unsafe extern "sysv64" fn b_register_irq(vector: u8, handler: unsafe extern "sysv64" fn()) -> u8 {
    let mut hooks = IRQ_HOOKS.lock();
    if hooks.0 >= IRQ_HOOK_MAX {
        return 0;
    }
    let idx = hooks.0;
    hooks.1[idx] = (vector, handler, current_loading_slot());
    hooks.0 += 1;
    1
}

/// 注销某个 kmod slot 登记的全部 IRQ hook。卸载前调用。
fn remove_irq_hooks(slot: u8) {
    let mut hooks = IRQ_HOOKS.lock();
    let mut write = 0usize;
    for read in 0..hooks.0 {
        if hooks.1[read].2 != slot {
            hooks.1[write] = hooks.1[read];
            write += 1;
        }
    }
    hooks.0 = write;
}

// ---------------------------------------------------------------------------
// KmodApi（const 构造：全静态函数指针）
// ---------------------------------------------------------------------------

pub static KMOD_API: KmodApi = KmodApi {
    abi_version: KMOD_ABI_VERSION,
    page_size: crate::pmm::PAGE_SIZE as u32,
    serial_line: b_serial_line,
    serial_hex_line: b_serial_hex_line,
    diag_record: b_diag_record,
    inb: b_inb,
    inw: b_inw,
    inl: b_inl,
    outb: b_outb,
    outw: b_outw,
    outl: b_outl,
    alloc: b_alloc,
    free: b_free,
    alloc_kind: b_alloc_kind,
    inc_refcount: b_inc_refcount,
    phys_win: b_phys_win,
    map_physical_range: b_map_physical_range,
    map_mmio_high: b_map_mmio_high,
    anon_shm_alloc_id: b_shm_alloc_id,
    anon_shm_frame_insert: b_shm_insert,
    anon_shm_name_register: b_shm_name,
    current_pid: b_current_pid,
    current_tid: b_current_tid,
    wake_thread_irq_safe: b_wake_thread_irq_safe,
    block_current_ticks: b_block_current_ticks,
    cancel_and_wake_irq_safe: b_cancel_and_wake_irq_safe,
    now_ns: b_now_ns,
    ticks: b_ticks,
    lapic_id: b_lapic_id,
    flight_trace: b_flight_trace,
    driver_register: b_driver_register,
    driver_set_state: b_driver_set_state,
    store_register: b_store_register,
    store_detach: b_store_detach,
    vol_register_pending: b_vol_register_pending,
    vol_usb_detached: b_vol_usb_detached,
    fb_enable_virtio: b_fb_enable_virtio,
    register_irq: b_register_irq,

    // -- v1.1 追加区（顺序与 abi::kmod::KmodApi 一致）--
    free_frame: b_free_frame,
    free_frames: b_free_frames,
    phys_win_high: b_phys_win_high,
    map_mmio_2m: b_map_mmio_2m,
    map_phys_pages: b_map_phys_pages,
};

// ---------------------------------------------------------------------------
// exports 注册中心（无锁读：装载完成后指针永驻）
// ---------------------------------------------------------------------------

static EXPORTS: [AtomicPtr<KmodExports>; KMOD_SLOT_COUNT as usize] =
    [const { AtomicPtr::new(core::ptr::null_mut()) }; KMOD_SLOT_COUNT as usize];

/// 取某驱动族的 exports（未装载 = None）。
pub fn exports(kind: u32) -> Option<&'static KmodExports> {
    if kind >= KMOD_SLOT_COUNT {
        return None;
    }
    let p = EXPORTS[kind as usize].load(Ordering::Acquire);
    if p.is_null() { None } else { Some(unsafe { &*p }) }
}

/// 消费者快捷通道：按族取 ops 子表。
pub fn ahci_ops() -> Option<&'static AhciOps> {
    exports(KMOD_AHCI).map(|e| &e.ahci)
}
pub fn vblk_ops() -> Option<&'static VirtioBlkOps> {
    exports(KMOD_VIRTIO_BLK).map(|e| &e.vblk)
}
pub fn nvme_ops() -> Option<&'static NvmeOps> {
    exports(KMOD_NVME).map(|e| &e.nvme)
}
pub fn usb_ops() -> Option<&'static UsbOps> {
    exports(KMOD_XHCI).map(|e| &e.usb)
}
pub fn hid_ops() -> Option<&'static HidOps> {
    exports(KMOD_XHCI).map(|e| &e.hid)
}
/// sched::tick 的驱动 tick 通道（xhci；原
/// crate::xhci::tick 直调点统一改走这里）。
pub fn driver_tick() {
    if let Some(t) = usb_ops().and_then(|o| o.tick) {
        unsafe { t() };
    }
}
/// sys_udrv:登记 HID 报表等待者（先登记再 pop,压竞态窗口）。
pub fn hid_waiter_register(pid: u32, tid: u32) {
    if let Some(f) = hid_ops().and_then(|o| o.waiter_register) {
        unsafe { f(pid, tid) };
    }
}
/// sys_udrv:弹出一份原始 HID 中断报表;false = 队列空。报表体固定 8 字节。
pub fn hid_report_pop(kind: &mut u32, buf: &mut [u8; 8]) -> bool {
    match hid_ops().and_then(|o| o.report_pop) {
        Some(f) => unsafe { f(kind as *mut u32, buf.as_mut_ptr()) != 0 },
        None => false,
    }
}
/// sys_vol_scan:USB 热插拔对账（devmgr 进程上下文,IRQ 上下文禁入）。
pub fn usb_reconcile_volumes() {
    if let Some(f) = usb_ops().and_then(|o| o.reconcile_volumes) {
        unsafe { f() };
    }
}

// ---------------------------------------------------------------------------
// ELF64 装载核心
// ---------------------------------------------------------------------------

const ELF_MAGIC: [u8; 4] = [0x7f, b'E', b'L', b'F'];
const ELFCLASS_64: u8 = 2;
const EM_X86_64: u16 = 62;
const ET_EXEC: u16 = 2;
const PT_LOAD: u32 = 1;
const PHDR_MAX: usize = 16;
const ELF64_PHDR_SIZE: usize = 56;
const PF_X: u32 = 1;
const PF_W: u32 = 2;

// ---------------------------------------------------------------------------
// Kmod manifest / 装载状态
// ---------------------------------------------------------------------------

const MANIFEST_PATH: &str = "/System/drivers/kernel/kmods.manifest";
const MANIFEST_SIG_PATH: &str = "/System/drivers/kernel/kmods.manifest.sig";
const MANIFEST_MAX: usize = 16;

#[derive(Clone, Copy)]
struct ManifestEntry {
    name: [u8; 16],
    name_len: usize,
    slot: u8,
    boot: bool,
    phase: u8,
    version: [u8; 24],
    version_len: usize,
    hash: [u8; 32],
    hash_valid: bool,
}

impl ManifestEntry {
    const fn empty() -> Self {
        Self {
            name: [0; 16], name_len: 0, slot: 0, boot: false, phase: 0,
            version: [0; 24], version_len: 0, hash: [0; 32], hash_valid: false,
        }
    }
    fn name(&self) -> &str {
        core::str::from_utf8(&self.name[..self.name_len]).unwrap_or("?")
    }
    fn version(&self) -> &str {
        core::str::from_utf8(&self.version[..self.version_len]).unwrap_or("?")
    }
}

fn copy_str(dst: &mut [u8], value: &str) -> usize {
    let n = value.len().min(dst.len());
    dst[..n].copy_from_slice(&value.as_bytes()[..n]);
    n
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn parse_hash(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for i in 0..32 {
        let hi = hex_nibble(text.as_bytes()[i * 2])?;
        let lo = hex_nibble(text.as_bytes()[i * 2 + 1])?;
        out[i] = (hi << 4) | lo;
    }
    Some(out)
}

fn read_file(path: &str, max: usize) -> Option<Vec<u8>> {
    let stat = crate::fs_driver::FsBackend::for_path(path).stat(path).ok()?;
    if stat.size == 0 || stat.size as usize > max {
        return None;
    }
    let mut buf = Vec::new();
    buf.resize(stat.size as usize, 0u8);
    let backend = crate::fs_driver::FsBackend::for_path(path);
    let mut done = 0usize;
    while done < buf.len() {
        match backend.read_at(path, done as u64, &mut buf[done..]) {
            Ok(0) => break,
            Ok(n) => done += n,
            Err(_) => return None,
        }
    }
    buf.truncate(done);
    Some(buf)
}

fn parse_sig(raw: &[u8]) -> Option<[u8; 64]> {
    let text = core::str::from_utf8(raw).ok()?.trim();
    if text.len() != 128 {
        return None;
    }
    let mut out = [0u8; 64];
    for i in 0..64 {
        let hi = hex_nibble(text.as_bytes()[i * 2])?;
        let lo = hex_nibble(text.as_bytes()[i * 2 + 1])?;
        out[i] = (hi << 4) | lo;
    }
    Some(out)
}

/// 读取并**验签** kmod 清单。签名缺失/不匹配时返回空表（不装载任何模块），
/// 绝不回退到未签名清单。
fn read_manifest() -> Vec<ManifestEntry> {
    let Some(raw) = read_file(MANIFEST_PATH, 64 * 1024) else {
        return Vec::new();
    };
    let Some(sig_raw) = read_file(MANIFEST_SIG_PATH, 512) else {
        crate::dmesg::log(
            crate::dmesg::LOG_ERR,
            "[KMOD] kmods.manifest.sig missing; refusing all modules",
        );
        return Vec::new();
    };
    let Some(sig) = parse_sig(&sig_raw) else {
        crate::dmesg::log(
            crate::dmesg::LOG_ERR,
            "[KMOD] kmods.manifest.sig malformed; refusing all modules",
        );
        return Vec::new();
    };
    if bundle_core::trust::verify_with_key(&KMOD_PUBKEY, &raw, &sig).is_err() {
        crate::dmesg::log(
            crate::dmesg::LOG_ERR,
            "[KMOD] kmods.manifest signature invalid; refusing all modules",
        );
        return Vec::new();
    }
    parse_manifest(&raw)
}

fn parse_manifest(raw: &[u8]) -> Vec<ManifestEntry> {
    let mut entries = Vec::new();
    let Ok(text) = core::str::from_utf8(raw) else {
        return entries;
    };
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut fields = line.split_whitespace();
        let Some(name) = fields.next() else { continue };
        let Some(slot) = fields.next().and_then(|v| v.parse::<u8>().ok()) else { continue };
        let Some(boot) = fields.next() else { continue };
        let Some(phase) = fields.next().and_then(|v| v.parse::<u8>().ok()) else { continue };
        let Some(version) = fields.next() else { continue };
        let Some(hash) = fields.next().and_then(parse_hash) else { continue };
        if slot as u32 >= KMOD_SLOT_COUNT || entries.len() >= MANIFEST_MAX {
            continue;
        }
        let mut entry = ManifestEntry::empty();
        entry.name_len = copy_str(&mut entry.name, name);
        entry.slot = slot;
        entry.boot = boot == "1";
        entry.phase = phase;
        entry.version_len = copy_str(&mut entry.version, version);
        entry.hash = hash;
        entry.hash_valid = true;
        entries.push(entry);
    }
    entries
}

/// 内核侧最近一次装载结果。`state`: 0=loaded 1=failed 2=pending 3=disabled。
const KMOD_STATE_LOADED: u8 = 0;
const KMOD_STATE_FAILED: u8 = 1;
const KMOD_STATE_DISABLED: u8 = 3;

#[derive(Clone, Copy)]
struct KmodStatus {
    name: [u8; 16],
    name_len: usize,
    slot: u8,
    state: u8,
    version: [u8; 24],
    version_len: usize,
    hash: [u8; 32],
    hash_valid: bool,
    path: [u8; 72],
    path_len: usize,
    error: [u8; 48],
    error_len: usize,
}

impl KmodStatus {
    const fn empty() -> Self {
        Self {
            name: [0; 16], name_len: 0, slot: 0, state: KMOD_STATE_FAILED,
            version: [0; 24], version_len: 0, hash: [0; 32], hash_valid: false,
            path: [0; 72], path_len: 0, error: [0; 48], error_len: 0,
        }
    }
}

static KMOD_STATUS: SpinLock<(usize, [KmodStatus; MANIFEST_MAX])> =
    SpinLock::new((0, [KmodStatus::empty(); MANIFEST_MAX]));

fn status_record(
    name: &str,
    slot: u32,
    state: u8,
    version: &str,
    hash: Option<&[u8; 32]>,
    path: &str,
    error: &str,
) {
    let mut table = KMOD_STATUS.lock();
    let mut index = None;
    for i in 0..table.0 {
        if table.1[i].slot as u32 == slot {
            index = Some(i);
            break;
        }
    }
    let i = match index {
        Some(i) => i,
        None => {
            if table.0 >= MANIFEST_MAX {
                return;
            }
            let i = table.0;
            table.0 += 1;
            i
        }
    };
    let entry = &mut table.1[i];
    *entry = KmodStatus::empty();
    entry.name_len = copy_str(&mut entry.name, name);
    entry.slot = slot as u8;
    entry.state = state;
    entry.version_len = copy_str(&mut entry.version, version);
    if let Some(hash) = hash {
        entry.hash = *hash;
        entry.hash_valid = true;
    }
    entry.path_len = copy_str(&mut entry.path, path);
    entry.error_len = copy_str(&mut entry.error, error);
}

/// 运行时装载错误（syscall 层映射为 errno）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KmodLoadError {
    Missing,
    Exists,
    BootOnly,
    Invalid,
    Io,
}

static KMOD_LOADING: [AtomicBool; KMOD_SLOT_COUNT as usize] =
    [const { AtomicBool::new(false) }; KMOD_SLOT_COUNT as usize];

/// 每个成功装载的 kmod 占用的镜像页 (slot, VA, phys)，卸载时回收。
static KMOD_IMAGE_PAGES: SpinLock<Vec<(u8, usize, u64)>> = SpinLock::new(Vec::new());

fn release_page_list(pages: &[(usize, u64)]) {
    let mut i = 0usize;
    while i < pages.len() {
        let mut end = i;
        while end + 1 < pages.len()
            && pages[end + 1].0 == pages[end].0 + crate::pmm::PAGE_SIZE
        {
            end += 1;
        }
        let _ = crate::vmm::unmap_kernel_aperture(pages[i].0, end - i + 1);
        for &(_, phys) in &pages[i..=end] {
            crate::pmm::free_frame(phys);
        }
        i = end + 1;
    }
}

fn release_pages3(pages: &[(usize, u64, u8)]) {
    let mut i = 0usize;
    while i < pages.len() {
        let mut end = i;
        while end + 1 < pages.len()
            && pages[end + 1].0 == pages[end].0 + crate::pmm::PAGE_SIZE
        {
            end += 1;
        }
        let _ = crate::vmm::unmap_kernel_aperture(pages[i].0, end - i + 1);
        for &(_, phys, _) in &pages[i..=end] {
            crate::pmm::free_frame(phys);
        }
        i = end + 1;
    }
}

fn release_slot_pages(slot: u8) {
    let mut pages = {
        let mut tracked = KMOD_IMAGE_PAGES.lock();
        let mut pages = Vec::new();
        let mut i = 0usize;
        while i < tracked.len() {
            if tracked[i].0 == slot {
                let (_, va, phys) = tracked.remove(i);
                pages.push((va, phys));
            } else {
                i += 1;
            }
        }
        pages
    };
    pages.sort_by_key(|(va, _)| *va);
    release_page_list(&pages);
}

fn track_slot_pages(slot: u8, pages: &[(usize, u64, u8)]) {
    let mut tracked = KMOD_IMAGE_PAGES.lock();
    tracked.retain(|(owner, _, _)| *owner != slot);
    for &(va, phys, _) in pages {
        tracked.push((slot, va, phys));
    }
}

struct PageGuard<'a> {
    pages: &'a [(usize, u64, u8)],
    armed: bool,
}

impl Drop for PageGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            release_pages3(self.pages);
        }
    }
}


fn load_runtime_inner(entry: &ManifestEntry) -> Result<(), KmodLoadError> {
    let Some((path, image, expected)) = resolve_disk_module(entry) else {
        status_record(
            entry.name(), entry.slot as u32, KMOD_STATE_FAILED,
            entry.version(), None, &alloc::format!(
                "/System/drivers/kernel/{}.kmod", entry.name()
            ), "missing",
        );
        return Err(KmodLoadError::Missing);
    };
    if let Some(expected) = expected {
        if sha256(&image) != expected {
            status_record(
                entry.name(), entry.slot as u32, KMOD_STATE_FAILED,
                entry.version(), Some(&expected), &path, "hash mismatch",
            );
            return Err(KmodLoadError::Io);
        }
    }
    match load_elf(entry.slot as u32, &image) {
        Ok(_) => {
            status_record(
                entry.name(), entry.slot as u32, KMOD_STATE_LOADED,
                entry.version(), expected.as_ref(), &path, "",
            );
            Ok(())
        }
        Err(e) => {
            crate::dmesg::log(
                crate::dmesg::LOG_WARN,
                &alloc::format!("[KMOD] runtime load failed: {}", e),
            );
            status_record(
                entry.name(), entry.slot as u32, KMOD_STATE_FAILED,
                entry.version(), expected.as_ref(), &path, e,
            );
            Err(KmodLoadError::Invalid)
        }
    }
}

/// 运行时装载一个清单里的非引导模块。只允许装载**尚未占用**的 slot；
/// 已加载的模块不会重新映射（避免覆盖正在使用的 exports）。
/// 卸载仍未支持：需要 quiesce/DMA/refcount，见 0007 Phase B。
pub fn load_runtime(name: &str) -> Result<(), KmodLoadError> {
    if name.is_empty()
        || name.len() >= 16
        || !name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return Err(KmodLoadError::Invalid);
    }
    let manifest = read_manifest();
    let Some(entry) = manifest.iter().find(|entry| entry.name() == name) else {
        return Err(KmodLoadError::Missing);
    };
    if entry.boot {
        return Err(KmodLoadError::BootOnly);
    }
    let slot = entry.slot as usize;
    if slot >= KMOD_SLOT_COUNT as usize
        || !EXPORTS[slot].load(Ordering::Acquire).is_null()
    {
        return Err(KmodLoadError::Exists);
    }
    if KMOD_LOADING[slot].swap(true, Ordering::AcqRel) {
        return Err(KmodLoadError::Exists);
    }
    let result = load_runtime_inner(entry);
    KMOD_LOADING[slot].store(false, Ordering::Release);
    result
}

/// 运行时卸载错误（syscall 层映射为 errno）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KmodUnloadError {
    Missing,
    Busy,
    Unsupported,
    BootOnly,
    Io,
}

fn kmod_name_for_device(device: &str) -> Option<String> {
    let manifest = read_manifest();
    if let Some(slot) = crate::driver::driver_kmod_slot_for_name(device) {
        if let Some(entry) = manifest.iter().find(|entry| entry.slot == slot) {
            return Some(entry.name().to_string());
        }
    }
    // 没有驱动登记（例如未注册的控制器）时，允许设备名本身就是 kmod 名。
    manifest
        .iter()
        .find(|entry| entry.name() == device)
        .map(|entry| entry.name().to_string())
}

fn manifest_entry(name: &str) -> Option<ManifestEntry> {
    read_manifest().into_iter().find(|entry| entry.name() == name)
}

/// 内核设备绑定的实际语义：确保对应 kmod 已装载。
pub fn bind_device(device: &str) -> Result<(), KmodLoadError> {
    let Some(name) = kmod_name_for_device(device) else {
        return Err(KmodLoadError::Missing);
    };
    let Some(entry) = manifest_entry(&name) else {
        return Err(KmodLoadError::Missing);
    };
    let slot = entry.slot as usize;
    if slot < KMOD_SLOT_COUNT as usize && !EXPORTS[slot].load(Ordering::Acquire).is_null() {
        return Ok(());
    }
    load_runtime(&name)
}

/// 内核设备解绑：只允许非 boot-critical 且无活跃设备的模块。
pub fn unbind_device(device: &str) -> Result<(), KmodUnloadError> {
    let Some(name) = kmod_name_for_device(device) else {
        return Err(KmodUnloadError::Missing);
    };
    let Some(entry) = manifest_entry(&name) else {
        return Err(KmodUnloadError::Missing);
    };
    if entry.boot {
        return Err(KmodUnloadError::BootOnly);
    }
    unload_runtime(&name)
}

pub fn reset_device(device: &str) -> Result<(), KmodUnloadError> {
    let Some(name) = kmod_name_for_device(device) else {
        return Err(KmodUnloadError::Missing);
    };
    if let Some(entry) = manifest_entry(&name) {
        if entry.boot {
            return Err(KmodUnloadError::BootOnly);
        }
    }
    match unload_runtime(&name) {
        Ok(()) | Err(KmodUnloadError::Missing) => {}
        Err(e) => return Err(e),
    }
    bind_device(device).map_err(|_| KmodUnloadError::Io)
}


/// 运行时卸载：先调用驱动的 shutdown（停 DMA/IRQ/复位设备），确认没有
/// 活跃驱动登记后清 exports，再 unmap 并释放该 slot 的镜像页。
pub fn unload_runtime(name: &str) -> Result<(), KmodUnloadError> {
    let manifest = read_manifest();
    let Some(entry) = manifest.iter().find(|entry| entry.name() == name) else {
        return Err(KmodUnloadError::Missing);
    };
    let slot = entry.slot as usize;
    if slot >= KMOD_SLOT_COUNT as usize {
        return Err(KmodUnloadError::Missing);
    }
    let exports_ptr = EXPORTS[slot].load(Ordering::Acquire);
    if exports_ptr.is_null() {
        return Err(KmodUnloadError::Missing);
    }
    if crate::driver::driver_kmod_active(entry.slot) {
        return Err(KmodUnloadError::Busy);
    }
    let exports = unsafe { &*exports_ptr };
    let Some(shutdown) = exports.shutdown else {
        return Err(KmodUnloadError::Unsupported);
    };
    match unsafe { shutdown() } {
        0 => {}
        1 => return Err(KmodUnloadError::Busy),
        _ => {
            status_record(
                entry.name(), entry.slot as u32, KMOD_STATE_FAILED,
                entry.version(), None, "unload", "shutdown failed",
            );
            return Err(KmodUnloadError::Io);
        }
    }
    remove_irq_hooks(entry.slot);
    crate::driver::driver_clear_kmod(entry.slot);
    EXPORTS[slot].store(core::ptr::null_mut(), Ordering::Release);
    release_slot_pages(entry.slot);
    status_record(
        entry.name(), entry.slot as u32, KMOD_STATE_DISABLED,
        entry.version(), None, entry.name(), "",
    );
    Ok(())
}

/// 文本状态（`/sys/kmod`、`devmgr kmods`）：每行一个模块。
pub fn status_text() -> String {
    let mut out = String::new();
    let (count, table) = {
        let locked = KMOD_STATUS.lock();
        (locked.0, locked.1)
    };
    for i in 0..count {
        let entry = &table[i];
        let name = core::str::from_utf8(&entry.name[..entry.name_len]).unwrap_or("?");
        let version = core::str::from_utf8(&entry.version[..entry.version_len]).unwrap_or("-");
        let path = core::str::from_utf8(&entry.path[..entry.path_len]).unwrap_or("-");
        let error = core::str::from_utf8(&entry.error[..entry.error_len]).unwrap_or("");
        let state = match entry.state {
            KMOD_STATE_LOADED => "loaded",
            KMOD_STATE_DISABLED => "disabled",
            _ => "failed",
        };
        let hash = if entry.hash_valid {
            let mut text = String::new();
            for byte in entry.hash.iter() {
                let _ = write!(&mut text, "{:02x}", byte);
            }
            text
        } else {
            String::from("-")
        };
        let _ = writeln!(
            &mut out,
            "name={} slot={} state={} version={} hash={} path={} error={}",
            name, entry.slot, state, version, hash, path, error
        );
    }
    out
}


#[repr(C, packed)]
struct Elf64PhdrView {
    p_type: u32,
    p_flags: u32,
    p_offset: u64,
    p_vaddr: u64,
    p_paddr: u64,
    p_filesz: u64,
    p_memsz: u64,
    p_align: u64,
}

fn phdr_at(image: &[u8], index: usize) -> Option<Elf64PhdrView> {
    if image.len() < 64 {
        return None;
    }
    let phoff = u64::from_le_bytes(image[32..40].try_into().ok()?) as usize;
    let phentsize = u16::from_le_bytes(image[54..56].try_into().ok()?) as usize;
    if phentsize != ELF64_PHDR_SIZE {
        return None;
    }
    let off = phoff.checked_add(index.checked_mul(phentsize)?)?;
    let end = off.checked_add(core::mem::size_of::<Elf64PhdrView>())?;
    if end > image.len() {
        return None;
    }
    // packed 结构直接 from_raw_parts 读取（镜像内对齐无保证）。
    Some(unsafe { core::ptr::read_unaligned(image.as_ptr().add(off) as *const Elf64PhdrView) })
}

/// 装载一个 .kmod 镜像到它的专属槽位并调入口。
///
/// 步骤：ELF64 头校验 → 逐 PT_LOAD 段独立取帧 → 先以 RW 映射并拷贝 →
/// 再按段权限重映射（text RX / rodata R / data RW，均带 NX 除 text）→ 调
/// `kmod_main(&KMOD_API)` 拿 exports → 校验 ABI/kind → 调 `exports.init`。
/// 失败路径通过 PageGuard 回滚已映射的页并释放帧；装载成功后页表项登记
/// 在 KMOD_IMAGE_PAGES，供运行时卸载回收。
///
/// PTE 权限：text 页 RX、rodata 页 R+NX、data/bss 页 RW+NX。链接脚本
/// 至少保证可写段不与可执行段共用页；若镜像出现同一页既 W 又 X，直接
/// 拒绝装载。先 RW 映射完成拷贝，再重映射为最终权限，避免在 RX 页上
/// 写入触发 #PF。
pub fn load_elf(kind: u32, image: &[u8]) -> Result<&'static KmodExports, &'static str> {
    if kind >= KMOD_SLOT_COUNT {
        return Err("kmod kind out of range");
    }
    if image.len() < 64 {
        return Err("kmod image too short");
    }
    if image[0..4] != ELF_MAGIC || image[4] != ELFCLASS_64 {
        return Err("kmod bad ELF magic/class");
    }
    let e_type = u16::from_le_bytes(image[16..18].try_into().unwrap());
    let e_machine = u16::from_le_bytes(image[18..20].try_into().unwrap());
    let e_entry = u64::from_le_bytes(image[24..32].try_into().unwrap());
    let e_phnum = u16::from_le_bytes(image[56..58].try_into().unwrap()) as usize;
    if e_type != ET_EXEC || e_machine != EM_X86_64 {
        return Err("kmod not static x86-64 ELF");
    }
    let slot_base = kmod_slot_base(kind);
    if e_entry < slot_base || e_entry >= slot_base + KMOD_SLOT_SIZE {
        // 防呆：入口必须落在该族槽位区间内（构建产物与 slot 表漂移）。
        // 入口符号不必恰在槽位基址——链接器把 kmod_main 放在镜像头部之后。
        return Err("kmod entry outside slot");
    }
    if e_phnum == 0 || e_phnum > PHDR_MAX {
        return Err("kmod phnum out of range");
    }
    let slot_end = slot_base + KMOD_SLOT_SIZE;

    struct Segment {
        vaddr: u64,
        memsz: u64,
        filesz: u64,
        offset: u64,
        flags: u32,
    }
    let mut segments: Vec<Segment> = Vec::new();
    for i in 0..e_phnum {
        let ph = phdr_at(image, i).ok_or("kmod phdr out of range")?;
        if ph.p_type != PT_LOAD {
            continue;
        }
        if ph.p_filesz > ph.p_memsz {
            return Err("kmod filesz exceeds memsz");
        }
        if ph.p_align != 0 && !ph.p_align.is_power_of_two() {
            return Err("kmod bad segment alignment");
        }
        let vaddr_end = ph.p_vaddr.checked_add(ph.p_memsz).ok_or("kmod vaddr overflow")?;
        if ph.p_vaddr < slot_base || vaddr_end > slot_end {
            return Err("kmod segment outside slot");
        }
        let file_end = ph.p_offset.checked_add(ph.p_filesz).ok_or("kmod offset overflow")?;
        if file_end > image.len() as u64 {
            return Err("kmod filesz exceeds image");
        }
        if ph.p_memsz == 0 {
            continue;
        }
        segments.push(Segment {
            vaddr: ph.p_vaddr,
            memsz: ph.p_memsz,
            filesz: ph.p_filesz,
            offset: ph.p_offset,
            flags: ph.p_flags,
        });
    }
    if segments.is_empty() {
        return Err("kmod has no loadable segments");
    }
    if !segments
        .iter()
        .any(|s| e_entry >= s.vaddr && e_entry < s.vaddr + s.memsz)
    {
        return Err("kmod entry outside segments");
    }

    // 每页权限：bit0=可写，bit1=可执行。链接脚本已按页对齐，正常不会
    // 出现同一页既 W 又 X；出现即视为恶意/错误镜像。
    let mut pages: Vec<(usize, u64, u8)> = Vec::new(); // (VA 页, 物理帧, rights)
    for segment in &segments {
        if segment.flags & PF_W != 0 && segment.flags & PF_X != 0 {
            return Err("kmod W+X segment");
        }
        let start = (segment.vaddr as usize) & !(crate::pmm::PAGE_SIZE - 1);
        let end = ((segment.vaddr + segment.memsz) as usize + crate::pmm::PAGE_SIZE - 1)
            & !(crate::pmm::PAGE_SIZE - 1);
        let mut page = start;
        while page < end {
            let mut rights = 0u8;
            if segment.flags & PF_W != 0 { rights |= 1; }
            if segment.flags & PF_X != 0 { rights |= 2; }
            if let Some(entry) = pages.iter_mut().find(|(va, _, _)| *va == page) {
                if (entry.2 & 1 != 0 && rights & 2 != 0)
                    || (entry.2 & 2 != 0 && rights & 1 != 0)
                {
                    release_pages3(&pages);
                    return Err("kmod W+X page");
                }
                entry.2 |= rights;
            } else {
                let Some(phys) = crate::pmm::alloc_kind(crate::pmm::FrameKind::Any) else {
                    release_pages3(&pages);
                    return Err("kmod no frames");
                };
                pages.push((page, phys, rights));
            }
            page += crate::pmm::PAGE_SIZE;
        }
    }
    pages.sort_by_key(|(va, _, _)| *va);
    let mut page_guard = PageGuard { pages: &pages, armed: true };

    // 拷贝阶段统一 RW（+NX）：text 的最终 RX 权限在拷贝后重映射。
    let nx = crate::vmm::cpu_has_nx();
    let copy_flags = crate::vmm::PTE_PRESENT
        | crate::vmm::PTE_WRITABLE
        | if nx { crate::vmm::PTE_NX } else { 0 };
    for &(va, phys, _) in pages.iter() {
        if !crate::vmm::map_kernel_aperture(va, &[phys], copy_flags) {
            return Err("kmod aperture map failed");
        }
    }

    // 段内容拷贝（filesz）+ BSS 清零（memsz 尾差）。
    for segment in &segments {
        let dst = segment.vaddr as *mut u8;
        let filesz = segment.filesz as usize;
        unsafe {
            core::ptr::copy_nonoverlapping(
                image.as_ptr().add(segment.offset as usize),
                dst,
                filesz,
            );
            if segment.memsz > segment.filesz {
                core::ptr::write_bytes(dst.add(filesz), 0, (segment.memsz - segment.filesz) as usize);
            }
        }
    }

    // 最终权限：连续且权限相同的页合并成一次映射。
    let mut run = 0;
    while run < pages.len() {
        let mut end = run;
        while end + 1 < pages.len()
            && pages[end + 1].0 == pages[end].0 + crate::pmm::PAGE_SIZE
            && pages[end + 1].2 == pages[run].2
        {
            end += 1;
        }
        let mut flags = crate::vmm::PTE_PRESENT;
        if pages[run].2 & 1 != 0 {
            flags |= crate::vmm::PTE_WRITABLE;
        }
        if pages[run].2 & 2 == 0 && nx {
            flags |= crate::vmm::PTE_NX;
        }
        let frames: Vec<u64> = pages[run..=end].iter().map(|(_, phys, _)| *phys).collect();
        if !crate::vmm::map_kernel_aperture(pages[run].0, &frames, flags) {
            return Err("kmod aperture protect failed");
        }
        run = end + 1;
    }

    // 调入口拿 exports。
    let entry: unsafe extern "sysv64" fn(*const KmodApi) -> *const KmodExports =
        unsafe { core::mem::transmute(e_entry) };
    let exports_ptr = unsafe { entry(&KMOD_API) };
    if exports_ptr.is_null() {
        return Err("kmod entry returned null");
    }
    let exports: &'static KmodExports = unsafe { &*exports_ptr };
    if exports.abi_version != KMOD_ABI_VERSION {
        return Err("kmod abi version mismatch");
    }
    if exports.kind != kind {
        return Err("kmod kind mismatch");
    }
    if let Some(init) = exports.init {
        let previous = CURRENT_LOAD_SLOT.swap(kind as u8, Ordering::AcqRel);
        let rc = unsafe { init() };
        CURRENT_LOAD_SLOT.store(previous, Ordering::Release);
        if rc != 0 {
            return Err("kmod init failed");
        }
    }
    EXPORTS[kind as usize].store(exports_ptr as *mut KmodExports, Ordering::Release);
    track_slot_pages(kind as u8, &pages);
    page_guard.armed = false;
    Ok(exports)
}

// ---------------------------------------------------------------------------
// 装载入口：引导（BootInfo v4）与盘上（根文件系统已挂载）
// ---------------------------------------------------------------------------

/// 装载 BootInfo v4 交接的引导模块（ahci/virtio_blk/nvme：forma-boot
/// 从 ESP 读入、AllocatePages 固定的物理区）。在挂盘 worker 里、任何
/// 块设备访问之前调用。模块名/版本在挂载后由 [`annotate_boot_modules`]
/// 从 /System 清单补全（ESP 清单此刻还读不到）。
pub fn load_boot_modules(info: &crate::boot_info::BootInfo) {
    if info.kmods.is_null() {
        return;
    }
    for i in 0..info.kmods_len.min(KMOD_BOOT_MAX) {
        let region = unsafe { &*info.kmods.add(i) };
        if region.phys == 0 || region.len == 0 {
            status_record("?", region.slot, KMOD_STATE_FAILED, "-", None, "esp", "missing");
            continue;
        }
        let slot = region.slot;
        // 镜像跨多页且是 LOADER_DATA（PMM 不管理 → 高端预映射不覆盖）；
        // phys_win 只保证单页，越界页直接 #PF（实测 CR2=镜像第二页）。
        // 先 map_physical_range 全程铺页（vga.rs 帧缓冲同款），再取裸指针。
        if !crate::vmm::map_physical_range(region.phys, region.len as usize) {
            crate::dmesg::log(crate::dmesg::LOG_WARN, "[KMOD] boot module phys range overflow");
            status_record("?", slot, KMOD_STATE_FAILED, "-", None, "esp", "phys range overflow");
            continue;
        }
        let image = unsafe {
            core::slice::from_raw_parts(crate::vmm::phys_win(region.phys), region.len as usize)
        };
        let label = alloc::format!("slot-{}", slot);
        match load_elf(slot, image) {
            Ok(_) => status_record(&label, slot, KMOD_STATE_LOADED, "-", None, "esp", ""),
            Err(e) => {
                crate::dmesg::log(
                    crate::dmesg::LOG_WARN,
                    &alloc::format!("[KMOD] boot module load failed: {}", e),
                );
                status_record(&label, slot, KMOD_STATE_FAILED, "-", None, "esp", e);
            }
        }
    }
}

/// 挂载后补全引导模块的名称/版本/hash（清单在 /System）。
/// 不重新校验 hash：镜像已在 ESP 侧进入内存，事后校验无法阻止执行，
/// 引导链完整性由系统镜像/A-B 更新负责。
pub fn annotate_boot_modules() {
    let manifest = read_manifest();
    for entry in manifest.iter().filter(|entry| entry.boot) {
        let mut table = KMOD_STATUS.lock();
        for i in 0..table.0 {
            if table.1[i].slot == entry.slot {
                let status = &mut table.1[i];
                status.name_len = copy_str(&mut status.name, entry.name());
                status.version_len = copy_str(&mut status.version, entry.version());
                if entry.hash_valid {
                    status.hash = entry.hash;
                    status.hash_valid = true;
                }
                status.path_len = copy_str(&mut status.path, "esp");
                break;
            }
        }
    }
}

/// 解析盘上模块：kmod 驱动包是普通 fpm 系统包的内容，统一位于
/// `/System/drivers/kernel/<name>.kmod`，版本随系统镜像/系统更新走。
fn resolve_disk_module(entry: &ManifestEntry) -> Option<(String, Vec<u8>, Option<[u8; 32]>)> {
    let path = alloc::format!("/System/drivers/kernel/{}.kmod", entry.name());
    let image = read_file(&path, 4 * 1024 * 1024)?;
    Some((path, image, entry.hash_valid.then_some(entry.hash)))
}

fn sha256(image: &[u8]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(image);
    hasher.finalize().into()
}

/// 按 /System 清单装载某一阶段的盘上模块（phase 1: xhci/virtio_net，
/// phase 2: virtio_gpu）。失败只记录状态，不阻塞启动。
pub fn load_manifest_modules(phase: u8) {
    let entries = read_manifest();
    crate::idt::serial_line(&alloc::format!(
        "[KMOD] phase {}: manifest entries={}",
        phase,
        entries.len()
    ));
    for entry in entries {
        if entry.boot || entry.phase != phase {
            continue;
        }
        crate::idt::serial_line(&alloc::format!(
            "[KMOD] phase {}: loading {} slot={}",
            phase,
            entry.name(),
            entry.slot
        ));
        let Some((path, image, expected)) = resolve_disk_module(&entry) else {
            crate::idt::serial_line(&alloc::format!(
                "[KMOD] {} missing on disk (/System/drivers/kernel/{}.kmod)",
                entry.name(),
                entry.name()
            ));
            status_record(
                entry.name(), entry.slot as u32, KMOD_STATE_FAILED,
                entry.version(), None, &alloc::format!(
                    "/System/drivers/kernel/{}.kmod", entry.name()
                ), "missing",
            );
            continue;
        };
        crate::idt::serial_hex_line("[KMOD]   image bytes=", image.len() as u64);
        if let Some(expected) = expected {
            let actual = sha256(&image);
            if actual != expected {
                crate::dmesg::log(
                    crate::dmesg::LOG_WARN,
                    &alloc::format!("[KMOD] {} hash mismatch", entry.name()),
                );
                status_record(
                    entry.name(), entry.slot as u32, KMOD_STATE_FAILED,
                    entry.version(), Some(&expected), &path, "hash mismatch",
                );
                continue;
            }
        }
        match load_elf(entry.slot as u32, &image) {
            Ok(_) => {
                crate::idt::serial_line(&alloc::format!(
                    "[KMOD] {} loaded (slot {}), calling init",
                    entry.name(),
                    entry.slot
                ));
                status_record(
                    entry.name(), entry.slot as u32, KMOD_STATE_LOADED,
                    entry.version(), expected.as_ref(), &path, "",
                )
            }
            Err(e) => {
                crate::idt::serial_line(&alloc::format!(
                    "[KMOD] {} load_elf failed: {}",
                    entry.name(),
                    e
                ));
                crate::dmesg::log(
                    crate::dmesg::LOG_WARN,
                    &alloc::format!("[KMOD] disk module load failed: {}", e),
                );
                status_record(
                    entry.name(), entry.slot as u32, KMOD_STATE_FAILED,
                    entry.version(), expected.as_ref(), &path, e,
                )
            }
        }
    }
}
