// kernel/src/vfs/fs_driver.rs — 文件系统后端路由层
//
// 唯一的文件系统契约是 filesystem.rs 的 FileSystem trait；本模块提供：
//   1. FsBackend：静态多路复用器（no_std）。调用方通过其固有方法
//      （Errno 签名，POSIX 边界）访问；内部经 with_fs 路由到具体 FS。
//   2. ServiceFs：/dev 与 /sys 后端的一等 FileSystem 实现
//      （devmgr 共享内存 RPC 传输，协议见 service_fs.rs）。
//
// 分层关系：
//
//   syscall.rs
//       ↓
//   vfs.rs  (POSIX 语义：fd 表、路径解析、权限检查)
//       ↓
//   fs_driver.rs  ← 本模块：FsBackend 路由 + ServiceFs
//      ├─ RedoxFs   → persistent RedoxFS root
//      ├─ ProcFs    → synthetic /proc
//      └─ ServiceFs → /dev (devmgr) / /sys (sysmgr)
//
// 换文件系统只需修改 with_fs 的分支（见 docs/modules/filesystem.md §3）。

use crate::filesystem::{FileSystem, FsError};
use crate::inode::{Inode, InodeKind};
use crate::procfs::{is_service_proc, ProcFs};
use crate::service_fs as svc;
#[cfg(feature = "redoxfs")]
use crate::redoxfs_fs;
use crate::sync::SpinLock;
use crate::vfs::{Errno, Stat};
use alloc::collections::BTreeMap;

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
}

impl FsBackend {
    /// 根据已 resolve 的绝对路径自动选择后端。
    pub fn for_path(abs: &str) -> Self {
        if abs == "/State/security" || abs.starts_with("/State/security/") {
            // 安全审计（DAC 环）内核侧合成，不外迁。
            FsBackend::Proc
        } else if is_service_proc(abs) {
            // Phase P：/proc 与 /State/proc 数据面由 sysmgr 服务（svc:sys）。
            FsBackend::Sys
        } else if abs == "/dev" || abs.starts_with("/dev/") {
            FsBackend::Dev
        } else if abs == "/sys" || abs.starts_with("/sys/") {
            FsBackend::Sys
        } else {
            FsBackend::Redox
        }
    }

    /// 是否为只读后端。
    pub fn readonly(&self) -> bool {
        matches!(self, FsBackend::Proc | FsBackend::Dev | FsBackend::Sys)
    }

    /// 是否为服务转发后端（/dev→devmgr、/sys→sysmgr）。
    pub fn is_service(&self) -> bool {
        matches!(self, FsBackend::Dev | FsBackend::Sys)
    }

    /// 服务后端 open 检查：单次 OP_OPEN rpc 合并 exists+is_dir。
    /// 服务端 err=0 可打开 / err=1 不存在；is_dir 语义在响应位。
    pub fn svc_open_check(&self, abs: &str) -> Result<Stat, Errno> {
        match svc::rpc(self.svc_which(), svc::OP_OPEN, abs.as_bytes(), 0, &mut []) {
            Ok((st, _)) => {
                let mut uid = 0u32;
                let mut gid = 0u16;
                let mut mode = st.mode;
                apply_owner(self.svc_which(), abs, &mut uid, &mut gid, &mut mode);
                Ok(Stat {
                    ino: 0,
                    size: st.size,
                    is_dir: st.is_dir,
                    ctime: st.ctime,
                    mtime: st.mtime,
                    uid,
                    gid,
                    mode,
                })
            }
            Err(e) => Err(e),
        }
    }

    /// 调用 FileSystem trait 方法，分派到对应后端。
    pub fn with_fs<R, F: FnOnce(&dyn FileSystem) -> R>(&self, f: F) -> R {
        match self {
            FsBackend::Proc => f(&ProcFs),
            #[cfg(feature = "redoxfs")]
            FsBackend::Redox => f(&redoxfs_fs::RedoxFs),
            #[cfg(not(feature = "redoxfs"))]
            FsBackend::Redox => f(&ProcFs),
            FsBackend::Dev => f(&ServiceFs::DEV),
            FsBackend::Sys => f(&ServiceFs::SYS),
        }
    }

    /// Dev/Sys 的固定通道槽位（0=devmgr，1=sysmgr）。
    fn svc_which(&self) -> usize {
        match self {
            FsBackend::Dev => svc::SVC_DEV,
            FsBackend::Sys => svc::SVC_SYS,
            _ => usize::MAX,
        }
    }
}

// -----------------------------------------------------------------------
// ServiceFs 节点属主表：/dev /sys 节点的 uid/gid/mode 覆盖属性。
// stat（lookup / svc_open_check）时应用；chmod/chown 写此表（服务
// 端无持久属性存储）。默认 0:0 + 服务端返回 mode；表内 mode_set
// 才覆盖 mode。设备组位授权（0660 root:<group>）留待下一期——
// 数据结构本期就位。
// -----------------------------------------------------------------------
static SERVICE_OWNERS: SpinLock<BTreeMap<(usize, [u8; 48]), NodeOwner>> =
    SpinLock::new(BTreeMap::new());

#[derive(Clone, Copy)]
struct NodeOwner {
    uid: u32,
    gid: u16,
    mode: u16,
    mode_set: bool,
}

fn owner_slot(which: usize, path: &str) -> Option<(usize, [u8; 48])> {
    let b = path.as_bytes();
    if b.len() > 48 {
        return None;
    }
    let mut key = [0u8; 48];
    key[..b.len()].copy_from_slice(b);
    Some((which, key))
}

/// 将属主表覆盖应用到一次 stat 结果（uid/gid 总是覆盖，mode 仅在
/// 表内显式设置过时覆盖）。
fn apply_owner(which: usize, path: &str, uid: &mut u32, gid: &mut u16, mode: &mut u16) {
    let Some(key) = owner_slot(which, path) else {
        return;
    };
    if let Some(o) = SERVICE_OWNERS.lock().get(&key) {
        *uid = o.uid;
        *gid = o.gid;
        if o.mode_set {
            *mode = o.mode;
        }
    }
}

// -----------------------------------------------------------------------
// ServiceFs — /dev 与 /sys 后端（一等 FileSystem 实现）
//
// 通过 devmgr 共享内存通道把请求转发给 devmgr（SVC_DEV）或 sysmgr（SVC_SYS）。
// 只读：所有可变操作返回 ReadOnly（EROFS）；symlink/readlink/mkfifo/
// hardlink 保持 FileSystem trait 默认（InvalidArg → EINVAL），与既有
// 行为一致。readdir 与 readdir_typed 都输出 [dtype=8][name]\n 前缀格式
// （服务条目为设备文件 DT_REG，历史行为，两入口同体）。
// -----------------------------------------------------------------------
pub struct ServiceFs {
    which: usize,
}

impl ServiceFs {
    /// devmgr 通道（/dev）。
    pub const DEV: ServiceFs = ServiceFs { which: svc::SVC_DEV };
    /// sysmgr 通道（/sys）。
    pub const SYS: ServiceFs = ServiceFs { which: svc::SVC_SYS };
}

impl FileSystem for ServiceFs {
    fn readonly(&self) -> bool {
        true
    }

    fn exists(&self, path: &str) -> bool {
        svc::rpc(self.which, svc::OP_EXISTS, path.as_bytes(), 0, &mut []).is_ok()
    }

    fn lookup(&self, path: &str) -> Result<Inode, FsError> {
        match svc::rpc(self.which, svc::OP_STAT, path.as_bytes(), 0, &mut []) {
            Ok((st, _)) => {
                let mut uid = 0u32;
                let mut gid = 0u16;
                let mut mode = st.mode;
                apply_owner(self.which, path, &mut uid, &mut gid, &mut mode);
                Ok(Inode {
                    ino: 0,
                    kind: if st.is_dir {
                        InodeKind::Directory
                    } else {
                        InodeKind::File
                    },
                    size: st.size,
                    nlink: 1,
                    uid,
                    gid,
                    mode,
                    ctime: st.ctime,
                    mtime: st.mtime,
                })
            }
            Err(e) => Err(FsError::from(e)),
        }
    }

    fn is_dir(&self, path: &str) -> bool {
        svc::rpc(self.which, svc::OP_IS_DIR, path.as_bytes(), 0, &mut [])
            .map(|(st, _)| st.is_dir)
            .unwrap_or(false)
    }

    fn read_at(&self, path: &str, offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
        match svc::rpc(self.which, svc::OP_READ, path.as_bytes(), offset, buf) {
            Ok((_, n)) => Ok(n),
            Err(e) => Err(FsError::from(e)),
        }
    }

    fn write_at(&self, path: &str, _offset: u64, data: &[u8]) -> Result<usize, FsError> {
        // OP_WRITE:语义由服务端决定(/dev/null 丢弃、信息节点拒绝)。
        // 写数据不经通道,offset 字段携带逻辑长度供服务端确认。
        match svc::rpc(self.which, svc::OP_WRITE, path.as_bytes(), data.len() as u64, &mut []) {
            Ok(_) => Ok(data.len()),
            Err(e) => Err(FsError::from(e)),
        }
    }

    fn append(&self, path: &str, data: &[u8]) -> Result<usize, FsError> {
        self.write_at(path, 0, data)
    }

    fn truncate(&self, path: &str, _len: u64) -> Result<(), FsError> {
        // 设备/服务节点:O_TRUNC 为无操作(POSIX 设备语义)。
        match svc::rpc(self.which, svc::OP_WRITE, path.as_bytes(), 0, &mut []) {
            Ok(_) => Ok(()),
            Err(e) => Err(FsError::from(e)),
        }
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

    fn chmod(&self, path: &str, mode: u16) -> Result<(), FsError> {
        match owner_slot(self.which, path) {
            Some(key) => {
                let mut map = SERVICE_OWNERS.lock();
                let entry = map
                    .entry(key)
                    .or_insert(NodeOwner { uid: 0, gid: 0, mode: 0, mode_set: false });
                entry.mode = mode & 0o7777;
                entry.mode_set = true;
                Ok(())
            }
            None => Err(FsError::InvalidArg),
        }
    }

    fn set_times(&self, _path: &str, _atime: (u64, u32), _mtime: (u64, u32)) -> Result<(), FsError> {
        Err(FsError::ReadOnly)
    }

    fn chown(&self, path: &str, uid: u32, gid: u32) -> Result<(), FsError> {
        match owner_slot(self.which, path) {
            Some(key) => {
                let mut map = SERVICE_OWNERS.lock();
                let entry = map
                    .entry(key)
                    .or_insert(NodeOwner { uid: 0, gid: 0, mode: 0, mode_set: false });
                if uid != u32::MAX {
                    entry.uid = uid;
                }
                if gid != u32::MAX {
                    entry.gid = gid as u16;
                }
                Ok(())
            }
            None => Err(FsError::InvalidArg),
        }
    }

    fn readdir(&self, path: &str, start: usize, out: &mut [u8]) -> (usize, usize) {
        svc_readdir(self.which, path, start, out)
    }

    fn readdir_typed(&self, path: &str, start: usize, out: &mut [u8]) -> (usize, usize) {
        svc_readdir(self.which, path, start, out)
    }
}

/// 枚举服务目录：发 OP_READDIR rpc，把 "name\n" 列表转成
/// [dtype(1B)][name]\n 格式（dtype=8，DT_REG），跳过前 start 项。
fn svc_readdir(which: usize, path: &str, start: usize, out: &mut [u8]) -> (usize, usize) {
    let mut all = [0u8; svc::RSP_DATA_MAX];
    match svc::rpc(which, svc::OP_READDIR, path.as_bytes(), 0, &mut all) {
        Ok((_, n)) => {
            let mut written = 0usize;
            let mut count = 0usize;
            let mut skipped = 0usize;
            let mut i = 0usize;
            while i < n {
                let e_start = i;
                while i < n && all[i] != b'\n' {
                    i += 1;
                }
                let e_len = i - e_start;
                if e_len > 0 {
                    if skipped < start {
                        skipped += 1;
                    } else {
                        if written + e_len + 2 > out.len() {
                            break;
                        }
                        out[written] = 8; // DT_REG
                        written += 1;
                        out[written..written + e_len].copy_from_slice(&all[e_start..i]);
                        written += e_len;
                        out[written] = b'\n';
                        written += 1;
                        count += 1;
                    }
                }
                if i < n {
                    i += 1;
                }
            }
            (written, count)
        }
        Err(_) => (0, 0),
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
        ctime: inode.ctime,
        mtime: inode.mtime,
        uid: inode.uid,
        gid: inode.gid,
        // vfs Stat.mode 契约：纯权限位（类型由 is_dir 表达）。底层文件
        // 系统（redoxfs）的类型位编码在此剥离——vfs 与具体 FS 解耦。
        mode: inode.mode & 0o7777,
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
        FileSystem::lookup(self, abs).map(inode_to_stat).map_err(Errno::from)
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
}
