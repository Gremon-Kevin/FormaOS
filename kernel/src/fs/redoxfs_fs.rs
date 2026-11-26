//! RedoxFS to FormaOS VFS adapter.

#![cfg(feature = "redoxfs")]

use crate::filesystem::{FileSystem as VfsFileSystem, FsError};
use crate::inode::{Inode as VfsInode, InodeKind};
use crate::redoxfs_disk::FormaDisk;
use crate::sync::SpinLock;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};
use redoxfs::{Disk, FileSystem as RedoxFileSystem, Node, TreeData, TreePtr};
use syscall::error::{Error as SysError, Result as SysResult, EIO};

/// Superblock lock (P3/P4): guards the mounted RedoxFileSystem object and
/// its transaction entry.  redoxfs 0.9 exposes `&mut FileSystem` APIs only,
/// so every operation serialises here — per-inode parallelism is a P4 item
/// that depends on replacing this crate or an upstream change, not on a
/// fork of the vendored third-party code.  Our own metadata (page cache) is
/// already striped above and does not contend on this lock.
static REDOX: SpinLock<Option<RedoxFileSystem<FormaDisk>>> = SpinLock::new(None);

const FILE_CACHE_PAGE: usize = 4096;
/// 页缓存槽数。每个槽 ~4.25 KiB（4 KiB 数据 + 元数据），2048 槽 ≈ 8.7 MiB。
///
/// 512 槽（2 MiB 驻留文件数据）只够一个中型动态链接程序的工作集：
/// 现代应用（Rust 二进制 2-4 MiB + 若干库 + 配置文件）一跑就把整张表冲掉，
/// 表现为「第二次读同一个文件仍然走盘」。2048 槽 ≈ 8 MiB 驻留数据，
/// 与 32 MiB 的块缓存形成「文件页 → 磁盘块」两级，比例也合理。
const FILE_CACHE_ENTRIES: usize = 2048;
const FILE_CACHE_PATH: usize = 128;
/// 单文件长度上限(字节):ftruncate 的长度是用户可控的,不得据此在
/// 内核堆上分配任意大的缓冲,也不该让一次 ftruncate 把整卷写满。
pub const MAX_FILE_LEN: u64 = 1024 * 1024 * 1024;
/// Window for batched read-ahead: one redoxfs transaction fills 32 page slots
/// (one record), because every tx deep-clones the allocator (~10 ms in QEMU).
///
/// 256 KiB = 64 页 = 两条记录。顺序读（ELF/dynlinker、`cat`、编译器读头文件）
/// 每 256 KiB 才付一次事务开销；窗口本身是静态缓冲，不占内核栈。
const FILE_CACHE_WIN: usize = 256 * 1024;
static FILE_CACHE_WIN_BUF: SpinLock<[u8; FILE_CACHE_WIN]> = SpinLock::new([0u8; FILE_CACHE_WIN]);

/// Open-addressing hash table slot. Each slot is keyed by (path_hash XOR page).
/// Collisions are resolved by overwrite — the latest access wins (pseudo-LRU).
struct CachedFilePage {
    /// 0 = empty slot
    path_hash: u64,
    path_len: u8,
    path: [u8; FILE_CACHE_PATH],
    page: u64,
    len: u16,
    /// Backing RedoxFS node id (TreePtr id) stamped at fill time. Data
    /// invalidation matches on this so hardlink aliases of the same inode
    /// are all covered. 0 = unknown.
    node: u64,
    data: [u8; FILE_CACHE_PAGE],
}

impl CachedFilePage {
    const fn empty() -> Self {
        CachedFilePage {
            path_hash: 0,
            path_len: 0,
            path: [0u8; FILE_CACHE_PATH],
            page: 0,
            len: 0,
            node: 0,
            data: [0u8; FILE_CACHE_PAGE],
        }
    }
}

// Static hash table — avoids runtime heap allocation for the cache structure.
// Each entry is ~4.3 KiB; FILE_CACHE_ENTRIES slots ≈ 8.7 MiB of BSS (2048 slots).
//
// P3/P4: the cache lock is striped (FILE_CACHE_SHARDS independent tables,
// one lock each) so concurrent readers of different files never contend.
// The RedoxFS backing store itself still serialises on `REDOX` (sb lock):
// redoxfs 0.9 transactions take `&mut FileSystem`, so true per-inode
// parallelism is blocked by the third-party crate's single-owner model �?// the P4 landing point is a native FS or an upstream redoxfs change, not a
// fork of the vendored crate.
const FILE_CACHE_SHARDS: usize = 16;
const FILE_CACHE_SHARD_ENTRIES: usize = FILE_CACHE_ENTRIES / FILE_CACHE_SHARDS;
static FILE_CACHE: [SpinLock<[CachedFilePage; FILE_CACHE_SHARD_ENTRIES]>; FILE_CACHE_SHARDS] =
    [const { SpinLock::new([const { CachedFilePage::empty() }; FILE_CACHE_SHARD_ENTRIES]) };
        FILE_CACHE_SHARDS];

/// Resolve a cache slot index into (shard lock, offset within the shard).
#[inline]
fn cache_shard(
    slot: usize,
) -> (
    &'static SpinLock<[CachedFilePage; FILE_CACHE_SHARD_ENTRIES]>,
    usize,
) {
    (
        &FILE_CACHE[slot / FILE_CACHE_SHARD_ENTRIES],
        slot % FILE_CACHE_SHARD_ENTRIES,
    )
}

fn file_hash(path: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in path.as_bytes() {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x1000_0000_01b3);
    }
    hash
}

// ---- inode/stat 缓存 --------------------------------------------------
// lookup() �?ls/stat/open 的热路径:每次都是完整 redoxfs htree 走查
// (一笔事�?~5ms)。写操作�?FS_GEN 加一,缓存随即整体失效——保守但
// 正确(数据或元数据一变就重新解析)。仅缓存成功结果�?�?6 字节路径�?
const INODE_CACHE_PATH: usize = 96;
/// inode/stat 缓存槽数。每槽 ~120 B，2048 槽 ≈ 250 KiB。
/// `ls -R`、构建系统的「stat 一万个文件」这类现代负载下，512 槽会被冲光，
/// 每次未命中都是一次完整 htree 走查（QEMU 下 ~5 ms）。
const INODE_CACHE_ENTRIES: usize = 2048;

#[derive(Clone, Copy)]
struct CachedInode {
    hash: u64,
    len: u8,
    path: [u8; INODE_CACHE_PATH],
    inode: Option<VfsInode>,
    gen: u64,
}

impl CachedInode {
    const fn empty() -> Self {
        CachedInode {
            hash: 0,
            len: 0,
            path: [0u8; INODE_CACHE_PATH],
            inode: None,
            gen: 0,
        }
    }
}

static INODE_CACHE: [SpinLock<CachedInode>; INODE_CACHE_ENTRIES] =
    [const { SpinLock::new(CachedInode::empty()) }; INODE_CACHE_ENTRIES];
static FS_GEN: AtomicU64 = AtomicU64::new(1);
/// 节点数据缓存世代:只在"节点号↔路径绑定/生命周期"变化的操�?�?�?
/// 改名/链接)时递增。数据写�?node 精确失效(invalidate_file_cache_node),
/// 不必换代——否则每次写盘都会把整张文件数据缓存打掉�?
static NODE_GEN: AtomicU64 = AtomicU64::new(1);

/// 任何会改�?inode 数据/元数据的操作都要调用(全局失效)�?
fn bump_fs_gen() {
    FS_GEN.fetch_add(1, Ordering::Release);
}

/// 节点号可能被回收/重新绑定:文件数据缓存按世代失效�?
fn bump_node_gen() {
    NODE_GEN.fetch_add(1, Ordering::Release);
}

fn inode_cache_get(hash: u64, path: &str, gen: u64) -> Option<VfsInode> {
    let slot = (hash as usize) % INODE_CACHE_ENTRIES;
    let guard = INODE_CACHE[slot].lock();
    let e = &*guard;
    if e.gen == gen
        && e.hash == hash
        && e.len as usize == path.len()
        && &e.path[..e.len as usize] == path.as_bytes()
    {
        e.inode
    } else {
        None
    }
}

fn inode_cache_put(hash: u64, path: &str, gen: u64, inode: VfsInode) {
    let slot = (hash as usize) % INODE_CACHE_ENTRIES;
    let mut guard = INODE_CACHE[slot].lock();
    let e = &mut *guard;
    e.hash = hash;
    e.len = path.len() as u8;
    e.path[..path.len()].copy_from_slice(path.as_bytes());
    e.inode = Some(inode);
    e.gen = gen;
}

/// Slot index for a (path_hash, page) pair in the open-addressing table.
#[inline]
fn cache_slot(path_hash: u64, page: u64) -> usize {
    ((path_hash ^ page.wrapping_mul(0x9e37_79b9_7f4a_7c15)) as usize) % FILE_CACHE_ENTRIES
}

/// Invalidate every cached page of one inode (all path aliases of a
/// hardlinked file). Called from data-mutating ops; the write tx has the
/// resolved node at hand, so this is exact and cheap (O(entries) scan).
fn invalidate_file_cache_node(node: u64) {
    if node == 0 {
        return;
    }
    // Striped: take each shard lock in turn; never hold more than one.
    for shard in FILE_CACHE.iter() {
        for slot in shard.lock().iter_mut() {
            if slot.node == node {
                slot.path_hash = 0;
            }
        }
    }
}

/// Invalidate cached pages keyed by one exact path. Called from name-mapping
/// ops (unlink/rename): the inode's data is unchanged (hardlink aliases stay
/// valid), only the path -> content binding changed.
fn invalidate_file_cache_path(path: &str) {
    let path_bytes = path.as_bytes();
    if path_bytes.len() > FILE_CACHE_PATH {
        return;
    }
    let hash = file_hash(path);
    let len = path_bytes.len();
    for shard in FILE_CACHE.iter() {
        for slot in shard.lock().iter_mut() {
            if slot.path_hash == hash
                && slot.path_len as usize == len
                && slot.path[..len] == path_bytes[..len]
            {
                slot.path_hash = 0;
            }
        }
    }
}

fn fs_error(err: SysError) -> FsError {
    // 按 errno 保真映射（旧实现一律 `FsError::Io` → 用户态只看到 EIO）。
    //
    // 这不是洁癖：现场就踩过——`symtest` 在持久化镜像上重复创建已存在的
    // 路径，EEXIST 被报成 EIO，看起来像"文件系统不支持符号链接"，
    // 白查了一轮。只映射 redox_syscall 里确实导出的常量，其余保守回退 EIO。
    use syscall::error::{EEXIST, EINVAL, EISDIR, ENOENT, ENOSPC, ENOTDIR, ENOTEMPTY};
    match err.errno {
        EEXIST => FsError::Exists,
        ENOENT => FsError::NotFound,
        ENOTDIR => FsError::NotDir,
        EISDIR => FsError::IsDir,
        ENOSPC => FsError::NoSpace,
        ENOTEMPTY => FsError::NotEmpty,
        EINVAL => FsError::InvalidArg,
        _ => FsError::Io,
    }
}

fn sys_error(err: FsError) -> SysError {
    use syscall::error::{EEXIST, EINVAL, EISDIR, ENOENT, ENOSPC, ENOTDIR, ENOTEMPTY};
    let e = match err {
        FsError::NotFound => ENOENT,
        FsError::NotDir => ENOTDIR,
        FsError::IsDir => EISDIR,
        FsError::Exists => EEXIST,
        FsError::NoSpace => ENOSPC,
        FsError::NotEmpty => ENOTEMPTY,
        FsError::InvalidArg => EINVAL,
        _ => EIO,
    };
    SysError::new(e)
}

fn components(path: &str) -> impl Iterator<Item = &str> {
    path.split('/')
        .filter(|part| !part.is_empty() && *part != ".")
}

fn parent_and_name(path: &str) -> Option<(&str, &str)> {
    let trimmed = path.trim_end_matches('/');
    let split = trimmed.rfind('/')?;
    let name = &trimmed[split + 1..];
    if name.is_empty() {
        return None;
    }
    Some((if split == 0 { "/" } else { &trimmed[..split] }, name))
}

/// 路径规范化(消解 "."/".."、拼成绝对路径)。
/// **超长必须报错,不得静默截断**:截断后的路径会指向另一个文件
/// (或根本不存在),调用方会以为操作成功。
fn normalize_path<'a>(
    path: &str,
    buf: &'a mut [u8; crate::vfs::MAX_PATH],
) -> Result<&'a str, FsError> {
    let max = crate::vfs::MAX_PATH;
    let mut len = 1usize;
    buf[0] = b'/';
    for part in path.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            // walk back to the previous '/'
            if len > 1 {
                let slice = &buf[..len - 1];
                if let Some(pos) = slice.iter().rposition(|&b| b == b'/') {
                    len = pos + 1;
                }
            }
            continue;
        }
        let bytes = part.as_bytes();
        // 需要 len + 分隔符 + bytes.len() <= max(超出即 ENAMETOOLONG)
        let sep = usize::from(len > 1);
        if len + sep + bytes.len() > max {
            return Err(FsError::NameTooLong);
        }
        if len > 1 {
            buf[len] = b'/';
            len += 1;
        }
        buf[len..len + bytes.len()].copy_from_slice(bytes);
        len += bytes.len();
    }
    core::str::from_utf8(&buf[..len]).map_err(|_| FsError::InvalidArg)
}

fn resolve_once(
    tx: &mut redoxfs::Transaction<'_, FormaDisk>,
    path: &str,
) -> SysResult<TreeData<Node>> {
    let mut node = tx.read_tree(TreePtr::<Node>::root())?;
    for part in components(path) {
        if !node.data().is_dir() {
            return Err(sys_error(FsError::NotDir));
        }
        node = find_child(tx, node.ptr(), part)?;
    }
    Ok(node)
}

fn resolve(tx: &mut redoxfs::Transaction<'_, FormaDisk>, path: &str) -> SysResult<TreeData<Node>> {
    // The image uses relative symlinks so all uutils command names can share
    // one coreutils binary. Follow them at the filesystem boundary, before
    // ELF loading or ordinary file operations inspect the node contents.
    // Use two stack buffers and ping-pong between them to avoid heap allocation.
    let mut bufs = [[0u8; crate::vfs::MAX_PATH]; 2];
    let mut which = 0usize;
    let current_len_init = normalize_path(path, &mut bufs[which])
        .map_err(sys_error)?
        .len();
    let mut current_len = current_len_init;
    for _ in 0..16 {
        let current_str =
            core::str::from_utf8(&bufs[which][..current_len]).map_err(|_| sys_error(FsError::Io))?;
        let node = resolve_once(tx, current_str)?;
        if !node.data().is_symlink() {
            return Ok(node);
        }
        let size = node.data().size() as usize;
        if size == 0 || size > crate::vfs::MAX_PATH {
            return Err(sys_error(FsError::Io));
        }
        let mut target_buf = [0u8; crate::vfs::MAX_PATH];
        let read = tx.read_node(node.ptr(), 0, &mut target_buf[..size], 0, 0)?;
        if read != size {
            return Err(sys_error(FsError::Io));
        }
        let target =
            core::str::from_utf8(&target_buf[..size]).map_err(|_| sys_error(FsError::InvalidArg))?;
        let next = which ^ 1;
        if target.starts_with('/') {
            let s = normalize_path(target, &mut bufs[next]).map_err(sys_error)?;
            current_len = s.len();
        } else {
            // relative symlink: join with parent of current
            let parent_end = bufs[which][..current_len]
                .iter()
                .rposition(|&b| b == b'/')
                .unwrap_or(0);
            let parent_len = if parent_end == 0 { 1 } else { parent_end };
            // Build joined path into a temp buf, then normalize into bufs[next]
            let mut join_buf = [0u8; crate::vfs::MAX_PATH];
            let mut jlen = parent_len;
            join_buf[..jlen].copy_from_slice(&bufs[which][..parent_len]);
            if jlen > 1 && join_buf[jlen - 1] != b'/' {
                join_buf[jlen] = b'/';
                jlen += 1;
            }
            let copy = target.len().min(crate::vfs::MAX_PATH - jlen);
            join_buf[jlen..jlen + copy].copy_from_slice(&target.as_bytes()[..copy]);
            jlen += copy;
            let joined =
                core::str::from_utf8(&join_buf[..jlen]).map_err(|_| sys_error(FsError::Io))?;
            let s = normalize_path(joined, &mut bufs[next]).map_err(sys_error)?;
            current_len = s.len();
        }
        which = next;
    }
    Err(sys_error(FsError::Io))
}

/// The image configuration declares a case-insensitive namespace. RedoxFS
/// itself stores names verbatim, so retain the exact lookup fast path and
/// only enumerate a directory when the caller used different ASCII casing.
fn find_child(
    tx: &mut redoxfs::Transaction<'_, FormaDisk>,
    parent: TreePtr<Node>,
    name: &str,
) -> SysResult<TreeData<Node>> {
    match tx.find_node(parent, name) {
        Ok(node) => return Ok(node),
        Err(exact_error) => {
            let mut children = Vec::new();
            tx.child_nodes(parent, &mut children)?;
            for entry in children {
                if let Some(entry_name) = entry.name() {
                    if entry_name.eq_ignore_ascii_case(name) {
                        return tx.find_node(parent, entry_name);
                    }
                }
            }
            return Err(exact_error);
        }
    }
}

fn with_fs<R>(
    f: impl FnOnce(&mut RedoxFileSystem<FormaDisk>) -> Result<R, FsError>,
) -> Result<R, FsError> {
    let mut guard = REDOX.lock();
    f(guard.as_mut().ok_or(FsError::Io)?)
}

/// Uncached read that also reports the resolved node id, so the page-cache
/// fill can stamp entries for exact node-id invalidation later.
fn read_at_uncached_with_node(
    path: &str,
    offset: u64,
    buf: &mut [u8],
) -> Result<(u64, usize), FsError> {
    if buf.is_empty() {
        return Ok((0, 0));
    }
    // 必须走 with_fs_at（卷路由）：数据卷路径（/Volumes/<name>/…）的缓存
    // 未命中回填若用 with_fs（根实例），会在根 FS 里解析卷内路径 → 读空/
    // 读到错误节点（多命名空间数据卷实测：写进卷、读回 0）。
    with_fs_at(path, |fs, rel| {
        fs.tx(|tx| {
            let node = resolve(tx, rel)?;
            if node.data().is_dir() {
                return Err(sys_error(FsError::IsDir));
            }
            if offset >= node.data().size() {
                return Ok((node.id() as u64, 0));
            }
            let n = tx.read_node(node.ptr(), offset, buf, 0, 0)?;
            Ok((node.id() as u64, n))
        })
        .map_err(fs_error)
    })
}

fn read_at_uncached(path: &str, offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
    read_at_uncached_with_node(path, offset, buf).map(|(_, n)| n)
}

/// Read directly by TreePtr id, bypassing path resolution entirely.
/// Returns `None` if the id is 0 (uncached) so callers fall back to path lookup.
pub fn read_at_by_node_id(
    node_id: u64,
    offset: u64,
    buf: &mut [u8],
) -> Option<Result<usize, FsError>> {
    if let Some((disk, node)) = decode_volume_node_id(node_id) {
        if buf.is_empty() {
            return Some(Ok(0));
        }
        return Some(with_volume_fs(disk, |fs, _root| {
            fs.tx(|tx| {
                tx.read_node(TreePtr::<Node>::new(node as u32), offset, buf, 0, 0)
            })
            .map_err(fs_error)
        }));
    }
    if node_id == 0 {
        return None;
    }
    if buf.is_empty() {
        return Some(Ok(0));
    }
    Some(read_at_node_cached(node_id, offset, buf))
}

/// Write directly by TreePtr id, bypassing path resolution entirely.
/// Returns `None` if the id is 0 (uncached) so callers fall back to path lookup.
/// second-boot-corruption 取证门：write_at_by_node_id 执行期间置 1，
/// FormaDisk::write_at 据此捕获本事务 sync 写出的块（block# + 前 8 字节）。
/// 解码飞行环对比 PID 0（boot.log，安全）vs PID 1（.bootready，破坏）的块内容，
/// 判定破坏发生在 read 时（sync 准备出垃圾块）还是 write 时（DMA 写错）。
pub(crate) static TRACE_WANID: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);
/// second-boot-corruption 取证：mount 期间置 1，FormaDisk::read_at 据此捕获
/// mount 读到的块（header 副本 #、root 指针目标块前 8 字节），用来判定
/// 第二次启动选了哪个 header 副本、root 指向的块是否被清零。
pub(crate) static TRACE_MOUNT: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);

pub fn write_at_by_node_id(
    node_id: u64,
    offset: u64,
    data: &[u8],
) -> Option<Result<usize, FsError>> {
    if let Some((disk, node)) = decode_volume_node_id(node_id) {
        return Some(with_volume_fs(disk, |fs, _root| {
            fs.tx(|tx| {
                tx.write_node(TreePtr::<Node>::new(node as u32), offset, data, 0, 0)
            })
            .map_err(fs_error)
        }));
    }
    if node_id == 0 {
        return None;
    }
    let pid = crate::sched::current_pid() as u64;
    crate::flight::trace(50, (pid << 32) | node_id);
    crate::flight::trace(51, data.len() as u64);
    crate::flight::trace(52, crate::flight::first8(data));
    TRACE_WANID.store(1, core::sync::atomic::Ordering::Relaxed);
    invalidate_file_cache_node(node_id);
    let ptr = TreePtr::<Node>::new(node_id as u32);
    let r = with_fs(|fs| {
        fs.tx(|tx| tx.write_node(ptr, offset, data, 0, 0))
            .map_err(fs_error)
    });
    TRACE_WANID.store(0, core::sync::atomic::Ordering::Relaxed);
    Some(r)
}

/// 数据卷节点号必须带卷身份：卷内 FS 的 TreePtr id 与根 FS 是**两个独立
/// 编号空间**，直接缓存 `node.id()` 会跨卷读错文件。高位置 1 作为标签，
/// bit62..32 存盘号，低 32 位存卷内 node id；根卷仍用裸 id（与历史 fd 兼容）。
const VOLUME_NODE_TAG: u64 = 1 << 63;

pub fn volume_node_id(disk: usize, node: u64) -> u64 {
    VOLUME_NODE_TAG | (((disk as u64) & 0x7FFF_FFFF) << 32) | (node & 0xFFFF_FFFF)
}

fn decode_volume_node_id(id: u64) -> Option<(usize, u64)> {
    if id & VOLUME_NODE_TAG == 0 {
        return None;
    }
    let disk = ((id >> 32) & 0x7FFF_FFFF) as usize;
    let node = id & 0xFFFF_FFFF;
    if disk == 0 || node == 0 {
        return None;
    }
    Some((disk, node))
}

/// 写事务返回的卷内 node id → fd 可缓存的带卷标签 id。
fn qualify_node_id(path: &str, node: u64) -> u64 {
    if node == 0 {
        return 0;
    }
    match crate::volumes::route(path) {
        Some((disk, _, _)) => volume_node_id(disk, node),
        None => node,
    }
}

/// 路径若在数据卷上，把 inode.ino 编成带卷标签的稳定 id。
fn qualify_inode(path: &str, mut inode: VfsInode) -> VfsInode {
    if let Some((disk, _, _)) = crate::volumes::route(path) {
        if inode.ino != 0 {
            inode.ino = volume_node_id(disk, inode.ino);
        }
    }
    inode
}

/// Resolve a path and return its TreePtr id for caching in the fd table.
/// Returns 0 if the path resolves to a directory or on any error.
pub fn resolve_node_id(path: &str) -> u64 {
    // 数据卷：在**该卷的实例**上解析，并把盘号编码进节点 id。这样
    // `read_at_node_id`/`stat_node_id` 能找回同一个卷，而不是把卷内
    // TreePtr 误当成根 FS 的块号。
    if let Some((disk, rel, _)) = crate::volumes::route(path) {
        let id = with_volume_fs(disk, |fs, _root| {
            fs.tx(|tx| -> SysResult<u64> {
                let node = resolve(tx, rel)?;
                if node.data().is_dir() {
                    return Ok(0u64);
                }
                Ok(node.id() as u64)
            })
            .map_err(fs_error)
        })
        .unwrap_or(0);
        return if id == 0 { 0 } else { volume_node_id(disk, id) };
    }
    with_fs(|fs| {
        let v = fs.tx(|tx| -> SysResult<u64> {
            let node = resolve(tx, path)?;
            if node.data().is_dir() {
                return Ok(0u64);
            }
            // 双重解析断言:同一事务内再 resolve 一�?两次指向不同节点
            // = 目录元数据间歇损�?HTree/块层),open 会拿到错误文件�?
            let again = resolve(tx, path)?;
            if again.id() != node.id() {
                static RSLV_DIAG: AtomicU64 = AtomicU64::new(0);
                if RSLV_DIAG.fetch_add(1, Ordering::Relaxed) < 4 {
                    crate::flight::trace(39, node.id() as u64);
                }
            }
            Ok(node.id() as u64)
        })
        .unwrap_or(0);
        Ok(v)
    })
    .unwrap_or(0)
}

fn read_at_system_cached(path: &str, offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
    let path_bytes = path.as_bytes();
    if path_bytes.len() > FILE_CACHE_PATH {
        return read_at_uncached(path, offset, buf);
    }
    let hash = file_hash(path);
    let path_len = path_bytes.len() as u8;
    let mut path_arr = [0u8; FILE_CACHE_PATH];
    path_arr[..path_bytes.len()].copy_from_slice(path_bytes);

    let mut done = 0usize;
    while done < buf.len() {
        let absolute = offset.saturating_add(done as u64);
        let page = absolute / FILE_CACHE_PAGE as u64;
        let in_page = (absolute % FILE_CACHE_PAGE as u64) as usize;
        let take = (buf.len() - done).min(FILE_CACHE_PAGE - in_page);

        let slot = cache_slot(hash, page);
        let (shard_lock, slot_off) = cache_shard(slot);
        let cached = {
            let cache = shard_lock.lock();
            let e = &cache[slot_off];
            if e.path_hash == hash && e.page == page && e.path_len == path_len
                && e.path[..path_bytes.len()] == path_arr[..path_bytes.len()]
            {
                Some((e.len as usize, e.data, e.node))
            } else {
                None
            }
        };

        let (len, data, cached_node) = match cached {
            Some((len, data, node)) => (len, data, node),
            None => {
                // Batched window read: one tx fills all 8 page slots of the
                // aligned 32 KiB window, so sequential reads (ELF loading)
                // pay the allocator-clone tx cost once per window instead of
                // once per page.
                const WIN_PAGES: usize = FILE_CACHE_WIN / FILE_CACHE_PAGE;
                let win_base = (page / WIN_PAGES as u64) * WIN_PAGES as u64;
                let mut cur_data = [0u8; FILE_CACHE_PAGE];
                let mut cur_len = 0usize;
                {
                    let mut win_guard = FILE_CACHE_WIN_BUF.lock();
                    let win_buf = &mut win_guard[..];
                    let win_off = win_base as u64 * FILE_CACHE_PAGE as u64;
                    match read_at_uncached_with_node(path, win_off, win_buf) {
                        Ok((node, n)) if n > 0 => {
                            let _ = node;
                            for wp in 0..WIN_PAGES {
                                let src = wp * FILE_CACHE_PAGE;
                                if src >= n {
                                    break;
                                }
                                let plen = (n - src).min(FILE_CACHE_PAGE);
                                let pg = win_base + wp as u64;
                                let slot = cache_slot(hash, pg);
                                let (lock, off) = cache_shard(slot);
                                let mut cache = lock.lock();
                                let e = &mut cache[off];
                                e.path_hash = hash;
                                e.path_len = path_len;
                                e.path = path_arr;
                                e.page = pg;
                                e.len = plen as u16;
                                e.node = node;
                                e.data[..plen].copy_from_slice(&win_buf[src..src + plen]);
                            }
                            let rel = (page - win_base) as usize * FILE_CACHE_PAGE;
                            cur_len = (n - rel).min(FILE_CACHE_PAGE);
                            crate::flight::trace_bulk(cur_data.as_ptr() as u64, cur_len, 2);
                            cur_data[..cur_len].copy_from_slice(&win_buf[rel..rel + cur_len]);
                        }
                        Ok(_) => {}
                        Err(e) => {
                            crate::dmesg::log(crate::dmesg::LOG_ERR, "[RedoxFS] page-cache fill failed");
                            return Err(e);
                        }
                    }
                }
                (cur_len, cur_data, 0u64)
            }
        };

        if in_page >= len {
            break;
        }
        let available = (len - in_page).min(take);
        crate::flight::trace_bulk(buf.as_ptr() as u64, available, 1);
        buf[done..done + available].copy_from_slice(&data[in_page..in_page + available]);
        done += available;
        if available < take {
            break;
        }
    }
    Ok(done)
}

/// Node-id 版本�?128 KiB 窗口页缓存。sys_read 目前只能�?4 KiB 分段
/// (内核栈深约束,�?sys_fs.rs 注释),每一段都是一笔完�?redoxfs 事务;
/// dynlinker �?266 KiB �?libsystem 因此�?65 �?实测 ~280 ms)。这�?/// 复用同一�?FILE_CACHE:�?(node, page) 命中;未命中时一�?tx 读满
/// 128 KiB 窗口(静�?FILE_CACHE_WIN_BUF,不吃内核�?,窗口内后续页直接
/// 命中。写路径�?invalidate_file_cache_node(node) 失效�?
fn read_at_node_cached(node: u64, offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
    // �?0:0 是失效哨�?invalidate_file_cache_node �?path_hash �?0)�?    // 混入 NODE_GEN:节点号会被回收重�?若不带世�?unlink 后新建文件可�?    // 命中旧节点的数据页�?
    let gen = NODE_GEN.load(Ordering::Acquire);
    let hash = node
        .wrapping_mul(0x9e37_79b9_7f4a_7c15)
        .wrapping_add(gen)
        .wrapping_mul(0xc2b2_ae3d_27d4_eb4f)
        | 1;
    let mut done = 0usize;
    while done < buf.len() {
        let absolute = offset.saturating_add(done as u64);
        let page = absolute / FILE_CACHE_PAGE as u64;
        let in_page = (absolute % FILE_CACHE_PAGE as u64) as usize;
        let take = (buf.len() - done).min(FILE_CACHE_PAGE - in_page);

        let slot = cache_slot(hash, page);
        let (shard_lock, slot_off) = cache_shard(slot);
        let cached = {
            let cache = shard_lock.lock();
            let e = &cache[slot_off];
            if e.path_hash == hash && e.path_len == 0 && e.node == node && e.page == page {
                Some((e.len as usize, e.data))
            } else {
                None
            }
        };

        let (len, data) = match cached {
            Some((len, data)) => (len, data),
            None => {
                const WIN_PAGES: usize = FILE_CACHE_WIN / FILE_CACHE_PAGE;
                let win_base = (page / WIN_PAGES as u64) * WIN_PAGES as u64;
                let mut cur_data = [0u8; FILE_CACHE_PAGE];
                let mut cur_len = 0usize;
                {
                    let mut win_guard = FILE_CACHE_WIN_BUF.lock();
                    let win_buf = &mut win_guard[..];
                    let win_off = win_base * FILE_CACHE_PAGE as u64;
                    let ptr = TreePtr::<Node>::new(node as u32);
                    match with_fs(|fs| {
                        fs.tx(|tx| tx.read_node(ptr, win_off, win_buf, 0, 0)).map_err(fs_error)
                    }) {
                        Ok(n) if n > 0 => {
                            for wp in 0..WIN_PAGES {
                                let src = wp * FILE_CACHE_PAGE;
                                if src >= n {
                                    break;
                                }
                                let plen = (n - src).min(FILE_CACHE_PAGE);
                                let pg = win_base + wp as u64;
                                let slot = cache_slot(hash, pg);
                                let (lock, off) = cache_shard(slot);
                                let mut cache = lock.lock();
                                let e = &mut cache[off];
                                e.path_hash = hash;
                                e.path_len = 0;
                                e.path = [0u8; FILE_CACHE_PATH];
                                e.page = pg;
                                e.len = plen as u16;
                                e.node = node;
                                e.data[..plen].copy_from_slice(&win_buf[src..src + plen]);
                            }
                            let rel = (page - win_base) as usize * FILE_CACHE_PAGE;
                            cur_len = (n - rel).min(FILE_CACHE_PAGE);
                            crate::flight::trace_bulk(cur_data.as_ptr() as u64, cur_len, 2);
                            cur_data[..cur_len].copy_from_slice(&win_buf[rel..rel + cur_len]);
                        }
                        Ok(_) => {}
                        Err(e) => return Err(e),
                    }
                }
                (cur_len, cur_data)
            }
        };

        if in_page >= len {
            break;
        }
        let available = (len - in_page).min(take);
        crate::flight::trace_bulk(buf.as_ptr() as u64, available, 1);
        buf[done..done + available].copy_from_slice(&data[in_page..in_page + available]);
        done += available;
        if available < take {
            break;
        }
    }
    Ok(done)
}

pub fn mount() -> Result<(), FsError> {
    let disk = FormaDisk::new().map_err(fs_error)?;
    // 快照式 A/B：若上一个待确认槽已连续失败两次，先回退到 prev 快照。
    crate::blkcache::boot_preflight().map_err(|_| FsError::Io)?;
    TRACE_MOUNT.store(1, core::sync::atomic::Ordering::Relaxed);
    // header 扫描限定卷首(block_opt=Some(0)):卷格式化�?header ring 就写�?    // 卷块 0..32,无界扫描会越界读盘尾(每次�?5s AHCI 超时,探测未格式化�?    // 时近乎挂�?�?
    let fs = match RedoxFileSystem::open(disk, None, Some(0), true) {
        Ok(fs) => fs,
        Err(e) => {
            crate::dmesg::log(crate::dmesg::LOG_ERR, "[MOUNT] redoxfs open failed");
            TRACE_MOUNT.store(0, core::sync::atomic::Ordering::Relaxed);
            return Err(fs_error(e));
        }
    };
    TRACE_MOUNT.store(0, core::sync::atomic::Ordering::Relaxed);
    *REDOX.lock() = Some(fs);
    Ok(())
}

/// 快照恢复后的重挂�?丢弃内存世代/分配器状�?从磁盘重新打开�?/// 调用方须保证此时无打开文件(restore 语义:整树回滚,open fd 失效)�?
pub fn remount() -> Result<(), FsError> {
    mount()
}

pub fn mounted() -> bool {
    REDOX.lock().is_some()
}

// -----------------------------------------------------------------------
// P1 数据卷适配(redoxfs 专属部分)
//
// 卷表/路由//Volumes 合成�?vfs::volumes(文件系统无关的通用�?�?// 本层只负�?redoxfs 实例的登�?volume_open/close)与按盘号访问
// (with_volume_fs)。路径路由经 volumes::route 完成�?// -----------------------------------------------------------------------

/// 只读快照文件系统实例（同一时刻一个，root FS 继续正常读写）。
struct SnapFs {
    id: u64,
    fs: Arc<SpinLock<Option<RedoxFileSystem<FormaDisk>>>>,
}

static SNAP_FS: SpinLock<Vec<SnapFs>> = SpinLock::new(Vec::new());
const SNAP_VIEWS_MAX: usize = 4;

/// 打开快照只读视图：block 层固定该时点的 CoW 旧块，RedoxFS 再开一个
/// 独立实例。当前根 FS 不受影响（真正的同时可见）。最多 4 个视图并行。
pub fn snapshot_fs_open(id: u64) -> Result<(), FsError> {
    if id == 0 || !crate::blkcache::snapshot_view_open(id) {
        return Err(FsError::NotFound);
    }
    if SNAP_FS.lock().iter().any(|s| s.id == id) {
        return Ok(());
    }
    if SNAP_FS.lock().len() >= SNAP_VIEWS_MAX {
        crate::blkcache::snapshot_view_close(id);
        return Err(FsError::NoSpace);
    }
    let disk = FormaDisk::snapshot(id).map_err(fs_error)?;
    let fs = RedoxFileSystem::open(disk, None, Some(0), true).map_err(fs_error)?;
    SNAP_FS.lock().push(SnapFs {
        id,
        fs: Arc::new(SpinLock::new(Some(fs))),
    });
    Ok(())
}

/// 关闭一个快照视图；id=0 关闭全部。
pub fn snapshot_fs_close(id: u64) {
    let mut views = SNAP_FS.lock();
    let ids: Vec<u64> = views
        .iter()
        .filter(|s| id == 0 || s.id == id)
        .map(|s| s.id)
        .collect();
    views.retain(|s| id != 0 && s.id != id);
    drop(views);
    for v in ids {
        crate::blkcache::snapshot_view_close(v);
    }
}

fn snap_arc(id: u64) -> Result<Arc<SpinLock<Option<RedoxFileSystem<FormaDisk>>>>, FsError> {
    let views = SNAP_FS.lock();
    match views.iter().find(|s| s.id == id) {
        Some(s) => Ok(s.fs.clone()),
        None => Err(FsError::NoDevice),
    }
}

pub fn snapshot_lookup(id: u64, rel: &str) -> Result<VfsInode, FsError> {
    let arc = snap_arc(id)?;
    let mut guard = arc.lock();
    let fs = guard.as_mut().ok_or(FsError::NoDevice)?;
    let node = fs
        .tx(|tx| resolve(tx, rel))
        .map_err(fs_error)?;
    Ok(inode_from_tree(&node))
}

pub fn snapshot_is_dir(id: u64, rel: &str) -> bool {
    snapshot_lookup(id, rel).map(|i| i.is_dir()).unwrap_or(false)
}

pub fn snapshot_readdir(id: u64, rel: &str, start: usize, out: &mut [u8], typed: bool) -> (usize, usize) {
    let Ok(arc) = snap_arc(id) else { return (0, 0) };
    let mut guard = arc.lock();
    let Some(fs) = guard.as_mut() else { return (0, 0) };
    let result = fs.tx(|tx| {
        let dir = resolve(tx, rel)?;
        if !dir.data().is_dir() {
            return Err(sys_error(FsError::NotDir));
        }
        let mut children = Vec::new();
        tx.child_nodes(dir.ptr(), &mut children)?;
        let mut written = 0usize;
        let mut emitted = 0usize;
        for entry in children.iter().skip(start) {
            let Some(name) = entry.name() else { continue };
            let overhead = if typed { 10 } else { 1 };
            if written + name.len() + overhead > out.len() {
                break;
            }
            if typed {
                let dtype = match tx.read_tree(entry.node_ptr()) {
                    Ok(n) if n.data().is_dir() => 4u8,
                    Ok(n) if n.data().is_symlink() => 10,
                    _ => 8,
                };
                out[written] = dtype;
                written += 1;
                out[written..written + 8]
                    .copy_from_slice(&(entry.node_ptr().id() as u64).to_le_bytes());
                written += 8;
            }
            out[written..written + name.len()].copy_from_slice(name.as_bytes());
            written += name.len();
            out[written] = b'\n';
            written += 1;
            emitted += 1;
        }
        Ok((written, emitted))
    });
    result.unwrap_or((0, 0))
}

/// 从指定快照视图读取文件（只读）。
pub fn snapshot_read(
    id: u64,
    path: &str,
    offset: u64,
    buf: &mut [u8],
) -> Result<usize, FsError> {
    let arc = {
        let views = SNAP_FS.lock();
        match views.iter().find(|s| s.id == id) {
            Some(s) => s.fs.clone(),
            None => return Err(FsError::NoDevice),
        }
    };
    let mut guard = arc.lock();
    let fs = guard.as_mut().ok_or(FsError::NoDevice)?;
    fs.tx(|tx| {
        let node = resolve(tx, path)?;
        if node.data().is_dir() {
            return Err(sys_error(FsError::IsDir));
        }
        tx.read_node(node.ptr(), offset, buf, 0, 0)
    })
    .map_err(fs_error)
}

/// 每数据卷一个 redoxfs 实例(与 ROOT 平行的登记表)。
struct VolumeFs {
    disk: usize,
    /// Arc:注册表锁外仍需持有实例锁做 I/O(注册表元素会被增删,不能借引用)。
    fs: Arc<SpinLock<Option<RedoxFileSystem<FormaDisk>>>>,
}

static VOLUME_FS: SpinLock<Vec<VolumeFs>> = SpinLock::new(Vec::new());

/// 打开数据卷的 RedoxFS(挂载路径由 vfs::volumes 管理名字)。
pub fn volume_open(disk: usize) -> Result<(), FsError> {
    {
        let reg = VOLUME_FS.lock();
        if reg.iter().any(|v| v.disk == disk) {
            return Err(FsError::InvalidArg);
        }
    }
    // header 扫描限定卷首(同根�?越界扫描会在 FAT/未格式化盘上挂死)
    let fs = RedoxFileSystem::open(FormaDisk::volume(disk), None, Some(0), true)
        .map_err(fs_error)?;
    let mut reg = VOLUME_FS.lock();
    if reg.iter().any(|v| v.disk == disk) {
        return Err(FsError::InvalidArg);
    }
    reg.push(VolumeFs { disk, fs: Arc::new(SpinLock::new(Some(fs))) });
    Ok(())
}

/// 关闭数据卷实�?调用�?blkcache �?flush)�?
pub fn volume_close(disk: usize) -> Result<(), FsError> {
    let mut reg = VOLUME_FS.lock();
    let idx = reg.iter().position(|v| v.disk == disk).ok_or(FsError::NotFound)?;
    reg.remove(idx);
    Ok(())
}

/// 按盘号访问数据卷 redoxfs 实例(卷内相对路径,�?volumes 层路由给�?�?
pub fn with_volume_fs<R>(
    disk: usize,
    f: impl FnOnce(&mut RedoxFileSystem<FormaDisk>, &str) -> Result<R, FsError>,
) -> Result<R, FsError> {
    // 锁纪律:注册表锁只在查表时持有(Arc 克隆后立即释放),I/O 期间只持
    // 该卷自己的实例锁。注册表锁是关中断自旋锁,跨磁盘 I/O = 全系统停摆。
    let fs_arc = {
        let reg = VOLUME_FS.lock();
        let entry = reg.iter().find(|v| v.disk == disk).ok_or(FsError::Io)?;
        entry.fs.clone()
    };
    let mut guard = fs_arc.lock();
    let fs = guard.as_mut().ok_or(FsError::Io)?;
    f(fs, "")
}

/// 卷名标记文件(卷根�?:持久化卷�?卸载/重启后重挂仍保留原名�?
const VOLUME_NAME_FILE: &str = "/.forma-volname";

/// 读卷名标�?无标记返�?None�?
pub fn volume_read_name(disk: usize) -> Option<alloc::string::String> {
    with_volume_fs(disk, |fs, _root| {
        let node = match fs.tx(|tx| resolve(tx, VOLUME_NAME_FILE)) {
            Ok(n) => n,
            Err(_) => return Ok(None),
        };
        let size = node.data().size() as usize;
        if size == 0 {
            return Ok(None);
        }
        let mut buf = alloc::vec![0u8; size.min(64)];
        let n = match fs.tx(|tx| tx.read_node(node.ptr(), 0, &mut buf, 0, 0)) {
            Ok(n) => n,
            Err(_) => return Ok(None),
        };
        if n == 0 {
            return Ok(None);
        }
        let trimmed = alloc::string::String::from_utf8_lossy(&buf[..n.min(64)]);
        let trimmed = trimmed.trim();
        Ok(Some(alloc::string::String::from(trimmed)))
    })
    .ok()?
    .filter(|s| !s.is_empty())
}

/// 写卷名标�?改名时持久化)。根节点 id 恒为 1(redoxfs 约定)�?
pub fn volume_write_name(disk: usize, name: &str) {
    let _ = with_volume_fs(disk, |fs, _root| {
        fs.tx(|tx| {
            let root = TreePtr::<Node>::new(1);
            let node = match tx.find_node(root, VOLUME_NAME_FILE) {
                Ok(n) => n,
                Err(_) => tx.create_node(root, VOLUME_NAME_FILE, Node::MODE_FILE | 0o644, 0, 0)?,
            };
            tx.write_node(node.ptr(), 0, name.as_bytes(), 0, 0).map(|_| ())
        }).map_err(fs_error)?;
        Ok(())
    });
}

/// 路由分派(适配层唯一入口):/Volumes/<name>→数据卷,其余→根卷。
pub fn with_fs_at<R>(
    path: &str,
    f: impl FnOnce(&mut RedoxFileSystem<FormaDisk>, &str) -> Result<R, FsError>,
) -> Result<R, FsError> {
    match crate::volumes::route(path) {
        Some((disk, rel, _mount)) => with_volume_fs(disk, |fs, _root| f(fs, rel)),
        None => with_fs(|fs| f(fs, path)),
    }
}

/// 双路径版�?rename/hardlink):两路径必须同�?或都在根�?�?
pub fn with_fs_at2<R>(
    path_a: &str,
    path_b: &str,
    f: impl FnOnce(&mut RedoxFileSystem<FormaDisk>, &str, &str) -> Result<R, FsError>,
) -> Result<R, FsError> {
    let ra = crate::volumes::route(path_a);
    let rb = crate::volumes::route(path_b);
    match (ra, rb) {
        (Some((da, rel_a, _)), Some((db, rel_b, _))) if da == db => {
            with_volume_fs(da, |fs, _root| f(fs, rel_a, rel_b))
        }
        (Some(_), None) | (None, Some(_)) => Err(FsError::InvalidArg), // 跨卷:EXDEV 语义
        _ => with_fs(|fs| f(fs, path_a, path_b)),
    }
}

/// 拆解路径为卷内路�?根路径原�?。委托通用层�?
pub fn vol_rel(path: &str) -> &str {
    crate::volumes::vol_rel(path)
}

pub struct RedoxFs;

/// 分配日志里**最高已分配块**的下一块(= 收缩水位线)。
/// 收缩到该位置以下会截断已分配块:数据仍在盘上,但分配器不再知道
/// 它被占用 → 同一块被再次分配 → 数据损坏。
fn highest_allocated_end(fs: &mut RedoxFileSystem<FormaDisk>) -> Result<u64, FsError> {
    let mut max_end = 0u64;
    fs.tx(|tx| {
        let mut alloc_ptr = tx.header.alloc;
        while !alloc_ptr.is_null() {
            let alloc = tx.read_block(alloc_ptr)?;
            alloc_ptr = alloc.data().prev;
            for entry in alloc.data().entries.iter() {
                let count = entry.count();
                if count < 0 {
                    // 已分配:覆盖 [index, index + |count|)
                    let end = entry.index() + (-count) as u64;
                    if end > max_end {
                        max_end = end;
                    }
                }
            }
        }
        Ok(())
    })
    .map_err(fs_error)?;
    Ok(max_end)
}

/// 块索引是否已在分配器的空闲表里(空闲 = 可被分配)。
/// 已在空闲表里的块**不得**再 deallocate:同一块会出现在两处空闲
/// 表 → 双重分配。
fn allocator_block_free(alloc: &redoxfs::Allocator, index: u64) -> bool {
    for (level, set) in alloc.levels().iter().enumerate() {
        let size = 1u64 << level;
        for &start in set.iter() {
            if start <= index && index < start.saturating_add(size) {
                return true;
            }
        }
    }
    false
}

/// 单次路径解析(lookup 的实�?便于计时包装)�?/// 未走缓存的解�?�?lookup 主体 + 慢解析遥�?�?
fn lookup_uncached(fs: &RedoxFs, path: &str) -> Result<VfsInode, FsError> {
    let t0 = crate::time::now_ns();
    crate::blkcache::diag_reset();
    let r = redox_lookup(fs, path);
    let (reads, misses) = crate::blkcache::diag_read();
    let us = (crate::time::now_ns() - t0) / 1000;
    // 启动遥测:仅记录慢解析(�?ms),防打点刷爆飞行环�?
    if us >= 8000 {
        let arg = (us.min(0xFFFFF) << 20) | ((reads.min(0xFFFF) as u64) << 8) | (misses.min(0xFF) as u64);
        crate::flight::trace(26, arg);
    }
    r
}

fn redox_lookup(fs: &RedoxFs, path: &str) -> Result<VfsInode, FsError> {
    let rel = vol_rel(path);
    with_fs_at(path, |inner, rel| {
        // Path lookup is also used for POSIX existence checks.  Preserve
        // the not-found distinction; collapsing it to EIO prevents
        // touch/open(O_CREAT) from ever reaching the create path.
        let node = match inner.tx(|tx| resolve(tx, rel)) {
            Ok(n) => n,
            Err(_) => {
                return Err(FsError::NotFound);
            }
        };
        Ok(qualify_inode(path, inode_from_tree(&node)))
    })
}

/// 不跟随最后一段符号链接的路径 lookup。trait 对象上 `lookup_no_follow`
/// 的默认方法可能被编译器内联成 `lookup`（vtable 槽位不走覆盖实现），
/// 因此 VFS 的 lstat/O_NOFOLLOW 走这个**具体后端**入口，避免动态分派歧义。
pub fn lookup_no_follow_path(path: &str) -> Result<VfsInode, FsError> {
    if let Some(disk) = crate::volumes::fat_disk_of(path) {
        return crate::datafs::lookup(disk, crate::volumes::vol_rel(path));
    }
    with_fs_at(path, |inner, rel| {
        let node = match inner.tx(|tx| resolve_once(tx, rel)) {
            Ok(n) => n,
            Err(_) => return Err(FsError::NotFound),
        };
        Ok(qualify_inode(path, inode_from_tree(&node)))
    })
}

/// 按 open-file node id 取元数据（unlink 后仍有效）。具体后端入口，
/// 理由同 `lookup_no_follow_path`。
pub fn stat_node_id_path(node: u64) -> Result<VfsInode, FsError> {
    if let Some((disk, raw)) = decode_volume_node_id(node) {
        let mut inode = with_volume_fs(disk, |fs, _root| {
            fs.tx(|tx| tx.read_tree(TreePtr::<Node>::new(raw as u32)))
                .map(|n| inode_from_tree(&n))
                .map_err(fs_error)
        })?;
        inode.ino = node;
        return Ok(inode);
    }
    if node == 0 {
        return Err(FsError::InvalidArg);
    }
    with_fs(|fs| {
        fs.tx(|tx| tx.read_tree(TreePtr::<Node>::new(node as u32)))
            .map(|n| inode_from_tree(&n))
            .map_err(fs_error)
    })
}

fn inode_from_tree(node: &TreeData<Node>) -> VfsInode {
    let data = node.data();
    let kind = if data.is_dir() {
        InodeKind::Directory
    } else if data.is_symlink() {
        InodeKind::Symlink
    } else {
        InodeKind::File
    };
    VfsInode {
        ino: node.id() as u64,
        kind,
        size: data.size(),
        nlink: data.links().min(u16::MAX as u32) as u16,
        uid: data.uid(),
        gid: data.gid().min(u16::MAX as u32) as u16,
        mode: data.mode() & Node::MODE_PERM,
        ctime: data.ctime().0,
        mtime: data.mtime().0,
    }
}

impl VfsFileSystem for RedoxFs {
    fn exists(&self, path: &str) -> bool {
        self.lookup(path).is_ok()
    }

    fn lookup(&self, path: &str) -> Result<VfsInode, FsError> {
        // FAT 数据卷分�?
        if let Some(disk) = crate::volumes::fat_disk_of(path) {
            return crate::datafs::lookup(disk, crate::volumes::vol_rel(path));
        }
        // inode 缓存:ls/stat/open 的逐项解析在同一代内直接命中,不再逐条
        // �?redoxfs 树�?
        if path.len() <= INODE_CACHE_PATH {
            let gen = FS_GEN.load(Ordering::Acquire);
            let hash = file_hash(path);
            if let Some(inode) = inode_cache_get(hash, path, gen) {
                return Ok(inode);
            }
            let inode = lookup_uncached(self, path)?;
            inode_cache_put(hash, path, gen, inode);
            return Ok(inode);
        }
        lookup_uncached(self, path)
    }

    fn lookup_no_follow(&self, path: &str) -> Result<VfsInode, FsError> {
        lookup_no_follow_path(path)
    }

    fn stat_node_id(&self, node: u64) -> Result<VfsInode, FsError> {
        stat_node_id_path(node)
    }

    fn read_at(&self, path: &str, offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
        if buf.is_empty() {
            return Ok(0);
        }
        // FAT 数据卷分�?
        if let Some(disk) = crate::volumes::fat_disk_of(path) {
            return crate::datafs::read_at(disk, crate::volumes::vol_rel(path), offset, buf);
        }
        // Use the page cache for all RedoxFS reads. The cache stores file
        // data only: data writes invalidate by node id (covers hardlink
        // aliases), unlink/rename invalidate by exact path, so the cache
        // never serves stale data.
        //
        // No pre-read lookup here: a cached hit must stay transaction-free,
        // and the cache fill already resolves the node inside its own tx and
        // returns Ok(0) for offset >= size without touching read_node (the
        // zero-length node read RedoxFS rejects), which keeps POSIX EOF
        // semantics for `cat` on freshly-created files.
        read_at_system_cached(path, offset, buf)
    }


    fn write_at(&self, path: &str, offset: u64, data: &[u8]) -> Result<usize, FsError> {
        self.write_at_tracked(path, offset, data).map(|(n, _)| n)
    }

    fn write_at_tracked(
        &self,
        path: &str,
        offset: u64,
        data: &[u8],
    ) -> Result<(usize, u64), FsError> {
        // second-boot-corruption 取证：标记 VFS 数据写入口（PID 1 的 .bootready
        // / dump_boot_log 走这里；PID 0 boot.log 走 write_at_by_node_id）。
        let pid = crate::sched::current_pid() as u64;
        crate::flight::trace(50, (pid << 32) | 0xFFFF_FFFE);
        crate::flight::trace(51, data.len() as u64);
        crate::flight::trace(52, crate::flight::first8(data));
        crate::flight::trace(53, crate::flight::first8(path.as_bytes()));
        // 世代递增挪到写落盘**之后**(见函数末尾):提前递增会让 inode
        // 缓存把旧 inode 存到新世代下(缓存命中陈旧元数据)。
        // FAT 数据卷分支
        if let Some(disk) = crate::volumes::fat_disk_of(path) {
            let r = crate::datafs::write_at(disk, crate::volumes::vol_rel(path), offset, data);
            if r.is_ok() {
                bump_fs_gen();
            }
            return r.map(|n| (n, 0));
        }
        TRACE_WANID.store(1, core::sync::atomic::Ordering::Relaxed);
        let r = with_fs_at(path, |fs, rel| {
            fs.tx(|tx| {
                let node = resolve(tx, rel)?;
                if node.data().is_dir() {
                    return Err(sys_error(FsError::IsDir));
                }
                let id = node.id() as u64;
                invalidate_file_cache_node(id);
                tx.write_node(node.ptr(), offset, data, crate::time::realtime_secs(), 0)
                    .map(|n| (n, id))
            })
            .map_err(fs_error)
        });
        TRACE_WANID.store(0, core::sync::atomic::Ordering::Relaxed);
        let (written, node_id) = r?;
        bump_fs_gen();
        // 卷内节点号带盘号标签，fd 才能在 unlink 后按 id 找回同一卷。
        let node_id = qualify_node_id(path, node_id);
        Ok((written, node_id))
    }

    fn append(&self, path: &str, data: &[u8]) -> Result<usize, FsError> {
        self.append_tracked(path, data).map(|(n, _, _)| n)
    }

    fn append_tracked(&self, path: &str, data: &[u8]) -> Result<(usize, u64, u64), FsError> {
        // 世代递增挪到写落盘之后(同 write_at)。
        // FAT 数据卷分支
        if let Some(disk) = crate::volumes::fat_disk_of(path) {
            let rel = crate::volumes::vol_rel(path);
            let r = crate::datafs::append(disk, rel, data);
            if r.is_ok() {
                bump_fs_gen();
            }
            // 追加后的真实大小：供调用方把 fd 偏移设成 EOF（见 vfs_io::write）。
            let size = crate::datafs::lookup(disk, rel).map(|i| i.size).unwrap_or(0);
            return r.map(|n| (n, 0, size));
        }
        let (r, node_id, new_size) = with_fs_at(path, |fs, rel| {
            fs.tx(|tx| {
                let node = resolve(tx, rel)?;
                let id = node.id() as u64;
                invalidate_file_cache_node(id);
                let size = node.data().size();
                // 同 write_at：mtime 走 write_node 参数，不做外层二次 sync。
                tx.write_node(node.ptr(), size, data, crate::time::realtime_secs(), 0)
                    .map(|n| (n, id, size + n as u64))
            })
            .map_err(fs_error)
        })?;
        bump_fs_gen();
        let node_id = qualify_node_id(path, node_id);
        Ok((r, node_id, new_size))
    }

    fn truncate(&self, path: &str, len: u64) -> Result<(), FsError> {
        // 长度上限:len 是用户可控的,不得据此分配任意大的内核缓冲,
        // 也不该让一次 ftruncate 把整卷写满。
        if len > MAX_FILE_LEN {
            return Err(FsError::InvalidArg);
        }
        // 世代递增挪到截断落盘之后(同 write_at)。
        // FAT 数据卷分�?截断�?0 后由上层写回;POSIX ftruncate 语义�?        // 调用方保证——FAT 仅支持全量截�?部分截断按全量处理后再写�?
        if let Some(disk) = crate::volumes::fat_disk_of(path) {
            let rel = crate::volumes::vol_rel(path);
            // FAT 族 truncate 按目标长度截断(fat32:fatfs seek+truncate;
            // exFAT:自研 truncate 分配/释放簇链并补零新增区间)。
            // **绝不按用户长度分配缓冲**(旧实现 vec![0u8; len] → OOM abort)。
            return crate::datafs::truncate(disk, rel, len);
        }
        let r = with_fs_at(path, |fs, rel| {
            fs.tx(|tx| {
                let node = resolve(tx, rel)?;
                invalidate_file_cache_node(node.id() as u64);
                // �?write_at：truncate_node 内部独立 read+sync，外层二�?                // sync 会把 truncate 前的 size 写回去�?
                tx.truncate_node(node.ptr(), len, crate::time::realtime_secs(), 0)
            })
            .map_err(fs_error)
        });
        if r.is_ok() {
            bump_fs_gen();
        }
        r
    }

    fn create(&self, path: &str, mode: u32) -> Result<(), FsError> {
        bump_node_gen();
        bump_fs_gen();
        // FAT 数据卷分�?
        if let Some(disk) = crate::volumes::fat_disk_of(path) {
            return crate::datafs::create(disk, crate::volumes::vol_rel(path), mode);
        }
        let rel = vol_rel(path);
        let (parent, name) = parent_and_name(rel).ok_or(FsError::InvalidArg)?;
        // Stamp ctime/mtime with the RTC-derived wall clock; passing 0 left
        // every runtime-created file at the Unix epoch ("Jan 1 1970" in ls).
        let now = crate::time::realtime_secs();
        // mode 由 VFS 层传入(已应用 umask):此前硬编码 0o644,
        // O_CREAT 的 mode 参数被完全忽略。
        let node_mode = Node::MODE_FILE | ((mode & 0o7777) as u16 & Node::MODE_PERM);
        with_fs_at(path, |fs, _rel| {
            fs.tx(|tx| {
                let parent = resolve(tx, parent)?;
                tx.create_node(parent.ptr(), name, node_mode, now, 0)
                    .map(|_| ())
            })
            .map_err(fs_error)
        })
    }

    fn unlink(&self, path: &str) -> Result<(), FsError> {
        bump_node_gen();
        bump_fs_gen();
        // FAT 数据卷分�?
        if let Some(disk) = crate::volumes::fat_disk_of(path) {
            return crate::datafs::unlink(disk, crate::volumes::vol_rel(path));
        }
        invalidate_file_cache_path(path);
        let rel = vol_rel(path);
        let (parent, name) = parent_and_name(rel).ok_or(FsError::InvalidArg)?;
        with_fs_at(path, |fs, _rel| {
            fs.tx(|tx| {
                let parent = resolve(tx, parent)?;
                let node = tx.find_node(parent.ptr(), name)?;
                tx.remove_node(parent.ptr(), name, node.data().mode() & Node::MODE_TYPE)
                    .map(|_| ())
            })
            .map_err(fs_error)
        })
    }

    fn mkdir(&self, path: &str) -> Result<(), FsError> {
        bump_node_gen();
        bump_fs_gen();
        // FAT 数据卷分�?
        if let Some(disk) = crate::volumes::fat_disk_of(path) {
            return crate::datafs::mkdir(disk, crate::volumes::vol_rel(path));
        }
        let rel = vol_rel(path);
        let (parent, name) = parent_and_name(rel).ok_or(FsError::InvalidArg)?;
        let now = crate::time::realtime_secs();
        with_fs_at(path, |fs, _rel| {
            fs.tx(|tx| {
                let parent = resolve(tx, parent)?;
                tx.create_node(parent.ptr(), name, Node::MODE_DIR | 0o755, now, 0)
                    .map(|_| ())
            })
            .map_err(fs_error)
        })
    }

    fn rmdir(&self, path: &str) -> Result<(), FsError> {
        bump_node_gen();
        bump_fs_gen();
        self.unlink(path)
    }

    fn rename(&self, old: &str, new: &str) -> Result<(), FsError> {
        bump_node_gen();
        bump_fs_gen();
        // 挂载点改名(mv /Volumes/disk1 /Volumes/data):两边都是**根卷里的
        // 普通目录**，不是卷内路径。必须抢在下面所有卷路由判定之前处理——
        // 否则 route(old)=Some / route(new)=None 会被当成跨卷 rename 报
        // EINVAL，with_fs_at2 也会把旧路径映射成卷内 "/"（parent_and_name
        // 直接失败）。改名后 VFS 钩子 follow_mountpoint_rename 负责同步
        // 卷表并把新卷名写回卷自身。
        if crate::volumes::is_mountpoint(old) {
            invalidate_file_cache_path(old);
            invalidate_file_cache_path(new);
            let (old_parent, old_name) = parent_and_name(old).ok_or(FsError::InvalidArg)?;
            let (new_parent, new_name) = parent_and_name(new).ok_or(FsError::InvalidArg)?;
            return with_fs(|fs| {
                fs.tx(|tx| {
                    let old_parent = resolve(tx, old_parent)?;
                    let new_parent = resolve(tx, new_parent)?;
                    tx.rename_node(old_parent.ptr(), old_name, new_parent.ptr(), new_name)
                })
                .map_err(fs_error)
            });
        }
        // FAT 数据卷分�?同卷�?
        if let Some(disk) = crate::volumes::fat_disk_of(old) {
            if crate::volumes::fat_disk_of(new).is_some() {
                return crate::datafs::rename(
                    disk,
                    crate::volumes::vol_rel(old),
                    crate::volumes::vol_rel(new),
                );
            }
            return Err(FsError::InvalidArg); // 跨卷:EXDEV 语义
        }
        invalidate_file_cache_path(old);
        invalidate_file_cache_path(new);
        let ro = vol_rel(old);
        let rn = vol_rel(new);
        let (old_parent, old_name) = parent_and_name(ro).ok_or(FsError::InvalidArg)?;
        let (new_parent, new_name) = parent_and_name(rn).ok_or(FsError::InvalidArg)?;
        with_fs_at2(old, new, |fs, _ra, _rb| {
            fs.tx(|tx| {
                let old_parent = resolve(tx, old_parent)?;
                let new_parent = resolve(tx, new_parent)?;
                tx.rename_node(old_parent.ptr(), old_name, new_parent.ptr(), new_name)
            })
            .map_err(fs_error)
        })
    }

    fn chmod(&self, path: &str, mode: u16) -> Result<(), FsError> {
        bump_fs_gen();
        // FAT 数据卷分�?无权限位,静默接受(POSIX FAT 语义)
        if crate::volumes::fat_disk_of(path).is_some() {
            let _ = mode;
            return Ok(());
        }
        with_fs_at(path, |fs, rel| {
            fs.tx(|tx| {
                let mut node = resolve(tx, rel)?;
                let kind = node.data().mode() & Node::MODE_TYPE;
                node.data_mut().set_mode(kind | (mode & Node::MODE_PERM));
                tx.sync_tree(node)
            })
            .map_err(fs_error)
        })
    }

    fn set_times(&self, path: &str, atime: (u64, u32), mtime: (u64, u32)) -> Result<(), FsError> {
        bump_fs_gen();
        // FAT 数据卷分�?时间戳随写路径更�?此处静默接受
        if crate::volumes::fat_disk_of(path).is_some() {
            let _ = (atime, mtime);
            return Ok(());
        }
        with_fs_at(path, |fs, rel| {
            fs.tx(|tx| {
                let mut node = resolve(tx, rel)?;
                node.data_mut().set_atime(atime.0, atime.1);
                node.data_mut().set_mtime(mtime.0, mtime.1);
                tx.sync_tree(node)
            }).map_err(fs_error)
        })
    }

    fn chown(&self, path: &str, uid: u32, gid: u32) -> Result<(), FsError> {
        bump_fs_gen();
        // FAT 数据卷分�?无属�?静默接受
        if crate::volumes::fat_disk_of(path).is_some() {
            let _ = (uid, gid);
            return Ok(());
        }
        with_fs_at(path, |fs, rel| {
            fs.tx(|tx| {
                let mut node = resolve(tx, rel)?;
                node.data_mut().set_uid(uid);
                node.data_mut().set_gid(gid);
                tx.sync_tree(node)
            })
            .map_err(fs_error)
        })
    }

    fn resize(&self, new_size: u64) -> Result<(), FsError> {
        use redoxfs::{BlockAddr, BlockMeta};
        let mut guard = REDOX.lock();
        let fs = guard.as_mut().ok_or(FsError::Io)?;

        let disk_size = fs.disk.size().map_err(fs_error)?;
        let old_size = fs.header.size();
        let old_blocks = old_size / redoxfs::BLOCK_SIZE;
        let new_blocks = new_size / redoxfs::BLOCK_SIZE;

        if new_blocks == old_blocks {
            return Ok(());
        }
        // 不得把卷撑到超过物理盘容量
        if new_size > disk_size {
            return Err(FsError::InvalidArg);
        }

        // 收缩水位线:分配日志里**最高已分配块**的下一块。收缩到该
        // 位置以下会截断已分配块(数据仍在盘上但分配器不再知道它被
        // 占用 → 同一块被再次分配 → 数据损坏)。
        let min_size = highest_allocated_end(fs)? * redoxfs::BLOCK_SIZE;
        if new_size < min_size {
            return Err(FsError::InvalidArg);
        }

        let (start, end, shrink) = if new_blocks < old_blocks {
            (new_blocks, old_blocks, true)
        } else {
            (old_blocks, new_blocks, false)
        };

        // 分配器改动:失败必须回滚(半改的分配器会把越界块发出去)。
        let saved = fs.allocator().clone();
        unsafe {
            let allocator = fs.allocator_mut();
            for index in start..end {
                let addr = BlockAddr::new(index, BlockMeta::default());
                if shrink {
                    // 收缩:把越界块标记为已用(否则分配器会把它交给新文件)
                    match allocator.allocate_exact(addr) {
                        Some(a) if a.index() == index => {}
                        _ => {
                            *fs.allocator_mut() = saved;
                            return Err(FsError::Io);
                        }
                    }
                } else if !allocator_block_free(allocator, index) {
                    // 增长:新范围此前不可用 → 释放为空闲(已在空闲表里
                    // 的块不能重复 deallocate:会造成双重空闲)。
                    allocator.deallocate(addr);
                }
            }
        }

        fs.tx(|tx| {
            // header.size 的单位是**字节**(与 redoxfs 上游 resize.rs 一致;
            // 此前写的是块数 → 超级块 size 变成块数 → 卷容量读成 1/N)。
            tx.header.size = new_size.into();
            // 必须置位:否则 Transaction::sync() 直接返回,超级块永不落盘。
            tx.header_changed = true;
            // 强制 squash:把分配器改动写进分配日志并落盘超级块。
            tx.sync(true)?;
            Ok(())
        }).map_err(fs_error)?;
        // 世代在元数据真正落盘之后递增
        bump_fs_gen();

        Ok(())
    }

    fn readdir(&self, path: &str, start: usize, out: &mut [u8]) -> (usize, usize) {
        // FAT 数据卷分�?
        if let Some(disk) = crate::volumes::fat_disk_of(path) {
            return crate::datafs::readdir(disk, crate::volumes::vol_rel(path), start, out, false);
        }
        let result = with_fs_at(path, |fs, rel| {
            fs.tx(|tx| {
                let dir = resolve(tx, rel)?;
                if !dir.data().is_dir() {
                    return Err(sys_error(FsError::NotDir));
                }
                let mut children = Vec::new();
                tx.child_nodes(dir.ptr(), &mut children)?;
                let mut written = 0usize;
                let mut emitted = 0usize;
                for entry in children.iter().skip(start) {
                    let Some(name) = entry.name() else {
                        continue;
                    };
                    let needed = name.len() + 1;
                    if written + needed > out.len() {
                        break;
                    }
                    out[written..written + name.len()].copy_from_slice(name.as_bytes());
                    written += name.len();
                    out[written] = b'\n';
                    written += 1;
                    emitted += 1;
                }
                Ok((written, emitted))
            })
            .map_err(fs_error)
        });
        result.unwrap_or((0, 0))
    }

    fn readdir_typed(&self, path: &str, start: usize, out: &mut [u8]) -> (usize, usize) {
        // FAT 数据卷分�?
        if let Some(disk) = crate::volumes::fat_disk_of(path) {
            return crate::datafs::readdir(disk, crate::volumes::vol_rel(path), start, out, true);
        }
        let result = with_fs_at(path, |fs, rel| {
            fs.tx(|tx| {
                let dir = resolve(tx, rel)?;
                if !dir.data().is_dir() { return Err(sys_error(FsError::NotDir)); }
                let mut children = Vec::new();
                tx.child_nodes(dir.ptr(), &mut children)?;
                let mut written = 0usize;
                let mut emitted = 0usize;
                for entry in children.iter().skip(start) {
                    let Some(name) = entry.name() else { continue; };
                    let needed = name.len() + 10;
                    if written + needed > out.len() { break; }
                    // DirEntry stores only the child pointer in redoxfs 0.9;
                    // read the node once here instead of going through VFS
                    // stat/path resolution for every directory entry.
                    out[written] = match tx.read_tree(entry.node_ptr()) {
                        Ok(node) if node.data().is_dir() => 4,
                        Ok(node) if node.data().is_symlink() => 10,
                        Ok(_) => 8,
                        Err(_) => 8,
                    };
                    written += 1;
                    let ino = qualify_node_id(path, entry.node_ptr().id() as u64);
                    out[written..written + 8].copy_from_slice(&ino.to_le_bytes());
                    written += 8;
                    out[written..written + name.len()].copy_from_slice(name.as_bytes());
                    written += name.len();
                    out[written] = b'\n';
                    written += 1;
                    emitted += 1;
                }
                Ok((written, emitted))
            }).map_err(fs_error)
        });
        result.unwrap_or((0, 0))
    }

    fn symlink(&self, target: &str, link: &str) -> Result<(), FsError> {
        bump_node_gen();
        bump_fs_gen();
        let rel = vol_rel(link);
        let (parent, name) = parent_and_name(rel).ok_or(FsError::InvalidArg)?;
        with_fs_at(link, |fs, _rel| {
            fs.tx(|tx| {
                let parent = resolve(tx, parent)?;
                let node = tx.create_node(parent.ptr(), name, Node::MODE_SYMLINK | 0o777, 0, 0)?;
                tx.write_node(node.ptr(), 0, target.as_bytes(), 0, 0)
                    .map(|_| ())
            })
            .map_err(fs_error)
        })
    }

    fn readlink(&self, path: &str, out: &mut [u8]) -> Result<usize, FsError> {
        with_fs_at(path, |fs, rel| {
            fs.tx(|tx| {
                let node = resolve_once(tx, rel)?;
                if !node.data().is_symlink() {
                    return Err(sys_error(FsError::InvalidArg));
                }
                let size = node.data().size() as usize;
                let copy = size.min(out.len());
                if copy == 0 { return Ok(0); }
                let n = tx.read_node(node.ptr(), 0, &mut out[..copy], 0, 0)?;
                Ok(n)
            }).map_err(fs_error)
        })
    }

    fn hardlink(&self, old: &str, new: &str) -> Result<(), FsError> {
        bump_node_gen();
        bump_fs_gen();
        let rn = vol_rel(new);
        let (parent, name) = parent_and_name(rn).ok_or(FsError::InvalidArg)?;
        with_fs_at2(old, new, |fs, ro, _rn| {
            fs.tx(|tx| {
                let node = resolve(tx, ro)?;
                let parent = resolve(tx, parent)?;
                tx.link_node(parent.ptr(), name, node.ptr())
            })
            .map_err(fs_error)
        })
    }

    // --- node-id 直读直写（mmap 文件映射 / 共享帧写回用） ---
    // 经 TreePtr id 绕过路径解析；node=0（未缓存）返回 InvalidArg 让调用方
    // 回退到路径访问。与 read_at_by_node_id/write_at_by_node_id/resolve_node_id
    // 自由函数一一对应。
    fn read_at_node_id(&self, node: u64, offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
        match read_at_by_node_id(node, offset, buf) {
            Some(Ok(n)) => Ok(n),
            Some(Err(_)) => Err(FsError::Io),
            None => Err(FsError::InvalidArg),
        }
    }

    fn write_at_node_id(&self, node: u64, offset: u64, data: &[u8]) -> Result<usize, FsError> {
        match write_at_by_node_id(node, offset, data) {
            Some(Ok(n)) => Ok(n),
            Some(Err(_)) => Err(FsError::Io),
            None => Err(FsError::InvalidArg),
        }
    }

    fn resolve_node_id(&self, path: &str) -> u64 {
        resolve_node_id(path)
    }

    /// POSIX open-file 身份：登记节点使用中。unlink 时 redoxfs 的
    /// `release_node` 会把它放进 release list 而不是立刻回收；最后一个
    /// close 才真正删除。这样 unlink 后已打开的 fd 仍能按 node id 读写。
    fn open_node(&self, node: u64) {
        if node == 0 {
            return;
        }
        if let Some((disk, raw)) = decode_volume_node_id(node) {
            let _ = with_volume_fs(disk, |fs, _root| {
                fs.tx(|tx| tx.on_open_node(TreePtr::<Node>::new(raw as u32)))
                    .map_err(fs_error)
            });
            return;
        }
        let _ = with_fs(|fs| {
            fs.tx(|tx| tx.on_open_node(TreePtr::<Node>::new(node as u32)))
                .map_err(fs_error)
        });
    }

    fn close_node(&self, node: u64) {
        if node == 0 {
            return;
        }
        if let Some((disk, raw)) = decode_volume_node_id(node) {
            let _ = with_volume_fs(disk, |fs, _root| {
                fs.tx(|tx| tx.on_close_node(TreePtr::<Node>::new(raw as u32)))
                    .map_err(fs_error)
            });
            return;
        }
        let _ = with_fs(|fs| {
            fs.tx(|tx| tx.on_close_node(TreePtr::<Node>::new(node as u32)))
                .map_err(fs_error)
        });
    }
}
