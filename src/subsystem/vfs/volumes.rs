// src/subsystem/vfs/volumes.rs — 存储宗卷体系(文件系统无关的通用层)
//
// 职责:卷表(/Volumes 挂载点)、路由(路径→卷+卷内相对路径)、/Volumes
// 合成目录、挂载/卸载/卷改名、boot 自动挂载。
//
// 分层(用户拍板:redoxfs_* 只是 redoxfs 的适配层,通用语义剥离于此):
//   vfs/fs_driver  ── /Volumes 路径仍标为 Redox 后端,由适配层问本层路由
//   volumes(本层)   ── 卷表 + kind 分派;不认识任何具体 FS 内部
//   适配层          ── redoxfs_fs(现)/fat32_fs(P2):volume_open/with_volume_fs
//
// 卷号即 AHCI 磁盘号;卷 0 = 根卷(不经本层,/Volumes 之外的一切路径)。

use crate::sync::SpinLock;
use alloc::vec::Vec;

pub const VOL_NAME_MAX: usize = 48;
pub const VOLUMES_MOUNT: &str = "/Volumes";

/// 卷上的文件系统种类(P2 起扩充)。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum VolumeKind {
    RedoxFs,
}

struct VolumeEntry {
    name: [u8; VOL_NAME_MAX],
    name_len: usize,
    /// AHCI 磁盘号(=blkcache 卷号)。
    disk: usize,
    kind: VolumeKind,
}

static VOLUMES: SpinLock<Vec<VolumeEntry>> = SpinLock::new(Vec::new());

fn vol_name(entry: &VolumeEntry) -> &str {
    core::str::from_utf8(&entry.name[..entry.name_len]).unwrap_or("")
}

/// 路由结果(相对路径借用自输入 path)。
pub enum Route<'a> {
    /// 数据卷(disk 号)+ 卷内相对路径(保留前导 '/')。
    Volume(usize, &'a str),
    /// /Volumes 合成目录本身。
    VolumesRoot,
    /// /Volumes/<名字>(已挂载卷的根)。
    VolumeRoot(usize),
    /// /Volumes 下未知名字(不存在)。
    VolumeMiss,
}

/// 路径路由。非 /Volumes 路径返回 None(根卷,由适配层原样处理)。
pub fn route<'a>(path: &'a str) -> Option<Route<'a>> {
    let rest = path.strip_prefix(VOLUMES_MOUNT)?;
    if rest.is_empty() || rest == "/" {
        return Some(Route::VolumesRoot);
    }
    let rel = rest.strip_prefix('/').unwrap_or(rest);
    if rel.is_empty() {
        return Some(Route::VolumesRoot);
    }
    let volumes = VOLUMES.lock();
    for (i, e) in volumes.iter().enumerate() {
        let name = vol_name(e);
        if rel == name {
            return Some(Route::VolumeRoot(i));
        }
        if rel.starts_with(name) && rel.as_bytes().get(name.len()) == Some(&b'/') {
            return Some(Route::Volume(i, &rel[name.len()..]));
        }
    }
    Some(Route::VolumeMiss)
}

/// 拆解路径为卷内路径:命中数据卷返回卷内相对路径,否则原路径不变。
/// 供适配层在闭包外做 parent_and_name 等字符串拆解。
pub fn vol_rel(path: &str) -> &str {
    match route(path) {
        Some(Route::Volume(_, r)) => r,
        _ => path,
    }
}

/// /Volumes 层合成查询:Some(true)=是目录;Some(false)=/Volumes 下
/// 未知名字(不存在);None=非 /Volumes 路径。
pub fn volumes_dir_lookup(path: &str) -> Option<bool> {
    match route(path)? {
        Route::VolumesRoot | Route::VolumeRoot(_) => Some(true),
        Route::VolumeMiss => Some(false),
        Route::Volume(..) => None, // 卷内路径交给卷的 FS
    }
}

/// /Volumes 根目录的目录项枚举(dtype 协议:typed 模式 4=DIR)。
pub fn volumes_readdir(start: usize, out: &mut [u8], typed: bool) -> (usize, usize) {
    let mut written = 0usize;
    let mut emitted = 0usize;
    let volumes = VOLUMES.lock();
    for e in volumes.iter().skip(start) {
        let name = vol_name(e);
        let needed = name.len() + if typed { 2 } else { 1 };
        if written + needed > out.len() {
            break;
        }
        if typed {
            out[written] = 4; // DT_DIR
            written += 1;
        }
        out[written..written + name.len()].copy_from_slice(name.as_bytes());
        written += name.len();
        out[written] = b'\n';
        written += 1;
        emitted += 1;
    }
    (written, emitted)
}

/// 挂载数据卷(disk≥1):按 kind 打开对应 FS 并入表,名字 diskN。
/// 仅 root(调用层闸)。
pub fn mount(disk: usize) -> Result<(), crate::filesystem::FsError> {
    use crate::filesystem::FsError;
    if disk == 0 || disk >= crate::ahci::disk_count() {
        return Err(FsError::InvalidArg);
    }
    {
        let volumes = VOLUMES.lock();
        if volumes.iter().any(|e| e.disk == disk) {
            return Err(FsError::InvalidArg);
        }
    }
    match VolumeKind::RedoxFs {
        VolumeKind::RedoxFs => crate::redoxfs_fs::volume_open(disk)?,
    }
    let mut volumes = VOLUMES.lock();
    if volumes.iter().any(|e| e.disk == disk) {
        return Err(FsError::InvalidArg); // 双检:锁间隙并发挂载
    }
    let mut name = [0u8; VOL_NAME_MAX];
    let label = alloc::format!("disk{}", disk);
    let n = label.len().min(VOL_NAME_MAX);
    name[..n].copy_from_slice(&label.as_bytes()[..n]);
    volumes.push(VolumeEntry {
        name,
        name_len: n,
        disk,
        kind: VolumeKind::RedoxFs,
    });
    Ok(())
}

/// 卸载:先冲块缓存(全卷保序),适配层丢弃内存世代,再出表。
pub fn unmount(name: &str) -> Result<(), crate::filesystem::FsError> {
    use crate::filesystem::FsError;
    let _ = crate::blkcache::flush();
    let mut volumes = VOLUMES.lock();
    let idx = volumes
        .iter()
        .position(|e| vol_name(e) == name)
        .ok_or(FsError::NotFound)?;
    let disk = volumes[idx].disk;
    let kind = volumes[idx].kind;
    match kind {
        VolumeKind::RedoxFs => crate::redoxfs_fs::volume_close(disk)?,
    }
    volumes.remove(idx);
    Ok(())
}

/// 卷改名(/Volumes 内 mv):改表内名字即改挂载点。label 持久化随
/// FAT32/P2 一并做。
pub fn rename(old: &str, new: &str) -> Result<(), crate::filesystem::FsError> {
    use crate::filesystem::FsError;
    if new.is_empty() || new.len() > VOL_NAME_MAX || new.contains('/') {
        return Err(FsError::InvalidArg);
    }
    let mut volumes = VOLUMES.lock();
    let idx = volumes
        .iter()
        .position(|e| vol_name(e) == old)
        .ok_or(FsError::NotFound)?;
    if volumes
        .iter()
        .enumerate()
        .any(|(i, e)| i != idx && vol_name(e) == new)
    {
        return Err(FsError::Exists);
    }
    let e = &mut volumes[idx];
    e.name = [0u8; VOL_NAME_MAX];
    e.name[..new.len()].copy_from_slice(new.as_bytes());
    e.name_len = new.len();
    Ok(())
}

/// boot 自动挂载:枚举根盘之外的 AHCI 盘,能挂的入表。
pub fn automount() {
    let count = crate::ahci::disk_count();
    for disk in 1..count {
        match mount(disk) {
            Ok(()) => {
                let mut msg = alloc::format!(
                    "[volumes] auto-mounted disk{} -> /Volumes/disk{}",
                    disk, disk
                );
                msg.push('\n');
                crate::idt::serial_line(&msg);
            }
            Err(_) => {
                let mut msg = alloc::format!("[volumes] disk{} has no mountable FS", disk);
                msg.push('\n');
                crate::idt::serial_line(&msg);
            }
        }
    }
}

/// 供适配层/调用层列卷名(合成目录与未来 ls -V 用)。
pub fn volume_names() -> Vec<(usize, alloc::string::String)> {
    let volumes = VOLUMES.lock();
    volumes
        .iter()
        .enumerate()
        .map(|(i, e)| (e.disk, alloc::string::String::from(vol_name(e))))
        .collect()
}
