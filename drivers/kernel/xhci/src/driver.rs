// kernel/src/platform/xhci.rs — USB xHCI 主机控制器驱动(P4 骨架)
//
// 设计(spec volumes-usb §2.2):
//   PCI 枚举 qemu-xhci(1b36:000d) → MMIO(BAR0) → 复位 → DCBAA/命令环/事件环
//   → MSI-X 入口 0(退化 MSI,再退化 tick 轮询)驱动事件环 → 端口扫描(CSC)→
//   Enable Slot → Address Device → GET_DESCRIPTOR → 设备登记到 devmgr 表。
//
// 风格与 ahci.rs 一致:裸 volatile MMIO,命令同步提交+有界自旋等待完成,
// 事件环由 worker 轮询 drain(TCG 下 MSI 不注入,轮询是 QEMU 环境的主通道)。
//
// 里程碑:P4 = 枚举/复位/环建立/端口扫描/设备描述符日志。
//         P5 = HID 键盘(中断端点轮询 → 解码 → kbdout)/鼠标。
//         P6 = MSC(BBB)→ 块设备登记 → /Volumes 自动挂载。

// kmod 形态：内核服务全部经 `ksupport::`（KmodApi 函数表转发），
// 除 use 行/替换与尾部中断注册附加段外与内核树版本逐行同源。

use ksupport::sync::SpinLock;
use ksupport::vmm;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering, Ordering as AtomicOrdering};

// -----------------------------------------------------------------------
// PCI 枚举(复用 ahci.rs 的 PCI 配置空间访问)
// -----------------------------------------------------------------------

const PCI_ADDR: u16 = 0xCF8;
const PCI_DATA: u16 = 0xCFC;

fn pci_read(bus: u8, dev: u8, fun: u8, offset: u8) -> u32 {
    let address = 0x8000_0000u32
        | ((bus as u32) << 16)
        | ((dev as u32) << 11)
        | ((fun as u32) << 8)
        | (offset as u32 & 0xFC);
    unsafe {
        ksupport::io::outl(PCI_ADDR, address);
        ksupport::io::inl(PCI_DATA)
    }
}

fn pci_write(bus: u8, dev: u8, fun: u8, offset: u8, value: u32) {
    let address = 0x8000_0000u32
        | ((bus as u32) << 16)
        | ((dev as u32) << 11)
        | ((fun as u32) << 8)
        | (offset as u32 & 0xFC);
    unsafe {
        ksupport::io::outl(PCI_ADDR, address);
        ksupport::io::outl(PCI_DATA, value);
    }
}

#[derive(Clone, Copy, Debug)]
struct PciDevice {
    bus: u8,
    dev: u8,
    fun: u8,
    abar: u64,
}

fn find_xhci() -> Option<PciDevice> {
    for bus in 0..=255u8 {
        for dev in 0..32u8 {
            for fun in 0..8u8 {
                let vend = pci_read(bus, dev, fun, 0x00) & 0xFFFF;
                if vend == 0xFFFF {
                    continue;
                }
                // QEMU xHCI: 1b36:000d;任意 xHCI(基类 0x0C 子类 0x03)也接受
                let device = pci_read(bus, dev, fun, 0x02) >> 16;
                let class = pci_read(bus, dev, fun, 0x08) >> 8;
                let is_xhci = (vend == 0x1B36 && device == 0x000D)
                    || (class >> 8) == 0x0C03;
                if !is_xhci {
                    continue;
                }
                let abar32 = pci_read(bus, dev, fun, 0x10);
                // 只处理 64 位 MMIO BAR(低位标志=0)
                if abar32 & 1 != 0 {
                    continue;
                }
                let abar = (abar32 as u64 & 0xFFFF_FFF0)
                    | ((pci_read(bus, dev, fun, 0x14) as u64) << 32);
                return Some(PciDevice { bus, dev, fun, abar });
            }
        }
    }
    None
}

// -----------------------------------------------------------------------
// PCI MSI/MSI-X 配置(消息地址=LAPIC 基址|目标 apic,数据=向量 68,边沿触发)
// 与 ahci.rs 的 MSI 同款;MSI-X 仅编程入口 0(多中断器向量留待 USB3/SMP)。
// 返回 true = 已启用消息中断;false = 控制器无该能力,保持 tick 轮询兜底。
// -----------------------------------------------------------------------

unsafe fn pci_cap_offset(bus: u8, dev: u8, fun: u8, want: u8) -> Option<u8> {
    // PCI_STATUS 在 0x06,非 4 对齐——pci_read 按 dword 取整到 0x04,
    // 整个 STATUS 位于 dword 高半段:CAP_LIST(bit4)在返回值的 bit20。
    // 曾按 bit4 测 → 恒判无 cap(AHCI find_msi 同款 bug,MSI 从未启用)。
    let cmd_status = pci_read(bus, dev, fun, 0x04);
    if cmd_status & (0x10 << 16) == 0 {
        return None; // CAP_LIST 未置位
    }
    let mut offset = (pci_read(bus, dev, fun, 0x34) & 0xFF) as u8;
    for _ in 0..48 {
        if offset < 0x40 || offset & 3 != 0 {
            return None;
        }
        let cap = pci_read(bus, dev, fun, offset);
        if (cap & 0xFF) as u8 == want {
            return Some(offset);
        }
        offset = ((cap >> 8) & 0xFF) as u8;
        if offset == 0 {
            return None;
        }
    }
    None
}

/// 编程并启用 MSI-X 入口 0。表必须在 BAR0(qemu-xhci 与多数真卡如此;
/// 其余 BIR 暂不支持 → 返回 false 走轮询兜底)。
unsafe fn enable_msix0(bus: u8, dev: u8, fun: u8, mmio: *mut u8) -> bool {
    let Some(off) = pci_cap_offset(bus, dev, fun, PCI_CAP_ID_MSIX) else {
        return false;
    };
    let cap = pci_read(bus, dev, fun, off);
    let ctl = (cap >> 16) as u16;
    let table_size = (ctl & 0x7FF) as u32 + 1;
    if table_size == 0 {
        return false;
    }
    let tbl = pci_read(bus, dev, fun, off + 4);
    // Table BIR 是 dword 的 bits 2:0,Table Offset 是 bits 31:3。
    // 旧代码 `tbl >> 29` 取的是 offset 的高 3 位(不是 BIR),
    // `tbl & 0x1F_FFF8` 又把 >=512MiB 的偏移截断。
    let bir = tbl & 0x7;
    if bir != 0 {
        return false; // 表不在 BAR0
    }
    let table_off = (tbl & !0x7) as usize;
    let apic_id = ksupport::apic::lapic_id() as u32;
    // 入口 0:地址 / 高地址 / 数据 / 控制(去 mask)
    let entry = mmio.add(table_off);
    write32(entry, 0x0, 0xFEE0_0000 | (apic_id << 12));
    write32(entry, 0x4, 0);
    write32(entry, 0x8, XHCI_MSI_VECTOR as u32);
    write32(entry, 0xC, 0);
    // MSIX Enable(bit15),保持 Function Mask(bit14)为 0
    pci_write(bus, dev, fun, off, cap | (0x8000u32 << 16));
    true
}

unsafe fn enable_msi(bus: u8, dev: u8, fun: u8) -> bool {
    let Some(off) = pci_cap_offset(bus, dev, fun, PCI_CAP_ID_MSI) else {
        return false;
    };
    let cap = pci_read(bus, dev, fun, off);
    let control = (cap >> 16) as u16;
    let is_64bit = control & (1 << 7) != 0;
    let apic_id = ksupport::apic::lapic_id() as u32;
    let address = 0xFEE0_0000u32 | (apic_id << 12);
    pci_write(bus, dev, fun, off.wrapping_add(4), address);
    if is_64bit {
        pci_write(bus, dev, fun, off.wrapping_add(8), 0);
    }
    let data_offset = if is_64bit { off.wrapping_add(12) } else { off.wrapping_add(8) };
    let old_data = pci_read(bus, dev, fun, data_offset);
    pci_write(bus, dev, fun, data_offset, (old_data & !0xFFFF) | XHCI_MSI_VECTOR as u32);
    pci_write(bus, dev, fun, off, cap | (1 << 16));
    true
}

// -----------------------------------------------------------------------
// 寄存器布局(xHCI spec 1.x;所有偏移相对 BAR0)
// -----------------------------------------------------------------------
// Capability registers
const RC_CAPLENGTH: usize = 0x00; // u8: operational regs offset
const RC_HCSPARAMS1: usize = 0x04; // MaxPorts[7:0] MaxIntrs[15:8] MaxSlots[31:27]
const RC_HCCPARAMS1: usize = 0x10; // AC64[0] CSZ[2] MaxPSA[27:24] xECP[31:16]

// Operational(oper_base = CAPLENGTH)
const OP_USBCMD: usize = 0x00;
const OP_USBSTS: usize = 0x04;
const OP_PAGESIZE: usize = 0x08;
const OP_DNCTRL: usize = 0x14;
const OP_CRCR: usize = 0x18; // 64-bit,bit0 RC bit1 CS
const OP_DCBAAP: usize = 0x30; // 64-bit
const OP_CONFIG: usize = 0x38;
const OP_PORTSC0: usize = 0x400; // 每端口 16B:PORTSC 在 +0

// PORTSC 位
const PS_CCS: u32 = 1 << 0; // current connect status
const PS_CSC: u32 = 1 << 1; // connect status change
const PS_PED: u32 = 1 << 1 << 0; // placeholder(实际 PED = bit1? 见 spec:PED=bit1,CSC=bit17)
// 注:xHCI PORTSC:bit0 CCS bit1 PED bit2-3 保留 bit4 ECP.. bit13:10 Speed
const PS_SPEED_SHIFT: u32 = 10;
const PS_PED_BIT: u32 = 1 << 1;
const PS_CSC_BIT: u32 = 1 << 17; // Connect Status Change
const PS_PEC_BIT: u32 = 1 << 18; // Port Enabled/Disabled Change
const PS_PRC_BIT: u32 = 1 << 21; // Port Reset Change
const PS_PLC_BIT: u32 = 1 << 22; // Port Link State Change
const PS_WRC_BIT: u32 = 1 << 23; // Warm Port Reset Change
const PS_PRC_SET: u32 = 1 << 4; // Port Reset(写)

// USBCMD/USBSTS
const CMD_RS: u32 = 1 << 0;
const CMD_HCRST: u32 = 1 << 1;
const CMD_INTE: u32 = 1 << 2;
const XHCI_MSI_VECTOR: u8 = 68;
const PCI_CAP_ID_MSI: u8 = 0x05;
const PCI_CAP_ID_MSIX: u8 = 0x11;
const STS_HCH: u32 = 1 << 0;
const STS_CNR: u32 = 1 << 11;
/// Host System Error / Host Controller Error：控制器级致命错误。
/// HCE 置位后事件环不再推进 → HID 输入整次启动静默（现场
/// `usbsts=0x8001040`，bit31+bit12）。
const STS_HSE: u32 = 1 << 1;
const STS_HCE: u32 = 1 << 12;

// -----------------------------------------------------------------------
// TRB 定义
// -----------------------------------------------------------------------

const TRB_SIZE: usize = 16;
// 每个环的 TRB 数：整页 4096/16 = 256，最后一个槽固定放 Link TRB。
//
// 原来是 64（只用掉 1 KiB，整页的 1/4）。改成 256 是针对 0005 §12.11.17 的
// 现场：失败启动里 QEMU 照常入队事件（383 次）而内核 `deq` 恒冻在 37 ——
// 事件环只有 64 槽，启动期枚举突发一旦让消费者落后一整圈，生产者的 cycle
// 位翻转后就再也对不上。环放大 4 倍后，启动突发很难绕满一圈。
// 环本来就按页分配，不增加内存。
const RING_TRBS: usize = 256; // 每页 4096/16；最后一个为 Link TRB

const TRB_TYPE_NORMAL: u32 = 1;
const TRB_TYPE_SETUP: u32 = 2;
const TRB_TYPE_DATA: u32 = 3;
const TRB_TYPE_STATUS: u32 = 4;
const TRB_TYPE_LINK: u32 = 6;
// 命令 TRB 类型码(xHCI spec 表 6-1;Enable=9/Disable=10——曾误用 17/18,
// 17 实为 Reset Device,slotid 0 被 QEMU xhci_get_slot 拒绝 → CC5/TRB Error)
const TRB_TYPE_ENABLE_SLOT: u32 = 9;
const TRB_TYPE_DISABLE_SLOT: u32 = 10;
const TRB_TYPE_ADDRESS_DEVICE: u32 = 11;
const TRB_TYPE_CONFIGURE_ENDPOINT: u32 = 12;
const TRB_TYPE_EVAL_CONTEXT: u32 = 13;
const TRB_TYPE_NOOP: u32 = 23;
const TRB_TYPE_RESET_EP: u32 = 14;
const TRB_TYPE_SET_DEQ: u32 = 16;
const TRB_EVT_TRANSFER: u32 = 32;
const TRB_EVT_CMD_COMPLETE: u32 = 33;
const TRB_EVT_PORT_STATUS: u32 = 34;

const CC_SUCCESS: u32 = 1;

const PAGE: usize = 4096;

/// 单个 TRB(dword 数组,方便按位操作)。
#[derive(Clone, Copy)]
struct Trb([u32; 4]);

impl Trb {
    const fn zero() -> Self {
        Trb([0; 4])
    }
    fn set_type(&mut self, t: u32, cycle: u32) {
        self.0[3] = (t << 10) | cycle;
    }
    fn trb_type(&self) -> u32 {
        (self.0[3] >> 10) & 0x3F
    }
    fn cycle(&self) -> u32 {
        self.0[3] & 1
    }
}

// -----------------------------------------------------------------------
// 控制器状态
// -----------------------------------------------------------------------

struct XhciController {
    base: *mut u8,
    oper: *mut u8,
    /// 运行时寄存器基址(init 时按 RTSOFF 求得;勿用 HCCPARAMS1 推导——
    /// 其低位不是 RtOff,RtOff 在 cap+0x18;曾错算成 base+0x20 使 ERDP
    /// 应答写进 oper+0x18=CRCR,QEMU 每次写 CRCR 高半段都会把命令环
    /// dequeue 重载到事件环 → 把陈旧事件 TRB 当命令执行 → CC5 风暴)
    runtime: *mut u8,
    max_ports: usize,
    max_slots: usize,
    // 环内存(物理地址,零复制;访问经 phys_win)
    dcbaa: u64,
    cmd_ring: u64,
    evt_ring: u64,
    erst: u64,
    input_ctx: u64,  // Address Device 输入上下文(复用)
    /// 每槽位一个输出设备上下文页（0 = 未分配）。
    ///
    /// **不能**像旧实现那样共用一页再按 `slot * 1024` 偏移：QEMU 的
    /// Enable Slot 槽位号是**轮转分配**的（每次 enable 取下一个，disable
    /// 不回卷），一次枚举失败重试就会把 slotid 推到 4、5……，而
    /// `DCBAA[slot]` 指向 `dev_ctx + slot*1024` 早已越过那一页——QEMU
    /// 随后按该地址 DMA 写 1 KiB 设备上下文，直接踩坏相邻物理帧里的
    /// 内核数据（表现为随机 #PF/#UD、跳到 0x93/0x800a 这类小整数）。
    /// 槽位上下文本身就 ≤2 KiB（32/64B × 32 项），一槽一页足够。
    dev_ctx: [u64; 64],
    cmd_enqueue: usize, // 命令环 TRB 索引
    cmd_cycle: u32,
    evt_dequeue: usize,
    evt_cycle: u32,
    /// 每槽位:已分配(Enable Slot 成功)与已设地址(Address Device 成功)
    slot_state: [u8; 64],  // 0=空 1=已启用 2=已寻址
    slot_port: [u8; 64],   // 槽位→根端口(1-based)
    /// 每根端口下次允许枚举的时刻(ns)。枚举失败（控制传输超时）后
    /// 退避，避免"失败→下一轮 500ms 又来→再 1.5s 超时"的抖动风暴。
    port_backoff_ns: [u64; 64],
    device_count: usize,
    /// 命令完成事件的统一收割点（`evt_pump_one` 写，`cmd_wait_dl` 读）。
    /// 任何等待循环都必须经由 pump 推进事件环，否则队头一旦不是自己
    /// 关心的类型就会空转到超时、环还会继续积压（见 evt_pump_one）。
    cmd_seq: u64,
    cmd_cc: u32,
    cmd_slot: usize,
    /// 最近一条命令完成事件携带的 TRB 物理地址（等待方按它配对）。
    cmd_done_trb: u64,
    /// 传输完成事件的环形日志：pump 对**所有** TRANSFER 事件登记，
    /// EP0 / bulk 的等待方按 (slot, epid) 匹配取走。
    tf_total: u64,
    tf_log: [TfDone; TF_LOG],
}

/// 一条传输完成记录（供等待方匹配，不含 HID 自服务路径）。
#[derive(Clone, Copy)]
struct TfDone {
    slot: u32,
    ep: u32,
    cc: u32,
    rem: u32,
}

/// 传输完成日志容量。等待方每消费一个事件就检查一次，8 条足够。
const TF_LOG: usize = 8;

unsafe impl Send for XhciController {}

static XHCI: SpinLock<Option<XhciController>> = SpinLock::new(None);
static XHCI_READY: AtomicU64 = AtomicU64::new(0);

// -----------------------------------------------------------------------
// MMIO 访问
// -----------------------------------------------------------------------

#[inline]
unsafe fn read32(base: *mut u8, offset: usize) -> u32 {
    core::ptr::read_volatile(base.add(offset).cast())
}
#[inline]
unsafe fn write32(base: *mut u8, offset: usize, value: u32) {
    core::ptr::write_volatile(base.add(offset).cast(), value);
}
#[inline]
unsafe fn read64(base: *mut u8, offset: usize) -> u64 {
    let lo = read32(base, offset) as u64;
    let hi = read32(base, offset + 4) as u64;
    lo | (hi << 32)
}
#[inline]
unsafe fn write64(base: *mut u8, offset: usize, value: u64) {
    write32(base, offset, value as u32);
    write32(base, offset + 4, (value >> 32) as u32);
}

// -----------------------------------------------------------------------
// 环操作
// -----------------------------------------------------------------------

/// 写 TRB 到命令环 enqueue 指针,推进(跨 Link TRB 回绕),响门铃。
/// 返回该命令 TRB 的物理地址（完成事件用它配对）。
unsafe fn cmd_submit(c: &mut XhciController, trb: Trb) -> Result<u64, ()> {
    // 帧按 `Below 4G` 分配，而恒等映射只覆盖低 1 GiB——QEMU 256M 下恰好
    // 总在范围内，真机大内存就会直接 #PF。环一律经 phys_win 访问。
    let base = vmm::phys_win(c.cmd_ring) as *mut Trb;
    // 环尾(索引 RING_TRBS-1)是 Link TRB:写满 63 条后必须回绕。
    // 旧实现只递增 cmd_enqueue,到 63 就 Err —— 命令环 63 条后永不
    // 可用,所有后续命令(UVC/配置/枚举)全部失败。
    if c.cmd_enqueue >= RING_TRBS - 1 {
        let link = base.add(RING_TRBS - 1);
        // Link 承载本圈 cycle(与 ep_push_and_ring 同一约定):HC 走到
        // 环尾时仍处于本圈 cycle,读到同值才认有效,再按 TC=1 翻转。
        let mut lt = Trb([
            read32(link.cast::<u8>(), 0),
            read32(link.cast::<u8>(), 4),
            read32(link.cast::<u8>(), 8),
            read32(link.cast::<u8>(), 12),
        ]);
        lt.0[3] = (lt.0[3] & !1) | c.cmd_cycle;
        write_trb(link, &lt);
        c.cmd_cycle ^= 1;
        c.cmd_enqueue = 0;
    }
    let idx = c.cmd_enqueue;
    let slot = base.add(idx);
    core::ptr::write_volatile(slot.cast::<u32>().cast::<u8>(), 0u8);
    // 写四个 dword(保留 cycle 位在 dword3)
    let ptr = slot.cast::<u32>();
    for (i, v) in trb.0.iter().enumerate() {
        if i == 3 {
            // 保留环上的 cycle 位(dword3 bit0 由硬件侧约定)
            let mut flags = *v & !1;
            if c.cmd_cycle == 1 {
                flags |= 1;
            }
            write_volatile_u32(ptr.add(i), flags);
        } else {
            write_volatile_u32(ptr.add(i), *v);
        }
    }
    c.cmd_enqueue += 1;
    // 响命令环门铃(doorbell 0)。xHCI 5.6.8:doorbell 0 的 DB Target
    // 必须是 0 —— 写入生产者索引会被 HC(QEMU)忽略,命令永不执行。
    let db = doorbell_base(c);
    write32(db, 0, 0);
    // 返回这条命令 TRB 的**物理地址**：完成事件里带的就是它，等待方据此
    // 与自己的命令配对。旧实现只看"有没有 CMD_COMPLETE"，超时重试后迟到
    // 的完成事件会被当成下一条命令的结果 → 拿到错误的 slot/cc，后续
    // DCBAA/设备上下文操作全落在错误的槽位上（QEMU 按 DCBAA[slot] 做 1 KiB
    // DMA，写进任意物理页 = 随机踩坏内核内存）。
    Ok(c.cmd_ring + (idx as u64) * TRB_SIZE as u64)
}

#[inline]
unsafe fn write_volatile_u32(p: *mut u32, v: u32) {
    core::ptr::write_volatile(p, v);
}

#[inline]
fn doorbell_base(c: &XhciController) -> *mut u8 {
    doorbell_for(c.base)
}

#[inline]
fn runtime_base(c: &XhciController) -> *mut u8 {
    c.runtime
}

/// ERDP 前瞻槽数(假满修复,见 evt_consume 注释)。
/// ERDP 前瞻槽数。
///
/// QEMU 的"满环"判定是 `producer_idx == er_dv`（er_dv 来自我们写的 ERDP），
/// 而**事件的写入位置始终是它自己的 producer_idx**（现场数据坐实：写了
/// cursor+4 的 ERDP 后，事件仍落在 cursor 处，不是 cursor+4）。所以前瞻
/// 只等于"环的有效容量"，不丢事件。
///
/// 以前是 4：意味着只要有 4 个事件没被及时消费，QEMU 就判满，然后按它的
/// 怪行为**跳槽 + 翻转 cycle** 继续写 —— 内核游标就此永久错相位（现场：
/// 游标处躺着 cycle=1 的合法 TRANSFER 事件，内核在等 cycle=0），之后所有
/// 事件都读不到 → HID 报表不再派发 → **键盘输入永久消失**（shfeat 必现）。
/// 改成 56（64 槽留 8 槽回绕余量）：要 56 个事件同时积压才可能判满，
/// IRQ 逐事件消费 + 类驱动 100ms 轮询兜底，实际上不可能发生，跳槽这条
/// 路径等于被关闭。
const ERDP_LEAD_REMOVED: usize = 0;

/// 2026-10-13 tty 输入楔死根因修复(cjk8/cjk13 取证 + 256MB dump,两次
/// 实验交叉验证):
/// QEMU 判"事件环满"后的响应 = **跳过 dp 槽 + 翻转 er_cycle + 从 dp+1
/// 续写**(cjk8 dump:内核 cursor (27,cyc0) 处槽 27 残留未动,槽 28..63
/// 36 个新鲜事件全 cyc1=翻转后奇偶;done_trb 链跨 kbd EP 环回绕连续)。
/// 内核按 cyc0 等 27 槽新事件 → 永久 break,输入链死(tty 回显冻结于第
/// 2 条命令第 15 字符,两轮独立复现字节级一致)。
/// 满环谓词 = idx==dp 位置前提 + EHB/cycle 分量(实验对照):
///   EHB=1(旧码):Lap A 全程 + Lap B 槽 2..26 的追平态(idx==dp)均
///     存活,仅个别组合发作(slot 27)——EHB 置位压制大多数命中;
///   EHB=0(对照实验):Lap B 进入后 idx==dp 立即成立,twolevel 楔死
///     于字符串中段——EHB 是承重位,不可清零。
/// 修复:ERDP 前瞻写 dp = cursor+ERDP_LEAD——追平态(idx==cursor)下
/// idx 永不等于 dp,满环谓词的位置前提吃不满;仅真 backlog≥LEAD 才有
/// idx==dp,打字节奏 backlog≤2 不发生,枚举自旋消费同步亦不发生。
/// 四条消费路径(drain_events/cmd_wait/control_transfer/ep_xfer_spin)
/// 统一走本函数——cmd_wait 此前消费后从不回写 ERDP,dp 落后 cursor 会
/// 把 idx==dp 命中窗口拉大(枚举自旋期尤其)。
/// ERDP 只能写**真实**出队指针（下一个待消费槽）+ EHB，这是 spec 与
/// Linux 的做法：`xhci_update_erst_dequeue()` 直接把 deq 写进 ERDP。
///
/// 这里曾经有 ERDP_LEAD=56 的"前瞻"补丁，用来绕开 QEMU 的满环判据
/// `producer_idx == er_dv`。代价是**环被提前 56 个事件判满**：2026-12-05
/// 现场 `[XR] usbsts=0x8 / usbcmd=0x5`（控制器运行、无 HCE）、
/// `deq=0x63`、`erdp=环首+0x9b8`＝槽 155，而 99+56=155——硬件生产指针
/// 恰好停在"我们写出去的前瞻位置"，此后跳槽 + 翻 cycle 继续写，内核在
/// 槽 99 等 cycle=1、永远等不到，HID 报表整段丢失（键盘+鼠标一起静默）。
/// 所以前瞻被删除：写真实 deq，靠"事件随到随消费"保证不撞满环。
#[inline]
unsafe fn evt_consume(c: &mut XhciController) {
    c.evt_dequeue += 1;
    if c.evt_dequeue >= RING_TRBS { // 事件环 64 槽全用,无 Link TRB——曾按命令环约定 63 提前回绕,每 64 事件丢一个且 cycle 错位
        c.evt_dequeue = 0;
        c.evt_cycle ^= 1;
    }
    // ERDP = 真实消费位置 + EHB（EHB 是承重位，置位表示"已确认到此"）。
    let erdp = c.evt_ring + (c.evt_dequeue as u64) * TRB_SIZE as u64 | (1 << 3);
    write64(runtime_base(c).add(0x20), 0x18, erdp);
}

/// 弹出并分发事件环头部的一个事件；环空返回 false。
///
/// **所有事件类型都在这里消费并推进 ERDP**。早期各等待循环只认自己
/// 关心的那一类（`cmd_wait` 只认 CMD_COMPLETE、控制传输只认 TRANSFER），
/// 于是队头一旦是 Port Status Change 或另一类完成事件，等待方就一直
/// 空转到超时；同时事件环继续累积，满 256 条后 QEMU 置 HSE/HCE，
/// 之后**所有**事件（含键鼠报表）不再投递 —— 现场正是
/// "登录提示符在、键盘永远没反应"（`usbsts=0x8001040`、`beat rep=0`）。
unsafe fn evt_pump_one(c: &mut XhciController) -> bool {
    let evt_ptr = (vmm::phys_win(c.evt_ring) as *mut Trb).add(c.evt_dequeue);
    let evt = Trb([
        read32(evt_ptr.cast::<u8>(), 0),
        read32(evt_ptr.cast::<u8>(), 4),
        read32(evt_ptr.cast::<u8>(), 8),
        read32(evt_ptr.cast::<u8>(), 12),
    ]);
    if evt.cycle() != c.evt_cycle {
        return false; // 无更多事件
    }
    match evt.trb_type() {
        TRB_EVT_CMD_COMPLETE => {
            c.cmd_seq = c.cmd_seq.wrapping_add(1);
            c.cmd_cc = evt.0[2] >> 24;
            c.cmd_slot = ((evt.0[3] >> 24) & 0xFF) as usize;
            c.cmd_done_trb = evt.0[0] as u64 | ((evt.0[1] as u64) << 32);
        }
        TRB_EVT_TRANSFER => {
            let cc = evt.0[2] >> 24;
            let epid = ((evt.0[3] >> 16) & 0x1F) as usize;
            let eslot = ((evt.0[3] >> 24) & 0xFF) as usize;
            let remaining = evt.0[2] & 0xFFFFFF;
            let done = evt.0[0] as u64 | ((evt.0[1] as u64) << 32);
            let i = (c.tf_total % TF_LOG as u64) as usize;
            c.tf_log[i] = TfDone {
                slot: eslot as u32,
                ep: epid as u32,
                cc,
                rem: remaining,
            };
            c.tf_total = c.tf_total.wrapping_add(1);
            // HID 中断 IN 报表:分发 + 重新装载(自服务)
            hid_transfer_event(c, eslot, epid, cc, remaining, done);
            // MSC bulk 传输完成:唤醒阻塞在 ep_wait 的命令线程
            msc_transfer_event(eslot, epid, cc, remaining);
        }
        // Port Status Change 等:端口由 tick 轮询覆盖，这里仅应答。
        _ => {}
    }
    evt_consume(c);
    true
}

/// 从 `seen` 起查找 (slot,ep) 的传输完成；找到返回 (cc, remaining)。
/// 无论是否命中都把 `seen` 推进到当前总数（事件不会被重复匹配）。
unsafe fn scan_tf(
    c: &XhciController,
    seen: &mut u64,
    slot: usize,
    ep: usize,
) -> Option<(u32, u32)> {
    let total = c.tf_total;
    while *seen < total {
        let e = c.tf_log[(*seen % TF_LOG as u64) as usize];
        *seen += 1;
        if e.slot as usize == slot && e.ep as usize == ep {
            *seen = total;
            return Some((e.cc, e.rem));
        }
    }
    None
}

/// 事件环 drain:处理全部待处理事件,ERDP 回写见 evt_consume。
/// 返回处理的事件数。
unsafe fn drain_events(c: &mut XhciController) -> usize {
    let mut count = 0usize;
    while count < 256 && evt_pump_one(c) {
        count += 1;
    }
    count
}

/// 提交命令并等完成事件(墙钟超时 5s——原生毫秒级,TCG 放大 ~30x 仍充裕;
/// 计数式自旋在原生/虚拟机速度差下语义漂移,墙钟才是真机正确的度量)。
unsafe fn cmd_wait(c: &mut XhciController, trb: Trb) -> Result<usize, ()> {
    cmd_wait_dl(c, trb, 5_000_000_000u64)
}

/// 带自定义超时的命令等待（端点复活路径用短超时：绝不在进程上下文里
/// 为一个坏端点持有 XHCI 锁自旋 5s）。
unsafe fn cmd_wait_dl(
    c: &mut XhciController,
    trb: Trb,
    timeout_ns: u64,
) -> Result<usize, ()> {
    let mut seen_seq = c.cmd_seq;
    let cmd_trb = cmd_submit(c, trb)? & !0xF;
    let deadline = ksupport::time::now_ns() + timeout_ns;
    while ksupport::time::now_ns() < deadline {
        // 统一 pump：任何事件类型都消费，队头不会卡住（见 evt_pump_one）。
        drain_events(c);
        if c.cmd_seq != seen_seq {
            seen_seq = c.cmd_seq;
            // **必须按 TRB 地址配对**：超时重试后，上一条命令的迟到完成
            // 事件同样会推进 seq；只看"有新完成"会把别人的结果当成自己的，
            // 从而拿错 slot/cc（后续按错槽位做 DMA 会踩坏任意内核内存）。
            if c.cmd_done_trb & !0xF == cmd_trb {
                let slot = c.cmd_slot;
                let cc = c.cmd_cc;
                if cc != CC_SUCCESS {
                    // 取证:完成码 + 槽位
                    ksupport::idt::serial_hex_line("[XHCI] cmd cc=", cc as u64);
                    ksupport::idt::serial_hex_line("[XHCI] cmd slot=", slot as u64);
                    return Err(());
                }
                return Ok(slot);
            }
        }
        core::hint::spin_loop();
    }
    ksupport::idt::serial_line("[XHCI] cmd timeout");
    Err(())
}

// -----------------------------------------------------------------------
// 控制传输(端点 0)
// -----------------------------------------------------------------------

/// 控制传输(端点 0)。
///
/// 单次尝试，失败时**不**推进 EP0 环的登记位置（调用方负责恢复+重试）。
unsafe fn control_transfer_once(
    c: &mut XhciController,
    slot: usize,
    setup: [u8; 8],
    data: *mut u8,
    data_len: usize,
    dir_in: bool,
) -> Result<usize, u32> {
    // 端点 0 环:复用命令环之后的专用页?骨架阶段:每槽一个 EP0 环,
    // 存放于 DCBAA[0] 之外的自管表(简化:固定复用 input_ctx 页之后)。
    // 这里用独立分配的 EP0 环页(登记在 SLOT_EP0 表)。
    let ep0_ring = ep_ring_for(c, slot, 1).map_err(|_| u32::MAX)?;
    let mut idx = ep_tail_cycle(slot, 1).0;
    let mut cycle = ep_tail_cycle(slot, 1).1;
    let base = vmm::phys_win(ep0_ring) as *mut Trb;
    // 控制 TD 整体同一 cycle 位(QEMU xhci_ring_fetch 只在 Link TRB TC 时
    // 翻转 ccs——曾把 Data/Status 写成 cycle^1 导致取环停在 Setup)。
    // 推进封装:跨 Link TRB(索引 63)时翻转 cycle 并回写 Link 的 cycle 位。
    macro_rules! emit {
        ($trb:expr) => {{
            write_trb(base.add(idx), &$trb);
            if idx + 1 >= RING_TRBS - 1 {
                // 跨 Link TRB：Link 必须承载**本圈**的 cycle。HC 此刻仍
                // 处于本圈，读到同值才认这条 Link 有效，并按 TC=1 自己
                // 翻转到下一圈。旧实现先 `cycle ^= 1` 再把**新** cycle
                // 写进 Link —— HC 在本圈看到反相 cycle，判定无效后永久
                // 停在环尾：EP0 从此所有控制传输失败（VID/PID 读不到、
                // HID 不再配置、USB 盘不再枚举），且每次启动是否跨过
                // 255 个 EP0 TRB 取决于枚举重试次数，故表现为"有概率
                // 登录不了"。与 ep_push_and_ring 的既有修复同一约定。
                let link = base.add(RING_TRBS - 1);
                let mut lt = Trb([
                    read32(link.cast::<u8>(), 0),
                    read32(link.cast::<u8>(), 4),
                    read32(link.cast::<u8>(), 8),
                    read32(link.cast::<u8>(), 12),
                ]);
                lt.0[3] = (lt.0[3] & !1) | cycle;
                write_trb(link, &lt);
                idx = 0;
                cycle ^= 1;
            } else {
                idx += 1;
            }
        }};
    }

    // Setup Stage(IDT=1,长度 8)
    let mut setup_trb = Trb::zero();
    setup_trb.0[0] = u32::from_ne_bytes([setup[0], setup[1], setup[2], setup[3]]);
    setup_trb.0[1] = u32::from_ne_bytes([setup[4], setup[5], setup[6], setup[7]]);
    setup_trb.0[2] = 8;
    setup_trb.0[3] = (TRB_TYPE_SETUP << 10) | (1 << 6) | cycle; // IDT|cycle
    emit!(setup_trb);

    // Data Stage(可选;DIR bit16:IN=1)
    if data_len > 0 {
        // DMA 地址必须经 dma_phys 换算:内核线程栈自 phys_win 别名化后
        // 是高端 VA(0xffff8000...),裸 VA 当 DMA 地址 = 18TB 垃圾物理,
        // 设备把数据 DMA 到虚无 → 描述符全零(VID/PID=0 根因)。
        let Some(dma) = dma_phys(data as u64) else { return Err(u32::MAX) };
        let mut data_trb = Trb::zero();
        data_trb.0[0] = dma as u32;
        data_trb.0[1] = (dma >> 32) as u32;
        data_trb.0[2] = data_len as u32;
        let dir_bit = if dir_in { 1 << 16 } else { 0 };
        data_trb.0[3] = (TRB_TYPE_DATA << 10) | dir_bit | cycle;
        emit!(data_trb);
    }

    // Status Stage:DIR(bit16)与数据阶段反向;IOC(bit5)置位才有完成
    // 事件——曾误把 bit5 当方向位,导致 IN 传输永不收到事件。
    let mut status_trb = Trb::zero();
    let dir_bit = if dir_in { 0 } else { 1 << 16 };
    status_trb.0[3] = (TRB_TYPE_STATUS << 10) | dir_bit | (1 << 5) | cycle;
    emit!(status_trb);
    ep_set_pos(slot, 1, idx, cycle);

    // 门铃:slot,target=1(EP0 出队)
    let db = doorbell_base(c);
    write32(db, (slot as usize) * 4, 1);

    // 等 Transfer Event(type 32,EP0)
    // BF6:20M 次纯自旋在设备停摆时是启动关键路径上的 1-2s 净浪费。
    // 加 500ms TSC 截止，每 64K 次迭代查一次（rdtsc+MSR 读，摊销开销
    // 可忽略）。TSC 未校准时 now_ns 回退 PIT ticks（内核期 IF=0 → 恒 0）
    // → 死线不可达 → 迭代上限兜底，双重判停先到者生效。
    let deadline = ksupport::time::now_ns().saturating_add(500_000_000);
    let mut seen = c.tf_total;
    let mut i = 0u32;
    loop {
        // 统一 pump：**所有**事件类型都要消费（见 evt_pump_one）。旧实现
        // 只吃 TRANSFER 事件，队头是 Port Status Change 时整个循环空转到
        // 超时，事件环随后积满 → HSE/HCE → 输入链整次启动静默。
        while evt_pump_one(c) {}
        if let Some((cc, bytes)) = scan_tf(c, &mut seen, slot, 1) {
            if cc != CC_SUCCESS {
                // cc=6 = STALL：设备按协议**明确拒绝**这个请求（例如
                // usb-tablet 不支持 boot 协议的 SET_PROTOCOL）。这不是
                // 暂时性错误，重试同一个请求只会再 STALL —— 早先的实现
                // 还每轮做 Reset Endpoint + Set TR Dequeue，既污染命令环
                // 又把启动拖长 1.5s。交由调用方决定是否忽略。
                ksupport::idt::serial_hex_line("[XHCI] xfer cc=", cc as u64);
                ksupport::idt::serial_hex_line(
                    "[XHCI] setup0=",
                    u32::from_ne_bytes([setup[0], setup[1], setup[2], setup[3]]) as u64,
                );
                ksupport::idt::serial_hex_line(
                    "[XHCI] setup1=",
                    u32::from_ne_bytes([setup[4], setup[5], setup[6], setup[7]]) as u64,
                );
                return Err(cc);
            }
            return Ok(if dir_in { data_len - bytes as usize } else { data_len });
        }
        i = i.wrapping_add(1);
        if (i & 0xFFFF) == 0 && ksupport::time::now_ns() >= deadline {
            break;
        }
        if i >= 20_000_000 {
            break;
        }
        core::hint::spin_loop();
    }
    ksupport::idt::serial_line("[XHCI] xfer timeout");
    Err(u32::MAX)
}

/// EP0 出错后的恢复：Reset Endpoint + Set TR Dequeue Pointer。
///
/// 现场（登录失败批次的整次启动 `[HID] pushed=0`）：枚举阶段的
/// GET_DESCRIPTOR(Device) 偶发返回 `cc=6`（USB Transaction Error，属于
/// 暂时性错误），旧实现直接 `fail!` 放弃端口 —— 于是**这一次启动再也
/// 没有任何 HID 输入**，而两个 CPU 都安安静静地停在 idle `hlt`（QMP
/// `info registers` 取证：两核 RIP 相同、HLT=1）。用户看到的现象就是
/// "登录提示符出来了，敲什么都没反应"。
///
/// 正确做法：事务错误是暂时的，复位端点点（清 HALTED）并把 dequeue 指针
/// 拨回登记位置，然后重试传输。
unsafe fn ep0_recover(c: &mut XhciController, slot: usize, settle_spins: u32) {
    let mut re = Trb::zero();
    re.0[3] = (TRB_TYPE_RESET_EP << 10) | ((slot as u32) << 24) | (1u32 << 16);
    let _ = cmd_wait_dl(c, re, 100_000_000);
    if let Some(ring) = ep_ring_of(slot, 1) {
        let (tail, cycle) = ep_tail_cycle(slot, 1);
        let deq = ring + (tail as u64) * TRB_SIZE as u64;
        let mut sd = Trb::zero();
        // dword0 只放队列指针（16B 对齐，低 4 位必须为 0）；DCS 在 dword3 bit0。
        sd.0[0] = deq as u32;
        sd.0[1] = (deq >> 32) as u32;
        sd.0[3] = (TRB_TYPE_SET_DEQ << 10) | ((slot as u32) << 24) | (1u32 << 16) | (cycle & 1);
        let _ = cmd_wait_dl(c, sd, 100_000_000);
    }
    // 超时/事务错误后设备退出错误状态需要一点时间；纯自旋（此处 IF=0，不能
    // 用定时器）。STALL 只是协议拒绝，Reset Endpoint 完成即已清 halt，
    // 调用方传 0 —— 否则每次启动都在 usb-tablet 上白烧 ~800ms。
    for _ in 0..settle_spins {
        core::hint::spin_loop();
    }
}

/// 控制传输：仅对**超时/事务错误**复位端点并重试（最多 3 次）。
///
/// STALL（cc=6）是设备对请求的**协议性拒绝**（例如 usb-tablet 不支持 boot
/// 协议的 SET_PROTOCOL）：重试同一个请求一定再 STALL，而每轮
/// Reset Endpoint + Set TR Dequeue 既烧掉命令环条目，也把启动拖长 1.5 s。
/// 这类错误直接返回，由调用方决定是否忽略。
unsafe fn control_transfer(
    c: &mut XhciController,
    slot: usize,
    setup: [u8; 8],
    data: *mut u8,
    data_len: usize,
    dir_in: bool,
) -> Result<usize, ()> {
    let mut attempt = 0u32;
    loop {
        match control_transfer_once(c, slot, setup, data, data_len, dir_in) {
            Ok(n) => return Ok(n),
            Err(cc) => {
                if cc == 6 {
                    // STALL：设备按协议拒绝本条请求，**不要**重试同一条。
                    // 但事务性 STALL 会把 EP0 置为 Halted：不复位端点，下一条
                    // 控制传输（如 SET_PROTOCOL 之后的 SET_IDLE）根本不会
                    // 产生完成事件，只能等 500ms 超时再走 ep0_recover ——
                    // usb-tablet 上实测每次启动白烧 ~1.1s。这里立即清 halt，
                    // 只付一次命令环往返（STALL 不需要额外的退出等待）。
                    ep0_recover(c, slot, 0);
                    return Err(());
                }
                attempt += 1;
                ksupport::idt::serial_hex_line("[XHCI] ep0 retry slot=", slot as u64);
                ksupport::idt::serial_hex_line("[XHCI] ep0 retry attempt=", attempt as u64);
                if attempt >= 3 {
                    return Err(());
                }
                ep0_recover(c, slot, 2_000_000);
            }
        }
    }
}

unsafe fn write_trb(dst: *mut Trb, trb: &Trb) {
    let ptr = dst.cast::<u32>();
    for (i, v) in trb.0.iter().enumerate() {
        if i == 3 {
            // cycle 位保留在写侧(EP0 环翻转逻辑已在 trb 构造时给出)
            write_volatile_u32(ptr.add(i), *v);
        } else {
            write_volatile_u32(ptr.add(i), *v);
        }
    }
}

// EP 环登记:每 (槽位,端点) 一个环页。ep=EPID(1=EP0,3=EP1 IN……)。
static EP_RINGS: SpinLock<Vec<(usize, usize, u64, usize, u32)>> = SpinLock::new(Vec::new()); // (slot, ep, ring_phys, tail, cycle)

unsafe fn ep_ring_for(c: &mut XhciController, slot: usize, ep: usize) -> Result<u64, ()> {
    let reg = EP_RINGS.lock();
    if let Some(&(_, _, ring, _, _)) = reg.iter().find(|(s, e, _, _, _)| *s == slot && *e == ep) {
        return Ok(ring);
    }
    drop(reg);
    let ring = ksupport::pmm::alloc_kind(ksupport::pmm::FrameKindTag::Below, 1u64 << 32, 0).ok_or(())?;
    core::ptr::write_bytes(vmm::phys_win(ring), 0, PAGE);
    // Link TRB(最后一个 TRB):type 6,指向环首,TC=1(跨环 cycle 翻转)
    let link = (vmm::phys_win(ring) as *mut Trb).add(RING_TRBS - 1);
    let mut link_trb = Trb::zero();
    link_trb.0[0] = ring as u32;
    link_trb.0[1] = (ring >> 32) as u32;
    link_trb.0[3] = (TRB_TYPE_LINK << 10) | (1 << 1) | 1; // TC|cycle=1
    write_trb(link, &link_trb);
    EP_RINGS.lock().push((slot, ep, ring, 0, 1));
    let _ = c;
    Ok(ring)
}

fn ep_tail_cycle(slot: usize, ep: usize) -> (usize, u32) {
    let reg = EP_RINGS.lock();
    reg.iter()
        .find(|(s, e, _, _, _)| *s == slot && *e == ep)
        .map(|(_, _, _, t, c)| (*t, *c))
        .unwrap_or((0, 1))
}

fn ep_set_pos(slot: usize, ep: usize, tail: usize, cycle: u32) {
    let mut reg = EP_RINGS.lock();
    if let Some(e) = reg.iter_mut().find(|(s, ee, _, _, _)| *s == slot && *ee == ep) {
        e.3 = tail;
        e.4 = cycle;
    }
}

fn ep_ring_of(slot: usize, ep: usize) -> Option<u64> {
    let reg = EP_RINGS.lock();
    reg.iter()
        .find(|(s, e, _, _, _)| *s == slot && *e == ep)
        .map(|(_, _, r, _, _)| *r)
}

/// 单 TRB 推进(中断 IN 装载用):写环尾→跨 Link 翻 cycle→响门铃。
unsafe fn ep_push_and_ring(c: &mut XhciController, slot: usize, ep: usize, trb: &mut Trb) {
    let Some(ring) = ep_ring_of(slot, ep) else { return };
    let (idx, mut cycle) = ep_tail_cycle(slot, ep);
    let base = vmm::phys_win(ring) as *mut Trb;
    trb.0[3] = (trb.0[3] & !1) | cycle;
    write_trb(base.add(idx), trb);
    let mut nidx = idx + 1;
    if nidx >= RING_TRBS - 1 {
        nidx = 0;
        // Link TRB 必须承载【本圈】cycle(消费侧视角):HC 走到环尾时
        // 仍处于本圈 cycle 态,读到同值才认有效,再按 TC=1 自行翻转进
        // 下一圈。此前把翻转后的【新】cycle 写进 Link → HC 在 Link 处
        // 判"未生效"永久停摆——HID 端点恰好 63 份报表(63 个 Normal TRB
        // + 1 Link)后输入全死,cjk.js 第 2 条命令冻结在第 15 字符的根因
        // (2026-10-13 256MB 转储字节级坐实:kbd EP 环 TRB0..62 cyc1 全
        // 消费、reload TRB0 cyc0 无人取、Link cyc0 vs HC 消费态 cyc1)。
        // 重写时点安全:发生在贴出本圈最后一个 TRB 的同时,HC 必然尚未
        // 走到 Link;下一圈回绕时再次按该圈 cycle 重写,跨圈永远有效。
        let link = base.add(RING_TRBS - 1);
        let mut lt = Trb([
            read32(link.cast::<u8>(), 0),
            read32(link.cast::<u8>(), 4),
            read32(link.cast::<u8>(), 8),
            read32(link.cast::<u8>(), 12),
        ]);
        lt.0[3] = (lt.0[3] & !1) | cycle;
        write_trb(link, &lt);
        cycle ^= 1;
    }
    ep_set_pos(slot, ep, nidx, cycle);
    let db = doorbell_base(c);
    write32(db, slot * 4, ep as u32);
}

/// 释放槽位的全部环登记(disable_slot 配对)。
fn ep_rings_remove(slot: usize) {
    EP_RINGS.lock().retain(|(s, _, _, _, _)| *s != slot);
}

// -----------------------------------------------------------------------
// USB HID(P5):boot 协议键盘/鼠标
//   枚举后读配置描述符识别接口类 3;SET_PROTOCOL(boot)+SET_IDLE;
//   Configure Endpoint 使能中断 IN 端点;常驻 Normal TRB 轮询,
//   Transfer Event(短包/完成)由 drain_events 分发。
// -----------------------------------------------------------------------

/// HID 设备登记。kind: 1=键盘(boot 报表) 2=鼠标(tablet)。
static HID_XFER: AtomicU64 = AtomicU64::new(0);

struct HidDev {
    slot: usize,
    ep: usize,
    kind: u8,
    buf: u64, // 报表缓冲(≤8B,DMA)
    /// 连续传输错误次数(成功一次即清零)。
    errs: u32,
    /// 退避截止时刻(ns,0=未退避)。到期后由 hid_report_pop 的 100ms
    /// 轮询节奏重装端点——绝不在 IRQ 上下文里重试(见 hid_transfer_event)。
    parked_until: u64,
    /// 已向端点装载、尚未收到完成事件的 TRB 数(流水线深度)。
    out: u32,
    /// 最近一次收到本端点完成事件的时刻(ns)。空闲守护用它判断
    /// "有在途 TD 却很久没有任何完成"——那是门铃/TRB 贴出时机被漏掉。
    last_evt: u64,
}

/// 中断 IN 端点的**流水线深度**。真实 HCD 从不"一次只挂一个 TRB"：
/// 完成事件一旦丢一个（事件环被挤、IRQ 丢失、drain 晚一步），单 TRB
/// 模型就永久没有后续装载，控制器停在没 TRB 的槽上再也不投报表——
/// 实测表现就是"打几个字之后键盘+鼠标一起静默，beat 计数冻结"。
/// 挂 3 个 TRB 等于容许丢 2 个完成事件而不停摆，与 Linux usb_submit_urb
/// 的队列语义一致。深度 >1 的另一个作用：设备在"没有 TRB 可投"时会把
/// 这次报表**丢掉**（QEMU usb-kbd 就是按当前键状态现生成报表），单 TRB
/// 下快速连打必然丢键（实测 `echo jklm` 偶发只剩 `echo `，与用户报的
/// "打 l 出 k / 打 k 消失 j" 同源）；多挂几笔让每份报表都有落点。
const HID_DEPTH: u32 = 3;
/// 每个 HID 设备的报文缓冲槽位数（8B × 8 = 64B，取自同一页）。
const HID_BUF_SLOTS: usize = 8;

static HID_DEVS: SpinLock<Vec<HidDev>> = SpinLock::new(Vec::new());

// HID 类驱动(usage→scancode 解码、差分去抖)在用户态 usbdrv——内核只
// 收原始中断端点报表进环,usbdrv 经 SYS_UDRV_HID_READ 取走解码后注入。

/// 原始 HID 报表环(IRQ 生产 / HID_READ 消费)。满则丢最旧(输入流
/// 宁可丢帧不可阻塞 IRQ 上下文)。
struct HidReport {
    kind: u8, // 1=键盘 2=鼠标
    len: u8,
    data: [u8; 8],
}

/// 原始 HID 报表环（IRQ 生产 / HID_READ 消费）。
///
/// **无锁 SPSC**：生产者是事件环抽取（可能在 IRQ 上下文），消费者是类驱动
/// 的 `SYS_UDRV_HID_READ`。旧实现是 `SpinLock<Vec<_>>` + `try_lock`：
/// 生产者拿不到锁就 **直接丢这份报表**——类驱动持锁的那一瞬间正好到达的
/// 按键会永久消失。实测现象是"提示符出来了、`root` 也回显了，但回车丢"，
/// 于是登录永远走不到 `Password:`，也没有任何错误日志。
///
/// 满则丢最旧（输入流宁可丢帧不可阻塞 IRQ），与旧行为一致。
const HID_RING_CAP: usize = 64;

struct HidRing {
    buf: UnsafeCell<[HidReport; HID_RING_CAP]>,
    /// 消费者推进（Append 头）
    head: AtomicU32,
    /// 生产者推进
    tail: AtomicU32,
}
unsafe impl Sync for HidRing {}

static HID_RING: HidRing = HidRing {
    buf: UnsafeCell::new(
        [const {
            HidReport {
                kind: 0,
                len: 0,
                data: [0u8; 8],
            }
        }; HID_RING_CAP],
    ),
    head: AtomicU32::new(0),
    tail: AtomicU32::new(0),
};

/// 等待报表的驱动线程(单消费者;irq 灌入时立即唤醒)。
static HID_WAITER: SpinLock<Option<(u32, u32)>> = SpinLock::new(None);

fn hid_waiter_wake() {
    // IRQ 上下文:HID_WAITER 是自旋锁,锁被本核被打断的持有者
    // (类驱动正在登记等待者)占用时,阻塞自旋 = 整机死锁。try 拿不到
    // 就跳过——登记方随后自带兜底定时器阻塞,定时器到期自愈,不丢唤醒。
    let waiter = HID_WAITER
        .try_lock()
        .and_then(|mut w| w.take());
    if let Some((pid, tid)) = waiter {
        // 撤销兜底定时器(防双份唤醒)再唤醒;表锁/堆锁被占用时
        // 由 sched 延迟环 tick 冲刷,IRQ 内绝不阻塞。
        ksupport::sched::cancel_and_wake_irq_safe(pid, tid);
    }
}

/// 诊断：HID 报表进环次数 / 因环满被丢弃次数（键盘输入链路第一段）。
pub static HID_PUSHED: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
pub static HID_DROPPED: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
/// 诊断：SYS_UDRV_HID_READ 被调用次数（对照 push，判断弹出是否另有来源）。
pub static HID_POPS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

fn hid_ring_push(kind: u8, data: &[u8]) {
    let tail = HID_RING.tail.load(AtomicOrdering::Relaxed) as usize;
    let head = HID_RING.head.load(AtomicOrdering::Acquire) as usize;
    let next = (tail + 1) % HID_RING_CAP;
    // 满：丢最旧（推进消费者头），保证"最新按键一定进环"。
    if next == head {
        HID_DROPPED.fetch_add(1, AtomicOrdering::Relaxed);
        HID_RING
            .head
            .store(((head + 1) % HID_RING_CAP) as u32, AtomicOrdering::Release);
    }
    let mut d = [0u8; 8];
    let n = data.len().min(8);
    d[..n].copy_from_slice(&data[..n]);
    unsafe {
        let slot = (*HID_RING.buf.get()).as_mut_ptr().add(tail);
        core::ptr::write(
            slot,
            HidReport {
                kind,
                len: n as u8,
                data: d,
            },
        );
    }
    HID_PUSHED.fetch_add(1, AtomicOrdering::Relaxed);
    HID_RING
        .tail
        .store(next as u32, AtomicOrdering::Release);
    // 报表进环后立即唤醒等待的类驱动(IRQ 上下文)
    hid_waiter_wake();
}

/// 弹出一份报表；空返回 false。无锁，永不与生产者互斥。
fn hid_ring_pop(out: &mut HidReport) -> bool {
    let head = HID_RING.head.load(AtomicOrdering::Relaxed) as usize;
    let tail = HID_RING.tail.load(AtomicOrdering::Acquire) as usize;
    if head == tail {
        return false;
    }
    unsafe {
        *out = core::ptr::read((*HID_RING.buf.get()).as_ptr().add(head));
    }
    HID_RING
        .head
        .store(((head + 1) % HID_RING_CAP) as u32, AtomicOrdering::Release);
    true
}

/// SYS_UDRV_HID_READ:弹出至多一份原始报表;无报表返回 false(调用方
/// 可登记等待者后阻塞,见 hid_waiter_register)。
/// 长时间彻底没报表时的端点重同步（进程上下文，最多 1 次/2s）。
///
/// 现场：一次连续敲键的**末尾**之后，中断 IN 端点不再产出任何 Transfer
/// Event——环里那条常驻 TRB 的 cycle 与 HC 的 dequeue 态对不上，HC 认为
/// 它是"未生效"的，于是既不完成也不报错，键盘输入永久静默，而别的
/// 一切（存储/鼠标/其它端点）都正常。这里用 xHCI 的服务级动作把 HC 的
/// dequeue 拉回我们的 tail/cycle，再贴一条常驻 Normal TRB。
///
/// **只做 Set TR Dequeue，不做 Reset Endpoint**：Reset Endpoint 只对
/// Halted（停住）的端点合法，对仍在 Running 的环会回 Context State
/// Error(cc=19)——现场就是"复活的命令全被拒，输入永久静默"。对一个只是
/// 丢失/错位 dequeue 的端点，SET_DEQ 足够（Linux xhci 的 set_tr_dequeue
/// 路径同理）。
fn hid_resync_silent() {
    // 关掉（保留函数以便回归时开启）：流水线深度已经覆盖"丢 1~3 个完成
    // 事件"的情形，而这里的 Set TR Dequeue 会在每次静默期把 QEMU 的端点
    // dequeue 拽到我们提前装好的 tail 上——等于把在途 TD 丢掉、再往后装
    // 一批，QEMU 侧却回 cc=0x13(19, Context State Error)，端点越拖越歪。
    // 实测串口：每 2s 一次 cc=0x13，tail 从 62 一路涨到 78，键盘再无报表。
    const RESYNC_ENABLED: bool = false;
    if !RESYNC_ENABLED {
        return;
    }
    let now = ksupport::time::now_ns();
    let last = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(HID_LAST_OK_NS)) };
    let done = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(HID_LAST_RESYNC_NS)) };
    if last == 0 {
        return;
    }
    // HCE 清位仍保留在下面（它确实是整条事件流停摆的信号），但**不做按
    // 300ms 的快速重试**：实测 QEMU 一旦置了 HCE，W1C 清掉后立刻又被置回，
    // 高频重试只会刷爆串口、拖慢整个系统（cmd 环被自己打满），
    // 输入一点也没恢复。仍然回到"静默窗口内做一次"的低频策略。
    let quiet = now.saturating_sub(last);
    if quiet < 2_000_000_000 || quiet > 30_000_000_000 || done >= last {
        return;
    }
    let hce = false;
    let targets: Vec<(usize, usize, u64)> = {
        let reg = HID_DEVS.lock();
        reg.iter()
            // HCE 是整条事件流停摆：键盘和鼠标端点都要重指；单纯静默时只
            // 收拾键盘（鼠标端点频繁空闲，没必要动它）。
            .filter(|d| hce || d.kind == 1)
            .map(|d| (d.slot, d.ep, d.buf))
            .collect()
    };
    if targets.is_empty() {
        return;
    }
    let Some(mut guard) = XHCI.try_lock() else { return };
    let Some(c) = guard.as_mut() else { return };
    unsafe {
        // HCE(USBSTS bit12) 是 RW1C：一旦置位，控制器就不再投递任何事件
        // （键鼠一起静默），但它**不是** run/stop 状态，没必要为此复位控制器
        // （复位会打断挂在同一条 USB 上的根文件系统）。写 1 清位即可恢复投递。
        if read32(c.base, 0x04) & (1 << 12) != 0 {
            write32(c.base, 0x04, 1 << 12);
            ksupport::diag_record(8, 0x33, 1, 0, 0);
        }
    }
    for (slot, ep, buf) in targets {
        unsafe {
            let mut cc = 0u64;
            if let Some(ring) = ep_ring_of(slot, ep) {
                let (tail, cycle) = ep_tail_cycle(slot, ep);
                let deq = ring + (tail as u64) * TRB_SIZE as u64;
                let mut sd = Trb::zero();
                // 参数 dword0 = 队列指针（16B 对齐，低 4 位必须为 0）；
                // Dequeue Cycle State(DCS) 是 **dword3 的 bit0**。把 cycle 或进
                // dword0 会让指针变成奇数地址，控制器判非法并置 HCE，事件环
                // 整体停摆（键鼠一起死）。
                sd.0[0] = deq as u32;
                sd.0[1] = (deq >> 32) as u32;
                sd.0[3] = (TRB_TYPE_SET_DEQ << 10)
                    | ((slot as u32) << 24)
                    | ((ep as u32) << 16)
                    | (cycle & 1);
                cc = if cmd_wait_dl(c, sd, 100_000_000).is_err() { 1 } else { 0 };
                // 重指成功后端点里已无在途 TD：记账清零并重新补满流水线
                {
                    let mut reg = HID_DEVS.lock();
                    if let Some(d) = reg.iter_mut().find(|d| d.slot == slot && d.ep == ep) {
                        d.out = 0;
                    }
                }
                hid_arm_topup(c, slot, ep);
            }
            ksupport::diag_record(8, 0x32, slot as u64, ep as u64, cc);
        }
    }
    unsafe {
        core::ptr::write_volatile(core::ptr::addr_of_mut!(HID_LAST_RESYNC_NS), now);
    }
}

/// 空闲门铃守护：端点里明明有在途 TD，却长时间没有任何完成事件时，
/// 把该端点的门铃再响一次。
///
/// 严格幂等：门铃只是"告诉 HC 去看环"，重复写不改变环/dequeue 的语义，
/// 因此**不会丢数据**（相比 Reset Endpoint 的重同步路径更安全）。
/// 用来兜住"新 TRB 已贴进环、但这一拍的门铃被漏掉"的情况——现场形态
/// 是打若干个字后报表彻底不来、`pop` 计数冻结、端点又没有报错。
fn hid_bell_kick(c: &mut XhciController) {
    let now = ksupport::time::now_ns();
    let due: Vec<(usize, usize)> = {
        let reg = HID_DEVS.lock();
        reg.iter()
            .filter(|d| {
                d.out > 0
                    && d.parked_until == 0
                    && now.saturating_sub(d.last_evt) > 600_000_000
            })
            .map(|d| (d.slot, d.ep))
            .collect()
    };
    if due.is_empty() {
        return;
    }
    unsafe {
        let db = doorbell_base(c);
        for (slot, ep) in due.iter().copied() {
            write32(db, slot * 4, ep as u32);
        }
    }
    let mut reg = HID_DEVS.lock();
    for (slot, ep) in due {
        if let Some(d) = reg.iter_mut().find(|d| d.slot == slot && d.ep == ep) {
            // 前推水位：每个停滞窗口最多补响一次，不刷屏。
            d.last_evt = now;
        }
    }
}

pub fn hid_report_pop(kind_out: &mut u32, buf: &mut [u8; 8]) -> bool {    // 退避到期的中断端点在**这里**复活,不在 IRQ 上下文重试。
    // 本函数由类驱动(usbdrv)以 ~100ms 周期调用,天然限速:即使端点
    // 彻底坏了,最多 10 次/秒的复位尝试,不会形成中断风暴。
    hid_revive_parked();
    // 事件环兜底抽取。
    //
    // MSI-X 中断一旦丢失(QEMU 事件环满后会停发中断,只把事件写进环里;
    // 真机上 INTx/MSI 也可能丢),中断上下文的 drain_events 就永不再执行:
    // 环里明明躺着 HID 报表,却没人取——**键盘输入永久消失,而系统其它
    // 一切正常**(tty 在 poll、usbdrv 在轮询、shell 在等输入)。这正是
    // shfeat "命令回显到一半再也不动"的现场形态。
    //
    // 类驱动每 ~100ms 调本函数,正好作为独立的轮询兜底:顺手 drain 一次
    // 事件环,中断丢了也能在 100ms 内补上。try_lock 拿不到(IRQ 正持有)
    // 就跳过,下个周期再说。
    if let Some(mut g) = XHCI.try_lock() {
        if let Some(c) = g.as_mut() {
            unsafe {
                drain_events(c);
            }
            hid_bell_kick(c);
        }
    }
    let now = ksupport::time::now_ns();
    // 环里没报表 = 端点可能已经静默失效，做一次限速重同步（有数据不打扰）。
    if HID_RING.head.load(AtomicOrdering::Acquire) == HID_RING.tail.load(AtomicOrdering::Acquire) {
        hid_resync_silent();
    }
    // 长时间没报表时**不要**去"重贴 tail"：`ep_tail_cycle` 指向的是
    // **下一个空闲槽**，已武装的 TRB 在 tail-1。往 tail 写 TRB 等于多武装
    // 一个 → 每个按键产生两次完成 → 报表错乱/首字符丢失（实测 dactest
    // 被打成 actest）。端点的野状态交给"错误退避 + 复活"那条路径。
    // 无锁弹出：不再与 IRQ 生产者互斥，也不会因为锁被占用而假报"没有数据"。
    let mut rep = HidReport {
        kind: 0,
        len: 0,
        data: [0u8; 8],
    };
    if hid_ring_pop(&mut rep) {
        let n = HID_POPS.fetch_add(1, AtomicOrdering::Relaxed);
        // 实例对照（前 4 次）：pop 侧看到的静态地址必须与 tick 侧一致。
        if n < 4 {
            ksupport::idt::serial_hex_line("[DIAG] pop_self=", &XHCI as *const _ as u64);
            ksupport::idt::serial_hex_line("[DIAG] pop_push=", &HID_PUSHED as *const _ as u64);
            ksupport::idt::serial_hex_line("[DIAG] pop_n=", n + 1);
        }
        *kind_out = rep.kind as u32;
        *buf = rep.data;
        unsafe {
            HID_LAST_OK_NS = now;
        }
        return true;
    }
            // 长时间没有报表时打一次现场(最多 3 次):事件环游标/期望 cycle/
            // 前 4 槽原始 dword/IMAN。用于区分"环里没事件(设备没投)"与
            // "环里有事件但游标/cycle 错位"。
            unsafe {
                if HID_FIRST_NS == 0 {
                    HID_FIRST_NS = now;
                }
                if HID_LAST_OK_NS == 0 {
                    HID_LAST_OK_NS = now;
                }
                // HCE/HSE 自愈（0005 §12.42）：**只有控制器真的报了致命错误**
                // （USBSTS.HCE/HSE）才复位。旧实现只看"2s 没有 HID 报表"——
                // 而测试/无输入时 HID 本来就没有报表，于是每 10s 复位一次
                // xHCI；本机的根文件系统正挂在这条 USB 控制器上（QEMU USB
                // HARDDRIVE），周期复位会打断/丢失正在进行的块 I/O，表现为
                // 偶发 EIO、输入停摆、命令回显到一半卡住。
                // HCE/HSE 恢复：Linux 的 xhci 只有**一条**路——检测到控制器级
                // 错误就 halt → HCRST → 重建命令环/事件环/DCBAA → 重新枚举端口，
                // 不做"保住正在跑的存储所以别复位"的特殊分支（存储设备复位后
                // 由类驱动重新枚举、块层重发 I/O）。这里与之一致：只要 USBSTS
                // 报了 HCE/HSE 就复位，限速 3s，不等"静默 2s"（等到的常常已经
                // 是死局，HCE 的 W1C 在 QEMU 上会被立刻置回）。
                {
                    static LAST_HCE_FIX_NS: AtomicU64 = AtomicU64::new(0);
                    let last_fix = LAST_HCE_FIX_NS.load(AtomicOrdering::Relaxed);
                    if now.saturating_sub(last_fix) > 3_000_000_000 {
                        let faulted = XHCI
                            .try_lock()
                            .and_then(|g| g.as_ref().map(|c| read32(c.oper, OP_USBSTS) & (STS_HCE | STS_HSE) != 0))
                            .unwrap_or(false);
                        if faulted {
                            LAST_HCE_FIX_NS.store(now, AtomicOrdering::Relaxed);
                            let _ = recover_controller();
                        }
                    }
                }
                // 停滞 2 s 的定点取证：只拍"事件环此刻长什么样"这几行。
                // 这是 §12.11.17 的最后一环——QEMU trace 已证明事件被入队而
                // 我们看不见，这里要拿到"我们卡在哪个索引/期望什么 cycle/
                // 硬件写的 TRB 是什么样"，才能判定是 cycle 错位、ERDP/EHB
                // 处理问题，还是硬件根本没写到我们看的位置。
                {
                    // stall 取证打印开关：默认关闭以免刷屏；排障时改回 true。
                    const STALL_DUMP: bool = false;
                    static STALL_N: AtomicU32 = AtomicU32::new(0);
                    if STALL_DUMP
                        && now.saturating_sub(HID_FIRST_NS) > 20_000_000_000
                        && now.saturating_sub(HID_LAST_OK_NS) > 2_000_000_000
                        && STALL_N.load(AtomicOrdering::Relaxed) < 6
                    {
                        if let Some(g) = XHCI.try_lock() {
                            if let Some(c) = g.as_ref() {
                                if STALL_N.fetch_add(1, AtomicOrdering::Relaxed) < 6 {
                                    ksupport::idt::serial_hex_line(
                                        "[XR] stall deq=",
                                        c.evt_dequeue as u64,
                                    );
                                    ksupport::idt::serial_hex_line(
                                        "[XR] stall cyc=",
                                        c.evt_cycle as u64,
                                    );
                                    let erdp = read64(runtime_base(c).add(0x20), 0x18);
                                    ksupport::idt::serial_hex_line("[XR] stall erdp=", erdp);
                                    ksupport::idt::serial_hex_line(
                                        "[XR] stall usbsts=",
                                        read32(c.oper, OP_USBSTS) as u64,
                                    );
                                    let p =
                                        (c.evt_ring as *mut u32).add(c.evt_dequeue * 4).cast::<u8>();
                                    for (k, off) in
                                        [(0u64, 0usize), (1, 4), (2, 8), (3, 12)]
                                    {
                                        let v = read32(p, off) as u64;
                                        ksupport::idt::serial_hex_line(
                                            "[XR] stall d=",
                                            (k << 32) | v,
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
                // 只在"系统已经跑起来（≥45s，启动/登录期不算）+ 空闲 ≥3s"
                // 时取证，避免配额被启动期的正常空闲吃掉。
                if HID_DIAG
                    && now.saturating_sub(HID_FIRST_NS) > 20_000_000_000
                    && now.saturating_sub(HID_LAST_OK_NS) > 3_000_000_000
                    && HID_DIAG_N < 200
                    && now.saturating_sub(HID_LAST_DIAG_NS) > 5_000_000_000
                {
                    HID_DIAG_N += 1;
                    HID_LAST_DIAG_NS = now;
                    if let Some(mut g) = XHCI.try_lock() {
                        if let Some(c) = g.as_mut() {
                            ksupport::idt::serial_hex_line("[XR] deq=", c.evt_dequeue as u64);
                            ksupport::idt::serial_hex_line("[XR] cycle=", c.evt_cycle as u64);
                            ksupport::idt::serial_hex_line("[XR] ring=", c.evt_ring);
                            let erdp = read64(runtime_base(c).add(0x20), 0x18);
                            ksupport::idt::serial_hex_line("[XR] erdp=", erdp);
                            for i in 0..4usize {
                                let p = (c.evt_ring as *mut u32).add(i * 4).cast::<u8>();
                                let d2 = read32(p, 8) as u64;
                                let d3 = read32(p, 12) as u64;
                                ksupport::idt::serial_hex_line("[XR] d2=", d2);
                                ksupport::idt::serial_hex_line("[XR] d3=", d3);
                            }
                            let iman = read32(runtime_base(c).add(0x20), 0) as u64;
                            ksupport::idt::serial_hex_line("[XR] iman=", iman);
                            // USBSTS:bit3=HSE(事件环满)、bit2=EINT、bit12=HCE。
                            // HSE 置位意味着"硬件认为环满了"→ 之后所有事件都
                            // 不再写入 → HID 整次启动无声。
                            let usbsts = read32(c.oper, OP_USBSTS) as u64;
                            ksupport::idt::serial_hex_line("[XR] usbsts=", usbsts);
                            let cmd = read32(c.oper, OP_USBCMD) as u64;
                            ksupport::idt::serial_hex_line("[XR] usbcmd=", cmd);
                            // 事件游标处的 TRB（判断是"空环"还是"错位"）
                            let cur = (c.evt_ring as *mut u32).add(c.evt_dequeue * 4).cast::<u8>();
                            ksupport::idt::serial_hex_line("[XR] curd3=", read32(cur, 12) as u64);
                            ksupport::idt::serial_hex_line("[XR] curd2=", read32(cur, 8) as u64);
                            // HID 端点环状态：tail/cycle + tail 处 TRB + Link TRB
                            // 的 cycle。QEMU 只认"cycle 与本圈一致"的 TRB，tail
                            // 失配就是"TRB 没被武装"（永远不会有完成事件）。
                            let devs: Vec<(usize, usize)> = HID_DEVS
                                .lock()
                                .iter()
                                .map(|d| (d.slot, d.ep))
                                .collect();
                            for (slot, ep) in devs {
                                ksupport::idt::serial_hex_line("[XH] slotep=", ((slot as u64) << 32) | ep as u64);
                                if let Some(ring) = ep_ring_of(slot, ep) {
                                    let (tail, cyc) = ep_tail_cycle(slot, ep);
                                    let base = vmm::phys_win(ring) as *mut u8;
                                    ksupport::idt::serial_hex_line("[XH] tail=", tail as u64);
                                    ksupport::idt::serial_hex_line("[XH] cyc=", cyc as u64);
                                    let tp = base.add(tail * TRB_SIZE);
                                    ksupport::idt::serial_hex_line("[XH] taild3=", read32(tp, 12) as u64);
                                    // 已武装的那一笔 TRB（tail-1）：d3 含 type/IOC/cycle，
                                    // 与环的 cyc 不一致就是"TRB 没被硬件认"。
                                    let armed = (tail + RING_TRBS - 1) % RING_TRBS;
                                    let ap = base.add(armed * TRB_SIZE);
                                    ksupport::idt::serial_hex_line("[XH] armd3=", read32(ap, 12) as u64);
                                    let lp = base.add((RING_TRBS - 1) * TRB_SIZE);
                                    ksupport::idt::serial_hex_line("[XH] linkd3=", read32(lp, 12) as u64);
                                }
                            }
                            ksupport::idt::serial_hex_line(
                                "[XR] hid=",
                                HID_DEVS.lock().len() as u64,
                            );
                        }
                    }
                    return false;
                }
            }
    false
}

/// 上次成功弹出报表的时刻(ns) / 现场诊断配额（见 hid_report_pop）。
static mut HID_LAST_OK_NS: u64 = 0;
/// 上次 [XR]/[XH]/[XD] 现场输出的时刻（避免每 100ms 刷一遍）。
static mut HID_LAST_DIAG_NS: u64 = 0;
/// 上次静默重同步时刻：每个"活跃→静默"窗口只重同步一次，正常空闲不刷屏。
static mut HID_LAST_RESYNC_NS: u64 = 0;
static mut HID_FIRST_NS: u64 = 0;
static mut HID_DIAG_N: u32 = 0;

/// HID 现场 dump 开关（默认关闭，编译期消除）。排查"输入永久停"时置 true：
/// 空闲 3s 后打事件环游标/cycle、游标处 TRB、各 HID 端点环 tail/cycle/TRB。
const HID_DIAG: bool = false;

/// 复活被退避的中断 IN 端点。
///
/// 现场（shfeat 必现"输入永久停"）：快速连打几十条命令后 HID 环打满，
/// QEMU 对中断 IN 端点回一次 `cc=6`(Stall)——原实现在这里把端点从
/// HID_DEVS 里 **永久摘除**，之后再没有任何报表被重装/投递：键盘输入
/// 永久死亡，而 usbdrv 仍在 100ms 轮询空环、tty 仍在 poll、shell 仍在
/// 等输入——全系统看着都活着，就是没有一个字符进 kbdout。这就是
/// "命令回显到一半突然不动、提示符再也不回来"的真因。
///
/// 正确做法（xHCI 6.2.3）：Stall 会把端点置 HALTED，光重装 TRB 无效，
/// 必须先 Reset Endpoint 再 Set TR Dequeue Pointer 后才能重新装载。
fn hid_revive_parked() {
    let now = ksupport::time::now_ns();
    let due: Vec<(usize, usize, u64)> = {
        let reg = HID_DEVS.lock();
        reg.iter()
            .filter(|d| d.parked_until != 0 && now >= d.parked_until)
            .map(|d| (d.slot, d.ep, d.buf))
            .collect()
    };
    if due.is_empty() {
        return;
    }
    // IRQ 上下文正持锁就跳过：下个 100ms 轮到再试。
    let Some(mut guard) = XHCI.try_lock() else { return };
    let Some(c) = guard.as_mut() else { return };
    for (slot, ep, buf) in due {
        unsafe {
            // 1) 复位端点：清 HALTED
            let mut re = Trb::zero();
            re.0[3] = (TRB_TYPE_RESET_EP << 10) | ((slot as u32) << 24) | ((ep as u32) << 16);
            let _ = cmd_wait_dl(c, re, 100_000_000);
            // 2) 重设 dequeue 指针（DCS = 环当前 cycle）
            if let Some(ring) = ep_ring_of(slot, ep) {
                let (tail, cycle) = ep_tail_cycle(slot, ep);
                let deq = ring + (tail as u64) * TRB_SIZE as u64;
                let mut sd = Trb::zero();
                sd.0[0] = deq as u32;
                sd.0[1] = (deq >> 32) as u32;
                sd.0[3] = (TRB_TYPE_SET_DEQ << 10)
                    | ((slot as u32) << 24)
                    | ((ep as u32) << 16)
                    | (cycle & 1);
                let _ = cmd_wait_dl(c, sd, 100_000_000);
            }
            // 3) 复位后端点里没有任何在途 TD：记账清零，再补满流水线
            {
                let mut reg = HID_DEVS.lock();
                if let Some(d) = reg.iter_mut().find(|d| d.slot == slot && d.ep == ep) {
                    d.out = 0;
                }
            }
            hid_arm_topup(c, slot, ep);
        }
        {
            let mut reg = HID_DEVS.lock();
            if let Some(d) = reg.iter_mut().find(|d| d.slot == slot && d.ep == ep) {
                d.parked_until = 0;
                d.errs = 0;
            }
        }
        ksupport::idt::serial_hex_line("[XHCI] hid ep revived slot=", slot as u64);
    }
}

/// 登记报表等待线程(空手 hid_read 时;配合 syscall 返回后线程阻塞)。
pub fn hid_waiter_register(pid: u32, tid: u32) {
    *HID_WAITER.lock() = Some((pid, tid));
}

/// Transfer Event 分发(drain_events 调用):HID 报表消费 + 重新装载。
/// Transfer Event 分发(drain_events 调用):HID 报表消费 + 重新装载。
/// 把 HID 端点的流水线补到 `HID_DEPTH` 笔。每个 TRB 用**独立**的报文
/// 缓冲槽(`buf + slot*8`)，避免两个在途 TD 写同一块 DMA 内存导致
/// 后一个覆盖前一个、按键变成重复帧。
unsafe fn hid_arm_topup(c: &mut XhciController, slot: usize, ep: usize) {
    loop {
        let (base_buf, out) = {
            let mut reg = HID_DEVS.lock();
            match reg.iter_mut().find(|d| d.slot == slot && d.ep == ep) {
                Some(d) if d.out < HID_DEPTH => (d.buf, d.out),
                _ => return,
            }
        };
        let (tail, cycle) = ep_tail_cycle(slot, ep);
        let b = base_buf + ((tail % HID_BUF_SLOTS) as u64) * 8;
        let mut t = Trb::zero();
        t.0[0] = b as u32;
        t.0[1] = (b >> 32) as u32;
        t.0[2] = 8;
        t.0[3] = (TRB_TYPE_NORMAL << 10) | (1 << 5); // IOC
        // 环未登记时 ep_push_and_ring 直接返回，别记账。
        if ep_ring_of(slot, ep).is_none() {
            return;
        }
        ep_push_and_ring(c, slot, ep, &mut t);
        let _ = cycle;
        if let Some(d) = HID_DEVS.lock().iter_mut().find(|d| d.slot == slot && d.ep == ep) {
            d.out = out + 1;
        }
    }
}

unsafe fn hid_transfer_event(
    c: &mut XhciController,
    slot: usize,
    ep: usize,
    cc: u32,
    remaining: u32,
    done_trb: u64, // 完成事件携带的 TRB 指针(QEMU 实际消费位置)
) {
    let found = {
        let reg = HID_DEVS.lock();
        reg.iter().position(|d| d.slot == slot && d.ep == ep)
    };
    let Some(i) = found else { return };
    HID_XFER.fetch_add(1, AtomicOrdering::Relaxed);
    // 记下"这个端点还活着"的时刻（空闲守护据此判断停滞）。
    {
        let now = ksupport::time::now_ns();
        let mut reg = HID_DEVS.lock();
        if let Some(d) = reg.get_mut(i) {
            d.last_evt = now;
        }
    }
    let (kind, buf) = {
        let reg = HID_DEVS.lock();
        (reg[i].kind, reg[i].buf)
    };
    // 完成事件指向的 TRB 自己的 DMA 缓冲（流水线下每笔 TRB 缓冲不同，
    // 不能再用登记里那一个"共用 buf"）。
    let dma = unsafe {
        let p = vmm::phys_win(done_trb & !0xF) as *mut u8;
        (read32(p, 0) as u64) | ((read32(p, 4) as u64) << 32)
    };
    let dma = if dma == 0 { buf } else { dma };
    // 这笔 TRB 已不再在途：计数减一。
    {
        let mut reg = HID_DEVS.lock();
        if let Some(d) = reg.get_mut(i) {
            d.out = d.out.saturating_sub(1);
        }
    }
    if cc != CC_SUCCESS && cc != 13 {
        // 传输错误(如 QEMU 环满后的 cc=6 Stall)。
        //
        // **绝不能像以前那样永久摘除端点**：摘除后没有任何人再重装 TRB，
        // 键盘输入永久死亡，而类驱动/tty 都还在正常轮询——症状是"命令
        // 回显到一半卡住、提示符再也不回来"，看起来像整机卡死，实际只是
        // 输入端点被自己关掉了（shfeat 必现，实测）。
        //
        // 也不能在 IRQ 上下文里立刻重试：错误→重装→再错误是无限中断
        // 风暴（会吃光 CPU）。所以：前 2 次立即重装（瞬时错误自愈），
        // 第 3 次起退避 1s，由 hid_report_pop 的 100ms 轮询节奏复活
        // （最多 1 次/s，见 hid_revive_parked）。
        let park = {
            let mut reg = HID_DEVS.lock();
            match reg.get_mut(i) {
                Some(e) => {
                    e.errs = e.errs.saturating_add(1);
                    if e.errs >= 3 {
                        e.parked_until =
                            ksupport::time::now_ns().saturating_add(1_000_000_000);
                        true
                    } else {
                        false
                    }
                }
                None => false,
            }
        };
        ksupport::idt::serial_hex_line("[XHCI] hid ep err cc=", cc as u64);
        // 错误事件同样要校准 tail（否则重装会与 HC 的 dequeue 错位），
        // 所以这里不 return，走下面的统一校准 + 重装。
        if park {
            ksupport::idt::serial_hex_line("[XHCI] hid ep park slot=", slot as u64);
            return;
        }
    }
    if cc == CC_SUCCESS || cc == 13 {
        // CC_SHORT_PACKET:实际收到的字节数 = 装载长度 - remaining
        let got = 8usize.saturating_sub(remaining as usize).min(8);
        if got > 0 {
            let p = vmm::phys_win(dma) as *const u8;
            let mut report = [0u8; 8];
            core::ptr::copy_nonoverlapping(p, report.as_mut_ptr(), got);
            // 原始报表进环,类驱动(usbdrv)解码后经 INPUT_INJECT 注入
            hid_ring_push(kind, &report[..got]);
        }
        // 成功一次即清零错误计数(退避中的端点不会有成功事件)。
        let mut reg = HID_DEVS.lock();
        if let Some(e) = reg.get_mut(i) {
            e.errs = 0;
        }
    }
    // 流水线补装：把在途笔数补回 HID_DEPTH。**不再**按完成事件去"校准
    // tail"——多笔在途时 tail 本来就在完成项前面，那种校准会把 tail
    // 往回拽、重复装载同一槽（原地踩踏在途 TD）。
    hid_arm_topup(c, slot, ep);
}

// -----------------------------------------------------------------------
// USB MSC(BOT:批量唯一传输)P6
//   CBW(31B,EP OUT)→ Data(IN/OUT)→ CSW(13B,EP IN)。
//   同步步进式:每段一 TRB+门铃+等事件(TCG 下轮询是主通道)。
//   块设备经 blkcache 的 USB 卷段(vol 8+ = usb disk 0..)接入 /Volumes。
// -----------------------------------------------------------------------

const CBW_SIG: u32 = 0x4342_5355; // 'USBC'
const CSW_SIG: u32 = 0x5342_5355; // 'USBS'

struct MscDev {
    slot: usize,
    ep_out: usize, // EPID(2 = EP1 OUT)
    ep_in: usize,  // EPID(3 = EP1 IN)
    cbw: u64,
    csw: u64,
    stage: u64, // 数据阶段暂存页(调用方缓冲不可靠 DMA 地址,经 phys_win 拷贝)
    tag: u32,
    sectors: u32,  // 512B 扇区数(整盘)
    base_lba: u64, // 分区起始 LBA(MBR 有表时取首分区;裸盘 0)
    alive: bool, // false = 已拔出(索引占位保留,卷号稳定)
    registered: bool, // 已向卷层登记(devmgr 对账消费)
    vol_id: usize, // 存储注册表统一盘号(usize::MAX = 未登记)
}

static MSC_DEVS: SpinLock<Vec<MscDev>> = SpinLock::new(Vec::new());

/// MSC 设备数(热插拔对账用)。
pub fn usb_disk_count() -> usize {
    MSC_DEVS.lock().len()
}

/// 512B 扇区数。
pub fn usb_sectors(disk: usize) -> u32 {
    let reg = MSC_DEVS.lock();
    reg.get(disk).map(|m| m.sectors).unwrap_or(0)
}

/// 卷内 4K 块 0 对应的盘 LBA 基址(MBR 分区偏移)。
pub fn usb_base_lba(disk: usize) -> u64 {
    let reg = MSC_DEVS.lock();
    reg.get(disk).map(|m| m.base_lba).unwrap_or(0)
}

/// MSC 槽位的存储注册表盘号(未登记 = None)。
pub fn usb_vol_id(disk: usize) -> Option<usize> {
    let reg = MSC_DEVS.lock();
    reg.get(disk).and_then(|m| {
        if m.vol_id == usize::MAX { None } else { Some(m.vol_id) }
    })
}

/// 单段提交:Normal TRB→门铃(只提交,不等待;等待走 ep_wait 阻塞路径)。
/// dir_in 参数保留对齐调用面(NORMAL TRB 不带 DIR 位,实际不用)。
unsafe fn ep_submit(
    c: &mut XhciController,
    slot: usize,
    epid: usize,
    buf: u64,
    len: usize,
    _dir_in: bool,
) -> Result<(), ()> {
    ep_ring_for(c, slot, epid)?;
    let mut trb = Trb::zero();
    trb.0[0] = buf as u32;
    trb.0[1] = (buf >> 32) as u32;
    trb.0[2] = (len as u32) & 0x1FFFF;
    // NORMAL TRB 不带 DIR 位(bit16 保留——OVMF 也不置;曾置位疑似干扰)
    trb.0[3] = (TRB_TYPE_NORMAL << 10) | (1 << 5); // IOC
    ep_push_and_ring(c, slot, epid, &mut trb);
    Ok(())
}

/// 单段传输自旋版(仅限枚举/configure_msc 的 IRQ 上下文:tick 里不能
/// 阻塞让出)。进程上下文一律走 ep_submit+ep_wait 阻塞路径。
unsafe fn ep_xfer_spin(
    c: &mut XhciController,
    slot: usize,
    epid: usize,
    buf: u64,
    len: usize,
    dir_in: bool,
) -> Result<usize, ()> {
    ep_submit(c, slot, epid, buf, len, dir_in)?;
    // 墙钟超时 10s(BOT 大命令/慢 U 盘在 TCG 下需放宽;原生毫秒级)。
    let deadline = ksupport::time::now_ns() + 10_000_000_000u64;
    let mut seen = c.tf_total;
    loop {
        // 统一 pump：任何事件类型都消费（见 evt_pump_one）。
        while evt_pump_one(c) {}
        if let Some((cc, remaining)) = scan_tf(c, &mut seen, slot, epid) {
            if cc == CC_SUCCESS || cc == 13 {
                return Ok(len - remaining as usize);
            }
            ksupport::idt::serial_hex_line("[XHCI] msc xfer cc=", cc as u64);
            return Err(());
        }
        if ksupport::time::now_ns() >= deadline {
            break;
        }
        core::hint::spin_loop();
    }
    ksupport::idt::serial_line("[XHCI] msc xfer timeout");
    Err(())
}

/// MSC bulk 传输完成等待槽(单飞:MSC 门全局串行化 BOT 命令,同一时刻
/// 至多一个 bulk 传输在等)。state:0=等待 1=成功 2=错误完成码。
struct MscWait {
    slot: usize,
    epid: usize,
    state: u32,
    remaining: u32,
    pid: u32,
    tid: u32,
}
static MSC_WAIT: SpinLock<Option<MscWait>> = SpinLock::new(None);

/// 当前线程阻塞到 dl ticks(进程上下文专用;共享实现在 sched::block_current_ticks)。
fn msc_block_current(dl: u64) {
    ksupport::sched::block_current_ticks(dl);
}

/// 登记 bulk 等待槽。**必须在门铃提交之前调用**——压掉"完成事件先于
/// 登记到达被 drain 白白消费"的丢失窗口;提交失败时配 ep_wait_cancel。
fn ep_wait_arm(slot: usize, epid: usize) {
    let pid = ksupport::sched::current_pid();
    let tid = ksupport::sched::current_tid();
    *MSC_WAIT.lock() = Some(MscWait { slot, epid, state: 0, remaining: 0, pid, tid });
}

fn ep_wait_cancel() {
    MSC_WAIT.lock().take();
}

/// 等 bulk 传输完成(进程上下文,阻塞让出)。原来是持 XHCI 锁自旋轮询
/// 事件环,每轮 4 次 MMIO 读在 TCG 下全是 VM 退出——挂载的几百次未缓存
/// 读期间整机 vCPU 被烧光,这就是"挂载后全系统极卡"的根源。现在完成
/// 事件由 handle_interrupt/tick 的 drain_events 匹配等待槽后唤醒本线程;
/// 5 tick(50ms)兜底定时器防唤醒丢失,墙钟 10s 超时(与原实现一致)。
fn ep_wait(slot: usize, epid: usize, len: usize) -> Result<usize, ()> {
    let deadline = ksupport::time::now_ns() + 10_000_000_000u64;
    loop {
        msc_block_current(ksupport::time::ticks().saturating_add(5));
        // 防御性内联 drain:tickless 下兜底唤醒与 tick 可能错拍,MSI 也
        // 可能丢失——醒来先自排空事件环(try_lock:忙则留给 tick/IRQ),
        // 完成事件经 msc_transfer_event 置 state 后本循环立刻可见
        if let Some(mut guard) = XHCI.try_lock() {
            if let Some(c) = guard.as_mut() {
                unsafe {
                    drain_events(c);
                }
            }
        }
        let res = {
            let mut w = MSC_WAIT.lock();
            match w.take() {
                Some(m) if m.slot == slot && m.epid == epid && m.state == 1 => {
                    Some(Ok(len - m.remaining as usize))
                }
                Some(m) if m.slot == slot && m.epid == epid && m.state == 2 => Some(Err(())),
                other => {
                    // 兜底定时器早于完成事件(虚假唤醒):原样重挂继续等
                    *w = other;
                    None
                }
            }
        };
        if let Some(r) = res {
            return r;
        }
        if ksupport::time::now_ns() >= deadline {
            MSC_WAIT.lock().take();
            ksupport::idt::serial_hex_line("[XHCI] msc wait timeout slot=", slot as u64);
            return Err(());
        }
    }
}

/// 传输完成事件分发(drain_events 调用,IRQ/进程上下文均可):匹配等待
/// 槽 → 记结果 + 撤兜底定时器 + 唤醒等待线程(与 hid_waiter_wake 同型)。
fn msc_transfer_event(slot: usize, epid: usize, cc: u32, remaining: u32) {
    // IRQ/tick 上下文:MSC_WAIT 被本核被打断的持有者占用时 try 拿不到
    // 就丢弃本次完成事件——等待方兜底定时器到期后重试传输,自愈。
    let Some(mut w) = MSC_WAIT.try_lock() else {
        return;
    };
    let wake = match w.as_mut() {
        Some(m) if m.slot == slot && m.epid == epid && m.state == 0 => {
            m.remaining = remaining;
            m.state = if cc == CC_SUCCESS || cc == 13 { 1 } else { 2 };
            if m.state == 2 {
                ksupport::idt::serial_hex_line("[XHCI] msc evt cc=", cc as u64);
            }
            (m.pid, m.tid)
        }
        _ => return,
    };
    drop(w);
    ksupport::sched::cancel_and_wake_irq_safe(wake.0, wake.1);
}

/// 内核虚地址 → DMA 物理地址(恒等区或 PHYS_MAP 别名,与 AHCI 同规则)。
unsafe fn dma_phys(virt: u64) -> Option<u64> {
    if virt >= vmm::PHYS_MAP_BASE {
        Some(virt - vmm::PHYS_MAP_BASE)
    } else if virt < vmm::BOOTSTRAP_IDENTITY_LIMIT {
        Some(virt)
    } else {
        None
    }
}

/// BOT 命令(自旋版,仅限枚举/configure_msc 的 IRQ 上下文——tick 里不能
/// 阻塞让出;热插拔瞬间短暂持 XHCI 锁自旋,频率为插入事件级,可接受)。
/// 进程上下文的常规块 I/O 一律走 msc_cmd_block。
unsafe fn msc_cmd_spin(
    c: &mut XhciController,
    m: &mut MscDev,
    cb: &[u8],
    data: Option<(*mut u8, usize, bool)>,
) -> Result<usize, ()> {
    let (dbuf, dlen, dir_in) = match data {
        Some((p, len, dir)) => (p, len, dir),
        None => (core::ptr::null_mut(), 0, false),
    };
    // 暂存页只有 4 KiB:拒绝超长数据阶段。
    if dlen > MSC_STAGE_BYTES {
        ksupport::idt::serial_hex_line("[XHCI] msc stage too big=", dlen as u64);
        return Err(());
    }
    // CBW
    let cbwp = vmm::phys_win(m.cbw) as *mut u8;
    core::ptr::write_bytes(cbwp, 0, 31);
    let bp = cbwp as *mut u32;
    m.tag = m.tag.wrapping_add(1);
    write_volatile_u32(bp, CBW_SIG);
    write_volatile_u32(bp.add(1), m.tag);
    write_volatile_u32(bp.add(2), dlen as u32);
    *(cbwp.add(12)) = if dir_in { 0x80 } else { 0 };
    *(cbwp.add(13)) = 0; // LUN
    *(cbwp.add(14)) = cb.len() as u8;
    for (i, &b) in cb.iter().enumerate() {
        *(cbwp.add(15 + i)) = b;
    }
    if ep_xfer_spin(c, m.slot, m.ep_out, m.cbw, 31, false).is_err() {
        return Err(());
    }
    // Data(经驱动暂存页中转)
    let transferred = if dlen > 0 {
        let sp = vmm::phys_win(m.stage) as *mut u8;
        if !dir_in {
            core::ptr::copy_nonoverlapping(dbuf, sp, dlen);
        }
        match ep_xfer_spin(c, m.slot, if dir_in { m.ep_in } else { m.ep_out }, m.stage, dlen, dir_in) {
            Ok(n) => {
                if dir_in {
                    core::ptr::copy_nonoverlapping(sp, dbuf, n);
                }
                n
            }
            Err(_) => return Err(()),
        }
    } else {
        0
    };
    // CSW
    let cswp = vmm::phys_win(m.csw) as *mut u8;
    core::ptr::write_bytes(cswp, 0, 13);
    if ep_xfer_spin(c, m.slot, m.ep_in, m.csw, 13, true).is_err() {
        return Err(());
    }
    let sig = read32(cswp, 0);
    let stag = read32(cswp, 4);
    let status = *(cswp.add(12));
    if sig != CSW_SIG || stag != m.tag {
        ksupport::idt::serial_line("[XHCI] msc csw bad");
        return Err(());
    }
    if status != 0 {
        // CSW status=1:设备端拒绝了命令(如 vvfat 拒写)。这不是传输故障,
        // 复位恢复无意义——标记后跳过 reset,快速失败。
        BOT_FAIL_KIND.store(1, Ordering::Release);
        ksupport::idt::serial_hex_line("[XHCI] msc status=", status as u64);
        return Err(());
    }
    Ok(transferred)
}

/// 持 XHCI 锁提交一个 bulk TRB。锁只覆盖入环+门铃(微秒级),等待在锁外
/// ——原来是整个 BOT 事务(CBW+Data+CSW 三段传输)持锁自旋等完成。
unsafe fn ep_submit_locked(slot: usize, epid: usize, buf: u64, len: usize, dir_in: bool) -> Result<(), ()> {
    let mut guard = XHCI.lock();
    let Some(c) = guard.as_mut() else { return Err(()) };
    ep_submit(c, slot, epid, buf, len, dir_in)
}

/// BOT 命令(阻塞版,进程上下文):cb(SCSI 命令,≤16B)+ 可选数据阶段
/// (缓冲指针,长度,IN?,≤4K);返回传输字节数。数据经驱动暂存页中转
/// (调用方缓冲的 DMA 地址不可靠:内核栈/堆映射非恒等,曾致收数全零)。
/// 每阶段:登记等待槽 → 提交 → 阻塞等完成;BOT 串行化由 MSC 门提供
/// (见 bot_xfer),不再持 XHCI 锁。
unsafe fn msc_cmd_block(
    disk: usize,
    cb: &[u8],
    data: Option<(*mut u8, usize, bool)>,
) -> Result<usize, ()> {
    let (dbuf, dlen, dir_in) = match data {
        Some((p, len, dir)) => (p, len, dir),
        None => (core::ptr::null_mut(), 0, false),
    };
    // 暂存页只有 4 KiB:拒绝超长数据阶段。
    if dlen > MSC_STAGE_BYTES {
        ksupport::idt::serial_hex_line("[XHCI] msc stage too big=", dlen as u64);
        return Err(());
    }
    let (slot, ep_out, ep_in, cbw, stage, csw, tag) = {
        let mut regs = MSC_DEVS.lock();
        let Some(m) = regs.get_mut(disk).filter(|mm| mm.alive) else {
            ksupport::idt::serial_hex_line("[XHCI] msc cmd dead disk=", disk as u64);
            return Err(());
        };
        m.tag = m.tag.wrapping_add(1);
        (m.slot, m.ep_out, m.ep_in, m.cbw, m.stage, m.csw, m.tag)
    };
    // CBW
    let cbwp = vmm::phys_win(cbw) as *mut u8;
    core::ptr::write_bytes(cbwp, 0, 31);
    let bp = cbwp as *mut u32;
    write_volatile_u32(bp, CBW_SIG);
    write_volatile_u32(bp.add(1), tag);
    write_volatile_u32(bp.add(2), dlen as u32);
    *(cbwp.add(12)) = if dir_in { 0x80 } else { 0 };
    *(cbwp.add(13)) = 0; // LUN
    *(cbwp.add(14)) = cb.len() as u8;
    for (i, &b) in cb.iter().enumerate() {
        *(cbwp.add(15 + i)) = b;
    }
    ep_wait_arm(slot, ep_out);
    if ep_submit_locked(slot, ep_out, cbw, 31, false).is_err() {
        ep_wait_cancel();
        return Err(());
    }
    ep_wait(slot, ep_out, 31)?;
    // Data(经驱动暂存页中转)
    let transferred = if dlen > 0 {
        let sp = vmm::phys_win(stage) as *mut u8;
        if !dir_in {
            core::ptr::copy_nonoverlapping(dbuf, sp, dlen);
        }
        let epid = if dir_in { ep_in } else { ep_out };
        ep_wait_arm(slot, epid);
        if ep_submit_locked(slot, epid, stage, dlen, dir_in).is_err() {
            ep_wait_cancel();
            return Err(());
        }
        let n = ep_wait(slot, epid, dlen)?;
        if dir_in {
            core::ptr::copy_nonoverlapping(sp, dbuf, n);
        }
        n
    } else {
        0
    };
    // CSW
    let cswp = vmm::phys_win(csw) as *mut u8;
    core::ptr::write_bytes(cswp, 0, 13);
    ep_wait_arm(slot, ep_in);
    if ep_submit_locked(slot, ep_in, csw, 13, true).is_err() {
        ep_wait_cancel();
        return Err(());
    }
    ep_wait(slot, ep_in, 13)?;
    let sig = read32(cswp, 0);
    let stag = read32(cswp, 4);
    let status = *(cswp.add(12));
    if sig != CSW_SIG || stag != tag {
        ksupport::idt::serial_line("[XHCI] msc csw bad");
        return Err(());
    }
    if status != 0 {
        // CSW status=1:设备端拒绝了命令(如 vvfat 拒写)。这不是传输故障,
        // 复位恢复无意义——标记后跳过 reset,快速失败。
        BOT_FAIL_KIND.store(1, Ordering::Release);
        ksupport::idt::serial_hex_line("[XHCI] msc status=", status as u64);
        return Err(());
    }
    Ok(transferred)
}

/// BOT 错误恢复:Mass Storage Reset(类请求)+ 两 bulk 端点 ClearFeature(HALT)。
/// 状态机被超时/STALL 弄脏后,后续每条 CBW 都被拒——没有这一步,一次
/// 失败就永久挂死整盘(cd 进卷后首个 readdir 挂死即此)。
unsafe fn msc_reset_recovery(c: &mut XhciController, m: &mut MscDev) {
    let _ = control_transfer(
        c, m.slot,
        [0x21, 0xFF, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
        core::ptr::null_mut(), 0, false,
    );
    for &ep_addr in &[(m.ep_out / 2) as u8, 0x80 | (m.ep_in / 2) as u8] {
        let _ = control_transfer(
            c, m.slot,
            [0x02, 0x01, 0x00, 0x00, ep_addr, 0x00, 0x00, 0x00],
            core::ptr::null_mut(), 0, false,
        );
    }
    ksupport::idt::serial_line("[XHCI] msc reset recovery");
}

/// 中断入口计数(诊断:MSI 投递活性;0 = 全靠 tick 轮询)
static IRQ_COUNT: AtomicU64 = AtomicU64::new(0);
/// 上次 BOT 失败种类:0=无 1=设备端拒绝(CSW status≠0,复位无意义)
static BOT_FAIL_KIND: AtomicU32 = AtomicU32::new(0);

/// MSC 门:BOT 命令全局串行化(CBW→Data→CSW 三阶段之间线程阻塞,不许
/// 被同/异盘命令插队——原串行化由 XHCI 锁跨事务持有提供,事件驱动化后
/// 改独立阻塞门,等待者睡眠不烧 CPU)。
static MSC_GATE: ksupport::sync::BlockGate = ksupport::sync::BlockGate::new();

fn msc_gate_acquire() {
    MSC_GATE.acquire();
}

fn msc_gate_release() {
    MSC_GATE.release();
}

/// MSC 数据阶段暂存页大小(单帧,configure_msc 分配):DMA 与 memcpy
/// 都必须限制在此范围内,否则跨越物理页边界/写坏相邻页。
const MSC_STAGE_BYTES: usize = 4096;

/// BOT 传输原语(内核内部):执行一条 10 字节 SCSI 命令,数据经暂存页
/// 中转。传输故障(超时/相位错)自动复位恢复+重试;设备端拒绝
/// (CSW status≠0)快速失败——对拒写的盘做复位只会白耗几秒锁。
fn bot_xfer(disk: usize, cb: &[u8; 10], dir_in: bool, buf: &mut [u8]) -> Result<usize, ()> {
    // 数据阶段只有一个 4 KiB 暂存页:超长直接拒绝(旧代码把 dlen 原样
    // 交给 ep_submit / copy_nonoverlapping,>4K 会越界写并 panic)。
    if buf.len() > MSC_STAGE_BYTES {
        ksupport::idt::serial_hex_line("[XHCI] msc xfer too big=", buf.len() as u64);
        return Err(());
    }
    msc_gate_acquire();
    let mut attempt = || -> Result<usize, ()> {
        let data = if buf.is_empty() {
            None
        } else {
            Some((buf.as_mut_ptr(), buf.len(), dir_in))
        };
        unsafe { msc_cmd_block(disk, cb, data) }
    };
    let mut r = attempt();
    let fail_kind = BOT_FAIL_KIND.swap(0, Ordering::AcqRel);
    if r.is_err() && fail_kind == 0 {
        // 传输故障:复位恢复 + 整段重试一次
        {
            let mut guard = XHCI.lock();
            if let Some(c) = guard.as_mut() {
                let mut regs = MSC_DEVS.lock();
                if let Some(m) = regs.get_mut(disk).filter(|mm| mm.alive) {
                    unsafe { msc_reset_recovery(c, m) };
                }
            }
        }
        r = attempt();
    }
    msc_gate_release();
    r
}

/// 读扇区(count ≤ 8,512B/扇区)。单条 READ(10) 覆盖整段;
/// 失败自动复位恢复并整段重试一次。与 AHCI 同层:块层直连。
pub fn usb_read(disk: usize, lba: u64, count: u8, buf: &mut [u8]) -> Result<(), ()> {
    // 单条 READ(10) 覆盖整段(count ≤ 8 = 4K 块):多包数据阶段本身可靠
    // ——曾误判"多包 DMA 全零",实为读到 MBR 合法内容,逐扇区拆分徒增
    // 8 倍 BOT 命令数。DMA 落点用驱动暂存页中转。
    // 长度按 count*512 夹到缓冲,且不超过单页暂存区。
    let want = (count as usize)
        .saturating_mul(512)
        .min(buf.len())
        .min(MSC_STAGE_BYTES);
    if want == 0 {
        return Err(());
    }
    let buf = &mut buf[..want];
    let mut cb = [0u8; 10];
    cb[0] = 0x28; // READ(10)
    cb[2] = (lba >> 24) as u8;
    cb[3] = (lba >> 16) as u8;
    cb[4] = (lba >> 8) as u8;
    cb[5] = lba as u8;
    cb[7] = 0;
    cb[8] = count;
    bot_xfer(disk, &cb, true, buf).map(|_| ())
}

/// 写扇区(count ≤ 8);失败复位恢复 + 重试一次。
pub fn usb_write(disk: usize, lba: u64, count: u8, buf: &[u8]) -> Result<(), ()> {
    // 同上:长度按 count*512 夹到缓冲,且不超过单页暂存区——旧代码
    // tmp[..buf.len()] 在 buf > 4K 时直接 panic。
    let want = (count as usize)
        .saturating_mul(512)
        .min(buf.len())
        .min(MSC_STAGE_BYTES);
    if want == 0 {
        return Err(());
    }
    let buf = &buf[..want];
    let mut cb = [0u8; 10];
    cb[0] = 0x2A; // WRITE(10)
    cb[2] = (lba >> 24) as u8;
    cb[3] = (lba >> 16) as u8;
    cb[4] = (lba >> 8) as u8;
    cb[5] = lba as u8;
    cb[7] = 0;
    cb[8] = count;
    // bot_xfer 需要 &mut;写路径数据只读,经临时拷贝中转
    let mut tmp = [0u8; 4096];
    tmp[..buf.len()].copy_from_slice(buf);
    bot_xfer(disk, &cb, false, &mut tmp[..buf.len()]).map(|_| ())
}

/// MSC 设备配置:SET_CONFIGURATION → Configure Endpoint(双 bulk)→
/// READ CAPACITY 探测容量。
unsafe fn configure_msc(
    c: &mut XhciController,
    slot: usize,
    ep_out: u8,
    ep_in: u8,
) -> Result<(), ()> {
    let _ = control_transfer(
        c, slot,
        [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00],
        core::ptr::null_mut(), 0, false,
    );
    let epid_out = (ep_out & 0x0F) as usize * 2; // OUT: EPID = 2n
    let epid_in = (ep_in & 0x0F) as usize * 2 + 1; // IN: EPID = 2n+1
    let cbw = ksupport::pmm::alloc_kind(ksupport::pmm::FrameKindTag::Below, 1u64 << 32, 0).ok_or(())?;
    let csw = ksupport::pmm::alloc_kind(ksupport::pmm::FrameKindTag::Below, 1u64 << 32, 0).ok_or(())?;
    let stage = ksupport::pmm::alloc_kind(ksupport::pmm::FrameKindTag::Below, 1u64 << 32, 0).ok_or(())?;
    let ring_out = ep_ring_for(c, slot, epid_out)?;
    let ring_in = ep_ring_for(c, slot, epid_in)?;
    // 输入上下文:drop=0;add = A0|A(epid_out)|A(epid_in)
    let csz: usize = if read32(c.base, RC_HCCPARAMS1) & (1 << 2) != 0 { 64 } else { 32 };
    let ic_u32 = csz / 4;
    let ic = c.input_ctx;
    let icp = vmm::phys_win(ic) as *mut u32;
    core::ptr::write_bytes(icp.cast::<u8>(), 0, PAGE);
    write_volatile_u32(icp.add(1), 1 | (1 << epid_out) | (1 << epid_in));
    let slot_ctx = icp.add(ic_u32);
    write_volatile_u32(slot_ctx, ((epid_in as u32) & 0x1F) << 27);
    write_volatile_u32(slot_ctx.add(1), ((c.slot_port[slot] as u32) & 0xFF) << 16);
    for (epid, ring, ty, mps) in [(epid_out, ring_out, 2u32, 512), (epid_in, ring_in, 6u32, 512)] {
        let epc = icp.add(ic_u32 * (epid + 1));
        write_volatile_u32(epc, 0);
        write_volatile_u32(epc.add(1), (ty << 3) | ((mps as u32 & 0xFFFF) << 16));
        write_volatile_u32(epc.add(2), (ring as u32) | 1);
        write_volatile_u32(epc.add(3), (ring >> 32) as u32);
    }
    let mut trb = Trb::zero();
    trb.0[0] = ic as u32;
    trb.0[1] = (ic >> 32) as u32;
    trb.0[3] = (TRB_TYPE_CONFIGURE_ENDPOINT << 10) | (((slot as u32) & 0xFF) << 24) | 1;
    cmd_wait(c, trb)?;
    MSC_DEVS.lock().push(MscDev {
        slot,
        ep_out: epid_out,
        ep_in: epid_in,
        cbw,
        csw,
        stage,
        tag: 0,
        sectors: 0,
        base_lba: 0,
        alive: true,
        registered: false,
        vol_id: usize::MAX,
    });
    // READ CAPACITY(10):末 LBA+1 = 扇区数
    let idx = MSC_DEVS.lock().len() - 1;
    let mut cap = [0u8; 8];
    let mut cb = [0u8; 10];
    cb[0] = 0x25;
    {
        let mut regs = MSC_DEVS.lock();
        let m = regs.get_mut(idx).ok_or(())?;
        msc_cmd_spin(c, m, &cb, Some((cap.as_mut_ptr(), cap.len(), true)))?;
        m.sectors = u32::from_be_bytes([cap[0], cap[1], cap[2], cap[3]]).wrapping_add(1);
        // 分区基址:GPT 优先(LBA1 "EFI PART" 签名 → 首个非空分区项;
        // 有保护 MBR type 0xEE 或纯 GPT 无 MBR 都识别),否则 MBR 首分区;
        // 裸格式化盘(无表无签名)基址 0。
        // QEMU vvfat ESP = MBR+FAT16@63;FormaOS 自格式化盘 = 纯 GPT 无 MBR。
        let mut mbr = [0u8; 512];
        let mut rc = [0u8; 10];
        rc[0] = 0x28; // READ(10), LBA 0, 1 扇区
        rc[8] = 1;
        msc_cmd_spin(c, m, &rc, Some((mbr.as_mut_ptr(), mbr.len(), true)))?;
        let mut gpt = mbr[0x1BE + 4] == 0xEE; // 保护 MBR
        if !gpt && (mbr[510] != 0x55 || mbr[511] != 0xAA) {
            // 无 MBR:探测 LBA1 是否直接是 GPT 头(纯 GPT 盘)
            let mut probe = [0u8; 512];
            let mut gh = [0u8; 10];
            gh[0] = 0x28;
            gh[5] = 1; // LBA 1
            gh[8] = 1;
            if msc_cmd_spin(c, m, &gh, Some((probe.as_mut_ptr(), probe.len(), true))).is_ok()
                && &probe[0..8] == b"EFI PART"
            {
                gpt = true;
            }
        }
        if gpt {
            // GPT:头在 LBA1(签名 "EFI PART"),分区项数组 LBA/数量/项大小
            let mut hdr = [0u8; 512];
            let mut gh = [0u8; 10];
            gh[0] = 0x28;
            gh[2] = 0; // LBA 1 高字节
            gh[3] = 0;
            gh[4] = 0;
            gh[5] = 1; // LBA 1
            gh[8] = 1;
            msc_cmd_spin(c, m, &gh, Some((hdr.as_mut_ptr(), hdr.len(), true)))?;
            if &hdr[0..8] == b"EFI PART" {
                let pe_lba = u64::from_le_bytes([
                    hdr[72], hdr[73], hdr[74], hdr[75], hdr[76], hdr[77], hdr[78], hdr[79],
                ]);
                let esz = u32::from_le_bytes([hdr[84], hdr[85], hdr[86], hdr[87]]) as usize;
                if pe_lba > 0 && (esz == 128 || esz == 256 || esz == 512) {
                    let mut ent = [0u8; 512];
                    let mut re = [0u8; 10];
                    re[0] = 0x28;
                    re[5] = pe_lba as u8;
                    re[4] = (pe_lba >> 8) as u8;
                    re[3] = (pe_lba >> 16) as u8;
                    re[2] = (pe_lba >> 24) as u8;
                    re[8] = 1;
                    msc_cmd_spin(c, m, &re, Some((ent.as_mut_ptr(), ent.len(), true)))?;
                    let per = 512 / esz;
                    for i in 0..per {
                        let off = i * esz;
                        let used = ent[off..off + 16].iter().any(|&b| b != 0);
                        if used {
                            // 首个非空分区项:first LBA 在项内偏移 32(LE64)
                            m.base_lba = u64::from_le_bytes([
                                ent[off + 32],
                                ent[off + 33],
                                ent[off + 34],
                                ent[off + 35],
                                ent[off + 36],
                                ent[off + 37],
                                ent[off + 38],
                                ent[off + 39],
                            ]);
                            break;
                        }
                    }
                }
            }
        } else if mbr[0x1BE + 4] != 0 {
            m.base_lba = u32::from_le_bytes([
                mbr[0x1BE + 8],
                mbr[0x1BE + 9],
                mbr[0x1BE + 10],
                mbr[0x1BE + 11],
            ]) as u64;
        }
        // 存储注册表:统一编号,与 AHCI 数据盘一视同仁
        m.vol_id = ksupport::blkcache::store_register(ksupport::blkcache::StoreKind::Usb, idx);
    }
    Ok(())
}

pub fn init() -> Result<(), ()> {
    let Some(pci) = find_xhci() else {
        ksupport::idt::serial_line("[XHCI] no controller");
        return Err(());
    };
    let command = pci_read(pci.bus, pci.dev, pci.fun, 0x04);
    pci_write(
        pci.bus, pci.dev, pci.fun, 0x04,
        (command | 0x2 | 0x4) & !0x400, // MEM + BUSMASTER,关 INTx
    );
    // 共享高端别名窗口:xHCI 寄存器会被用户 CR3 上下文访问(syscall 内
    // 的块 I/O 门铃/事件环)——旧的 0xC0000000 持久窗口在 PML4[0],用户
    // CR3 下门铃写到用户地址空间,设备收不到 → USB 块 I/O 10s 超时。
    // 高端映射 init 时建好(内核 CR3),各地址空间共享。
    let base = ksupport::vmm::map_mmio_high(pci.abar & !0xF, 0x10000);
    unsafe {
        let caplen = read32(base, RC_CAPLENGTH) & 0xFF;
        let oper = base.add(caplen as usize);
        // 停机 + 复位
        write32(oper, OP_USBCMD, read32(oper, OP_USBCMD) & !CMD_RS);
        for _ in 0..2_000_000u32 {
            if read32(oper, OP_USBSTS) & STS_HCH != 0 {
                break;
            }
            core::hint::spin_loop();
        }
        write32(oper, OP_USBCMD, CMD_HCRST);
        for _ in 0..2_000_000u32 {
            if read32(oper, OP_USBCMD) & CMD_HCRST == 0 && read32(oper, OP_USBSTS) & STS_CNR == 0 {
                break;
            }
            core::hint::spin_loop();
        }
        let params1 = read32(base, RC_HCSPARAMS1);
        // QEMU 布局(实测寄存器):ports 在 byte3(8),slots 在 byte0(64)。
        // 注:与 spec 位段不同,但与 Linux 驱动读取方式一致。
        let max_ports = ((params1 >> 24) & 0xFF) as usize;
        let max_slots = (params1 & 0xFF) as usize;
        // 初始化现场（A/B 取证：`noxhci` 臂应看到 "no controller"，其余臂
        // 应看到 ports/slots，便于区分"没挂控制器"与"控制器在但枚举没跑"）。
        ksupport::idt::serial_hex_line("[XHCI] max ports=", max_ports as u64);
        ksupport::idt::serial_hex_line("[XHCI] max slots=", max_slots as u64);

        // 分配:DCBAA / 命令环 / 事件环 / ERST / 输入上下文 / 设备上下文
        let dcbaa = ksupport::pmm::alloc_kind(ksupport::pmm::FrameKindTag::Below, 1u64 << 32, 0).ok_or(())?;
        let cmd_ring = ksupport::pmm::alloc_kind(ksupport::pmm::FrameKindTag::Below, 1u64 << 32, 0).ok_or(())?;
        let evt_ring = ksupport::pmm::alloc_kind(ksupport::pmm::FrameKindTag::Below, 1u64 << 32, 0).ok_or(())?;
        let erst = ksupport::pmm::alloc_kind(ksupport::pmm::FrameKindTag::Below, 1u64 << 32, 0).ok_or(())?;
        let input_ctx = ksupport::pmm::alloc_kind(ksupport::pmm::FrameKindTag::Below, 1u64 << 32, 0).ok_or(())?;
        for addr in [dcbaa, cmd_ring, evt_ring, erst, input_ctx] {
            core::ptr::write_bytes(vmm::phys_win(addr), 0, PAGE);
        }
        // 取证：xHCI 的 DMA 页物理地址。若其中任何一页落进某个内核栈区间
        // （kstack 是 1 MiB 连续帧），设备写 1 KiB 设备上下文就会直接踩坏
        // 栈上的返回地址 —— 现场坏帧里出现"高端 dword 被写成小整数"正是
        // 32 位设备上下文写入的指纹。
        ksupport::idt::serial_hex_line("[XHCI] pg dcbaa=", dcbaa);
        ksupport::idt::serial_hex_line("[XHCI] pg cmd=", cmd_ring);
        ksupport::idt::serial_hex_line("[XHCI] pg evt=", evt_ring);
        ksupport::idt::serial_hex_line("[XHCI] pg erst=", erst);
        ksupport::idt::serial_hex_line("[XHCI] pg inctx=", input_ctx);

        // 命令环 Link TRB(指向环首,type 6,cycle=1)
        let link = (vmm::phys_win(cmd_ring) as *mut Trb).add(RING_TRBS - 1);
        let mut link_trb = Trb::zero();
        link_trb.0[0] = cmd_ring as u32;
        link_trb.0[1] = (cmd_ring >> 32) as u32;
        // TC(bit1) 必须置位：控制器走到 Link 时才**翻转 cycle 并回卷**。
        // 旧实现漏了 TC（0x1801）—— 环走到尾后控制器不再翻转，我们用翻转
        // 后的新 cycle 写回环首，两边期待值不一致，命令环从此停摆/按陈旧
        // TRB 执行（QEMU 侧执行到 slot 20..29 的旧 Disable Slot 就是实证）。
        link_trb.0[3] = (TRB_TYPE_LINK << 10) | (1 << 1) | 1;
        write_trb(link, &link_trb);

        // 事件环 ERST(1 段:基址+大小)
        let erst_ptr = vmm::phys_win(erst) as *mut u64;
        write64(erst_ptr.cast::<u8>(), 0, evt_ring as u64);
        write32(erst_ptr.cast::<u8>(), 8, RING_TRBS as u32);

        // DCBAA[0] = 设备上下文基址数组(Slot0 = scratchpad;qemu-xhci 0 个)
        let hcc = read32(base, RC_HCCPARAMS1);
        let scratch_hi = (hcc >> 27) & 0x1F;
        if scratch_hi > 0 {
            // 骨架:qemu-xhci 报 0;非零时预留失败(未来扩展)
            return Err(());
        }

        // 寄存器装载
        let pagesz = read32(oper, OP_PAGESIZE);
        let _ = pagesz;
        write64(oper, OP_DCBAAP, dcbaa as u64);
        // CRCR:环基址(4K 对齐)| cycle=1(初态)
        write64(oper, OP_CRCR, (cmd_ring as u64 & !0xF) | 1);
        write32(oper, OP_CONFIG, (max_slots as u32) & 0x3FF);
        let runtime = runtime_base_for(base, caplen as usize);
        let int0 = runtime.add(0x20);
        write32(int0, 0x08, 1); // ERSTSZ = 1
        write64(int0, 0x10, erst as u64); // ERSTBA(写 ERSTSZ 后)
        // ERDP:前瞻 LEAD 槽保持"dp≠生产者 idx"不变量从 boot 成立
        // (假满修复,见 evt_consume;初始 cursor=0 ⇒ dp=4)。EHB 同步
        // 置位——对照实验证明其承重(清零则 Lap B 进入即楔死)。
        write64(int0, 0x18, evt_ring as u64 | (1 << 3));

        // 消息中断:优先 MSI-X(入口 0),其次 MSI;都不可用保持 tick 轮询
        let msi_on = if unsafe { enable_msix0(pci.bus, pci.dev, pci.fun, base) } {
            true
        } else if unsafe { enable_msi(pci.bus, pci.dev, pci.fun) } {
            true
        } else {
            false
        };

        // 启动(INTE 与 RS 同置:事件完成由 MSI 投递,无 MSI 的控制器
        // 该位无副作用,tick 轮询照常)
        write32(oper, OP_USBCMD, CMD_RS | CMD_INTE);
        for _ in 0..5_000_000u32 {
            if read32(oper, OP_USBSTS) & STS_HCH == 0 {
                break;
            }
            core::hint::spin_loop();
        }
        // IMAN.IE=1(IP=bit0 写 1 才清,这里不置;IE=bit1)。ERSTBA 已装载
        // 且 HC 已运行——至此事件完成/端口变更经 MSI 投递到向量 68。
        if msi_on {
            write32(int0, 0x00, 1 << 1);
        }

        let c = XhciController {
            base,
            oper,
            runtime,
            max_ports,
            max_slots,
            dcbaa,
            cmd_ring,
            evt_ring,
            erst,
            input_ctx,
            dev_ctx: [0; 64],
            cmd_enqueue: 0,
            cmd_cycle: 1,
            evt_dequeue: 0,
            evt_cycle: 1,
            slot_state: [0; 64],
            slot_port: [0; 64],
            port_backoff_ns: [0; 64],
            device_count: 0,
            cmd_seq: 0,
            cmd_cc: CC_SUCCESS,
            cmd_slot: 0,
            cmd_done_trb: 0,
            tf_total: 0,
            tf_log: [TfDone { slot: 0, ep: 0, cc: 0, rem: 0 }; TF_LOG],
        };
        *XHCI.lock() = Some(c);
        XHCI_READY.store(1, Ordering::Release);
        MSI_ON.store(msi_on as u64, Ordering::Release);
        ksupport::idt::serial_line("[XHCI] init ok");
        Ok(())
    }
}

/// 控制器级自愈：HCE/HSE 后 HCRST + 重装寄存器 + 清设备状态。
///
/// 复位成功后由 `tick()` 的端口扫描重新枚举（HID 因此自愈；MSI 若失效
/// 仍会走 `hid_report_pop` 的 100ms 轮询兜底）。
///
/// 只在**进程上下文**调用（usbdrv → hid_report_pop），内部有最多 2M 次
/// 自旋等待复位完成，不要在 IRQ 里调用。
pub fn recover_controller() -> bool {
    let mut slots = 0usize;
    let recovered = {
        let mut g = XHCI.lock();
        let Some(c) = g.as_mut() else { return false };
        unsafe {
            let sts = read32(c.oper, OP_USBSTS);
            let cmd = read32(c.oper, OP_USBCMD);
            let bad = (sts & (STS_HSE | STS_HCE)) != 0
                || (sts & STS_HCH) != 0
                || (cmd & CMD_RS) == 0;
            if !bad {
                return false;
            }
            ksupport::idt::serial_hex_line("[XHCI] recover usbsts=", sts as u64);
            // 1) halt
            write32(c.oper, OP_USBCMD, cmd & !CMD_RS);
            for _ in 0..2_000_000u32 {
                if read32(c.oper, OP_USBSTS) & STS_HCH != 0 {
                    break;
                }
                core::hint::spin_loop();
            }
            // 2) HCRST
            write32(c.oper, OP_USBCMD, CMD_HCRST);
            let mut ready = false;
            for _ in 0..2_000_000u32 {
                if read32(c.oper, OP_USBCMD) & CMD_HCRST == 0
                    && read32(c.oper, OP_USBSTS) & STS_CNR == 0
                {
                    ready = true;
                    break;
                }
                core::hint::spin_loop();
            }
            if !ready {
                ksupport::idt::serial_line("[XHCI] recover: HCRST timeout");
                return false;
            }
            // 3) 清环 / 设备上下文 / 槽位状态
            for addr in [c.dcbaa, c.cmd_ring, c.evt_ring, c.erst, c.input_ctx] {
                core::ptr::write_bytes(vmm::phys_win(addr), 0, PAGE);
            }
            c.dev_ctx = [0; 64];
            c.slot_state = [0; 64];
            c.slot_port = [0; 64];
            c.port_backoff_ns = [0; 64];
            c.device_count = 0;
            c.cmd_enqueue = 0;
            c.cmd_cycle = 1;
            c.evt_dequeue = 0;
            c.evt_cycle = 1;
            // 4) 命令环 Link TRB（回到环首、cycle=1、TC=1）
            let link = (vmm::phys_win(c.cmd_ring) as *mut Trb).add(RING_TRBS - 1);
            let mut lt = Trb::zero();
            lt.0[0] = c.cmd_ring as u32;
            lt.0[1] = (c.cmd_ring >> 32) as u32;
            lt.0[3] = (TRB_TYPE_LINK << 10) | (1 << 1) | 1;
            write_trb(link, &lt);
            // 5) ERST
            let erst_ptr = vmm::phys_win(c.erst) as *mut u64;
            write64(erst_ptr.cast::<u8>(), 0, c.evt_ring);
            write32(erst_ptr.cast::<u8>(), 8, RING_TRBS as u32);
            // 6) 寄存器装载（顺序与 init 一致）
            write64(c.oper, OP_DCBAAP, c.dcbaa);
            write64(c.oper, OP_CRCR, (c.cmd_ring & !0xF) | 1);
            write32(c.oper, OP_CONFIG, (c.max_slots as u32) & 0x3FF);
            let int0 = c.runtime.add(0x20);
            write32(int0, 0x08, 1);
            write64(int0, 0x10, c.erst);
            write64(int0, 0x18, c.evt_ring | (1 << 3));
            // 7) run
            write32(c.oper, OP_USBCMD, CMD_RS | CMD_INTE);
            for _ in 0..5_000_000u32 {
                if read32(c.oper, OP_USBSTS) & STS_HCH == 0 {
                    break;
                }
                core::hint::spin_loop();
            }
            if MSI_ON.load(Ordering::Relaxed) != 0 {
                write32(int0, 0x00, 1 << 1);
            }
            slots = c.max_slots;
            true
        }
    };
    if !recovered {
        return false;
    }
    // 8) 清每槽位端点环登记与 HID 表；枚举由 tick 的端口扫描重做。
    for slot in 1..=slots.min(64) {
        ep_rings_remove(slot);
    }
    HID_DEVS.lock().clear();
    // 控制器复位 = 所有下游设备在电气上被摘下再插回。Linux 的 usb-storage
    // 也是这么处理的：旧的 SCSI 设备消失、重新枚举后出现新设备、块层对
    // 在途 I/O 重试。这里同样作废 USB 存储登记，让端口重扫后重新登记
    // （卷层按 devmgr 对账重建 /Volumes），不保留"复位前那个盘"的幻觉。
    MSC_DEVS.lock().clear();
    ksupport::idt::serial_line("[XHCI] recover: reset done, will re-enumerate");
    true
}

fn runtime_base_for(base: *mut u8, caplen: usize) -> *mut u8 {
    // QEMU 在 cap 块 0x18 暴露 RTSOFF(0x1000);真实硬件按 spec 从
    // HCCPARAMS1[3:0]×32 推导。两种来源取一致值,寄存器优先。
    let qemu_rts = unsafe { read32(base, 0x18) };
    if qemu_rts > caplen as u32 {
        unsafe { base.add(qemu_rts as usize) }
    } else {
        unsafe { base.add(caplen + ((read32(base, RC_HCCPARAMS1) & 0xF) as usize) * 32) }
    }
}

fn doorbell_for(base: *mut u8) -> *mut u8 {
    // QEMU 在 cap 块 0x14 暴露 DBOFF(0x2000)。HCCPARAMS1[31:16] 是 xECP
    // 指针而非门铃偏移——曾误用导致门铃写进 cap 块、命令永不执行。
    let dbell = unsafe { read32(base, 0x14) };
    unsafe { base.add(dbell as usize) }
}

/// MSI/MSI-X 中断入口(向量 68):清 IMAN.IP → drain 事件环。
/// 中断上下文不可自旋等锁——try_lock 失败直接返回(MSC 命令路径只在
/// 提交瞬间短暂持锁,等待全程锁是空的,本函数几乎必成)。try_lock
/// 失败的残余场景由 tick 兜底 drain 覆盖。
pub fn handle_interrupt() {
    IRQ_COUNT.fetch_add(1, Ordering::AcqRel);
    if XHCI_READY.load(Ordering::Acquire) == 0 {
        return;
    }
    let Some(mut guard) = XHCI.try_lock() else { return };
    let Some(c) = guard.as_mut() else { return };
    unsafe {
        let int0 = runtime_base(c).add(0x20);
        // 先清 IP(写 1):drain 期间新事件会重新置位并再发一次 MSI
        write32(int0, 0x00, read32(int0, 0x00) | 1);
        drain_events(c);
    }
}

/// worker 轮询:端口扫描(CSC 变化→枚举)。
pub fn tick() {
    if XHCI_READY.load(Ordering::Acquire) == 0 {
        return;
    }
    // 诊断：键盘输入链路第一段 —— HID 报表有没有进内核环。前 60 s 每 3 s 打一遍，
    // 登录卡死时可直接判断按键是否到达内核。
    {
        static T: AtomicU64 = AtomicU64::new(0);
        let n = T.fetch_add(1, Ordering::Relaxed) + 1;
        // 窗口要覆盖到"登录+打字"之后：之前是 6000 tick（约 60 s 内的采样），
        // 结果所有 [HID] 打印都发生在按键**之前**，看起来像"计数器永远是 0"。
        if n % 300 == 0 && n <= 24000 {
            // 统一中枢（Usb 域）：输入链路 USB 侧的四个量一次记齐。
            // 模块经 ksupport 转发，与内核其它子系统共用同一棵事件树
            // （AGENTS.md 单一职责：结构化事件只走 diag）。
            let deq = match XHCI.try_lock() {
                Some(g) => g.as_ref().map(|c| c.evt_dequeue as u64).unwrap_or(0xffff_ffff),
                None => 0xffff_fffe,
            };
            let (ndev, npark, slot, ep) = {
                let reg = HID_DEVS.lock();
                (
                    reg.len() as u64,
                    reg.iter().filter(|d| d.parked_until != 0).count() as u64,
                    reg.first().map(|d| d.slot).unwrap_or(0) as u64,
                    reg.first().map(|d| d.ep).unwrap_or(0) as u64,
                )
            };
            ksupport::diag_record(
                8, // Domain::Usb
                1,
                HID_PUSHED.load(Ordering::Relaxed),
                HID_POPS.load(Ordering::Relaxed),
                HID_DROPPED.load(Ordering::Relaxed),
            );
            ksupport::diag_record(8, 2, deq, (ndev << 32) | npark, (slot << 16) | ep);
        }
    }
    // 端口扫描节流:500ms 一轮(热插拔延迟无感)。每 10ms 读全部 PORTSC
    // 是纯 MMIO 退出开销(TCG/真机都贵),挂载盘不许拖累系统节奏。
    // 门铃补踢/事件排空仍每 tick(输入延迟敏感)。
    //
    // 注意:端口扫描/枚举目前仍在定时器 IRQ（IF=0）里做，枚举失败的重试
    // （500ms×3）会让整机瞬时冻结。已排期为后续独立改动（搬到进程上下文
    // 的内核 worker），本轮先保持既有可用行为，避免为了搬移而改变
    // A/B 的基线（见 docs §12.30）。
    static SCAN_DIV: AtomicU64 = AtomicU64::new(0);
    let scan_ports = SCAN_DIV.fetch_add(1, Ordering::AcqRel) % 50 == 0;
    // try_lock:MSC 命令路径只在 TRB 提交瞬间短暂持锁(等待在锁外阻塞),
    // 本函数几乎必成;偶发竞争跳过一轮无害。
    let Some(mut guard) = XHCI.try_lock() else { return };
    let Some(c) = guard.as_mut() else { return };
    unsafe {
        if scan_ports {
            let now = ksupport::time::now_ns();
            for port in 0..c.max_ports {
                let portsc_addr = c.oper.add(OP_PORTSC0 + port * 16);
                let sc = read32(portsc_addr, 0);
                // 变化位先清(CSC/PEC/PRC/PLC/WRC 写 1 清)
                let changes =
                    sc & (PS_CSC_BIT | PS_PEC_BIT | PS_PRC_BIT | PS_PLC_BIT | PS_WRC_BIT);
                if changes != 0 {
                    write32(
                        portsc_addr,
                        0,
                        sc & !(PS_CSC_BIT | PS_PEC_BIT | PS_PRC_BIT | PS_PLC_BIT | PS_WRC_BIT),
                    );
                }
                let ccs = sc & PS_CCS != 0;
                let speed = (sc >> PS_SPEED_SHIFT) & 0xF;
                // 热拔出:CSC 置位但载波消失 → 拆槽位(禁用命令+状态清理+
                // EP 环摘除+HID 摘除);MSC 死标记,卷摘除在锁外对账阶段做
                if !ccs && changes & PS_CSC_BIT != 0 {
                    if let Some(pos) = c.slot_port.iter().position(|&p| p as usize == port + 1) {
                        let slot = pos + 1;
                        if c.slot_state[slot] != 0 {
                            disable_slot(c, slot);
                            let mut regs = MSC_DEVS.lock();
                            if let Some(mm) = regs.iter_mut().find(|mm| mm.slot == slot && mm.alive) {
                                mm.alive = false;
                                if mm.vol_id != usize::MAX {
                                    ksupport::blkcache::store_detach(mm.vol_id);
                                }
                                ksupport::idt::serial_line("[XHCI] msc detached");
                            }
                        }
                    }
                }
                if ccs && c.slot_port.iter().position(|&p| p as usize == port + 1).is_none() {
                    // 新设备:枚举(有界:每轮扫描至多枚举一个端口)。
                    // 失败退避 2s：控制传输超时意味着这次枚举要烧掉 1.5s，
                    // 立刻重来只会让 IRQ 侧反复冻结。
                    if now >= c.port_backoff_ns[port] {
                        match enumerate_port(c, port, speed as u8) {
                            Ok(()) => {
                                c.device_count += 1;
                                c.port_backoff_ns[port] = 0;
                            }
                            Err(()) => {
                                c.port_backoff_ns[port] = now.saturating_add(2_000_000_000);
                                ksupport::idt::serial_hex_line(
                                    "[XHCI] enum fail port=",
                                    (port + 1) as u64,
                                );
                            }
                        }
                    }
                    break; // 一轮扫描只枚举一个,避免阻塞 worker
                }
            }
        }
        drain_events(c);
        // HID 中断端点补门铃:QEMU xHCI 对无数据 NAK 的中断传输挂起 retry,
        // 之后只有门铃能重踢;打字间隔期间无人 kick → 输入断流。
        //
        // **限频 100ms**：这里原先每个 tick 都踢一次（每核 100Hz × 2 个 HID
        // 设备），TCG 下每次门铃是一次 VM exit —— 实测单次启动 1.8 万~9.8 万
        // 次 `usb_xhci_ep_kick` / `xfer_retry`，把 vCPU 拖到无法及时处理
        // 键鼠事件。挂起的 retry 只需要偶尔重踢一次。
        {
            static LAST_KICK_NS: AtomicU64 = AtomicU64::new(0);
            let now = ksupport::time::now_ns();
            let last = LAST_KICK_NS.load(AtomicOrdering::Relaxed);
            if now.saturating_sub(last) >= 100_000_000 {
                LAST_KICK_NS.store(now, AtomicOrdering::Relaxed);
                let db = doorbell_base(c);
                let regs = HID_DEVS.lock();
                for d in regs.iter() {
                    write32(db, d.slot * 4, d.ep as u32);
                }
            }
        }
    }
    drop(guard);
    // 热插拔对账不在 tick 做:register/摘除含 root 卷 FS 写(建/删占位
    // 目录),tick 是 IRQ 上下文(IF 关)——撞上持 redoxfs/blkcache 锁的
    // 线程即自旋冻结全机(曾致 boot 卡死在 init 用户态)。改为快照状态,
    // 由 devmgr 周期经 SYS_VOL_SCAN → reconcile_volumes 在进程上下文执行。
}

/// USB 热插拔对账(devmgr 周期 SYS_VOL_SCAN 进程上下文调用):按
/// MSC_DEVS 的 alive/registered 快照,新盘进存储注册表并登记占位卷、
/// 拔盘摘除卷登记 + 占位目录 + 缓存。FS 操作全部在锁外。
pub fn msc_clear_registered(i: usize) {
    let mut regs = MSC_DEVS.lock();
    if let Some(m) = regs.get_mut(i) {
        m.registered = false;
    }
}

pub fn msc_registered(i: usize) -> bool {
    let regs = MSC_DEVS.lock();
    regs.get(i).map(|m| m.registered).unwrap_or(false)
}

pub fn reconcile_volumes() {
    let mut attach: Vec<usize> = Vec::new();
    let mut detach: Vec<usize> = Vec::new();
    {
        let mut regs = MSC_DEVS.lock();
        for m in regs.iter_mut() {
            if m.alive && !m.registered {
                m.registered = true;
                if m.vol_id != usize::MAX {
                    attach.push(m.vol_id);
                }
            } else if !m.alive && m.registered {
                m.registered = false;
                if m.vol_id != usize::MAX {
                    detach.push(m.vol_id);
                }
            }
        }
    }
    for vol in attach {
        ksupport::volumes::register_pending(vol);
    }
    for vol in detach {
        ksupport::volumes::usb_detached(vol);
    }
}

/// 释放槽位(枚举失败路径/未来热拔):Enable Slot 的配对操作。
unsafe fn disable_slot(c: &mut XhciController, slot: usize) {
    if slot == 0 || slot >= 64 {
        return;
    }
    // **只处理本驱动启用过的槽位**：错配/陈旧的完成事件会带来野 slot id
    // （现场：QEMU 侧出现 slot 20..29 的 Disable Slot）。用野 id 发命令会
    // 误关别的槽位，并把它 `dev_ctx` 的物理页还回 PMM —— 随后那页被当成
    // 别人（内核栈/堆）的内存，QEMU 还会按 DCBAA[slot] 往里 DMA 1 KiB。
    if c.slot_state[slot] == 0 {
        return;
    }
    let mut trb = Trb::zero();
    trb.set_type(TRB_TYPE_DISABLE_SLOT, 0);
    trb.0[3] |= ((slot as u32) & 0xFF) << 24; // Slot ID 在控制 dword[31:24]
    if cmd_wait(c, trb).is_ok() {
        c.slot_state[slot] = 0;
        c.slot_port[slot] = 0;
        ep_rings_remove(slot);
        HID_DEVS.lock().retain(|d| d.slot != slot);
        // 输出设备上下文页随槽位释放（QEMU 在 Disable Slot 完成后不再
        // 引用它；保留会随枚举重试逐次泄漏，64 个槽位很快耗尽）。
        let ctx = c.dev_ctx[slot];
        if ctx != 0 {
            // 先清 DCBAA 项再还帧：避免槽位号被重新启用前，任何残留
            // 引用仍指向已释放的物理页（QEMU 只对活动槽位 DMA，但让
            // 表与所有权保持一致成本为零）。
            let dcbaa_p = vmm::phys_win(c.dcbaa) as *mut u8;
            write32(dcbaa_p, slot * 8, 0);
            write32(dcbaa_p, slot * 8 + 4, 0);
            c.dev_ctx[slot] = 0;
            ksupport::pmm::free_frame(ctx);
        }
    }
}

/// 枚举端口:Enable Slot → Input Context → Address Device → GET_DESCRIPTOR。
unsafe fn enumerate_port(c: &mut XhciController, port: usize, speed: u8) -> Result<(), ()> {
    // 上下文尺寸(HCCPARAMS1 CSZ):qemu-xhci 通常 32B
    let csz: usize = if read32(c.base, RC_HCCPARAMS1) & (1 << 2) != 0 { 64 } else { 32 };
    let ic_u32: usize = csz / 4;
    let speed_val = speed as u32;

    // 1) Enable Slot(返回的 slotid 已是 1-based,不再 +1——曾因此用错槽位号)
    let mut trb = Trb::zero();
    trb.set_type(TRB_TYPE_ENABLE_SLOT, 0);
    let slot = cmd_wait(c, trb)?;
    if slot == 0 || slot >= 64 || slot > c.max_slots {
        // 越界即释放：否则 QEMU 轮转分配的槽位号迟早越出本驱动的
        // per-slot 表（dev_ctx/slot_state，长度 64）。
        if slot > 0 && slot < 64 {
            let mut dt = Trb::zero();
            dt.set_type(TRB_TYPE_DISABLE_SLOT, 0);
            dt.0[3] |= ((slot as u32) & 0xFF) << 24;
            let _ = cmd_wait(c, dt);
        }
        return Err(());
    }
    c.slot_state[slot] = 1;
    c.slot_port[slot] = (port + 1) as u8;
    // 槽位号诊断（每设备一行）：QEMU 的槽位号是轮转分配的，枚举失败重试
    // 会把 slotid 推高；旧实现按 slot*1024 复用一页设备上下文，slot≥4
    // 就是 QEMU 向页外 DMA 写 —— 这行是那条路径唯一的现场依据。
    ksupport::idt::serial_hex_line("[XHCI] enum slot=", slot as u64);
    ksupport::idt::serial_hex_line("[XHCI] enum port=", (port + 1) as u64);

    // 后续任一步失败都要 Disable Slot 释放槽位,否则泄漏 64 个之后
    // 控制器报 CC 5(No Slots Available)——QEMU xhci_process_commands
    // 在所有槽位已启用时返回该码。
    macro_rules! fail {
        ($e:expr) => {{
            let _ = $e;
            disable_slot(c, slot);
            return Err(());
        }};
    }

    // 2) Input Context:Control ctx + Slot ctx + EP0 ctx(按 CSZ 定位)
    // 字段布局(与 QEMU hcd-xhci.c 读取方式一致,兼容 Linux):
    //   Slot dw0 = RouteString[19:0] | Speed[23:20] | ContextEntries[31:27]
    //   Slot dw1 = RootHubPort[23:16](QEMU xhci_lookup_uport 读此段)
    let ic = c.input_ctx;
    let icp = vmm::phys_win(ic) as *mut u32;
    core::ptr::write_bytes(icp.cast::<u8>(), 0, PAGE);
    // Input Control Context:dword0 = Drop 标志,dword1 = Add 标志
    // (A1 = Slot,A2 = EP0;QEMU 要求恰好 drop=0/add=0x3)
    write_volatile_u32(icp.add(1), 0b11);
    // Slot ctx(偏移 = csz 字节)
    let slot_ctx = icp.add(ic_u32);
    write_volatile_u32(slot_ctx, (1 << 27) | ((speed_val & 0xF) << 20));
    write_volatile_u32(slot_ctx.add(1), ((port + 1) as u32) << 16);
    // EP0 ctx(偏移 = 2×csz):EP Type=4(control),MaxPacketSize=512,
    // 传输环指针 dw2/dw3(DCS=1,与环初态 cycle 一致)
    let ep0_ring = match ep_ring_for(c, slot, 1) {
        Ok(r) => r,
        Err(_) => fail!(()),
    };
    let ep0_ctx = icp.add(ic_u32 * 2);
    write_volatile_u32(ep0_ctx.add(1), (4 << 3) | (512 << 16));
    write_volatile_u32(ep0_ctx.add(2), (ep0_ring as u32) | 1);
    write_volatile_u32(ep0_ctx.add(3), (ep0_ring >> 32) as u32);

    // DCBAA[slot] = 输出设备上下文地址(QEMU 在 Address 时读取/回写)。
    // 每槽独占一页：槽位号由 QEMU 轮转分配（disable 不回卷），复用一页
    // 按 slot*1024 偏移会在 slot≥4 时越过页尾，QEMU 的 DMA 回写就会踩
    // 坏相邻物理帧（详见 XhciController.dev_ctx 注释）。
    if c.dev_ctx[slot] == 0 {
        let ctx = match ksupport::pmm::alloc_kind(
            ksupport::pmm::FrameKindTag::Below,
            1u64 << 32,
            0,
        ) {
            Some(p) => p,
            None => fail!(()),
        };
        core::ptr::write_bytes(vmm::phys_win(ctx), 0, PAGE);
        c.dev_ctx[slot] = ctx;
        ksupport::idt::serial_hex_line("[XHCI] pg devctx=", ctx);
    }
    let out = c.dev_ctx[slot];
    let dcbaa_p = vmm::phys_win(c.dcbaa) as *mut u8;
    write32(dcbaa_p, slot * 8, out as u32);
    write32(dcbaa_p, slot * 8 + 4, (out >> 32) as u32);

    // 3) Address Device(BSR=0:分配地址并设置)。
    // Slot ID 必须放在控制字 bits 31:24(QEMU xhci_get_slot 从这里读,
    // 为 0 直接 CC5/TRB Error)。
    let mut addr_trb = Trb::zero();
    addr_trb.0[0] = ic as u32;
    addr_trb.0[1] = (ic >> 32) as u32;
    addr_trb.0[3] = (TRB_TYPE_ADDRESS_DEVICE << 10) | (((slot as u32) & 0xFF) << 24) | 1;
    if cmd_wait(c, addr_trb).is_err() {
        fail!(());
    }
    c.slot_state[slot] = 2;

    // 4) GET_DESCRIPTOR(Device, 18B):确认设备可达
    //
    // **canary**：这个 18 字节缓冲是**设备 DMA 的目的地**（control_transfer
    // 把栈地址换算成物理地址交给 xHCI）。设备若多写一个字节，就直接写穿
    // 内核栈——CPU 侧的 bulk 拷贝追踪看不到这种情况（写入者是设备）。
    // 尾巴留 16 字节 canary，传输后回查。
    let mut desc = [0u8; 18 + 16];
    desc[18..].fill(0xC7);
    let setup = [0x80, 0x06, 0x00, 0x01, 0x00, 0x00, 0x12, 0x00];
    match control_transfer(c, slot, setup, desc.as_mut_ptr(), 18, true) {
        Ok(_) => {}
        Err(_) => {
            if desc[18..].iter().any(|&b| b != 0xC7) {
                ksupport::idt::serial_hex_line("[XHCI] DEVICE DMA overran desc buf slot=", slot as u64);
            }
            fail!(())
        }
    };
    if desc[18..].iter().any(|&b| b != 0xC7) {
        ksupport::idt::serial_hex_line("[XHCI] DEVICE DMA overran desc buf slot=", slot as u64);
    }

    // 5) HID 探测:配置描述符头(9B)→ 总长 → 全量解析接口/端点
    let mut cfg = [0u8; 64 + 16];
    cfg[64..].fill(0xC7);
    let setup = [0x80, 0x06, 0x00, 0x02, 0x00, 0x00, 0x09, 0x00];
    if control_transfer(c, slot, setup, cfg.as_mut_ptr(), 9, true).is_err() {
        fail!(());
    }
    let total = u16::from_le_bytes([cfg[2], cfg[3]]) as usize;
    if total > 1 && total <= 64 {
        let setup = [0x80, 0x06, 0x00, 0x02, 0x00, 0x00, total as u8, 0x00];
        let _ = control_transfer(c, slot, setup, cfg.as_mut_ptr(), total, true);
    }
    if cfg[64..].iter().any(|&b| b != 0xC7) {
        ksupport::idt::serial_hex_line("[XHCI] DEVICE DMA overran cfg buf slot=", slot as u64);
    }
    // 解析:接口类 3(HID:protocol 1=键/其余=定位)与类 8(MSC,双 bulk)
    let mut hid_kind = 0u8;
    let mut in_ep = 0u8;
    let mut in_mps = 8usize;
    let mut msc_dev = false;
    let mut msc_out = 0u8;
    let mut msc_in = 0u8;
    let mut i = 0usize;
    while i + 2 <= 64 {
        let len = cfg[i] as usize;
        if len < 2 || i + len > 64 {
            break;
        }
        match cfg[i + 1] {
            0x04 if len >= 7 => {
                // Interface: class=cfg[i+5],protocol=cfg[i+7]
                // HID 定位设备的两种形态靠 boot 协议号区分（HID 规范
                // 1.11 §7.2.6）：protocol=2 是 boot 鼠标（相对位移
                // 报表 [0]=btn [1]=dx [2]=dy [3]=wheel），protocol=0
                // 是没有 boot 协议的绝对定位 tablet（QEMU usb-tablet）。
                // 两者报表布局完全不同，必须在枚举这里就分开——用户态
                // usbdrv 拿不到描述符，到了那边再猜就是启发式赌博。
                if cfg[i + 5] == 3 {
                    let proto = *cfg.get(i + 7).unwrap_or(&0);
                    hid_kind = match proto {
                        1 => 1, // boot 键盘
                        2 => 3, // boot 鼠标（相对）
                        _ => 2, // 绝对定位 tablet
                    };
                } else if cfg[i + 5] == 8 {
                    msc_dev = true;
                }
            }
            0x05 if len >= 7 => {
                // Endpoint(bDescriptorType=5):addr=cfg[i+2],attrs=cfg[i+3],mps=cfg[i+4..6]
                let addr = cfg[i + 2];
                let attrs = cfg[i + 3];
                let mps = u16::from_le_bytes([cfg[i + 4], cfg[i + 5]]) as usize;
                if addr & 0x80 != 0 && attrs & 3 == 3 && hid_kind != 0 && in_ep == 0 {
                    in_ep = addr & 0x0F;
                    in_mps = mps;
                }
                if msc_dev && attrs & 3 == 2 {
                    if addr & 0x80 != 0 && msc_in == 0 {
                        msc_in = addr & 0x0F;
                    }
                    if addr & 0x80 == 0 && msc_out == 0 {
                        msc_out = addr & 0x0F;
                    }
                }
            }
            _ => {}
        }
        i += len;
    }
    if cfg[0] == 9 && cfg[1] == 2 {
        let _ = cfg;
        let _ = msc_out;
        let _ = msc_in;
        let _ = msc_dev;
    }
    if hid_kind != 0 && in_ep != 0 {
        configure_hid(c, slot, hid_kind, in_ep, in_mps)?;
    }
    if msc_dev && msc_out != 0 && msc_in != 0 {
        configure_msc(c, slot, msc_out, msc_in)?;
    }
    Ok(())
}

/// HID 配置:SET_PROTOCOL(boot)+SET_IDLE → Configure Endpoint(中断 IN)
/// → 常驻装载首笔 IN 传输(此后由 drain_events 循环重装)。
unsafe fn configure_hid(
    c: &mut XhciController,
    slot: usize,
    kind: u8,
    ep: u8,
    mps: usize,
) -> Result<(), ()> {
    let epid = (ep as usize) * 2 + 1; // IN 端点 EPID = 2n+1(EP1 → 3)
    // boot 协议 + 关空闲报告(类请求,无数据阶段;失败不致命)
    let _ = control_transfer(
        c, slot,
        [0x21, 0x0B, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
        core::ptr::null_mut(), 0, false,
    );
    let _ = control_transfer(
        c, slot,
        [0x21, 0x0A, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
        core::ptr::null_mut(), 0, false,
    );
    // 报表缓冲(DMA,≤8B 用 1 页)
    let buf = ksupport::pmm::alloc_kind(ksupport::pmm::FrameKindTag::Below, 1u64 << 32, 0).ok_or(())?;
    core::ptr::write_bytes(vmm::phys_win(buf), 0, PAGE);
    let ring = ep_ring_for(c, slot, epid)?;
    ksupport::idt::serial_hex_line("[XHCI] pg hidbuf=", buf);
    ksupport::idt::serial_hex_line("[XHCI] pg hidring=", ring);
    // 输入上下文:drop=0;add = A0(slot)|A(epid)(QEMU 校验 (add&3)==1)
    let csz: usize = if read32(c.base, RC_HCCPARAMS1) & (1 << 2) != 0 { 64 } else { 32 };
    let ic_u32 = csz / 4;
    let ic = c.input_ctx;
    let icp = vmm::phys_win(ic) as *mut u32;
    core::ptr::write_bytes(icp.cast::<u8>(), 0, PAGE);
    write_volatile_u32(icp.add(1), 1 | (1 << epid));
    // Slot ctx:ContextEntries=epid;RootHubPort 保留
    let slot_ctx = icp.add(ic_u32);
    write_volatile_u32(slot_ctx, ((epid as u32) & 0x1F) << 27);
    write_volatile_u32(slot_ctx.add(1), ((c.slot_port[slot] as u32) & 0xFF) << 16);
    // EP ctx:QEMU 固定 32B 步长读 ictx+32+32*epid(=ic_u32*(epid+1)),
    // 与 CSZ 无关——EPID=3 在字节 128(曾写 96,QEMU 读到全零上下文)
    let epc = icp.add(ic_u32 * (epid + 1));
    write_volatile_u32(epc, 0); // Interval=1(QEMU 门铃驱动,不做周期门控)
    write_volatile_u32(epc.add(1), (7 << 3) | ((mps as u32 & 0xFFFF) << 16));
    write_volatile_u32(epc.add(2), (ring as u32) | 1);
    write_volatile_u32(epc.add(3), (ring >> 32) as u32);
    // Configure Endpoint
    let mut trb = Trb::zero();
    trb.0[0] = ic as u32;
    trb.0[1] = (ic >> 32) as u32;
    trb.0[3] = (TRB_TYPE_CONFIGURE_ENDPOINT << 10) | (((slot as u32) & 0xFF) << 24) | 1;
    cmd_wait(c, trb)?;
    // 配置成功现场：哪个槽位/接口类/端点被使能。键盘若在这里缺席，登录就
    // 一定拿不到输入（"有提示符、敲什么都没反应"）。
    ksupport::idt::serial_hex_line("[XHCI] hid cfg slot=", slot as u64);
    ksupport::idt::serial_hex_line("[XHCI] hid cfg kind=", kind as u64);
    ksupport::idt::serial_hex_line("[XHCI] hid cfg epid=", epid as u64);
    ksupport::idt::serial_hex_line("[XHCI] hid cfg mps=", mps as u64);
    // 注：不要试图从**输出设备上下文**读端点状态来区分"端点没使能"与
    // "使能了但不投报表"——实测（2026-11-02）QEMU 的 xHCI 只在 Address
    // Device 时填 Slot Context，Configure Endpoint 不写回 EP Context：
    // 成功与失败的启动里 `slotd0/slotd1` 都有值而 `epd0..3` 全是 0。
    // 这条线索到此为止，端点状态只能从"有没有完成事件"间接判断。
    // 登记 + 首笔 IN 传输
    HID_DEVS.lock().push(HidDev { slot, ep: epid, kind, buf, errs: 0, parked_until: 0, out: 0, last_evt: ksupport::time::now_ns() });
    // 一次挂满流水线（HID_DEPTH 笔，各用独立缓冲槽），而不是只挂一笔。
    hid_arm_topup(c, slot, epid);
    Ok(())
}

/// 空访问保持 vmm 引用(骨架阶段);未来扩展使用。
#[allow(dead_code)]
fn keep_vmm_import() {
    let _ = vmm::phys_win(0);
}

// ---------------------------------------------------------------------------
// kmod 附加出口：中断注册信息
// ---------------------------------------------------------------------------
// 内核树版本由 idt_entry 向量分支直接调用 handle_interrupt；kmod 形态由
// kmod_init 经 api.register_irq 登记向量 68（MSI-X/MSI 任一启用即可；
// 都不可用时保持 tick 轮询，不登记中断）。

static MSI_ON: AtomicU64 = AtomicU64::new(0);

pub fn msi_enabled() -> bool {
    MSI_ON.load(Ordering::Acquire) != 0
}

/// 卸载前 quiesce：还有 USB 设备则返回 1（busy）；否则停控制器并释放。
pub fn shutdown() -> u64 {
    let mut g = XHCI.lock();
    if let Some(c) = g.as_ref() {
        if c.device_count != 0 {
            return 1;
        }
        unsafe {
            let cmd = read32(c.oper, OP_USBCMD);
            write32(c.oper, OP_USBCMD, cmd & !1);
        }
    }
    XHCI_READY.store(0, Ordering::Release);
    *g = None;
    0
}
