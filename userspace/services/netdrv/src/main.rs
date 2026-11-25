// netdrv — 用户态 virtio-net 驱动（N1b）。
//
// 取代内核 virtio_net.kmod：
//   * PCI 枚举/配置空间经 SYS_UDRV_PCI_*；
//   * BAR 经 SYS_UDRV_MMIO_MAP（UC 映射）；
//   * 队列/缓冲区经 SYS_UDRV_DMA_ALLOC（映射进该 BDF 的 IOMMU 域，
//     未建域直接失败，fail-closed）；
//   * 数据面仍走四条命名 SHM 环（net0-rx/tx/req/res），与 netstack 的
//     既有契约不变；
//   * 中断尚未路由：本驱动以 5ms 周期轮询 used 环，rx/tx 语义与中断路径
//     完全一致（used ring 是唯一事实源）。
//
// netstack→内核的 demux 记录由本驱动从 net0-res 取出后经
// SYS_NET_RES_DELIVER 交给内核 socket 层（与旧 kmod tick 同一实现）。

use abi::udrv::PciInfo;
use libsystem::api::{
    devmgr_attach, driver_heartbeat, driver_register, driver_set_state, net_res_deliver,
    port_create, shm_create, udrv_dma_alloc, udrv_device_claim, udrv_domain_create_ex,
    udrv_irq_subscribe,
    udrv_mmio_map,
    udrv_pci_cfg_read, udrv_pci_cfg_write, udrv_pci_info,
};
use libsystem::util::{now_ms, sleep_ms};

const VIRTIO_VENDOR: u32 = 0x1AF4;
const VIRTIO_NET_MODERN: u32 = 0x1041;
const VIRTIO_NET_LEGACY: u32 = 0x1000;

const PCI_COMMAND: u32 = 0x04;
const PCI_STATUS: u32 = 0x06;
const PCI_CAPABILITY_LIST: u32 = 0x34;
const PCI_STATUS_CAP_LIST: u32 = 1 << 4;

const PCI_CAP_ID_VNDR: u32 = 0x09;
const VIRTIO_PCI_CAP_COMMON: u32 = 1;
const VIRTIO_PCI_CAP_NOTIFY: u32 = 2;
const VIRTIO_PCI_CAP_ISR: u32 = 3;
const VIRTIO_PCI_CAP_DEVICE_CFG: u32 = 4;

const MOD_DEVICE_FEATURE_SEL: u32 = 0x00;
const MOD_DEVICE_FEATURE: u32 = 0x04;
const MOD_DRIVER_FEATURE_SEL: u32 = 0x08;
const MOD_DRIVER_FEATURE: u32 = 0x0C;
const MOD_DEVICE_STATUS: u32 = 0x14;
const MOD_QUEUE_SELECT: u32 = 0x16;
const MOD_QUEUE_SIZE: u32 = 0x18;
const MOD_QUEUE_ENABLE: u32 = 0x1C;
const MOD_QUEUE_MSIX_VECTOR: u32 = 0x1A;
const MOD_QUEUE_NOTIFY_OFF: u32 = 0x1E;
const MOD_QUEUE_DESC_LO: u32 = 0x20;
const MOD_QUEUE_DESC_HI: u32 = 0x24;
const MOD_QUEUE_AVAIL_LO: u32 = 0x28;
const MOD_QUEUE_AVAIL_HI: u32 = 0x2C;
const MOD_QUEUE_USED_LO: u32 = 0x30;
const MOD_QUEUE_USED_HI: u32 = 0x34;

const ST_ACKNOWLEDGE: u8 = 1;
const ST_DRIVER: u8 = 2;
const ST_DRIVER_OK: u8 = 4;
const ST_FEATURES_OK: u8 = 8;
const ST_FAILED: u8 = 128;

const VIRTIO_NET_F_MAC: u64 = 1 << 5;
const VIRTIO_F_VERSION_1: u64 = 1 << 32;
/// 设备 DMA 必须经过 IOMMU 用 IOVA（QEMU 只有协商该 feature 才会用
/// iommu_platform 地址空间；不协商时设备按物理地址 DMA，独立 IOVA 会
/// "无包但无故障"——这正是 V17 遗留项的现场）。
const VIRTIO_F_ACCESS_PLATFORM: u64 = 1 << 33;

const QUEUE_SIZE: usize = 64;
const RX_BUFFERS: usize = 48;
const TX_BUFFERS: usize = 32;
const NET_HDR: usize = 12;
const PKT_BUF: usize = 4096;


static FIRST_ATTEMPT: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(true);

macro_rules! flog {
    ($($arg:tt)*) => {
        if FIRST_ATTEMPT.load(core::sync::atomic::Ordering::Relaxed) {
            klog(&format!($($arg)*));
        }
    };
}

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

#[derive(Clone, Copy)]
struct Dma {
    va: usize,
    pa: u64,
}

fn dma_alloc(pages: u64, bdf: u16) -> Option<Dma> {
    let mut va = 0u64;
    let mut iova = 0u64;
    let r = unsafe { udrv_dma_alloc(pages, bdf as u32, &mut va, &mut iova) };
    if r < 0 {
        return None;
    }
    Some(Dma { va: va as usize, pa: iova })
}

// ---- PCI config space (legacy CF8/CFC via kernel) ----

fn cfg32(bdf: u16, off: u32) -> Option<u32> {
    let r = unsafe { udrv_pci_cfg_read(bdf as u32, off & !3, 4) };
    if r < 0 {
        None
    } else {
        Some((r as u32) >> ((off & 3) * 8))
    }
}

fn cfg8(bdf: u16, off: u32) -> Option<u32> {
    cfg32(bdf, off).map(|w| w & 0xFF)
}

fn cfg_write32(bdf: u16, off: u32, value: u32) -> bool {
    unsafe { udrv_pci_cfg_write(bdf as u32, off, 4, value) >= 0 }
}

struct Bars {
    base: [usize; 6],
}

impl Bars {
    fn new() -> Self {
        Bars { base: [0; 6] }
    }

    fn get(&mut self, info: &PciInfo, bar: u8) -> Option<usize> {
        if bar >= 6 {
            return None;
        }
        let i = bar as usize;
        if self.base[i] != 0 {
            return Some(self.base[i]);
        }
        let pa = info.bar[i];
        let len = info.bar_len[i];
        if pa == 0 || len == 0 {
            return None;
        }
        let m = unsafe { udrv_mmio_map(info.bdf as u32, bar as u32, len as u64) };
        if m < 0 {
            return None;
        }
        self.base[i] = m as usize;
        Some(m as usize)
    }
}

struct Cap {
    bar: u8,
    offset: u32,
    length: u32,
}

struct Caps {
    common: Cap,
    notify: Cap,
    isr: Cap,
    device: Option<Cap>,
    notify_mul: u32,
}

fn find_caps(bdf: u16) -> Option<Caps> {
    let status = cfg32(bdf, PCI_STATUS)?;
    if status & PCI_STATUS_CAP_LIST == 0 {
        return None;
    }
    let mut common: Option<Cap> = None;
    let mut notify: Option<Cap> = None;
    let mut isr: Option<Cap> = None;
    let mut device: Option<Cap> = None;
    let mut notify_mul = 1u32;
    let mut ptr = (cfg32(bdf, PCI_CAPABILITY_LIST)? & 0xFF) as u32;
    let mut guard = 0;
    while ptr != 0 && guard < 64 {
        guard += 1;
        let head = cfg32(bdf, ptr)?;
        let cap_id = head & 0xFF;
        let next = (head >> 8) & 0xFF;
        if cap_id == PCI_CAP_ID_VNDR {
            let cap_len = (head >> 16) & 0xFF;
            let cfg_type = (head >> 24) & 0xFF;
            if cap_len >= 16 {
                let cap = Cap {
                    bar: (cfg32(bdf, ptr + 4)? & 0xFF) as u8,
                    offset: cfg32(bdf, ptr + 8)?,
                    length: cfg32(bdf, ptr + 12)?,
                };
                if cap.bar < 6 && cap.length != 0 {
                    match cfg_type {
                        VIRTIO_PCI_CAP_COMMON => common = Some(cap),
                        VIRTIO_PCI_CAP_ISR => isr = Some(cap),
                        VIRTIO_PCI_CAP_NOTIFY => {
                            notify = Some(cap);
                            if cap_len >= 20 {
                                notify_mul = cfg32(bdf, ptr + 16).unwrap_or(1);
                            }
                        }
                        VIRTIO_PCI_CAP_DEVICE_CFG => device = Some(cap),
                        _ => {}
                    }
                }
            }
        }
        ptr = next;
    }
    Some(Caps {
        common: common?,
        notify: notify?,
        isr: isr?,
        device,
        notify_mul,
    })
}

// ---- virtqueue ----

struct Queue {
    desc: *mut VirtqDesc,
    avail: *mut VirtqAvail,
    used: *mut VirtqUsed,
    avail_idx: u16,
    last_used: u16,
    notify_off: u32,
}

struct Dev {
    bdf: u16,
    common: usize,
    notify: usize,
    notify_mul: u32,
    isr: usize,
    irq: i32,
    irq_port: i64,
    mac: [u8; 6],
    qs: [Queue; 2],
    rx_buf: [Option<Dma>; RX_BUFFERS],
    tx_buf: [Option<Dma>; TX_BUFFERS],
    tx_free: Vec<u16>,
    rx_avail_idx: u16,
    rx_last_used: u16,
    tx_last_used: u16,
}

fn ccfg_read(d: &Dev, off: u32) -> u32 {
    unsafe { core::ptr::read_volatile((d.common + off as usize) as *const u32) }
}

fn ccfg_write(d: &Dev, off: u32, val: u32) {
    unsafe { core::ptr::write_volatile((d.common + off as usize) as *mut u32, val) }
}

fn ccfg_write16(d: &Dev, off: u32, val: u16) {
    unsafe { core::ptr::write_volatile((d.common + off as usize) as *mut u16, val) }
}

fn set_status(d: &Dev, s: u8) {
    unsafe { core::ptr::write_volatile((d.common + MOD_DEVICE_STATUS as usize) as *mut u8, s) }
}

fn notify(d: &Dev, off: u32, qidx: u32) {
    unsafe {
        core::ptr::write_volatile(
            (d.notify + (off * d.notify_mul) as usize) as *mut u16,
            qidx as u16,
        );
    }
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

fn setup_queue(d: &Dev, qidx: u32, ring: Dma) -> Queue {
    ccfg_write16(d, MOD_QUEUE_SELECT, qidx as u16);
    ccfg_write16(d, MOD_QUEUE_SIZE, QUEUE_SIZE as u16);
    ccfg_write(d, MOD_QUEUE_DESC_LO, ring.pa as u32);
    ccfg_write(d, MOD_QUEUE_DESC_HI, (ring.pa >> 32) as u32);
    ccfg_write(d, MOD_QUEUE_AVAIL_LO, (ring.pa + 1024) as u32);
    ccfg_write(d, MOD_QUEUE_AVAIL_HI, ((ring.pa + 1024) >> 32) as u32);
    ccfg_write(d, MOD_QUEUE_USED_LO, (ring.pa + 4096) as u32);
    ccfg_write(d, MOD_QUEUE_USED_HI, ((ring.pa + 4096) >> 32) as u32);
    ccfg_write16(d, MOD_QUEUE_ENABLE, 1);
    let notify_off =
        unsafe { core::ptr::read_volatile((d.common + MOD_QUEUE_NOTIFY_OFF as usize) as *const u16) }
            as u32;
    Queue {
        desc: ring.va as *mut VirtqDesc,
        avail: (ring.va + 1024) as *mut VirtqAvail,
        used: (ring.va + 4096) as *mut VirtqUsed,
        avail_idx: 0,
        last_used: 0,
        notify_off,
    }
}

fn init() -> Option<Dev> {
    let mut raw = [0u8; core::mem::size_of::<PciInfo>()];
    let mut r = unsafe { udrv_pci_info(VIRTIO_VENDOR, VIRTIO_NET_MODERN, 0, raw.as_mut_ptr()) };
    if r < 0 {
        r = unsafe { udrv_pci_info(VIRTIO_VENDOR, VIRTIO_NET_LEGACY, 0, raw.as_mut_ptr()) };
    }
    if r < 0 {
        return None;
    }
    let info = unsafe { core::ptr::read_unaligned(raw.as_ptr() as *const PciInfo) };
    let bdf = info.bdf;
    if FIRST_ATTEMPT.load(core::sync::atomic::Ordering::Relaxed) {
        klog(&format!(
            "[netdrv] pci bdf=0x{:x} ids={:04x}:{:04x} bar4=0x{:x} len4={}\n",
            bdf, info.vendor, info.device, info.bar[4], info.bar_len[4]
        ));
    }

    // macOS 风格：设备由 devmgr 匹配并授权，驱动必须先 claim 才能拿硬件。
    // devmgr 可能比本服务晚一点跑到授权点，短暂重试。
    let mut claimed = false;
    for _ in 0..100 {
        if unsafe { udrv_device_claim(bdf as u32) } == 0 {
            claimed = true;
            break;
        }
        let ts = libc::timespec { tv_sec: 0, tv_nsec: 10_000_000 };
        unsafe { libc::nanosleep(&ts, core::ptr::null_mut()) };
    }
    if !claimed {
        flog!("[netdrv] device not granted by devmgr, refusing to bind\n");
        return None;
    }
    klog(&format!(
        "[netdrv] claimed bdf=0x{:x} uid={}\n",
        bdf,
        unsafe { libc::geteuid() }
    ));

    let Some(caps) = find_caps(bdf) else {
        flog!("[netdrv] modern virtio capabilities missing\n");
        return None;
    };
    let mut bars = Bars::new();
    let common_off = caps.common.offset as usize;
    let notify_off = caps.notify.offset as usize;
    let Some(common) = bars.get(&info, caps.common.bar) else {
        flog!("[netdrv] common BAR mmio map failed\n");
        return None;
    };
    let common = common + common_off;
    let Some(notify_ptr) = bars.get(&info, caps.notify.bar) else {
        flog!("[netdrv] notify BAR mmio map failed\n");
        return None;
    };
    let notify_ptr = notify_ptr + notify_off;
    let Some(isr_base) = bars.get(&info, caps.isr.bar) else {
        flog!("[netdrv] ISR BAR mmio map failed\n");
        return None;
    };
    let isr = isr_base + caps.isr.offset as usize;
    // 端口事件模式：内核把设备 IRQ 变成本端口上的 1 字节消息（值=合并次数），
    // 驱动用 `port_recv_timeout` 有界等待。超时语义是真正的"到期即返回
    // EAGAIN"（V8 完成槽），有事件时立即返回，所以超时取长一点即可。
    let irq_port = unsafe { port_create(0) };
    let irq = if irq_port >= 0 {
        unsafe { udrv_irq_subscribe(bdf as u32, irq_port) }
    } else {
        -1
    };
    let device = match caps.device {
        Some(c) => {
            let Some(base) = bars.get(&info, c.bar) else {
                flog!("[netdrv] device BAR mmio map failed\n");
                return None;
            };
            Some(base + c.offset as usize)
        }
        None => None,
    };

    // MEMORY + BUS_MASTER
    let Some(cmd) = cfg32(bdf, PCI_COMMAND) else {
        flog!("[netdrv] PCI command read failed\n");
        return None;
    };
    cfg_write32(bdf, PCI_COMMAND, (cmd & 0xFFFF) | 0x2 | 0x4);

    let mut d = Dev {
        bdf,
        common,
        notify: notify_ptr,
        notify_mul: caps.notify_mul,
        isr,
        irq: irq as i32,
        irq_port,
        mac: [0; 6],
        qs: [queue_zero(), queue_zero()],
        rx_buf: [None; RX_BUFFERS],
        tx_buf: [None; TX_BUFFERS],
        tx_free: Vec::new(),
        rx_avail_idx: 0,
        rx_last_used: 0,
        tx_last_used: 0,
    };

    set_status(&d, 0);
    set_status(&d, ST_ACKNOWLEDGE);
    set_status(&d, ST_DRIVER);

    ccfg_write(&d, MOD_DEVICE_FEATURE_SEL, 0);
    let feat0 = ccfg_read(&d, MOD_DEVICE_FEATURE);
    ccfg_write(&d, MOD_DEVICE_FEATURE_SEL, 1);
    let feat1 = ccfg_read(&d, MOD_DEVICE_FEATURE);
    ccfg_write(&d, MOD_DRIVER_FEATURE_SEL, 0);
    ccfg_write(&d, MOD_DRIVER_FEATURE, feat0 & (VIRTIO_NET_F_MAC as u32));
    ccfg_write(&d, MOD_DRIVER_FEATURE_SEL, 1);
    ccfg_write(
        &d,
        MOD_DRIVER_FEATURE,
        feat1 & (((VIRTIO_F_VERSION_1 | VIRTIO_F_ACCESS_PLATFORM) >> 32) as u32),
    );

    // 受限 IOMMU 域必须在任何 DMA 之前建立；模式取决于设备特性：
    // 设备提供 VIRTIO_F_ACCESS_PLATFORM 时必须用独立 IOVA（设备会按 IOVA
    // DMA），否则用 identity（旧行为）。在 DRIVER_OK 之前建域都算早。
    let access_platform = feat1 & ((VIRTIO_F_ACCESS_PLATFORM >> 32) as u32) != 0;
    // 策略来自 /Config/system/network.conf 的 `iommu`（auto/identity/iova）：
    //   auto     = 设备提供 ACCESS_PLATFORM 就用独立 IOVA；
    //   identity = 永远物理地址（旧行为）；
    //   iova     = 强制独立 IOVA；设备不支持则**拒绝绑定**（不静默回落）。
    let iova_pref = libconfig::load()
        .net
        .entries
        .iter()
        .find(|e| e.key == "iommu")
        .map(|e| e.value.clone())
        .unwrap_or_else(|| "auto".to_string());
    let independent = match iova_pref.as_str() {
        "iova" => {
            if !access_platform {
                flog!("[netdrv] iommu=iova but device lacks VIRTIO_F_ACCESS_PLATFORM\n");
                return None;
            }
            true
        }
        "identity" => false,
        _ => access_platform,
    };
    klog(&format!(
        "[netdrv] iommu config={} mode={}\n",
        iova_pref,
        if independent { "iova" } else { "identity" }
    ));
    if unsafe { udrv_domain_create_ex(bdf as u32, if independent { 1 } else { 0 }) } < 0 {
        flog!("[netdrv] IOMMU domain unavailable, refusing to bind\n");
        return None;
    }
    set_status(&d, ST_FEATURES_OK);
    let st = unsafe {
        core::ptr::read_volatile((d.common + MOD_DEVICE_STATUS as usize) as *const u8)
    };
    if st & ST_FAILED != 0 {
        flog!("[netdrv] device rejected negotiated features\n");
        return None;
    }

    if let Some(cfg) = device {
        for i in 0..6 {
            d.mac[i] = unsafe { core::ptr::read_volatile((cfg + i) as *const u8) };
        }
    }

    for qidx in 0..2u32 {
        let Some(ring) = dma_alloc(2, bdf) else {
            flog!("[netdrv] queue dma alloc failed\n");
            return None;
        };
        d.qs[qidx as usize] = setup_queue(&d, qidx, ring);
        if irq >= 0 {
            ccfg_write16(&d, MOD_QUEUE_SELECT, qidx as u16);
            ccfg_write16(&d, MOD_QUEUE_MSIX_VECTOR, 0);
        }
    }

    // rx 缓冲池：每个描述符永久绑定一页。
    for i in 0..RX_BUFFERS {
        let Some(b) = dma_alloc(1, bdf) else {
            flog!("[netdrv] rx buffer dma alloc failed at {}\n", i);
            return None;
        };
        d.rx_buf[i] = Some(b);
    }

    // tx 缓冲池。
    for i in 0..TX_BUFFERS {
        let Some(b) = dma_alloc(1, bdf) else {
            flog!("[netdrv] tx buffer dma alloc failed at {}\n", i);
            return None;
        };
        d.tx_buf[i] = Some(b);
        d.tx_free.push(i as u16);
    }


    // rx 预投递。
    unsafe {
        let q = &d.qs[0];
        for i in 0..RX_BUFFERS {
            let b = d.rx_buf[i].unwrap();
            (*q.desc.add(i)).addr = b.pa;
            (*q.desc.add(i)).len = PKT_BUF as u32;
            (*q.desc.add(i)).flags = 0x2; // device-writable
            (*q.desc.add(i)).next = 0xFFFF;
            (*q.avail).ring[i % QUEUE_SIZE] = i as u16;
        }
        d.rx_avail_idx = RX_BUFFERS as u16;
        (*q.avail).idx = d.rx_avail_idx;
    }

    set_status(&d, ST_DRIVER_OK);
    notify(&d, d.qs[0].notify_off, 0);
    Some(d)
}

// ---- SHM rings（与 netstack 的既有布局一致） ----

// V1：环布局/读写唯一实现在 libioq::ring。
struct Ring {
    inner: libioq::ring::Ring,
}

impl Ring {
    fn create(name: &[u8], slots: u32, slot_size: u32) -> Option<Ring> {
        let bytes = libioq::ring::RING_HDR + slots as usize * slot_size as usize;
        let pages = ((bytes + 4095) / 4096) as u64;
        let id = unsafe { shm_create(name.as_ptr() as *const libc::c_char, pages) };
        if id <= 0 {
            return None;
        }
        let base = unsafe { devmgr_attach(id as u64) };
        if base <= 0 {
            return None;
        }
        let inner = unsafe { libioq::ring::Ring::init(base as usize, slots, slot_size) }?;
        Some(Ring { inner })
    }
    fn base(&self) -> usize { self.inner.base() }
    fn head(&self) -> u32 { self.inner.head() }
    fn tail(&self) -> u32 { self.inner.tail() }
    fn set_head(&self, v: u32) { self.inner.set_head(v) }
    fn set_tail(&self, v: u32) { self.inner.set_tail(v) }
    fn push(&self, data: &[u8]) -> bool { self.inner.push(data) }
    fn pop(&self, buf: &mut [u8]) -> Option<usize> { self.inner.pop(buf) }
}

struct Rings {
    rx: Ring,
    tx: Ring,
    res: Ring,
    // req 由 netstack 直接消费；驱动只需保证它存在。
    _req: Ring,
}

fn create_rings(mac: [u8; 6]) -> Option<Rings> {
    let rx = Ring::create(b"net0-rx\0", 128, 2048)?;
    // MAC 写在 rx 环头 +16（netstack attach 后读取）。
    unsafe {
        core::ptr::copy_nonoverlapping(mac.as_ptr(), (rx.base() + 16) as *mut u8, 6);
    }
    let tx = Ring::create(b"net0-tx\0", 128, 2048)?;
    let req = Ring::create(b"net0-req\0", 64, 4096)?;
    let res = Ring::create(b"net0-res\0", 64, 4096)?;
    Some(Rings { rx, tx, res, _req: req })
}

// ---- 数据面 ----

fn tx_submit(d: &mut Dev, data: &[u8]) -> bool {
    if data.len() + NET_HDR > PKT_BUF {
        return false;
    }
    let Some(bi) = d.tx_free.pop() else {
        return false;
    };
    let b = d.tx_buf[bi as usize].unwrap();
    unsafe {
        core::ptr::write_bytes(b.va as *mut u8, 0, NET_HDR);
        core::ptr::copy_nonoverlapping(data.as_ptr(), (b.va + NET_HDR) as *mut u8, data.len());
    }
    let q = &mut d.qs[1];
    let di = bi as usize;
    let notify_off = q.notify_off;
    unsafe {
        (*q.desc.add(di)).addr = b.pa;
        (*q.desc.add(di)).len = (NET_HDR + data.len()) as u32;
        (*q.desc.add(di)).flags = 0;
        (*q.desc.add(di)).next = 0xFFFF;
        let idx = q.avail_idx;
        (*q.avail).ring[(idx as usize) % QUEUE_SIZE] = di as u16;
        (*q.avail).idx = idx.wrapping_add(1);
        q.avail_idx = idx.wrapping_add(1);
    }
    notify(d, notify_off, 1);
    true
}

fn drain_res(rings: &Rings) {
    let mut rec = [0u8; 4096];
    let mut n = 0;
    while n < 64 {
        let Some(len) = rings.res.pop(&mut rec) else { break };
        unsafe { net_res_deliver(rec.as_ptr(), len) };
        n += 1;
    }
}

fn drain(d: &mut Dev, rings: &Rings) {
    // rx 完成 → net0-rx，缓冲立即回投。
    unsafe {
        let q = &d.qs[0];
        loop {
            let uidx = core::ptr::read_volatile(&(*q.used).idx);
            if uidx == d.rx_last_used {
                break;
            }
            let elem = &(*q.used).ring[(d.rx_last_used as usize) % QUEUE_SIZE];
            let bi = (elem.id as usize) % RX_BUFFERS;
            let len = (elem.len as usize)
                .saturating_sub(NET_HDR)
                .min(PKT_BUF - NET_HDR);
            if let Some(b) = d.rx_buf[bi] {
                let frame =
                    core::slice::from_raw_parts((b.va + NET_HDR) as *const u8, len);
                rings.rx.push(frame);
            }
            let idx = d.rx_avail_idx;
            (*q.avail).ring[(idx as usize) % QUEUE_SIZE] = bi as u16;
            (*q.avail).idx = idx.wrapping_add(1);
            d.rx_avail_idx = idx.wrapping_add(1);
            notify(d, q.notify_off, 0);
            d.rx_last_used = d.rx_last_used.wrapping_add(1);
        }
    }
    // tx 完成 → 释放缓冲。
    unsafe {
        let q = &d.qs[1];
        loop {
            let uidx = core::ptr::read_volatile(&(*q.used).idx);
            if uidx == d.tx_last_used {
                break;
            }
            let elem = &(*q.used).ring[(d.tx_last_used as usize) % QUEUE_SIZE];
            d.tx_free.push((elem.id as usize % TX_BUFFERS) as u16);
            d.tx_last_used = d.tx_last_used.wrapping_add(1);
        }
    }
    // netstack 出站帧 → tx 队列。
    let mut buf = [0u8; PKT_BUF];
    let mut n = 0;
    while n < 32 {
        let Some(len) = rings.tx.pop(&mut buf) else { break };
        if !tx_submit(d, &buf[..len]) {
            break;
        }
        n += 1;
    }
    // netstack demux 记录 → 内核 socket 层。
    drain_res(rings);
    // MSI-X: 读 ISR 清除设备中断状态（否则不会再触发）。
    if d.irq >= 0 && d.isr != 0 {
        unsafe { core::ptr::read_volatile(d.isr as *const u8) };
    }
}

fn klog(msg: &str) {
    unsafe { libsystem::api::udrv_dbg_print(msg.as_ptr(), msg.len() as u32) };
}

fn main() {
    if !libservice::require("netdrv") {
        std::process::exit(1);
    }
    let klog_msg = format!("[netdrv] service started uid={}\n", unsafe { libc::geteuid() });
    klog(&klog_msg);

    let mut slot = -1i64;
    let mut rings: Option<Rings> = None;
    let mut dev: Option<Dev> = None;
    let mut last_hb = 0u64;
    let mut last_probe = 0u64;
    let mut announced_absent = false;
    let mut irq_seen = false;

    loop {
        if dev.is_none() {
            // 热插拔检查每秒一次。绝不能每个循环（5ms）都重扫：`init()` 要
            // 走 `PCI_INFO` 的全总线扫描（8k+ 次 CF8/CFC），既白烧一个核，
            // 又会和别的进程的 BAR 探测抢同一对全局端口。虽然内核给配置
            // 访问加了锁（PCI_CFG_LOCK），但减少无意义的扫描仍然是必须的。
            let now = now_ms();
            if now.wrapping_sub(last_probe) >= 1000 {
                last_probe = now;
                if let Some(d) = init() {
                    let mac = d.mac;
                    let irq = d.irq;
                    match create_rings(mac) {
                        Some(r) => {
                            rings = Some(r);
                            dev = Some(d);
                            let s = unsafe {
                                driver_register(b"net0\0".as_ptr() as *const libc::c_char, 5)
                            };
                            if s >= 0 {
                                slot = s as i64;
                                unsafe { driver_set_state(s as u32, 2 /* Ready */) };
                            }
                            klog(&format!(
                                "[netdrv] ready mac={:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x} irq={}\n",
                                mac[0], mac[1], mac[2], mac[3], mac[4], mac[5], irq
                            ));
                            last_hb = now_ms();
                        }
                        None => {
                            klog("[netdrv] ring creation failed\n");
                            dev = None;
                        }
                    }
                } else {
                    if !announced_absent {
                        announced_absent = true;
                        FIRST_ATTEMPT.store(false, core::sync::atomic::Ordering::Relaxed);
                        klog("[netdrv] no virtio-net device\n");
                    }
                    // 无 NIC 也建环：loopback 的反射在 netstack，需要 net0-req/
                    // net0-res 才能工作（N2）；MAC 全零不影响回环与 demux。
                    if rings.is_none() {
                        rings = create_rings([0; 6]);
                    }
                }
            }
        }

        match (dev.as_mut(), rings.as_ref()) {
            (Some(d), Some(r)) => {
                drain(d, r);
                let t = now_ms();
                if t.wrapping_sub(last_hb) >= 1000 {
                    last_hb = t;
                    if slot >= 0 {
                        unsafe { driver_heartbeat(slot as u32) };
                    }
                }
                if d.irq >= 0 {
                    let mut ev = [0u8; 1];
                    let n = unsafe {
                        libsystem::api::port_recv_timeout(
                            d.irq_port,
                            ev.as_mut_ptr(),
                            1,
                            core::ptr::null_mut(),
                            0,
                            2000,
                        )
                    };
                    if n >= 1 && !irq_seen {
                        irq_seen = true;
                        klog("[netdrv] irq port event path active\n");
                    }
                } else {
                    sleep_ms(5);
                }
            }
            (None, Some(r)) => {
                drain_res(r);
                sleep_ms(5);
            }
            _ => sleep_ms(1000),
        }
    }
}
