//! Kmod ABI：内核态可装载驱动模块（.kmod）的双向契约。
//!
//! 这是「内核态驱动从内核镜像中分离」（kext/ko 化）的接口层，内核
//! （src/core/kmod.rs 装载器）与各 kmod crate（kmods/）共同依赖本模块。
//!
//! ## 二进制格式
//! .kmod 是一个**固定基址**的静态 ELF（`-C relocation-model=static` +
//! `-C code-model=large`）：每个驱动族被链接到自己的专用 16 GiB 虚拟
//! 槽位。
//! 由此实现两条铁律：
//!   1. **零符号解析**——kmod 不引用任何内核符号，全部内核服务经
//!      [`KmodApi`] 函数表传入；
//!   2. **零重定位**——装载器只做 ELF 段拷贝 + 页表映射 + 调入口，
//!      不处理任何 relocation 记录。
//!
//! ## 槽位（VA 区在 PML4[300]，`map_kernel_aperture` 要求 slot>=256）
//!   slot 0 = ahci         0xFFFF_9600_0000_0000
//!   slot 1 = virtio_blk   0xFFFF_9604_0000_0000
//!   slot 2 = xhci         0xFFFF_9608_0000_0000
//!   slot 3 = virtio_gpu   0xFFFF_960C_0000_0000
//!   slot 4 = virtio_net   0xFFFF_9610_0000_0000
//! ahci/virtio_blk 是引导关键（挂盘必需）：forma-boot 从 ESP 读出后经
//! BootInfo v4 的内存区交给内核；xhci/virtio_gpu/virtio_net 在根文件
//! 系统挂载后由内核从 /System/drivers/kernel/ 读盘装载。
//!
//! ## 入口约定
//! ```c
//! KmodExports *kmod_main(const KmodApi *api);
//! ```
//! `kmod_main` 保存 api 指针、构造 exports 表并返回。装载器随后调用
//! `exports.init()`（此时 IRQ 尚未注册，init 完成后装载器才开放中断
//! 分发），失败即卸载。
//!
//! ## 中断
//! kmod 在 `init` 内部经 `api.register_irq` 注册自己的 handler（如
//! xHCI MSI vector 68）；idt_entry 的 41..43/64..69 分支改为查
//! `crate::kmod` 的 IRQ hook 表。
//!
//! ## 布局纪律
//! 本文件所有结构 `#[repr(C)]`、字段顺序即 ABI，禁止重排/插入；
//! 跨结构传递一律 sysv64 调用约定；`Option<extern fn>` 依赖 Rust
//! niche 优化（None == 0），是 FFI-safe 的官方契约。

#![allow(non_camel_case_types)]

// ---------------------------------------------------------------------------
// 常量
// ---------------------------------------------------------------------------

/// ABI 版本；内核与 kmod 双侧编译时断言一致。
pub const KMOD_ABI_VERSION: u32 = 5;

/// kmod 槽位 VA 基址（PML4[300]）。装载器用它 + slot 序号算链接基址。
pub const KMOD_AREA_BASE: u64 = 0xFFFF_9600_0000_0000;
/// 每 slot 16 GiB（0x4_0000_0000）：与各 kmod link.ld 的实际槽位基址
/// （0x9600/0x9604/0x9608/0x960c/0x9610/0x9614）一致；驱动镜像 KB~百 KB 级，
/// 剩余区间留给 RW 段与堆的延展。PML4[300] 覆盖 512 GiB，6 槽绰绰。
/// （历史值 0x0400_0000=64MB 与 link.ld 漂移——装载器按 64MB 算出的
/// slot 基址比实际链接地址低 16GB，kind 1..4 全部被 entry-in-slot 检查
/// 误拒，实测 2026-10-16。）
pub const KMOD_SLOT_SIZE: u64 = 0x4_0000_0000;
pub const KMOD_SLOT_COUNT: u32 = 6;

/// 驱动族编号（= slot 序号）。
pub const KMOD_AHCI: u32 = 0;
pub const KMOD_VIRTIO_BLK: u32 = 1;
pub const KMOD_XHCI: u32 = 2;
pub const KMOD_VIRTIO_GPU: u32 = 3;
pub const KMOD_NVME: u32 = 5;

pub const fn kmod_slot_base(slot: u32) -> u64 {
    KMOD_AREA_BASE + (slot as u64) * KMOD_SLOT_SIZE
}

/// blkcache `StoreKind` 的 ABI 值（内核侧 enum 无显式判别值，桥接层映射）。
pub const KMOD_STORE_ROOT: u32 = 0;
pub const KMOD_STORE_AHCI: u32 = 1;
pub const KMOD_STORE_USB: u32 = 2;
pub const KMOD_STORE_NVME: u32 = 3;

/// devmgr 设备类别（与 driver::DeviceClass 的 #[repr(u32)] 一致）。
pub const KMOD_CLASS_CONSOLE: u32 = 0;
pub const KMOD_CLASS_KEYBOARD: u32 = 1;
pub const KMOD_CLASS_BLOCK: u32 = 2;
pub const KMOD_CLASS_DISPLAY: u32 = 3;
pub const KMOD_CLASS_TIMER: u32 = 4;
pub const KMOD_CLASS_NETWORK: u32 = 5;
pub const KMOD_CLASS_TERMINAL: u32 = 7;
pub const KMOD_CLASS_MOUSE: u32 = 8;

/// devmgr 生命周期状态（与 driver::DriverState 一致）。
pub const KMOD_STATE_PRESENT: u32 = 0;
pub const KMOD_STATE_BOUND: u32 = 1;
pub const KMOD_STATE_READY: u32 = 2;
pub const KMOD_STATE_FAULTED: u32 = 3;

/// 引导装载上限（forma-boot 侧 BootInfo v4 数组容量）。
pub const KMOD_BOOT_MAX: usize = 4;

// ---------------------------------------------------------------------------
// 函数指针类型
// ---------------------------------------------------------------------------

pub type Kfn_serial = unsafe extern "sysv64" fn(ptr: *const u8, len: usize);
pub type Kfn_serial_hex = unsafe extern "sysv64" fn(ptr: *const u8, len: usize, value: u64);
/// 统一事件中枢（diag）：模块把结构化事件报进内核的同一棵树。
pub type Kfn_diag_record =
    unsafe extern "sysv64" fn(domain: u32, code: u32, a: u64, b: u64, c: u64);
pub type Kfn_inb = unsafe extern "sysv64" fn(port: u16) -> u8;
pub type Kfn_inw = unsafe extern "sysv64" fn(port: u16) -> u16;
pub type Kfn_inl = unsafe extern "sysv64" fn(port: u16) -> u32;
pub type Kfn_outb = unsafe extern "sysv64" fn(port: u16, value: u8);
pub type Kfn_outw = unsafe extern "sysv64" fn(port: u16, value: u16);
pub type Kfn_outl = unsafe extern "sysv64" fn(port: u16, value: u32);
/// (size, align) -> ptr；0 = 失败。配对 [`KmodApi::free`]。
pub type Kfn_alloc = unsafe extern "sysv64" fn(size: usize, align: usize) -> *mut u8;
pub type Kfn_free = unsafe extern "sysv64" fn(ptr: *mut u8, size: usize, align: usize);
/// 帧用途标签：与内核 `pmm::FrameKind` 一一对应。
///
/// 模块 ABI 只有 [`Kfn_alloc_kind`] 一个分配入口；`a`/`b` 按标签解释：
/// `Any`/`Table`/`Zeroed` 忽略；`Below` a=物理上限；`Contig` a=帧数；
/// `ContigBelow` a=帧数,b=物理上限；`ContigOnNode` a=帧数,b=NUMA 节点；
/// `HugeOnNode` a=2-MiB 单元数,b=NUMA 节点。
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameKindTag {
    Any = 0,
    Below = 1,
    Contig = 2,
    ContigBelow = 3,
    ContigOnNode = 4,
    Table = 5,
    Zeroed = 6,
    HugeOnNode = 7,
}

/// (kind, a, b) -> 物理基址；0 = 失败。唯一的帧分配 ABI 入口。
pub type Kfn_alloc_kind = unsafe extern "sysv64" fn(kind: FrameKindTag, a: u64, b: u64) -> u64;
pub type Kfn_inc_refcount = unsafe extern "sysv64" fn(phys: u64);
pub type Kfn_phys_win = unsafe extern "sysv64" fn(phys: u64) -> *mut u8;
pub type Kfn_map_bool = unsafe extern "sysv64" fn(phys: u64, len: usize) -> u8;
pub type Kfn_map_mmio = unsafe extern "sysv64" fn(phys: u64, len: usize) -> *mut u8;
pub type Kfn_shm_alloc_id = unsafe extern "sysv64" fn() -> u64;
/// (shm, page, frame) -> 0=Ok；否则=已存在帧的物理地址。
pub type Kfn_shm_insert = unsafe extern "sysv64" fn(shm: u64, page: u64, frame: u64) -> u64;
pub type Kfn_shm_name = unsafe extern "sysv64" fn(shm: u64, name: *const u8, len: usize) -> u8;
pub type Kfn_pid = unsafe extern "sysv64" fn() -> u32;
pub type Kfn_wake = unsafe extern "sysv64" fn(pid: u32, tid: u32);
pub type Kfn_block_ticks = unsafe extern "sysv64" fn(deadline_ticks: u64);
pub type Kfn_ns = unsafe extern "sysv64" fn() -> u64;
pub type Kfn_lapic_id = unsafe extern "sysv64" fn() -> u32;
pub type Kfn_flight = unsafe extern "sysv64" fn(code: u64, arg: u64);
pub type Kfn_drv_register = unsafe extern "sysv64" fn(name: *const u8, len: usize, class: u32) -> i32;
pub type Kfn_drv_state = unsafe extern "sysv64" fn(slot: i32, state: u32);
pub type Kfn_store_register = unsafe extern "sysv64" fn(kind: u32, backend: usize) -> i32;
pub type Kfn_store_detach = unsafe extern "sysv64" fn(store: i32);
pub type Kfn_vol_pending = unsafe extern "sysv64" fn(disk: usize);
pub type Kfn_vol_detach = unsafe extern "sysv64" fn(disk: usize);
pub type Kfn_gpu_cb_flush = unsafe extern "sysv64" fn();
/// Present a rectangle. Returns 1 when the backend flipped its front/back
/// buffers (the console must swap `pixels`/`pixels2` to keep drawing into the
/// new back buffer), 0 for a single-buffer present.
pub type Kfn_gpu_cb_flush_rect = unsafe extern "sysv64" fn(x: u32, y: u32, w: u32, h: u32) -> u8;
pub type Kfn_gpu_cb_cursor = unsafe extern "sysv64" fn(x: u32, y: u32, visible: u8);
/// 换指针位图（硬件光标平面）。`ptr` 是**内核**可读的 64×64、`0xAARRGGBB`
/// （B8G8R8A8_UNORM）位图，`len` 必须正好是 64×64×4；`hot_x/hot_y` 是热点在
/// 位图里的坐标（箭头 (0,0)、I 形 (13,13)）。返回 1 = 已换到平面，
/// 0 = 没有硬件光标平面（调用方应退回软件 sprite）。
pub type Kfn_gpu_cb_cursor_img =
    unsafe extern "sysv64" fn(ptr: *const u8, len: usize, hot_x: u32, hot_y: u32) -> u8;
/// 客机要**写** framebuffer 之前调一次（`fb_blit` 入口）。驱动用它确认
/// 没有还在飞的 `TRANSFER_TO_HOST_2D` 正在读这块矩形——异步 TRANSFER 后
/// "提交"与"等待"分开，等待点从 present 挪到这里。
pub type Kfn_gpu_cb_prewrite = unsafe extern "sysv64" fn(x: u32, y: u32, w: u32, h: u32);
/// §6.23 外部扫描源：把一块**连续物理内存**（客户端 shm）attach 成 scanout 0
/// 的资源。`phys` 是客机物理基址、`bytes` 是区域字节数、`stride` 是行像素数
/// （= 资源宽）。返回 0 成功；负 = 失败（调用方退回"memcpy 进 fb"的老路径）。
pub type Kfn_gpu_cb_scanout_bind =
    unsafe extern "sysv64" fn(phys: u64, bytes: usize, stride: u32) -> i32;
/// 把一块矩形从绑定的外部缓冲推到宿主纹理（TRANSFER + FLUSH）。返回 0/-errno。
pub type Kfn_gpu_cb_scanout_flush = unsafe extern "sysv64" fn(x: u32, y: u32, w: u32, h: u32) -> i32;
/// 解绑：scanout 0 还给 framebuffer 资源，销毁临时资源。返回 0/-errno。
pub type Kfn_gpu_cb_scanout_unbind = unsafe extern "sysv64" fn() -> i32;
/// §6.28 GPU 可见缓冲（gbuf）三合一入口，`op` 选择子操作：
///
/// - `op=0 ATTACH`：`a` = 客机物理基址、`b` = 区域字节数、`c` = `w | h<<32`、
///   `d` = `stride | format<<32`。把这段连续物理内存挂成一张**独立**纹理资源
///   （优先 `RESOURCE_CREATE_BLOB(HOST3D_GUEST)`，宿主不支持时退回 2D +
///   ATTACH_BACKING）。返回 `>0` = 资源 id，`<0` = errno。
///   与 `scanout_bind` 的区别：这里**不影响 scanout**，也不与其它 gbuf 互斥，
///   一块缓冲对应一个资源，可以同时存在多个。
/// - `op=1 FLUSH`：`a` = 资源 id、`b` = `x | y<<32`、`c` = `w | h<<32`。
///   只把这块矩形 `TRANSFER_TO_HOST_{2,3}D` + `RESOURCE_FLUSH`。返回 0/-errno。
/// - `op=2 DETACH`：`a` = 资源 id。解 backing 并 `RESOURCE_UNREF`。返回 0/-errno。
pub type Kfn_gpu_cb_gbuf = unsafe extern "sysv64" fn(op: u32, a: u64, b: u64, c: u64, d: u64) -> i32;
pub type Kfn_fb_enable = unsafe extern "sysv64" fn(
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
) -> u8;
/// (vector, handler) -> 1=注册成功。中断到达时关中断上下文直调 handler。
pub type Kfn_register_irq =
    unsafe extern "sysv64" fn(vector: u8, handler: unsafe extern "sysv64" fn()) -> u8;
/// (phys) 释放单帧（引用计数已归零的帧）。
pub type Kfn_free_frame = unsafe extern "sysv64" fn(phys: u64);
/// (phys, n) 释放 n 连续帧。
pub type Kfn_free_frames = unsafe extern "sysv64" fn(phys: u64, n: usize);
/// 高位物理窗口（>4G DMA 帧的内核 VA 视图）。
pub type Kfn_phys_win_high = unsafe extern "sysv64" fn(phys: u64) -> *mut u8;
/// (phys) -> 2MB 大页 MMIO 映射（AHCI ABAR 等大 BAR）。
pub type Kfn_map_mmio_2m = unsafe extern "sysv64" fn(phys: u64) -> *mut u8;
/// (phys, len, pte_flags) -> 精确 PTE 页映射（virtio 现代 DMA 区）。
pub type Kfn_map_phys_pages =
    unsafe extern "sysv64" fn(phys: u64, len: usize, flags: u64) -> *mut u8;

// ---------------------------------------------------------------------------
// KmodApi：内核 → kmod 的服务函数表
// ---------------------------------------------------------------------------

/// 内核在装载每个 .kmod 前构造一次，指针指向内核 .text（引用恒活）。
/// 布局 = ABI，追加字段只能放尾部并同步递增 [`KMOD_ABI_VERSION`]。
#[repr(C)]
pub struct KmodApi {
    pub abi_version: u32,
    pub page_size: u32,

    // -- console / serial --
    pub serial_line: Kfn_serial,
    pub serial_hex_line: Kfn_serial_hex,
    pub diag_record: Kfn_diag_record,

    // -- port I/O --
    pub inb: Kfn_inb,
    pub inw: Kfn_inw,
    pub inl: Kfn_inl,
    pub outb: Kfn_outb,
    pub outw: Kfn_outw,
    pub outl: Kfn_outl,

    // -- heap（内核 LockedHeap；kmod 的 GlobalAlloc 经此转发）--
    pub alloc: Kfn_alloc,
    pub free: Kfn_free,

    // -- PMM --
    pub alloc_kind: Kfn_alloc_kind,
    pub inc_refcount: Kfn_inc_refcount,

    // -- VMM --
    pub phys_win: Kfn_phys_win,
    pub map_physical_range: Kfn_map_bool,
    pub map_mmio_high: Kfn_map_mmio,
    pub anon_shm_alloc_id: Kfn_shm_alloc_id,
    pub anon_shm_frame_insert: Kfn_shm_insert,
    pub anon_shm_name_register: Kfn_shm_name,

    // -- scheduler --
    pub current_pid: Kfn_pid,
    pub current_tid: Kfn_pid,
    pub wake_thread_irq_safe: Kfn_wake,
    pub block_current_ticks: Kfn_block_ticks,
    pub cancel_and_wake_irq_safe: Kfn_wake,

    // -- time --
    pub now_ns: Kfn_ns,
    pub ticks: Kfn_ns,

    // -- APIC --
    pub lapic_id: Kfn_lapic_id,

    // -- flight recorder --
    pub flight_trace: Kfn_flight,

    // -- devmgr 设备表 --
    pub driver_register: Kfn_drv_register,
    pub driver_set_state: Kfn_drv_state,

    // -- blkcache 存储注册表（USB MSC 热插拔）--
    pub store_register: Kfn_store_register,
    pub store_detach: Kfn_store_detach,

    // -- 卷管理（xhci 热插拔对账）--
    pub vol_register_pending: Kfn_vol_pending,
    pub vol_usb_detached: Kfn_vol_detach,

    // -- framebuffer 接管（virtio_gpu init 注入回调）--
    pub fb_enable_virtio: Kfn_fb_enable,

    // -- 中断注册 --
    pub register_irq: Kfn_register_irq,

    // -- PMM 帧族扩展（释放；v1.1 追加区，顺序固定）--
    pub free_frame: Kfn_free_frame,
    pub free_frames: Kfn_free_frames,

    // -- VMM 扩展（高位窗口 / 2MB MMIO / 精确 PTE 页映射）--
    pub phys_win_high: Kfn_phys_win_high,
    pub map_mmio_2m: Kfn_map_mmio_2m,
    pub map_phys_pages: Kfn_map_phys_pages,
}

// ---------------------------------------------------------------------------
// KmodExports：kmod → 内核的出口函数表
// ---------------------------------------------------------------------------

/// AHCI 块设备族（blkcache / redoxfs_disk / fat32_fs 消费）。
#[repr(C)]
pub struct AhciOps {
    /// (disk, lba, count_sectors, buf, buf_len) -> 0=Ok
    pub read_sectors: Option<unsafe extern "sysv64" fn(disk: usize, lba: u64, count: u16, buf: *mut u8, buf_len: usize) -> u64>,
    pub write_sectors: Option<unsafe extern "sysv64" fn(disk: usize, lba: u64, count: u16, buf: *const u8, buf_len: usize) -> u64>,
    pub flush_cache: Option<unsafe extern "sysv64" fn(disk: usize) -> u64>,
    pub disk_count: Option<unsafe extern "sysv64" fn() -> usize>,
    /// (disk) -> 扇区数；0 = 无此盘
    pub disk_sectors: Option<unsafe extern "sysv64" fn(disk: usize) -> u64>,
    pub root_partition_lba: Option<unsafe extern "sysv64" fn() -> u64>,
    /// 挂盘前解析系统盘 GPT。
    pub parse_root_gpt: Option<unsafe extern "sysv64" fn()>,
}

/// virtio-blk 块设备族（blkcache 消费；系统根盘与 AHCI 二选一）。
#[repr(C)]
pub struct VirtioBlkOps {
    /// (lba, count, buf, buf_len) -> 0=Ok（count 仅透传，实际按 buf_len）
    pub read_sectors: Option<unsafe extern "sysv64" fn(lba: u64, count: u32, buf: *mut u8, buf_len: usize) -> u64>,
    pub write_sectors: Option<unsafe extern "sysv64" fn(lba: u64, count: u32, buf: *const u8, buf_len: usize) -> u64>,
    pub flush_cache: Option<unsafe extern "sysv64" fn() -> u64>,
    pub present: Option<unsafe extern "sysv64" fn() -> u8>,
    pub disk_sectors: Option<unsafe extern "sysv64" fn() -> u64>,
}

/// NVMe 块设备族（blkcache 消费；真机根盘首选后端）。
///
/// 多控制器 / 多命名空间：`ns` = 全局扁平命名空间号（按控制器枚举序展开，
/// 0 = 第一个控制器首个活动命名空间，根盘用它；其余均为数据卷）。
/// lba/count 均为 512B 扇区，调用方按 4KiB 块对齐（blkcache 的块号 ×8）。
/// 驱动内部按该命名空间的 LBA 大小换算。
#[repr(C)]
pub struct NvmeOps {
    /// (ns, lba, count_sectors, buf, buf_len) -> 0=Ok
    pub read_sectors: Option<unsafe extern "sysv64" fn(ns: usize, lba: u64, count: u32, buf: *mut u8, buf_len: usize) -> u64>,
    pub write_sectors: Option<unsafe extern "sysv64" fn(ns: usize, lba: u64, count: u32, buf: *const u8, buf_len: usize) -> u64>,
    pub flush_cache: Option<unsafe extern "sysv64" fn(ns: usize) -> u64>,
    /// 1 = 控制器已就绪（含至少一个活动命名空间）
    pub present: Option<unsafe extern "sysv64" fn() -> u8>,
    /// 活动命名空间总数（跨全部已枚举控制器）
    pub namespace_count: Option<unsafe extern "sysv64" fn() -> usize>,
    /// 命名空间容量（512B 扇区数）
    pub disk_sectors: Option<unsafe extern "sysv64" fn(ns: usize) -> u64>,
    /// 该命名空间系统分区起始 LBA（GPT 解析结果；缺省 1024）
    pub root_partition_lba: Option<unsafe extern "sysv64" fn(ns: usize) -> u64>,
    /// 挂盘前解析该命名空间 GPT。
    pub parse_root_gpt: Option<unsafe extern "sysv64" fn(ns: usize)>,
}

/// xHCI 的 USB MSC 块面（blkcache 消费）。
#[repr(C)]
pub struct UsbOps {
    /// (disk, lba, count_sectors≤8, buf) -> 0=Ok
    pub read: Option<unsafe extern "sysv64" fn(disk: usize, lba: u64, count: u8, buf: *mut u8, buf_len: usize) -> u64>,
    pub write: Option<unsafe extern "sysv64" fn(disk: usize, lba: u64, count: u8, buf: *const u8, buf_len: usize) -> u64>,
    pub vol_id: Option<unsafe extern "sysv64" fn(disk: usize) -> u64>, // u64::MAX = 未登记
    pub disk_count: Option<unsafe extern "sysv64" fn() -> usize>,
    pub sectors: Option<unsafe extern "sysv64" fn(disk: usize) -> u32>,
    pub base_lba: Option<unsafe extern "sysv64" fn(disk: usize) -> u64>,
    pub msc_clear_registered: Option<unsafe extern "sysv64" fn(disk: usize)>,
    /// 进程上下文 MSC 热插拔对账（devmgr SYS_VOL_SCAN）。禁止 IRQ 上下文调用
    /// （含 root 卷 FS 写）。
    pub reconcile_volumes: Option<unsafe extern "sysv64" fn()>,
    /// sched::tick 每轮调用（IRQ 上下文）：端口扫描/枚举 + 门铃补踢 + 事件排空。
    pub tick: Option<unsafe extern "sysv64" fn()>,
}

/// xHCI 的 HID 输入面（sys_udrv 消费：usbdrv 服务进程轮询）。
#[repr(C)]
pub struct HidOps {
    /// (kind_out, buf[8]) -> 1=弹出成功
    pub report_pop: Option<unsafe extern "sysv64" fn(kind_out: *mut u32, buf: *mut u8) -> u8>,
    /// usbdrv 阻塞等待前登记自己的 (pid, tid)。
    pub waiter_register: Option<unsafe extern "sysv64" fn(pid: u32, tid: u32)>,
}

/// kmod 交给内核的全部出口。未启用的族字段置 None（0）。
/// devmgr 设备表注册 + blkcache store 注册都在 `init` 内完成。
#[repr(C)]
pub struct KmodExports {
    pub abi_version: u32,
    pub kind: u32,
    /// 返回 0 = 成功；非 0 = 装载器回滚（解除映射并释放页）。
    pub init: Option<unsafe extern "sysv64" fn() -> u64>,
    /// 该族的中断处理函数（可空：轮询型驱动）。
    pub irq_handler: Option<unsafe extern "sysv64" fn()>,
    pub ahci: AhciOps,
    pub vblk: VirtioBlkOps,
    pub usb: UsbOps,
    pub hid: HidOps,
    pub nvme: NvmeOps,
    /// 卸载前的 quiesce 回调：停 DMA、禁 IRQ、复位设备。返回 0 成功。
    /// None = 该驱动不支持运行时卸载。
    pub shutdown: Option<unsafe extern "sysv64" fn() -> u64>,
}

impl KmodExports {
    pub const fn empty(kind: u32) -> Self {
        KmodExports {
            abi_version: KMOD_ABI_VERSION,
            kind,
            init: None,
            irq_handler: None,
            ahci: AhciOps {
                read_sectors: None,
                write_sectors: None,
                flush_cache: None,
                disk_count: None,
                disk_sectors: None,
                root_partition_lba: None,
                parse_root_gpt: None,
            },
            vblk: VirtioBlkOps {
                read_sectors: None,
                write_sectors: None,
                flush_cache: None,
                present: None,
                disk_sectors: None,
            },
            usb: UsbOps {
                read: None,
                write: None,
                vol_id: None,
                disk_count: None,
                sectors: None,
                base_lba: None,
                msc_clear_registered: None,
                reconcile_volumes: None,
                tick: None,
            },
            hid: HidOps { report_pop: None, waiter_register: None },
            nvme: NvmeOps {
                read_sectors: None,
                write_sectors: None,
                flush_cache: None,
                present: None,
                namespace_count: None,
                disk_sectors: None,
                root_partition_lba: None,
                parse_root_gpt: None,
            },
            shutdown: None,
        }
    }
}
