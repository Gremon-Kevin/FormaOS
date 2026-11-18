//! drivers/kernel/virtio_blk — virtio-blk 可装载内核驱动（slot 1）。
//!
//! 引导关键模块：forma-boot 从 ESP 读入镜像，经 BootInfo v4 交接，
//! 内核挂盘 worker 在任何块设备访问之前装载。
//!
//! 硬件缺席（AHCI 机型）不是装载失败：init 恒返回 0，`present`
//! export 报告缺席，blkcache 按既有语义走 AHCI 根盘。

#![no_std]
#![no_main]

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
        EXPORTS.vblk = VirtioBlkOps {
            read_sectors: Some(x_read),
            write_sectors: Some(x_write),
            flush_cache: Some(x_flush),
            present: Some(x_present),
            disk_sectors: Some(x_disk_sectors),
        };
        &raw const EXPORTS
    }
}

unsafe extern "sysv64" fn kmod_shutdown() -> u64 {
    driver::shutdown()
}

static mut EXPORTS: KmodExports = KmodExports::empty(KMOD_VIRTIO_BLK);

unsafe extern "sysv64" fn kmod_init() -> u64 {
    match driver::init() {
        Ok(()) => {
            let slot = ksupport::driver::driver_register(
                b"virtio_blk",
                ksupport::driver::DeviceClass::Block,
            );
            ksupport::driver::driver_set_state(slot, ksupport::driver::DriverState::Ready);
        }
        Err(()) => {
            // 无设备：kmod 保持装载（present=0），blkcache 走 AHCI。
        }
    }
    0
}

unsafe extern "sysv64" fn x_read(lba: u64, count: u32, buf: *mut u8, buf_len: usize) -> u64 {
    if buf.is_null() || buf_len == 0 {
        return 1;
    }
    let b = unsafe { slice::from_raw_parts_mut(buf, buf_len) };
    if driver::read_sectors(lba, count, b).is_ok() { 0 } else { 1 }
}

unsafe extern "sysv64" fn x_write(lba: u64, count: u32, buf: *const u8, buf_len: usize) -> u64 {
    if buf.is_null() || buf_len == 0 {
        return 1;
    }
    let b = unsafe { slice::from_raw_parts(buf, buf_len) };
    if driver::write_sectors(lba, count, b).is_ok() { 0 } else { 1 }
}

unsafe extern "sysv64" fn x_flush() -> u64 {
    if driver::flush_cache().is_ok() { 0 } else { 1 }
}

unsafe extern "sysv64" fn x_present() -> u8 {
    driver::present() as u8
}

unsafe extern "sysv64" fn x_disk_sectors() -> u64 {
    driver::disk_sectors()
}
