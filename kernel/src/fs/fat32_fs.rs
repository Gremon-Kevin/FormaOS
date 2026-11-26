// kernel/src/fs/fat32_fs.rs — FAT32 适配层(fatfs 0.4 薄封装)
//
// 分层:fatfs 库本体(crates.io/git 原样引入)之上,本文件只做两件事:
//   1. 块设备适配:blkcache(卷号) → fatfs::{Read, Write, Seek}
//   2. VFS 操作面:供 RedoxFs trait 方法按卷类型分派的自由函数
//      (lookup/read/write/... 以 (disk, 卷内相对路径) 为参数)
//
// 卷名:挂载时读 FAT 卷标;改名经 /.forma-volname 标记文件持久化
// (与 redoxfs 数据卷同协议,见 volumes.rs)。

#![cfg(feature = "redoxfs")]

use crate::filesystem::FsError;
use crate::sync::SpinLock;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

// -----------------------------------------------------------------------
// 块设备适配:blkcache → fatfs::io
// -----------------------------------------------------------------------

// trait 方法进入作用域(file.seek 等;read/write 已无直接调用)
use fatfs::Seek as FatSeek;


/// fatfs I/O 错误(fatfs::IoError 要求 Debug + 两个构造器)。
#[derive(Debug, Clone, Copy)]
pub enum FatIoError {
    Io,
    UnexpectedEof,
    WriteZero,
}

impl fatfs::IoError for FatIoError {
    fn is_interrupted(&self) -> bool {
        false
    }
    fn new_unexpected_eof_error() -> Self {
        FatIoError::UnexpectedEof
    }
    fn new_write_zero_error() -> Self {
        FatIoError::WriteZero
    }
}

impl From<FatIoError> for FsError {
    fn from(_: FatIoError) -> Self {
        FsError::Io
    }
}

/// 字节粒度块设备游标(4 KiB 块经 blkcache,按卷号寻址)。
pub struct FatIo {
    vol: usize,
    pos: u64,
}

impl FatIo {
    fn read_blocks(&mut self, buf: &mut [u8]) -> Result<usize, FatIoError> {
        let mut done = 0usize;
        while done < buf.len() {
            let abs = self.pos as usize + done;
            let blk = (abs / 4096) as u64;
            let off = abs % 4096;
            let take = (4096 - off).min(buf.len() - done);
            let mut page = [0u8; 4096];
            if crate::blkcache::read_at(self.vol, blk, &mut page).is_err() {
                if done > 0 {
                    return Ok(done); // 部分读:块尾 EOF
                }
                return Err(FatIoError::Io);
            }
            buf[done..done + take].copy_from_slice(&page[off..off + take]);
            done += take;
        }
        self.pos += done as u64;
        Ok(done)
    }

    fn write_blocks(&mut self, buf: &[u8]) -> Result<usize, FatIoError> {
        let mut done = 0usize;
        while done < buf.len() {
            let abs = self.pos as usize + done;
            let blk = (abs / 4096) as u64;
            let off = abs % 4096;
            let take = (4096 - off).min(buf.len() - done);
            let mut page = [0u8; 4096];
            // 读改写(块内部分写);整块写直接构造
            if take < 4096 && crate::blkcache::read_at(self.vol, blk, &mut page).is_err() {
                return Err(FatIoError::Io);
            }
            page[off..off + take].copy_from_slice(&buf[done..done + take]);
            if crate::blkcache::write_at(self.vol, blk, &page).is_err() {
                return Err(FatIoError::Io);
            }
            done += take;
        }
        self.pos += buf.len() as u64;
        Ok(buf.len())
    }
}

impl fatfs::IoBase for FatIo {
    type Error = FatIoError;
}

impl fatfs::Read for FatIo {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, Self::Error> {
        self.read_blocks(buf)
    }
}

impl fatfs::Write for FatIo {
    fn write(&mut self, buf: &[u8]) -> Result<usize, Self::Error> {
        self.write_blocks(buf)
    }
    fn flush(&mut self) -> Result<(), Self::Error> {
        Ok(()) // 写路径直通 blkcache(回写缓存统一由 blkcache 管理)
    }
}

impl fatfs::Seek for FatIo {
    fn seek(&mut self, pos: fatfs::SeekFrom) -> Result<u64, Self::Error> {
        let new = match pos {
            fatfs::SeekFrom::Start(n) => n as i64,
            fatfs::SeekFrom::Current(d) => self.pos as i64 + d,
            fatfs::SeekFrom::End(d) => {
                let end = vol_sectors(self.vol) * 512;
                end as i64 + d
            }
        };
        if new < 0 {
            return Err(FatIoError::Io);
        }
        self.pos = new as u64;
        Ok(self.pos)
    }
}

// -----------------------------------------------------------------------
// 时间提供者(RTC → FAT 时间戳)
// -----------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
pub struct RtcTimeProvider;

/// Unix 秒 → (年, 月, 日) civil 算法(Howard Hinnant)。exFAT 时间戳复用。
pub fn civil_from_secs(secs: u64) -> (u16, u16, u16, u16, u16, u16) {
    let days = (secs / 86400) as i64;
    let rem = secs % 86400;
    let hour = (rem / 3600) as u16;
    let min = ((rem % 3600) / 60) as u16;
    let sec = (rem % 60) as u16;
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u16;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u16;
    let y = if m <= 2 { y + 1 } else { y };
    (y as u16, m, d, hour, min, sec)
}

impl fatfs::TimeProvider for RtcTimeProvider {
    fn get_current_date(&self) -> fatfs::Date {
        let (y, mo, d, _, _, _) = civil_from_secs(crate::time::realtime_secs());
        fatfs::Date::new(y, mo, d)
    }
    fn get_current_date_time(&self) -> fatfs::DateTime {
        let secs = crate::time::realtime_secs();
        let (y, mo, d, h, mi, s) = civil_from_secs(secs);
        let date = fatfs::Date::new(y, mo, d);
        let time = fatfs::Time::new(h, mi, s, 0);
        fatfs::DateTime::new(date, time)
    }
}

// -----------------------------------------------------------------------
// FAT 实例登记(每数据卷一个 fatfs FileSystem)
// -----------------------------------------------------------------------

type FatFsInstance = fatfs::FileSystem<FatIo, RtcTimeProvider, fatfs::LossyOemCpConverter>;

struct FatVolume {
    disk: usize,
    /// Arc:注册表锁外仍需持有实例锁做 I/O(注册表元素会被增删,不能借引用)。
    fs: Arc<SpinLock<Option<FatFsInstance>>>,
}

static FAT_VOLUMES: SpinLock<Vec<FatVolume>> = SpinLock::new(Vec::new());

/// 打开数据卷上的 FAT 文件系统。
/// 卷 512B 扇区数:经存储注册表(AHCI/USB 一视同仁)。
/// 曾只用 ahci::disk_sectors——USB 卷全为 0,Seek(End)/mkfs 容量全错。
fn vol_sectors(disk: usize) -> u64 {
    crate::blkcache::store_sectors(disk)
}

pub fn volume_open(disk: usize) -> Result<(), FsError> {
    {
        let reg = FAT_VOLUMES.lock();
        if reg.iter().any(|v| v.disk == disk) {
            return Err(FsError::InvalidArg);
        }
    }
    let io = FatIo { vol: disk, pos: 0 };
    let fs = fatfs::FileSystem::new(
        io,
        fatfs::FsOptions::new().update_accessed_date(false).time_provider(RtcTimeProvider),
    )
    .map_err(|_| FsError::InvalidArg)?;
    let mut reg = FAT_VOLUMES.lock();
    if reg.iter().any(|v| v.disk == disk) {
        return Err(FsError::InvalidArg);
    }
    reg.push(FatVolume { disk, fs: Arc::new(SpinLock::new(Some(fs))) });
    Ok(())
}

/// 关闭(丢弃实例;fatfs 无全局脏状态)。
pub fn volume_close(disk: usize) -> Result<(), FsError> {
    let mut reg = FAT_VOLUMES.lock();
    let idx = reg.iter().position(|v| v.disk == disk).ok_or(FsError::NotFound)?;
    reg.remove(idx);
    Ok(())
}

/// FAT 卷的可寻址容量(字节)。
pub fn volume_bytes(disk: usize) -> u64 {
    vol_sectors(disk) * 512
}

/// 按盘号访问 FAT 实例。
/// 锁纪律:注册表锁**只在查表时**持有(Arc 克隆后立即释放),I/O 期间
/// 只持该卷自己的实例锁。注册表锁是关中断自旋锁,跨磁盘 I/O 会让
/// 全系统(IRQ/tick)停摆。
fn with_fat_fs<R>(
    disk: usize,
    f: impl FnOnce(&mut FatFsInstance) -> Result<R, FsError>,
) -> Result<R, FsError> {
    let fs_arc = {
        let reg = FAT_VOLUMES.lock();
        let entry = reg.iter().find(|v| v.disk == disk).ok_or(FsError::Io)?;
        entry.fs.clone()
    };
    let mut guard = fs_arc.lock();
    let fs = guard.as_mut().ok_or(FsError::Io)?;
    f(fs)
}

// -----------------------------------------------------------------------
// mkfs(FAT32 格式化)
// -----------------------------------------------------------------------

pub fn mkfs_fat32(disk: usize) -> Result<(), FsError> {
    if !crate::blkcache::store_valid_data_vol(disk) {
        return Err(FsError::InvalidArg);
    }
    let total_bytes = vol_sectors(disk) * 512;
    let total_sectors = (total_bytes / 512).min(u32::MAX as u64) as u32;
    let mut io = FatIo { vol: disk, pos: 0 };
    fatfs::format_volume(
        &mut io,
        fatfs::FormatVolumeOptions::new()
            .fat_type(fatfs::FatType::Fat32)
            .bytes_per_sector(512)
            .total_sectors(total_sectors),
    )
    .map_err(|_| FsError::Io)
}

// -----------------------------------------------------------------------
// VFS 操作面((disk, rel) 自由函数,RedoxFs trait 方法按卷类型分派)
// -----------------------------------------------------------------------

fn fs_err(_: fatfs::Error<FatIoError>) -> FsError {
    FsError::Io
}

/// stat:先 file 后 dir;FAT 无属主/权限位,合成 0755/0644。
/// 合成节点构造统一来自 crate::inode::Inode::{dir_default,file_default}
/// (2026-10-21 去重:本地 dir_inode/dir_stat/file_stat 删除)。
pub fn lookup(disk: usize, rel: &str) -> Result<crate::inode::Inode, FsError> {
    let rel = rel.trim_start_matches('/');
    if rel.is_empty() {
        // 卷根
        return Ok(crate::inode::Inode::dir_default());
    }
    with_fat_fs(disk, |fs| {
        let root = fs.root_dir();
        if let Ok(mut file) = root.open_file(rel) {
            let size = file.seek(fatfs::SeekFrom::End(0)).map_err(fs_err)?;
            return Ok(crate::inode::Inode::file_default(size));
        }
        root.open_dir(rel).map_err(fs_err)?;
        Ok(crate::inode::Inode::dir_default())
    })
    .map_err(|_| FsError::NotFound) // open_file/open_dir 失败统一 NotFound
}

pub fn read_at(disk: usize, rel: &str, offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
    let rel = rel.trim_start_matches('/');
    with_fat_fs(disk, |fs| {
        let mut file = fs.root_dir().open_file(rel).map_err(fs_err)?;
        file.seek(fatfs::SeekFrom::Start(offset)).map_err(fs_err)?;
        let mut done = 0usize;
        // fatfs File::read 分段防短读
        while done < buf.len() {
            let n = fatfs::Read::read(&mut file, &mut buf[done..]).map_err(fs_err)?;
            if n == 0 {
                break;
            }
            done += n;
        }
        Ok(done)
    })
}

pub fn write_at(disk: usize, rel: &str, offset: u64, data: &[u8]) -> Result<usize, FsError> {
    let rel = rel.trim_start_matches('/');
    with_fat_fs(disk, |fs| {
        let mut file = fs.root_dir().open_file(rel).map_err(fs_err)?;
        file.seek(fatfs::SeekFrom::Start(offset)).map_err(fs_err)?;
        let mut done = 0usize;
        while done < data.len() {
            let n = fatfs::Write::write(&mut file, &data[done..]).map_err(fs_err)?;
            if n == 0 {
                return Err(FsError::Io);
            }
            done += n;
        }
        Ok(done)
    })
}

pub fn append(disk: usize, rel: &str, data: &[u8]) -> Result<usize, FsError> {
    let rel = rel.trim_start_matches('/');
    with_fat_fs(disk, |fs| {
        let mut file = fs.root_dir().open_file(rel).map_err(fs_err)?;
        file.seek(fatfs::SeekFrom::End(0)).map_err(fs_err)?;
        let mut done = 0usize;
        while done < data.len() {
            let n = fatfs::Write::write(&mut file, &data[done..]).map_err(fs_err)?;
            if n == 0 {
                return Err(FsError::Io);
            }
            done += n;
        }
        Ok(done)
    })
}

/// 单文件长度上限(字节):ftruncate 的长度是用户可控的,不得据此
/// 在内核堆上分配任意大的缓冲。
pub const MAX_FILE_LEN: u64 = 1024 * 1024 * 1024;

/// truncate:把文件截到 len(POSIX ftruncate 语义)。
/// fatfs 的 File::truncate() 截到**当前游标**,因此收缩前必须先 seek;
/// 增长(fatfs 不支持直接扩长)改为从 EOF 起分块补 0。
pub fn truncate(disk: usize, rel: &str, len: u64) -> Result<(), FsError> {
    let rel = rel.trim_start_matches('/');
    if len > MAX_FILE_LEN {
        return Err(FsError::InvalidArg);
    }
    with_fat_fs(disk, |fs| {
        let mut file = fs.root_dir().open_file(rel).map_err(fs_err)?;
        let size = file.seek(fatfs::SeekFrom::End(0)).map_err(fs_err)?;
        if len <= size {
            // 收缩:seek 到目标长度(fatfs 的 seek 不会越过 EOF,len<=size 安全)
            file.seek(fatfs::SeekFrom::Start(len)).map_err(fs_err)?;
            file.truncate().map_err(fs_err)
        } else {
            // 增长:从 EOF 起分块写 0(固定大小缓冲,绝不按 len 分配)
            file.seek(fatfs::SeekFrom::End(0)).map_err(fs_err)?;
            let mut chunk = [0u8; 4096];
            let mut pos = size;
            while pos < len {
                let n = chunk.len().min((len - pos) as usize);
                let written = fatfs::Write::write(&mut file, &chunk[..n]).map_err(fs_err)?;
                if written == 0 {
                    return Err(FsError::Io);
                }
                pos += written as u64;
            }
            Ok(())
        }
    })
}

/// 创建文件。FAT 无权限位:_mode 被忽略(权限由 VFS 层合成)。
pub fn create(disk: usize, rel: &str, _mode: u32) -> Result<(), FsError> {
    let rel = rel.trim_start_matches('/');
    with_fat_fs(disk, |fs| {
        fs.root_dir().create_file(rel).map_err(fs_err)?;
        Ok(())
    })
}

pub fn unlink(disk: usize, rel: &str) -> Result<(), FsError> {
    let rel = rel.trim_start_matches('/');
    with_fat_fs(disk, |fs| {
        fs.root_dir().remove(rel).map_err(fs_err)
    })
}

pub fn mkdir(disk: usize, rel: &str) -> Result<(), FsError> {
    let rel = rel.trim_start_matches('/');
    with_fat_fs(disk, |fs| {
        fs.root_dir().create_dir(rel).map_err(fs_err)?;
        Ok(())
    })
}

pub fn rmdir(disk: usize, rel: &str) -> Result<(), FsError> {
    self::unlink(disk, rel)
}

pub fn rename(disk: usize, old_rel: &str, new_rel: &str) -> Result<(), FsError> {
    let old_rel = old_rel.trim_start_matches('/');
    let new_rel = new_rel.trim_start_matches('/');
    with_fat_fs(disk, |fs| {
        let root = fs.root_dir();
        root.rename(old_rel, &root, new_rel).map_err(fs_err)
    })
}

pub fn exists(disk: usize, rel: &str) -> bool {
    lookup(disk, rel).is_ok()
}

/// readdir:非 typed(每项 name+\n)与 typed(dtype 字节+name+\n)。
/// 返回 (写入字节数, **本次实际写出的条目数**)。跳过的条目数必须与
/// 写出的条目数分开统计:调用方把返回值当增量推进 start,若把跳过的
/// 也算进增量,后续条目会被永久跳过。
pub fn readdir(disk: usize, rel: &str, start: usize, out: &mut [u8], typed: bool) -> (usize, usize) {
    let rel = rel.trim_start_matches('/');
    let mut written = 0usize;
    let mut emitted = 0usize;
    let mut skipped = 0usize;
    macro_rules! emit {
        ($dir:expr) => {{
            for r in $dir.iter() {
                let entry = r.map_err(fs_err)?;
                if skipped < start {
                    skipped += 1;
                    continue;
                }
                let name = entry.file_name();
                let is_dir = entry.is_dir();
                let needed = name.len() + if typed { 10 } else { 1 };
                if written + needed > out.len() {
                    break;
                }
                if typed {
                    out[written] = if is_dir { 4 } else { 8 };
                    written += 1;
                    // FAT 没有稳定 inode：0 让 VFS 回退到路径哈希。
                    out[written..written + 8].copy_from_slice(&0u64.to_le_bytes());
                    written += 8;
                }
                out[written..written + name.len()].copy_from_slice(name.as_bytes());
                written += name.len();
                out[written] = b'\n';
                written += 1;
                emitted += 1;
            }
        }};
    }
    let _ = with_fat_fs(disk, |fs| {
        // 卷根：vol_rel 是 "/"，trim 后为空串——open_dir("") 必失败，此前
        // 直接把 FAT 卷根的 ls 变成空列表（`ls /Volumes/disk1` 什么都不显示，
        // 单文件 cat 却正常）。空相对路径必须直接用 root_dir()。
        if rel.is_empty() {
            let root = fs.root_dir();
            emit!(root);
        } else {
            let dir = fs.root_dir().open_dir(rel).map_err(fs_err)?;
            emit!(dir);
        }
        Ok(())
    });
    (written, emitted)
}

/// 卷标(FAT 原生)——挂载命名优先级高于默认 diskN。
/// (2026-10-21 精简:零引用的死代码 no_op/not_supported 已删。)
pub fn volume_label(disk: usize) -> Option<String> {
    let fs_arc = {
        let reg = FAT_VOLUMES.lock();
        let entry = reg.iter().find(|v| v.disk == disk)?;
        entry.fs.clone()
    };
    let mut guard = fs_arc.lock();
    let fs = guard.as_mut()?;
    let label = fs.volume_label();
    let trimmed = alloc::string::String::from(label.trim());
    if trimmed.is_empty() || trimmed == "NO NAME" {
        None
    } else {
        Some(trimmed)
    }
}

/// 读卷名标记(与 redoxfs 数据卷同协议 /.forma-volname;无则回退卷标)。
/// 标记文件名用 8.3 形态 `FORMVOLN`:FAT 上创建带点的 LFN 名会失败
/// （`sh: cannot open output file` 实证），改名持久化会静默丢失。读侧
/// 兼容老的 `.forma-volname`,再回退到卷标。
fn read_name_marker(disk: usize, fname: &str) -> Option<String> {
    let got = with_fat_fs(disk, |fs| {
        let Ok(mut file) = fs.root_dir().open_file(fname) else {
            return Ok(None);
        };
        let mut buf = alloc::vec![0u8; 64];
        let Ok(n) = fatfs::Read::read(&mut file, &mut buf) else {
            return Ok(None);
        };
        if n == 0 {
            return Ok(None);
        }
        let s = alloc::string::String::from_utf8_lossy(&buf[..n]);
        Ok(Some(alloc::string::String::from(s.trim())))
    })
    .ok()
    .flatten()
    .filter(|s: &alloc::string::String| !s.is_empty());
    got
}

pub fn volume_read_name(disk: usize) -> Option<String> {
    read_name_marker(disk, "FORMVOLN")
        .or_else(|| read_name_marker(disk, ".forma-volname"))
        .or_else(|| volume_label(disk))
}

/// 写卷名标记(改名时持久化到卷自身)。只写 8.3 名,原因见上。
pub fn volume_write_name(disk: usize, name: &str) {
    const MARKER: &str = "FORMVOLN";
    let _ = with_fat_fs(disk, |fs| {
        let mut file = match fs.root_dir().create_file(MARKER) {
            Ok(f) => f,
            Err(_) => match fs.root_dir().open_file(MARKER) {
                Ok(f) => f,
                Err(_) => return Err(FsError::Io),
            },
        };
        file.truncate().ok();
        fatfs::Write::write(&mut file, name.as_bytes()).ok();
        Ok(())
    });
}

/// 保留:读计数遥测占位(未来 FAT 访问统计)。
static _FAT_READS: AtomicU64 = AtomicU64::new(0);
pub fn _telemetry_reads() -> u64 {
    _FAT_READS.load(Ordering::Relaxed)
}
