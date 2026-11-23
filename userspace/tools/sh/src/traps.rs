// shell trap 表:EXIT + 真实信号(INT/TERM/HUP/QUIT/USR1/USR2)。
//
// 信号 handler 只置位(异步信号安全),真正的动作在 shell 自己的检查点执行:
//   * 交互态:读键循环里 take() → 打印换行 + 执行动作 + 重绘提示符
//   * 脚本/控制流:run_until 每条命令后 dispatch_pending()
//
// 只有设置了 trap 的信号才安装 handler;未设置的信号保持默认处置
// (例如 SIGTERM 默认仍会结束 shell)。
use crate::io;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

const CMD_MAX: usize = 256;
const NSIG: usize = 32;

// EXIT trap
static mut EXIT_CMD: [u8; CMD_MAX] = [0; CMD_MAX];
static mut EXIT_LEN: usize = 0;
static mut EXIT_RUNNING: bool = false;

// 每个信号的动作。空 = 未设置。
static mut ACTIONS: [[u8; CMD_MAX]; NSIG] = [[0; CMD_MAX]; NSIG];
static mut ACTION_LEN: [usize; NSIG] = [0; NSIG];
static PENDING: AtomicU32 = AtomicU32::new(0);
static RUNNING: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(sig: core::ffi::c_int) {
    let s = sig as u32;
    if s < NSIG as u32 {
        PENDING.fetch_or(1u32 << s, Ordering::Relaxed);
    }
}

/// trap 可用的信号名(不含 EXIT)。返回 (编号, 规范名)。
pub(crate) const SIGNALS: [(core::ffi::c_int, &[u8]); 14] = [
    (1, b"HUP"),
    (2, b"INT"),
    (3, b"QUIT"),
    (10, b"USR1"),
    (12, b"USR2"),
    (13, b"PIPE"),
    (14, b"ALRM"),
    (15, b"TERM"),
    (17, b"CHLD"),
    (18, b"CONT"),
    (20, b"TSTP"),
    (21, b"TTIN"),
    (22, b"TTOU"),
    (28, b"WINCH"),
];

pub(crate) fn parse_signal(name: &[u8]) -> Option<core::ffi::c_int> {
    let mut n = name;
    if n.len() > 3 && n[..3].eq_ignore_ascii_case(b"SIG") {
        n = &n[3..];
    }
    if let Some((sig, _)) = SIGNALS.iter().find(|(_, nm)| nm.eq_ignore_ascii_case(n)) {
        return Some(*sig);
    }
    // 数字形式(SIGTERM=15 或 15)
    core::str::from_utf8(n).ok()?.parse::<i32>().ok().filter(|s| *s > 0 && *s < NSIG as i32)
}

pub(crate) fn signal_name(sig: core::ffi::c_int) -> &'static [u8] {
    SIGNALS
        .iter()
        .find(|(s, _)| *s == sig)
        .map(|(_, n)| *n)
        .unwrap_or(b"?")
}

/// 设置/覆盖 EXIT trap;空命令等价于清除。
pub(crate) fn set_exit(cmd: &[u8]) -> bool {
    if cmd.len() >= CMD_MAX {
        return false;
    }
    unsafe {
        EXIT_CMD[..cmd.len()].copy_from_slice(cmd);
        EXIT_LEN = cmd.len();
    }
    true
}

pub(crate) fn clear_exit() {
    unsafe { EXIT_LEN = 0 };
}

/// `trap 'cmd' SIG`。action 为空串 = 忽略信号;"-" = 恢复默认。
pub(crate) fn set_signal(sig: core::ffi::c_int, action: &[u8]) -> bool {
    if sig <= 0 || sig as usize >= NSIG {
        return false;
    }
    // 改处置前先把已经到达的 trap 动作跑掉：否则 `trap - TERM` 会把刚
    // kill 过来、还没到检查点的 GOT-TERM 一起清掉（现场偶发丢动作）。
    dispatch_pending();
    if action == b"-" {
        reset_signal(sig);
        return true;
    }
    if action.len() >= CMD_MAX {
        return false;
    }
    let idx = sig as usize;
    unsafe {
        let handler = if action.is_empty() {
            libc::SIG_IGN
        } else {
            on_signal as usize
        };
        if libc::signal(sig, handler) == libc::SIG_ERR {
            return false;
        }
        ACTION_LEN[idx] = action.len();
        ACTIONS[idx][..action.len()].copy_from_slice(action);
        // 忽略（SIG_IGN）才丢弃 pending；安装新动作时必须保留，
        // 否则安装窗口内到达的信号会被静默吞掉。
        if action.is_empty() {
            PENDING.fetch_and(!(1u32 << idx), Ordering::Relaxed);
        }
    }
    true
}

pub(crate) fn reset_signal(sig: core::ffi::c_int) {
    if sig <= 0 || sig as usize >= NSIG {
        return;
    }
    // 同 set_signal：先把仍待处理的动作执行掉，再恢复默认处置。
    dispatch_pending();
    let idx = sig as usize;
    unsafe {
        libc::signal(sig, libc::SIG_DFL);
        ACTION_LEN[idx] = 0;
        PENDING.fetch_and(!(1u32 << idx), Ordering::Relaxed);
    }
}

/// `trap` 无参数时列出全部。
pub(crate) fn print() {
    unsafe {
        if EXIT_LEN > 0 {
            io::puts(b"trap -- '");
            io::puts(&EXIT_CMD[..EXIT_LEN]);
            io::puts(b"' EXIT\n");
        }
        for (sig, name) in SIGNALS.iter() {
            let i = *sig as usize;
            if ACTION_LEN[i] > 0 {
                io::puts(b"trap -- '");
                io::puts(&ACTIONS[i][..ACTION_LEN[i]]);
                io::puts(b"' ");
                io::puts(name);
                io::puts(b"\n");
            }
        }
    }
}

pub(crate) fn has_pending() -> bool {
    PENDING.load(Ordering::Relaxed) != 0
}

/// 取出一个待处理信号(交互态 sentinel 用)。
///
/// 必须用 CAS 只清自己取到的那一位：旧实现 load 之后无条件 fetch_and，
/// 若同一时刻 handler 又置了新的位（例如连续两次 kill），新位会被一起清掉
/// —— 现场就是偶发丢掉 `kill -TERM $$` 的 trap 动作。
pub(crate) fn take_pending() -> Option<core::ffi::c_int> {
    loop {
        let bits = PENDING.load(Ordering::Acquire);
        if bits == 0 {
            return None;
        }
        let idx = bits.trailing_zeros() as usize;
        let next = bits & !(1u32 << idx);
        match PENDING.compare_exchange(bits, next, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => return Some(idx as core::ffi::c_int),
            Err(_) => continue,
        }
    }
}

/// 执行所有待处理信号的 trap 动作,返回是否有动作被执行。
/// 在 shell 自己的上下文(读键循环 / 命令之间)调用,不在 handler 里。
pub(crate) fn dispatch_pending() -> bool {
    if RUNNING.load(Ordering::Relaxed) {
        return false;
    }
    let mut ran = false;
    RUNNING.store(true, Ordering::Relaxed);
    while let Some(sig) = take_pending() {
        let i = sig as usize;
        let len = unsafe { ACTION_LEN[i] };
        if len == 0 {
            continue; // 忽略(空动作)或已清除
        }
        let mut buf = [0u8; CMD_MAX];
        unsafe { buf[..len].copy_from_slice(&ACTIONS[i][..len]) };
        crate::command::parse_and_run(&buf[..len]);
        ran = true;
    }
    RUNNING.store(false, Ordering::Relaxed);
    ran
}

/// 执行并清除 EXIT trap。重复调用/在 trap 内再次退出都安全(递归保护)。
pub(crate) fn run_exit() {
    unsafe {
        if EXIT_RUNNING || EXIT_LEN == 0 {
            return;
        }
        EXIT_RUNNING = true;
        let n = EXIT_LEN;
        let mut buf = [0u8; CMD_MAX];
        buf[..n].copy_from_slice(&EXIT_CMD[..n]);
        EXIT_LEN = 0;
        crate::command::parse_and_run(&buf[..n]);
        EXIT_RUNNING = false;
    }
}
