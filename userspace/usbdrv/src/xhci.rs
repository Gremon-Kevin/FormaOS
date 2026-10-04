// src/modules/driver/xhci.rs — USB xHCI 主机控制器驱动(P4 骨架)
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

use crate::sync::SpinLock;
use crate::vmm;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

// -----------------------------------------------------------------------
// PCI 枚举(复用 ahci.rs 的 PCI 配置空间访问)
// -----------------------------------------------------------------------

const PCI_ADDR: u16 = 0xCF8;
const PCI_DATA: u16 = 0xCFC;

pub(crate) fn pci_read(bus: u8, dev: u8, fun: u8, offset: u8) -> u32 {
    let address = 0x8000_0000u32
        | ((bus as u32) << 16)
        | ((dev as u32) << 11)
        | ((fun as u32) << 8)
        | (offset as u32 & 0xFC);
    unsafe {
        crate::io::outl(PCI_ADDR, address);
        crate::io::inl(PCI_DATA)
    }
}

pub(crate) fn pci_write(bus: u8, dev: u8, fun: u8, offset: u8, value: u32) {
    let address = 0x8000_0000u32
        | ((bus as u32) << 16)
        | ((dev as u32) << 11)
        | ((fun as u32) << 8)
        | (offset as u32 & 0xFC);
    unsafe {
        crate::io::outl(PCI_ADDR, address);
        crate::io::outl(PCI_DATA, value);
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct PciDevice {
    pub(crate) bus: u8,
    pub(crate) dev: u8,
    pub(crate) fun: u8,
    pub(crate) abar: u64,
}

pub(crate) fn find_xhci() -> Option<PciDevice> {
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

pub(crate) unsafe fn pci_cap_offset(bus: u8, dev: u8, fun: u8, want: u8) -> Option<u8> {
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
pub(crate) unsafe fn enable_msix0(bus: u8, dev: u8, fun: u8, mmio: *mut u8) -> bool {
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
    let bir = tbl >> 29;
    if bir != 0 {
        return false; // 表不在 BAR0
    }
    let table_off = (tbl & 0x1F_FFF8) as usize;
    let apic_id = crate::apic::lapic_id() as u32;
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

pub(crate) unsafe fn enable_msi(bus: u8, dev: u8, fun: u8) -> bool {
    let Some(off) = pci_cap_offset(bus, dev, fun, PCI_CAP_ID_MSI) else {
        return false;
    };
    let cap = pci_read(bus, dev, fun, off);
    let control = (cap >> 16) as u16;
    let is_64bit = control & (1 << 7) != 0;
    let apic_id = crate::apic::lapic_id() as u32;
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
pub(crate) const XHCI_MSI_VECTOR: u8 = 68;
const PCI_CAP_ID_MSI: u8 = 0x05;
const PCI_CAP_ID_MSIX: u8 = 0x11;
const STS_HCH: u32 = 1 << 0;
const STS_CNR: u32 = 1 << 11;

// -----------------------------------------------------------------------
// TRB 定义
// -----------------------------------------------------------------------

const TRB_SIZE: usize = 16;
const RING_TRBS: usize = 64; // 每页 4096/64,最后一个为 Link TRB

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
    dev_ctx: u64,    // 设备上下文输出缓冲(复用)
    cmd_enqueue: usize, // 命令环 TRB 索引
    cmd_cycle: u32,
    evt_dequeue: usize,
    evt_cycle: u32,
    /// 每槽位:已分配(Enable Slot 成功)与已设地址(Address Device 成功)
    slot_state: [u8; 64],  // 0=空 1=已启用 2=已寻址
    slot_port: [u8; 64],   // 槽位→根端口(1-based)
    device_count: usize,
}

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

/// 写 TRB 到命令环 enqueue 指针,推进(跨 Link TRB),响门铃。
unsafe fn cmd_submit(c: &mut XhciController, trb: Trb) -> Result<(), ()> {
    let idx = c.cmd_enqueue;
    if idx >= RING_TRBS - 1 {
        return Err(()); // 环满( Link TRB 处理见下;骨架阶段环深足够)
    }
    let slot = (vmm::phys_win(c.cmd_ring) as *mut Trb).add(idx);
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
    // 响命令环门铃(doorbell 0,target 0)
    let db = doorbell_base(c);
    write32(db, 0, 0);
    Ok(())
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

/// 事件环 drain:处理全部待处理事件,推进 ERDP(EHB 置位应答)。
/// 返回处理的事件数。Transfer Event 的数据由各等待者经 request 表匹配。
unsafe fn drain_events(c: &mut XhciController) -> usize {
    let mut count = 0usize;
    let runtime = runtime_base(c);
    // Interrupter 0 的 ERDP(运行时寄存器组 + 0x20 + 0x18? — Int0 布局:
    //   IMAN +0, IMOD +4, ERSTSZ +8, 保留 +12, ERSTBA +16, ERDP +24)
    let int0 = runtime.add(0x20);
    loop {
        let evt_ptr = (vmm::phys_win(c.evt_ring) as *mut Trb).add(c.evt_dequeue);
        let evt = Trb([
            read32(evt_ptr.cast::<u8>(), 0),
            read32(evt_ptr.cast::<u8>(), 4),
            read32(evt_ptr.cast::<u8>(), 8),
            read32(evt_ptr.cast::<u8>(), 12),
        ]);
        if evt.cycle() != c.evt_cycle {
            break; // 无更多事件
        }
        count += 1;
        match evt.trb_type() {
            TRB_EVT_CMD_COMPLETE => {
                let slot = (evt.0[2] >> 24) & 0xFF;
                let cc = evt.0[2] >> 24; // 注:CC 在 dword2 高 8 位
                let _ = (slot, cc);
                // 槽位状态机在 wait_cmd 的匹配逻辑里推进;这里仅应答
            }
            TRB_EVT_TRANSFER => {
                // HID 中断 IN 报表:分发 + 重新装载(EP0 事件由
                // control_transfer 的等待循环自取,不会到这里排队)
                let cc = evt.0[2] >> 24;
                let epid = ((evt.0[3] >> 16) & 0x1F) as usize;
                let eslot = ((evt.0[3] >> 24) & 0xFF) as usize;
                let remaining = evt.0[2] & 0xFFFFFF;
                let done = evt.0[0] as u64 | ((evt.0[1] as u64) << 32);
                hid_transfer_event(c, eslot, epid, cc, remaining, done);
            }
            TRB_EVT_PORT_STATUS => {
                // 端口事件由端口扫描轮询覆盖;仅应答
            }
            _ => {}
        }
        // 推进 dequeue,回写 ERDP+EHB 应答(指向下一待读槽位——
        // QEMU 用 ERDP 派生 dp_idx 判满环,恒写基址会假满)
        c.evt_dequeue += 1;
        if c.evt_dequeue >= RING_TRBS { // 事件环 64 槽全用,无 Link TRB——曾按命令环约定 63 提前回绕,每 64 事件丢一个且 cycle 错位
            c.evt_dequeue = 0;
            c.evt_cycle ^= 1;
        }
        let erdp = (c.evt_ring + (c.evt_dequeue as u64) * TRB_SIZE as u64) | (1 << 3); // EHB
        write64(int0, 0x18, erdp);
        if count >= 256 {
            break;
        }
    }
    count
}

/// 提交命令并等完成事件(墙钟超时 5s——原生毫秒级,TCG 放大 ~30x 仍充裕;
/// 计数式自旋在原生/虚拟机速度差下语义漂移,墙钟才是真机正确的度量)。
unsafe fn cmd_wait(c: &mut XhciController, trb: Trb) -> Result<usize, ()> {
    cmd_submit(c, trb)?;
    let deadline = crate::time::now_ns() + 5_000_000_000u64;
    while crate::time::now_ns() < deadline {
        let evt_ptr = (vmm::phys_win(c.evt_ring) as *mut Trb).add(c.evt_dequeue);
        let evt = Trb([
            read32(evt_ptr.cast::<u8>(), 0),
            read32(evt_ptr.cast::<u8>(), 4),
            read32(evt_ptr.cast::<u8>(), 8),
            read32(evt_ptr.cast::<u8>(), 12),
        ]);
        if evt.cycle() == c.evt_cycle && evt.trb_type() == TRB_EVT_CMD_COMPLETE {
            // 消费该事件
            c.evt_dequeue += 1;
            if c.evt_dequeue >= RING_TRBS { // 事件环 64 槽全用,无 Link TRB——曾按命令环约定 63 提前回绕,每 64 事件丢一个且 cycle 错位
                c.evt_dequeue = 0;
                c.evt_cycle ^= 1;
            }
            let slot = ((evt.0[3] >> 24) & 0xFF) as usize;
            let cc = evt.0[2] >> 24;
            if cc != CC_SUCCESS {
                // 取证:完成码 + 槽位 + 命令环 dequeue
                crate::idt::serial_hex_line("[XHCI] cmd cc=", cc as u64);
                crate::idt::serial_hex_line("[XHCI] cmd slot=", slot as u64);
                crate::idt::serial_hex_line("[XHCI] cmd deq=", evt.0[0] as u64);
                return Err(());
            }
            return Ok(slot);
        }
        core::hint::spin_loop();
    }
    crate::idt::serial_line("[XHCI] cmd timeout");
    Err(())
}

// -----------------------------------------------------------------------
// 控制传输(端点 0)
// -----------------------------------------------------------------------

/// 控制传输:setup(8B)+ 可选数据 + status;返回传输字节数。
unsafe fn control_transfer(
    c: &mut XhciController,
    slot: usize,
    setup: [u8; 8],
    data: *mut u8,
    data_len: usize,
    dir_in: bool,
) -> Result<usize, ()> {
    // 端点 0 环:复用命令环之后的专用页?骨架阶段:每槽一个 EP0 环,
    // 存放于 DCBAA[0] 之外的自管表(简化:固定复用 input_ctx 页之后)。
    // 这里用独立分配的 EP0 环页(登记在 SLOT_EP0 表)。
    let ep0_ring = ep_ring_for(c, slot, 1)?;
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
                idx = 0;
                cycle ^= 1;
                let link = base.add(RING_TRBS - 1);
                let mut lt = Trb([
                    read32(link.cast::<u8>(), 0),
                    read32(link.cast::<u8>(), 4),
                    read32(link.cast::<u8>(), 8),
                    read32(link.cast::<u8>(), 12),
                ]);
                lt.0[3] = (lt.0[3] & !1) | cycle;
                write_trb(link, &lt);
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

    // Data Stage(可选;DIR bit16:IN=1)。用户态无恒等映射:栈/堆 VA 不可
    // DMA,数据阶段经 DMA 暂存页中转(内核态的恒等捷径移植后失效——
    // 曾直传栈指针,QEMU DMA 落在 RAM 之外,描述符读回全零)
    let (xfer_va, xfer_phys) = if data_len > 0 {
        let (va, phys) = crate::kapi::stage_page();
        if !dir_in {
            core::ptr::copy_nonoverlapping(data, va, data_len);
        }
        (va, phys)
    } else {
        (core::ptr::null_mut(), 0u64)
    };
    if data_len > 0 {
        let mut data_trb = Trb::zero();
        data_trb.0[0] = xfer_phys as u32;
        data_trb.0[1] = (xfer_phys >> 32) as u32;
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

    // 等 Transfer Event(type 32,EP0)——墙钟超时 10s(移植坑:原 20M 计数式
    // 自旋在 TCG 下一次失败传输烧 2-3 分钟,饿死块请求服务)
    let xfer_deadline = crate::time::now_ns() + 10_000_000_000u64;
    while crate::time::now_ns() < xfer_deadline {
        let evt_ptr = (vmm::phys_win(c.evt_ring) as *mut Trb).add(c.evt_dequeue);
        let evt = Trb([
            read32(evt_ptr.cast::<u8>(), 0),
            read32(evt_ptr.cast::<u8>(), 4),
            read32(evt_ptr.cast::<u8>(), 8),
            read32(evt_ptr.cast::<u8>(), 12),
        ]);
        if evt.cycle() == c.evt_cycle && evt.trb_type() == TRB_EVT_TRANSFER {
            let cc = evt.0[2] >> 24;
            let bytes = evt.0[2] & 0xFFFFFF;
            let ev_epid = ((evt.0[3] >> 16) & 0x1F) as usize;
            let ev_slot = ((evt.0[3] >> 24) & 0xFF) as usize;
            // 消费
            c.evt_dequeue += 1;
            if c.evt_dequeue >= RING_TRBS { // 事件环 64 槽全用,无 Link TRB——曾按命令环约定 63 提前回绕,每 64 事件丢一个且 cycle 错位
                c.evt_dequeue = 0;
                c.evt_cycle ^= 1;
            }
            let erdp = (c.evt_ring + (c.evt_dequeue as u64) * TRB_SIZE as u64) | (1 << 3);
            let runtime = runtime_base(c);
            write64(runtime.add(0x20), 0x18, erdp);
            // 非本槽 EP0 的报表事件(如 HID 中断 IN)转交分发,继续等
            if ev_slot != slot || ev_epid != 1 {
                let done = evt.0[0] as u64 | ((evt.0[1] as u64) << 32);
                hid_transfer_event(c, ev_slot, ev_epid, cc, bytes, done);
                continue;
            }
            if cc != CC_SUCCESS {
                crate::idt::serial_hex_line("[XHCI] xfer cc=", cc as u64);
                return Err(());
            }
            ep_set_pos(slot, 1, idx, cycle);
            let n = if dir_in { data_len - bytes as usize } else { data_len };
            if dir_in && data_len > 0 {
                // 暂存页 → 调用方缓冲(IN 数据阶段)
                core::ptr::copy_nonoverlapping(xfer_va, data, n);
            }
            return Ok(n);
        }
        core::hint::spin_loop();
    }
    crate::idt::serial_line("[XHCI] xfer timeout");
    Err(())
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
    let ring = crate::pmm::alloc_frame_below(1u64 << 32).ok_or(())?;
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
        cycle ^= 1;
        let link = base.add(RING_TRBS - 1);
        let mut lt = Trb([
            read32(link.cast::<u8>(), 0),
            read32(link.cast::<u8>(), 4),
            read32(link.cast::<u8>(), 8),
            read32(link.cast::<u8>(), 12),
        ]);
        lt.0[3] = (lt.0[3] & !1) | cycle;
        write_trb(link, &lt);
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
struct HidDev {
    slot: usize,
    ep: usize,
    kind: u8,
    buf: u64,     // 报表缓冲(≤8B,DMA)
    prev: [u8; 8] // 键盘报表去抖(上一次按下集合)
}

static HID_DEVS: SpinLock<Vec<HidDev>> = SpinLock::new(Vec::new());

/// HID usage → PS/2 set-1 scancode。返回 (code, extended:e0 前缀)。
/// 表值按 IBM PS/2 set-1 权威表;曾凭记忆写错致字母互换(r→w/t→z)。
fn hid_to_ps2(u: u8) -> Option<(u8, bool)> {
    let c = |code: u8| Some((code, false));
    let e = |code: u8| Some((code, true));
    match u {
        0x04..=0x1D => {
            // a..z:PS/2 q=0x10..p=0x19,a=0x1E..l=0x26,z=0x2C..m=0x32
            const AZ: [u8; 26] = [
                0x1E, 0x30, 0x2E, 0x20, 0x12, 0x21, 0x22, 0x23, 0x17, 0x24,
                0x25, 0x26, 0x32, 0x31, 0x18, 0x19, 0x10, 0x13, 0x1F, 0x14,
                0x16, 0x2F, 0x11, 0x2D, 0x15, 0x2C,
            ];
            c(AZ[(u - 0x04) as usize])
        }
        0x1E..=0x27 => c(u - 0x1E + 0x02), // 1..0
        0x28 => c(0x1C),                   // Enter
        0x29 => c(0x01),                   // Esc
        0x2A => c(0x0E),                   // Backspace
        0x2B => c(0x0F),                   // Tab
        0x2C => c(0x39),                   // Space
        0x2D => c(0x0C),                   // -
        0x2E => c(0x0D),                   // =
        0x2F => c(0x1A),                   // [
        0x30 => c(0x1B),                   // ]
        0x31 => c(0x2B),                   // \
        0x33 => c(0x27),                   // ;
        0x34 => c(0x28),                   // '
        0x35 => c(0x29),                   // `
        0x36 => c(0x33),                   // ,
        0x37 => c(0x34),                   // .
        0x38 => c(0x35),                   // /
        0x39 => c(0x3A),                   // CapsLock
        0x3A..=0x43 => c(u - 0x3A + 0x3B), // F1-F10
        0x44 => c(0x57),                   // F11
        0x45 => c(0x58),                   // F12
        0x49 => e(0x52),                   // Insert
        0x4A => e(0x47),                   // Home
        0x4B => e(0x49),                   // PgUp
        0x4C => e(0x53),                   // Delete
        0x4D => e(0x4F),                   // End
        0x4E => e(0x51),                   // PgDn
        0x4F => e(0x4D),                   // →
        0x50 => e(0x4B),                   // ←
        0x51 => e(0x50),                   // ↓
        0x52 => e(0x48),                   // ↑
        0x53 => c(0x45),                   // NumLock
        0x54 => e(0x35),                   // KP /
        0x55 => c(0x37),                   // KP *
        0x56 => c(0x4A),                   // KP -
        0x57 => c(0x4E),                   // KP +
        0x58 => e(0x1C),                   // KP Enter
        0x59..=0x61 => c(u - 0x59 + 0x4F), // KP 1..9
        0x62 => c(0x52),                   // KP 0
        0x63 => c(0x53),                   // KP .
        _ => None,
    }
}

/// 键盘 boot 报表(8B:[mods,res,k1..k6])→ 与上次差异逐键投递 kbdout。
/// 投递通道复用 PS/2:set-1 make/break 经 keyboard::decode,布局状态机一致。
/// 键盘 boot 报表(8B:[mods,res,k1..k6])→ 与上次差异逐键投递 kbdout。
/// 投递通道复用 PS/2:set-1 make/break 经 keyboard::decode,布局状态机一致。
/// 注:QEMU 挂 usb-kbd 后 send-key 只路由 USB HID,PS/2 收不到键——
/// 本函数是登录输入的唯一通道(P7 删 PS/2 后硬件上也不会双投递)。
fn hid_kbd_report(d: &mut HidDev, data: &[u8; 8]) {
    // 修饰键:bit0..7 → lctrl,lshift,lalt,lgui,rctrl,rshift,ralt,rgui
    // (code, _, extended:e0 前缀)
    const MODS: [(u8, bool); 8] = [
        (0x1D, false), (0x2A, false), (0x38, false), (0x5B, true),
        (0x1D, true), (0x36, false), (0x38, true), (0x5C, true),
    ];
    let prev = d.prev;
    for (bit, &(code, ext)) in MODS.iter().enumerate() {
        let mask = 1u8 << bit;
        let now = data[0] & mask != 0;
        let was = prev[0] & mask != 0;
        if now == was {
            continue;
        }
        if ext {
            crate::driver::kbdout::feed(0xE0);
        }
        crate::driver::kbdout::feed(if now { code } else { code | 0x80 });
    }
    // 普通键槽 k1..k6(去 0 项;按下集合差分)
    for i in 2..8 {
        let u = data[i];
        if u == 0 {
            continue;
        }
        if prev[2..8].contains(&u) {
            continue;
        }
        if let Some((code, ext)) = hid_to_ps2(u) {
            if ext {
                crate::driver::kbdout::feed(0xE0);
                crate::driver::kbdout::feed(code);
            } else {
                crate::driver::kbdout::feed(code);
            }
        }
    }
    for u in prev.iter().take(8).skip(2) {
        if *u == 0 || data[2..8].contains(u) {
            continue;
        }
        if let Some((code, ext)) = hid_to_ps2(*u) {
            if ext {
                crate::driver::kbdout::feed(0xE0);
                crate::driver::kbdout::feed(code | 0x80);
            } else {
                crate::driver::kbdout::feed(code | 0x80);
            }
        }
    }
    d.prev = *data;
}

/// Transfer Event 分发(drain_events 调用):HID 报表消费 + 重新装载。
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
    let (kind, buf) = {
        let mut reg = HID_DEVS.lock();
        (reg[i].kind, reg[i].buf)
    };
    if cc == CC_SUCCESS || cc == 13 {
        // CC_SHORT_PACKET:实际收到的字节数 = 装载长度 - remaining
        let got = 8usize.saturating_sub(remaining as usize).min(8);
        if got > 0 {
            let p = vmm::phys_win(buf) as *const u8;
            let mut report = [0u8; 8];
            core::ptr::copy_nonoverlapping(p, report.as_mut_ptr(), got);
            if kind == 1 {
                let mut reg = HID_DEVS.lock();
                hid_kbd_report(&mut reg[i], &report);
            } else if kind == 2 {
                // usb-tablet 绝对定位:[0]=按钮 [1..2]=X LE16 [3..4]=Y LE16 [5]=dz
                crate::driver::hidmouse::push_report(&report);
            }
        }
    }
    // 重装载前先校准 tail:NAK 挂起的 retry 会阻塞 QEMU 取环,盲目 +1
    // 推进会让我们的 tail 与 QEMU dequeue 永久错位(重装载堆积、输入
    // 延迟补播)。以完成事件携带的 TRB 指针为准:tail = 完成项 +1。
    if let Some(ring) = ep_ring_of(slot, ep) {
        let idx = (done_trb & !0xF).wrapping_sub(ring) / TRB_SIZE as u64;
        if idx < RING_TRBS as u64 - 1 {
            let (cur_t, cur_c) = ep_tail_cycle(slot, ep);
            if idx + 1 == RING_TRBS as u64 - 1 {
                // 完成项紧邻 Link:下一写入回环首,cycle 翻转
                if cur_t != 0 {
                    ep_set_pos(slot, ep, 0, cur_c ^ 1);
                }
            } else if (idx as usize) + 1 != cur_t {
                ep_set_pos(slot, ep, idx as usize + 1, cur_c);
            }
        }
    }
    // 重新装载 Normal TRB(常驻轮询)
    let mut trb = Trb::zero();
    trb.0[0] = buf as u32;
    trb.0[1] = (buf >> 32) as u32;
    trb.0[2] = 8;
    trb.0[3] = (TRB_TYPE_NORMAL << 10) | (1 << 5); // IOC
    ep_push_and_ring(c, slot, ep, &mut trb);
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
    alive: bool,      // false = 已拔出(索引占位保留,卷号稳定)
    registered: bool, // 已向卷层登记
}

static MSC_DEVS: SpinLock<Vec<MscDev>> = SpinLock::new(Vec::new());

pub const USB_VOL_BASE: usize = 8;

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

/// 单段传输:提交 Normal TRB→门铃→等匹配事件;不匹配事件转交 HID。
unsafe fn ep_xfer(
    c: &mut XhciController,
    slot: usize,
    epid: usize,
    buf: u64,
    len: usize,
    dir_in: bool,
) -> Result<usize, ()> {
    ep_ring_for(c, slot, epid)?;
    let mut trb = Trb::zero();
    trb.0[0] = buf as u32;
    trb.0[1] = (buf >> 32) as u32;
    trb.0[2] = (len as u32) & 0x1FFFF;
    // NORMAL TRB 不带 DIR 位(bit16 保留——OVMF 也不置;曾置位疑似干扰)
    trb.0[3] = (TRB_TYPE_NORMAL << 10) | (1 << 5); // IOC
    ep_push_and_ring(c, slot, epid, &mut trb);
    // 墙钟超时 10s(BOT 大命令/慢 U 盘在 TCG 下需放宽;原生毫秒级)。
    // 计数式自旋在速度差下语义漂移(600M 原生 0.6s vs TCG ~20s)。
    let deadline = crate::time::now_ns() + 10_000_000_000u64;
    let mut next_kick = crate::time::now_ns() + 50_000_000u64;
    while crate::time::now_ns() < deadline {
        // 等待期间每 50ms 补踢 HID 中断端点:QEMU xHCI 对无数据 NAK 的
        // 中断传输挂起 retry,只有门铃能重踢——命令在飞时 tick 可能被
        // 跳过,此处代踢,防止打字与块 I/O 并发时输入断流。
        if crate::time::now_ns() >= next_kick {
            next_kick = crate::time::now_ns() + 50_000_000u64;
            let db = doorbell_base(c);
            let regs = HID_DEVS.lock();
            for d in regs.iter() {
                if d.slot != slot {
                    write32(db, d.slot * 4, d.ep as u32);
                }
            }
        }
        // (continue 等待本端点事件)
        let evt_ptr = (vmm::phys_win(c.evt_ring) as *mut Trb).add(c.evt_dequeue);
        let evt = Trb([
            read32(evt_ptr.cast::<u8>(), 0),
            read32(evt_ptr.cast::<u8>(), 4),
            read32(evt_ptr.cast::<u8>(), 8),
            read32(evt_ptr.cast::<u8>(), 12),
        ]);
        if evt.cycle() == c.evt_cycle && evt.trb_type() == TRB_EVT_TRANSFER {
            let cc = evt.0[2] >> 24;
            let remaining = evt.0[2] & 0xFFFFFF;
            let ev_epid = ((evt.0[3] >> 16) & 0x1F) as usize;
            let ev_slot = ((evt.0[3] >> 24) & 0xFF) as usize;
            c.evt_dequeue += 1;
            if c.evt_dequeue >= RING_TRBS { // 事件环 64 槽全用,无 Link TRB——曾按命令环约定 63 提前回绕,每 64 事件丢一个且 cycle 错位
                c.evt_dequeue = 0;
                c.evt_cycle ^= 1;
            }
            let erdp = (c.evt_ring + (c.evt_dequeue as u64) * TRB_SIZE as u64) | (1 << 3);
            write64(runtime_base(c).add(0x20), 0x18, erdp);
            if ev_slot != slot || ev_epid != epid {
                let done = evt.0[0] as u64 | ((evt.0[1] as u64) << 32);
                hid_transfer_event(c, ev_slot, ev_epid, cc, remaining, done);
                continue;
            }
            if cc == CC_SUCCESS || cc == 13 {
                return Ok(len - remaining as usize);
            }
            crate::idt::serial_hex_line("[XHCI] msc xfer cc=", cc as u64);
            return Err(());
        }
        core::hint::spin_loop();
    }
    crate::idt::serial_line("[XHCI] msc xfer timeout");
    Err(())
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

/// BOT 命令:cb(SCSI 命令,≤16B)+ 可选数据阶段(缓冲指针,长度,IN?,≤4K);
/// 返回传输字节数。数据经驱动暂存页中转(调用方缓冲的 DMA 地址不可靠:
/// 内核栈/堆映射非恒等,曾致收数全零)。
unsafe fn msc_cmd(
    c: &mut XhciController,
    m: &mut MscDev,
    cb: &[u8],
    data: Option<(*mut u8, usize, bool)>,
) -> Result<usize, ()> {
    let (dbuf, dlen, dir_in) = match data {
        Some((p, len, dir)) => (p, len, dir),
        None => (core::ptr::null_mut(), 0, false),
    };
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
    if ep_xfer(c, m.slot, m.ep_out, m.cbw, 31, false).is_err() {
        return Err(());
    }
    // Data(经驱动暂存页中转)
    let transferred = if dlen > 0 {
        let sp = vmm::phys_win(m.stage) as *mut u8;
        if !dir_in {
            core::ptr::copy_nonoverlapping(dbuf, sp, dlen);
        }
        match ep_xfer(c, m.slot, if dir_in { m.ep_in } else { m.ep_out }, m.stage, dlen, dir_in) {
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
    if ep_xfer(c, m.slot, m.ep_in, m.csw, 13, true).is_err() {
        return Err(());
    }
    let sig = read32(cswp, 0);
    let stag = read32(cswp, 4);
    let status = *(cswp.add(12));
    if sig != CSW_SIG || stag != m.tag {
        crate::idt::serial_line("[XHCI] msc csw bad");
        return Err(());
    }
    if status != 0 {
        crate::idt::serial_hex_line("[XHCI] msc status=", status as u64);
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
    crate::idt::serial_line("[XHCI] msc reset recovery");
}

/// 读扇区(count ≤ 8,512B/扇区)。逐扇区 BOT 命令(单包数据阶段);
/// 失败自动做复位恢复并整段重试一次。
pub fn usb_read(disk: usize, lba: u64, count: u8, buf: &mut [u8]) -> Result<(), ()> {
    for attempt in 0..2 {
        if usb_read_once(disk, lba, count, buf).is_ok() {
            return Ok(());
        }
        if attempt == 0 {
            let mut guard = XHCI.lock();
            let Some(c) = guard.as_mut() else { return Err(()) };
            let mut regs = MSC_DEVS.lock();
            let Some(m) = regs.get_mut(disk).filter(|mm| mm.alive) else { return Err(()) };
            unsafe { msc_reset_recovery(c, m) };
        }
    }
    Err(())
}

fn usb_read_once(disk: usize, lba: u64, count: u8, buf: &mut [u8]) -> Result<(), ()> {
    let mut guard = XHCI.lock();
    let Some(c) = guard.as_mut() else { return Err(()) };
    let mut regs = MSC_DEVS.lock();
    let Some(m) = regs.get_mut(disk).filter(|mm| mm.alive) else { return Err(()) };
    // 单条 READ(10) 覆盖整段(count ≤ 8 = 4K 块):多包数据阶段本身可靠
    // ——曾误判"多包 DMA 全零",实为读到 MBR 合法内容,逐扇区拆分徒增
    // 8 倍 BOT 命令数。DMA 落点用驱动暂存页中转。
    let sector = m.base_lba + lba;
    let mut cb = [0u8; 10];
    cb[0] = 0x28; // READ(10)
    cb[2] = (sector >> 24) as u8;
    cb[3] = (sector >> 16) as u8;
    cb[4] = (sector >> 8) as u8;
    cb[5] = sector as u8;
    cb[7] = 0;
    cb[8] = count;
    unsafe { msc_cmd(c, m, &cb, Some((buf.as_mut_ptr(), count as usize * 512, true)))? };
    Ok(())
}

/// 写扇区(逐扇区 BOT 命令);失败复位恢复 + 重试一次。
pub fn usb_write(disk: usize, lba: u64, count: u8, buf: &[u8]) -> Result<(), ()> {
    for attempt in 0..2 {
        let ok = (|| -> Result<(), ()> {
            let mut guard = XHCI.lock();
            let Some(c) = guard.as_mut() else { return Err(()) };
            let mut regs = MSC_DEVS.lock();
            let Some(m) = regs.get_mut(disk).filter(|mm| mm.alive) else { return Err(()) };
            let sector = m.base_lba + lba;
            let mut cb = [0u8; 10];
            cb[0] = 0x2A; // WRITE(10)
            cb[2] = (sector >> 24) as u8;
            cb[3] = (sector >> 16) as u8;
            cb[4] = (sector >> 8) as u8;
            cb[5] = sector as u8;
            cb[7] = 0;
            cb[8] = count;
            unsafe {
                msc_cmd(c, m, &cb, Some((buf.as_ptr() as *mut u8, count as usize * 512, false)))?;
            }
            Ok(())
        })();
        if ok.is_ok() {
            return Ok(());
        }
        if attempt == 0 {
            let mut guard = XHCI.lock();
            let Some(c) = guard.as_mut() else { return Err(()) };
            let mut regs = MSC_DEVS.lock();
            let Some(m) = regs.get_mut(disk).filter(|mm| mm.alive) else { return Err(()) };
            unsafe { msc_reset_recovery(c, m) };
        }
    }
    Err(())
}

/// MSC 设备配置:SET_CONFIGURATION → Configure Endpoint(双 bulk)→
/// READ CAPACITY 探测容量。
unsafe fn configure_msc(
    c: &mut XhciController,
    slot: usize,
    ep_out: u8,
    ep_in: u8,
    mps_out: usize,
    mps_in: usize,
) -> Result<(), ()> {
    let _ = control_transfer(
        c, slot,
        [0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00],
        core::ptr::null_mut(), 0, false,
    );
    let epid_out = (ep_out & 0x0F) as usize * 2; // OUT: EPID = 2n
    let epid_in = (ep_in & 0x0F) as usize * 2 + 1; // IN: EPID = 2n+1
    let cbw = crate::pmm::alloc_frame_below(1u64 << 32).ok_or(())?;
    let csw = crate::pmm::alloc_frame_below(1u64 << 32).ok_or(())?;
    let stage = crate::pmm::alloc_frame_below(1u64 << 32).ok_or(())?;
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
    });
    // READ CAPACITY(10):末 LBA+1 = 扇区数
    let idx = MSC_DEVS.lock().len() - 1;
    let mut cap = [0u8; 8];
    let mut cb = [0u8; 10];
    cb[0] = 0x25;
    {
        let mut regs = MSC_DEVS.lock();
        let m = regs.get_mut(idx).ok_or(())?;
        msc_cmd(c, m, &cb, Some((cap.as_mut_ptr(), cap.len(), true)))?;
        m.sectors = u32::from_be_bytes([cap[0], cap[1], cap[2], cap[3]]).wrapping_add(1);
        crate::idt::serial_hex_line("[XHCI] msc sectors=", m.sectors as u64);
        // 分区基址:GPT 优先(LBA1 "EFI PART" 签名 → 首个非空分区项;
        // 有保护 MBR type 0xEE 或纯 GPT 无 MBR 都识别),否则 MBR 首分区;
        // 裸格式化盘(无表无签名)基址 0。
        // QEMU vvfat ESP = MBR+FAT16@63;FormaOS 自格式化盘 = 纯 GPT 无 MBR。
        let mut mbr = [0u8; 512];
        let mut rc = [0u8; 10];
        rc[0] = 0x28; // READ(10), LBA 0, 1 扇区
        rc[8] = 1;
        msc_cmd(c, m, &rc, Some((mbr.as_mut_ptr(), mbr.len(), true)))?;
        let mut gpt = mbr[0x1BE + 4] == 0xEE; // 保护 MBR
        if !gpt && (mbr[510] != 0x55 || mbr[511] != 0xAA) {
            // 无 MBR:探测 LBA1 是否直接是 GPT 头(纯 GPT 盘)
            let mut probe = [0u8; 512];
            let mut gh = [0u8; 10];
            gh[0] = 0x28;
            gh[5] = 1; // LBA 1
            gh[8] = 1;
            if msc_cmd(c, m, &gh, Some((probe.as_mut_ptr(), probe.len(), true))).is_ok()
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
            msc_cmd(c, m, &gh, Some((hdr.as_mut_ptr(), hdr.len(), true)))?;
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
                    msc_cmd(c, m, &re, Some((ent.as_mut_ptr(), ent.len(), true)))?;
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
        crate::idt::serial_hex_line("[XHCI] msc base lba=", m.base_lba);
    }
    Ok(())
}

static DISK_COUNT_CACHE: AtomicU64 = AtomicU64::new(0);

pub fn init(base_va: usize) -> Result<(), ()> {
    crate::idt::serial_line("[XHCI] init begin (userspace usbdrv)");
    let base = base_va as *mut u8;
    unsafe {
        let caplen = read32(base, RC_CAPLENGTH) & 0xFF;
        crate::idt::serial_hex_line("[XHCI] caplen=", caplen as u64);
        crate::idt::serial_hex_line("[XHCI] hccparams1=", read32(base, RC_HCCPARAMS1) as u64);
        crate::idt::serial_hex_line("[XHCI] hcsparams1=", read32(base, RC_HCSPARAMS1) as u64);
    }
    crate::idt::serial_line("[XHCI] mmio mapped");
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
        crate::idt::serial_line("[XHCI] reset issued");
        for _ in 0..2_000_000u32 {
            if read32(oper, OP_USBCMD) & CMD_HCRST == 0 && read32(oper, OP_USBSTS) & STS_CNR == 0 {
                break;
            }
            core::hint::spin_loop();
        }
        crate::idt::serial_line("[XHCI] reset done");
        let params1 = read32(base, RC_HCSPARAMS1);
        // QEMU 布局(实测寄存器):ports 在 byte3(8),slots 在 byte0(64)。
        // 注:与 spec 位段不同,但与 Linux 驱动读取方式一致。
        let max_ports = ((params1 >> 24) & 0xFF) as usize;
        let max_slots = (params1 & 0xFF) as usize;

        // 分配:DCBAA / 命令环 / 事件环 / ERST / 输入上下文 / 设备上下文
        let dcbaa = crate::pmm::alloc_frame_below(1u64 << 32).ok_or(())?;
        let cmd_ring = crate::pmm::alloc_frame_below(1u64 << 32).ok_or(())?;
        let evt_ring = crate::pmm::alloc_frame_below(1u64 << 32).ok_or(())?;
        let erst = crate::pmm::alloc_frame_below(1u64 << 32).ok_or(())?;
        let input_ctx = crate::pmm::alloc_frame_below(1u64 << 32).ok_or(())?;
        let dev_ctx = crate::pmm::alloc_frame_below(1u64 << 32).ok_or(())?;
        for addr in [dcbaa, cmd_ring, evt_ring, erst, input_ctx, dev_ctx] {
            core::ptr::write_bytes(vmm::phys_win(addr), 0, PAGE);
        }

        // 命令环 Link TRB(指向环首,type 6,cycle=1)
        let link = (vmm::phys_win(cmd_ring) as *mut Trb).add(RING_TRBS - 1);
        let mut link_trb = Trb::zero();
        link_trb.0[0] = cmd_ring as u32;
        link_trb.0[1] = (cmd_ring >> 32) as u32;
        link_trb.0[3] = (TRB_TYPE_LINK << 10) | 1;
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
            crate::idt::serial_line("[XHCI] scratchpad unsupported in skeleton");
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
        crate::idt::serial_hex_line("[XHCI] runtime=", runtime as u64 - base as u64);
        crate::idt::serial_hex_line("[XHCI] doorbell=", doorbell_for(base) as u64 - base as u64);
        let int0 = runtime.add(0x20);
        write32(int0, 0x08, 1); // ERSTSZ = 1
        write64(int0, 0x10, erst as u64); // ERSTBA(写 ERSTSZ 后)
        write64(int0, 0x18, evt_ring as u64); // ERDP

        // 消息中断:MSI/MSI-X 编程在内核侧(OWN+MMIO_MAP 时)完成,此处仅开 IE
        let msi_on = true;

        // 启动(INTE 与 RS 同置:事件完成由 MSI 投递,无 MSI 的控制器
        // 该位无副作用,tick 轮询照常)
        write32(oper, OP_USBCMD, CMD_RS | CMD_INTE);
        for _ in 0..5_000_000u32 {
            if read32(oper, OP_USBSTS) & STS_HCH == 0 {
                break;
            }
            core::hint::spin_loop();
        }
        crate::idt::serial_hex_line("[XHCI] usbcmd after start=", read32(oper, OP_USBCMD) as u64);
        crate::idt::serial_hex_line("[XHCI] usbsts=", read32(oper, OP_USBSTS) as u64);
        // IMAN.IE=1(IP=bit0 写 1 才清,这里不置;IE=bit1)。ERSTBA 已装载
        // 且 HC 已运行——至此事件完成/端口变更经 MSI 投递到向量 68。
        if msi_on {
            write32(int0, 0x00, 1 << 1);
        }
        crate::idt::serial_hex_line("[XHCI] doorbell off=", ((read32(base, RC_HCCPARAMS1) >> 16) & 0xFFFF) as u64 * 2);
        crate::idt::serial_hex_line("[XHCI] runtime off=", (caplen as u64) + ((read32(base, RC_HCCPARAMS1) & 0xF) as u64) * 32);
        crate::idt::serial_hex_line("[XHCI] pagesize=", read32(oper, OP_PAGESIZE) as u64);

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
            dev_ctx,
            cmd_enqueue: 0,
            cmd_cycle: 1,
            evt_dequeue: 0,
            evt_cycle: 1,
            slot_state: [0; 64],
            slot_port: [0; 64],
            device_count: 0,
        };
        *XHCI.lock() = Some(c);
        XHCI_READY.store(1, Ordering::Release);
        crate::idt::serial_hex_line("[XHCI] ready ports=", max_ports as u64);
        Ok(())
    }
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
/// 中断上下文不可自旋等锁(持有者可能在进程上下文自旋等本中断)——
/// try_lock 失败直接返回:ep_xfer/cmd_wait 的自旋循环内联消费事件,
/// 持锁者会自服务。未启用消息中断的控制器本函数永不被投递(tick 兜底)。
pub fn handle_interrupt() {
    if XHCI_READY.load(Ordering::Acquire) == 0 {
        return;
    }
    // 投递取证:只记头三次(1/2/4 次进位),证明消息中断真的到达向量 68
    static MSI_N: AtomicU64 = AtomicU64::new(0);
    let n = MSI_N.fetch_add(1, Ordering::Relaxed) + 1;
    if n == 1 || n == 2 || n == 4 || n == 64 {
        crate::idt::serial_hex_line("[XHCI] msi irq #", n);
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

/// worker 轮询:端口扫描(CSC 变化→枚举)。主循环别名 port_scan。
pub fn port_scan() {
    tick();
}

pub fn tick() {
    if XHCI_READY.load(Ordering::Acquire) == 0 {
        return;
    }
    // try_lock:锁可能被进程上下文的 MSC 命令持有(自旋等 USB 完成)——
    // tick 在中断上下文 lock() 会自旋到死(持有者被抢占无法恢复)。
    // 忙时跳过本轮,命令路径自己 drain 事件。
    let Some(mut guard) = XHCI.try_lock() else { return };
    let Some(c) = guard.as_mut() else { return };
    unsafe {
        for port in 0..c.max_ports {
            let portsc_addr = c.oper.add(OP_PORTSC0 + port * 16);
            let sc = read32(portsc_addr, 0);
            // 单次诊断:首个 tick 打印前 8 个端口的 PORTSC(逐端口独立标记)
            static PORT_DIAG: [AtomicU64; 8] = [
                AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0),
                AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0),
            ];
            if port < 8 && PORT_DIAG[port].swap(1, Ordering::AcqRel) == 0 {
                crate::idt::serial_hex_line("[XHCI] portsc[", port as u64);
                crate::idt::serial_hex_line("[XHCI]        =", sc as u64);
            }
            // 变化位先清(CSC/PEC/PRC/PLC/WRC 写 1 清)
            let changes = sc & (PS_CSC_BIT | PS_PEC_BIT | PS_PRC_BIT | PS_PLC_BIT | PS_WRC_BIT);
            if changes != 0 {
                write32(portsc_addr, 0, sc & !(PS_CSC_BIT | PS_PEC_BIT | PS_PRC_BIT | PS_PLC_BIT | PS_WRC_BIT));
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
                            crate::idt::serial_line("[XHCI] msc detached");
                        }
                    }
                }
            }
            if ccs && c.slot_port.iter().position(|&p| p as usize == port + 1).is_none() {
                // 新设备:枚举(有界:每 tick 至多枚举一个端口)。
                // 单端口连续失败 2 次后放弃(坏设备/不支持设备不能饿死
                // 主循环的块请求服务——每轮失败重试可烧 10-30s TCG)
                static PORT_FAIL: [AtomicU64; 64] = [const { AtomicU64::new(0) }; 64];
                if PORT_FAIL[port].load(Ordering::Relaxed) >= 2 {
                    continue;
                }
                let _ = speed;
                if enumerate_port(c, port, speed as u8).is_ok() {
                    c.device_count += 1;
                    crate::idt::serial_hex_line("[XHCI] devices=", c.device_count as u64);
                } else {
                    PORT_FAIL[port].fetch_add(1, Ordering::Relaxed);
                }
                break; // 一次 tick 只枚举一个,避免阻塞 worker
            }
        }
        drain_events(c);
        // HID 中断端点补门铃:QEMU xHCI 对无数据 NAK 的中断传输挂起 retry,
        // 之后只有门铃能重踢;打字间隔期间无人 kick → 输入断流。每 tick 补
        // 一脚踢活挂起的 retry(有按键即完成,无按键再 NAK 无害)。
        let db = doorbell_base(c);
        {
            let regs = HID_DEVS.lock();
            for d in regs.iter() {
                write32(db, d.slot * 4, d.ep as u32);
            }
        }
    }
    drop(guard);
    // 热插拔对账不在 tick 做:register/摘除含 root 卷 FS 写(建/删占位
    // 目录),tick 是 IRQ 上下文(IF 关)——撞上持 redoxfs/blkcache 锁的
    // 线程即自旋冻结全机(曾致 boot 卡死在 init 用户态)。改为快照状态,
    // 由 devmgr 周期经 SYS_VOL_SCAN → reconcile_volumes 在进程上下文执行。
}

/// USB 热插拔对账(进程上下文):按 MSC_DEVS 的 alive/registered 快照,
/// 新盘登记占位卷、拔盘摘除卷登记 + 占位目录 + 缓存。FS 操作全部在
/// 锁外、devmgr 的进程上下文里进行(SYS_VOL_SCAN;devmgr ~250ms 一轮)。
pub fn msc_clear_registered(i: usize) {
    let mut regs = MSC_DEVS.lock();
    if let Some(m) = regs.get_mut(i) {
        m.registered = false;
    }
}

/// 主循环事件泵(单线程持锁):清 IMAN.IP → 排空事件环。
pub fn drain_locked() {
    if XHCI_READY.load(Ordering::Acquire) == 0 {
        return;
    }
    let mut guard = XHCI.lock();
    let Some(c) = guard.as_mut() else { return };
    unsafe {
        let int0 = runtime_base(c).add(0x20);
        // 先清 IP(写 1):drain 期间新事件会重新置位并再发一次 MSI
        write32(int0, 0x00, read32(int0, 0x00) | 1);
        drain_events(c);
    }
}

/// MSC 盘信息(供起盘登记):返回 (sectors, base_lba)。
pub fn msc_info(disk: usize) -> Option<(u32, u64)> {
    let regs = MSC_DEVS.lock();
    regs.get(disk).filter(|m| m.alive).map(|m| (m.sectors, m.base_lba))
}

/// MSC 盘在位状态(主循环对账:上线 bring_up / 拔出 notify-down)。
pub fn msc_alive(disk: usize) -> Option<bool> {
    let regs = MSC_DEVS.lock();
    regs.get(disk).map(|m| m.alive)
}

pub fn msc_count() -> usize {
    MSC_DEVS.lock().len()
}

/// 指定类别 HID 设备是否在位(1=boot 键盘 2=定位)——供 DSM 登记。
pub fn hid_present(kind: u8) -> bool {
    HID_DEVS.lock().iter().any(|d| d.kind == kind)
}

/// 释放槽位(枚举失败路径/未来热拔):Enable Slot 的配对操作。
unsafe fn disable_slot(c: &mut XhciController, slot: usize) {
    let mut trb = Trb::zero();
    trb.set_type(TRB_TYPE_DISABLE_SLOT, 0);
    trb.0[3] |= ((slot as u32) & 0xFF) << 24; // Slot ID 在控制 dword[31:24]
    if cmd_wait(c, trb).is_ok() {
        c.slot_state[slot] = 0;
        c.slot_port[slot] = 0;
        ep_rings_remove(slot);
        HID_DEVS.lock().retain(|d| d.slot != slot);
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
    if slot == 0 || slot >= 64 {
        return Err(());
    }
    c.slot_state[slot] = 1;
    c.slot_port[slot] = (port + 1) as u8;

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

    // DCBAA[slot] = 输出设备上下文地址(QEMU 在 Address 时读取)
    let out = c.dev_ctx + (slot as u64) * 1024;
    let dcbaa_p = vmm::phys_win(c.dcbaa) as *mut u8;
    write32(dcbaa_p, slot * 8, out as u32);
    write32(dcbaa_p, slot * 8 + 4, (out >> 32) as u32);

    // 3) Address Device(BSR=0:分配地址并设置)。
    // Slot ID 必须放在控制字 bits 31:24(QEMU xhci_get_slot 从这里读,
    // 为 0 直接 CC5/TRB Error)。
    crate::idt::serial_line("[XHCI] enum: addressing");
    let mut addr_trb = Trb::zero();
    addr_trb.0[0] = ic as u32;
    addr_trb.0[1] = (ic >> 32) as u32;
    addr_trb.0[3] = (TRB_TYPE_ADDRESS_DEVICE << 10) | (((slot as u32) & 0xFF) << 24) | 1;
    if cmd_wait(c, addr_trb).is_err() {
        fail!(());
    }
    c.slot_state[slot] = 2;
    crate::idt::serial_line("[XHCI] enum: addressed");

    // 4) GET_DESCRIPTOR(Device, 18B)→ 打印 VID/PID
    let mut desc = [0u8; 18];
    let setup = [0x80, 0x06, 0x00, 0x01, 0x00, 0x00, 0x12, 0x00];
    if control_transfer(c, slot, setup, desc.as_mut_ptr(), 18, true).is_err() {
        fail!(());
    }
    crate::idt::serial_line("[XHCI] enum: desc read");
    let vid = u16::from_le_bytes([desc[8], desc[9]]);
    let pid = u16::from_le_bytes([desc[10], desc[11]]);
    crate::idt::serial_hex_line("[XHCI] device VID/PID=", ((vid as u64) << 16) | pid as u64);

    // 5) HID 探测:配置描述符头(9B)→ 总长 → 全量解析接口/端点
    let mut cfg = [0u8; 64];
    let setup = [0x80, 0x06, 0x00, 0x02, 0x00, 0x00, 0x09, 0x00];
    if control_transfer(c, slot, setup, cfg.as_mut_ptr(), 9, true).is_err() {
        fail!(());
    }
    let total = u16::from_le_bytes([cfg[2], cfg[3]]) as usize;
    if total > 1 && total <= 64 {
        let setup = [0x80, 0x06, 0x00, 0x02, 0x00, 0x00, total as u8, 0x00];
        let _ = control_transfer(c, slot, setup, cfg.as_mut_ptr(), total, true);
    }
    // 解析:接口类 3(HID:protocol 1=键/其余=定位)与类 8(MSC,双 bulk)
    let mut hid_kind = 0u8;
    let mut in_ep = 0u8;
    let mut in_mps = 8usize;
    let mut msc_dev = false;
    let mut msc_out = 0u8;
    let mut msc_out_mps = 0usize;
    let mut msc_in = 0u8;
    let mut msc_in_mps = 0usize;
    let mut i = 0usize;
    while i + 2 <= 64 {
        let len = cfg[i] as usize;
        if len < 2 || i + len > 64 {
            break;
        }
        match cfg[i + 1] {
            0x04 if len >= 7 => {
                // Interface: class=cfg[i+5],protocol=cfg[i+7]
                // QEMU usb-tablet protocol=0(boot 协议只有键盘=1/鼠标=2),
                // 非 1 的 HID 接口按定位设备处理。
                if cfg[i + 5] == 3 {
                    hid_kind = if *cfg.get(i + 7).unwrap_or(&0) == 1 { 1 } else { 2 };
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
                        msc_in_mps = mps;
                    }
                    if addr & 0x80 == 0 && msc_out == 0 {
                        msc_out = addr & 0x0F;
                        msc_out_mps = mps;
                    }
                }
            }
            _ => {}
        }
        i += len;
    }
    if cfg[0] == 9 && cfg[1] == 2 {
        crate::idt::serial_hex_line(
            "[XHCI] probe",
            ((cfg[2] as u64) << 32) | ((msc_out as u64) << 24) | ((msc_in as u64) << 16)
                | ((msc_dev as u64) << 8) | (hid_kind as u64),
        );
    }
    if hid_kind != 0 && in_ep != 0 {
        configure_hid(c, slot, hid_kind, in_ep, in_mps)?;
        crate::idt::serial_hex_line("[XHCI] hid kind=", hid_kind as u64);
    }
    if msc_dev && msc_out != 0 && msc_in != 0 {
        configure_msc(c, slot, msc_out, msc_in, msc_out_mps, msc_in_mps)?;
        crate::idt::serial_hex_line(
            "[XHCI] msc ready disks=",
            MSC_DEVS.lock().len() as u64,
        );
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
    // boot 协议 + 关空闲报告:仅键盘(kind=1)。定位设备(tablet)不支持
    // boot 协议,SET_PROTOCOL 会被 QEMU STALL/Babble——每次失败烧 10s
    // 墙钟超时且无限重试,曾饿死主循环的块请求服务(挂载 45s 超时)
    if kind == 1 {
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
    }
    // 报表缓冲(DMA,≤8B 用 1 页)
    let buf = crate::pmm::alloc_frame_below(1u64 << 32).ok_or(())?;
    core::ptr::write_bytes(vmm::phys_win(buf), 0, PAGE);
    let ring = ep_ring_for(c, slot, epid)?;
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
    // 登记 + 首笔 IN 传输
    HID_DEVS.lock().push(HidDev { slot, ep: epid, kind, buf, prev: [0; 8] });
    let mut t = Trb::zero();
    t.0[0] = buf as u32;
    t.0[1] = (buf >> 32) as u32;
    t.0[2] = 8;
    t.0[3] = (TRB_TYPE_NORMAL << 10) | (1 << 5); // IOC
    ep_push_and_ring(c, slot, epid, &mut t);
    Ok(())
}

/// 空访问保持 vmm 引用(骨架阶段);未来扩展使用。
#[allow(dead_code)]
fn keep_vmm_import() {
    let _ = vmm::phys_win(0);
}
