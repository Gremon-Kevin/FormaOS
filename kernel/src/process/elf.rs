// src/elf.rs — ELF64 executable loader
//
// Reads a statically-linked ELF64 binary from the VFS and maps its PT_LOAD
// segments into a fresh user page directory.
//
// Returns the entry point virtual address + the new page directory.
// The caller (sched::exec) sets up the initial thread context and switches.

use alloc::vec::Vec;

use crate::fs_driver::FsBackend;
use crate::sync::SpinLock;
use crate::{pmm, vfs, vmm};
use pmm::PAGE_SIZE;
use vmm::{UserPageDir, USER_MAX, USER_STACK_GUARD_PAGES, USER_STACK_PAGES};

// -----------------------------------------------------------------------
// ELF64 structures (little-endian, packed)
// -----------------------------------------------------------------------
#[repr(C, packed)]
#[derive(Clone, Copy)]
struct Elf64Hdr {
    e_ident: [u8; 16],
    e_type: u16,
    e_machine: u16,
    e_version: u32,
    e_entry: u64,
    e_phoff: u64, // offset to program header table
    e_shoff: u64,
    e_flags: u32,
    e_ehsize: u16,
    e_phentsize: u16,
    e_phnum: u16,
    e_shentsize: u16,
    e_shnum: u16,
    e_shstrndx: u16,
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
struct Elf64Phdr {
    p_type: u32,
    p_flags: u32, // ELF64 moves p_flags right after p_type
    p_offset: u64,
    p_vaddr: u64,
    p_paddr: u64,
    p_filesz: u64,
    p_memsz: u64,
    p_align: u64,
}

const ET_EXEC: u16 = 2;
const ET_DYN: u16 = 3;
const EM_X86_64: u16 = 62;
const PT_LOAD: u32 = 1;
const PT_INTERP: u32 = 3;
const PT_PHDR: u32 = 6;
const PT_DYNAMIC: u32 = 2;
const ELFMAG: &[u8] = b"\x7FELF";

/// 当前进程的 RLIMIT_STACK 对应的栈页数；infinity = 默认 8 MiB。
fn current_stack_pages() -> usize {
    let cur = crate::syscall::current_proc_slot()
        .and_then(|slot| {
            crate::process::with_slot(slot, |p| {
                p.rlimits[abi::resource::RLIMIT_STACK as usize].cur
            })
        })
        .unwrap_or(abi::resource::RLIM_INFINITY);
    if cur == abi::resource::RLIM_INFINITY {
        USER_STACK_PAGES
    } else {
        (cur / PAGE_SIZE as u64) as usize
    }
}

// -----------------------------------------------------------------------
// Load result
// -----------------------------------------------------------------------
pub struct LoadedElf {
    pub pd: UserPageDir,
    pub entry: u64,     // virtual entry point (user VA)
    pub stack_top: u64, // virtual stack pointer for initial thread
    pub stack_base: u64,
    pub stack_guard: u64,
    /// 实际保留的栈页数（受 RLIMIT_STACK 约束）。
    pub stack_pages: usize,
    pub load_bias: u64,
    pub program_entry: u64,
    pub interp_base: u64,
    pub phdr_addr: u64,
    pub phent: u64,
    pub phnum: u64,
    pub interp: [u8; vfs::MAX_PATH],
    pub interp_len: usize,
}

#[derive(Debug, Clone, Copy)]
pub enum ElfError {
    NotElf,
    NotExec,
    NotX86,
    NoPhdr,
    Invalid,
    MapFailed,
    ReadError,
}

// P8 撕裂读根修（elf.rs 侧）：exec 的 128KB 流式读此前每个块都重新做
// 完整路径解析——init 的写事务与 exec 并发时，相邻块可能解析到不同代
// 的树（torn read：seek EBADF / digest mismatch / 短读，见 init main.rs
// 注释）。改为把「路径 → node id」解析一次并记忆：同一次 exec 的所有
// 块全部按同一节点读，跨文件树抖动不再影响本文件（文件自身未被写时
// 其节点块在 redoxfs CoW 事务间稳定）。失效时机：
//   ① read_at_node_id 失败（本文件被写替换）→ 清记忆重解析；
//   ② invalidate_shared_pages（write/truncate/unlink/rename 落盘）→ 清记忆。
struct FsNodeMemo {
    node: u64,
    len: u16,
    path: [u8; vfs::MAX_PATH],
}
static NODE_MEMO: SpinLock<FsNodeMemo> = SpinLock::new(FsNodeMemo {
    node: 0,
    len: 0,
    path: [0u8; vfs::MAX_PATH],
});

fn fs_read_at(path: &str, offset: u64, buf: &mut [u8]) -> Result<usize, ElfError> {
    let backend = FsBackend::for_path(path);
    // 1) 记忆命中：同路径且 node id 仍可读 → 免解析直读。
    {
        let memo = NODE_MEMO.lock();
        if memo.node != 0
            && memo.len as usize == path.len()
            && &memo.path[..memo.len as usize] == path.as_bytes()
        {
            let node = memo.node;
            drop(memo);
            if let Ok(n) = backend.read_at_node_id(node, offset, buf) {
                return Ok(n);
            }
            // 陈旧节点（本文件被写事务替换）→ 清记忆，走重解析。
            NODE_MEMO.lock().node = 0;
        }
    }
    // 2) 解析一次：node id 有效则按节点读并记忆（非 RedoxFS 解析为 0，跳过）。
    let node = backend.resolve_node_id(path);
    if node != 0 {
        if let Ok(n) = backend.read_at_node_id(node, offset, buf) {
            let len = path.len().min(vfs::MAX_PATH);
            let mut memo = NODE_MEMO.lock();
            memo.node = node;
            memo.len = len as u16;
            memo.path[..len].copy_from_slice(&path.as_bytes()[..len]);
            return Ok(n);
        }
    }
    // 3) 路径读兜底（service 后端 / 节点读失败）。
    match backend.read_at(path, offset, buf) {
        Ok(n) => Ok(n),
        Err(_) => Err(ElfError::ReadError),
    }
}

fn fs_stat(path: &str) -> Result<crate::vfs::Stat, ElfError> {
    match FsBackend::for_path(path).stat(path) {
        Ok(stat) => Ok(stat),
        Err(_) => Err(ElfError::ReadError),
    }
}

// -----------------------------------------------------------------------
// Main loader: reads a VFS path into a fresh page directory
// -----------------------------------------------------------------------

/// Read buffer for ELF segment I/O.  32 KiB matches the VFS read-ahead
/// granularity and reduces AHCI round-trips by 8× vs the old 4 KiB value.
/// The buffer lives in static storage to avoid blowing the kernel stack.
const READ_BUF: usize = 128 * 1024;
static ELF_READ_BUF: SpinLock<[u8; READ_BUF]> = SpinLock::new([0u8; READ_BUF]);
// prefill_shared_window 的窗口缓冲。与 ELF_READ_BUF 同理由：128KB 若放栈上
// 会击穿 128KB 内核栈（exec/fork 深调用链下实测 #GP）。独立锁，避免与
// 主循环已持有的 ELF_READ_BUF 重入死锁。
static PREFILL_BUF: SpinLock<[u8; READ_BUF]> = SpinLock::new([0u8; READ_BUF]);
// Program header 表与 PT_DYNAMIC 段的整块读取缓冲：phdr 表一次 read_at
// 读完（取代逐条 56B 读），DT 段一次读一整块（取代逐条 16B 读）。
// 独立锁，不与 ELF_READ_BUF/PREFILL_BUF 同调用路径重入。
const PHDR_TABLE_MAX: usize = 64 * core::mem::size_of::<Elf64Phdr>();
static PHDR_BUF: SpinLock<[u8; PHDR_TABLE_MAX]> = SpinLock::new([0u8; PHDR_TABLE_MAX]);
const DYN_BUF_MAX: usize = 4096;
static DYN_BUF: SpinLock<[u8; DYN_BUF_MAX]> = SpinLock::new([0u8; DYN_BUF_MAX]);

#[derive(Clone, Copy, PartialEq, Eq)]
struct SharedElfPageKey {
    path_hash: u64,
    inode: u64,
    size: u64,
    mtime: u64,
    file_offset: u64,
    data_offset: u16,
    data_len: u16,
}

#[derive(Clone, Copy)]
struct SharedElfPage {
    key: SharedElfPageKey,
    frame: u64,
}

// Cached ELF pages replace the loader's private PTE through one kernel page
// table transaction, including any required inherited-huge-page split.
const ENABLE_SHARED_ELF_PAGE_CACHE: bool = true;

// This is metadata only; the page contents remain owned by PMM and are
// reference-counted by each address space. Cache entries are invalidated when
// their backing file changes; system-integrity policy does not imply immutable
// storage for an authorized maintenance session.
static SHARED_ELF_PAGES: SpinLock<Vec<SharedElfPage>> = SpinLock::new(Vec::new());

/// Drop cache ownership for a path after its backing file changes. Existing
/// processes retain their mapping references, while future loads create pages
/// from the new file contents.
pub fn invalidate_shared_pages(path: &str) {
    // 节点记忆一并失效：本文件已变更，fs_read_at 记忆的 node id 指向
    // 旧代节点块（CoW 后可能已复用）。
    NODE_MEMO.lock().node = 0;
    let hash = path_hash(path);
    let mut cache = SHARED_ELF_PAGES.lock();
    let mut index = 0usize;
    while index < cache.len() {
        if cache[index].key.path_hash != hash {
            index += 1;
            continue;
        }
        let page = cache.remove(index);
        if pmm::dec_refcount(page.frame) == 0 {
            pmm::free_frame(page.frame);
        }
    }
}

fn path_hash(path: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in path.as_bytes() {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x1000_0000_01b3);
    }
    hash
}

fn shared_elf_page(
    path: &str,
    stat: vfs::Stat,
    file_offset: u64,
    data_offset: usize,
    data_len: usize,
) -> Result<u64, ElfError> {
    let data_offset = u16::try_from(data_offset).map_err(|_| ElfError::Invalid)?;
    let data_len = u16::try_from(data_len).map_err(|_| ElfError::Invalid)?;
    let key = SharedElfPageKey {
        path_hash: path_hash(path),
        inode: stat.ino,
        size: stat.size,
        mtime: stat.mtime,
        file_offset,
        data_offset,
        data_len,
    };
    if let Some(page) = SHARED_ELF_PAGES.lock().iter().find(|page| page.key == key) {
        // Pin the frame until the caller installs its mapping. A concurrent
        // VFS invalidation may release the cache reference but not this lease.
        pmm::inc_refcount(page.frame);
        return Ok(page.frame);
    }

    let frame = pmm::alloc_kind(pmm::FrameKind::Any).ok_or(ElfError::MapFailed)?;
    let mut page_bytes = [0u8; PAGE_SIZE];
    if data_len != 0 {
        let end = data_offset as usize + data_len as usize;
        if end > page_bytes.len() {
            pmm::free_frame(frame);
            return Err(ElfError::Invalid);
        }
        let got = match fs_read_at(
            path,
            file_offset,
            &mut page_bytes[data_offset as usize..end],
        ) {
            Ok(got) => got,
            Err(error) => {
                pmm::free_frame(frame);
                return Err(error);
            }
        };
        if got != data_len as usize {
            pmm::free_frame(frame);
            return Err(ElfError::ReadError);
        }
    }
    unsafe {
        core::ptr::copy_nonoverlapping(page_bytes.as_ptr(), vmm::phys_win(frame), PAGE_SIZE);
    }

    let mut cache = SHARED_ELF_PAGES.lock();
    if let Some(page) = cache.iter().find(|page| page.key == key) {
        pmm::free_frame(frame);
        // Match the cache-hit path above: the caller needs a temporary lease
        // until replace_user_frame has recorded the address-space reference.
        pmm::inc_refcount(page.frame);
        return Ok(page.frame);
    }
    // PMM allocations start with no mapping references. Keep one reference
    // for the cache entry and one temporary lease until the page-table
    // replacement records the process mapping.
    pmm::inc_refcount(frame);
    cache.push(SharedElfPage { key, frame });
    pmm::inc_refcount(frame);
    // Return a temporary reference to cover the interval before map_user_frame
    // records the address-space mapping reference.
    pmm::inc_refcount(frame);
    Ok(frame)
}

/// 128KB 窗口批量预填共享页缓存：一次 read_at 覆盖 ≤32 个整页（对齐窗口，
/// 主流系统 readahead 量级），把逐页 4KB 读盘降到每窗口一次。
/// 仅处理 data_offset=0 的整页（当前全部调用点均如此）。
/// 返回窗口内 `file_offset` 页的 frame（带临时引用，语义同 shared_elf_page
/// miss 路径）；其余预填页只持 cache 引用（无临时引用，不泄漏）。
fn prefill_shared_window(path: &str, stat: vfs::Stat, file_offset: u64) -> Option<u64> {
    const WIN: u64 = READ_BUF as u64;
    if file_offset % PAGE_SIZE as u64 != 0 {
        return None;
    }
    // 先查缓存:窗口预填会把整窗 32 页都插入 SHARED_ELF_PAGES,调用方
    // (elf::load 的 share_candidates 循环)却是逐页调用——此前每页都
    // 无条件重读 128KB 窗口,350 页 × 128KB ≈ 45MB,TCG 下实测 8.8s,
    // 占 exec 的绝大部分。命中直接返回带租约的 frame。
    let key = SharedElfPageKey {
        path_hash: path_hash(path),
        inode: stat.ino,
        size: stat.size,
        mtime: stat.mtime,
        file_offset,
        data_offset: 0,
        data_len: PAGE_SIZE as u16,
    };
    if let Some(frame) = SHARED_ELF_PAGES
        .lock()
        .iter()
        .find(|page| page.key == key)
        .map(|page| page.frame)
    {
        pmm::inc_refcount(frame);
        return Some(frame);
    }
    let win_start = file_offset & !(WIN - 1);
    let avail = stat.size.saturating_sub(win_start);
    if avail == 0 {
        return None;
    }
    let want = WIN.min(avail) as usize;
    let mut guard = PREFILL_BUF.lock();
    let buf = &mut guard[..want];
    let got = match fs_read_at(path, win_start, buf) {
        Ok(n) => n,
        Err(_) => return None,
    };
    if got < PAGE_SIZE {
        return None;
    }
    let mut current: Option<u64> = None;
    let mut off = 0usize;
    while off + PAGE_SIZE <= got {
        let pg = win_start + off as u64;
        let key = SharedElfPageKey {
            path_hash: path_hash(path),
            inode: stat.ino,
            size: stat.size,
            mtime: stat.mtime,
            file_offset: pg,
            data_offset: 0,
            data_len: PAGE_SIZE as u16,
        };
        {
            let cached_frame = {
                let cache = SHARED_ELF_PAGES.lock();
                cache.iter().find(|p| p.key == key).map(|page| page.frame)
            };
            if let Some(frame) = cached_frame {
                if pg == file_offset {
                    pmm::inc_refcount(frame);
                    current = Some(frame);
                }
                off += PAGE_SIZE;
                continue;
            }
        }
        let Some(frame) = pmm::alloc_kind(pmm::FrameKind::Any) else {
            return current;
        };
        unsafe {
            core::ptr::copy_nonoverlapping(buf.as_ptr().add(off), vmm::phys_win(frame), PAGE_SIZE);
        }
        let cached_frame = {
            let mut cache = SHARED_ELF_PAGES.lock();
            let hit = cache.iter().find(|p| p.key == key).map(|page| page.frame);
            if hit.is_none() {
                pmm::inc_refcount(frame); // cache 引用
                cache.push(SharedElfPage { key, frame });
            }
            hit
        };
        if let Some(hit_frame) = cached_frame {
            // 并发已插入：新帧未加引用（alloc 初始 refcount=0），直接释放。
            pmm::free_frame(frame);
            if pg == file_offset {
                pmm::inc_refcount(hit_frame);
                current = Some(hit_frame);
            }
            off += PAGE_SIZE;
            continue;
        }
        if pg == file_offset {
            // 与原 shared_elf_page miss 路径的引用语义一致：
            // cache(1) + 临时 lease(1) + 临时引用(1) = 3，调用方（sys_mm）dec 1。
            pmm::inc_refcount(frame); // 临时 lease
            pmm::inc_refcount(frame); // 临时引用
            current = Some(frame);
        }
        off += PAGE_SIZE;
    }
    current
}

/// Resolve one complete, read-only PT_LOAD file page to a cache-backed frame.
///
/// This is intentionally narrower than a general file-mapping primitive.  It
/// accepts only canonical `/System/lib` ELF shared objects and proves that the
/// requested page is wholly covered by a non-writable load segment before the
/// caller may install it in a user page table.  The returned frame holds a
/// temporary reference which the caller must release after mapping.
pub fn shared_system_library_page(path: &str, file_offset: u64) -> Result<(u64, bool), ElfError> {
    let mut frames = shared_system_library_pages(path, file_offset, 1)?;
    Ok(frames.remove(0))
}

/// `/System/lib` 只读页批量解析的上下文：一次 stat/header/phdr 校验。
struct SharedLibCtx {
    stat: vfs::Stat,
    /// (file_off, file_len, va, memsz, exec, writable) —— 全部 PT_LOAD。
    loads: Vec<(u64, u64, u64, u64, bool, bool)>,
}

fn shared_lib_ctx(path: &str) -> Result<SharedLibCtx, ElfError> {
    if !path.starts_with("/System/lib/") || path.len() == "/System/lib/".len() {
        return Err(ElfError::Invalid);
    }
    let stat = fs_stat(path)?;
    let mut header_bytes = [0u8; core::mem::size_of::<Elf64Hdr>()];
    if fs_read_at(path, 0, &mut header_bytes)? != header_bytes.len() {
        return Err(ElfError::ReadError);
    }
    let header = unsafe { core::ptr::read_unaligned(header_bytes.as_ptr() as *const Elf64Hdr) };
    if &header.e_ident[..4] != ELFMAG
        || header.e_ident[4] != 2
        || header.e_type != ET_DYN
        || header.e_machine != EM_X86_64
        || header.e_phentsize as usize != core::mem::size_of::<Elf64Phdr>()
        || header.e_phnum == 0
        || header.e_phnum > 4096
    {
        return Err(ElfError::Invalid);
    }
    let mut loads = Vec::new();
    for index in 0..header.e_phnum as usize {
        let offset = header
            .e_phoff
            .checked_add(index as u64 * header.e_phentsize as u64)
            .ok_or(ElfError::Invalid)?;
        let mut ph_bytes = [0u8; core::mem::size_of::<Elf64Phdr>()];
        if fs_read_at(path, offset, &mut ph_bytes)? != ph_bytes.len() {
            return Err(ElfError::ReadError);
        }
        let ph = unsafe { core::ptr::read_unaligned(ph_bytes.as_ptr() as *const Elf64Phdr) };
        if ph.p_type != PT_LOAD || ph.p_filesz == 0 {
            continue;
        }
        let file_end = ph
            .p_offset
            .checked_add(ph.p_filesz)
            .ok_or(ElfError::Invalid)?;
        if file_end > stat.size
            || ph.p_offset % PAGE_SIZE as u64 != ph.p_vaddr % PAGE_SIZE as u64
        {
            continue;
        }
        loads.push((
            ph.p_offset,
            ph.p_filesz,
            ph.p_vaddr,
            ph.p_memsz,
            ph.p_flags & 1 != 0,
            ph.p_flags & 2 != 0,
        ));
    }
    Ok(SharedLibCtx { stat, loads })
}

/// 只做资格判定（覆盖段 + VA 重叠检查），返回该页的可执行位；不取帧。
fn shared_lib_page_exec_in_ctx(
    ctx: &SharedLibCtx,
    file_offset: u64,
) -> Result<bool, ElfError> {
    if file_offset % PAGE_SIZE as u64 != 0 {
        return Err(ElfError::Invalid);
    }
    let mut covered = None;
    for &(off, filesz, va, _memsz, exec, writable) in &ctx.loads {
        let file_end = off.checked_add(filesz).ok_or(ElfError::Invalid)?;
        if file_offset >= off && file_offset.checked_add(PAGE_SIZE as u64).map_or(true, |end| end > file_end) {
            continue;
        }
        if writable {
            continue;
        }
        if covered.is_none() {
            covered = Some((exec, va + (file_offset - off)));
        }
    }
    let Some((exec, virtual_page)) = covered else {
        return Err(ElfError::Invalid);
    };
    let virtual_end = virtual_page + PAGE_SIZE as u64;
    for &(_, _filesz, va, memsz, _, writable) in &ctx.loads {
        let seg_end = va.checked_add(memsz).ok_or(ElfError::Invalid)?;
        if va < virtual_end && seg_end > virtual_page && writable {
            return Err(ElfError::Invalid);
        }
    }
    Ok(exec)
}

fn shared_lib_page_in_ctx(
    ctx: &SharedLibCtx,
    path: &str,
    file_offset: u64,
) -> Result<(u64, bool), ElfError> {
    let exec = shared_lib_page_exec_in_ctx(ctx, file_offset)?;
    // 128 KiB 窗口预填：一次 read_at 覆盖 32 个整页，把装载器逐页 4 KiB 取帧
    // 降成每 128 KiB 一笔（命中缓存直接返回）。窗口预填失败才回落单页读。
    let frame = match prefill_shared_window(path, ctx.stat, file_offset) {
        Some(frame) => frame,
        None => shared_elf_page(path, ctx.stat, file_offset, 0, PAGE_SIZE)?,
    };
    Ok((frame, exec))
}

/// 批量：一次 stat/header/phdr 校验解析 count 个连续只读页。
/// 返回的各帧持临时引用；任一页失败即整批失败（已获取的帧由调用方
/// 依据返回 Err 前的长度释放——本函数 Err 时已自行释放本页之前的帧）。
pub fn shared_system_library_pages(
    path: &str,
    file_offset: u64,
    count: usize,
) -> Result<Vec<(u64, bool)>, ElfError> {
    let ctx = shared_lib_ctx(path)?;
    let mut out = Vec::new();
    for index in 0..count {
        match shared_lib_page_in_ctx(&ctx, path, file_offset + index as u64 * PAGE_SIZE as u64) {
            Ok((frame, exec)) => out.push((frame, exec)),
            Err(e) => {
                for (frame, _) in out {
                    if pmm::dec_refcount(frame) == 0 {
                        pmm::free_frame(frame);
                    }
                }
                return Err(e);
            }
        }
    }
    Ok(out)
}

/// Resolve a page from the immutable packed system image. The packed index is
/// deliberately a narrow kernel-owned ABI: callers provide the source ELF
/// identity and source page, while the kernel accepts only the corresponding
/// indexed packed range.
pub fn shared_packed_system_library_page(
    path: &str,
    file_offset: u64,
    packed_offset: u64,
) -> Result<(u64, bool), ElfError> {
    if !path.starts_with("/System/lib/")
        || path.len() == "/System/lib/".len()
        || file_offset % PAGE_SIZE as u64 != 0
        || packed_offset % PAGE_SIZE as u64 != 0
    {
        return Err(ElfError::Invalid);
    }

    // Re-run the source ELF validation before touching the packed file. This
    // also supplies the executable bit from the source PT_LOAD, never from
    // userspace input.
    let source = shared_system_library_page(path, file_offset)?;
    let index_path = "/State/cache/dynlinker.shared.map";
    let index_stat = fs_stat(index_path)?;
    if index_stat.size == 0 || index_stat.size > 4096 {
        if pmm::dec_refcount(source.0) == 0 {
            pmm::free_frame(source.0);
        }
        return Err(ElfError::Invalid);
    }
    if !packed_index_lookup(index_path, index_stat, path.as_bytes(), file_offset, packed_offset) {
        if pmm::dec_refcount(source.0) == 0 {
            pmm::free_frame(source.0);
        }
        return Err(ElfError::Invalid);
    }
    if pmm::dec_refcount(source.0) == 0 {
        pmm::free_frame(source.0);
    }
    let cache_path = "/State/cache/dynlinker.shared";
    let cache_stat = fs_stat(cache_path)?;
    if packed_offset
        .checked_add(PAGE_SIZE as u64)
        .map_or(true, |end| end > cache_stat.size)
    {
        return Err(ElfError::Invalid);
    }
    let frame = shared_elf_page(cache_path, cache_stat, packed_offset, 0, PAGE_SIZE)?;
    Ok((frame, source.1))
}

/// 批量 packed 页：一次源校验 + 一次索引/镜像 stat，逐页走帧缓存。
/// 任一页失败整批失败，Err 前已释放已获取帧。
pub fn shared_packed_system_library_pages(
    path: &str,
    file_offset: u64,
    packed_offset: u64,
    count: usize,
) -> Result<Vec<(u64, bool)>, ElfError> {
    if !path.starts_with("/System/lib/")
        || path.len() == "/System/lib/".len()
        || file_offset % PAGE_SIZE as u64 != 0
        || packed_offset % PAGE_SIZE as u64 != 0
        || count == 0
    {
        return Err(ElfError::Invalid);
    }
    let ctx = shared_lib_ctx(path)?;
    let index_path = "/State/cache/dynlinker.shared.map";
    let index_stat = fs_stat(index_path)?;
    if index_stat.size == 0 || index_stat.size > 4096 {
        return Err(ElfError::Invalid);
    }
    let cache_path = "/State/cache/dynlinker.shared";
    let cache_stat = fs_stat(cache_path)?;
    if packed_offset
        .checked_add(count as u64 * PAGE_SIZE as u64)
        .map_or(true, |end| end > cache_stat.size)
    {
        return Err(ElfError::Invalid);
    }
    let mut out = Vec::new();
    for index in 0..count {
        let src_off = file_offset + index as u64 * PAGE_SIZE as u64;
        let pk_off = packed_offset + index as u64 * PAGE_SIZE as u64;
        let result = (|| {
            let exec = shared_lib_page_exec_in_ctx(&ctx, src_off)?;
            if !packed_index_lookup(index_path, index_stat, path.as_bytes(), src_off, pk_off) {
                return Err(ElfError::Invalid);
            }
            shared_elf_page(cache_path, cache_stat, pk_off, 0, PAGE_SIZE).map(|frame| (frame, exec))
        })();
        match result {
            Ok(pair) => out.push(pair),
            Err(e) => {
                for (frame, _) in out {
                    if pmm::dec_refcount(frame) == 0 {
                        pmm::free_frame(frame);
                    }
                }
                return Err(e);
            }
        }
    }
    Ok(out)
}

/// packed 索引缓存：/State/cache/dynlinker.shared.map 每次 syscall 重读 4KB
/// 是启动浪费；按 (size, mtime) 版本化缓存解析结果，命中后零读盘。
struct PackedIndexEntry {
    path: Vec<u8>,
    offset: u64,
    len: u64,
}
struct PackedIndex {
    size: u64,
    mtime: u64,
    entries: Vec<PackedIndexEntry>,
}
static PACKED_INDEX: SpinLock<Option<PackedIndex>> = SpinLock::new(None);

/// 查 packed 索引（带缓存）。语义与原逐行解析一致：
/// 行 = `<digest64> <path> <packed_offset> <len>`，要求 path+offset 命中且
/// `file_offset + PAGE_SIZE <= len`（源页完整落在打包范围内）。
fn packed_index_lookup(
    index_path: &str,
    index_stat: vfs::Stat,
    path: &[u8],
    file_offset: u64,
    packed_offset: u64,
) -> bool {
    let mut cache = PACKED_INDEX.lock();
    // 版本化缓存：/State/cache/dynlinker.shared.map 每次 syscall 重读 4KB
    // 是启动浪费；仅当 size/mtime 变化才重建索引，命中后零读盘。
    let rebuild = match cache.as_ref() {
        Some(c) => c.size != index_stat.size || c.mtime != index_stat.mtime,
        None => true,
    };
    if rebuild {
        let size = usize::try_from(index_stat.size).unwrap_or(0);
        if size == 0 || size > 4096 {
            return false;
        }
        let mut index = [0u8; 4096];
        if fs_read_at(index_path, 0, &mut index[..size]).ok() != Some(size) {
            return false;
        }
        let mut entries = Vec::new();
        let mut lines = index[..size].split(|byte| *byte == b'\n');
        if lines.next() != Some(b"FORMAOS-SHARED 1") || lines.next() != Some(b"PAGESIZE=4096") {
            return false;
        }
        for line in lines {
            let mut fields = line.split(|byte| *byte == b' ');
            let _digest = match fields.next() {
                Some(value) if value.len() == 64 => value,
                _ => continue,
            };
            let (Some(path_bytes), Some(offset), Some(len)) = (
                fields.next(),
                fields.next().and_then(parse_decimal_u64),
                fields.next().and_then(parse_decimal_u64),
            ) else {
                continue;
            };
            if fields.next().is_some() {
                continue;
            }
            entries.push(PackedIndexEntry {
                path: path_bytes.to_vec(),
                offset,
                len,
            });
        }
        *cache = Some(PackedIndex {
            size: index_stat.size,
            mtime: index_stat.mtime,
            entries,
        });
    }
    let cached = cache.as_ref().unwrap();
    cached.entries.iter().any(|entry| {
        entry.path == path
            && entry.offset == packed_offset
            && file_offset.saturating_add(PAGE_SIZE as u64) <= entry.len
    })
}

fn parse_decimal_u64(value: &[u8]) -> Option<u64> {
    if value.is_empty() {
        return None;
    }
    let mut output = 0u64;
    for byte in value {
        if !byte.is_ascii_digit() {
            return None;
        }
        output = output.checked_mul(10)?.checked_add((*byte - b'0') as u64)?;
    }
    Some(output)
}
fn page_count(bytes: u64) -> Result<usize, ElfError> {
    let rounded = bytes
        .checked_add(PAGE_SIZE as u64 - 1)
        .ok_or(ElfError::Invalid)?
        & !(PAGE_SIZE as u64 - 1);
    usize::try_from(rounded / PAGE_SIZE as u64).map_err(|_| ElfError::Invalid)
}

fn image_span(path: &str, hdr: &Elf64Hdr, file_size: u64) -> Result<(u64, u64), ElfError> {
    if hdr.e_phentsize as usize != core::mem::size_of::<Elf64Phdr>() {
        return Err(ElfError::Invalid);
    }
    let total = (hdr.e_phnum as usize)
        .checked_mul(hdr.e_phentsize as usize)
        .ok_or(ElfError::Invalid)?;
    if total == 0 || total > PHDR_TABLE_MAX {
        return Err(ElfError::Invalid);
    }
    let mut min = u64::MAX;
    let mut max = 0u64;
    {
        let mut guard = PHDR_BUF.lock();
        if fs_read_at(path, hdr.e_phoff, &mut guard[..total])? != total {
            return Err(ElfError::Invalid);
        }
        for i in 0..hdr.e_phnum as usize {
            let off = i * hdr.e_phentsize as usize;
            let ph =
                unsafe { core::ptr::read_unaligned(guard.as_ptr().add(off) as *const Elf64Phdr) };
            if ph.p_type != PT_LOAD {
                continue;
            }
            if ph.p_filesz > ph.p_memsz
                || ph.p_offset
                    .checked_add(ph.p_filesz)
                    .ok_or(ElfError::Invalid)?
                    > file_size
            {
                return Err(ElfError::Invalid);
            }
            min = min.min(ph.p_vaddr & !(PAGE_SIZE as u64 - 1));
            max = max.max(
                ph.p_vaddr
                    .checked_add(ph.p_memsz)
                    .ok_or(ElfError::Invalid)?,
            );
        }
    }
    if min == u64::MAX || max <= min {
        return Err(ElfError::Invalid);
    }
    Ok((min, max))
}

fn choose_dyn_bias(
    pd: &UserPageDir,
    path: &str,
    hdr: &Elf64Hdr,
    file_size: u64,
    hint: u64,
) -> Result<u64, ElfError> {
    let (min, max) = image_span(path, hdr, file_size)?;
    let pages = page_count(max.checked_sub(min).ok_or(ElfError::Invalid)?)?;
    let base =
        vmm::find_random_free_user_range(pd, hint, pages, USER_MAX).ok_or(ElfError::MapFailed)?;
    base.checked_sub(min).ok_or(ElfError::Invalid)
}

fn map_unmapped_range(pd: &UserPageDir, page_start: u64, page_end: u64) -> Result<(), ElfError> {
    let mut page = page_start;
    while page < page_end {
        if vmm::is_user_page_mapped(pd, page) {
            page = page
                .checked_add(PAGE_SIZE as u64)
                .ok_or(ElfError::Invalid)?;
            continue;
        }
        let run_start = page;
        page = page
            .checked_add(PAGE_SIZE as u64)
            .ok_or(ElfError::Invalid)?;
        while page < page_end && !vmm::is_user_page_mapped(pd, page) {
            page = page
                .checked_add(PAGE_SIZE as u64)
                .ok_or(ElfError::Invalid)?;
        }
        let run_pages = ((page - run_start) / PAGE_SIZE as u64) as usize;
        if !vmm::map_user_pages(pd, run_start, run_pages) {
            return Err(ElfError::MapFailed);
        }
    }
    Ok(())
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
struct Elf64Dyn {
    tag: i64,
    val: u64,
}
#[repr(C, packed)]
#[derive(Clone, Copy)]
struct Elf64Rela {
    off: u64,
    info: u64,
    addend: i64,
}
#[repr(C, packed)]
#[derive(Clone, Copy)]
struct Elf64Sym {
    name: u32,
    info: u8,
    other: u8,
    shndx: u16,
    value: u64,
    size: u64,
}
const DT_NULL: i64 = 0;
const DT_RELA: i64 = 7;
const DT_RELASZ: i64 = 8;
const DT_RELAENT: i64 = 9;
const DT_SYMTAB: i64 = 6;
const R_X86_64_RELATIVE: u32 = 8;
const R_X86_64_GLOB_DAT: u32 = 6;
const R_X86_64_JUMP_SLOT: u32 = 7;

fn relocate_interpreter(
    path: &str,
    pd: &UserPageDir,
    base: u64,
    ph: &[Elf64Phdr],
) -> Result<(), ElfError> {
    let dynph = ph
        .iter()
        .find(|p| p.p_type == PT_DYNAMIC)
        .ok_or(ElfError::Invalid)?;
    let mut symtab = 0u64;
    let mut rela = 0u64;
    let mut relasz = 0u64;
    let mut relaent = core::mem::size_of::<Elf64Rela>() as u64;
    let dynsz = dynph.p_filesz as usize;
    if dynsz == 0 || dynsz > DYN_BUF_MAX {
        return Err(ElfError::Invalid);
    }
    let mut off = dynph.p_offset;
    let mut left = dynsz;
    let mut done = false;
    while !done && left != 0 {
        let take = left.min(DYN_BUF_MAX);
        let mut guard = DYN_BUF.lock();
        if fs_read_at(path, off, &mut guard[..take])? != take {
            return Err(ElfError::Invalid);
        }
        for i in (0..take).step_by(core::mem::size_of::<Elf64Dyn>()) {
            let d = unsafe { core::ptr::read_unaligned(guard.as_ptr().add(i) as *const Elf64Dyn) };
            match d.tag {
                DT_NULL => {
                    done = true;
                    break;
                }
                DT_RELA => rela = base.checked_add(d.val).ok_or(ElfError::Invalid)?,
                DT_RELASZ => relasz = d.val,
                DT_RELAENT => relaent = d.val,
                DT_SYMTAB => symtab = base.checked_add(d.val).ok_or(ElfError::Invalid)?,
                _ => {}
            }
        }
        drop(guard);
        if done {
            break;
        }
        off = off.checked_add(take as u64).ok_or(ElfError::Invalid)?;
        left -= take;
    }
    if rela == 0 || relaent < core::mem::size_of::<Elf64Rela>() as u64 {
        return Ok(());
    }
    for i in 0..(relasz / relaent) {
        let addr = rela
            .checked_add(i.checked_mul(relaent).ok_or(ElfError::Invalid)?)
            .ok_or(ElfError::Invalid)?;
        let mut rb = [0u8; core::mem::size_of::<Elf64Rela>()];
        if !vmm::read_user(pd, addr, &mut rb) {
            return Err(ElfError::Invalid);
        }
        let r = unsafe { core::ptr::read_unaligned(rb.as_ptr() as *const Elf64Rela) };
        let dst = base.checked_add(r.off).ok_or(ElfError::Invalid)?;
        let value = match (r.info & 0xffff_ffff) as u32 {
            R_X86_64_RELATIVE => (base as i128 + r.addend as i128) as u64,
            R_X86_64_GLOB_DAT | R_X86_64_JUMP_SLOT => {
                if symtab == 0 {
                    return Err(ElfError::Invalid);
                }
                let idx = r.info >> 32;
                let mut sb = [0u8; core::mem::size_of::<Elf64Sym>()];
                let sa = symtab
                    .checked_add(idx.checked_mul(sb.len() as u64).ok_or(ElfError::Invalid)?)
                    .ok_or(ElfError::Invalid)?;
                if !vmm::read_user(pd, sa, &mut sb) {
                    return Err(ElfError::Invalid);
                }
                let s = unsafe { core::ptr::read_unaligned(sb.as_ptr() as *const Elf64Sym) };
                if s.shndx == 0 {
                    0
                } else {
                    base.checked_add(s.value).ok_or(ElfError::Invalid)?
                }
            }
            _ => continue,
        };
        vmm::write_user(pd, dst, &value.to_le_bytes());
    }
    Ok(())
}

fn map_interpreter(path: &str, pd: &UserPageDir, hint: u64) -> Result<(u64, u64), ElfError> {
    let mut hdr_buf = [0u8; core::mem::size_of::<Elf64Hdr>()];
    let n = fs_read_at(path, 0, &mut hdr_buf)?;
    if n != hdr_buf.len() {
        return Err(ElfError::Invalid);
    }
    let hdr = unsafe { core::ptr::read_unaligned(hdr_buf.as_ptr() as *const Elf64Hdr) };
    if &hdr.e_ident[..4] != ELFMAG
        || hdr.e_ident[4] != 2
        || hdr.e_type != ET_DYN
        || hdr.e_machine != EM_X86_64
        || hdr.e_phentsize as usize != core::mem::size_of::<Elf64Phdr>()
    {
        return Err(ElfError::Invalid);
    }
    let file_stat = fs_stat(path)?;
    let file_size = file_stat.size;
    let base = choose_dyn_bias(pd, path, &hdr, file_size, hint)?;
    let mut entry_ok = false;
    let mut all_ph = [Elf64Phdr {
        p_type: 0,
        p_flags: 0,
        p_offset: 0,
        p_vaddr: 0,
        p_paddr: 0,
        p_filesz: 0,
        p_memsz: 0,
        p_align: 0,
    }; 64];
    let mut all_ph_len = 0usize;
    let ph_total = (hdr.e_phnum as usize)
        .checked_mul(hdr.e_phentsize as usize)
        .ok_or(ElfError::Invalid)?;
    if hdr.e_phentsize as usize != core::mem::size_of::<Elf64Phdr>()
        || ph_total == 0
        || ph_total > PHDR_TABLE_MAX
    {
        return Err(ElfError::Invalid);
    }
    {
        let mut guard = PHDR_BUF.lock();
        if fs_read_at(path, hdr.e_phoff, &mut guard[..ph_total])? != ph_total {
            return Err(ElfError::Invalid);
        }
        for i in 0..hdr.e_phnum as usize {
            let off = i * hdr.e_phentsize as usize;
            let ph =
                unsafe { core::ptr::read_unaligned(guard.as_ptr().add(off) as *const Elf64Phdr) };
            if all_ph_len < all_ph.len() {
                all_ph[all_ph_len] = ph;
                all_ph_len += 1;
            }
        }
    }
    for i in 0..all_ph_len {
        let ph = all_ph[i];
        if ph.p_type != PT_LOAD {
            continue;
        }
        if ph.p_filesz > ph.p_memsz
            || ph
                .p_offset
                .checked_add(ph.p_filesz)
                .ok_or(ElfError::Invalid)?
                > file_size
        {
            return Err(ElfError::Invalid);
        }
        let start = ph.p_vaddr.checked_add(base).ok_or(ElfError::Invalid)?;
        let end = start.checked_add(ph.p_memsz).ok_or(ElfError::Invalid)?;
        if start < vmm::USER_BASE || end >= USER_MAX {
            return Err(ElfError::Invalid);
        }
        let page_start = start & !(PAGE_SIZE as u64 - 1);
        let page_end = end
            .checked_add(PAGE_SIZE as u64 - 1)
            .ok_or(ElfError::Invalid)?
            & !(PAGE_SIZE as u64 - 1);
        map_unmapped_range(pd, page_start, page_end)?;
        let mut src = ph.p_offset;
        let mut dst = start;
        let mut left = ph.p_filesz;
        let mut chunk = ELF_READ_BUF.lock();
        while left != 0 {
            let take = left.min(READ_BUF as u64) as usize;
            let got = fs_read_at(path, src, &mut chunk[..take])?;
            if got != take {
                return Err(ElfError::ReadError);
            }
            vmm::write_user(pd, dst, &chunk[..take]);
            src += take as u64;
            dst += take as u64;
            left -= take as u64;
        }
        let entry = hdr.e_entry.checked_add(base).ok_or(ElfError::Invalid)?;
        if entry >= start && entry < end && ph.p_flags & 1 != 0 {
            entry_ok = true;
        }
    }
    if !entry_ok {
        return Err(ElfError::Invalid);
    }
    relocate_interpreter(path, pd, base, &all_ph[..all_ph_len])?;
    let interp_entry = hdr.e_entry.checked_add(base).ok_or(ElfError::Invalid)?;
    Ok((interp_entry, base))
}

fn validate_segments(
    path: &str,
    file_size: u64,
    hdr: &Elf64Hdr,
    bias: u64,
) -> Result<bool, ElfError> {
    let phdr_bytes = (hdr.e_phnum as u64)
        .checked_mul(hdr.e_phentsize as u64)
        .ok_or(ElfError::Invalid)?;
    let mut phdr_table = alloc::vec![0u8; phdr_bytes as usize];
    if fs_read_at(path, hdr.e_phoff, &mut phdr_table)? != phdr_bytes as usize {
        return Err(ElfError::Invalid);
    }
    let phdr_entry = |i: usize| {
        let base = i * hdr.e_phentsize as usize;
        unsafe { core::ptr::read_unaligned(phdr_table[base..].as_ptr() as *const Elf64Phdr) }
    };
    let stack_limit = USER_MAX;
    let mut entry_in_exec = false;
    for i in 0..hdr.e_phnum as usize {
        let ph = phdr_entry(i);
        if ph.p_type != PT_LOAD {
            continue;
        }
        if ph.p_memsz == 0 || ph.p_filesz > ph.p_memsz {
            return Err(ElfError::Invalid);
        }
        if ph
            .p_offset
            .checked_add(ph.p_filesz)
            .ok_or(ElfError::Invalid)?
            > file_size
        {
            return Err(ElfError::Invalid);
        }
        let vaddr = ph.p_vaddr.checked_add(bias).ok_or(ElfError::Invalid)?;
        let end = vaddr.checked_add(ph.p_memsz).ok_or(ElfError::Invalid)?;
        if vaddr < vmm::USER_BASE || end > stack_limit {
            return Err(ElfError::Invalid);
        }
        let entry = hdr.e_entry.checked_add(bias).ok_or(ElfError::Invalid)?;
        if entry >= vaddr && entry < end {
            entry_in_exec = true;
        }
    }
    Ok(entry_in_exec)
}

pub fn load(path: &str) -> Result<LoadedElf, ElfError> {
    load_with_stack_pages(path, current_stack_pages())
}

/// exec 路径显式传入栈页数（从目标进程的 RLIMIT_STACK 读取），
/// 避免在已持进程表/槽锁的调用链里再走 current_proc_slot。
pub fn load_with_stack_pages(path: &str, stack_pages: usize) -> Result<LoadedElf, ElfError> {
    // Resolve path through VFS (applies POSIX symlink prefix substitution,
    // e.g. /lib/libsystem.so → /System/lib/libsystem.so).
    let mut abs_buf = [0u8; vfs::MAX_PATH];
    let abs_len = match vfs::resolve_into(path, &mut abs_buf) {
        Ok(len) => len,
        Err(_) => return Err(ElfError::ReadError),
    };
    let path = core::str::from_utf8(&abs_buf[..abs_len]).map_err(|_| ElfError::ReadError)?;

    // ---- Step 1: read ELF header from disk ----
    let mut hdr_buf = [0u8; core::mem::size_of::<Elf64Hdr>()];
    let n = fs_read_at(path, 0, &mut hdr_buf)?;
    if n < hdr_buf.len() {
        return Err(ElfError::ReadError);
    }
    let hdr = unsafe { core::ptr::read_unaligned(hdr_buf.as_ptr() as *const Elf64Hdr) };
    let file_stat = fs_stat(path)?;
    let file_size = file_stat.size;

    // ---- Step 2: validate ----
    if &hdr.e_ident[..4] != ELFMAG {
        return Err(ElfError::NotElf);
    }
    if hdr.e_ident[4] != 2 {
        return Err(ElfError::NotElf);
    } // ELFCLASS64
    if hdr.e_type != ET_EXEC && hdr.e_type != ET_DYN {
        return Err(ElfError::NotExec);
    }
    if hdr.e_machine != EM_X86_64 {
        return Err(ElfError::NotX86);
    }
    if hdr.e_phnum == 0 {
        return Err(ElfError::NoPhdr);
    }
    if hdr.e_ehsize as usize != core::mem::size_of::<Elf64Hdr>()
        || hdr.e_phentsize as usize != core::mem::size_of::<Elf64Phdr>()
    {
        return Err(ElfError::Invalid);
    }
    let phdr_bytes = (hdr.e_phnum as u64)
        .checked_mul(hdr.e_phentsize as u64)
        .ok_or(ElfError::Invalid)?;
    let phdr_end = hdr
        .e_phoff
        .checked_add(phdr_bytes)
        .ok_or(ElfError::Invalid)?;
    if phdr_end > file_size {
        return Err(ElfError::Invalid);
    }
    let stack_limit = USER_MAX;

    let mut interp = [0u8; vfs::MAX_PATH];
    let mut interp_len = 0usize;
    let mut phdr_addr = 0u64;
    // 整个 phdr 表一次读入（此前逐 phdr 单次 read_at，每个都是一次
    // RedoxFS 事务，几十个段累计成秒级启动开销）。
    let mut phdr_table = alloc::vec![0u8; phdr_bytes as usize];
    if fs_read_at(path, hdr.e_phoff, &mut phdr_table)? != phdr_bytes as usize {
        return Err(ElfError::Invalid);
    }
    let phdr_entry = |i: usize| {
        let base = i * hdr.e_phentsize as usize;
        unsafe {
            core::ptr::read_unaligned(
                phdr_table[base..].as_ptr() as *const Elf64Phdr,
            )
        }
    };
    for i in 0..hdr.e_phnum as usize {
        let ph = phdr_entry(i);
        if ph.p_type == PT_PHDR {
            phdr_addr = ph.p_vaddr;
        }
        if ph.p_type != PT_INTERP {
            continue;
        }
        if ph.p_filesz == 0 || ph.p_filesz as usize > interp.len() {
            return Err(ElfError::Invalid);
        }
        let n = fs_read_at(path, ph.p_offset, &mut interp[..ph.p_filesz as usize])?;
        if n != ph.p_filesz as usize {
            return Err(ElfError::Invalid);
        }
        interp_len = interp.iter().position(|&b| b == 0).unwrap_or(n);
        if interp_len == 0 {
            return Err(ElfError::Invalid);
        }
        break;
    }

    // ---- Step 3: create user page directory ----
    let pd = vmm::create_user_pd().ok_or(ElfError::MapFailed)?;
    let load_bias = if hdr.e_type == ET_DYN {
        match choose_dyn_bias(&pd, path, &hdr, file_size, vmm::USER_BASE) {
            Ok(bias) => bias,
            Err(error) => {
                vmm::free_user_pd(&pd);
                return Err(error);
            }
        }
    } else {
        0
    };
    let mut entry_in_exec = match validate_segments(path, file_size, &hdr, load_bias) {
        Ok(value) => value,
        Err(error) => {
            vmm::free_user_pd(&pd);
            return Err(error);
        }
    };
    if phdr_addr != 0 {
        phdr_addr = phdr_addr.checked_add(load_bias).ok_or(ElfError::Invalid)?;
    }
    // ---- Step 4: process program headers ----
    let phdr_count = hdr.e_phnum as usize;
    let entry = hdr
        .e_entry
        .checked_add(load_bias)
        .ok_or(ElfError::Invalid)?;

    for i in 0..phdr_count {
        let ph = phdr_entry(i);
        if ph.p_type != PT_LOAD {
            continue;
        }

        let vaddr = ph.p_vaddr.checked_add(load_bias).ok_or(ElfError::Invalid)?;
        let filesz = ph.p_filesz;
        let memsz = ph.p_memsz;
        let foffset = ph.p_offset;
        if memsz == 0 || filesz > memsz {
            return Err(ElfError::Invalid);
        }
        let file_end = foffset.checked_add(filesz).ok_or(ElfError::Invalid)?;
        if file_end > file_size {
            return Err(ElfError::Invalid);
        }
        let seg_end = vaddr.checked_add(memsz).ok_or(ElfError::Invalid)?;
        if vaddr < vmm::USER_BASE || seg_end > stack_limit {
            return Err(ElfError::Invalid);
        }
        if entry >= vaddr && entry < seg_end {
            entry_in_exec = true;
        }

        // Calculate pages needed
        let page_start = vaddr & !(PAGE_SIZE as u64 - 1);
        let page_end = seg_end
            .checked_add(PAGE_SIZE as u64 - 1)
            .ok_or(ElfError::Invalid)?
            & !(PAGE_SIZE as u64 - 1);
        let mut share_candidates = Vec::new();
        let share_readonly = ENABLE_SHARED_ELF_PAGE_CACHE
            && ph.p_flags & 2 == 0
            && (foffset & (PAGE_SIZE as u64 - 1)) == (vaddr & (PAGE_SIZE as u64 - 1));
        let first_page_offset = vaddr & (PAGE_SIZE as u64 - 1);
        let file_page_base = foffset
            .checked_sub(first_page_offset)
            .ok_or(ElfError::Invalid)?;
        let segment_file_end = foffset.checked_add(filesz).ok_or(ElfError::Invalid)?;
        if !share_readonly {
            // Keep the established segment mapper until cached replacement can
            // safely split pre-existing huge PDEs.
            if let Err(error) = map_unmapped_range(&pd, page_start, page_end) {
                crate::dmesg::log(crate::dmesg::LOG_ERR, "[ELF] program segment map failed");
                vmm::free_user_pd(&pd);
                return Err(error);
            }
        } else {
            // A page is eligible only if an adjacent PT_LOAD did not install
            // it first. Boundary pages remain private.
            let mut page = page_start;
            while page < page_end {
                let was_mapped = vmm::is_user_page_mapped(&pd, page);
                let page_file_offset = file_page_base
                    .checked_add(page - page_start)
                    .ok_or(ElfError::Invalid)?;
                // Only complete file pages can be shared. The first page can
                // contain ELF headers or data outside this PT_LOAD, and the
                // last page can contain BSS; both remain process-private.
                let complete_file_page = page != page_start
                    && page_file_offset >= foffset
                    && page_file_offset
                        .checked_add(PAGE_SIZE as u64)
                        .map_or(false, |end| end <= segment_file_end);
                if !was_mapped {
                    if complete_file_page {
                        share_candidates.push(page);
                    }
                    if let Err(error) = map_unmapped_range(&pd, page, page + PAGE_SIZE as u64) {
                        crate::dmesg::log(crate::dmesg::LOG_ERR, "[ELF] program segment map failed");
                        vmm::free_user_pd(&pd);
                        return Err(error);
                    }
                }
                page = page
                    .checked_add(PAGE_SIZE as u64)
                    .ok_or(ElfError::Invalid)?;
            }
        }

        // Populate the private (non-shared) bytes before optional shared-page
        // replacement. 只读段里将要被共享页替换的整页不需要先读进私有帧:
        // 那些字节随后会被 prefill/共享缓存覆盖。此前无条件全段读取,
        // 1.4MB 镜像 = 11 笔 128KB 事务白白多读一遍。
        {
            let mut populate = |rel_start: u64, rel_end: u64| -> Result<(), ElfError> {
                let mut src_off = foffset.checked_add(rel_start).ok_or(ElfError::Invalid)?;
                let mut dst_virt = vaddr.checked_add(rel_start).ok_or(ElfError::Invalid)?;
                let mut remaining = rel_end.saturating_sub(rel_start);
                let mut chunk_buf = ELF_READ_BUF.lock();
                while remaining > 0 {
                    let to_read = remaining.min(READ_BUF as u64) as usize;
                    let n = fs_read_at(path, src_off, &mut chunk_buf[..to_read])?;
                    if n != to_read {
                        return Err(ElfError::ReadError);
                    }
                    vmm::write_user(&pd, dst_virt, &chunk_buf[..n]);
                    src_off += n as u64;
                    dst_virt += n as u64;
                    remaining -= n as u64;
                }
                Ok(())
            };
            if share_candidates.is_empty() {
                populate(0, filesz)?;
            } else {
                let head = share_candidates[0].saturating_sub(vaddr).min(filesz);
                if head > 0 {
                    populate(0, head)?;
                }
                let tail_start = share_candidates[share_candidates.len() - 1]
                    .saturating_add(PAGE_SIZE as u64)
                    .saturating_sub(vaddr);
                if tail_start < filesz {
                    populate(tail_start, filesz)?;
                }
            }
        }
        // BSS: zero bytes from filesz..memsz are already zeroed (map_user_pages zeroes frames)

        for page in share_candidates {
            let segment_page_offset = page - page_start;
            // PT_LOAD permits matching non-zero page offsets for p_offset and
            // p_vaddr. The backing-file page begins before the segment's
            // first byte in that case, so every following page must retain
            // that initial subtraction. Using `foffset + page_offset` shifts
            // all later code/data pages and leads to arbitrary user faults.
            let file_offset = file_page_base
                .checked_add(segment_page_offset)
                .ok_or(ElfError::Invalid)?;
            // 128KB 窗口批量预填共享页缓存：一次 read_at 覆盖 ≤32 个整页，
            // 把逐页 4KB 读盘降到每窗口一次；窗口内后续页直接命中缓存。
            // share_candidates 只含完整文件页（data_len==PAGE_SIZE），与
            // prefill 的整页 key 一致；prefill 失败时回退逐页 shared_elf_page。
            let frame = match prefill_shared_window(path, file_stat, file_offset) {
                Some(frame) => frame,
                None => {
                    let data_offset = 0;
                    let available = segment_file_end.saturating_sub(file_offset);
                    let data_len = (available as usize).min(PAGE_SIZE - data_offset);
                    shared_elf_page(path, file_stat, file_offset, data_offset, data_len)?
                }
            };
            let mapped = vmm::replace_user_frame(&pd, page, frame, ph.p_flags & 1 != 0);
            if pmm::dec_refcount(frame) == 0 {
                pmm::free_frame(frame);
            }
            if !mapped {
                vmm::free_user_pd(&pd);
                return Err(ElfError::MapFailed);
            }
        }
    }

    if !entry_in_exec {
        vmm::free_user_pd(&pd);
        return Err(ElfError::Invalid);
    }

    let program_entry = entry;
    let (entry, interp_base) = if interp_len != 0 {
        let interp_path =
            core::str::from_utf8(&interp[..interp_len]).map_err(|_| ElfError::Invalid)?;
        // Keep the interpreter outside the main PIE image even if the free
        // range scanner encounters an incompletely split page-table branch.
        let (_, main_end) = image_span(path, &hdr, file_size)?;
        let interp_hint = load_bias
            .checked_add(main_end)
            .and_then(|value| value.checked_add(PAGE_SIZE as u64 - 1))
            .map(|value| value & !(PAGE_SIZE as u64 - 1))
            .ok_or(ElfError::Invalid)?;
        match map_interpreter(interp_path, &pd, interp_hint) {
            Ok(v) => v,
            Err(e) => {
                vmm::free_user_pd(&pd);
                return Err(e);
            }
        }
    } else {
        (entry, 0)
    };

    // ---- Step 5: allocate a randomized user stack and an unmapped guard ----
    // RLIMIT_STACK：默认 8 MiB；用户 setrlimit 后按 cur 保留。
    let stack_region_pages = stack_pages
        .checked_add(USER_STACK_GUARD_PAGES)
        .ok_or(ElfError::MapFailed)?;
    let stack_guard =
        match vmm::find_random_free_user_range(&pd, vmm::USER_BASE, stack_region_pages, USER_MAX) {
            Some(base) => base,
            None => {
                vmm::free_user_pd(&pd);
                return Err(ElfError::MapFailed);
            }
        };
    let stack_base = stack_guard
        .checked_add(USER_STACK_GUARD_PAGES as u64 * PAGE_SIZE as u64)
        .ok_or(ElfError::MapFailed)?;
    // V12/V10：8 MiB 栈只保留 VMA 地址空间，页在首次访问时按需分配。
    // 旧实现每次 exec 预映射整段栈，256 MB 测试机 + 多进程会直接吃满；
    // argv/env 的写入发生在 VMA 插入之后，走 lazy_alloc_user_page。
    let stack_top = stack_base
        .checked_add(stack_pages as u64 * PAGE_SIZE as u64)
        .ok_or(ElfError::MapFailed)?;

    let phdr_addr = if phdr_addr != 0 {
        phdr_addr
    } else {
        let mut derived = 0u64;
        for i in 0..phdr_count {
            let ph = phdr_entry(i);
            if ph.p_type == PT_LOAD
                && hdr.e_phoff >= ph.p_offset
                && hdr.e_phoff < ph.p_offset.saturating_add(ph.p_filesz)
            {
                derived = load_bias
                    .checked_add(ph.p_vaddr)
                    .and_then(|v| v.checked_add(hdr.e_phoff - ph.p_offset))
                    .ok_or(ElfError::Invalid)?;
                break;
            }
        }
        if derived == 0 {
            return Err(ElfError::Invalid);
        }
        derived
    };

    Ok(LoadedElf {
        pd,
        entry,
        program_entry,
        stack_top,
        stack_base,
        stack_guard,
        stack_pages,
        load_bias,
        interp_base,
        phdr_addr,
        phent: hdr.e_phentsize as u64,
        phnum: hdr.e_phnum as u64,
        interp,
        interp_len,
    })
}
