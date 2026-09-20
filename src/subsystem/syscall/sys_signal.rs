// sys_signal.rs 鈥?POSIX signal syscalls: kill / sigaction / sigprocmask /
//                 sigreturn / sigrestorer + deliver_signals entry point

use super::*;

// -----------------------------------------------------------------------
// Signal mask constants (POSIX)
// -----------------------------------------------------------------------
pub const SIG_BLOCK: u32 = 0;
pub const SIG_UNBLOCK: u32 = 1;
pub const SIG_SETMASK: u32 = 2;

// -----------------------------------------------------------------------
// Signal frame: saved user register set, pushed onto the user stack before
// branching to a signal handler.  #[repr(C)] fixes the layout so sigreturn
// can read it back byte-for-byte.
// -----------------------------------------------------------------------
#[repr(C)]
#[derive(Clone, Copy)]
struct SigFrame {
    rip: u64,
    rsp: u64,
    rflags: u64,
    rax: u64,
    rbx: u64,
    rcx: u64,
    rdx: u64,
    rsi: u64,
    rdi: u64,
    rbp: u64,
    r8: u64,
    r9: u64,
    r10: u64,
    r11: u64,
    r12: u64,
    r13: u64,
    r14: u64,
    r15: u64,
    saved_blocked: u64,
    signo: u64,
}
const SIGFRAME_BYTES: usize = core::mem::size_of::<SigFrame>();

// -----------------------------------------------------------------------
// sys_kill(pid, sig)
//
// pid > 0  瀹氬悜鎶曢€掔粰鍗曚釜杩涚▼
// pid == 0 骞挎挱缁欏綋鍓嶈繘绋嬫墍鍦ㄨ繘绋嬬粍
// pid < 0  骞挎挱缁?|pid| 杩涚▼缁勶紙killpg 渚濊禆锛?//
// Ȩ  ģ ͣ v1   Ȩ    root ??kill    ⣻   root      kill ͬ  ??//   ͬ uid    ̣ tty   Ȩ    ??kill ǰ̨ Ự     tty-design   9 P3  ??// -----------------------------------------------------------------------
fn kill_caller_identity() -> (u32, u32) {
///         ݣ      (uid, sid)    ??kill Ȩ   ж ??
    let me = crate::sched::current_pid();
    let procs = process::table_locked();
    match procs.iter().find(|p| p.pid == me) {
        Some(p) => (p.creds.uid, if p.sid == 0 { p.pid } else { p.sid }),
        None => (0, 0),
    }
}

fn kill_permitted(me_uid: u32, me_sid: u32, targets: &[u32], sig: u32) -> bool {
///   Ŀ??pid  б ??kill Ȩ ޼ 飺ȫ      ŷ ??true??
    if me_uid == 0 {
        return true;
    }
    let procs = process::table_locked();
    // 缁堢椹卞姩璞佸厤锛歝onsole pty 鐨?master 鎸佹湁鑰咃紙tty 杩涚▼锛夊鍓嶅彴缁勭殑
    let me = crate::sched::current_pid();
    // 缁堢淇″彿锛坁C/^\/^Z/SIGCONT锛変笉鍙?uid/浼氳瘽闄愬埗鈥斺€旂粓绔槸鐗规潈璺緞锛?    // 闄嶆潈鍚庣殑 tty 浠嶅繀椤昏兘缁堟/鍋滄鍓嶅彴浣滀笟銆?
    let is_tty_sig = matches!(sig, 2 | 3 | 18 | 20); // SIGINT/QUIT/CONT/TSTP
    if is_tty_sig && crate::pty::pty_owner_is(0, me) {
        let fg = crate::pty::pty_get_fg_pid(0);
        if fg != 0 {
            let all_fg = targets.iter().all(|&pid| {
                procs
                    .iter()
                    .find(|p| p.pid == pid && p.is_alive())
                    .map(|t| t.pid == fg || proc_group(t) == fg)
                    .unwrap_or(false)
            });
            if all_fg {
                return true;
            }
        }
    }
    for &pid in targets {
        match procs.iter().find(|p| p.pid == pid && p.is_alive()) {
            Some(t) => {
                let t_sid = if t.sid == 0 { t.pid } else { t.sid };
                if t_sid != me_sid && t.creds.uid != me_uid {
                    return false;
                }
            }
            None => return false,
        }
    }
    true
} pub(super) fn sys_kill(pid: i32, sig: u32) -> i32 {
    let (me_uid, me_sid) = kill_caller_identity();
    if sig == 0 {
        let exists = if pid > 0 {
            process::table_locked().iter().any(|p| p.pid == pid as u32 && p.is_alive())
        } else {
            let gid = effective_group(pid);
            process::table_locked()
                .iter()
                .any(|p| p.is_alive() && proc_group(p) == gid)
        };
        if !exists {
            return ESRCH;
        }
        let probe: alloc::vec::Vec<u32> = if pid > 0 {
            alloc::vec![pid as u32]
        } else {
            let gid = effective_group(pid);
            process::table_locked()
                .iter()
                .filter(|p| p.is_alive() && proc_group(p) == gid)
                .map(|p| p.pid)
                .collect()
        };
        return if kill_permitted(me_uid, me_sid, &probe, 0) { 0 } else { EPERM };
    }
    if sig >= process::NSIG as u32 {
        return EINVAL;
    }

    if sig == process::SIGKILL {
        let exists = if pid > 0 {
            process::table_locked().iter().any(|p| p.pid == pid as u32 && p.is_alive())
        } else {
            let gid = effective_group(pid);
            process::table_locked()
                .iter()
                .any(|p| p.is_alive() && proc_group(p) == gid)
        };
        if !exists {
            return ESRCH;
        }
        let mut sk_members: alloc::vec::Vec<u32> = if pid > 0 {
            alloc::vec![pid as u32]
        } else {
            let gid = effective_group(pid);
            process::table_locked()
                .iter()
                .filter(|p| p.is_alive() && proc_group(p) == gid)
                .map(|p| p.pid)
                .collect()
        };
        if !kill_permitted(me_uid, me_sid, &sk_members, sig) {
            return EPERM;
        }
        if pid > 0 {
            let _ = process::exit(pid as u32, 128 + sig as i32);
            wake_parent_of(pid as u32);
        } else {
            for m in sk_members {
                let _ = process::exit(m, 128 + sig as i32);
                wake_parent_of(m);
            }
        }
        return 0;
    }

    let mut procs = process::table_locked();
    let targets: alloc::vec::Vec<u32> = if pid > 0 {
        let exists = procs.iter().any(|p| p.pid == pid as u32 && p.is_alive());
        if !exists {
            return ESRCH;
        }
        alloc::vec![pid as u32]
    } else {
        let gid = effective_group(pid);
        procs
            .iter()
            .filter(|p| p.is_alive() && proc_group(p) == gid)
            .map(|p| p.pid)
            .collect()
    };
    drop(procs);
    // Ȩ ޼       ⣺kill_permitted  ڲ    ý  ̱            õ       ??
    if !kill_permitted(me_uid, me_sid, &targets, sig) {
        return EPERM;
    }
    let mut procs = process::table_locked();
    let mut blocked = alloc::vec::Vec::new();
    for tid in targets {
        let target = match procs.iter_mut().find(|p| p.pid == tid && p.is_alive()) {
            Some(p) => p,
            None => continue,
        };
        if (sig == process::SIGTSTP || sig == process::SIGSTOP)
        // 浣滀笟鎺у埗锛歋IGTSTP/SIGSTOP 榛樿鍔ㄤ綔 = 鍋滄锛堟棤 handler 鏃讹級锛?        // SIGCONT = 缁х画銆備笉鍦?pending 閲屾帓闃燂紝绔嬪嵆浣滅敤杩涚▼鐘舵€併€?
            && target.sig_handlers[sig as usize] == process::SIG_DFL
        {
            if target.state != process::ProcState::Zombie {
                target.state = process::ProcState::Stopped;
                for t in target.threads.iter_mut() {
                    if t.state != process::ThreadState::Exited {
                        t.state = process::ThreadState::Blocked;
                    }
                }
                drop(procs);
                wake_parent_of(tid);
                procs = process::table_locked();
            }
            continue;
        }
        if sig == process::SIGCONT {
            if target.state == process::ProcState::Stopped {
                target.state = process::ProcState::Running;
                for t in target.threads.iter_mut() {
                // 绾跨▼涓嶅湪姝ゆ敼鐘舵€侊細wake_thread 缁熶竴鍋?Blocked鈫扲unnable+鍏ラ槦銆?                // 鑻ュ湪姝ゅ厛缃?Runnable锛寃ake_thread 鐨?Blocked 妫€鏌ヤ細澶辫触鑰屾紡鍏ラ槦锛?                // 绾跨▼灏?Runnable 鍗翠笉鍦ㄨ繍琛岄槦鍒?鈫?杩涚▼鍗℃锛坰leep 琚?^Z/bg 鍚庝笉鎭㈠锛夈€?
                    if t.state == process::ThreadState::Blocked {
                        blocked.push((target.pid, t.tid));
                    }
                }
            }
            // 娓呮帀娈嬬暀鐨?stop 璇锋眰
            target.sig_pending &= !(1u64 << process::SIGTSTP) & !(1u64 << process::SIGSTOP);
            continue;
        }
        target.sig_pending |= 1u64 << sig;
        for t in target.threads.iter_mut() {
            if t.state == process::ThreadState::Blocked {
                blocked.push((target.pid, t.tid));
            }
        }
        if target.state == process::ProcState::Sleeping {
            target.state = process::ProcState::Running;
        }
    }
    drop(procs);
    for (wpid, wtid) in blocked {
        crate::sched::wake_thread(wpid, wtid);
    }
    0
}

fn proc_group(p: &process::Process) -> u32 {
/// 杩涚▼鐨?鏈夋晥杩涚▼缁?锛歱gid 涓?0 鏃舵寜鑷韩 pid 鎴愮粍锛圥OSIX 鏈叆缁勮涔夛級銆?
    if p.pgid == 0 { p.pid } else { p.pgid }
}

fn effective_group(pid: i32) -> u32 {
/// kill 鍙傛暟鎹㈢畻鏈夋晥杩涚▼缁?id锛歱id==0 鈫?鑷韩缁勶紱pid<0 鈫?|pid|銆?
    if pid == 0 {
        let me = crate::sched::current_pid();
        let mut g = me;
        let procs = process::table_locked();
        if let Some(p) = procs.iter().find(|p| p.pid == me) {
            g = proc_group(p);
        }
        g
    } else {
        pid.unsigned_abs()
    }
}

///   ǰ     Ƿ    δ    δ     Ե  źţ   ҵ  ?? ն  ź  ã ??///     ϵͳ   û  Ѻ ݴ˷ ??EINTR     trap     ·  ??deliver_signals
pub fn has_pending_unignored() -> bool {
/// 澶勭悊榛樿鍔ㄤ綔锛圫IGINT/QUIT/TSTP 绛夛級锛岄伩鍏嶉噸鏀惧悗鍐嶆闃诲鍚炴帀淇″彿銆?
    let slot = crate::syscall::current_proc_slot();
    let procs = process::table_locked();
    let p = &procs[slot];
    for s in 0..process::NSIG {
        if s == process::SIGKILL as usize || s == process::SIGSTOP as usize {
            continue;
        }
        if s == process::SIGCHLD as usize {
            continue; // SIGCHLD ??wait    ѣ       read
        }
        let h = p.sig_handlers[s];
        if h != process::SIG_IGN && (p.sig_pending >> s) & 1 == 1 {
            return true;
        }
    }
    false
}

fn wake_parent_of(pid: u32) {
    let mut targets = alloc::vec::Vec::new();
    {
        let mut procs = process::table_locked();
        let ppid = match procs.iter().find(|p| p.pid == pid) {
            Some(p) => p.ppid,
            None => return,
        };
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
}

pub(super) fn sys_sigaction(sig: u32, handler: u64) -> i32 {
    if sig == 0 || sig >= process::NSIG as u32 {
        return EINVAL;
    }
    if sig == process::SIGKILL {
        return EINVAL;
    }
    let slot = current_proc_slot();
    let mut procs = process::table_locked();
    let old = procs[slot].sig_handlers[sig as usize];
    procs[slot].sig_handlers[sig as usize] = handler as u64;
    old as i32
}

pub(super) fn sys_sigrestorer(addr: u64) -> i32 {
    let slot = current_proc_slot();
    process::table_locked()[slot].sig_restorer = addr as u64;
    0
}

pub(super) fn sys_sigprocmask(how: u32, set: u32) -> i32 {
    let slot = current_proc_slot();
    let mut procs = process::table_locked();
    let old = procs[slot].sig_blocked;
    let set = (set as u64) & !(1u64 << process::SIGKILL);
    let new = match how {
        SIG_BLOCK => old | set,
        SIG_UNBLOCK => old & !set,
        SIG_SETMASK => set,
        _ => return EINVAL,
    };
    procs[slot].sig_blocked = new;
    old as i32
}

pub(super) fn sys_sigreturn() -> i32 {
    let fr = current_trapframe();
    if fr.is_null() {
        return EFAULT;
    }
    let slot = current_proc_slot();
    let mut procs = process::table_locked();
    let pd = procs[slot].page_dir;

    let usp = unsafe { (*fr).rsp };
    let mut buf = [0u8; SIGFRAME_BYTES];
    for i in 0..SIGFRAME_BYTES {
        match vmm::translate(&pd, usp + i as u64) {
            Some(phys) => buf[i] = unsafe { *vmm::phys_win(phys) },
            None => return EFAULT,
        }
    }
    let sf = unsafe { core::ptr::read_unaligned(buf.as_ptr() as *const SigFrame) };

    // A signal frame is user-controlled memory.  Only restore a canonical
    // user instruction/stack context; otherwise sigreturn can manufacture a
    // ring-3 frame that returns into kernel text or privileged flags.
    if sf.rip < vmm::USER_BASE
        || sf.rip >= vmm::USER_MAX
        || sf.rsp < vmm::USER_BASE
        || sf.rsp >= vmm::USER_MAX
        || sf.rflags & ((1 << 12) | (1 << 13) | (1 << 14) | (1 << 17)) != 0
        || sf.rflags & 2 == 0
        || !vmm::is_user_page_mapped(&pd, sf.rip)
        || !vmm::is_user_page_mapped(&pd, sf.rsp)
    {
        return EFAULT;
    }

    procs[slot].sig_blocked = sf.saved_blocked;

    unsafe {
        let f = &mut *fr;
        f.rip = sf.rip;
        f.rsp = sf.rsp;
        f.rflags = sf.rflags;
        f.rax = sf.rax;
        f.rbx = sf.rbx;
        f.rcx = sf.rcx;
        f.rdx = sf.rdx;
        f.rsi = sf.rsi;
        f.rdi = sf.rdi;
        f.rbp = sf.rbp;
        f.r8 = sf.r8;
        f.r9 = sf.r9;
        f.r10 = sf.r10;
        f.r11 = sf.r11;
        f.r12 = sf.r12;
        f.r13 = sf.r13;
        f.r14 = sf.r14;
        f.r15 = sf.r15;
    }
    unsafe { (*fr).rax as i32 }
}

// -----------------------------------------------------------------------
// deliver_signals 鈥?called at trap exit, before returning to ring-3
// -----------------------------------------------------------------------
pub fn deliver_signals(frame: *mut TrapFrame) {
    if frame.is_null() {
        return;
    }
    let f = unsafe { &mut *frame };
    if f.cs & 3 != 3 {
        return;
    }

    let slot = current_proc_slot();
    loop {
        let (sig, handler, pid) = {
            let mut procs = process::table_locked();
            let deliverable = procs[slot].sig_pending & !procs[slot].sig_blocked;
            if deliverable == 0 {
                return;
            }
            let sig = deliverable.trailing_zeros();
            procs[slot].sig_pending &= !(1u64 << sig);
            (sig, procs[slot].sig_handlers[sig as usize], procs[slot].pid)
        };
        if handler == process::SIG_IGN {
            continue;
        }
        if handler == process::SIG_DFL {
            if sig == process::SIGCHLD {
                continue;
            }
            let _ = process::exit(pid, 128 + sig as i32);
            wake_parent_of(pid);
            return;
        }
        deliver_to_handler(slot, sig, handler, f);
        return;
    }
}

fn deliver_to_handler(slot: usize, sig: u32, handler: u64, f: &mut TrapFrame) {
    let (restorer, saved_blocked, pid) = {
        let mut procs = process::table_locked();
        let restorer = procs[slot].sig_restorer;
        let saved_blocked = procs[slot].sig_blocked;
        let pid = procs[slot].pid;
        procs[slot].sig_blocked |= 1u64 << sig;
        (restorer, saved_blocked, pid)
    };

    let sf = SigFrame {
        rip: f.rip,
        rsp: f.rsp,
        rflags: f.rflags,
        rax: f.rax,
        rbx: f.rbx,
        rcx: f.rcx,
        rdx: f.rdx,
        rsi: f.rsi,
        rdi: f.rdi,
        rbp: f.rbp,
        r8: f.r8,
        r9: f.r9,
        r10: f.r10,
        r11: f.r11,
        r12: f.r12,
        r13: f.r13,
        r14: f.r14,
        r15: f.r15,
        saved_blocked,
        signo: sig as u64,
    };

    let mut sp = f.rsp;
    sp -= SIGFRAME_BYTES as u64;
    let frame_addr = sp;
    let sf_bytes =
        unsafe { core::slice::from_raw_parts(&sf as *const SigFrame as *const u8, SIGFRAME_BYTES) };
    if unsafe { copy_to_user(frame_addr, sf_bytes) }.is_err() {
        let _ = process::exit(pid, 128 + sig as i32);
        wake_parent_of(pid);
        return;
    }

    sp -= 8;
    let ret_addr = sp;
    let _ = unsafe { copy_to_user(ret_addr, &restorer.to_le_bytes()) };

    f.rip = handler;
    f.rsp = sp;
    f.rdi = sig as u64;
}
