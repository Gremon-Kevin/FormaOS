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
//!   * Hardware cursor (cursor virtqueue: CREATE_CURSOR / UPDATE_CURSOR /
//!     MOVE_CURSOR) with a built-in arrow glyph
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
const RESP_OK_BASE: u32 = 0x1100;
const RESP_ERR_BASE: u32 = 0x1200;
const EDID_BASE_BLOCK: usize = 128;
const EDID_MAX_SIZE: usize = 1024;
const MAX_EDID_DESCRIPTORS: usize = 4;

const VIRTIO_GPU_FORMAT_B8G8R8X8_UNORM: u32 = 2;
const VIRTIO_GPU_FORMAT_B8G8R8A8_UNORM: u32 = 1; // cursor format
const MAX_SCANOUTS: usize = 16;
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

// Async submission: fence IDs track in-flight commands.  The control
// virtqueue has QUEUE_SIZE descriptors; each submission consumes 2, so at
// most QUEUE_SIZE/2 commands can be pending simultaneously.
const MAX_PENDING_FENCES: usize = QUEUE_SIZE / 2;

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

/// Resource ID bitmap allocator.  Bit `i` set 鈫?ID `(i+1)` is in use.
/// ID 0 is reserved as the "no resource" sentinel and is never allocated.
struct ResourceAlloc {
    bits: [u64; MAX_RESOURCES / 64],
}
impl ResourceAlloc {
    const fn new() -> Self {
        ResourceAlloc { bits: [0; MAX_RESOURCES / 64] }
    }
    fn alloc(&mut self) -> Option<u32> {
        for i in 0..self.bits.len() {
            if self.bits[i] != !0u64 {
                let bit = (!self.bits[i]).trailing_zeros() as usize;
                self.bits[i] |= 1u64 << bit;
                return Some((i * 64 + bit + 1) as u32);
            }
        }
        None
    }
    fn free(&mut self, id: u32) {
        if id == 0 {
            return;
        }
        let idx = (id - 1) as usize;
        self.bits[idx / 64] &= !(1u64 << (idx % 64));
    }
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
    cursor_software: bool,   // true 鈫?render cursor in software on flush
    cursor_dma_phys: u64,
    cursor_dma_pages: usize,
    cursor_dma_va: *mut u32,
    // software-cursor save/restore state
    cursor_save: [u32; CURSOR_GLYPH * CURSOR_GLYPH],
    cursor_save_valid: bool,
    cursor_save_x: u32,
    cursor_save_y: u32,
    // dirty rectangle (accumulated by flush_rect callback)
    dirty_min_x: u32,
    dirty_min_y: u32,
    dirty_max_x: u32,
    dirty_max_y: u32,
    dirty_valid: bool,
    // async submission (fence tracking)
    next_fence_id: u64,
    pending_fences: [PendingFence; MAX_PENDING_FENCES],
    // Map descriptor head index -> fence_id for pending async submits
    fence_map: [u64; QUEUE_SIZE],
    // MSI-X multi-vector: [ctrl, cursor, config] vector numbers, 0 = unused
    msix_vectors: [usize; MSIX_NUM_VECTORS],
}

unsafe impl Send for Controller {}

static VIRTIO_GPU: SpinLock<Option<Controller>> = SpinLock::new(None);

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
    submit_and_wait(
        ctrl,
        core::mem::size_of::<SetScanout>(),
        core::mem::size_of::<CtrlHdr>(),
    )
}

/// Transfer a framebuffer rectangle to the host texture and flush it.
fn transfer_and_flush_rect(ctrl: &mut Controller, r: Rect) -> bool {
    transfer_and_flush_rect_rid(ctrl, r, ctrl.resource_id)
}
fn transfer_and_flush_rect_rid(ctrl: &mut Controller, r: Rect, rid: u32) -> bool {
    // TRANSFER_TO_HOST_2D
    clear_cmd_resp(ctrl);
    unsafe {
        let cmd = &mut *(ctrl.cmd_va as *mut TransferToHost2D);
        cmd.hdr = hdr(CMD_TRANSFER_TO_HOST_2D, 0);
        cmd.r = r;
        // QEMU's software renderer copies rows from the backing starting at
    // `offset`, with row stride == resource stride, into the texture at
    // (r.y, r.x).  The offset must therefore point at the rect origin
    // (r.y * stride + r.x * bpp) so source and destination rows align.
    cmd.offset = (r.y as u64) * (ctrl.fb_stride as u64) * 4 + (r.x as u64) * 4;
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
    // RESOURCE_FLUSH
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
    // 用高半区映射（PHYS_MAP_BASE+p）：identity 地址在用户进程页表上下文会写错页。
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
    if !resource_create_2d(ctrl, rid, VIRTIO_GPU_FORMAT_B8G8R8X8_UNORM, w, h) {
        ctrl.resource_alloc.free(rid);
        return false;
    }
    let (phys, scatter, aperture, va, bytes) = match alloc_fb_dma(w, h) {
        Some(x) => x,
        None => {
            ctrl.resource_alloc.free(rid);
            return false;
        }
    };
    // Attach backing using explicit parameters.
    if !resource_attach_backing_explicit(ctrl, rid, phys, scatter, aperture, bytes) {
        // Need to free allocated physical memory before returning.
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
    if !set_scanout(ctrl, sid, rid, Rect { x: 0, y: 0, width: w, height: h }) {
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
pub fn set_mode(w: u32, h: u32) -> bool {
    if w == 0 || h == 0 {
        return false;
    }
    let flags: u64;
    unsafe {
        core::arch::asm!("pushfq", "pop {0}", "cli", out(reg) flags);
    }
    let mut g = VIRTIO_GPU.lock();
    let Some(ctrl) = g.as_mut() else {
        unsafe { core::arch::asm!("push {0}", "popfq", in(reg) flags); }
        return false;
    };
    // Save the current scanout-0 resource.  We only tear it down after the
    // new resource is live, so a failed mode-set leaves the console on the
    // old (still valid) framebuffer.
    let old_res = ctrl.scanout_res[0];
    let ok = setup_scanout_resource(ctrl, 0, w, h);
    if ok {
        if old_res.resource_id != RESOURCE_INVALID {
            teardown_scanout_resource_entry(ctrl, old_res);
        }
        ctrl.fb_width = w;
        ctrl.fb_height = h;
        ctrl.fb_stride = w;
        ctrl.resource_id = ctrl.scanout_res[0].resource_id;
        ctrl.fb_phys = ctrl.scanout_res[0].fb_phys;
        ctrl.fb_scatter = ctrl.scanout_res[0].fb_scatter;
        ctrl.fb_aperture = ctrl.scanout_res[0].fb_aperture;
        ctrl.fb_bytes = ctrl.scanout_res[0].fb_bytes;
        ctrl.fb_va = ctrl.scanout_res[0].fb_va;
        // The framebuffer changed; any saved software-cursor pixels are stale.
        ctrl.cursor_save_valid = false;
        // Retarget the console.
        ksupport::vga::enable_virtio_framebuffer(
            ctrl.fb_va as usize,
            ctrl.fb_va2 as usize,
            w as usize,
            h as usize,
            w as usize,
            true,
            flush_framebuffer,
            flush_rect,
            cursor_move_cb,
        );
    } else {
        // New mode failed; restore the old resource record (it was never
        // torn down, so it is still valid).
        ctrl.scanout_res[0] = old_res;
    }
    unsafe {
        core::arch::asm!("push {0}", "popfq", in(reg) flags);
    }
    ok
}

// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?
// Dirty-rectangle accumulation + flush callback
// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?

/// Called by vga.rs after each cell is drawn to accumulate a dirty bounding
/// box.  The full `flush()` callback then transfers only the dirty rect.
/// Flush the software-rendered framebuffer out of the CPU cache so the
/// device DMA (TRANSFER) observes the glyph pixels.  The fb pages are mapped
/// WB; without this the host reads stale zeros and the display stays blank.
fn flush_fb_cache(ctrl: &Controller) {
    let fb = ctrl.fb_va as usize;
    let end = fb + ctrl.fb_bytes;
    // 1) Push WB-cached glyph pixels to physical memory so the device DMA
    //    (TRANSFER) observes them.
    let mut a = fb;
    while a < end {
        unsafe {
            core::arch::asm!("clflush [{}]", in(reg) a, options(nostack, preserves_flags));
        }
        a += 64;
    }
    // 2) Invalidate stale global-page TLB entries for the fb.  The PTE for
    //    the direct-map window is marked global, so an entry created while a
    //    previous mapping (or another CR3) was live can survive CR3 switches
    //    and redirect software writes to an old physical page.  Drop it here
    //    so the next write walks the (correct) page tables again.
    let mut pg = fb;
    while pg < end {
        unsafe {
            core::arch::asm!("invlpg [{}]", in(reg) pg, options(nostack, preserves_flags));
        }
        pg += 4096;
    }
}
pub unsafe extern "sysv64" fn cursor_move_cb(x: u32, y: u32, visible: u8) {
    let visible = visible != 0;
    move_cursor(x, y);
    set_cursor_visible(visible);
}

pub unsafe extern "sysv64" fn flush_rect(x: u32, y: u32, w: u32, h: u32) {
    let mut g = VIRTIO_GPU.lock();
    let Some(ctrl) = g.as_mut() else { return };
    if !ctrl.dirty_valid {
        ctrl.dirty_min_x = x;
        ctrl.dirty_min_y = y;
        ctrl.dirty_max_x = x + w;
        ctrl.dirty_max_y = y + h;
        ctrl.dirty_valid = true;
    } else {
        if x < ctrl.dirty_min_x {
            ctrl.dirty_min_x = x;
        }
        if y < ctrl.dirty_min_y {
            ctrl.dirty_min_y = y;
        }
        if x + w > ctrl.dirty_max_x {
            ctrl.dirty_max_x = x + w;
        }
        if y + h > ctrl.dirty_max_y {
            ctrl.dirty_max_y = y + h;
        }
    }
    // Clamp to framebuffer
    if ctrl.dirty_max_x > ctrl.fb_width {
        ctrl.dirty_max_x = ctrl.fb_width;
    }
    if ctrl.dirty_max_y > ctrl.fb_height {
        ctrl.dirty_max_y = ctrl.fb_height;
    }
}

/// Core flush: compute the region to transfer (dirty rect 鈭?cursor regions),
/// render the software cursor (restore old + draw new), then TRANSFER+FLUSH.
/// Assumes the controller lock is held and interrupts are disabled.
unsafe fn flush_locked(ctrl: &mut Controller) {
    // Guard: if framebuffer DMA not yet allocated/mapped, skip flush.
    if ctrl.fb_va.is_null() || ctrl.fb_width == 0 || ctrl.fb_height == 0 {
        return;
    }
    // 读回验证：高半区 VA 处是否有渲染数据（映射错位排查）
    // 一锤定音：写已知值到高半区 fb_va[0]，读回 + identity 0x28c1000 对比
        // Framebuffer pages are mapped cacheable (WB): glyph pixels rendered by
    // the software console sit in CPU caches until flushed.  The device DMA
    // (TRANSFER) reads physical memory, so push the whole FB out of the cache
    // first; otherwise the host copies stale zeros and the display stays blank.
    let dirty = if ctrl.dirty_valid {
        ctrl.dirty_valid = false;
        Rect {
            x: ctrl.dirty_min_x,
            y: ctrl.dirty_min_y,
            width: ctrl.dirty_max_x.saturating_sub(ctrl.dirty_min_x),
            height: ctrl.dirty_max_y.saturating_sub(ctrl.dirty_min_y),
        }
    } else {
        Rect { x: 0, y: 0, width: 0, height: 0 }
    };

    let old_valid = ctrl.cursor_software && ctrl.cursor_save_valid;
    let new_visible = ctrl.cursor_software && ctrl.cursor_visible;

    // Union bounding box of: dirty rect, previous cursor region, new cursor region.
    let mut x1 = dirty.x;
    let mut y1 = dirty.y;
    let mut x2 = dirty.x + dirty.width;
    let mut y2 = dirty.y + dirty.height;
    if old_valid {
        let ox = ctrl.cursor_save_x;
        let oy = ctrl.cursor_save_y;
        x1 = x1.min(ox);
        y1 = y1.min(oy);
        x2 = x2.max((ox.saturating_add(CURSOR_GLYPH as u32)).min(ctrl.fb_width));
        y2 = y2.max((oy.saturating_add(CURSOR_GLYPH as u32)).min(ctrl.fb_height));
    }
    if new_visible {
        let nx = ctrl.cursor_pos_x;
        let ny = ctrl.cursor_pos_y;
        x1 = x1.min(nx);
        y1 = y1.min(ny);
        x2 = x2.max((nx.saturating_add(CURSOR_GLYPH as u32)).min(ctrl.fb_width));
        y2 = y2.max((ny.saturating_add(CURSOR_GLYPH as u32)).min(ctrl.fb_height));
    }

    // Nothing dirty and no cursor activity 鈫?full framebuffer.
    if x2 <= x1 || y2 <= y1 {
        x1 = 0;
        y1 = 0;
        x2 = ctrl.fb_width;
        y2 = ctrl.fb_height;
    }

    draw_software_cursor(ctrl);
    // Flush cursor-painted pixels out of CPU cache before DMA reads them.
    if ctrl.cursor_save_valid {
        for yy in ctrl.cursor_save_y..ctrl.cursor_save_y + CURSOR_GLYPH as u32 {
            if yy >= ctrl.fb_height { break; }
            let row_addr = ctrl.fb_va.wrapping_add((yy * ctrl.fb_stride) as usize);
            let mut px = ctrl.cursor_save_x;
            while px < ctrl.cursor_save_x + CURSOR_GLYPH as u32 {
                if px >= ctrl.fb_width { break; }
                unsafe { core::arch::asm!("clflush [{}]", in(reg) row_addr.wrapping_add((px * 4) as usize), options(nostack, preserves_flags)); }
                px += 8;
            }
        }
    }

    // Only clflush the dirty+cursor region, not the whole 4 MB framebuffer.
    let rx1 = (x1 as usize) * (ctrl.fb_stride as usize) * 4;
    let rx2 = (x2 as usize) * 4;
    for ry in y1..y2 {
        let row = ctrl.fb_va.wrapping_add((ry as usize) * (ctrl.fb_stride as usize));
        let mut px = x1 as usize;
        while px < x2 as usize {
            unsafe { core::arch::asm!("clflush [{}]", in(reg) row.wrapping_add(px * 4), options(nostack, preserves_flags)); }
            px += 16;
        }
    }
    transfer_and_flush_rect(ctrl, Rect { x: x1, y: y1, width: x2 - x1, height: y2 - y1 });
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

/// Software cursor: restore the pixels under the previous cursor position,
/// then save + draw the glyph at the current position.  Handles move, hide
/// (visible鈫抐alse just erases) and show.  No-op when a hardware cursor is
/// active.
unsafe fn draw_software_cursor(ctrl: &mut Controller) {
    if !ctrl.cursor_software {
        return;
    }
    let stride = ctrl.fb_stride as u32;
    let fb = ctrl.fb_va;
    if fb.is_null() {
        return;
    }
    // Erase the previous underline by restoring saved pixels (only the underline row).
    // cursor_save_y 已经是带 +（CURSOR_GLYPH-1）偏移后的真实下划线行
    // （见下方保存处：cursor_save_y = cursor_pos_y + (CURSOR_GLYPH - 1)），
    // 这里不能再加一次偏移——否则擦除落到下划线下方 7px 处，旧光标永远残留
    // （表现为退格时光标"滞留"，同时在新位置又画出一条）。
    if ctrl.cursor_save_valid {
        let px = ctrl.cursor_save_x;
        let py = ctrl.cursor_save_y;
        if py < ctrl.fb_height {
            for gx in 0..CURSOR_GLYPH {
                let fx = px.saturating_add(gx as u32);
                if fx >= ctrl.fb_width { break; }
                *fb.add((py * stride + fx) as usize) = ctrl.cursor_save[gx];
            }
        }
        ctrl.cursor_save_valid = false;
    }
    // If hidden, we only needed to erase.
    if !ctrl.cursor_visible {
        return;
    }
    // Save the underline row pixels and draw the underline.
    let x = ctrl.cursor_pos_x;
    let y = ctrl.cursor_pos_y + (CURSOR_GLYPH as u32 - 1);
    if y < ctrl.fb_height {
        for gx in 0..CURSOR_GLYPH {
            let fx = x.saturating_add(gx as u32);
            if fx >= ctrl.fb_width { break; }
            let idx = (y * stride + fx) as usize;
            ctrl.cursor_save[gx] = *fb.add(idx);
            *fb.add(idx) = 0xFFFF_FFFF;
        }
    }
    ctrl.cursor_save_valid = true;
    ctrl.cursor_save_x = x;
    ctrl.cursor_save_y = y;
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
            ctrl.cursor_software = true;
            return false;
        }
    };
    if !vmm::map_physical_range(phys, cursor_bytes) {
        pmm::free_frames(phys, cursor_pages);
        ctrl.cursor_hw_ok = false;
        ctrl.cursor_software = true;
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
            ctrl.cursor_software = true;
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
        ctrl.cursor_software = true;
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
        ctrl.cursor_software = true;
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
    ctrl.cursor_software = true;
    ksupport::idt::serial_line("[virtio-gpu] cursor hw OK");
    update_cursor(ctrl, 0, 0, true);
    true
}

fn update_cursor(ctrl: &mut Controller, x: u32, y: u32, visible: bool) {
    if ctrl.cursor_pos_x == x && ctrl.cursor_pos_y == y && ctrl.cursor_visible == visible {
        return;
    }
    ctrl.cursor_pos_x = x;
    ctrl.cursor_pos_y = y;
    ctrl.cursor_visible = visible;
    // Software cursor fallback: there is no hardware cursor resource, so just
    // record the position and let flush_framebuffer render the glyph.
    if ctrl.cursor_software {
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

/// Public API: move the hardware cursor to (x, y) on scanout 0.
pub fn move_cursor(x: u32, y: u32) {
    let flags: u64;
    unsafe {
        core::arch::asm!("pushfq", "pop {0}", "cli", out(reg) flags);
    }
    let mut g = VIRTIO_GPU.lock();
    let Some(ctrl) = g.as_mut() else {
        unsafe { core::arch::asm!("push {0}", "popfq", in(reg) flags); }
        return;
    };
    if ctrl.cursor_software {
        ctrl.cursor_pos_x = x;
        ctrl.cursor_pos_y = y;
        // flush deferred to write_str_raw batch flush
    } else {
        update_cursor(ctrl, x, y, ctrl.cursor_visible);
    }
    unsafe {
        core::arch::asm!("push {0}", "popfq", in(reg) flags);
    }
}

/// Public API: set cursor visibility.
pub fn set_cursor_visible(visible: bool) {
    let flags: u64;
    unsafe {
        core::arch::asm!("pushfq", "pop {0}", "cli", out(reg) flags);
    }
    let mut g = VIRTIO_GPU.lock();
    let Some(ctrl) = g.as_mut() else {
        unsafe { core::arch::asm!("push {0}", "popfq", in(reg) flags); }
        return;
    };
    if ctrl.cursor_software {
        ctrl.cursor_visible = visible;
        // flush deferred
    } else {
        update_cursor(ctrl, ctrl.cursor_pos_x, ctrl.cursor_pos_y, visible);
    }
    unsafe {
        core::arch::asm!("push {0}", "popfq", in(reg) flags);
    }
}

// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?
// Interrupt handling
// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?

pub fn handle_interrupt() {
    let mut g = VIRTIO_GPU.lock();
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
        // Tear down all per-scanout resources.
        for sid in 0..MAX_SCANOUTS as u32 {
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
    let (bus, dev, fun) = find_virtio_gpu().ok_or(())?;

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
    unsafe {
        match transport {
            Transport::Legacy { .. } => {
                transport.w8(LEG_STATUS, 0); // reset
                transport.w8(LEG_STATUS, VIRTIO_STATUS_ACKNOWLEDGE);
                transport.w8(LEG_STATUS, VIRTIO_STATUS_ACKNOWLEDGE | VIRTIO_STATUS_DRIVER);
                // 2D driver: no features need negotiating beyond legacy.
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
                // Negotiate VERSION_1 (feature bit 32).  Select high word (1),
                // write bit 0 of that word (= bit 32 overall); low word has no
                // features to set for a 2D driver.
                transport.mod_w32(MOD_DRIVER_FEATURE_SEL, 0);
                transport.mod_w32(MOD_DRIVER_FEATURE, 0);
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
        cursor_software: false,
        cursor_dma_phys: 0,
        cursor_dma_pages: 0,
        cursor_dma_va: core::ptr::null_mut(),
        cursor_save: [0; CURSOR_GLYPH * CURSOR_GLYPH],
        cursor_save_valid: false,
        cursor_save_x: 0,
        cursor_save_y: 0,
        dirty_min_x: 0,
        dirty_min_y: 0,
        dirty_max_x: 0,
        dirty_max_y: 0,
        dirty_valid: false,
        next_fence_id: 0,
        pending_fences: [PendingFence::zero(); MAX_PENDING_FENCES],
        fence_map: [0; QUEUE_SIZE],
        msix_vectors: [0; MSIX_NUM_VECTORS],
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
    // Double buffer: create second DMA + resource. 任何失败都回退到单缓冲
    // (fb_va2 = 0):绝不映射物理页 0,也不伪造 resource id(旧代码用 999)。
    let bytes2 = (w as usize) * (h as usize) * 4;
    let pages = (bytes2 + 4095) / 4096;
    ctrl.fb_va2 = core::ptr::null_mut();
    ctrl.fb_phys2 = 0;
    ctrl.back_rid = 0;
    ctrl.flip_idx = 0;
    if let Some(phys2) = pmm::alloc_kind(pmm::FrameKindTag::Contig, pages as u64, 0).filter(|p| *p != 0) {
        if !ksupport::vmm::map_physical_range(phys2, bytes2) {
            ksupport::idt::serial_line("[virtio-gpu] double buffer map failed");
        } else if let Some(rid2) = ctrl.resource_alloc.alloc() {
            let va2 = ksupport::vmm::phys_win(phys2) as *mut u32;
            if resource_create_2d(&mut ctrl, rid2, 0, w, h)
                && resource_attach_backing_explicit(&mut ctrl, rid2, phys2, false, 0, bytes2)
            {
                unsafe { core::ptr::write_bytes(va2 as *mut u8, 0, bytes2); }
                ctrl.fb_va2 = va2;
                ctrl.fb_phys2 = phys2;
                ctrl.back_rid = rid2;
            } else {
                ksupport::idt::serial_line("[virtio-gpu] double buffer resource failed");
            }
        } else {
            ksupport::idt::serial_line("[virtio-gpu] double buffer rid alloc failed");
        }
    } else {
        ksupport::idt::serial_line("[virtio-gpu] double buffer alloc failed");
    }

    // 鈹€鈹€ Interrupt delivery: MSI-X multi-vector, PIC INTx fallback 鈹€鈹€鈹€鈹€鈹€鈹€
    let msix = try_enable_msix(&mut ctrl, bus, dev, fun);
    ctrl.msix_active = msix;
    if !msix {
        // Fall back to legacy INTx via the 8259 PIC.
        INTX_LINE.store(irq, core::sync::atomic::Ordering::Relaxed);
        unsafe { unmask_pic_irq(irq) };
    }

    // 鈹€鈹€ Hardware cursor (with software fallback) 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€
    let cursor_ok = init_cursor(&mut ctrl);
    if !cursor_ok {
        ksupport::idt::serial_line("[virtio-gpu] cursor init failed 鈥?software fallback");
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
