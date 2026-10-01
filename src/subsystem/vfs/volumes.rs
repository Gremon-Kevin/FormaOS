// src/subsystem/vfs/volumes.rs — 存储宗卷体系(文件系统无关的通用层)
//
// 模型(用户拍板):/Volumes/<name> 是根卷里的**真实文件夹**(挂载点),
// 且被卷表**标记**。挂载 = 确保挂载点目录存在 + 把数据卷子树接到该路径;
// 改名 = 普通 mv(vfs rename 钩子发现移动的是挂载点 → 更新卷表);
// 卸载后挂载点文件夹**随卸载删除**(用户拍板)。卷名持久化在数据卷自身
// 的标记文件(/.forma-volname)——再次挂载保留原名。
//
// 分层:redoxfs_* 只是适配层。本层持卷表与路由,不认识具体 FS 内部;
// 适配层暴露 volume_open/close 供挂载/卸载调用。

use crate::sync::SpinLock;
use alloc::string::String;
use alloc::vec::Vec;

/// 卷上的文件系统种类(P2 起扩充)。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum VolumeKind {
    RedoxFs,
}

struct VolumeEntry {
    disk: usize,
    /// 挂载点(根卷内绝对路径,如 /Volumes/disk1)。真实目录。
    mount: String,
    kind: VolumeKind,
}

static VOLUMES: SpinLock<Vec<VolumeEntry>> = SpinLock::new(Vec::new());

pub const VOLUMES_MOUNT: &str = "/Volumes";

/// 路由:命中数据卷 → Some((disk, 卷内相对路径, 挂载点路径))。
/// 卷内相对路径保留前导 '/';挂载点本身 → rel='/'。未命中 → None。
pub fn route<'a>(path: &'a str) -> Option<(usize, &'a str, &'a str)> {
    let volumes = VOLUMES.lock();
    for e in volumes.iter() {
        let m = e.mount.as_str();
        if path == m {
            return Some((e.disk, "/", path));
        }
        if path.starts_with(m) && path.as_bytes().get(m.len()) == Some(&b'/') {
            return Some((e.disk, &path[m.len()..], &path[..m.len()]));
        }
    }
    None
}

/// 拆解路径为卷内路径:命中数据卷返回卷内相对路径,否则原路径不变。
pub fn vol_rel(path: &str) -> &str {
    match route(path) {
        Some((_, r, _)) => r,
        None => path,
    }
}

/// 挂载点检测:路径恰好是某卷的挂载点 → Some(挂载点路径)。
pub fn mountpoint_of(path: &str) -> Option<String> {
    let volumes = VOLUMES.lock();
    volumes
        .iter()
        .find(|e| e.mount == path)
        .map(|e| e.mount.clone())
}

/// 在根卷确保目录存在(内部挂载路径用;绕过 DAC——调用方为内核)。
fn ensure_root_dir(path: &str) -> Result<(), crate::filesystem::FsError> {
    use crate::filesystem::FileSystem as VfsFileSystem;
    let backend = crate::fs_driver::FsBackend::for_path(path);
    if backend.exists(path) {
        return Ok(());
    }
    backend.mkdir(path).map_err(|e| e.into())
}

/// 挂载数据卷(disk≥1):确保 /Volumes/diskN 存在,打开对应 FS,入表。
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
    crate::redoxfs_fs::volume_open(disk)?;
    // 卷名持久化在卷自身(标记文件 /.forma-volname);跨卸载/重启保留原名。
    let name = crate::redoxfs_fs::volume_read_name(disk)
        .unwrap_or_else(|| alloc::format!("disk{}", disk));
    if name.contains('/') || name.contains('\\') || name.contains("..") {
        let _ = crate::redoxfs_fs::volume_close(disk);
        return Err(FsError::InvalidArg);
    }
    let mount = alloc::format!("/Volumes/{}", name);
    ensure_root_dir(VOLUMES_MOUNT).map_err(|e| {
        let _ = crate::redoxfs_fs::volume_close(disk);
        e
    })?;
    ensure_root_dir(&mount).map_err(|e| {
        let _ = crate::redoxfs_fs::volume_close(disk);
        e
    })?;
    if crate::redoxfs_fs::volume_read_name(disk).is_none() {
        crate::redoxfs_fs::volume_write_name(disk, &name);
    }
    let mut volumes = VOLUMES.lock();
    if volumes.iter().any(|e| e.disk == disk || e.mount == mount) {
        let _ = crate::redoxfs_fs::volume_close(disk);
        return Err(FsError::InvalidArg);
    }
    volumes.push(VolumeEntry {
        disk,
        mount,
        kind: VolumeKind::RedoxFs,
    });
    Ok(())
}

/// 卸载:先冲块缓存,适配层丢弃内存世代,再出表;挂载点文件夹**随卸载
/// 删除**(用户拍板)。接受 "disk1" 或 "/Volumes/disk1"。
///
/// 锁纪律:VOLUMES 锁只在查表/出表时持有,**绝不跨 I/O**——rmdir 会经
/// 适配层回到 route() 再取 VOLUMES 锁,持锁做删目录 = 同锁重入自旋死锁
/// (曾致卸载后全系统 FS 路径操作冻结、登录挂起)。
pub fn unmount(name: &str) -> Result<(), crate::filesystem::FsError> {
    use crate::filesystem::FsError;
    let _ = crate::blkcache::flush();
    let (disk, mount) = {
        let mut volumes = VOLUMES.lock();
        let idx = volumes
            .iter()
            .position(|e| {
                e.mount == name || e.mount.ends_with(&alloc::format!("/{}", name))
            })
            .ok_or(FsError::NotFound)?;
        let entry = volumes.remove(idx);
        (entry.disk, entry.mount)
    }; // VOLUMES 锁已释放
    match kind_of_disk(disk) {
        VolumeKind::RedoxFs => crate::redoxfs_fs::volume_close(disk)?,
    }
    // 挂载点文件夹随卸载删除(此刻路由已不再命中,无锁重入风险)
    let _ = crate::fs_driver::FsBackend::for_path(&mount).rmdir(&mount);
    Ok(())
}

fn kind_of_disk(disk: usize) -> VolumeKind {
    // 当前仅有 RedoxFS 一种数据卷种类;按盘号即知。
    let _ = disk;
    VolumeKind::RedoxFs
}

/// 标记查询:路径是否是活挂载点(已挂载)。活挂载点不可删除(rmdir/unlink
/// 应拒绝);卸载后标记消失,文件夹照常可删。
pub fn is_mountpoint(path: &str) -> bool {
    let volumes = VOLUMES.lock();
    volumes.iter().any(|e| e.mount == path)
}

/// VFS rename 钩子:旧路径恰好是挂载点 → 表项跟随新路径,并把新卷名
/// 持久化到卷自身标记文件(下次挂载保留)。
/// 目录本身已在根卷被 rename 移动,这里只同步账面。
pub fn follow_mountpoint_rename(old: &str, new: &str) {
    let disk = {
        let mut volumes = VOLUMES.lock();
        match volumes.iter_mut().find(|e| e.mount == old) {
            Some(e) => {
                e.mount = String::from(new);
                Some(e.disk)
            }
            None => None,
        }
    };
    if let Some(disk) = disk {
        if let Some(name) = new.rsplit('/').next() {
            crate::redoxfs_fs::volume_write_name(disk, name);
        }
    }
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
