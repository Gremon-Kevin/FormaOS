//! drivers/kernel/nvme — NVMe (NVM Express) 块设备内核驱动（slot 5）。
//!
//! 轮询式单队列实现（无中断）：初始化控制器 + 管理队列 + 1 对 I/O 队列，
//! 之后同步提交/轮询完成。目标：真机 NVMe 根盘（QEMU 亦可用
//! `-device nvme,serial=deadbeef,drive=root` 验证）。
//!
//! 对外语义与 AHCI/virtio-blk 一致：512B 扇区号 + 扇区数；blkcache 的
//! 读写按 4KiB 块对齐。命名空间 LBA 为 512B 或 4KiB 均可（4KiB 时内部
//! 换算；非对齐访问走 4KiB 弹跳缓冲，仅用于 GPT 头这种单扇区读）。
//!
//! 关键点：
//! * BAR0 按真实大小映射（UC），不整 2MiB 覆盖，避免与相邻设备 BAR 重叠。
//! * 所有队列/数据缓冲用 <4GiB 物理帧 + 高半区显式映射（phys_win_high），
//!   规避单核启动期 identity 视图别名（AHCI 旧案）。
//! * 数据面 PRP：首帧 PRP1，跨页用 4KiB PRP list（128KiB 上限 → ≤32 项）。

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use ksupport::io::{inl, outl};
use ksupport::sync::SpinLock;
use ksupport::{idt, pmm, time, vmm};

// ---------------------------------------------------------------------------
// PCI 配置空间（机制 #1）
// ---------------------------------------------------------------------------
const PCI_ADDR: u16 = 0xCF8;
const PCI_DATA: u16 = 0xCFC;
const PCI_COMMAND: u8 = 0x04;
const PCI_BAR0: u8 = 0x10;
const PCI_COMMAND_MEMORY: u32 = 1 << 1;
const PCI_COMMAND_BUS_MASTER: u32 = 1 << 2;
const PCI_CLASS_NVME: u32 = 0x01_08_02;

#[inline]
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

#[inline]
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

// ---------------------------------------------------------------------------
// 控制器寄存器 / 队列
// ---------------------------------------------------------------------------
const REG_CAP: usize = 0x00;
const REG_CC: usize = 0x14;
const REG_CSTS: usize = 0x1C;
const REG_AQA: usize = 0x24;
const REG_ASQ: usize = 0x28;
const REG_ACQ: usize = 0x30;
const REG_DB_BASE: usize = 0x1000;

const CC_EN: u32 = 1 << 0;
const CC_IOSQES_64: u32 = 6 << 16;
const CC_IOCQES_16: u32 = 4 << 20;
const CSTS_RDY: u32 = 1 << 0;

const OP_ADMIN_DELETE_SQ: u8 = 0x00;
const OP_ADMIN_CREATE_SQ: u8 = 0x01;
const OP_ADMIN_CREATE_CQ: u8 = 0x05;
const OP_ADMIN_IDENTIFY: u8 = 0x06;
const OP_IO_FLUSH: u8 = 0x00;
const OP_IO_WRITE: u8 = 0x01;
const OP_IO_READ: u8 = 0x02;

const QID_ADMIN: u16 = 0;
const QID_IO: u16 = 1;
const Q_ENTRIES: u16 = 64;
const PRP_LIST_ENTRIES: usize = 512;
const MAX_IO_BYTES: usize = 128 * 1024; // 单命令上限（= 弹跳缓冲大小）
const BOUNCE_BYTES: usize = 128 * 1024;
const BOUNCE_FRAMES: usize = BOUNCE_BYTES / 4096;

#[repr(C, align(64))]
#[derive(Clone, Copy)]
struct Sqe {
    dwords: [u32; 16],
}

impl Sqe {
    const fn zero() -> Self {
        Sqe { dwords: [0; 16] }
    }
    fn set(&mut self, opcode: u8, cid: u16, nsid: u32) {
        self.dwords = [0; 16];
        self.dwords[0] = (opcode as u32) | ((cid as u32) << 16);
        self.dwords[1] = nsid;
    }
    fn prp1(&mut self, phys: u64) {
        self.dwords[6] = phys as u32;
        self.dwords[7] = (phys >> 32) as u32;
    }
    fn prp2(&mut self, phys: u64) {
        self.dwords[8] = phys as u32;
        self.dwords[9] = (phys >> 32) as u32;
    }
    fn cdw10(&mut self, v: u32) { self.dwords[10] = v; }
    fn cdw11(&mut self, v: u32) { self.dwords[11] = v; }
    fn cdw12(&mut self, v: u32) { self.dwords[12] = v; }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Cqe {
    result: u32,
    reserved: u32,
    sq_head: u16,
    sq_id: u16,
    cid: u16,
    status: u16,
}

#[inline]
unsafe fn read32(base: *mut u8, off: usize) -> u32 {
    core::ptr::read_volatile(base.add(off).cast::<u32>())
}
#[inline]
unsafe fn write32(base: *mut u8, off: usize, v: u32) {
    core::ptr::write_volatile(base.add(off).cast::<u32>(), v);
}
#[inline]
unsafe fn read64(base: *mut u8, off: usize) -> u64 {
    core::ptr::read_volatile(base.add(off).cast::<u64>())
}
#[inline]
unsafe fn write64(base: *mut u8, off: usize, v: u64) {
    core::ptr::write_volatile(base.add(off).cast::<u64>(), v);
}

// ---------------------------------------------------------------------------
// 设备状态
// ---------------------------------------------------------------------------
#[derive(Clone, Copy)]
struct NsInfo {
    nsid: u32,
    nsze: u64,      // 命名空间 LBA 单位
    lba_shift: u32, // 9 = 512B, 12 = 4KiB
}

impl NsInfo {
    const fn empty() -> Self {
        NsInfo { nsid: 0, nsze: 0, lba_shift: 9 }
    }
}

/// 控制器上限（真机多盘/多 NVMe 控制器场景；QEMU 可用多个 `-device nvme`）。
const MAX_CTRL: usize = 4;
/// 每控制器活动命名空间上限。
const MAX_NS: usize = 16;
/// 全局扁平命名空间上限（= 控制器 × 每控制器命名空间）。
const MAX_FLAT: usize = MAX_CTRL * MAX_NS;

/// 单个 NVMe 控制器（管理队列 + 1 对 I/O 队列 + 其命名空间）。
#[derive(Clone, Copy)]
struct Ctrl {
    regs: *mut u8,
    dstrd: usize,
    mqes: u16,

    asq: *mut Sqe,
    acq: *mut Cqe,
    asq_phys: u64,
    acq_phys: u64,

    iosq: *mut Sqe,
    iocq: *mut Cqe,
    iosq_phys: u64,
    iocq_phys: u64,

    asq_tail: u16,
    acq_head: u16,
    acq_phase: bool,
    sq_tail: u16,
    cq_head: u16,
    cq_phase: bool,
    cid: u16,

    ns: [NsInfo; MAX_NS],
    ns_count: usize,
    prp_list_phys: u64,
    prp_list: *mut u64,
    bounce_phys: u64,
    bounce: *mut u8,
}

impl Ctrl {
    const fn empty() -> Self {
        Ctrl {
            regs: core::ptr::null_mut(),
            dstrd: 0,
            mqes: 0,
            asq: core::ptr::null_mut(),
            acq: core::ptr::null_mut(),
            asq_phys: 0,
            acq_phys: 0,
            iosq: core::ptr::null_mut(),
            iocq: core::ptr::null_mut(),
            iosq_phys: 0,
            iocq_phys: 0,
            asq_tail: 0,
            acq_head: 0,
            acq_phase: true,
            sq_tail: 0,
            cq_head: 0,
            cq_phase: true,
            cid: 1,
            ns: [NsInfo::empty(); MAX_NS],
            ns_count: 0,
            prp_list_phys: 0,
            prp_list: core::ptr::null_mut(),
            bounce_phys: 0,
            bounce: core::ptr::null_mut(),
        }
    }
}

unsafe impl Send for Ctrl {}

/// 扁平命名空间 → (控制器序号, 控制器内命名空间序号)。
#[derive(Clone, Copy)]
struct FlatNs {
    ctrl: usize,
    ns: usize,
}

impl FlatNs {
    const fn zero() -> Self {
        FlatNs { ctrl: 0, ns: 0 }
    }
}

struct Dev {
    ctrls: [Ctrl; MAX_CTRL],
    ctrl_count: usize,
    flat: [FlatNs; MAX_FLAT],
    flat_count: usize,
}

unsafe impl Send for Dev {}

static DEV: SpinLock<Option<Dev>> = SpinLock::new(None);
static PRESENT: AtomicBool = AtomicBool::new(false);
static NS_COUNT: AtomicU64 = AtomicU64::new(0);
/// 每（扁平）命名空间的系统分区起始 LBA（GPT 解析结果；0 = 未解析，用缺省 1024）。
static ROOT_LBAS: [AtomicU64; MAX_FLAT] = [const { AtomicU64::new(0) }; MAX_FLAT];

fn timeout_ns(ms: u64) -> u64 {
    time::now_ns().saturating_add(ms * 1_000_000)
}

unsafe fn alloc_dma(phys_out: &mut u64, zva: &mut *mut u8) -> bool {
    let Some(p) = pmm::alloc_kind(pmm::FrameKindTag::Below, 1u64 << 32, 0) else {
        return false;
    };
    *phys_out = p;
    let va = vmm::phys_win_high(p);
    if va.is_null() {
        return false;
    }
    core::ptr::write_bytes(va, 0, 4096);
    *zva = va;
    true
}

unsafe fn kernel_dma_phys(address: u64) -> Option<u64> {
    if address >= vmm::PHYS_MAP_BASE {
        Some(address - vmm::PHYS_MAP_BASE)
    } else if address < vmm::BOOTSTRAP_IDENTITY_LIMIT {
        Some(address)
    } else {
        None
    }
}

impl Ctrl {
    /// 提交一条命令并轮询完成。`admin` 选择队列。返回 CQE.result（成功）。
    unsafe fn submit(&mut self, admin: bool, sqe: &Sqe) -> Option<u32> {
        let regs = self.regs;
        let stride = 4usize << self.dstrd;
        // second-boot-corruption 取证：校验完成项 cid 是否等于刚提交的 sqe.cid。
        // submit 只查 phase+status==0，不查 cid——若 CQ 残留上一条命令的 CQE
        //（phase 恰同、status==0），会误判本次完成、实际写还在飞行/没发。
        let submitted_cid = ((sqe.dwords[0] >> 16) & 0xFFFF) as u16;
        let (sq, tail, cq, head, phase, qid) = if admin {
            (
                self.asq,
                &mut self.asq_tail,
                self.acq,
                &mut self.acq_head,
                &mut self.acq_phase,
                QID_ADMIN,
            )
        } else {
            (
                self.iosq,
                &mut self.sq_tail,
                self.iocq,
                &mut self.cq_head,
                &mut self.cq_phase,
                QID_IO,
            )
        };

        let idx = *tail as usize % Q_ENTRIES as usize;
        core::ptr::write_volatile(sq.add(idx), *sqe);
        *tail = ((*tail as usize + 1) % Q_ENTRIES as usize) as u16;
        write32(regs, REG_DB_BASE + (2 * qid as usize) * stride, *tail as u32);

        let deadline = timeout_ns(5000);
        loop {
            let cqe = core::ptr::read_volatile(cq.add(*head as usize % Q_ENTRIES as usize));
            if (cqe.status & 1) == (*phase as u16) {
                let status = (cqe.status >> 1) & 0x7fff;
                *head = ((*head as usize + 1) % Q_ENTRIES as usize) as u16;
                if *head == 0 {
                    *phase = !*phase;
                }
                write32(
                    regs,
                    REG_DB_BASE + (2 * qid as usize + 1) * stride,
                    *head as u32,
                );
                if status != 0 {
                    idt::serial_hex_line("[NVME] cmd status=", status as u64);
                    return None;
                }
                if cqe.cid != submitted_cid {
                    idt::serial_hex_line("[NVME] cid mismatch exp=", submitted_cid as u64);
                    idt::serial_hex_line("[NVME] cid mismatch got=", cqe.cid as u64);
                }
                return Some(cqe.result);
            }
            if time::now_ns() > deadline {
                idt::serial_line("[NVME] cmd timeout");
                return None;
            }
            core::hint::spin_loop();
        }
    }

    unsafe fn admin_identify(&mut self, cns: u32, nsid: u32, out_phys: u64) -> bool {
        let mut sqe = Sqe::zero();
        sqe.set(OP_ADMIN_IDENTIFY, self.cid, nsid);
        self.cid = self.cid.wrapping_add(1);
        sqe.prp1(out_phys);
        sqe.cdw10(cns);
        self.submit(true, &sqe).is_some()
    }

    /// 512B 扇区读/写（调用方保证 4KiB 对齐；GPT 解析走 read_unaligned）。
    /// `ns` = 命名空间序号（非 NSID）。
    unsafe fn io(&mut self, ns: usize, lba: u64, count: u32, buf: *mut u8, write: bool) -> bool {
        if ns >= self.ns_count || count == 0 || buf.is_null() {
            return false;
        }
        let nsid = self.ns[ns].nsid;
        let ns_shift = self.ns[ns].lba_shift;
        let bytes = count as usize * 512;
        if bytes > MAX_IO_BYTES {
            return false; // 上层按 128KiB 上限切块
        }

        // 命名空间 LBA 换算：4KiB 命名空间要求 4KiB 对齐。
        let (ns_lba, ns_count) = if ns_shift == 9 {
            (lba, count)
        } else {
            let scale = 1u64 << (ns_shift - 9);
            if lba % scale != 0 || count as u64 % scale != 0 {
                // 4Kn（4KiB LBA）命名空间：非对齐读走弹跳页切片；非对齐写
                // 走读-改-写（blkcache 只发 4K 对齐 I/O，这里覆盖 GPT/自检
                // 等以 512B 扇区为单位、未按命名空间 LBA 对齐的调用）。
                return if write {
                    self.write_unaligned(ns, lba, count, buf)
                } else {
                    self.read_unaligned(ns, lba, count, buf)
                };
            }
            (lba / scale, count / scale as u32)
        };

        // PRP 规约：非末项 PRP 必须页对齐。调用方缓冲常是 8 字节对齐的
        // 结构体内数组（跨页且带偏移），直接映射会让设备从页首搬 4KiB，
        // 踩坏缓冲前的内存（实测 GPT 项被改 2 字节、FS 元数据写坏）。
        // 跨页且未页对齐 → 走 128KiB 页对齐弹跳缓冲。
        let off = (buf as usize) & 0xfff;
        let bounce = off != 0 && off + bytes > 4096;
        let data_ptr = if bounce {
            if write {
                core::ptr::copy_nonoverlapping(buf, self.bounce, bytes);
            }
            self.bounce
        } else {
            buf
        };
        let (prp1, prp2) = match Self::build_prps(data_ptr, bytes, self.prp_list_phys) {
            Some(v) => v,
            None => return false,
        };
        let mut sqe = Sqe::zero();
        let opcode = if write { OP_IO_WRITE } else { OP_IO_READ };
        sqe.set(opcode, self.cid, nsid);
        self.cid = self.cid.wrapping_add(1);
        sqe.prp1(prp1);
        sqe.prp2(prp2);
        sqe.cdw10(ns_lba as u32);
        sqe.cdw11((ns_lba >> 32) as u32);
        sqe.cdw12((ns_count.saturating_sub(1)) & 0xffff);
        if self.submit(false, &sqe).is_none() {
            return false;
        }
        if bounce && !write {
            core::ptr::copy_nonoverlapping(self.bounce, buf, bytes);
        }
        true
    }

    /// 对单个 4KiB 命名空间块执行读/写（数据在 4KiB 页对齐的弹跳页，
    /// 天然满足 PRP 规约）。4Kn 非对齐访问的原子步骤。
    unsafe fn rw_ns_block(&mut self, nsid: u32, ns_lba: u64, write: bool) -> bool {
        let (prp1, _) = match Self::build_prps(self.bounce, 4096, self.prp_list_phys) {
            Some(v) => v,
            None => return false,
        };
        let mut sqe = Sqe::zero();
        sqe.set(if write { OP_IO_WRITE } else { OP_IO_READ }, self.cid, nsid);
        self.cid = self.cid.wrapping_add(1);
        sqe.prp1(prp1);
        sqe.cdw10(ns_lba as u32);
        sqe.cdw11((ns_lba >> 32) as u32);
        sqe.cdw12(0);
        self.submit(false, &sqe).is_some()
    }

    /// 非 4KiB 对齐读：按覆盖的命名空间块读入弹跳页再切片。
    unsafe fn read_unaligned(&mut self, ns: usize, lba: u64, count: u32, buf: *mut u8) -> bool {
        if ns >= self.ns_count || self.ns[ns].lba_shift != 12 {
            return false;
        }
        let nsid = self.ns[ns].nsid;
        let mut done = 0usize;
        let total = count as usize * 512;
        while done < total {
            let abs = lba * 512 + done as u64;
            let ns_lba = abs / 4096;
            let off = (abs % 4096) as usize;
            let n = (4096 - off).min(total - done);
            if !self.rw_ns_block(nsid, ns_lba, false) {
                return false;
            }
            core::ptr::copy_nonoverlapping(self.bounce.add(off), buf.add(done), n);
            done += n;
        }
        true
    }

    /// 非 4KiB 对齐写：读-改-写（按覆盖的命名空间块读回、打补丁、整块
    /// 写回）。blkcache 只发 4K 对齐 I/O，这里覆盖 GPT/自检等以 512B 扇区
    /// 为单位、未按命名空间 LBA 对齐的写。
    unsafe fn write_unaligned(&mut self, ns: usize, lba: u64, count: u32, buf: *mut u8) -> bool {
        if ns >= self.ns_count || self.ns[ns].lba_shift != 12 {
            return false;
        }
        let nsid = self.ns[ns].nsid;
        let mut done = 0usize;
        let total = count as usize * 512;
        while done < total {
            let abs = lba * 512 + done as u64;
            let ns_lba = abs / 4096;
            let off = (abs % 4096) as usize;
            let n = (4096 - off).min(total - done);
            if !self.rw_ns_block(nsid, ns_lba, false) {
                return false;
            }
            core::ptr::copy_nonoverlapping(buf.add(done), self.bounce.add(off), n);
            if !self.rw_ns_block(nsid, ns_lba, true) {
                return false;
            }
            done += n;
        }
        true
    }

    unsafe fn flush(&mut self, ns: usize) -> bool {
        if ns >= self.ns_count {
            return false;
        }
        let nsid = self.ns[ns].nsid;
        let mut sqe = Sqe::zero();
        sqe.set(OP_IO_FLUSH, self.cid, nsid);
        self.cid = self.cid.wrapping_add(1);
        self.submit(false, &sqe).is_some()
    }

    /// 构造 PRP1/PRP2。跨页时把后续页物理地址写进 list_phys 指向的 4KiB。
    unsafe fn build_prps(buf: *mut u8, bytes: usize, list_phys: u64) -> Option<(u64, u64)> {
        if bytes == 0 {
            return None;
        }
        let mut va = buf as u64;
        let prp1 = kernel_dma_phys(va)?;
        let off = (va & 0xfff) as usize;
        if off + bytes <= 4096 {
            return Some((prp1, 0));
        }
        let first = 4096 - off;
        let mut remain = bytes - first;
        va += first as u64;
        // 只差一个页时 PRP2 必须是"第二页地址"本身,不能是 PRP List 指针。
        // NVMe 规定:传输跨 **两个以上** 内存页(需要第三项及以后)时 PRP2
        // 才解释为 List 指针;仅两个 PRP 项时 PRP2 直接指向末页。设备按此
        // 实现(PRP 规约),把 List 指针当页地址会 DMA 到 list 页,使目标
        // 块保留旧内容。对齐 8KiB 写正落在此分支(曾导致根目录树块损坏)。
        if remain <= 4096 {
            return Some((prp1, kernel_dma_phys(va)?));
        }
        let list = vmm::phys_win_high(list_phys) as *mut u64;
        if list.is_null() {
            return None;
        }
        let mut n = 0usize;
        while remain > 0 {
            if n >= PRP_LIST_ENTRIES {
                return None;
            }
            let phys = kernel_dma_phys(va)?;
            core::ptr::write_volatile(list.add(n), phys);
            n += 1;
            let chunk = remain.min(4096);
            remain -= chunk;
            va += chunk as u64;
        }
        core::ptr::write_bytes(list.add(n), 0, PRP_LIST_ENTRIES - n);
        Some((prp1, list_phys))
    }
}

// ---------------------------------------------------------------------------
// 初始化
// ---------------------------------------------------------------------------
/// 枚举所有 NVMe 控制器（class 0x010802），最多 MAX_CTRL 个。
/// 真机多 NVMe 盘 / QEMU 多个 `-device nvme` 都会各自出现为一个控制器。
unsafe fn find_controllers() -> ([(u8, u8, u8); MAX_CTRL], usize) {
    let mut out = [(0u8, 0u8, 0u8); MAX_CTRL];
    let mut n = 0usize;
    for bus in 0..=255u16 {
        for dev in 0..32u8 {
            for fun in 0..8u8 {
                if n >= MAX_CTRL {
                    return (out, n);
                }
                let id = pci_read(bus as u8, dev, fun, 0x00);
                if id == 0xFFFF_FFFF {
                    continue;
                }
                let class = (pci_read(bus as u8, dev, fun, 0x08) >> 8) & 0x00FF_FFFF;
                if class == PCI_CLASS_NVME {
                    out[n] = (bus as u8, dev, fun);
                    n += 1;
                }
            }
        }
    }
    (out, n)
}

unsafe fn bar0_info(bus: u8, dev: u8, fun: u8) -> Option<(u64, u32)> {
    let cmd = pci_read(bus, dev, fun, PCI_COMMAND);
    pci_write(bus, dev, fun, PCI_COMMAND, cmd & !PCI_COMMAND_MEMORY);
    let bar0 = pci_read(bus, dev, fun, PCI_BAR0);
    if bar0 & 1 != 0 {
        pci_write(bus, dev, fun, PCI_COMMAND, cmd);
        return None; // I/O BAR，不是 NVMe
    }
    let is64 = (bar0 >> 1) & 0x3 == 0x2;
    // 探测大小：写全 1 再读回
    pci_write(bus, dev, fun, PCI_BAR0, 0xFFFF_FFFF);
    let mut size_lo = (!(pci_read(bus, dev, fun, PCI_BAR0) & !0xF)).wrapping_add(1);
    let mut size_hi = 0u32;
    if is64 {
        let bar1 = pci_read(bus, dev, fun, PCI_BAR0 + 4);
        pci_write(bus, dev, fun, PCI_BAR0 + 4, 0xFFFF_FFFF);
        size_hi = (!(pci_read(bus, dev, fun, PCI_BAR0 + 4))).wrapping_add(1);
        pci_write(bus, dev, fun, PCI_BAR0 + 4, bar1);
    }
    pci_write(bus, dev, fun, PCI_BAR0, bar0);
    pci_write(bus, dev, fun, PCI_COMMAND, cmd | PCI_COMMAND_MEMORY | PCI_COMMAND_BUS_MASTER);
    if size_lo == 0 {
        size_lo = size_hi << 16; // 高 32 位有效时取低 32 位近似
    }
    let size = size_lo.max(0x1000).min(0x100_0000);
    let mut phys = (bar0 & !0xF) as u64;
    if is64 {
        let bar1 = pci_read(bus, dev, fun, PCI_BAR0 + 4);
        phys |= (bar1 as u64) << 32;
    }
    if phys == 0 {
        return None;
    }
    Some((phys, size))
}

/// 初始化单个 NVMe 控制器：映射 BAR0、复位/使能、建管理队列与 1 对 I/O
/// 队列、Identify 控制器并枚举其活动命名空间。失败返回 Err（调用方继续
/// 尝试下一个控制器）。
unsafe fn init_ctrl(bus: u8, dev: u8, fun: u8) -> Result<Ctrl, ()> {
    {
        let Some((phys, size)) = bar0_info(bus, dev, fun) else {
            idt::serial_line("[NVME] bar0 invalid");
            return Err(());
        };
        let regs = vmm::map_phys_pages(
            phys,
            size as usize,
            vmm::PTE_PCD | vmm::PTE_PWT | vmm::PTE_WRITABLE | vmm::PTE_PRESENT,
        );
        if regs.is_null() {
            idt::serial_line("[NVME] mmio map failed");
            return Err(());
        }
        let cap = read64(regs, REG_CAP);
        let mqes = (cap & 0xFFFF) as u16;
        let dstrd = ((cap >> 32) & 0xF) as usize;
        if mqes == 0 {
            return Err(());
        }

        // 关闭控制器，等待 RDY=0
        write32(regs, REG_CC, read32(regs, REG_CC) & !CC_EN);
        let dl = timeout_ns(1000);
        while read32(regs, REG_CSTS) & CSTS_RDY != 0 {
            if time::now_ns() > dl {
                idt::serial_line("[NVME] disable timeout");
                return Err(());
            }
            core::hint::spin_loop();
        }

        let mut asq_phys = 0u64;
        let mut asq_va = core::ptr::null_mut();
        let mut acq_phys = 0u64;
        let mut acq_va = core::ptr::null_mut();
        let mut iosq_phys = 0u64;
        let mut iosq_va = core::ptr::null_mut();
        let mut iocq_phys = 0u64;
        let mut iocq_va = core::ptr::null_mut();
        let mut id_phys = 0u64;
        let mut id_va = core::ptr::null_mut();
        let mut prp_phys = 0u64;
        let mut prp_va = core::ptr::null_mut();
        let mut bounce_phys = 0u64;
        let mut bounce_va = core::ptr::null_mut();
        for (p, v) in [
            (&mut asq_phys, &mut asq_va),
            (&mut acq_phys, &mut acq_va),
            (&mut iosq_phys, &mut iosq_va),
            (&mut iocq_phys, &mut iocq_va),
            (&mut id_phys, &mut id_va),
            (&mut prp_phys, &mut prp_va),
        ] {
            if !alloc_dma(p, v) {
                idt::serial_line("[NVME] dma alloc failed");
                return Err(());
            }
        }
        // 弹跳缓冲：128KiB 连续帧（跨页未对齐传输用），必须页对齐。
        match pmm::alloc_kind(pmm::FrameKindTag::Contig, BOUNCE_FRAMES as u64, 0) {
            Some(p) => {
                bounce_phys = p;
                bounce_va = vmm::phys_win_high(p);
                if bounce_va.is_null() {
                    idt::serial_line("[NVME] bounce map failed");
                    return Err(());
                }
                core::ptr::write_bytes(bounce_va, 0, BOUNCE_BYTES);
            }
            None => {
                idt::serial_line("[NVME] bounce alloc failed");
                return Err(());
            }
        }

        write64(regs, REG_ASQ, asq_phys);
        write64(regs, REG_ACQ, acq_phys);
        write32(regs, REG_AQA, (((Q_ENTRIES - 1) as u32) << 16) | (Q_ENTRIES - 1) as u32);
        // 关中断（轮询模式）：INTMS 全 1
        write32(regs, 0x0C, 0xFFFF_FFFF);
        write32(regs, REG_CC, CC_IOSQES_64 | CC_IOCQES_16 | CC_EN);
        let dl = timeout_ns(3000);
        while read32(regs, REG_CSTS) & CSTS_RDY == 0 {
            if time::now_ns() > dl {
                idt::serial_line("[NVME] enable timeout");
                return Err(());
            }
            core::hint::spin_loop();
        }

        let mut d = Ctrl {
            regs,
            dstrd,
            mqes,
            asq: asq_va as *mut Sqe,
            acq: acq_va as *mut Cqe,
            asq_phys,
            acq_phys,
            iosq: iosq_va as *mut Sqe,
            iocq: iocq_va as *mut Cqe,
            iosq_phys,
            iocq_phys,
            asq_tail: 0,
            acq_head: 0,
            acq_phase: true,
            sq_tail: 0,
            cq_head: 0,
            cq_phase: true,
            cid: 1,
            ns: [NsInfo::empty(); MAX_NS],
            ns_count: 0,
            prp_list_phys: prp_phys,
            prp_list: prp_va as *mut u64,
            bounce_phys,
            bounce: bounce_va,
        };

        // Identify controller：读 NN（命名空间总数，偏移 516）。
        if !d.admin_identify(1, 0, id_phys) {
            idt::serial_line("[NVME] identify controller failed");
            return Err(());
        }
        let ctrl = core::slice::from_raw_parts(id_va, 4096);
        let nn = u32::from_le_bytes(ctrl[516..520].try_into().unwrap()) as usize;
        let probe_max = nn.min(MAX_NS).max(1);

        // 逐 NSID Identify（CNS=0）：NSZE != 0 = 活动命名空间。
        // （CNS=2 活动列表更省事，但真机 BIOS/旧固件对 CNS=2 支持参差，
        //  逐个探测最稳；NN 通常 1~4。）
        for nsid in 1..=probe_max {
            if d.ns_count >= MAX_NS {
                break;
            }
            if !d.admin_identify(0, nsid as u32, id_phys) {
                continue; // 该 NSID 不存在：跳过
            }
            let nsd = core::slice::from_raw_parts(id_va, 4096);
            let nsze = u64::from_le_bytes(nsd[0..8].try_into().unwrap());
            if nsze == 0 {
                continue;
            }
            let flbas = nsd[26] & 0x0F;
            let lbaf_off = 128 + (flbas as usize) * 4;
            let lbads = ((u32::from_le_bytes(nsd[lbaf_off..lbaf_off + 4].try_into().unwrap()) >> 16) & 0xFF) as u32;
            if lbads != 9 && lbads != 12 {
                idt::serial_hex_line("[NVME] skip ns lbads=", lbads as u64);
                continue;
            }
            d.ns[d.ns_count] = NsInfo { nsid: nsid as u32, nsze, lba_shift: lbads };
            d.ns_count += 1;
        }
        if d.ns_count == 0 {
            idt::serial_line("[NVME] no active namespace");
            return Err(());
        }

        // 建立 I/O 队列（API 要求先 CQ 后 SQ；PC=1，IEN=0）
        let qsize = Q_ENTRIES - 1;
        let mut sqe = Sqe::zero();
        sqe.set(OP_ADMIN_CREATE_CQ, d.cid, 0);
        d.cid = d.cid.wrapping_add(1);
        sqe.prp1(iocq_phys);
        sqe.cdw10((QID_IO as u32) | ((qsize as u32) << 16));
        sqe.cdw11(1); // PC=1
        if d.submit(true, &sqe).is_none() {
            idt::serial_line("[NVME] create cq failed");
            return Err(());
        }
        let mut sqe = Sqe::zero();
        sqe.set(OP_ADMIN_CREATE_SQ, d.cid, 0);
        d.cid = d.cid.wrapping_add(1);
        sqe.prp1(iosq_phys);
        sqe.cdw10((QID_IO as u32) | ((qsize as u32) << 16));
        sqe.cdw11(1 | ((QID_IO as u32) << 16)); // PC=1 | CQID=1
        if d.submit(true, &sqe).is_none() {
            idt::serial_line("[NVME] create sq failed");
            return Err(());
        }

        Ok(d)
    }
}

/// 初始化所有 NVMe 控制器（最多 MAX_CTRL），把各自的活动命名空间按
/// 控制器序展开成全局扁平命名空间表：扁平 0 = 第一个控制器首个命名空间
/// = 根盘；其余（含其他控制器/其他命名空间）作为数据卷。
pub fn init() -> Result<(), ()> {
    unsafe {
        let (list, found) = find_controllers();
        if found == 0 {
            idt::serial_line("[NVME] no controller found");
            return Err(());
        }
        let mut dev = Dev {
            ctrls: [Ctrl::empty(); MAX_CTRL],
            ctrl_count: 0,
            flat: [FlatNs::zero(); MAX_FLAT],
            flat_count: 0,
        };
        for &(bus, d, f) in list.iter().take(found) {
            if dev.ctrl_count >= MAX_CTRL {
                break;
            }
            match init_ctrl(bus, d, f) {
                Ok(ctrl) => {
                    let ci = dev.ctrl_count;
                    let nsn = ctrl.ns_count;
                    for ns in 0..nsn {
                        if dev.flat_count < MAX_FLAT {
                            dev.flat[dev.flat_count] = FlatNs { ctrl: ci, ns };
                            dev.flat_count += 1;
                        }
                    }
                    dev.ctrls[ci] = ctrl;
                    dev.ctrl_count += 1;
                    idt::serial_hex_line("[NVME] ctrl ns=", nsn as u64);
                }
                Err(_) => {
                    // 单卡初始化失败不致命：继续枚举下一个控制器。
                    idt::serial_hex_line("[NVME] controller init failed bus=", bus as u64);
                }
            }
        }
        if dev.ctrl_count == 0 {
            idt::serial_line("[NVME] no usable controller");
            return Err(());
        }
        NS_COUNT.store(dev.flat_count as u64, Ordering::Release);

        // 自检：扁平命名空间 0（= 根盘所在命名空间）的**最后 4KiB** 原样
        // 读-写-读回（内容不变；该处是 GPT 备份头区，即使写坏也不影响主
        // GPT 与根分区挂载）。用于真机首启验证 PRP/写路径（含 4Kn）。
        {
            let f = dev.flat[0];
            let c = &mut dev.ctrls[f.ctrl];
            if c.ns_count > 0 {
                // 最后 4KiB，按命名空间 LBA 对齐（4Kn 时 = 最后一个 LBA，
                // 512e 时 = 最后 8 个 512B 扇区）。
                let shift = c.ns[f.ns].lba_shift;
                let scale = 1u64 << (shift - 9);
                let last_lba = c.ns[f.ns].nsze.saturating_sub(8 / scale) * scale;
                let mut probe = [0u8; 4096];
                let mut again = [0u8; 4096];
                if !c.io(f.ns, last_lba, 8, probe.as_mut_ptr(), false) {
                    idt::serial_line("[NVME] selftest read failed");
                } else if !c.io(f.ns, last_lba, 8, probe.as_mut_ptr(), true) {
                    idt::serial_line("[NVME] selftest write failed");
                } else if shift == 12 && {
                    // 4Kn：额外验证非对齐写（读-改-写）。把该块自身第 2 个
                    // 512B 扇区原样写回同一位置（内容不变，安全）。
                    let mut chunk = [0u8; 512];
                    chunk.copy_from_slice(&probe[512..1024]);
                    !c.io(f.ns, last_lba + 1, 1, chunk.as_mut_ptr(), true)
                } {
                    idt::serial_line("[NVME] rmw write failed");
                } else if !c.flush(f.ns) {
                    idt::serial_line("[NVME] selftest flush failed");
                } else if !c.io(f.ns, last_lba, 8, again.as_mut_ptr(), false) {
                    idt::serial_line("[NVME] selftest reread failed");
                } else if again == probe {
                    idt::serial_line("[NVME] rw selftest OK");
                } else {
                    idt::serial_line("[NVME] selftest MISMATCH");
                }
            }
        }

        let ctrl_count = dev.ctrl_count;
        let flat_count = dev.flat_count;
        *DEV.lock() = Some(dev);
        PRESENT.store(true, Ordering::Release);
        idt::serial_hex_line("[NVME] ready ctrls=", ctrl_count as u64);
        idt::serial_hex_line("[NVME] ready namespaces=", flat_count as u64);
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// 导出给内核的入口
// ---------------------------------------------------------------------------
pub fn present() -> bool {
    PRESENT.load(Ordering::Acquire)
}

pub fn namespace_count() -> usize {
    NS_COUNT.load(Ordering::Acquire) as usize
}

pub fn root_lba(ns: usize) -> u64 {
    if ns >= MAX_FLAT {
        return 1024;
    }
    let v = ROOT_LBAS[ns].load(Ordering::Acquire);
    if v == 0 { 1024 } else { v }
}

pub fn disk_sectors(ns: usize) -> u64 {
    let dev = DEV.lock();
    let Some(d) = dev.as_ref() else { return 0 };
    if ns >= d.flat_count {
        return 0;
    }
    let f = d.flat[ns];
    let c = &d.ctrls[f.ctrl];
    if f.ns >= c.ns_count {
        return 0;
    }
    c.ns[f.ns].nsze << (c.ns[f.ns].lba_shift - 9)
}

pub fn read_sectors(ns: usize, lba: u64, count: u32, buf: &mut [u8]) -> Result<(), ()> {
    let mut dev = DEV.lock();
    let Some(d) = dev.as_mut() else { return Err(()) };
    if ns >= d.flat_count || buf.is_empty() || buf.len() < count as usize * 512 {
        return Err(());
    }
    let f = d.flat[ns];
    let c = &mut d.ctrls[f.ctrl];
    let mut done = 0u32;
    while done < count {
        let chunk = (count - done).min((MAX_IO_BYTES / 512) as u32);
        let ptr = unsafe { buf.as_mut_ptr().add(done as usize * 512) };
        if !unsafe { c.io(f.ns, lba + done as u64, chunk, ptr, false) } {
            return Err(());
        }
        done += chunk;
    }
    Ok(())
}

pub fn write_sectors(ns: usize, lba: u64, count: u32, buf: &[u8]) -> Result<(), ()> {
    let mut dev = DEV.lock();
    let Some(d) = dev.as_mut() else { return Err(()) };
    if ns >= d.flat_count || buf.is_empty() || buf.len() < count as usize * 512 {
        return Err(());
    }
    let f = d.flat[ns];
    let c = &mut d.ctrls[f.ctrl];
    let mut done = 0u32;
    while done < count {
        let chunk = (count - done).min((MAX_IO_BYTES / 512) as u32);
        let ptr = unsafe { buf.as_ptr().add(done as usize * 512) as *mut u8 };
        if !unsafe { c.io(f.ns, lba + done as u64, chunk, ptr, true) } {
            return Err(());
        }
        done += chunk;
    }
    Ok(())
}

pub fn flush_cache(ns: usize) -> Result<(), ()> {
    let mut dev = DEV.lock();
    let Some(d) = dev.as_mut() else { return Err(()) };
    if ns >= d.flat_count {
        return Err(());
    }
    let f = d.flat[ns];
    if unsafe { d.ctrls[f.ctrl].flush(f.ns) } { Ok(()) } else { Err(()) }
}

/// 挂盘前解析该命名空间的 GPT（与 AHCI 同语义：第一项非空分区起始 LBA）。
/// 4Kn（4KiB LBA）命名空间：GPT 内的 LBA 字段以命名空间 LBA 为单位，
/// 这里统一换算成 blkcache 使用的 512B 扇区号。
pub fn parse_root_gpt(ns: usize) {
    if ns >= MAX_FLAT {
        return;
    }
    let mut dev = DEV.lock();
    let Some(d) = dev.as_mut() else { return };
    if ns >= d.flat_count {
        return;
    }
    let f = d.flat[ns];
    let c = &mut d.ctrls[f.ctrl];
    if f.ns >= c.ns_count {
        return;
    }
    let shift = c.ns[f.ns].lba_shift; // 9 = 512B, 12 = 4KiB
    let scale = 1u64 << (shift - 9); // 512B 扇区 / 命名空间 LBA
    // GPT 头位于命名空间 LBA 1 = 512B 扇区 scale（4Kn 时 = 8 = 字节 4096）。
    // 按整块（1<<shift 字节）读，保证按命名空间 LBA 对齐。
    let mut hdr = [0u8; 4096];
    if unsafe { !c.io(f.ns, scale, scale as u32, hdr.as_mut_ptr(), false) } {
        return;
    }
    if &hdr[0..8] != b"EFI PART" {
        return;
    }
    // GPT 内 LBA 字段（命名空间 LBA）→ 512B 扇区。
    let pe_lba = u64::from_le_bytes(hdr[72..80].try_into().unwrap()) * scale;
    let count = u32::from_le_bytes(hdr[80..84].try_into().unwrap()) as usize;
    let esz = u32::from_le_bytes(hdr[84..88].try_into().unwrap()) as usize;
    if pe_lba == 0 || esz < 128 || count == 0 || esz * count > 512 * 32 {
        return;
    }
    let sectors = (esz * count).div_ceil(512);
    let mut ents = alloc::vec![0u8; sectors * 512];
    if sectors > 32
        || unsafe { !c.io(f.ns, pe_lba, sectors as u32, ents.as_mut_ptr(), false) }
    {
        return;
    }
    for i in 0..count {
        let off = i * esz;
        if off + esz > ents.len() {
            break;
        }
        if ents[off..off + 16].iter().any(|&b| b != 0) {
            let first = u64::from_le_bytes(ents[off + 32..off + 40].try_into().unwrap()) * scale;
            if first > 0 {
                ROOT_LBAS[ns].store(first, Ordering::Release);
                idt::serial_hex_line("[NVME] root partition lba=", first);
            }
            return;
        }
    }
}

/// 卸载前 quiesce：控制器仍在线则返回 1（busy）；否则关闭并释放。
pub fn shutdown() -> u64 {
    if PRESENT.load(Ordering::Acquire) {
        return 1;
    }
    let mut g = DEV.lock();
    *g = None;
    NS_COUNT.store(0, Ordering::Release);
    0
}
