// kernel/src/vfs/fs_driver.rs — 文件系统后端路由层（V3：只查表）
//
// 唯一的文件系统契约是 filesystem.rs 的 FileSystem trait；本模块只提供
// FsBackend：按后端身份**查 vfs_mount 的注册表**并分派，不再直接引用
// 任何具体实现，更不引用用户态服务（devmgr/sysmgr）。
//
// 依赖方向固定为实现 → VFS：
//   * `vfs::mount::init()` 注册内核内置后端（RedoxFS/ProcFS）；
//   * `service_fs::init()` 注册 /dev、/sys（服务向下注册）。
//
//   syscall.rs
//       ↓
//   vfs.rs  (POSIX 语义：fd 表、路径解析、权限检查)
//       ↓
//   fs_driver.rs  ← 本模块：FsBackend 查表分派
//      ├─ RedoxFs   → persistent RedoxFS root
//      ├─ ProcFs    → synthetic /proc
//      └─ ServiceFs → /dev (devmgr) / /sys (sysmgr)，由服务注册

use crate::filesystem::{FileSystem, FsError};
use crate::inode::Inode;
use crate::vfs::{Errno, Stat};

// -----------------------------------------------------------------------
// FsBackend — 静态多路复用器（no_std，无堆分配）
//
// 每个 Fd 存储自己的 FsBackend 变体，VFS 通过 backend.xxx() 调用。
// -----------------------------------------------------------------------
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FsBackend {
    /// RedoxFS persistent root filesystem (all paths except `/State/proc`).
    Redox,
    /// 合成只读文件系统（挂载点 /State/proc，兼容别名 /proc）
    Proc,
    /// /dev：转发给 devmgr（设备管理器，共享通道 devmgr-io）
    Dev,
    /// /sys：转发给 sysmgr（系统服务管理器，共享通道 sysmgr-io）
    Sys,
    /// /State/snapshots：只读快照视图（路径内嵌 snap id）。
    Snap,
}

impl FsBackend {
    /// 根据已 resolve 的绝对路径选择后端。
    /// 唯一 owner 是 `vfs::mount`（挂载表）；本函数不再包含前缀 if/else 链。
    pub fn for_path(abs: &str) -> Self {
        crate::vfs::mount::resolve(abs).unwrap_or(FsBackend::Redox)
    }

    /// 是否为只读后端。
    pub fn readonly(&self) -> bool {
        matches!(self, FsBackend::Proc | FsBackend::Dev | FsBackend::Sys | FsBackend::Snap)
    }

    /// 是否为服务转发后端（/dev→devmgr、/sys→sysmgr）。
    pub fn is_service(&self) -> bool {
        matches!(self, FsBackend::Dev | FsBackend::Sys)
    }

    /// 服务后端 open 检查：单次 OP_OPEN rpc 合并 exists+is_dir。
    /// 能力由服务注册时一并提供；未注册（服务被摘除）→ ENODEV。
    pub fn svc_open_check(&self, abs: &str) -> Result<Stat, Errno> {
        let svc = crate::vfs::mount::service_backend(*self).ok_or(Errno::ENODEV)?;
        svc.open_check(abs)
    }

    /// 调用 FileSystem trait 方法：唯一分派点是 vfs_mount 的注册表。
    /// 后端未注册（内核模块未装载 / 服务被摘除）→ 显式 ENODEV，不回退。
    pub fn with_fs<R, F: FnOnce(&dyn FileSystem) -> R>(&self, f: F) -> R {
        match self {
            FsBackend::Snap => f(&SnapshotBackend),
            _ => match crate::vfs::mount::backend_fs(*self) {
                Some(fs) => f(fs),
                None => f(&AbsentBackend),
            },
        }
    }
}

const SNAP_PREFIX: &str = "/State/snapshots";

fn split_snap_path(path: &str) -> Option<(u64, &str)> {
    let rest = path.strip_prefix(SNAP_PREFIX)?;
    let rest = rest.strip_prefix('/')?;
    let (id_s, tail) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    if id_s.is_empty() {
        return None;
    }
    let id = id_s.parse::<u64>().ok()?;
    Some((id, if tail.is_empty() { "/" } else { tail }))
}

/// `/State/snapshots/<id>/...` 只读视图后端。
struct SnapshotBackend;

impl FileSystem for SnapshotBackend {
    fn exists(&self, path: &str) -> bool {
        if path == SNAP_PREFIX {
            return true;
        }
        let Some((id, rel)) = split_snap_path(path) else {
            return false;
        };
        #[cfg(feature = "redoxfs")]
        {
            crate::redoxfs_fs::snapshot_lookup(id, rel).is_ok()
        }
        #[cfg(not(feature = "redoxfs"))]
        {
            let _ = (id, rel);
            false
        }
    }

    fn lookup(&self, path: &str) -> Result<Inode, FsError> {
        if path == SNAP_PREFIX {
            return Ok(Inode::dir_default());
        }
        let (id, rel) = split_snap_path(path).ok_or(FsError::NotFound)?;
        #[cfg(feature = "redoxfs")]
        {
            crate::redoxfs_fs::snapshot_lookup(id, rel)
        }
        #[cfg(not(feature = "redoxfs"))]
        {
            let _ = (id, rel);
            Err(FsError::NoDevice)
        }
    }

    fn is_dir(&self, path: &str) -> bool {
        if path == SNAP_PREFIX {
            return true;
        }
        let Some((id, rel)) = split_snap_path(path) else {
            return false;
        };
        #[cfg(feature = "redoxfs")]
        {
            crate::redoxfs_fs::snapshot_is_dir(id, rel)
        }
        #[cfg(not(feature = "redoxfs"))]
        {
            let _ = (id, rel);
            false
        }
    }

    fn read_at(&self, path: &str, offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
        let (id, rel) = split_snap_path(path).ok_or(FsError::NotFound)?;
        #[cfg(feature = "redoxfs")]
        {
            crate::redoxfs_fs::snapshot_read(id, rel, offset, buf)
        }
        #[cfg(not(feature = "redoxfs"))]
        {
            let _ = (id, rel, offset, buf);
            Err(FsError::NoDevice)
        }
    }

    fn write_at(&self, _path: &str, _offset: u64, _data: &[u8]) -> Result<usize, FsError> {
        Err(FsError::ReadOnly)
    }

    fn append(&self, _path: &str, _data: &[u8]) -> Result<usize, FsError> {
        Err(FsError::ReadOnly)
    }

    fn truncate(&self, _path: &str, _len: u64) -> Result<(), FsError> {
        Err(FsError::ReadOnly)
    }

    fn create(&self, _path: &str, _mode: u32) -> Result<(), FsError> {
        Err(FsError::ReadOnly)
    }

    fn unlink(&self, _path: &str) -> Result<(), FsError> {
        Err(FsError::ReadOnly)
    }

    fn mkdir(&self, _path: &str) -> Result<(), FsError> {
        Err(FsError::ReadOnly)
    }

    fn rmdir(&self, _path: &str) -> Result<(), FsError> {
        Err(FsError::ReadOnly)
    }

    fn rename(&self, _old: &str, _new: &str) -> Result<(), FsError> {
        Err(FsError::ReadOnly)
    }

    fn chmod(&self, _path: &str, _mode: u16) -> Result<(), FsError> {
        Err(FsError::ReadOnly)
    }

    fn symlink(&self, _target: &str, _link: &str) -> Result<(), FsError> {
        Err(FsError::ReadOnly)
    }

    fn mkfifo(&self, _path: &str, _mode: u16) -> Result<(), FsError> {
        Err(FsError::ReadOnly)
    }

    fn hardlink(&self, _old: &str, _new: &str) -> Result<(), FsError> {
        Err(FsError::ReadOnly)
    }

    fn readdir(&self, path: &str, start: usize, out: &mut [u8]) -> (usize, usize) {
        if path == SNAP_PREFIX {
            let ids = crate::blkcache::snap_list();
            let mut written = 0usize;
            let mut emitted = 0usize;
            for id in ids.iter().skip(start) {
                let name = alloc::format!("{}\n", id);
                if written + name.len() > out.len() {
                    break;
                }
                out[written..written + name.len()].copy_from_slice(name.as_bytes());
                written += name.len();
                emitted += 1;
            }
            return (written, emitted);
        }
        let Some((id, rel)) = split_snap_path(path) else {
            return (0, 0);
        };
        #[cfg(feature = "redoxfs")]
        {
            crate::redoxfs_fs::snapshot_readdir(id, rel, start, out, false)
        }
        #[cfg(not(feature = "redoxfs"))]
        {
            let _ = (id, rel, start, out);
            (0, 0)
        }
    }

    fn readdir_typed(&self, path: &str, start: usize, out: &mut [u8]) -> (usize, usize) {
        if path == SNAP_PREFIX {
            let ids = crate::blkcache::snap_list();
            let mut written = 0usize;
            let mut emitted = 0usize;
            for id in ids.iter().skip(start) {
                let name = alloc::format!("{}", id);
                if written + name.len() + 10 > out.len() {
                    break;
                }
                out[written] = 4; // DT_DIR
                written += 1;
                out[written..written + 8].copy_from_slice(&id.to_le_bytes());
                written += 8;
                out[written..written + name.len()].copy_from_slice(name.as_bytes());
                written += name.len();
                out[written] = b'\n';
                written += 1;
                emitted += 1;
            }
            return (written, emitted);
        }
        let Some((id, rel)) = split_snap_path(path) else {
            return (0, 0);
        };
        #[cfg(feature = "redoxfs")]
        {
            crate::redoxfs_fs::snapshot_readdir(id, rel, start, out, true)
        }
        #[cfg(not(feature = "redoxfs"))]
        {
            let _ = (id, rel, start, out);
            (0, 0)
        }
    }
}

/// 后端缺席时的显式占位：所有操作返回 `ENODEV`。
///
/// 这不是"第二份实现/回退"——它只表达"该后端不存在"，与 syscall 层返回
/// ENOSYS 同级；任何真实操作都不会被它代替。
struct AbsentBackend;

impl FileSystem for AbsentBackend {
    fn exists(&self, _path: &str) -> bool {
        false
    }
    fn lookup(&self, _path: &str) -> Result<Inode, FsError> {
        Err(FsError::NoDevice)
    }
    fn read_at(&self, _path: &str, _offset: u64, _buf: &mut [u8]) -> Result<usize, FsError> {
        Err(FsError::NoDevice)
    }
    fn write_at(&self, _path: &str, _offset: u64, _data: &[u8]) -> Result<usize, FsError> {
        Err(FsError::NoDevice)
    }
    fn append(&self, _path: &str, _data: &[u8]) -> Result<usize, FsError> {
        Err(FsError::NoDevice)
    }
    fn truncate(&self, _path: &str, _len: u64) -> Result<(), FsError> {
        Err(FsError::NoDevice)
    }
    fn create(&self, _path: &str, _mode: u32) -> Result<(), FsError> {
        Err(FsError::NoDevice)
    }
    fn unlink(&self, _path: &str) -> Result<(), FsError> {
        Err(FsError::NoDevice)
    }
    fn mkdir(&self, _path: &str) -> Result<(), FsError> {
        Err(FsError::NoDevice)
    }
    fn rmdir(&self, _path: &str) -> Result<(), FsError> {
        Err(FsError::NoDevice)
    }
    fn rename(&self, _old: &str, _new: &str) -> Result<(), FsError> {
        Err(FsError::NoDevice)
    }
    fn chmod(&self, _path: &str, _mode: u16) -> Result<(), FsError> {
        Err(FsError::NoDevice)
    }
    fn readdir(&self, _path: &str, _start: usize, _out: &mut [u8]) -> (usize, usize) {
        (0, 0)
    }
}

// -----------------------------------------------------------------------
// FileSystem impl for FsBackend — 唯一路由层
//
// 每个方法经 with_fs 分派到对应后端；换文件系统只改 with_fs 的分支。
// -----------------------------------------------------------------------
impl FileSystem for FsBackend {
    fn exists(&self, path: &str) -> bool {
        self.with_fs(|fs| fs.exists(path))
    }

    fn lookup(&self, path: &str) -> Result<Inode, FsError> {
        self.with_fs(|fs| fs.lookup(path))
    }

    fn is_dir(&self, path: &str) -> bool {
        self.with_fs(|fs| fs.is_dir(path))
    }

    fn read_at(&self, path: &str, offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
        self.with_fs(|fs| fs.read_at(path, offset, buf))
    }

    fn write_at(&self, path: &str, offset: u64, data: &[u8]) -> Result<usize, FsError> {
        self.with_fs(|fs| fs.write_at(path, offset, data))
    }

    fn write_at_tracked(
        &self,
        path: &str,
        offset: u64,
        data: &[u8],
    ) -> Result<(usize, u64), FsError> {
        self.with_fs(|fs| fs.write_at_tracked(path, offset, data))
    }

    fn append_tracked(&self, path: &str, data: &[u8]) -> Result<(usize, u64, u64), FsError> {
        self.with_fs(|fs| fs.append_tracked(path, data))
    }

    fn append(&self, path: &str, data: &[u8]) -> Result<usize, FsError> {
        self.with_fs(|fs| fs.append(path, data))
    }

    fn truncate(&self, path: &str, len: u64) -> Result<(), FsError> {
        self.with_fs(|fs| fs.truncate(path, len))
    }

    fn create(&self, path: &str, mode: u32) -> Result<(), FsError> {
        self.with_fs(|fs| fs.create(path, mode))
    }

    fn unlink(&self, path: &str) -> Result<(), FsError> {
        self.with_fs(|fs| fs.unlink(path))
    }

    fn mkdir(&self, path: &str) -> Result<(), FsError> {
        self.with_fs(|fs| fs.mkdir(path))
    }

    fn rmdir(&self, path: &str) -> Result<(), FsError> {
        self.with_fs(|fs| fs.rmdir(path))
    }

    fn rename(&self, old: &str, new: &str) -> Result<(), FsError> {
        self.with_fs(|fs| fs.rename(old, new))
    }

    fn chmod(&self, path: &str, mode: u16) -> Result<(), FsError> {
        self.with_fs(|fs| fs.chmod(path, mode))
    }

    fn set_times(&self, path: &str, atime: (u64, u32), mtime: (u64, u32)) -> Result<(), FsError> {
        self.with_fs(|fs| fs.set_times(path, atime, mtime))
    }

    fn chown(&self, path: &str, uid: u32, gid: u32) -> Result<(), FsError> {
        self.with_fs(|fs| fs.chown(path, uid, gid))
    }

    fn symlink(&self, target: &str, link: &str) -> Result<(), FsError> {
        self.with_fs(|fs| fs.symlink(target, link))
    }

    fn readlink(&self, path: &str, out: &mut [u8]) -> Result<usize, FsError> {
        self.with_fs(|fs| fs.readlink(path, out))
    }

    fn mkfifo(&self, path: &str, mode: u16) -> Result<(), FsError> {
        self.with_fs(|fs| fs.mkfifo(path, mode))
    }

    fn hardlink(&self, old: &str, new: &str) -> Result<(), FsError> {
        self.with_fs(|fs| fs.hardlink(old, new))
    }

    fn readdir(&self, path: &str, start: usize, out: &mut [u8]) -> (usize, usize) {
        self.with_fs(|fs| fs.readdir(path, start, out))
    }

    fn readdir_typed(&self, path: &str, start: usize, out: &mut [u8]) -> (usize, usize) {
        self.with_fs(|fs| fs.readdir_typed(path, start, out))
    }

    fn resize(&self, new_size: u64) -> Result<(), FsError> {
        self.with_fs(|fs| fs.resize(new_size))
    }

    fn read_at_node_id(&self, node: u64, offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
        self.with_fs(|fs| fs.read_at_node_id(node, offset, buf))
    }

    fn write_at_node_id(&self, node: u64, offset: u64, data: &[u8]) -> Result<usize, FsError> {
        self.with_fs(|fs| fs.write_at_node_id(node, offset, data))
    }

    fn resolve_node_id(&self, path: &str) -> u64 {
        self.with_fs(|fs| fs.resolve_node_id(path))
    }

    fn open_node(&self, node: u64) {
        self.with_fs(|fs| fs.open_node(node))
    }

    fn close_node(&self, node: u64) {
        self.with_fs(|fs| fs.close_node(node))
    }
}

// -----------------------------------------------------------------------
// FsBackend 固有方法门面（Errno 签名）— 调用方的唯一调用面
//
// 每个方法一行委托到 FileSystem trait，并把 FsError 统一映射为 Errno
//（FsError→Errno 的唯一消费点）。委托必须用 FileSystem::xxx(self, ...)
// 全限定调用——self.xxx(...) 会递归回门面自身。
// -----------------------------------------------------------------------
fn inode_to_stat(inode: Inode) -> Stat {
    Stat {
        ino: inode.ino,
        size: inode.size,
        is_dir: inode.is_dir(),
        kind: inode.kind,
        nlink: inode.nlink,
        // dev/rdev 由后端门面补（见 FsBackend::stat）。
        dev: 0,
        rdev: 0,
        ctime: inode.ctime,
        mtime: inode.mtime,
        uid: inode.uid,
        gid: inode.gid,
        // vfs Stat.mode 契约：纯权限位（类型由 kind 表达）。底层文件
        // 系统（redoxfs）的类型位编码在此剥离——vfs 与具体 FS 解耦。
        mode: inode.mode & 0o7777,
    }
}

impl FsBackend {
    /// 挂载实例 id：根卷=1，数据卷按磁盘号递增，伪挂载各占一个。
    pub fn dev_id(&self, abs: &str) -> u32 {
        match self {
            FsBackend::Redox => crate::volumes::route(abs)
                .map(|(disk, _, _)| 1 + disk as u32)
                .unwrap_or(1),
            FsBackend::Proc => 0x100,
            FsBackend::Dev => 0x101,
            FsBackend::Sys => 0x102,
            FsBackend::Snap => 0x103,
        }
    }
}

impl FsBackend {
    pub fn exists(&self, abs: &str) -> bool {
        FileSystem::exists(self, abs)
    }

    /// 单次路径解析,返回完整 inode 元数据(供 open 等调用方复用,
    /// 避免对同一路径反复 resolve)。
    pub fn lookup(&self, abs: &str) -> Result<crate::inode::Inode, Errno> {
        FileSystem::lookup(self, abs).map_err(Errno::from)
    }

    pub fn stat(&self, abs: &str) -> Result<Stat, Errno> {
        FileSystem::lookup(self, abs)
            .map(|inode| {
                let mut st = inode_to_stat(inode);
                st.dev = self.dev_id(abs);
                st
            })
            .map_err(Errno::from)
    }

    /// 不跟随最后一段符号链接的 stat（lstat / AT_SYMLINK_NOFOLLOW）。
    pub fn lstat(&self, abs: &str) -> Result<Stat, Errno> {
        self.lookup_no_follow(abs).map(|inode| {
            let mut st = inode_to_stat(inode);
            st.dev = self.dev_id(abs);
            st
        })
    }

    /// 不跟随末段符号链接的 lookup（lstat/O_NOFOLLOW 用）。
    pub fn lookup_no_follow(&self, abs: &str) -> Result<Inode, Errno> {
        match self {
            #[cfg(feature = "redoxfs")]
            FsBackend::Redox => crate::redoxfs_fs::lookup_no_follow_path(abs)
                .map_err(Errno::from),
            _ => FileSystem::lookup_no_follow(self, abs).map_err(Errno::from),
        }
    }

    /// 按 open-file node id 取元数据（unlink 后的 fstat）。不支持的 FS 回退。
    pub fn stat_node_id(&self, abs: &str, node: u64) -> Result<Stat, Errno> {
        let inode = match self {
            #[cfg(feature = "redoxfs")]
            FsBackend::Redox => crate::redoxfs_fs::stat_node_id_path(node)
                .map_err(Errno::from)?,
            _ => FileSystem::stat_node_id(self, node).map_err(Errno::from)?,
        };
        let mut st = inode_to_stat(inode);
        st.dev = self.dev_id(abs);
        Ok(st)
    }

    pub fn read_at(&self, abs: &str, offset: u64, buf: &mut [u8]) -> Result<usize, Errno> {
        FileSystem::read_at(self, abs, offset, buf).map_err(Errno::from)
    }

    pub fn write_at(&self, abs: &str, offset: u64, data: &[u8]) -> Result<(), Errno> {
        FileSystem::write_at(self, abs, offset, data)
            .map(|_| ())
            .map_err(Errno::from)
    }

    /// 写并带回节点 id（避免调用方再开一个只做 resolve 的事务）。
    pub fn write_at_tracked(
        &self,
        abs: &str,
        offset: u64,
        data: &[u8],
    ) -> Result<(usize, u64), Errno> {
        FileSystem::write_at_tracked(self, abs, offset, data).map_err(Errno::from)
    }

    pub fn append_tracked(&self, abs: &str, data: &[u8]) -> Result<(usize, u64, u64), Errno> {
        FileSystem::append_tracked(self, abs, data).map_err(Errno::from)
    }

    pub fn append(&self, abs: &str, data: &[u8]) -> Result<(), Errno> {
        FileSystem::append(self, abs, data)
            .map(|_| ())
            .map_err(Errno::from)
    }

    pub fn truncate(&self, abs: &str, len: u64) -> Result<(), Errno> {
        FileSystem::truncate(self, abs, len).map_err(Errno::from)
    }

    /// 创建文件。mode = 权限位(已应用 umask);不带权限位的 FS 忽略。
    pub fn create(&self, abs: &str, mode: u32) -> Result<(), Errno> {
        FileSystem::create(self, abs, mode).map_err(Errno::from)
    }

    pub fn unlink(&self, abs: &str) -> Result<(), Errno> {
        FileSystem::unlink(self, abs).map_err(Errno::from)
    }

    pub fn mkdir(&self, abs: &str) -> Result<(), Errno> {
        FileSystem::mkdir(self, abs).map_err(Errno::from)
    }

    pub fn rmdir(&self, abs: &str) -> Result<(), Errno> {
        FileSystem::rmdir(self, abs).map_err(Errno::from)
    }

    pub fn rename(&self, old: &str, new: &str) -> Result<(), Errno> {
        FileSystem::rename(self, old, new).map_err(Errno::from)
    }

    pub fn chmod(&self, abs: &str, mode: u16) -> Result<(), Errno> {
        FileSystem::chmod(self, abs, mode).map_err(Errno::from)
    }

    pub fn set_times(&self, abs: &str, atime: (u64, u32), mtime: (u64, u32)) -> Result<(), Errno> {
        FileSystem::set_times(self, abs, atime, mtime).map_err(Errno::from)
    }

    pub fn chown(&self, abs: &str, uid: u32, gid: u32) -> Result<(), Errno> {
        FileSystem::chown(self, abs, uid, gid).map_err(Errno::from)
    }

    pub fn symlink(&self, target: &str, link: &str) -> Result<(), Errno> {
        FileSystem::symlink(self, target, link).map_err(Errno::from)
    }

    pub fn readlink(&self, abs: &str, out: &mut [u8]) -> Result<usize, Errno> {
        FileSystem::readlink(self, abs, out).map_err(Errno::from)
    }

    pub fn mkfifo(&self, abs: &str, mode: u16) -> Result<(), Errno> {
        FileSystem::mkfifo(self, abs, mode).map_err(Errno::from)
    }

    pub fn hardlink(&self, old: &str, new: &str) -> Result<(), Errno> {
        FileSystem::hardlink(self, old, new).map_err(Errno::from)
    }

    pub fn readdir(&self, abs: &str, start: usize, out: &mut [u8]) -> (usize, usize) {
        FileSystem::readdir(self, abs, start, out)
    }

    pub fn readdir_typed(&self, abs: &str, start: usize, out: &mut [u8]) -> (usize, usize) {
        FileSystem::readdir_typed(self, abs, start, out)
    }

    pub fn is_dir(&self, abs: &str) -> bool {
        FileSystem::is_dir(self, abs)
    }

    pub fn resize(&self, new_size: u64) -> Result<(), Errno> {
        FileSystem::resize(self, new_size).map_err(Errno::from)
    }

    /// node-id 直读直写（mmap 文件映射 / 共享帧写回用）。node id 由 fd 表
    /// 在 open 时缓存（vfs_fd）；仅 RedoxFS 支持非零 node id。
    pub fn read_at_node_id(&self, node: u64, offset: u64, buf: &mut [u8]) -> Result<usize, Errno> {
        FileSystem::read_at_node_id(self, node, offset, buf).map_err(Errno::from)
    }

    pub fn write_at_node_id(&self, node: u64, offset: u64, data: &[u8]) -> Result<usize, Errno> {
        FileSystem::write_at_node_id(self, node, offset, data).map_err(Errno::from)
    }

    pub fn resolve_node_id(&self, abs: &str) -> u64 {
        FileSystem::resolve_node_id(self, abs)
    }

    /// Open-file 身份登记/释放（见 `FileSystem::open_node`）。
    pub fn open_node(&self, node: u64) {
        FileSystem::open_node(self, node)
    }
    pub fn close_node(&self, node: u64) {
        FileSystem::close_node(self, node)
    }
}
