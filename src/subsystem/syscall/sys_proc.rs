// sys_proc.rs — Process-management syscalls:
//   exit / fork / exec / wait / waitpid / getprocs

use super::sys_io::clone_fd_table;
use super::*;
use crate::sync::SpinLock;
use crate::{gdt, idt::TrapFrame};

const ARCH_SET_FS: u64 = 0x1002;
const ARCH_GET_FS: u64 = 0x1003;
static TLS_OP_LOCK: SpinLock<()> = SpinLock::new(());

/// SYS_SCHED_SETPARAM (201): set the base priority of one of this process's
/// own threads.  a = tid, b = priority 0..=255 (band policy in
/// docs/CONCURRENCY.md).  A Runnable thread is re-enqueued so its runqueue
/// band follows immediately; a Running thread picks the new priority up on
/// its next save.
pub(super) fn sys_sched_setparam(tid: u32, prio: u32) -> i32 {
    if prio > 255 {
        return EINVAL;
    }
    let pid = sched::current_pid();
    let (found, was_runnable, vruntime) = {
        let mut procs = process::table_locked();
        let mut found = false;
        let mut was_runnable = false;
        let mut vruntime = 0u64;
        if let Some(p) = procs.iter_mut().find(|p| p.pid == pid) {
            if let Some(t) = p.threads.iter_mut().find(|t| t.tid == tid) {
                t.priority = prio as u8;
                t.prio_boost = 0;
                was_runnable = t.state == process::ThreadState::Runnable;
                vruntime = t.vruntime;
                found = true;
            }
        }
        (found, was_runnable, vruntime)
    };
    if !found {
        return ESRCH;
    }
    if was_runnable {
        crate::sched::rq_remove(pid, tid);
        crate::sched::rq_enqueue(pid, tid, prio as u8, vruntime);
    }
    0
}

    /// S1: SYS_SCHED_GETSCHEDULER (145) — POSIX sched_getscheduler
pub(super) fn sys_sched_getscheduler(tid: u32) -> i32 {
    /// 返回 0=SCHED_OTHER 1=SCHED_FIFO 2=SCHED_RR
    let pid = sched::current_pid();
    let tid = if tid == 0 { sched::current_tid() } else { tid };
    let class = {
        let procs = process::table_locked();
        procs
            .iter()
            .find(|p| p.pid == pid)
            .and_then(|p| p.threads.iter().find(|t| t.tid == tid))
            .map(|t| t.sched_class as i32)
    };
    class.unwrap_or(ESRCH)
}

pub(super) fn sys_sched_getparam(tid: u32, param: u64) -> i32 {
    /// S1: SYS_SCHED_GETPARAM (143) — POSIX sched_getparam
    let pid = sched::current_pid();
    let tid = if tid == 0 { sched::current_tid() } else { tid };
    let prio = {
        let procs = process::table_locked();
        procs
            .iter()
            .find(|p| p.pid == pid)
            .and_then(|p| p.threads.iter().find(|t| t.tid == tid))
            .map(|t| t.priority as i32)
    };
    let Some(prio) = prio else { return ESRCH };
    if param == 0 {
        return EINVAL;
    }
    let raw = (prio as u32).to_ne_bytes();
    match copy_to_user(param, &raw) {
        Ok(()) => 0,
        Err(e) => e,
    }
}

    /// S1: SYS_SCHED_SETSCHEDULER (144) — POSIX sched_setscheduler
    /// 参数：a = tid，b = policy，c = *sched_param
pub(super) fn sys_sched_setscheduler(tid: u32, policy: u32, param: u64) -> i32 {
    /// SCHED_OTHER 优先级 0..=255（enable 队列）；
    use crate::sched::{SCHED_FIFO, SCHED_RR};
    if policy > 2 {
        return EINVAL;
    }
    if param == 0 {
        return EINVAL;
    }
    let mut raw = [0u8; 4];
    if copy_from_user(param, &mut raw).is_err() {
        return EFAULT;
    }
    let prio = i32::from_ne_bytes(raw);
    if !(0..=255).contains(&prio) {
        return EINVAL;
    }
    if (policy == SCHED_FIFO as u32 || policy == SCHED_RR as u32) && prio < 224 {
        return EINVAL; // RT 优先级必须在实时带
    }
    let pid = sched::current_pid();
    let tid = if tid == 0 { sched::current_tid() } else { tid };
    let (found, was_runnable, vruntime) = {
        let mut procs = process::table_locked();
        let mut found = false;
        let mut was_runnable = false;
        let mut vruntime = 0u64;
        if let Some(p) = procs.iter_mut().find(|p| p.pid == pid) {
            if let Some(t) = p.threads.iter_mut().find(|t| t.tid == tid) {
                t.sched_class = policy as u8;
                t.priority = prio as u8;
                t.prio_boost = 0;
                was_runnable = t.state == process::ThreadState::Runnable;
                vruntime = t.vruntime;
                found = true;
            }
        }
        (found, was_runnable, vruntime)
    };
    if !found {
        return ESRCH;
    }
    if was_runnable {
        crate::sched::rq_remove(pid, tid);
        crate::sched::rq_enqueue(pid, tid, prio as u8, vruntime);
    }
    0
}

pub(super) fn sys_rtld_register_fini(entry: u64) -> i32 {
    if entry < vmm::USER_BASE || entry >= vmm::USER_MAX {
        return EINVAL;
    }
    let slot = current_proc_slot();
    process::table_locked()[slot].rtld_fini = entry;
    0
}

/// Finish the ELF interpreter handoff by replacing the return context of the
/// current ring-3 syscall. This avoids requiring dynlinker to write RSP or jump to
/// an untyped address itself. `iretq` performs the actual transfer.
pub(super) fn sys_rtld_enter(entry: u64, stack: u64) -> i32 {
    if entry < vmm::USER_BASE
        || entry >= vmm::USER_MAX
        || stack < vmm::USER_BASE
        || stack >= vmm::USER_MAX
    {
        return EINVAL;
    }

    let pid = sched::current_pid();
    let pd = {
        let table = process::table_locked();
        let Some(proc) = table.iter().find(|proc| proc.pid == pid && proc.is_alive()) else {
            return ESRCH;
        };
        proc.page_dir
    };
    if !vmm::is_user_page_mapped(&pd, entry) || !vmm::is_user_page_mapped(&pd, stack) {
        return EFAULT;
    }

    let frame = current_trapframe();
    if frame.is_null() {
        return EFAULT;
    }
    unsafe {
        (*frame).rip = entry;
        (*frame).rsp = stack;
    }
    0
}

pub(super) fn sys_rtld_register_tls(
    id: u64,
    init: u64,
    filesz: u64,
    memsz: u64,
    align: u64,
    offset: u64,
) -> i32 {
    let _tls_guard = TLS_OP_LOCK.lock();
    let offset = offset as i64;
    if filesz > memsz
        || align == 0
        || !align.is_power_of_two()
        || (memsz != 0
            && (offset > 0 || offset.checked_add(memsz as i64).map_or(true, |end| end > 0)))
    {
        return EINVAL;
    }
    if memsz != 0
        && (init < vmm::USER_BASE
            || init
                .checked_add(filesz)
                .map_or(true, |end| end > vmm::USER_MAX))
    {
        return EFAULT;
    }
    let slot = current_proc_slot();
    let module = process::TlsModule {
        init,
        filesz,
        memsz,
        align,
        offset,
    };
    let old = {
        let mut table = process::table_locked();
        let index = id as usize;
        let len = table[slot].tls_modules.len();
        if len <= index {
            if table[slot]
                .tls_modules
                .try_reserve(index + 1 - len)
                .is_err()
            {
                return ENOMEM;
            }
            table[slot]
                .tls_modules
                .resize(index + 1, process::TlsModule::empty());
        }
        if table[slot].tls_modules[index].active() {
            return EEXIST;
        }
        let old = table[slot].tls_modules[index];
        table[slot].tls_modules[index] = module;
        old
    };
    if !extend_tls_module(sched::current_pid(), id as usize, module) {
        process::table_locked()[slot].tls_modules[id as usize] = old;
        return ENOMEM;
    }
    0
}

pub(super) fn sys_rtld_unregister_tls(id: u64) -> i32 {
    unregister_tls(id, false)
}

/// Return the kernel-owned TP-relative offset for an active TLS module.
/// Zero means that the module is not registered in the current process.
pub(super) fn sys_rtld_tls_module_offset(id: u64) -> u64 {
    let slot = current_proc_slot();
    let table = process::table_locked();
    table[slot]
        .tls_modules
        .get(id as usize)
        .filter(|module| module.active())
        .map(|module| module.offset as u64)
        .unwrap_or(0)
}

/// Loader read-side epoch protocol. The kernel owns live-thread state while
/// the loader owns retirement decisions.
pub(super) fn sys_rtld_epoch(op: u64, value: u64) -> u64 {
    let slot = current_proc_slot();
    let tid = sched::current_tid();
    let mut table = process::table_locked();
    let proc = &mut table[slot];
    match op {
        0 => {
            if let Some(thread) = proc.threads.iter_mut().find(|thread| thread.tid == tid) {
                thread.rtld_epoch = 0;
            }
            proc.rtld_epoch.max(1)
        }
        1 => {
            let epoch = proc.rtld_epoch.max(1);
            if let Some(thread) = proc.threads.iter_mut().find(|thread| thread.tid == tid) {
                thread.rtld_epoch = epoch;
            }
            epoch
        }
        2 => {
            proc.rtld_epoch = proc.rtld_epoch.saturating_add(1).max(1);
            proc.rtld_epoch
        }
        3 => {
            let retire = value.max(1);
            if proc.threads.iter().filter(|thread| thread.is_alive()).all(|thread| {
                thread.rtld_epoch == 0 || thread.rtld_epoch >= retire
            }) { 1 } else { 0 }
        }
        _ => 0,
    }
}

pub(super) fn sys_rtld_rollback_tls(id: u64) -> i32 {
    unregister_tls(id, true)
}

fn unregister_tls(id: u64, force: bool) -> i32 {
    let _tls_guard = TLS_OP_LOCK.lock();
    let slot = current_proc_slot();
    let module = {
        let table = process::table_locked();
        let Some(&module) = table[slot].tls_modules.get(id as usize) else {
            return EINVAL;
        };
        if !module.active() {
            return EINVAL;
        }
        module
    };
    let (pd, threads) = {
        let table = process::table_locked();
        let proc = &table[slot];
        if !force
            && proc
                .threads
                .iter()
                .filter(|thread| thread.is_alive())
                .count()
                > 1
        {
            return EBUSY;
        }
        (proc.page_dir, proc.threads.clone())
    };
    let mut ranges: alloc::vec::Vec<(u64, usize)> = alloc::vec::Vec::new();
    let mut count = 0usize;
    for thread in threads.iter().filter(|thread| thread.is_alive()) {
        let Some(&base) = thread.tls_dtv.get(id as usize) else {
            continue;
        };
        if base == 0 {
            continue;
        }
        let page = base & !0xfff;
        let end = match base
            .checked_add(module.memsz)
            .and_then(|v| v.checked_add(0xfff))
            .map(|v| v & !0xfff)
        {
            Some(end) if end > page => end,
            _ => return EINVAL,
        };
        let pages = ((end - page) / 4096) as usize;
        if !ranges.iter().any(|(old, _)| *old == page) {
            ranges.push((page, pages));
            count += 1;
        }
    }
    for &(page, pages) in &ranges[..count] {
        vmm::with_user_page_tables(|| vmm::unmap_user_pages(&pd, page, pages));
    }
    let mut table = process::table_locked();
    if let Some(module) = table[slot].tls_modules.get_mut(id as usize) {
        *module = process::TlsModule::empty();
    }
    for thread in table[slot].threads.iter_mut() {
        if let Some(value) = thread.tls_dtv.get_mut(id as usize) {
            *value = 0;
        }
        clear_user_dtv_entry(&pd, thread, id as usize);
    }
    0
}

fn update_user_dtv_entry(pd: &vmm::UserPageDir, thread: &process::Thread, id: usize, value: i64) {
    if thread.user_fs_base == 0 {
        return;
    }
    let mut raw = [0u8; 16];
    if !vmm::read_user(pd, thread.user_fs_base + 16, &mut raw) {
        return;
    }
    let dtv = u64::from_le_bytes(raw[..8].try_into().unwrap());
    let capacity = u64::from_le_bytes(raw[8..].try_into().unwrap());
    if dtv == 0 || id as u64 >= capacity {
        return;
    }
    let address = match dtv.checked_add(id as u64 * 8) {
        Some(address) => address,
        None => return,
    };
    let _ = vmm::write_user(pd, address, &value.to_le_bytes());
}

fn clear_user_dtv_entry(pd: &vmm::UserPageDir, thread: &process::Thread, id: usize) {
    update_user_dtv_entry(pd, thread, id, 0);
}

/// Install a newly registered TLS module into every existing thread. The
/// module offset is relative to each thread's own FS base, so no thread may
/// reuse another thread's block. Shared FS bases are deduplicated.
fn extend_tls_module(pid: u32, id: usize, module: process::TlsModule) -> bool {
    if !module.active() {
        return true;
    }
    let (pd, threads) = {
        let table = process::table_locked();
        let proc = match table.iter().find(|proc| proc.pid == pid && proc.is_alive()) {
            Some(proc) => proc,
            None => return false,
        };
        (proc.page_dir, proc.threads.clone())
    };
    let mut mapped: alloc::vec::Vec<u64> = alloc::vec::Vec::new();
    let mut mapped_pages: alloc::vec::Vec<usize> = alloc::vec::Vec::new();
    let mut mapped_len = 0usize;
    let mut bases: alloc::vec::Vec<u64> = alloc::vec::Vec::new();
    for thread in threads.iter().filter(|thread| thread.is_alive()) {
        if thread.user_fs_base == 0 {
            continue;
        }
        let base = match (thread.user_fs_base as i128).checked_add(module.offset as i128) {
            Some(value) if value >= vmm::USER_BASE as i128 && value < vmm::USER_MAX as i128 => {
                value as u64
            }
            _ => return false,
        };
        let page = base & !0xfff;
        let end = match base
            .checked_add(module.memsz)
            .and_then(|v| v.checked_add(0xfff))
            .map(|v| v & !0xfff)
        {
            Some(end) if end > page && end <= vmm::USER_MAX => end,
            _ => return false,
        };
        let pages = ((end - page) / 4096) as usize;
        if !bases.contains(&base) {
            let existing =
                (0..pages).all(|index| vmm::is_user_page_mapped(&pd, page + index as u64 * 4096));
            if !existing && !vmm::with_user_page_tables(|| vmm::map_user_pages(&pd, page, pages)) {
                for index in 0..mapped_len {
                    let old_page = mapped[index];
                    let old_pages = mapped_pages[index];
                    vmm::with_user_page_tables(|| vmm::unmap_user_pages(&pd, old_page, old_pages));
                }
                return false;
            }
            if !existing {
                mapped.push(page);
                mapped_pages.push(pages);
                mapped_len += 1;
            }
            bases.push(base);
            // A TLS block may share a page with another module. Mapping that
            // page already is not enough: the new module's initialized bytes
            // and zero-fill tail must still be installed at its own offset.
            let mut copied = 0u64;
            let mut scratch = [0u8; 256];
            while copied < module.filesz {
                let count = (module.filesz - copied).min(scratch.len() as u64) as usize;
                if !vmm::read_user(&pd, module.init + copied, &mut scratch[..count]) {
                    for index in 0..mapped_len {
                        let old_page = mapped[index];
                        let old_pages = mapped_pages[index];
                        vmm::with_user_page_tables(|| {
                            vmm::unmap_user_pages(&pd, old_page, old_pages)
                        });
                    }
                    return false;
                }
                vmm::write_user(&pd, base + copied, &scratch[..count]);
                copied += count as u64;
            }
            let mut cleared = copied;
            scratch.fill(0);
            while cleared < module.memsz {
                let count = (module.memsz - cleared).min(scratch.len() as u64) as usize;
                vmm::write_user(&pd, base + cleared, &scratch[..count]);
                cleared += count as u64;
            }
        }
    }
    let mut table = process::table_locked();
    let proc = match table
        .iter_mut()
        .find(|proc| proc.pid == pid && proc.is_alive())
    {
        Some(proc) => proc,
        None => return false,
    };
    for thread in proc.threads.iter_mut().filter(|thread| thread.is_alive()) {
        if thread.user_fs_base == 0 {
            continue;
        }
        let value = (thread.user_fs_base as i128 + module.offset as i128) as u64;
        if thread.tls_dtv.len() <= id {
            if thread
                .tls_dtv
                .try_reserve(id + 1 - thread.tls_dtv.len())
                .is_err()
            {
                return false;
            }
            thread.tls_dtv.resize(id + 1, 0);
        }
        thread.tls_dtv[id] = value;
        update_user_dtv_entry(&pd, thread, id, module.offset);
    }
    true
}

/// Create a user thread with a caller-provided stack and TLS base.  The
/// runtime owns TLS allocation/copying; the kernel owns the trap frame,
/// kernel stack, and later FS restoration during scheduling.
pub(super) fn sys_clone(entry: u64, user_stack: u64, fs_base: u64) -> i32 {
    let _tls_guard = TLS_OP_LOCK.lock();
    if entry < vmm::USER_BASE
        || entry >= vmm::USER_MAX
        || user_stack < vmm::USER_BASE
        || user_stack >= vmm::USER_MAX
        || (fs_base != 0 && (fs_base < vmm::USER_BASE || fs_base >= vmm::USER_MAX))
    {
        return EINVAL;
    }
    let pid = sched::current_pid();
    reap_exited_threads(pid);
    let (tls_dtv, fs_base) = if fs_base == 0 {
        match clone_tls_template(pid) {
            Some(layout) => layout,
            None => return ENOMEM,
        }
    } else {
        (alloc::vec::Vec::new(), fs_base)
    };
    let kstack_phys = match pmm::alloc_frames(process::KSTACK_FRAMES) {
        Some(stack) => stack,
        None => return ENOMEM,
    };
    let kstack_top =
        vmm::phys_win(kstack_phys) as u64 + process::KSTACK_FRAMES as u64 * pmm::PAGE_SIZE as u64;
    let frame_size = core::mem::size_of::<TrapFrame>() as u64;
    // A directly entered System-V function observes RSP % 16 == 8, the
    // state it would have after a call instruction pushed its return address.
    // The mmap stack top is normally page-aligned, so use the last aligned
    // slot below it rather than entering with a 16-byte-aligned RSP.
    let initial_user_stack = user_stack
        .checked_sub(8)
        .map(|value| (value & !0x0f).saturating_add(8))
        .filter(|&value| value <= user_stack)
        .unwrap_or(user_stack);
    let frame_rsp = kstack_top - frame_size;
    unsafe {
        vmm::with_kernel_pd(|| {
            let frame = frame_rsp as *mut TrapFrame;
            core::ptr::write(frame, core::mem::zeroed());
            (*frame).rip = entry;
            (*frame).cs = gdt::USER_CODE_SEL as u64;
            (*frame).rflags = 0x202;
            (*frame).rsp = initial_user_stack;
            (*frame).ss = gdt::USER_DATA_SEL as u64;
        });
    }

    let mut procs = process::table_locked();
    let proc = match procs
        .iter_mut()
        .find(|process| process.pid == pid && process.is_alive())
    {
        Some(process) => process,
        None => {
            pmm::free_frames(kstack_phys, process::KSTACK_FRAMES);
            return ESRCH;
        }
    };
    let slot = match proc
        .threads
        .iter()
        .position(|thread| thread.state == process::ThreadState::Free)
    {
        Some(slot) => slot,
        None => {
            if proc.threads.try_reserve(1).is_err() {
                pmm::free_frames(kstack_phys, process::KSTACK_FRAMES);
                return ENOMEM;
            }
            proc.threads.push(process::Thread::empty());
            proc.threads.len() - 1
        }
    };
    // P3：clone 的父子 fd 表克隆与 cap_dup。
    let parent_prio = {
    // 按快照逐项 addref；TOCTOU 见 sys_io.rs。
        let cur_tid = crate::sched::current_tid();
        proc.threads
            .iter()
            .find(|t| t.tid == cur_tid)
            .map(|t| t.priority)
            .unwrap_or(128)
    };
    let parent_affinity = {
    // P6：clone 的 TLS 复制与子进程 FS_BASE 设置。
        let cur_tid = crate::sched::current_tid();
        proc.threads
            .iter()
            .find(|t| t.tid == cur_tid)
            .map(|t| t.affinity)
            .unwrap_or(0)
    };
    let thread = &mut proc.threads[slot];
    thread.tid = slot as u32;
    thread.stack_top = user_stack;
    thread.kernel_stack_top = kstack_top;
    thread.kernel_stack_phys = kstack_phys;
    thread.kstack_rsp = frame_rsp;
    thread.user_fs_base = fs_base;
    thread.tls_dtv = tls_dtv;
    thread.futex_addr = 0;
    thread.exit_code = 0;
    thread.priority = parent_prio;
    thread.affinity = parent_affinity;
    thread.state = process::ThreadState::Runnable;
    // P3：clone 同 587。
    crate::sched::rq_enqueue(pid, thread.tid, parent_prio, thread.vruntime);
    // sys_clone 的栈与寄存器初始化。
    thread.tid as i32
}

/// A thread is no longer runnable once it is Exited. Reclaim stale kernel
/// stacks just before allocating a replacement thread, when execution is on a
/// different thread's stack and freeing them is safe.
fn reap_exited_threads(pid: u32) {
    let mut retired: alloc::vec::Vec<pmm::PhysAddr> = alloc::vec::Vec::new();
    {
        let mut procs = process::table_locked();
        let Some(proc) = procs
            .iter_mut()
            .find(|proc| proc.pid == pid && proc.is_alive())
        else {
            return;
        };
        for thread in proc.threads.iter_mut() {
            if thread.state != process::ThreadState::Exited {
                continue;
            }
            if thread.kernel_stack_phys != 0 {
                retired.push(thread.kernel_stack_phys);
            }
            *thread = process::Thread::empty();
        }
    }
    for stack in retired.iter().copied() {
        pmm::free_frames(stack, process::KSTACK_FRAMES);
    }
}

/// Build a private Variant-II TLS image plus TCB for a new thread.  The
/// loader records signed offsets from FS, so every module must share one
/// contiguous layout; separate mappings would make FS-relative TLS access
/// point at the wrong block.
const TLS_GROW_RESERVE: u64 = 64 * 4096;

fn clone_tls_template(pid: u32) -> Option<(alloc::vec::Vec<u64>, u64)> {
    let (pd, templates) = {
        let procs = process::table_locked();
        let proc = procs.iter().find(|proc| proc.pid == pid)?;
        (proc.page_dir, proc.tls_modules.clone())
    };
    let mut min_offset = 0i64;
    for template in templates.iter().filter(|template| template.active()) {
        if template.offset > 0 || template.offset.checked_add(template.memsz as i64)? > 0 {
            return None;
        }
        min_offset = min_offset.min(template.offset);
    }

    let module_count = templates.len();
    let dtv_bytes = module_count.checked_mul(core::mem::size_of::<u64>())?;
    let layout_bytes = (TLS_GROW_RESERVE as i128)
        .checked_add(-(min_offset as i128))
        .and_then(|value| value.checked_add(32))
        .and_then(|value| value.checked_add(dtv_bytes as i128))? as u64;
    let pages =
        ((layout_bytes.checked_add(pmm::PAGE_SIZE as u64 - 1)?) / pmm::PAGE_SIZE as u64) as usize;
    let mapping_start = {
        let mut procs = process::table_locked();
        let proc = procs.iter_mut().find(|proc| proc.pid == pid)?;
        // P4.5：入队 + map 唤醒亲和。
        // 子进程 spawn 后入队，唤醒亲和按 last_cpu。
        let base = vmm::with_user_page_tables(|| {
        // TLS：current thread handle 已设则 abort。
            let random = vmm::find_random_free_user_range(
                &proc.page_dir,
                vmm::USER_BASE,
                pages,
                vmm::USER_MMAP_MAX,
            )?;
            let span = (pages as u64).checked_mul(pmm::PAGE_SIZE as u64)?;
            let random_end = random.checked_add(span)?;
            let chosen = if !proc.overlaps_initial_stack(random, random_end) {
                random
            } else {
                vmm::find_free_user_range(
                    &proc.page_dir,
                    proc.user_stack_top,
                    pages,
                    vmm::USER_MMAP_MAX,
                )
                .or_else(|| {
                    vmm::find_free_user_range(
                        &proc.page_dir,
                        vmm::USER_BASE,
                        pages,
                        proc.user_stack_guard,
                    )
                })?
            };
            if !vmm::map_user_pages(&proc.page_dir, chosen, pages) {
                return None;
            }
            Some(chosen)
        })?;
        proc.mmap_brk = base.checked_add(pages as u64 * pmm::PAGE_SIZE as u64)?;
        base
    };

    let tls_start = mapping_start.checked_add(TLS_GROW_RESERVE)?;
    let tcb = (tls_start as i128).checked_sub(min_offset as i128)? as u64;
    let mut dtv = alloc::vec::Vec::new();
    for (id, template) in templates.iter().enumerate() {
        if !template.active() {
            continue;
        }
        let base = (tcb as i128).checked_add(template.offset as i128)? as u64;
        let mut copied = 0u64;
        let mut scratch = [0u8; 256];
        while copied < template.filesz {
            let count = (template.filesz - copied).min(scratch.len() as u64) as usize;
            if !vmm::read_user(
                &pd,
                template.init.checked_add(copied)?,
                &mut scratch[..count],
            ) {
                return None;
            }
            vmm::write_user(&pd, base.checked_add(copied)?, &scratch[..count]);
            copied += count as u64;
        }
        dtv.resize(id + 1, 0);
        dtv[id] = base;
    }
    // Variant II TCB: [self_ptr:8][reserved:8][dtv_ptr:8][capacity:8].
    // Clone-created threads receive a private bootstrap DTV. Later dlopen
    // modules are handled by user-space DTV growth on first TLS access.
    let dtv_start = tcb + 32;
    vmm::write_user(&pd, tcb, &tcb.to_le_bytes());
    vmm::write_user(&pd, tcb + 8, &[0u8; 8]);
    vmm::write_user(&pd, tcb + 16, &dtv_start.to_le_bytes());
    vmm::write_user(&pd, tcb + 24, &(module_count as u64).to_le_bytes());
    for (id, template) in templates.iter().enumerate() {
        let offset = if template.active() {
            // User-space DTV entries are TP-relative offsets. The kernel-side
            // tls_dtv vector above intentionally keeps absolute block bases,
            // but copying those addresses into the ABI DTV corrupts TLSGD/TLSDESC
            // results when user-space adds TP again.
            template.offset as u64
        } else {
            0
        };
        vmm::write_user(&pd, dtv_start + id as u64 * 8, &offset.to_le_bytes());
    }
    Some((dtv, tcb))
}

pub(super) fn sys_arch_prctl(code: u64, addr: u64) -> i32 {
    let slot = current_proc_slot();
    match code {
        ARCH_SET_FS => {
            if addr != 0 && (addr < vmm::USER_BASE || addr >= vmm::USER_MAX) {
                return EINVAL;
            }
            let tid = sched::current_tid();
            let mut table = process::table_locked();
            let thread = match table[slot].threads.iter_mut().find(|t| t.tid == tid) {
                Some(t) => t,
                None => return EFAULT,
            };
            thread.user_fs_base = addr;
            unsafe {
                crate::percpu::wrmsr(crate::percpu::IA32_FS_BASE, addr);
            }
            0
        }
        ARCH_GET_FS => {
            if check_user_ptr(addr, 8).is_err() {
                return EFAULT;
            }
            let tid = sched::current_tid();
            let base = {
                let table = process::table_locked();
                match table[slot].threads.iter().find(|t| t.tid == tid) {
                    Some(thread) => thread.user_fs_base,
                    None => return EFAULT,
                }
            };
            // Keep the architectural FS base synchronized with the kernel's
            // per-thread value before returning to user mode. TLS code may
            // issue another FS-relative access immediately after GET_FS.
            unsafe {
                crate::percpu::wrmsr(crate::percpu::IA32_FS_BASE, base);
            }
            unsafe {
                if copy_to_user(addr, &base.to_le_bytes()).is_err() {
                    return EFAULT;
                }
            }
            0
        }
        _ => EINVAL,
    }
}

pub(super) fn sys_exit(code: i32) -> i32 {
    let slot = current_proc_slot();
    let fini = {
        let mut table = process::table_locked();
        let entry = table[slot].rtld_fini;
        table[slot].rtld_fini = 0;
        entry
    };
    if fini != 0 {
        let frame = current_trapframe();
        if !frame.is_null() {
            unsafe {
                (*frame).rip = fini;
                (*frame).rdi = code as i64 as u64;
                // The finalizer is entered by rewriting the syscall return
                // frame rather than by a CALL instruction. Recreate the
                // System-V function-entry alignment (RSP % 16 == 8), or
                // compiled Rust may fault on aligned stack operations.
                let rsp = (*frame).rsp.saturating_sub(8);
                (*frame).rsp = (rsp & !0xf) | 8;
            }
            return 0;
        }
    }
    let pid = sched::current_pid();
    crate::driver::driver_cleanup_pid(pid);
    // 按 wpid 找目标子进程。
    let ppid = process::table_locked()[slot].ppid;
    let _ = process::exit(pid, code);
    // 限定只能等自己的子进程。
    super::sys_mm::shared_file_cache_writeback_scan();
    // Fallback: if process::exit's wake_list was empty (parent thread not
    // Blocked at that instant), still make any now-Blocked parent thread
    // runnable — via wake_thread, which enqueues onto its last_cpu and sends
    // a cross-CPU IPI if needed. Never set Runnable without enqueueing.
    let mut targets = alloc::vec::Vec::new();
    {
        let mut procs = process::table_locked();
        if let Some(parent) = procs.iter_mut().find(|p| p.pid == ppid && p.is_alive()) {
            for t in parent.threads.iter_mut() {
                if t.state == process::ThreadState::Blocked {
                    targets.push((parent.pid, t.tid));
                }
            }
            if parent.state == process::ProcState::Sleeping {
                parent.state = process::ProcState::Running;
            }
        }
    }
    for (wpid, wtid) in targets {
        crate::sched::wake_thread(wpid, wtid);
    }
    sched::schedule();
    // NEED_RESCHED is now set. Return through the normal syscall-return path
    // so the trap stub calls pick_next() with the user trap frame on the stack
    // (frame_returns_to_user == true). pick_next() will context-switch to the
    // next runnable thread and never return to this zombie process.
    0
}

/// Terminate only the calling thread.  Process exit remains syscall 252 so
/// that the existing process ABI and dynamic-loader finalization are unchanged.
pub(super) fn sys_thread_exit(code: i32) -> i32 {
    let pid = sched::current_pid();
    let tid = sched::current_tid();
    let mut procs = process::table_locked();
    let proc = match procs
        .iter_mut()
        .find(|proc| proc.pid == pid && proc.is_alive())
    {
        Some(proc) => proc,
        None => return ESRCH,
    };
    let thread = match proc
        .threads
        .iter_mut()
        .find(|thread| thread.tid == tid && thread.is_alive())
    {
        Some(thread) => thread,
        None => return ESRCH,
    };
    thread.exit_code = code;
    thread.futex_addr = 0;
    thread.state = process::ThreadState::Exited;
    drop(procs);

    // Thread is now Exited. Return through the normal syscall-return path so
    // the trap stub calls pick_next() with a user trap frame on the stack
    // (frame_returns_to_user == true) and context-switches away.
    sched::schedule();
    0
}

/// Set the calling process' real/effective UID.  This minimal model supports
/// root (0) and the built-in user account (1000); only root may select a
/// different identity, while a non-root process may retain its current UID.
pub(super) fn sys_setuid(uid: u32) -> i32 {
    let slot = current_proc_slot();
    let creds = process::table_locked()[slot].creds;
    if !creds.is_root() && uid != creds.uid {
        return EPERM;
    }
    if uid != crate::security::ROOT_UID && uid != crate::security::USER_UID {
        return EINVAL;
    }
    let mut procs = process::table_locked();
    let p = &mut procs[slot];
    p.creds.uid = uid;
    if uid == crate::security::ROOT_UID {
        p.creds.gid = crate::security::ROOT_GID;
    } else {
        if p.creds.gid == crate::security::ROOT_GID {
            p.creds.gid = crate::security::USER_GID;
        }
        p.creds.system_write = false;
    }
    0
}

/// Enable or disable the explicit maintenance capability for `/System`.
/// Root must opt in deliberately; dropping to a regular UID always revokes it.
pub(super) fn sys_system_write(enable: u32) -> i32 {
    if enable > 1 {
        return EINVAL;
    }
    let slot = current_proc_slot();
    let mut procs = process::table_locked();
    if !procs[slot].creds.is_root() {
        return EPERM;
    }
    procs[slot].creds.system_write = enable != 0;
    0
}

/// Set the calling process' primary GID.  The built-in group set is root (0)
/// and users (1000), with the same privilege rule as setuid.
pub(super) fn sys_setgid(gid: u32) -> i32 {
    let slot = current_proc_slot();
    let creds = process::table_locked()[slot].creds;
    if !creds.is_root() && gid as u16 != creds.gid {
        return EPERM;
    }
    if gid != crate::security::ROOT_GID as u32 && gid != crate::security::USER_GID as u32 {
        return EINVAL;
    }
    process::table_locked()[slot].creds.gid = gid as u16;
    0
}

pub(super) fn sys_fork() -> i32 {
    let parent_pid = sched::current_pid();
    let parent_slot = current_proc_slot();
    let (
        name,
        env,
        env_len,
        cwd,
        creds,
        handlers,
        blocked,
        restorer,
        parent_pd,
        stack_top,
        stack_guard,
        stack_base,
        parent_priority,
    ) = {
        let procs = process::table_locked();
        let p = &procs[parent_slot];
        (
            p.name,
            p.env,
            p.env_len,
            p.cwd,
            p.creds,
            p.sig_handlers,
            p.sig_blocked,
            p.sig_restorer,
            p.page_dir,
            p.threads[0].stack_top,
            p.user_stack_guard,
            p.user_stack_base,
            p.threads[0].priority,
        )
    };
    let nlen = name
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(process::PROC_NAME_LEN);
    let name_str = core::str::from_utf8(&name[..nlen]).unwrap_or("?");

    let child_pid = match process::spawn(name_str, parent_pid) {
        Ok(p) => p,
        Err(_) => return ENOMEM,
    };
    let child_slot = match proc_slot_for_pid(child_pid) {
        Some(s) => s,
        None => return ENOMEM,
    };
    let mut child_vruntime = 0u64;
    {
    // P3：继承父进程优先级；记录子线程 vruntime 以便重新入队。
        let mut procs = process::table_locked();
        procs[child_slot].threads[0].priority = parent_priority;
        child_vruntime = procs[child_slot].threads[0].vruntime;
    }
    // 按状态过滤（ProcState）：spawn(2)/exit
    crate::sched::rq_remove_all(child_pid, 0);

    clone_fd_table(parent_slot, child_slot);
    // Clone capability table into child process
    {
        let mut procs = process::table_locked();
        let parent_caps = procs[parent_slot].caps.clone();
        procs[child_slot].caps = parent_caps;
    }
    // Fork duplicates capability handles. Retain the underlying port ends so
    // a child exiting cannot destroy the parent's endpoint while it is blocked
    // in port_recv (the IPC regression test relies on this).
    {
        let caps = process::table_locked()[child_slot].caps.clone();
        for cap in caps {
            match cap.object {
                process::CapObject::PortRecv(id) => crate::ipc_port::port_recv_addref(id),
                process::CapObject::PortSend(id) => crate::ipc_port::port_send_addref(id),
                process::CapObject::Signal(id) => crate::ipc_signal::signal_addref(id),
                process::CapObject::ShmRegion(id) => crate::ipc_shm::shm_addref(id),
                process::CapObject::Namespace(id) => crate::ipc_namespace::ns_addref(id),
                _ => {}
            }
        }
    }
    {
        let mut procs = process::table_locked();
        procs[child_slot].env = env;
        procs[child_slot].env_len = env_len;
        procs[child_slot].cwd = cwd;
        procs[child_slot].creds = creds;
        procs[child_slot].sig_handlers = handlers;
        procs[child_slot].sig_blocked = blocked;
        procs[child_slot].sig_restorer = restorer;
        procs[child_slot].sig_pending = 0;
        procs[child_slot].user_stack_guard = stack_guard;
        procs[child_slot].user_stack_base = stack_base;
        procs[child_slot].user_stack_top = stack_top;
    }
    if parent_pd.is_valid() {
        let child_pd = match vmm::with_user_page_tables(|| vmm::clone_user_pd(&parent_pd)) {
            Some(pd) => pd,
            None => {
                let _ = process::discard(child_pid);
                return ENOMEM;
            }
        };
        process::table_locked()[child_slot].page_dir = child_pd;
        let mut procs = process::table_locked();
        // fork 复制 VMA 与页目录（COW）。
        procs[child_slot].vmas = procs[parent_slot].vmas.clone();
    }

    let kstk_phys = match pmm::alloc_frames(process::KSTACK_FRAMES) {
        Some(p) => p,
        None => {
            let _ = process::discard(child_pid);
            return ENOMEM;
        }
    };
    let kstk_top = vmm::phys_win(kstk_phys) as u64 + (process::KSTACK_FRAMES as u64) * 4096;

    let frame_size = core::mem::size_of::<TrapFrame>() as u64;
    let child_rsp = kstk_top - frame_size;
    let child_fr = child_rsp as *mut TrapFrame;
    let parent_fr = current_trapframe();
    unsafe {
        vmm::with_kernel_pd(|| {
            core::ptr::write(child_fr, core::ptr::read(parent_fr));
            (*child_fr).rax = 0;
        });
    }
    let mut procs = process::table_locked();
    procs[child_slot].threads[0].kernel_stack_top = kstk_top;
    procs[child_slot].threads[0].kernel_stack_phys = kstk_phys;
    procs[child_slot].threads[0].kstack_rsp = child_rsp;
    procs[child_slot].threads[0].stack_top = stack_top;
    // POSIX fork：复制进程映像，子进程从调用点返回 0。
    // 父进程返回子 pid；失败返回 -1。
    // syscall 返回路径设置子进程的返回值。
    let parent_fs = unsafe { crate::percpu::rdmsr(crate::percpu::IA32_FS_BASE) };
    // FS_BASE=0 保持子进程当前值；TLS #PF → SIGSE
    procs[child_slot].threads[0].user_fs_base = parent_fs;
    procs[child_slot].threads[0].state = process::ThreadState::Runnable;
    crate::sched::rq_enqueue(child_pid, 0, parent_priority, child_vruntime);
    drop(procs);
    child_pid as i32
}

pub(super) fn sys_exec(path_ptr: u64, argv_ptr: u64) -> i32 {
    let mut pbuf = [0u8; 256];
    if unsafe { copy_user_str(path_ptr, &mut pbuf) }.is_err() {
        return EFAULT;
    }
    let path = str_from_buf(&pbuf);

    let mut argv_store = alloc::vec::Vec::new();
    let mut argv_len = alloc::vec::Vec::new();
    if argv_ptr != 0 {
        let mut i = 0usize;
        loop {
            let mut ptr_bytes = [0u8; 8];
            if unsafe { copy_from_user(argv_ptr + (i * 8) as u64, &mut ptr_bytes) }.is_err() {
                return EFAULT;
            }
            let strptr = u64::from_le_bytes(ptr_bytes);
            if strptr == 0 {
                break;
            }
            let start = argv_store.len();
            loop {
                let mut byte = [0u8; 1];
                if copy_from_user(strptr + (argv_store.len() - start) as u64, &mut byte).is_err() {
                    return EFAULT;
                }
                if byte[0] == 0 {
                    break;
                }
                if argv_store.try_reserve(1).is_err() {
                    return ENOMEM;
                }
                argv_store.push(byte[0]);
            }
            if argv_store.try_reserve(1).is_err() || argv_len.try_reserve(1).is_err() {
                return ENOMEM;
            }
            argv_store.push(0);
            argv_len.push(argv_store.len() - start);
            i += 1;
        }
    }

    // Keep the initial stack usable for regular POSIX-style programs even
    // when the lightweight shell uses the path-only exec syscall wrapper.
    // A process always receives at least argv[0].
    if argv_len.is_empty() {
        let program = path
            .rfind('/')
            .map(|index| &path[index + 1..])
            .unwrap_or(path);
        if argv_store.try_reserve(program.len() + 1).is_err() || argv_len.try_reserve(1).is_err() {
            return ENOMEM;
        }
        argv_store.extend_from_slice(program.as_bytes());
        argv_store.push(0);
        argv_len.push(program.len() + 1);
    }

    let mut env_store = alloc::vec::Vec::new();
    let mut env_len = alloc::vec::Vec::new();
    {
        let pid = sched::current_pid();
        let procs = process::table_locked();
        if let Some(proc) = procs.iter().find(|p| p.pid == pid) {
            let block = &proc.env[..proc.env_len as usize];
            let mut i = 0;
            while i < block.len() {
                let end = block[i..]
                    .iter()
                    .position(|&b| b == 0)
                    .map(|p| i + p)
                    .unwrap_or(block.len());
                let n = end - i;
                if n > 0 {
                    if env_store.try_reserve(n + 1).is_err() {
                        return ENOMEM;
                    }
                    env_store.extend_from_slice(&block[i..end]);
                    if env_len.try_reserve(1).is_err() {
                        return ENOMEM;
                    }
                    env_store.push(0);
                    env_len.push(n + 1);
                }
                i = end + 1;
            }
        }
    }

    let loaded = match elf::load(path) {
        Ok(l) => {
            l
        }
        Err(e) => {
            return ENOENT;
        }
    };


    // Reserve all vectors used to build the initial stack before switching
    // CR3. A later allocation failure must not leave the process executing
    // with a new address space but without a valid return frame.
    let mut env_vaddr = alloc::vec::Vec::new();
    let mut arg_vaddr = alloc::vec::Vec::new();
    if env_vaddr.try_reserve(env_len.len()).is_err()
        || arg_vaddr.try_reserve(argv_len.len()).is_err()
    {
        vmm::free_user_pd(&loaded.pd);
        return ENOMEM;
    }

    let pid = sched::current_pid();
    let mut procs = process::table_locked();
    let slot = match procs.iter().position(|p| p.pid == pid) {
        Some(s) => s,
        None => {
            vmm::free_user_pd(&loaded.pd);
            return ESRCH;
        }
    };

    let old_pd = procs[slot].page_dir;
    let kern_stack_top = procs[slot].threads[0].kernel_stack_top;
    if kern_stack_top == 0 {
        drop(procs);
        vmm::free_user_pd(&loaded.pd);
        return ENOMEM;
    }
    vmm::switch_pd(&loaded.pd);
    // Switch to the new address space before freeing the old one.  free_user_pd
    // operates via under_kern_pd (physical window), so it is safe to call even
    // when old_pd was COW-shared: dec_refcount only releases a leaf frame when
    // its refcount reaches zero, leaving shared frames intact.
    vmm::free_user_pd(&old_pd);

    procs[slot].page_dir = loaded.pd;
    procs[slot].threads[0].stack_top = loaded.stack_top;
    procs[slot].user_stack_guard = loaded.stack_guard;
    procs[slot].user_stack_base = loaded.stack_base;
    procs[slot].user_stack_top = loaded.stack_top;
    // 同 848：限定等自己的子进程。
procs[slot].vmas.clear();
    if loaded.stack_guard != 0 && loaded.stack_guard < loaded.stack_top {
        vmm::vma_insert(
            &mut procs[slot].vmas,
            vmm::Vma {
                base: loaded.stack_guard + 0x1000,
                end: loaded.stack_top,
                prot: vmm::VMA_READ | vmm::VMA_WRITE,
                kind: vmm::VmaKind::Stack,
                shared: false,
                shm: 0,
            },
        );
    }
    // TLS registrations and DTV entries describe the discarded image.  A
    // fresh interpreter restarts module numbering at zero, so retaining this
    // state makes its first registration fail with EEXIST after exec().
    procs[slot].tls_modules.clear();
    procs[slot].rtld_epoch = 1;
    for thread in &mut procs[slot].threads {
        thread.user_fs_base = 0;
        thread.tls_dtv.clear();
        thread.rtld_epoch = 0;
        thread.fpu_valid = false; // new image; old FPU state is stale
    }
    // The previous interpreter belongs to the discarded address space. A new
    // PT_INTERP loader will register its own one-shot exit callback.
    procs[slot].rtld_fini = 0;
    procs[slot].mmap_brk = 0;

    {
        let basename = path.rfind('/').map(|i| &path[i + 1..]).unwrap_or(path);
        let nb = basename.as_bytes();
        let l = nb.len().min(process::PROC_NAME_LEN);
        procs[slot].name = [0u8; process::PROC_NAME_LEN];
        procs[slot].name[..l].copy_from_slice(&nb[..l]);
        procs[slot].name_len = l as u8;
        procs[slot].exe.clear();
        procs[slot].exe.push_str(path);
    }

    procs[slot].sig_handlers = [process::SIG_DFL; process::NSIG];
    procs[slot].sig_restorer = 0;
    procs[slot].sig_pending = 0;

    let mut sp = loaded.stack_top;

    // System-V AT_RANDOM payload. It is placed in the initial stack and the
    // auxiliary vector exposes only its user-space address.
    let mut random = [0u8; 16];
    if !crate::entropy::fill(&mut random) {
        return ENOMEM;
    }
    sp -= random.len() as u64;
    sp &= !15u64;
    let random_addr = sp;
    vmm::write_user(&loaded.pd, random_addr, &random);

    sp -= env_store.len() as u64;
    sp &= !7u64;
    let env_strings_base = sp;
    vmm::write_user(&loaded.pd, env_strings_base, &env_store);

    sp -= argv_store.len() as u64;
    sp &= !7u64;
    let strings_base = sp;
    vmm::write_user(&loaded.pd, strings_base, &argv_store);

    {
        let mut off = 0usize;
        for i in 0..env_len.len() {
            env_vaddr.push(env_strings_base + off as u64);
            off += env_len[i];
        }
    }

    {
        let mut off = 0usize;
        for i in 0..argv_len.len() {
            arg_vaddr.push(strings_base + off as u64);
            off += argv_len[i];
        }
    }

    // System-V auxiliary vector.  Keep the layout stable for the future
    // dynamic linker; AT_NULL terminates the vector.
    const AT_NULL: u64 = 0;
    const AT_PHDR: u64 = 3;
    const AT_PHENT: u64 = 4;
    const AT_PHNUM: u64 = 5;
    const AT_PAGESZ: u64 = 6;
    const AT_BASE: u64 = 7;
    const AT_ENTRY: u64 = 9;
    const AT_RANDOM: u64 = 25;
    let auxv: [(u64, u64); 8] = [
        (AT_PHDR, loaded.phdr_addr),
        (AT_PHENT, loaded.phent),
        (AT_PHNUM, loaded.phnum),
        (AT_PAGESZ, 4096),
        (AT_BASE, loaded.interp_base),
        (AT_ENTRY, loaded.program_entry),
        (AT_RANDOM, random_addr),
        (AT_NULL, 0),
    ];
    for &(kind, value) in auxv.iter().rev() {
        sp -= 16;
        vmm::write_user(&loaded.pd, sp, &kind.to_le_bytes());
        vmm::write_user(&loaded.pd, sp + 8, &value.to_le_bytes());
    }

    // Push envp array (NULL-terminated).  It must be above argv so the
    // existing startup ABI can locate envp from argc/argv alone.
    sp -= 8;
    vmm::write_user(&loaded.pd, sp, &0u64.to_le_bytes());
    for i in (0..env_vaddr.len()).rev() {
        sp -= 8;
        vmm::write_user(&loaded.pd, sp, &env_vaddr[i].to_le_bytes());
    }

    // Push argv array (NULL-terminated)
    sp -= 8;
    vmm::write_user(&loaded.pd, sp, &0u64.to_le_bytes());
    for i in (0..arg_vaddr.len()).rev() {
        sp -= 8;
        vmm::write_user(&loaded.pd, sp, &arg_vaddr[i].to_le_bytes());
    }

    // Push argc
    sp -= 8;
    vmm::write_user(&loaded.pd, sp, &(arg_vaddr.len() as u64).to_le_bytes());

    procs[slot].threads[0].stack_top = sp;
    drop(procs);
    sched::enter_user(
        loaded.entry,
        sp,
        kern_stack_top,
        &loaded.pd,
        pid,
        sched::current_tid(),
    );
}

pub(super) fn sys_wait(stat_ptr: u64) -> i32 {
    sys_waitpid(-1, stat_ptr, 0)
}

pub(super) fn sys_waitpid(wpid: i32, stat_ptr: u64, options: u32) -> i32 {
    let wnohang = options & 1 != 0;
    if stat_ptr != 0 && check_user_ptr(stat_ptr, 4).is_err() {
        return EFAULT;
    }
    let cur_pid = sched::current_pid();
    // ptrace-stop：子进程进入 stop 状态，等 tracer。
    if let Some(stopped_pid) = crate::syscall::ptrace_stop_for_wait(wpid) {
    // WIFSTOPPED：ptrace 的 wait 报告。
        if stat_ptr != 0 {
            let status = super::sys_ptrace::PTRACE_STOP_STATUS;
            unsafe {
                if copy_to_user(stat_ptr, &status.to_le_bytes()).is_err() {
                    return EFAULT;
                }
            }
        }
        return stopped_pid as i32;
    }
    let wuntraced = options & 2 != 0;
    let (found_child, zombie, stopped) = {
        let procs = process::table_locked();
        let mut found_child = false;
        let mut zombie = None;
        let mut stopped = None;
        for p in procs.iter() {
            if p.state == process::ProcState::Free || p.ppid != cur_pid {
                continue;
            }
            // found_child：返回 wpid
            // 与 pid 匹配检查。
            if wpid == -1 || p.pid == wpid as u32 {
            // 若是 fg（前台）shell
                found_child = true;
                if p.state == process::ProcState::Zombie {
                    zombie = Some((p.pid, p.exit_code));
                    break;
                }
                if wuntraced && p.state == process::ProcState::Stopped {
                    stopped = Some((p.pid, process::SIGTSTP));
                }
            }
        }
        (found_child, zombie, stopped)
    };

    if let Some((child_pid, exit_code)) = zombie {
        let _ = process::reap(child_pid);
        if stat_ptr != 0 {
            let status = ((exit_code as u32) & 0xff) << 8;
            unsafe {
                if copy_to_user(stat_ptr, &status.to_le_bytes()).is_err() {
                    return EFAULT;
                }
            }
        }
        return child_pid as i32;
    }

    if let Some((child_pid, stop_sig)) = stopped {
    // WUNTRACED：报告 stop 状态的子进程。
        if stat_ptr != 0 {
            let status = ((stop_sig as u32) << 8) | 0x7f;
            unsafe {
                if copy_to_user(stat_ptr, &status.to_le_bytes()).is_err() {
                    return EFAULT;
                }
            }
        }
        return child_pid as i32;
    }

    if !found_child {
        return ECHILD;
    }
    if wnohang {
        return 0;
    }
    block_and_restart_syscall()
}

pub(super) fn sys_getprocs(buf_ptr: u64, max_count: u32) -> i32 {
    const ENTRY_SIZE: usize = 28;
    if max_count == 0 {
        return 0;
    }
    let entries = {
        let procs = process::table_locked();
        let max = (max_count as usize).min(procs.len());
        let mut entries = alloc::vec::Vec::new();
        if entries.try_reserve(max).is_err() {
            return ENOMEM;
        }

        for p in procs.iter() {
            if entries.len() >= max {
                break;
            }
            let state_byte: u8 = match p.state {
                process::ProcState::Running | process::ProcState::Sleeping => {
                    // 按 ProcState 过滤：spawn(2)/exit
                    if p
                    // zombie(3) 报告退出码。
                        .threads
                        .iter()
                        .any(|t| matches!(t.state, process::ThreadState::Runnable | process::ThreadState::Running))
                    {
                        1
                    } else {
                        2
                    }
                }
                process::ProcState::Exiting => 4,
                process::ProcState::Zombie => 3,
                process::ProcState::Stopped => 5,
                process::ProcState::Free => continue,
            };

            let mut entry = [0u8; ENTRY_SIZE];
            entry[0..4].copy_from_slice(&p.pid.to_le_bytes());
            entry[4..8].copy_from_slice(&p.ppid.to_le_bytes());
            entry[8] = state_byte;
            let nlen = (p.name_len as usize).min(16);
            entry[12..12 + nlen].copy_from_slice(&p.name[..nlen]);
            entries.push(entry);
        }
        entries
    };

    let bytes = entries.len() * ENTRY_SIZE;
    if check_user_ptr(buf_ptr, bytes as u64).is_err() {
        return EFAULT;
    }
    for (index, entry) in entries.iter().enumerate() {
        unsafe {
            if copy_to_user(buf_ptr + (index * ENTRY_SIZE) as u64, entry).is_err() {
                return EFAULT;
            }
        }
    }
    entries.len() as i32
}