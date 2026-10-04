// usbdrv — 用户态 USB 驱动服务(xHCI)
//
// 启动序:forma_udrv_own()(内核移交控制权,驱动重启=设备重置)
//   → forma_udrv_mmio_map()(BAR0 UC 映射;PCI MEM/BUSMASTER/MSI 编程在内核侧)
//   → xhci::init(base)(复位控制器、建 DCBAA/命令环/事件环/ERST)
//   → 端口扫描枚举:HID(键/鼠)→ INPUT_INJECT;MSC → READ CAPACITY →
//     BLK_REGISTER(ctl/data 两页 DMA)+ DEV_NOTIFY(上线)→ devmgr 挂载 /Volumes
//   → 主循环:POLL(IRQ 计数)→ 事件环排空 → 块请求服务 → 端口扫描 → 5ms 睡眠
//
// 块协议见内核 modules/driver/udrv.rs 头注(控制页+数据页,<4G DMA)。
// 限制:MMIO 页无 PTE_SHM——本服务不得 fork(单例驱动服务)。

#![allow(dead_code, static_mut_refs, unused_variables, unused_imports)]

extern crate alloc;

mod kapi;
mod xhci;

// 内核 API 垫片:移植的 xhci.rs 原样引用 crate::pmm/vmm/idt/time/driver/sync/flight
mod pmm { pub use crate::kapi::pmm::*; }
mod vmm { pub use crate::kapi::vmm::*; }
mod idt { pub use crate::kapi::idt::*; }
mod time { pub use crate::kapi::time::*; }
mod flight { pub use crate::kapi::flight::*; }
mod sync { pub use crate::kapi::sync::*; }
mod io { pub use crate::kapi::io::*; }
mod apic { pub fn lapic_id() -> u32 { 0 } } // PCI/MSI 死代码路径的占位
mod driver {
    pub mod kbdout { pub use crate::kapi::driver::kbdout::*; }
    pub mod hidmouse { pub use crate::kapi::driver::hidmouse::*; }
}

use kapi::dma_alloc_page;

extern "C" {
    fn forma_udrv_own() -> i32;
    fn forma_udrv_mmio_map() -> i64;
    fn forma_udrv_poll() -> i64;
    fn forma_udrv_input_inject(kind: u32, ptr: *const u8, len: usize) -> i32;
    fn forma_udrv_blk_register(slot: u32, ctl_phys: u64, data_phys: u64) -> i32;
    fn forma_udrv_dev_notify(slot: u32, added: u32, sectors: u32, base_lba: u64) -> i32;
    fn forma_udrv_clr_reg(slot: u32) -> i32;
    // DSM 设备模型(devmgr 管理)
    fn forma_driver_register(name: *const u8, class: u32) -> i32;
    fn forma_driver_set_state(slot: u32, state: u32) -> i32;
    fn forma_driver_heartbeat(slot: u32) -> i32;
    fn sched_yield() -> i32;
}

// -----------------------------------------------------------------------
// DSM 设备登记(devmgr 统一管理):驱动即服务,设备上线时注册、
// 主循环心跳,状态经 devmgr 设备表可见。
// -----------------------------------------------------------------------

const CLS_KEYBOARD: u32 = 1;
const CLS_BLOCK: u32 = 2;
const CLS_MOUSE: u32 = 8;
const STATE_READY: u32 = 2;

static mut DEVICES: Option<Vec<(u32, [u8; 16])>> = None; // (slot, name)

fn devices() -> &'static mut Vec<(u32, [u8; 16])> {
    unsafe {
        let p = &raw mut DEVICES;
        if (*p).is_none() {
            *p = Some(Vec::new());
        }
        (*p).as_mut().unwrap()
    }
}

/// 幂等登记一台设备( Ready 状态,随后主循环心跳)。
fn ensure_device(name: &[u8], class: u32) {
    if devices().iter().any(|(_, n)| &n[..name.len()] == name) {
        return;
    }
    let mut z = [0u8; 16];
    z[..name.len()].copy_from_slice(name);
    let slot = unsafe { forma_driver_register(z.as_ptr(), class) };
    if slot >= 0 {
        unsafe { forma_driver_set_state(slot as u32, STATE_READY) };
        devices().push((slot as u32, z));
        klog("[usbdrv] device registered\n");
    }
}

fn heartbeat_all() {
    for (slot, _) in devices().iter() {
        unsafe { forma_driver_heartbeat(*slot) };
    }
}

/// 内核串口通道(调试输出,与内核 [XHCI] 打印同通道)
pub fn klog(s: &str) {
    crate::kapi::serial_log(s);
}

/// 注入键盘 scancode(Set-1,与内核 HID 相同语义)
pub fn kbd_inject(sc: u8) {
    unsafe { forma_udrv_input_inject(1, &sc, 1) };
}

/// 注入鼠标报表(8 字节)
pub fn mouse_inject(report: &[u8; 8]) {
    unsafe { forma_udrv_input_inject(2, report.as_ptr(), 8) };
}

// -----------------------------------------------------------------------
// 每盘控制页/数据页(块协议,布局与内核 udrv.rs 对齐)
// -----------------------------------------------------------------------

const CTL_MAGIC: u32 = 0x5544_5256;

struct DiskCtl {
    ctl_va: *mut u8,
    data_va: *mut u8,
    slot: usize,
}
unsafe impl Send for DiskCtl {}

static mut DISKS: Option<Vec<DiskCtl>> = None;

fn disks() -> &'static mut Vec<DiskCtl> {
    unsafe {
        let p = &raw mut DISKS;
        if (*p).is_none() {
            *p = Some(Vec::new());
        }
        (*p).as_mut().unwrap()
    }
}

/// 起盘:两页 DMA + 登记 + 通知(上线)。sectors/base_lba 由 BOT 枚举求得。
unsafe fn bring_up_disk(slot: usize, sectors: u32, base_lba: u64) -> bool {
    let Some((ctl_va, ctl_phys)) = dma_alloc_page() else { return false };
    let Some((data_va, data_phys)) = dma_alloc_page() else { return false };
    core::ptr::write_volatile(ctl_va.cast::<u32>(), CTL_MAGIC);
    core::ptr::write_volatile(ctl_va.add(0x20).cast::<u32>(), 0u32);
    if forma_udrv_blk_register(slot as u32, ctl_phys, data_phys) != 0 {
        klog("[usbdrv] blk_register failed\n");
        return false;
    }
    if forma_udrv_dev_notify(slot as u32, 1, sectors, base_lba) != 0 {
        klog("[usbdrv] dev_notify failed\n");
        return false;
    }
    disks().push(DiskCtl { ctl_va, data_va, slot });
    klog(&alloc::format!(
        "[usbdrv] disk{} up (sectors={} base_lba={})\n",
        slot, sectors, base_lba
    ));
    // DSM 登记:块设备归 usbdrv,devmgr 设备表可见
    let mut name = alloc::format!("usbdisk{}\0", slot).into_bytes();
    ensure_device(&name, CLS_BLOCK);
    let _ = &mut name;
    true
}

/// 服务块请求:扫描每盘控制页,有未完成请求则执行 BOT 传输并回写状态。
unsafe fn service_requests() {
    for d in disks().iter_mut() {
        let ctl = d.ctl_va;
        // 心跳+视角取证:ctl+0x2C=扫描计数,ctl+0x30=驱动看到的内核 cookie
        static mut SCANTICK: u64 = 0;
        SCANTICK += 1;
        core::ptr::write_volatile(ctl.add(0x2C).cast::<u64>(), SCANTICK);
        let kcookie = core::ptr::read_volatile(ctl.add(0x18).cast::<u64>());
        core::ptr::write_volatile(ctl.add(0x30).cast::<u64>(), kcookie);
        let magic = core::ptr::read_volatile(ctl.cast::<u32>());
        if magic != CTL_MAGIC {
            continue;
        }
        let done = core::ptr::read_volatile(ctl.add(0x20).cast::<u32>());
        if done == 1 {
            continue;
        }
        let cookie = core::ptr::read_volatile(ctl.add(0x18).cast::<u64>());
        if cookie == 0 {
            continue; // 无请求
        }
        let rw = core::ptr::read_volatile(ctl.add(0x04));
        let count = core::ptr::read_volatile(ctl.add(0x05)) as usize;
        let lba = core::ptr::read_volatile(ctl.add(0x08).cast::<u64>());
        let len = core::ptr::read_volatile(ctl.add(0x10).cast::<u32>()) as usize;
        if count == 0 || count > 8 || len > 4096 || len != count * 512 {
            core::ptr::write_volatile(ctl.add(0x14).cast::<i32>(), -22); // EINVAL
            core::ptr::write_volatile(ctl.add(0x20).cast::<u32>(), 1u32);
            continue;
        }
        // BOT(数据页即 DMA 缓冲,msc_cmd 内部经 stage 页中转);计时取证
        let t0 = crate::time::now_ns();
        let st = if rw == 1 {
            xhci::usb_write(d.slot, lba, count as u8, core::slice::from_raw_parts(d.data_va, len))
        } else {
            xhci::usb_read(d.slot, lba, count as u8, core::slice::from_raw_parts_mut(d.data_va, len))
        };
        core::ptr::write_volatile(ctl.add(0x14).cast::<i32>(), if st.is_ok() { 0 } else { -5 });
        core::ptr::write_volatile(ctl.add(0x20).cast::<u32>(), 1u32);
        klog(&alloc::format!(
            "[usbdrv] svc cookie={} ok={} took={}ms\n",
            cookie,
            st.is_ok(),
            (crate::time::now_ns() - t0) / 1_000_000
        ));
    }
}

/// 起盘/拔盘对账:MSC 枚举完成的新盘 → BLK_REGISTER+DEV_NOTIFY(上线);
/// 端口热拔标记 !alive 的旧盘 → DEV_NOTIFY(下线)+控制页摘除。
unsafe fn sync_disks() {
    // 上线
    let count = xhci::msc_count();
    for i in 0..count {
        let owned = disks().iter().any(|d| d.slot == i);
        if owned {
            continue;
        }
        if let Some((sectors, base_lba)) = xhci::msc_info(i) {
            if sectors > 0 && bring_up_disk(i, sectors, base_lba) {
                klog("[usbdrv] disk registered\n");
            }
        }
    }
    // 下线(倒序摘,防索引漂移)
    for i in (0..disks().len()).rev() {
        let d = &disks()[i];
        if xhci::msc_alive(d.slot) == Some(false) {
            let _ = forma_udrv_dev_notify(d.slot as u32, 0, 0, 0);
            disks().remove(i);
            klog("[usbdrv] disk detached\n");
        }
    }
}

fn main() {
    klog("[usbdrv] starting\n");
    unsafe {
        if forma_udrv_own() != 0 {
            klog("[usbdrv] OWN rejected\n");
            return;
        }
        let mmio = forma_udrv_mmio_map();
        if mmio <= 0 {
            klog("[usbdrv] mmio_map failed\n");
            return;
        }
        klog("[usbdrv] control acquired, initializing controller\n");
        if xhci::init(mmio as usize).is_err() {
            klog("[usbdrv] xhci init failed\n");
            return;
        }
    }
    klog("[usbdrv] running\n");
    let mut round: u64 = 0;
    loop {
        round += 1;
        unsafe {
            // 循环阶段标记:ctl+0x2C = (round<<4)|stage
            // stage: 0=drain 1=service 2=port_scan 3=sync 4=poll/sleep
            let mark = |stage: u64| {
                for d in disks().iter() {
                    core::ptr::write_volatile(
                        d.ctl_va.add(0x2C).cast::<u64>(),
                        (round << 4) | stage,
                    );
                }
            };
            mark(0);
            xhci::drain_locked();
            mark(1);
            service_requests();
            mark(2);
            xhci::port_scan();
            mark(3);
            sync_disks();
            mark(4);
            // HID 设备(USB 键盘/鼠标)枚举完成后登记到 devmgr
            if xhci::hid_present(1) {
                ensure_device(b"usbkbd\0", CLS_KEYBOARD);
            }
            if xhci::hid_present(2) {
                ensure_device(b"usbmouse\0", CLS_MOUSE);
            }
            if round % 200 == 0 {
                heartbeat_all(); // ~1s 心跳
            }
        }
        let _ = unsafe { forma_udrv_poll() };
        // 忙等延迟(临时:nanosleep/sched_yield 均曾冻结本循环,待查内核原语)
        for _ in 0..2_000_000u32 {
            core::hint::spin_loop();
        }
    }
}
