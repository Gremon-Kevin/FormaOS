//! RedoxFS to FormaOS VFS adapter.

#![cfg(feature = "redoxfs")]

use crate::filesystem::{FileSystem as VfsFileSystem, FsError};
use crate::inode::{Inode as VfsInode, InodeKind};
use crate::redoxfs_disk::FormaDisk;
use crate::sync::SpinLock;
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
const FILE_CACHE_ENTRIES: usize = 512;
const FILE_CACHE_PATH: usize = 128;
/// Window for batched read-ahead: one redoxfs transaction fills 32 page slots
/// (one record), because every tx deep-clones the allocator (~10 ms in QEMU).
const FILE_CACHE_WIN: usize = 128 * 1024;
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
// Each entry is ~4.5 KiB; 512 slots ≈ 2.3 MiB of BSS.
//
// P3/P4: the cache lock is striped (FILE_CACHE_SHARDS independent tables,
// one lock each) so concurrent readers of different files never contend.
// The RedoxFS backing store itself still serialises on `REDOX` (sb lock):
// redoxfs 0.9 transactions take `&mut FileSystem`, so true per-inode
// parallelism is blocked by the third-party crate's single-owner model —
// the P4 landing point is a native FS or an upstream redoxfs change, not a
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

fn fs_error<T>(_err: T) -> FsError {
    FsError::Io
}
fn sys_error(_err: FsError) -> SysError {
    SysError::new(EIO)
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

fn normalize_path<'a>(path: &str, buf: &'a mut [u8; crate::vfs::MAX_PATH]) -> &'a str {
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
        if len > 1 {
            if len < crate::vfs::MAX_PATH {
                buf[len] = b'/';
                len += 1;
            }
        }
        let bytes = part.as_bytes();
        let copy = bytes.len().min(crate::vfs::MAX_PATH - len);
        buf[len..len + copy].copy_from_slice(&bytes[..copy]);
        len += copy;
        if len >= crate::vfs::MAX_PATH {
            break;
        }
    }
    core::str::from_utf8(&buf[..len]).unwrap_or("/")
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
    let current_len_init = normalize_path(path, &mut bufs[which]).len();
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
            let s = normalize_path(target, &mut bufs[next]);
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
            let s = normalize_path(joined, &mut bufs[next]);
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
    with_fs(|fs| {
        fs.tx(|tx| {
            let node = resolve(tx, path)?;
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

/// 可执行/库形态路径(首窗魔数断言的适用范围,避免对任意数据文件误报)。
fn is_exec_like_path(path: &str) -> bool {
    path.starts_with("/System/bin/")
        || path.starts_with("/System/lib/")
        || path.starts_with("/Apps/")
        || path.starts_with("/State/cache/")
}

// ---- 大文件首读断言(间歇错误数据取证) ----
//
// 系统内 ≥1MiB 的文件只有 ELF 库/可执行与打包共享镜像,首 16 字节必是
// 已知魔数。脱靶即取证:串口转储 + 飞行环 + 同节点复读比对 + 块层取证环,
// 一次失败现场即可判定出错层(文件页缓存 / 路径解析 / 记录数据)。
fn head_magic_ok(head: &[u8]) -> bool {
    head.len() >= 4
        && (&head[0..4] == b"\x7fELF"
            || head.starts_with(b"#!")
            || head.starts_with(b"FORMAOS-")
            // 字体文件(OTC/OTF/TTF TrueType/TTC 集合)
            || head.starts_with(b"OTTO")
            || head.starts_with(b"\x00\x01\x00\x00")
            || head.starts_with(b"ttcf"))
}

/// src: 0=路径页缓存首窗 1=node_id 直读 2=同节点复判复读
fn big_file_head_diag(src: u8, node: u64, size: u64, head: &[u8]) {
    static COUNT: AtomicU64 = AtomicU64::new(0);
    if COUNT.fetch_add(1, Ordering::Relaxed) >= 4 {
        return; // 每次启动只取证前 4 次,防刷屏
    }
    crate::flight::trace(36, ((src as u64) << 56) | (node & 0x00FF_FFFF_FFFF_FFFF));
    crate::idt::serial_line("[FSDIAG] big-file head magic wrong");
    crate::idt::serial_hex_line("[FSDIAG] src=", src as u64);
    crate::idt::serial_hex_line("[FSDIAG] node=", node);
    crate::idt::serial_hex_line("[FSDIAG] size=", size);
    let mut h8 = [0u8; 8];
    h8.copy_from_slice(&head[..8.min(head.len())]);
    crate::idt::serial_hex_line("[FSDIAG] head8=", u64::from_le_bytes(h8));
    // 同节点复判复读:独立事务再读同一 node 首 16 字节。
    let mut again = [0u8; 16];
    let ptr = TreePtr::<Node>::new(node as u32);
    let reread = with_fs(|fs| {
        fs.tx(|tx| {
            let n = tx.read_tree(ptr)?;
            if n.data().is_dir() || n.data().size() == 0 {
                return Ok(0usize);
            }
            tx.read_node(ptr, 0, &mut again, 0, 0)
        })
        .map_err(fs_error)
    });
    match reread {
        Ok(n2) if n2 >= 8 => {
            if again[..8] == head[..8.min(head.len())] {
                // 两次读到同样的错误字节:数据稳定错误 → 陈旧 node/记录指针,
                // 而非传输层瞬时错位。
                crate::idt::serial_line("[FSDIAG] reread same (stable wrong data)");
            } else {
                // 同一节点两次读出不同内容:下层(记录数据传输)非确定性。
                crate::idt::serial_line("[FSDIAG] reread DIFFERS (lower layer nondeterministic)");
                let mut h8b = [0u8; 8];
                h8b.copy_from_slice(&again[..8]);
                crate::idt::serial_hex_line("[FSDIAG] again8=", u64::from_le_bytes(h8b));
            }
        }
        Ok(_) => {
            crate::idt::serial_line("[FSDIAG] reread short");
        }
        Err(_) => {
            crate::idt::serial_line("[FSDIAG] reread failed");
        }
    }
    // 块层取证环:最近脱靶物理读的 (块号, 首 8 字节);同一块两条不同
    // 记录 = 物理层错误;一致 = 缓存陈旧槽或元数据解析错。
    crate::blkcache::diag_ring_dump();
}
/// Read directly by TreePtr id, bypassing path resolution entirely.
/// Returns `None` if the id is 0 (uncached) so callers fall back to path lookup.
pub fn read_at_by_node_id(
    node_id: u64,
    offset: u64,
    buf: &mut [u8],
) -> Option<Result<usize, FsError>> {
    if node_id == 0 {
        return None;
    }
    if buf.is_empty() {
        return Some(Ok(0));
    }
    let ptr = TreePtr::<Node>::new(node_id as u32);
    Some(with_fs(|fs| {
        fs.tx(|tx| {
            let node = tx.read_tree(ptr)?;
            let size = node.data().size();
            if offset >= size {
                return Ok(0);
            }
            let n = tx.read_node(ptr, offset, buf, 0, 0)?;
            // 大文件首读断言:fd 直读路径(exec 加载的主路径)不经过
            // 路径页缓存,此处是错误数据的必经观测点。
            if offset == 0 && size >= 1_000_000 && n >= 16 && !head_magic_ok(&buf[..16]) {
                big_file_head_diag(1, node_id, size, &buf[..16]);
            }
            Ok(n)
        })
            .map_err(fs_error)
    }))
}

/// Write directly by TreePtr id, bypassing path resolution entirely.
/// Returns `None` if the id is 0 (uncached) so callers fall back to path lookup.
pub fn write_at_by_node_id(
    node_id: u64,
    offset: u64,
    data: &[u8],
) -> Option<Result<usize, FsError>> {
    if node_id == 0 {
        return None;
    }
    invalidate_file_cache_node(node_id);
    let ptr = TreePtr::<Node>::new(node_id as u32);
    let r = with_fs(|fs| {
        fs.tx(|tx| tx.write_node(ptr, offset, data, 0, 0))
            .map_err(fs_error)
    });
    Some(r)
}

/// Resolve a path and return its TreePtr id for caching in the fd table.
/// Returns 0 if the path resolves to a directory or on any error.
pub fn resolve_node_id(path: &str) -> u64 {
    with_fs(|fs| {
        let v = fs.tx(|tx| -> SysResult<u64> {
            let node = resolve(tx, path)?;
            if node.data().is_dir() {
                return Ok(0u64);
            }
            // 双重解析断言:同一事务内再 resolve 一次,两次指向不同节点
            // = 目录元数据间歇损坏(HTree/块层),open 会拿到错误文件。
            let again = resolve(tx, path)?;
            if again.id() != node.id() {
                static RSLV_DIAG: AtomicU64 = AtomicU64::new(0);
                if RSLV_DIAG.fetch_add(1, Ordering::Relaxed) < 4 {
                    crate::flight::trace(39, node.id() as u64);
                    crate::idt::serial_line("[FSDIAG] resolve unstable");
                    crate::idt::serial_line(path);
                    crate::idt::serial_hex_line("[FSDIAG] node1=", node.id() as u64);
                    crate::idt::serial_hex_line("[FSDIAG] node2=", again.id() as u64);
                    crate::blkcache::diag_ring_dump();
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
                            // 首窗断言:可执行/库路径的首窗必是已知魔数。
                            // 此处观测路径页缓存填充路径的错误数据。
                            if win_off == 0 && n >= 16 && !head_magic_ok(&win_buf[..16]) && is_exec_like_path(path) {
                                big_file_head_diag(0, node, 0, &win_buf[..16]);
                            }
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
                            cur_data[..cur_len].copy_from_slice(&win_buf[rel..rel + cur_len]);
                        }
                        Ok(_) => {}
                        Err(e) => {
                            crate::idt::serial_line("[RedoxFS] page-cache fill failed");
                            return Err(e);
                        }
                    }
                }
                (cur_len, cur_data, 0u64)
            }
        };

        // 首页断言(缓存命中路径):命中槽若非已知魔数 = 陈旧/损坏槽。
        if page == 0 && len >= 16 && cached_node != 0 && !head_magic_ok(&data[..16]) && is_exec_like_path(path) {
            big_file_head_diag(3, cached_node, 0, &data[..16]);
        }

        if in_page >= len {
            break;
        }
        let available = (len - in_page).min(take);
        buf[done..done + available].copy_from_slice(&data[in_page..in_page + available]);
        done += available;
        if available < take {
            break;
        }
    }
    Ok(done)
}

pub fn mount() -> Result<(), FsError> {
    let disk = FormaDisk::new();
    crate::idt::serial_line("[MOUNT] blkcache inited");
    // header 扫描限定卷首(block_opt=Some(0)):卷格式化时 header ring 就写在
    // 卷块 0..32,无界扫描会越界读盘尾(每次读 5s AHCI 超时,探测未格式化盘
    // 时近乎挂死)。
    let fs = match RedoxFileSystem::open(disk, None, Some(0), true) {
        Ok(fs) => fs,
        Err(e) => {
            crate::idt::serial_line("[MOUNT] open failed");
            crate::idt::serial_hex_line("[MOUNT] errno=", e.errno as u64);
            return Err(fs_error(e));
        }
    };
    *REDOX.lock() = Some(fs);
    Ok(())
}

/// 快照恢复后的重挂载:丢弃内存世代/分配器状态,从磁盘重新打开。
/// 调用方须保证此时无打开文件(restore 语义:整树回滚,open fd 失效)。
pub fn remount() -> Result<(), FsError> {
    mount()
}

pub fn mounted() -> bool {
    REDOX.lock().is_some()
}

// -----------------------------------------------------------------------
// P1 数据卷适配(redoxfs 专属部分)
//
// 卷表/路由//Volumes 合成在 vfs::volumes(文件系统无关的通用层)。
// 本层只负责:redoxfs 实例的登记(volume_open/close)与按盘号访问
// (with_volume_fs)。路径路由经 volumes::route 完成。
// -----------------------------------------------------------------------

/// 每数据卷一个 redoxfs 实例(与 ROOT 平行的登记表)。
struct VolumeFs {
    disk: usize,
    fs: SpinLock<Option<RedoxFileSystem<FormaDisk>>>,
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
    // header 扫描限定卷首(同根卷:越界扫描会在 FAT/未格式化盘上挂死)
    let fs = RedoxFileSystem::open(FormaDisk::volume(disk), None, Some(0), true)
        .map_err(fs_error)?;
    let mut reg = VOLUME_FS.lock();
    if reg.iter().any(|v| v.disk == disk) {
        return Err(FsError::InvalidArg);
    }
    reg.push(VolumeFs { disk, fs: SpinLock::new(Some(fs)) });
    Ok(())
}

/// 关闭数据卷实例(调用前 blkcache 已 flush)。
pub fn volume_close(disk: usize) -> Result<(), FsError> {
    let mut reg = VOLUME_FS.lock();
    let idx = reg.iter().position(|v| v.disk == disk).ok_or(FsError::NotFound)?;
    reg.remove(idx);
    Ok(())
}

/// 按盘号访问数据卷 redoxfs 实例(卷内相对路径,由 volumes 层路由给出)。
pub fn with_volume_fs<R>(
    disk: usize,
    f: impl FnOnce(&mut RedoxFileSystem<FormaDisk>, &str) -> Result<R, FsError>,
) -> Result<R, FsError> {
    let reg = VOLUME_FS.lock();
    let entry = reg.iter().find(|v| v.disk == disk).ok_or(FsError::Io)?;
    let mut guard = entry.fs.lock();
    let fs = guard.as_mut().ok_or(FsError::Io)?;
    f(fs, "")
}

/// 卷名标记文件(卷根内):持久化卷名,卸载/重启后重挂仍保留原名。
const VOLUME_NAME_FILE: &str = "/.forma-volname";

/// 读卷名标记;无标记返回 None。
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

/// 写卷名标记(改名时持久化)。根节点 id 恒为 1(redoxfs 约定)。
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

/// 双路径版本(rename/hardlink):两路径必须同卷(或都在根卷)。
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

/// 拆解路径为卷内路径(根路径原样)。委托通用层。
pub fn vol_rel(path: &str) -> &str {
    crate::volumes::vol_rel(path)
}



pub struct RedoxFs;

/// 单次路径解析(lookup 的实体,便于计时包装)。
fn redox_lookup(fs: &RedoxFs, path: &str) -> Result<VfsInode, FsError> {
    let rel = vol_rel(path);
    with_fs_at(path, |inner, rel| {
        // Path lookup is also used for POSIX existence checks.  Preserve
        // the not-found distinction; collapsing it to EIO prevents
        // touch/open(O_CREAT) from ever reaching the create path.
        let node = match inner.tx(|tx| resolve(tx, rel)) {
            Ok(n) => n,
            Err(e) => {
                return Err(FsError::NotFound);
            }
        };
        let data = node.data();
        let kind = if data.is_dir() {
            InodeKind::Directory
        } else if data.is_symlink() {
            InodeKind::Symlink
        } else {
            InodeKind::File
        };
        Ok(VfsInode {
            ino: node.id() as u64,
            kind,
            size: data.size(),
            nlink: data.links().min(u16::MAX as u32) as u16,
            uid: data.uid(),
            gid: data.gid().min(u16::MAX as u32) as u16,
            mode: data.mode() & Node::MODE_PERM,
            ctime: data.ctime().0,
            mtime: data.mtime().0,
        })
    })
}

impl VfsFileSystem for RedoxFs {
    fn exists(&self, path: &str) -> bool {
        self.lookup(path).is_ok()
    }

    fn lookup(&self, path: &str) -> Result<VfsInode, FsError> {
        // FAT 数据卷分派
        if let Some(disk) = crate::volumes::fat_disk_of(path) {
            return crate::datafs::lookup(disk, crate::volumes::vol_rel(path));
        }
        let t0 = crate::time::now_ns();
        crate::blkcache::diag_reset();
        let r = redox_lookup(self, path);
        let (reads, misses) = crate::blkcache::diag_read();
        let us = (crate::time::now_ns() - t0) / 1000;
        // 启动遥测:仅记录慢解析(≥8ms),防打点刷爆飞行环。
        if us >= 8000 {
            let arg = (us.min(0xFFFFF) << 20) | ((reads.min(0xFFFF) as u64) << 8) | (misses.min(0xFF) as u64);
            crate::flight::trace(26, arg);
        }
        r
    }

    fn read_at(&self, path: &str, offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
        if buf.is_empty() {
            return Ok(0);
        }
        // FAT 数据卷分派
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
        // FAT 数据卷分派
        if let Some(disk) = crate::volumes::fat_disk_of(path) {
            return crate::datafs::write_at(disk, crate::volumes::vol_rel(path), offset, data);
        }
        with_fs_at(path, |fs, rel| {
            fs.tx(|tx| {
                let node = resolve(tx, rel)?;
                if node.data().is_dir() {
                    return Err(sys_error(FsError::IsDir));
                }
                invalidate_file_cache_node(node.id() as u64);
                // mtime 经 write_node 的自带参数在它内部那份 node 副本上生效：
                // 此处绝不能再对外层 resolve 出的副本 set_mtime+sync_tree ——
                // write_node 内部会重新 read_tree 并独立 sync，外层再 sync 一份
                // 陈旧副本会把 size/mtime 回写成写之前的值（运行时新建文件
                // size=0、缩短重写残留旧尾巴）。
                tx.write_node(node.ptr(), offset, data, crate::time::realtime_secs(), 0)
            })
            .map_err(fs_error)
        })
    }

    fn append(&self, path: &str, data: &[u8]) -> Result<usize, FsError> {
        // FAT 数据卷分派
        if let Some(disk) = crate::volumes::fat_disk_of(path) {
            return crate::datafs::append(disk, crate::volumes::vol_rel(path), data);
        }
        with_fs_at(path, |fs, rel| {
            fs.tx(|tx| {
                let node = resolve(tx, rel)?;
                invalidate_file_cache_node(node.id() as u64);
                let size = node.data().size();
                // 同 write_at：mtime 走 write_node 参数，不做外层二次 sync。
                tx.write_node(node.ptr(), size, data, crate::time::realtime_secs(), 0)
            })
            .map_err(fs_error)
        })
    }

    fn truncate(&self, path: &str, len: u64) -> Result<(), FsError> {
        // FAT 数据卷分派(截断到 0 后由上层写回;POSIX ftruncate 语义由
        // 调用方保证——FAT 仅支持全量截断,部分截断按全量处理后再写回)
        if let Some(disk) = crate::volumes::fat_disk_of(path) {
            let rel = crate::volumes::vol_rel(path);
            if len == 0 {
                return crate::datafs::truncate(disk, rel, len);
            }
            // 部分截断:读旧数据→截断→写回
            let mut data = alloc::vec![0u8; len as usize];
            let _ = crate::datafs::read_at(disk, rel, 0, &mut data);
            crate::datafs::truncate(disk, rel, 0)?;
            let _ = crate::datafs::write_at(disk, rel, 0, &data);
            return Ok(());
        }
        with_fs_at(path, |fs, rel| {
            fs.tx(|tx| {
                let node = resolve(tx, rel)?;
                invalidate_file_cache_node(node.id() as u64);
                // 同 write_at：truncate_node 内部独立 read+sync，外层二次
                // sync 会把 truncate 前的 size 写回去。
                tx.truncate_node(node.ptr(), len, crate::time::realtime_secs(), 0)
            })
            .map_err(fs_error)
        })
    }

    fn create(&self, path: &str) -> Result<(), FsError> {
        // FAT 数据卷分派
        if let Some(disk) = crate::volumes::fat_disk_of(path) {
            return crate::datafs::create(disk, crate::volumes::vol_rel(path));
        }
        let rel = vol_rel(path);
        let (parent, name) = parent_and_name(rel).ok_or(FsError::InvalidArg)?;
        // Stamp ctime/mtime with the RTC-derived wall clock; passing 0 left
        // every runtime-created file at the Unix epoch ("Jan 1 1970" in ls).
        let now = crate::time::realtime_secs();
        with_fs_at(path, |fs, _rel| {
            fs.tx(|tx| {
                let parent = resolve(tx, parent)?;
                tx.create_node(parent.ptr(), name, Node::MODE_FILE | 0o644, now, 0)
                    .map(|_| ())
            })
            .map_err(fs_error)
        })
    }

    fn unlink(&self, path: &str) -> Result<(), FsError> {
        // FAT 数据卷分派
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
        // FAT 数据卷分派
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
        self.unlink(path)
    }

    fn rename(&self, old: &str, new: &str) -> Result<(), FsError> {
        // FAT 数据卷分派(同卷内)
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
        // FAT 数据卷分派:无权限位,静默接受(POSIX FAT 语义)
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
        // FAT 数据卷分派:时间戳随写路径更新,此处静默接受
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
        // FAT 数据卷分派:无属主,静默接受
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

        let disk_size = fs.disk.size();
        let old_size = fs.header.size();
        let old_blocks = old_size / redoxfs::BLOCK_SIZE;
        let new_blocks = new_size / redoxfs::BLOCK_SIZE;

        if new_blocks == old_blocks {
            return Ok(());
        }

        let (start, end, shrink) = if new_blocks < old_blocks {
            (new_blocks, old_blocks, true)
        } else {
            (old_blocks, new_blocks, false)
        };

        unsafe {
            let allocator = fs.allocator_mut();
            for index in start..end {
                let addr = BlockAddr::new(index, BlockMeta::default());
                if shrink {
                    allocator.allocate_exact(addr);
                } else {
                    allocator.deallocate(addr);
                }
            }
        }

        fs.tx(|tx| {
            tx.header.size = new_blocks.into();
            Ok(())
        }).map_err(fs_error)?;

        Ok(())
    }

    fn readdir(&self, path: &str, start: usize, out: &mut [u8]) -> (usize, usize) {
        // FAT 数据卷分派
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
        // FAT 数据卷分派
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
                    let needed = name.len() + 2;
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
}
