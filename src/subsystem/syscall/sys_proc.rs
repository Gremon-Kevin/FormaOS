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

/// S1: SYS_SCHED_GETSCHEDULER (145) 闂?POSIX sched_getscheduler闂傚倸鍊烽悞锔锯偓绗涘懐鐭欓柟鐑樻尵閳瑰秹鏌ц箛姘兼綈鐎规洘鐓￠弻鐔告綇閸撗呮殸闂佺粯鍔曢敃顏堝蓟閿濆绠涢柣妤€鐗婇柨顓炩攽閻愯尙澧㈠┑顕€顥撳Σ鎰板箳閺傚搫浜鹃柨婵嗙凹閹查箖鏌涙惔銏犵仸缂?
pub(super) fn sys_sched_getscheduler(tid: u32) -> i32 {
/// 闂傚倷娴囧畷鍨叏閹绢噮鏁勯柛娑欐綑閻ゎ喗銇勯幇鈺佲偓鎰板磻閹剧粯鍋￠柟娈垮櫙缁辩偤姊虹紒妯荤殤闁稿鎸鹃埀顒傛暩閸樠囧煝鎼淬劌绠ｉ柣娆屽亾婵?=SCHED_OTHER 1=SCHED_FIFO 2=SCHED_RR闂傚倸鍊烽悞锔锯偓绗涘懐鐭欓柟娆¤娲、姗€濮€閻橀潧濮︽俊鐐€栭崹鐓庘枖閺囩姷涓?= tid闂? = 闂備浇宕甸崰鎰垝鎼淬垺娅犳俊銈呮噹缁犱即鏌涘☉姗堟敾婵炲懐濞€閺岋絽螣閸忓吋姣勫┑鈽嗗亽閸ㄥ爼骞冭ぐ鎺戠畳闁圭儤鍨靛敮闂備礁鎼悮顐﹀磹濠靛钃熼柕濞垮劗濡插牊鎱ㄥΔ鈧Λ娆掑€撮梻?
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
/// S1: SYS_SCHED_GETPARAM (143) 闂?POSIX sched_getparam闂傚倸鍊烽悞锔锯偓绗涘懐鐭欓柟鐑樻煥閺嬪牏鈧箍鍎卞Λ鏃傛崲閸℃稒鐓曟繝闈涘閸斻倖淇婇顐㈢仸闁诡喖缍婇獮渚€骞掗幋婢劑姊洪崫鍕潶闁稿﹥顨婇獮澶愬箹娴ｇ懓浜遍梺鍓插亞閸犲海鍠婂鍡欑瘈闁冲皝鍋撻柛娑卞帨閿濆鍊甸柣銏ゆ涧鐢爼鎽堕敐澶嬬厱婵犻潧妫楅鈺冣偓娈垮枟椤ㄥ牏妲?/// 闂傚倸鍊风粈渚€骞夐敓鐘茬闁哄稁鍘介崑锟犳煥閺囩偛鈧悂宕?struct sched_param { sched_priority: i32 }闂傚倸鍊风欢姘焽瑜嶈灋闁哄啫鍊瑰畷?= tid闂?=闂備浇宕甸崰鎰垝鎼淬垺娅犳俊銈呮噹缁犱即鏌涘☉姗堟敾婵炲懐濞€閺岋絽螣閼测晛绗￠梺鍝勬媼閸撴瑩鈥﹂崸妤佸殝闁汇垻鍋ｉ埀顒佸笧缁辨帡鍩€椤掍胶绠?= 闂傚倸鍊风粈浣革耿闁秮鈧箓宕煎婵囨そ椤㈡﹢濮€閻樻鍞甸梻浣芥硶閸犳挻鎱ㄧ壕瀣?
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

/// S1: SYS_SCHED_SETSCHEDULER (144) 闂?POSIX sched_setscheduler闂傚倸鍊烽悞锔锯偓绗涘懐鐭欓柟鐑樻尵閳瑰秵绻涘顔绘喚闁轰礁锕弻锟犲炊閳轰絿銉︿繆椤愵偄鐏﹂柟顔肩秺楠炰線骞掗幋婢劑姊?
/// 闂傚倷娴囧畷鍨叏閹绢噮鏁勯柛娑欐綑閻ゎ喗銇勯幇鈺佲偓鎰板磻閹剧粯鍋￠柟娈垮櫙缁辩偤姊?+ 濠电姷鏁搁崑鐐差焽濞嗘挸瑙﹂悗锝庡枟閺咁亪姊绘担鍛婂暈閽冭京绱掔€ｎ偅宕岄柟顖楀亾濡炪倕绻愬ù鍌毼ｈぐ鎺撯拺闂侇偆鍋涢懟顖炲储閸濄儳纾?= tid闂?=闂備浇宕甸崰鎰垝鎼淬垺娅犳俊銈呮噹缁犱即鏌涘☉姗堟敾婵炲懐濞€閺岋絽螣閼测晛绗￠梺鍝勬媼閸撴瑩鈥﹂崸妤佸殝闁汇垻鍋ｉ埀顒佸笧缁辨帡鍩€椤掍胶绠?= policy闂?/1/2闂傚倸鍊烽悞锔锯偓绗涘懐鐭欓柟娆″眰鍔戦崺鈧い鎺戝€荤壕濂稿级閸稑濡块幖?= *sched_param闂?/// RT 缂傚倸鍊搁崐椋庢閿熺姴纾婚柛灞剧矋椤洘銇勯弮鍌氫壕妞ゎ偅娲橀幈銊ノ旀繝鍐偓绯塐/RR闂傚倸鍊烽悞锔锯偓绗涘懐鐭欓柟娆¤娲獮搴㈡叏閹般劌浜鹃柛娑樼摠閺呮繈鏌嶈閸撴岸寮查妷鈺傗拺缂佸瀵у﹢浼存煟閻旀繂娲ょ粣妤佹叏濡炶浜鹃梺鍝勬湰缁嬫牜绮诲☉銏犵閻犻缚銆€閸欌€斥攽鎺抽崐妤佹叏閺夋嚚娲敇閵忕姷顔嗛梺鍛婂姦閸犳鈧數濮撮…璺ㄦ崉娓氼垰鍓甸梺鍛婂嚬閸嬪﹪寮婚敐鍡樺劅闁斥晛鍟崇涵鈧梻浣侯焾椤戝洭宕戝☉鈶┾偓鏃堝礃椤旇偐锛滃┑鐘诧工鐎氼厼鈻?224..=255闂傚倸鍊烽悞锔锯偓绗涘懐鐭欓柟瀛樼箥閻掍粙鏌熼鐔虹厴s/CONCURRENCY.md闂傚倸鍊烽悞锔锯偓绗涘懐鐭欓柟娆″眰鍔戦崺鈧い鎺戝€荤壕?
pub(super) fn sys_sched_setscheduler(tid: u32, policy: u32, param: u64) -> i32 {
/// SCHED_OTHER 闂傚倸鍊烽懗鍫曗€﹂崼銏″床閻庯綆鈧垹缍婂畷鍫曨敆婢跺娅?0..=255闂傚倸鍊风欢姘焽瑜嶈灋闁哄啫鍊荤槐锔剧磼閸楃偞鏁祅able 缂傚倸鍊搁崐鐑芥倿閿曗偓閻ｅ嘲螣鐞涒剝鐏冮梺鍝勬储閸ㄥ綊鎮″┑鍡忔斀闁稿本纰嶉崯鐐烘煟閹惧啿鈧鍩€椤掆偓缁犲秹宕曢柆宥呯疇閹肩补妲呴崵鏇㈡煙閹澘袚闁抽攱甯￠弻娑㈠箛閸忓摜鐩庨梺鍝勵儏缁夋挳鍩為幋锔藉€烽柛娆忣槸閺嬬娀鎮楀▓鍨珮闁告挾鍠庨锝夊礈娴ｇ懓纾梺闈涱煭闂勫嫬鈻撹缁辨捇宕掑▎鎴濆闂佸搫琚崝鎴︺€侀弽顓炲窛妞ゆ挾濮靛▓濂告⒑缁洖澧茬紒瀣浮瀹曟垿濡搁埡鍌滃幗闂佸搫鍊圭€笛囧疮閻愬绠鹃柛娑卞幘缁犲鏌?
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
        return EINVAL; // RT 浼樺厛绾у繀椤诲湪瀹炴椂甯?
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
    // P3: 闂傚倸鍊风粈渚€骞栭锕€纾归悷娆忓閻濆爼鏌涢埄鍐槈闁告艾缍婇獮鏍ㄦ綇閸撗勫仹闂佹椿鍘介悷鈺呭箖濡ゅ懏鏅查幖绮光偓鎰佹浇闂備胶纭堕弲婊堟儎椤栫偛钃熼柣鏂垮悑椤ュ牊绻涢幋鐐电叝闁惧繐娴风槐鎾诲磼濮樻瘷銏°亜閹存繍妲搁柣锝呭槻椤劑宕橀幆褎鍊梻浣规偠閸庢粓宕熼鐔衡偓顔剧磽閸屾艾鈧绮堟笟鈧、鏍川閹碱厽鏅為梺鎼炲劀閳ь剟寮搁弮鍫熺厵閺夊牆澧介悾閬嶆煛閸曗晛鍔︾€殿喖鐖奸幃娆撳级閹搭厽顥嬮梻浣告憸婵敻鏁冮姀銈呰摕婵炴垶绮庨悿鈧梺瑙勫礃濞夋盯鍩呮潏銊ょ箚闁靛牆娲ゅ瓭濠电偛妯婇崣鍐嚕椤愩埄鍚嬪璺猴攻瀹撳秴顪冮妶鍌涙珕婵?濠电姷鏁搁崑鐔妓夐幇鏉跨；闁归偊鍘介崣蹇涙煟閵忋埄鐒剧紒鐘卞嵆濮婃椽顢楅埀顒傜矓閻㈢鐤炬い鎺嗗亾妞ゎ叀娉曢幑鍕惞閻熼偊鏆ら梻浣侯焾椤戝棝骞戦崶褏鏆﹂柟鐑樺焾濞尖晜銇勯幘顖楀亾閾忣偄鍓甸梻浣藉吹閸犳劗鍒掓惔銏℃珷婵°倕鎳庣粻浼存煕濞戞﹫鏀绘繛鍛█閺岋絽螣閸忓吋姣勫┑鈽嗗亽閸ㄥ爼骞冭ぐ鎺戠畳闁圭儤鍨靛敮闂備礁鎼悮顐﹀磹濠靛钃熸繛鎴炃氶弸搴ㄦ煙椤栨粍鐒块柛瀣姍楠?
    let parent_prio = {
    // 闂傚倸鍊风粈渚€骞夐敓鐘冲仭妞ゆ牜鍋涢崹鍌炴煙瀹勬媽顫﹀ù婊呮嚀椤潡鎳滈棃娑橆潓缂佺偓鍎崇紞濠囧蓟閿濆绫嶉柛灞捐壘婵℃椽姊洪崫鍕棞缂佺粯锕㈠璇测槈閵忕姷顔掗悗瑙勬礀濞夛箓濮€閵堝棛鍘卞┑鈽嗗灥瀹曠敻濡撮幒妤佺厵濡炲楠稿暩闂佸綊顥撴繛鈧鐐存崌楠炴帡寮埀顒勫磻瑜斿缁樻媴閻熼偊鍤嬬紓浣割儐閸ㄥ潡骞嗗畝鍕＜婵炴垶锕╅崵銈夋⒑閸愬弶鎯堥柟鍐叉捣缁牓宕掑┃鎯т壕妤犵偛鐏濋崝姘舵倵濮樼厧娅嶉柟顔惧厴婵偓闁靛牆妫涢崢鍗炩攽椤旀枻渚涢柛鎾村哺楠炴垿鏁愭径瀣幗闂侀潧绻堥崹鑽ゆ暜濞戞氨纾奸悹鍥у级閸ゅ洦銇勯姀鈩冪濠殿喒鍋撻梺缁橆焾鐏忔瑩顢栭崼銉︹拻濞达絼璀﹂悞楣冩煥閺囶亞鐣电€规洑鍗抽獮妯兼嫚閸欏鈧剟姊洪棃娑氬妞わ富鍨崇划鍫ュ礃椤旂晫鍘剧紒鐐緲瀹曨剚鏅堕幍顔瑰亾鐟欏嫭绀冮柛鏃€鐟╁?
        let cur_tid = crate::sched::current_tid();
        proc.threads
            .iter()
            .find(|t| t.tid == cur_tid)
            .map(|t| t.priority)
            .unwrap_or(128)
    };
    let parent_affinity = {
    // P6: clone 闂傚倸鍊风粈渚€骞夐敓鐘插瀭闁绘挸绨堕弸宥夋煥濠靛棙鍣抽柡瀣閺岀喓鈧數顭堝暩濠碘槅鍋掗崹鍫曞箖瑜版帒绠掗柟鐑樺灥鍞梻浣告惈鐞氼偊宕愬Δ鍐╊潟闁规儳鐡ㄦ刊鎾煕椤愶絿绠撴い蹇婃櫆閵囧嫰濡疯娴犻亶鏌″畝瀣М鐎殿喖鈧噥妲诲銈忕稻婵炲﹪寮诲☉銏犖ч柛娑卞枟瀹曞磭绱?CPU 濠电姷鏁搁崑娑㈡偤閵娧冨灊鐎广儱鐗勬禍褰掓煕閹伴潧鏋涚紒鐙€鍨伴湁闁绘挸娴烽幗鐘绘煛閸滀礁澧撮柡灞剧洴閺佸倻绱掑鍡忓亾濠电睂X 闂傚倷娴囧畷鍨叏閺夋嚚褰掑磼閻愭彃鍋嶉梺鎯х箰濠€杈ㄧ▔瀹ュ鐓熼柡鍌氱仢閹垿鏌￠崪浣稿闁逛究鍔岃灒闁告繂瀚崺鐐测攽閻愯尙澧㈠┑顕€顥撳Σ鎰板箳閺傚搫浜鹃柨婵嗙凹閹查箖鏌涙惔銏犵伌闁哄瞼鍠撻埀顒傛暩椤牓宕㈢€涙﹩娈介柣鎰皺鏁堥悗瑙勬礀缂嶅﹪銆佸▎鎾村殐闁宠　鍋撻柣銏狀煼閺岋絾鎯旈敐鍛寲闂佺锕ョ换鍕閹炬剚娼╅悹楦挎閸旓箑顪冮妶鍡楀潑闁稿鎹囬弻鐔兼煥鐎ｎ亞浠煎┑鈥冲级閸旀洟锝炲┑鍫熷磯濞?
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
    // P3: clone 闂傚倸鍊风粈渚€骞夐敓鐘插瀭闁绘挸绨堕弸宥夋煥濠靛棙鍣抽柡瀣閺岀喓鈧數顭堝暩濠碘槅鍋掗崹鍫曞箖瑜版帒绠掗柟鐑樺灥鍞梻浣告惈鐞氼偊宕愬┑鍡╁殨闁割偅娲栭悡娑㈡煕鐏炴儳顥氭俊鎻掔墦濮婃椽宕ㄦ繝鍕櫑濠碘槅鍋呯粙鎺旂矉瀹ュ宸濆┑鐘插暟缁夊爼姊虹€圭姵銆冪紒鈧担鍝勵棜闁秆勵殕閳锋帡鏌涚仦鎹愬闁哄棛鍠栭弻娑㈡偐閺屻儱寮伴悗瑙勬礀缂嶅﹪銆侀弮鍫濋唶闁绘柨鎲￠悵顐︽⒒? 闂傚倸鍊搁崐椋庢閿熺姴绀堟慨妯跨堪閳ь剙鍟村畷鍗炩枎閹板灚缍楅梻浣芥硶閸犳挻鎱ㄩ悽绋跨９闁绘垼濮ら悡鐔烘喐瀹ュ绠烘繝濠傛噽閻滅粯鎱ㄦ繝搴㈢彿awn_thread 闂備浇顕уù鐑藉箠閹捐绠熼梽鍥Φ閹版澘绀冩い鏃囧亹閻撴垿姊虹化鏇炲⒉缂佸甯￠崺娑㈠箻缂佹鍘介梺鍝勬川閸嬫盯鍩€椤掑啫鍚圭紒?
    crate::sched::rq_enqueue(pid, thread.tid, parent_prio, thread.vruntime);
    // sys_clone 闂傚倸鍊烽懗鍫曞磿閻㈢鐤炬繝濠傚枤閻掕姤绻涢崱妯虹仼缁惧彞绮欓弻鐔煎箚瑜嶉。铏繆椤愵偄鐏﹂柟顔肩秺楠炰線骞掗幋婢劑姊洪崫鍕潶闁稿﹥娲熼崺銉﹀緞閹邦剛鐫勯梺绋挎湰绾板秹鎮楅懡銈囩＝濞达絽鎼崝锕傛煕鐎ｎ偅灏板ǎ鍥э躬閹瑩顢旈崟銊ヤ壕婵炴垯鍩勯弫瀣喐閺傝法鏆﹂柨婵嗩槸楠炪垺绻涢幋鐐垫喛闁圭硶鍋撻梻鍌欒兌缁垰煤閺嶎厼纾归柤濮愬€楅惌鍡楊熆閼搁潧濮堥柣鎾存礃閹便劌螣閸濆嫧鎸冮梺浼欑秮娴滃爼寮诲☉鈶┾偓锕傚箣濠靛牅鍝楁俊鐐€ら崑鍛崲閸岀儑缍栭柕蹇曞Х閺嗗棝鏌嶈閸撴稓鍒掓繝姘亗閹煎瓨蓱椤秹姊虹憴鍕姢缁剧虎鍘奸惃顒傜磽閸屾瑦绁板鏉戞啞缁旂喖宕卞☉妯肩暫濡炪倖娲嶉崑鎾淬亜閵忊剝绀嬪┑锛勬焿椤﹁櫕銇勯弬璺ㄐч柡宀€鍠栭幊婵嬫偋閸繃閿梺鑽ゅС缁躲倗寰婇崹顔ワ綁骞囬澶嬪兊闁荤姾妗ㄧ紞?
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
        // P4.5 濠电姷鏁搁崕鎴犲緤閽樺褰掑磼閻愯尙鐛ラ梺鍝勭▉閸樻棃宕堕鈧拑鐔兼煏婢舵盯妾繛鍛墪閳规垿顢欓悾宀€鐣奸梺鎼炲妼椤╃渻 + map 闂傚倸鍊搁…顒勫磻閸曨個娲Χ婢跺﹦鐤囧┑顔姐仜閸嬫挸鈹戦敍鍕垫缂佺姵绋戦埥澶娢熺拠鑼偠闂傚倷绶氬褔鈥﹂崼銉ョ？闁哄被鍎辩壕褰掓煕濡ゅ啫浜规俊鎻掔墦閺岀喓绱掗姀鐘典哗婵炲瓨绮庨崑鎾舵崲濞戙垹绠ｉ柣鎰摠閸庡孩绻涚€涙鐭ゅù婊庝簼娣囧﹦鈧稒锚缁剁偤鎮橀悙鏉戝姢濞寸姵甯″娲濞淬儱鐗撳鎻掝煥閸繃鐎┑顔斤供閸樺墽绮绘ィ鍐╃厱妞ゆ劗濮撮崝婊勭箾閹冲嘲娲﹂悡鏇㈡煟閹邦剚鈻曢柛銈囧枛閺屽秷顧侀柛鎾寸洴楠炲﹪骞樼拠鎻掔彉濡炪倖甯掔€氼剟宕归崒娑欏弿婵☆垱瀵х涵鐐交濠靛鈷戠紒瀣濠€浼存煠瑜版帞鐣洪柟顔筋殜閹筹繝濡堕崒姘濠电偛鐗嗛悘婵嬪几閹剧粯鐓曢悗锝庡亝瀹曞矂鏌″畝鈧崰搴ㄦ偩閿熺姵鍋嬮柛顐ｇ箑濞ｎ噣姊绘担濮愨偓鈧柛瀣崌閺屻劌鈹戦崱鈺傂︾紓渚囧亜缁夊綊骞冪憴鍕闁告稑锕ㄧ涵鈧紓鍌欒閸?
        // 婵犲痉鏉库偓妤佹叏閻戣棄纾婚柣妯荤ゴ閺嬫牗绻涢幋鐐叉疇濞?spawn 闂傚倸鍊烽悞锕傛儑瑜版帒绀夌€光偓閳ь剟鍩€椤掍礁鍤ù婊呭仱楠炲啴顢欓懞銉хФ闂侀潧臎閳ь剟寮搁弽褜娓婚柕鍫濇噽缁犵増淇婇锝庢當闁崇粯鎹囬幃鈺呮偨閻㈢绱查梺璇插嚱缂嶅棙绂嶉崼鏇炵？閹艰揪绲跨壕濂告煕濞嗘兎顏勭暤閸℃瑢鍋撶憴鍕闁稿繑蓱娣囧﹪骞栨担鑲濄劍銇勯弬鍨倯妞ゆ柨绻樺?map 濠电姷鏁搁崑鐐哄垂閸洖钃熼柕濞炬櫓閺佸嫰鏌涘☉鍗炴灍婵炲懐濞€閺岋絽螣濞嗘儳娈梺钘夊暟閸犳牠寮婚弴鐔风窞闁割偅绻傛慨搴ㄦ⒑缂佹ɑ灏柛濠傛健瀵鈽夊鍡樺兊濡炪倖宸婚崑鎾淬亜閵婏妇鎳呯紒杈ㄥ浮瀵剛鎹勯妸锔藉枛缂傚倷绀侀鍛此囬悽鎼炩偓渚€寮崼婵嗚€块棅顐㈡处濮婄懓鈻嶉崼銉︹拻闁稿本鑹鹃埀顒佹倐瀹曟劗娑甸崨顐℃睏闂佸憡鍔︽禍娆撴倿婵犲啨浜滈柡宥庡亜娴犙呪偓瑙勬尫缁舵岸骞冭ぐ鎺撴優闁荤喐婢樻俊娲⒑缁嬪尅鏀绘い銊ワ躬瀵?        // map 闂傚倸鍊风粈渚€骞夐敍鍕殰婵°倓鑳堕悵鍫曟煕閳╁喚妯呴悷娆忓缁剁偤鏌熼柇锕€澧茬悮婵嬫煟鎼粹€冲辅闁稿鎹囬弻娑㈠箛閵婏附鐝栭悷婊勬緲鐎氭澘顫忔ウ瑁や汗闁圭儤绻冮ˉ鏍⒑閸濄儱孝濡ょ姵鎮傞弫鍐閵堝懐顔掑銈嗘煥閵堟悂寮鍫熲拺?闂?濠电姷鏁搁崑鐐哄垂閸洖绠伴柛顐ｆ礀绾捐淇婇妶鍛櫣闁告艾缍婇獮鏍ㄦ綇閸撗勫仹闂?TLS(fs_base) 闂傚倸鍊烽懗鍫曞磿閻㈢鐤炬繝闈涱儌閳ь剨绠撳畷濂稿Ψ閵壯呮毇闂備胶鎳撴晶鐣屽垝椤栫偛鐤炬い鎺戝閸婄敻鏌涢敂璇插箻闁告挾鎶?闂?CURRENT
        let base = vmm::with_user_page_tables(|| {
        // TLS 婵犵數鍋涢悧鍡涱敄閸ヮ剙姹?????"current thread handle already set" abort??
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
    // 闂傚倷绀侀幖顐λ囬锕€鐤炬繝濠傛噽閻瑩鏌熼幑鎰靛殭闁绘挻绻傞埞鎴﹀磼濮橆厼鏆堥梺缁樺笒椤兘寮诲鍫闂佸憡鎸鹃崰搴ㄦ偩瀹勬壋鏋庨柟鐐綑娴犲繘鏌ｆ惔銊︽锭闁硅姤绮撻幃浼村Ψ閳哄倵鎷洪梺缁樻尭鐎垫帒鈻撻悩瑁佺懓顭ㄩ崟顓犵厑闂侀€涚┒閸旀垿宕洪埄鍐╁闁告瑥顦辨禍娆撴⒒娓氣偓濞佳嗗闂佸搫鎳忕划鎾愁嚕椤愩埄娼ㄩ柍褜鍓熼獮鍐亹閹烘垹鍊為梺闈涱槶閸庤鲸鎱ㄩ妶鍥╃＝濞达綀娅ｇ敮娑欍亜椤撶偞宸濋柛鎺撳笒閳诲酣骞嬮弬澶稿闂佹寧绻傛鍛婄濠靛鐓涢柛鈩冾殘婢э箓鏌＄仦鍓ф创妤犵偛娲、妤呭磼濠娾偓缁辨ɑ绻濋悽闈涗粶闁绘锕畷褰掑锤濡も偓缁犳牕霉閻樺樊鍎忛幆鐔兼⒑閹稿孩纾甸柛瀣崌閺岋綁骞樼€涙顦伴梺鍝勭灱閸犳牠銆侀弽顐ｅ磯闁靛ě鍛簥闂傚倷绀佺壕顓㈠箠閹惧墎鐭撻柣鐔稿閺嗭附绻濋棃娑卞剰閹喖鏌ㄥ鍕仢妞ゃ垺娲熼弫鎰板幢濡ゅň鍋撻幘缁樺€垫鐐茬仢閸旀氨绱掔紒妯虹缂侇喖鐗撳畷鐔碱敍濮橀亶鐛撻梻浣稿暱閹碱偊宕愭繝姘ラ柟鐑橆殕閻撳啴鏌ゆ慨鎰偓鏇犳暜閸洘鐓熼柨婵嗘搐閸樻挳鏌涢埡瀣瘈鐎规洘甯掗…銊╁川椤曞懎娈滈梻鍌氬€风粈渚€骞栭锕€鐤柟鎯版閺勩儵鏌″搴ｄ粶婵炴垯鍨瑰洿闂佸憡渚楁禍婵嬫倶?    // 闂傚倸鍊烽懗鍫曞储瑜旈妴鍐╂償閵忋埄娲搁梺鎸庣箓椤︻參鍩€?unregister闂傚倸鍊烽悞锔锯偓绗涘懐鐭欓柟杈剧畱鐎氬銇勯幒鎴濐伌闁轰礁妫欑换婵嬫濞戞瑦鎮欑紓浣稿閸嬨倝寮诲☉銏犲嵆闁靛鍎扮花璇参旈悩闈涗沪闁搞劌娼￠悰顕€寮介鐔蜂壕婵炴垶顏伴幋鐘电焼闁告劦浜炵壕濂告煛閸屾侗鍎ラ柣鎾炽偢閺岀喖顢欓懖鈺佺厽閻庤娲熸禍鍫曘€佸鈧幃鈺佲枔閹稿巩銉╂⒒閸屾艾鈧悂宕愰幖浣哥柈妞ゆ劑鍩勯崵鏇㈡煙椤栨粌顣肩紓宥呯Т閳规垿鎮欓懜闈涙锭缂備浇灏欓弲顐ゅ垝閺冨牊鍋ㄩ柛顭戝亜閸樺綊姊虹紒妯忣亜螣婵犲洦鍋傞柛顐ｆ礈閸欐捇鏌涢妷锝呭鐎规洖瀚伴幃妤€顫濋鐘冲櫗濡炪們鍔婇崕鐢稿箖濞嗘挸绾ч柟鎼幖濞堟繈姊?Removed 濠电姷鏁搁崑娑㈡偤閵娧冨灊鐎光偓閸曞灚鏅為梺鍛婃处閸嬧偓闁哄閰ｉ弻鏇＄疀鐎ｎ亖鍋撻弽顓炵柧妞ゆ巻鍋撴い顓℃硶閹瑰嫰鎼归悷閭︽殼闂?
    let ppid = process::table_locked()[slot].ppid;
    let _ = process::exit(pid, code);
    // 闂傚倸鍊风欢姘焽婵犳碍鈷旈柛鏇ㄥ亽閻斿棙淇婇娆掝劅闁绘帊绮欓弻娑㈠箛閸忓摜鏁栭梺娲诲幗绾板秶鎹㈠☉姗嗗晠妞ゆ棁宕甸崙褰掓⒑閹稿海銆掗柛鐘虫崌閸┾偓妞ゆ帒鍊归崵鈧梺纭咁嚋缁绘繈骞冮敓鐘虫櫢闁绘ɑ鐓″Λ鐑芥⒑閸︻叀妾搁柛鐘崇墱缁辨帡鍩￠崨顔惧幍闂佽鍨庨崟顐ｎ仱缂傚倷鐒﹂崝鏍€冩繝鍥ц摕闁跨喓濮寸壕鍏兼叏濮楀棗骞橀柣鎾村灥閳?MAP_SHARED 闂傚倷鐒﹂惇褰掑春閸曨垰鍨傞幖娣妼楠炪垺淇婇妶鍜冩闁瑰鍏樺缁樻媴閸涘﹤鏆堥梺鑽ゅ櫏閸ㄨ京绮嬪鍜佺叆闁告洦鍓氶悵鐑芥煟閻樺厖鑸柛鏂挎捣婢规洘绂掔€ｎ偆鍘甸梺璇″瀻閸滃啰绀婇梻浣告贡閺咁偅鎱ㄩ悜钘夌劦妞ゆ帊绶￠崯蹇涙煕閻樻剚娈旈悡銈嗙節婵犲倻澧曢柡瀣╃窔閺屾洟宕煎┑鎰ч梺鍝勬媼閸撶喖骞冨鈧幃娆撴嚋濞堟寧顥夐梻浣告惈閹冲繘骞冮崒鐐茶摕婵炴垯鍨瑰敮閻熸粌绉电粋鎺曨槼闁靛洤瀚版俊鐑藉Ψ閿旂粯锛嗛梻浣筋嚃閸ㄦ壆鈧凹鍓濋悘鎺旂磽娓氬洤鐏℃繛鍙夌墬缁?    // 闂傚倸鍊烽悞锔锯偓绗涘懐鐭欓柟杈鹃檮閸嬪鐓崶銊︽儎闁哥喎鎳樺鍫曞醇濞戞ê惟婵炲瓨绮嶇划鎾诲蓟濞戞粎鐤€闁规儳鐡ㄩ崰鎰版⒑閼姐倕鏋戦柛鏃€娲熼崺銉﹀緞閹邦剛顔掗梺褰掝暒缁€渚€宕滈柆宥嗏拺闁告繂瀚烽崕蹇涙煕閻曚礁鐏ｇ紒顔界懄瀵板嫭绻濇惔鈩冨€梻浣稿閸嬪懐鎹㈤崒鐐靛祦?IO闂傚倸鍊烽悞锔锯偓绗涘懐鐭欓柟杈剧畱鐎氬銇勯幒鎴濐仼闁汇倝绠栭弻锝呂熷▎鎯ф缂備胶濮抽崡鎶藉蓟濞戞矮娌柛鎾楀本娈归梻鍌氼煬閸擄箓宕滃璺虹疄闁靛鍎弨浠嬫煕閺囥劌浜愰柛瀣尭閳藉顫濋鐐茬哎婵犵妲呴崹鐢稿磻閹扮増鍎楁繛鍡樻尰閸婄敻鏌ㄥ┑鍡椻偓鐟扳枍閸ヮ剚鐓熼柣鏃傤焾婵洭鏌嶉挊澶樻█妤犵偞锕㈤獮鍥ㄦ媴缁嬪灝顥庨梻鍌欑閹碱偊顢栭崨鏉戠柈閻庢稒眉缁诲棝鏌熺紒銏犳灈缁炬儳銈搁弻銊╁棘閸喒鎸冨?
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
    // P3: 缁ф壙鐖惰繘绋嬩紭鍏堢骇锛涜褰曞瓙绾跨▼ vruntime 浠ヤ究閲嶆柊鍏ラ槦銆?
        let mut procs = process::table_locked();
        procs[child_slot].threads[0].priority = parent_priority;
        child_vruntime = procs[child_slot].threads[0].vruntime;
    }
    // 闂傚倷绀侀幖顐λ囬锕€鐤炬繝濠傜墛閺咁亪姊哄Ч鍥х労闁搞劌銈稿畷鎴炵節閸屻倕娈ㄦ繛鏉戝悑濞兼瑦鍎梻浣瑰濮婂寮查銉ｄ汗闁告洦鍨遍埛?/9 22:xx闂傚倸鍊烽悞锔锯偓绗涘懐鐭欓柟娆¤娲獮搴㈡叏閹般劌浜惧〒姘ｅ亾妤犵偛顑夐幃娆戝枈濡崵浜欓梻鍌欒兌缁垶鎳濇ィ鍐炬晪妞ゆ挾濮烽悳缁樹繆閵堝懏鍣洪柣鎾存礋閻擃偊宕堕妸锕€鏆楁繝鈷€浣哥仾缂佸倸绉撮埥澶愬閳锯偓閹?spawn 闂傚倸鍊烽悞锕傛儑瑜版帒绀夌€光偓閳ь剟鍩€椤掍礁鍤柛鎾跺枎閻ｇ兘鏁愭径濠傝€垮┑鐐村灦閻熴垽骞愰埀顒勬⒒娴ｈ櫣甯涙繛鍙夌墵瀹曟劙鎳￠妶鍥╃劶婵犮垼鍩栭崝鏍偂閺囥垺鐓欓梺顓ㄧ畱婢т即寮介敓鐘崇厽閹艰揪绱曟禒娑氱磼椤旇姤灏い鏇秮椤㈡绗熸繝鍕厬濠电偠鎻徊浠嬪箹椤愶箑鍑犻柣妯肩帛閳锋垹绱掔€ｎ厽纭剁紒鐘卞嵆閺岋絽螖閳ь剛鎹㈤幋锔衡偓?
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
        // fork 缂傚倸鍊搁崐鎼佸磹妞嬪海绀婇柍褜鍓熼弻娑㈠即閵娿儰鑸┑?VMA 闂傚倸鍊风粈渚€骞夐敓鐘冲亱婵°倐鍋撴い顏勫暣閹稿﹥绔熼埡鍌滄创鐎规洜顭堣灃濞达綀顫夐悵顐︽⒒娴ｇ顥忛柛瀣╃窔瀹曟洟顢涢悙鑼姦濡炪倖宸婚崑鎾淬亜閿曞倷鎲炬鐐插暞鐎靛ジ寮堕幊鏂ユ櫊閺屾洘寰勯崼婵嗗缂傚倸绉甸崹鍓佹崲濞戞埃鍋撳☉娆樼劷闁活厹鍊濋弻娑氣偓锝庝簻椤忣厽顨?濠电姷鏁搁崕鎴犲緤閽樺娲晜閻愵剙搴婇梺鍛婃处閸ㄦ澘效閺屻儲鐓冪憸婊堝礈閻旂厧钃熸繛鎴欏灩閸愨偓濡炪倖鍔戦崹瑙勪繆濞差亝鐓?COW/闂傚倸鍊峰ù鍥敋閺嶎厼鍨傞柧蹇ｅ亝濞呯姵淇婇妶鍛櫣闁绘帒鐏氶妵鍕箣椤撶偛顫╁┑鈽嗗亽閸欏啫鐣烽悽绋挎閹煎瓨鎸婚～宥夋⒑閸濆嫬鈧綊顢栧▎寰喖鍩€椤掆偓閳规垿鎮欓懠顒€顣堕梺鎼炲姀濡嫰鎮鹃悜鑺ュ€婚柦妯侯槺妤犲洭姊洪崷顓х劸婵炴挳顥撶划濠冾槹鎼达絿锛濇繛杈剧到閹测€筹耿閻楀牅绻嗛柣鎰煐椤ュ鎽堕悙鐑樼厵缂佸娼￠妤冪磼閸撲礁浠ч柍褜鍓欑粻宥夊磿闁秴绠犻幖娣妽閸嬪倿鏌熸潏楣冩闁绘挶鍎茬换娑㈠箣閻戝洣绶靛┑鈩冨絻閻栧ジ寮?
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
    // POSIX fork 闂傚倷娴囧畷鍨叏閺夋嚚褰掑磼閻愭彃鍋嶉梺鎯х箰濠€杈ㄧ▔瀹ュ鐓熼柡鍌氱仢閹垿鏌￠崪浣稿闁逛究鍔岄～婊堝幢濡も偓椤偊姊虹涵鍛棄缂佸鎳撻锝夊醇閺囩偟鍘搁梺绋挎湰閸ゅ酣鍩€椤掍礁娴柡灞界Ч瀵媽绠涢幘鍙夌潖缂傚倷娴囨ご鍝ユ暜閻斿鍥礃瀹割喚鍞甸柣鐔哥懃鐎氼噣骞婇崶顒佺厵妞ゆ柨鎼崝锔筋殽閻愬弶顥㈡鐐茬Ч椤㈡瑧绱掗姀鐘虫珨缂傚倸鍊搁崐椋庣矆娓氣偓椤㈡牠宕ㄩ幖顓熸櫈闂佸憡娲﹂崢鎼佸磻閹剧粯顥堟繛鎴炴皑娴煎洭姊哄Ч鍥у姶濞存粎鍋ら獮鎴﹀礋椤栨鈺呮煏韫囥儳纾块柛姗€绠栧?TLS闂傚倸鍊烽悞锔锯偓绗涘懐鐭欓柟瀛樼箰閼版寧淇婂Δ鍐洬BASE闂傚倸鍊烽悞锔锯偓绗涘懐鐭欓柟娆¤娲、姗€濮€閻橀潧濮︽俊鐐€栧濠氬磻閹剧粯鐓曞┑鐘插亞閻撹偐鈧鍣崑濠冧繆閼搁潧绶炲┑鐘插閸氬懘姊婚崒娆戭槮闁诲繑绻堥、鏍磼閻愯尙锛?    // dynlinker 闂傚倸鍊搁崐椋庢閿熺姴纾婚柛娑卞枤閳瑰秹鏌ц箛姘兼綈鐎?wrfsbase 闂傚倸鍊风粈浣革耿闁秮鈧箓宕煎婵囨そ閺佹劖寰勬繝鍕靛敶闂備線娼ч悧鍡浰囨导鏉戠？閹兼番鍔嶉崐鍨箾閹寸儐浠炬い蹇撴噹缁剁偟鈧箍鍎遍ˇ浼村磻閿濆悿褰掓晲閸ュ墎鍔搁梺鎶芥敱濡啴寮?FS_BASE闂傚倸鍊烽悞锔锯偓绗涘懐鐭欓柟杈鹃檮閸ゆ劖銇勯弽顐粶闁肩缍婇弻鐔虹磼閵忕姵鐏堥梺鍛婂姀閸嬫挻绻濆▓鍨灍缂佽鍊块幆宀勫醇閵夈儴鍩為梺鍛婃尫閻掞箓宕伴幇鐗堢厽婵°倐鍋撻柣妤€锕︾划鍫ュ醇閻旇櫣顔?user_fs_base
    // 闂傚倸鍊风粈渚€骞夐敓鐘冲仭妞ゆ牜鍋涢崹鍌炴煟閵忋埄鐒剧紒鈧崒娑楃箚妞ゆ牗绻傞崥瑙勩亜閳哄拋妫戦柍褜鍓欑粻宥夊磿閸楃倣娑樷枎閹寸姵鍣?0闂傚倸鍊烽悞锔锯偓绗涘懐鐭欓柟杈鹃檮閸嬪鏌涘☉鍗炵仩闁搞劍绻堥弻锝呂熷▎鎯ф闁诲孩鑹鹃ˇ浼村Φ閸曨喚鐤€闁圭偓鍓氭禒楣冩⒑缁嬪尅榫氬瀛樻倐楠炲牓濡搁妷銏℃杸闂佸憡娲﹂崑鍕叏妞嬪海纾藉ù锝勭矙閸濊櫣鈧厜鍋撻柟闂寸閺嬩胶鈧箍鍎遍幊澶娢ｉ崼鐔虹闁糕剝鈼ら鍛箚濞寸厧鐡ㄩ埛鎴︽煕濠靛棗顏╅柡鍡愬灪缁绘稒寰勭€ｎ兙鈧帡鏌熼獮鍨伈闁糕斁鍋撳銈嗗坊閸嬫挻銇勯鍕殻濠碘€崇埣瀹曞ジ顢曢姀鈩冩瘜缂?CPU 闂備浇宕甸崰鎰垝鎼淬垺娅犳俊銈呮噹缁犱即鏌涘☉姗堟敾婵?FS_BASE闂傚倸鍊烽悞锔锯偓绗涘懐鐭欓柟瀛樼箥閻斿棗鈽夐弬鐑樻sr闂傚倸鍊烽悞锔锯偓绗涘懐鐭欓柟杈鹃檮閸嬧晝绱掗妸銉ョゼk
    // syscall 婵犵數濮甸鏍窗濡ゅ啯宕查柟閭﹀枤缁€濠囨煃瑜滈崜娑氭閹烘梹瀚氶柤纰卞劮閵堝鐓欐い鏃囨椤ュ霉閻欏懐鐣甸柟宕囧仱婵＄兘濡搁妷锕€鍓甸梻鍌氬€烽懗鍓佸垝椤栫偞鍋嬫俊銈呮噹绾惧潡鏌ゅù瀣珕鐎规洖寮舵穱濠囶敍濠靛棔姹楅梺娲诲幗閻熲晠骞冨Δ鍛櫜闁稿本绋掗悵鏍⒑閼姐倕鏋戦柛鏃€娲熼崺銉﹀緞閹邦剛顔掗梺褰掝暒缁€渚€宕滈柆宥嗏拺闁告繂瀚烽崕蹇涙煕閻斿憡灏︾€殿噮鍋勯濂稿川椤栨稒鐣烽梻浣告啞閸旀牠宕曢崘娴嬫灁婵炲樊浜濋埛鎴︽煕濞戞﹫宸ョ紒妤佺缁绘繈濮€閳浜幃楣冩偨缁嬪灝鑰垮┑鐐村灦閻熴儲绂嶉鐐粹拺閻犲洠鈧磭浠繝銏㈡嚀濡稓鍒掓繝姘殥闁靛牆娲ㄩ敍婊堟煟鎼搭垳绉靛ù婊冪埣瀹曟洟骞嬮悙鐢殿啎闂佸壊鍋嗛崰搴ㄦ倶閳哄懏鐓冪憸婊堝礈濞嗗骏鑰块梺顒€绉寸壕濠氭煏閸繃濯奸柣搴ゅ煐閵囧嫰寮介顫捕缂佺偓鍎冲﹢閬嶆儉椤忓牜鏁囬柕蹇婃櫆椤ユ牜绱撴担鎻掍壕闂佺硶鍓濋悷褏澹曢挊澹濆綊鏁愰崨顖氼暫闁诲孩鍑归崜鐔绘＂闂佺粯鍔楅崕銈夋偂閵夛妇绠鹃柟瀵稿剱閻掗箖鎮楀顐㈠祮闁哄瞼鍠栭、娑樷枎閹寸姷宕查柣搴ゎ潐濞叉﹢鎳濇ィ鍐ㄧ厺閹兼番鍊楅悿鈧梺鍝勬川閸犳劙宕姀銈嗏拺闁告繂瀚峰Σ鎾煛閸涱喚鐭岀紒顔界懇楠炴鎷犻懠顒€骞?
    let parent_fs = unsafe { crate::percpu::rdmsr(crate::percpu::IA32_FS_BASE) };
    // FS_BASE=0 闂?婵犵數濮烽弫鍛婃叏閻戝鈧倹绂掔€ｎ亞锛涢梺瑙勫劤椤曨厾绮绘ィ鍐╃厾濠靛倸澹婇弶娲煕閵堝棛鎳囬柡宀€鍠栭、娆戠驳鐎ｎ偆鏆︾紓鍌欑椤戝懘藝閻㈢鏄ラ柍褜鍓氶妵鍕箳閹存績鍋撻幖浣稿嚑?TLS 闂?#PF 闂?SIGSEGV 闂?exit 闂?闂傚倸鍊风粈渚€骞楀鍫濈；闁硅揪绠戠壕瑙勭節闂堟侗鍎忛柣銈庡櫍閹鏁愭惔鈩冪亶闂佺顑呴ˇ鐢稿蓟閻旂⒈鏁嶆繛鎴烇供濡棛绱撴担鍝勑€规洜鏁稿Σ?闂?    // recv 闂傚倸鍊搁崐鐑芥倿閿曚降浜归柛鎰典簽閻捇鏌ｉ姀銏╃劸婵☆偅锚閵嗘帒顫濋敐鍛闁诲孩顔栭崳顕€宕抽敐澶婄畺闁宠桨鑳堕弳锕傛煕閵夈儲顥撻柛搴ｆ暬瀵?闂?闂傚倸鍊搁崐鎼佸磹閹间礁鐤ù鍏兼綑缁愭骞栧ǎ顒€濡奸柛銊ュ€归妵鍕疀閹炬惌妫ら梺娲诲幗瀹€鎼佸蓟閿濆绠ｉ柣鎴濇矗缁剁敻姊洪崨濠冪厽闁稿酣娼ч～蹇涙倻濡櫣绐為梺鍛婄缚閸庢娊鎮哄Ο鑲╃＝濞达絼绮欓崫娲煟?6 闂傚倷娴囬褎顨ョ粙鍖¤€块梺顒€绉寸壕濠氭煟閹邦喗鏆╅柣顓炵墦閺岀喓绱掗姀鐘崇亶闂佸搫鎷嬮崜姘跺箞閵娿儺娼ㄩ柛鈩冾殔椤偊姊虹涵鍛棄缂佸鎳撻锝夊醇閺囩偟鍘搁梺绋挎湰閸ゅ酣鍩€椤掍礁娴柡? 婵犵數濮烽弫鍛婃叏閻戝鈧倹绂掔€ｎ亞锛涢梺瑙勫劤椤曨厾绮绘ィ鍐╃厾濠靛倸澹婇弶娲煕閵堝棛鎳囬柡宀€鍠栭、娆戠驳鐎ｎ偆鏉归柣?[child]闂?    // 缂傚倸鍊搁崐鐑芥倿閿曞倸钃熼柕濞炬櫓閺佸嫰鏌涘☉鍗炲箻闁?pick_next 闂傚倸鍊风粈渚€骞夐敓鐘冲仭闁挎洖鍊归崑瀣煛閸モ晙绱虫繛宸簻閸愨偓濡炪倖鎸鹃崰搴㈢椤栫偞鈷戦悹鍥ｂ偓宕囦画婵犮垻鎳撳Λ娑氬垝婵犳碍鍤掗柕鍫濇川閿?闂傚倸鍊烽悞锔锯偓绗涘懐鐭欓柟娆¤娲、姗€濮€閻橀潧濮?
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
    // 闂傚倸鍊风欢姘焽婵犳碍鈷旈柛鏇ㄥ亽閻斿棙淇婇娆掝劅闁绘帊绮欓弻娑㈠箛閸忓摜鏁栭梺娲诲幗绾板秶鎹㈠☉姗嗗晠妞ゆ棁宕甸崙褰掓⒑閹稿海銆掗柛鐘虫崌閸┾偓妞ゆ巻鍋撴繝鈧柆宥佲偓锕傚醇濠垫劕娈ㄩ梺鍓插亝濞叉牕效閺屻儲鐓ユ繝闈涙椤ョ偛鈹戦娑欏唉闁哄瞼鍠栭獮鍡氼槾闁圭晫濮风槐鎺楀磼濮樿京鍔梺鍝勭灱閸犳捇骞忛悩璇茬労闁告劦浜為悰褏绱撻崒娆愮グ濞存粠鍓欓埢宥嗙節閻?闂傚倸鍊搁崐鐑芥倿閿曚降浜归柛鎰典簽閻捇鎮楅棃娑欐喐缁惧彞绮欓弻鐔煎箚瑜滈崵鐔兼煃缂佹ɑ顥堥柡宀嬬秮楠炲鎮欓崱妯虹伌闁诡噯绻濋崺鈧い鎺戝閳锋垶鎱ㄩ悷鐗堟悙濠碘€炽偢閹顫濋悡搴♀拫閻庤娲栫紞濠傜暦瑜版帩鏁冮柨婵嗘噹娴煎酣姊虹拠鎻掑毐缂傚秴妫濆畷鎴﹀幢濞戞ê鐎繛瀵稿Т椤戝棝鎮￠弴銏＄厸鐎广儱鍟俊浠嬫煏閸ャ劎绠栧ǎ鍥э躬椤㈡洟濮€閳ュ厖娣梻浣芥〃缁€浣虹矓閻熸壆鏆﹀┑鍌滎焾椤懘鏌ｅΟ鍏兼毄闁伙絽鍟块埞鎴︽晬閸曨偂鏉梺绋匡攻濞茬喖骞冨Ο渚僵閻犻缚娅ｉ敍鐔哥節闂堟稑鈧鈥﹂崼銏笉闁瑰濮甸崰鎰偓骞垮劚椤︻垶宕归崒鐐茬婵烇綆鍓欐俊浠嬫煟閹绢垰浜鹃梺璇查缁犲秹宕曢崡鐏绘椽鏁冮崒姘緢闂婎偄娲︾粙鎺楁偂閵夛妇绠鹃柟瀵稿剳娓氭稒淇婇幓鎺斿煟闁?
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
    // ptrace-stop闂傚倸鍊烽悞锔锯偓绗涘懐鐭欓柟鐑樺焾濞尖晠鏌曟繛鍨壄闁绘垶锚椤曢亶鏌℃径瀣仴闁哥偑鍔戝娲箹閻愭彃濡ч梺鍛婁緱閸犳宕姀銈嗏拺闁告繂瀚峰Σ鎾煛閸涱喚鐭岀紒顔界懇楠炴鎷犻懠顒€骞掑┑鐘绘涧閸婂鈥﹂崼銏狀棜缂備焦顭囩弧鈧繝鐢靛Т閸婃悂寮抽悙鐑橆棅?syscall 闂傚倸鍊烽懗鍫曗€﹂崼銏″床闁割偁鍎辩壕鍧楀级閸偄浜栧ù婊嗩潐缁绘盯骞嬮悙鍨櫘闂佸磭绮Λ鍐蓟閿熺姴绀冮柨婵嗘噸婢规洘绻濋悽闈浶涢柛瀣尰閵囧嫰骞樼捄鐩掞綁鏌涚€ｎ偆澧柕鍥у楠炲洭宕滄担绋跨厒闁荤偞纰嶅畝绋款潖濞差亜宸濆┑鐘插濡插牓姊洪幐搴㈢８闁告柨閰ｉ獮?闂?缂傚倸鍊搁崐鐑芥倿閿曞倸钃熼柕濞炬櫓閺佸嫰鏌涘☉鍗炲箻闁哄棎鍊濋弻娑㈠焺閸忊晜鍨剁粋宥夊Χ婢跺鍘搁梺绋挎湰缁嬫垿顢氬鍛＜闁逞屽墴閸┾偓?
    if let Some(stopped_pid) = crate::syscall::ptrace_stop_for_wait(wpid) {
    // WIFSTOPPED 闂傚倸鍊烽懗鍓佸垝椤栫偐鈧箓宕奸妷銉︽К闂佸搫绋侀崢濂告倿閸偁浜滈柟杈剧稻绾墎绱掑☉妯肩缂佽鲸甯楀蹇涘Ω瑜嶉崥绠價ace 闂傚倸鍊风欢姘焽缂佹ü绻嗛柛銉墮绾惧潡鏌曢崼婵囧櫝闁哄绉电换娑㈠幢濡闉嶉梺?wait 闂傚倷娴囧畷鍨叏閺夋嚚褰掑磼閻愭彃鍋嶉梺鎯х箰濠€杈ㄧ▔瀹ュ鐓熼柡鍌氱仢閹垿鏌￠崪浣稿妞ゎ叀娉曢幑鍕惞閻熼偊鏆ら梻?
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
            // found_child 闂傚倸鍊风粈渚€骞夐敓鐘冲仭妞ゆ牗绋撻々鍙夌節婵犲倻澧遍柡浣割儐閵囧嫰寮村Δ鈧禍鐐節绾版ǚ鍋撻幇浣告婵炲濯寸粻鎾诲箰婵犲啫绶為悘鐐垫櫕閸樻捇姊?wpid 闂傚倸鍊烽悞锕傛儑瑜版帒绀夌€光偓閳ь剟鍩€椤掍礁鍤柛鎾跺枛楠炲啴宕崟銊︾€婚梺褰掑亰閸樺搫顫濋敃鈧埞鎴︽倷閺夋垹浠搁梺绯曟櫅閸熸潙顕ｆ繝姘у璺侯儑閸橆亪姊虹化鏇炲⒉妞ゃ劌鐗愰崐鎾⒒娴ｅ湱婀介柛濠冩礀铻炴繛鍡樻尭缁狀垶鏌涘☉鍗炲季闁告艾顑夐悡顐﹀炊閵婏妇顦梺缁樹緱濞咁湩itpid(闂傚倸鍊烽懗鍫曗€﹂崼銏″床婵°倐鍋撻柕鍡樺浮瀹曠兘顢橀悩娈挎Ц?pid)
            // 闂傚倸鍊风粈渚€骞栭锕€鐤い鏍仜绾惧潡鏌ゅù瀣澒闁稿鎸搁～婵嬪Ψ閵壯傜磿闂?pid 濠电姷鏁搁崑鐐哄垂閸洖绠伴柛婵勫劤閻捇鏌熺紒銏犳灍闁稿鍊濋弻鏇熺箾閻愵剚鐝旈梺?闂備浇顕уù鐑藉箠閹捐绠熼梽鍥Φ閹版澘绀冩い顓烆儐濡炶棄顕ｆ禒瀣垫晣闁绘劙娼ч幗?闂傚倸鍊搁崐鎼佸磹閹间焦鍋嬮煫鍥ㄧ☉绾剧粯绻涢幋娆忕仾闁稿鍊栫换娑㈠幢濡搫顫嶆繛瀛樺殠閸婃牜鎹㈠☉銏犵闁绘劘灏欓崝浼存⒑閸濆嫯顫﹂柛濠冪箞瀵濡搁妷銏☆潔濠碘槅鍨伴悘婵嬵敂椤撶姷纾藉ù锝呮惈閸旓箓鏌涚€ｎ偅灏板ǎ鍥э躬閹瑩顢旈崟銊ヤ壕闁哄稁鐏涢敐澶婄闁哄啠鍋撶€规洘鐓￠弻鐔告綇閸撗呮殸闂?ECHILD 闂傚倸鍊风粈渚€宕ョ€ｎ亶鐔嗘慨妞诲亾闁诡垰鐭傚畷鎺戭潩閼测晛濮烘俊鐐€曠换鎰偓姘槻椤洭鍩￠崨顔规嫽闂侀€炲苯澧存鐐叉喘椤㈡瑩鎮欓浣烘В闂傚倸鍊搁崐鎼佸磹閹间礁鐤柟鍓佺摂閺佸鎲搁弮鍫澪?
            if wpid == -1 || p.pid == wpid as u32 {
            // 闂備焦瀵х粙鎴︽偋閸℃稑绠氬〒姘ｅ亾??fg 濠电偞鍨堕幐鎾磻閹炬枼妲堥柟鍨暕缁ㄥ鏌涢幋顖滅瘈鐎规洖鐖奸幃娆戔偓娑櫳戝В鍡樼箾鏉堝墽绋荤紒顔肩墢缁參鎮㈢粙娆惧殼濠殿喗蓱閸撴岸 ?shell 闂備礁鎲￠妵娑㈠礈濠靛鏁嗛柟缁㈠枛??block_and_restart闂備焦瀵х粙鎴λ囬銏犵劦?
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
    // WUNTRACED闂傚倸鍊烽悞锔锯偓绗涘懐鐭欓柟鐑樻尵閳瑰秵绻涘顔绘倣缂傚秵鐗犻弻銊╁即閻愭祴鍋撻崫銉ヮ棜缂備焦顭囩弧鈧繝鐢靛Т閸婃悂顢旈幘顔界厱闁规崘宕甸悾娲煛瀹€瀣М濠碘剝鎮傛俊鐑藉Ψ椤旂粯鍋呴梻鍌欒兌閸庣敻宕滃┑瀣仭闁挎洍鍋撴い顓炴川閹风姴霉鐎ｎ偒娼旀繝娈垮枟閿曨偆寰婃ィ鍐╁亗闁绘绮埛鎴︽煕濞戞﹫鍔熼柟铏姍閺屾盯濡歌閺嗩剟鏌?wait 闂傚倸鍊峰ù鍥Υ閳ь剟鏌涚€ｎ偅宕岄柡灞剧洴椤㈡洟鏁愰崱娆樻О闂備浇澹堢亸娆愮箾閳ь剟鏌＄仦璇插闁宠棄顦灒闁绘挸瀵掗弳顏嗙磽?reap闂傚倸鍊烽悞锔锯偓绗涘懐鐭欓柟瀵稿仧闂勫嫰鏌￠崘銊モ偓鑽ょ矆婵犲洦鐓涢柛鎰剁到娴滃墽绱撴担鍓插剰妞わ富鍨堕敐鐐测攽鐎ｅ灚鏅ｉ梺缁樺姈婢瑰棛鏁☉銏♀拻濞达絽鎲￠崯鐐烘偨椤栨粌鏋涙い銏＄懇楠炲洭顢欑粵瀣稐婵犳鍠楅…鍫濃枖濞戞粎绠?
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
                    // 闂傚倷绀侀幖顐λ囬锕€鐤炬繝濠傛噽閻瑩鏌熼幑鎰靛殭闁绘挻绻堥弻銈吤圭€ｎ偅鐝栧┑?ProcState 闂傚倸鍊风粈渚€骞夐敓鐘冲仭妞ゆ牗绋撻々鍙夌節婵犲倸鏋﹂柤?spawn(2)/exit 闂傚倸鍊风粈渚€骞楀鍫濈；闁硅揪绠戠壕瑙勭節闂堟侗鍎忛柣銈庡櫍閹鏁愭惔鈩冪亶闂佺顑呴ˇ鐢稿蓟閻旂⒈鏁嶆繛鎴烇供濡棛绱撴担鍝勑€规洜鏁稿Σ?1)/exit(4)/
                    if p
                    // zombie(3) 闂傚倸鍊风粈渚€骞栭锕€鐤柟鎯版閺勩儵鏌″搴ｄ汗婵炲樊浜滈柨銈嗕繆閵堝倸浜惧┑鈽嗗亝閿曘垽骞冩禒瀣垫晬闁挎繂鎳忛悘鎾剁磽娴ｆ彃浜炬繝銏ｅ煐閸旀牠宕戦敐澶嬪€甸柨婵嗙凹缁ㄥ鏌￠崱妯兼噰闁诡喗顨婇幃鐑藉箥椤曞棛绀婇梻浣告贡閹虫挾鈧矮鍗抽妴浣糕槈濮楀棙鍍甸柡澶婄墐閺呮繂鐣垫担绯曟斀闁绘劕妯婇崵鐔封攽椤旂⒈鍤熼柤娲憾閹虫牠鍩￠崘顏嗘殽濠电姰鍨煎▔娑㈡儔閼测晛顥氬┑鍌氭啞閸婂灚绻涢幋鐑嗕痪妞ゅ繐娴傞弳顖炴⒒閸屾瑧鍔嶉悗绗涘懐鐭欓柟鐑樻尵閳瑰秵绻涘顔绘倣缂傚秵鐗犻弻銊╁即閻愭祴鍋撻幖浣瑰殝鐟滅増甯楅悡蹇涙煕椤愶絿绠ユ俊鍙夋倐閺岋繝宕担鐑藉仐闂佸搫鏈粙鎴︼綖濠靛鏁嗛柍褜鍓熼、妤呭閳ヨ尙绠氬┑掳鍊愰崑鎾绘煟濡も偓閿曪妇鍒掑▎鎰瘈闁搞儜鍐崺婵＄偑鍊栭幐楣冨磻濞戙垺鍤€?Running闂?                    // 闂傚倸鍊烽悞锕€顪冮幐搴ｎ洸婵犲﹤鐗滈弫鍕熆鐠哄ソ鈥斥槈閵忊晜鏅㈤梺鍛婃处閸撴瑦绂嶉悡搴樻斀閹烘娊宕愰幘鍓佺焼濞达絿鎳撻崝鏃堟⒒閸屾瑧绐旀繛浣冲吘娑樜旈崨顔煎壎闂佺粯鎸哥€垫帡鎮為懞銉ｄ簻闁哄稁鍋勬禒锕傛煕鎼淬垹鐏撮柡宀嬬到铻ｉ悹鎭掑妿缂堥亶姊洪崨濠忎緵闁告挻鐟╅崺?runtime 濠电姷鏁搁崑鐐哄垂閸洖绠伴柛婵勫劤閻捇鏌ｉ姀銏╂毌闁稿鎸鹃幉鎾礋椤愩垺鎳欏┑鐘殿暯閸撴繂顭囧▎鎿冩晣濠靛倻顭堥柋鍥ㄣ亜閹扳晛鐏い鏂哄亾闂傚倸鍊风粈渚€骞夐敍鍕殰闁搞儺鍓欑壕褰掓煙閹规劕鐓愰悗姘煼閺岋綁寮崒姘粯缂佹儳褰炵划娆撳蓟濞戔懇鈧箓骞嬪┑鍛板焻闂備礁鎲￠弻锝夊磿閻㈢钃熼柡鍥ュ灩楠炪垺淇婇妶鍌氫壕闂侀€炲苯澧繝鈧柆宥呯劦妞ゆ巻鍋撻柣蹇旀皑閸掓帗鎯旈妸锕€鍓﹀銈呯箰濡瑥鐣锋径鎰厪濠电偛鐏濋悘顏堟煟閹捐泛鈻堟慨濠呮缁辨帒顫滈崱娆忓Ъ闂備胶纭堕弲婊堟偋閻樿鏄ラ柍?                    // 闂傚倷娴囬褎顨ョ粙鍖¤€块梺顒€绉寸壕濠氭煟閹邦剚鈻曟繛鎾愁煼閺屾稑鐣濋埀顒勫磻濞戞氨涓嶉柟鎯板Г閻撳繐鈹戦悙鑼虎闁告梹鎸抽弻娑㈠Χ閸愩劉鍋撳┑瀣摕闁靛鍎Σ鍫熺箾閸℃ê鐒鹃柡鍡忊偓鏂ユ斀闁绘﹩鍋勬禍鐐箾閹炬潙鐒归柛瀣尵閳ь剝顫夊ú鈺冪礊娓氣偓閵嗕礁鈽夊Ο閿嬫杸闂佸壊鍋侀崺鍕触鐎ｎ喗鈷戦柤濮愬€曟禒锔剧磼鐎ｎ偄鐏撮柟顖氼槹缁虹晫绮欓崹顔藉劒闂佺澹堥幓顏嗗緤閸ф鍎?=> Running闂傚倸鍊烽悞锔锯偓绗涘懐鐭欓柟杈鹃檮閸ゆ劖銇勯弽顐粶闁活厽顨婇悡顐﹀炊閵娧€濮囬梺鎶芥敱閹瑰洭骞冭ぐ鎺戠倞鐟滃酣鍩㈤弴銏＄厸?=> Sleeping闂?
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