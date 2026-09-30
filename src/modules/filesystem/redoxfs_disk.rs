//! RedoxFS `Disk` 实现——薄 shim,委托 blkcache(块缓存/回写/快照层)。
//! 所有块语义都在 blkcache;换文件系统只需实现同一 Disk trait 并复用 blkcache。

#![cfg(feature = "redoxfs")]

use syscall::error::{Error, Result, EINVAL, EIO};

const BLOCK_SIZE: usize = 4096;
/// 快照 CoW 日志区大小(64 MiB,从分区尾区扣除,redoxfs 不可见)。
pub const SNAP_LOG_BYTES: u64 = 64 * 1024 * 1024;

pub struct FormaDisk;

impl FormaDisk {
    pub fn new() -> Self {
        // 初始化块缓存层:总块数 = 分区大小 - 快照日志区。
        let total = (crate::ahci::partition_size().unwrap_or(0) - SNAP_LOG_BYTES) / 4096;
        let log_blocks = SNAP_LOG_BYTES / 4096;
        crate::blkcache::init(total, log_blocks);
        Self
    }
}

impl redoxfs::Disk for FormaDisk {
    unsafe fn read_at(&mut self, block: u64, buffer: &mut [u8]) -> Result<usize> {
        if buffer.is_empty() || buffer.len() % BLOCK_SIZE != 0 {
            crate::idt::serial_hex_line("[DISK] rd bad len=", buffer.len() as u64);
            crate::idt::serial_hex_line("[DISK] rd block=", block);
            return Err(Error::new(EINVAL));
        }
        if crate::blkcache::read_at(block, buffer).is_err() {
            crate::idt::serial_hex_line("[DISK] rd cache fail blk=", block);
            return Err(Error::new(EIO));
        }
        Ok(buffer.len())
    }

    unsafe fn write_at(&mut self, block: u64, buffer: &[u8]) -> Result<usize> {
        if buffer.is_empty() || buffer.len() % BLOCK_SIZE != 0 {
            crate::idt::serial_hex_line("[DISK] wr bad len=", buffer.len() as u64);
            crate::idt::serial_hex_line("[DISK] wr block=", block);
            return Err(Error::new(EINVAL));
        }
        if crate::blkcache::write_at(block, buffer).is_err() {
            crate::idt::serial_hex_line("[DISK] wr cache fail blk=", block);
            return Err(Error::new(EIO));
        }
        Ok(buffer.len())
    }

    fn size(&mut self) -> Result<u64> {
        // 对 redoxfs 报告扣除快照日志区后的容量。
        Ok(crate::ahci::partition_size().unwrap_or(0).saturating_sub(SNAP_LOG_BYTES))
    }
}
