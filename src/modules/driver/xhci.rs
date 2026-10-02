// src/modules/driver/xhci.rs — USB xHCI 主机控制器驱动(P4 骨架)
//
// 设计(spec volumes-usb §2.2):
//   PCI 枚举 qemu-xhci(1b36:000d) → MMIO(BAR0) → 复位 → DCBAA/命令环/事件环
//   → 轮询事件环(无 MSI,worker 每 tick drain)→ 端口扫描(CSC)→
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

fn pci_read(bus: u8, dev: u8, fun: u8, offset: u8) -> u32 {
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

fn pci_write(bus: u8, dev: u8, fun: u8, offset: u8, value: u32) {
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
const TRB_TYPE_ENABLE_SLOT: u32 = 17;
const TRB_TYPE_ADDRESS_DEVICE: u32 = 11;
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
    let slot = (c.cmd_ring as *mut Trb).add(idx);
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
    // 运行时寄存器偏移 HCCPARAMS1[3:0]×32
    let hcc = unsafe { read32(c.base, RC_HCCPARAMS1) };
    unsafe { c.base.add((hcc & 0xF) as usize * 32) }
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
        let evt_ptr = (c.evt_ring as *mut Trb).add(c.evt_dequeue);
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
                // Transfer Event:完成码 evt.0[2]>>24,端点 evt.0[2]>>16&0x1F
            }
            TRB_EVT_PORT_STATUS => {
                // 端口事件由端口扫描轮询覆盖;仅应答
            }
            _ => {}
        }
        // 推进 dequeue,回写 ERDP+EHB 应答
        c.evt_dequeue += 1;
        if c.evt_dequeue >= RING_TRBS - 1 {
            c.evt_dequeue = 0;
            c.evt_cycle ^= 1;
        }
        let erdp = c.evt_ring as u64 | (1 << 3); // EHB
        write64(int0, 0x18, erdp);
        if count >= 256 {
            break;
        }
    }
    count
}

/// 提交命令并等完成事件(有界自旋;TCG 下轮询是主通道)。
unsafe fn cmd_wait(c: &mut XhciController, trb: Trb) -> Result<usize, ()> {
    cmd_submit(c, trb)?;
    for _ in 0..20_000_000u32 {
        let evt_ptr = (c.evt_ring as *mut Trb).add(c.evt_dequeue);
        let evt = Trb([
            read32(evt_ptr.cast::<u8>(), 0),
            read32(evt_ptr.cast::<u8>(), 4),
            read32(evt_ptr.cast::<u8>(), 8),
            read32(evt_ptr.cast::<u8>(), 12),
        ]);
        if evt.cycle() == c.evt_cycle && evt.trb_type() == TRB_EVT_CMD_COMPLETE {
            // 消费该事件
            c.evt_dequeue += 1;
            if c.evt_dequeue >= RING_TRBS - 1 {
                c.evt_dequeue = 0;
                c.evt_cycle ^= 1;
            }
            let slot = ((evt.0[3] >> 24) & 0xFF) as usize;
            let cc = evt.0[2] >> 24;
            if cc != CC_SUCCESS {
                // 取证:完成码 + 命令环 dequeue(定位重复失败的来源)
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
    let ep0_ring = ep0_ring_for(c, slot)?;
    let mut idx = ep0_ring_tail(c, slot);
    let cycle = ep0_cycle(c, slot);
    let base = ep0_ring as *mut Trb;

    // Setup Stage(IDT=1,长度 8)
    let mut setup_trb = Trb::zero();
    setup_trb.0[0] = u32::from_ne_bytes([setup[0], setup[1], setup[2], setup[3]]);
    setup_trb.0[1] = u32::from_ne_bytes([setup[4], setup[5], setup[6], setup[7]]);
    setup_trb.0[2] = 8;
    setup_trb.0[3] = (TRB_TYPE_SETUP << 10) | (1 << 6) | cycle; // IDT|cycle
    write_trb(base.add(idx), &setup_trb);
    idx = advance(idx);

    // Data Stage(可选)
    if data_len > 0 {
        let mut data_trb = Trb::zero();
        data_trb.0[0] = data as u64 as u32;
        data_trb.0[1] = (data as u64 >> 32) as u32;
        data_trb.0[2] = data_len as u32;
        let dir_bit = if dir_in { 1 << 16 } else { 0 };
        data_trb.0[3] = (TRB_TYPE_DATA << 10) | dir_bit | (cycle ^ 1); // 数据环翻转
        write_trb(base.add(idx), &data_trb);
        idx = advance(idx);
    }

    // Status Stage(DIR 与数据相反:IN 数据 → OUT status)
    let mut status_trb = Trb::zero();
    let dir_bit = if dir_in { 0 } else { 1 << 5 };
    status_trb.0[3] = (TRB_TYPE_STATUS << 10) | dir_bit | (cycle ^ 1);
    write_trb(base.add(idx), &status_trb);
    idx = advance(idx);
    ep0_set_tail(c, slot, idx);

    // 门铃:slot,target=1(EP0 出队)
    let db = doorbell_base(c);
    write32(db, (slot as usize) * 4, 1);

    // 等 Transfer Event(type 32,EP0)
    for _ in 0..20_000_000u32 {
        let evt_ptr = (c.evt_ring as *mut Trb).add(c.evt_dequeue);
        let evt = Trb([
            read32(evt_ptr.cast::<u8>(), 0),
            read32(evt_ptr.cast::<u8>(), 4),
            read32(evt_ptr.cast::<u8>(), 8),
            read32(evt_ptr.cast::<u8>(), 12),
        ]);
        if evt.cycle() == c.evt_cycle && evt.trb_type() == TRB_EVT_TRANSFER {
            let cc = evt.0[2] >> 24;
            let bytes = evt.0[2] & 0xFFFFFF;
            // 消费
            c.evt_dequeue += 1;
            if c.evt_dequeue >= RING_TRBS - 1 {
                c.evt_dequeue = 0;
                c.evt_cycle ^= 1;
            }
            let erdp = c.evt_ring as u64 | (1 << 3);
            let runtime = runtime_base(c);
            write64(runtime.add(0x20), 0x18, erdp);
            if cc != CC_SUCCESS {
                crate::idt::serial_hex_line("[XHCI] xfer cc=", cc as u64);
                return Err(());
            }
            // 更新 EP0 tail(事件携带 TRB 指针;骨架阶段用推进计数近似)
            ep0_set_tail(c, slot, idx);
            return Ok(if dir_in { data_len - bytes as usize } else { data_len });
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

fn advance(idx: usize) -> usize {
    if idx + 1 >= RING_TRBS - 1 {
        0
    } else {
        idx + 1
    }
}

// EP0 环登记:每槽位一个环页;骨架阶段用固定表
const MAX_SLOTS_TABLE: usize = 64;
static EP0_RINGS: SpinLock<Vec<(usize, u64, usize, u32)>> = SpinLock::new(Vec::new()); // (slot, ring_phys, tail, cycle)

unsafe fn ep0_ring_for(c: &mut XhciController, slot: usize) -> Result<u64, ()> {
    let reg = EP0_RINGS.lock();
    if let Some((_, ring, _, _)) = reg.iter().find(|(s, _, _, _)| *s == slot) {
        return Ok(*ring);
    }
    drop(reg);
    let ring = crate::pmm::alloc_frame_below(1u64 << 32).ok_or(())?;
    core::ptr::write_bytes(vmm::phys_win(ring), 0, PAGE);
    // Link TRB(最后一个 TRB):type 6,指向环首,cycle 保持(骨架阶段不翻转)
    let link = (vmm::phys_win(ring) as *mut Trb).add(RING_TRBS - 1);
    let mut link_trb = Trb::zero();
    link_trb.0[0] = ring as u32;
    link_trb.0[1] = (ring >> 32) as u32;
    link_trb.0[3] = (TRB_TYPE_LINK << 10) | 1; // cycle=1(与环初态一致)
    write_trb(link, &link_trb);
    EP0_RINGS.lock().push((slot, ring, 0, 1));
    let _ = c;
    Ok(ring)
}

fn ep0_ring_tail(_c: &mut XhciController, slot: usize) -> usize {
    let reg = EP0_RINGS.lock();
    reg.iter().find(|(s, _, _, _)| *s == slot).map(|(_, _, t, _)| *t).unwrap_or(0)
}

fn ep0_cycle(_c: &mut XhciController, slot: usize) -> u32 {
    let reg = EP0_RINGS.lock();
    reg.iter().find(|(s, _, _, _)| *s == slot).map(|(_, _, _, c)| *c).unwrap_or(1)
}

fn ep0_set_tail(_c: &mut XhciController, slot: usize, tail: usize) {
    let mut reg = EP0_RINGS.lock();
    if let Some(e) = reg.iter_mut().find(|(s, _, _, _)| *s == slot) {
        e.2 = tail;
    }
}

// -----------------------------------------------------------------------
// init 与端口扫描
// -----------------------------------------------------------------------

static DISK_COUNT_CACHE: AtomicU64 = AtomicU64::new(0);

pub fn init() -> Result<(), ()> {
    crate::idt::serial_line("[XHCI] init begin");
    let Some(pci) = find_xhci() else {
        crate::idt::serial_line("[XHCI] no controller");
        return Err(());
    };
    crate::idt::serial_hex_line("[XHCI] abar=", pci.abar);
    let command = pci_read(pci.bus, pci.dev, pci.fun, 0x04);
    pci_write(
        pci.bus, pci.dev, pci.fun, 0x04,
        (command | 0x2 | 0x4) & !0x400, // MEM + BUSMASTER,关 INTx
    );
    // 持久窗口:xHCI 与 AHCI 并存,共享 MMIO 窗口会被互相重映射踩踏
    let base = crate::vmm::map_mmio_persistent(pci.abar & !0xF);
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

        // 启动
        write32(oper, OP_USBCMD, CMD_RS);
        for _ in 0..5_000_000u32 {
            if read32(oper, OP_USBSTS) & STS_HCH == 0 {
                break;
            }
            core::hint::spin_loop();
        }
        crate::idt::serial_hex_line("[XHCI] usbcmd after start=", read32(oper, OP_USBCMD) as u64);
        crate::idt::serial_hex_line("[XHCI] usbsts=", read32(oper, OP_USBSTS) as u64);
        crate::idt::serial_hex_line("[XHCI] doorbell off=", ((read32(base, RC_HCCPARAMS1) >> 16) & 0xFFFF) as u64 * 2);
        crate::idt::serial_hex_line("[XHCI] runtime off=", (caplen as u64) + ((read32(base, RC_HCCPARAMS1) & 0xF) as u64) * 32);
        crate::idt::serial_hex_line("[XHCI] pagesize=", read32(oper, OP_PAGESIZE) as u64);

        let c = XhciController {
            base,
            oper,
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

/// worker 轮询:端口扫描(CSC 变化→枚举)。
pub fn tick() {
    if XHCI_READY.load(Ordering::Acquire) == 0 {
        return;
    }
    let mut guard = XHCI.lock();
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
            if ccs && c.slot_port.iter().position(|&p| p as usize == port + 1).is_none() {
                // 新设备:枚举(有界:每 tick 至多枚举一个端口)
                c.evt_dequeue = c.evt_dequeue; // noop 保持结构
                let _ = speed;
                if enumerate_port(c, port, speed as u8).is_ok() {
                    c.device_count += 1;
                    crate::idt::serial_hex_line("[XHCI] devices=", c.device_count as u64);
                }
                break; // 一次 tick 只枚举一个,避免阻塞 worker
            }
        }
        drain_events(c);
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

    // 2) Input Context:Control ctx + Slot ctx + EP0 ctx(按 CSZ 定位)
    let ic = c.input_ctx;
    let icp = vmm::phys_win(ic) as *mut u32;
    core::ptr::write_bytes(icp.cast::<u8>(), 0, PAGE);
    // Input Control Context:dword0 = Drop 标志,dword1 = Add 标志
    // (A1 = Slot,A2 = EP0)
    write_volatile_u32(icp.add(1), 0b11);
    // Slot ctx(偏移 = csz 字节):Context Entries=1,RootHubPort,Speed
    let slot_ctx = icp.add(ic_u32);
    write_volatile_u32(slot_ctx, 1); // Context Entries = 1
    write_volatile_u32(
        slot_ctx.add(1),
        ((speed_val & 0xF) << 20) | (((port + 1) as u32) << 24),
    );
    // EP0 ctx(偏移 = 2×csz):EP Type=4(control),MaxPacketSize=512
    let ep0_ctx = icp.add(ic_u32 * 2);
    write_volatile_u32(ep0_ctx.add(1), (4 << 3) | (512 << 16));

    // DCBAA[slot] = 输出设备上下文地址
    let out = c.dev_ctx + (slot as u64) * 1024;
    let dcbaa_p = vmm::phys_win(c.dcbaa) as *mut u8;
    write32(dcbaa_p, slot * 8, out as u32);
    write32(dcbaa_p, slot * 8 + 4, (out >> 32) as u32);

    // 3) Address Device(BSR=0:分配地址并设置)
    crate::idt::serial_line("[XHCI] enum: addressing");
    let mut addr_trb = Trb::zero();
    addr_trb.0[0] = ic as u32;
    addr_trb.0[1] = (ic >> 32) as u32;
    addr_trb.0[3] = (TRB_TYPE_ADDRESS_DEVICE << 10) | 1;
    let _ = cmd_wait(c, addr_trb)?;
    c.slot_state[slot] = 2;
    crate::idt::serial_line("[XHCI] enum: addressed");

    // 4) GET_DESCRIPTOR(Device, 18B)→ 打印 VID/PID
    let mut desc = [0u8; 18];
    let setup = [0x80, 0x06, 0x00, 0x01, 0x00, 0x00, 0x12, 0x00];
    control_transfer(c, slot, setup, desc.as_mut_ptr(), 18, true)?;
    crate::idt::serial_line("[XHCI] enum: desc read");
    let vid = u16::from_le_bytes([desc[8], desc[9]]);
    let pid = u16::from_le_bytes([desc[10], desc[11]]);
    crate::idt::serial_hex_line("[XHCI] device VID/PID=", ((vid as u64) << 16) | pid as u64);
    Ok(())
}

/// 空访问保持 vmm 引用(骨架阶段);未来扩展使用。
#[allow(dead_code)]
fn keep_vmm_import() {
    let _ = vmm::phys_win(0);
}
