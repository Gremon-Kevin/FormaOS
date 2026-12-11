//! virtio-gpu 2D driver (legacy + modern PCI transport).
//!
//! Implements the virtio-gpu paravirtualized display device:
//!
//!   * PCI discovery over function 0..8 (multi-function aware)
//!   * Legacy I/O-port transport and modern (MMIO capability-list) transport
//!   * FEATURES_OK readback verification (modern path)
//!   * Descriptor free-list with multi-descriptor chains
//!   * 2D blit/flush (TRANSFER_TO_HOST_2D + RESOURCE_FLUSH)
//!   * Scatter-gather ATTACH_BACKING with a kernel aperture for fragmented
//!     framebuffers (contiguous allocation attempted first)
//!   * Multi-scanout enumeration from GET_DISPLAY_INFO
//!   * Hardware cursor plane (cursor virtqueue: UPDATE_CURSOR) — implemented
//!     but **not enabled**: QEMU's cursor plane lives in the display frontend
//!     (invisible to screendump/VNC and some backends), so the pointer is a
//!     software sprite composited by the current framebuffer owner.
//!   * MSI-X interrupt delivery with LAPIC EOI, PIC INTx fallback
//!   * Interrupt-driven used-ring draining
//!   * Dirty-rectangle partial flush (per-cell rect accumulation)
//!   * Resource cleanup / detach (unref + detach-backing + DRIVER_OK reset)
//!
//! When the device is present the kernel `FramebufferConsole` is retargeted at
//! the virtio-gpu DMA buffer; the firmware GOP framebuffer remains as a
//! fallback.  QEMU invocation:
//!
//!   qemu-system-x86_64 -device virtio-gpu-pci ...
//!
//! Pixel format: B8G8R8X8_UNORM.  Memory byte order is B,G,R,X; as a
//! little-endian u32 this is 0x00RRGGBB, which `vga.rs` `color()` returns when
//! `bgr=true` (the GOP BGR path).  Hence `bgr=true` is passed to
//! `enable_virtio_framebuffer`.

// kmod 形态：内核服务全部经 `ksupport::`（KmodApi 函数表转发），
// 除 use 行/替换与回调 ABI 适配外与内核树版本逐行同源。内核树同名文件
// 是待删死代码（不再被 mod 声明），其回调签名早于 Kfn_gpu_cb_*。

use ksupport::io::{inb, inl, inw, outb, outl, outw};
use ksupport::pmm;
use ksupport::sync::SpinLock;
use ksupport::vmm;

// 鈹€鈹€ PCI constants 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€
const PCI_ADDR: u16 = 0xCF8;
const PCI_DATA: u16 = 0xCFC;
const PCI_COMMAND: u8 = 0x04;
const PCI_STATUS: u8 = 0x06;
const PCI_BAR0: u8 = 0x10;
const PCI_INTERRUPT_LINE: u8 = 0x3C;
const PCI_CAPABILITY_LIST: u8 = 0x34;

const PCI_COMMAND_IO: u32 = 0x01;
const PCI_COMMAND_MEMORY: u32 = 0x02;
const PCI_COMMAND_BUS_MASTER: u32 = 0x04;
const PCI_STATUS_CAP_LIST: u32 = 1 << 4;

const PCI_CAP_ID_MSIX: u8 = 0x11;
const PCI_CAP_ID_VNDR: u8 = 0x09;
const VIRTIO_PCI_CAP_COMMON: u8 = 1;
const VIRTIO_PCI_CAP_ISR: u8 = 3;
const VIRTIO_PCI_CAP_NOTIFY: u8 = 2;

const VIRTIO_VENDOR_ID: u32 = 0x1AF4;
const VIRTIO_GPU_DEVICE_ID: u32 = 0x1050;

// 鈹€鈹€ virtio legacy register offsets (I/O port, relative to BAR0) 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€
const LEG_HOST_FEATURES: u16 = 0x00;
const LEG_GUEST_FEATURES: u16 = 0x04;
const LEG_QUEUE_PFN: u16 = 0x08;
const LEG_QUEUE_SIZE: u16 = 0x0C;
const LEG_QUEUE_SELECT: u16 = 0x0E;
const LEG_QUEUE_NOTIFY: u16 = 0x10;
const LEG_STATUS: u16 = 0x12;
const LEG_ISR: u16 = 0x13;

// 鈹€鈹€ virtio modern common-cfg register offsets 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€
const MOD_DEVICE_FEATURE_SEL: u32 = 0x00;
const MOD_DEVICE_FEATURE: u32 = 0x04;
const MOD_DRIVER_FEATURE_SEL: u32 = 0x08;
const MOD_DRIVER_FEATURE: u32 = 0x0C;
const MOD_MSIX_CONFIG: u32 = 0x10;
const MOD_NUM_QUEUES: u32 = 0x12;
const MOD_DEVICE_STATUS: u32 = 0x14;
// 0x15 = config_generation (read-only, not used by this driver)
const MOD_QUEUE_SELECT: u32 = 0x16;
const MOD_QUEUE_SIZE: u32 = 0x18;
const MOD_QUEUE_MSIX_VECTOR: u32 = 0x1A;
const MOD_QUEUE_ENABLE: u32 = 0x1C;
const MOD_QUEUE_NOTIFY_OFF: u32 = 0x1E;
const MOD_QUEUE_DESC_LO: u32 = 0x20;
const MOD_QUEUE_DESC_HI: u32 = 0x24;
const MOD_QUEUE_AVAIL_LO: u32 = 0x28;
const MOD_QUEUE_AVAIL_HI: u32 = 0x2C;
const MOD_QUEUE_USED_LO: u32 = 0x30;
const MOD_QUEUE_USED_HI: u32 = 0x34;

// virtio feature bits
const VIRTIO_F_VERSION_1: u64 = 1 << 32;

// 鈹€鈹€ virtio status bits 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€
const VIRTIO_STATUS_ACKNOWLEDGE: u8 = 1;
const VIRTIO_STATUS_DRIVER: u8 = 2;
const VIRTIO_STATUS_DRIVER_OK: u8 = 4;
const VIRTIO_STATUS_FEATURES_OK: u8 = 8;
const VIRTIO_STATUS_FAILED: u8 = 128;

// 鈹€鈹€ virtio-gpu command types 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€
const CMD_GET_DISPLAY_INFO: u32 = 0x0100;
const CMD_RESOURCE_CREATE_2D: u32 = 0x0101;
const CMD_RESOURCE_UNREF: u32 = 0x0102;
const CMD_SET_SCANOUT: u32 = 0x0103;
const CMD_RESOURCE_FLUSH: u32 = 0x0104;
const CMD_TRANSFER_TO_HOST_2D: u32 = 0x0105;
const CMD_RESOURCE_ATTACH_BACKING: u32 = 0x0106;
const CMD_RESOURCE_DETACH_BACKING: u32 = 0x0107;

const CMD_UPDATE_CURSOR: u32 = 0x0300;
const CMD_MOVE_CURSOR: u32 = 0x0301;

// EDID (virtio-gpu 1.1+).  The response carries up to 1024 bytes of EDID;
// the first 128 bytes are the base EDID block.  We parse the preferred
// detailed timing (descriptor 0-3) for a fallback resolution.
const CMD_GET_EDID: u32 = 0x010a;
// 3D / capset 面（virtio-gpu 1.0+；VENUS 还要求 CONTEXT_INIT feature）。
const CMD_GET_CAPSET_INFO: u32 = 0x0108;
const CMD_GET_CAPSET: u32 = 0x0109;
// 0x010b 是 RESOURCE_ASSIGN_UUID；BLOB 从 0x010c 开始，MAP/UNMAP 在 0x0208/0x0209。
const CMD_RESOURCE_CREATE_BLOB: u32 = 0x010c;
const CMD_SET_SCANOUT_BLOB: u32 = 0x010d;
const CMD_RESOURCE_MAP_BLOB: u32 = 0x0208;
const CMD_RESOURCE_UNMAP_BLOB: u32 = 0x0209;
const CMD_CTX_CREATE: u32 = 0x0200;
const CMD_CTX_DESTROY: u32 = 0x0201;
const CMD_CTX_ATTACH_RESOURCE: u32 = 0x0202;
const CMD_CTX_DETACH_RESOURCE: u32 = 0x0203;
const CMD_RESOURCE_CREATE_3D: u32 = 0x0204;
const CMD_TRANSFER_TO_HOST_3D: u32 = 0x0205;
const CMD_SUBMIT_3D: u32 = 0x0207;

// virtio-gpu feature bits（低字）。
const VIRTIO_GPU_F_VIRGL: u64 = 1 << 0;
const VIRTIO_GPU_F_RESOURCE_BLOB: u64 = 1 << 3;
const VIRTIO_GPU_F_CONTEXT_INIT: u64 = 1 << 4;
/// venus（Vulkan-over-virtio）能力位。要它 host 才会认 venus capset /
/// 建 venus 上下文；不协商时 QEMU 的 `venus=on` 等于没开。
const VIRTIO_GPU_F_VENUS: u64 = 1 << 5;

// capset id：host 报什么就是什么，这里只做标注用（venus 依 QEMU/virglrenderer 版本）。
const CAPSET_VENUS: u32 = 4;
const RESP_OK_BASE: u32 = 0x1100;
const RESP_ERR_BASE: u32 = 0x1200;
const EDID_BASE_BLOCK: usize = 128;
const EDID_MAX_SIZE: usize = 1024;
const MAX_EDID_DESCRIPTORS: usize = 4;

const VIRTIO_GPU_FORMAT_B8G8R8X8_UNORM: u32 = 2;
const VIRTIO_GPU_FORMAT_B8G8R8A8_UNORM: u32 = 1; // cursor format
const MAX_SCANOUTS: usize = 16;
/// §6.28 独立 GPU 可见缓冲（gbuf）表大小：一块客户端 surface 一块，32 够
/// 一个桌面塞满窗口（远超实际并发窗口数）。
const GBUF_MAX: usize = 32;
const CURSOR_MAX: usize = 64;
// Software-cursor arrow glyph (11x11) shared by the hardware-cursor DMA
// image and the software fallback renderer.
const CURSOR_GLYPH: usize = 8;
const ARROW_GLYPH: [[u8; CURSOR_GLYPH]; CURSOR_GLYPH] = [
    [0,0,0,0,0,0,0,0],
    [0,0,0,0,0,0,0,0],
    [0,0,0,0,0,0,0,0],
    [0,0,0,0,0,0,0,0],
    [0,0,0,0,0,0,0,0],
    [0,0,0,0,0,0,0,0],
    [0,0,0,0,0,0,0,0],
    [1,1,1,1,1,1,1,1],
];
const QUEUE_SIZE: usize = 16;
// virtqueue      Ӳ        QEMU 11 ??virtio-gpu-pci Ĭ ϶   ??16 ??//    ִ   ??queue_size=0x10          Ӳ         䡣ÿ     2 desc ??//   ??QUEUE_SIZE/2         ;   Կ      ٶ  죬 㹻  ??
const DMA_LIMIT: u64 = 1u64 << 32;

// Resource ID allocation.  virtio-gpu resource IDs are 1..=UINT32_MAX; ID 0
// is the "no resource" sentinel.  We allocate from a 256-slot bitmap which
// is more than enough for framebuffer + cursor + a few scanout resources.
const MAX_RESOURCES: usize = 256;
const RESOURCE_INVALID: u32 = 0;

/// §6.28 一块 gbuf：客户端 shm 挂成的 2D 纹理资源。
///
/// 只做 **2D + guest backing**（与 §6.23 scanout 直挂同一机制）：宿主不需要
/// virgl/blob 导出就能 `TRANSFER_TO_HOST_2D` 更新纹理。HOST3D_GUEST blob
/// 留了位置（将来需要"host 侧 GPU 采样这张纹理"时才走），当前宿主建不出来，
/// 与其写一条永远返回失败的假路径，不如明确不支持。
#[derive(Clone, Copy)]
struct Gbuf {
    rid: u32,
    w: u32,
    h: u32,
    /// 行跨度（**像素**，与 `TRANSFER_TO_HOST_2D` 的 offset 同一单位）。
    stride: u32,
    phys: u64,
    bytes: usize,
}

impl Gbuf {
    const EMPTY: Gbuf =
        Gbuf { rid: RESOURCE_INVALID, w: 0, h: 0, stride: 0, phys: 0, bytes: 0 };
}

// Async submission: fence IDs track in-flight commands.  The control
// virtqueue has QUEUE_SIZE descriptors; each submission consumes 2, so at
// most QUEUE_SIZE/2 commands can be pending simultaneously.
const MAX_PENDING_FENCES: usize = QUEUE_SIZE / 2;

// ── 异步 FLUSH 槽 ─────────────────────────────────────────────────────────
// `RESOURCE_FLUSH` 只让宿主把**已经 transfer 好**的纹理重画到扫描面，本身不读
// 客机内存，所以没必要为它付一次同步往返（WHPX 下 = 一次 VM exit + 一次
// used-ring 轮询）。这里给它 4 组独立的 cmd/resp DMA 缓冲：提交完就走，回执由
// 下一次提交前的 `drain_used` 顺手收掉。槽全在飞时调用方退回同步提交，不丢帧。
const FLUSH_ASYNC_SLOTS: usize = 4;
/// 每槽 cmd 区起点（128B 一槽，`ResourceFlush` 只有 48B）。
const FLUSH_SLOT_CMD_STRIDE: usize = 128;
/// resp 区起点（页内 1024 之后，每槽 32B，够放 `CtrlHdr`）。
const FLUSH_SLOT_RESP_OFF: usize = 1024;
const FLUSH_SLOT_RESP_STRIDE: usize = 32;

// ── 异步 TRANSFER 槽 ──────────────────────────────────────────────────────
// `TRANSFER_TO_HOST_2D` 会**读客机内存**（扫描资源的 backing），所以它不能
// 像 FLUSH 那样随便并发：正在被设备读的矩形，客机不能再写。这里给 3 个独立
// cmd/resp 槽，把"提交"与"等待"解耦：
//   * present 里只 build + kick，立刻返回（不再付一次 VM exit 的往返）；
//   * 真正要写这块矩形之前（内核 `fb_blit` 入口的 prewrite 回调）再确认那条
//     链已经回来。帧间隔 ~16ms ≫ 单条 transfer ~2ms，稳态下这个确认是零等待。
// 槽全在飞时退回同步提交，不丢帧。
const XFER_ASYNC_SLOTS: usize = 3;
/// 异步 TRANSFER 总开关。**默认关**：2026-12-09 实测（WHPX，`pd` 分相）
/// `tr` 从 2.5ms 降到 0.2ms、`xw`（写前确认）≈0，但拖动每帧反而从 9.35ms
/// 升到 12.1ms——宿主那条 `TRANSFER` 拷贝与 `FLUSH` 重绘仍在同一个设备线程
/// 里串行执行，排队只是把等待推到后面的帧；单槽更差（重叠变多、相互拖累）。
/// 结论：在这台宿主上不值；等设备能跑在独立 iothread（或 blob 零拷贝可用）
/// 再打开。
const XFER_ASYNC: bool = false;
/// cmd 区起点（128B 一槽，`TransferToHost2D` 只有 64B）。
const XFER_SLOT_CMD_STRIDE: usize = 128;
/// resp 区起点（页内 384 之后，每槽 32B）。
const XFER_SLOT_RESP_OFF: usize = 384;

// MSI-X multi-vector.  Vector 64 鈫?control queue, 65 鈫?cursor queue,
// 66 鈫?config-change.  Each gets its own IDT stub and LAPIC EOI path.
const MSIX_VECTOR_CTRL: usize = 64;
const MSIX_VECTOR_CURSOR: usize = 65;
const MSIX_VECTOR_CONFIG: usize = 66;
const MSIX_NUM_VECTORS: usize = 3;

// 鈹€鈹€ descriptor flags 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€
const VRING_DESC_F_NEXT: u16 = 1;
const VRING_DESC_F_WRITE: u16 = 2;

// 鈹€鈹€ PIC ports (for INTx IRQ unmask) 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€
const PIC1_DATA: u16 = 0x21;
const PIC2_DATA: u16 = 0xA1;

// IDT vector reserved for MSI-X delivery (LAPIC delivers here directly).
const MSIX_VECTOR: usize = 64;

// 鈹€鈹€ framebuffer aperture base (high-half, 1 TiB above PHYS_MAP_BASE) 鈹€鈹€
const APERTURE_BASE: usize = 0xFFFF_9000_0000_0000;

// 鈹€鈹€ timeout constants (in microseconds) 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€
const CMD_TIMEOUT_US: u64 = 1_000_000; // 1 second
// EDID probe: a device that predates virtio-gpu 1.1 answers with an error
// (fast); a stalled device times out.  Keep this short so a missing EDID
// can never hold up boot.
const EDID_TIMEOUT_US: u64 = 200_000; // 200 ms

// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?
// Transport abstraction
// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?

#[derive(Clone, Copy)]
enum Transport {
    /// Legacy virtio PCI transport: I/O port BAR (bit 0 set), registers
    /// at fixed offsets, 32-bit queue PFN.
    Legacy { io_base: u16 },
    /// Modern virtio transport: capability regions may reside in different
    /// PCI BARs, so retain a direct mapping for each region.
    Modern {
        common: *mut u8,
        isr: *mut u8,
        notify: *mut u8,
        notify_mul: u32,
    },
}

impl Transport {
    #[inline(always)]
    unsafe fn r8(&self, off: u16) -> u8 {
        match *self {
            Transport::Legacy { io_base } => inb(io_base + off),
            Transport::Modern { .. } => unreachable!("legacy register on modern transport"),
        }
    }

    #[inline(always)]
    unsafe fn r16(&self, off: u16) -> u16 {
        match *self {
            Transport::Legacy { io_base } => inw(io_base + off),
            Transport::Modern { .. } => unreachable!("legacy register on modern transport"),
        }
    }

    #[inline(always)]
    unsafe fn r32(&self, off: u16) -> u32 {
        match *self {
            Transport::Legacy { io_base } => inl(io_base + off),
            Transport::Modern { .. } => unreachable!("legacy register on modern transport"),
        }
    }

    #[inline(always)]
    unsafe fn w8(&self, off: u16, v: u8) {
        match *self {
            Transport::Legacy { io_base } => outb(io_base + off, v),
            Transport::Modern { .. } => unreachable!("legacy register on modern transport"),
        }
    }

    #[inline(always)]
    unsafe fn w16(&self, off: u16, v: u16) {
        match *self {
            Transport::Legacy { io_base } => outw(io_base + off, v),
            Transport::Modern { .. } => unreachable!("legacy register on modern transport"),
        }
    }

    #[inline(always)]
    unsafe fn w32(&self, off: u16, v: u32) {
        match *self {
            Transport::Legacy { io_base } => outl(io_base + off, v),
            Transport::Modern { .. } => unreachable!("legacy register on modern transport"),
        }
    }

    // 鈹€鈹€ modern transport: common-cfg register access 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€
    #[inline(always)]
    unsafe fn mod_r16(&self, reg: u32) -> u16 {
        match *self {
            Transport::Modern { common, .. } => {
                core::ptr::read_volatile((common as usize + reg as usize) as *mut u16)
            }
            _ => unreachable!("modern register on legacy transport"),
        }
    }

    #[inline(always)]
    unsafe fn mod_w16(&self, reg: u32, v: u16) {
        match *self {
            Transport::Modern { common, .. } => {
                core::ptr::write_volatile(
                    (common as usize + reg as usize) as *mut u16,
                    v,
                );
            }
            _ => unreachable!("modern register on legacy transport"),
        }
    }

    #[inline(always)]
    unsafe fn mod_r32(&self, reg: u32) -> u32 {
        match *self {
            Transport::Modern { common, .. } => {
                core::ptr::read_volatile((common as usize + reg as usize) as *mut u32)
            }
            _ => unreachable!("modern register on legacy transport"),
        }
    }

    #[inline(always)]
    unsafe fn mod_w32(&self, reg: u32, v: u32) {
        match *self {
            Transport::Modern { common, .. } => {
                core::ptr::write_volatile(
                    (common as usize + reg as usize) as *mut u32,
                    v,
                );
            }
            _ => unreachable!("modern register on legacy transport"),
        }
    }

    #[inline(always)]
    unsafe fn mod_r8(&self, reg: u32) -> u8 {
        match *self {
            Transport::Modern { common, .. } => {
                core::ptr::read_volatile((common as usize + reg as usize) as *mut u8)
            }
            _ => unreachable!("modern register on legacy transport"),
        }
    }

    #[inline(always)]
    unsafe fn mod_w8(&self, reg: u32, v: u8) {
        match *self {
            Transport::Modern { common, .. } => {
                core::ptr::write_volatile(
                    (common as usize + reg as usize) as *mut u8,
                    v,
                );
            }
            _ => unreachable!("modern register on legacy transport"),
        }
    }

    /// Read the ISR register (acknowledges device-level interrupt on both
    /// transports 鈥?legacy offset 0x13, modern ISR capability address).
    unsafe fn read_isr(&self) -> u8 {
        match *self {
            Transport::Legacy { io_base } => inb(io_base + LEG_ISR),
            Transport::Modern { isr, .. } => {
                core::ptr::read_volatile(isr)
            }
        }
    }

    /// Notify the device that a queue has new descriptors.
    unsafe fn notify_queue(&self, queue_index: u16) {
        match *self {
            Transport::Legacy { io_base } => outw(io_base + LEG_QUEUE_NOTIFY, queue_index),
            Transport::Modern { notify, notify_mul, .. } => {
                let addr = (notify as usize
                    + queue_index as usize * notify_mul as usize)
                    as *mut u16;
                core::ptr::write_volatile(addr, queue_index);
            }
        }
    }
}

// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?
// Virtqueue + command structures (all #[repr(C)])
// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?

#[repr(C)]
struct VirtqDesc {
    addr: u64,
    len: u32,
    flags: u16,
    next: u16,
}

#[repr(C)]
struct VirtqAvail {
    flags: u16,
    idx: u16,
    ring: [u16; QUEUE_SIZE],
}

#[repr(C)]
struct VirtqUsedElem {
    id: u32,
    len: u32,
}

#[repr(C)]
struct VirtqUsed {
    flags: u16,
    idx: u16,
    ring: [VirtqUsedElem; QUEUE_SIZE],
}

/// virtio-gpu control header (24 bytes, same layout for request and response).
#[repr(C)]
#[derive(Clone, Copy)]
struct CtrlHdr {
    hdr_type: u32,
    flags: u32,
    fence_id: u64,
    ctx_id: u32,
    padding: u32,
}

fn hdr(ty: u32, fence_id: u64) -> CtrlHdr {
    CtrlHdr { hdr_type: ty, flags: 0, fence_id, ctx_id: 0, padding: 0 }
}

fn hdr_ctx(ty: u32, fence_id: u64, ctx_id: u32) -> CtrlHdr {
    CtrlHdr { hdr_type: ty, flags: 0, fence_id, ctx_id, padding: 0 }
}

/// `GET_CAPSET_INFO`：host 用 capset_index 枚举它支持的 3D 上下文能力集。
#[repr(C)]
struct GetCapsetInfo {
    hdr: CtrlHdr,
    capset_index: u32,
    padding: u32,
}

#[repr(C)]
struct GetCapsetInfoResp {
    hdr: CtrlHdr,
    capset_id: u32,
    capset_max_version: u32,
    capset_max_size: u32,
    padding: u32,
}

/// `CTX_CREATE`：ctx_id 由 guest 分配；debug_name 固定 64 字节；
/// context_init 置 0 表示“只建上下文、不要求 host 预初始化”。
/// `CTX_CREATE`（virtio 规范字段顺序）：hdr、nlen、context_init、debug_name[64]。
/// context_init 低 8 位是 capset id；0 表示普通 virgl 上下文。
#[repr(C)]
struct CtxCreate {
    hdr: CtrlHdr,
    nlen: u32,
    context_init: u32,
    debug_name: [u8; 64],
}

/// `SUBMIT_3D`：头部之后跟一段 command buffer；`size` 为 0 时就是
/// “空 command buffer”提交（V1 验收项，不产生任何绘制）。
#[repr(C)]
struct Submit3D {
    hdr: CtrlHdr,
    size: u32,
    padding: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Rect {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct DisplayOne {
    r: Rect,
    enabled: u32,
    flags: u32,
}

#[repr(C)]
struct GetDisplayInfoResp {
    hdr: CtrlHdr,
    num_scanouts: u32,
    padding: u32,
    scanouts: [DisplayOne; MAX_SCANOUTS],
}

/// Request to CMD_GET_EDID: control header + scanout index.
#[repr(C)]
struct GetEdid {
    hdr: CtrlHdr,
    scanout: u32,
    padding: u32,
}

/// Response to CMD_GET_EDID.  Up to 1024 bytes of EDID follow the header.
#[repr(C)]
struct GetEdidResp {
    hdr: CtrlHdr,
    size: u32,
    padding: u32,
    edid: [u8; EDID_MAX_SIZE],
}

#[repr(C)]
struct ResourceCreate2D {
    hdr: CtrlHdr,
    resource_id: u32,
    format: u32,
    width: u32,
    height: u32,
}

/// `RESOURCE_CREATE_3D`（0x0204）：virgl 设备上申明一张 3D 纹理资源。
#[repr(C)]
struct ResourceCreate3D {
    hdr: CtrlHdr,
    resource_id: u32,
    target: u32,
    format: u32,
    bind: u32,
    width: u32,
    height: u32,
    depth: u32,
    array_size: u32,
    last_level: u32,
    nr_samples: u32,
    flags: u32,
    padding: u32,
}

/// `CTX_ATTACH_RESOURCE` / `CTX_DETACH_RESOURCE`（0x0202/0x0203）。
#[repr(C)]
struct CtxResource {
    hdr: CtrlHdr,
    resource_id: u32,
    padding: u32,
}

/// `TRANSFER_TO_HOST_3D`（0x0205）：以 (x,y,z,w,h,d) 盒子为单位上传。
#[repr(C)]
#[derive(Clone, Copy)]
struct Box3D {
    x: u32,
    y: u32,
    z: u32,
    w: u32,
    h: u32,
    d: u32,
}

#[repr(C)]
struct TransferToHost3D {
    hdr: CtrlHdr,
    b: Box3D,
    offset: u64,
    resource_id: u32,
    level: u32,
    stride: u32,
    layer_stride: u32,
}

// virgl 资源参数（PIPE_TEXTURE_2D / VIRGL_FORMAT_B8G8R8X8_UNORM / RENDER_TARGET）。
const VIRGL_TARGET_TEXTURE_2D: u32 = 2;
const VIRGL_BIND_RENDER_TARGET: u32 = 1 << 1;

// BLOB（host3d）资源：blob_mem / blob_flags / create 结构。
const BLOB_MEM_HOST3D_GUEST: u32 = 3;
const BLOB_FLAG_USE_MAPPABLE: u32 = 1;

/// `RESOURCE_CREATE_BLOB`（0x010c）。`blob_mem != HOST3D` 时后面紧跟
/// `nr_entries` 个 `MemEntry`（同一 command buffer 内）。
#[repr(C)]
struct ResourceCreateBlob {
    hdr: CtrlHdr,
    resource_id: u32,
    blob_mem: u32,
    blob_flags: u32,
    nr_entries: u32,
    blob_id: u64,
    size: u64,
}

/// `SET_SCANOUT_BLOB`（0x010d）。
#[repr(C)]
struct SetScanoutBlob {
    hdr: CtrlHdr,
    r: Rect,
    scanout_id: u32,
    resource_id: u32,
    width: u32,
    height: u32,
    format: u32,
    padding: u32,
    strides: [u32; 4],
    offsets: [u32; 4],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct MemEntry {
    addr: u64,
    length: u32,
    padding: u32,
}

#[repr(C)]
struct ResourceAttachBacking {
    hdr: CtrlHdr,
    resource_id: u32,
    nr_entries: u32,
}

#[repr(C)]
struct ResourceDetachBacking {
    hdr: CtrlHdr,
    resource_id: u32,
    padding: u32,
}

#[repr(C)]
struct ResourceUnref {
    hdr: CtrlHdr,
    resource_id: u32,
    padding: u32,
}

#[repr(C)]
struct SetScanout {
    hdr: CtrlHdr,
    r: Rect,
    scanout_id: u32,
    resource_id: u32,
}

#[repr(C)]
struct TransferToHost2D {
    hdr: CtrlHdr,
    r: Rect,
    offset: u64,
    resource_id: u32,
    padding: u32,
}

#[repr(C)]
struct ResourceFlush {
    hdr: CtrlHdr,
    r: Rect,
    resource_id: u32,
    padding: u32,
}

#[repr(C)]
struct CursorPos {
    scanout_id: u32,
    x: u32,
    y: u32,
    padding: u32,
}

#[repr(C)]
struct UpdateCursor {
    hdr: CtrlHdr,
    pos: CursorPos,
    resource_id: u32,
    hot_x: u32,
    hot_y: u32,
    padding: u32,
}

#[derive(Clone, Copy)]
struct ScanoutInfo {
    id: u32,
    w: u32,
    h: u32,
}

/// Per-scanout framebuffer resource.  In multi-scanout mode each scanout
/// gets its own 2D resource + DMA buffer; the console writes to scanout 0
/// and the others are available for future multi-head support.
#[derive(Clone, Copy)]
struct ScanoutResource {
    resource_id: u32,
    fb_phys: u64,       // contiguous phys (0 if scatter-gather)
    fb_scatter: bool,   // true 鈫?aperture-mapped scatter-gather
    fb_aperture: usize, // VA base when scatter-gather
    fb_bytes: usize,
    fb_va: *mut u32,
    w: u32,
    h: u32,
    // For scatter-gather, we need to store the list of physical pages to free them.
    // We'll store a small array or a pointer; but for simplicity we only support
    // contiguous allocation in this fix. The scatter path is not implemented.
}

impl ScanoutResource {
    const fn zero() -> Self {
        ScanoutResource {
            resource_id: RESOURCE_INVALID,
            fb_phys: 0,
            fb_scatter: false,
            fb_aperture: 0,
            fb_bytes: 0,
            fb_va: core::ptr::null_mut(),
            w: 0,
            h: 0,
        }
    }
}

/// Resource ID allocator.  IDs are allocated **monotonically** and never
/// reused, mirroring the Linux virtio-gpu driver's `virglhack`
/// (`virtio_gpu_resource_id_get` in virtgpu_object.c): virglrenderer keeps
/// per-handle state and mis-handles a handle that is created again after
/// being unref'd (its `virgl_renderer_resource_create` then fails with
/// EINVAL, and QEMU only surfaces it later as `illegal resource` on
/// SET_SCANOUT, because `virgl_cmd_create_resource_2d/3d` ignore the
/// return value).  `free` therefore only marks the end of the live range.
struct ResourceAlloc {
    next: u32,
}
impl ResourceAlloc {
    const fn new() -> Self {
        ResourceAlloc { next: 1 }
    }
    fn alloc(&mut self) -> Option<u32> {
        // 进程级单调计数：Controller 会在 init() 重试时被重建，所以计数不能
        // 只放在结构体里（否则 handle 又回到 1，被 virgl 拒绝）。与 Linux
        // 驱动里的 `static atomic_t seqno` 一致。
        static SEQ: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(1);
        let id = SEQ.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        if id as usize >= MAX_RESOURCES {
            return None;
        }
        self.next = id + 1;
        Some(id)
    }
    fn free(&mut self, _id: u32) {}
}

/// Async completion tracker.  Each pending submission gets a fence ID;
/// the IRQ handler marks fences complete as the device returns them in
/// the used ring.  `wait_fence` blocks until a fence is done.
#[derive(Clone, Copy)]
struct PendingFence {
    fence_id: u64,
    done: bool,
}
impl PendingFence {
    const fn zero() -> Self {
        PendingFence { fence_id: 0, done: false }
    }
}

/// EDID detailed timing descriptor (18 bytes at offset 54+2*n within the
/// 128-byte base block).  We only extract width/height in mm + pixel clock
/// to compute the preferred resolution; the full EDID parse is deliberately
/// minimal 鈥?virtio-gpu's GET_DISPLAY_INFO is authoritative when present.
/// 该描述符是 18 字节紧凑编码(字段跨字节位域),不定义 repr(C) 结构体、
/// 也不构造引用——按字节读取见 get_edid。

// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?
// Controller
// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?

struct Virtq {
    phys: u64,
    desc: *mut VirtqDesc,
    avail: *mut VirtqAvail,
    used: *mut VirtqUsed,
    avail_idx: u16,
    last_used: u16,
    free_head: u16,
    free_count: u16,
}

impl Virtq {
    const fn zero() -> Self {
        Virtq {
            phys: 0,
            desc: core::ptr::null_mut(),
            avail: core::ptr::null_mut(),
            used: core::ptr::null_mut(),
            avail_idx: 0,
            last_used: 0,
            free_head: 0,
            free_count: 0,
        }
    }
}

struct Controller {
    transport: Transport,
    irq: u8,
    msix_active: bool,
    // control virtqueue (queue 0)
    vq: Virtq,
    // cursor virtqueue (queue 1)
    cvq: Virtq,
    cmd_phys: u64,
    cmd_va: *mut u8,
    resp_phys: u64,
    resp_va: *mut u8,
    // framebuffer (scanout 0 鈥?the one the console writes to)
    fb_phys: u64,       // contiguous phys (0 if scatter-gather)
    fb_scatter: bool,   // true if aperture-mapped scatter-gather
    fb_aperture: usize, // VA base when scatter-gather
    fb_bytes: usize,
    fb2_bytes: usize,   // size of the other half of the double buffer
    fb_va: *mut u32,
    fb_va2: *mut u32,    // second DMA buffer for double-buffering
    fb_phys2: u64,
    back_rid: u32,
    flip_idx: u32,        // 0 or 1: which buffer console writes
    fb_width: u32,
    fb_height: u32,
    fb_stride: u32,
    resource_id: u32,
    // per-scanout independent framebuffer resources (multi-scanout)
    scanout_res: [ScanoutResource; MAX_SCANOUTS],
    // resource ID allocator (dynamic, not hardcoded)
    resource_alloc: ResourceAlloc,
    // multi-scanout
    scanouts: [ScanoutInfo; MAX_SCANOUTS],
    num_scanouts: usize,
    // hardware cursor
    cursor_rid: u32,
    cursor_hot_x: u32,
    cursor_hot_y: u32,
    cursor_pos_x: u32,
    cursor_pos_y: u32,
    cursor_visible: bool,
    cursor_hw_ok: bool,       // true if hardware cursor init succeeded
    cursor_dma_phys: u64,
    cursor_dma_pages: usize,
    cursor_dma_va: *mut u32,
    // async submission (fence tracking)
    next_fence_id: u64,
    pending_fences: [PendingFence; MAX_PENDING_FENCES],
    // Map descriptor head index -> fence_id for pending async submits
    fence_map: [u64; QUEUE_SIZE],
    // 异步 FLUSH：一页 DMA（4 槽 × cmd/resp），以及"槽是否在飞"与
    // "desc 头 → 槽"两张表（回执回收时据此把槽还回来）。
    flush_dma_phys: u64,
    flush_dma_va: *mut u8,
    flush_slot_busy: [bool; FLUSH_ASYNC_SLOTS],
    flush_slot_of_head: [u8; QUEUE_SIZE],
    flush_slot_rr: usize,
    /// 异步 FLUSH 的统计：发射数 / 退回同步的次数（判断异步路径是否真在走；
    /// 目前只写，留给 `shutdown`/串口诊断用）。
    #[allow(dead_code)]
    flush_async_count: u64,
    #[allow(dead_code)]
    flush_async_fallback: u64,
    // 异步 TRANSFER：同样一页 DMA（3 槽 × cmd/resp），外加每槽"正在读哪个
    // 矩形"——客机写这块矩形之前要先等它回来。
    xfer_dma_phys: u64,
    xfer_dma_va: *mut u8,
    xfer_slot_busy: [bool; XFER_ASYNC_SLOTS],
    xfer_slot_of_head: [u8; QUEUE_SIZE],
    xfer_slot_rect: [Rect; XFER_ASYNC_SLOTS],
    xfer_slot_rr: usize,
    #[allow(dead_code)]
    xfer_async_count: u64,
    #[allow(dead_code)]
    xfer_async_fallback: u64,
    /// 设备回报非 OK 的 TRANSFER 次数（异步路径没有返回值可看，只能收链时查）。
    #[allow(dead_code)]
    xfer_errors: u64,
    // MSI-X multi-vector: [ctrl, cursor, config] vector numbers, 0 = unused
    msix_vectors: [usize; MSIX_NUM_VECTORS],
    // virgl 3D context（0 表示没有）。**只用于离屏渲染**；scanout 恒为 2D
    // （2026-12-06 解耦，见 `create_scanout_resource`）。
    virgl_ctx: u32,
    #[allow(dead_code)]
    use_3d: bool,
    /// host3d blob 路径开关，保留给将来的离屏资源；不参与上屏。
    #[allow(dead_code)]
    use_blob: bool,
    /// §6.23 外部扫描源：scanout 0 现在指着**客户端 shm**（不是 fb）时，
    /// 这里记它的资源 id 与行跨度；`RESOURCE_INVALID` = 没绑定。
    ext_rid: u32,
    ext_stride: u32,
    ext_w: u32,
    ext_h: u32,
    /// §6.28 独立 gbuf 表（每块客户端缓冲一个资源，互不干扰）。
    gbufs: [Gbuf; GBUF_MAX],
}

unsafe impl Send for Controller {}

static VIRTIO_GPU: SpinLock<Option<Controller>> = SpinLock::new(None);

// Latest cursor request. Mouse movement must never block on a long console
// flush: producers store the newest position and a short try_lock applies it.
const CURSOR_REQ_VALID: u64 = 1 << 49;
const CURSOR_REQ_VISIBLE: u64 = 1 << 48;
static CURSOR_REQ: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?
// PCI config space access (0xCF8/0xCFC legacy mechanism)
// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?

fn pci_read(bus: u8, dev: u8, fun: u8, off: u8) -> u32 {
    // PCI config mechanism #1 addresses a dword; the two low bits of the
    // offset are discarded by hardware.  Capabilities and status live at
    // non-dword-aligned offsets (e.g. PCI_STATUS=0x06), so right-shift the
    // returned dword so the caller's byte offset lands in the low byte.
    let aligned = off & 0xFC;
    let addr = 0x8000_0000u32
        | ((bus as u32) << 16)
        | ((dev as u32) << 11)
        | ((fun as u32) << 8)
        | (aligned as u32);
    unsafe {
        outl(PCI_ADDR, addr);
        let v = inl(PCI_DATA);
        v >> ((off & 3) * 8)
    }
}

fn pci_write(bus: u8, dev: u8, fun: u8, off: u8, value: u32) {
    let addr = 0x8000_0000u32
        | ((bus as u32) << 16)
        | ((dev as u32) << 11)
        | ((fun as u32) << 8)
        | (off as u32 & 0xFC);
    unsafe {
        outl(PCI_ADDR, addr);
        outl(PCI_DATA, value);
    }
}

/// Read a PCI capability at the given config offset (8-bit reads for
/// cap ID + next ptr, and the cap is at a dword-aligned address).
fn pci_read_cap(bus: u8, dev: u8, fun: u8, cap_off: u8) -> (u8, u8) {
    let v = pci_read(bus, dev, fun, cap_off);
    ((v & 0xFF) as u8, ((v >> 8) & 0xFF) as u8)
}

/// Scan PCI for the virtio-gpu device, iterating all functions (0..8) of
/// each device to handle multi-function devices.
fn find_virtio_gpu() -> Option<(u8, u8, u8)> {
    for bus in 0..=255u8 {
        for dev in 0..32u8 {
            for fun in 0..8u8 {
                let id = pci_read(bus, dev, fun, 0x00);
                if id == 0 || id == 0xFFFF_FFFF {
                    if fun == 0 {
                        break; // no device at function 0 鈫?no more functions
                    }
                    continue;
                }
                let vendor = id & 0xFFFF;
                let device = (id >> 16) & 0xFFFF;
                if vendor == VIRTIO_VENDOR_ID && device == VIRTIO_GPU_DEVICE_ID {
                    return Some((bus, dev, fun));
                }
            }
        }
    }
    None
}

// 鈹€鈹€ MSI-X capability parsing 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€
struct MsixCap {
    table_offset: u32, // offset within BAR
    table_bir: u8,     // BAR index (0..5)
    control: u16,
    cap_off: u8,
}

/// Walk the PCI capability list looking for MSI-X (cap ID 0x11).
fn find_msix(bus: u8, dev: u8, fun: u8) -> Option<MsixCap> {
    let status = pci_read(bus, dev, fun, PCI_STATUS);
    if status & PCI_STATUS_CAP_LIST == 0 {
        return None;
    }
    let mut ptr = (pci_read(bus, dev, fun, PCI_CAPABILITY_LIST) & 0xFF) as u8;
    while ptr != 0 {
        let (cap_id, next) = pci_read_cap(bus, dev, fun, ptr);
        if cap_id == PCI_CAP_ID_MSIX {
            let dword = pci_read(bus, dev, fun, ptr + 4);
            let table_off = dword & 0xFFFF_FFF8;
            let table_bir = (dword & 0x7) as u8;
            let control = ((pci_read(bus, dev, fun, ptr + 2) >> 16) & 0x7FFF) as u16;
            return Some(MsixCap { table_offset: table_off, table_bir: table_bir, control, cap_off: ptr });
        }
        ptr = next;
    }
    None
}

/// Read a BAR's base address and type (memory vs I/O).  Returns (base, is_io).
/// The base is a full 64-bit address (64-bit memory BARs are supported).
fn read_bar(bus: u8, dev: u8, fun: u8, bar: u8) -> (u64, bool) {
    let v = pci_read(bus, dev, fun, bar);
    if v & 1 != 0 {
        ((v & !0x3) as u64, true)
    } else {
        // 64-bit memory BAR: low 32 bits here, high 32 in next BAR.
        let lo = (v & !0xF) as u64;
        let hi = if (v >> 1) & 3 == 2 {
            pci_read(bus, dev, fun, bar + 4) as u64
        } else {
            0
        };
        (lo | (hi << 32), false)
    }
}

// 鈹€鈹€ modern virtio capability list parsing 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€
#[derive(Clone, Copy)]
struct ModernCap {
    bar: u8,
    offset: u32,
    length: u32,
}

struct ModernCaps {
    common: ModernCap,
    isr: ModernCap,
    notify: ModernCap,
    notify_mul: u32,
}

/// Parse the virtio modern capability list.  Returns None if the device has
/// no modern capability list (pure legacy device).
fn find_modern_caps(bus: u8, dev: u8, fun: u8) -> Option<ModernCaps> {
    let status = pci_read(bus, dev, fun, PCI_STATUS);
    if status & PCI_STATUS_CAP_LIST == 0 {
        return None;
    }
    let mut common = None;
    let mut isr = None;
    let mut notify = None;
    let mut notify_mul = 0u32;
    let mut ptr = (pci_read(bus, dev, fun, PCI_CAPABILITY_LIST) & 0xFF) as u8;
    while ptr != 0 {
        let (cap_id, next) = pci_read_cap(bus, dev, fun, ptr);
        if cap_id == PCI_CAP_ID_VNDR {
            // virtio_pci_cap is 16 bytes: [cap_id, next, cap_len, cfg_type,
            // bar, id, padding(2), offset(4), length(4)].  The notify cap
            // appends a 4-byte notify_off_multiplier (20 bytes total).
            let cap_len = ((pci_read(bus, dev, fun, ptr) >> 16) & 0xFF) as u8;
            if cap_len >= 16 {
                // cfg_type is byte 3 of the capability's first dword.  pci_read
                // aligns its offset, so read that dword and extract byte 3.
                let cfg = ((pci_read(bus, dev, fun, ptr) >> 24) & 0xFF) as u8;
                let cap = ModernCap {
                    bar: (pci_read(bus, dev, fun, ptr + 4) & 0xFF) as u8,
                    offset: pci_read(bus, dev, fun, ptr + 8),
                    length: pci_read(bus, dev, fun, ptr + 12),
                };
                if cap.bar >= 6 || cap.length == 0 {
                    ptr = next;
                    continue;
                }
                match cfg {
                    VIRTIO_PCI_CAP_COMMON => common = Some(cap),
                    VIRTIO_PCI_CAP_ISR => isr = Some(cap),
                    VIRTIO_PCI_CAP_NOTIFY => {
                        notify = Some(cap);
                        notify_mul = if cap_len >= 20 {
                            pci_read(bus, dev, fun, ptr + 16)
                        } else {
                            1 // no multiplier field 鈫?implicit multiplier of 1
                        };
                    }
                    _ => {}
                }
            }
        }
        ptr = next;
    }
    let common = common?;
    Some(ModernCaps {
        common,
        isr: isr?,
        notify: notify?,
        notify_mul,
    })
}

/// Map one modern virtio capability.  The BIR in each capability selects its
/// own BAR; modern virtio devices are not required to expose a usable BAR0.
fn map_modern_cap(bus: u8, dev: u8, fun: u8, cap: ModernCap, extra_len: u32) -> Option<*mut u8> {
    let bar = PCI_BAR0.checked_add(cap.bar.checked_mul(4)?)?;
    let (bar_base, is_io) = read_bar(bus, dev, fun, bar);
    if is_io || bar_base == 0 {
        return None;
    }
    let len = cap.length.max(extra_len) as usize;
    let mapped = vmm::map_phys_pages(
        bar_base.checked_add(cap.offset as u64)?,
        len,
        vmm::PTE_PCD | vmm::PTE_PWT | vmm::PTE_WRITABLE | vmm::PTE_PRESENT,
    );
    if mapped.is_null() { None } else { Some(mapped) }
}

// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?
// Virtqueue setup + descriptor free-list
// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?

/// 描述符表之后的 avail 环偏移 = 16 * queue_size(legacy 规范)。
const fn vq_avail_off() -> usize {
    core::mem::size_of::<VirtqDesc>() * QUEUE_SIZE
}

/// used 环偏移:avail 环之后按 4 KiB 对齐(legacy 规范)。legacy 与
/// modern 两条传送路径必须用同一布局,所以两边都调用本函数。
const fn vq_used_off() -> usize {
    let end = vq_avail_off() + 4 + 2 * QUEUE_SIZE + 2;
    (end + 4095) & !4095
}

/// Allocate 2 contiguous pages, zero them, return a Virtq with the
/// descriptor table / avail / used laid out and a free-list initialised.
fn alloc_virtq() -> Option<Virtq> {
    let phys = pmm::alloc_kind(pmm::FrameKindTag::ContigBelow, 2 as u64, DMA_LIMIT)?;
    if !vmm::map_physical_range(phys, 8192) {
        return None;
    }
    let va = vmm::phys_win(phys) as *mut u8;
    unsafe {
        core::ptr::write_bytes(va, 0, 8192);
    }
    let desc = va as *mut VirtqDesc;
    let avail = (va as usize + vq_avail_off()) as *mut VirtqAvail;
    let used = (va as usize + vq_used_off()) as *mut VirtqUsed;
    // Initialise free-list: desc[i].next = i+1
    unsafe {
        for i in 0..QUEUE_SIZE {
            (*desc.add(i)).next = (i + 1) as u16;
        }
        (*desc.add(QUEUE_SIZE - 1)).next = 0xFFFF; // end marker
    }
    Some(Virtq {
        phys,
        desc,
        avail,
        used,
        avail_idx: 0,
        last_used: 0,
        free_head: 0,
        free_count: QUEUE_SIZE as u16,
    })
}

/// Pop one free descriptor index.  Returns None when the table is full.
unsafe fn alloc_desc(vq: &mut Virtq) -> Option<u16> {
    if vq.free_count == 0 {
        return None;
    }
    let head = vq.free_head;
    let next = (*vq.desc.add(head as usize)).next;
    vq.free_head = next;
    vq.free_count -= 1;
    Some(head)
}

/// Return a chain of descriptors (starting at `head`) to the free list.
unsafe fn free_desc_chain(vq: &mut Virtq, head: u16) {
    let mut cur = head;
    loop {
        let idx = cur as usize;
        if idx >= QUEUE_SIZE {
            break;
        }
        let next = (*vq.desc.add(idx)).next;
        (*vq.desc.add(idx)).next = vq.free_head;
        vq.free_head = cur;
        vq.free_count += 1;
        if next == 0xFFFF {
            break;
        }
        cur = next;
    }
}

/// Rebuild a virtqueue's free-list from scratch and resynchronise the used
/// ring cursor.  Used on command timeout: the descriptor chain that timed
/// out is abandoned (the device may still hold it), so we reset to a clean
/// free-list rather than freeing a partial chain.  A full device reset is
/// still required for 100% correctness if the device later completes the
/// abandoned descriptors.
unsafe fn reset_virtq(vq: &mut Virtq) {
    for i in 0..QUEUE_SIZE {
        (*vq.desc.add(i)).next = if i + 1 < QUEUE_SIZE { (i + 1) as u16 } else { 0xFFFF };
    }
    vq.free_head = 0;
    vq.free_count = QUEUE_SIZE as u16;
    let used = &*vq.used;
    vq.last_used = core::ptr::read_volatile(&used.idx);
}

/// Configure a virtqueue with the device.  `index` is the queue index
/// (0 = control, 1 = cursor).
unsafe fn setup_queue(ctrl: &mut Controller, index: u16, vq_phys: u64) -> bool {
    match ctrl.transport {
        Transport::Legacy { .. } => {
            ctrl.transport.w16(LEG_QUEUE_SELECT, index);
            let qsize = ctrl.transport.r16(LEG_QUEUE_SIZE);
            if (qsize as usize) < QUEUE_SIZE {
                ksupport::idt::serial_hex_line("[virtio-gpu] queue too small=", qsize as u64);
                return false;
            }
            ctrl.transport.w32(LEG_QUEUE_PFN, (vq_phys >> 12) as u32);
        }
        Transport::Modern { .. } => {
            ctrl.transport.mod_w16(MOD_QUEUE_SELECT, index);
            let max_size = ctrl.transport.mod_r16(MOD_QUEUE_SIZE);
            if (max_size as usize) < QUEUE_SIZE {
                ksupport::idt::serial_hex_line("[virtio-gpu] queue too small=", max_size as u64);
                return false;
            }
            ctrl.transport.mod_w16(MOD_QUEUE_SIZE, QUEUE_SIZE as u16);
            let p = vq_phys;
            ctrl.transport.mod_w32(MOD_QUEUE_DESC_LO, (p & 0xFFFF_FFFF) as u32);
            ctrl.transport.mod_w32(MOD_QUEUE_DESC_HI, (p >> 32) as u32);
            let a = vq_phys + vq_avail_off() as u64;
            ctrl.transport.mod_w32(MOD_QUEUE_AVAIL_LO, (a & 0xFFFF_FFFF) as u32);
            ctrl.transport.mod_w32(MOD_QUEUE_AVAIL_HI, (a >> 32) as u32);
            let u = vq_phys + vq_used_off() as u64;
            ctrl.transport.mod_w32(MOD_QUEUE_USED_LO, (u & 0xFFFF_FFFF) as u32);
            ctrl.transport.mod_w32(MOD_QUEUE_USED_HI, (u >> 32) as u32);
            // Disable MSI-X vector association (use INTx fallback or vector 0).
            ctrl.transport.mod_w16(MOD_QUEUE_MSIX_VECTOR, 0xFFFF);
            ctrl.transport.mod_w16(MOD_QUEUE_ENABLE, 1);
        }
    }
    true
}

// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?
// Helper: read timestamp counter (for timeout)
// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?

#[inline(always)]
fn rdtsc() -> u64 {
    unsafe { core::arch::x86_64::_rdtsc() }
}

/// Convert microseconds to TSC ticks (roughly, using an estimate of 2 GHz).
/// This is only used for timeout; exactness is not critical.
const TSC_FREQ_MHZ: u64 = 2000; // 2 GHz estimate
fn us_to_ticks(us: u64) -> u64 {
    us * TSC_FREQ_MHZ
}

// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?
// Virtqueue submission (synchronous polling with timeout)
// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?

/// Submit a command buffer and wait for the response.  Allocates two
/// descriptors from the free-list: desc 0 = command (device-read, F_NEXT),
/// desc 1 = response (device-write, F_WRITE).  After completion the
/// descriptors are returned to the free-list.
fn submit_and_wait(ctrl: &mut Controller, cmd_len: usize, resp_len: usize) -> bool {
    submit_and_wait_timeout(ctrl, cmd_len, resp_len, CMD_TIMEOUT_US)
}

/// Like submit_and_wait but with an explicit timeout in microseconds.
/// Used by slow-to-fail probes (e.g. EDID on devices that may not support
/// the command) so a single missing feature cannot stall boot.
fn submit_and_wait_timeout(
    ctrl: &mut Controller,
    cmd_len: usize,
    resp_len: usize,
    timeout_us: u64,
) -> bool {
    unsafe {
        let head = match alloc_desc(&mut ctrl.vq) {
            Some(h) => h,
            None => {
                ksupport::idt::serial_line("[virtio-gpu] no free desc");
                return false;
            }
        };
        let resp_head = match alloc_desc(&mut ctrl.vq) {
            Some(h) => h,
            None => {
                free_desc_chain(&mut ctrl.vq, head);
                return false;
            }
        };
        // Wire head 鈫?resp_head
        (*ctrl.vq.desc.add(head as usize)).addr = ctrl.cmd_phys;
        (*ctrl.vq.desc.add(head as usize)).len = cmd_len as u32;
        (*ctrl.vq.desc.add(head as usize)).flags = VRING_DESC_F_NEXT;
        (*ctrl.vq.desc.add(head as usize)).next = resp_head;
        (*ctrl.vq.desc.add(resp_head as usize)).addr = ctrl.resp_phys;
        (*ctrl.vq.desc.add(resp_head as usize)).len = resp_len as u32;
        (*ctrl.vq.desc.add(resp_head as usize)).flags = VRING_DESC_F_WRITE;
        (*ctrl.vq.desc.add(resp_head as usize)).next = 0xFFFF;

        let avail = &mut *ctrl.vq.avail;
        let idx = ctrl.vq.avail_idx;
        avail.ring[(idx as usize) % QUEUE_SIZE] = head;
        core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
        avail.idx = idx.wrapping_add(1);
        ctrl.vq.avail_idx = idx.wrapping_add(1);

        ctrl.transport.notify_queue(0);

        // Poll the used ring with timeout.
        let used = &*ctrl.vq.used;
        let start = rdtsc();
        let timeout_ticks = us_to_ticks(timeout_us);
        loop {
            let uidx = core::ptr::read_volatile(&used.idx);
            if uidx != ctrl.vq.last_used {
                // At least one descriptor completed.
                // We need to drain all completions (not just one) to keep ring consistent.
                drain_used(ctrl); // This will free descriptors and update last_used.
                let response = &*(ctrl.resp_va as *const CtrlHdr);
                return response.hdr_type >= RESP_OK_BASE && response.hdr_type < RESP_ERR_BASE;
            }
            if rdtsc().wrapping_sub(start) > timeout_ticks {
                ksupport::idt::serial_line("[virtio-gpu] submit_and_wait timeout 鈥?resetting queue");
                reset_virtq(&mut ctrl.vq);
                return false;
            }
            core::hint::spin_loop();
        }
    }
}

/// Submit to the cursor virtqueue (queue 1).  Same two-descriptor pattern.
fn submit_cursor(ctrl: &mut Controller, cmd_len: usize, resp_len: usize) -> bool {
    unsafe {
        let head = match alloc_desc(&mut ctrl.cvq) {
            Some(h) => h,
            None => return false,
        };
        let resp_head = match alloc_desc(&mut ctrl.cvq) {
            Some(h) => h,
            None => {
                free_desc_chain(&mut ctrl.cvq, head);
                return false;
            }
        };
        (*ctrl.cvq.desc.add(head as usize)).addr = ctrl.cmd_phys;
        (*ctrl.cvq.desc.add(head as usize)).len = cmd_len as u32;
        (*ctrl.cvq.desc.add(head as usize)).flags = VRING_DESC_F_NEXT;
        (*ctrl.cvq.desc.add(head as usize)).next = resp_head;
        (*ctrl.cvq.desc.add(resp_head as usize)).addr = ctrl.resp_phys;
        (*ctrl.cvq.desc.add(resp_head as usize)).len = resp_len as u32;
        (*ctrl.cvq.desc.add(resp_head as usize)).flags = VRING_DESC_F_WRITE;
        (*ctrl.cvq.desc.add(resp_head as usize)).next = 0xFFFF;

        let avail = &mut *ctrl.cvq.avail;
        let idx = ctrl.cvq.avail_idx;
        avail.ring[(idx as usize) % QUEUE_SIZE] = head;
        core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
        avail.idx = idx.wrapping_add(1);
        ctrl.cvq.avail_idx = idx.wrapping_add(1);

        ctrl.transport.notify_queue(1);

        let used = &*ctrl.cvq.used;
        let start = rdtsc();
        let timeout_ticks = us_to_ticks(CMD_TIMEOUT_US);
        loop {
            let uidx = core::ptr::read_volatile(&used.idx);
            if uidx != ctrl.cvq.last_used {
                let elem = &(*ctrl.cvq.used).ring[(ctrl.cvq.last_used as usize) % QUEUE_SIZE];
                drain_used(ctrl);
                return true;
            }
            if rdtsc().wrapping_sub(start) > timeout_ticks {
                ksupport::idt::serial_line("[virtio-gpu] submit_cursor timeout 鈥?resetting queue");
                reset_virtq(&mut ctrl.cvq);
                return false;
            }
            core::hint::spin_loop();
        }
    }
}

/// Drain completed descriptors from the used ring.  Called from the IRQ
/// handler and from synchronous wait loops; releases descriptors back to
/// the free-list and marks fences complete.
unsafe fn drain_used(ctrl: &mut Controller) {
    // Control queue
    let vq = &mut ctrl.vq;
    let used = &*vq.used;
    while core::ptr::read_volatile(&used.idx) != vq.last_used {
        let elem = &used.ring[(vq.last_used as usize) % QUEUE_SIZE];
        let head_idx = elem.id as u16;
        // elem.id 由设备填写:先做边界检查(free_desc_chain 同样检查),
        // 否则 fence_map / desc 表都会被越界索引(读+写都是 UB)。
        if head_idx as usize >= QUEUE_SIZE {
            ksupport::idt::serial_hex_line("[virtio-gpu] bad used id=", head_idx as u64);
            vq.last_used = vq.last_used.wrapping_add(1);
            continue;
        }
        // Check if this head belonged to an async submission (fence_map entry)
        let fence_id = ctrl.fence_map[head_idx as usize];
        if fence_id != 0 {
            // Mark the corresponding fence as done.
            for pf in &mut ctrl.pending_fences {
                if pf.fence_id == fence_id {
                    pf.done = true;
                    break;
                }
            }
            ctrl.fence_map[head_idx as usize] = 0; // clear mapping
        }
        // 异步 FLUSH 的槽回收：这条链回来之后，那个槽的 cmd/resp 才能重用。
        let slot = ctrl.flush_slot_of_head[head_idx as usize];
        if slot != 0xFF {
            if (slot as usize) < FLUSH_ASYNC_SLOTS {
                ctrl.flush_slot_busy[slot as usize] = false;
            }
            ctrl.flush_slot_of_head[head_idx as usize] = 0xFF;
        }
        // 异步 TRANSFER 的槽回收。收链是**唯一**能看到设备回执的地方（异步
        // 路径没有返回值可检查），所以顺手读一下 resp 头：非 OK 计一次错，
        // 第一次和每 64 次打一行（TRANSFER 失败通常是 UUID 错/资源没 backing，
        // 属于致命配置问题，不能静默）。
        let xs = ctrl.xfer_slot_of_head[head_idx as usize];
        if xs != 0xFF {
            if (xs as usize) < XFER_ASYNC_SLOTS {
                let resp = ctrl.xfer_dma_va
                    .add(XFER_SLOT_RESP_OFF + (xs as usize) * FLUSH_SLOT_RESP_STRIDE)
                    as *const CtrlHdr;
                let ty = core::ptr::read_volatile(&(*resp).hdr_type);
                if ty < RESP_OK_BASE || ty >= RESP_ERR_BASE {
                    ctrl.xfer_errors += 1;
                    if ctrl.xfer_errors == 1 || ctrl.xfer_errors % 64 == 0 {
                        ksupport::idt::serial_hex_line(
                            "[virtio-gpu] TRANSFER resp err=",
                            ty as u64,
                        );
                    }
                }
                ctrl.xfer_slot_busy[xs as usize] = false;
                ctrl.xfer_slot_rect[xs as usize] =
                    Rect { x: 0, y: 0, width: 0, height: 0 };
            }
            ctrl.xfer_slot_of_head[head_idx as usize] = 0xFF;
        }
        free_desc_chain(vq, head_idx);
        vq.last_used = vq.last_used.wrapping_add(1);
    }

    // Cursor queue
    let cvq = &mut ctrl.cvq;
    let used = &*cvq.used;
    while core::ptr::read_volatile(&used.idx) != cvq.last_used {
        let elem = &used.ring[(cvq.last_used as usize) % QUEUE_SIZE];
        let head_idx = elem.id as u16;
        // Cursor commands are synchronous (no fence) so just free.
        free_desc_chain(cvq, head_idx);
        cvq.last_used = cvq.last_used.wrapping_add(1);
    }
}

// ── 异步 FLUSH ────────────────────────────────────────────────────────────

/// 挑一个空闲的 FLUSH 槽；顺手收掉已经回来的链（非阻塞）。
/// 返回 `None` 表示 4 个槽全在飞（调用方退回同步提交）。
unsafe fn flush_slot_begin(ctrl: &mut Controller) -> Option<usize> {
    drain_used(ctrl);
    if ctrl.flush_dma_va.is_null() {
        return None;
    }
    for i in 0..FLUSH_ASYNC_SLOTS {
        let s = (ctrl.flush_slot_rr + i) % FLUSH_ASYNC_SLOTS;
        if !ctrl.flush_slot_busy[s] {
            ctrl.flush_slot_rr = (s + 1) % FLUSH_ASYNC_SLOTS;
            return Some(s);
        }
    }
    None
}

/// 该槽命令缓冲的用户可写指针（内核高半区别名，任意 CR3 都有效）。
unsafe fn flush_slot_cmd(ctrl: &Controller, slot: usize) -> *mut u8 {
    ctrl.flush_dma_va
        .add(slot * FLUSH_SLOT_CMD_STRIDE)
}

/// 把槽里已经写好的命令发射出去，**不等回执**。
unsafe fn flush_slot_kick(ctrl: &mut Controller, slot: usize, cmd_len: usize) -> bool {
    let head = match alloc_desc(&mut ctrl.vq) {
        Some(h) => h,
        None => {
            ctrl.flush_async_fallback += 1;
            return false;
        }
    };
    let resp_head = match alloc_desc(&mut ctrl.vq) {
        Some(h) => h,
        None => {
            free_desc_chain(&mut ctrl.vq, head);
            ctrl.flush_async_fallback += 1;
            return false;
        }
    };
    let cmd_phys = ctrl.flush_dma_phys + (slot * FLUSH_SLOT_CMD_STRIDE) as u64;
    let resp_phys = ctrl.flush_dma_phys
        + FLUSH_SLOT_RESP_OFF as u64
        + (slot * FLUSH_SLOT_RESP_STRIDE) as u64;
    (*ctrl.vq.desc.add(head as usize)).addr = cmd_phys;
    (*ctrl.vq.desc.add(head as usize)).len = cmd_len as u32;
    (*ctrl.vq.desc.add(head as usize)).flags = VRING_DESC_F_NEXT;
    (*ctrl.vq.desc.add(head as usize)).next = resp_head;
    (*ctrl.vq.desc.add(resp_head as usize)).addr = resp_phys;
    (*ctrl.vq.desc.add(resp_head as usize)).len = core::mem::size_of::<CtrlHdr>() as u32;
    (*ctrl.vq.desc.add(resp_head as usize)).flags = VRING_DESC_F_WRITE;
    (*ctrl.vq.desc.add(resp_head as usize)).next = 0xFFFF;

    let avail = &mut *ctrl.vq.avail;
    let idx = ctrl.vq.avail_idx;
    avail.ring[(idx as usize) % QUEUE_SIZE] = head;
    core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
    avail.idx = idx.wrapping_add(1);
    ctrl.vq.avail_idx = idx.wrapping_add(1);
    ctrl.transport.notify_queue(0);

    ctrl.flush_slot_busy[slot] = true;
    ctrl.flush_slot_of_head[head as usize] = slot as u8;
    ctrl.flush_async_count += 1;
    true
}

// ── 异步 TRANSFER ──────────────────────────────────────────────────────────

/// 该槽命令缓冲的指针（高半区直接映射别名，任意 CR3 都有效）。
unsafe fn xfer_slot_cmd(ctrl: &Controller, slot: usize) -> *mut u8 {
    ctrl.xfer_dma_va.add(slot * XFER_SLOT_CMD_STRIDE)
}

/// 挑一个空闲的 TRANSFER 槽；顺手收掉已经回来的链（非阻塞）。
unsafe fn xfer_slot_begin(ctrl: &mut Controller) -> Option<usize> {
    drain_used(ctrl);
    if ctrl.xfer_dma_va.is_null() {
        return None;
    }
    for i in 0..XFER_ASYNC_SLOTS {
        let s = (ctrl.xfer_slot_rr + i) % XFER_ASYNC_SLOTS;
        if !ctrl.xfer_slot_busy[s] {
            ctrl.xfer_slot_rr = (s + 1) % XFER_ASYNC_SLOTS;
            return Some(s);
        }
    }
    None
}

/// 把槽里写好的 TRANSFER 发射出去，**不等回执**，并记下它读的是哪个矩形。
unsafe fn xfer_slot_kick(ctrl: &mut Controller, slot: usize, cmd_len: usize, r: Rect) -> bool {
    // 回执区清零：设备只写 hdr_type，收链时据此判断成功/失败。
    let resp = ctrl.xfer_dma_va.add(XFER_SLOT_RESP_OFF + slot * FLUSH_SLOT_RESP_STRIDE)
        as *mut CtrlHdr;
    core::ptr::write_volatile(&mut (*resp).hdr_type, 0);

    let head = match alloc_desc(&mut ctrl.vq) {
        Some(h) => h,
        None => {
            ctrl.xfer_async_fallback += 1;
            return false;
        }
    };
    let resp_head = match alloc_desc(&mut ctrl.vq) {
        Some(h) => h,
        None => {
            free_desc_chain(&mut ctrl.vq, head);
            ctrl.xfer_async_fallback += 1;
            return false;
        }
    };
    let cmd_phys = ctrl.xfer_dma_phys + (slot * XFER_SLOT_CMD_STRIDE) as u64;
    let resp_phys = ctrl.xfer_dma_phys
        + XFER_SLOT_RESP_OFF as u64
        + (slot * FLUSH_SLOT_RESP_STRIDE) as u64;
    (*ctrl.vq.desc.add(head as usize)).addr = cmd_phys;
    (*ctrl.vq.desc.add(head as usize)).len = cmd_len as u32;
    (*ctrl.vq.desc.add(head as usize)).flags = VRING_DESC_F_NEXT;
    (*ctrl.vq.desc.add(head as usize)).next = resp_head;
    (*ctrl.vq.desc.add(resp_head as usize)).addr = resp_phys;
    (*ctrl.vq.desc.add(resp_head as usize)).len = core::mem::size_of::<CtrlHdr>() as u32;
    (*ctrl.vq.desc.add(resp_head as usize)).flags = VRING_DESC_F_WRITE;
    (*ctrl.vq.desc.add(resp_head as usize)).next = 0xFFFF;

    let avail = &mut *ctrl.vq.avail;
    let idx = ctrl.vq.avail_idx;
    avail.ring[(idx as usize) % QUEUE_SIZE] = head;
    core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
    avail.idx = idx.wrapping_add(1);
    ctrl.vq.avail_idx = idx.wrapping_add(1);

    ctrl.xfer_slot_busy[slot] = true;
    ctrl.xfer_slot_rect[slot] = r;
    ctrl.xfer_slot_of_head[head as usize] = slot as u8;
    ctrl.xfer_async_count += 1;
    ctrl.transport.notify_queue(0);
    true
}

fn rect_overlap(a: Rect, b: Rect) -> bool {
    a.width != 0 && a.height != 0 && b.width != 0 && b.height != 0
        && a.x < b.x.saturating_add(b.width) && b.x < a.x.saturating_add(a.width)
        && a.y < b.y.saturating_add(b.height) && b.y < a.y.saturating_add(a.height)
}

/// 等所有覆盖 `r` 的在飞 TRANSFER 回来。稳态下（帧间隔 ≫ 单条 transfer）
/// 一轮 `drain_used` 就能返回，不产生等待。
unsafe fn wait_xfer_overlap(ctrl: &mut Controller, r: Rect) -> u64 {
    let t0 = ksupport::time::now_ns();
    let start = rdtsc();
    let timeout_ticks = us_to_ticks(CMD_TIMEOUT_US);
    loop {
        drain_used(ctrl);
        let mut hit = false;
        for s in 0..XFER_ASYNC_SLOTS {
            if ctrl.xfer_slot_busy[s] && rect_overlap(ctrl.xfer_slot_rect[s], r) {
                hit = true;
                break;
            }
        }
        if !hit {
            break;
        }
        if rdtsc().wrapping_sub(start) > timeout_ticks {
            ksupport::idt::serial_line("[virtio-gpu] prewrite wait timeout");
            break;
        }
        core::hint::spin_loop();
    }
    ksupport::time::now_ns().saturating_sub(t0)
}

/// `fb_blit` 写像素之前的确认回调（内核 vga 在拷贝循环前调用）。
/// 只有与在飞的 TRANSFER 矩形**相交**时才会等；不相交时就是一次 `drain_used`。
pub unsafe extern "sysv64" fn fb_prewrite(x: u32, y: u32, w: u32, h: u32) {
    let mut g = VIRTIO_GPU.lock();
    if let Some(ctrl) = g.as_mut() {
        let waited = wait_xfer_overlap(ctrl, Rect { x, y, width: w, height: h });
        XFER_WAIT_NS.fetch_add(waited, core::sync::atomic::Ordering::Relaxed);
    }
}

/// Prepare the command/response DMA buffers for a new submission.
/// Every command builder fully overwrites the command header and body, and
/// the submit paths only inspect the response header type, so clearing the
/// response header is sufficient.  (The previous 8 KiB memset ran twice per
/// submitted command and dominated virtio-gpu cost under TCG.)
fn clear_cmd_resp(ctrl: &Controller) {
    unsafe {
        let resp_hdr = ctrl.resp_va as *mut CtrlHdr;
        core::ptr::write_volatile(&mut (*resp_hdr).hdr_type, 0);
    }
}

// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?
// Async submission (fence-tracked, interrupt-driven completion)
// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?

/// Submit a command without waiting for the response.  Allocates a fence
/// slot, assigns a monotonically-increasing fence ID, and notifies the
/// device.  Returns the fence ID on success, 0 on failure (no free desc or
/// no free fence slot).  The caller later calls `wait_fence(id)` or checks
/// `is_fence_done(id)` from the IRQ handler.
fn submit_async(ctrl: &mut Controller, cmd_len: usize, resp_len: usize) -> u64 {
    unsafe {
        let head = match alloc_desc(&mut ctrl.vq) {
            Some(h) => h,
            None => return 0,
        };
        let resp_head = match alloc_desc(&mut ctrl.vq) {
            Some(h) => h,
            None => {
                free_desc_chain(&mut ctrl.vq, head);
                return 0;
            }
        };
        // Find a free fence slot.
        let mut slot = None;
        for i in 0..MAX_PENDING_FENCES {
            if ctrl.pending_fences[i].fence_id == 0 {
                slot = Some(i);
                break;
            }
        }
        let slot = match slot {
            Some(s) => s,
            None => {
                free_desc_chain(&mut ctrl.vq, head);
                ksupport::idt::serial_line("[virtio-gpu] no free fence slot");
                return 0;
            }
        };
        ctrl.next_fence_id = ctrl.next_fence_id.wrapping_add(1);
        if ctrl.next_fence_id == 0 {
            ctrl.next_fence_id = 1;
        }
        let fid = ctrl.next_fence_id;
        ctrl.pending_fences[slot] = PendingFence { fence_id: fid, done: false };
        // Store mapping from head descriptor to fence_id
        ctrl.fence_map[head as usize] = fid;

        // Write command header with fence_id set.
        // The command buffer is at ctrl.cmd_va; we assume the caller has already
        // filled the command body, but we need to set the fence_id in the header.
        // Since we use a generic command buffer, we'll patch the header.
        let hdr_ptr = ctrl.cmd_va as *mut CtrlHdr;
        (*hdr_ptr).fence_id = fid;

        // Set up descriptors (head = command, resp_head = response)
        (*ctrl.vq.desc.add(head as usize)).addr = ctrl.cmd_phys;
        (*ctrl.vq.desc.add(head as usize)).len = cmd_len as u32;
        (*ctrl.vq.desc.add(head as usize)).flags = VRING_DESC_F_NEXT;
        (*ctrl.vq.desc.add(head as usize)).next = resp_head;
        (*ctrl.vq.desc.add(resp_head as usize)).addr = ctrl.resp_phys;
        (*ctrl.vq.desc.add(resp_head as usize)).len = resp_len as u32;
        (*ctrl.vq.desc.add(resp_head as usize)).flags = VRING_DESC_F_WRITE;
        (*ctrl.vq.desc.add(resp_head as usize)).next = 0xFFFF;

        let avail = &mut *ctrl.vq.avail;
        let idx = ctrl.vq.avail_idx;
        avail.ring[(idx as usize) % QUEUE_SIZE] = head;
        core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
        avail.idx = idx.wrapping_add(1);
        ctrl.vq.avail_idx = idx.wrapping_add(1);

        ctrl.transport.notify_queue(0);
        fid
    }
}

/// Check whether a fence has been marked done by the IRQ handler.
fn is_fence_done(ctrl: &Controller, fence_id: u64) -> bool {
    if fence_id == 0 {
        return true;
    }
    for i in 0..MAX_PENDING_FENCES {
        if ctrl.pending_fences[i].fence_id == fence_id {
            return ctrl.pending_fences[i].done;
        }
    }
    true // unknown fence 鈫?treat as done to avoid deadlock
}

/// Block until a fence is complete.  Falls back to polling the used ring
/// directly in case interrupts are not yet enabled or are lost.
fn wait_fence(ctrl: &mut Controller, fence_id: u64) -> bool {
    if fence_id == 0 {
        return true;
    }
    let start = rdtsc();
    let timeout_ticks = us_to_ticks(CMD_TIMEOUT_US);
    loop {
        unsafe { drain_used(ctrl) };
        if is_fence_done(ctrl, fence_id) {
            return true;
        }
        if rdtsc().wrapping_sub(start) > timeout_ticks {
            ksupport::idt::serial_line("[virtio-gpu] wait_fence timeout");
            return false;
        }
        core::hint::spin_loop();
    }
}

/// Release a completed fence slot back to the pool.
fn release_fence(ctrl: &mut Controller, fence_id: u64) {
    if fence_id == 0 {
        return;
    }
    for i in 0..MAX_PENDING_FENCES {
        if ctrl.pending_fences[i].fence_id == fence_id {
            ctrl.pending_fences[i] = PendingFence::zero();
            return;
        }
    }
}

// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?
// 2D command helpers
// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?

/// V1 第一步（只读探针）：枚举 host 的 capset，并逐个尝试 `CTX_CREATE`。
///
/// 这一步不碰 2D 路径：ctx_id 用 1（2D 不用 ctx），建完立刻 `CTX_DESTROY`。
/// 目的只有一个——把“这台机器到底能不能建 3D 上下文”变成串口里的事实。
///
/// R3 规定串口日志只减不增，所以整条链路只输出**一行**打包值：
///   bits 0..3  = 协商到的 3D feature 位（VIRGL=1/BLOB=8/CTX_INIT=16）
///   bit  8     = 看到 venus capset
///   bit  9     = venus 上下文建立成功
///   bits 16..23= venus capset id
///   bits 24..31= venus max_version
fn probe_capsets(ctrl: &mut Controller, negotiated: u64) -> Option<u32> {
    let mut packed = negotiated & 0xf;
    let mut venus_seen = false;
    let mut ctx_id: Option<u32> = None;
    for idx in 0..8u32 {
        clear_cmd_resp(ctrl);
        unsafe {
            let cmd = &mut *(ctrl.cmd_va as *mut GetCapsetInfo);
            cmd.hdr = hdr(CMD_GET_CAPSET_INFO, 0);
            cmd.capset_index = idx;
            cmd.padding = 0;
        }
        let ok = submit_and_wait(
            ctrl,
            core::mem::size_of::<GetCapsetInfo>(),
            core::mem::size_of::<GetCapsetInfoResp>(),
        );
        if !ok {
            break;
        }
        unsafe {
            let resp = &*(ctrl.resp_va as *const GetCapsetInfoResp);
            let id = resp.capset_id;
            if id != CAPSET_VENUS {
                continue;
            }
            venus_seen = true;
            packed |= 1 << 8;
            packed |= ((id as u64) & 0xff) << 16;
            packed |= ((resp.capset_max_version as u64) & 0xff) << 24;

            // 建一个 venus 上下文，成功=host 与 virglrenderer 都认。
            clear_cmd_resp(ctrl);
            let ctx = &mut *(ctrl.cmd_va as *mut CtxCreate);
            ctx.hdr = hdr_ctx(CMD_CTX_CREATE, 0, 1);
            ctx.debug_name = [0u8; 64];
            let n = b"workbench-probe";
            for (i, b) in n.iter().enumerate() {
                if i < 64 { ctx.debug_name[i] = *b; }
            }
            ctx.context_init = id & 0xff;
            ctx.nlen = n.len() as u32;
            let created = submit_and_wait(
                ctrl,
                core::mem::size_of::<CtxCreate>(),
                core::mem::size_of::<CtrlHdr>(),
            );
            if created {
                packed |= 1 << 9;
                clear_cmd_resp(ctrl);
                *(ctrl.cmd_va as *mut CtrlHdr) = hdr_ctx(CMD_CTX_DESTROY, 0, 1);
                let _ = submit_and_wait(
                    ctrl,
                    core::mem::size_of::<CtrlHdr>(),
                    core::mem::size_of::<CtrlHdr>(),
                );
            }
        }
    }

    // host 没有 venus 时，退回 virgl 上下文验证 3D 命令通道本身（V1）：
    // 建 ctx → 提交 0 字节 command buffer → 销毁。仅当 host 提供了 VIRGL
    // 特性位时才做，避免在没有 3D 的设备上白等。
    if !venus_seen && (negotiated & 1) != 0 {
        unsafe {
            clear_cmd_resp(ctrl);
            let ctx = &mut *(ctrl.cmd_va as *mut CtxCreate);
            ctx.hdr = hdr_ctx(CMD_CTX_CREATE, 0, 2);
            ctx.debug_name = [0u8; 64];
            let n = b"v1-empty-submit";
            for (i, b) in n.iter().enumerate() {
                if i < 64 { ctx.debug_name[i] = *b; }
            }
            ctx.context_init = 0;
            ctx.nlen = n.len() as u32;
            if submit_and_wait(
                ctrl,
                core::mem::size_of::<CtxCreate>(),
                core::mem::size_of::<CtrlHdr>(),
            ) {
                packed |= 1 << 10;
                clear_cmd_resp(ctrl);
                let sub = &mut *(ctrl.cmd_va as *mut Submit3D);
                sub.hdr = hdr_ctx(CMD_SUBMIT_3D, 0, 2);
                sub.size = 0;
                sub.padding = 0;
                if submit_and_wait(
                    ctrl,
                    core::mem::size_of::<Submit3D>(),
                    core::mem::size_of::<CtrlHdr>(),
                ) {
                    packed |= 1 << 11;
                }
                // 保留这个 virgl 上下文：后续 scanout 资源走 3D 纹理时要用它。
                ctx_id = Some(2);
            }
        }
    }
    ksupport::idt::serial_hex_line("[virtio-gpu] 3d=", packed);
    ctx_id
}

fn get_display_info(ctrl: &mut Controller) {
    clear_cmd_resp(ctrl);
    unsafe {
        *(ctrl.cmd_va as *mut CtrlHdr) = hdr(CMD_GET_DISPLAY_INFO, 0);
    }
    let ok = submit_and_wait(
        ctrl,
        core::mem::size_of::<CtrlHdr>(),
        core::mem::size_of::<GetDisplayInfoResp>(),
    );
    if !ok {
        ksupport::idt::serial_line("[virtio-gpu] GET_DISPLAY_INFO timeout");
        return;
    }
    unsafe {
        let resp = &*(ctrl.resp_va as *const GetDisplayInfoResp);
        let n = (resp.num_scanouts as usize).min(MAX_SCANOUTS);
        ctrl.num_scanouts = 0;
        for i in 0..n {
            let s = &resp.scanouts[i];
            if s.enabled != 0 && s.r.width != 0 && s.r.height != 0 {
                ctrl.scanouts[ctrl.num_scanouts] = ScanoutInfo {
                    id: i as u32,
                    w: s.r.width,
                    h: s.r.height,
                };
                ctrl.num_scanouts += 1;
            }
        }
    }
}

/// Read the EDID blob for the given scanout and extract the preferred
/// resolution from the first valid detailed timing descriptor.  Returns
/// `Some((width, height))` on success.  virtio-gpu 1.0 devices do not
/// support CMD_GET_EDID (added in 1.1); a timeout returns `None` and the
/// caller falls back to GET_DISPLAY_INFO dimensions.
fn get_edid(ctrl: &mut Controller, scanout_id: u32) -> Option<(u32, u32)> {
    clear_cmd_resp(ctrl);
    unsafe {
        let cmd = &mut *(ctrl.cmd_va as *mut GetEdid);
        cmd.hdr = hdr(CMD_GET_EDID, 0);
        cmd.scanout = scanout_id;
        cmd.padding = 0;
    }
    let ok = submit_and_wait_timeout(
        ctrl,
        core::mem::size_of::<GetEdid>(),
        core::mem::size_of::<GetEdidResp>(),
        EDID_TIMEOUT_US,
    );
    if !ok {
        return None;
    }
    unsafe {
        let resp = &*(ctrl.resp_va as *const GetEdidResp);
        if resp.hdr.hdr_type & 0x8000_0000 != 0 {
            // NOK response 鈥?device doesn't support GET_EDID.
            return None;
        }
        // Check size: we expect at least 128 bytes.
        if resp.size < 128 {
            return None;
        }
        let edid = &resp.edid;
        // Validate base block: bytes 0-1 = 0x00 0xFF (manufacturer header).
        if edid[0] != 0x00 || edid[1] != 0xFF {
            return None;
        }
        // Detailed timing descriptors start at offset 54, each 18 bytes.
        for i in 0..MAX_EDID_DESCRIPTORS {
            let base = 54 + i * 18;
            if base + 18 > EDID_BASE_BLOCK {
                break;
            }
            // A descriptor is a detailed timing if its first two bytes are
            // not 0x00 (monitor descriptor tags 0x00, 0x01, 0x02, 0x10 etc).
            if edid[base] == 0x00 && edid[base + 1] == 0x00 {
                continue;
            }
            // 按字节读(EDID 描述符是 18 字节紧凑编码,不构造引用):
            // b[0..2] = pixel clock(LE u16),b[2]/b[3] = h/v 低 8 位,
            // b[4]/b[7] 高 4 位在 bits7:4。
            let d = &edid[base..base + 18];
            let pixel_clock = ((d[1] as u32) << 8 | d[0] as u32) as u64;
            if pixel_clock == 0 {
                continue;
            }
            // Horizontal/vertical addressable = ((hi bits) << 8) | lo.
            let h = ((d[4] as u32 & 0xF0) << 4) | d[2] as u32;
            let v = ((d[7] as u32 & 0xF0) << 4) | d[5] as u32;
            if h >= 320 && h <= 8192 && v >= 200 && v <= 8192 {
                return Some((h, v));
            }
        }
    }
    None
}

fn resource_create_2d(ctrl: &mut Controller, resource_id: u32, format: u32, w: u32, h: u32) -> bool {
    clear_cmd_resp(ctrl);
    unsafe {
        let cmd = &mut *(ctrl.cmd_va as *mut ResourceCreate2D);
        cmd.hdr = hdr(CMD_RESOURCE_CREATE_2D, 0);
        cmd.resource_id = resource_id;
        cmd.format = format;
        cmd.width = w;
        cmd.height = h;
    }
    submit_and_wait(
        ctrl,
        core::mem::size_of::<ResourceCreate2D>(),
        core::mem::size_of::<CtrlHdr>(),
    )
}

/// virgl 设备上建 3D 纹理资源：`RESOURCE_CREATE_3D` + `CTX_ATTACH_RESOURCE`。
/// 2D 资源在 virgl 后端会被 `virgl_renderer_resource_create` 拒绝
/// （QEMU 不检查返回值，错误延后到 SET_SCANOUT 才以 `illegal resource` 暴露）。
#[allow(dead_code)]
fn resource_create_3d(ctrl: &mut Controller, resource_id: u32, w: u32, h: u32) -> bool {
    clear_cmd_resp(ctrl);
    unsafe {
        let cmd = &mut *(ctrl.cmd_va as *mut ResourceCreate3D);
        cmd.hdr = hdr(CMD_RESOURCE_CREATE_3D, 0);
        cmd.resource_id = resource_id;
        cmd.target = VIRGL_TARGET_TEXTURE_2D;
        cmd.format = VIRTIO_GPU_FORMAT_B8G8R8X8_UNORM;
        cmd.bind = VIRGL_BIND_RENDER_TARGET;
        cmd.width = w;
        cmd.height = h;
        cmd.depth = 1;
        cmd.array_size = 1;
        cmd.last_level = 0;
        cmd.nr_samples = 0;
        cmd.flags = 1; // VIRTIO_GPU_RESOURCE_FLAG_Y_0_TOP
        cmd.padding = 0;
    }
    if !submit_and_wait(
        ctrl,
        core::mem::size_of::<ResourceCreate3D>(),
        core::mem::size_of::<CtrlHdr>(),
    ) {
        return false;
    }
    clear_cmd_resp(ctrl);
    unsafe {
        let cmd = &mut *(ctrl.cmd_va as *mut CtxResource);
        cmd.hdr = hdr_ctx(CMD_CTX_ATTACH_RESOURCE, 0, ctrl.virgl_ctx);
        cmd.resource_id = resource_id;
        cmd.padding = 0;
    }
    submit_and_wait(
        ctrl,
        core::mem::size_of::<CtxResource>(),
        core::mem::size_of::<CtrlHdr>(),
    )
}

/// `TRANSFER_TO_HOST_3D`：把矩形内的像素从 backing 上传到 3D 纹理。
#[allow(dead_code)]
fn transfer_to_host_3d(ctrl: &mut Controller, r: Rect, rid: u32) -> bool {
    clear_cmd_resp(ctrl);
    unsafe {
        let cmd = &mut *(ctrl.cmd_va as *mut TransferToHost3D);
        cmd.hdr = hdr_ctx(CMD_TRANSFER_TO_HOST_3D, 0, ctrl.virgl_ctx);
        cmd.b = Box3D { x: r.x, y: r.y, z: 0, w: r.width, h: r.height, d: 1 };
        cmd.offset = (r.y as u64) * (ctrl.fb_stride as u64) * 4 + (r.x as u64) * 4;
        cmd.resource_id = rid;
        cmd.level = 0;
        cmd.stride = ctrl.fb_stride * 4;
        cmd.layer_stride = 0;
    }
    submit_and_wait(
        ctrl,
        core::mem::size_of::<TransferToHost3D>(),
        core::mem::size_of::<CtrlHdr>(),
    )
}

/// `RESOURCE_CREATE_BLOB`（HOST3D_GUEST）：host 侧建 GL 纹理，backing 仍是
/// guest 物理页（create 命令末尾内联一个 MemEntry）。
#[allow(dead_code)]
fn resource_create_blob_guest(
    ctrl: &mut Controller,
    rid: u32,
    w: u32,
    h: u32,
    phys: u64,
    bytes: usize,
) -> bool {
    clear_cmd_resp(ctrl);
    unsafe {
        let entry = &mut *((ctrl.cmd_va.add(core::mem::size_of::<ResourceCreateBlob>()))
            as *mut MemEntry);
        entry.addr = phys;
        entry.length = bytes as u32;
        entry.padding = 0;
        let cmd = &mut *(ctrl.cmd_va as *mut ResourceCreateBlob);
        cmd.hdr = hdr(CMD_RESOURCE_CREATE_BLOB, 0);
        cmd.resource_id = rid;
        cmd.blob_mem = 3; // VIRTIO_GPU_BLOB_MEM_HOST3D_GUEST
        cmd.blob_flags = BLOB_FLAG_USE_MAPPABLE;
        cmd.nr_entries = 1;
        cmd.blob_id = 0;
        cmd.size = bytes as u64;
        let _ = w;
        let _ = h;
    }
    let cmd_len =
        core::mem::size_of::<ResourceCreateBlob>() + core::mem::size_of::<MemEntry>();
    submit_and_wait(ctrl, cmd_len, core::mem::size_of::<CtrlHdr>())
}

/// `SET_SCANOUT_BLOB`（0x010d）：blob 资源的扫描输出。
#[allow(dead_code)]
fn set_scanout_blob(ctrl: &mut Controller, sid: u32, rid: u32, r: Rect) -> bool {
    clear_cmd_resp(ctrl);
    unsafe {
        let cmd = &mut *(ctrl.cmd_va as *mut SetScanoutBlob);
        cmd.hdr = hdr(CMD_SET_SCANOUT_BLOB, 0);
        cmd.r = r;
        cmd.scanout_id = sid;
        cmd.resource_id = rid;
        cmd.width = r.width;
        cmd.height = r.height;
        cmd.format = VIRTIO_GPU_FORMAT_B8G8R8X8_UNORM;
        cmd.padding = 0;
        cmd.strides = [ctrl.fb_stride * 4, 0, 0, 0];
        cmd.offsets = [0; 4];
    }
    submit_and_wait(
        ctrl,
        core::mem::size_of::<SetScanoutBlob>(),
        core::mem::size_of::<CtrlHdr>(),
    )
}

/// scanout 一个资源。显示资源恒为 2D（见 `create_scanout_resource` 的设计约束），
/// 不再按 `use_blob` 走 `SET_SCANOUT_BLOB`。
fn scanout_rect(ctrl: &mut Controller, sid: u32, rid: u32, r: Rect) -> bool {
    set_scanout(ctrl, sid, rid, r)
}

/// 建一张 scanout 资源。
///
/// **设计约束（2026-12-06 修正）**：显示资源**只用 2D + guest backing**。
///
/// 旧实现优先建 blob(HOST3D_GUEST)/3D 纹理再扫描输出，等于要求宿主把 3D 资源
/// 导出成可扫描的缓冲（dmabuf/EGLImage）。Windows QEMU 的 `egl-headless`（ANGLE）
/// 与 `gtk,gl=on`（WGL）都不提供 dmabuf 导出，`SET_SCANOUT` 必回 `0x1203
/// ERR_INVALID_RESOURCE_ID`；这不是 QEMU 的 bug，是显示面与渲染面耦合错了。
///
/// 解耦后的路径：显示永远 2D（`TRANSFER_TO_HOST_2D` + `FLUSH`，全平台可用）；
/// 3D 只作**离屏渲染目标**，像素用 `TRANSFER_FROM_HOST_3D` 回读到 guest 内存，
/// 再走同一条 2D 上屏路径。venus/virgl 的上下文与 3D 资源因此可以独立存在，
/// 不再决定屏能不能亮。
fn create_scanout_resource(
    ctrl: &mut Controller,
    rid: u32,
    w: u32,
    h: u32,
    phys: u64,
    scatter: bool,
    aperture: usize,
    bytes: usize,
) -> bool {
    resource_create_2d(ctrl, rid, VIRTIO_GPU_FORMAT_B8G8R8X8_UNORM, w, h)
        && resource_attach_backing_explicit(ctrl, rid, phys, scatter, aperture, bytes)
}

/// Attach the framebuffer DMA buffer to a resource.  Uses a single
/// contiguous MemEntry when `fb_phys != 0`, otherwise builds a
/// scatter-gather list of per-page entries backed by the aperture.
/// Now takes explicit parameters to avoid depending on global state.
fn resource_attach_backing_explicit(
    ctrl: &mut Controller,
    resource_id: u32,
    fb_phys: u64,
    fb_scatter: bool,
    _fb_aperture: usize,
    fb_bytes: usize,
) -> bool {
    clear_cmd_resp(ctrl);
    unsafe {
        let hdr_size = core::mem::size_of::<ResourceAttachBacking>();
        let entry_size = core::mem::size_of::<MemEntry>();
        let (entries, nr) = if fb_scatter {
            // Scatter-gather not implemented; return false.
            ksupport::idt::serial_line("[virtio-gpu] scatter-gather not supported");
            return false;
        } else {
            let entry = &mut *((ctrl.cmd_va.add(hdr_size)) as *mut MemEntry);
            entry.addr = fb_phys;
            entry.length = fb_bytes as u32;
            entry.padding = 0;
            (1, 1)
        };
        let cmd = &mut *(ctrl.cmd_va as *mut ResourceAttachBacking);
        cmd.hdr = hdr(CMD_RESOURCE_ATTACH_BACKING, 0);
        cmd.resource_id = resource_id;
        cmd.nr_entries = nr;
        submit_and_wait(ctrl, hdr_size + entry_size * entries, core::mem::size_of::<CtrlHdr>())
    }
}

fn resource_detach_backing(ctrl: &mut Controller, resource_id: u32) -> bool {
    clear_cmd_resp(ctrl);
    unsafe {
        let cmd = &mut *(ctrl.cmd_va as *mut ResourceDetachBacking);
        cmd.hdr = hdr(CMD_RESOURCE_DETACH_BACKING, 0);
        cmd.resource_id = resource_id;
        cmd.padding = 0;
    }
    submit_and_wait(
        ctrl,
        core::mem::size_of::<ResourceDetachBacking>(),
        core::mem::size_of::<CtrlHdr>(),
    )
}

fn resource_unref(ctrl: &mut Controller, resource_id: u32) -> bool {
    clear_cmd_resp(ctrl);
    unsafe {
        let cmd = &mut *(ctrl.cmd_va as *mut ResourceUnref);
        cmd.hdr = hdr(CMD_RESOURCE_UNREF, 0);
        cmd.resource_id = resource_id;
        cmd.padding = 0;
    }
    submit_and_wait(
        ctrl,
        core::mem::size_of::<ResourceUnref>(),
        core::mem::size_of::<CtrlHdr>(),
    )
}

fn set_scanout(ctrl: &mut Controller, scanout_id: u32, resource_id: u32, r: Rect) -> bool {
    clear_cmd_resp(ctrl);
    unsafe {
        let cmd = &mut *(ctrl.cmd_va as *mut SetScanout);
        cmd.hdr = hdr(CMD_SET_SCANOUT, 0);
        cmd.r = r;
        cmd.scanout_id = scanout_id;
        cmd.resource_id = resource_id;
    }
    let ok = submit_and_wait(
        ctrl,
        core::mem::size_of::<SetScanout>(),
        core::mem::size_of::<CtrlHdr>(),
    );
    if !ok {
        unsafe {
            let resp = &*(ctrl.resp_va as *const CtrlHdr);
            ksupport::idt::serial_hex_line("[virtio-gpu] SET_SCANOUT rejected resp=", resp.hdr_type as u64);
        }
    }
    ok
}

/// Transfer a framebuffer rectangle to the host texture and flush it.
/// 显示资源恒为 2D（见 `create_scanout_resource`），所以这里只走
/// `TRANSFER_TO_HOST_2D` + `RESOURCE_FLUSH`；3D/blob 的读回是另一条路径
/// （`TRANSFER_FROM_HOST_3D`），不参与上屏。
fn transfer_and_flush_rect_rid(ctrl: &mut Controller, r: Rect, rid: u32) -> bool {
    let stride = ctrl.fb_stride;
    transfer_and_flush_rect_rid_st(ctrl, r, rid, stride)
}

/// 同上，但**显式给行跨度**：外部扫描源（客户端 shm，§6.23）的行跨度不是
/// `ctrl.fb_stride`，而 `TRANSFER_TO_HOST_2D` 的 `offset` 必须按源的行跨度算，
/// 否则矩形一往下移就错位（宿主按资源宽度当 stride）。
fn transfer_and_flush_rect_rid_st(ctrl: &mut Controller, r: Rect, rid: u32, stride: u32) -> bool {
    // TRANSFER_TO_HOST_2D —— **异步发射**。它读客机内存，所以不能像 FLUSH
    // 那样完全不等；这里只是把等待点挪走：present 只 build + kick 就返回，
    // 下一帧真要写这块矩形时由 `fb_prewrite` 确认（见 `wait_xfer_overlap`）。
    // 下面的 FLUSH 与它同队列，设备按 FIFO 处理，所以纹理一定已经更新完。
    let t_tr0 = ksupport::time::now_ns();
    let kicked = unsafe {
        if !XFER_ASYNC {
            false
        } else {
            match xfer_slot_begin(ctrl) {
                Some(slot) => {
                    let cmd = &mut *(xfer_slot_cmd(ctrl, slot) as *mut TransferToHost2D);
                    cmd.hdr = hdr(CMD_TRANSFER_TO_HOST_2D, 0);
                    cmd.r = r;
                    // QEMU's software renderer copies rows from the backing starting at
                    // `offset`, with row stride == resource stride, into the texture at
                    // (r.y, r.x).  The offset must therefore point at the rect origin
                    // (r.y * stride + r.x * bpp) so source and destination rows align.
                    cmd.offset = (r.y as u64) * (stride as u64) * 4 + (r.x as u64) * 4;
                    cmd.resource_id = rid;
                    cmd.padding = 0;
                    xfer_slot_kick(ctrl, slot, core::mem::size_of::<TransferToHost2D>(), r)
                }
                None => false,
            }
        }
    };
    if kicked {
        PD_TR_NS.fetch_add(
            ksupport::time::now_ns().saturating_sub(t_tr0),
            core::sync::atomic::Ordering::Relaxed,
        );
    } else {
        // 槽全在飞（宿主严重落后）：退回同步提交，保证不丢帧。
        clear_cmd_resp(ctrl);
        unsafe {
            let cmd = &mut *(ctrl.cmd_va as *mut TransferToHost2D);
            cmd.hdr = hdr(CMD_TRANSFER_TO_HOST_2D, 0);
            cmd.r = r;
            cmd.offset = (r.y as u64) * (stride as u64) * 4 + (r.x as u64) * 4;
            cmd.resource_id = rid;
            cmd.padding = 0;
        }
        if !submit_and_wait(
            ctrl,
            core::mem::size_of::<TransferToHost2D>(),
            core::mem::size_of::<CtrlHdr>(),
        ) {
            ksupport::idt::serial_line("[virtio-gpu] TRANSFER timeout");
            return false;
        }
        PD_TR_NS.fetch_add(
            ksupport::time::now_ns().saturating_sub(t_tr0),
            core::sync::atomic::Ordering::Relaxed,
        );
    }
    // RESOURCE_FLUSH —— **异步发射**。这条命令只让宿主把已经 transfer 好的
    // 纹理重画到扫描面，不读客机内存，因此不必等回执：省掉每帧一次 VM exit
    // + 一次 used-ring 轮询。4 个槽全在飞（宿主严重落后）时退回同步提交，
    // 保证不丢帧。
    let t_fl0 = ksupport::time::now_ns();
    let kicked = unsafe {
        match flush_slot_begin(ctrl) {
            Some(slot) => {
                let cmd = &mut *(flush_slot_cmd(ctrl, slot) as *mut ResourceFlush);
                cmd.hdr = hdr(CMD_RESOURCE_FLUSH, 0);
                cmd.r = r;
                cmd.resource_id = rid;
                cmd.padding = 0;
                flush_slot_kick(ctrl, slot, core::mem::size_of::<ResourceFlush>())
            }
            None => false,
        }
    };
    if kicked {
        PD_FL_NS.fetch_add(
            ksupport::time::now_ns().saturating_sub(t_fl0),
            core::sync::atomic::Ordering::Relaxed,
        );
        return true;
    }
    clear_cmd_resp(ctrl);
    unsafe {
        let cmd = &mut *(ctrl.cmd_va as *mut ResourceFlush);
        cmd.hdr = hdr(CMD_RESOURCE_FLUSH, 0);
        cmd.r = r;
        cmd.resource_id = rid;
        cmd.padding = 0;
    }
    if !submit_and_wait(
        ctrl,
        core::mem::size_of::<ResourceFlush>(),
        core::mem::size_of::<CtrlHdr>(),
    ) {
        ksupport::idt::serial_line("[virtio-gpu] FLUSH timeout");
        return false;
    }
    PD_FL_NS.fetch_add(
        ksupport::time::now_ns().saturating_sub(t_fl0),
        core::sync::atomic::Ordering::Relaxed,
    );
    true
}

// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?
// Per-scanout resource setup + dynamic mode switching
// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?

/// Allocate a framebuffer DMA buffer for a single scanout.  Tries
/// contiguous allocation first, returns `(phys, false, 0, va, bytes)`.
/// Scatter-gather is not implemented (returns None).
fn alloc_fb_dma(w: u32, h: u32) -> Option<(u64, bool, usize, *mut u32, usize)> {
    let bytes = (w as usize).checked_mul(h as usize)?.checked_mul(4)?;
    let pages = (bytes + 4095) / 4096;
    let p = pmm::alloc_kind(pmm::FrameKindTag::ContigBelow, pages as u64, DMA_LIMIT)?;
    if !vmm::map_physical_range(p, bytes) {
        pmm::free_frames(p, pages);
        return None;
    }
    // High-half direct-map alias: correct in every CR3 context.
    let va = vmm::phys_win_high(p) as *mut u32;
    Some((p, false, 0usize, va, bytes))
}

/// Set up an independent 2D resource + framebuffer DMA for scanout `sid`.
/// Called from init() for each enabled scanout.  Scanout 0's resource
/// becomes the console framebuffer; others are available for future use.
fn setup_scanout_resource(ctrl: &mut Controller, sid: u32, w: u32, h: u32) -> bool {
    let rid = match ctrl.resource_alloc.alloc() {
        Some(id) => id,
        None => return false,
    };
    let (phys, scatter, aperture, va, bytes) = match alloc_fb_dma(w, h) {
        Some(x) => x,
        None => {
            ctrl.resource_alloc.free(rid);
            return false;
        }
    };
    if !create_scanout_resource(ctrl, rid, w, h, phys, scatter, aperture, bytes) {
        let pages = (bytes + 4095) / 4096;
        pmm::free_frames(phys, pages);
        ctrl.resource_alloc.free(rid);
        return false;
    }
    let idx = sid as usize;
    if idx < MAX_SCANOUTS {
        ctrl.scanout_res[idx] = ScanoutResource {
            resource_id: rid,
            fb_phys: phys,
            fb_scatter: scatter,
            fb_aperture: aperture,
            fb_bytes: bytes,
            fb_va: va,
            w,
            h,
        };
    }
    if !scanout_rect(ctrl, sid, rid, Rect { x: 0, y: 0, width: w, height: h }) {
        // Cleanup: detach, unref, free backing, release the resource ID and
        // clear the (now-dangling) scanout entry so a retry can't double-free.
        let _ = resource_detach_backing(ctrl, rid);
        let _ = resource_unref(ctrl, rid);
        let pages = (bytes + 4095) / 4096;
        pmm::free_frames(phys, pages);
        ctrl.resource_alloc.free(rid);
        if idx < MAX_SCANOUTS {
            ctrl.scanout_res[idx] = ScanoutResource::zero();
        }
        return false;
    }
    // Zero the framebuffer.
    unsafe {
        core::ptr::write_bytes(va as *mut u8, 0, bytes);
    }
    ksupport::idt::serial_hex_line("[virtio-gpu] fb_phys=", phys);
    true
}

/// Detach, unref and free the backing memory of a single scanout resource.
/// Does not touch `scanout_res` 鈥?the caller owns the slot update.
fn teardown_scanout_resource_entry(ctrl: &mut Controller, res: ScanoutResource) {
    if res.resource_id == RESOURCE_INVALID {
        return;
    }
    let _ = resource_detach_backing(ctrl, res.resource_id);
    let _ = resource_unref(ctrl, res.resource_id);
    ctrl.resource_alloc.free(res.resource_id);
    // Free physical memory if contiguous.
    if !res.fb_scatter && res.fb_phys != 0 {
        let pages = (res.fb_bytes + 4095) / 4096;
        pmm::free_frames(res.fb_phys, pages);
    }
}

/// Tear down a per-scanout resource.  Detaches backing, unrefs the
/// resource, frees the DMA memory (contiguous only).
fn teardown_scanout_resource(ctrl: &mut Controller, sid: u32) {
    let idx = sid as usize;
    if idx >= MAX_SCANOUTS {
        return;
    }
    let res = ctrl.scanout_res[idx];
    teardown_scanout_resource_entry(ctrl, res);
    ctrl.scanout_res[idx] = ScanoutResource::zero();
}

/// Dynamic resolution switching.  Tears down the scanout 0 resource and
/// rebuilds it at the new dimensions, then retargets the console.  The
/// old framebuffer contents are lost (caller should redraw).
// Dynamic resolution switching is intentionally not exposed: rebuilding the
// double-buffer pair and retargeting the console has no caller yet. Add it
// back together with its tests when the display API needs it.

// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?
// Present callback + mouse cursor plane request.
pub unsafe extern "sysv64" fn cursor_move_cb(x: u32, y: u32, visible: u8) {
    let req = (x as u64 & 0xFFFF_FFFF)
        | (((y as u64) & 0xFFFF) << 32)
        | if visible != 0 { CURSOR_REQ_VISIBLE } else { 0 }
        | CURSOR_REQ_VALID;
    CURSOR_REQ.store(req, core::sync::atomic::Ordering::Release);
    apply_pending_cursor();
}

/// Present one rectangle. The kernel calls this once per batched write and
/// swaps `pixels`/`pixels2` when we return 1 (page flip happened).
/// 分相计时（`docs/design-proposals/0011` §11.7 的数据就是它打出来的）：
/// `PD_DIAG=false` 时只累计不打印，开销是每帧 3 条 rdtsc + 3 条原子加；
/// 要复测就置 true，串口每 32 次 present 打一行（32 次累计，µs / Kpx）。
/// 分相含义：`cf` = clflush（默认关）、`tr` = TRANSFER 的**提交**成本（异步后
/// 不再含等待）、`fl` = FLUSH 提交、`xw` = 写前确认真正等掉的时间（应接近 0）。
const PD_DIAG: bool = false;
static PD_N: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static PD_PX: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static PD_TOT_NS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static PD_CF_NS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static PD_TR_NS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static PD_FL_NS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
/// 异步 TRANSFER 之后，"写前确认"真实等了多少（累计 ns）。理论上接近 0；
/// 明显不为 0 说明提交频率已经超过宿主的拷贝吞吐（背靠背连续帧）。
static XFER_WAIT_NS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

pub unsafe extern "sysv64" fn flush_rect(x: u32, y: u32, w: u32, h: u32) -> u8 {
    let t0 = ksupport::time::now_ns();
    let flipped = {
        let mut g = VIRTIO_GPU.lock();
        match g.as_mut() {
            Some(ctrl) => present_rect(ctrl, Rect { x, y, width: w, height: h }, true),
            None => 0,
        }
    };
    use core::sync::atomic::Ordering::Relaxed;
    let dt = ksupport::time::now_ns().saturating_sub(t0);
    PD_TOT_NS.fetch_add(dt, Relaxed);
    PD_PX.fetch_add((w as u64) * (h as u64), Relaxed);
    let n = PD_N.fetch_add(1, Relaxed) + 1;
    if PD_DIAG && n % 32 == 0 {
        let tot = PD_TOT_NS.load(Relaxed) / 1000;
        let cf = PD_CF_NS.load(Relaxed) / 1000;
        let tr = PD_TR_NS.load(Relaxed) / 1000;
        let fl = PD_FL_NS.load(Relaxed) / 1000;
        let xw = XFER_WAIT_NS.load(Relaxed) / 1000;
        let px = PD_PX.load(Relaxed) / 1024;
        ksupport::idt::serial_line("[vgpu] pd n=32 (per-32 aggregate, us / Kpx)");
        let _ = (tot, cf, tr, fl, px);
        let _ = ksupport::idt::serial_hex_line("[vgpu] pd tot_us=", tot);
        let _ = ksupport::idt::serial_hex_line("[vgpu] pd cf_us=", cf);
        let _ = ksupport::idt::serial_hex_line("[vgpu] pd tr_us=", tr);
        let _ = ksupport::idt::serial_hex_line("[vgpu] pd fl_us=", fl);
        let _ = ksupport::idt::serial_hex_line("[vgpu] pd xw_us=", xw);
        let _ = ksupport::idt::serial_hex_line("[vgpu] pd pxk=", px);
    }
    // The cursor is a separate plane; the 10ms pointer poll applies pending
    // moves. Do not couple present latency to cursor submission.
    flipped
}

// ── §6.23 外部扫描源（客户端 shm 直挂 scanout 0）────────────────────────────
//
// 之前的上屏链是"客户端缓冲 →(合成器 memcpy)→ framebuffer →(TRANSFER)
// → 宿主纹理"。这里把**中间那块 framebuffer 整个去掉**：把客户端 shm 的
// 客机物理页直接 `RESOURCE_ATTACH_BACKING` 到一张 2D 资源上，`SET_SCANOUT`
// 指着它，之后每帧只发 `TRANSFER_TO_HOST_2D(damage)` + `RESOURCE_FLUSH`。
//
// 限制（写清楚免得当成 bug）：shm 必须是**一段连续物理帧**（`SYS_SHM_CREATE`
// 默认如此），散页区域直接返回 -95 让调用方退回 memcpy 路径——散页要
// `nr_entries = 页数` 的 MemEntry 数组（8MB 屏 ≈ 2048 条 × 16B = 32KB），
// 命令缓冲不够放，需要另开一条 DMA 页装它，眼下不值得。

/// 绑定外部扫描源：`phys` 是连续客机物理基址，`bytes` 区域大小，`stride` 行像素。
pub fn ext_bind(phys: u64, bytes: usize, stride: u32) -> i32 {
    if phys == 0 || bytes == 0 || stride == 0 || stride % 4 != 0 {
        return -22;
    }
    let mut g = VIRTIO_GPU.lock();
    let Some(ctrl) = g.as_mut() else { return -19 };
    if ctrl.ext_rid != RESOURCE_INVALID {
        return -16;
    }
    // `stride` 与 `ctrl.fb_stride` 同一单位：**像素**（TRANSFER 的 offset 是
    // `y*stride*4 + x*4`）。先前按字节理解 → 资源被建成 480×1088，屏幕上
    // 只剩左侧一条（QEMU dump 直接变成 480 宽）。
    let w = stride;
    let h = (bytes / (stride as usize * 4)) as u32;
    if w == 0 || h == 0 {
        return -22;
    }
    let Some(rid) = ctrl.resource_alloc.alloc() else { return -12 };
    if !create_scanout_resource(ctrl, rid, w, h, phys, false, 0, bytes) {
        ctrl.resource_alloc.free(rid);
        ksupport::idt::serial_line("[virtio-gpu] ext scanout: RESOURCE_CREATE/ATTACH failed");
        return -5;
    }
    // scanout 只取资源左上那块"屏幕大小"的区域（客户端缓冲按 64 对齐，
    // 往往比屏幕高一条）。
    let r = Rect { x: 0, y: 0, width: w.min(ctrl.fb_width), height: h.min(ctrl.fb_height) };
    if !scanout_rect(ctrl, 0, rid, r) {
        let _ = resource_detach_backing(ctrl, rid);
        let _ = resource_unref(ctrl, rid);
        ctrl.resource_alloc.free(rid);
        return -5;
    }
    ctrl.ext_rid = rid;
    ctrl.ext_stride = stride;
    ctrl.ext_w = w;
    ctrl.ext_h = h;
    ksupport::idt::serial_hex_line("[virtio-gpu] scanout src=client rid=", rid as u64);
    ksupport::idt::serial_hex_line("[virtio-gpu] scanout src=client phys=", phys);
    0
}

/// 把一块矩形从外部缓冲推到宿主纹理（不读 framebuffer）。
pub fn ext_flush(x: u32, y: u32, w: u32, h: u32) -> i32 {
    let mut g = VIRTIO_GPU.lock();
    let Some(ctrl) = g.as_mut() else { return -19 };
    if ctrl.ext_rid == RESOURCE_INVALID {
        return -19;
    }
    if w == 0 || h == 0 {
        return -22;
    }
    let x = x.min(ctrl.ext_w);
    let y = y.min(ctrl.ext_h);
    let w = w.min(ctrl.ext_w - x);
    let h = h.min(ctrl.ext_h - y);
    if w == 0 || h == 0 {
        return 0;
    }
    let rid = ctrl.ext_rid;
    let stride = ctrl.ext_stride;
    let ok = transfer_and_flush_rect_rid_st(ctrl, Rect { x, y, width: w, height: h }, rid, stride);
    if ok { 0 } else { -5 }
}

/// 解绑：scanout 0 还给 framebuffer 资源，销毁临时资源。framebuffer 里是
/// 直扫之前的旧像素，调用方解绑后必须整屏重画。
pub fn ext_unbind() -> i32 {
    let mut g = VIRTIO_GPU.lock();
    let Some(ctrl) = g.as_mut() else { return -19 };
    if ctrl.ext_rid == RESOURCE_INVALID {
        return 0;
    }
    let rid = ctrl.ext_rid;
    let (fw, fh) = (ctrl.fb_width, ctrl.fb_height);
    let fb_rid = ctrl.resource_id;
    let _ = scanout_rect(ctrl, 0, fb_rid, Rect { x: 0, y: 0, width: fw, height: fh });
    let _ = resource_detach_backing(ctrl, rid);
    let _ = resource_unref(ctrl, rid);
    ctrl.resource_alloc.free(rid);
    ctrl.ext_rid = RESOURCE_INVALID;
    ctrl.ext_stride = 0;
    ctrl.ext_w = 0;
    ctrl.ext_h = 0;
    ksupport::idt::serial_line("[virtio-gpu] scanout src=fb (unbound)");
    0
}

/// kmod 回调：绑定（见 `ext_bind`）。
pub unsafe extern "sysv64" fn scanout_bind_cb(phys: u64, bytes: usize, stride: u32) -> i32 {
    ext_bind(phys, bytes, stride)
}

/// kmod 回调：刷一块（见 `ext_flush`）。
pub unsafe extern "sysv64" fn scanout_flush_cb(x: u32, y: u32, w: u32, h: u32) -> i32 {
    ext_flush(x, y, w, h)
}

/// kmod 回调：解绑（见 `ext_unbind`）。
pub unsafe extern "sysv64" fn scanout_unbind_cb() -> i32 {
    ext_unbind()
}

// ── §6.28 独立 GPU 可见缓冲（gbuf）────────────────────────────────────────
//
// 与 §6.23 的 scanout 直挂的区别：那条是"整块屏幕的源，全局唯一"；这里是
// "某个窗口的一块 surface，可以有很多块并存"。做法是同一套机制——把客户端
// shm 的连续物理页 `RESOURCE_ATTACH_BACKING` 到一张**独立** 2D 资源上，
// 之后只对这个资源发 `TRANSFER_TO_HOST_2D(rect)` + `RESOURCE_FLUSH`。
//
// 为什么不是 blob(HOST3D_GUEST)：当前宿主（Windows QEMU 的 virgl DLL、以及
// 没装 venus 的 Linux 宿主）都建不出 host 侧 GL 纹理（§4.4 已实测），
// blob 只会返回 `ERR_INVALID_RESOURCE_ID`。2D + guest backing 在 **任何**
// 宿主上都成立，是唯一能真机跑通的路径；等宿主有 venus 再给这张纹理加
// `CTX_ATTACH_RESOURCE` 让它同时能被 GPU 采样，接口不用改。

/// gbuf 三合一入口（`SYS_GBUF` 的驱动侧实现）。
///
/// `op=0 ATTACH`：`a` = 客机物理基址、`b` = 区域字节数、
/// `c` = `w | h<<32`、`d` = `stride | format<<32`（1=XRGB8888，2=ARGB8888）。
/// 返回资源 id（>0）或负 errno。
pub fn ext_gbuf(op: u32, a: u64, b: u64, c: u64, d: u64) -> i32 {
    match op {
        0 => gbuf_attach(a, b, c, d),
        1 => gbuf_flush(a, b, c),
        2 => gbuf_detach(a),
        _ => -22,
    }
}

fn gbuf_attach(phys: u64, bytes: u64, wh: u64, desc: u64) -> i32 {
    let w = (wh & 0xFFFF_FFFF) as u32;
    let h = (wh >> 32) as u32;
    let stride = (desc & 0xFFFF_FFFF) as u32;
    let format = ((desc >> 32) & 0xFF) as u32;
    if phys == 0 || bytes == 0 || w == 0 || h == 0 || stride < w {
        return -22;
    }
    // 区域必须装得下整张 surface（客户端按 64 对齐分配，通常略大）。
    if bytes < (stride as u64) * (h as u64) * 4 {
        return -22;
    }
    let mut g = VIRTIO_GPU.lock();
    let Some(ctrl) = g.as_mut() else { return -19 };
    let Some(slot) = ctrl.gbufs.iter().position(|e| e.rid == RESOURCE_INVALID) else {
        ksupport::idt::serial_line("[virtio-gpu] gbuf: table full");
        return -12;
    };
    let Some(rid) = ctrl.resource_alloc.alloc() else { return -12 };
    let fmt = if format == 2 {
        VIRTIO_GPU_FORMAT_B8G8R8A8_UNORM
    } else {
        VIRTIO_GPU_FORMAT_B8G8R8X8_UNORM
    };
    if !resource_create_2d(ctrl, rid, fmt, w, h) {
        ctrl.resource_alloc.free(rid);
        return -95;
    }
    if !resource_attach_backing_explicit(ctrl, rid, phys, false, 0, bytes as usize) {
        let _ = resource_unref(ctrl, rid);
        ctrl.resource_alloc.free(rid);
        return -95;
    }
    ctrl.gbufs[slot] =
        Gbuf { rid, w, h, stride, phys, bytes: bytes as usize };
    ksupport::idt::serial_hex_line("[virtio-gpu] gbuf attach rid=", rid as u64);
    ksupport::idt::serial_hex_line("[virtio-gpu] gbuf attach w=", w as u64);
    ksupport::idt::serial_hex_line("[virtio-gpu] gbuf attach h=", h as u64);
    ksupport::idt::serial_hex_line("[virtio-gpu] gbuf attach stride=", stride as u64);
    rid as i32
}

fn gbuf_flush(rid: u64, xy: u64, wh: u64) -> i32 {
    let rid = rid as u32;
    let x = (xy & 0xFFFF_FFFF) as u32;
    let y = (xy >> 32) as u32;
    let w = (wh & 0xFFFF_FFFF) as u32;
    let h = (wh >> 32) as u32;
    if w == 0 || h == 0 {
        return -22;
    }
    let mut g = VIRTIO_GPU.lock();
    let Some(ctrl) = g.as_mut() else { return -19 };
    let Some(e) = ctrl.gbufs.iter().find(|e| e.rid == rid).copied() else {
        return -9;
    };
    let x = x.min(e.w);
    let y = y.min(e.h);
    let w = w.min(e.w - x);
    let h = h.min(e.h - y);
    if w == 0 || h == 0 {
        return 0;
    }
    if transfer_and_flush_rect_rid_st(ctrl, Rect { x, y, width: w, height: h }, rid, e.stride) {
        0
    } else {
        -5
    }
}

fn gbuf_detach(rid: u64) -> i32 {
    let rid = rid as u32;
    let mut g = VIRTIO_GPU.lock();
    let Some(ctrl) = g.as_mut() else { return -19 };
    let Some(slot) = ctrl.gbufs.iter().position(|e| e.rid == rid) else {
        return 0;
    };
    let _ = resource_detach_backing(ctrl, rid);
    let _ = resource_unref(ctrl, rid);
    ctrl.resource_alloc.free(rid);
    ctrl.gbufs[slot] = Gbuf::EMPTY;
    ksupport::idt::serial_hex_line("[virtio-gpu] gbuf detach rid=", rid as u64);
    0
}

/// kmod 回调：gbuf 三合一（见 `ext_gbuf`）。
pub unsafe extern "sysv64" fn gbuf_cb(op: u32, a: u64, b: u64, c: u64, d: u64) -> i32 {
    ext_gbuf(op, a, b, c, d)
}

/// Push the dirty rectangle out of the CPU cache before the device DMA reads
/// the backing memory.  Flushing the whole framebuffer per keystroke is far
/// too expensive under TCG, so only touch the rows/bytes being presented.
unsafe fn flush_fb_cache_rect(ctrl: &Controller, r: Rect) {
    let stride = ctrl.fb_stride as usize;
    let base = ctrl.fb_va as usize;
    let end_row = (r.y + r.height).min(ctrl.fb_height);
    let end_col = (r.x + r.width).min(ctrl.fb_width);
    for y in r.y..end_row {
        let row = base + (y as usize) * stride * 4;
        let mut a = row + (r.x as usize) * 4;
        let end = row + (end_col as usize) * 4;
        while a < end {
            core::arch::asm!("clflush [{}]", in(reg) a, options(nostack, preserves_flags));
            a += 64;
        }
    }
}

/// Mirror one rectangle between the two DMA buffers (same stride).
unsafe fn copy_rect(src: *mut u32, dst: *mut u32, stride: u32, r: Rect) {
    let stride = stride as usize;
    let x = r.x as usize;
    let w = r.width as usize;
    for y in r.y as usize..(r.y + r.height) as usize {
        core::ptr::copy_nonoverlapping(src.add(y * stride + x), dst.add(y * stride + x), w);
    }
}

/// 上屏模式：单扫描资源（默认开）。
///
/// `true`：一张常驻的 2D 扫描资源，present 只做 `TRANSFER_TO_HOST_2D`
/// + `RESOURCE_FLUSH` 两条命令，矩形外的像素由宿主保留。
///
/// `false`：旧的双缓冲翻页路径 —— 每刷一个矩形都要额外付一次**全屏**
/// `SET_SCANOUT`、一次 4MB 级镜像拷贝和第二次 TRANSFER+FLUSH，
/// 一个 26×26 的指针矩形也是 5 个同步 virtio 命令 + 宿主整屏重绘。
/// 在 QEMU（尤其 TCG）下这是 GUI 通道最大的单项开销。
///
/// 注：**异步 TRANSFER 与"双缓冲翻页"是两回事**，前者已经落地（见文件头
/// `异步 TRANSFER 槽`）——单扫描资源下 present 只 build+kick，真正等待发生
/// 在下一帧写像素之前（`fb_prewrite`）。双缓冲翻页这条旧路径仍是关闭的，
/// 因为矩形增量上屏下它必须"镜像 + 两份 TRANSFER"才能保证两张 resource 的
/// 宿主纹理都完整，代价（+8.29MB 连续内存 + 每帧两次宿主拷贝）不划算。
const SINGLE_SCANOUT: bool = true;

/// Present a rectangle.
///
/// 单扫描资源模式（`SINGLE_SCANOUT = true`，默认）：TRANSFER 这块 → FLUSH
/// 这块，两条命令结束。宿主保留矩形外的像素，一条矩形就是一次上屏，
/// 代价与屏幕尺寸无关。
///
/// 旧的双缓冲模式（`SINGLE_SCANOUT = false`）：
///   1. transfer the dirty rect from the back resource,
///   2. scan out the back resource (SET_SCANOUT = page flip),
///   3. mirror the rect into the old front buffer (next frame's back).
/// Returns 1 when the front/back pointers were swapped. `flip = false` is
/// used for the driver-initiated full redraw at init, where the console must
/// keep its current draw pointer.
unsafe fn present_rect(ctrl: &mut Controller, r: Rect, flip: bool) -> u8 {
    if ctrl.fb_va.is_null() || ctrl.fb_width == 0 || ctrl.fb_height == 0 {
        return 0;
    }
    if r.x >= ctrl.fb_width || r.y >= ctrl.fb_height || r.width == 0 || r.height == 0 {
        return 0;
    }
    let w = r.width.min(ctrl.fb_width - r.x);
    let h = r.height.min(ctrl.fb_height - r.y);
    if w == 0 || h == 0 {
        return 0;
    }
    let r = Rect { x: r.x, y: r.y, width: w, height: h };

    let t_cf0 = ksupport::time::now_ns();
    // clflush 只在"宿主读的是缓存里还没落地的行"时才有意义。x86 的 CPU cache
    // 对物理内存读取是有一致性的（WHPX 下 QEMU 读的就是同一块物理页），这条只是
    // 历史遗留的保险。实测整窗 2.9MB 要付 0.4ms/帧（docs 0011 §11.7），因此关掉；
    // 画面正确性由 `D:/P8.png`（启动）、打字后截图核对过。要开回来置 true 即可。
    const PRESENT_CLFLUSH: bool = false;
    if PRESENT_CLFLUSH {
        flush_fb_cache_rect(ctrl, r);
    }
    PD_CF_NS.fetch_add(
        ksupport::time::now_ns().saturating_sub(t_cf0),
        core::sync::atomic::Ordering::Relaxed,
    );

    // 单扫描资源：刷完这块就结束。宿主按矩形更新自己的纹理，
    // 矩形外的内容一直在，翻页与镜像都是白付。
    if SINGLE_SCANOUT || ctrl.fb_va2.is_null() {
        let _ = transfer_and_flush_rect_rid(ctrl, r, ctrl.resource_id);
        return 0;
    }

    if !transfer_and_flush_rect_rid(ctrl, r, ctrl.resource_id) {
        return 0;
    }
    // Page flip: scan out the freshly transferred back resource.
    if !scanout_rect(
        ctrl,
        0,
        ctrl.resource_id,
        Rect { x: 0, y: 0, width: ctrl.fb_width, height: ctrl.fb_height },
    ) {
        return 0;
    }
    // The old front is now the next back buffer. Mirror the changed rect so
    // it remains a complete frame for the next partial update.
    copy_rect(ctrl.fb_va, ctrl.fb_va2, ctrl.fb_stride, r);
    // 镜像写的是**客户机内存**：virtio-gpu 每个 resource 在宿主侧还有一份
    // pixmap 缓存（TRANSFER_TO_HOST_2D 才会更新）。只写内存不 transfer，
    // 下次翻到该 resource 时会显示它上一帧的旧像素——典型现象是"指针幽灵"：
    // 旧位置的箭头在换回该缓冲时又出现。
    flush_fb_cache_rect(ctrl, r);
    let mirrored_rid = ctrl.back_rid;
    if mirrored_rid != RESOURCE_INVALID {
        let _ = transfer_and_flush_rect_rid(ctrl, r, mirrored_rid);
    }
    if !flip {
        return 0;
    }
    core::mem::swap(&mut ctrl.fb_va, &mut ctrl.fb_va2);
    core::mem::swap(&mut ctrl.fb_phys, &mut ctrl.fb_phys2);
    core::mem::swap(&mut ctrl.fb_bytes, &mut ctrl.fb2_bytes);
    core::mem::swap(&mut ctrl.resource_id, &mut ctrl.back_rid);
    ctrl.flip_idx ^= 1;
    1
}

/// Full-screen present (init / mode switch / error recovery).
unsafe fn flush_locked(ctrl: &mut Controller) {
    if ctrl.fb_va.is_null() || ctrl.fb_width == 0 || ctrl.fb_height == 0 {
        return;
    }
    let full = Rect {
        x: 0,
        y: 0,
        width: ctrl.fb_width,
        height: ctrl.fb_height,
    };
    let _ = present_rect(ctrl, full, false);
}

/// Called by vga.rs after a write batch (write_str_raw / redraw / scroll).
/// Issues TRANSFER + FLUSH for the accumulated dirty rect, or the full
/// framebuffer if no dirty region was recorded.
unsafe extern "sysv64" fn flush_framebuffer() {
    let flags: u64;
    core::arch::asm!("pushfq", "pop {0}", "cli", out(reg) flags);
    {
        let mut g = VIRTIO_GPU.lock();
        if let Some(ctrl) = g.as_mut() {
            flush_locked(ctrl);
        }
    }
    apply_pending_cursor();

    core::arch::asm!("push {0}", "popfq", in(reg) flags);
}

// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?
// Hardware cursor
// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?

/// Build a 64x64 arrow cursor in the cursor DMA buffer (B8G8R8X8A8).
fn fill_arrow_cursor(buf: *mut u32) {
    unsafe {
        for i in 0..(CURSOR_MAX * CURSOR_MAX) {
            *buf.add(i) = 0;
        }
        for y in 0..CURSOR_GLYPH {
            for x in 0..CURSOR_GLYPH {
                if ARROW_GLYPH[y][x] != 0 {
                    *buf.add(y * CURSOR_MAX + x) = 0xFFFF_FFFF;
                }
            }
        }
    }
}

/// 换硬件光标位图（`SYS_FB_CURSOR` → 内核 → 这里）。`ptr` 是内核 VA，
/// 位图 64×64、`0xAARRGGBB`。返回 1 = 已换到平面（顺带按当前位置重发一次
/// `UPDATE_CURSOR`，形态切换立刻可见）；0 = 没有平面（内核回 -1，合成器
/// 退回软件 sprite）。
pub unsafe extern "sysv64" fn cursor_image_cb(
    ptr: *const u8,
    len: usize,
    hot_x: u32,
    hot_y: u32,
) -> u8 {
    if ptr.is_null() || len != CURSOR_MAX * CURSOR_MAX * 4 {
        return 0;
    }
    let Some(mut g) = VIRTIO_GPU.try_lock() else { return 0 };
    let Some(ctrl) = g.as_mut() else { return 0 };
    if !ctrl.cursor_hw_ok {
        return 0;
    }
    // 1) 位图拷进光标 DMA 页（宿主是按这块物理页建 pixman 图像的）。
    core::ptr::copy_nonoverlapping(
        ptr,
        ctrl.cursor_dma_va as *mut u8,
        CURSOR_MAX * CURSOR_MAX * 4,
    );
    ctrl.cursor_hot_x = hot_x.min(CURSOR_MAX as u32 - 1);
    ctrl.cursor_hot_y = hot_y.min(CURSOR_MAX as u32 - 1);
    // 2) TRANSFER_TO_HOST_2D 把像素推进宿主侧资源。
    clear_cmd_resp(ctrl);
    let cmd = &mut *(ctrl.cmd_va as *mut TransferToHost2D);
    cmd.hdr = hdr(CMD_TRANSFER_TO_HOST_2D, 0);
    cmd.r = Rect { x: 0, y: 0, width: CURSOR_MAX as u32, height: CURSOR_MAX as u32 };
    cmd.offset = 0;
    cmd.resource_id = ctrl.cursor_rid;
    cmd.padding = 0;
    let _ = submit_and_wait(
        ctrl,
        core::mem::size_of::<TransferToHost2D>(),
        core::mem::size_of::<CtrlHdr>(),
    );
    // 3) 已在屏上的位置立刻换成新形态：把位置缓存打成无效值，
    //    `update_cursor` 的"位置没变就不发"短路就不会挡这一次。
    let (px, py, vis) = (ctrl.cursor_pos_x, ctrl.cursor_pos_y, ctrl.cursor_visible);
    ctrl.cursor_pos_x = u32::MAX;
    update_cursor(ctrl, px, py, vis);
    ksupport::idt::serial_line("[virtio-gpu] cursor image set (hw plane)");
    1
}

fn init_cursor(ctrl: &mut Controller) -> bool {
    // Cursor image is CURSOR_MAX x CURSOR_MAX pixels of B8G8R8A8 (4 bytes
    // each) = 16 KiB = 4 pages.  The old code under-allocated a single page.
    let cursor_bytes = CURSOR_MAX * CURSOR_MAX * 4;
    let cursor_pages = (cursor_bytes + 4095) / 4096;

    let phys = match pmm::alloc_kind(pmm::FrameKindTag::ContigBelow, cursor_pages as u64, DMA_LIMIT) {
        Some(p) => p,
        None => {
            ctrl.cursor_hw_ok = false;
            return false;
        }
    };
    if !vmm::map_physical_range(phys, cursor_bytes) {
        pmm::free_frames(phys, cursor_pages);
        ctrl.cursor_hw_ok = false;
        return false;
    }
    let va = vmm::phys_win(phys) as *mut u32;
    unsafe {
        core::ptr::write_bytes(va as *mut u8, 0, cursor_bytes);
        fill_arrow_cursor(va);
    }
    ctrl.cursor_dma_phys = phys;
    ctrl.cursor_dma_pages = cursor_pages;
    ctrl.cursor_dma_va = va;

    // Allocate cursor resource ID dynamically.
    let rid = match ctrl.resource_alloc.alloc() {
        Some(id) => id,
        None => {
            pmm::free_frames(phys, cursor_pages);
            ctrl.cursor_dma_phys = 0;
            ctrl.cursor_dma_pages = 0;
            ctrl.cursor_dma_va = core::ptr::null_mut();
            ctrl.cursor_hw_ok = false;
            return false;
        }
    };
    ctrl.cursor_rid = rid;

    // Cursor resources are ordinary 2D resources in the B8G8R8A8_UNORM
    // format; there is no dedicated CREATE_CURSOR command.  Create the 2D
    // resource on the control queue, then attach the DMA backing.
    if !resource_create_2d(
        ctrl,
        rid,
        VIRTIO_GPU_FORMAT_B8G8R8A8_UNORM,
        CURSOR_MAX as u32,
        CURSOR_MAX as u32,
    ) {
        pmm::free_frames(phys, cursor_pages);
        ctrl.cursor_dma_phys = 0;
        ctrl.cursor_dma_pages = 0;
        ctrl.cursor_dma_va = core::ptr::null_mut();
        ctrl.resource_alloc.free(rid);
        ctrl.cursor_hw_ok = false;
        return false;
    }
    if !resource_attach_backing_explicit(ctrl, rid, phys, false, 0, cursor_bytes) {
        let _ = resource_unref(ctrl, rid);
        pmm::free_frames(phys, cursor_pages);
        ctrl.cursor_dma_phys = 0;
        ctrl.cursor_dma_pages = 0;
        ctrl.cursor_dma_va = core::ptr::null_mut();
        ctrl.resource_alloc.free(rid);
        ctrl.cursor_hw_ok = false;
        return false;
    }

    // Transfer cursor pixels from guest backing to host pixman image.
    clear_cmd_resp(ctrl);
    unsafe {
        let cmd = &mut *(ctrl.cmd_va as *mut TransferToHost2D);
        cmd.hdr = hdr(CMD_TRANSFER_TO_HOST_2D, 0);
        cmd.r = Rect { x: 0, y: 0, width: CURSOR_MAX as u32, height: CURSOR_MAX as u32 };
        cmd.offset = 0;
        cmd.resource_id = ctrl.cursor_rid;
        cmd.padding = 0;
    }
    let _ = submit_and_wait(ctrl, core::mem::size_of::<TransferToHost2D>(), core::mem::size_of::<CtrlHdr>());
    ctrl.cursor_hw_ok = true;
    // 指针统一由内核 console / 用户态渲染器的**软件 sprite**合成：本平面
    // 不做 UPDATE_CURSOR，避免同一位置出现两个指针。
    update_cursor(ctrl, 0, 0, false);
    true
}

fn update_cursor(ctrl: &mut Controller, x: u32, y: u32, visible: bool) {
    if ctrl.cursor_pos_x == x && ctrl.cursor_pos_y == y && ctrl.cursor_visible == visible {
        return;
    }
    ctrl.cursor_pos_x = x;
    ctrl.cursor_pos_y = y;
    ctrl.cursor_visible = visible;
    if !ctrl.cursor_hw_ok {
        return;
    }
    unsafe {
        let cmd = &mut *(ctrl.cmd_va as *mut UpdateCursor);
        cmd.hdr = hdr(CMD_UPDATE_CURSOR, 0);
        cmd.pos = CursorPos { scanout_id: 0, x, y, padding: 0 };
        cmd.resource_id = if visible { ctrl.cursor_rid } else { 0 };
        cmd.hot_x = ctrl.cursor_hot_x;
        cmd.hot_y = ctrl.cursor_hot_y;
        cmd.padding = 0;
    }
    if !submit_cursor(
        ctrl,
        core::mem::size_of::<UpdateCursor>(),
        core::mem::size_of::<CtrlHdr>(),
    ) {
        ksupport::idt::serial_line("[virtio-gpu] UPDATE_CURSOR submit failed");
    }
}

/// Apply the newest cursor request without blocking on the framebuffer lock.
/// If a console flush owns the controller, the request stays in CURSOR_REQ and
/// the next pointer poll (or the end of that flush) applies it.
pub fn apply_pending_cursor() {
    loop {
        let req = CURSOR_REQ.swap(0, core::sync::atomic::Ordering::AcqRel);
        if req & CURSOR_REQ_VALID == 0 {
            return;
        }
        let Some(mut g) = VIRTIO_GPU.try_lock() else {
            // Preserve the request unless a newer one already replaced it.
            let _ = CURSOR_REQ.compare_exchange(
                0,
                req,
                core::sync::atomic::Ordering::AcqRel,
                core::sync::atomic::Ordering::Acquire,
            );
            return;
        };
        let Some(ctrl) = g.as_mut() else {
            return;
        };
        let x = (req & 0xFFFF_FFFF) as u32;
        let y = ((req >> 32) & 0xFFFF) as u32;
        let visible = req & CURSOR_REQ_VISIBLE != 0;
        update_cursor(ctrl, x, y, visible);
        // Loop so a position that arrived during UPDATE_CURSOR is not lost.
    }
}

// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?
// Interrupt handling
// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?

pub fn handle_interrupt() {
    // Never spin on the controller lock from IRQ context: the interrupted
    // context may be inside a synchronous flush that already holds it. The
    // submit paths poll the used ring, so skipping the drain is safe.
    let Some(mut g) = VIRTIO_GPU.try_lock() else { return };
    let Some(ctrl) = g.as_mut() else { return };
    unsafe {
        // Read ISR to acknowledge the device-level interrupt.
        let _isr = ctrl.transport.read_isr();
        // Drain completed descriptors back to the free-list.
        drain_used(ctrl);
    }
    // The IDT dispatcher owns PIC/LAPIC EOI. Keeping it in one layer avoids
    // acknowledging the same interrupt twice.
}

// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?
// MSI-X setup
// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?

/// Attempt to enable MSI-X for the device with multi-vector support.
/// Configures up to 3 vectors:
///   entry 0 鈫?vector 64 (control queue, queue 0)
///   entry 1 鈫?vector 65 (cursor queue, queue 1)
///   entry 2 鈫?vector 66 (config-change)
/// Each vector targets LAPIC physical destination 0, fixed delivery.
/// Associates queue vectors via MOD_QUEUE_MSIX_VECTOR on modern transport.
/// Returns false (鈫?PIC fallback) if anything is missing.
fn try_enable_msix(ctrl: &mut Controller, bus: u8, dev: u8, fun: u8) -> bool {
    let cap = match find_msix(bus, dev, fun) {
        Some(c) => c,
        None => return false,
    };
    // Table Size is encoded as N-1 in bits 0..10. We need three entries for
    // control, cursor, and config vectors before enabling multi-vector mode.
    if (cap.control & 0x07ff) as usize + 1 < MSIX_NUM_VECTORS {
        return false;
    }
    let bar_reg = PCI_BAR0 + cap.table_bir * 4;
    let (bar_base, is_io) = read_bar(bus, dev, fun, bar_reg);
    if is_io || bar_base == 0 {
        return false;
    }
    // Map at least one page for the MSI-X table.
    let table_phys = bar_base as u64 + cap.table_offset as u64;
    let table_va = vmm::map_phys_pages(
        table_phys,
        4096, // map a whole page
        vmm::PTE_PCD | vmm::PTE_PWT | vmm::PTE_WRITABLE | vmm::PTE_PRESENT,
    );
    if table_va.is_null() {
        return false;
    }
    let vectors = [MSIX_VECTOR_CTRL, MSIX_VECTOR_CURSOR, MSIX_VECTOR_CONFIG];
    // Deliver to this CPU's LAPIC (physical destination mode) using its boot
    // APIC id, rather than a hardcoded destination 0.
    let apic_id = core::arch::x86_64::__cpuid(1).ebx >> 24;
    let msi_addr = 0xFEE0_0000u32 | (apic_id << 12);
    unsafe {
        let base = table_va as *mut u32;
        for (i, &vec) in vectors.iter().enumerate() {
            let entry = base.add(i * 4); // 16 bytes per entry
            entry.add(0).write_volatile(msi_addr);
            entry.add(1).write_volatile(0);
            entry.add(2).write_volatile(vec as u32);
            entry.add(3).write_volatile(0); // unmasked
        }
        core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
    }
    // Set MSI-X Enable bit (bit 15 of the capability control word at cap_off+2).
    let cur = pci_read(bus, dev, fun, cap.cap_off);
    let ctrl_word = (cur >> 16) as u16;
    let new_ctrl = ctrl_word | (1 << 15); // MSI-X Enable
    let mut val = pci_read(bus, dev, fun, cap.cap_off);
    val = (val & 0x0000_FFFF) | ((new_ctrl as u32) << 16);
    pci_write(bus, dev, fun, cap.cap_off, val);

    // Associate queue vectors on modern transport.
    // Legacy transport has no per-queue vector config; all queues share
    // the single ISR and the host delivers vector 0 for any queue event.
    if let Transport::Modern { .. } = ctrl.transport {
        unsafe {
            // Control queue (queue 0) 鈫?MSI-X entry 0 (vector 64).
            ctrl.transport.mod_w16(MOD_QUEUE_SELECT, 0);
            ctrl.transport.mod_w16(MOD_QUEUE_MSIX_VECTOR, 0);
            // Cursor queue (queue 1) 鈫?MSI-X entry 1 (vector 65).
            ctrl.transport.mod_w16(MOD_QUEUE_SELECT, 1);
            ctrl.transport.mod_w16(MOD_QUEUE_MSIX_VECTOR, 1);
            // Config-change vector (entry 2, vector 66) via MSIX_CONFIG.
            ctrl.transport.mod_w16(MOD_MSIX_CONFIG, 2);
        }
    }
    ctrl.msix_vectors[0] = MSIX_VECTOR_CTRL;
    ctrl.msix_vectors[1] = MSIX_VECTOR_CURSOR;
    ctrl.msix_vectors[2] = MSIX_VECTOR_CONFIG;
    ksupport::idt::serial_line("[virtio-gpu] MSI-X multi-vector enabled");
    true
}

/// Mask the device's legacy INTx line at the PIC (IRQ 9-11 are on PIC2).
unsafe fn unmask_pic_irq(irq: u8) {
    if irq >= 16 {
        return; // not a legacy 8259 IRQ (or IRQ not routed)
    }
    let port = if irq < 8 { PIC1_DATA } else { PIC2_DATA };
    let bit = if irq < 8 { 1u8 << irq } else { 1u8 << (irq - 8) };
    let mask = inb(port);
    outb(port, mask & !bit);
}

// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?
// Resource cleanup / detach
// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?

/// Tear down the device: detach backing, unref resources, reset DRIVER_OK.
/// Called on panic / shutdown so the host compositor stops scanning out
/// the (now-stale) framebuffer.  Iterates all per-scanout resources and
/// the hardware cursor resource.
/// Free both halves of the primary double buffer. `resource_id` and
/// `back_rid` alternate on every flip, so `scanout_res[0]` is not a reliable
/// owner; clear it without freeing to avoid a double release.
fn teardown_primary(ctrl: &mut Controller) {
    let a = ctrl.resource_id;
    let b = ctrl.back_rid;
    if a != RESOURCE_INVALID {
        let _ = resource_detach_backing(ctrl, a);
        let _ = resource_unref(ctrl, a);
        ctrl.resource_alloc.free(a);
        if !ctrl.fb_scatter && ctrl.fb_phys != 0 {
            pmm::free_frames(ctrl.fb_phys, (ctrl.fb_bytes + 4095) / 4096);
        }
    }
    if b != RESOURCE_INVALID && b != a {
        let _ = resource_detach_backing(ctrl, b);
        let _ = resource_unref(ctrl, b);
        ctrl.resource_alloc.free(b);
        if ctrl.fb_phys2 != 0 {
            pmm::free_frames(ctrl.fb_phys2, (ctrl.fb2_bytes + 4095) / 4096);
        }
    }
    ctrl.resource_id = RESOURCE_INVALID;
    ctrl.back_rid = RESOURCE_INVALID;
    ctrl.fb_phys = 0;
    ctrl.fb_phys2 = 0;
    ctrl.fb_bytes = 0;
    ctrl.fb2_bytes = 0;
    ctrl.fb_va = core::ptr::null_mut();
    ctrl.fb_va2 = core::ptr::null_mut();
    ctrl.scanout_res[0] = ScanoutResource::zero();
}

pub fn detach() {
    let flags: u64;
    unsafe {
        core::arch::asm!("pushfq", "pop {0}", "cli", out(reg) flags);
    }
    let mut g = VIRTIO_GPU.lock();
    let Some(ctrl) = g.as_mut() else {
        unsafe { core::arch::asm!("push {0}", "popfq", in(reg) flags); }
        return;
    };
    unsafe {
        teardown_primary(ctrl);
        // Remaining scanout IDs are independent framebuffers.
        for sid in 1..MAX_SCANOUTS as u32 {
            teardown_scanout_resource(ctrl, sid);
        }
        // Unref hardware cursor resource if it was allocated.
        if ctrl.cursor_rid != RESOURCE_INVALID && ctrl.cursor_hw_ok {
            let _ = resource_unref(ctrl, ctrl.cursor_rid);
            ctrl.resource_alloc.free(ctrl.cursor_rid);
            // Free cursor DMA page.
            if ctrl.cursor_dma_phys != 0 {
                pmm::free_frames(ctrl.cursor_dma_phys, ctrl.cursor_dma_pages);
            }
            ctrl.cursor_dma_phys = 0;
            ctrl.cursor_dma_pages = 0;
        }
        // Reset device status.
        match ctrl.transport {
            Transport::Legacy { .. } => ctrl.transport.w8(LEG_STATUS, 0),
            Transport::Modern { .. } => ctrl.transport.mod_w8(MOD_DEVICE_STATUS, 0),
        }
        core::arch::asm!("push {0}", "popfq", in(reg) flags);
    }
    ksupport::idt::serial_line("[virtio-gpu] detached");
}

// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?
// Initialization
// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?

pub fn init() -> Result<(), ()> {
    let Some((bus, dev, fun)) = find_virtio_gpu() else {
        ksupport::idt::serial_line("[vgpu] pci scan: virtio-gpu device not found");
        return Err(());
    };
    ksupport::idt::serial_hex_line("[vgpu] pci found at bus=", bus as u64);
    ksupport::idt::serial_hex_line("[vgpu]   dev=", dev as u64);
    ksupport::idt::serial_hex_line("[vgpu]   fun=", fun as u64);

    let irq = (pci_read(bus, dev, fun, PCI_INTERRUPT_LINE) & 0xFF) as u8;

    // Enable I/O + memory + bus master.
    let cmd = pci_read(bus, dev, fun, PCI_COMMAND);
    pci_write(
        bus,
        dev,
        fun,
        PCI_COMMAND,
        cmd | PCI_COMMAND_IO | PCI_COMMAND_MEMORY | PCI_COMMAND_BUS_MASTER,
    );

    // Build the transport.  Modern virtio uses the BIR stored in each PCI
    // capability, not a fixed BAR0 MMIO layout.  BAR0 remains the fallback
    // for a pure legacy device with no modern capability list.
    let transport = if let Some(caps) = find_modern_caps(bus, dev, fun) {
        let common = map_modern_cap(bus, dev, fun, caps.common, 0);
        let isr = map_modern_cap(bus, dev, fun, caps.isr, 0);
        // This driver uses queues 0 and 1; include queue 1's notification.
        let notify_len = caps.notify_mul.saturating_add(2);
        let notify = map_modern_cap(bus, dev, fun, caps.notify, notify_len);
        match (common, isr, notify) {
            (Some(common), Some(isr), Some(notify)) => Transport::Modern {
                common,
                isr,
                notify,
                notify_mul: caps.notify_mul,
            },
            _ => {
                ksupport::idt::serial_line("[virtio-gpu] modern capability BAR map failed");
                return Err(());
            }
        }
    } else {
        let (bar0_base, is_io) = read_bar(bus, dev, fun, PCI_BAR0);
        if is_io && bar0_base != 0 {
            Transport::Legacy { io_base: (bar0_base & 0xFFFC) as u16 }
        } else {
            ksupport::idt::serial_line("[virtio-gpu] no usable legacy or modern transport");
            return Err(());
        }
    };

    ksupport::idt::serial_hex_line("[virtio-gpu] irq=", irq as u64);
    match transport {
        Transport::Legacy { io_base } => {
            ksupport::idt::serial_hex_line("[virtio-gpu] io_base=", io_base as u64);
        }
        Transport::Modern { common, .. } => {
            ksupport::idt::serial_hex_line("[virtio-gpu] common=", common as u64);
        }
    }

    // 鈹€鈹€ Device negotiation 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€
    // 先读 host feature（低字），再谈 VIRGL / BLOB / CTX_INIT。
    // 只读不写，保证 2D-only 设备（virtio-gpu-pci）行为完全不变。
    let dev_features: u64 = unsafe {
        match transport {
            Transport::Legacy { .. } => transport.r16(LEG_HOST_FEATURES) as u64,
            Transport::Modern { .. } => {
                transport.mod_w32(MOD_DEVICE_FEATURE_SEL, 0);
                let lo = transport.mod_r32(MOD_DEVICE_FEATURE) as u64;
                transport.mod_w32(MOD_DEVICE_FEATURE_SEL, 1);
                let hi = transport.mod_r32(MOD_DEVICE_FEATURE) as u64;
                lo | (hi << 32)
            }
        }
    };
    // 3D 能力的落点在 Vulkan：要么走 venus（virtio-gpu 的 Vulkan capset），
    // 要么由 guest 侧 Vulkan ICD 自己渲染。两条路都需要设备暴露 VIRGL 特性，
    // 因此这里仍然协商；是否真的用 venus 由 probe_capsets 判断（宿主没有
    // render server 时 venus ctx 建不起来，会退到 virgl ctx / 纯 2D）。
    let want_3d = VIRTIO_GPU_F_VIRGL
        | VIRTIO_GPU_F_RESOURCE_BLOB
        | VIRTIO_GPU_F_CONTEXT_INIT
        | VIRTIO_GPU_F_VENUS;
    let negotiated = dev_features & want_3d;
    ksupport::idt::serial_hex_line("[virtio-gpu] dev_features=", dev_features);
    ksupport::idt::serial_hex_line("[virtio-gpu] negotiated=", negotiated);
    let has_virgl = negotiated & VIRTIO_GPU_F_VIRGL != 0;

    unsafe {
        match transport {
            Transport::Legacy { .. } => {
                transport.w8(LEG_STATUS, 0); // reset
                transport.w8(LEG_STATUS, VIRTIO_STATUS_ACKNOWLEDGE);
                transport.w8(LEG_STATUS, VIRTIO_STATUS_ACKNOWLEDGE | VIRTIO_STATUS_DRIVER);
                if negotiated != 0 {
                    transport.w32(LEG_GUEST_FEATURES, negotiated as u16 as u32);
                }
                transport.w8(
                    LEG_STATUS,
                    VIRTIO_STATUS_ACKNOWLEDGE | VIRTIO_STATUS_DRIVER | VIRTIO_STATUS_FEATURES_OK,
                );
                // Legacy has no FEATURES_OK readback; DRIVER_OK finalises.
                transport.w8(
                    LEG_STATUS,
                    VIRTIO_STATUS_ACKNOWLEDGE
                        | VIRTIO_STATUS_DRIVER
                        | VIRTIO_STATUS_FEATURES_OK
                        | VIRTIO_STATUS_DRIVER_OK,
                );
            }
            Transport::Modern { .. } => {
                transport.mod_w8(MOD_DEVICE_STATUS, 0);
                transport.mod_w8(MOD_DEVICE_STATUS, VIRTIO_STATUS_ACKNOWLEDGE);
                transport.mod_w8(MOD_DEVICE_STATUS, VIRTIO_STATUS_ACKNOWLEDGE | VIRTIO_STATUS_DRIVER);
                // 低字：只写 host 真正提供的位（VIRGL/BLOB/CTX_INIT）。
                transport.mod_w32(MOD_DRIVER_FEATURE_SEL, 0);
                transport.mod_w32(MOD_DRIVER_FEATURE, negotiated as u32);
                transport.mod_w32(MOD_DRIVER_FEATURE_SEL, 1);
                transport.mod_w32(MOD_DRIVER_FEATURE, (VIRTIO_F_VERSION_1 >> 32) as u32);
                transport.mod_w8(
                    MOD_DEVICE_STATUS,
                    VIRTIO_STATUS_ACKNOWLEDGE | VIRTIO_STATUS_DRIVER | VIRTIO_STATUS_FEATURES_OK,
                );
                // Verify FEATURES_OK readback.
                let s = transport.mod_r8(MOD_DEVICE_STATUS);
                if s & VIRTIO_STATUS_FEATURES_OK == 0 {
                    ksupport::idt::serial_line("[virtio-gpu] FEATURES_OK not set");
                    transport.mod_w8(MOD_DEVICE_STATUS, VIRTIO_STATUS_FAILED);
                    return Err(());
                }
                transport.mod_w8(
                    MOD_DEVICE_STATUS,
                    VIRTIO_STATUS_ACKNOWLEDGE
                        | VIRTIO_STATUS_DRIVER
                        | VIRTIO_STATUS_FEATURES_OK
                        | VIRTIO_STATUS_DRIVER_OK,
                );
            }
        }
    }

    // 鈹€鈹€ Virtqueues 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€
    let mut vq = alloc_virtq().ok_or(())?;
    let mut cvq = alloc_virtq().ok_or(())?;

    // Command / response DMA buffers.
    let cmd_phys = pmm::alloc_kind(pmm::FrameKindTag::Below, DMA_LIMIT, 0).ok_or(())?;
    let resp_phys = pmm::alloc_kind(pmm::FrameKindTag::Below, DMA_LIMIT, 0).ok_or(())?;
    vmm::map_physical_range(cmd_phys, 4096);
    vmm::map_physical_range(resp_phys, 4096);
    let cmd_va = vmm::phys_win(cmd_phys) as *mut u8;
    let resp_va = vmm::phys_win(resp_phys) as *mut u8;
    unsafe {
        core::ptr::write_bytes(cmd_va, 0, 4096);
        core::ptr::write_bytes(resp_va, 0, 4096);
    }

    // 异步 FLUSH 槽的 DMA 页（4 槽 cmd/resp，一页足够）。
    let flush_dma_phys = pmm::alloc_kind(pmm::FrameKindTag::Below, DMA_LIMIT, 0).ok_or(())?;
    vmm::map_physical_range(flush_dma_phys, 4096);
    let flush_dma_va = vmm::phys_win(flush_dma_phys) as *mut u8;
    unsafe {
        core::ptr::write_bytes(flush_dma_va, 0, 4096);
    }

    // 异步 TRANSFER 槽的 DMA 页（3 槽 cmd/resp，同样一页）。
    let xfer_dma_phys = pmm::alloc_kind(pmm::FrameKindTag::Below, DMA_LIMIT, 0).ok_or(())?;
    vmm::map_physical_range(xfer_dma_phys, 4096);
    let xfer_dma_va = vmm::phys_win(xfer_dma_phys) as *mut u8;
    unsafe {
        core::ptr::write_bytes(xfer_dma_va, 0, 4096);
    }

    let mut ctrl = Controller {
        transport,
        irq,
        msix_active: false,
        vq,
        cvq,
        cmd_phys,
        cmd_va,
        resp_phys,
        resp_va,
        fb_phys: 0,
        fb_scatter: false,
        fb_aperture: 0,
        fb_bytes: 0,
        fb2_bytes: 0,
        fb_va: core::ptr::null_mut(),
        fb_va2: core::ptr::null_mut(),
        fb_phys2: 0,
        back_rid: 0,
        flip_idx: 0,
        fb_width: 0,
        fb_height: 0,
        fb_stride: 0,
        resource_id: RESOURCE_INVALID,
        scanout_res: [ScanoutResource::zero(); MAX_SCANOUTS],
        resource_alloc: ResourceAlloc::new(),
        scanouts: [ScanoutInfo { id: 0, w: 0, h: 0 }; MAX_SCANOUTS],
        num_scanouts: 0,
        cursor_rid: RESOURCE_INVALID,
        cursor_hot_x: 0,
        cursor_hot_y: 0,
        cursor_pos_x: 0,
        cursor_pos_y: 0,
        cursor_visible: false,
        cursor_hw_ok: false,
        cursor_dma_phys: 0,
        cursor_dma_pages: 0,
        cursor_dma_va: core::ptr::null_mut(),
        next_fence_id: 0,
        pending_fences: [PendingFence::zero(); MAX_PENDING_FENCES],
        fence_map: [0; QUEUE_SIZE],
        flush_dma_phys,
        flush_dma_va,
        flush_slot_busy: [false; FLUSH_ASYNC_SLOTS],
        flush_slot_of_head: [0xFF; QUEUE_SIZE],
        flush_slot_rr: 0,
        flush_async_count: 0,
        flush_async_fallback: 0,
        xfer_dma_phys,
        xfer_dma_va,
        xfer_slot_busy: [false; XFER_ASYNC_SLOTS],
        xfer_slot_of_head: [0xFF; QUEUE_SIZE],
        xfer_slot_rect: [Rect { x: 0, y: 0, width: 0, height: 0 }; XFER_ASYNC_SLOTS],
        xfer_slot_rr: 0,
        xfer_async_count: 0,
        xfer_async_fallback: 0,
        xfer_errors: 0,
        msix_vectors: [0; MSIX_NUM_VECTORS],
        virgl_ctx: 0,
        use_3d: false,
        use_blob: false,
        ext_rid: RESOURCE_INVALID,
        ext_stride: 0,
        ext_w: 0,
        ext_h: 0,
        gbufs: [Gbuf::EMPTY; GBUF_MAX],
    };

    // Actually set up the queues with the real controller.
    unsafe {
        let vq_phys = ctrl.vq.phys;
        let cvq_phys = ctrl.cvq.phys;
        if !setup_queue(&mut ctrl, 0, vq_phys) || !setup_queue(&mut ctrl, 1, cvq_phys) {
            return Err(());
        }
    }

    // 鈹€鈹€ GET_DISPLAY_INFO (multi-scanout) 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€
    // V1：host 给了 VIRGL 就先枚举 capset / 试建上下文，结果只进串口。
    if has_virgl {
        ctrl.virgl_ctx = probe_capsets(&mut ctrl, negotiated).unwrap_or(0);
        // 3D/blob 上下文保留给**离屏渲染**（V2 venus / V3 合成）。扫描输出恒为 2D
        // （见 `create_scanout_resource` 的设计约束），因此这里不再置 `use_blob`：
        // 置真会让 `transfer_and_flush_rect_rid` 误以为宿主直接读 guest 内存，
        // 跳过 TRANSFER，屏上会停在旧帧。
    }
    get_display_info(&mut ctrl);
    if ctrl.num_scanouts == 0 {
        ctrl.scanouts[0] = ScanoutInfo { id: 0, w: 640, h: 480 };
        ctrl.num_scanouts = 1;
    }
    ksupport::idt::serial_hex_line(
        "[virtio-gpu] scanouts=",
        ctrl.num_scanouts as u64,
    );

    // 鈹€鈹€ EDID: try to read preferred timing for scanout 0 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€
    // GET_DISPLAY_INFO gives the *current* host scanout size, but the EDID
    // carries the display's *preferred* native resolution which may differ.
    // If EDID reports a larger resolution we use it (the host will resize).
    let mut edid_w = 0u32;
    let mut edid_h = 0u32;
    if let Some((ew, eh)) = get_edid(&mut ctrl, 0) {
        edid_w = ew;
        edid_h = eh;
        ksupport::idt::serial_hex_line(
            "[virtio-gpu] edid preferred=",
            ((ew as u64) << 16) | eh as u64,
        );
    } else {
        ksupport::idt::serial_line("[virtio-gpu] edid not available");
    }

    // Pick the best resolution: EDID preferred if available, else display info.
    let s0 = ctrl.scanouts[0];
    let w0 = if edid_w != 0 { edid_w } else { s0.w };
    let h0 = if edid_h != 0 { edid_h } else { s0.h };
    // QEMU default is 640x480 which is too narrow for 80-col text.  Pick a
    // comfortable console resolution if the monitor advertises something smaller.
    let w = if w0 < 1024 { 1024 } else { w0 };
    let h = if h0 < 480 { 480 } else { h0 };
    ksupport::idt::serial_hex_line(
        "[virtio-gpu] display=",
        ((w as u64) << 16) | h as u64,
    );

    // 鈹€鈹€ Per-scanout resources (multi-scanout independent framebuffers) 鈹€
    // Each scanout gets its own 2D resource + DMA buffer.  Scanout 0 is
    // the console framebuffer; others are available for future use.
    for i in 0..ctrl.num_scanouts {
        let si = ctrl.scanouts[i];
        let (sw, sh) = if i == 0 { (w, h) } else { (si.w, si.h) };
        if !setup_scanout_resource(&mut ctrl, si.id, sw, sh) {
            ksupport::idt::serial_line("[virtio-gpu] scanout resource setup failed");
            return Err(());
        }
    }
    // Point fb_* at scanout 0's resource (the console framebuffer).
    ctrl.resource_id = ctrl.scanout_res[0].resource_id;
    ctrl.fb_phys = ctrl.scanout_res[0].fb_phys;
    ctrl.fb_scatter = ctrl.scanout_res[0].fb_scatter;
    ctrl.fb_aperture = ctrl.scanout_res[0].fb_aperture;
    ctrl.fb_bytes = ctrl.scanout_res[0].fb_bytes;
    ctrl.fb_va = ctrl.scanout_res[0].fb_va;
    ctrl.fb_width = w;
    ctrl.fb_height = h;
    ctrl.fb_stride = w;
    // True double buffer: two 2D resources backed by separate DMA buffers.
    // `resource_id`/`fb_va` is the back buffer; `back_rid`/`fb_va2` is the
    // front buffer currently scanned out. A failed second allocation falls
    // back to the single-buffer host-texture present.
    ctrl.fb_va2 = core::ptr::null_mut();
    ctrl.fb_phys2 = 0;
    ctrl.fb2_bytes = 0;
    ctrl.back_rid = RESOURCE_INVALID;
    ctrl.flip_idx = 0;
    // 单扫描资源模式下不再分配第二张 4MB 后备：`setup_scanout_resource`
    // 已经把 scanout 0 指向 `resource_id`，控制台/合成器写的也就是这张，
    // present 只做 TRANSFER + FLUSH。
    let second_rid = if SINGLE_SCANOUT { None } else { ctrl.resource_alloc.alloc() };
    if let Some(rid2) = second_rid {
        if let Some((phys2, scatter2, aperture2, va2, bytes2)) = alloc_fb_dma(w, h) {
            if create_scanout_resource(
                &mut ctrl,
                rid2,
                w,
                h,
                phys2,
                scatter2,
                aperture2,
                bytes2,
            ) {
                unsafe { core::ptr::write_bytes(va2 as *mut u8, 0, bytes2); }
                let full = Rect { x: 0, y: 0, width: w, height: h };
                if scanout_rect(&mut ctrl, 0, rid2, full) {
                    ctrl.fb_va2 = va2;
                    ctrl.fb_phys2 = phys2;
                    ctrl.fb2_bytes = bytes2;
                    ctrl.back_rid = rid2;
                } else {
                    let _ = resource_detach_backing(&mut ctrl, rid2);
                    let _ = resource_unref(&mut ctrl, rid2);
                    pmm::free_frames(phys2, (bytes2 + 4095) / 4096);
                    ctrl.resource_alloc.free(rid2);
                }
            } else {
                let _ = resource_unref(&mut ctrl, rid2);
                pmm::free_frames(phys2, (bytes2 + 4095) / 4096);
                ctrl.resource_alloc.free(rid2);
            }
        } else {
            ctrl.resource_alloc.free(rid2);
        }
    }
    ksupport::idt::serial_hex_line("[virtio-gpu] fb_phys=", ctrl.fb_phys);
    ksupport::idt::serial_hex_line("[virtio-gpu] back_phys=", ctrl.fb_phys2);
    ksupport::idt::serial_hex_line("[virtio-gpu] back_va=", ctrl.fb_va2 as u64);
    if ctrl.fb_va2.is_null() {
        ksupport::idt::serial_line("[virtio-gpu] single scanout resource; present = TRANSFER + FLUSH only");
    } else {
        ksupport::idt::serial_line("[virtio-gpu] double buffer ready (guest flip + SET_SCANOUT)");
    }
    ksupport::idt::serial_hex_line("[virtio-gpu] async transfer slots=", XFER_ASYNC_SLOTS as u64);

    // 鈹€鈹€ Interrupt delivery: MSI-X multi-vector, PIC INTx fallback 鈹€鈹€鈹€鈹€鈹€鈹€
    let msix = try_enable_msix(&mut ctrl, bus, dev, fun);
    ctrl.msix_active = msix;
    if !msix {
        // Fall back to legacy INTx via the 8259 PIC.
        INTX_LINE.store(irq, core::sync::atomic::Ordering::Relaxed);
        unsafe { unmask_pic_irq(irq) };
    }

    // 鈹€鈹€ Hardware cursor plane (mouse; never drawn into the framebuffer) 鈹€
    let cursor_ok = init_cursor(&mut ctrl);
    if !cursor_ok {
        ksupport::idt::serial_line("[virtio-gpu] hardware cursor unavailable");
    }

    let fb_pixels = ctrl.fb_va as usize;
    let fb_w = w as usize;
    let fb_h = h as usize;
    let fb_stride = w as usize;

    ksupport::idt::serial_hex_line("[virtio-gpu] fb_phys=", ctrl.fb_phys);
    ksupport::idt::serial_hex_line("[virtio-gpu] fb_w=", w as u64);
    ksupport::idt::serial_hex_line("[virtio-gpu] fb_h=", h as u64);
    let fb_pixels2 = ctrl.fb_va2 as usize;
    *VIRTIO_GPU.lock() = Some(ctrl);

    // Retarget the console at the virtio-gpu DMA buffer.
    // bgr=true: B8G8R8X8A8 memory layout is [B,G,R,X]; color() returns
    // 0x00RRGGBB when bgr=true, which little-endian writes as [BB,GG,RR,00].
    let fb_ok = ksupport::vga::enable_virtio_framebuffer(
        fb_pixels,
        fb_pixels2,
        fb_w,
        fb_h,
        fb_stride,
        true,
        flush_framebuffer,
        flush_rect,
        cursor_move_cb,
        fb_prewrite,
        cursor_image_cb,
        scanout_bind_cb,
        scanout_flush_cb,
        scanout_unbind_cb,
        gbuf_cb,
    );
    ksupport::idt::serial_line(
        if fb_ok { "[virtio-gpu] console retarget OK" } else { "[virtio-gpu] console retarget FAILED" },
    );
    if fb_ok {
        unsafe { flush_framebuffer() };
    }

    ksupport::idt::serial_line("[virtio-gpu] initialised");
    Ok(())
}

// -- kmod 附加段：中断注册探针（main.rs 消费）--

static INTX_LINE: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);

pub fn msix_active() -> bool {
    VIRTIO_GPU.lock().as_ref().map(|c| c.msix_active).unwrap_or(false)
}

pub fn intx_line() -> u8 {
    INTX_LINE.load(core::sync::atomic::Ordering::Relaxed)
}

/// 卸载前 quiesce：scanout 仍在用则返回 1（busy）；否则 detach 并释放句柄。
pub fn shutdown() -> u64 {
    if VIRTIO_GPU.lock().is_some() {
        return 1;
    }
    detach();
    *VIRTIO_GPU.lock() = None;
    0
}
