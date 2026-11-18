//! drivers/kernel/ahci — AHCI 可装载内核驱动（slot 0）。
//!
//! 引导关键模块：forma-boot 从 ESP 读入镜像，经 BootInfo v4 交接，内核
//! 挂盘 worker 在任何块设备访问之前装载（先 load，后 parse_root_gpt，
//! 再挂 redoxfs）。
//!
//! 硬件缺席不是装载失败：init 恒返回 0，exports 保持登记（disk_count=0），
//! blkcache 按既有语义走 virtio_blk 根盘。init 成功后经 api.register_irq
//! 登记中断：MSI = vector 67；INTx 兜底 = 32+线号（内核 idt 只接
//! 41..43 = PIC 线 9..11）。

#![no_std]
#![no_main]

extern crate alloc;

use core::slice;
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
        EXPORTS.ahci = AhciOps {
            read_sectors: Some(x_read),
            write_sectors: Some(x_write),
            flush_cache: Some(x_flush),
            disk_count: Some(x_disk_count),
            disk_sectors: Some(x_disk_sectors),
            root_partition_lba: Some(x_root_partition_lba),
            parse_root_gpt: Some(x_parse_root_gpt),
        };
        &raw const EXPORTS
    }
}

unsafe extern "sysv64" fn kmod_shutdown() -> u64 {
    driver::shutdown()
}

static mut EXPORTS: KmodExports = KmodExports::empty(KMOD_AHCI);

unsafe extern "sysv64" fn kmod_init() -> u64 {
    match driver::init() {
        Ok(()) => {
            let slot = ksupport::driver::driver_register(
                b"ahci",
                ksupport::driver::DeviceClass::Block,
            );
            ksupport::driver::driver_set_state(slot, ksupport::driver::DriverState::Ready);
            if driver::msi_enabled() {
                ksupport::idt::register_irq(67, x_irq);
            } else {
                let line = driver::intx_line();
                if (9..=11).contains(&line) {
                    ksupport::idt::register_irq(32 + line, x_irq);
                }
            }
        }
        Err(()) => {
            // 无控制器：kmod 保持装载（disk_count=0），根盘走 virtio_blk。
            // devmgr 登记 Faulted（与旧内核 worker 语义一致）。
            let slot = ksupport::driver::driver_register(
                b"ahci",
                ksupport::driver::DeviceClass::Block,
            );
            ksupport::driver::driver_set_state(slot, ksupport::driver::DriverState::Faulted);
        }
    }
    0
}

unsafe extern "sysv64" fn x_irq() {
    driver::handle_interrupt();
}

unsafe extern "sysv64" fn x_read(disk: usize, lba: u64, count: u16, buf: *mut u8, buf_len: usize) -> u64 {
    if buf.is_null() || buf_len == 0 {
        return 1;
    }
    let b = unsafe { slice::from_raw_parts_mut(buf, buf_len) };
    if driver::read_sectors(disk, lba, count, b).is_ok() { 0 } else { 1 }
}

unsafe extern "sysv64" fn x_write(disk: usize, lba: u64, count: u16, buf: *const u8, buf_len: usize) -> u64 {
    if buf.is_null() || buf_len == 0 {
        return 1;
    }
    let b = unsafe { slice::from_raw_parts(buf, buf_len) };
    if driver::write_sectors(disk, lba, count, b).is_ok() { 0 } else { 1 }
}

unsafe extern "sysv64" fn x_flush(disk: usize) -> u64 {
    if driver::flush_cache(disk).is_ok() { 0 } else { 1 }
}

unsafe extern "sysv64" fn x_disk_count() -> usize {
    driver::disk_count()
}

unsafe extern "sysv64" fn x_disk_sectors(disk: usize) -> u64 {
    driver::disk_sectors(disk).unwrap_or(0)
}

unsafe extern "sysv64" fn x_root_partition_lba() -> u64 {
    driver::root_partition_lba()
}

unsafe extern "sysv64" fn x_parse_root_gpt() {
    driver::parse_root_gpt();
}
