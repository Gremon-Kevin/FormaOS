// src/modules/driver/xhci.rs — xHCI 总线辅助(内核侧仅存的两类职责)
//
// USB 驱动本体已全部移至用户态服务 usbdrv(userspace/usbdrv):控制器
// 复位/环建立/枚举/BOT/HID 全在驱动进程完成。内核侧保留:
//   1. PCI 配置空间访问与 MSI/MSI-X 编程(特权操作,Own/MMIO_MAP 时执行)
//   2. USB_VOL_BASE 盘号段常量(块层/卷层分派)
// 中断(向量 68)由 IDT 臂转 udrv::on_irq() 仅计数+EOI,内核不碰设备 MMIO。

use core::ptr;

pub(crate) const XHCI_MSI_VECTOR: u8 = 68;
const PCI_CAP_ID_MSI: u8 = 0x05;
const PCI_CAP_ID_MSIX: u8 = 0x11;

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
// 返回 true = 已启用消息中断;false = 控制器无该能力(驱动轮询兜底)。
// -----------------------------------------------------------------------

/// PCI_STATUS 在 0x06,非 4 对齐——pci_read 按 dword 取整到 0x04,
/// CAP_LIST 位(STATUS bit4)落在返回值的 bit20。
unsafe fn pci_cap_offset(bus: u8, dev: u8, fun: u8, want: u8) -> Option<u8> {
    let cmd_status = pci_read(bus, dev, fun, 0x04);
    if cmd_status & (0x10 << 16) == 0 {
        return None; // CAP_LIST 未置
    }
    let mut off = (pci_read(bus, dev, fun, 0x34) & 0xFC) as u8;
    for _ in 0..16 {
        if off == 0 {
            return None;
        }
        let id = (pci_read(bus, dev, fun, off) & 0xFF) as u8;
        if id == want {
            return Some(off);
        }
        off = ((pci_read(bus, dev, fun, off) >> 8) & 0xFC) as u8;
    }
    None
}

pub(crate) unsafe fn enable_msix0(bus: u8, dev: u8, fun: u8, mmio: *mut u8) -> bool {
    let Some(off) = pci_cap_offset(bus, dev, fun, PCI_CAP_ID_MSIX) else { return false };
    let ctrl = pci_read(bus, dev, fun, off + 8);
    let table_size = (ctrl & 0x7FF) as u32 + 1;
    let bar_ind = (ctrl >> 28) & 0x7;
    let table_off = pci_read(bus, dev, fun, off + 4) & !0x7;
    if bar_ind != 0 || table_size == 0 {
        return false; // 表在其它 BAR:qemu-xhci 表在 BAR0,其它布局不支持
    }
    let func = pci_read(bus, dev, fun, 0x0C) >> 3; // MSI-X 表项 8B,func=0
    let entry = mmio.add(table_off as usize + func as usize * 16);
    let apic_id = crate::apic::lapic_id() as u32;
    unsafe {
        ptr::write_volatile(entry.cast::<u32>(), 0xFEE0_0000u32 | (apic_id << 12));
        ptr::write_volatile(entry.add(8).cast::<u32>(), XHCI_MSI_VECTOR as u32);
    }
    let cmd = pci_read(bus, dev, fun, off + 8);
    pci_write(bus, dev, fun, off + 8, cmd | 0x8000_0000); // MSIXE
    true
}

pub(crate) unsafe fn enable_msi(bus: u8, dev: u8, fun: u8) -> bool {
    let Some(off) = pci_cap_offset(bus, dev, fun, PCI_CAP_ID_MSI) else { return false };
    let msg_ctl = (pci_read(bus, dev, fun, off + 2) >> 16) & 0xFFFF;
    let addr_off: u8 = if msg_ctl & 0x80 != 0 { 0x0C } else { 0x08 }; // 64 位地址
    let data_off = addr_off + 4;
    let enable_off = off + 2;
    let apic_id = crate::apic::lapic_id() as u32;
    pci_write(bus, dev, fun, off + addr_off, 0xFEE0_0000u32 | (apic_id << 12));
    pci_write(bus, dev, fun, off + data_off, XHCI_MSI_VECTOR as u32);
    let old = pci_read(bus, dev, fun, enable_off);
    pci_write(bus, dev, fun, enable_off, old | 0x1); // MSI Enable
    true
}

/// USB 盘在 blkcache 盘号空间的起始段(vol ≥ 8 = usb disk 0..,最多 8 盘)。
pub const USB_VOL_BASE: usize = 8;
