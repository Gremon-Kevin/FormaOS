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

/// 卷上的文件系统种类。Pending = 已识别未挂载(首次访问时才真正挂载)。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum VolumeKind {
    RedoxFs,
    Fat32,
    Pending,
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
    // 延迟挂载:Pending 卷在首次访问(含挂载点本身)时才探测并真正挂载。
    // 探测做磁盘 I/O,必须锁外进行(unmount 死锁同款纪律)。
    let pending_idx = {
        let volumes = VOLUMES.lock();
        volumes.iter().position(|e| {
            e.kind == VolumeKind::Pending
                && (path == e.mount
                    || (path.starts_with(&e.mount)
                        && path.as_bytes().get(e.mount.len()) == Some(&b'/')))
        })
    };
    if let Some(idx) = pending_idx {
        promote(idx);
    }
    let volumes = VOLUMES.lock();
    for e in volumes.iter() {
        if e.kind == VolumeKind::Pending {
            continue; // 探测失败保持 Pending:回退根卷语义(空目录)
        }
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

/// Pending → 真挂载:探测卷上文件系统并原位翻转条目。失败保持 Pending
/// (下次访问重试;期间路径按根卷语义解析——挂载点本身是真实空目录)。
fn promote(idx: usize) {
    let (disk, mount) = {
        let volumes = VOLUMES.lock();
        (volumes[idx].disk, volumes[idx].mount.clone())
    };
    let Some((kind, name)) = probe_kind(disk) else {
        return;
    };
    let mut volumes = VOLUMES.lock();
    if volumes[idx].kind != VolumeKind::Pending {
        return; // 已被并发挂载
    }
    // 卷名持久化(标记文件/卷标);失败不影响挂载
    let name = name.unwrap_or_else(|| alloc::format!("disk{}", disk));
    let persisted = match kind {
        VolumeKind::RedoxFs => crate::redoxfs_fs::volume_read_name(disk),
        _ => crate::fat32_fs::volume_read_name(disk),
    };
    if persisted.is_none() {
        match kind {
            VolumeKind::RedoxFs => {
                let _ = crate::redoxfs_fs::volume_write_name(disk, &name);
            }
            _ => {
                let _ = crate::fat32_fs::volume_write_name(disk, &name);
            }
        }
    }
    volumes[idx].kind = kind;
    let _ = mount;
}

/// 探测卷上文件系统(redoxfs 优先,fat32 兜底)。锁外调用。
fn probe_kind(disk: usize) -> Option<(VolumeKind, Option<alloc::string::String>)> {
    if crate::redoxfs_fs::volume_open(disk).is_ok() {
        return Some((VolumeKind::RedoxFs, crate::redoxfs_fs::volume_read_name(disk)));
    }
    if crate::fat32_fs::volume_open(disk).is_ok() {
        return Some((VolumeKind::Fat32, crate::fat32_fs::volume_read_name(disk)));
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
    // disk 1..ahci_count = AHCI 数据盘;disk ≥ USB_VOL_BASE = USB MSC 盘
    let usb_ok = disk >= crate::xhci::USB_VOL_BASE
        && disk - crate::xhci::USB_VOL_BASE < crate::xhci::usb_disk_count();
    if disk == 0
        || (disk < crate::xhci::USB_VOL_BASE && disk >= crate::ahci::disk_count())
        || (disk >= crate::xhci::USB_VOL_BASE && !usb_ok)
    {
        return Err(FsError::InvalidArg);
    }
    {
        let volumes = VOLUMES.lock();
        // 已有 Pending 条目(同盘):显式 mount 走原位转正;已真挂载才报错
        if let Some(idx) = volumes.iter().position(|e| e.disk == disk) {
            if volumes[idx].kind != VolumeKind::Pending {
                return Err(FsError::InvalidArg);
            }
        }
    }
    // 卷类型探测:redoxfs 优先,失败再试 FAT32(空盘两者都失败→NotFound 语义)。
    crate::idt::serial_line("[mount] probing kind");
    let (kind, name) = if crate::redoxfs_fs::volume_open(disk).is_ok() {
        crate::idt::serial_line("[mount] probed redoxfs");
        (VolumeKind::RedoxFs, crate::redoxfs_fs::volume_read_name(disk))
    } else if crate::fat32_fs::volume_open(disk).is_ok() {
        crate::idt::serial_line("[mount] probed fat32");
        (VolumeKind::Fat32, crate::fat32_fs::volume_read_name(disk))
    } else {
        crate::idt::serial_line("[mount] no FS found");
        return Err(FsError::NotFound); // 无可识别文件系统
    };
    // 卷名持久化在卷自身(标记文件/FAT 卷标);跨卸载/重启保留原名。
    let name = name.unwrap_or_else(|| alloc::format!("disk{}", disk));
    if name.contains('/') || name.contains('\\') || name.contains("..") {
        close_volume(kind, disk);
        return Err(FsError::InvalidArg);
    }
    let mount = alloc::format!("/Volumes/{}", name);
    crate::idt::serial_line("[mount] ensuring dirs");
    if ensure_root_dir(VOLUMES_MOUNT).is_err() || ensure_root_dir(&mount).is_err() {
        close_volume(kind, disk);
        return Err(FsError::Io);
    }
    crate::idt::serial_line("[mount] dirs ensured");
    // 未持久化过名字的新卷:写入默认名
    let persisted = match kind {
        VolumeKind::RedoxFs => crate::redoxfs_fs::volume_read_name(disk),
        VolumeKind::Fat32 => crate::fat32_fs::volume_read_name(disk),
        VolumeKind::Pending => None,
    };
    if persisted.is_none() {
        match kind {
            VolumeKind::RedoxFs => crate::redoxfs_fs::volume_write_name(disk, &name),
            VolumeKind::Fat32 => crate::fat32_fs::volume_write_name(disk, &name),
            VolumeKind::Pending => {}
        }
    }
    let mut volumes = VOLUMES.lock();
    if let Some(idx) = volumes.iter().position(|e| e.disk == disk) {
        if volumes[idx].kind == VolumeKind::Pending {
            // Pending 原位转正:卷名以探测到的为准
            volumes[idx].kind = kind;
            return Ok(());
        }
        close_volume(kind, disk);
        return Err(FsError::InvalidArg);
    }
    if volumes.iter().any(|e| e.mount == mount) {
        close_volume(kind, disk);
        return Err(FsError::InvalidArg);
    }
    volumes.push(VolumeEntry {
        disk,
        mount,
        kind,
    });
    Ok(())
}

/// 按种类关闭卷实例。
fn close_volume(kind: VolumeKind, disk: usize) {
    match kind {
        VolumeKind::RedoxFs => {
            let _ = crate::redoxfs_fs::volume_close(disk);
        }
        VolumeKind::Fat32 => {
            let _ = crate::fat32_fs::volume_close(disk);
        }
        VolumeKind::Pending => {} // 无 FS 实例
    }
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
    let (disk, mount, kind) = {
        let mut volumes = VOLUMES.lock();
        let idx = volumes
            .iter()
            .position(|e| {
                e.mount == name || e.mount.ends_with(&alloc::format!("/{}", name))
            })
            .ok_or(FsError::NotFound)?;
        let entry = volumes.remove(idx);
        (entry.disk, entry.mount, entry.kind)
    }; // VOLUMES 锁已释放
    close_volume(kind, disk);
    // 挂载点文件夹随卸载删除(此刻路由已不再命中,无锁重入风险)
    let _ = crate::fs_driver::FsBackend::for_path(&mount).rmdir(&mount);
    Ok(())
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
    let (disk, kind) = {
        let mut volumes = VOLUMES.lock();
        match volumes.iter_mut().find(|e| e.mount == old) {
            Some(e) => {
                e.mount = String::from(new);
                (Some(e.disk), Some(e.kind))
            }
            None => (None, None),
        }
    };
    if let (Some(disk), Some(kind)) = (disk, kind) {
        if let Some(name) = new.rsplit('/').next() {
            match kind {
                VolumeKind::RedoxFs => crate::redoxfs_fs::volume_write_name(disk, name),
                VolumeKind::Fat32 => crate::fat32_fs::volume_write_name(disk, name),
                VolumeKind::Pending => {}
            }
        }
    }
}

/// 路径属于 FAT 数据卷 → Some(disk)。供根适配层按卷类型分派操作。
pub fn fat_disk_of(path: &str) -> Option<usize> {
    let (disk, _, _) = route(path)?;
    let volumes = VOLUMES.lock();
    volumes
        .iter()
        .find(|e| e.disk == disk && e.kind == VolumeKind::Fat32)
        .map(|e| e.disk)
}

/// 格式化数据盘(P1 仅 FAT32;redoxfs mkfs 受第三方 std 门限制走宿主侧)。
/// 仅 root;要求盘未挂载。
pub fn mkfs(disk: usize) -> Result<(), crate::filesystem::FsError> {
    use crate::filesystem::FsError;
    if disk == 0 || disk >= crate::ahci::disk_count() {
        return Err(FsError::InvalidArg);
    }
    {
        let volumes = VOLUMES.lock();
        if volumes.iter().any(|e| e.disk == disk) {
            return Err(FsError::InvalidArg); // 已挂载的盘不可格式化
        }
    }
    crate::fat32_fs::mkfs_fat32(disk)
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
    automount_usb();
}

/// 登记待挂载卷:仅识别并在 /Volumes 建占位目录,不探测 FS。
/// 用户首次访问该目录(route 命中 Pending)时才真正挂载。
pub fn register_pending(disk: usize) {
    let mount = alloc::format!("/Volumes/disk{}", disk);
    {
        let volumes = VOLUMES.lock();
        if volumes.iter().any(|e| e.disk == disk || e.mount == mount) {
            return;
        }
    }
    let _ = ensure_root_dir(VOLUMES_MOUNT);
    if ensure_root_dir(&mount).is_err() {
        return;
    }
    VOLUMES.lock().push(VolumeEntry {
        disk,
        mount,
        kind: VolumeKind::Pending,
    });
    let mut msg = alloc::format!("[volumes] usb disk{} recognized (lazy mount)", disk);
    msg.push('\n');
    crate::idt::serial_line(&msg);
}

/// USB MSC 盘识别(xHCI 枚举稳定后由 tick 调用;disk = vol 8+)。
/// 只登记 Pending,不真正挂载。
pub fn automount_usb() {
    for i in 0..crate::xhci::usb_disk_count() {
        register_pending(crate::xhci::USB_VOL_BASE + i);
    }
}
