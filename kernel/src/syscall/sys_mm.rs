// sys_mm.rs — Memory-management & environment syscalls:
//   mmap / munmap / getenv / setenv / unsetenv

use super::*;
use alloc::vec::Vec;

/// brk(addr)：Forma 的堆扩展统一走 mmap；这里只回报当前 program break。
/// addr==0 是“查询”语义；非零请求不移动 break，返回当前值让 libc 回退 mmap。
/// 这样 SYS_BRK 有了确定的语义，而不是 ABI 里声明了却永远 ENOSYS。
pub(super) fn sys_brk(_addr: u64) -> i64 {
    let Some(slot) = current_proc_slot() else {
        return ESRCH as i64;
    };
    process::with_slot(slot, |p| p.mmap_brk as i64).unwrap_or(ESRCH as i64)
}

// ---- Diagnostic ring of user mapping operations (dumped on ring-3 PF) ----
#[derive(Clone, Copy)]
pub(crate) struct MapLog {
    op: u8, // a=anon mmap, f=file mmap, u=munmap, r=rtld page replace
    pid: u32,
    addr: u64,
    pages: u64,
    prot: u32,
    who: u64,
}
const MAP_LOG_CAP: usize = 64;
static mut MAP_LOG: [MapLog; MAP_LOG_CAP] =
    [MapLog { op: 0, pid: 0, addr: 0, pages: 0, prot: 0, who: 0 }; MAP_LOG_CAP];
static MAP_LOG_SEQ: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

pub(crate) fn map_log_record(op: u8, addr: u64, pages: u64, prot: u32) {
    let i = MAP_LOG_SEQ.fetch_add(1, core::sync::atomic::Ordering::Relaxed) % MAP_LOG_CAP;
    unsafe {
        MAP_LOG[i] = MapLog {
            op, pid: sched::current_pid() as u32, addr, pages, prot,
            who: super::caller_user_rip(),
        };
    }
}

pub(crate) fn map_log_dump(pid: u64) {
    for slot in 0..MAP_LOG_CAP {
        let e = unsafe { MAP_LOG[slot] };
        if e.op != 0 && e.pid as u64 == pid {
            let line = alloc::format!(
                "[#PF]  map op={} addr={:016x} pages={} prot={} who={:016x}",
                e.op as char, e.addr, e.pages, e.prot, e.who
            );
            crate::idt::serial_line(&line);
        }
    }
}

pub(super) fn find_non_stack_range(proc: &process::Process, pages: usize) -> Option<u64> {
    // demand paging 后 mmap 只登记 VMA、不建叶页表，页表级空闲查找会把
    // 已保留区间误判为空闲。这里改为在"已占用区间"（VMA + 初始栈）的
    // 补集上扫描空洞——占用列表按 base 排序合并后，从随机起点探测。
    let bytes = (pages as u64).checked_mul(pmm::PAGE_SIZE as u64)?;
    if bytes == 0 {
        return None;
    }
    let mut occ: Vec<(u64, u64)> = proc.vmas.iter().map(|v| (v.base, v.end)).collect();
    if proc.user_stack_guard != 0 {
        occ.push((proc.user_stack_guard, proc.user_stack_top));
    }
    occ.sort_unstable();
    let mut merged: Vec<(u64, u64)> = Vec::new();
    for (s, e) in occ {
        if let Some(last) = merged.last_mut() {
            if s <= last.1 {
                if e > last.1 {
                    last.1 = e;
                }
                continue;
            }
        }
        merged.push((s, e));
    }
    let floor = vmm::USER_BASE;
    let ceiling = vmm::USER_MMAP_MAX;
    let span_room = ceiling.checked_sub(floor)?;
    if bytes > span_room {
        return None;
    }
    let slots = (span_room - bytes) / pmm::PAGE_SIZE as u64 + 1;
    let seed = match crate::entropy::next_u64() {
        Some(s) => s,
        None => {
            crate::dmesg::log(crate::dmesg::LOG_ERR, "[MMAP] fail: entropy unavailable");
            return None;
        }
    };
    let mut cursor = floor + (seed % slots) * pmm::PAGE_SIZE as u64;
    let mut wraps = 0u32;
    // 最多合并区间数+2 轮探测；回绕一次后仍无空洞则放弃。
    for _ in 0..(merged.len() + 2) {
        match merged.iter().find(|(_, e)| *e > cursor) {
            Some(&(s, e)) => {
                if s > cursor && s - cursor >= bytes {
                    return Some(cursor);
                }
                cursor = e;
            }
            None => {
                if ceiling - cursor >= bytes {
                    return Some(cursor);
                }
                cursor = floor;
                wraps += 1;
                if wraps > 1 {
                    break;
                }
            }
        }
    }
    None
}

pub(super) fn sys_mprotect(addr: u64, len: u64, prot: u32) -> i32 {
    const PROT_READ: u32 = 1;
    const PROT_WRITE: u32 = 2;
    const PROT_EXEC: u32 = 4;
    if len == 0
        || addr % pmm::PAGE_SIZE as u64 != 0
        || prot & !(PROT_READ | PROT_WRITE | PROT_EXEC) != 0
    {
        return EINVAL;
    }
    let pages = match len.checked_add(pmm::PAGE_SIZE as u64 - 1) {
        Some(v) => (v / pmm::PAGE_SIZE as u64) as usize,
        None => return EINVAL,
    };
    let end = match addr.checked_add(pages as u64 * pmm::PAGE_SIZE as u64) {
        Some(v) => v,
        None => return EINVAL,
    };
    if addr < vmm::USER_BASE || end > vmm::USER_MAX || prot == 0 {
        return EINVAL;
    }
    let pid = sched::current_pid();
    let mut procs = process::table_locked();
    let proc = match procs.iter_mut().find(|p| p.pid == pid) {
        Some(p) => p,
        None => return EFAULT,
    };
    if proc.overlaps_initial_stack(addr, end) {
        return EINVAL;
    }
    let vma_prot = (if prot & PROT_READ != 0 { vmm::VMA_READ } else { 0 })
        | (if prot & PROT_WRITE != 0 { vmm::VMA_WRITE } else { 0 })
        | (if prot & PROT_EXEC != 0 { vmm::VMA_EXEC } else { 0 });
    if vmm::with_user_page_tables(|| {
        vmm::protect_user_pages(
            &proc.page_dir,
            addr,
            pages,
            prot & PROT_WRITE != 0,
            prot & PROT_EXEC != 0,
        )
    }) {
        // 同步更新 VMA 权限（缺页惰性分配按 VMA 决定帧权限位）。
        let affected: Vec<vmm::Vma> = proc
            .vmas
            .iter()
            .filter(|v| v.overlaps(addr, end))
            .copied()
            .collect();
        vmm::vma_remove_range(&mut proc.vmas, addr, end);
        for v in affected {
            let s = v.base.max(addr);
            let e = v.end.min(end);
            if s < e {
                let file = if v.file.node != 0 {
                    vmm::FileBacking {
                        backend: v.file.backend,
                        node: v.file.node,
                        off: v.file.off + (s - v.base),
                    }
                } else {
                    v.file
                };
                vmm::vma_insert(
                    &mut proc.vmas,
                    vmm::Vma { base: s, end: e, prot: vma_prot | (v.prot & vmm::VMA_PINNED), kind: v.kind, shared: v.shared, shm: v.shm, file },
                );
            }
        }
        0
    } else {
        EINVAL
    }
}

/// SYS_DEVMGR_ATTACH(808)：把内核键盘 scancode 共享通道（1 页）
/// 映射进当前进程地址空间（只读）。返回用户虚拟地址；失败返回负 errno。
///
/// 机制：分配匿名共享对象 id，把内核保留帧预登记进全局共享帧缓存；
/// 用户首次访问缺页时由 lazy_alloc_user_page 命中该帧直接映射
/// （vmm_user.rs 的 shared+shm 分支），与跨 fork 匿名共享同一路径。
pub(super) fn sys_devmgr_shm_attach(shm: u64) -> i64 {
    if shm == 0 {
        return EINVAL as i64;
    }
    let pages = vmm::anon_shm_pages(shm) as usize;
    if pages == 0 {
        return EINVAL as i64;
    }
    let pid = sched::current_pid();
    let base = {
        let procs = process::table_locked();
        match procs.iter().find(|p| p.pid == pid) {
            Some(proc) => find_non_stack_range(proc, pages),
            None => None,
        }
    };
    let base = match base {
        Some(b) => b,
        None => return ENOMEM as i64,
    };
    let reserved = {
        let procs = process::table_locked();
        match procs.iter().find(|p| p.pid == pid) {
            Some(proc) => vmm::with_user_page_tables(|| {
                vmm::map_user_range_reserve(&proc.page_dir, base, pages)
            }),
            None => false,
        }
    };
    if !reserved {
        return ENOMEM as i64;
    }
    let mut procs = process::table_locked();
    if let Some(proc) = procs.iter_mut().find(|p| p.pid == pid) {
        vmm::vma_insert(
            &mut proc.vmas,
            vmm::Vma {
                base,
                end: base + (pages as u64) * crate::pmm::PAGE_SIZE as u64,
                prot: vmm::VMA_READ | vmm::VMA_WRITE,
                kind: vmm::VmaKind::Mmap,
                shared: true,
                shm,
                file: vmm::NO_FILE,
            },
        );
        return base as i64;
    }
    ENOMEM as i64
}

/// SYS_DEVMGR_SHM_CREATE(807)：用户态驱动/服务创建共享对象。
/// `name_ptr` 指向 NUL 结尾名字（≤23 字节），`pages` 为页数。
/// 分配 pages 个连续帧并登记到全局匿名共享表；返回共享对象 id。
pub(super) fn sys_devmgr_shm_create(name_ptr: u64, pages: u64) -> i64 {
    if pages == 0 || pages > 4096 {
        return EINVAL as i64;
    }
    // 读用户名字（NUL 结尾，≤24 字节）。
    let mut name = [0u8; 24];
    let n = match copy_user_str(name_ptr, &mut name) {
        Ok(n) => n,
        Err(_) => return EFAULT as i64,
    };
    let shm = vmm::anon_shm_alloc_id();
    // 分配连续帧并逐页登记。缺页时 lazy_alloc_user_page 经 anon_shm_frame_lookup
    // 命中这些帧（refcount 由 pmm 借用 + 每次映射 inc）。
    let base = match crate::pmm::alloc_kind(crate::pmm::FrameKind::Contig(pages as usize)) {
        Some(b) => b,
        None => return ENOMEM as i64,
    };
    // 清零新帧：共享对象创建语义为初始全零（POSIX shm 一致）。pmm 帧
    // 复用时不保证内容，环头/指针字段若不清零会被读到旧页残留（如
    // ELF 符号）当成业务数据。
    for i in 0..pages {
        let phys = base + i * crate::pmm::PAGE_SIZE as u64;
        unsafe {
            core::ptr::write_bytes(crate::vmm::phys_win(phys) as *mut u8, 0, crate::pmm::PAGE_SIZE);
        }
    }
    for i in 0..pages {
        crate::pmm::inc_refcount(base + i * crate::pmm::PAGE_SIZE as u64);
        // 缓存已改 Vec 扩容,不会因容量失败;Err 仅在并发重复登记时出现,
        // fresh id 首次登记不可能命中。
        if vmm::anon_shm_frame_insert(shm, i, base + i * crate::pmm::PAGE_SIZE as u64).is_err() {
            return ENOSPC as i64;
        }
    }
    crate::ipc_namespace::shm_register(&name[..n], shm);
    shm as i64
}

/// SYS_DEVMGR_SHM_LOOKUP(809)：按名字查共享对象 id。未找到返回 ENOENT。
pub(super) fn sys_devmgr_shm_lookup(name_ptr: u64) -> i64 {
    let mut name = [0u8; 24];
    let n = match copy_user_str(name_ptr, &mut name) {
        Ok(n) => n,
        Err(_) => return EFAULT as i64,
    };
    match crate::ipc_namespace::shm_lookup(&name[..n]) {
        Some(shm) => shm as i64,
        None => ENOENT as i64,
    }
}

/// SYS_SVC_REGISTER(810)：服务进程把 /dev、/sys 转发通道的共享对象句柄
/// 显式上报给内核。内核存入固定槽位（不按名字查找），供 service_fs 转发。
pub(super) fn sys_svc_register(which: u64, shm: u64) -> i64 {
    // 存量修复(安全):此调用此前无任何权限校验——任意用户进程可把
    // /dev、/sys 的内核 rpc 通道换成自己的共享对象,读全部设备请求、
    // 伪造设备响应。仅 root(devmgr/sysmgr)可注册。
    let Some(cur_slot) = current_proc_slot() else { return ESRCH as i64; };
    let creds = crate::process::table_locked()[cur_slot].creds;
    if !creds.is_root() {
        return EPERM as i64;
    }
    if which >= crate::service_fs::SVC_CHANNELS as u64 {
        return EINVAL as i64;
    }
    // 校验句柄确实是已登记的共享对象（含至少 1 页）。
    if shm == 0 || vmm::anon_shm_pages(shm) < 1 {
        return EINVAL as i64;
    }
    if crate::service_fs::register_channel(which as usize, shm) {
        0
    } else {
        EINVAL as i64
    }
}

/// SYS_SVC_QUERY(811)：服务进程查询转发通道句柄（0 = 未注册）。
pub(super) fn sys_svc_query(which: u64) -> i64 {
    crate::service_fs::channel_handle(which as usize) as i64
}

pub(super) fn sys_mmap(addr: u64, len: u64, prot: u32, flags: u32, fd: u64, offset: u64) -> i64 {
    const PROT_READ: u32 = 1;
    const PROT_WRITE: u32 = 2;
    const PROT_EXEC: u32 = 4;
    const MAP_SHARED: u32 = 0x01;
    const MAP_PRIVATE: u32 = 0x02;
    const MAP_ANONYMOUS: u32 = 0x20;
    if len == 0 {
        return EINVAL as i64;
    }
    if addr != 0 && addr % pmm::PAGE_SIZE as u64 != 0 {
        return EINVAL as i64;
    }
    // PROT_NONE (prot == 0) is legal POSIX: stacker/stack-growth crates map a
    // guard region PROT_NONE and later mprotect the usable middle to RW.
    if prot & !(PROT_READ | PROT_WRITE | PROT_EXEC) != 0 {
        return EINVAL as i64;
    }
    let map_anon = flags & MAP_ANONYMOUS != 0 || fd as i64 == -1;
    let map_shared = flags & MAP_SHARED != 0;
    if !map_anon && offset % pmm::PAGE_SIZE as u64 != 0 {
        return EINVAL as i64;
    }
    let pages = match len.checked_add(pmm::PAGE_SIZE as u64 - 1) {
        Some(v) => (v / pmm::PAGE_SIZE as u64) as usize,
        None => return EINVAL as i64,
    };
    if pages == 0 {
        return EINVAL as i64;
    }
    let span = match (pages as u64).checked_mul(pmm::PAGE_SIZE as u64) {
        Some(v) => v,
        None => return EINVAL as i64,
    };
    let pid = sched::current_pid();

    // RLIMIT_AS：虚拟地址空间总量上限（POSIX 语义，超限 ENOMEM）。
    if let Some(limit) = {
        let procs = process::table_locked();
        procs
            .iter()
            .find(|p| p.pid == pid)
            .map(|p| p.rlimits[abi::resource::RLIMIT_AS as usize].cur)
    } {
        if limit != abi::resource::RLIM_INFINITY {
            let used: u64 = {
                let procs = process::table_locked();
                procs
                    .iter()
                    .find(|p| p.pid == pid)
                    .map(|p| p.vmas.iter().map(|v| v.end.saturating_sub(v.base)).sum())
                    .unwrap_or(0)
            };
            if used.saturating_add(span) > limit {
                return ENOMEM as i64;
            }
        }
    }

    // RLIMIT_DATA：匿名私有映射（堆/数据段）总量上限。
    if map_anon && !map_shared {
        let (limit, used) = process::with_process(pid, |p| {
            let limit = p.rlimits[abi::resource::RLIMIT_DATA as usize].cur;
            let used = p
                .vmas
                .iter()
                .filter(|v| v.file.node == 0 && !v.shared)
                .map(|v| v.end.saturating_sub(v.base))
                .sum::<u64>();
            (limit, used)
        })
        .unwrap_or((abi::resource::RLIM_INFINITY, 0));
        if limit != abi::resource::RLIM_INFINITY && used.saturating_add(span) > limit {
            return ENOMEM as i64;
        }
    }

    // POSIX：`mmap` 一个 shm 能力 fd（MAP_SHARED）——零拷贝共享内存对象。
    // 必须在文件映射解析之前判掉：shm cap 不是 VFS fd，`resolve_vfd` 会 EBADF。
    // 只支持整对象映射（offset == 0）；窗口映射需要页级记账，暂不做。
    if !map_anon {
        let shm = {
            let Some(slot) = current_proc_slot() else { return ESRCH as i64; };
            let entry = super::fd_entry(slot, fd as usize);
            match entry.object {
                crate::process::CapObject::ShmRegion(id) => Some((id, entry.rights)),
                _ => None,
            }
        };
        if let Some((shm_id, rights)) = shm {
            if !map_shared || offset != 0 {
                return EINVAL as i64; // shm 无私有映射语义、无窗口映射
            }
            if rights & crate::process::CAP_MAP == 0 {
                return EPERM as i64;
            }
            if prot & PROT_WRITE != 0 && rights & crate::process::CAP_WRITE == 0 {
                return EPERM as i64;
            }
            let size = match crate::ipc_shm::shm_attrs(shm_id) {
                Some((_, size)) => size,
                None => return EBADF as i64,
            };
            if span > size {
                return EINVAL as i64;
            }
            let va = crate::ipc_shm::shm_map_current(shm_id, addr);
            if va == 0 {
                return ENOMEM as i64;
            }
            // 记账：munmap 依此释放映射引用（否则 maps 计数泄漏，区域永不释放）。
            {
                let mut procs = process::table_locked();
                if let Some(p) = procs.iter_mut().find(|p| p.pid == pid) {
                    if p.shm_maps.try_reserve(1).is_ok() {
                        p.shm_maps.push((va, shm_id));
                    }
                }
            }
            return va as i64;
        }
    }
    // ── 文件映射：文件信息必须在进程表锁外解析。vfs::stat 的 check_access
    //    内部会再次获取进程表锁（持锁调用 = 同核自旋锁重入死锁，整机冻结）；
    //    且 REDOX 锁与进程表锁锁序相反，持进程表锁做盘 IO 存在交叉死锁风险。
    //    故文件信息（path/stat/node/backend）全部锁外取得。 ──
    let file_info: Option<(crate::fs_driver::FsBackend, u64, u64, usize)> = if map_anon {
        None
    } else {
        let mut path_buf = [0u8; crate::vfs::MAX_PATH];
        // 用户 fd → 全局 FDS 索引(cap 表翻译,漏翻会映射到别的进程的文件)。
        let vfd = match super::sys_fs::resolve_vfd(fd as u32) {
            Ok(v) => v,
            Err(_) => return EBADF as i64,
        };
        let path_len = match crate::vfs::fd_path(vfd, &mut path_buf) {
            Ok(n) => n,
            Err(_) => return EINVAL as i64,
        };
        let path = match core::str::from_utf8(&path_buf[..path_len]) {
            Ok(s) => s,
            Err(_) => return EINVAL as i64,
        };
        let st = match crate::vfs::stat(path) {
            Ok(s) => s,
            Err(_) => return EINVAL as i64,
        };
        // 存量修复(安全):文件映射此前无任何 access-mode/DAC 检查——
        // O_RDONLY fd 可 PROT_WRITE 共享映射写回(绕过 vfs::write 的清位
        // 与全部 DAC),无读权限者可读映射。POSIX:prot 与 fd 打开模式
        // 不匹配返 EACCES;映射权限须过 DAC check_access。
        let fd_mode = match crate::vfs::get_flags(vfd) {
            Ok(f) => (f & 0x03) as u32,
            Err(_) => return EBADF as i64,
        };
        let want_read = prot & (PROT_READ | PROT_EXEC) != 0;
        let want_write = prot & PROT_WRITE != 0;
        if let Some(slot) = current_proc_slot() {
            let entry = fd_entry(slot, fd as usize);
            if want_read && !entry.has(process::CAP_READ) {
                return EACCES as i64;
            }
            if want_write && !entry.has(process::CAP_WRITE) {
                return EACCES as i64;
            }
        } else {
            return ESRCH as i64;
        }
        if want_write && fd_mode == crate::vfs::O_RDONLY as u32 {
            return EACCES as i64;
        }
        if want_read && fd_mode == 1 {
            // O_WRONLY
            return EACCES as i64;
        }
        if want_read && crate::vfs::check_access(path, crate::security::Access::Read).is_err() {
            return EACCES as i64;
        }
        if want_write
            && crate::vfs::check_access(path, crate::security::Access::Write).is_err()
        {
            return EACCES as i64;
        }
        let avail = st.size.saturating_sub(offset);
        let map_bytes = avail.min(len);
        if map_bytes == 0 {
            return EINVAL as i64;
        }
        let map_pages = ((map_bytes + pmm::PAGE_SIZE as u64 - 1) / pmm::PAGE_SIZE as u64) as usize;
        let backend = crate::fs_driver::FsBackend::for_path(path);
        // 优先用 fd 表缓存的 node id（open 时解析，免二次 resolve；也解耦具体 FS）。
        // 存量修复(安全):此处必须用**已解析的全局 fd**(vfd)——fd_node_id 索引
        // 的是全局 FDS 表,传用户 fd 会取到另一个(别的进程)全局 fd 的 node id。
        let node = {
            let cached = crate::vfs::fd_node_id(vfd);
            if cached != 0 {
                cached
            } else {
                backend.resolve_node_id(path)
            }
        };
        if node == 0 {
            return EINVAL as i64;
        }
        Some((backend, node, map_bytes, map_pages))
    };

    // ── 锁内：地址分配与重叠检查（需要 vmas）；短持锁，不跨盘 IO。 ──
    let (base, end, vma_prot, overlap_bad) = {
        let procs = process::table_locked();
        let Some(proc) = procs.iter().find(|p| p.pid == pid) else {
            return ENOMEM as i64;
        };
        let base: u64 = if addr != 0 {
            addr
        } else {
            match find_non_stack_range(proc, pages) {
                Some(b) => b,
                None => {
                    crate::dmesg::log(crate::dmesg::LOG_WARN, "[MMAP] fail: no address-space hole (ENOMEM)");
                    return ENOMEM as i64;
                }
            }
        };
        let end = match base.checked_add(span) {
            Some(v) => v,
            None => return EINVAL as i64,
        };
        let overlap_bad = base < vmm::USER_BASE
            || end > vmm::USER_MMAP_MAX
            || proc.overlaps_initial_stack(base, end)
            || vmm::vma_overlaps(&proc.vmas, base, end);
        let vma_prot = (if prot & PROT_READ != 0 { vmm::VMA_READ } else { 0 })
            | (if prot & PROT_WRITE != 0 { vmm::VMA_WRITE } else { 0 })
            | (if prot & PROT_EXEC != 0 { vmm::VMA_EXEC } else { 0 });
        (base, end, vma_prot, overlap_bad)
    };
    if overlap_bad {
        return EINVAL as i64;
    }

    if map_anon {
        // demand paging：只登记 VMA + 建页表目录层，物理帧延迟到缺页。
        // MAP_SHARED 匿名：缺页时惰性分配帧并打 PTE_SHM（见
        // lazy_alloc_user_page），fork 后父子共享同一帧、写直达。
        // 同一次匿名共享 mmap 分配一个 shm 对象 id，登记表据此跨 fork
        // 共享 fork 后懒分配的页。
        let shm_id = if map_shared { vmm::anon_shm_alloc_id() } else { 0 };
        let reserved = {
            let procs = process::table_locked();
            let r = match procs.iter().find(|p| p.pid == pid) {
                Some(proc) => vmm::with_user_page_tables(|| {
                    // Reserve the page-table path only; physical frames are
                    // installed by the normal fault-time allocator.
                    vmm::map_user_range_reserve(&proc.page_dir, base, pages)
                }),
                None => false,
            };
            r
        };
        if reserved {
            let mut procs = process::table_locked();
            if let Some(proc) = procs.iter_mut().find(|p| p.pid == pid) {
                vmm::vma_insert(
                    &mut proc.vmas,
                    vmm::Vma {
                        base,
                        end,
                        prot: vma_prot | if proc.mlock_future { vmm::VMA_PINNED } else { 0 },
                        kind: vmm::VmaKind::Mmap,
                        shared: map_shared,
                        shm: shm_id,
                        file: vmm::NO_FILE,
                    },
                );
                map_log_record(b'a', base, pages as u64, vma_prot);
                proc.mmap_brk = end;
                return base as i64;
            }
        }
        return ENOMEM as i64;
    }

    // 文件映射。缺页路径不能做磁盘 IO（运行时读盘走中断后台队列会睡眠），
    // 故在进程上下文 mmap 时逐页预读填充；映射长度截断到文件剩余部分。
    //   MAP_PRIVATE：每进程私有帧（写私有、不回写文件）。
    //   MAP_SHARED：全局帧缓存 (node,page)→帧，所有映射者共享同一帧
    //   （PTE_SHM），写直达、跨进程互见；写回由最后解除映射者触发。
    let (backend, node, map_bytes, map_pages) = match file_info {
        Some(info) => info,
        None => return EINVAL as i64,
    };
    let map_end = match base.checked_add(map_pages as u64 * pmm::PAGE_SIZE as u64) {
        Some(v) => v,
        None => return EINVAL as i64,
    };
    if map_end > vmm::USER_MMAP_MAX {
        return EINVAL as i64;
    }

    // 文件映射（V7）：只登记 VMA + 页表目录层，物理帧与文件内容在缺页时
    // 回填（demand mmap）。页缓存由后端 read_at_node_id 统一提供；MAP_SHARED
    // 的写入经共享帧缓存，在最后解除映射时回写。
    let reserved = {
        let procs = process::table_locked();
        procs
            .iter()
            .find(|p| p.pid == pid && p.is_alive())
            .map(|proc| {
                vmm::with_user_page_tables(|| {
                    vmm::map_user_range_reserve(&proc.page_dir, base, map_pages)
                })
            })
            .unwrap_or(false)
    };
    if !reserved {
        return ENOMEM as i64;
    }

    // 登记 VMA（锁内短持）。
    let mut procs = process::table_locked();
    if let Some(proc) = procs.iter_mut().find(|p| p.pid == pid) {
        vmm::vma_insert(
            &mut proc.vmas,
            vmm::Vma {
                base,
                end: map_end,
                prot: vma_prot | if proc.mlock_future { vmm::VMA_PINNED } else { 0 },
                kind: vmm::VmaKind::Mmap,
                shared: map_shared,
                shm: 0,
                file: vmm::FileBacking { backend, node, off: offset },
            },
        );
        map_log_record(b'f', base, map_pages as u64, vma_prot);
        proc.mmap_brk = map_end;
        return base as i64;
    }
    ENOMEM as i64
}

/// Replace one anonymous loader-reservation page with an immutable system
/// library page.  This is not a general file-backed mmap ABI: the ELF module
/// validates `/System/lib` and a complete non-writable PT_LOAD page itself.
pub(super) fn sys_rtld_map_library_page(path_ptr: u64, target: u64, file_offset: u64) -> i32 {
    if target % pmm::PAGE_SIZE as u64 != 0 || target < vmm::USER_BASE || target >= vmm::USER_MAX {
        return EINVAL;
    }
    let mut raw_path = [0u8; vfs::MAX_PATH];
    if copy_user_str(path_ptr, &mut raw_path).is_err() {
        return EFAULT;
    }
    let mut resolved = [0u8; vfs::MAX_PATH];
    let path_len = match vfs::resolve_into(str_from_buf(&raw_path), &mut resolved) {
        Ok(length) => length,
        Err(_) => return EINVAL,
    };
    let path = match core::str::from_utf8(&resolved[..path_len]) {
        Ok(path) => path,
        Err(_) => return EINVAL,
    };
    let (frame, executable) = match crate::elf::shared_system_library_page(path, file_offset) {
        Ok(value) => value,
        Err(_) => {
            return EINVAL;
        }
    };

    let pid = sched::current_pid();
    let mapped = {
        let procs = process::table_locked();
        let Some(proc) = procs.iter().find(|proc| proc.pid == pid && proc.is_alive()) else {
            if pmm::dec_refcount(frame) == 0 {
                pmm::free_frame(frame);
            }
            return EFAULT;
        };
        vmm::with_user_page_tables(|| {
            vmm::replace_user_frame(&proc.page_dir, target, frame, executable)
        })
    };
    if pmm::dec_refcount(frame) == 0 {
        pmm::free_frame(frame);
    }
    if mapped {
        map_log_record(b'r', target, 1, if executable { 5 } else { 1 });
        0
    } else {
        crate::dmesg::log(crate::dmesg::LOG_WARN, "[ELF] shared-page mapping fallback failed");
        EINVAL
    }
}

/// Replace one loader-reservation page with a page from the packed immutable
/// system image. The kernel validates both the source ELF page and the packed
/// index before it obtains a physical frame.
pub(super) fn sys_rtld_map_shared_image_page(
    path_ptr: u64,
    target: u64,
    file_offset: u64,
    packed_offset: u64,
) -> i32 {
    if target % pmm::PAGE_SIZE as u64 != 0 || target < vmm::USER_BASE || target >= vmm::USER_MAX {
        return EINVAL;
    }
    let mut raw_path = [0u8; vfs::MAX_PATH];
    if copy_user_str(path_ptr, &mut raw_path).is_err() {
        return EFAULT;
    }
    let mut resolved = [0u8; vfs::MAX_PATH];
    let path_len = match vfs::resolve_into(str_from_buf(&raw_path), &mut resolved) {
        Ok(length) => length,
        Err(_) => return EINVAL,
    };
    let path = match core::str::from_utf8(&resolved[..path_len]) {
        Ok(path) => path,
        Err(_) => return EINVAL,
    };
    let (frame, executable) =
        match crate::elf::shared_packed_system_library_page(path, file_offset, packed_offset) {
            Ok(value) => value,
            Err(_) => {
                    return EINVAL;
            }
        };
    let pid = sched::current_pid();
    let mapped = {
        let procs = process::table_locked();
        let Some(proc) = procs.iter().find(|proc| proc.pid == pid && proc.is_alive()) else {
            if pmm::dec_refcount(frame) == 0 {
                pmm::free_frame(frame);
            }
            return EFAULT;
        };
        vmm::with_user_page_tables(|| {
            vmm::replace_user_frame(&proc.page_dir, target, frame, executable)
        })
    };
    if pmm::dec_refcount(frame) == 0 {
        pmm::free_frame(frame);
    }
    if mapped {
        map_log_record(b'r', target, 1, if executable { 5 } else { 1 });
        0
    } else {
        crate::dmesg::log(crate::dmesg::LOG_WARN, "[ELF] packed-page mapping fallback failed");
        EINVAL
    }
}

/// 批量只读页安装的公共尾段:一次取进程表锁,循环替换 PTE。
/// 单页失败即停止,返回已安装数——调用方(装载器)对未安装页保留
/// 私有拷贝,绝不回滚解除映射(那会把流式装载已写入的私有页一并
/// 抹掉,后续访问踩零页 → SIGSEGV)。
fn rtld_map_pages_common(
    proc_page_dir: &mut vmm::UserPageDir,
    frames: &[(u64, bool)],
    target: u64,
) -> usize {
    const HUGE: u64 = 2 * 1024 * 1024;
    let mut installed = 0usize;
    vmm::with_user_page_tables(|| {
        let mut index = 0usize;
        while index < frames.len() {
            let virt = target + index as u64 * pmm::PAGE_SIZE as u64;
            // 2 MiB 大页优先：虚拟地址与大页边界对齐、剩余至少 512 页、帧在
            // 物理上也连续并 2 MiB 对齐时，一个 PDE 覆盖 512 页——TCG 下等于
            // 省掉 511 次叶项安装与 invlpg。任一条件不满足就回落 4 KiB 逐页。
            if virt % HUGE == 0 && frames.len() - index >= 512 {
                let base = frames[index].0;
                let executable = frames[index].1;
                let contiguous = base % HUGE == 0
                    && (1..512).all(|page| {
                        let (frame, exec) = frames[index + page];
                        frame == base + page as u64 * pmm::PAGE_SIZE as u64 && exec == executable
                    });
                if contiguous && vmm::install_user_huge_frame(proc_page_dir, virt, base, executable) {
                    index += 512;
                    installed += 512;
                    continue;
                }
            }
            let (frame, executable) = frames[index];
            if !vmm::install_user_frame(proc_page_dir, virt, frame, executable) {
                return false;
            }
            installed += 1;
            index += 1;
        }
        true
    });
    // 安装后审计:已安装帧在 release 之前 refcount 必 ≥2(cache+lease/temp
    // 与 PTE)。若已归零 = 帧在本次 syscall 内被提前释放。遥测只进飞行环
    // (code42),严禁串口打印(会混入 shell 回显)。
    static AUDIT: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
    for (index, (frame, _)) in frames.iter().enumerate() {
        if index >= installed {
            break;
        }
        if pmm::get_refcount(*frame) == 0 {
            let n = AUDIT.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
            if n < 8 {
                crate::flight::trace(42, *frame);
            }
        }
    }
    installed
}

fn rtld_batch_validate(target: u64, count: u64, file_offset: u64) -> bool {
    target % pmm::PAGE_SIZE as u64 != 0
        || target < vmm::USER_BASE
        || target >= vmm::USER_MAX
        || file_offset % pmm::PAGE_SIZE as u64 != 0
        || count == 0
        || count > 512
        || target
            .checked_add(count * pmm::PAGE_SIZE as u64)
            .map_or(true, |end| end >= vmm::USER_MAX)
}

fn rtld_batch_release(frames: &[(u64, bool)]) {
    for &(frame, _) in frames {
        if pmm::dec_refcount(frame) == 0 {
            pmm::free_frame(frame);
        }
    }
}

/// 批量:一次路径解析,把 count 个连续只读库页安装到连续虚拟页。
/// 页帧来自内核跨进程共享缓存(多次 exec 命中同一物理帧)。
pub(super) fn sys_rtld_map_library_pages(
    path_ptr: u64,
    target: u64,
    file_offset: u64,
    count: u64,
) -> i32 {
    if rtld_batch_validate(target, count, file_offset) {
        return EINVAL;
    }
    let mut raw_path = [0u8; vfs::MAX_PATH];
    if copy_user_str(path_ptr, &mut raw_path).is_err() {
        return EFAULT;
    }
    let mut resolved = [0u8; vfs::MAX_PATH];
    let path_len = match vfs::resolve_into(str_from_buf(&raw_path), &mut resolved) {
        Ok(length) => length,
        Err(_) => return EINVAL,
    };
    let path = match core::str::from_utf8(&resolved[..path_len]) {
        Ok(path) => path,
        Err(_) => return EINVAL,
    };
    let frames = match crate::elf::shared_system_library_pages(path, file_offset, count as usize) {
        Ok(frames) => frames,
        Err(_) => return EINVAL,
    };
    let pid = sched::current_pid();
    let installed = {
        let mut procs = process::table_locked();
        match procs
            .iter_mut()
            .find(|proc| proc.pid == pid && proc.is_alive())
        {
            Some(proc) => rtld_map_pages_common(&mut proc.page_dir, &frames, target),
            None => 0,
        }
    };
    rtld_batch_release(&frames);
    installed as i32
}

/// 批量 packed 版:源页取自打包共享镜像(内核校验 .map 索引覆盖关系)。
pub(super) fn sys_rtld_map_shared_image_pages(
    path_ptr: u64,
    target: u64,
    file_offset: u64,
    packed_offset: u64,
    count: u64,
) -> i32 {
    if rtld_batch_validate(target, count, file_offset)
        || packed_offset % pmm::PAGE_SIZE as u64 != 0
    {
        return EINVAL;
    }
    let mut raw_path = [0u8; vfs::MAX_PATH];
    if copy_user_str(path_ptr, &mut raw_path).is_err() {
        return EFAULT;
    }
    let mut resolved = [0u8; vfs::MAX_PATH];
    let path_len = match vfs::resolve_into(str_from_buf(&raw_path), &mut resolved) {
        Ok(length) => length,
        Err(_) => return EINVAL,
    };
    let path = match core::str::from_utf8(&resolved[..path_len]) {
        Ok(path) => path,
        Err(_) => return EINVAL,
    };
    let frames = match crate::elf::shared_packed_system_library_pages(
        path,
        file_offset,
        packed_offset,
        count as usize,
    ) {
        Ok(frames) => frames,
        Err(_) => return EINVAL,
    };
    let pid = sched::current_pid();
    let installed = {
        let mut procs = process::table_locked();
        match procs
            .iter_mut()
            .find(|proc| proc.pid == pid && proc.is_alive())
        {
            Some(proc) => rtld_map_pages_common(&mut proc.page_dir, &frames, target),
            None => 0,
        }
    };
    rtld_batch_release(&frames);
    installed as i32
}

pub(super) fn sys_munmap(addr: u64, len: u64) -> i32 {
    if addr == 0 || len == 0 || (addr as u64) % pmm::PAGE_SIZE as u64 != 0 {
        return EINVAL;
    }
    // 下界必须校验：只查上界时 addr=0x1000 这类值会穿透到 unmap_user_pages，
    // 把内核恒等映射（IDT/GDT/TSS/镜像）的 PTE 清掉并 free_frame。
    if addr < vmm::USER_BASE {
        static N: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
        if N.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 8 {
            crate::idt::serial_hex_line("[MM] munmap below USER_BASE addr=", addr);
            crate::idt::serial_hex_line("[MM]  len=", len);
            crate::idt::serial_hex_line("[MM]  pid=", sched::current_pid() as u64);
        }
        return EINVAL;
    }
    let pages = match len.checked_add(pmm::PAGE_SIZE as u64 - 1) {
        Some(v) => (v / pmm::PAGE_SIZE as u64) as usize,
        None => return EINVAL,
    };
    let end = match (addr as u64).checked_add((pages as u64) * pmm::PAGE_SIZE as u64) {
        Some(v) => v,
        None => return EINVAL,
    };
    if end > vmm::USER_MMAP_MAX {
        return EINVAL;
    }
    // shm 映射：按 VA 找到区域，交给 shm 自己的 unmap（释放映射引用与页表）。
    {
        let pid = sched::current_pid();
        let mut found = None;
        {
            let mut procs = process::table_locked();
            if let Some(p) = procs.iter_mut().find(|p| p.pid == pid) {
                if let Some(i) = p.shm_maps.iter().position(|(va, _)| *va == addr) {
                    found = Some(p.shm_maps.remove(i).1);
                }
            }
        }
        if let Some(shm_id) = found {
            crate::ipc_shm::shm_unmap_current(shm_id);
            return 0;
        }
    }
    let pid = sched::current_pid();
    // 短持锁解除映射；写回必须在进程表锁外做（write_at 走 REDOX 锁，
    // 与进程表锁锁序相反，持锁调用存在交叉死锁——同 sys_mmap 约束）。
    // 只有本次解除的范围内真的删除了文件 MAP_SHARED 区域（shared && shm==0）
    // 才需要扫描共享文件帧缓存并写回；纯匿名 mmap/munmap 的高频路径
    // （如 libsystem 每分配一次 mmap）不做无谓的整表扫描与磁盘写回。
    let had_file_shared = {
        let mut procs = process::table_locked();
        let Some(proc) = procs.iter_mut().find(|p| p.pid == pid) else {
            return EFAULT;
        };
        if proc.overlaps_initial_stack(addr, end) {
            return EINVAL;
        }
        let file_shared = proc
            .vmas
            .iter()
            .any(|v| v.overlaps(addr, end) && v.shared && v.shm == 0);
        vmm::with_user_page_tables(|| vmm::unmap_user_pages(&proc.page_dir, addr, pages));
        vmm::vma_remove_range(&mut proc.vmas, addr, end);
        file_shared
    };
    map_log_record(b'u', addr, pages as u64, 0);
    // 解除映射后，若文件共享页的帧只剩缓存引用（无任何进程映射），
    // 把最新数据写回磁盘。缺页上下文不能 IO，故写回在此进程上下文
    // 进行；进程退出路径（sys_proc.rs exit）也调用同一扫描。
    if had_file_shared {
        shared_file_cache_writeback_scan();
    }
    0
}

/// msync(addr,len)：只写回区间覆盖的文件 MAP_SHARED 页。
///
/// 与退出扫描不同，这里即使页仍被映射也要写回（POSIX msync 的语义）；
/// 写回后只在 refcount<=1（只剩缓存引用）时释放缓存条目。
pub(crate) fn shared_file_cache_writeback_node_range(
    node: u64,
    page_start: u64,
    page_end: u64,
) {
    for (n, page, frame, backend) in vmm::shared_file_frame_snapshot() {
        if n != node || page < page_start || page >= page_end {
            continue;
        }
        let virt = vmm::phys_win(frame) as *const u8;
        let mut page_buf = [0u8; pmm::PAGE_SIZE as usize];
        unsafe {
            core::ptr::copy_nonoverlapping(virt, page_buf.as_mut_ptr(), pmm::PAGE_SIZE as usize);
        }
        if backend
            .write_at_node_id(node, page * pmm::PAGE_SIZE as u64, &page_buf)
            .is_ok()
            && pmm::get_refcount(frame) <= 1
        {
            vmm::shared_file_frame_release(node, page);
        }
    }
}

/// msync(addr,len,flags)：按范围写回文件 MAP_SHARED 页。
pub(crate) fn sys_msync(addr: u64, len: u64, flags: u32) -> i32 {
    const MS_ASYNC: u32 = 1;
    const MS_INVALIDATE: u32 = 2;
    const MS_SYNC: u32 = 4;
    if flags & !(MS_ASYNC | MS_INVALIDATE | MS_SYNC) != 0 {
        return EINVAL;
    }
    if len == 0 {
        return 0;
    }
    let Some(raw_end) = addr.checked_add(len) else { return EINVAL };
    let start = addr & !0xFFF;
    let end = (raw_end + 0xFFF) & !0xFFF;
    if start < vmm::USER_BASE || end > vmm::USER_MAX || end <= start {
        return EINVAL;
    }
    let pid = sched::current_pid();
    let mut found = false;
    let mut targets: Vec<(u64, u64, u64)> = Vec::new(); // (node, page_start, page_end)
    let _ = process::with_process(pid, |p| {
        for v in p.vmas.iter() {
            if !v.overlaps(start, end) {
                continue;
            }
            found = true;
            if v.file.node == 0 || !v.shared {
                continue;
            }
            let s = v.base.max(start);
            let e = v.end.min(end);
            let off_start = v.file.off + (s - v.base);
            let off_end = v.file.off + (e - v.base);
            targets.push((v.file.node, off_start / 0x1000, (off_end + 0xFFF) / 0x1000));
        }
    });
    if !found {
        return ENOMEM;
    }
    for (node, page_start, page_end) in targets {
        shared_file_cache_writeback_node_range(node, page_start, page_end);
    }
    if flags & MS_SYNC != 0 {
        crate::vfs::flush_all();
        return crate::blkcache::flush().map_or(EIO, |_| 0);
    }
    0
}

/// 扫描文件 MAP_SHARED 全局帧缓存：refcount==1（只剩缓存引用）的页已
/// 无进程映射，把帧内容写回磁盘并释放缓存条目。写直达共享帧期间该页
/// 可能被改写，故总是写回（不做脏页跟踪，语义正确优先）。
pub(super) fn shared_file_cache_writeback_scan() {
    let mut writeback: Vec<(crate::fs_driver::FsBackend, u64, u64, u64)> = Vec::new();
    for (node, page, frame, backend) in vmm::shared_file_frame_snapshot() {
        if pmm::get_refcount(frame) <= 1 {
            writeback.push((backend, node, page, frame));
        }
    }
    for (backend, node, page, frame) in writeback {
        let virt = vmm::phys_win(frame) as *const u8;
        let mut page_buf = [0u8; pmm::PAGE_SIZE as usize];
        unsafe {
            core::ptr::copy_nonoverlapping(virt, page_buf.as_mut_ptr(), pmm::PAGE_SIZE as usize);
        }
        // 文件系统无关：写回经 FileSystem 的 node-id 接口分派（Redox 实现）。
        match backend.write_at_node_id(node, page * pmm::PAGE_SIZE as u64, &page_buf) {
            Ok(_) => vmm::shared_file_frame_release(node, page),
            Err(_) => {} // 写盘失败：保留缓存条目，下次扫描重试
        }
    }
}

pub(super) fn sys_getenv(key_ptr: u64, out_ptr: u64, out_len: u32) -> i32 {
    let mut kbuf = [0u8; 64];
    let klen = match copy_user_str(key_ptr, &mut kbuf) {
        Ok(n) => n,
        Err(e) => return e,
    };
    if out_len == 0 {
        return EINVAL;
    }
    if check_user_ptr(out_ptr, out_len as u64).is_err() {
        return EFAULT;
    }
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    // 环境块最多 128 KiB，绝不能放内核栈（旧实现是 [0u8; ENV_BYTES]）。
    let cap = (out_len as usize).min(process::ENV_BYTES);
    let mut tmp: alloc::vec::Vec<u8> = alloc::vec::Vec::new();
    if tmp.try_reserve(cap).is_err() {
        return ENOMEM;
    }
    tmp.resize(cap, 0);
    let n = {
        let procs = process::table_locked();
        if klen == 0 {
            let n = (procs[slot].env_len as usize).min(out_len as usize).min(tmp.len());
            tmp[..n].copy_from_slice(&procs[slot].env[..n]);
            n
        } else {
            let val = match procs[slot].env_get(&kbuf[..klen]) {
                Some(v) => v,
                None => return ENOENT,
            };
            let n = val
                .len()
                .min((out_len as usize).saturating_sub(1))
                .min(tmp.len().saturating_sub(1));
            tmp[..n].copy_from_slice(&val[..n]);
            tmp[n] = 0;
            n
        }
    };
    if klen == 0 {
        
        if copy_to_user(out_ptr, &tmp[..n]).is_err() {
            return EFAULT;
        }
        return n as i32;
    }
    
    if copy_to_user(out_ptr, &tmp[..n + 1]).is_err() {
        return EFAULT;
    }
    n as i32
}

pub(super) fn sys_setenv(key_ptr: u64, val_ptr: u64) -> i32 {
    let mut kbuf = [0u8; 64];
    let klen = match copy_user_str(key_ptr, &mut kbuf) {
        Ok(n) => n,
        Err(e) => return e,
    };
    let mut vbuf = alloc::vec![0u8; process::ENV_BYTES];
    let vlen = match copy_user_str(val_ptr, &mut vbuf) {
        Ok(n) => n,
        Err(e) => return e,
    };
    if klen == 0 {
        return EINVAL;
    }
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let mut procs = process::table_locked();
    if procs[slot].env_set(&kbuf[..klen], &vbuf[..vlen]) {
        0
    } else {
        ENOMEM
    }
}

pub(super) fn sys_unsetenv(key_ptr: u64) -> i32 {
    let mut kbuf = [0u8; 64];
    let klen = match copy_user_str(key_ptr, &mut kbuf) {
        Ok(n) => n,
        Err(e) => return e,
    };
    if klen == 0 {
        return EINVAL;
    }
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let mut procs = process::table_locked();
    procs[slot].env_unset(&kbuf[..klen]);
    0
}
