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
/// 鎺у埗缁堢鍓嶅彴杩涚▼缁勶紙鍏ㄥ眬锛屽 ??console 妯″瀷锛夈€?
fn fg_pgrp() -> u32 {
    CONSOLE_FG.load(core::sync::atomic::Ordering::Relaxed)
}
fn set_fg_pgrp(v: u32) {
    CONSOLE_FG.store(v, core::sync::atomic::Ordering::Relaxed);
}
fn proc_group(p: &process::Process) -> u32 {
/// 杩涚▼鐨?鏈夋晥杩涚▼ ?锛歱gid == 0 ??鑷 ?pid??
    if p.pgid == 0 { p.pid } else { p.pgid }
}
fn in_group(p: &process::Process, gid: u32) -> bool {
    proc_group(p) == gid
}
// -----------------------------------------------------------------------
// sys_setpgid(pid, pgid)
//   pid == 0  ??璋冪敤鑰呰嚜 ?//   pgid == 0 ??鏂板缓浠?pid 涓虹粍闀跨殑杩涚▼ ??// 闄愬埗锛氱洰鏍囧繀椤诲瓨鍦ㄤ笖瀛樻椿锛涗細璇濋杩涚▼涓嶅彲鏀圭粍锛涗笉鑳芥妸杩涚▼绉诲嚭浼氳 ?
// 锛堟柊缁勫繀椤讳笌鐩爣鍚屼細璇濓紝鎴栫洰鏍囪嚜韬垚鏂扮粍锛夈??// -----------------------------------------------------------------------
pub(super) fn sys_setpgid(pid: u32, pgid: u32) -> i32 {
    let me = sched::current_pid();
    let target_pid = if pid == 0 { me } else { pid };
    let (target_exists, target_sid, is_session_leader, my_sid) = {
    // 鍙闃舵锛氭敹闆嗘牎楠屾墍闇€灞炴€э紙閬垮厤琛ㄤ笂鍙彉/涓嶅彲鍙樺€熺敤鍏卞瓨锛夈 ??
        let procs = process::table_locked();
        let target = match procs.iter().find(|p| p.pid == target_pid && p.is_alive()) {
            Some(p) => p,
            None => return ESRCH,
        };
        let sid = if target.sid == 0 { target.pid } else { target.sid };
        let my_sid = if target_pid != me {
            procs
                .iter()
                .find(|p| p.pid == me)
                .map(|p| if p.sid == 0 { p.pid } else { p.sid })
                .unwrap_or(0)
        } else {
            sid
        };
        (true, sid, target.pid == sid, my_sid)
    };
    if is_session_leader {
    // 浼氳瘽棣栬繘绋嬩繚鎸佺粍闀胯韩浠斤紙POSIX锛氫細璇濋杩涚▼涓嶅彲鎴愪负鏂扮粍鏅€氭垚鍛橈級 ?
        return EPERM;
    }
    if target_pid != me && my_sid != target_sid {
    // 璺ㄨ繘绋嬭皟鐢ㄤ繚鎸佸悓浼氳瘽绾︽潫锛堟湰杞笉瀹炵幇鐖跺??setpgid 鐨勪翰瀛愭牎楠岋級??
        return EPERM;
    }
    let new_group = if pgid == 0 { target_pid } else { pgid };
    if new_group != target_pid {
    // 鏂扮粍蹇呴』宸插瓨鍦ㄤ簬鏈細璇濓紝鎴栧氨鏄洰鏍囪嚜韬垚缁勩 ??
        let exists_in_session = {
            let procs = process::table_locked();
            procs
                .iter()
                .any(|p| p.is_alive() && in_group(p, new_group) && {
                    let ps = if p.sid == 0 { p.pid } else { p.sid };
                    ps == target_sid
                })
        };
        if !exists_in_session {
            return EPERM;
        }
    }
    let mut procs = process::table_locked();
    if let Some(target) = procs.iter_mut().find(|p| p.pid == target_pid && p.is_alive()) {
        target.pgid = new_group;
    } else if !target_exists {
        return ESRCH;
    }
    0
}
pub(super) fn sys_getpgrp() -> i32 {
/// sys_getpgrp() ??璋冪敤鑰呮墍鍦ㄨ繘绋嬬粍 ?
    let me = sched::current_pid();
    process::table_locked()
        .iter()
        .find(|p| p.pid == me)
        .map(|p| proc_group(p) as i32)
        .unwrap_or(me as i32)
}
pub(super) fn sys_getpgid(pid: u32) -> i32 {
/// sys_getpgid(pid) ??pid 鎵€鍦ㄨ繘绋嬬粍锛坧id == 0 ??鑷韩锛夈 ??
    let me = sched::current_pid();
    let target = if pid == 0 { me } else { pid };
    match process::table_locked()
        .iter()
        .find(|p| p.pid == target && p.is_alive())
    {
        Some(p) => proc_group(p) as i32,
        None => ESRCH,
    }
}
pub(super) fn sys_setsid() -> i32 {
/// sys_setsid() ??鎴愪负鏂颁細璇濋杩涚▼锛坰id = pgid = pid锛岃劚绂绘帶鍒剁粓绔級??
    let me = sched::current_pid();
    let mut procs = process::table_locked();
    let p = match procs.iter_mut().find(|p| p.pid == me) {
        Some(p) => p,
        None => return ESRCH,
    };
    if proc_group(p) == me {
    // 杩涚▼缁勭粍闀夸笉??setsid锛圥OSIX 绾︽潫锛夈 ??
        return EPERM;
    }
    p.sid = me;
    p.pgid = me;
    p.tty = 0;
    me as i32
}
pub(super) fn sys_getsid(pid: u32) -> i32 {
/// sys_getsid(pid) ??pid 鎵€鍦ㄤ細璇濓紙pid == 0 ??鑷韩锛夈 ??
    let me = sched::current_pid();
    let target = if pid == 0 { me } else { pid };
    match process::table_locked()
        .iter()
        .find(|p| p.pid == target && p.is_alive())
    {
        Some(p) => (if p.sid == 0 { p.pid } else { p.sid }) as i32,
        None => ESRCH,
    }
}
pub(super) fn sys_tcgetpgrp(fd: u32) -> i32 {
/// sys_tcgetpgrp(fd) 闁?fd 閻庣數鎳撶花鏌ュ箳瑜嶉崺妤冪磼閸埄浼傞柣銊ュ婢х娀宕ｉ幏宀€绠荤紒瀣儑缁秹濡?/// FormaOS 闁告瑯浜濆﹢?console闁挎稑娼歞 0/1/2闁挎稑顦抽～瀣▔?tty 0闁挎稒绋戦崣鐐媴?fd 閺夆晜鏌ㄥú?ENOTTY闁?
    if fd > 2 {
        return ENOTTY;
    }
    fg_pgrp() as i32
}
pub(super) fn sys_tcsetpgrp(fd: u32, pgrp: u32) -> i32 {
/// sys_tcsetpgrp(fd, pgrp) 闁?闁?fd 閻庣數鎳撶花鑼磼閸埄浼傞柣銊ュ婢х娀宕ｉ幏宀€绠荤紒瀣儑缁秶鎷嬮崣銉ㄧ pgrp闁?/// 闁哄稄绻濋悰娆撴晬濮濈湂rp 閺夆晜绋撻埢鑲╃磼閸曨偆绠戝銈堫嚙閻°劑宕烽妸銈囩懍濞戞挸姘﹂惃鐔兼偨閵娿劉鍋撻崨顓熷€卞ù鍏间亢閻︿粙濡?
    if fd > 2 {
        return ENOTTY;
    }
    if pgrp == 0 {
        return EINVAL;
    }
    let me = sched::current_pid();
    let ok = {
        let procs = process::table_locked();
        let my_sid = procs
            .iter()
            .find(|p| p.pid == me)
            .map(|p| if p.sid == 0 { p.pid } else { p.sid })
            .unwrap_or(0);
        procs
            .iter()
            .any(|p| p.is_alive() && in_group(p, pgrp) && {
                let ps = if p.sid == 0 { p.pid } else { p.sid };
                ps == my_sid
            })
    };
    if !ok {
        return EPERM;
    }
    set_fg_pgrp(pgrp);
    // 缁熶竴锛歝onsole pty锛堟Ы 0锛夊墠鍙颁 ??CONSOLE_FG 鍚屾 ?
    crate::pty::pty_set_fg_pid(0, pgrp);
    // 锛坱ty ??TIOCGPGRP ??pty fg_pid 璇伙紝浣滀笟鎺у埗鍓嶅彴璇箟涓€鑷达級??
    0
}
