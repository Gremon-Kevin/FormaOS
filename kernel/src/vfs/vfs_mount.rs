// kernel/src/vfs/vfs_mount.rs — 挂载表 + 后端注册表（命名树与后端的唯一 owner）
//
// 规则（MODULE-TREE.md V2/V3）：
//   * 路径 → 后端（`FsBackend`）的选择**只能**在这里发生（MOUNTS）；
//   * 后端 → 实现（`FileSystem`）的选择**也只能**在这里发生（BACKENDS）；
//   * fs_driver 只按后端身份查表分派，不 `use` 任何具体实现；
//   * 服务后端（/dev、/sys）由服务在启动时**向下注册**，VFS 不主动
//     引用 devmgr/sysmgr。未注册 = 显式 ENODEV，绝不回退到别家实现。
//
// 最长前缀匹配；边界必须是 '/'（"/procfoo" 不命中 "/proc"）。
//
// 本表不新增顶层目录（rootfs 布局冻结，见 docs/architecture/rootfs-layout.txt）：
// 所有挂载点都在 /System /State /Config /Apps /Home /Runtimes /Volumes
// 或虚拟视图 /dev /sys /proc 之内。

use crate::filesystem::FileSystem;
use crate::fs_driver::FsBackend;
use crate::sync::SpinLock;
use crate::vfs::{Errno, Stat};
use core::sync::atomic::Ordering;

pub struct MountEntry {
    /// 挂载点（绝对路径，不含尾部 '/'；根是 "/"）。
    pub point: &'static str,
    /// 该挂载点由哪个后端提供。
    pub backend: FsBackend,
}

/// 初始挂载表。顺序无关，resolve 取最长前缀。
pub const MOUNTS: &[MountEntry] = &[
    // 根文件系统：RedoxFS（持久）。
    MountEntry { point: "/", backend: FsBackend::Redox },
    // 安全审计：内核合成的 procfs 视图（不外迁）。
    MountEntry { point: "/State/security", backend: FsBackend::Proc },
    // /proc 数据面：sysmgr 服务（svc:sys）。
    MountEntry { point: "/State/proc", backend: FsBackend::Sys },
    MountEntry { point: "/proc", backend: FsBackend::Sys },
    // 设备视图：devmgr（svc:dev）。
    MountEntry { point: "/dev", backend: FsBackend::Dev },
    // 系统视图：sysmgr（svc:sys）。
    MountEntry { point: "/sys", backend: FsBackend::Sys },
    // 只读快照视图：/State/snapshots/<id>/...
    MountEntry { point: "/State/snapshots", backend: FsBackend::Snap },
];

/// 最长前缀匹配。永远返回 Some（根挂载兜底）。
pub fn resolve(abs: &str) -> Option<FsBackend> {
    resolve_with_len(abs).map(|(_, b)| b)
}

/// 解析并返回命中的挂载点长度（procfs 用它把任意挂载前缀映射到同一视图）。
pub fn match_len(abs: &str, want: FsBackend) -> Option<usize> {
    match resolve_with_len(abs) {
        Some((len, b)) if b == want => Some(len),
        _ => None,
    }
}

fn resolve_with_len(abs: &str) -> Option<(usize, FsBackend)> {
    if !abs.starts_with('/') {
        return None;
    }
    let bytes = abs.as_bytes();
    let mut best: Option<(usize, FsBackend)> = None;
    for entry in MOUNTS {
        let point = entry.point.as_bytes();
        let hit = if entry.point == "/" {
            true
        } else if bytes.len() == point.len() {
            bytes == point
        } else {
            bytes.len() > point.len()
                && bytes.starts_with(point)
                && bytes[point.len()] == b'/'
        };
        if !hit {
            continue;
        }
        if best.map_or(true, |(l, _)| entry.point.len() > l) {
            best = Some((entry.point.len(), entry.backend));
        }
    }

    // 运行期挂载（mount(2)）：仅当存在动态挂载时查表；更长的前缀胜出。
    if DYN_COUNT.load(Ordering::Acquire) != 0 {
        let mut best_dyn: Option<(usize, FsBackend)> = None;
        for m in DYNAMIC.lock().iter() {
            let point = &m.point[..m.len];
            let hit = bytes.len() == m.len
                || (bytes.len() > m.len && bytes.starts_with(point) && bytes[m.len] == b'/');
            if hit && best_dyn.map_or(true, |(l, _)| m.len > l) {
                best_dyn = Some((m.len, m.backend));
            }
        }
        if let Some((len, b)) = best_dyn {
            if best.map_or(true, |(l, _)| len > l) {
                best = Some((len, b));
            }
        }
    }
    best
}

// -----------------------------------------------------------------------
// 运行期挂载表（V7 mount(2)）
//
// 内核内置挂载点是只读基线（MOUNTS）；mount(2) 只追加/删除动态项。
// 动态项覆盖同前缀的内置项，采用定长路径（读路径不加锁比较 String）。
// -----------------------------------------------------------------------

struct DynMount {
    point: [u8; crate::vfs::MAX_PATH],
    len: usize,
    backend: FsBackend,
}

static DYNAMIC: SpinLock<alloc::vec::Vec<DynMount>> = SpinLock::new(alloc::vec::Vec::new());
static DYN_COUNT: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

/// 允许的顶层目录（rootfs 布局冻结）。
fn top_level_allowed(point: &str) -> bool {
    const TOPS: [&str; 7] = [
        "/System", "/State", "/Config", "/Apps", "/Home", "/Runtimes", "/Volumes",
    ];
    if point == "/dev" || point == "/sys" || point == "/proc" {
        return true;
    }
    TOPS.iter().any(|top| {
        point.len() > top.len() && point.starts_with(top) && point.as_bytes()[top.len()] == b'/'
    })
}

/// 规范化挂载点：绝对路径、无尾 '/'、长度受限。返回规范化后的字节。
fn normalize(point: &str) -> Result<([u8; crate::vfs::MAX_PATH], usize), Errno> {
    if !point.starts_with('/') || point.len() >= crate::vfs::MAX_PATH {
        return Err(Errno::EINVAL);
    }
    let trimmed = if point.len() > 1 { point.trim_end_matches('/') } else { point };
    if trimmed.is_empty() || trimmed != point {
        return Err(Errno::EINVAL);
    }
    if trimmed == "/" {
        return Err(Errno::EBUSY);
    }
    if !top_level_allowed(trimmed) {
        return Err(Errno::EINVAL);
    }
    let mut buf = [0u8; crate::vfs::MAX_PATH];
    buf[..trimmed.len()].copy_from_slice(trimmed.as_bytes());
    Ok((buf, trimmed.len()))
}

/// mount(2)：把 point 解析到 backend。要求目标目录存在且后端已注册。
pub fn mount(point: &str, backend: FsBackend) -> Result<(), Errno> {
    let (buf, len) = normalize(point)?;
    if backend_fs(backend).is_none() {
        return Err(Errno::ENODEV);
    }
    if MOUNTS.iter().any(|m| m.point.as_bytes() == &buf[..len]) {
        return Err(Errno::EBUSY);
    }
    if DYNAMIC
        .lock()
        .iter()
        .any(|m| m.len == len && m.point[..len] == buf[..len])
    {
        return Err(Errno::EEXIST);
    }
    // 目标必须是已存在的目录（按挂载前的解析结果检查）。
    let parent_backend = FsBackend::for_path(point);
    if !parent_backend.is_dir(point) {
        return Err(Errno::ENOENT);
    }
    let mut table = DYNAMIC.lock();
    table.push(DynMount { point: buf, len, backend });
    DYN_COUNT.store(table.len(), Ordering::Release);
    Ok(())
}

/// umount(2)：只允许删除动态挂载点；内置基线不可卸载。
pub fn umount(point: &str) -> Result<(), Errno> {
    let (buf, len) = normalize(point)?;
    {
        let table = DYNAMIC.lock();
        if !table
            .iter()
            .any(|m| m.len == len && m.point[..len] == buf[..len])
        {
            return Err(Errno::EINVAL);
        }
    }
    // 有打开的 fd 落在该挂载点下：EBUSY（POSIX umount 语义）。
    // 扫描 fd 表时不持 DYNAMIC 锁（避免 fd 元数据锁 ↔ 挂载表锁交叉）。
    let mut busy = false;
    super::fd::for_each_open_fd(|_, m| {
        let p = m.path_bytes();
        if p.len() >= len
            && &p[..len] == &buf[..len]
            && (p.len() == len || p[len] == b'/')
        {
            busy = true;
        }
    });
    if busy {
        return Err(Errno::EBUSY);
    }
    let mut table = DYNAMIC.lock();
    if let Some(idx) = table
        .iter()
        .position(|m| m.len == len && m.point[..len] == buf[..len])
    {
        table.remove(idx);
    }
    DYN_COUNT.store(table.len(), Ordering::Release);
    Ok(())
}

// -----------------------------------------------------------------------
// 后端注册表（V3）
//
// 注册项存函数指针而不是 trait 对象：静态表天然 Send+Sync，注册完成后
// 只读，读路径无 unsafe。`ServiceBackend` 是服务后端额外提供的单次
// OP_OPEN 合并能力；内核内置后端不提供（None）。
// -----------------------------------------------------------------------

/// 服务后端的附加能力（/dev、/sys）。实现仍在 service_fs，本 trait 只
/// 定义 VFS 需要的契约，避免 VFS 反向引用服务模块。
pub trait ServiceBackend: FileSystem {
    /// 该后端使用的 RPC 通道槽位（服务自报）。
    fn which(&self) -> usize;
    /// 单次 OP_OPEN：合并 exists+is_dir，减少一次跨地址空间往返。
    fn open_check(&self, abs: &str) -> Result<Stat, Errno>;
}

#[derive(Clone, Copy)]
pub struct Backend {
    /// 后端实现提供者。
    pub fs: fn() -> &'static dyn FileSystem,
    /// 服务后端额外能力（仅 /dev、/sys）。
    pub service: Option<fn() -> &'static dyn ServiceBackend>,
}

const BACKEND_SLOTS: usize = 5;

static BACKENDS: SpinLock<[Option<Backend>; BACKEND_SLOTS]> =
    SpinLock::new([None; BACKEND_SLOTS]);

fn slot(backend: FsBackend) -> usize {
    match backend {
        FsBackend::Redox => 0,
        FsBackend::Proc => 1,
        FsBackend::Dev => 2,
        FsBackend::Sys => 3,
        FsBackend::Snap => 4,
    }
}

/// 注册一个后端（启动期；重复注册覆盖——同一后端只能有一个实现）。
pub fn register(backend: FsBackend, entry: Backend) {
    BACKENDS.lock()[slot(backend)] = Some(entry);
}

/// 查表：未注册 → None。调用方必须映射为 ENODEV，不得回退。
pub fn backend_fs(backend: FsBackend) -> Option<&'static dyn FileSystem> {
    let entry = (*BACKENDS.lock())[slot(backend)]?;
    Some((entry.fs)())
}

/// 服务能力查表：非服务后端或未注册 → None。
pub fn service_backend(backend: FsBackend) -> Option<&'static dyn ServiceBackend> {
    let entry = (*BACKENDS.lock())[slot(backend)]?;
    Some((entry.service?)())
}

/// 内核内置后端注册（RedoxFS / ProcFS）。启动早期、服务起来之前调用。
pub fn init() {
    #[cfg(feature = "redoxfs")]
    register(
        FsBackend::Redox,
        Backend { fs: redox_backend, service: None },
    );
    register(
        FsBackend::Proc,
        Backend { fs: proc_backend, service: None },
    );
}

#[cfg(feature = "redoxfs")]
fn redox_backend() -> &'static dyn FileSystem {
    &crate::redoxfs_fs::RedoxFs
}

fn proc_backend() -> &'static dyn FileSystem {
    &crate::procfs::ProcFs
}
