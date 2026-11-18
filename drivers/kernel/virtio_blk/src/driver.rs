//! virtio-blk (virtio-block-pci) paravirtualized block device driver.
//!
//! Modern (capability-list / MMIO common-cfg) transport, single virtqueue,
//! synchronous polled I/O.  Provides a sector-read/write interface that the
//! RedoxFS `Disk` implementation uses as an alternative backend to AHCI.
//!
//! kmod 形态：内核服务全部经 `ksupport::`（KmodApi 函数表转发），
//! 除 use 行外与内核树版本逐行同源。
//!
//! QEMU invocation:
//!   qemu-system-x86_64 -drive id=root,file=disk.img,format=raw,if=none \
//!                      -device virtio-blk-pci,drive=root
//!
//! Request layout (virtio 1.1, block device):
//!   [out] struct virtio_blk_outhdr { type:u32, ioprio:u32, sector:u64 }
//!   [in/out] data[]
//!   [in]    status:u8   (0 = VIRTIO_BLK_S_OK)

use ksupport::io::{inl, outl};
use ksupport::pmm;
use ksupport::sync::SpinLock;
use ksupport::vmm;

const PCI_ADDR: u16 = 0xCF8;
const PCI_DATA: u16 = 0xCFC;
const PCI_COMMAND: u8 = 0x04;
const PCI_STATUS: u8 = 0x06;
const PCI_CAPABILITY_LIST: u8 = 0x34;

const PCI_COMMAND_IO: u32 = 0x01;
const PCI_COMMAND_MEMORY: u32 = 0x02;
const PCI_COMMAND_BUS_MASTER: u32 = 0x04;
const PCI_STATUS_CAP_LIST: u32 = 1 << 4;

const PCI_CAP_ID_VNDR: u8 = 0x09;
const VIRTIO_PCI_CAP_COMMON: u8 = 1;
const VIRTIO_PCI_CAP_ISR: u8 = 3;
const VIRTIO_PCI_CAP_NOTIFY: u8 = 2;
const VIRTIO_PCI_CAP_DEVICE_CFG: u8 = 4;

const VIRTIO_VENDOR_ID: u32 = 0x1AF4;
const VIRTIO_BLK_DEVICE_ID: u32 = 0x1001;

// modern common-cfg register offsets
const MOD_DEVICE_FEATURE_SEL: u32 = 0x00;
const MOD_DEVICE_FEATURE: u32 = 0x04;
const MOD_DRIVER_FEATURE_SEL: u32 = 0x08;
const MOD_DRIVER_FEATURE: u32 = 0x0C;
const MOD_NUM_QUEUES: u32 = 0x12;
const MOD_DEVICE_STATUS: u32 = 0x14;
const MOD_QUEUE_SELECT: u32 = 0x16;
const MOD_QUEUE_SIZE: u32 = 0x18;
const MOD_QUEUE_ENABLE: u32 = 0x1C;
const MOD_QUEUE_NOTIFY_OFF: u32 = 0x1E;
const MOD_QUEUE_DESC_LO: u32 = 0x20;
const MOD_QUEUE_DESC_HI: u32 = 0x24;
const MOD_QUEUE_AVAIL_LO: u32 = 0x28;
const MOD_QUEUE_AVAIL_HI: u32 = 0x2C;
const MOD_QUEUE_USED_LO: u32 = 0x30;
const MOD_QUEUE_USED_HI: u32 = 0x34;

const VIRTIO_STATUS_ACKNOWLEDGE: u8 = 1;
const VIRTIO_STATUS_DRIVER: u8 = 2;
const VIRTIO_STATUS_DRIVER_OK: u8 = 4;
const VIRTIO_STATUS_FEATURES_OK: u8 = 8;
const VIRTIO_STATUS_FAILED: u8 = 128;

const QUEUE_SIZE: usize = 64;
const DMA_LIMIT: u64 = 0x1000_0000; // 256 MiB: legacy-style low DMA window

// virtio-blk request types
const VIRTIO_BLK_T_IN: u32 = 0;
const VIRTIO_BLK_T_OUT: u32 = 1;
const VIRTIO_BLK_T_FLUSH: u32 = 4;
const VIRTIO_BLK_S_OK: u8 = 0;

const SECTOR_SIZE: usize = 512;

#[repr(C)]
#[derive(Clone, Copy)]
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
    used_event: u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct VirtqUsedElem {
    id: u32,
    len: u32,
}

#[repr(C)]
struct VirtqUsed {
    flags: u16,
    idx: u16,
    ring: [VirtqUsedElem; QUEUE_SIZE],
    avail_event: u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct BlkOutHdr {
    type_: u32,
    ioprio: u32,
    sector: u64,
}

struct ModernCap {
    bar: u8,
    offset: u32,
    length: u32,
}

struct ModernCaps {
    common: ModernCap,
    isr: ModernCap,
    notify: ModernCap,
    /// device-specific config（virtio-blk: capacity 等）
    device: ModernCap,
    notify_mul: u32,
}

struct BlkDev {
    bus: u8,
    dev: u8,
    fun: u8,
    common: *mut u8,
    notify: *mut u8,
    notify_off_mult: u32,
    notify_off: u32,
    desc: *mut VirtqDesc,
    avail: *mut VirtqAvail,
    used: *mut VirtqUsed,
    avail_idx: u16,
    last_used: u16,
    free_head: u16,
    free_count: u16,
    // request bounce buffer (pinned low memory)
    req_hdr: *mut BlkOutHdr,
    req_data: *mut u8,
    req_status: *mut u8,
    req_phys: u64,
    disk_sectors: u64,
    /// 超时后设备可能仍在写引用过的内存:置位后拒绝后续 submit,
    /// 避免迟到完成项被下一个请求误认(H-69)。
    stalled: bool,
}

unsafe impl Send for BlkDev {}
unsafe impl Sync for BlkDev {}

static BLK: SpinLock<Option<BlkDev>> = SpinLock::new(None);

// ---- PCI helpers (mirrors virtio-gpu) ----

fn pci_read(bus: u8, dev: u8, fun: u8, off: u8) -> u32 {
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

fn read_bar(bus: u8, dev: u8, fun: u8, bar_idx: u8) -> u64 {
    let off = 0x10u8 + bar_idx * 4;
    let v = pci_read(bus, dev, fun, off);
    if v & 1 != 0 {
        (v & !0x3) as u64
    } else {
        let lo = (v & !0xF) as u64;
        let hi = if (v >> 1) & 3 == 2 { pci_read(bus, dev, fun, off + 4) as u64 } else { 0 };
        lo | (hi << 32)
    }
}

fn find_virtio_blk() -> Option<(u8, u8, u8)> {
    for bus in 0..=255u8 {
        for dev in 0..32u8 {
            for fun in 0..8u8 {
                let id = pci_read(bus, dev, fun, 0x00);
                if id == 0 || id == 0xFFFF_FFFF {
                    if fun == 0 { break; }
                    continue;
                }
                let vendor = id & 0xFFFF;
                let device = (id >> 16) & 0xFFFF;
                if vendor == VIRTIO_VENDOR_ID && device == VIRTIO_BLK_DEVICE_ID {
                    return Some((bus, dev, fun));
                }
            }
        }
    }
    None
}

fn map_bar(bus: u8, dev: u8, fun: u8, bar_idx: u8, offset: u32, len: u32) -> Option<*mut u8> {
    let bar_base = read_bar(bus, dev, fun, bar_idx);
    if bar_base == 0 {
        return None;
    }
    let target = bar_base.checked_add(offset as u64)?;
    let mapped = vmm::map_phys_pages(
        target,
        len.max(0x1000) as usize,
        vmm::PTE_PCD | vmm::PTE_PWT | vmm::PTE_WRITABLE | vmm::PTE_PRESENT,
    );
    if mapped.is_null() { None } else { Some(mapped) }
}

fn find_modern_caps(bus: u8, dev: u8, fun: u8) -> Option<ModernCaps> {
    let status = pci_read(bus, dev, fun, PCI_STATUS);
    if status & PCI_STATUS_CAP_LIST == 0 {
        return None;
    }
    let mut common: Option<ModernCap> = None;
    let mut isr: Option<ModernCap> = None;
    let mut notify: Option<ModernCap> = None;
    let mut device: Option<ModernCap> = None;
    let mut notify_mul = 1u32;
    let mut ptr = (pci_read(bus, dev, fun, PCI_CAPABILITY_LIST) & 0xFF) as u8;
    while ptr != 0 {
        let (cap_id, next) = pci_read_cap(bus, dev, fun, ptr);
        if cap_id == PCI_CAP_ID_VNDR {
            let cap_len = ((pci_read(bus, dev, fun, ptr) >> 16) & 0xFF) as u8;
            if cap_len >= 16 {
                let cfg = ((pci_read(bus, dev, fun, ptr) >> 24) & 0xFF) as u8;
                let cap = ModernCap {
                    bar: (pci_read(bus, dev, fun, ptr + 4) & 0xFF) as u8,
                    offset: pci_read(bus, dev, fun, ptr + 8),
                    length: pci_read(bus, dev, fun, ptr + 12),
                };
                if cap.bar < 6 && cap.length != 0 {
                    match cfg {
                        VIRTIO_PCI_CAP_COMMON => common = Some(cap),
                        VIRTIO_PCI_CAP_ISR => isr = Some(cap),
                        VIRTIO_PCI_CAP_NOTIFY => {
                            notify = Some(cap);
                            notify_mul = if cap_len >= 20 { pci_read(bus, dev, fun, ptr + 16) } else { 1 };
                        }
                        VIRTIO_PCI_CAP_DEVICE_CFG => device = Some(cap),
                        _ => {}
                    }
                }
            }
        }
        ptr = next;
    }
    Some(ModernCaps { common: common?, isr: isr?, notify: notify?, device: device?, notify_mul })
}

fn pci_read_cap(bus: u8, dev: u8, fun: u8, off: u8) -> (u8, u8) {
    let v = pci_read(bus, dev, fun, off);
    ((v & 0xFF) as u8, ((v >> 8) & 0xFF) as u8)
}

// ---- modern common-cfg access ----

fn ccfg_read(dev: &BlkDev, off: u32) -> u32 {
    unsafe { core::ptr::read_volatile(dev.common.add(off as usize) as *const u32) }
}

fn ccfg_write(dev: &BlkDev, off: u32, val: u32) {
    unsafe { core::ptr::write_volatile(dev.common.add(off as usize) as *mut u32, val) }
}

fn set_status(dev: &mut BlkDev, s: u8) {
    ccfg_write(dev, MOD_DEVICE_STATUS, s as u32);
}

// ---- driver entry ----

pub fn init() -> Result<(), ()> {
    let (bus, dev, fun) = find_virtio_blk().ok_or(())?;
    let caps = find_modern_caps(bus, dev, fun).ok_or(())?;

    // enable PCI bus-master / memory space
    let cmd = pci_read(bus, dev, fun, PCI_COMMAND);
    pci_write(bus, dev, fun, PCI_COMMAND, cmd | PCI_COMMAND_MEMORY | PCI_COMMAND_BUS_MASTER);

    // reset + negotiation
    let mut b = BlkDev {
        bus, dev, fun,
        common: core::ptr::null_mut(),
        notify: core::ptr::null_mut(),
        notify_off_mult: caps.notify_mul,
        notify_off: 0,
        desc: core::ptr::null_mut(),
        avail: core::ptr::null_mut(),
        used: core::ptr::null_mut(),
        avail_idx: 0,
        last_used: 0,
        free_head: 0,
        free_count: QUEUE_SIZE as u16,
        req_hdr: core::ptr::null_mut(),
        req_data: core::ptr::null_mut(),
        req_status: core::ptr::null_mut(),
        req_phys: 0,
        disk_sectors: 0,
        stalled: false,
    };

    set_status(&mut b, 0);
    let common_va = map_bar(bus, dev, fun, caps.common.bar, caps.common.offset, caps.common.length).ok_or(())?;
    let notify_va = map_bar(bus, dev, fun, caps.notify.bar, caps.notify.offset, caps.notify.length).ok_or(())?;
    // device-config 空间（capacity u64 在 offset 0），独立于 common/notify BAR。
    let dev_cfg_va = map_bar(bus, dev, fun, caps.device.bar, caps.device.offset, caps.device.length).ok_or(())?;
    b.common = common_va;
    b.notify = notify_va;

    set_status(&mut b, VIRTIO_STATUS_ACKNOWLEDGE);
    set_status(&mut b, VIRTIO_STATUS_DRIVER);

    // accept all features (none negotiated beyond modern)
    ccfg_write(&b, MOD_DEVICE_FEATURE_SEL, 0);
    let feat0 = ccfg_read(&b, MOD_DEVICE_FEATURE);
    ccfg_write(&b, MOD_DRIVER_FEATURE_SEL, 0);
    ccfg_write(&b, MOD_DRIVER_FEATURE, feat0);
    ccfg_write(&b, MOD_DEVICE_FEATURE_SEL, 1);
    ccfg_write(&b, MOD_DRIVER_FEATURE_SEL, 1);
    ccfg_write(&b, MOD_DRIVER_FEATURE, 0);

    set_status(&mut b, VIRTIO_STATUS_FEATURES_OK);
    if ccfg_read(&b, MOD_DEVICE_STATUS) & VIRTIO_STATUS_FAILED as u32 != 0 {
        return Err(());
    }

    // allocate virtqueue (2 frames = 8 KiB, enough for desc+avail+used)
    let phys = pmm::alloc_kind(pmm::FrameKindTag::ContigBelow, 2 as u64, DMA_LIMIT).ok_or(())?;
    if !vmm::map_physical_range(phys, 8192) {
        return Err(());
    }
    let va = vmm::phys_win(phys) as usize;
    b.desc = va as *mut VirtqDesc;
    b.avail = (va + 1024) as *mut VirtqAvail;
    b.used = (va + 4096) as *mut VirtqUsed;
    unsafe {
        core::ptr::write_bytes(va as *mut u8, 0, 8192);
        b.desc = va as *mut VirtqDesc;
        b.avail = (va + 1024) as *mut VirtqAvail;
        b.used = (va + 4096) as *mut VirtqUsed;
        for i in 0..QUEUE_SIZE {
            (*b.desc.add(i)).next = (i + 1) as u16;
        }
        (*b.desc.add(QUEUE_SIZE - 1)).next = 0xFFFF;
    }

    // allocate pinned request buffer (1 frame)
    let req_phys = pmm::alloc_kind(pmm::FrameKindTag::ContigBelow, 2 as u64, DMA_LIMIT).ok_or(())?;
    if !vmm::map_physical_range(req_phys, 8192) {
        return Err(());
    }
    let req_va = vmm::phys_win(req_phys) as usize;
    b.req_hdr = req_va as *mut BlkOutHdr;
    b.req_data = (req_va + 64) as *mut u8;
    b.req_status = (req_va + 64 + 4096) as *mut u8;
    b.req_phys = req_phys;

    // set up queue 0
    ccfg_write(&b, MOD_QUEUE_SELECT, 0);
    ccfg_write(&b, MOD_QUEUE_SIZE, QUEUE_SIZE as u32);
    ccfg_write(&b, MOD_QUEUE_DESC_LO, phys as u32);
    ccfg_write(&b, MOD_QUEUE_DESC_HI, (phys >> 32) as u32);
    ccfg_write(&b, MOD_QUEUE_AVAIL_LO, (phys + 1024) as u32);
    ccfg_write(&b, MOD_QUEUE_AVAIL_HI, ((phys + 1024) >> 32) as u32);
    ccfg_write(&b, MOD_QUEUE_USED_LO, (phys + 4096) as u32);
    ccfg_write(&b, MOD_QUEUE_USED_HI, ((phys + 4096) >> 32) as u32);
    ccfg_write(&b, MOD_QUEUE_ENABLE, 1);
    b.notify_off = unsafe { core::ptr::read_volatile(b.common.add(MOD_QUEUE_NOTIFY_OFF as usize) as *const u16) } as u32;
    // notify BAR 需覆盖 notify_off * notify_off_mult(可能超出 capability
    // 的 length),否则通知写落到未映射页。
    let notify_need = (b.notify_off * b.notify_off_mult) as usize + 2;
    if notify_need > caps.notify.length as usize {
        b.notify = map_bar(bus, dev, fun, caps.notify.bar, caps.notify.offset, notify_need as u32).ok_or(())?;
    }

    set_status(&mut b, VIRTIO_STATUS_DRIVER_OK);

    // 从 device-config 读容量:struct virtio_blk_config { capacity: u64; ... }
    // 位于 device-config 窗口 offset 0，单位 512 字节扇区。
    b.disk_sectors = read_capacity(dev_cfg_va);

    *BLK.lock() = Some(b);
    ksupport::idt::serial_line("[virtio-blk] ready");
    Ok(())
}

/// 读 virtio-blk 容量。device-config BAR(window offset 已由 capability 定位)
/// 的 offset 0 是 `struct virtio_blk_config { capacity: u64; ... }`,单位
/// 512 字节扇区。旧实现无条件返回 0,导致 Root 卷块上限为 0、读写全被拒。
/// 注意:本驱动只走 modern transport(find_modern_caps 失败即 init Err),
/// 没有 legacy IO-bar 路径;legacy 设备由 AHCI/NVMe 兜底。
fn read_capacity(dev_cfg: *mut u8) -> u64 {
    unsafe {
        let lo = core::ptr::read_volatile(dev_cfg as *const u32) as u64;
        let hi = core::ptr::read_volatile((dev_cfg as *const u32).add(1)) as u64;
        lo | (hi << 32)
    }
}

pub fn present() -> bool {
    BLK.lock().is_some()
}

pub fn disk_sectors() -> u64 {
    BLK.lock().as_ref().map(|b| b.disk_sectors).unwrap_or(0)
}

unsafe fn submit(b: &mut BlkDev, type_: u32, sector: u64, data: *mut u8, len: usize) -> Result<(), ()> {
    if b.stalled {
        return Err(());
    }
    // Build descriptor chain:
    //   desc0: out  hdr
    //   desc1: data (in for read, out for write)
    //   desc2: in   status
    let hdr_phys = b.req_phys;
    let data_phys = b.req_phys + 64;
    let status_phys = b.req_phys + 64 + 4096;

    *b.req_hdr = BlkOutHdr { type_, ioprio: 0, sector };
    *b.req_status = 0xFF;

    if b.free_count < 3 {
        return Err(());
    }
    let d0 = b.free_head;
    let d1 = (*b.desc.add(d0 as usize)).next;
    let d2 = (*b.desc.add(d1 as usize)).next;
    b.free_head = (*b.desc.add(d2 as usize)).next;
    b.free_count -= 3;

    // out header
    (*b.desc.add(d0 as usize)).addr = hdr_phys;
    (*b.desc.add(d0 as usize)).len = core::mem::size_of::<BlkOutHdr>() as u32;
    (*b.desc.add(d0 as usize)).flags = 0x1; // NEXT (out header, device reads)
    (*b.desc.add(d0 as usize)).next = d1;

    // data: device-writable on read (in=0), device-readable on write (out=1)
    (*b.desc.add(d1 as usize)).addr = data_phys;
    (*b.desc.add(d1 as usize)).len = len as u32;
    (*b.desc.add(d1 as usize)).flags = if type_ == VIRTIO_BLK_T_IN { 0x1 | 0x2 } else { 0x1 }; // read: NEXT|WRITE; write: NEXT only
    (*b.desc.add(d1 as usize)).next = d2;

    // status (device-writable)
    (*b.desc.add(d2 as usize)).addr = status_phys;
    (*b.desc.add(d2 as usize)).len = 1;
    (*b.desc.add(d2 as usize)).flags = 0x2; // WRITE only (tail, no NEXT)
    (*b.desc.add(d2 as usize)).next = 0xFFFF;

    // push to avail ring
    let idx = b.avail_idx;
    unsafe {
        (*b.avail).ring[(idx as usize) % QUEUE_SIZE] = d0;
        (*b.avail).idx = idx.wrapping_add(1);
    }
    b.avail_idx = idx.wrapping_add(1);

    // notify: write queue 0 index to notify BAR
    unsafe {
        core::ptr::write_volatile(b.notify.add((b.notify_off * b.notify_off_mult) as usize) as *mut u16, 0);
    }

    // poll used ring
    let mut spins = 0u64;
    while spins < 1_000_000 {
        let uidx = unsafe { core::ptr::read_volatile(&(*b.used).idx) };
        if uidx != b.last_used {
            let elem = unsafe { &(*b.used).ring[(b.last_used as usize) % QUEUE_SIZE] };
            let _ = elem;
            // free the 3 descriptors
            unsafe {
                (*b.desc.add(d2 as usize)).next = b.free_head;
                b.free_head = d0;
                b.free_count += 3;
            }
            b.last_used = b.last_used.wrapping_add(1);
            if *b.req_status == VIRTIO_BLK_S_OK {
                return Ok(());
            }
            return Err(());
        }
        spins += 1;
    }
    // 超时:请求可能仍在设备内部。把描述符链原样还回 free list,并把
    // last_used 与设备 used.idx 对齐;然后标记 stalled —— 后续 submit
    // 直接失败,否则迟到的完成项会被下一个请求误认,导致释放新请求的
    // 描述符并把旧状态当成新结果。
    unsafe {
        (*b.desc.add(d2 as usize)).next = b.free_head;
        b.free_head = d0;
        b.free_count += 3;
        b.last_used = core::ptr::read_volatile(&(*b.used).idx);
    }
    b.stalled = true;
    Err(())
}

/// 传输字节数:由 count*512 决定,夹到 buffer 长度,并向下取整到
/// 512 的整数倍(virtio 要求数据段长度是扇区倍数)。非空缓冲但算不出
/// 整扇区 = 调用方参数不一致,报错而不是静默不传。
fn xfer_bytes(count: u32, buf_len: usize) -> Result<usize, ()> {
    let want = (count as usize)
        .saturating_mul(SECTOR_SIZE)
        .min(buf_len)
        & !(SECTOR_SIZE - 1);
    if want == 0 && buf_len != 0 {
        return Err(());
    }
    Ok(want)
}

pub fn read_sectors(lba: u64, count: u32, buffer: &mut [u8]) -> Result<(), ()> {
    let want = xfer_bytes(count, buffer.len())?;
    let chunk = 4096usize;
    let mut off = 0usize;
    while off < want {
        let n = (want - off).min(chunk);
        let mut b = BLK.lock();
        let b = b.as_mut().ok_or(())?;
        unsafe {
            core::ptr::copy_nonoverlapping(buffer.as_ptr().add(off), b.req_data, n);
            submit(b, VIRTIO_BLK_T_IN, lba + (off as u64 / 512), b.req_data, n)?;
            core::ptr::copy_nonoverlapping(b.req_data, buffer.as_mut_ptr().add(off), n);
        }
        off += n;
    }
    Ok(())
}

/// FLUSH:VIRTIO_BLK_T_FLUSH(type 4)双描述符链(hdr+status),清设备写缓存。
pub fn flush_cache() -> Result<(), ()> {
    let mut b = BLK.lock();
    let b = b.as_mut().ok_or(())?;
    if b.stalled {
        return Err(());
    }
    unsafe {
        if b.free_count < 2 {
            return Err(());
        }
        let hdr_phys = b.req_phys;
        let status_phys = b.req_phys + 64 + 4096;
        *b.req_hdr = BlkOutHdr { type_: VIRTIO_BLK_T_FLUSH, ioprio: 0, sector: 0 };
        *b.req_status = 0xFF;
        let d0 = b.free_head;
        let d1 = (*b.desc.add(d0 as usize)).next;
        b.free_head = (*b.desc.add(d1 as usize)).next;
        b.free_count -= 2;
        (*b.desc.add(d0 as usize)).addr = hdr_phys;
        (*b.desc.add(d0 as usize)).len = core::mem::size_of::<BlkOutHdr>() as u32;
        (*b.desc.add(d0 as usize)).flags = 0x1;
        (*b.desc.add(d0 as usize)).next = d1;
        (*b.desc.add(d1 as usize)).addr = status_phys;
        (*b.desc.add(d1 as usize)).len = 1;
        (*b.desc.add(d1 as usize)).flags = 0x2;
        (*b.desc.add(d1 as usize)).next = 0xFFFF;
        let idx = b.avail_idx;
        (*b.avail).ring[(idx as usize) % QUEUE_SIZE] = d0;
        (*b.avail).idx = idx.wrapping_add(1);
        b.avail_idx = idx.wrapping_add(1);
        core::ptr::write_volatile(b.notify.add((b.notify_off * b.notify_off_mult) as usize) as *mut u16, 0);
        let mut spins = 0u64;
        while spins < 1_000_000 {
            let uidx = core::ptr::read_volatile(&(*b.used).idx);
            if uidx != b.last_used {
                // 与 submit() 的完成路径一致:把 d0->d1 链还回 free list,
                // 否则每次 flush 净丢 2 个描述符而 free_count 仍回加,
                // ~32 次后 desc[63].next 仍是 0xFFFF,下一次 submit 越界写。
                (*b.desc.add(d1 as usize)).next = b.free_head;
                b.free_head = d0;
                b.free_count += 2;
                b.last_used = b.last_used.wrapping_add(1);
                let ok = *b.req_status == VIRTIO_BLK_S_OK;
                return if ok { Ok(()) } else { Err(()) };
            }
            spins += 1;
        }
        (*b.desc.add(d1 as usize)).next = b.free_head;
        b.free_head = d0;
        b.free_count += 2;
        b.last_used = core::ptr::read_volatile(&(*b.used).idx);
        b.stalled = true;
        Err(())
    }
}

pub fn write_sectors(lba: u64, count: u32, buffer: &[u8]) -> Result<(), ()> {
    let want = xfer_bytes(count, buffer.len())?;
    let chunk = 4096usize;
    let mut off = 0usize;
    while off < want {
        let n = (want - off).min(chunk);
        let mut b = BLK.lock();
        let b = b.as_mut().ok_or(())?;
        unsafe {
            core::ptr::copy_nonoverlapping(buffer.as_ptr().add(off), b.req_data, n);
            submit(b, VIRTIO_BLK_T_OUT, lba + (off as u64 / 512), b.req_data, n)?;
        }
        off += n;
    }
    Ok(())
}

/// 卸载前 quiesce：设备仍在用则返回 1（busy）；否则复位并释放句柄。
pub fn shutdown() -> u64 {
    let mut g = BLK.lock();
    if g.is_some() {
        return 1;
    }
    *g = None;
    0
}
