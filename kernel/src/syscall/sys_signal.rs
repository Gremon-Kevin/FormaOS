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
    /// 存量修复(信号帧 FPU):1 = 帧内携带有效 FPU 状态,0 = 线程从未
    /// 用过 FPU。此前信号帧仅 GPR——handler 内任何 SSE/AVX 使用会覆盖
    /// 被打断上下文的 FPU 状态且不可恢复(媒体/AI 主循环+信号组合必踩)。
    fpu_saved: u64,
    /// 完整 XSAVE 保存区(64 字节对齐,repr(C) 自动填充到 192 偏移)。
    fpu: crate::process::FpuState,
    /// SA_SIGINFO 兼容块(128B,Linux siginfo_t 布局:si_signo/si_errno/
    /// si_code + 填充)。统一三参投递:rdi=signo、rsi=本块用户地址、
    /// rdx=0。单参 handler 忽略多余寄存器;sudo-rs 的 Stream 信号处理器
    /// 直接解引用 rsi,缺此块其事件循环收不到 SIGCHLD。
    siginfo: [u8; 128],
}
const SIGFRAME_BYTES: usize = core::mem::size_of::<SigFrame>();

/// sigreturn 恢复前校验用户可控的 FPU 保存区:非法帧直接拒绝——否则
/// 构造的 XSTATE_BV/MXCSR 可让内核 xrstor/fxrstor #GP 崩溃。
/// 正常帧由内核 deliver_to_handler 产生,天然通过。
fn fpu_frame_sane(bytes: &[u8]) -> bool {
    if crate::fpu::xsave_enabled() {
        let bv = u64::from_le_bytes(bytes[512..520].try_into().unwrap());
        // XSTATE_BV 必须 ⊆ XCR0 掩码。
        if bv & !crate::fpu::xsave_mask() != 0 {
            return false;
        }
        // 保留头（520..576，含 XCOMP_BV 与 XSAVE header reserve）必须为零
        // （legacy 非压缩布局）。520..524 也是 XCOMP_BV 的一部分，漏检它们
        // 会让低 4 字节非零的“合法”帧照样让内核 XRSTOR #GP。
        if bytes[520..576].iter().any(|&b| b != 0) {
            return false;
        }
    }
    // FXSAVE 兼容区:保留位 464..512 与 MXCSR 高 16 位必须为零。
    if bytes[464..512].iter().any(|&b| b != 0) {
        return false;
    }
    if bytes[26..28] != [0, 0] {
        return false;
    }
    true
}

// -----------------------------------------------------------------------
// sys_kill(pid, sig)
//
// pid > 0  定向投递给单个进程。
// pid == 0 骞挎挱缁欏綋鍓嶈繘绋嬫墍鍦ㄨ繘绋嬬粍
// pid < 0  骞挎挱缁?|pid| 杩涚▼缁勶紙killpg 渚濊禆锛?//
// Ȩ  ģ ͣ v1   Ȩ    root ??kill    ⣻   root      kill ͬ  ??//   ͬ uid    ̣ tty   Ȩ    ??kill ǰ̨ Ự     tty-design   9 P3  ??// -----------------------------------------------------------------------
fn kill_caller_identity() -> (u32, u32) {
///         ݣ      (uid, sid)    ??kill Ȩ   ж ??
    let me = crate::sched::current_pid();
    let procs = process::table_locked();
    match procs.iter().find(|p| p.pid == me) {
        Some(p) => (p.creds.euid, if p.sid == 0 { p.pid } else { p.sid }),
        None => (0, 0),
    }
}

fn kill_permitted(me_uid: u32, me_sid: u32, targets: &[u32], sig: u32) -> bool {
///   Ŀ??pid  б ??kill Ȩ ޼ 飺ȫ      ŷ ??true??
    if me_uid == 0 {
        return true;
    }
    let procs = process::table_locked();
    // 终端驱动免除：console pty 的 master 持有者（tty 进程）对前台进程组的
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
                if t_sid != me_sid && t.creds.euid != me_uid {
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
        // 作业控制：SIGTSTP/SIGSTOP 默认动作=停止（无 handler 时）；SIGCONT=继续，不排队，立即作用状态。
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
                // 线程不在此改状态：wake_thread 统一做 Blocked→Runnable+入队（若先置 Runnable 会失败）。
                    if t.state == process::ThreadState::Blocked {
                        blocked.push((target.pid, t.tid));
                    }
                }
            }
            // 清掉残留的 stop 请求。
            target.sig_pending &= !(1u64 << process::SIGTSTP) & !(1u64 << process::SIGSTOP);
            continue;
        }
        let mut info = process::SigInfo::user();
        info.sender = crate::sched::current_pid();
        info.uid = me_uid as u32;
        if enqueue_signal(target, sig, info) || sig < process::SIGRTMIN {
            // 实时队列满时 kill 语义允许丢弃；标准信号 enqueue 恒成功。
            target.sig_pending |= 1u64 << sig;
        }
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
/// 进程的有效进程组：pgid 为 0 时按自身 pid 成组（POSIX 未入组语义）。
    if p.pgid == 0 { p.pid } else { p.pgid }
}

fn effective_group(pid: i32) -> u32 {
/// kill 参数换算有效进程组 id：pid==0 → 自身组；pid<0 → |pid|。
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
    // 处理默认动作（SIGINT/QUIT/TSTP 等），避免重放后再阻塞吞掉信号。
    let Some(slot) = crate::syscall::current_proc_slot() else { return false; };
    let procs = process::table_locked();
    let p = &procs[slot];
    for s in 0..process::NSIG {
        if s == process::SIGKILL as usize || s == process::SIGSTOP as usize {
            continue;
        }
        let h = p.sig_handlers[s];
        // SIGCHLD 的默认动作是"忽略"：没有装处理函数（SIG_DFL/SIG_IGN）时
        // 不能拿它打断阻塞 syscall，否则父进程每次 read/poll 都会被已经
        // 回收的 SIGCHLD 反复 EINTR。装了真实处理函数时按 POSIX 语义
        // 打断（zsh 的 sigsuspend 等作业等待依赖这一点）。
        if s == process::SIGCHLD as usize
            && (h == process::SIG_DFL || h == process::SIG_IGN)
        {
            continue;
        }
        // 存量修复:被 sigprocmask 阻塞的信号不得中断阻塞 syscall(POSIX)
        // ——此前不看 sig_blocked,屏蔽的 SIGTERM 也能让阻塞的 read 假
        // EINTR,且每次真实事件重复触发。
        if h != process::SIG_IGN
            && (p.sig_pending >> s) & 1 == 1
            && (p.sig_blocked >> s) & 1 == 0
        {
            return true;
        }
    }
    false
}

pub(super) fn raise_sigpipe() {
    let Some(slot) = current_proc_slot() else { return };
    let (h, pid) = {
        let procs = process::table_locked();
        (procs[slot].sig_handlers[process::SIGPIPE as usize], procs[slot].pid)
    };
    if h == process::SIG_DFL {
        let _ = process::exit(pid, 128 + process::SIGPIPE as i32);
        wake_parent_of(pid);
    } else if h != process::SIG_IGN {
        // 有 handler：置 pending，trap 出口投递；write 仍返回 EPIPE。
        let _ = process::try_with_table(|procs| {
            procs[slot].sig_pending |= 1u64 << process::SIGPIPE;
        });
    }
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

/// `sigsuspend_hit()`：查询并清除“自上次查询以来是否有真实 handler 被投递”。
///
/// 用户态 `sigsuspend` 的写法（libsystem）：
///   sigprocmask(SETMASK, set, &old)   // 临时掩码；此时到达的信号会在
///                                     // 本次 syscall 出口投递 handler
///   loop { if (sigsuspend_hit()) break;
///          nanosleep(10ms);           // 信号在睡眠中到达 → EINTR
///          if (errno == EINTR) break; }
///   sigprocmask(SETMASK, &old, NULL); return -1/EINTR;
///
/// 这样不依赖内核阻塞 syscall 的“从头重放”路径，也没有 wake/投递之间的
/// 竞态；最坏延迟 10ms，POSIX 语义（handler 先执行、sigsuspend 返回
/// EINTR）保持不变。
pub(super) fn sys_sigsuspend_hit() -> i32 {
    crate::process::try_with_table(|procs| {
        current_proc_slot().map(|s| {
            let hit = procs[s].sigsuspend_hit;
            procs[s].sigsuspend_hit = false;
            hit as i32
        }).unwrap_or(0)
    }).unwrap_or(0)
}

pub(super) fn sys_sigaction(sig: u32, handler: u64) -> i32 {
    if sig == 0 || sig >= process::NSIG as u32 {
        return EINVAL;
    }
    if sig == process::SIGKILL {
        return EINVAL;
    }
    // 存量修复(安全):handler 是用户给的裸地址,此前直接写进 sig_handlers
    // 并作为 iret 的返回目标。非规范地址让 ring 0 执行 iretq 时触发 #GP,
    // exc_gp 见 f.cs&3==0 → crash_dump()+hlt——普通用户一次 sigaction 即可
    // 让整机停机。只接受 SIG_DFL/SIG_IGN 哨兵或 [USER_BASE, USER_MAX) 内的
    // 用户态地址。
    if handler != process::SIG_DFL
        && handler != process::SIG_IGN
        && (handler < vmm::USER_BASE || handler >= vmm::USER_MAX)
    {
        return EFAULT;
    }
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let mut procs = process::table_locked();
    let old = procs[slot].sig_handlers[sig as usize];
    procs[slot].sig_handlers[sig as usize] = handler as u64;
    old as i32
}

/// SA_ONSTACK：handler 在 sigaltstack 上执行（栈溢出场景可用）。
pub const SA_ONSTACK: u32 = 0x0800_0000;
/// SS_DISABLE（POSIX stack_t.ss_flags）。
pub const SS_DISABLE: u32 = 2;

/// sigaction_ex(sig, handler, flags)：带 flags 的 sigaction（保留旧入口）。
pub(super) fn sys_sigaction_ex(sig: u32, handler: u64, flags: u32) -> i32 {
    let r = sys_sigaction(sig, handler);
    if r < 0 {
        return r;
    }
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    process::table_locked()[slot].sig_flags[sig as usize] = flags;
    0
}

/// sigaltstack(ss, old)：安装/查询/禁用备用信号栈。
/// `stack_t` 布局：ss_sp@0, ss_flags@8 (i32), ss_size@16 (u64)，共 24 字节。
pub(super) fn sys_sigaltstack(ss_ptr: u64, old_ptr: u64) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    if old_ptr != 0 {
        if check_user_ptr(old_ptr, 24).is_err() {
            return EFAULT;
        }
        let (sp, size, flags) = {
            let procs = process::table_locked();
            (
                procs[slot].sig_altstack_sp,
                procs[slot].sig_altstack_size,
                procs[slot].sig_altstack_flags,
            )
        };
        let mut raw = [0u8; 24];
        raw[0..8].copy_from_slice(&sp.to_le_bytes());
        raw[8..12].copy_from_slice(&(flags as i32).to_le_bytes());
        raw[16..24].copy_from_slice(&size.to_le_bytes());
        if copy_to_user(old_ptr, &raw).is_err() {
            return EFAULT;
        }
    }
    if ss_ptr == 0 {
        return 0;
    }
    if check_user_ptr(ss_ptr, 24).is_err() {
        return EFAULT;
    }
    let mut raw = [0u8; 24];
    if copy_from_user(ss_ptr, &mut raw).is_err() {
        return EFAULT;
    }
    let sp = u64::from_le_bytes(raw[0..8].try_into().unwrap());
    let flags = i32::from_le_bytes(raw[8..12].try_into().unwrap()) as u32;
    let size = u64::from_le_bytes(raw[16..24].try_into().unwrap());
    let mut procs = process::table_locked();
    let p = &mut procs[slot];
    if p.on_altstack {
        return EBUSY; // POSIX：正在使用备用栈时不能修改
    }
    if flags & SS_DISABLE != 0 {
        p.sig_altstack_sp = 0;
        p.sig_altstack_size = 0;
        p.sig_altstack_flags = SS_DISABLE;
        return 0;
    }
    if sp < vmm::USER_BASE || size < 1024 || sp.saturating_add(size) > vmm::USER_MAX {
        return EINVAL;
    }
    p.sig_altstack_sp = sp;
    p.sig_altstack_size = size;
    p.sig_altstack_flags = 0;
    0
}

pub(super) fn sys_sigrestorer(addr: u64) -> i32 {
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    process::table_locked()[slot].sig_restorer = addr as u64;
    0
}

/// `sigqueue(pid, sig, sigval)` —— 带值投递（POSIX.1b）。
///
/// 标准信号不排队：同号信号只保留最近一次携带的值，这与 POSIX 对非实时
/// 信号的定义一致；权限检查与 `kill` 完全相同（不新增投递通道）。
pub(super) fn sys_sigqueue(pid: i32, sig: u32, value: u64) -> i32 {
    sigqueue_post(pid, sig, value, process::SI_QUEUE)
}

/// 内核/库内部完成事件的投递（`sigevent` 的 SIGEV_SIGNAL 形态）。
/// 与 `sigqueue` 同一通道，只是 `si_code` 由调用方给出：
/// `SI_TIMER`（timer_create）、`SI_MESGQ`（mq_notify）、`SI_ASYNCIO`（AIO）。
pub(super) fn sys_sigevent(pid: i32, sig: u32, value: u64, code: i32) -> i32 {
    if !(-4..=0).contains(&code) {
        return EINVAL;
    }
    sigqueue_post(pid, sig, value, code as i16)
}

/// 内核内部完成事件投递（mq_notify/AIO/timer 共用）。`pub(super)` 供 sys_ipc 使用。
pub(super) fn post_event(pid: u32, sig: u32, value: u64, code: i16) -> i32 {
    sigqueue_post(pid as i32, sig, value, code)
}

/// 实时信号队列上限（每进程）。POSIX 允许按 RLIMIT_SIGPENDING 限制；
/// 本内核用固定上限并在 sigqueue 溢出时返回 EAGAIN。
const RT_QUEUE_MAX: usize = 128;

/// 投递一条信号：标准信号合并到 sig_info，实时信号逐条入队。
/// 返回 false 仅表示实时队列已满（调用方决定 EAGAIN 或丢弃）。
fn enqueue_signal(target: &mut process::Process, sig: u32, info: process::SigInfo) -> bool {
    if sig >= process::SIGRTMIN {
        if target.rt_queue.len() >= RT_QUEUE_MAX {
            return false;
        }
        target.rt_queue.push(process::QueuedSignal { sig, info });
    } else {
        target.sig_info[sig as usize] = info;
    }
    target.sig_pending |= 1u64 << sig;
    true
}

fn sigqueue_post(pid: i32, sig: u32, value: u64, code: i16) -> i32 {
    if sig == 0 || sig >= process::NSIG as u32 {
        return EINVAL;
    }
    let (me_uid, me_sid) = kill_caller_identity();
    let me_pid = crate::sched::current_pid();
    let targets: alloc::vec::Vec<u32> = if pid > 0 {
        alloc::vec![pid as u32]
    } else {
        let gid = effective_group(pid);
        process::table_locked()
            .iter()
            .filter(|p| p.is_alive() && proc_group(p) == gid)
            .map(|p| p.pid)
            .collect()
    };
    if targets.is_empty() {
        return ESRCH;
    }
    if !kill_permitted(me_uid, me_sid, &targets, sig) {
        return EPERM;
    }
    let mut info = process::SigInfo::user();
    info.value = value;
    info.code = code;
    info.sender = me_pid;
    info.uid = me_uid as u32;
    let mut blocked = alloc::vec::Vec::new();
    let mut overflow = false;
    let mut procs = process::table_locked();
    for target_pid in targets {
        let Some(target) = procs.iter_mut().find(|p| p.pid == target_pid && p.is_alive()) else {
            continue;
        };
        if !enqueue_signal(target, sig, info) {
            overflow = true;
        }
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
    if overflow {
        EAGAIN
    } else {
        0
    }
}

pub(super) fn sys_sigprocmask(how: u32, set: u64) -> i64 {
    let Some(slot) = current_proc_slot() else { return ESRCH as i64; };
    let mut procs = process::table_locked();
    let old = procs[slot].sig_blocked;
    // POSIX:SIGKILL/SIGSTOP 不可被屏蔽(此前只挡了 SIGKILL)。
    let never = (1u64 << process::SIGKILL) | (1u64 << process::SIGSTOP);
    let set = set & !never;
    let new = match how {
        SIG_BLOCK => old | set,
        SIG_UNBLOCK => old & !set,
        SIG_SETMASK => set,
        _ => return EINVAL as i64,
    } & !never;
    procs[slot].sig_blocked = new;
    old as i64
}

// -----------------------------------------------------------------------
// sys_sigreturn
// -----------------------------------------------------------------------
/// 信号帧里禁止出现的 RFLAGS 位。
///   bit 6  TF  trap flag —— ring 3 可用 POPFQ 置位;置位后下一条用户指令
///         触发 #DB,而 idt_entry.rs 把 ring-3 的 #DB 路由进**未认证**的
///         gdbstub(可经串口读写任意内核内存并永久阻塞)。信号帧完全由用户
///         控制 → sigreturn 恢复 TF = 一步登顶内核。
///   bit 10 DF  方向标志 —— 用户态字符串指令的方向;内核恢复时保留会让
///         后续约定(以及部分内核态字符串例程)出现方向性偏差。
///   其余为原有拒绝位(NP/IOPL/NT/VM 等特权位)。
const RFLAGS_FORBIDDEN: u64 =
    (1 << 6) | (1 << 10) | (1 << 12) | (1 << 13) | (1 << 14) | (1 << 17);
/// 投递信号帧时从用户上下文里清掉的位(TF/DF)。用户若自行置了 TF,信号
/// 投递后即丢失——内核生成的帧永远不带 TF,sigreturn 的拒绝位才不会
/// 误伤正常 handler 返回(Linux 同款:进入 handler 前清 TF/DF)。
const RFLAGS_CLEAR_ON_DELIVERY: u64 = (1 << 6) | (1 << 10);

pub(super) fn sys_sigreturn() -> i32 {
    let fr = current_trapframe();
    if fr.is_null() {
        return EFAULT;
    }
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let mut procs = process::table_locked();
    let pd = procs[slot].page_dir;
    // 从备用栈返回：清标记，允许下次再次切换。
    procs[slot].on_altstack = false;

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
        || sf.rflags & RFLAGS_FORBIDDEN != 0
        || sf.rflags & 2 == 0
        || !vmm::is_user_page_mapped(&pd, sf.rip)
        || !vmm::is_user_page_mapped(&pd, sf.rsp)
    {
        return EFAULT;
    }

    // FPU 区也要先校验再落盘:此前先写 rip/rsp/rflags/全部 GPR 与
    // sig_blocked,再校验 FPU 区——校验失败返 EFAULT 时上下文已被改写一半。
    // 现改为「先全量校验(含 FPU 合理性),后统一生效」。
    if sf.fpu_saved != 0 {
        let off = core::mem::offset_of!(SigFrame, fpu);
        if !fpu_frame_sane(&buf[off..off + core::mem::size_of::<crate::process::FpuState>()]) {
            return EFAULT;
        }
    }

    // POSIX:SIGKILL/SIGSTOP 不可被屏蔽。saved_blocked 由用户控制,直接采纳
    // 等于允许用户自己把 SIGKILL 屏蔽掉。
    procs[slot].sig_blocked = sf.saved_blocked
        & !((1u64 << process::SIGKILL) | (1u64 << process::SIGSTOP));

    unsafe {
        let f = &mut *fr;
        f.rip = sf.rip;
        f.rsp = sf.rsp;
        // 双重保险:即便上面的拒绝位被绕过,恢复时也强制清掉 TF/DF 等。
        f.rflags = sf.rflags & !RFLAGS_FORBIDDEN;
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
    // FPU 恢复(存量修复,见 deliver_to_handler):帧内携带 FPU 态时,
    // 校验后同步线程槽与硬件(置 TS,下一次 FPU 使用经 #NM 从槽重放,
    // 槽与硬件已一致)。帧是用户可控内存——fpu_frame_sane 拒绝非法帧,
    // 否则构造的 XSTATE_BV/MXCSR 可让内核 xrstor/fxrstor #GP。
    // (帧已在上面统一校验过,此处只做落地。)
    if sf.fpu_saved != 0 {
        let cur_tid = crate::sched::current_tid();
        if let Some(t) = procs[slot]
            .threads
            .iter_mut()
            .find(|t| t.tid == cur_tid)
        {
            t.fpu_state = sf.fpu;
            t.fpu_valid = true;
        }
        unsafe { crate::sched::fpu_restore(&sf.fpu) };
        unsafe { crate::sched::cr0_set_ts() };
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

    // 进程不在表内(理论上不可达):无信号可投递。
    let Some(slot) = current_proc_slot() else { return; };
    loop {
        let (sig, handler, pid) = {
            let mut procs = process::table_locked();
            let deliverable = procs[slot].sig_pending & !procs[slot].sig_blocked;
            if deliverable == 0 {
                return;
            }
            let sig = deliverable.trailing_zeros();
            let handler = procs[slot].sig_handlers[sig as usize];
            // sigsuspend：只要有真实 handler 投递就记 hit。即使这次投递发生
            // 在 sigsuspend 的“检查 job 状态”和“进入内核”之间（没有 armed），
            // 下一次 sigsuspend 也必须立刻返回 EINTR，否则调用方会带着已
            // 更新的状态睡死（zsh 多子进程管道偶发挂住的根因）。
            if handler != process::SIG_DFL && handler != process::SIG_IGN {
                procs[slot].sigsuspend_hit = true;
            }
            if sig >= process::SIGRTMIN {
                // 实时信号：弹出同号最早的一条；队列里仍有同号则保留
                // pending 位，handler 返回后再投递下一条。
                let pos = procs[slot]
                    .rt_queue
                    .iter()
                    .position(|q| q.sig == sig);
                if let Some(pos) = pos {
                    let entry = procs[slot].rt_queue.remove(pos);
                    procs[slot].sig_info[sig as usize] = entry.info;
                }
                if !procs[slot].rt_queue.iter().any(|q| q.sig == sig) {
                    procs[slot].sig_pending &= !(1u64 << sig);
                }
            } else {
                procs[slot].sig_pending &= !(1u64 << sig);
            }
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
        crate::sched::mark_sig_armed(pid);
        crate::flight::trace(1, pid as u64); // deliver
        crate::flight::trace(2, pid as u64); // armed
        return;
    }
}

fn deliver_to_handler(slot: usize, sig: u32, handler: u64, f: &mut TrapFrame) {
    let (restorer, saved_blocked, pid, info) = {
        let mut procs = process::table_locked();
        let restorer = procs[slot].sig_restorer;
        let saved_blocked = procs[slot].sig_blocked;
        let pid = procs[slot].pid;
        // 取走本次投递携带的值并复位：下一次 kill() 不得继承旧 si_value。
        let info = procs[slot].sig_info[sig as usize];
        procs[slot].sig_info[sig as usize] = process::SigInfo::user();
        procs[slot].sig_blocked |= 1u64 << sig;
        (restorer, saved_blocked, pid, info)
    };

    // 取证：只记录 shell trap 常用的 USR1/TERM 是否真的投递到了用户 handler。
    // 现场 `kill -TERM $$` 偶发不出 GOT-TERM：这条事件能区分"内核没投递"
    // 与"handler 跑了但用户侧没执行动作"。
    if sig == 10 || sig == 15 {
        static ND: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
        if ND.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 32 {
            crate::diag::emit(
                crate::diag::Domain::Security,
                0x80,
                ((pid as u64) << 32) | sig as u64,
                f.rip,
                saved_blocked,
            );
        }
    }
    // FPU 保存(存量修复,见 SigFrame 注释):TS=0 时 xsave 活寄存器;
    // TS=1 时活态==线程保存态,直接复制;线程从未用过 FPU 则不携带。
    let cur_tid = crate::sched::current_tid();
    let (fpu_state, fpu_saved) = {
        let cr0: u64;
        unsafe { core::arch::asm!("mov {}, cr0", out(reg) cr0, options(nostack, nomem)) };
        let mut f = crate::process::FpuState::zero();
        if cr0 & 8 == 0 {
            unsafe { crate::sched::fpu_save(&mut f) };
            (f, 1u64)
        } else {
            let mut procs = process::table_locked();
            match procs[slot]
                .threads
                .iter()
                .find(|t| t.tid == cur_tid)
                .map(|t| (t.fpu_state, t.fpu_valid))
            {
                Some((st, true)) => (st, 1u64),
                _ => (f, 0u64),
            }
        }
    };

    // siginfo 块内容：si_signo / si_code / si_pid / si_uid / si_value。
    // 标准信号不排队，值来自 sig_info[sig]（sigqueue/内核事件写入）。
    let mut si_block = [0u8; 128];
    si_block[0..4].copy_from_slice(&(sig as i32).to_le_bytes());
    si_block[8..12].copy_from_slice(&(info.code as i32).to_le_bytes());
    si_block[16..20].copy_from_slice(&(info.sender as i32).to_le_bytes());
    si_block[20..24].copy_from_slice(&(info.uid as i32).to_le_bytes());
    if info.code != process::SI_USER {
        // _rt.si_sigval / SI_TIMER 的 si_sigval 在本 ABI 统一放在 24..32。
        si_block[24..32].copy_from_slice(&info.value.to_le_bytes());
    }

    let sf = SigFrame {
        rip: f.rip,
        rsp: f.rsp,
        // TF/DF 不进帧:否则用户自设的 TF 会让 sigreturn 的拒绝位误伤
        // 正常返回(也会给「帧内藏 TF」留下可乘之机)。
        rflags: f.rflags & !RFLAGS_CLEAR_ON_DELIVERY,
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
        fpu_saved,
        fpu: fpu_state,
        siginfo: si_block,
    };

    // SA_ONSTACK：在备用信号栈上落帧（栈溢出时仍能执行 handler）。
    let (alt_top, on_alt) = {
        let procs = process::table_locked();
        let p = &procs[slot];
        let usable = p.sig_flags[sig as usize] & SA_ONSTACK != 0
            && p.sig_altstack_size >= 1024
            && p.sig_altstack_flags & SS_DISABLE == 0
            && !p.on_altstack;
        (
            if usable {
                (p.sig_altstack_sp + p.sig_altstack_size) & !0xF
            } else {
                0
            },
            usable,
        )
    };
    if on_alt {
        process::table_locked()[slot].on_altstack = true;
    }
    let mut sp = if on_alt { alt_top } else { f.rsp };
    // 64 字节对齐下压(FpuState 要求;repr(C) 中 fpu 偏移 192 也是 64 对齐)。
    sp = (sp - SIGFRAME_BYTES as u64) & !63;
    let frame_addr = sp;
    // 信号帧可能落在栈 VMA 尚未分配的懒页(帧在 rsp 之下,内核
    // copy_to_user 不触发 #PF,translate 到未映射页会失败/卡死——
    // sudo-rs 信号处理器即因此间歇冻结)。逐页 ensure 后再落帧。
    {
        let procs = process::table_locked();
        let pd = procs[slot].page_dir;
        // 向下多覆盖一页:handler 序言/红区写在 frame_addr-8 之下,
        // 落到未分配懒页上的 #PF 循环会冻结整个系统。
        let mut page = (frame_addr - 8 - 4096) & !0xFFF;
        let end = frame_addr + SIGFRAME_BYTES as u64;
        while page < end {
            if !vmm::is_user_page_mapped(&pd, page) {
                let ok = vmm::with_user_page_tables(|| {
                    vmm::lazy_alloc_user_page(&pd, &procs[slot].vmas, page, true)
                });
                if !ok {
                    drop(procs);
                    let _ = process::exit(pid, 128 + sig as i32);
                    wake_parent_of(pid);
                    return;
                }
            }
            page += 0x1000;
        }
    }
    let sf_bytes =
        unsafe { core::slice::from_raw_parts(&sf as *const SigFrame as *const u8, SIGFRAME_BYTES) };
    if copy_to_user(frame_addr, sf_bytes).is_err() {
        let _ = process::exit(pid, 128 + sig as i32);
        wake_parent_of(pid);
        return;
    }

    // SA_SIGINFO 统一投递：rsi=帧内 siginfo 块的用户地址，rdx=0。块内容
    // 已随 SigFrame 一并写入(见 struct SigFrame.siginfo)。
    let si_addr = frame_addr + core::mem::offset_of!(SigFrame, siginfo) as u64;

    sp -= 8;
    let ret_addr = sp;
    let _ = copy_to_user(ret_addr, &restorer.to_le_bytes());

    f.rip = handler;
    f.rsp = sp;
    f.rdi = sig as u64;
    f.rsi = si_addr;
    f.rdx = 0;
}
