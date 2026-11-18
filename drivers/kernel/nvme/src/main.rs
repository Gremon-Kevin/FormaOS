//! drivers/kernel/nvme — NVMe 可装载内核驱动（slot 5）。
//!
//! 引导关键模块：forma-boot 从 ESP 读入镜像，经 BootInfo v4 交接；
//! 内核挂盘 worker 在任何块设备访问之前装载（先 load，后 parse_root_gpt，
//! 再挂 redoxfs）。
//!
//! 硬件缺席（AHCI/SATA 机型）不是装载失败：init 恒返回 0，`present`
//! export 报告缺席，blkcache 按既有语义回退 AHCI/virtio-blk。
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
        EXPORTS.nvme = NvmeOps {
            read_sectors: Some(x_read),
            write_sectors: Some(x_write),
            flush_cache: Some(x_flush),
            present: Some(x_present),
            namespace_count: Some(x_ns_count),
            disk_sectors: Some(x_disk_sectors),
            root_partition_lba: Some(x_root_lba),
            parse_root_gpt: Some(x_parse_gpt),
        };
        &raw const EXPORTS
    }
}

unsafe extern "sysv64" fn kmod_shutdown() -> u64 {
    driver::shutdown()
}

static mut EXPORTS: KmodExports = KmodExports::empty(KMOD_NVME);

unsafe extern "sysv64" fn kmod_init() -> u64 {
    match driver::init() {
        Ok(()) => {
            let slot = ksupport::driver::driver_register(
                b"nvme",
                ksupport::driver::DeviceClass::Block,
            );
            ksupport::driver::driver_set_state(slot, ksupport::driver::DriverState::Ready);
        }
        Err(()) => {
            // 无 NVMe：模块保持装载（present=0），blkcache 回退其他后端。
        }
    }
    0
}

unsafe extern "sysv64" fn x_read(ns: usize, lba: u64, count: u32, buf: *mut u8, buf_len: usize) -> u64 {
    if buf.is_null() || buf_len == 0 {
        return 1;
    }
    let b = unsafe { slice::from_raw_parts_mut(buf, buf_len) };
    if driver::read_sectors(ns, lba, count, b).is_ok() { 0 } else { 1 }
}

unsafe extern "sysv64" fn x_write(ns: usize, lba: u64, count: u32, buf: *const u8, buf_len: usize) -> u64 {
    if buf.is_null() || buf_len == 0 {
        return 1;
    }
    let b = unsafe { slice::from_raw_parts(buf, buf_len) };
    if driver::write_sectors(ns, lba, count, b).is_ok() { 0 } else { 1 }
}

unsafe extern "sysv64" fn x_flush(ns: usize) -> u64 {
    if driver::flush_cache(ns).is_ok() { 0 } else { 1 }
}

unsafe extern "sysv64" fn x_present() -> u8 {
    driver::present() as u8
}

unsafe extern "sysv64" fn x_ns_count() -> usize {
    driver::namespace_count()
}

unsafe extern "sysv64" fn x_disk_sectors(ns: usize) -> u64 {
    driver::disk_sectors(ns)
}

unsafe extern "sysv64" fn x_root_lba(ns: usize) -> u64 {
    driver::root_lba(ns)
}

unsafe extern "sysv64" fn x_parse_gpt(ns: usize) {
    driver::parse_root_gpt(ns)
}
