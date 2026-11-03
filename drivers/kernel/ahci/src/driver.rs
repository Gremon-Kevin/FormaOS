//! Minimal AHCI SATA driver used by the root block device.
//!
//! The driver uses legacy PCI configuration space and polling DMA.  It does
//! not depend on ATA PIO or IRQ delivery during early boot.

//! AHCI is the generic block-device driver for the root disk; it stays
//! available when RedoxFS is replaced by another file system.

//! kmod 形态：内核服务全部经 `ksupport::`（KmodApi 函数表转发），
//! 除 use 行与尾部中断注册附加段外与内核树版本逐行同源。

use ksupport::io::{inb, inl, outb, outl};
use ksupport::pmm;
use ksupport::sync::SpinLock;
use ksupport::vmm;

const PCI_ADDR: u16 = 0xCF8;
const PCI_DATA: u16 = 0xCFC;
const HBA_GHC: usize = 0x04;
const HBA_CAP: usize = 0x00;
const HBA_CAP2: usize = 0x24;
const HBA_IS: usize = 0x08;
const HBA_PI: usize = 0x0C;
const HBA_PORT: usize = 0x100;
const PORT_SIZE: usize = 0x80;
const PX_CLB: usize = 0x00;
const PX_FB: usize = 0x08;
const PX_CMD: usize = 0x18;
const PX_TFD: usize = 0x20;
const PX_SSTS: usize = 0x28;
const PX_SCTL: usize = 0x2C;
const PX_SERR: usize = 0x30;
const PX_IS: usize = 0x10;
const PX_IE: usize = 0x14;
const PX_CI: usize = 0x38;
const PX_SACT: usize = 0x34;
const PX_IS_TFES: u32 = 1 << 30;
const GHC_AE: u32 = 1 << 31;
const GHC_IE: u32 = 1 << 1;
const CMD_ST: u32 = 1;
const CMD_FRE: u32 = 1 << 4;
const CMD_FR: u32 = 1 << 14;
const CMD_CR: u32 = 1 << 15;
const SATA_SIG: u32 = 0x0000_0101;
/// 根卷的分区起始偏移已移交 redoxfs_disk 层(FormaDisk.lba_base):
/// AHCI 驱动现在面向整盘(LBA=0 起),多盘靠 disk 索引选择端口。
/// 系统盘为 GPT:boot 后 parse_root_gpt() 从分区表解析真实起始 LBA;
/// 无 GPT 的旧镜像沿用历史约定 1024。
static ROOT_PARTITION_LBA: core::sync::atomic::AtomicU64 =
    core::sync::atomic::AtomicU64::new(1024);

pub fn root_partition_lba() -> u64 {
    ROOT_PARTITION_LBA.load(core::sync::atomic::Ordering::Acquire)
}

/// 解析系统盘(盘 0)的 GPT:LBA1 "EFI PART" 头 → 首个非空分区项起始
/// LBA。我们不用 MBR(系统盘无保护 MBR,LBA0 留空);无表/解析失败
/// 保持 1024 历史约定。须在 AHCI init 完成后调用(read_sectors 走
/// 轮询路径,不持 AHCI 锁)。
pub fn parse_root_gpt() {
    use core::sync::atomic::Ordering;
    let mut hdr = [0u8; 512];
    if read_sectors(0, 1, 1, &mut hdr).is_err() {
        return;
    }
    if &hdr[0..8] != b"EFI PART" {
        return;
    }
    let pe_lba = u64::from_le_bytes([
        hdr[72], hdr[73], hdr[74], hdr[75], hdr[76], hdr[77], hdr[78], hdr[79],
    ]);
    let count = u32::from_le_bytes([hdr[80], hdr[81], hdr[82], hdr[83]]) as usize;
    let esz = u32::from_le_bytes([hdr[84], hdr[85], hdr[86], hdr[87]]) as usize;
    if pe_lba == 0 || esz < 128 || count == 0 || esz * count > 512 * 32 {
        return;
    }
    let sectors = esz * count / 512 + 1;
    let mut ents = alloc::vec![0u8; sectors * 512];
    if read_sectors(0, pe_lba, sectors as u16, &mut ents).is_err() {
        return;
    }
    for i in 0..count {
        let off = i * esz;
        if ents[off..off + 16].iter().any(|&b| b != 0) {
            let first = u64::from_le_bytes([
                ents[off + 32],
                ents[off + 33],
                ents[off + 34],
                ents[off + 35],
                ents[off + 36],
                ents[off + 37],
                ents[off + 38],
                ents[off + 39],
            ]);
            if first > 0 {
                ROOT_PARTITION_LBA.store(first, Ordering::Release);
                ksupport::idt::serial_hex_line("[GPT] root partition lba=", first);
            }
            return;
        }
    }
}
/// 多盘上限(q35 ich9-ahci 6 端口,测试场景根盘+数据盘足够)。
const MAX_AHCI_DISKS: usize = 4;
const PCI_COMMAND: u8 = 0x04;
const PCI_INTERRUPT_LINE: u8 = 0x3C;
const PCI_CAPABILITY_LIST: u8 = 0x34;
const PCI_STATUS: u8 = 0x06;
const PCI_STATUS_CAP_LIST: u32 = 1 << 4;
const PCI_COMMAND_MEMORY: u32 = 1 << 1;
const PCI_COMMAND_BUS_MASTER: u32 = 1 << 2;
const PCI_COMMAND_INTERRUPT_DISABLE: u32 = 1 << 10;
const PCI_CAP_ID_MSI: u8 = 0x05;
const AHCI_MSI_VECTOR: u8 = 67;
const PIC1_DATA: u16 = 0x21;
const PIC2_DATA: u16 = 0xA1;

#[derive(Clone, Copy)]
struct PciDevice {
    bus: u8,
    dev: u8,
    fun: u8,
    abar: u64,
    irq: u8,
}

#[repr(C)]
struct CmdHeader {
    flags: u16,
    prdtl: u16,
    prdbc: u32,
    ctba: u32,
    ctbau: u32,
    reserved: [u32; 4],
}

#[repr(C)]
struct Prdt {
    dba: u32,
    dbau: u32,
    reserved: u32,
    dbc: u32,
}

#[repr(C)]
struct CmdTable {
    cfis: [u8; 64],
    acmd: [u8; 16],
    reserved: [u8; 48],
    prdt: [Prdt; MAX_PRDT],
}

const MAX_PRDT: usize = 8;
const PRDT_MAX_BYTES: usize = 4 * 1024 * 1024;
const REQUEST_POOL_SIZE: usize = 32;

#[derive(Clone, Copy, PartialEq, Eq)]
enum RequestState {
    Free,
    Pending,
    Submitted,
    Complete,
    Failed,
}

#[derive(Clone, Copy)]
struct Request {
    state: RequestState,
    port: usize,
    lba: u64,
    sectors: u16,
    buffer: *mut u8,
    bytes: usize,
    write: bool,
    slot: u8,
    owner_pid: u32,
    owner_tid: u32,
    retries: u8,
}

impl Request {
    const fn empty() -> Self {
        Self {
            state: RequestState::Free,
            port: 0,
            lba: 0,
            sectors: 0,
            buffer: core::ptr::null_mut(),
            bytes: 0,
            write: false,
            slot: u8::MAX,
            owner_pid: 0,
            owner_tid: 0,
            retries: 0,
        }
    }
}

/// Fixed request storage keeps IRQ completion independent of allocator state.
/// The FIFO is deliberately bounded: callers receive EIO rather than allowing
/// an unbounded queue to consume the kernel heap during filesystem pressure.
struct RequestPool {
    entries: [Request; REQUEST_POOL_SIZE],
    fifo: [u8; REQUEST_POOL_SIZE],
    head: usize,
    len: usize,
}

impl RequestPool {
    const fn new() -> Self {
        Self {
            entries: [Request::empty(); REQUEST_POOL_SIZE],
            fifo: [0; REQUEST_POOL_SIZE],
            head: 0,
            len: 0,
        }
    }

    fn enqueue(&mut self, request: Request) -> Option<usize> {
        if self.len == REQUEST_POOL_SIZE {
            return None;
        }
        let index = self.entries.iter().position(|entry| entry.state == RequestState::Free)?;
        self.entries[index] = request;
        self.entries[index].state = RequestState::Pending;
        let tail = (self.head + self.len) % REQUEST_POOL_SIZE;
        self.fifo[tail] = index as u8;
        self.len += 1;
        Some(index)
    }

    fn dequeue(&mut self) -> Option<usize> {
        if self.len == 0 {
            return None;
        }
        let index = self.fifo[self.head] as usize;
        self.head = (self.head + 1) % REQUEST_POOL_SIZE;
        self.len -= 1;
        (self.entries[index].state == RequestState::Pending).then_some(index)
    }

    fn release(&mut self, index: usize) {
        if index < REQUEST_POOL_SIZE {
            self.entries[index] = Request::empty();
        }
    }

    /// 把已分配但已出队的索引压回队首(读失败重试路径)。存量修复:此前
    /// 重试只把 state 置回 Pending,但 fifo 项在首次提交时已 dequeue,
    /// 泵只走 fifo → 重试请求永不被重新提交,5 秒停摆后 EIO,重试形同虚设。
    fn requeue_front(&mut self, index: usize) -> bool {
        if self.len == REQUEST_POOL_SIZE || index >= REQUEST_POOL_SIZE {
            return false;
        }
        self.head = (self.head + REQUEST_POOL_SIZE - 1) % REQUEST_POOL_SIZE;
        self.fifo[self.head] = index as u8;
        self.len += 1;
        true
    }
}

/// 每端口持久状态(P1 多盘):命令表/FB 内存的分配与容量在 IDENT 时确定。
#[derive(Clone, Copy)]
struct PortCtx {
    present: bool,
    index: usize,
    clb: pmm::PhysAddr,
    fb: pmm::PhysAddr,
    ctba: pmm::PhysAddr,
    sectors: u64,
    active_slots: u32,
    complete_slots: u32,
    failed_slots: u32,
}

impl PortCtx {
    const fn absent() -> Self {
        PortCtx {
            present: false,
            index: 0,
            clb: 0,
            fb: 0,
            ctba: 0,
            sectors: 0,
            active_slots: 0,
            complete_slots: 0,
            failed_slots: 0,
        }
    }
}

struct Controller {
    hba: *mut u8,
    /// 已枚举端口(并发:每端口独立命令引擎/槽位掩码,请求携带目标端口)。
    ports: [PortCtx; MAX_AHCI_DISKS],
    disk_count: usize,
    pci: PciDevice,
    /// Controller capabilities captured during initialization.  The worker
    /// must not depend on mutable MMIO capability registers while submitting.
    cap: u32,
    cap2: u32,
    slots: u8,
    ncq: bool,
    msi: bool,
    requests: RequestPool,
}

unsafe impl Send for Controller {}

#[inline]
fn port_ctx(controller: &Controller, port_idx: usize) -> &PortCtx {
    &controller.ports[port_idx]
}

#[inline]
fn port_ctx_mut(controller: &mut Controller, port_idx: usize) -> &mut PortCtx {
    &mut controller.ports[port_idx]
}

#[inline]
unsafe fn port_base_at(controller: &Controller, port_idx: usize) -> *mut u8 {
    controller
        .hba
        .add(HBA_PORT + controller.ports[port_idx].index * PORT_SIZE)
}

static AHCI: SpinLock<Option<Controller>> = SpinLock::new(None);
static WORK_ITEM: SpinLock<Option<usize>> = SpinLock::new(None);
static WORK_RESULT: SpinLock<bool> = SpinLock::new(false);

#[inline]
unsafe fn read32(base: *mut u8, offset: usize) -> u32 {
    core::ptr::read_volatile(base.add(offset).cast())
}
#[inline]
unsafe fn write32(base: *mut u8, offset: usize, value: u32) {
    core::ptr::write_volatile(base.add(offset).cast(), value);
}

fn pci_read(bus: u8, dev: u8, fun: u8, offset: u8) -> u32 {
    let address = 0x8000_0000u32
        | ((bus as u32) << 16)
        | ((dev as u32) << 11)
        | ((fun as u32) << 8)
        | (offset as u32 & 0xFC);
    unsafe {
        outl(PCI_ADDR, address);
        inl(PCI_DATA)
    }
}

fn pci_write(bus: u8, dev: u8, fun: u8, offset: u8, value: u32) {
    let address = 0x8000_0000u32
        | ((bus as u32) << 16)
        | ((dev as u32) << 11)
        | ((fun as u32) << 8)
        | (offset as u32 & 0xFC);
    unsafe {
        outl(PCI_ADDR, address);
        outl(PCI_DATA, value);
    }
}

fn find_hba() -> Option<PciDevice> {
    for bus in 0..=255 {
        for dev in 0..32 {
            let id = pci_read(bus, dev, 0, 0);
            if id == u32::MAX {
                continue;
            }
            let class = pci_read(bus, dev, 0, 8);
            if (class >> 8) & 0x00FF_FFFF != 0x01_06_01 {
                continue;
            }
            let bar = pci_read(bus, dev, 0, 0x24);
            if bar & 1 != 0 {
                continue;
            }
            return Some(PciDevice {
                bus,
                dev,
                fun: 0,
                abar: (bar & !0xF) as u64,
                irq: (pci_read(bus, dev, 0, PCI_INTERRUPT_LINE) & 0xFF) as u8,
            });
        }
    }
    None
}

fn find_msi(device: PciDevice) -> Option<u8> {
    // PCI_STATUS(0x06)非 4 对齐:pci_read dword 取整到 0x04,CAP_LIST(bit4)
    // 落在返回值 bit20——按 bit4 测恒为假,MSI 从未启用(一直 INTx 兜底)。
    if pci_read(device.bus, device.dev, device.fun, PCI_STATUS) & (PCI_STATUS_CAP_LIST << 16) == 0 {
        return None;
    }
    let mut offset = (pci_read(device.bus, device.dev, device.fun, PCI_CAPABILITY_LIST) & 0xFF) as u8;
    for _ in 0..48 {
        if offset < 0x40 || offset & 3 != 0 {
            return None;
        }
        let cap = pci_read(device.bus, device.dev, device.fun, offset);
        if (cap & 0xFF) as u8 == PCI_CAP_ID_MSI {
            return Some(offset);
        }
        offset = ((cap >> 8) & 0xFF) as u8;
        if offset == 0 {
            return None;
        }
    }
    None
}

fn enable_msi(device: PciDevice) -> bool {
    let Some(offset) = find_msi(device) else { return false; };
    let cap = pci_read(device.bus, device.dev, device.fun, offset);
    let control = (cap >> 16) as u16;
    let is_64bit = control & (1 << 7) != 0;
    let apic_id = ksupport::apic::lapic_id() as u32;
    let address = 0xFEE0_0000u32 | (apic_id << 12);
    pci_write(device.bus, device.dev, device.fun, offset.wrapping_add(4), address);
    if is_64bit {
        pci_write(device.bus, device.dev, device.fun, offset.wrapping_add(8), 0);
    }
    let data_offset = if is_64bit { offset.wrapping_add(12) } else { offset.wrapping_add(8) };
    let old_data = pci_read(device.bus, device.dev, device.fun, data_offset);
    pci_write(device.bus, device.dev, device.fun, data_offset, (old_data & !0xFFFF) | AHCI_MSI_VECTOR as u32);
    pci_write(device.bus, device.dev, device.fun, offset, cap | (1 << 16));
    true
}

unsafe fn unmask_pic_irq(irq: u8) {
    if irq >= 16 { return; }
    let port = if irq < 8 { PIC1_DATA } else { PIC2_DATA };
    let bit = if irq < 8 { 1u8 << irq } else { 1u8 << (irq - 8) };
    outb(port, inb(port) & !bit);
}



unsafe fn wait_clear(port: *mut u8, mask: u32) -> bool {
    // Port-engine startup (PxCR clearing after ST) can take a while under
    // TCG. 50M spins is well past the worst case without blocking runtime
    // I/O, which only waits on PxCI/PxSACT via `wait_for_slot`/interrupts.
    for _ in 0..50_000_000u32 {
        if read32(port, PX_CMD) & mask == 0 {
            return true;
        }
        core::hint::spin_loop();
    }
    false
}

/// Reset a failed port without touching request ownership. The caller decides
/// whether retry is safe: reads may be replayed once, writes must surface an
/// error because a device can have accepted the data before reporting TFES.
unsafe fn recover_port(controller: &mut Controller, port_idx: usize) -> bool {
    let port = port_base_at(controller, port_idx);
    let command = read32(port, PX_CMD);
    write32(port, PX_CMD, command & !(CMD_ST | CMD_FRE));
    if !wait_clear(port, CMD_CR | CMD_FR) {
        return false;
    }

    write32(port, PX_SERR, u32::MAX);
    write32(port, PX_IS, u32::MAX);
    write32(controller.hba, HBA_IS, 1u32 << controller.ports[port_idx].index);
    write32(port, PX_CLB, controller.ports[port_idx].clb as u32);
    write32(port, PX_CLB + 4, (controller.ports[port_idx].clb >> 32) as u32);
    write32(port, PX_FB, controller.ports[port_idx].fb as u32);
    write32(port, PX_FB + 4, (controller.ports[port_idx].fb >> 32) as u32);
    write32(port, PX_CMD, (command & !(CMD_ST | CMD_FRE)) | CMD_FRE | CMD_ST);
    true
}

/// Translate only kernel mappings that are explicitly safe for bus-master DMA.
/// User mappings and arbitrary kernel virtual addresses must never be handed
/// to AHCI: a stale or non-linear translation would let the device overwrite
/// unrelated physical memory.
#[inline]
fn kernel_dma_phys(address: u64) -> Option<u64> {
    if address >= vmm::PHYS_MAP_BASE {
        Some(address - vmm::PHYS_MAP_BASE)
    } else if address < vmm::BOOTSTRAP_IDENTITY_LIMIT {
        Some(address)
    } else {
        None
    }
}

/// Build a PRDT by walking kernel virtual pages. Adjacent physical pages are
/// merged, which permits transfers larger than eight 4 KiB pages while still
/// keeping the hardware table bounded.
unsafe fn build_prdt(table: *mut CmdTable, buffer: *mut u8, bytes: usize) -> Option<u16> {
    if bytes == 0 || bytes > MAX_PRDT * PRDT_MAX_BYTES {
        return None;
    }

    let mut address = buffer as u64;
    let mut remaining = bytes;
    let mut entries = 0usize;
    let mut previous_end = 0u64;
    while remaining != 0 {
        let phys = kernel_dma_phys(address)?;
        let page_bytes = (4096usize - (address as usize & 4095)).min(remaining);

        if entries != 0 && previous_end == phys {
            let previous = &mut (*table).prdt[entries - 1];
            let previous_bytes = (previous.dbc & 0x003f_ffff) as usize + 1;
            if previous_bytes + page_bytes <= PRDT_MAX_BYTES {
                previous.dbc = (previous_bytes + page_bytes - 1) as u32;
                previous_end = phys.checked_add(page_bytes as u64)?;
                address = address.checked_add(page_bytes as u64)?;
                remaining -= page_bytes;
                continue;
            }
        }

        if entries == MAX_PRDT {
            return None;
        }
        let entry = &mut (*table).prdt[entries];
        entry.dba = phys as u32;
        entry.dbau = (phys >> 32) as u32;
        entry.reserved = 0;
        entry.dbc = (page_bytes - 1) as u32;
        previous_end = phys.checked_add(page_bytes as u64)?;
        entries += 1;
        address = address.checked_add(page_bytes as u64)?;
        remaining -= page_bytes;
    }

    (*table).prdt[entries - 1].dbc |= 1 << 31;
    Some(entries as u16)
}

/// Submit one command and return immediately with its hardware slot.  This is
/// intentionally separate from completion handling: callers that cannot
/// sleep (early IDENTIFY) use `wait_for_slot`, while the runtime worker will
/// leave the request owned by the IRQ path.
unsafe fn submit_command(
    controller: &mut Controller,
    port_idx: usize,
    command: u8,
    lba: u64,
    sectors: u16,
    buffer: *mut u8,
    bytes: usize,
    write: bool,
) -> Result<u8, ()> {
    if bytes == 0 || bytes > MAX_PRDT * PRDT_MAX_BYTES {
        return Err(());
    }
    let port = port_base_at(controller, port_idx);
    if read32(port, PX_TFD) & 0x88 != 0 {
        ksupport::idt::serial_hex_line("[AHCI] tfd busy/err=", read32(port, PX_TFD) as u64);
        return Err(());
    }
    let active = read32(port, PX_CI) | read32(port, PX_SACT);
    let Some(slot) = (0..controller.slots as usize).find(|slot| active & (1 << slot) == 0) else {
        ksupport::idt::serial_line("[AHCI] no slot");
        return Err(());
    };
    let header = (vmm::phys_win(controller.ports[port_idx].clb) as *mut CmdHeader).add(slot);
    let table_phys = controller.ports[port_idx].ctba + (slot as u64) * 4096;
    let table = vmm::phys_win(table_phys) as *mut CmdTable;
    core::ptr::write_bytes(table.cast::<u8>(), 0, 4096);
    // DW0: CFL=5 (20-byte H2D register FIS); bit6 is the W (host→device
    // data direction) bit and must be set only for data-out commands.
    // There is no per-command "interrupt on completion" bit — completion
    // interrupts are gated by PxIE.DS at the port level. Setting W on
    // device→host commands made QEMU consume the PRDT as a write and
    // never populate the buffer (IDENTIFY read garbage forever).
    (*header).flags = if write { 5 | (1 << 6) } else { 5 };
    (*header).prdtl = 0;
    (*header).prdbc = 0;
    (*header).ctba = table_phys as u32;
    (*header).ctbau = (table_phys >> 32) as u32;
    (*table).cfis[0] = 0x27;
    (*table).cfis[1] = 1 << 7;
    (*table).cfis[2] = command;
    (*table).cfis[4] = lba as u8;
    (*table).cfis[5] = (lba >> 8) as u8;
    (*table).cfis[6] = (lba >> 16) as u8;
    (*table).cfis[7] = 1 << 6 | ((lba >> 24) as u8 & 0x0F);
    (*table).cfis[8] = (lba >> 32) as u8;
    (*table).cfis[9] = (lba >> 40) as u8;
    let ncq = command == 0x60 || command == 0x61;
    if ncq {
        // FPDMA QUEUED carries the sector count in Features and the command
        // tag in Count[7:3], not in the DMA EXT Count register pair.
        (*table).cfis[3] = sectors as u8;
        (*table).cfis[11] = (sectors >> 8) as u8;
        (*table).cfis[12] = (slot as u8) << 3;
    } else {
        (*table).cfis[12] = sectors as u8;
        (*table).cfis[13] = (sectors >> 8) as u8;
    }
    (*header).prdtl = match build_prdt(table, buffer, bytes) {
        Some(entries) => entries,
        None => { ksupport::idt::serial_line("[AHCI] prdt fail"); return Err(()); }
    };
    // AHCI leaves completed/error state latched in PxIS. Clear it before
    // issuing a command, then require both PxCI completion and a clean task
    // file status. Treating a cleared PxCI bit alone as success caused the
    // RedoxFS mount to succeed while later file reads silently used failed
    // DMA transfers.
    write32(port, PX_IS, u32::MAX);
    write32(port, PX_SERR, u32::MAX);
    let slot_bit = 1u32 << slot;
    controller.ports[port_idx].active_slots |= slot_bit;
    write32(port, PX_CI, read32(port, PX_CI) | (1 << slot));
    Ok(slot as u8)
}

/// Bootstrap-only completion wait. Runtime I/O must not call this while the
/// AHCI lock is held; the worker will instead sleep until `handle_interrupt`
/// marks the request complete.
unsafe fn wait_for_slot(
    controller: &mut Controller,
    port_idx: usize,
    slot: u8,
    command: u8,
    lba: u64,
) -> Result<(), ()> {
    let port = port_base_at(controller, port_idx);
    let slot_bit = 1u32 << slot;
    for _ in 0..2_000_000u32 {
        if read32(port, PX_CI) & slot_bit == 0 && read32(port, PX_SACT) & slot_bit == 0 {
            let interrupt_status = read32(port, PX_IS);
            let task_file = read32(port, PX_TFD);
            let ok = interrupt_status & PX_IS_TFES == 0 && task_file & 0x89 == 0;
            controller.ports[port_idx].active_slots &= !slot_bit;
            controller.ports[port_idx].complete_slots |= slot_bit;
            if !ok {
                controller.ports[port_idx].failed_slots |= slot_bit;
            }
            if !ok {
                ksupport::idt::serial_hex_line("[AHCI] command=", command as u64);
                ksupport::idt::serial_hex_line("[AHCI] lba=", lba);
                ksupport::idt::serial_hex_line("[AHCI] is=", interrupt_status as u64);
                ksupport::idt::serial_hex_line("[AHCI] tfd=", task_file as u64);
            }
            return ok.then_some(()).ok_or(());
        }
        core::hint::spin_loop();
    }
    ksupport::idt::serial_hex_line("[AHCI] timeout command=", command as u64);
    ksupport::idt::serial_hex_line("[AHCI] timeout lba=", lba);
    ksupport::idt::serial_hex_line("[AHCI] timeout ci=", read32(port, PX_CI) as u64);
    ksupport::idt::serial_hex_line("[AHCI] timeout is=", read32(port, PX_IS) as u64);
    controller.ports[port_idx].active_slots &= !(1u32 << slot);
    controller.ports[port_idx].failed_slots |= 1u32 << slot;
    // 超时:设备的 DMA 可能仍在飞行、仍指向调用方缓冲。返回错误前先
    // 静默端口(清 CMD_ST/FRE 并等 CR/FR 归零),否则调用方释放/复用
    // 该缓冲后设备仍会往里写。
    if !recover_port(controller, port_idx) {
        ksupport::idt::serial_line("[AHCI] timeout recover failed");
    }
    Err(())
}

unsafe fn issue_and_wait(
    controller: &mut Controller,
    port_idx: usize,
    command: u8,
    lba: u64,
    sectors: u16,
    buffer: *mut u8,
    bytes: usize,
    write: bool,
) -> Result<u8, ()> {
    let slot = submit_command(controller, port_idx, command, lba, sectors, buffer, bytes, write)?;
    wait_for_slot(controller, port_idx, slot, command, lba)?;
    Ok(slot)
}

unsafe fn issue_request(controller: &mut Controller, request: Request) -> Result<u8, ()> {
    // The synchronous compatibility path deliberately uses DMA EXT. FPDMA
    // QUEUED is activated only after the worker can retain multiple slots.
    let command = if request.write { 0x35 } else { 0x25 };
    let first = issue_and_wait(
        controller,
        request.port,
        command,
        request.lba,
        request.sectors,
        request.buffer,
        request.bytes,
        request.write,
    );
    match first {
        Ok(slot) => Ok(slot),
        Err(()) if !request.write && recover_port(controller, request.port) => issue_and_wait(
            controller,
            request.port,
            command,
            request.lba,
            request.sectors,
            request.buffer,
            request.bytes,
            request.write,
        ),
        Err(()) => Err(()),
    }
}

pub fn init() -> Result<(), ()> {
    let Some(pci) = find_hba() else {
        ksupport::idt::serial_line("[AHCI] no hba");
        return Err(());
    };
    let command = pci_read(pci.bus, pci.dev, pci.fun, PCI_COMMAND);
    pci_write(
        pci.bus,
        pci.dev,
        pci.fun,
        PCI_COMMAND,
        (command | PCI_COMMAND_MEMORY | PCI_COMMAND_BUS_MASTER)
            & !PCI_COMMAND_INTERRUPT_DISABLE,
    );
    let hba = vmm::map_mmio_2m(pci.abar);
    unsafe {
        write32(hba, HBA_GHC, read32(hba, HBA_GHC) | GHC_AE | GHC_IE);
        let implemented = read32(hba, HBA_PI);
        // P1 多盘:枚举所有 link-up 且 IDENT 成功的端口,每端口一份命令表。
        // 磁盘序号 = 枚举顺序(disk 0 = 根盘)。
        let cap0 = read32(hba, HBA_CAP);
        let mut controller = Controller {
            hba,
            ports: [PortCtx::absent(); MAX_AHCI_DISKS],
            disk_count: 0,
            pci,
            cap: cap0,
            cap2: read32(hba, HBA_CAP2),
            slots: ((cap0 & 0x1F) + 1).min(32) as u8,
            ncq: cap0 & (1 << 30) != 0,
            msi: false,
            requests: RequestPool::new(),
        };
        let mut identify = match pmm::alloc_kind(pmm::FrameKindTag::Below, 1u64 << 32, 0) {
            Some(f) => f,
            None => { ksupport::idt::serial_line("[AHCI] no ident"); return Err(()); }
        };
        ksupport::idt::serial_line("[AHCI] ident begin");
        // The IDENTIFY buffer must be read through the forced sparse
        // mapping: phys_win() shortcuts to the identity VA for frames
        // below 1 GiB, and on single-CPU boots that identity view can
        // alias a different physical page (QEMU's DMA lands in real RAM
        // — prdbc=512 — while the identity read returns zeros, which
        // fails the whole root mount). phys_win_high() builds and
        // invalidates the high-half mapping explicitly.
        let buf_virt = vmm::phys_win_high(identify);
        for port_index in 0..32 {
            if controller.disk_count >= MAX_AHCI_DISKS {
                break;
            }
            if implemented & (1 << port_index) == 0 {
                continue;
            }
            let port = hba.add(HBA_PORT + port_index * PORT_SIZE);
            let ssts = read32(port, PX_SSTS);
            if ssts & 0x0F != 3 || (ssts >> 8) & 0x0F != 1 || read32(port, 0x24) != SATA_SIG {
                continue;
            }
            write32(port, PX_CMD, read32(port, PX_CMD) & !(CMD_ST | CMD_FRE));
            if !wait_clear(port, CMD_CR | CMD_FR) {
                continue;
            }
            // Standard AHCI port bring-up: COMRESET while the engine is
            // stopped, then wait for the link to re-establish. Skipping this
            // relied on whatever state the emulated firmware happened to
            // leave the port in; QEMU ICH9 boots where the device state
            // machine had not settled completed IDENTIFY "successfully"
            // without ever DMA-ing the data (zero-filled buffer).
            let sctl = read32(port, PX_SCTL);
            write32(port, PX_SCTL, (sctl & !0xF) | 1); // DET=1: COMRESET
            for _ in 0..1_000_000u32 {
                core::hint::spin_loop();
            }
            write32(port, PX_SCTL, read32(port, PX_SCTL) & !0xF); // DET=0
            write32(port, PX_SERR, u32::MAX);
            let mut link_up = false;
            for _ in 0..5_000_000u32 {
                let ssts = read32(port, PX_SSTS);
                if ssts & 0xF == 3 && (ssts >> 8) & 0xF == 1 {
                    link_up = true;
                    break;
                }
                core::hint::spin_loop();
            }
            if !link_up {
                ksupport::idt::serial_line("[AHCI] comreset link down");
                continue;
            }
            let clb = match pmm::alloc_kind(pmm::FrameKindTag::Below, 1u64 << 32, 0) {
                Some(f) => f,
                None => { ksupport::idt::serial_line("[AHCI] no clb"); return Err(()); }
            };
            let fb = match pmm::alloc_kind(pmm::FrameKindTag::Below, 1u64 << 32, 0) {
                Some(f) => f,
                None => { ksupport::idt::serial_line("[AHCI] no fb"); return Err(()); }
            };
            // Each command slot needs an independent 4 KiB command table.
            // The controller advertises at most 32 slots, and all tables must
            // remain below 4 GiB for legacy AHCI implementations.
            let ctba = match pmm::alloc_kind(pmm::FrameKindTag::ContigBelow, 32 as u64, 1u64 << 32) {
                Some(f) => f,
                None => { ksupport::idt::serial_line("[AHCI] no ctba"); return Err(()); }
            };
            core::ptr::write_bytes(vmm::phys_win(clb), 0, 4096);
            core::ptr::write_bytes(vmm::phys_win(fb), 0, 4096);
            core::ptr::write_bytes(vmm::phys_win(ctba), 0, 32 * 4096);
            write32(port, PX_CLB, clb as u32);
            write32(port, PX_CLB + 4, (clb >> 32) as u32);
            write32(port, PX_FB, fb as u32);
            write32(port, PX_FB + 4, (fb >> 32) as u32);
            // GHC.IE only gates HBA delivery. Enable the port-level causes as
            // well; without PxIE a runtime request can complete in hardware
            // while its waiter never receives IRQ11/MSI.
            write32(port, PX_IE, u32::MAX);
            write32(port, PX_CMD, read32(port, PX_CMD) | CMD_FRE | CMD_ST);
            let di = controller.disk_count;
            controller.ports[di] = PortCtx {
                present: true,
                index: port_index,
                clb,
                fb,
                ctba,
                sectors: 0,
                active_slots: 0,
                complete_slots: 0,
                failed_slots: 0,
            };
            let mut ident_ok = false;
            for attempt in 0..3u32 {
                let issued = issue_and_wait(&mut controller, di, 0xEC, 0, 0, buf_virt, 512, false);
                let sectors = if issued.is_ok() {
                    let words = core::slice::from_raw_parts(buf_virt as *const u16, 256);
                    (words[100] as u64)
                        | ((words[101] as u64) << 16)
                        | ((words[102] as u64) << 32)
                        | ((words[103] as u64) << 48)
                } else {
                    0
                };
                if issued.is_ok() && sectors > 0 {
                    controller.ports[di].sectors = sectors;
                    ident_ok = true;
                    break;
                }
                if attempt + 1 < 3 {
                    ksupport::idt::serial_hex_line("[AHCI] ident retry sectors=", sectors);
                    if !recover_port(&mut controller, di) {
                        break;
                    }
                }
            }
            if ident_ok {
                ksupport::idt::serial_hex_line("[AHCI] disk sectors=", controller.ports[di].sectors);
                controller.disk_count += 1;
            } else {
                // 枚举容错:IDENT 失败的端口跳过,不失败整个 init。
                ksupport::idt::serial_hex_line("[AHCI] port ident failed, skipped=", port_index as u64);
                controller.ports[di] = PortCtx::absent();
            }
            // identify 缓冲复用:本端口 IDENT 已完成,重置内容供下一端口。
            if controller.disk_count < MAX_AHCI_DISKS {
                core::ptr::write_bytes(buf_virt as *mut u8, 0, 512);
            }
        }
        if controller.disk_count == 0 {
            pmm::free_frame(identify);
            return Err(());
        }
        pmm::free_frame(identify);
        controller.msi = enable_msi(pci);
        if !controller.msi {
            INTX_LINE.store(pci.irq, core::sync::atomic::Ordering::Relaxed);
            unmask_pic_irq(pci.irq);
        }
        *AHCI.lock() = Some(controller);
        Ok(())
    }
}

/// Acknowledge AHCI completion for every submitted slot.  Updates request
/// state and collects owner (pid, tid) pairs; callers are woken after the
/// AHCI lock is released so the scheduler can observe the state change.
pub fn handle_interrupt() {
    // Up to REQUEST_POOL_SIZE threads can complete in a single interrupt.
    let mut wake_list: [(u32, u32); REQUEST_POOL_SIZE] = [(0, 0); REQUEST_POOL_SIZE];
    let mut wake_count = 0usize;

    {
        let mut guard = AHCI.lock();
        let Some(controller) = guard.as_mut() else { return; };
        unsafe {
            let controller_is = read32(controller.hba, HBA_IS);
            for di in 0..controller.disk_count {
                let port_bit = 1u32 << controller.ports[di].index;
                if controller_is & port_bit == 0 && controller.ports[di].active_slots == 0 {
                    continue;
                }
                let port = port_base_at(controller, di);
                let status = read32(port, PX_IS);
                let active = read32(port, PX_CI) | read32(port, PX_SACT);
                let complete = controller.ports[di].active_slots & !active;
                // 槽位无活动但掩码有挂起 = 完成信号被 QEMU/ICH9 吞掉
                // (历史 quiescent fallback):按完成处理。
                if complete == 0 {
                    if controller.ports[di].active_slots != 0
                        && active & controller.ports[di].active_slots == 0
                    {
                        // fallthrough: 视为全部完成,由下方统一状态机处理
                    } else {
                        if status != 0 {
                            write32(port, PX_IS, status);
                            write32(controller.hba, HBA_IS, port_bit);
                        }
                        continue;
                    }
                }
                let failed = if status & PX_IS_TFES != 0 || read32(port, PX_TFD) & 0x89 != 0 {
                    complete
                } else {
                    0
                };
                controller.ports[di].active_slots &= !complete;
                controller.ports[di].complete_slots |= complete;
                controller.ports[di].failed_slots |= failed;
                for request in controller.requests.entries.iter_mut() {
                    if request.state != RequestState::Submitted
                        || request.slot == u8::MAX
                        || request.port != di
                    {
                        continue;
                    }
                    let bit = 1u32 << request.slot;
                    if complete & bit != 0 {
                        request.state = if failed & bit != 0 {
                            RequestState::Failed
                        } else {
                            RequestState::Complete
                        };
                        // Record the owning thread for a post-lock wakeup.
                        if wake_count < REQUEST_POOL_SIZE && request.owner_pid != 0 {
                            wake_list[wake_count] = (request.owner_pid, request.owner_tid);
                            wake_count += 1;
                        }
                    }
                }
                write32(port, PX_IS, status);
                write32(controller.hba, HBA_IS, port_bit);
            }
        }
    } // AHCI lock released here

    // Wake blocked threads now that the AHCI lock is no longer held.
    // IRQ 上下文:表锁被本核被打断的持有者占用时,wake_thread 阻塞自旋
    // = 整机死锁——改走 irq_safe 路径(try + sched 延迟环兜底)。
    for i in 0..wake_count {
        let (pid, tid) = wake_list[i];
        ksupport::sched::wake_thread_irq_safe(pid, tid);
    }
}

/// Submit pending requests until all hardware slots are occupied.  This is
/// the only path that rings the AHCI command doorbell; the IRQ handler only
/// observes completion and changes request state.
unsafe fn worker_submit_pending(controller: &mut Controller) {
    loop {
        let Some(index) = controller.requests.dequeue() else { break; };
        let request = controller.requests.entries[index];
        let port_slots = controller.ports[request.port].active_slots.count_ones();
        if port_slots >= controller.slots as u32 {
            // 该端口槽满:请求压回队首(队头阻塞——同端口保序,跨端口
            // 由后续 dequeue 继续泵)。
            controller.requests.requeue_front(index);
            break;
        }
        controller.requests.entries[index].state = RequestState::Submitted;
        // Keep the proven DMA EXT command for the first request.  If a
        // second request is already active on the same port, use the
        // controller's queued command form and make its tag equal to the
        // AHCI slot.
        let queued = controller.ncq && controller.ports[request.port].active_slots != 0;
        let command = if request.write {
            if queued { 0x61 } else { 0x35 }
        } else if queued {
            0x60
        } else {
            0x25
        };
        match submit_command(
            controller,
            request.port,
            command,
            request.lba,
            request.sectors,
            request.buffer,
            request.bytes,
            request.write,
        ) {
            Ok(slot) => controller.requests.entries[index].slot = slot,
            Err(()) => controller.requests.entries[index].state = RequestState::Failed,
        }
    }
}

/// Enqueue a request and let the AHCI worker pump the FIFO.  The returned
/// index remains owned by the caller until completion.
unsafe fn submit_request(controller: &mut Controller, request: Request) -> Option<usize> {
    controller.requests.enqueue(request)
}


/// Wait for an in-flight request to complete using the scheduler.  The calling
/// thread yields via `yield_current` so the CPU is free for other work while
/// the AHCI IRQ is pending.  `handle_interrupt` wakes the thread when the
/// hardware slot completes; the trap-stub boundary then resumes this thread.
///
/// Retry semantics: reads are replayed once after a port reset; writes return
/// EIO immediately on failure.
fn block_until_complete(index: usize, is_write: bool) -> Result<(), ()> {
    // Maximum number of scheduler yields before we declare a timeout and give
    // up.  At 100 Hz and a 20-ms quantum this is 5 seconds of wall time.
    const MAX_YIELDS: usize = 500;
    /// 紧轮询轮数上限。每轮约 64 次 pause + 一次完成核算（几十 µs），
    /// 足以覆盖任何正常命令；超时才落到 HLT 兜底。
    const FAST_POLL_ROUNDS: usize = 2000;

    let mut polled = false;
    let mut fast_polled = false;
    for _ in 0..MAX_YIELDS {
        // Bounded hardware doorbell poll before sleeping. On q35/ICH9 the
        // PCI INTx completion is not delivered (no IOAPIC support yet), so
        // this poll is what actually catches command completion; the HLT
        // below remains as the fallback for slow or IRQ-driven hardware.
        if !polled {
            polled = true;
            let idle = AHCI.lock().as_ref().and_then(|c| {
                let request = c.requests.entries.get(index)?;
                if request.slot == u8::MAX { return None; }
                Some(unsafe {
                    let port = port_base_at(c, request.port);
                    let bit = 1u32 << request.slot;
                    read32(port, PX_CI) & bit == 0 && read32(port, PX_SACT) & bit == 0
                })
            });
            if idle != Some(true) {
                let mut spins: u64 = 0;
                for _ in 0..2_000_000u32 {
                    spins += 1;
                    let done = AHCI.lock().as_ref().and_then(|c| {
                        let request = c.requests.entries.get(index)?;
                        if request.slot == u8::MAX { return None; }
                        Some(unsafe {
                            let port = port_base_at(c, request.port);
                            let bit = 1u32 << request.slot;
                            read32(port, PX_CI) & bit == 0 && read32(port, PX_SACT) & bit == 0
                        })
                    });
                    if done == Some(true) { break; }
                    core::hint::spin_loop();
                }
                // 诊断:门铃自旋超过 64 次才算异常(正常 14-43 次),
                // 记录次数以保留飞行环容量给更有价值的事件。
                if spins >= 64 {
                    ksupport::flight::trace(22, spins);
                }
            }
            // Sample completion after the poll so the state machine below
            // observes the finished request without waiting for an IRQ.
            unsafe { core::arch::asm!("cli", options(nomem, nostack)); }
            handle_interrupt();
            unsafe { core::arch::asm!("sti", options(nomem, nostack)); }
        }
        let state = AHCI
            .lock()
            .as_ref()
            .and_then(|c| c.requests.entries.get(index))
            .map(|r| r.state);

        match state {
            Some(RequestState::Complete) => {
                AHCI.lock().as_mut().map(|c| c.requests.release(index));
                return Ok(());
            }
            Some(RequestState::Failed) | None => {
                let retry = {
                    let mut guard = AHCI.lock();
                    if let Some(controller) = guard.as_mut() {
                        let req_port = controller.requests.entries.get(index).map(|r| r.port);
                        let can_retry = req_port.is_some() && !is_write
                            && controller.requests.entries[index].retries == 0;
                        if let Some(req_port) = req_port {
                            if can_retry {
                                let request = &mut controller.requests.entries[index];
                                request.retries = 1;
                                request.state = RequestState::Pending;
                                let port = req_port;
                                unsafe { recover_port(controller, port); }
                                if controller.requests.requeue_front(index) {
                                    unsafe { worker_submit_pending(controller); }
                                    true
                                } else {
                                    // 队列满:放弃重试,释放槽位。
                                    controller.requests.release(index);
                                    false
                                }
                            } else {
                                // Write failures and exhausted retries: reset
                                // the port so the next command doesn't inherit
                                // the TFES state, then release the slot.
                                unsafe { recover_port(controller, req_port); }
                                controller.requests.release(index);
                                false
                            }
                        } else { false }
                    } else { false }
                };
                if !retry {
                    return Err(());
                }
                // After re-submitting, poll and wait for the IRQ.
                unsafe { core::arch::asm!("cli", options(nomem, nostack)); }
                handle_interrupt();
                unsafe { core::arch::asm!("sti", "hlt", options(nomem, nostack)); }
                handle_interrupt();
            }
            Some(RequestState::Pending | RequestState::Submitted) => {
                // 先紧轮询，只在真的等不到时才 HLT。
                //
                // 原实现直接 `sti; hlt`。命令刚下发时 PxCI 还没置位，第一次
                // 探测"硬件看起来空闲"是假象，handle_interrupt 因 active_slots
                // 与硬件位对不上而标不了完成；于是白睡一次。而 q35/ICH9 的 PCI
                // INTx 不投递，能唤醒 HLT 的只有 100Hz 定时器 —— 每条命令固定
                // 多花约 10ms。
                if !fast_polled {
                    fast_polled = true;
                    for _ in 0..FAST_POLL_ROUNDS {
                        for _ in 0..64 {
                            core::hint::spin_loop();
                        }
                        unsafe {
                            core::arch::asm!("cli", options(nomem, nostack));
                        }
                        handle_interrupt();
                        unsafe {
                            core::arch::asm!("sti", options(nomem, nostack));
                        }
                        let st = AHCI
                            .lock()
                            .as_ref()
                            .and_then(|c| c.requests.entries.get(index))
                            .map(|r| r.state);
                        if matches!(
                            st,
                            Some(RequestState::Complete)
                                | Some(RequestState::Failed)
                                | Some(RequestState::Free)
                                | None
                        ) {
                            break;
                        }
                    }
                    continue;
                }
                // 慢设备兜底：仍然睡到下一次中断（可能只是定时器 tick）。
                unsafe {
                    core::arch::asm!("sti", "hlt", options(nomem, nostack));
                }
                handle_interrupt();
            }
            Some(RequestState::Free) => {
                return Err(());
            }
        }
    }

    // Timeout: clean up the orphaned request and return an error.
    AHCI.lock().as_mut().map(|c| c.requests.release(index));
    Err(())
}

/// 每命令串口面包屑(归因仪器,2026-10-16):运行时 `[ahci]` 与引导期
/// PID 0 `[ahci0]` 各自独立预算,用尽即静默。ms = 命令提交→完成墙内
/// 耗(含 HLT 定时回退等待);与 blkcache [blkc] 联读可分离固定事务
/// 开销与调度/等待成分。


pub fn read_sectors(disk: usize, lba: u64, count: u16, buffer: &mut [u8]) -> Result<(), ()> {
    if count == 0 || buffer.len() < count as usize * 512 {
        return Err(());
    }
    let mut guard = AHCI.lock();
    let controller = guard.as_mut().ok_or(())?;
    if disk >= controller.disk_count {
        return Err(());
    }
    let disk_lba = lba;
    // PID 0 performs the early RedoxFS mount before a schedulable user
    // context exists and with IRQs masked. Keep that bootstrap path polling;
    // runtime callers use the interrupt-backed request queue below.
    if ksupport::sched::current_pid() == 0 {
        let r = unsafe {
            issue_request(
                controller,
                Request {
                    port: disk,
                    lba: disk_lba,
                    sectors: count,
                    buffer: buffer.as_mut_ptr(),
                    bytes: count as usize * 512,
                    write: false,
                    ..Request::empty()
                },
            )
            .map(|_| ())
        };
        drop(guard);
        return r;
    }
    let pid = ksupport::sched::current_pid();
    let tid = ksupport::sched::current_tid();
    let index = unsafe {
        submit_request(controller, Request {
            state: RequestState::Free,
            port: disk,
            lba: disk_lba,
            sectors: count,
            buffer: buffer.as_mut_ptr(),
            bytes: count as usize * 512,
            write: false,
            slot: u8::MAX,
            owner_pid: pid,
            owner_tid: tid,
            retries: 0,
        })
    };
    let Some(index) = index else {
        drop(guard);
        return Err(());
    };
    // Pump the hardware queue immediately so the request is in-flight before
    // we yield. IRQ completion will wake us; the actual CR3 switch happens in
    // pick_next when control returns to the trap stub boundary.
    unsafe { worker_submit_pending(controller); }
    drop(guard);
    let r = block_until_complete(index, false);
    r
}

/// FLUSH 完成判据:PxCI 清零只说明命令槽被释放,不代表成功。必须
/// 同时看 PxIS.TFES 与 PxTFD 错误位,否则失败的 flush 会被报成成功
/// (fsync 撒谎,掉电丢已确认数据)。
#[inline]
unsafe fn flush_succeeded(port: *mut u8) -> bool {
    let is = read32(port, PX_IS);
    let tfd = read32(port, PX_TFD);
    is & PX_IS_TFES == 0 && tfd & 0x89 == 0
}

/// FLUSH CACHE EXT(0xEA):非数据命令,清设备写缓存。fsync 落盘屏障。
pub fn flush_cache(disk: usize) -> Result<(), ()> {
    let mut guard = AHCI.lock();
    let controller = guard.as_mut().ok_or(())?;
    if disk >= controller.disk_count {
        return Err(());
    }
    unsafe {
        let port = port_base_at(controller, disk);
        if read32(port, PX_TFD) & 0x88 != 0 {
            return Err(());
        }
        let active = read32(port, PX_CI) | read32(port, PX_SACT);
        let Some(slot) = (0..controller.slots as usize).find(|slot| active & (1 << slot) == 0)
        else {
            return Err(());
        };
        let header = (vmm::phys_win(controller.ports[disk].clb) as *mut CmdHeader).add(slot);
        let table_phys = controller.ports[disk].ctba + (slot as u64) * 4096;
        let table = vmm::phys_win(table_phys) as *mut CmdTable;
        core::ptr::write_bytes(table.cast::<u8>(), 0, 4096);
        (*header).flags = 5; // host-to-device, no data
        (*header).prdtl = 0;
        (*header).prdbc = 0;
        (*header).ctba = table_phys as u32;
        (*header).ctbau = (table_phys >> 32) as u32;
        (*table).cfis[0] = 0x27;
        (*table).cfis[1] = 1 << 7;
        (*table).cfis[2] = 0xEA;
        (*table).cfis[15] = 0; // 置位与语义见 ATA8:FLUSH CACHE EXT 无 LBA/计数
        write32(port, PX_IS, u32::MAX);
        controller.ports[disk].active_slots |= 1u32 << slot;
        write32(port, PX_CI, read32(port, PX_CI) | (1 << slot));
        // 引导上下文(PID 0)自旋等待;运行时由 IRQ 完成。
        if ksupport::sched::current_pid() == 0 {
            for _ in 0..2_000_000u32 {
                if read32(port, PX_CI) & (1 << slot) == 0 {
                    let ok = flush_succeeded(port);
                    let failed = controller.ports[disk].failed_slots & (1u32 << slot) != 0;
                    controller.ports[disk].active_slots &= !(1u32 << slot);
                    controller.ports[disk].failed_slots &= !(1u32 << slot);
                    if !ok || failed {
                        ksupport::idt::serial_hex_line("[AHCI] flush is=", read32(port, PX_IS) as u64);
                        ksupport::idt::serial_hex_line("[AHCI] flush tfd=", read32(port, PX_TFD) as u64);
                        return Err(());
                    }
                    return Ok(());
                }
                core::hint::spin_loop();
            }
            controller.ports[disk].active_slots &= !(1u32 << slot);
            return Err(());
        }
        drop(guard);
        // 运行时:复用请求等待机制之外的最小自旋(FLUSH 频率极低)。
        // IRQ 可能已清掉 PxIS,所以还要看 failed_slots(IRQ 侧按
        // TFES/TFD 打标)才算可靠的成功判据。
        for _ in 0..8_000_000u32 {
            if read32(port, PX_CI) & (1 << slot) == 0 {
                let ok = flush_succeeded(port);
                let mut failed = false;
                AHCI.lock().as_mut().map(|c| {
                    c.ports[disk].active_slots &= !(1u32 << slot);
                    failed = c.ports[disk].failed_slots & (1u32 << slot) != 0;
                    c.ports[disk].failed_slots &= !(1u32 << slot);
                });
                if !ok || failed {
                    ksupport::idt::serial_hex_line("[AHCI] flush is=", read32(port, PX_IS) as u64);
                    ksupport::idt::serial_hex_line("[AHCI] flush tfd=", read32(port, PX_TFD) as u64);
                    return Err(());
                }
                return Ok(());
            }
            core::hint::spin_loop();
        }
        AHCI.lock().as_mut().map(|c| {
            c.ports[disk].active_slots &= !(1u32 << slot);
        });
        Err(())
    }
}

pub fn write_sectors(disk: usize, lba: u64, count: u16, buffer: &[u8]) -> Result<(), ()> {
    if count == 0 || buffer.len() < count as usize * 512 {
        return Err(());
    }
    let mut guard = AHCI.lock();
    let controller = guard.as_mut().ok_or(())?;
    if disk >= controller.disk_count {
        return Err(());
    }
    let disk_lba = lba;
    if ksupport::sched::current_pid() == 0 {
        let r = unsafe {
            issue_request(
                controller,
                Request {
                    port: disk,
                    lba: disk_lba,
                    sectors: count,
                    buffer: buffer.as_ptr() as *mut u8,
                    bytes: count as usize * 512,
                    write: true,
                    ..Request::empty()
                },
            )
            .map(|_| ())
        };
        drop(guard);
        return r;
    }
    let pid = ksupport::sched::current_pid();
    let tid = ksupport::sched::current_tid();
    let index = unsafe {
        submit_request(controller, Request {
            state: RequestState::Free,
            port: disk,
            lba: disk_lba,
            sectors: count,
            buffer: buffer.as_ptr() as *mut u8,
            bytes: count as usize * 512,
            write: true,
            slot: u8::MAX,
            owner_pid: pid,
            owner_tid: tid,
            retries: 0,
        })
    };
    let Some(index) = index else {
        drop(guard);
        return Err(());
    };
    unsafe { worker_submit_pending(controller); }
    drop(guard);
    let r = block_until_complete(index, true);
    r
}

/// 已枚举磁盘数。
pub fn disk_count() -> usize {
    AHCI.lock().as_ref().map(|c| c.disk_count).unwrap_or(0)
}

pub fn disk_sectors(disk: usize) -> Option<u64> {
    AHCI.lock().as_ref().and_then(|c| {
        if disk < c.disk_count {
            Some(c.ports[disk].sectors)
        } else {
            None
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(lba: u64) -> Request {
        Request {
            lba,
            sectors: 8,
            bytes: 4096,
            ..Request::empty()
        }
    }

    #[test]
    fn request_pool_preserves_fifo_order() {
        let mut pool = RequestPool::new();
        let first = pool.enqueue(request(10)).unwrap();
        let second = pool.enqueue(request(20)).unwrap();
        assert_eq!(pool.dequeue(), Some(first));
        assert_eq!(pool.dequeue(), Some(second));
        assert_eq!(pool.dequeue(), None);
    }

    #[test]
    fn request_pool_reuses_released_entry() {
        let mut pool = RequestPool::new();
        let index = pool.enqueue(request(1)).unwrap();
        assert_eq!(pool.dequeue(), Some(index));
        pool.release(index);
        assert_eq!(pool.enqueue(request(2)), Some(index));
    }

    #[test]
    fn request_pool_rejects_overflow_without_replacing_requests() {
        let mut pool = RequestPool::new();
        for index in 0..REQUEST_POOL_SIZE {
            assert_eq!(pool.enqueue(request(index as u64)), Some(index));
        }
        assert_eq!(pool.enqueue(request(99)), None);
        assert_eq!(pool.dequeue(), Some(0));
        assert_eq!(pool.entries[0].lba, 0);
    }

    #[test]
    fn dma_translation_rejects_non_linear_kernel_addresses() {
        assert_eq!(kernel_dma_phys(vmm::PHYS_MAP_BASE + 0x1234), Some(0x1234));
        assert_eq!(kernel_dma_phys(vmm::BOOTSTRAP_IDENTITY_LIMIT), None);
    }
}

// ---------------------------------------------------------------------------
// kmod 附加出口：中断注册信息
// ---------------------------------------------------------------------------
// 内核树版本由 idt_entry 向量分支直接调用 handle_interrupt；kmod 形态由
// kmod_init 经 api.register_irq 登记向量，需要知道：MSI 是否启用（vector
// 67）与 INTx 兜底线号（内核 idt 只接 41..43 = PIC 线 9..11）。

static INTX_LINE: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);

pub fn msi_enabled() -> bool {
    AHCI.lock().as_ref().map(|c| c.msi).unwrap_or(false)
}

pub fn intx_line() -> u8 {
    INTX_LINE.load(core::sync::atomic::Ordering::Relaxed)
}
