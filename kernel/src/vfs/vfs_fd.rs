// vfs_fd.rs — 打开文件描述（vfd）表。
//
// 2026-10-28（L2，架构审阅 C2 / P1-9a）：
// 旧实现是 `static FDS: SpinLock<Vec<Fd>>`——全系统所有打开文件共用一把
// 自旋锁，且 `offset` 是非原子的 u64（读改写会丢更新）。现在：
//
//   * 表**按需分块**（`FDS_CHUNK` 槽/块，块从内核堆分配、地址稳定），不再有
//     "全表一把锁"，也不再为未用到的句柄白占静态 BSS；每个 fd 只在自己被
//     打开/关闭/查询元数据时短暂取自己的元数据锁；
//   * `offset` 是 `AtomicU64`，顺序读写用 CAS 推进（`advance`），
//     `lseek` 用 store；并发读写同一 fd 不再互相覆盖偏移；
//   * 写后缓冲（wbuf）挂在 fd 自己的元数据里，不再走全局 BTreeMap；
//   * dup/fork 共享同一个 vfd → 共享同一份 offset 与缓冲（POSIX
//     open-file description 语义不变）。
//
// 用户可见的 fd 号仍由进程能力表的槽位决定（`CapObject::File(vfd)`），
// 所以 ABI、fd 编号语义、磁盘布局都不变。

use super::{
    resolve_into, Errno, MAX_PATH, O_APPEND, O_CREAT, O_DIRECTORY, O_EXCL, O_NOFOLLOW, O_RDONLY,
    O_RDWR, O_TRUNC, O_WRONLY,
};
use crate::fs_driver::FsBackend;
use crate::sync::SpinLock;
use alloc::boxed::Box;
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64, AtomicUsize, Ordering};

/// vfd 表容量。与 Linux 的 `RLIMIT_NOFILE` 默认值一致；溢出返回 EMFILE。
/// 句柄表按块（chunk）增长，而不是固定 1024 个静态槽：
/// `RLIMIT_NOFILE` 默认 4096，固定 1024 会把"能开的 fd 数"卡在全局表上，
/// 而且 1024×MAX_PATH 的静态数组白占 BSS。块指针数组本身无锁（AtomicPtr），
/// `get()` 仍只做地址换算 + used 检查。
const FDS_CHUNK: usize = 256;
/// 65536 与 sandbox `max_fds` 的上界一致。
const FDS_MAX_CHUNKS: usize = 256;

/// fd 的可变元数据：只在拥有它的操作里短暂加锁。
pub(super) struct FdMeta {
    pub(super) backend: FsBackend,
    pub(super) path: [u8; MAX_PATH],
    pub(super) pathlen: u16,
    /// Cached RedoxFS node id (TreePtr block id)。0 = 未缓存/不适用。
    pub(super) node_id: u64,
    /// 路径已被 unlink：fd 只能经 node id 访问（POSIX open-file 身份）。
    pub(super) unlinked: bool,
    /// 写后缓冲（见 vfs_wbuf）：与 vfd 同生命周期，dup/fork 共享。
    pub(super) wbuf: Option<Box<super::wbuf::Wbuf>>,
}

impl FdMeta {
    const fn empty() -> Self {
        FdMeta {
            backend: FsBackend::Redox,
            path: [0u8; MAX_PATH],
            pathlen: 0,
            node_id: 0,
            unlinked: false,
            wbuf: None,
        }
    }
    pub(super) fn path_bytes(&self) -> &[u8] {
        &self.path[..self.pathlen as usize]
    }
    fn set_path(&mut self, path: &[u8]) {
        let n = path.len().min(MAX_PATH);
        self.path = [0u8; MAX_PATH];
        self.path[..n].copy_from_slice(&path[..n]);
        self.pathlen = n as u16;
    }
}

pub(super) struct Fd {
    used: AtomicBool,
    /// 引用计数(dup/fork 共享)。u32：u16 会在大量 dup 后饱和。
    refcnt: AtomicU32,
    /// 内核 open flags（低 8 位；O_APPEND 等可变位由 fcntl 改）。
    flags: AtomicU32,
    offset: AtomicU64,
    meta: SpinLock<FdMeta>,
}

impl Fd {
    const fn empty() -> Self {
        Fd {
            used: AtomicBool::new(false),
            refcnt: AtomicU32::new(0),
            flags: AtomicU32::new(0),
            offset: AtomicU64::new(0),
            meta: SpinLock::new(FdMeta::empty()),
        }
    }
}

struct ChunkSlot(AtomicPtr<Fd>);
unsafe impl Sync for ChunkSlot {}

static CHUNKS: [ChunkSlot; FDS_MAX_CHUNKS] =
    [const { ChunkSlot(AtomicPtr::new(core::ptr::null_mut())) }; FDS_MAX_CHUNKS];
/// 已确保存在的块数（0..=FDS_MAX_CHUNKS，只增不减）。
static CHUNK_COUNT: AtomicUsize = AtomicUsize::new(0);

#[inline]
fn chunk_ptr(c: usize) -> Option<*mut Fd> {
    if c >= FDS_MAX_CHUNKS {
        return None;
    }
    let p = CHUNKS[c].0.load(Ordering::Acquire);
    if p.is_null() {
        None
    } else {
        Some(p)
    }
}

/// 确保第 `c` 块存在：按需从内核堆分配，块地址稳定、永不搬移。
fn ensure_chunk(c: usize) -> Option<*mut Fd> {
    if let Some(p) = chunk_ptr(c) {
        return Some(p);
    }
    if c >= FDS_MAX_CHUNKS {
        return None;
    }
    // 直接从 PMM 取连续帧，**永不释放**。
    //
    // 旧实现用 `Box<[Fd]>`（内核堆 extent）。现场（SMP 停摆）：
    // `Fd.meta` 的锁 owner 被写成代码字节，且该帧 `frame_in_use=0` —— 堆
    // extent 被某次野 free 还给 PMM，随后被数据缓冲复用，把全局 fd 表里的
    // 锁踩坏。fd 表是全局关键结构，不能受堆空闲链错误影响。
    let bytes = FDS_CHUNK * core::mem::size_of::<Fd>();
    let frames = (bytes + crate::pmm::PAGE_SIZE - 1) / crate::pmm::PAGE_SIZE;
    let phys = match crate::pmm::alloc_kind(crate::pmm::FrameKind::Contig(frames)) {
        Some(p) => p,
        None => return None,
    };
    let p = crate::vmm::phys_win(phys) as *mut Fd;
    for i in 0..FDS_CHUNK {
        unsafe { core::ptr::write(p.add(i), Fd::empty()) };
    }
    match CHUNKS[c].0.compare_exchange(
        core::ptr::null_mut(),
        p,
        Ordering::AcqRel,
        Ordering::Acquire,
    ) {
        Ok(_) => {
            CHUNK_COUNT.fetch_max(c + 1, Ordering::Release);
            Some(p)
        }
        Err(existing) => {
            // 别的核先装上了同一块：回收自己这份（未发布，可安全还 PMM）。
            crate::pmm::free_frames(phys, frames);
            Some(existing)
        }
    }
}

/// fd 号 → 槽位（不做 used 检查；块尚未分配则 None）。
#[inline]
fn slot(fdno: usize) -> Option<&'static Fd> {
    let c = fdno / FDS_CHUNK;
    let p = chunk_ptr(c)?;
    Some(unsafe { &*p.add(fdno % FDS_CHUNK) })
}

/// 进入用户态之前预分配第一块（见 `service_fs::init`）。失败不致命：
/// 首次 open 时还会再试一次，只是把分配挪回 syscall 路径。
pub(crate) fn init_table() {
    let _ = ensure_chunk(0);
}

/// 取一个已打开 fd 的句柄（无全局锁：只做地址换算 + used 检查）。
fn get(fdno: usize) -> Result<&'static Fd, Errno> {
    let f = slot(fdno).ok_or(Errno::EBADF)?;
    if !f.used.load(Ordering::Acquire) {
        return Err(Errno::EBADF);
    }
    Ok(f)
}

pub(super) fn with_fd<R>(
    fdno: usize,
    f: impl FnOnce(&mut FdMeta) -> Result<R, Errno>,
) -> Result<R, Errno> {
    let e = get(fdno)?;
    let mut meta = e.meta.lock();
    f(&mut meta)
}

/// 分配一个空闲槽（CAS 认领，无全局扫描锁；现有块满了再按需开新块）。
fn alloc_fd() -> Result<usize, Errno> {
    let count = CHUNK_COUNT.load(Ordering::Acquire);
    for c in 0..count {
        if let Some(p) = chunk_ptr(c) {
            for off in 0..FDS_CHUNK {
                let i = c * FDS_CHUNK + off;
                if i < 3 {
                    continue;
                }
                let e = unsafe { &*p.add(off) };
                if e.used
                    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Relaxed)
                    .is_ok()
                {
                    return Ok(i);
                }
            }
        }
    }
    if count < FDS_MAX_CHUNKS {
        if let Some(p) = ensure_chunk(count) {
            for off in 0..FDS_CHUNK {
                let i = count * FDS_CHUNK + off;
                let e = unsafe { &*p.add(off) };
                if e.used
                    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Relaxed)
                    .is_ok()
                {
                    return Ok(i);
                }
            }
        }
    }
    Err(Errno::EMFILE)
}

fn init_slot(fdno: usize, flags: u8, backend: FsBackend, path: &[u8]) {
    let Some(e) = slot(fdno) else { return };
    e.refcnt.store(1, Ordering::Relaxed);
    e.flags.store(flags as u32, Ordering::Relaxed);
    e.offset.store(0, Ordering::Relaxed);
    {
        let mut m = e.meta.lock();
        *m = FdMeta::empty();
        m.backend = backend;
        m.set_path(path);
    }
    // used 已在 alloc_fd 里置位；元数据在此之后才被别的线程看到，
    // 而 fd 号要等 open 返回才交给调用方，所以这里不再需要额外屏障。
}

pub fn open(path: &str, flags: u8, mode: u32) -> Result<usize, Errno> {
    let mut abs_buf = [0u8; MAX_PATH];
    let abs_len = resolve_into(path, &mut abs_buf)?;
    let abs = core::str::from_utf8(&abs_buf[..abs_len]).map_err(|_| Errno::EINVAL)?;
    let backend = FsBackend::for_path(abs);
    // Service backends (/dev /sys): parent-search check would issue
    // a stat rpc that collides with the OP_OPEN rpc below on replay;
    // they are readonly and OP_OPEN already checks existence, so
    // skip the parent-search check for them.
    if !backend.is_service() {
        super::check_parent_search(abs)?;
    }
    let access = flags & 0x03;
    if access != O_RDONLY && access != O_WRONLY && access != O_RDWR {
        return Err(Errno::EINVAL);
    }
    if access != O_RDONLY || flags & (O_CREAT | O_TRUNC | O_APPEND) != 0 {
        super::ensure_mutable_path(abs)?;
    }
    // 服务后端(/dev /sys)不做内核侧只读拦截:可写性由服务端响应的
    // mode(0666/0444)+ check_access 决定,写操作经 OP_WRITE 转发。
    if backend.readonly() && !backend.is_service() && access != O_RDONLY {
        return Err(Errno::EROFS);
    }
    // 服务后端（/dev→devmgr、/sys→sysmgr）：单次 OP_OPEN rpc 合并
    // exists+is_dir 校验。open 内不再出现多个 rpc 调用点——每个 rpc
    // 等待（睡 1 tick + 回退 RIP 重启 syscall）后重跑时，多调用点会
    // 互相踩 LAST_HEAD 导致无限提交；单次 rpc 则重跑幂等收敛。
    if backend.is_service() {
        let st = match backend.svc_open_check(abs) {
            Ok(st) => st,
            Err(e) => {
                static SHOWN: core::sync::atomic::AtomicU32 =
                    core::sync::atomic::AtomicU32::new(0);
                if SHOWN.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 8 {
                    let code = match e {
                        Errno::ENOENT => 2u64,
                        Errno::ENODEV => 19,
                        Errno::EACCES => 13,
                        Errno::EIO => 5,
                        Errno::EAGAIN => 11,
                        _ => 100,
                    };
                    crate::diag::emit(
                        crate::diag::Domain::Vfs,
                        0x56,
                        code,
                        abs.len() as u64,
                        crate::sched::current_pid() as u64,
                    );
                }
                return Err(e);
            }
        };
        if flags & O_DIRECTORY != 0 && !st.is_dir {
            return Err(Errno::ENOTDIR);
        }
        if st.is_dir && (access == O_WRONLY || access == O_RDWR) {
            return Err(Errno::EISDIR);
        }
        // 服务端只读（readonly 已拦写）；目录/设备以 O_RDONLY 打开，
        // offset 恒 0（O_APPEND 无意义）。O_CREAT 由 readonly 拒绝。
        let fd = alloc_fd()?;
        init_slot(fd, flags, backend, &abs_buf[..abs_len]);
        return Ok(fd);
    }

    // 写后缓冲：open 之后马上要读 inode 元数据（exists/size/O_TRUNC/
    // O_APPEND），同路径的未下发数据必须先落盘，否则 size 与内容都是旧的。
    super::wbuf::flush_path(abs)?;
    // 单次解析复用：exists/is_dir/DAC 检查/node-id 缓存全部由同一次
    // lookup 的 inode 元数据推导。此前每个 open 触发 5-7 次独立路径
    // 解析（exists、is_dir、check_access×2-3、resolve_node_id），每次
    // resolve 都是完整 redoxfs htree 遍历（QEMU TCG 下 ~4ms/次）。
    let ino = match backend.lookup(abs) {
        Ok(i) => Some(i),
        Err(_) => None,
    };
    // O_NOFOLLOW：末段是符号链接 → ELOOP（不跟随）。Forma 的 FS 后端
    // 默认会在边界跟随链接，所以这里必须在 lookup 之前用 no-follow 版本判断。
    if flags & O_NOFOLLOW != 0 {
        if let Ok(i) = backend.lookup_no_follow(abs) {
            if matches!(i.kind, crate::inode::InodeKind::Symlink) {
                return Err(Errno::ELOOP);
            }
        }
    }
    // O_DIRECTORY：不是目录 → ENOTDIR（O_CREAT 新建的文件也同理）。
    if flags & O_DIRECTORY != 0 && !ino.as_ref().map(|i| i.is_dir()).unwrap_or(false) {
        return Err(Errno::ENOTDIR);
    }
    let creds = crate::security::current();
    // 与 check_access 同语义的 DAC 判定（含拒绝审计），但复用已解析 inode。
    let check = |ino: &crate::inode::Inode, acc: crate::security::Access| -> Result<(), Errno> {
        if crate::security::allows(creds, ino.uid, ino.gid, ino.mode, acc) {
            Ok(())
        } else {
            crate::audit::record("access", abs, false, "EACCES");
            Err(Errno::EACCES)
        }
    };
    if ino.is_none() {
        if flags & O_CREAT != 0 && !backend.readonly() {
            super::check_parent_access(abs)?;
            // mode 应用 umask:VFS 层统一做一次(调用方传的可能是原始
            // mode)。umask 再取一次是幂等的。
            let fmode = (mode & 0o7777) & !(crate::security::current().umask as u32);
            backend.create(abs, fmode)?;
            super::set_creator_owner(abs);
            super::inherit_parent_sgid(abs, false);
        } else {
            return Err(Errno::ENOENT);
        }
    } else {
        let ino = ino.as_ref().unwrap();
        if flags & O_CREAT != 0 && flags & O_EXCL != 0 {
            return Err(Errno::EEXIST);
        }
        let is_dir = matches!(ino.kind, crate::inode::InodeKind::Directory);
        if is_dir {
            if access == O_WRONLY || access == O_RDWR {
                return Err(Errno::EISDIR);
            }
            check(ino, crate::security::Access::Read)?;
            check(ino, crate::security::Access::Execute)?;
        }
        if flags & O_TRUNC != 0 && access != O_RDONLY {
            check(ino, crate::security::Access::Write)?;
        }
        if access != O_RDONLY {
            check(ino, crate::security::Access::Write)?;
        } else {
            check(ino, crate::security::Access::Read)?;
        }
    }
    if flags & O_TRUNC != 0 && access != O_RDONLY {
        backend.truncate(abs, 0)?;
        super::clear_priv_bits_on_write(abs);
    }
    let offset = if flags & O_APPEND != 0 {
        match ino.as_ref() {
            Some(i) => i.size,
            // O_CREAT 新建：size 恒 0。
            None => backend.stat(abs).map(|s| s.size).unwrap_or(0),
        }
    } else {
        0
    };
    let fd = alloc_fd()?;
    init_slot(fd, flags, backend, &abs_buf[..abs_len]);
    if let Some(e) = slot(fd) {
        e.offset.store(offset, Ordering::Relaxed);
    }
    // Cache the RedoxFS node id for regular readable files to avoid re-resolving
    // the path on every read syscall.
    // 缓存 RedoxFS node id 供 mmap / read 快速路径使用。
    // 文件系统无关：经 FileSystem 的 node-id 接口解析，换文件系统只需换实现。
    // 已由单次 lookup 拿到 inode 时直接复用，不再二次 resolve。
    let ino_is_dir = ino
        .as_ref()
        .map(|i| matches!(i.kind, crate::inode::InodeKind::Directory));
    // 数据卷（/Volumes/<name>/…）的节点号属于卷内 FS 的编号空间，根 FS 的
    // 按节点号读路径（read_at_by_node_id）会读到别的文件；卷内文件一律
    // 不缓存节点号，退回按路径读写。
    let on_volume = crate::volumes::route(abs).is_some();
    let node_id = if backend == FsBackend::Redox && ino_is_dir != Some(true) && !on_volume {
        match ino.as_ref() {
            Some(i) if !matches!(i.kind, crate::inode::InodeKind::Directory) => i.ino,
            // O_CREAT 新建路径：lookup 未命中，仍需解析一次。
            _ => backend.resolve_node_id(abs),
        }
    } else {
        0
    };
    {
        if let Some(e) = slot(fd) {
            let mut m = e.meta.lock();
            m.node_id = node_id;
        }
    }
    // POSIX open-file 身份：让后端在该节点最后一个 close 之前不回收它
    // （unlink 后已打开 fd 仍可读）。
    backend.open_node(node_id);
    Ok(fd)
}

/// Open `path` relative to an already-open directory description.
pub fn open_at(dirfd: usize, path: &str, flags: u8, mode: u32) -> Result<usize, Errno> {
    if path.starts_with('/') {
        return open(path, flags, mode);
    }
    let snap = snapshot_fd(dirfd)?;
    if !snap.backend.is_dir(snap.path_str()) {
        return Err(Errno::ENOTDIR);
    }
    let mut joined = [0u8; MAX_PATH];
    let base = &snap.path[..snap.pathlen as usize];
    let mut len = base.len();
    if len >= MAX_PATH {
        return Err(Errno::ENAMETOOLONG);
    }
    joined[..len].copy_from_slice(base);
    if len > 1 && joined[len - 1] != b'/' {
        joined[len] = b'/';
        len += 1;
    }
    if len + path.len() > MAX_PATH {
        return Err(Errno::ENAMETOOLONG);
    }
    joined[len..len + path.len()].copy_from_slice(path.as_bytes());
    let joined = core::str::from_utf8(&joined[..len + path.len()]).map_err(|_| Errno::EINVAL)?;
    open(joined, flags, mode)
}

pub fn close(fd: usize) -> Result<(), Errno> {
    let e = get(fd)?;
    // close 是数据的最后一个落点：先下发本 fd 的写后缓冲。
    // 失败不阻止关闭——缓冲仍留在 fd 里，等下一次一致性点重试。
    let _ = super::wbuf::flush_fd(fd);
    if e.refcnt.load(Ordering::Acquire) > 1 {
        e.refcnt.fetch_sub(1, Ordering::AcqRel);
        return Ok(());
    }
    // 最后一个引用：先取后端/节点身份，清元数据、再让出槽位。
    //
    // 顺序很重要：若先 `used=false`，另一个线程可能立刻 alloc_fd 抢到该槽并
    // 写入新路径，随后这里 `*meta = empty()` 会把**新 fd** 的路径抹掉。
    // 先清、后放行则 alloc 只能在元数据干净之后才看得到这个槽。
    let (backend, node_id) = {
        let m = e.meta.lock();
        (m.backend, m.node_id)
    };
    *e.meta.lock() = FdMeta::empty();
    e.refcnt.store(0, Ordering::Relaxed);
    e.flags.store(0, Ordering::Relaxed);
    e.offset.store(0, Ordering::Relaxed);
    e.used.store(false, Ordering::Release);
    // POSIX open-file 身份收尾：最后一个引用关闭才允许后端回收节点。
    backend.close_node(node_id);
    Ok(())
}

pub fn dup(fd: usize) -> Result<usize, Errno> {
    let e = get(fd)?;
    e.refcnt.fetch_add(1, Ordering::AcqRel);
    Ok(fd)
}

pub fn fd_path(fd: usize, out: &mut [u8; MAX_PATH]) -> Result<usize, Errno> {
    with_fd(fd, |m| {
        let n = m.pathlen as usize;
        out[..n].copy_from_slice(m.path_bytes());
        Ok(n)
    })
}

/// 返回 fd 缓存的 node id（open 时解析）；非 Redox 或目录为 0。
/// 文件系统无关：node id 仅作为不透明句柄传给 FileSystem 的 node-id 接口。
pub fn fd_node_id(fd: usize) -> u64 {
    with_fd(fd, |m| Ok::<u64, Errno>(m.node_id)).unwrap_or(0)
}

/// fcntl F_GETFL：返回 fd 的内核 open flags（user ABI 值由调用层转换）。
pub fn get_flags(fd: usize) -> Result<u8, Errno> {
    let e = get(fd)?;
    Ok(e.flags.load(Ordering::Acquire) as u8)
}

/// fcntl F_SETFL：置/清内核 open flags 位（调用层只传 O_APPEND 这类
/// 可动态改的位；O_NONBLOCK 内核暂无语义，调用层不传入）。
pub fn set_flags(fd: usize, add: u8, remove: u8) -> Result<(), Errno> {
    let e = get(fd)?;
    // O_APPEND 会改变后续写的落点（EOF 而不是 fd 偏移）：先把已聚合的
    // 缓冲落下，否则追加会插到未下发数据之前，两段数据错位。
    let _ = super::wbuf::flush_fd(fd);
    let cur = e.flags.load(Ordering::Acquire);
    let next = (cur | add as u32) & !(remove as u32);
    e.flags.store(next, Ordering::Release);
    Ok(())
}

/// Snapshot of copyable fd fields for backend calls outside any fd lock.
/// Service backends (/dev /sys) rpc yields; calling them while holding
/// the metadata lock would deadlock on re-entry.
pub(super) struct FdSnap {
    pub backend: FsBackend,
    pub path: [u8; MAX_PATH],
    pub pathlen: u16,
    pub offset: u64,
    pub node_id: u64,
    pub flags: u8,
    pub unlinked: bool,
}

impl FdSnap {
    pub(super) fn path_str(&self) -> &str {
        core::str::from_utf8(&self.path[..self.pathlen as usize]).unwrap_or("")
    }
}

pub(super) fn snapshot_fd(fdno: usize) -> Result<FdSnap, Errno> {
    let e = get(fdno)?;
    let offset = e.offset.load(Ordering::Acquire);
    let flags = e.flags.load(Ordering::Acquire) as u8;
    let m = e.meta.lock();
    let mut p = [0u8; MAX_PATH];
    let n = m.pathlen as usize;
    p[..n].copy_from_slice(m.path_bytes());
    Ok(FdSnap {
        backend: m.backend,
        path: p,
        pathlen: m.pathlen,
        offset,
        node_id: m.node_id,
        flags,
        unlinked: m.unlinked,
    })
}

pub(super) fn set_offset(fdno: usize, off: u64) -> Result<(), Errno> {
    let e = get(fdno)?;
    e.offset.store(off, Ordering::Release);
    Ok(())
}

pub(super) fn offset(fdno: usize) -> Result<u64, Errno> {
    Ok(get(fdno)?.offset.load(Ordering::Acquire))
}

/// **预留**一段文件偏移：返回本次 IO 的起点，然后把 offset 原子推进 len。
///
/// 这是 POSIX 对「同一 fd 上并发 read/write」的保证：每次调用拿到互不重叠
/// 的区间，短读/短写再 `unreserve` 归还没用掉的部分。旧实现是
/// 「snapshot 读 offset → 做 IO → store 新 offset」，两个线程会拿到同一个
/// 起点、后写覆盖先写（丢数据），而且后完成的那个还会把 offset 改小。
pub(super) fn reserve(fdno: usize, len: u64) -> Result<u64, Errno> {
    let e = get(fdno)?;
    Ok(e.offset.fetch_add(len, Ordering::AcqRel))
}

/// 归还预留但没用掉的长度（短读/短写/失败）。
///
/// **不得下溢**（0005 §12.78）：偏移在 I/O 途中被别的路径（close/reopen、
/// pread 的 lseek 恢复）改小时，`fetch_sub` 会把 u64 回绕成 2^64-len，
/// 后续读到 `off=0xffff...ffe0` → 服务端按 `off >= len` 直接 EOF，进程
/// 从此读不到该文件（forktest B 的 `/proc/meminfo` 复读 0 字节）。
/// 用 fetch_update 做饱和减法，同时保留"偏移被动过"的取证。
pub(super) fn unreserve(fdno: usize, len: u64) -> Result<(), Errno> {
    let e = get(fdno)?;
    let mut before = 0u64;
    e.offset
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |cur| {
            before = cur;
            Some(cur.saturating_sub(len))
        })
        .ok();
    if before < len {
        static N: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
        if N.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 12 {
            crate::diag::emit(crate::diag::Domain::Vfs, 14, fdno as u64, before, len);
        }
    }
    Ok(())
}

/// 扫描全部 fd 并执行闭包（写事务后刷新节点号、rename 迁移路径）。
/// 只锁每个 fd 自己的元数据，没有全表锁。
fn for_each_meta(mut f: impl FnMut(&mut FdMeta)) {
    let count = CHUNK_COUNT.load(Ordering::Acquire);
    for c in 0..count {
        let Some(p) = chunk_ptr(c) else { continue };
        for off in 0..FDS_CHUNK {
            let e = unsafe { &*p.add(off) };
            if !e.used.load(Ordering::Acquire) {
                continue;
            }
            let mut m = e.meta.lock();
            f(&mut m);
        }
    }
}

/// 带 fd 号的全表扫描（写后缓冲 flush_path/flush_all 用）。
pub(super) fn for_each_open_fd(mut f: impl FnMut(usize, &mut FdMeta)) {
    let count = CHUNK_COUNT.load(Ordering::Acquire);
    for c in 0..count {
        let Some(p) = chunk_ptr(c) else { continue };
        for off in 0..FDS_CHUNK {
            let i = c * FDS_CHUNK + off;
            let e = unsafe { &*p.add(off) };
            if !e.used.load(Ordering::Acquire) {
                continue;
            }
            let mut m = e.meta.lock();
            f(i, &mut m);
        }
    }
}

/// 只对某个 fd 的元数据做一次操作（fd 不存在返回 None）。
pub(super) fn with_meta<R>(fdno: usize, f: impl FnOnce(&mut FdMeta) -> R) -> Option<R> {
    let e = slot(fdno)?;
    if !e.used.load(Ordering::Acquire) {
        return None;
    }
    let mut m = e.meta.lock();
    Some(f(&mut m))
}

/// 写事务后刷新同路径 fd 缓存的 node id（P8 撕裂读根修配套）。
///
/// redoxfs 是 CoW 事务文件系统：write/truncate/unlink/rename 落盘后
/// 旧节点块可能被释放并转作他用。fd 在 open 时缓存的 node id
/// （TreePtr 块号）若不刷新，后续 read 快路径会拿陈旧块号按节点读——
/// 轻则解析失败回退路径读，重则撞上已复用块把无关数据当文件内容
/// （init 写与 exec 流式读并发时的间歇错误数据风暴）。写路径在成功
/// 落盘后调用本函数：同路径 fd 的 node id 重解析到当前代节点；
/// unlink 后路径解析失败得 0，read 自动回退路径读并正确返回 ENOENT。
pub fn set_nodes_for_path(path: &str, node_id: u64) {
    let bytes = path.as_bytes();
    for_each_meta(|m| {
        if m.backend == FsBackend::Redox && m.pathlen as usize == bytes.len()
            && m.path_bytes() == bytes
        {
            m.node_id = node_id;
        }
    });
}

/// 标记同路径的已打开 fd 进入 node-id-only 模式（unlink 后仍可读写）。
/// 路径消失后不能再按路径解析，但 POSIX 要求 open-file 保持有效。
pub fn mark_unlinked_for_path(path: &str) {
    let bytes = path.as_bytes();
    for_each_meta(|m| {
        if m.pathlen as usize == bytes.len() && m.path_bytes() == bytes {
            m.unlinked = true;
        }
    });
}

pub fn refresh_nodes_for_path(path: &str) {
    let backend = FsBackend::for_path(path);
    if backend != FsBackend::Redox {
        return; // node-id 快路径仅 RedoxFS 提供（其他后端缓存值恒 0）
    }
    // 先解析后扫描：resolve 是完整盘上路径走查，勿在取 fd 锁时做 I/O。
    let fresh = backend.resolve_node_id(path);
    set_nodes_for_path(path, fresh);
}

/// rename 后把持旧路径的 fd 迁移到新路径（vfs_dir::rename 专用）。
///
/// redoxfs 的 rename_node 只改父目录条目名，内容节点块 id 不变——
/// 持旧路径 fd 的 node_id 依然有效。此前 rename 走 refresh_nodes_
/// for_path(旧路径)：旧路径已解析不到 → node_id 被刷成 0，此后
/// 路径读也 ENOENT——rename 前打开的 fd 被错误杀死（POSIX 要求
/// fd 跟随文件）。这里改写 path、保留 node_id 恢复语义。
pub fn migrate_paths_for_rename(old: &str, new: &str) {
    let old_bytes = old.as_bytes();
    let new_bytes = new.as_bytes();
    if new_bytes.len() > MAX_PATH {
        return;
    }
    for_each_meta(|m| {
        if m.backend == FsBackend::Redox
            && m.pathlen as usize == old_bytes.len()
            && m.path_bytes() == old_bytes
        {
            m.set_path(new_bytes);
            // node_id 不动：内容节点未换，快路径继续有效。
        }
    });
}
