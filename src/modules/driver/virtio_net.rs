//! virtio-net (virtio-net-pci) paravirtualized network driver.
//!
//! Modern (capability-list / MMIO common-cfg) transport, two split rings
//! (rx/tx), interrupt-driven rx (MSI-X vector 69, shared entry for both
//! queues).  Packets are handed to the kernel through a small recycled
//! buffer pool; M2+ bridges this into the socket layer's record-queue
//! ports and the user-space netstack via SHM frame rings.
//!
//! QEMU invocation:
//!   qemu-system-x86_64 ... -netdev user,id=net0 \
//!       -device virtio-net-pci,netdev=net0
//!
//! Descriptor layout (no offloads negotiated, no MRG_RXBUF):
//!   rx: one device-writable descriptor per buffer: [10B virtio_net_hdr][pkt]
//!   tx: one device-readable descriptor:               [10B virtio_net_hdr][pkt]

use crate::io::{inl, outl};
use crate::pmm;
use crate::sync::SpinLock;
use crate::vmm;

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
const PCI_CAP_ID_MSIX: u8 = 0x11;
const VIRTIO_PCI_CAP_COMMON: u8 = 1;
const VIRTIO_PCI_CAP_ISR: u8 = 3;
const VIRTIO_PCI_CAP_NOTIFY: u8 = 2;
const VIRTIO_PCI_CAP_DEVICE_CFG: u8 = 4;

const VIRTIO_VENDOR_ID: u32 = 0x1AF4;
const VIRTIO_NET_DEVICE_ID: u32 = 0x1041;

// modern common-cfg register offsets
const MOD_DEVICE_FEATURE_SEL: u32 = 0x00;
const MOD_DEVICE_FEATURE: u32 = 0x04;
const MOD_DRIVER_FEATURE_SEL: u32 = 0x08;
const MOD_DRIVER_FEATURE: u32 = 0x0C;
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
const MOD_QUEUE_MSIX_VECTOR: u32 = 0x1A;

const VIRTIO_STATUS_ACKNOWLEDGE: u8 = 1;
const VIRTIO_STATUS_DRIVER: u8 = 2;
const VIRTIO_STATUS_DRIVER_OK: u8 = 4;
const VIRTIO_STATUS_FEATURES_OK: u8 = 8;
const VIRTIO_STATUS_FAILED: u8 = 128;

// feature bits
const VIRTIO_NET_F_MAC: u64 = 1 << 5;
const VIRTIO_F_VERSION_1: u64 = 1 << 32;

const QUEUE_SIZE: usize = 64;
const DMA_LIMIT: u64 = 0x1000_0000; // 256 MiB low DMA window
const ETH_HDR: usize = 14;
const PKT_BUF: usize = 4096; // per-buffer frame (hdr 10B + packet ≤ MTU)
const NET_HDR: usize = 10; // virtio_net_hdr without num_buffers (no MRG_RXBUF)
const RX_BUFFERS: usize = 48; // permanently bound rx descriptors
const TX_BUFFERS: usize = 32;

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

struct ModernCap {
    bar: u8,
    offset: u32,
    length: u32,
}

struct ModernCaps {
    common: ModernCap,
    isr: ModernCap,
    notify: ModernCap,
    device: Option<ModernCap>,
    notify_mul: u32,
}

struct MsixCap {
    cap_off: u8,
    table_bir: u8,
    table_offset: u32,
    table_size: usize, // N-1 encoded
}

struct NetDev {
    common: *mut u8,
    notify: *mut u8,
    device_cfg: *mut u8,
    notify_off_mult: u32,
    mac: [u8; 6],
    qs: [Queue; 2], // [0]=rx, [1]=tx
    rx_buf_phys: [u64; RX_BUFFERS],
    rx_buf_va: [*mut u8; RX_BUFFERS],
    // rx bookkeeping: avail 已投递计数(对齐 desc id = 递增序 % QUEUE_SIZE)
    rx_avail_idx: u16,
    rx_last_used: u16,
    rx_ready: alloc::vec::Vec<(u16, usize)>, // (buffer idx, packet len) 待消费
    tx_buf_phys: [u64; TX_BUFFERS],
    tx_buf_va: [*mut u8; TX_BUFFERS],
    tx_free: alloc::vec::Vec<u16>,
    tx_last_used: u16,
    tx_pending: u16, // 已提交未完成数
}

unsafe impl Send for NetDev {}
unsafe impl Sync for NetDev {}

struct Queue {
    desc: *mut VirtqDesc,
    avail: *mut VirtqAvail,
    used: *mut VirtqUsed,
    avail_idx: u16,
    last_used: u16,
    notify_off: u32,
}

unsafe impl Send for Queue {}
unsafe impl Sync for Queue {}

static NET: SpinLock<Option<NetDev>> = SpinLock::new(None);
static NET_READY: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

// ---- PCI helpers (mirrors virtio_blk) ----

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

fn find_virtio_net() -> Option<(u8, u8, u8)> {
    for bus in 0..=255u8 {
        for dev in 0..32u8 {
            for fun in 0..8u8 {
                let id = pci_read(bus, dev, fun, 0x00);
                if id == 0 || id == 0xFFFF_FFFF {
                    if fun == 0 {
                        break;
                    }
                    continue;
                }
                let vendor = id & 0xFFFF;
                let device = (id >> 16) & 0xFFFF;
                if vendor == VIRTIO_VENDOR_ID {
                    crate::idt::serial_hex_line("[virtio-net] pci dev id=", device as u64);
                    // transitional 设备用 legacy 设备号(0x1000),modern-only
                    // 用 0x1041;是否支持 modern 由 vendor cap 探测决定。
                    if device == 0x1000 || device == VIRTIO_NET_DEVICE_ID {
                        return Some((bus, dev, fun));
                    }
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
    if mapped.is_null() {
        None
    } else {
        Some(mapped)
    }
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
    Some(ModernCaps { common: common?, isr: isr?, notify: notify?, device, notify_mul })
}

fn pci_read_cap(bus: u8, dev: u8, fun: u8, off: u8) -> (u8, u8) {
    let v = pci_read(bus, dev, fun, off);
    ((v & 0xFF) as u8, ((v >> 8) & 0xFF) as u8)
}

fn find_msix(bus: u8, dev: u8, fun: u8) -> Option<MsixCap> {
    let status = pci_read(bus, dev, fun, PCI_STATUS);
    if status & PCI_STATUS_CAP_LIST == 0 {
        return None;
    }
    let mut ptr = (pci_read(bus, dev, fun, PCI_CAPABILITY_LIST) & 0xFF) as u8;
    while ptr != 0 {
        let (cap_id, next) = pci_read_cap(bus, dev, fun, ptr);
        if cap_id == PCI_CAP_ID_MSIX {
            let v = pci_read(bus, dev, fun, ptr);
            let control = (v >> 16) & 0x07FF;
            let table = pci_read(bus, dev, fun, ptr + 4);
            return Some(MsixCap {
                cap_off: ptr,
                table_bir: (table & 0x7) as u8,
                table_offset: table & !0x7,
                table_size: control as usize + 1,
            });
        }
        ptr = next;
    }
    None
}

// ---- modern common-cfg access ----

fn ccfg_read(dev: &NetDev, off: u32) -> u32 {
    unsafe { core::ptr::read_volatile(dev.common.add(off as usize) as *const u32) }
}

fn ccfg_write(dev: &NetDev, off: u32, val: u32) {
    unsafe { core::ptr::write_volatile(dev.common.add(off as usize) as *mut u32, val) }
}

fn set_status(dev: &mut NetDev, s: u8) {
    ccfg_write(dev, MOD_DEVICE_STATUS, s as u32);
}

struct QueueSetup {
    notify_off: u32,
}

fn setup_queue(dev: &mut NetDev, qidx: u32, ring_phys: u64, va: usize) -> QueueSetup {
    ccfg_write(dev, MOD_QUEUE_SELECT, qidx);
    ccfg_write(dev, MOD_QUEUE_SIZE, QUEUE_SIZE as u32);
    ccfg_write(dev, MOD_QUEUE_DESC_LO, ring_phys as u32);
    ccfg_write(dev, MOD_QUEUE_DESC_HI, (ring_phys >> 32) as u32);
    ccfg_write(dev, MOD_QUEUE_AVAIL_LO, (ring_phys + 1024) as u32);
    ccfg_write(dev, MOD_QUEUE_AVAIL_HI, ((ring_phys + 1024) >> 32) as u32);
    ccfg_write(dev, MOD_QUEUE_USED_LO, (ring_phys + 4096) as u32);
    ccfg_write(dev, MOD_QUEUE_USED_HI, ((ring_phys + 4096) >> 32) as u32);
    ccfg_write(dev, MOD_QUEUE_ENABLE, 1);
    let notify_off = unsafe {
        core::ptr::read_volatile(dev.common.add(MOD_QUEUE_NOTIFY_OFF as usize) as *const u16)
    } as u32;
    unsafe {
        core::ptr::write_bytes(va as *mut u8, 0, 8192);
    }
    QueueSetup { notify_off }
}

fn notify(dev: &NetDev, q: &Queue, qidx: u32) {
    unsafe {
        core::ptr::write_volatile(
            dev.notify.add((q.notify_off * dev.notify_off_mult) as usize) as *mut u16,
            qidx as u16,
        );
    }
}

pub fn init() -> Result<(), ()> {
    let (bus, dev, fun) = find_virtio_net().ok_or(())?;
    let caps = find_modern_caps(bus, dev, fun).ok_or(())?;

    let cmd = pci_read(bus, dev, fun, PCI_COMMAND);
    pci_write(bus, dev, fun, PCI_COMMAND, cmd | PCI_COMMAND_MEMORY | PCI_COMMAND_BUS_MASTER);

    let mut n = NetDev {
        common: core::ptr::null_mut(),
        notify: core::ptr::null_mut(),
        device_cfg: core::ptr::null_mut(),
        notify_off_mult: caps.notify_mul,
        mac: [0; 6],
        qs: [queue_zero(), queue_zero()],
        rx_buf_phys: [0; RX_BUFFERS],
        rx_buf_va: [core::ptr::null_mut(); RX_BUFFERS],
        rx_avail_idx: 0,
        rx_last_used: 0,
        rx_ready: alloc::vec::Vec::new(),
        tx_buf_phys: [0; TX_BUFFERS],
        tx_buf_va: [core::ptr::null_mut(); TX_BUFFERS],
        tx_free: alloc::vec::Vec::new(),
        tx_last_used: 0,
        tx_pending: 0,
    };

    set_status(&mut n, 0);
    n.common = map_bar(bus, dev, fun, caps.common.bar, caps.common.offset, caps.common.length).ok_or(())?;
    n.notify = map_bar(bus, dev, fun, caps.notify.bar, caps.notify.offset, caps.notify.length).ok_or(())?;
    if let Some(d) = caps.device {
        n.device_cfg = map_bar(bus, dev, fun, d.bar, d.offset, d.length).ok_or(())?;
    }

    set_status(&mut n, VIRTIO_STATUS_ACKNOWLEDGE);
    set_status(&mut n, VIRTIO_STATUS_DRIVER);

    // 协商:只收 MAC;word1 收 VIRTIO_F_VERSION_1(modern 必需)
    ccfg_write(&n, MOD_DEVICE_FEATURE_SEL, 0);
    let feat0 = ccfg_read(&n, MOD_DEVICE_FEATURE);
    ccfg_write(&n, MOD_DEVICE_FEATURE_SEL, 1);
    let feat1 = ccfg_read(&n, MOD_DEVICE_FEATURE);
    ccfg_write(&n, MOD_DRIVER_FEATURE_SEL, 0);
    ccfg_write(&n, MOD_DRIVER_FEATURE, (feat0 & (VIRTIO_NET_F_MAC as u32)) as u32);
    ccfg_write(&n, MOD_DRIVER_FEATURE_SEL, 1);
    ccfg_write(&n, MOD_DRIVER_FEATURE, (feat1 & (VIRTIO_F_VERSION_1 >> 32) as u32) as u32);

    set_status(&mut n, VIRTIO_STATUS_FEATURES_OK);
    if ccfg_read(&n, MOD_DEVICE_STATUS) & VIRTIO_STATUS_FAILED as u32 != 0 {
        return Err(());
    }

    // MAC(device config 空间 offset 0,6B)
    if !n.device_cfg.is_null() {
        let cfg = n.device_cfg;
        for i in 0..6 {
            n.mac[i] = unsafe { core::ptr::read_volatile(cfg.add(i)) };
        }
    }

    // rx/tx 各一个环(2 帧布局:desc@0 avail@1024 used@4096)
    for qidx in 0..2usize {
        let phys = pmm::alloc_frames_below(2, DMA_LIMIT).ok_or(())?;
        if !vmm::map_physical_range(phys, 8192) {
            return Err(());
        }
        let va = vmm::phys_win(phys) as usize;
        let s = setup_queue(&mut n, qidx as u32, phys, va);
        let q = &mut n.qs[qidx];
        q.desc = va as *mut VirtqDesc;
        q.avail = (va + 1024) as *mut VirtqAvail;
        q.used = (va + 4096) as *mut VirtqUsed;
        q.notify_off = s.notify_off;
    }

    // rx 缓冲池:每 desc 永久绑定一帧,单 WRITE 描述符
    for i in 0..RX_BUFFERS {
        let phys = pmm::alloc_frames_below(1, DMA_LIMIT).ok_or(())?;
        if !vmm::map_physical_range(phys, PKT_BUF) {
            return Err(());
        }
        n.rx_buf_phys[i] = phys;
        n.rx_buf_va[i] = vmm::phys_win(phys) as *mut u8;
    }

    // tx 缓冲池(空闲链)
    for i in 0..TX_BUFFERS {
        let phys = pmm::alloc_frames_below(1, DMA_LIMIT).ok_or(())?;
        if !vmm::map_physical_range(phys, PKT_BUF) {
            return Err(());
        }
        n.tx_buf_phys[i] = phys;
        n.tx_buf_va[i] = vmm::phys_win(phys) as *mut u8;
        n.tx_free.push(i as u16);
    }

    // rx 预投递:RX_BUFFERS 个单描述符(全部 device-writable)
    unsafe {
        let q = &n.qs[0];
        for i in 0..RX_BUFFERS {
            (*q.desc.add(i)).addr = n.rx_buf_phys[i];
            (*q.desc.add(i)).len = PKT_BUF as u32;
            (*q.desc.add(i)).flags = 0x2; // WRITE
            (*q.desc.add(i)).next = 0xFFFF;
            (*q.avail).ring[i % QUEUE_SIZE] = i as u16;
        }
        n.rx_avail_idx = RX_BUFFERS as u16;
        (*q.avail).idx = n.rx_avail_idx;
    }

    // MSI-X:1 个表项(vector 69),rx/tx 队列共享
    enable_msix(bus, dev, fun, &n);

    // 驱动 OK 后统一重投递 rx avail(顺序:队列先使能)
    unsafe {
        let q = &n.qs[0];
        (*q.avail).idx = n.rx_avail_idx;
    }
    set_status(&mut n, VIRTIO_STATUS_DRIVER_OK);
    notify(&n, &n.qs[0], 0);

    NET_READY.store(1, core::sync::atomic::Ordering::Release);
    *NET.lock() = Some(n);

    let m = {
        let g = NET.lock();
        g.as_ref().map(|d| d.mac).unwrap_or([0; 6])
    };
    crate::idt::serial_line(&alloc::format!(
        "[virtio-net] ready mac={:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
        m[0], m[1], m[2], m[3], m[4], m[5]
    ));
    Ok(())
}

fn queue_zero() -> Queue {
    Queue {
        desc: core::ptr::null_mut(),
        avail: core::ptr::null_mut(),
        used: core::ptr::null_mut(),
        avail_idx: 0,
        last_used: 0,
        notify_off: 0,
    }
}

fn enable_msix(bus: u8, dev: u8, fun: u8, n: &NetDev) -> bool {
    let Some(cap) = find_msix(bus, dev, fun) else { return false };
    if cap.table_size < 1 {
        return false;
    }
    let bar_reg = 0x10u8 + cap.table_bir * 4;
    let bar_base = read_bar(bus, dev, fun, bar_reg);
    if bar_base == 0 {
        return false;
    }
    let table_phys = bar_base + cap.table_offset as u64;
    let table_va = vmm::map_phys_pages(
        table_phys,
        4096,
        vmm::PTE_PCD | vmm::PTE_PWT | vmm::PTE_WRITABLE | vmm::PTE_PRESENT,
    );
    if table_va.is_null() {
        return false;
    }
    const RX_VECTOR: u32 = 69;
    let apic_id = core::arch::x86_64::__cpuid(1).ebx >> 24;
    let msi_addr = 0xFEE0_0000u32 | (apic_id << 12);
    unsafe {
        let e = table_va as *mut u32;
        e.add(0).write_volatile(msi_addr);
        e.add(1).write_volatile(0);
        e.add(2).write_volatile(RX_VECTOR);
        e.add(3).write_volatile(0); // unmasked
        core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
    }
    // MSI-X Enable(bit15)
    let cur = pci_read(bus, dev, fun, cap.cap_off);
    let ctrl = (cur >> 16) as u16 | (1 << 15);
    let val = (cur & 0x0000_FFFF) | ((ctrl as u32) << 16);
    pci_write(bus, dev, fun, cap.cap_off, val);
    // rx/tx 队列共享表项 0(vector 69)
    for qidx in 0..2u32 {
        ccfg_write(n, MOD_QUEUE_SELECT, qidx);
        ccfg_write(n, MOD_QUEUE_MSIX_VECTOR, 0);
    }
    true
}

pub fn present() -> bool {
    NET_READY.load(core::sync::atomic::Ordering::Acquire) != 0
}

pub fn mac() -> Option<[u8; 6]> {
    let g = NET.lock();
    g.as_ref().map(|d| d.mac)
}

/// 发送一个以太网帧(M1:同步占用一个 tx 缓冲,完成由 IRQ 释放)。
pub fn send_packet(data: &[u8]) -> Result<(), ()> {
    if data.len() + NET_HDR > PKT_BUF {
        return Err(());
    }
    let mut g = NET.lock();
    let d = g.as_mut().ok_or(())?;
    let Some(bi) = d.tx_free.pop() else {
        return Err(()); // tx 忙:调用方重试(背压)
    };
    unsafe {
        let va = d.tx_buf_va[bi as usize];
        // virtio_net_hdr:全零(GSO_NONE,无 offload)
        core::ptr::write_bytes(va, 0, NET_HDR);
        core::ptr::copy_nonoverlapping(data.as_ptr(), va.add(NET_HDR), data.len());
        let q = &mut d.qs[1]; // tx queue = index 1
        let di = bi as usize; // desc id = buffer id(独占绑定)
        (*q.desc.add(di)).addr = d.tx_buf_phys[bi as usize];
        (*q.desc.add(di)).len = (NET_HDR + data.len()) as u32;
        (*q.desc.add(di)).flags = 0; // device-readable,单描述符
        (*q.desc.add(di)).next = 0xFFFF;
        let idx = q.avail_idx;
        (*q.avail).ring[(idx as usize) % QUEUE_SIZE] = di as u16;
        (*q.avail).idx = idx.wrapping_add(1);
        q.avail_idx = idx.wrapping_add(1);
    }
    d.tx_pending += 1;
    notify(d, &d.qs[1], 1);
    Ok(())
}

/// 取一个收包(拷到 buf);缓冲随后自动回投 rx 环。
pub fn recv_packet(buf: &mut [u8]) -> Option<usize> {
    let mut g = NET.lock();
    let d = g.as_mut()?;
    let (bi, len) = d.rx_ready.pop()?;
    let n = len.min(buf.len());
    unsafe {
        let va = d.rx_buf_va[bi as usize].add(NET_HDR);
        core::ptr::copy_nonoverlapping(va, buf.as_mut_ptr(), n);
    }
    // 回投同一缓冲(重挂 avail)
    unsafe {
        let idx = d.rx_avail_idx;
        {
            let q = &mut d.qs[0];
            (*q.avail).ring[(idx as usize) % QUEUE_SIZE] = bi;
            (*q.avail).idx = idx.wrapping_add(1);
            q.avail_idx = idx.wrapping_add(1);
        }
        notify(d, &d.qs[0], 0);
    }
    Some(n)
}

/// MSI-X 向量 69(rx/tx 共享):排空 used 环。
pub fn handle_interrupt() {
    let Some(mut guard) = NET.try_lock() else { return };
    let Some(d) = guard.as_mut() else { return };
    unsafe {
        // rx 完成
        let q = &d.qs[0];
        loop {
            let uidx = core::ptr::read_volatile(&(*q.used).idx);
            if uidx == d.rx_last_used {
                break;
            }
            let elem = &(*q.used).ring[(d.rx_last_used as usize) % QUEUE_SIZE];
            let bi = elem.id as u16;
            let len = (elem.len as usize).saturating_sub(NET_HDR); // 减头
            d.rx_ready.push((bi, len));
            if d.rx_ready.len() > QUEUE_SIZE {
                d.rx_ready.remove(0);
            }
            d.rx_last_used = d.rx_last_used.wrapping_add(1);
        }
        // tx 完成(释放缓冲)
        let q = &d.qs[1];
        loop {
            let uidx = core::ptr::read_volatile(&(*q.used).idx);
            if uidx == d.tx_last_used {
                break;
            }
            let elem = &(*q.used).ring[(d.tx_last_used as usize) % QUEUE_SIZE];
            let bi = elem.id as u16;
            d.tx_free.push(bi);
            d.tx_pending = d.tx_pending.saturating_sub(1);
            d.tx_last_used = d.tx_last_used.wrapping_add(1);
        }
    }
}
