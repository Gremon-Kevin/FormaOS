// sys_proc.rs 闂?Process-management syscalls:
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

/// S1: SYS_SCHED_GETSCHEDULER (145) 闂?POSIX sched_getscheduler闂傚倷鐒︾€笛呯矙閹烘挾鈹嶉柧蹇氼潐瀹曟煡鏌熸潏鍓х暠闁绘劕锕弻锝夊箛閻楀牊閿┑鐐茬墢婵妲愰幒鏂哄亾閿濆簼鎲鹃柛搴㈠灦缁?
pub(super) fn sys_sched_getscheduler(tid: u32) -> i32 {
/// 闂備浇宕垫慨鎾敄閸涙潙鐤い鎰╁€愰崑鎾绘偡閹殿噯绱為梺缁樻皑閸嬫挾鈧數鍘ч埢搴ㄥ箣閻欌偓濡?=SCHED_OTHER 1=SCHED_FIFO 2=SCHED_RR闂傚倷鐒︾€笛呯矙閹次诲洭顢橀姀鐘靛姦濡炪倖鍨煎▔鏇犵不?= tid闂? = 闂佽崵鍠愮划搴㈡櫠濡ゅ懎绠伴柛娑橈攻濞呯娀鏌ｅΟ鍏兼毄婵☆偒鍨堕幃褰掑箒閹烘垵唯闂佸搫琚崐婵嬪蓟閵娿儮妲堟慨妤€妫欒倴闂?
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
    crate::idt::serial_hex_line("[D] getparam pid=", crate::sched::current_pid() as u64);
/// S1: SYS_SCHED_GETPARAM (143) 闂?POSIX sched_getparam闂傚倷鐒︾€笛呯矙閹烘柨鏋堢€广儱妫旂换鍡涙煕濠靛嫬鍔ゆ俊顐灦閹綊骞侀幒鎴澪ㄩ梺鍝勮閸婃骞夐幖浣瑰亱闁割偆鍠庣喊宥嗙節閳封偓閸涱厜锝夋倵閻㈤潧甯堕摶锝夋煕濠靛棗顏╃€殿喗顨堢槐?/// 闂傚倷绀侀幉锟犲礉閺嶎厽鍋￠柨鏇炲€搁崹?struct sched_param { sched_priority: i32 }闂傚倷绶氬褍螞閺冨倹宕?= tid闂?=闂佽崵鍠愮划搴㈡櫠濡ゅ懎绠伴柛娑橈攻濞呯娀鏌ｅΟ鑲╁笡闁哄拋鍓欓…鍧楁嚋閻㈢偣鈧帞绱掗埀顒佺箙?= 闂傚倷绀佸﹢閬嶁€﹂崼婢濇椽顢橀姀鐘殿唵闂佽法鍠撴慨纾嬬箽?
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

/// S1: SYS_SCHED_SETSCHEDULER (144) 闂?POSIX sched_setscheduler闂傚倷鐒︾€笛呯矙閹烘挾鈹嶆繛宸憾閺佸﹪鏌￠崶鈺佇ユ俊顐灦閹綊骞侀幒鎴澪ㄩ梺?
/// 闂備浇宕垫慨鎾敄閸涙潙鐤い鎰╁€愰崑鎾绘偡閹殿噯绱為梺?+ 婵犵數鍋炲娆撳触鐎ｎ喗鏅梻浣告啞钃辩紒瀣崌閹偓妞ゅ繐娴傚Σ褰掓⒑闁偛鑻崢鍝ョ磼?= tid闂?=闂佽崵鍠愮划搴㈡櫠濡ゅ懎绠伴柛娑橈攻濞呯娀鏌ｅΟ鑲╁笡闁哄拋鍓欓…鍧楁嚋閻㈢偣鈧帞绱掗埀顒佺箙?= policy闂?/1/2闂傚倷鐒︾€笛呯矙閹次层劑鍩€椤掑倻纾奸弶鍫涘妿鎼?= *sched_param闂?/// RT 缂傚倸鍊风欢锟犲磻閸屾粍顫曟い鏃傚亾椤洘鎱ㄥΔ濠冪€糉O/RR闂傚倷鐒︾€笛呯矙閹次诲洭骞庢慨鎰ㄥ亾閸涘瓨鏅濋柍褜鍓氶弲銉╂⒑缁嬫寧婀伴柣鐔濆洤绐楁慨妞诲亾闁哄本绋栫粻娑㈠箻鐠鸿　鍙″┑掳鍊楁慨鏉懨洪銏犵闁告劦鍠楃€电姴顭跨捄渚創闁告凹鍋婇弻锝嗘償閳╁啳纭€闂佺顑囬崑娑⑩€旈崘顔肩＜婵犲﹤瀚▓?224..=255闂傚倷鐒︾€笛呯矙閹存繍鐒介柟顓熺煘s/CONCURRENCY.md闂傚倷鐒︾€笛呯矙閹次层劑鍩€椤掑倻纾?
pub(super) fn sys_sched_setscheduler(tid: u32, policy: u32, param: u64) -> i32 {
/// SCHED_OTHER 闂傚倷鑳堕…鍫㈡崲鐎ｎ€㈠綊宕堕澶嬫櫓?0..=255闂傚倷绶氬褍螞閺冨倻绱︾紒鍗炴敵nable 缂傚倸鍊烽悞锕€鐣峰Ο琛℃灃闁哄洢鍨归悡婵嗏攽閸屾碍鍟為柣鎾冲€婚埀顒€绠嶉崕閬嶅箠鎼粹槅鍤曢柟鎯板Г閳锋帡鏌涢幇鍏哥盎闁哄绉撮埞鎴︽倷閸欏鏋犻悗娈垮櫘閸撶喎顕ｉ崜浣瑰磯闁靛闄勫▓褏绱撻崒娆戝妽闁哄被鍔戦、鏍川椤撶姵娈奸梺绯曞墲缁嬫帡宕戦妸鈺傜厽闁哄倹瀵ч崯鐐寸箾閸涱厾绠婚柡?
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
    crate::idt::serial_hex_line("[D] tls-reg pid=", crate::sched::current_pid() as u64);
    crate::idt::serial_hex_line("[D] tls-reg id=", id);
    crate::idt::serial_hex_line("[D] tls-reg fs/mem=", filesz | (memsz << 32));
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
    // P3: 闂傚倷绀侀幖顐﹀磹鐟欏嫮鐝堕柛鈩冪☉閸氬綊骞栨潏鍓ф偧闁活厽鐟╅幃妤呮晲鎼粹€愁潽闂佺硶鏅滈惄顖炲蓟閻斿吋顥堟繛鎴炵煯閾忓海绱撻崒姘毙㈡い鎴濐槸閻ｅ嘲顭ㄩ崘鎯ф倯闂佹悶鍎滈崟顓熺€紓鍌氬€风粈渚€顢栭崨鎼晞闁搞儜鈧弸鏃堟煙鏉堝墽鐣遍柡鍕╁劦瀵爼鎮欓弶鎴闂佸摜濮甸敃銏ゅ蓟濞戞粎鐤€闁规崘娉涢埅杈ㄤ繆閵堝洤孝婵炲樊鍙冨顐㈩吋婢跺﹥宓嶅銈傛櫆濡?婵犵數鍋熼ˉ鎰板磻閹邦厽鍙忛柣銏㈩焾缁犱即姊洪鈧粔鐢稿疾椤掆偓椤法鎹勯搹鐟邦暤闂佺顑嗛幑鍥х暦閹烘埈娼╂い鎾偓铏創闂佽崵鍠愮划搴㈡櫠濡ゅ懎绠伴柛娑橈攻濞呯娀鏌ｅΟ鍏兼毄婵☆偒鍨堕幃褰掑箒閹烘垵唯闂佸搫琚崐婵嬪蓟濞戞ǚ鏋庨柟顖滄焿閸嬫劙骞?
    let parent_prio = {
    // 闂傚倷绀侀幉锟犳偡椤栫偛鍨傞柟宄拌娴滅懓顭块懜闈涘缁炬儳缍婇弻锝夊籍閸屾艾濡洪梺鍝勬缁绘﹢寮诲☉銏犵鐎规洖娉﹂姀銈嗙厱婵☆垵宕甸妴鎺楁煙妞嬪骸啸闁归濞€楠炴捇骞掗弮鈧崑褔姊绘担鐟邦嚋缂佸鍨块幆宀勫磼濞戞﹩鍤ら梺鍐叉惈閹冲海绮堥崒婧惧亾楠炲灝鍔氶悗姘煎櫍閹兘濮€閵堝棛鍘卞┑顔斤供閸撴岸骞戦敐澶嬬厽闁靛繈鍨荤敮娑氱磼鐠囧弶鍤囨い銏℃礋婵偓闁绘灏欓鍫ユ⒒娴ｄ警鐒鹃柨鏇畵瀹曚即骞樼拠鍙夌€梺闈涚墕椤︻垳绮堥崘顔界厾缁炬澘宕晶鎵偓瑙勬礃閸旀瑩寮?
        let cur_tid = crate::sched::current_tid();
        proc.threads
            .iter()
            .find(|t| t.tid == cur_tid)
            .map(|t| t.priority)
            .unwrap_or(128)
    };
    let parent_affinity = {
    // P6: clone 闂傚倷绀侀幉锟犲垂閻撳簶鏋嶉柨婵嗘噳閺嬫棃鏌熺€电啸婵☆偒鍨堕幃褰掑箒閹烘垵唯闂佸搫琚崐妤冩閹惧瓨濯撮柛顐ｇ箓椤忊晜銇勯妷褍浠遍柡宀嬬秮瀵€燁槻妞わ絾濞婇弻娑㈠Χ閸涱喗宕崇紓?CPU 婵犵數鍋涢悺銊у垝瀹ュ牄浜归柛鎰靛枛缁狀垰霉閻撳海鎽犻柡鍜佸墴閺屾盯鏁傜紒姗嗏偓婵籌X 闂備浇宕垫慨鏉懨归崒鐐插偍闁惧繐婀辨稉宥夋煟閺傚灝鎮戦柡鍜佸墯閹便劌螣閸濆嫯鍩炲┑鐐茬墢婵妲愰幒鏂哄亾閿濆簼鎲鹃柛搴㈠灴閺岀喓鈧數顭堥崢瀛橆殽閻愯尙效鐎规洖缍婇、娆撴嚃閳衡偓閻㈠鏌ｆ惔锝呬化闁稿﹥绻勭槐鎾愁潩鐠鸿櫣鍔﹀銈嗗坊閸嬫捇鏌熼柨瀣仼婵″弶鍔曢～婵堟崉娴?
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
    // P3: clone 闂傚倷绀侀幉锟犲垂閻撳簶鏋嶉柨婵嗘噳閺嬫棃鏌熺€电啸婵☆偒鍨堕幃褰掑箒閹烘垵唯闂佸搫琚崐婵嗩嚕閸洖鐓涢柛灞惧濡插牓姊洪崨濠勬噧婵☆偅绋掔粋宥夊川婵犲啰绉堕梺瀹犳〃缁€浣哄閸ф鈷掗柛灞捐壘閺嗙喖鏌涢悩鏌ュ弰鐎规洖缍婇、鏃堝醇閻斿憡鐝梻? 闂傚倸鍊风欢锟犲礈濮樿翰鈧啴宕卞▎鎰垫綗闂佽法鍠撴慨鐢稿磹閻戣姤鐓熺憸宥夊箺濠婂懐鐜绘慨濠庢珷awn_thread 闂佽娴烽幊鎾诲箟闄囬妵鎰板礃椤旇偐鐓戦梺绯曞墲缁嬫帡鍩涢幘缁樼厽闁哄洨鍋涢埀顒冨吹缁?
    crate::sched::rq_enqueue(pid, thread.tid, parent_prio, thread.vruntime);
    // sys_clone 闂傚倷鑳堕崕鐢稿疾濠婂喚鐒芥繛鍡樺灩绾句粙鏌熼幆褍顣虫俊顐灦閹綊骞侀幒鎴澪ㄩ梺鍝勮閸婃洟鍩ユ径鎰睄闁稿本纰嶉悗鑽ょ磽娴ｅ搫鍔﹂柛瀣尰娣囧﹪鎮欓鍕ㄥ亾濞戙埄鏁嬬憸鏂跨暦閿濆骞㈡繛鎴炵憿閹糕偓闂備胶绮ú鏍磹閼姐倗鐭嗗鑸靛姈閻撴洘鎱ㄥΟ鍝勨挃闁伙綁浜堕弻娑⑩€﹂幋婵堜哗濡炪値鍋呯换鍌烇綖閵忕姷鏆嗛柍褜鍓涚划濠氭偂鎼存ɑ顫嶉梺瑙勫劤绾绢厼鐨紓鍌欐祰妞村憡绔熼崱娑樼畺妞ゆ洍鍋撴い銏℃礋婵＄柉顦虫い鏂跨Ч閺岀喖鎳濋悧鍫濇锭闁荤姳绶ょ徊鍨ｉ幇顒夋僵閻犺桨缍?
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
        // P4.5 婵犵數鍎戠徊钘壝归崒鐐茬獥闁哄稁鍘旈崶顒€钃熼柕澶涢檮濞呮牕鈹戦鐣岀畼闁搞劌顩眃 + map 闂傚倸顭崑鍕洪妶澶婄疇婵せ鍋撳┑锛勵棎缁犳稑鈽夊Ο璇茬ザ闂備線娼ч…鍫ュ磿閺屻儱纾归柛妤冨亹濡插牓鏌熺紒銏犵仩濞存粎鍋撶换娑㈠箣閻愬瓨鍎庢繛瀛樼矤娴滎亝淇婄€涙ê绶為悘鐐村劤娴犳帡姊洪棃娴ュ牓寮插鍫濇瀬婵﹩鍘剧粻楣冩煕椤愮姴鍔滄繛鎳峰洦鐓曢柣鎰▕閸ょ喖鏌嶈閸撴盯骞婇幘璇插珘妞ゆ帒瀚崹鍌涙叏濡寧纭炬潻婵嬫⒑缁嬫寧婀伴柤褰掔畺閹鎳￠妶鍌氫壕婵炲牆鐏濋弸鎾绘煕鐎ｎ偅宕岄柡宀€鍠庨悾锟犳偋閸繀娣梻浣姐€€閸嬫捇鏌ㄥ┑鍡╂Ц缂侇偄绉归幃瑙勬媴閸涘﹨纭€缂備讲鍋?
        // 濠德板€楁慨鐑藉磻閻樻祴鏋栨繛鎴炲殠娴?spawn 闂傚倷鐒﹂惇褰掑礉瀹€鈧埀顒佸嚬娴滅偤骞冮鑺ョ秶闁靛ě鈧弸鏍ь渻閵堝懐绠版俊顐ｎ殔閳绘捇鎮╅悽鐢碉紲闁诲函缍嗘禍鍫曞磿鎼达絿纾奸柛娆惷畵鍡欌偓瑙勬礈閸忔ɑ淇婇幖浣肝ㄦい鏂垮悑椤斿繘姊?map 婵犵數鍋為崹鍫曞蓟閵娾晩鏁勯柛娑卞枟濞呯娀鏌ｅΟ娆惧殭闁藉啰鍠栭弻鏇熷緞閸繂濮庨梺缁樻尭閸婂潡寮诲☉姗嗘僵妞ゆ巻鍋撴い銊︾懅缁辨帡寮捄銊︽喖缂備礁顑呴ˇ鐢搞€侀弮鍫濆耿闊洦姊瑰▍鍫ユ⒒閸屾艾鈧悂宕愮涵鍛汗闁告劦浜欓悞濠冦亜閺嶎偄浠х€规挷绶氶幃褰掓惞閻熸澘濡洪梺绋匡攻椤ㄥ﹪寮?        // map 闂傚倷绀侀幉锛勬暜濡や胶鐝堕柛鈩冾樅鐟欏嫬绶為柟閭﹀墲琚濋柣搴″帨閸嬫捇鏌涢幇銊︽珖鐟滄澘瀚板楦裤亹閹烘繃顥栭梺鍝ュТ妤犳悂鏁冮姀銈呯妞ゆ柨銈搁弫婊堟⒑?闂?婵犵數鍋為崹鍫曞箰閸洖纾规俊銈呮噹閸氬綊骞栨潏鍓ф偧闁?TLS(fs_base) 闂傚倷鑳堕崕鐢稿疾濠靛鈧箓宕奸妷銉х暫闂佺懓澧界划顖炲疾椤掑嫭鍊甸柛锔诲幘閸撶报 闂?CURRENT
        let base = vmm::with_user_page_tables(|| {
        // TLS 濠电姷鏁搁崑娑㈡偋閸℃侗鏁勯柛銉墮濮规煡鏌?闂?"current thread handle already set" abort闂?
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
    // 闂備礁鎼ˇ顐﹀疾濠婂懐鐭欓柟鎹愵嚙閻撴繂鈹戦崒姘暈闁绘帒顭烽弻宥堫檨闁告挾鍠庨悾宄扳枎閹炬潙浠忛柣搴ㄦ涧閹芥粓鎮伴妷鈺傗拺闁绘挸瀵掑▓鐘裁瑰鍕煁闁逛究鍔戦崺鈩冩媴閸欏浜欓梻渚€娼ц墝闁哄懏绮撳顐㈩潨閳ь剟骞冭ぐ鎺戠倞闁靛鍎辨慨銈囩磽娴ｈ櫣甯涙い顓炴川閸掓帒鈻庨幋鏂夸壕闁挎繂楠告禍婵嬫煛閸℃澧﹂柡灞剧洴楠炲洭顢楅崒婊€绱樻繝鐢靛仜閻楀﹪宕归崸妤€绠栧ù鐘差儏鎯熼梺鎸庢磵閸嬫捇鏌ｉ幘瀛樼闁哄瞼鍠栭、鏍崉閵娧呭床闂備礁纾幊鎾剁矓閻熸壆鏆︽繝闈涱儏鎯熼柨婊勬そ椤㈡洟鏁愰崱妤娾偓鎾绘倵楠炲灝鍔氱紒缁樺笧缁牓宕熼姘遍獓闂佸啿鎼崐濠氬Υ閹烘鐓冮柤濮愬€曠敮鍫曟煟閿濆洤鍘撮柛鈺嬬節瀹曟帒顭ㄩ崨顕呭殜闂傚倷绀侀幖顐﹀疮閹惰棄鏄ラ柡宥庣仜濞戙垹围闁告侗浜濋悘?    // 闂傚倷鑳堕崢褔銆冩惔銏㈩洸闁挎繂顦埀?unregister闂傚倷鐒︾€笛呯矙閹达箑瀚夋い鎺戝閺佸棙绻濋棃娑欐悙缂佸墎鍋ら弻娑㈠即閵娿儰绨诲Δ鐘靛仦閸ㄥ潡鐛弽顐熷亾濞戞鎴犵矆閸愵亞纾奸柡鍌涱儥閻撳ジ鏌熼鑲╁煟鐎规洟浜堕、姗€鎮╁▓鎸幮ラ梻鍌氬€搁崐鎼佸疮椤愩埄鍤曢柟顖滃缂嶅秴鈹戦悙鑸靛涧缂佽尙鏅划鏃堟偨閸偄鍘归梺缁樏Ο濠囨偂閸洜鍙撻柛銉ｅ妽瀹曞嫰鎮楀顓犳噭妞ゃ劊鍎甸幃娆撳级閹搭厼娈濋梻?Removed 婵犵數鍋涢悺銊у垝瀹€鍕垫晞闁告洦鍋€閺嬪酣鏌曡箛瀣偓鏍疾椤掆偓椤法鎹勯搹鐟邦暤闂?
    let ppid = process::table_locked()[slot].ppid;
    let _ = process::exit(pid, code);
    // 闂傚倷绶氬濠氭⒔閸曨偒鐔嗘俊顖欒閻掍粙鏌涢幇鍏哥敖闁活厽纰嶇换娑橆啅椤旇崵鍑归梺鎸庣〒閸犳捇鍩€椤掑倹鍤€闁硅绻濋幃锟犳晸閻樻煡妫烽梺鍦檸閸犳牜绱掗埡鍛厵闁诡垎鍕缂備焦鍔栭〃濠囧蓟閿熺姴纾兼慨姗嗗幘閻撴垵鈹?MAP_SHARED 闂備焦鐪归崺鍕垂鎼淬劌骞㈡俊銈咃梗閹寸兘姊绘担鍛婂暈闁荤噥鍨辩粋宥咁煥閸曨剚鐝烽柣鐘充航閸斿海澹曟禒瀣厵闁诡垎鍜冪礊闂佸湱鏅慨鐑藉焵椤掍緡鍟忛柛鐘愁殔鐓ゆ繝濠傜墕閺嬩線鏌曢崼婵愭Ч闁哄拋鍓熼幃姗€鎮欓懜娈挎闂佸搫鎳忛幃鍌炲蓟濞戙垹唯鐟滃秵绂掕閵囧嫰濡烽妷锔绘＆闂佽鍨扮€氼剝鐏掔紓渚囧灡濞叉牗绂?    // 闂傚倷鐒︾€笛呯矙閹达附鍋嬮煫鍥ㄦ惄閸熷懘寮堕崼娑樺Ω濞存粍绮撻弻娑滅疀閹惧瓨鍠愰梺鑽ゅ枑閸旀洟鍩ユ径鎰闁归绀侀崜閬嶆⒑閸濆嫷鍎忛柛鐕佸灣缁瑦寰勬繝搴℃倯闂佸壊鍋呯换鍌炵嵁?IO闂傚倷鐒︾€笛呯矙閹达箑瀚夋い鎺戝閻ら箖鏌ｅΟ娆惧殭缂佺姳鍗抽弻娑氫沪閸撗屾殹闂傚鍓﹂崜姘跺箞閵娿儮鏀介柛鏇ㄥ亐閸嬫挸鈽夊顓炲簥濠碘槅鍨甸崑鎰版儗濞嗘挻鍊甸柨婵嗗€瑰▍鍥煟閻旂濮囬柍钘夘樀楠炴﹢骞囨担绋垮闂備礁鎼鍛村疮鐎涙ü绻嗛柟缁㈠枛绾惧ジ鏌ㄩ弬鍨挃妞?
    super::sys_mm::shared_file_cache_writeback_scan();
    // Fallback: if process::exit's wake_list was empty (parent thread not
    // Blocked at that instant), still make any now-Blocked parent thread
    // runnable 闂?via wake_thread, which enqueues onto its last_cpu and sends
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
    // P3: 继承父进程优先级；记录子线程 vruntime 以便重新入队。
        let mut procs = process::table_locked();
        procs[child_slot].threads[0].priority = parent_priority;
        child_vruntime = procs[child_slot].threads[0].vruntime;
    }
    // 闂備礁鎼ˇ顐﹀疾濠婂牊鏅梺姹囧焺閸ㄥジ宕戞繝鍌ゅ殨濞村吋娼欐儫闂佹寧姊婚弲顐ャ亹閸曨垱鈷?/9 22:xx闂傚倷鐒︾€笛呯矙閹次诲洭骞庢慨鎰ㄥ亾娓氣偓楠炲鎮欑喊妯荤亙闂備胶绮懝楣冾敋椤撶姷鐜绘俊銈呮噺閻撴洟鐓崶銊﹀暗濠⒀佸灪缁傚秴鈽夐姀鈾€鎷?spawn 闂傚倷鐒﹂惇褰掑礉瀹€鈧埀顒佸嚬閸撶喎鐣烽敐澶婂耿婵炴垶鐟㈤幐鈧梻浣虹帛濞叉牠宕愰懡銈囩焼濠㈣埖鍔栭悡鏇㈡煙闁箑澧伴弽锟犳煟鎼达紕浠涚紒顔芥尭椤曪綁顢楁笟濠勭煑婵炶揪绲介幖顐﹀几閻樼粯鈷戠紒瀣硶缁犱即鏌ｅΔ鈧换鎴︺€?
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
        // fork 缂傚倸鍊搁崐椋庣礊閳ь剟鏌涢弴銊ヤ航婵?VMA 闂傚倷绀侀幉锟犳偋濡も偓椤啴鎸婃竟鈺傜洴瀹曠螖娴ｈ鐝梻浣稿閸嬩線宕曢鐐茬劦妞ゆ巻鍋撴い锕備憾楠炲啯瀵奸弶鎳斥晠鏌曟径鍫濆姎缂傚秵鍨剁换娑氣偓娑欘焽閻倝鏌涚€ｎ亜顏?婵犵數鍎戠徊钘壝洪敂鐐床闁告洦鍨板Ч鏌ユ煃瑜滈崜鐔煎蓟濞戙垹鍐€妞ゆ劑鍨规俊娲煟?COW/闂傚倷娴囬鏍垂閾忣偅娅犳俊銈呮噹閻掑灚銇勯幋顓炲婵☆偒鍙冨畷鐢稿棘鎼存挻顫嶉梺鍝勫€归娆徫熼埀顒€鈹戦悙鑼闁搞劏妫勯悾鐑芥倻閽樺楠囬梺鍦焾濞撮绮婃搴ｇ＝濞达絽鎲″﹢鐗堜繆閻愯埖顥夐摶鐐烘煙缁嬪潡顎楃紒鍓佸仧閳ь剙绠嶉崕閬嶅箠鎼淬劍鍋傞柟杈鹃檮閻撱儲绻涢幋鐑囦緵婵℃彃鐖奸弻?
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
    // POSIX fork 闂備浇宕垫慨鏉懨归崒鐐插偍闁惧繐婀辨稉宥夋煟閺傚灝鎮戦柡鍜佸墯閹便劌顫滈崱妤€顫梺纭呮缁夌懓顕ｉ崼鏇炵厸闁稿本鍤庨埀顒佸浮閺屽秹寮拌箛鎾叉睏缂備浇椴哥敮鐔妓囬崘宸唵閻熸瑥瀚幊鍥煙椤斿搫鍔︽鐐叉楠炲秹顢欑紒銏犳櫔缂傚倸鍊风粈渚€顢栭崨鎼晞闁告洦鍘搁崑鎾绘濞戞氨浼囬梺姹囧労娴滅偤骞戦崟顖毼╅柕蹇ョ磿閸橀箖姊?TLS闂傚倷鐒︾€笛呯矙閹存繐鑰挎俊妤冪BASE闂傚倷鐒︾€笛呯矙閹次诲洭顢橀姀鐘靛姦濡炪倖宸婚崑鎾绘煕婵犲偆鐓肩€殿噮鍋婃俊鑸靛緞婵犲嫷鍚呴梻鍌欑閻忔繈顢栭崒鐐茬；?    // dynlinker 闂傚倸鍊风欢锟犲磻閸涱喚鈹嶉柧蹇氼潐瀹?wrfsbase 闂傚倷绀佸﹢閬嶁€﹂崼婢濇椽鏁愭径濠勵唴闂侀潧鐗嗛ˇ浼村磿鎼淬劍鍊垫繛鎴烆仾椤忓懎绶炵€广儱顦伴崑锝吤归敐鍥剁劸闁抽攱妫冮弻?FS_BASE闂傚倷鐒︾€笛呯矙閹达附鍤愭い鏍仜閼稿綊鏌熺紒銏犳灈闁告劏鍋撴繝娈垮枟缁诲倿鎯岄崼銉ヨ埞闁告挷鐒﹂崰鎰版煟濡も偓閻楀﹦绮堥崼鐔虹?user_fs_base
    // 闂傚倷绀侀幉锟犳偡椤栫偛鍨傞柣銏㈩焾缁€鍌涗繆椤栨繂鍚规い鈺咁棑閳ь剙绠嶉崕鍗炍涘▎鎴犳噮 0闂傚倷鐒︾€笛呯矙閹达附鍋嬮柛娑卞灠閸ㄦ繈鏌ｅΟ娆惧殭閻庢艾顦伴妵鍕疀閹炬剚浠鹃梺绋匡龚妞存悂骞堥妸銉㈡斀闁告洦鍋勬慨椋庣磽娴ｄ粙鍝虹€光偓閹间礁鏋佺€广儱鎳夊Σ鍫熺箾閸℃◤顏呬繆娴煎瓨鈷戦柛婵嗗閺嗐垺绻涙径瀣€掗柟骞垮灲閸┾偓妞ゆ巻鍋撴い顏勫暣婵″爼宕奸銏℃毌缂?CPU 闂佽崵鍠愮划搴㈡櫠濡ゅ懎绠伴柛娑橈攻濞?FS_BASE闂傚倷鐒︾€笛呯矙閹存繍鐔嗗☉鏂烘殨sr闂傚倷鐒︾€笛呯矙閹达附鍋╃紒銊ュ祼k
    // syscall 濠电姵顔栭崰妤冩崲閹邦喚绀婇柍褜鍓涚槐鎺旀嫚閼碱儷銈夋煙椤旇棄顥嬪ù鐙呯畵閹崇偤濡烽妸銉﹀創闂傚倷鑳剁划顖炴偋濡ゅ懎纾块柤娴嬫櫆瀹曞弶淇婇婵嗕汗闁活厽鐟╅幃妤呮晲閸屾稒鐝栭梺鑽ゅ枑閸旀洟鍩ユ径鎰闁归绀侀崜閬嶆⒑閸濆嫷鍎忛柛鐔告尦瀵偄顓奸崨顖涙畷闂佸憡鍔栭崕鍐测枔濞差亝鈷戦柛娑橈工缁楁碍绻濋姀鈭额亪鎮鹃悽绋垮耿婵炴垶鐟ユ禍顖炴⒑鐠団€崇仭濠㈢懓妫涚划濠氭嚒閵堝洨锛滈柣搴秵娴滃爼宕曢幋鐐电闁割偆鍠庨悘鈺呮煃瑜滈崜娆忥耿闁秴纾婚柕鍫濇媼閻庤埖銇勯弽顐粶缁炬儳婀遍惀顏堫敇閵忊晜顥栫紓浣插亾闁糕剝鐟х壕钘壝归敐鍛閻庢凹鍓熻棢闁绘劗鍎ら悡銉︾箾閹寸儐鐒鹃悗姘嵆閺岀喖顢涘▎鎴犵崲閻庤娲橀懝楣冨煝鎼淬倗鐤€闁哄洨鍠愰崯銏ゆ⒑閸濆嫷妲撮柡鍛矌缁瑩骞樼拠鑼幒?
    let parent_fs = unsafe { crate::percpu::rdmsr(crate::percpu::IA32_FS_BASE) };
    // FS_BASE=0 闂?濠电姷鏁告慨鐑姐€傛禒瀣；闁规儳顕粻楣冩煠婵傚壊鏉洪柛銈嗙懇閺岀喖顢欑粵瀣暦缂備礁顑呴ˇ鐢稿春閳ь剚銇勯幒鎴濃偓鎼佸几?TLS 闂?#PF 闂?SIGSEGV 闂?exit 闂?闂傚倷绀侀幗婊堝磻閹达箑纾规繝闈涱儏閻ゎ噣鎮楅敐搴℃灍闁稿顦甸弻鐔碱敍濞戞﹩妫嗙紓浣哄Ь瀹曠數妲?闂?    // recv 闂傚倸鍊烽悞锕併亹閸愵亞鐭撻柣銏㈩焾濡ê銆掑锝呬壕閻庢鍣崳锝夊箖閳轰胶鏆﹂柛銉ユ閸庣敻寮?闂?闂傚倸鍊搁崐鎼佸疮娴兼潙绐楅幖娣妼閸ㄥ倹銇勮箛鎾搭棤闁活厽宀搁弻锝夊箣閻戝洣绶甸梺鍛婃煟閸庨潧顫忛悜妯虹窞闁告縿鍎抽悺妯肩磽娴ｄ粙鍝洪柣?6 闂備浇顕ф绋匡耿闁秴纾婚柣鎰暩閻牓鏌熺紒銏犳灍闁哄拋鍓氶幈銊ヮ潨閸℃顫梺纭呮缁夌懓顕ｉ崼鏇炵厸闁稿本鍤庨埀顒佸浮閺? 濠电姷鏁告慨鐑姐€傛禒瀣；闁规儳顕粻楣冩煠婵傚壊鏉洪柛銈嗙懇閺岀喖顢欑粵瀣杹閻?[child]闂?    // 缂傚倸鍊烽悞锕傚蓟閵娾晩鏁勯柛娑卞幘閺?pick_next 闂傚倷绀侀幉锟犳偡閿曞倹鍋嬮柡鍥╀紳濞差亜鍐€妞ゆ挾鍠庢禍顖炴⒑鐠団€崇仭濠㈢懓妫涚划濠氭嚒閵堝洨锛?闂傚倷鐒︾€笛呯矙閹次诲洭顢橀姀鐘靛姦?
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
        Ok(l) => l,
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
    // 闂傚倷绶氬濠氭⒔閸曨偒鐔嗘俊顖欒閻掍粙鏌涢幇鍏哥敖闁活厽纰嶇换娑橆啅椤旇崵鍑归梺鎸庣〒閸犳捇鍩€椤掆偓濠€閬嶁€﹂崼婵愬殨闁割偅娲栧Ч鏌ユ煥濠靛棙顥炲┑顖涙尦閺岀喖骞嗚閹界姷绱掗崒姘辩劯闁哄瞼鍠撻幏鐘诲焺閸愵亞鐛х紓鍌欐祰娴滎剙鈻嶆繝鐩?闂傚倸鍊烽悞锕併亹閸愵亞鐭撻悗闈涙憸绾句粙鏌熼幆褜鍤熼柍缁樻閺岋綁骞嬮悙鍡樺灴閹繝鍩€椤掑嫭鈷戞慨鐟版搐婵″ジ鎮楀鐓庡⒋鐎规洖缍婂畷褰掝敃閿濆懎浼庨梺璇插嚱缂嶅棝宕戦崱娑樺瀭濞寸姴顑嗛悡鏇㈡煛瀹ュ啫濡介柕鍥ㄧ箖娣囧﹪顢曢姀鈥充淮闂佽桨绀佺粔鐟扮暦婵傜顫呴柣妯兼暩閻ｅ啿鈹戦敍鍕杭闁稿﹥娲熼幃妯侯潩鐠鸿櫣锛熸繝闈涘€婚…鍫㈢不閹寸姵鍠愮€广儱顦崹鍌炲箹濞ｎ剙濡介柣鎾亾闁诲骸绠嶉崕鍗灻洪敃鍌氭辈闊洦绋掗悡銉︾箾閹寸儑渚涙俊鎻掔埣閺?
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
    // ptrace-stop闂傚倷鐒︾€笛呯矙閹烘埈娼╅柕濞垮剭閻戞ê顕遍柡澶嬪灥閸炪劑姊洪幖鐐插妧闁告侗鍠楅崯銏ゆ⒑閸濆嫷妲撮柡鍛矌缁瑩骞樼拠鑼幒婵犻潧鍊婚…鍫㈠缂佹绡€濠电姴鍊搁弳鐐烘?syscall 闂傚倷鑳堕…鍫㈡崲閸儱纾块弶鍫亖娴滆绻涢幋鐐垫噮闁崇粯妫冮弻锟犲礃閿濆懍澹曟繝鐢靛Л閸嬫挻銇勯幘璺盒ｉ柛瀣墬閵囧嫰骞囬崜浣稿煂閻炴碍宀稿娲川婵犲嫧妲堥梺鎸庢磸閸斿酣骞?闂?缂傚倸鍊烽悞锕傚蓟閵娾晩鏁勯柛娑卞幘閺嗐倝鏌涢埄鍏╂垶绂嶉妶澶嬬厸闁稿本绋戦婊呯磼閳ь剟鍩€?
    if let Some(stopped_pid) = crate::syscall::ptrace_stop_for_wait(wpid) {
    // WIFSTOPPED 闂傚倷鑳剁划顖炩€﹂崼銉ユ槬闁哄稁鍘奸悞鍨亜閹达絾纭剁紒娑樼箳缁辨帗娼忛妸褍鍚箃race 闂傚倷绶氬缁樹繆閸ヮ剙纾块柕鍫濇噳閺嬪秵绻涢崱妯诲鞍闁?wait 闂備浇宕垫慨鏉懨归崒鐐插偍闁惧繐婀辨稉宥夋煟閺傚灝鎮戦柡鍜佸墮椤法鎹勯搹鐟邦暤闂?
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
            // found_child 闂傚倷绀侀幉锟犳偡椤栨稓顩叉繝濠傜墱閺佸銇勯弴妤€浜炬繝纰樷偓鎰佸殶濞寸媴绠撻幐濠冨緞鐏炵晫鍘撻梻?wpid 闂傚倷鐒﹂惇褰掑礉瀹€鈧埀顒佸嚬閸撶喖骞冮崫鍕ㄦ瀻闁归偊鍘哄锕€鈹戦悙鏉戠仸闁糕晛鍟村濠氬Χ婢跺鍘梺绯曞墲椤ㄥ牐鍊撮梻浣圭湽閸婃洖螞濞嗘挸绠柛娑卞弾閸氬鐓崶銊︾闁绘侗娅itpid(闂傚倷鑳堕…鍫㈡崲濡も偓閵嗘帡宕烽鐘殿槸?pid)
            // 闂傚倷绀侀幖顐﹀疮椤栫偛纾块柤娴嬫杹閸嬫挸顫濋妷銉т紕闂?pid 婵犵數鍋為崹鍫曞箰閸濄儳鐭撻柟缁㈠枟閸嬨倝鏌曟繛鐐珔闁?闂佽娴烽幊鎾诲箟闄囬妵鎰板礃椤妞藉浠嬵敇閻愰潧鎽?闂傚倸鍊搁崐鎼佹偋韫囨稑纾绘繛鎴欏灪閸嬨倖绻涢崱妯哄濞存嚎鍊栫换娑㈠箣閻愯尙鍔伴梺鍝勮閸婃繈寮婚妸銉㈡婵☆垰鐏濋顓犵磽娴ｅ搫鍔﹂柛瀣尰娣囧﹪鎮欓鍕ㄥ亾閺嶎灛锝夊箳閺冣偓瀹曟煡鏌熸潏鍓х暠闁?ECHILD 闂傚倷绀侀崥瀣熆濮椻偓閹矂宕掑鑲╁姺濡炪倕绻愮€氬嘲顭囬埡鍛拻闁逞屽墴楠炲洭顢欓悙顒佺槣闂傚倸鍊搁崐鎼佸疮閹剁瓔鏁嬬憸鏃堝Υ?
            if wpid == -1 || p.pid == wpid as u32 {
            // 闂傚倷鐒︾€笛呯矙閹达附鍋嬮柛鈩冪☉缁犳艾銆掑锝呬壕閻?fg 婵犵數鍋為崹鍫曞箰閹绢喖纾婚柟鐐灱濡插牓鏌熼崹顔兼殨缂併劌顭烽弻娑㈠箣椤栨粎鐦堥悗瑙勬礀閻栧ジ骞冨▎鎴斿亾濞戞鎴澬掗崱妯肩閺夊牆澧界粙鑽ょ磼椤旇偐澧㈢紒顕呭弮閹垻绮欏▎鎯ф婵犳鍠楄摫闁告挻宀稿畷?shell 闂傚倷绀侀幉锟犲Φ濞戙垹绀堟繝闈涱儛閺佸棝鏌熺紒銏犳灈闁?block_and_restart闂傚倷鐒︾€笛呯矙閹次诲洭顢橀姀鐘靛姦?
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
    // WUNTRACED闂傚倷鐒︾€笛呯矙閹烘挾鈹嶆繛宸悍缂嶆牠鏌ㄩ弴鐐测偓鍝ュ缂佹绡€濠电姴鍊搁鎾煕閹捐崵鐣洪柡宀嬬秮婵℃悂濡烽妷顔绘偅闂備胶鍎甸崜婵嬫偡閿曗偓椤洨鎷犲ù瀣潔濠殿喗锕徊楣冩偂閻樼粯鈷戦柛娑橈功閹虫劙鏌涢妸褎鏆柨?wait 闂傚倷娴囬妴鈧柛瀣崌閺屾盯顢曢敐鍡欘槰闂佽壈灏欐繛鈧柡灞诲妼閳藉螣閻撳寒鏆紓?reap闂傚倷鐒︾€笛呯矙閹寸偟闄勯柡鍐ㄥ€荤粈濠囨煛閸愶絽浜剧紓浣割儏椤︻垶锝炲┑瀣垫晣闁绘劖澹嗙敮娑㈡⒒娴ｅ憡鍟為悽顖滃枛椤㈡瑩骞囬绛嬫綗濠殿喗顭堝▔娑滅箽?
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
                    // 闂備礁鎼ˇ顐﹀疾濠婂懐鐭欓柟鎹愵嚙閻撴繈鏌ゅù瀣珖婵?ProcState 闂傚倷绀侀幉锟犳偡椤栨稓顩叉繝濠傚枦閼?spawn(2)/exit 闂傚倷绀侀幗婊堝磻閹达箑纾规繝闈涱儏閻ゎ噣鎮楅敐搴℃灍闁稿顦甸弻鐔碱敍濞戞﹩妫嗙紓浣哄Ь瀹曠數妲?1)/exit(4)/
                    if p
                    // zombie(3) 闂傚倷绀侀幖顐﹀疮閹惰棄鏄ラ柡宥庣亹濞差亜閿ゆ俊銈傚亾婵☆偅锕㈤幃浠嬵敍閿濆懏鐏撶紓浣插亾濠㈣埖鍔栭崑锝夋倵閿濆簼绨婚柡鍡樼懇閹鎮烽幍顕嗙礊闂佸湱鎳撶€氫即銆佸☉姗嗘僵閺夊牃鏅濆畵浣糕攽閻愬樊鍤熷┑顔碱嚟閼洪亶鎳栭埡鍐暥婵犮垼娉涢惉鑲╁婵傚憡鍊垫繛鎴烆仾椤忓浂鏆梻鍌欑劍鐎笛呯矙閹烘挾鈹嶆繛宸悍缂嶆牠鏌ㄩ弴鐐测偓鎼佹嚋瑜版帗鐓忛柛顐ｇ箥濡叉悂鏌￠崪浣烽偗闁哄本绋戦～婵嬵敆閳ь剟顢楅姀鈥茬箚婵°倐鍋撻柣妤€锕︾划娆愮節閸パ冪獩濡炪倖鎸鹃崑娑㈡嚀?Running闂?                    // 闂傚倷鐒﹀鎸庣濠婂牜鏁勫璺好″☉銏╂晢闁告洦鍓欐禍鐓庘攽鎺抽崐鎾剁矆娴ｇ懓鍔旈梻鍌欑窔濞佳兾涘Δ鍛剶闁绘挸瀵掗悞鑺ャ亜閺嶎偄浠﹂柛搴㈠灴閺岋絽螣鐠恒劎缈遍梺鍛婏供閸撴瑩鍩?runtime 婵犵數鍋為崹鍫曞箰閸濄儳鐭撻柣銏㈩暯閸嬫挾鎲撮崟顐㈡懙婵犵鍓濆娆擃敇婵傜閱囨い鎰╁灪椤斺偓闂傚倷绀侀幉锛勬暜閸ヮ剙纾归柟鎹愬煐鐎氬鏌ｉ弮鍌氬付缁惧彞绮欓弻娑⑩€﹂幋婵呰埅闂佸憡鏌ｉ崕鐢稿蓟閺囥垹骞㈡俊銈傚亾闁逞屽墮濠€閬嶅焵椤掆偓閻忔氨鍒掓惔銊﹀剦妞ゅ繐妫欏畷澶愭煏婵炲灝鐏柣鎾跺█濮婅櫣绱掑鍡欏姼闂佺硶鏅滈悧鐘诲春閳?                    // 闂備浇顕ф绋匡耿闁秴纾婚柣鎰▕濞撳鏌涘畝鈧崑娑氱不閹惰姤鐓忓┑鐐茬仢閸旀挳鏌涢妶鍐ㄢ偓婵嬪蓟閵娿儮妲堟繛鍡樺焾閺嗏€斥攽閻橆偄浜炬繛鎾村焹閸嬫挾鈧娲╃紞渚€銆佸☉妯锋斀闁割偁鍩勯崥瀣⒑閼姐倕浠︾紒瀣灴閹绺界粙鍨優闁硅壈鎻徊鍧楁儗?=> Running闂傚倷鐒︾€笛呯矙閹达附鍤愭い鏍仜閻鐓崶銊р姇闁抽攱鎹囬幃褰掑炊瑜庨埢鏇㈡煛?=> Sleeping闂?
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
