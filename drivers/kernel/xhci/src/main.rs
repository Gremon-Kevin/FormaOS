//! drivers/kernel/xhci — xHCI 可装载内核驱动（slot 2）。
//!
//! 运行时装载模块：内核挂 redoxfs 后经 load_disk_module 从 /System/drivers
//! 读入。同时出口两套 ABI 面：
//!   * `UsbOps`：MSC 大容量存储（usbfs 经 blkcache USB store 读写）；
//!   * `HidOps`：键鼠 HID 事件环（sys_udrv/usbdrv 用户态服务轮询）。
//!
//! 硬件缺席不是装载失败：init 恒返回 0（USB 盘数 0、HID 环空）。
//! 与旧内核语义一致：xHCI 从不进 devmgr 设备表（无 driver_register）。
//! init 成功且 MSI 开启时经 api.register_irq 登记中断 vector 68；
//! INTx 兜底不适用（xHCI 无传统线号路径，缺席即轮询 tick 补踢）。

#![no_std]
#![no_main]

extern crate alloc;

use abi::kmod::*;
use ksupport;

mod driver;

#[global_allocator]
static ALLOC: ksupport::ApiAlloc = ksupport::ApiAlloc;

/// 入口约定：`kmod_main(&KmodApi) -> &KmodExports`。装载器先调本函数，
/// 再调 `exports.init`。
#[no_mangle]
pub extern "sysv64" fn kmod_main(api: *const KmodApi) -> *const KmodExports {
    ksupport::set_api(api);
    unsafe {
        EXPORTS.init = Some(kmod_init);
        EXPORTS.shutdown = Some(kmod_shutdown);
        EXPORTS.usb = UsbOps {
            read: Some(x_read),
            write: Some(x_write),
            vol_id: Some(x_vol_id),
            disk_count: Some(x_disk_count),
            sectors: Some(x_sectors),
            base_lba: Some(x_base_lba),
            msc_clear_registered: Some(x_msc_clear),
            reconcile_volumes: Some(x_reconcile),
            tick: Some(x_tick),
        };
        EXPORTS.hid = HidOps {
            report_pop: Some(x_report_pop),
            waiter_register: Some(x_waiter),
        };
        &raw const EXPORTS
    }
}

unsafe extern "sysv64" fn kmod_shutdown() -> u64 {
    driver::shutdown()
}

static mut EXPORTS: KmodExports = KmodExports::empty(KMOD_XHCI);

unsafe extern "sysv64" fn kmod_init() -> u64 {
    match driver::init() {
        Ok(()) => {
            if driver::msi_enabled() {
                ksupport::idt::register_irq(68, x_irq);
            }
        }
        Err(()) => {
            // 无控制器：kmod 保持装载（disk_count=0、HID 环空），
            // 轮询 tick 继续运行。
        }
    }
    0
}

unsafe extern "sysv64" fn x_irq() {
    driver::handle_interrupt();
}

unsafe extern "sysv64" fn x_read(disk: usize, lba: u64, count: u8, buf: *mut u8, buf_len: usize) -> u64 {
    if buf.is_null() || buf_len == 0 {
        return 1;
    }
    let b = unsafe { core::slice::from_raw_parts_mut(buf, buf_len) };
    if driver::usb_read(disk, lba, count, b).is_ok() { 0 } else { 1 }
}

unsafe extern "sysv64" fn x_write(disk: usize, lba: u64, count: u8, buf: *const u8, buf_len: usize) -> u64 {
    if buf.is_null() || buf_len == 0 {
        return 1;
    }
    let b = unsafe { core::slice::from_raw_parts(buf, buf_len) };
    if driver::usb_write(disk, lba, count, b).is_ok() { 0 } else { 1 }
}

unsafe extern "sysv64" fn x_vol_id(disk: usize) -> u64 {
    driver::usb_vol_id(disk).map(|v| v as u64).unwrap_or(u64::MAX)
}

unsafe extern "sysv64" fn x_disk_count() -> usize {
    driver::usb_disk_count()
}

unsafe extern "sysv64" fn x_sectors(disk: usize) -> u32 {
    driver::usb_sectors(disk)
}

unsafe extern "sysv64" fn x_base_lba(disk: usize) -> u64 {
    driver::usb_base_lba(disk)
}

unsafe extern "sysv64" fn x_msc_clear(disk: usize) {
    driver::msc_clear_registered(disk);
}

unsafe extern "sysv64" fn x_reconcile() {
    driver::reconcile_volumes();
}

unsafe extern "sysv64" fn x_tick() {
    driver::tick();
}

unsafe extern "sysv64" fn x_report_pop(kind_out: *mut u32, buf: *mut u8) -> u8 {
    if kind_out.is_null() || buf.is_null() {
        return 0;
    }
    let arr = unsafe { &mut *(buf as *mut [u8; 8]) };
    driver::hid_report_pop(unsafe { &mut *kind_out }, arr) as u8
}

unsafe extern "sysv64" fn x_waiter(pid: u32, tid: u32) {
    driver::hid_waiter_register(pid, tid);
}
