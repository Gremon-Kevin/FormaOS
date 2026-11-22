// sys_pgrp.rs — POSIX 作业控制 syscalls: setpgid / getpgrp / setsid /
//               getpgid / getsid + 最小控制终端前台进程组（tcgetpgrp /
//               tcsetpgrp，FormaOS 单 console 语义）。
//
// 模型：
//   - 每个进程有 pgid（进程组）/ sid（会话）/ tty（控制终端 id）。
//   - 组 id 0 表示"未显式入组"：按自身 pid 成组（POSIX 默认语义）。
//   - 会话：setsid 使调用者成为新会话首进程（sid = pgid = pid，脱离
//     控制终端）。会话首进程不得再 setpgid 改组（EPERM）。
//   - 控制终端：FormaOS 内核仅有单一 console（stdin/stdout/stderr），
//     视为 tty 0；前台进程组为全局状态，供 shell 作业控制使用。
use super::*;
static CONSOLE_FG: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
/// 控制终端前台进程组（全局，按 console 模式）。
fn fg_pgrp() -> u32 {
    CONSOLE_FG.load(core::sync::atomic::Ordering::Relaxed)
}
fn set_fg_pgrp(v: u32) {
    CONSOLE_FG.store(v, core::sync::atomic::Ordering::Relaxed);
}
fn proc_group(p: &process::Process) -> u32 {
/// 进程的有效进程组：pgid == 0 时取自身 pid。
    if p.pgid == 0 { p.pid } else { p.pgid }
}
fn in_group(p: &process::Process, gid: u32) -> bool {
    proc_group(p) == gid
}
fn eff_sid(p: &process::Process) -> u32 {
    if p.sid == 0 { p.pid } else { p.sid }
}

// -----------------------------------------------------------------------
// sys_setpgid(pid, pgid)
//   pid == 0 取调用者自身；pgid == 0 新建以 pid 为组长的进程组。
//   限制：目标必须存在且存活；会话首进程不可改组；不能移出会话（新组必须同会话或目标自身成新组）。
pub(super) fn sys_setpgid(pid: u32, pgid: u32) -> i32 {
    let me = sched::current_pid();
    let target_pid = if pid == 0 { me } else { pid };
    let Some((target_sid, target_ppid)) = process::with_process(target_pid, |p| {
        if !p.is_alive() {
            return None;
        }
        Some((eff_sid(p), p.ppid))
    })
    .flatten()
    else {
        return ESRCH;
    };
    let is_session_leader = target_pid == target_sid;
    let my_sid = if target_pid != me {
        process::with_process(me, |p| eff_sid(p)).unwrap_or(0)
    } else {
        target_sid
    };
    if is_session_leader {
    // 会话首进程保留组长身份（POSIX：会话首进程不可成为新组成员）。
        return EPERM;
    }
    if target_pid != me {
        // 存量修复(权限):此前只校验同会话——同会话的**任意**进程都能被
        // 别的进程 regroup。POSIX:setpgid 只能作用于调用者自身或其子进程。
        if target_ppid != me {
            return EPERM;
        }
        if my_sid != target_sid {
            return EPERM;
        }
    }
    let new_group = if pgid == 0 { target_pid } else { pgid };
    if new_group != target_pid {
    // 新组必须已存在于本会话，或目标自身成组。
        let mut exists_in_session = false;
        process::for_each_process(|p| {
            if p.is_alive() && in_group(p, new_group) && eff_sid(p) == target_sid {
                exists_in_session = true;
            }
        });
        if !exists_in_session {
            return EPERM;
        }
    }
    let _ = process::with_process(target_pid, |target| {
        target.pgid = new_group;
    });
    0
}
pub(super) fn sys_getpgrp() -> i32 {
/// sys_getpgrp() ??璋冪敤鑰呮墍鍦ㄨ繘绋嬬粍 ?
    let me = sched::current_pid();
    process::with_process(me, |p| proc_group(p) as i32).unwrap_or(me as i32)
}
pub(super) fn sys_getpgid(pid: u32) -> i32 {
/// sys_getpgid(pid) ??pid 鎵€鍦ㄨ繘绋嬬粍锛坧id == 0 ??鑷韩锛夈 ??
    let me = sched::current_pid();
    let target = if pid == 0 { me } else { pid };
    match process::with_process(target, |p| {
        if p.is_alive() {
            Some(proc_group(p) as i32)
        } else {
            None
        }
    })
    .flatten()
    {
        Some(v) => v,
        None => ESRCH,
    }
}
pub(super) fn sys_setsid() -> i32 {
/// sys_setsid()：成为新会话首进程（sid = pgid = pid，脱离控制终端）。
    let me = sched::current_pid();
    match process::with_process(me, |p| {
        if proc_group(p) == me {
    // 杩涚▼缁勭粍闀夸笉??setsid锛圥OSIX 绾︽潫锛夈 ??
            return EPERM;
        }
        p.sid = me;
        p.pgid = me;
        p.tty = 0;
        me as i32
    }) {
        Some(v) => v,
        None => ESRCH,
    }
}
pub(super) fn sys_getsid(pid: u32) -> i32 {
/// sys_getsid(pid)：pid 所在会话（pid == 0 取自身）。
    let me = sched::current_pid();
    let target = if pid == 0 { me } else { pid };
    match process::with_process(target, |p| {
        if p.is_alive() {
            Some(eff_sid(p) as i32)
        } else {
            None
        }
    })
    .flatten()
    {
        Some(v) => v,
        None => ESRCH,
    }
}
pub(super) fn sys_tcgetpgrp(fd: u32) -> i32 {
/// sys_tcgetpgrp(fd)：查 fd 对应终端的前台进程组。FormaOS 把 console 视为 tty 0，fd 映射到 tty 0。
    if fd > 2 {
        return ENOTTY;
    }
    fg_pgrp() as i32
}
pub(super) fn sys_tcsetpgrp(fd: u32, pgrp: u32) -> i32 {
/// sys_tcsetpgrp(fd, pgrp)：设 fd 对应终端的前台进程组为 pgrp。pgrp 必须与调用者同会话；非会话首才能调用。
    if fd > 2 {
        return ENOTTY;
    }
    if pgrp == 0 {
        return EINVAL;
    }
    let me = sched::current_pid();
    let my_sid = process::with_process(me, |p| eff_sid(p)).unwrap_or(0);
    let mut ok = false;
    process::for_each_process(|p| {
        if p.is_alive() && in_group(p, pgrp) && eff_sid(p) == my_sid {
            ok = true;
        }
    });
    if !ok {
        return EPERM;
    }
    set_fg_pgrp(pgrp);
    // 缁熶竴锛歝onsole pty锛堟Ы 0锛夊墠鍙颁 ??CONSOLE_FG 鍚屾 ?
    crate::pty::pty_set_fg_pid(0, pgrp);
    // （tty 的 TIOCGPGRP 取 pty fg_pid，作业控制前台语义一致）。
    0
}
