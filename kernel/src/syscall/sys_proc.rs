// sys_proc.rs — Process-management syscalls:
//   exit / fork / exec / wait / waitpid / getprocs

use super::sys_io::clone_fd_table;
use super::*;
use crate::sync::SpinLock;
use crate::{gdt, idt::TrapFrame};

const ARCH_SET_FS: u64 = 0x1002;
const ARCH_GET_FS: u64 = 0x1003;
static TLS_OP_LOCK: SpinLock<()> = SpinLock::new(());

/// SYS_SCHED_SETPARAM (327): set the base priority of one of this process's
/// own threads.  a = tid, b = priority 0..=255 (band policy in
/// docs/CONCURRENCY.md).  A Runnable thread is re-enqueued so its runqueue
/// band follows immediately; a Running thread picks the new priority up on
/// its next save.
pub(super) fn sys_sched_setparam(tid: u32, prio: u32) -> i32 {
    // 优先级属于系统调度策略（0005 §12.93）：非 root 直接拒绝。
    if !crate::security::current().is_root() {
        return EPERM;
    }
    if prio > 255 {
        return EINVAL;
    }
    let pid = sched::current_pid();
    let mut vruntime = 0u64;
    let Some(was_runnable) = process::with_thread(pid, tid, |t| {
        t.priority = prio as u8;
        t.prio_boost = 0;
        vruntime = t.vruntime;
        t.state == process::ThreadState::Runnable
    }) else {
        return ESRCH;
    };
    if was_runnable {
        // 必须跨全部 CPU 出队:线程通常挂在 last_cpu 上,只清本核队列会
        // 让同一个 (pid,tid) 同时存在于两个 runqueue → 双核跑同一内核栈。
        crate::sched::rq_remove_all(pid, tid);
        crate::sched::rq_enqueue(pid, tid, prio as u8, vruntime);
    }
    0
}

    /// S1: SYS_SCHED_GETSCHEDULER (330) — POSIX sched_getscheduler
pub(super) fn sys_sched_getscheduler(tid: u32) -> i32 {
    /// 返回 0=SCHED_OTHER 1=SCHED_FIFO 2=SCHED_RR
    let pid = sched::current_pid();
    let tid = if tid == 0 { sched::current_tid() } else { tid };
    let class = process::with_thread(pid, tid, |t| t.sched_class as i32);
    class.unwrap_or(ESRCH)
}

pub(super) fn sys_sched_getparam(tid: u32, param: u64) -> i32 {
    /// S1: SYS_SCHED_GETPARAM (328) — POSIX sched_getparam
    let pid = sched::current_pid();
    let tid = if tid == 0 { sched::current_tid() } else { tid };
    let prio = process::with_thread(pid, tid, |t| t.priority as i32);
    let Some(prio) = prio else { return ESRCH };
    if param == 0 {
        return EINVAL;
    }
    // 存量修复:此前用 to_ne_bytes 编、from_ne_bytes 解——x86_64 上恰好等价,
    // 但与 sched_param 的其余字段(小端)不一致,且换架构即错。统一小端。
    let raw = (prio as u32).to_le_bytes();
    match copy_to_user(param, &raw) {
        Ok(()) => 0,
        Err(e) => e,
    }
}

    /// S1: SYS_SCHED_SETSCHEDULER (329) — POSIX sched_setscheduler
    /// 参数：a = tid，b = policy，c = *sched_param
pub(super) fn sys_sched_setscheduler(tid: u32, policy: u32, param: u64) -> i32 {
    /// SCHED_OTHER 优先级 0..=255（enable 队列）；
    use crate::sched::{SCHED_DEADLINE, SCHED_FIFO, SCHED_RR, SCHED_SPORADIC};
    // 调度策略是系统（内核）的职责（0005 §12.93）：用户态程序不得直接改
    // 调度类/优先级。只有 root（系统服务、测试用例）可以，其余返回 EPERM，
    // 而不是"悄悄生效"。
    if !crate::security::current().is_root() {
        return EPERM;
    }
    if policy > 4 {
        return EINVAL;
    }
    if param == 0 {
        return EINVAL;
    }
    // SCHED_DEADLINE: param 指向 {u32 prio, u64 period_ns, u64 runtime_ns} = 20 字节。
    // 其他类: param 指向 {u32 prio} = 4 字节（POSIX sched_param）。
    let raw_len = match policy {
        p if p == SCHED_DEADLINE as u32 => 20,
        p if p == SCHED_SPORADIC as u32 => 24,
        _ => 4,
    };
    let mut raw = [0u8; 24];
    if copy_from_user(param, &mut raw[..raw_len]).is_err() {
        return EFAULT;
    }
    // 存量修复:priority 此前用 from_ne_bytes 解——与 sched_param 其余字段
    // (小端)不一致,跨架构即错。统一小端。
    let prio = i32::from_le_bytes(raw[..4].try_into().unwrap());
    if !(0..=255).contains(&prio) {
        return EINVAL;
    }
    if (policy == SCHED_FIFO as u32 || policy == SCHED_RR as u32) && prio < 224 {
        return EINVAL; // RT 优先级必须在实时带
    }
    let (sporadic_low, sporadic_prio, period_ns, runtime_ns) =
        if policy == SCHED_SPORADIC as u32 {
            let low = u32::from_le_bytes(raw[4..8].try_into().unwrap());
            let period = u64::from_le_bytes(raw[8..16].try_into().unwrap());
            let budget = u64::from_le_bytes(raw[16..24].try_into().unwrap());
            if low > 255 || period == 0 || budget == 0 || budget > period {
                return EINVAL;
            }
            (low as u8, prio as u8, period, budget)
        } else if policy == SCHED_DEADLINE as u32 {
            let period = u64::from_le_bytes(raw[4..12].try_into().unwrap());
            let runtime = u64::from_le_bytes(raw[12..20].try_into().unwrap());
            if period == 0 || runtime == 0 || runtime > period {
                return EINVAL;
            }
            (0u8, 0u8, period, runtime)
        } else {
            (0u8, 0u8, 0u64, 0u64)
        };
    let pid = sched::current_pid();
    let tid = if tid == 0 { sched::current_tid() } else { tid };
    let mut vruntime = 0u64;
    let Some(was_runnable) = process::with_thread(pid, tid, |t| {
                t.sched_class = policy as u8;
                t.priority = prio as u8;
                t.prio_boost = 0;
                if policy == SCHED_DEADLINE as u32 || policy == SCHED_SPORADIC as u32 {
                    t.priority = 240;
                    t.deadline_active = true;
                    t.period_ns = period_ns;
                    t.runtime_budget_ns = runtime_ns;
                    t.budget_orig_ns = runtime_ns;
                    t.deadline_ns = crate::time::now_ns() + period_ns;
                    t.sporadic_low = sporadic_low;
                    t.sporadic_prio = sporadic_prio;
                } else {
                    t.deadline_active = false;
                    t.period_ns = 0;
                    t.runtime_budget_ns = 0;
                    t.budget_orig_ns = 0;
                    t.deadline_ns = 0;
                    t.sporadic_low = 0;
                    t.sporadic_prio = 0;
                }
                vruntime = t.vruntime;
                t.state == process::ThreadState::Runnable
    }) else {
        return ESRCH;
    };
    if was_runnable {
        crate::sched::rq_remove_all(pid, tid);
        let ep = if policy == SCHED_DEADLINE as u32 { 240 } else { prio as u8 };
        crate::sched::rq_enqueue(pid, tid, ep, vruntime);
    }
    0
}

pub(super) fn sys_rtld_register_fini(entry: u64) -> i32 {
    if entry < vmm::USER_BASE || entry >= vmm::USER_MAX {
        return EINVAL;
    }
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let _ = process::with_slot(slot, |p| p.rtld_fini = entry);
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
    let Some(slot) = current_proc_slot() else { return ESRCH; };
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
    // 0 = 未注册(本函数既有的失败约定);进程不在表内时同样返 0。
    let Some(slot) = current_proc_slot() else { return 0; };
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
    // 进程不在表内(理论上不可达):epoch 恒为 0(调用方按“无 epoch”处理)。
    let Some(slot) = current_proc_slot() else { return 0; };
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
    let Some(slot) = current_proc_slot() else { return ESRCH; };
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
    let kstack_phys = match pmm::kstack_alloc() {
        Some(stack) => stack,
        None => return ENOMEM,
    };
    // 打标：这块栈只允许属主释放（见 pmm::kstack_mark）。
    pmm::kstack_mark(kstack_phys, process::KSTACK_FRAMES);
    pmm::kstack_guard_init(kstack_phys);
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
            pmm::kstack_unmark(kstack_phys, process::KSTACK_FRAMES);
            pmm::kstack_free(kstack_phys);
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
                pmm::kstack_free(kstack_phys);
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
        // 其中可能包含本核当前栈（最后一个线程自己退出时），延迟释放。
        process::retire_kstack(stack);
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
    let Some(slot) = current_proc_slot() else { return ESRCH; };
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
            
            if copy_to_user(addr, &base.to_le_bytes()).is_err() {
                return EFAULT;
            }
            0
        }
        _ => EINVAL,
    }
}

pub(super) fn sys_exit(code: i32) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let fini = {
        let mut table = process::table_locked();
        let entry = table[slot].rtld_fini;
        table[slot].rtld_fini = 0;
        entry
    };
    if fini != 0 {
        let frame = current_trapframe();
        if !frame.is_null() {
            // 取证（0005 §12.79.A3）：这是**第一次** exit（随后被改写成进入
            // dynlinker finalizer，finalizer 的第二次 exit 才是 Sched 6 看到
            // 的那条）。`c` 是调用者的返回地址——用它才能定位"谁先调的 exit"。
            {
                static NF: core::sync::atomic::AtomicU32 =
                    core::sync::atomic::AtomicU32::new(0);
                if NF.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 32 {
                    crate::diag::emit(
                        crate::diag::Domain::Sched,
                        30,
                        crate::sched::current_pid() as u64,
                        code as u64,
                        unsafe { (*frame).rip },
                    );
                }
            }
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
    // 退出取证（唯一出口）：进程为什么消失（正常 exit / fault 的 128+sig /
    // 服务被杀）必须能从串口时间线上认出来。"shell 提示符不再出现"这类
    // 现场里，进程究竟退出了还是卡住了，就靠这一条定位。c = 触发 syscall 的
    // 用户 RIP（映射到程序符号即可指认"从哪一行 exit 的"）。
    let user_rip = {
        let c = crate::percpu::cpu_id() as usize;
        if c < crate::gdt::MAX_CPUS {
            crate::idt::LAST_TRAP_RIP[c].load(core::sync::atomic::Ordering::Relaxed)
        } else {
            0
        }
    };
    crate::diag::emit(
        crate::diag::Domain::Sched,
        6,
        pid as u64,
        code as u64,
        user_rip,
    );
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

/// Set the calling process' user ID (POSIX setuid(2), triplet semantics):
/// privileged callers replace ruid/euid/suid wholesale; unprivileged callers
/// may only move the effective uid onto the real or saved uid.
pub(super) fn sys_setuid(uid: u32) -> i32 {
    if crate::security::privilege_locked() {
        return EPERM;
    }
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let mut creds = process::table_locked()[slot].creds;
    if !creds.setuid(uid) {
        return EPERM;
    }
    if creds.euid != crate::security::ROOT_UID {
        creds.system_write = false;
    }
    store_creds(creds);
    audit_cred("setuid", creds.euid);
    0
}

/// Enable or disable the explicit maintenance capability for `/System`.
/// Root must opt in deliberately; dropping to a regular UID always revokes it.
pub(super) fn sys_system_write(enable: u32) -> i32 {
    if enable > 1 {
        return EINVAL;
    }
    if crate::security::privilege_locked() {
        return EPERM;
    }
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let mut procs = process::table_locked();
    if !procs[slot].creds.is_root() {
        return EPERM;
    }
    procs[slot].creds.system_write = enable != 0;
    let pid = procs[slot].pid;
    let creds = procs[slot].creds;
    drop(procs);
    crate::percpu::refresh_creds_for(pid, creds);
    0
}

/// Set the calling process' group ID (POSIX setgid(2), triplet semantics).
pub(super) fn sys_setgid(gid: u32) -> i32 {
    if gid > u16::MAX as u32 {
        return EINVAL;
    }
    if crate::security::privilege_locked() {
        return EPERM;
    }
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let mut creds = process::table_locked()[slot].creds;
    if !creds.setgid(gid as u16) {
        return EPERM;
    }
    store_creds(creds);
    audit_cred("setgid", creds.egid as u32);
    0
}

/// uid/gid syscalls treat the all-ones pattern as POSIX "leave unchanged".
fn opt_uid(v: u32) -> Option<u32> {
    if v == u32::MAX {
        None
    } else {
        Some(v)
    }
}

/// A gid argument arrives as a full u32; reject out-of-range values and map
/// -1 to "unchanged".
fn opt_gid(v: u32) -> Result<Option<u16>, i32> {
    if v == u32::MAX {
        return Ok(None);
    }
    if v > u16::MAX as u32 {
        return Err(EINVAL);
    }
    Ok(Some(v as u16))
}

fn current_creds() -> crate::security::Credentials {
    // 进程不在表内(理论上不可达):返回**非特权**凭据——绝不返回 root
    // (否则一次兜底就是提权)。
    let Some(slot) = current_proc_slot() else {
        return crate::security::Credentials {
            ruid: u32::MAX,
            euid: u32::MAX,
            suid: u32::MAX,
            rgid: u16::MAX,
            egid: u16::MAX,
            sgid: u16::MAX,
            groups: [0; crate::security::NGROUPS_MAX],
            umask: 0o022,
            caps: 0,
            system_write: false,
        };
    };
    process::table_locked()[slot].creds
}

fn store_creds(creds: crate::security::Credentials) {
    // 进程不在表内(理论上不可达):无处可存,直接丢弃。
    let Some(slot) = current_proc_slot() else { return; };
    let pid = {
        let mut procs = process::table_locked();
        procs[slot].creds = creds;
        procs[slot].pid
    };
    // V8：立即刷新所有正在跑该进程的 CPU 凭据缓存。
    crate::percpu::refresh_creds_for(pid, creds);
}

/// 凭据切换审计：obj = "<tag>=<id>"（栈上格式化，无堆分配）。
fn audit_cred(tag: &str, value: u32) {
    let mut buf = [0u8; 24];
    let mut len = 0usize;
    for &b in tag.as_bytes() {
        if len < buf.len() {
            buf[len] = b;
            len += 1;
        }
    }
    if len < buf.len() {
        buf[len] = b'=';
        len += 1;
    }
    let mut v = value;
    let mut tmp = [0u8; 10];
    let mut i = 0;
    if v == 0 {
        tmp[0] = b'0';
        i = 1;
    }
    while v > 0 {
        tmp[i] = b'0' + (v % 10) as u8;
        v /= 10;
        i += 1;
    }
    for j in (0..i).rev() {
        if len < buf.len() {
            buf[len] = tmp[j];
            len += 1;
        }
    }
    let obj = core::str::from_utf8(&buf[..len]).unwrap_or("");
    crate::audit::record_class(abi::security::AUDIT_CRED, "cred", obj, true, "");
}

pub(super) fn sys_seteuid(uid: u32) -> i32 {
    if crate::security::privilege_locked() {
        return EPERM;
    }
    let mut creds = current_creds();
    if !creds.seteuid(uid) {
        return EPERM;
    }
    if creds.euid != crate::security::ROOT_UID {
        creds.system_write = false;
    }
    store_creds(creds);
    audit_cred("seteuid", creds.euid);
    0
}

pub(super) fn sys_setegid(gid: u32) -> i32 {
    if crate::security::privilege_locked() {
        return EPERM;
    }
    let gid = match opt_gid(gid) {
        Ok(Some(g)) => g,
        Ok(None) => return 0,
        Err(e) => return e,
    };
    let mut creds = current_creds();
    if !creds.setegid(gid) {
        return EPERM;
    }
    store_creds(creds);
    audit_cred("setegid", creds.egid as u32);
    0
}

pub(super) fn sys_setreuid(ruid: u32, euid: u32) -> i32 {
    if crate::security::privilege_locked() {
        return EPERM;
    }
    let mut creds = current_creds();
    if !creds.setreuid(opt_uid(ruid), opt_uid(euid)) {
        return EPERM;
    }
    if creds.euid != crate::security::ROOT_UID {
        creds.system_write = false;
    }
    store_creds(creds);
    audit_cred("setreuid", creds.euid);
    0
}

pub(super) fn sys_setregid(rgid: u32, egid: u32) -> i32 {
    if crate::security::privilege_locked() {
        return EPERM;
    }
    let rgid = match opt_gid(rgid) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let egid = match opt_gid(egid) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let mut creds = current_creds();
    if !creds.setregid(rgid, egid) {
        return EPERM;
    }
    store_creds(creds);
    audit_cred("setregid", creds.egid as u32);
    0
}

pub(super) fn sys_setresuid(ruid: u32, euid: u32, suid: u32) -> i32 {
    if crate::security::privilege_locked() {
        return EPERM;
    }
    let mut creds = current_creds();
    if !creds.setresuid(opt_uid(ruid), opt_uid(euid), opt_uid(suid)) {
        return EPERM;
    }
    if creds.euid != crate::security::ROOT_UID {
        creds.system_write = false;
    }
    store_creds(creds);
    audit_cred("setresuid", creds.euid);
    0
}

pub(super) fn sys_setresgid(rgid: u32, egid: u32, sgid: u32) -> i32 {
    if crate::security::privilege_locked() {
        return EPERM;
    }
    let rgid = match opt_gid(rgid) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let egid = match opt_gid(egid) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let sgid = match opt_gid(sgid) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let mut creds = current_creds();
    if !creds.setresgid(rgid, egid, sgid) {
        return EPERM;
    }
    store_creds(creds);
    audit_cred("setresgid", creds.egid as u32);
    0
}

fn write_id(out: u64, v: u32) -> Result<(), i32> {
    if out == 0 {
        return Ok(());
    }
    let bytes = v.to_le_bytes();
    if copy_to_user(out, &bytes).is_err() {
        return Err(EFAULT);
    }
    Ok(())
}

pub(super) fn sys_getresuid(r_out: u64, e_out: u64, s_out: u64) -> i32 {
    let creds = current_creds();
    for (addr, v) in [
        (r_out, creds.ruid),
        (e_out, creds.euid),
        (s_out, creds.suid),
    ] {
        if let Err(e) = write_id(addr, v) {
            return e;
        }
    }
    0
}

pub(super) fn sys_getresgid(r_out: u64, e_out: u64, s_out: u64) -> i32 {
    let creds = current_creds();
    for (addr, v) in [
        (r_out, creds.rgid as u32),
        (e_out, creds.egid as u32),
        (s_out, creds.sgid as u32),
    ] {
        if let Err(e) = write_id(addr, v) {
            return e;
        }
    }
    0
}

/// getgroups(2): report the supplementary-group list (gid_t = u32 on the
/// wire).  gidsetsize == 0 is the POSIX size query and writes nothing.
pub(super) fn sys_getgroups(gidsetsize: u32, list: u64) -> i32 {
    let creds = current_creds();
    let mut gids: [u32; crate::security::NGROUPS_MAX] = [0; crate::security::NGROUPS_MAX];
    let mut n = 0usize;
    for &g in creds.groups.iter() {
        if g != 0 {
            gids[n] = g as u32;
            n += 1;
        }
    }
    if gidsetsize == 0 {
        return n as i32;
    }
    // POSIX：gidsetsize 只要 ≥ 实际组数即可（调用方按 sysconf(_SC_NGROUPS_MAX)
    // 分配的更大缓冲同样合法）；只有小于实际组数才是 EINVAL。
    if (gidsetsize as usize) < n {
        return EINVAL;
    }
    let bytes = unsafe {
        core::slice::from_raw_parts(gids.as_ptr() as *const u8, n * 4)
    };
    if copy_to_user(list, bytes).is_err() {
        return EFAULT;
    }
    n as i32
}

/// setgroups(2): root only; at most NGROUPS_MAX entries.
pub(super) fn sys_setgroups(gidsetsize: u32, list: u64) -> i32 {
    if crate::security::privilege_locked() {
        return EPERM;
    }
    if !current_creds().is_root() {
        return EPERM;
    }
    if gidsetsize as usize > crate::security::NGROUPS_MAX {
        return EINVAL;
    }
    let mut buf = [0u8; crate::security::NGROUPS_MAX * 4];
    let byte_len = gidsetsize as usize * 4;
    if byte_len > 0 {
        if copy_from_user(list, &mut buf[..byte_len]).is_err() {
            return EFAULT;
        }
    }
    let mut groups = [0u16; crate::security::NGROUPS_MAX];
    for i in 0..gidsetsize as usize {
        let g = u32::from_le_bytes([buf[i * 4], buf[i * 4 + 1], buf[i * 4 + 2], buf[i * 4 + 3]]);
        if g > u16::MAX as u32 {
            return EINVAL;
        }
        groups[i] = g as u16;
    }
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    process::table_locked()[slot].creds.groups = groups;
    crate::audit::record_class(abi::security::AUDIT_CRED, "cred", "setgroups", true, "");
    0
}

pub(super) fn sys_fork() -> i32 {
    let parent_pid = sched::current_pid();
    let Some(parent_slot) = current_proc_slot() else { return ESRCH; };
    let (
        name,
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
        parent_bundle_id,
        parent_bundle_instance,
        parent_bundle_policy,
    ) = {
        let procs = process::table_locked();
        let p = &procs[parent_slot];
        (
            p.name,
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
            p.bundle_id.clone(),
            p.bundle_instance,
            p.bundle_policy.clone(),
        )
    };
    // PendingUninstall 阻塞规则：待卸载 bundle 不允许创建新进程。
    if parent_bundle_instance != 0
        && crate::bundle::syscalls::instance_pending(parent_bundle_instance)
    {
        return EPERM;
    }
    let nlen = name
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(process::PROC_NAME_LEN);
    let name_str = core::str::from_utf8(&name[..nlen]).unwrap_or("?");

    // POSIX RLIMIT_NPROC is per real uid.
    let nproc = process::table_locked()[parent_slot].rlimits
        [abi::resource::RLIMIT_NPROC as usize]
        .cur;
    if nproc != abi::resource::RLIM_INFINITY {
        let count = process::table_locked()
            .iter()
            .filter(|p| p.is_alive() && p.creds.ruid == creds.ruid)
            .count();
        if count as u64 >= nproc {
            crate::diag::emit(crate::diag::Domain::Sched, 22, 1, parent_pid as u64, count as u64);
            return EAGAIN;
        }
    }

    let child_pid = match process::spawn(name_str, parent_pid) {
        Ok(p) => p,
        Err(_) => {
            crate::diag::emit(crate::diag::Domain::Sched, 22, 2, parent_pid as u64, 0);
            return ENOMEM;
        }
    };
    let child_slot = match proc_slot_for_pid(child_pid) {
        Some(s) => s,
        None => {
            crate::diag::emit(crate::diag::Domain::Sched, 22, 3, parent_pid as u64, child_pid as u64);
            return ENOMEM;
        }
    };
    let mut child_vruntime = 0u64;
    {
    // P3：继承父进程优先级；记录子线程 vruntime 以便重新入队。
        let mut procs = process::table_locked();
        procs[child_slot].threads[0].priority = parent_priority;
        child_vruntime = procs[child_slot].threads[0].vruntime;
    }
    crate::sched::rq_remove_all(child_pid, 0);

    // clone_fd_table copies the parent's cap table into the child and
    // addrefs the objects that cap_dup handles (File, PortRecv, PortSend,
    // PtyMaster, PtySlave). Signal/ShmRegion/Namespace are inherited but
    // not addref'd by cap_dup, so we handle those here to prevent a child
    // exit from destroying the parent's endpoint while it is blocked in
    // port_recv/signal_wait/shm (the IPC regression test relies on this).
    clone_fd_table(parent_slot, child_slot);
    {
        let caps = process::table_locked()[child_slot].caps.clone();
        for cap in caps {
            match cap.object {
                process::CapObject::Signal(id) => crate::ipc_signal::signal_addref(id),
                process::CapObject::ShmRegion(id) => crate::ipc_shm::shm_addref(id),
                process::CapObject::Namespace(id) => crate::ipc_namespace::ns_addref(id),
                _ => {}
            }
        }
    }
    {
        let mut procs = process::table_locked();
        procs[child_slot].cwd = cwd;
        procs[child_slot].creds = creds;
        // POSIX fork：资源限制由子进程继承（spawn 模板默认 infinity）。
        let parent_rlimits = procs[parent_slot].rlimits;
        procs[child_slot].rlimits = parent_rlimits;
        procs[child_slot].sig_handlers = handlers;
        procs[child_slot].sig_blocked = blocked;
        procs[child_slot].sig_restorer = restorer;
        procs[child_slot].sig_pending = 0;
        procs[child_slot].rt_queue.clear();
        procs[child_slot].user_stack_guard = stack_guard;
        procs[child_slot].user_stack_base = stack_base;
        procs[child_slot].user_stack_top = stack_top;
        // fork 继承 bundle 身份与不可变策略（exec 才整体覆盖）。
        procs[child_slot].bundle_id = parent_bundle_id;
        procs[child_slot].bundle_instance = parent_bundle_instance;
        procs[child_slot].bundle_policy = parent_bundle_policy;
        // 128 KiB 环境块不能按值拷到调用栈：在同一张表内用 split_at_mut
        // 取父子两个槽的视图，直接复制。
        let (src, dst) = if parent_slot < child_slot {
            let (a, b) = procs.split_at_mut(child_slot);
            (&a[parent_slot], &mut b[0])
        } else {
            let (a, b) = procs.split_at_mut(parent_slot);
            (&b[0], &mut a[child_slot])
        };
        dst.env = src.env.clone();
        dst.env_len = src.env_len;
        // fork 子进程在 exec 前仍运行父进程的映像：/proc/<pid>/exe 与设备
        // 身份（claim 的 exe basename 校验）都必须继承，不能是空串。
        dst.exe = src.exe.clone();
    }
    if parent_pd.is_valid() {
        let child_pd = match vmm::with_user_page_tables(|| vmm::clone_user_pd(&parent_pd)) {
            Some(pd) => pd,
            None => {
                crate::diag::emit(crate::diag::Domain::Sched, 22, 4, parent_pid as u64, child_pid as u64);
                let _ = process::discard(child_pid);
                return ENOMEM;
            }
        };
        process::table_locked()[child_slot].page_dir = child_pd;
        let mut procs = process::table_locked();
        // fork 复制 VMA 与页目录（COW）。
        procs[child_slot].vmas = procs[parent_slot].vmas.clone();
    }

    let kstk_phys = match pmm::kstack_alloc() {
        Some(p) => p,
        None => {
            crate::diag::emit(crate::diag::Domain::Sched, 22, 5, parent_pid as u64, child_pid as u64);
            let _ = process::discard(child_pid);
            return ENOMEM;
        }
    };
    pmm::kstack_mark(kstk_phys, process::KSTACK_FRAMES);
    pmm::kstack_guard_init(kstk_phys);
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
    // POSIX fork：子进程继承调用线程的 FPU 状态。惰性保存下若 CR0.TS=0
    // （调用线程自上次切换后用过 FPU），先把活寄存器固化进父线程槽位再复制，
    // 否则子进程拿到的是陈旧快照或「上一个加载 FPU 的线程」的遗留态。
    // fork 只复制主线程（threads[0]）；从非主线程 fork 时子进程退化为
    // init 默认态（fpu_valid=false，首次 FPU 用 #NM 路径重置）。
    let parent_is_main = sched::current_tid() == 0;
    let cr0: u64;
    unsafe { core::arch::asm!("mov {}, cr0", out(reg) cr0, options(nostack, nomem)); }
    if parent_is_main && cr0 & 8 == 0 {
        unsafe { sched::fpu_save(&mut procs[parent_slot].threads[0].fpu_state); }
        procs[parent_slot].threads[0].fpu_valid = true;
    }
    if parent_is_main {
        procs[child_slot].threads[0].fpu_state = procs[parent_slot].threads[0].fpu_state;
        procs[child_slot].threads[0].fpu_valid = procs[parent_slot].threads[0].fpu_valid;
    }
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
    crate::bundle::syscalls::attach_instance(parent_bundle_instance);
    child_pid as i32
}

pub(super) fn sys_exec(path_ptr: u64, argv_ptr: u64, envp_ptr: u64) -> i32 {
    let exec_t0 = crate::time::now_ns();
    let mut pbuf = [0u8; 256];
    if copy_user_str(path_ptr, &mut pbuf).is_err() {
        return EFAULT;
    }
    let path = str_from_buf(&pbuf);
    // exec 会替换当前进程的栈；在拿进程表写门之前先按 RLIMIT_STACK 定栈页数。
    let stack_pages = current_proc_slot()
        .and_then(|slot| {
            process::with_slot(slot, |p| {
                p.rlimits[abi::resource::RLIMIT_STACK as usize].cur
            })
        })
        .map(|cur| {
            if cur == abi::resource::RLIM_INFINITY {
                vmm::USER_STACK_PAGES
            } else {
                (cur / crate::pmm::PAGE_SIZE as u64) as usize
            }
        })
        .unwrap_or(vmm::USER_STACK_PAGES);
    // PendingUninstall / ABI 门：目标 bundle 不允许再 exec。
    if crate::bundle::syscalls::exec_blocked(path) {
        return EPERM;
    }

    let mut argv_store = alloc::vec::Vec::new();
    let mut argv_len = alloc::vec::Vec::new();
    if argv_ptr != 0 {
        let mut i = 0usize;
        loop {
            let mut ptr_bytes = [0u8; 8];
            if copy_from_user(argv_ptr + (i * 8) as u64, &mut ptr_bytes).is_err() {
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
    if envp_ptr != 0 {
        // execve(2): a non-NULL envp replaces the environment.  NULL keeps the
        // inherited environment for the path-only execve callers in this tree.
        let mut i = 0usize;
        loop {
            let mut ptr_bytes = [0u8; 8];
            if copy_from_user(envp_ptr + (i * 8) as u64, &mut ptr_bytes).is_err() {
                return EFAULT;
            }
            let strptr = u64::from_le_bytes(ptr_bytes);
            if strptr == 0 {
                break;
            }
            if i >= 256 {
                return E2BIG;
            }
            let start = env_store.len();
            loop {
                let mut byte = [0u8; 1];
                if copy_from_user(strptr + (env_store.len() - start) as u64, &mut byte).is_err() {
                    return EFAULT;
                }
                if byte[0] == 0 {
                    break;
                }
                if env_store.len() >= process::ENV_BYTES {
                    return E2BIG;
                }
                if env_store.try_reserve(1).is_err() {
                    return ENOMEM;
                }
                env_store.push(byte[0]);
            }
            if env_store.len() + 1 > process::ENV_BYTES {
                return E2BIG;
            }
            if env_store.try_reserve(1).is_err() || env_len.try_reserve(1).is_err() {
                return ENOMEM;
            }
            env_store.push(0);
            env_len.push(env_store.len() - start);
            i += 1;
        }
    } else {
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

    // DAC gate: execute permission is checked once at the entry point; the
    // shared-ELF-page cache path needs no further per-page checks.  Virtual
    // (procfs/service) nodes carry no x bit and are rejected here.
    if let Err(e) = crate::vfs::check_access(path, crate::security::Access::Execute) {
        let is_missing = matches!(e, crate::vfs::Errno::ENOENT);
        crate::audit::record_class(
            abi::security::AUDIT_EXEC,
            "exec",
            path,
            false,
            if is_missing { "ENOENT" } else { "EACCES" },
        );
        return if is_missing { ENOENT } else { EACCES };
    }
    crate::audit::record_class(abi::security::AUDIT_EXEC, "exec", path, true, "");
    // POSIX setuid/setgid-exec: capture the image owner before any table
    // lock is taken (stat needs the process table for cwd resolution).
    let exec_bits = match crate::vfs::stat(path) {
        Ok(st) => {
            let suid = st.mode & crate::security::S_ISUID != 0;
            let sgid = st.mode & crate::security::S_ISGID != 0;
            (suid, sgid, st.uid, st.gid, st.ino)
        }
        Err(_) => (false, false, 0u32, 0u16, 0u64),
    };
    // privilege_locked (and its sandbox equivalent) suppresses setuid/setgid on
    // exec; the image is still executable, but credentials cannot be raised.
    let suppress_setid = crate::security::privilege_locked()
        || crate::security::sandbox_denied(abi::security::SB_PRIVILEGE_LOCKED);

    let loaded = match elf::load_with_stack_pages(path, stack_pages) {
        Ok(l) => {
            l
        }
        Err(_e) => {
            return ENOENT;
        }
    };

    // 存量修复(安全):check_access/stat/elf::load 是三次独立路径解析,各自
    // 取锁、中间有让点——窗口内目标可被 unlink/替换,导致执行从未通过 x 位
    // 检查的镜像或 SUID 位采自不同 inode。加载后复核 inode:不一致则拒绝。
    // (彻底方案是按打开的 fd 加载,侵入 elf::load,暂以复核收窄窗口。)
    if let Ok(st) = crate::vfs::stat(path) {
        if exec_bits.4 != 0 && st.ino != exec_bits.4 {
            crate::audit::record_class(abi::security::AUDIT_EXEC, "exec", path, false, "EAGAIN");
            return EAGAIN;
        }
    }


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

    // System-V AT_RANDOM payload.  The bytes are drawn **before** the
    // address-space commit point (vmm::switch_pd below): after the commit
    // there must be no error return at all.  Previously the entropy fill
    // happened after switch_pd/free_user_pd and could still return ENOMEM —
    // the caller then resumed the OLD image inside the NEW (already freed)
    // address space with no stack → SIGSEGV and a half-migrated process.
    let mut random = [0u8; 16];
    if !crate::entropy::fill(&mut random) {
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
    // Commit the environment that was placed on the new stack.  This is the
    // environment inherited by a later fork/exec and exposed via /proc.
    {
        let n = env_store.len().min(process::ENV_BYTES);
        procs[slot].env.resize(n, 0);
        procs[slot].env[..n].copy_from_slice(&env_store[..n]);
        procs[slot].env_len = n as u32;
    }
    // Apply setuid/setgid-exec: effective and saved ids adopt the image
    // owner; real ids are untouched (POSIX behaviour).
    {
        let (suid, sgid, img_uid, img_gid, _) = exec_bits;
        let creds = &mut procs[slot].creds;
        if suid && !suppress_setid {
            creds.euid = img_uid;
            creds.suid = img_uid;
            creds.sync_caps();
        }
        if sgid && !suppress_setid {
            creds.egid = img_gid;
            creds.sgid = img_gid;
        }
        if creds.euid != crate::security::ROOT_UID {
            creds.system_write = false;
        }
        let pid = procs[slot].pid;
        let creds = procs[slot].creds;
        crate::percpu::refresh_creds_for(pid, creds);
    }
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
                file: vmm::NO_FILE,
            },
        );
        // 初始 argv/env/auxv 用 write_user 直接写页表（不会触发缺页），
        // 因此先把栈顶 512 KiB 预映射；其余 8 MiB 仍然按需分配。
        let pre = 128usize.min(loaded.stack_pages);
        let pre_base = loaded
            .stack_top
            .saturating_sub(pre as u64 * crate::pmm::PAGE_SIZE as u64);
        vmm::map_user_pages(&loaded.pd, pre_base, pre);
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
        // 新镜像不得继承旧镜像的“跨重放/跨等待”状态：否则新程序第一次
        // futex/poll/nanosleep 会拿旧截止点立刻超时（timedwaitprobe 实测：
        // 30ms 的实时钟等待 1.8ms 就返回 ETIMEDOUT）。
        thread.sleep_until = 0;
        thread.poll_deadline_ns = 0;
        thread.nanosleep_deadline_ns = 0;
        thread.futex_deadline_ns = 0;
        thread.futex_addr = 0;
        thread.futex_bitset = u32::MAX;
        thread.ipc_wait_kind = 0;
        thread.ipc_wait_id = 0;
        thread.ipc_wait_deadline_ns = 0;
        thread.svc_wait_since = 0;
        thread.pending_completion = 0;
    }
    // CR0.TS 置位:新镜像首次 FPU 访问必须走 #NM → fresh 线程 init 态恢复。
    // 若不置位(TS=0),新镜像在下一次上下文切换前会直接看到旧镜像的活寄存器。
    unsafe { crate::sched::cr0_set_ts() };
    // FS_BASE 同步清零（§12.71）：新镜像的地址空间里没有旧 TLS。loader 随后
    // 会无条件装 TCB 并 `arch_prctl(ARCH_SET_FS)`（§12.71 配套改动）。
    unsafe {
        crate::percpu::wrmsr(crate::percpu::IA32_FS_BASE, 0);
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

    // K3：按可执行路径解析并整体注入 bundle 身份与不可变权限策略；
    // 未匹配到注册表的传统程序回落到基线（非 bundle）策略，不继承父进程身份。
    let previous_instance = procs[slot].bundle_instance;
    let new_instance = match crate::bundle::syscalls::resolve_by_exe(path) {
        Some((bid, instance, policy)) => {
            procs[slot].bundle_id = bid;
            procs[slot].bundle_instance = instance;
            procs[slot].bundle_policy = policy;
            instance
        }
        None => {
            procs[slot].bundle_id.clear();
            procs[slot].bundle_instance = 0;
            procs[slot].bundle_policy = alloc::sync::Arc::new(
                crate::bundle::entry::PermissionPolicy {
                    capabilities: 0,
                    raw_rules: alloc::vec::Vec::new(),
                    default_deny: false,
                },
            );
            0
        }
    };
    if previous_instance != new_instance {
        if previous_instance != 0 {
            // refcount 归零且待卸载时，detach 会把实例登记到收尾队列。
            crate::bundle::syscalls::detach_instance(previous_instance);
        }
        crate::bundle::syscalls::attach_instance(new_instance);
    }

    procs[slot].sig_handlers = [process::SIG_DFL; process::NSIG];
    procs[slot].sig_restorer = 0;
    procs[slot].sig_pending = 0;
    procs[slot].rt_queue.clear();

    let mut sp = loaded.stack_top;

    // System-V AT_RANDOM payload. It is placed in the initial stack and the
    // auxiliary vector exposes only its user-space address.  (The bytes were
    // drawn before the address-space commit point — see above.)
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

    // AT_EXECFN：内核记录的可执行文件路径（System-V 辅助向量标准条目）。
    // shadow-utils multicall 的 setuid 加固用它校验 argv[0] 未被偷换。
    sp -= path.len() as u64 + 1;
    sp &= !7u64;
    let execfn_addr = sp;
    {
        let mut execfn_bytes = alloc::vec::Vec::with_capacity(path.len() + 1);
        execfn_bytes.extend_from_slice(path.as_bytes());
        execfn_bytes.push(0);
        vmm::write_user(&loaded.pd, execfn_addr, &execfn_bytes);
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
    const AT_EXECFN: u64 = 31;
    const AT_RANDOM: u64 = 25;
    let auxv: [(u64, u64); 9] = [
        (AT_PHDR, loaded.phdr_addr),
        (AT_PHENT, loaded.phent),
        (AT_PHNUM, loaded.phnum),
        (AT_PAGESZ, 4096),
        (AT_BASE, loaded.interp_base),
        (AT_ENTRY, loaded.program_entry),
        (AT_RANDOM, random_addr),
        (AT_EXECFN, execfn_addr),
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
    // close-on-exec（POSIX）：映像已确定替换、此后不再有失败路径，关闭带
    // sudo-rs errpipe 都是端口 fd，不关会让父进程的 EOF 读永久阻塞）。
    // 收集在表锁内，关闭在 drop 锁后（sys_close 会再取表锁）。
    let mut cloexec_fds: alloc::vec::Vec<u32> = alloc::vec::Vec::new();
    for (fd, entry) in procs[slot].caps.iter().enumerate() {
        if entry.cloexec() {
            cloexec_fds.push(fd as u32);
        }
    }
    drop(procs);
    for fd in cloexec_fds {
        let _ = super::sys_fs::sys_close(fd);
    }
    // 启动遥测:exec 全程耗时(µs,含镜像加载+动态链接器装载)。
    // 成功的 exec 不返回,必须在 enter_user 前打点。
    crate::flight::trace(24, ((crate::time::now_ns() - exec_t0) / 1000) as u64);
    sched::enter_user(
        loaded.entry,
        sp,
        kern_stack_top,
        &loaded.pd,
        pid,
        sched::current_tid(),
    );
}

/// 复制一个用户态 `char *[]`（argv/envp）到内核。
fn read_user_vec(
    ptr: u64,
    max_total: usize,
    max_count: usize,
) -> Result<(alloc::vec::Vec<u8>, alloc::vec::Vec<usize>), i32> {
    let mut store = alloc::vec::Vec::new();
    let mut lens = alloc::vec::Vec::new();
    if ptr == 0 {
        return Ok((store, lens));
    }
    let mut i = 0usize;
    loop {
        let mut ptr_bytes = [0u8; 8];
        if copy_from_user(ptr + (i * 8) as u64, &mut ptr_bytes).is_err() {
            return Err(EFAULT);
        }
        let strptr = u64::from_le_bytes(ptr_bytes);
        if strptr == 0 {
            break;
        }
        if i >= max_count {
            return Err(E2BIG);
        }
        let start = store.len();
        loop {
            let mut byte = [0u8; 1];
            if copy_from_user(strptr + (store.len() - start) as u64, &mut byte).is_err() {
                return Err(EFAULT);
            }
            if byte[0] == 0 {
                break;
            }
            if store.len() >= max_total {
                return Err(E2BIG);
            }
            if store.try_reserve(1).is_err() {
                return Err(ENOMEM);
            }
            store.push(byte[0]);
        }
        if store.try_reserve(1).is_err() || lens.try_reserve(1).is_err() {
            return Err(ENOMEM);
        }
        store.push(0);
        lens.push(store.len() - start);
        i += 1;
    }
    Ok((store, lens))
}

/// 生成 spawn 的 ring3 入口 stub：只做一次 `execve(path,argv,envp)`，
/// 失败则 `_exit(127)`。这样新进程仍以普通用户线程进入，ELF 装载/栈构造
/// 只有 sys_exec 一条实现，不引入 ring0 合成帧。
fn spawn_stub(path_va: u64, argv_va: u64, envp_va: u64, path_nr: u32, exit_nr: u32) -> ([u8; 64], usize) {
    let mut c = [0u8; 64];
    let mut n = 0usize;
    // mov eax, SYS_execve
    c[n] = 0xB8;
    c[n + 1..n + 5].copy_from_slice(&path_nr.to_le_bytes());
    n += 5;
    // mov rdi/rsi/rdx, imm64
    for (op, v) in [(0xBFu8, path_va), (0xBE, argv_va), (0xBA, envp_va)] {
        c[n] = 0x48;
        c[n + 1] = op;
        c[n + 2..n + 10].copy_from_slice(&v.to_le_bytes());
        n += 10;
    }
    // syscall
    c[n] = 0x0F;
    c[n + 1] = 0x05;
    n += 2;
    // mov eax, SYS_exit; mov edi, 127; syscall; hlt
    c[n] = 0xB8;
    c[n + 1..n + 5].copy_from_slice(&exit_nr.to_le_bytes());
    n += 5;
    c[n] = 0xBF;
    c[n + 1..n + 5].copy_from_slice(&127u32.to_le_bytes());
    n += 5;
    c[n] = 0x0F;
    c[n + 1] = 0x05;
    n += 2;
    c[n] = 0xF4;
    n += 1;
    (c, n)
}

/// SYS_SPAWN — 在全新地址空间里创建进程并装载 ELF，返回 pid。
///
/// 语义与 fork+exec 一致（凭据、bundle 策略、stdio 继承、DAC/SUID），但
/// **不克隆调用者的页表**：这是 sysmgr 逐个拉起服务时的主要启动成本。
/// 实现上先建一个只含参数页的临时用户地址空间，把 path/argv/envp 放进去，
/// 然后让新线程在 ring0 调一次 `sys_exec`——ELF 装载/栈构造/凭据/bundle
/// 仍然只有现有那一条实现。
pub(super) fn sys_spawn(path_ptr: u64, argv_ptr: u64, envp_ptr: u64, uid: u32, gid: u32) -> i32 {
    if !crate::security::current().is_root() {
        return EPERM;
    }
    if gid > u16::MAX as u32 {
        return EINVAL;
    }
    let mut pbuf = [0u8; 256];
    if copy_user_str(path_ptr, &mut pbuf).is_err() {
        return EFAULT;
    }
    let path = str_from_buf(&pbuf);
    if path.is_empty() {
        return ENOENT;
    }
    let (mut argv_store, mut argv_len) = match read_user_vec(argv_ptr, usize::MAX, usize::MAX) {
        Ok(v) => v,
        Err(e) => return e,
    };
    if argv_len.is_empty() {
        let program = path.rfind('/').map(|i| &path[i + 1..]).unwrap_or(path);
        if argv_store.try_reserve(program.len() + 1).is_err() || argv_len.try_reserve(1).is_err() {
            return ENOMEM;
        }
        argv_store.extend_from_slice(program.as_bytes());
        argv_store.push(0);
        argv_len.push(program.len() + 1);
    }
    let (env_store, env_len) = if envp_ptr != 0 {
        match read_user_vec(envp_ptr, process::ENV_BYTES, 256) {
            Ok(v) => v,
            Err(e) => return e,
        }
    } else {
        // 与 execve(NULL) 相同：继承父进程环境。
        let pid = sched::current_pid();
        let mut store = alloc::vec::Vec::new();
        let mut lens = alloc::vec::Vec::new();
        let procs = process::table_locked();
        if let Some(p) = procs.iter().find(|p| p.pid == pid) {
            let block = &p.env[..p.env_len as usize];
            let mut i = 0;
            while i < block.len() {
                let end = block[i..]
                    .iter()
                    .position(|&b| b == 0)
                    .map(|p| i + p)
                    .unwrap_or(block.len());
                let n = end - i;
                if n > 0 {
                    if store.try_reserve(n + 1).is_err() {
                        return ENOMEM;
                    }
                    store.extend_from_slice(&block[i..end]);
                    if lens.try_reserve(1).is_err() {
                        return ENOMEM;
                    }
                    store.push(0);
                    lens.push(n + 1);
                }
                i = end + 1;
            }
        }
        (store, lens)
    };
    // x 位检查在 spawn 返回前做一次；真正的 ELF 装载在子进程的 trampoline
    // 里由 sys_exec 做，DAC/SUID/bundle 语义不分叉。
    if let Err(e) = crate::vfs::check_access(path, crate::security::Access::Execute) {
        return if matches!(e, crate::vfs::Errno::ENOENT) { ENOENT } else { EACCES };
    }

    let ppid = sched::current_pid();
    let name = path.rfind('/').map(|i| &path[i + 1..]).unwrap_or(path);
    let parent_priority = current_proc_slot()
        .and_then(|s| process::with_slot(s, |p| p.threads[0].priority))
        .unwrap_or(128);
    let child_pid = match process::spawn(name, ppid) {
        Ok(p) => p,
        Err(_) => return ENOMEM,
    };
    let child_slot = match proc_slot_for_pid(child_pid) {
        Some(s) => s,
        None => {
            let _ = process::discard(child_pid);
            return ENOMEM;
        }
    };
    {
        let mut procs = process::table_locked();
        procs[child_slot].creds.set_identity(uid, gid as u16);
        let c = procs[child_slot].creds;
        crate::percpu::refresh_creds_for(child_pid, c);
        // 环境块落账（后续 /proc、fork 继承）。
        let n = env_store.len().min(process::ENV_BYTES);
        procs[child_slot].env[..n].copy_from_slice(&env_store[..n]);
        procs[child_slot].env_len = n as u32;
    }

    // 临时参数地址空间：只映射放 path/argv/envp 的几页。
    let Some(pd) = vmm::create_user_pd() else {
        let _ = process::discard(child_pid);
        return ENOMEM;
    };
    let payload = path.len()
        + 1
        + argv_store.len()
        + env_store.len()
        + (argv_len.len() + env_len.len() + 2) * 8
        + 64;
    let pages = (payload / 4096 + 1).min(64);
    let arg_top = vmm::USER_MAX.saturating_sub(0x1000);
    let arg_base = arg_top.saturating_sub((pages * 4096) as u64);
    if !vmm::map_user_pages(&pd, arg_base, pages) {
        vmm::free_user_pd(&pd);
        let _ = process::discard(child_pid);
        return ENOMEM;
    }

    let mut sp = arg_top;
    sp -= env_store.len() as u64;
    sp &= !7u64;
    let env_strings_base = sp;
    vmm::write_user(&pd, env_strings_base, &env_store);
    sp -= argv_store.len() as u64;
    sp &= !7u64;
    let strings_base = sp;
    vmm::write_user(&pd, strings_base, &argv_store);

    // envp[]：NULL 结尾 + 字符串地址数组。
    sp -= 8;
    vmm::write_user(&pd, sp, &0u64.to_le_bytes());
    let mut env_off = 0usize;
    for i in (0..env_len.len()).rev() {
        env_off = 0;
        for k in 0..i {
            env_off += env_len[k];
        }
        sp -= 8;
        vmm::write_user(&pd, sp, &(env_strings_base + env_off as u64).to_le_bytes());
    }
    let envp_va = sp;
    // argv[]：NULL 结尾 + 字符串地址数组。
    sp -= 8;
    vmm::write_user(&pd, sp, &0u64.to_le_bytes());
    for i in (0..argv_len.len()).rev() {
        let mut off = 0usize;
        for k in 0..i {
            off += argv_len[k];
        }
        sp -= 8;
        vmm::write_user(&pd, sp, &(strings_base + off as u64).to_le_bytes());
    }
    let argv_va = sp;
    // path 字符串。
    sp -= path.len() as u64 + 1;
    sp &= !7u64;
    let path_va = sp;
    {
        let mut pb = alloc::vec::Vec::with_capacity(path.len() + 1);
        pb.extend_from_slice(path.as_bytes());
        pb.push(0);
        vmm::write_user(&pd, path_va, &pb);
    }

    // ring3 入口 stub（可执行页）：只做一次 execve，失败 _exit(127)。
    let code_va = arg_base - 0x1000;
    if !vmm::map_user_pages(&pd, code_va, 1) {
        vmm::free_user_pd(&pd);
        let _ = process::discard(child_pid);
        return ENOMEM;
    }
    let (code, code_len) = spawn_stub(
        path_va,
        argv_va,
        envp_va,
        abi::SYS_EXECVE,
        abi::SYS_EXIT,
    );
    vmm::write_user(&pd, code_va, &code[..code_len]);
    if !vmm::protect_user_pages(&pd, code_va, 1, false, true) {
        vmm::free_user_pd(&pd);
        let _ = process::discard(child_pid);
        return ENOMEM;
    }

    // 内核栈 + 用户入口帧（普通 ring3 帧，走统一 KPTI 出口）。
    let kstack_phys = match pmm::kstack_alloc() {
        Some(p) => p,
        None => {
            vmm::free_user_pd(&pd);
            let _ = process::discard(child_pid);
            return ENOMEM;
        }
    };
    pmm::kstack_mark(kstack_phys, process::KSTACK_FRAMES);
    pmm::kstack_guard_init(kstack_phys);
    let kstack_top = vmm::phys_win(kstack_phys) as u64
        + (process::KSTACK_FRAMES as u64) * crate::pmm::PAGE_SIZE as u64;
    let frame_rsp = kstack_top - core::mem::size_of::<TrapFrame>() as u64;
    unsafe {
        let fr = frame_rsp as *mut TrapFrame;
        core::ptr::write_bytes(fr, 0, 1);
        (*fr).rip = code_va;
        (*fr).cs = gdt::USER_CODE_SEL as u64;
        (*fr).ss = gdt::USER_DATA_SEL as u64;
        (*fr).rflags = 0x202;
        (*fr).rsp = arg_top - 0x100;
    }
    let mut vruntime = 0u64;
    {
        let mut procs = process::table_locked();
        procs[child_slot].page_dir = pd;
        let t = &mut procs[child_slot].threads[0];
        t.kernel_stack_top = kstack_top;
        t.kernel_stack_phys = kstack_phys;
        t.kstack_rsp = frame_rsp;
        t.priority = parent_priority;
        t.user_fs_base = 0;
        t.state = process::ThreadState::Runnable;
        vruntime = t.vruntime;
    }
    crate::sched::rq_enqueue(child_pid, 0, parent_priority, vruntime);
    child_pid as i32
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
            
            if copy_to_user(stat_ptr, &status.to_le_bytes()).is_err() {
                return EFAULT;
            }
        }
        return stopped_pid as i32;
    }
    let wuntraced = options & 2 != 0;
    let (found_child, zombie, stopped, parked) = {
        let mut procs = process::table_locked();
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
        // 没有任何可报告的子进程 → 在**同一把锁内**把当前线程置 Blocked。
        //
        // 这是 waitpid 丢唤醒的关键:原实现先释放进程表锁、之后才在
        // yield_current 里变 Blocked;而 exit() 是在锁内只收集 Blocked 的
        // 父线程。父进程若正好处在这段窗口(仍是 Running),唤醒就被丢掉,
        // 随后永远睡下去 —— 表现为子进程跑完、shell 再也不出提示符。
        // 在锁内置 Blocked 后,exit() 要么看到我们已 Blocked(会唤醒),
        // 要么它先跑完(我们随后在锁内就会看到僵尸)。
        let mut parked = false;
        if found_child && zombie.is_none() && stopped.is_none() && !wnohang {
            let cur_tid = sched::current_tid();
            if let Some(p) = procs.iter_mut().find(|p| p.pid == cur_pid) {
                if let Some(t) = p.threads.iter_mut().find(|t| t.tid == cur_tid) {
                    // **无条件** park（0005 §12.80）：此前只在 state==Running
                    // 时 park，否则留给下面的 sleep_until_deadline_restart
                    // 在**锁外**置 Blocked。那一小段窗口里 exit() 已经跑完
                    // （它看到我们还是 Running，唤醒列表为空），我们就只能
                    // 指望 20 ms 兜底——而 isolation 的现场正是这条兜底没把
                    // sh 带回来（Sched 1 reason=3 的陈旧条目之后永久静默）。
                    // 扫描与 park 在**同一次持表**内，exit() 不可能插进来；
                    // 无条件置 Blocked 等于把窗口彻底关掉。
                    t.state = process::ThreadState::Blocked;
                    // **必须清 owner**（0005 §12.74）：锁内 park 后若 owner
                    // 还指着本核，之后任何 `wake_thread` 入队都会被激活路径
                    // 的"双认领防护"拒绝 → 该线程永远醒不来。现场：sh 在
                    // 等待子进程时快照为 `st=Blocked own=cpu0
                    // sleep_left=0 kind=0`，10 s 不变，提示符再也不回。
                    crate::sched::clear_owner(t, cur_pid, 11);
                    // 标记等待类型，dump 里能直接认出来（3 = waitpid park）。
                    t.ipc_wait_kind = 3;
                    t.ipc_wait_id = 0;
                    parked = true;
                }
            }
        }
        (found_child, zombie, stopped, parked)
    };

    if let Some((child_pid, exit_code)) = zombie {
        let _ = process::reap(child_pid);
        // 拿到真实结果：撤销"用户态重放"意图（§12.70/§12.71）。等待期间
        // `block_and_restart_syscall` 已把 RIP 回退过；若不清，用户态会拿
        // pid 当 syscall 号再执行一次 `syscall`（现场：isotest 被 #PF 杀掉
        // 后 shell 永远不回提示符）。
        crate::syscall::cancel_syscall_replay();
        if stat_ptr != 0 {
            let status = ((exit_code as u32) & 0xff) << 8;
            
            if copy_to_user(stat_ptr, &status.to_le_bytes()).is_err() {
                return EFAULT;
            }
        }
        return child_pid as i32;
    }

    if let Some((child_pid, stop_sig)) = stopped {
    // WUNTRACED：报告 stop 状态的子进程。
        if stat_ptr != 0 {
            let status = ((stop_sig as u32) << 8) | 0x7f;
            
            if copy_to_user(stat_ptr, &status.to_le_bytes()).is_err() {
                return EFAULT;
            }
        }
        return child_pid as i32;
    }

    if !found_child {
        crate::syscall::cancel_syscall_replay();
        return ECHILD;
    }
    if wnohang {
        crate::syscall::cancel_syscall_replay();
        return 0;
    }
    // parked=true 表示已在锁内置好 Blocked；即使它被 exit() 抢先唤醒
    // （变成 Runnable 并入队），yield_current 也会因为"不是 Running"而
    // 不重复降级，直接走一次调度 —— 自切换防护会把我们捞回来重试。
    {
        // 取证（§12.80）：waitpid 每次 park 都记一条，配合 Sched 24（唤醒）
        // 就能分辨"根本没醒"与"醒了但扫描看不到僵尸"。
        static NW: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
        if NW.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 32 {
            crate::diag::emit(
                crate::diag::Domain::Sched,
                23,
                parked as u64,
                found_child as u64,
                cur_pid as u64,
            );
        }
    }
    let _ = parked;
    // 兜底定时器（20ms）：唤醒若因任何竞态丢失，最多 20ms 后自己重放一次，
    // 绝不把 shell 永久挂在 waitpid 上（"子进程跑完、提示符再也不出"就是
    // 这个症状；sudo2/bootprobe 在连跑压力下偶发）。
    let dl = crate::time::now_ns().saturating_add(20_000_000);
    super::sys_time::sleep_until_deadline_restart(dl, true)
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
        
        if copy_to_user(buf_ptr + (index * ENTRY_SIZE) as u64, entry).is_err() {
            return EFAULT;
        }
    }
    entries.len() as i32
}
// -----------------------------------------------------------------------
// 700 — slabstat(out)：per-CPU 内核堆杂志的每尺寸类命中/未命中统计
// （0005 §11.3.2）。记录 SLAB_CLASSES×24B：size u64 / hits u64 / misses u64。
// -----------------------------------------------------------------------
pub(super) fn sys_slabstat(out_ptr: u64) -> i32 {
    // 内核堆内部统计属于系统内存管理（0005 §12.93）：非 root 直接拒绝。
    if !crate::security::current().is_root() {
        return EPERM;
    }
    const CLASSES: usize = crate::heap::SLAB_CLASS_COUNT;
    const REC: usize = CLASSES * 24;
    if check_user_ptr(out_ptr, REC as u64).is_err() {
        return EFAULT;
    }
    let st = crate::heap::slab_stats();
    let mut rec = [0u8; REC];
    for c in 0..CLASSES {
        let off = c * 24;
        rec[off..off + 8].copy_from_slice(&(crate::heap::slab_class_size(c) as u64).to_le_bytes());
        rec[off + 8..off + 16].copy_from_slice(&st[c].0.to_le_bytes());
        rec[off + 16..off + 24].copy_from_slice(&st[c].1.to_le_bytes());
    }
    if copy_to_user(out_ptr, &rec).is_err() {
        return EFAULT;
    }
    0
}

// -----------------------------------------------------------------------
// 669 — kstat(out)：内核全局统计快照（Phase P：proc 数据面结构化出口）。
// 40B：mem_total_kb/mem_free_kb/idle_ticks/ctx_switches/uptime_secs。
// -----------------------------------------------------------------------
pub(super) fn sys_kstat(out_ptr: u64) -> i32 {
    if check_user_ptr(out_ptr, 40).is_err() {
        return EFAULT;
    }
    let mut rec = [0u8; 40];
    rec[0..8].copy_from_slice(&(crate::pmm::total_kb() as u64).to_le_bytes());
    rec[8..16].copy_from_slice(&(crate::pmm::free_kb() as u64).to_le_bytes());
    rec[16..24].copy_from_slice(&crate::sched::idle_ticks().to_le_bytes());
    rec[24..32].copy_from_slice(&crate::sched::context_switches().to_le_bytes());
    // uptime：ticks（100Hz）换算秒。
    let secs = crate::time::ticks() / 100;
    rec[32..40].copy_from_slice(&secs.to_le_bytes());
    if copy_to_user(out_ptr, &rec).is_err() {
        return EFAULT;
    }
    0
}

// -----------------------------------------------------------------------
// 889 — proc_info(pid, out)：单进程结构化查询（root-only；sysmgr 服务
// /proc/<pid> 用）。184B：name[32] state u8 pad3 ppid/pgid/sid/tty/
// threads/prio u32×5 cwd[124]（cwd 起点 60，NUL 结尾）。
// -----------------------------------------------------------------------
pub(super) fn sys_proc_info(pid: u32, out_ptr: u64) -> i32 {
    if !crate::security::current().is_root() {
        return EPERM;
    }
    if check_user_ptr(out_ptr, 184).is_err() {
        return EFAULT;
    }
    let rec = {
        let procs = process::table_locked();
        let Some(p) = procs.iter().find(|p| p.pid == pid && p.state != process::ProcState::Free) else {
            return ENOENT;
        };
        let mut rec = [0u8; 184];
        // 存量修复:p.name 是 [u8; PROC_NAME_LEN](16B)——此前按 32 截断,
        // 一旦 name_len > 16 就会越界 panic。
        let n = (p.name_len as usize).min(process::PROC_NAME_LEN);
        rec[..n].copy_from_slice(&p.name[..n]);
        rec[32] = match p.state {
            process::ProcState::Running | process::ProcState::Sleeping => {
                if p.threads.iter().any(|t| matches!(t.state, process::ThreadState::Runnable | process::ThreadState::Running)) { 1 } else { 2 }
            }
            process::ProcState::Exiting => 4,
            process::ProcState::Zombie => 3,
            process::ProcState::Stopped => 5,
            process::ProcState::Free => 0,
        };
        rec[36..40].copy_from_slice(&p.ppid.to_le_bytes());
        rec[40..44].copy_from_slice(&p.pgid.to_le_bytes());
        rec[44..48].copy_from_slice(&p.sid.to_le_bytes());
        rec[48..52].copy_from_slice(&p.tty.to_le_bytes());
        rec[52..56].copy_from_slice(&(p.thread_count() as u32).to_le_bytes());
        // 存量修复:此前用 t.tid == p.pid 找线程——Thread::tid 是线程**槽位号**
        // (与 pid 无关),永远匹配不上,prio 恒为 0。改取主线程槽(0)的优先级。
        let prio = p.threads.first().map(|t| t.priority as u32).unwrap_or(0);
        rec[56..60].copy_from_slice(&prio.to_le_bytes());
        let cwd = p.cwd.as_str();
        // 存量修复:cwd 字段只有 rec[60..184) = 124 字节——此前按 127 截断,
        // 越界 slice 直接 panic(内核 abort)。
        let cn = cwd.len().min(124);
        rec[60..60 + cn].copy_from_slice(&cwd.as_bytes()[..cn]);
        if cn == 124 {
            // 字段被填满:末字节改写为 NUL,保持 abi 约定的「NUL 结尾路径」。
            rec[60 + cn - 1] = 0;
        }
        rec
    };
    if copy_to_user(out_ptr, &rec).is_err() {
        return EFAULT;
    }
    0
}

// -----------------------------------------------------------------------
// 890 — proc_env(pid, out, out_len)：单进程环境块拷贝（root-only）。
// -----------------------------------------------------------------------
/// sysconf(name)：补齐 libc 常用的静态配置项；未知项按 POSIX 返回 -1。
pub(super) fn sys_sysconf(name: i32) -> i64 {
    match name {
        0 => 131072, // _SC_ARG_MAX
        1 => 64,     // _SC_CHILD_MAX
        2 => 100,    // _SC_CLK_TCK
        3 => 32,     // _SC_NGROUPS_MAX
        4 => 4096,   // _SC_OPEN_MAX
        30 => 4096,  // _SC_PAGESIZE
        83 | 84 => crate::smp::online_cpus() as i64, // _SC_NPROCESSORS_CONF/ONLN
        149 => 1,    // _SC_MONOTONIC_CLOCK
        _ => -1,
    }
}

/// set_tid_address(tidptr)：记录并返回当前 TID；libc 用它判断线程是否退出。
/// 退出时清用户指针由线程退栈路径负责（与清 child_tid 共用唯一实现）。
pub(super) fn sys_set_tid_address(ptr: u64) -> i64 {
    let tid = crate::sched::current_tid() as i32;
    if ptr != 0 {
        let _ = copy_to_user(ptr, &tid.to_le_bytes());
    }
    tid as i64
}

pub(super) fn sys_proc_env(pid: u32, out_ptr: u64, out_len: u32) -> i32 {
    if !crate::security::current().is_root() {
        return EPERM;
    }
    let bytes = {
        let procs = process::table_locked();
        let Some(p) = procs.iter().find(|p| p.pid == pid && p.state != process::ProcState::Free) else {
            return ENOENT;
        };
        let n = (p.env_len as usize).min(p.env.len()).min(out_len as usize);
        p.env[..n].to_vec()
    };
    if !bytes.is_empty() && copy_to_user(out_ptr, &bytes).is_err() {
        return EFAULT;
    }
    bytes.len() as i32
}
