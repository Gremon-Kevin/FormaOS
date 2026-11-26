//! RedoxFS `Disk` 实现——薄 shim,委托 blkcache(块缓存/回写/快照层)。
//! 所有块语义都在 blkcache;换文件系统只需实现同一 Disk trait 并复用 blkcache。
//!
//! P1 多盘:FormaDisk 携带宗卷号(vol)。vol 0 = 根卷(分区偏移+快照日志);
//! vol N>0 = 整盘数据卷(无快照,raw 块读经 ahci::read_sectors(vol))。

#![cfg(feature = "redoxfs")]

use syscall::error::{Error, Result, EINVAL, EIO};

const BLOCK_SIZE: usize = 4096;
/// 快照 CoW 日志区大小(64 MiB,从分区尾区扣除,redoxfs 不可见)。
pub const SNAP_LOG_BYTES: u64 = 64 * 1024 * 1024;

pub struct FormaDisk {
    /// 宗卷号(0=根卷);与 ahci 磁盘序号 1:1。
    vol: usize,
    /// 只读快照视图 id（0 = 当前状态）。
    view: u64,
}

impl FormaDisk {
    /// 根卷:初始化块缓存层(总块数 = 分区大小 - 快照日志区)。
    /// 失败(日志区未划出等)→ Err:调用方必须拒绝挂载,不能带着半初始化的
    /// 块缓存继续跑(写穿会越过日志区 = 静默损坏)。
    pub fn new() -> Result<Self, syscall::error::Error> {
        let part_bytes = crate::blkcache::k_root_disk_sectors()
            .saturating_sub(crate::blkcache::k_root_partition_lba())
            * 512;
        let total = part_bytes.saturating_sub(SNAP_LOG_BYTES) / 4096;
        let log_blocks = SNAP_LOG_BYTES / 4096;
        crate::blkcache::init(total, log_blocks).map_err(|_| Error::new(EIO))?;
        Ok(Self { vol: 0, view: 0 })
    }

    /// 数据卷(整盘,无快照)。
    pub fn volume(vol: usize) -> Self {
        Self { vol, view: 0 }
    }

    /// 根卷的只读快照视图（view = snap id）。必须已打开 block 层视图。
    pub fn snapshot(view: u64) -> Result<Self, syscall::error::Error> {
        // 根卷已在运行时：绝不能再次 blkcache::init（会清掉活跃快照/
        // 缓存并让当前根 FS 世代错位）。只构造带 view 的磁盘视图。
        Ok(Self { vol: 0, view })
    }

    pub fn vol(&self) -> usize {
        self.vol
    }

    /// 本卷对 redoxfs 可见的容量(字节)。根卷已扣除分区头与快照日志区;
    /// 数据卷(AHCI/USB)经存储注册表查容量(统一编号)。
    fn volume_bytes(&self) -> u64 {
        if self.vol != 0 {
            return crate::blkcache::store_sectors(self.vol) * 512;
        }
        let disk_bytes = crate::blkcache::k_root_disk_sectors() * 512;
        if self.vol == 0 {
            disk_bytes
                .saturating_sub(crate::blkcache::k_root_partition_lba() * 512)
                .saturating_sub(SNAP_LOG_BYTES)
        } else {
            disk_bytes
        }
    }
}

impl redoxfs::Disk for FormaDisk {
    unsafe fn read_at(&mut self, block: u64, buffer: &mut [u8]) -> Result<usize> {
        if buffer.is_empty() || buffer.len() % BLOCK_SIZE != 0 {
            crate::dmesg::log(crate::dmesg::LOG_WARN, "[DISK] read bad length");
            return Err(Error::new(EINVAL));
        }
        if crate::blkcache::read_at_view(self.vol, self.view, block, buffer).is_err() {
            crate::dmesg::log(crate::dmesg::LOG_ERR, "[DISK] read cache fail");
            return Err(Error::new(EIO));
        }
        if crate::redoxfs_fs::TRACE_MOUNT.load(core::sync::atomic::Ordering::Relaxed) == 1
            && self.vol == 0
        {
            let pid = crate::sched::current_pid() as u64;
            crate::flight::trace(70, (pid << 32) | block);
            crate::flight::trace(71, crate::flight::first8(buffer));
            crate::flight::trace(81, crate::flight::hash64(buffer));
            // header 块额外记 generation(off 40) 与 tree 根指针(off 48)
            if crate::flight::first8(buffer) == crate::flight::HEADER_MAGIC {
                crate::flight::trace(72, crate::flight::read8(buffer, 40));
                crate::flight::trace(73, crate::flight::read8(buffer, 48));
            }
        }
        Ok(buffer.len())
    }

    unsafe fn write_at(&mut self, block: u64, buffer: &[u8]) -> Result<usize> {
        if buffer.is_empty() || buffer.len() % BLOCK_SIZE != 0 {
            crate::dmesg::log(crate::dmesg::LOG_WARN, "[DISK] write bad length");
            return Err(Error::new(EINVAL));
        }
        // second-boot-corruption 取证：捕获根卷**所有**写（不限 write_at_tracked
        // 事务），这样每个块在首次启动里的最后一次写 hash 才是盘上应有内容，
        // 能与第二次启动 read hash 公平对比（否则漏掉 sync_tree/allocator 等
        // 内部写会让"write≠read"变成假象）。
        if self.vol == 0
        {
            let pid = crate::sched::current_pid() as u64;
            crate::flight::trace(60, (pid << 32) | block);
            crate::flight::trace(61, crate::flight::first8(buffer));
            crate::flight::trace(80, crate::flight::hash64(buffer));
            if crate::flight::first8(buffer) == crate::flight::HEADER_MAGIC {
                crate::flight::trace(72, crate::flight::read8(buffer, 40));
                crate::flight::trace(73, crate::flight::read8(buffer, 48));
            }
        }
        if crate::blkcache::write_at(self.vol, block, buffer).is_err() {
            crate::dmesg::log(crate::dmesg::LOG_ERR, "[DISK] write cache fail");
            return Err(Error::new(EIO));
        }
        Ok(buffer.len())
    }

    fn size(&mut self) -> Result<u64> {
        // 对 redoxfs 报告本卷容量(根卷已扣除分区头与快照日志区)。
        Ok(self.volume_bytes())
    }

    /// 事务提交屏障：把块缓存里的脏块按 dseq 序刷到设备。
    ///
    /// 块缓存是写回的(`write_at` 只标脏),而 redoxfs 的崩溃一致性要求
    /// "磁盘状态 = 调用序的严格前缀"。`Transaction::sync()` 写完事务头之后
    /// redoxfs 事务提交屏障：writeback 全部脏块 + 发设备 FLUSH CACHE，
    /// 保证回退到任一事务头时数据都已在盘上（断电/非正常退出可恢复）。
    /// 此前用 flush_dirty（不发设备 FLUSH）→ 第一次启动的写入不持久，
    /// 第二次启动 mount 拿不到文件。
    unsafe fn flush(&mut self) -> Result<()> {
        crate::blkcache::flush().map_err(|_| Error::new(EIO))
    }
}
