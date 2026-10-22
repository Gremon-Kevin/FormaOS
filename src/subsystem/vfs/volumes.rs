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
    ExFat,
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
    let disk = {
        let volumes = VOLUMES.lock();
        volumes[idx].disk
    };
    // 附挂后最初几条 BOT 命令会快速失败(设备就绪窗口),单次探测常空手;
    // 3 次 × 50ms 间隔重试覆盖该窗口。
    let mut probe = None;
    for _ in 0..3 {
        if let Some(pk) = probe_kind(disk) {
            probe = Some(pk);
            break;
        }
        crate::sched::block_current_ticks(crate::time::ticks().saturating_add(5));
    }
    let Some((kind, _name)) = probe else {
        return; // 探测失败保持 Pending:下次访问重试,期间按根卷空目录语义
    };
    // **懒挂载语义:占位名即最终名,不做卷标迁移。** 卷标迁移与懒挂载
    // 天然冲突——用户敲的路径(cd /Volumes/disk2)在挂载瞬间消失
    // (实测 vvfat 卷标 "QEMU VVFAT" → /Volumes/QEMU VVFAT,cd ENOENT)。
    // 持久化改名将来走显式 vol rename 命令,不在访问路径上做。
    let mut volumes = VOLUMES.lock();
    if volumes[idx].kind != VolumeKind::Pending {
        return; // 已被并发挂载
    }
    volumes[idx].kind = kind;
}

/// 探测卷上文件系统(redoxfs 优先,exFAT,再 FAT32 兜底)。锁外调用。
fn probe_kind(disk: usize) -> Option<(VolumeKind, Option<alloc::string::String>)> {
    // USB 设备可以是任何受支持的文件系统:redoxfs/exFAT/FAT32 依次探测
    if crate::redoxfs_fs::volume_open(disk).is_ok() {
        return Some((VolumeKind::RedoxFs, crate::redoxfs_fs::volume_read_name(disk)));
    }
    if crate::exfat_fs::volume_open(disk).is_ok() {
        return Some((VolumeKind::ExFat, crate::exfat_fs::volume_read_name(disk)));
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
    // disk = 存储注册表统一盘号(0 = 根卷不可再挂;AHCI 数据盘/USB 盘
    // 按注册顺序编号,一视同仁)
    if !crate::blkcache::store_valid_data_vol(disk) {
        return Err(FsError::InvalidArg);
    }
    // 已有 Pending 条目(同盘):显式 mount 走原位转正(沿用原挂载点,不建
    // 新目录——曾按卷标建 /Volumes/QEMU VVFAT 新目录又原位转正 disk8,
    // 留下孤儿目录);已真挂载才报错。
    {
        let volumes = VOLUMES.lock();
        if let Some(idx) = volumes.iter().position(|e| e.disk == disk) {
            if volumes[idx].kind != VolumeKind::Pending {
                return Err(FsError::InvalidArg);
            }
            drop(volumes);
            // 探测 FS(锁外),失败保持 Pending
            let Some((kind, _)) = probe_kind(disk) else {
                return Err(FsError::NotFound);
            };
            let mut volumes = VOLUMES.lock();
            if volumes[idx].kind == VolumeKind::Pending {
                volumes[idx].kind = kind;
            }
            return Ok(());
        }
    }
    // 卷类型探测:redoxfs → exFAT → FAT32(全败 → NotFound 语义)。
    let (kind, name) = if crate::redoxfs_fs::volume_open(disk).is_ok() {
        (VolumeKind::RedoxFs, crate::redoxfs_fs::volume_read_name(disk))
    } else if crate::exfat_fs::volume_open(disk).is_ok() {
        (VolumeKind::ExFat, crate::exfat_fs::volume_read_name(disk))
    } else if crate::fat32_fs::volume_open(disk).is_ok() {
        (VolumeKind::Fat32, crate::fat32_fs::volume_read_name(disk))
    } else {
        return Err(FsError::NotFound); // 无可识别文件系统
    };
    // 默认名按登记顺序;探测到的持久化名(用户改过名)优先
    let name = name
        .filter(|n| !n.is_empty())
        .unwrap_or_else(next_default_name);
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
        VolumeKind::ExFat => {
            let _ = crate::exfat_fs::volume_close(disk);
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
    // USB 盘卸载 = 摘登记;清 registered 标志,否则 reconcile 认为已登记
    // 永不再登记(曾致占位卷卸载后 USB 盘在 /Volumes 永久失踪,卷名空间
    // 也错位)
    if let Some(slot) = crate::blkcache::store_usb_slot(disk) {
        crate::blkcache::k_usb_msc_clear_registered(slot);
    }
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
                VolumeKind::ExFat | VolumeKind::Fat32 => crate::datafs::volume_write_name(disk, name),
                VolumeKind::Pending => {}
            }
        }
    }
}

/// 路径属于 FAT 族数据卷(exFAT/FAT32) → Some(disk)。供根适配层分派。
pub fn fat_disk_of(path: &str) -> Option<usize> {
    let (disk, _, _) = route(path)?;
    let volumes = VOLUMES.lock();
    volumes
        .iter()
        .find(|e| e.disk == disk && matches!(e.kind, VolumeKind::Fat32 | VolumeKind::ExFat))
        .map(|e| e.disk)
}

/// 该盘登记卷是否 exFAT(datafs 分派用;非 FAT 族卷返回 false)。
pub fn disk_is_exfat(disk: usize) -> bool {
    let volumes = VOLUMES.lock();
    volumes.iter().any(|e| e.disk == disk && e.kind == VolumeKind::ExFat)
}

/// 卷的挂载点名(SYS_VOL_NAME)。mount 后的名字由登记顺序/持久名决定,
/// 调用方不可假设 == diskN。
pub fn vol_name(disk: usize) -> Option<String> {
    let volumes = VOLUMES.lock();
    let e = volumes.iter().find(|e| e.disk == disk)?;
    Some(alloc::string::String::from(e.mount.rsplit('/').next()?))
}

/// 格式化数据盘。kind:b'x'=exFAT,其余=FAT32。仅 root;要求盘未挂载。
pub fn mkfs_kind(disk: usize, kind: u8) -> Result<(), crate::filesystem::FsError> {
    use crate::filesystem::FsError;
    if disk == 0 || disk >= crate::blkcache::k_ahci_disk_count() {
        return Err(FsError::InvalidArg);
    }
    {
        let volumes = VOLUMES.lock();
        if volumes.iter().any(|e| e.disk == disk) {
            return Err(FsError::InvalidArg); // 已挂载的盘不可格式化
        }
    }
    if kind == b'x' {
        crate::exfat_fs::mkfs_exfat(disk)
    } else {
        crate::fat32_fs::mkfs_fat32(disk)
    }
}

/// boot 自动挂载:枚举根盘之外的 AHCI 盘,能挂的入表。
pub fn automount() {
    let count = crate::blkcache::k_ahci_disk_count();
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
    // NVMe 数据命名空间（根盘 = 命名空间 0；1.. 为数据卷）。
    let (nv_base, nv_count) = crate::blkcache::nvme_data_vol_range();
    for vol in nv_base..nv_base + nv_count {
        match mount(vol) {
            Ok(()) => {
                let mut msg = alloc::format!(
                    "[volumes] auto-mounted nvme{} -> /Volumes/disk{}",
                    vol - nv_base + 1, vol
                );
                msg.push('\n');
                crate::idt::serial_line(&msg);
            }
            Err(_) => {
                let mut msg = alloc::format!("[volumes] nvme{} has no mountable FS", vol - nv_base + 1);
                msg.push('\n');
                crate::idt::serial_line(&msg);
            }
        }
    }
    automount_usb();
    cleanup_stale_dirs();
}

/// 开机清理 /Volumes 历史遗留:不对应任何已登记卷的目录一律删除
/// (旧 bug 的孤儿目录、已拔出 USB 盘的过期占位)。USB 盘的占位目录
/// 由枚举后的 register_pending 重建。须在 automount_usb 之后调用
/// (此时 USB 盘已登记,不会误删活占位)。
fn cleanup_stale_dirs() {
    use crate::fs_driver::FsBackend;
    let backend = FsBackend::for_path(VOLUMES_MOUNT);
    let mut stale: Vec<String> = Vec::new();
    let mut out = [0u8; 1024];
    let mut start = 0usize;
    loop {
        let (written, emitted) = backend.readdir(VOLUMES_MOUNT, start, &mut out);
        if written == 0 || emitted == 0 {
            break;
        }
        let chunk = core::str::from_utf8(&out[..written]).unwrap_or("");
        for name in chunk.split('\n') {
            if name.is_empty() {
                continue;
            }
            let known = {
                let volumes = VOLUMES.lock();
                volumes
                    .iter()
                    .any(|e| e.mount.rsplit('/').next() == Some(name))
            };
            if !known {
                stale.push(alloc::format!("{}/{}", VOLUMES_MOUNT, name));
            }
        }
        start += emitted;
    }
    for path in stale {
        match backend.rmdir(&path) {
            Ok(()) => {
                let mut msg = alloc::format!("[volumes] removed stale dir {}", path);
                msg.push('\n');
                crate::idt::serial_line(&msg);
            }
            Err(_) => {} // 非空/非目录:保留
        }
    }
}

/// 默认卷名:按登记顺序编号(disk1、disk2……),重启即变;
/// 仅用户改名(标记文件/卷标)才持久化。
fn next_default_name() -> alloc::string::String {
    let volumes = VOLUMES.lock();
    alloc::format!("disk{}", volumes.len() + 1)
}

/// 登记待挂载卷:仅识别并在 /Volumes 建占位目录,不探测 FS。
/// 用户首次访问该目录(route 命中 Pending)时才真正挂载。
pub fn register_pending(disk: usize) {
    let mount = alloc::format!("/Volumes/{}", next_default_name());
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
    // 热插拔事件(Added):devmgr/用户态监听者经 sys_dsm_events 可见
    crate::driver::driver_push_event(0, disk as u32);
    let mut msg = alloc::format!(
        "[volumes] usb disk{} attached (lazy mount; eject before removal)",
        disk
    );
    msg.push('\n');
    crate::idt::serial_line(&msg);
}

/// USB MSC 盘识别(devmgr 周期对账调用)。只登记 Pending,不真正挂载。
pub fn automount_usb() {
    for i in 0..crate::blkcache::k_usb_disk_count() {
        if let Some(vol_id) = crate::blkcache::k_usb_vol_id(i) {
            register_pending(vol_id);
        }
    }
}

/// 热拔出:摘除卷登记(Pending 直接删;挂载中先关 FS 实例)、
/// 删占位目录、丢弃该卷缓存。devmgr 对账路径(锁外)调用。
/// disk = 存储注册表统一盘号。
pub fn usb_detached(disk: usize) {
    let vol = disk;
    let entry = {
        let mut v = VOLUMES.lock();
        v.iter().position(|e| e.disk == vol).map(|i| v.remove(i))
    };
    if let Some(e) = entry {
        close_volume(e.kind, vol);
        let _ = crate::fs_driver::FsBackend::for_path(&e.mount).rmdir(&e.mount);
        // 热插拔事件(Removed)
        crate::driver::driver_push_event(1, vol as u32);
        let mut msg = alloc::format!("[volumes] usb disk{} detached ({} removed)", vol, e.mount);
        msg.push('\n');
        crate::idt::serial_line(&msg);
    }
    crate::blkcache::invalidate_vol(vol);
}
