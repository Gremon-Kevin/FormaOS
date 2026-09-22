//! Block device abstraction layer.
//!
//! The kernel does not hard-depend on AHCI or virtio-blk. At boot, the
//! detected block driver registers itself here; RedoxFS reads/writes through
//! this trait so swapping the backend (AHCI -> virtio-blk -> NVMe ...) needs
//! no change in the filesystem layer.

#![cfg(feature = "redoxfs")]

use crate::sync::SpinLock;

pub trait BlockDev: Send + Sync {
    fn read_sectors(&self, lba: u64, count: u32, buf: &mut [u8]) -> Result<(), ()>;
    fn write_sectors(&self, lba: u64, count: u32, buf: &[u8]) -> Result<(), ()>;
    fn disk_sectors(&self) -> u64;
}

static ACTIVE: SpinLock<Option<&'static dyn BlockDev>> = SpinLock::new(None);

pub fn register(dev: &'static dyn BlockDev) {
    *ACTIVE.lock() = Some(dev);
}

pub fn active() -> Option<&'static dyn BlockDev> {
    *ACTIVE.lock()
}

pub fn read(lba: u64, count: u32, buf: &mut [u8]) -> Result<(), ()> {
    active().ok_or(())?.read_sectors(lba, count, buf)
}

pub fn write(lba: u64, count: u32, buf: &[u8]) -> Result<(), ()> {
    active().ok_or(())?.write_sectors(lba, count, buf)
}

pub fn sectors() -> u64 {
    active().map(|d| d.disk_sectors()).unwrap_or(0)
}
