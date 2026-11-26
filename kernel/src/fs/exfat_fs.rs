// kernel/src/fs/exfat_fs.rs — exFAT 自研读写(无第三方 crate)
//
// 分层:与 fat32_fs.rs 同层适配——对外暴露同一组 (disk, 卷内相对路径)
// 自由函数,经 datafs.rs 按卷类型分派;卷名走 /.forma-volname 标记文件
// (与 redoxfs/FAT 数据卷同协议)。
//
// 布局解析(exFAT 1.00 spec):
//   VBR@0(JUMP+EXFAT 签名+参数区) FAT@FatOffset 簇堆@ClusterHeapOffset
//   分配位图(根目录 0x81 项) 根目录链(VBR FirstClusterOfRoot)。
//   目录 = 32B 项链:File(0x85)+StreamExt(0xC0)+Name(0xC1)×n 成组,
//   0x81/0x82/0x83 为元项,0x00/0xFF 为无效/结束标记。
//
// 写路径:簇分配经位图+FAT 链维护;扩展清 NoFatChain 位;EntrySet 校验
// 和与时间戳随写同步。rename 用复制语义(先建后拷再删)。
//
// 锁纪律:EXFAT_VOLUMES 注册表锁只在查表时持有;每个卷一把 io_lock
// 串行化元数据修改(与 fat32_fs 的 fs 实例锁同语义)。

#![cfg(feature = "redoxfs")]

use crate::filesystem::FsError;
use crate::sync::SpinLock;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

// -----------------------------------------------------------------------
// 字节级块 I/O(blkcache 4K 块;与 fat32_fs 的 FatIo 同规则)
// -----------------------------------------------------------------------

fn blk_read(vol: usize, byte_off: u64, out: &mut [u8]) -> Result<(), FsError> {
    let mut done = 0usize;
    while done < out.len() {
        let abs = byte_off as usize + done;
        let blk = (abs / 4096) as u64;
        let off = abs % 4096;
        let take = (4096 - off).min(out.len() - done);
        let mut page = [0u8; 4096];
        crate::blkcache::read_at(vol, blk, &mut page).map_err(|_| FsError::Io)?;
        out[done..done + take].copy_from_slice(&page[off..off + take]);
        done += take;
    }
    Ok(())
}

fn blk_write(vol: usize, byte_off: u64, data: &[u8]) -> Result<(), FsError> {
    let mut done = 0usize;
    while done < data.len() {
        let abs = byte_off as usize + done;
        let blk = (abs / 4096) as u64;
        let off = abs % 4096;
        let take = (4096 - off).min(data.len() - done);
        let mut page = [0u8; 4096];
        if take < 4096 {
            crate::blkcache::read_at(vol, blk, &mut page).map_err(|_| FsError::Io)?;
        }
        page[off..off + take].copy_from_slice(&data[done..done + take]);
        crate::blkcache::write_at(vol, blk, &page).map_err(|_| FsError::Io)?;
        done += take;
    }
    Ok(())
}

// -----------------------------------------------------------------------
// 卷参数(VBR 解析结果)
// -----------------------------------------------------------------------

#[derive(Clone, Copy)]
struct ExFatVol {
    disk: usize,
    bytes_per_sector: u32,
    sectors_per_cluster: u32,
    fat_offset: u64,          // LBA
    cluster_heap_offset: u64, // LBA
    cluster_count: u32,
    root_cluster: u32,
}

impl ExFatVol {
    fn cluster_bytes(&self) -> u64 {
        self.bytes_per_sector as u64 * self.sectors_per_cluster as u64
    }
    /// 簇 → 字节偏移。簇号 < 2 非法(0/1 为保留):返回 0 而不是下溢
    /// (c=0 时 (c-2) 下溢成 0xFFFF_FFFF_FFFF_FFFE → 越界 LBA 读)。
    /// 调用方必须在使用前校验簇号 >= 2。
    fn cluster_byte_off(&self, c: u32) -> u64 {
        if c < 2 {
            return 0;
        }
        (self.cluster_heap_offset + (c as u64 - 2) * self.sectors_per_cluster as u64)
            * self.bytes_per_sector as u64
    }
    fn fat_byte_off(&self, c: u32) -> u64 {
        (self.fat_offset * self.bytes_per_sector as u64) + c as u64 * 4
    }
}

const EOC: u32 = 0xFFFF_FFFF;

struct ExFatVolume {
    vol: ExFatVol,
    /// 元数据修改互斥(目录项写/簇分配等复合操作串行化)。
    /// Arc:注册表锁外仍需持有它做 I/O(注册表元素会被增删,不能借引用)。
    io_lock: Arc<SpinLock<()>>,
}

static EXFAT_VOLUMES: SpinLock<Vec<ExFatVolume>> = SpinLock::new(Vec::new());

fn with_vol<R>(disk: usize, f: impl FnOnce(&ExFatVol) -> Result<R, FsError>) -> Result<R, FsError> {
    let vol = {
        let reg = EXFAT_VOLUMES.lock();
        reg.iter().find(|v| v.vol.disk == disk).map(|v| v.vol).ok_or(FsError::Io)?
    };
    f(&vol)
}

/// 取卷 + 该卷的 io_lock(Arc 克隆),**不持注册表锁**。
/// 注册表锁绝不跨磁盘 I/O(IRQ 关中断自旋锁跨 I/O = 全系统停顿)。
fn vol_and_lock(disk: usize) -> Result<(ExFatVol, Arc<SpinLock<()>>), FsError> {
    let reg = EXFAT_VOLUMES.lock();
    let v = reg.iter().find(|v| v.vol.disk == disk).ok_or(FsError::Io)?;
    Ok((v.vol, v.io_lock.clone()))
}

/// 卷内串行化入口:取 io_lock 后再执行闭包(元数据修改必须互斥)。
/// io_lock 在闭包内已持有 —— 闭包**不得**再次加锁(自死锁)。
fn with_vol_locked<R>(
    disk: usize,
    f: impl FnOnce(&ExFatVol) -> Result<R, FsError>,
) -> Result<R, FsError> {
    let (vol, io_lock) = vol_and_lock(disk)?;
    let _guard = io_lock.lock();
    f(&vol)
}

// -----------------------------------------------------------------------
// 卷打开/关闭/探测
// -----------------------------------------------------------------------

/// 探测并解析 VBR。签名:boot[3..8] == "EXFAT"(FAT32 的 OEM 名不会出现)。
pub fn volume_open(disk: usize) -> Result<(), FsError> {
    {
        let reg = EXFAT_VOLUMES.lock();
        if reg.iter().any(|v| v.vol.disk == disk) {
            return Err(FsError::InvalidArg); // 已打开
        }
    }
    let mut vbr = [0u8; 512];
    blk_read(disk, 0, &mut vbr)?;
    if &vbr[3..8] != b"EXFAT" {
        return Err(FsError::InvalidArg);
    }
    let bps_shift = vbr[0x6C] as u32;
    let spc_shift = vbr[0x6D] as u32;
    if bps_shift > 15 || spc_shift > 25 || vbr[0x6E] == 0 {
        return Err(FsError::InvalidArg);
    }
    let vol = ExFatVol {
        disk,
        bytes_per_sector: 1u32 << bps_shift,
        sectors_per_cluster: 1u32 << spc_shift,
        // FatOffset/ClusterHeapOffset 是 32 位字段(曾误用 u64::from_le_bytes
        // 解 4 字节切片 → unwrap panic)
        fat_offset: u32::from_le_bytes(vbr[0x50..0x54].try_into().unwrap()) as u64,
        cluster_heap_offset: u32::from_le_bytes(vbr[0x58..0x5C].try_into().unwrap()) as u64,
        cluster_count: u32::from_le_bytes(vbr[0x5C..0x60].try_into().unwrap()),
        root_cluster: u32::from_le_bytes(vbr[0x60..0x64].try_into().unwrap()),
    };
    if vol.cluster_count == 0 || vol.root_cluster < 2 {
        return Err(FsError::InvalidArg);
    }
    let mut reg = EXFAT_VOLUMES.lock();
    if reg.iter().any(|v| v.vol.disk == disk) {
        return Err(FsError::InvalidArg);
    }
    reg.push(ExFatVolume { vol, io_lock: Arc::new(SpinLock::new(())) });
    Ok(())
}

pub fn volume_close(disk: usize) -> Result<(), FsError> {
    let mut reg = EXFAT_VOLUMES.lock();
    let idx = reg.iter().position(|v| v.vol.disk == disk).ok_or(FsError::NotFound)?;
    reg.remove(idx);
    Ok(())
}

pub fn volume_bytes(disk: usize) -> u64 {
    crate::blkcache::store_sectors(disk) * 512
}

// -----------------------------------------------------------------------
// FAT/位图/簇分配
// -----------------------------------------------------------------------

/// 读 FAT 项。簇号 < 2 非法:FAT[0]/FAT[1] 是保留项(0xFFFFFFF8/0xFFFFFFFF),
/// 读它们会被误当成媒体描述符/链尾,写它们会毁掉整张 FAT。
fn fat_entry(v: &ExFatVol, c: u32) -> Result<u32, FsError> {
    if c < 2 {
        return Err(FsError::Io);
    }
    let mut b = [0u8; 4];
    blk_read(v.disk, v.fat_byte_off(c), &mut b)?;
    Ok(u32::from_le_bytes(b))
}

/// 写 FAT 项。簇号 < 2 一律拒绝(绝不写 FAT[0]/FAT[1])。
fn set_fat_entry(v: &ExFatVol, c: u32, val: u32) -> Result<(), FsError> {
    if c < 2 {
        return Err(FsError::Io);
    }
    blk_write(v.disk, v.fat_byte_off(c), &val.to_le_bytes())
}

/// 分配位图描述(根目录的 0x81 项;FirstCluster+DataLength)。
struct BitmapLoc {
    /// 位图首簇(位图按 FAT 链跨多簇存放)。
    cluster: u32,
    /// 位图字节长度(覆盖 cluster_count 个簇)。
    len_bytes: u64,
}

fn find_bitmap(v: &ExFatVol) -> Result<BitmapLoc, FsError> {
    let mut byte_off = v.cluster_byte_off(v.root_cluster);
    let end = byte_off + v.cluster_bytes();
    while byte_off < end {
        let mut e = [0u8; 32];
        blk_read(v.disk, byte_off, &mut e)?;
        match e[0] {
            0x00 => return Err(FsError::NotFound), // 目录结束:无位图项=坏卷
            0x81 => {
                let cluster = u32::from_le_bytes(e[4..8].try_into().unwrap());
                let len = u64::from_le_bytes(e[8..16].try_into().unwrap());
                if cluster < 2 || len == 0 {
                    return Err(FsError::NotFound);
                }
                return Ok(BitmapLoc { cluster, len_bytes: len });
            }
            _ => byte_off += 32,
        }
    }
    Err(FsError::NotFound)
}

/// 位图内字节偏移 → 卷上字节地址(沿位图的 FAT 链跨簇寻址)。
/// 越出位图长度 → Err(防止把位图当成数据区乱写)。
fn bm_byte_off(v: &ExFatVol, bm: &BitmapLoc, off: u64) -> Result<u64, FsError> {
    if off >= bm.len_bytes {
        return Err(FsError::Io);
    }
    let cb = v.cluster_bytes();
    let idx = off / cb;
    let mut c = bm.cluster;
    for _ in 0..idx {
        let next = fat_entry(v, c)?;
        if next == EOC || next < 2 {
            return Err(FsError::Io); // 位图链断裂
        }
        c = next;
    }
    Ok(v.cluster_byte_off(c) + off % cb)
}

/// 位图第 cluster-2 位是否已用。
fn bm_bit(v: &ExFatVol, bm: &BitmapLoc, cluster: u32) -> Result<bool, FsError> {
    if cluster < 2 {
        return Err(FsError::Io);
    }
    let off = (cluster - 2) as u64 / 8;
    let addr = bm_byte_off(v, bm, off)?;
    let mut b = [0u8; 1];
    blk_read(v.disk, addr, &mut b)?;
    Ok(b[0] & (1 << ((cluster - 2) % 8)) != 0)
}

/// 置/清位图第 cluster-2 位。
fn bm_set(v: &ExFatVol, bm: &BitmapLoc, cluster: u32, on: bool) -> Result<(), FsError> {
    if cluster < 2 {
        return Err(FsError::Io);
    }
    let off = (cluster - 2) as u64 / 8;
    let addr = bm_byte_off(v, bm, off)?;
    let mut b = [0u8; 1];
    blk_read(v.disk, addr, &mut b)?;
    let mask = 1u8 << ((cluster - 2) % 8);
    b[0] = if on { b[0] | mask } else { b[0] & !mask };
    blk_write(v.disk, addr, &b)
}

/// 分配一个簇:位图置位 + FAT 写 EOC + 数据区清零。
fn alloc_cluster(v: &ExFatVol, bm: &BitmapLoc) -> Result<u32, FsError> {
    let last = v.cluster_count.saturating_add(2);
    for c in 2..last {
        if !bm_bit(v, bm, c)? {
            bm_set(v, bm, c, true)?;
            set_fat_entry(v, c, EOC)?;
            let mut zero = [0u8; 4096];
            let cb = v.cluster_bytes();
            let base = v.cluster_byte_off(c);
            let mut off = base;
            while off < base + cb {
                let take = (cb - (off - base)).min(4096) as usize;
                blk_write(v.disk, off, &mut zero[..take])?;
                off += take as u64;
            }
            return Ok(c);
        }
    }
    Err(FsError::NoSpace)
}

/// 释放簇链(沿 FAT 逐簇清位图/清 FAT;遇到 NoFatChain 语义的链首安全:
/// FAT 全 EOC,循环自然终止)。簇数上界防御防坏链死循环。
fn free_chain(v: &ExFatVol, bm: &BitmapLoc, start: u32, clusters: u64) -> Result<(), FsError> {
    let mut c = start;
    let mut n = 0u64;
    let last = v.cluster_count.saturating_add(2);
    while c >= 2 && c < last && n <= clusters + 1 {
        let next = fat_entry(v, c)?;
        bm_set(v, bm, c, false)?;
        set_fat_entry(v, c, 0)?;
        if next == EOC || next < 2 {
            return Ok(());
        }
        c = next;
        n += 1;
    }
    Ok(())
}

// -----------------------------------------------------------------------
// 目录项解析
// -----------------------------------------------------------------------

/// 一个已解析的文件/目录描述(EntrySet 视图)。
#[derive(Clone)]
struct DirEnt {
    attrs: u16,
    name: String,
    first_cluster: u32,
    data_len: u64,
    valid_len: u64,
    no_fat: bool,
    /// EntrySet 首项(0x85)在卷上的字节偏移(改写用;保证不跨簇)
    set_off: u64,
    /// 组内总项数(0x85 + secondaries)
    set_entries: u8,
}

const ATTR_DIRECTORY: u16 = 0x10;

/// 逐目录簇链遍历 EntrySet。`visit` 返回 true 提前结束。
/// 返回是否提前结束(供 create 找"目录尾")。
fn walk_dir(
    v: &ExFatVol,
    dir_cluster: u32,
    visit: &mut dyn FnMut(&DirEnt, bool) -> bool,
) -> Result<bool, FsError> {
    let mut c = dir_cluster;
    let mut off_in_cluster = 0u64;
    let mut i_guard = 0u64;
    loop {
        if i_guard > v.cluster_count as u64 * 64 {
            return Err(FsError::Io); // 环防御
        }
        i_guard += 1;
        let mut e = [0u8; 32];
        let addr = v.cluster_byte_off(c) + off_in_cluster;
        blk_read(v.disk, addr, &mut e)?;
        if e[0] == 0x00 {
            return Ok(false); // 结束标记:目录尾(仅 0x00;0xFF=已删条目,跳过)
        }
        let set_len = match e[0] {
            0x85 => e[1] as u64 + 1,
            _ => 1,
        };
        // 组内字节(dir_append_set 保证 EntrySet 不跨簇,这里可连续读)
        let set_bytes = set_len as usize * 32;
        // 注意:必须 resize 出实际长度——with_capacity 的 len=0,&mut Vec
        // 强转零长切片,blk_read 静默不读(曾致新建 EntrySet 永远查不到)
        let mut set = vec![0u8; set_bytes];
        // 防御:若组会跨簇(旧工具写的卷),按链逐扇取——但写路径永不产生
        let contiguous = off_in_cluster + set_bytes as u64 <= v.cluster_bytes();
        if contiguous {
            blk_read(v.disk, addr, &mut set)?;
        } else {
            // 跨簇组:必须**新建**缓冲(此前往已按 set_bytes 预填零的
            // Vec 上 extend,解析出的字节落在预填零之后 → 字段全错)。
            let mut fresh = Vec::with_capacity(set_bytes);
            let mut so = addr;
            for _ in 0..set_len {
                let mut b = [0u8; 32];
                let cc = cluster_of_byte(v, dir_cluster, so - v.cluster_byte_off(dir_cluster))?;
                blk_read(v.disk, v.cluster_byte_off(cc) + (so - v.cluster_byte_off(cc)), &mut b)?;
                fresh.extend_from_slice(&b);
                so += 32;
            }
            set = fresh;
        }
        let mut ent = DirEnt {
            attrs: 0,
            name: String::new(),
            first_cluster: 0,
            data_len: 0,
            valid_len: 0,
            no_fat: true,
            set_off: addr,
            set_entries: e[1],
        };
        if e[0] == 0x85 && set.len() >= 64 {
            ent.attrs = u16::from_le_bytes(set[4..6].try_into().unwrap());
            let se = &set[32..64];
            ent.no_fat = se[1] & 0x02 != 0;
            let name_len = se[3] as usize;
            ent.first_cluster = u32::from_le_bytes(se[20..24].try_into().unwrap());
            ent.data_len = u64::from_le_bytes(se[24..32].try_into().unwrap());
            ent.valid_len = u64::from_le_bytes(se[8..16].try_into().unwrap());
            // Name 项:从第 3 项起,每项 15 个 UTF-16 字符
            let mut chars: Vec<u16> = Vec::new();
            let mut idx = 64;
            while chars.len() < name_len && idx + 32 <= set.len() {
                let ne = &set[idx..idx + 32];
                for k in 0..15 {
                    let ch = u16::from_le_bytes([ne[2 + k * 2], ne[3 + k * 2]]);
                    chars.push(ch);
                }
                idx += 32;
            }
            ent.name = String::from_utf16_lossy(&chars[..name_len.min(chars.len())]);
            if let Some(z) = ent.name.find('\0') {
                ent.name.truncate(z);
            }
            if visit(&ent, false) {
                return Ok(true);
            }
        }
        // 推进:组后或单无效项
        off_in_cluster += set_len * 32;
        while off_in_cluster >= v.cluster_bytes() {
            off_in_cluster -= v.cluster_bytes();
            let next = fat_entry(v, c)?;
            if next == EOC || next < 2 {
                return Ok(false); // 链尽
            }
            c = next;
        }
    }
}

/// 目录链内字节偏移 → 所在簇。
fn cluster_of_byte(v: &ExFatVol, start: u32, off: u64) -> Result<u32, FsError> {
    let cb = v.cluster_bytes();
    let steps = off / cb;
    let mut c = start;
    for _ in 0..steps {
        let next = fat_entry(v, c)?;
        if next == EOC || next < 2 {
            return Err(FsError::Io);
        }
        c = next;
    }
    Ok(c)
}

fn name_eq(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// 目录内按名查找。
fn dir_find(v: &ExFatVol, dir_cluster: u32, name: &str) -> Result<Option<DirEnt>, FsError> {
    let mut found: Option<DirEnt> = None;
    walk_dir(v, dir_cluster, &mut |e, _| {
        if name_eq(&e.name, name) {
            found = Some(e.clone());
            return true;
        }
        false
    })?;
    Ok(found)
}

/// 路径解析:rel 非空;逐级目录;返回(最后一级所在目录链首簇, 末级项)。
/// 中间组件必须是目录(文件名下钻 → NotDir,防 first_cluster=0 下溢)。
fn resolve(v: &ExFatVol, rel: &str) -> Result<(u32, Option<DirEnt>), FsError> {
    let comps: Vec<&str> = rel.split('/').filter(|s| !s.is_empty()).collect();
    let mut dir_cluster = v.root_cluster;
    let mut cur: Option<DirEnt> = None;
    for (i, comp) in comps.iter().enumerate() {
        let e = dir_find(v, dir_cluster, comp)?.ok_or(FsError::NotFound)?;
        if i + 1 < comps.len() && e.attrs & ATTR_DIRECTORY == 0 {
            return Err(FsError::NotDir);
        }
        // 下钻目录:首簇必须已分配(>=2)。first_cluster == 0 表示空/损坏项,
        // 继续下钻会用 0 当簇号(下溢成越界 LBA)。
        if i + 1 < comps.len() && e.first_cluster < 2 {
            return Err(FsError::Io);
        }
        dir_cluster = e.first_cluster;
        cur = Some(e);
    }
    Ok((dir_cluster, cur))
}

// -----------------------------------------------------------------------
// 时间戳(ExFAT 4 字节格式)+ EntrySet 校验和
// -----------------------------------------------------------------------

fn now_exfat_ts() -> u32 {
    let secs = crate::time::realtime_secs();
    let (y, mo, d, h, mi, s) = crate::fat32_fs::civil_from_secs(secs);
    let year = (y as u32).saturating_sub(1980).min(127);
    (year << 25) | ((mo as u32) << 21) | ((d as u32) << 16) | ((h as u32) << 11) | ((mi as u32) << 5) | (s as u32 / 2)
}

/// EntrySet 校验和(spec:逐字节 u16 循环左移累加;跳过主项 checksum 字段)。
fn set_checksum(set: &[u8]) -> u16 {
    let mut sum: u16 = 0;
    let n = set.len();
    for i in 0..n {
        if i == 2 || i == 3 {
            continue; // 主项 SetChecksum 字段
        }
        sum = ((sum << 1) | (sum >> 15)).wrapping_add(set[i] as u16);
    }
    sum
}

// -----------------------------------------------------------------------
// VFS 操作面
// -----------------------------------------------------------------------
// 合成节点构造统一来自 crate::inode::Inode::{dir_default,file_default}
// (2026-10-21 去重:本地 dir_inode/file_stat 删除)。

pub fn lookup(disk: usize, rel: &str) -> Result<crate::inode::Inode, FsError> {
    let rel = rel.trim_start_matches('/');
    if rel.is_empty() {
        return Ok(crate::inode::Inode::dir_default());
    }
    with_vol(disk, |v| {
        let (_, ent) = resolve(v, rel)?;
        match ent {
            None => Ok(crate::inode::Inode::dir_default()), // rel 为空不会到这里;防御
            Some(e) => {
                if e.attrs & ATTR_DIRECTORY != 0 {
                    Ok(crate::inode::Inode::dir_default())
                } else {
                    Ok(crate::inode::Inode::file_default(e.data_len))
                }
            }
        }
    })
}

fn chain_read(v: &ExFatVol, ent: &DirEnt, offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
    if offset >= ent.data_len {
        return Ok(0);
    }
    // 首簇非法(<2):链无从寻址(0 会让 cluster_byte_off 下溢 → 越界 LBA 读)。
    if ent.first_cluster < 2 {
        return Err(FsError::Io);
    }
    let want = (ent.data_len - offset).min(buf.len() as u64) as usize;
    let cb = v.cluster_bytes();
    let mut done = 0usize;
    let mut c = ent.first_cluster;
    let mut cidx = (offset / cb) as u64;
    let mut coff = offset % cb;
    // 若 NoFatChain(连续)则直接按序推簇;否则沿链
    let mut chain_idx = 0u64;
    while !ent.no_fat && chain_idx < cidx {
        c = fat_entry(v, c)?;
        if c == EOC || c < 2 {
            return Err(FsError::Io);
        }
        chain_idx += 1;
    }
    if ent.no_fat {
        c = ent.first_cluster + (cidx as u32);
    }
    while done < want {
        if c < 2 {
            return Err(FsError::Io);
        }
        let take = ((cb - coff) as usize).min(want - done);
        let addr = v.cluster_byte_off(c) + coff;
        blk_read(v.disk, addr, &mut buf[done..done + take])?;
        done += take;
        coff += take as u64;
        if coff >= cb && done < want {
            coff = 0;
            if ent.no_fat {
                c += 1;
                if c >= v.cluster_count.saturating_add(2) {
                    break;
                }
            } else {
                c = fat_entry(v, c)?;
                if c == EOC || c < 2 {
                    break; // 链尽=EOF
                }
            }
        }
    }
    Ok(done)
}

pub fn read_at(disk: usize, rel: &str, offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
    let rel = rel.trim_start_matches('/');
    with_vol_locked(disk, |v| {
        let (_, ent) = resolve(v, rel)?;
        let e = ent.ok_or(FsError::NotFound)?;
        if e.attrs & ATTR_DIRECTORY != 0 {
            return Err(FsError::IsDir);
        }
        chain_read(v, &e, offset, buf)
    })
}

/// 在目录簇链尾追加一个 EntrySet(自动扩链)。不变式:EntrySet 整体
/// 放进单个簇(4KB 簇下最大组 608B,恒可满足)——保证后续按 set_off
/// 连续读改写不跨簇。写后在组尾补 0x00 结束标记。
fn dir_append_set(v: &ExFatVol, bm: &BitmapLoc, dir_cluster: u32, set: &[u8]) -> Result<(), FsError> {
    let cb = v.cluster_bytes();
    // 找链尾 + 尾簇内第一个结束标记位置
    let mut c = dir_cluster;
    let mut tail_off = 0u64;
    let mut hops = 0u64; // 环防御(与 walk_dir 的 i_guard 同款)
    loop {
        hops += 1;
        if hops > v.cluster_count as u64 {
            return Err(FsError::Io); // FAT 链成环
        }
        let next = fat_entry(v, c)?;
        if next != EOC && next >= 2 {
            c = next;
            continue;
        }
        // 尾簇:扫描空位(只在 0x00 尾标记停——0xFF 是已删条目,落进去
        // 会把组尾的 0x00 标记写到洞后活条目头上)
        let mut off = 0u64;
        tail_off = 0;
        let mut extended = false;
        loop {
            let mut b = [0u8; 32];
            blk_read(v.disk, v.cluster_byte_off(c) + off, &mut b)?;
            if b[0] == 0x00 {
                tail_off = off;
                break;
            }
            off += 32;
            if off >= cb {
                let nc = alloc_cluster(v, &bm)?;
                set_fat_entry(v, c, nc)?;
                c = nc;
                off = 0;
                tail_off = 0;
                extended = true;
                break;
            }
        }
        let _ = extended;
        break;
    }
    // 不变式检查:组必须整体进一个簇(否则拒绝——理论不可达)
    if cb - tail_off < set.len() as u64 {
        // 换新簇重写
        let nc = alloc_cluster(v, &bm)?;
        set_fat_entry(v, c, nc)?;
        c = nc;
        tail_off = 0;
    }
    blk_write(v.disk, v.cluster_byte_off(c) + tail_off, set)?;
    // 结束标记
    let end = [0u8; 32];
    let after = tail_off + set.len() as u64;
    if after + 32 <= cb {
        blk_write(v.disk, v.cluster_byte_off(c) + after, &end)?;
    } else {
        // 标记跨簇边界:写尾段,剩余留给下次(下次 append 会开新簇扫描
        // 到 0x00 处——簇尾残留半标记可被 0x00 语义覆盖,无害)
        let first = (cb - after) as usize;
        blk_write(v.disk, v.cluster_byte_off(c) + after, &end[..first])?;
        let nc = alloc_cluster(v, &bm)?;
        set_fat_entry(v, c, nc)?;
        blk_write(v.disk, v.cluster_byte_off(nc), &end[first..])?;
    }
    Ok(())
}

/// 在父目录追加一个新 EntrySet(文件或目录)。
fn dir_add_entry(
    v: &ExFatVol,
    bm: &BitmapLoc,
    dir_cluster: u32,
    name: &str,
    attrs: u16,
    first_cluster: u32,
    data_len: u64,
    is_dir: bool,
) -> Result<(), FsError> {
    let name_chars: Vec<u16> = name.encode_utf16().collect();
    if name_chars.is_empty() || name_chars.len() > 255 {
        return Err(FsError::InvalidArg);
    }
    let name_secs = (name_chars.len() + 14) / 15;
    let secondaries = (1 + name_secs) as u8;
    let set_len = (secondaries as usize + 1) * 32;
    let mut set = vec![0u8; set_len];
    // 主项 0x85
    set[0] = 0x85;
    set[1] = secondaries;
    set[4..6].copy_from_slice(&attrs.to_le_bytes());
    let ts = now_exfat_ts();
    for o in [8usize, 12, 16] {
        set[o..o + 4].copy_from_slice(&ts.to_le_bytes());
    }
    // StreamExt 0xC0
    set[32] = 0xC0;
    set[33] = 0x03; // AllocationPossible | NoFatChain(初始单簇连续;扩展时清 NoFatChain)
    set[35] = name_chars.len() as u8;
    // name hash:跳过(spec 允许 0? hash 用于校验,部分实现要求;留 0)
    set[52..56].copy_from_slice(&first_cluster.to_le_bytes());
    set[56..64].copy_from_slice(&data_len.to_le_bytes());
    set[40..48].copy_from_slice(&data_len.to_le_bytes()); // ValidDataLength
    // Name 项
    for i in 0..name_secs {
        let base = (2 + i) * 32;
        set[base] = 0xC1;
        set[base + 1] = 0x00;
        for k in 0..15 {
            let ci = i * 15 + k;
            let ch = if ci < name_chars.len() { name_chars[ci] } else { 0x0000 };
            set[base + 2 + k * 2] = (ch & 0xFF) as u8;
            set[base + 3 + k * 2] = (ch >> 8) as u8;
        }
    }
    // 校验和
    let cs = set_checksum(&set);
    set[2..4].copy_from_slice(&cs.to_le_bytes());
    dir_append_set(v, bm, dir_cluster, &set)
}

/// 重写既有 EntrySet(StreamExt 字段+时间戳+校验和)。
/// EntrySet 长度 = (set_entries + 1) * 32(主项 + set_entries 个次项):
/// 此前按 set_entries * 32 分配 → 截断了最后一个次项,且校验和只覆盖
/// 截断后的部分(写回的组 = 损坏的组)。
fn update_stream_ext(v: &ExFatVol, ent: &DirEnt, first: Option<u32>, data_len: Option<u64>, valid: Option<u64>, no_fat: Option<bool>) -> Result<(), FsError> {
    let set_bytes = (ent.set_entries as usize + 1) * 32;
    let mut set = vec![0u8; set_bytes];
    blk_read(v.disk, ent.set_off, &mut set)?;
    // StreamExt 在第 2 项
    let so = 32usize;
    if let Some(f) = first {
        set[so + 20..so + 24].copy_from_slice(&f.to_le_bytes());
    }
    if let Some(d) = data_len {
        set[so + 24..so + 32].copy_from_slice(&d.to_le_bytes());
    }
    if let Some(val) = valid {
        set[so + 8..so + 16].copy_from_slice(&val.to_le_bytes());
    }
    if let Some(nf) = no_fat {
        if nf {
            set[so + 1] |= 0x02;
        } else {
            set[so + 1] &= !0x02;
        }
    }
    // 改时间(主项 Modified @12)
    let ts = now_exfat_ts();
    set[12..16].copy_from_slice(&ts.to_le_bytes());
    let cs = set_checksum(&set);
    set[2..4].copy_from_slice(&cs.to_le_bytes());
    blk_write(v.disk, ent.set_off, &set)
}

/// 文件簇链扩展(追加至 want 簇;维护 FAT)。
/// 实际链长由 FAT 链现走现数(不用调用方传的估计值——估计值偏小会
/// 多分配簇,偏大会少分配 → 链长与 data_len 不符)。
fn extend_chain(v: &ExFatVol, bm: &BitmapLoc, start: u32, want: u64) -> Result<u32, FsError> {
    let mut c = start;
    let mut hops = 0u64; // 环防御(FAT 成环时 walk 永不到 EOC)
    let mut n = 0u64; // 实际链长
    loop {
        hops += 1;
        if hops > v.cluster_count as u64 {
            return Err(FsError::Io);
        }
        let next = fat_entry(v, c)?;
        n += 1;
        if next == EOC {
            break;
        }
        if next < 2 {
            return Err(FsError::Io);
        }
        c = next;
    }
    while n < want {
        let nc = alloc_cluster(v, &bm)?;
        set_fat_entry(v, c, nc)?;
        c = nc;
        n += 1; // 曾漏自增:每轮都续分配直至位图耗尽(表现为写盘挂死)
    }
    set_fat_entry(v, c, EOC)?;
    Ok(c)
}

/// 释放文件的簇链并清位图。
fn free_data(v: &ExFatVol, bm: &BitmapLoc, ent: &DirEnt) -> Result<(), FsError> {
    if ent.first_cluster < 2 || ent.data_len == 0 {
        return Ok(());
    }
    let cb = v.cluster_bytes();
    let clusters = (ent.data_len + cb - 1) / cb;
    free_chain(v, bm, ent.first_cluster, clusters)
}

pub fn write_at(disk: usize, rel: &str, offset: u64, data: &[u8]) -> Result<usize, FsError> {
    let rel = rel.trim_start_matches('/');
    with_vol_locked(disk, |v| {
        let bm = find_bitmap(v)?;
        let (_, ent) = resolve(v, rel)?;
        let mut e = ent.ok_or(FsError::NotFound)?;
        if e.attrs & ATTR_DIRECTORY != 0 {
            return Err(FsError::IsDir);
        }
        file_write_locked(v, &bm, &mut e, offset, data)
    })
}

/// 文件写(io_lock 已持)。偏移任意;自动扩链;同步 StreamExt。
/// e 为可变引用:写后回写内存态(首簇/长度/NoFatChain),调用方继续写时
/// 不会重复分配首簇或算出不一致的 want_clusters。
fn file_write_locked(v: &ExFatVol, bm: &BitmapLoc, e: &mut DirEnt, offset: u64, data: &[u8]) -> Result<usize, FsError> {
    let cb = v.cluster_bytes();
    // offset + len 溢出检查(否则 end 回绕 → want_clusters 变小 → 写越界)。
    let end = offset.checked_add(data.len() as u64).ok_or(FsError::InvalidArg)?;
    let cur_clusters = if e.data_len == 0 { 0 } else { (e.data_len + cb - 1) / cb };
    let want_clusters = (end + cb - 1) / cb;
    let mut first = e.first_cluster;
    let mut no_fat = e.no_fat;
    if want_clusters > cur_clusters {
        // 扩链:位图分配不保证物理连续,一律串 FAT 链并清 NoFatChain——
        // 曾按连续语义直写未分配簇号,LBA 越界到盘外
        if first < 2 {
            first = alloc_cluster(v, &bm)?;
            set_fat_entry(v, first, EOC)?;
        }
        extend_chain(v, &bm, first, want_clusters)?;
        no_fat = false;
    }
    // 写数据(沿/按连续寻址)
    let mut done = 0usize;
    let mut c = first;
    if c < 2 {
        return Err(FsError::Io);
    }
    let mut cidx = (offset / cb) as u64;
    let mut coff = offset % cb;
    let mut chain_idx = 0u64;
    while !no_fat && chain_idx < cidx {
        c = fat_entry(v, c)?;
        if c == EOC || c < 2 {
            return Err(FsError::Io);
        }
        chain_idx += 1;
    }
    if no_fat {
        c = first + (cidx as u32);
    }
    while done < data.len() {
        if c < 2 {
            return Err(FsError::Io);
        }
        let take = ((cb - coff) as usize).min(data.len() - done);
        let addr = v.cluster_byte_off(c) + coff;
        blk_write(v.disk, addr, &data[done..done + take])?;
        done += take;
        coff += take as u64;
        if coff >= cb && done < data.len() {
            coff = 0;
            if no_fat {
                c += 1;
                if c >= v.cluster_count.saturating_add(2) {
                    return Err(FsError::NoSpace); // 连续写越界防御
                }
            } else {
                c = fat_entry(v, c)?;
                if c == EOC || c < 2 {
                    return Err(FsError::Io);
                }
            }
        }
    }
    // 更新 StreamExt:data/valid 长度、首簇、NoFatChain、时间戳、校验和
    let new_len = end.max(e.data_len);
    update_stream_ext(v, e, Some(first), Some(new_len), Some(new_len), Some(no_fat))?;
    // 回写内存态(调用方可能继续写同一文件)
    e.first_cluster = first;
    e.data_len = new_len;
    e.valid_len = new_len;
    e.no_fat = no_fat;
    Ok(done)
}

pub fn append(disk: usize, rel: &str, data: &[u8]) -> Result<usize, FsError> {
    let rel = rel.trim_start_matches('/');
    with_vol_locked(disk, |v| {
        let bm = find_bitmap(v)?;
        let (_, ent) = resolve(v, rel)?;
        let mut e = ent.ok_or(FsError::NotFound)?;
        if e.attrs & ATTR_DIRECTORY != 0 {
            return Err(FsError::IsDir);
        }
        let off = e.data_len;
        file_write_locked(v, &bm, &mut e, off, data)
    })
}

pub fn truncate(disk: usize, rel: &str, len: u64) -> Result<(), FsError> {
    let rel = rel.trim_start_matches('/');
    with_vol_locked(disk, |v| {
        let bm = find_bitmap(v)?;
        let (_, ent) = resolve(v, rel)?;
        let mut e = ent.ok_or(FsError::NotFound)?;
        if e.attrs & ATTR_DIRECTORY != 0 {
            return Err(FsError::IsDir);
        }
        let cb = v.cluster_bytes();
        if len == 0 {
            free_data(v, &bm, &e)?;
            e.first_cluster = 0;
            e.data_len = 0;
            e.valid_len = 0;
            update_stream_ext(v, &e, Some(0), Some(0), Some(0), Some(true))?;
            return Ok(());
        }
        let cur_clusters = if e.data_len == 0 { 0 } else { (e.data_len + cb - 1) / cb };
        let want_clusters = (len + cb - 1) / cb;
        if want_clusters < cur_clusters {
            // 收缩:沿链走到 want 处,其后释放。
            // 首簇必须已分配:first_cluster == 0(从未分配的空文件)时
            // fat_entry(0) 读到 FAT[0]=0xFFFFFFF8(媒体描述符),随后
            // set_fat_entry(0, EOC) 会**毁掉 FAT[0]**(整张 FAT 报废)。
            if e.first_cluster < 2 {
                return Err(FsError::Io);
            }
            let mut c = e.first_cluster;
            let mut idx = 1u64;
            while idx < want_clusters {
                c = fat_entry(v, c)?;
                if c == EOC || c < 2 {
                    return Err(FsError::Io);
                }
                idx += 1;
            }
            let next = fat_entry(v, c)?;
            if next != EOC && next >= 2 {
                set_fat_entry(v, c, EOC)?;
                let clusters = cur_clusters - want_clusters;
                free_chain(v, &bm, next, clusters)?;
            }
            // 收缩后恢复连续不变式不可行 → 清 NoFatChain
            e.data_len = len;
            e.valid_len = len;
            update_stream_ext(v, &e, None, Some(len), Some(len), Some(false))?;
        } else if want_clusters > cur_clusters {
            // 增长:必须先把簇链扩到 want_clusters 再更新长度。
            // 否则 first_cluster 仍为 0 → 读路径 cluster_byte_off(0)
            // 下溢成 0xFFFF_FFFF_FFFF_FFFE → 越界 LBA 读(任意位置读)。
            let mut first = e.first_cluster;
            if first < 2 {
                first = alloc_cluster(v, &bm)?;
                set_fat_entry(v, first, EOC)?;
            }
            extend_chain(v, &bm, first, want_clusters)?;
            e.first_cluster = first;
            e.no_fat = false;
            // 新增区间必须为 0(POSIX ftruncate 增长语义):旧尾簇里的
            // 残留数据要清掉(新分配的簇由 alloc_cluster 清零)。
            let old_len = e.data_len;
            let mut pos = old_len;
            let mut zero = [0u8; 4096];
            while pos < len {
                let n = ((len - pos) as usize).min(zero.len());
                file_write_locked(v, &bm, &mut e, pos, &zero[..n])?;
                pos += n as u64;
            }
            e.data_len = len;
            e.valid_len = len;
            update_stream_ext(v, &e, Some(first), Some(len), Some(len), Some(false))?;
        } else {
            e.data_len = len;
            e.valid_len = len;
            update_stream_ext(v, &e, None, Some(len), Some(len), None)?;
        }
        Ok(())
    })
}

pub fn create(disk: usize, rel: &str, _mode: u32) -> Result<(), FsError> {
    let rel = rel.trim_start_matches('/');
    let (parent, name) = split_parent(rel).ok_or(FsError::InvalidArg)?;
    with_vol_locked(disk, |v| {
        let bm = find_bitmap(v)?;
        let (dir_cluster, _) = resolve(v, parent)?;
        if dir_find(v, dir_cluster, name)?.is_some() {
            return Err(FsError::Exists);
        }
        dir_add_entry(v, &bm, dir_cluster, name, 0, 0, 0, false)
    })
}

pub fn mkdir(disk: usize, rel: &str) -> Result<(), FsError> {
    let rel = rel.trim_start_matches('/');
    let (parent, name) = split_parent(rel).ok_or(FsError::InvalidArg)?;
    with_vol_locked(disk, |v| {
        let bm = find_bitmap(v)?;
        let (dir_cluster, _) = resolve(v, parent)?;
        if dir_find(v, dir_cluster, name)?.is_some() {
            return Err(FsError::Exists);
        }
        // 新目录簇: "." ".." EntrySet + 结束标记
        let dc = alloc_cluster(v, &bm)?;
        dir_add_entry(v, &bm, dir_cluster, name, ATTR_DIRECTORY, dc, 0, true)?;
        let cb = v.cluster_bytes();
        let mut d = vec![0u8; cb as usize];
        write_dot_entries(&mut d, dc, dir_cluster);
        blk_write(v.disk, v.cluster_byte_off(dc), &d)
    })
}

/// 写 "." ".." EntrySet(exFAT 要求)。
fn write_dot_entries(d: &mut [u8], self_cluster: u32, parent_cluster: u32) {
    let dots: [(&str, u32); 2] = [(".", self_cluster), ("..", parent_cluster)];
    for (i, (name, cluster)) in dots.iter().enumerate() {
        let base = i * 96;
        d[base] = 0x85;
        d[base + 1] = 2; // StreamExt + Name
        d[base + 4..base + 6].copy_from_slice(&ATTR_DIRECTORY.to_le_bytes());
        let s = base + 32;
        d[s] = 0xC0;
        d[s + 1] = 0x03;
        d[s + 3] = name.len() as u8; // NameLength
        d[s + 20..s + 24].copy_from_slice(&cluster.to_le_bytes());
        let n = s + 32;
        d[n] = 0xC1;
        for (k, ch) in name.bytes().enumerate() {
            d[n + 2 + k * 2] = ch;
        }
    }
}

fn split_parent(rel: &str) -> Option<(&str, &str)> {
    let rel = rel.trim_start_matches('/');
    match rel.rfind('/') {
        Some(i) => Some((&rel[..i], &rel[i + 1..])),
        None => Some(("", rel)), // 无分隔符 = 根目录下
    }
}

pub fn unlink(disk: usize, rel: &str) -> Result<(), FsError> {
    let rel = rel.trim_start_matches('/');
    with_vol_locked(disk, |v| {
        let bm = find_bitmap(v)?;
        let (parent, name) = split_parent(rel).ok_or(FsError::InvalidArg)?;
        let (dir_cluster, _) = resolve(v, parent)?;
        let e = dir_find(v, dir_cluster, name)?.ok_or(FsError::NotFound)?;
        if e.attrs & ATTR_DIRECTORY != 0 {
            // 目录须为空:遍历只允许 "." ".." 或结束
            let mut empty = true;
            walk_dir(v, e.first_cluster, &mut |x, _| {
                if x.name != "." && x.name != ".." {
                    empty = false;
                    return true;
                }
                false
            })?;
            if !empty {
                return Err(FsError::OperationNotPermitted);
            }
            if e.first_cluster >= 2 {
                free_chain(v, &bm, e.first_cluster, 1)?;
            }
        } else {
            free_data(v, &bm, &e)?;
        }
        // 项失效:全组 EntryType 置 0xFF(已删标记)。绝不可用 0x00——那是
        // 目录尾标记,会把同簇中排在其后追加的条目全部"截断"不可见
        // (曾致 rename 追加的新名在 unlink 旧名后永远查不到)
        // 组长度 = (set_entries + 1) * 32(主项 + 次项);此前按
        // set_entries * 32 只标了 e[1] 项,漏掉主项 → 组首仍是活项。
        let mut set = vec![0u8; (e.set_entries as usize + 1) * 32];
        blk_read(v.disk, e.set_off, &mut set)?;
        let mut off = 0usize;
        while off < set.len() {
            set[off] = 0xFF;
            off += 32;
        }
        blk_write(v.disk, e.set_off, &set)
    })
}

pub fn rmdir(disk: usize, rel: &str) -> Result<(), FsError> {
    self::unlink(disk, rel)
}

/// rename 复制语义的单文件上限(字节)。超过则拒绝:分配缓冲按盘上
/// 字段(e.data_len) sizing,坏卷上的巨大字段会直接打爆内核堆。
const RENAME_COPY_MAX: u64 = 64 * 1024 * 1024;

/// rename:复制语义(建新→拷数据→删旧)。大文件性能有限,正确性优先;
/// FAT32 走 fatfs 原生 rename,exFAT 自研层先用朴素路径。
pub fn rename(disk: usize, old_rel: &str, new_rel: &str) -> Result<(), FsError> {
    let old_rel = old_rel.trim_start_matches('/');
    let new_rel = new_rel.trim_start_matches('/');
    let data = {
        let (_, ent) = with_vol(disk, |v| resolve(v, old_rel))?;
        match ent {
            Some(e) if e.attrs & ATTR_DIRECTORY == 0 => {
                // 缓冲大小上限 = min(卷容量, 配置上限):盘上的 data_len
                // 是不可信输入,不得直接拿来分配。
                let cap = volume_bytes(disk).min(RENAME_COPY_MAX);
                if e.data_len > cap {
                    return Err(FsError::InvalidArg);
                }
                let mut buf = vec![0u8; e.data_len as usize];
                with_vol_locked(disk, |v| {
                    chain_read(v, &e, 0, &mut buf)?;
                    Ok(())
                })?;
                Some(buf)
            }
            Some(_) => return Err(FsError::OperationNotPermitted), // 目录改名暂不支持
            None => return Err(FsError::NotFound),
        }
    };
    if let Some(data) = data {
        self::create(disk, new_rel, 0o644)?;
        self::write_at(disk, new_rel, 0, &data)?;
        self::unlink(disk, old_rel)?;
    }
    Ok(())
}

pub fn exists(disk: usize, rel: &str) -> bool {
    lookup(disk, rel).is_ok()
}

pub fn readdir(disk: usize, rel: &str, start: usize, out: &mut [u8], typed: bool) -> (usize, usize) {
    let rel = rel.trim_start_matches('/');
    let mut written = 0usize;
    // emitted = 本次**实际写出**的条目数;skipped = 被 start 跳过的条目数。
    // 二者必须分开:调用方把返回值当"增量"用来推进 start,若把跳过的
    // 条目也算进增量,start 会越过实际条目 → 后续条目永远读不到。
    let mut emitted = 0usize;
    let mut skipped = 0usize;
    let _ = with_vol(disk, |v| {
        let (dir_cluster, ent) = resolve(v, rel)?;
        let dc = match &ent {
            Some(e) if e.attrs & ATTR_DIRECTORY != 0 => e.first_cluster,
            None => dir_cluster,
            _ => return Err(FsError::NotDir),
        };
        walk_dir(v, dc, &mut |e, _| {
            if e.name == "." || e.name == ".." {
                return false;
            }
            if skipped < start {
                skipped += 1;
                return false;
            }
            let is_dir = e.attrs & ATTR_DIRECTORY != 0;
            let needed = e.name.len() + if typed { 10 } else { 1 };
            if written + needed > out.len() {
                return true;
            }
            if typed {
                out[written] = if is_dir { 4 } else { 8 };
                written += 1;
                // FAT 族没有稳定 inode：0 让 VFS 回退到路径哈希。
                out[written..written + 8].copy_from_slice(&0u64.to_le_bytes());
                written += 8;
            }
            out[written..written + e.name.len()].copy_from_slice(e.name.as_bytes());
            written += e.name.len();
            out[written] = b'\n';
            written += 1;
            emitted += 1;
            false
        })?;
        Ok(())
    })
    .ok();
    (written, emitted)
}

// (2026-10-21 精简:零引用的死代码 no_op/not_supported 已删。)

// -----------------------------------------------------------------------
// 卷标 / 卷名标记
// -----------------------------------------------------------------------

/// 卷标(根目录 0x83 项)。
pub fn volume_label(disk: usize) -> Option<String> {
    with_vol(disk, |v| {
        let mut label = None;
        let mut off = v.cluster_byte_off(v.root_cluster);
        let end = off + v.cluster_bytes();
        while off < end {
            let mut e = [0u8; 32];
            blk_read(disk, off, &mut e)?;
            if e[0] == 0x00 {
                break;
            }
            if e[0] == 0x83 {
                let n = e[1] as usize;
                let mut chars = Vec::new();
                for k in 0..n.min(15) {
                    chars.push(u16::from_le_bytes([e[2 + k * 2], e[3 + k * 2]]));
                }
                let s = String::from_utf16_lossy(&chars);
                let t = alloc::string::String::from(s.trim());
                if !t.is_empty() {
                    label = Some(t);
                }
                break;
            }
            off += 32;
        }
        Ok(label)
    })
    .ok()
    .flatten()
}

pub fn volume_read_name(disk: usize) -> Option<String> {
    let marker = {
        let mut buf = [0u8; 64];
        match read_at(disk, "/.forma-volname", 0, &mut buf) {
            Ok(0) | Err(_) => None,
            Ok(n) => {
                let s = String::from_utf8_lossy(&buf[..n]);
                Some(alloc::string::String::from(s.trim()))
            }
        }
    };
    marker.filter(|s| !s.is_empty()).or_else(|| volume_label(disk))
}

pub fn volume_write_name(disk: usize, name: &str) {
    if self::exists(disk, "/.forma-volname") {
        let _ = truncate(disk, "/.forma-volname", 0);
    } else {
        let _ = create(disk, "/.forma-volname", 0o644);
    }
    let _ = write_at(disk, "/.forma-volname", 0, name.as_bytes());
}

// -----------------------------------------------------------------------
// mkfs(exFAT 格式化;磁盘工具 mkfs exfat 经 sys_fs_mkfs b=kind 分派)
// -----------------------------------------------------------------------

/// 启动区校验和:0..10 扇区(不含校验扇区)按 u32 累加回卷。
fn boot_checksum(vbr: &[u8; 512], zeros: &[u8; 512]) -> u32 {
    let mut sum: u32 = 0;
    for s in 0..11 {
        let src: &[u8; 512] = if s == 0 { vbr } else { zeros };
        for w in src.chunks_exact(4) {
            sum = sum.wrapping_add(u32::from_le_bytes(w.try_into().unwrap()));
        }
    }
    sum
}

pub fn mkfs_exfat(disk: usize) -> Result<(), FsError> {
    let total_bytes = volume_bytes(disk);
    if total_bytes == 0 {
        return Err(FsError::InvalidArg);
    }
    let total_sectors = (total_bytes / 512).min(0xFFFF_FFFF) as u64;
    let bps_shift = 9u8; // 512
    let spc_shift = 3u8; // 8 扇区/簇 = 4KB 簇
    // 布局:0 主 VBR,1..11 保留(8=OEM,10=保留,11=校验),12..23 备份,
    // FAT@2048,簇堆随后。FAT 长度迭代求解。
    let fat_off: u64 = 2048;
    let mut cluster_count = ((total_sectors - fat_off) / (1 << spc_shift)) as u32;
    let mut fat_len = ((cluster_count as u64 * 4) + 511) / 512;
    loop {
        let heap = total_sectors - fat_off - fat_len;
        let cc = (heap / (1 << spc_shift)) as u32;
        let fl = ((cc as u64 * 4) + 511) / 512;
        if fl == fat_len && cc == cluster_count {
            break;
        }
        cluster_count = cc;
        fat_len = fl;
        if cluster_count == 0 {
            return Err(FsError::NoSpace);
        }
    }
    let heap_off = fat_off + fat_len;
    let root_cluster: u32 = 2; // 簇堆首簇=根目录;位图=簇 3
    let mut vbr = [0u8; 512];
    vbr[0] = 0xEB;
    vbr[1] = 0x76;
    vbr[2] = 0x90;
    vbr[3..11].copy_from_slice(b"EXFAT   ");
    vbr[0x40..0x48].copy_from_slice(&0u64.to_le_bytes()); // partition offset
    vbr[0x48..0x50].copy_from_slice(&total_sectors.to_le_bytes());
    vbr[0x50..0x54].copy_from_slice(&(fat_off as u32).to_le_bytes());
    vbr[0x54..0x58].copy_from_slice(&(fat_len as u32).to_le_bytes());
    vbr[0x58..0x5C].copy_from_slice(&(heap_off as u32).to_le_bytes());
    vbr[0x5C..0x60].copy_from_slice(&cluster_count.to_le_bytes());
    vbr[0x60..0x64].copy_from_slice(&root_cluster.to_le_bytes());
    vbr[0x64..0x68].copy_from_slice(&[0x4F, 0x4D, 0x46, 0x41]); // serial "OMFA"
    vbr[0x68..0x6A].copy_from_slice(&[0x00, 0x01]); // revision 1.0
    vbr[0x6C] = bps_shift;
    vbr[0x6D] = spc_shift;
    vbr[0x6E] = 1; // FAT 数
    vbr[510] = 0x55;
    vbr[511] = 0xAA;
    // 清零扇区(计算 checksum 用)
    let zeros = [0u8; 512];
    let cs = boot_checksum(&vbr, &zeros);
    let mut csum = [0u8; 512];
    csum[..4].copy_from_slice(&cs.to_le_bytes());
    // 主启动区 0..11
    blk_write(disk, 0, &vbr)?;
    for s in 1..11u64 {
        blk_write(disk, s * 512, &zeros)?;
    }
    blk_write(disk, 11 * 512, &csum)?;
    // 备份启动区 12..23
    blk_write(disk, 12 * 512, &vbr)?;
    for s in 13..23u64 {
        blk_write(disk, s * 512, &zeros)?;
    }
    blk_write(disk, 23 * 512, &csum)?;
    // FAT:簇 0/1 保留(0xFFFFFFF8/FFFFFFFF),其余 0
    let fat_bytes = fat_len * 512;
    let mut fat_zero = vec![0u8; 4096];
    for w in fat_zero.chunks_exact_mut(4) {
        w.copy_from_slice(&0u32.to_le_bytes());
    }
    let mut off = fat_off * 512;
    let fat_end = off + fat_bytes;
    while off < fat_end {
        let take = ((fat_end - off) as usize).min(4096);
        blk_write(disk, off, &fat_zero[..take])?;
        off += take as u64;
    }
    set_fat_entry_raw(disk, fat_off, 0, 0xFFFF_FFF8)?;
    set_fat_entry_raw(disk, fat_off, 1, EOC)?;
    // 分配位图:覆盖 cluster_count 个簇 → bm_len 字节;按 FAT 链跨多簇存放。
    // 此前只写 4096 字节(1 簇)却声明 bm_len = (cluster_count+7)/8
    // (1 GiB 卷 = 32736 字节)→ 高编号簇的分配位落在**数据簇**里 →
    // 同一簇被分配两次 → 数据损坏。
    let cluster_bytes = (1u64 << spc_shift) * 512; // 每簇字节数
    let bm_len = ((cluster_count as u64) + 7) / 8;
    let bm_clusters = ((bm_len + cluster_bytes - 1) / cluster_bytes).max(1) as u32;
    // 根目录(簇 2)+ 位图(bm_clusters 个簇)至少要留一个数据簇
    if cluster_count < 1 + bm_clusters + 1 {
        return Err(FsError::NoSpace);
    }
    // 根目录:位图 EntrySet(0x81)+ 结束
    let mut root = [0u8; 4096]; // 1 簇(4KB)
    root[0] = 0x81;
    root[1] = 0x00; // First bitmap
    root[4..8].copy_from_slice(&3u32.to_le_bytes()); // 位图首簇 = 3
    root[8..16].copy_from_slice(&bm_len.to_le_bytes());
    let v = ExFatVol {
        disk,
        bytes_per_sector: 512,
        sectors_per_cluster: 1u32 << spc_shift,
        fat_offset: fat_off,
        cluster_heap_offset: heap_off,
        cluster_count,
        root_cluster,
    };
    blk_write(disk, v.cluster_byte_off(2), &root[..4096])?;
    // 位图数据:bm_len 字节,置位"已用"簇(根目录 + 位图自身占用的簇)。
    let mut bm_data = vec![0u8; bm_len as usize];
    for c in 2..=(2 + bm_clusters) {
        let bit = (c - 2) as usize;
        bm_data[bit / 8] |= 1u8 << (bit % 8);
    }
    // 位图按 FAT 链跨 bm_clusters 个簇存放:逐簇写 FAT 链 + 数据。
    let cb = cluster_bytes as usize;
    let mut page = vec![0u8; cb];
    for i in 0..bm_clusters as usize {
        let c = 3 + i as u32;
        // FAT 链:3 → 4 → … → 末簇(EOC)
        if i + 1 < bm_clusters as usize {
            set_fat_entry_raw(disk, fat_off, c, 3 + i as u32 + 1)?;
        } else {
            set_fat_entry_raw(disk, fat_off, c, EOC)?;
        }
        let start = i * cb;
        let take = (bm_len as usize - start).min(cb);
        for b in page.iter_mut() {
            *b = 0;
        }
        page[..take].copy_from_slice(&bm_data[start..start + take]);
        blk_write(disk, v.cluster_byte_off(c), &page)?;
    }
    Ok(())
}

/// 直接按裸 FAT 偏移写项(mkfs 阶段卷结构未建立,不能走 fat_entry 帮手)。
fn set_fat_entry_raw(disk: usize, fat_off: u64, c: u32, val: u32) -> Result<(), FsError> {
    blk_write(disk, fat_off * 512 + c as u64 * 4, &val.to_le_bytes())
}
