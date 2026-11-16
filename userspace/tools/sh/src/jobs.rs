// ===== sh 作业表（job control, P3） =====
// 单线程 shell：static mut + unsafe 与 history.rs 同模式。
// 状态：1=Running 2=Stopped；done 表示已退出待回收。
// 显示编号为 1-based（POSIX 作业号）。

use crate::io;
use libc;

pub const MAX_JOBS: usize = 16;
pub const JS_FREE: u8 = 0;
pub const JS_RUNNING: u8 = 1;
pub const JS_STOPPED: u8 = 2;

#[derive(Clone, Copy)]
pub struct Job {
    pub pid: u32,
    pub pgid: u32,
    pub cmd: [u8; 64],
    pub cmd_len: usize,
    pub state: u8,
    pub done: bool,
    pub is_bg: bool,
}

const fn empty_job() -> Job {
    Job { pid: 0, pgid: 0, cmd: [0; 64], cmd_len: 0, state: JS_FREE, done: false, is_bg: false }
}

static mut JOBS: [Job; MAX_JOBS] = [empty_job(); MAX_JOBS];

/// 登记作业（前台 wait 返回 stopped 或后台 fork 时）。返回 1-based 作业号（=槽位+1）。
pub(crate) fn job_add(pid: u32, pgid: u32, cmd: &[u8], is_bg: bool) -> usize {
    unsafe {
        let mut slot = MAX_JOBS;
        for i in 0..MAX_JOBS {
            if JOBS[i].state == JS_FREE {
                slot = i;
                break;
            }
        }
        if slot == MAX_JOBS {
            // 表满：挤掉最早 done 的
            for i in 0..MAX_JOBS {
                if JOBS[i].done {
                    slot = i;
                    break;
                }
            }
        }
        if slot == MAX_JOBS {
            return 0;
        }
        let n = cmd.len().min(63);
        JOBS[slot].cmd[..n].copy_from_slice(&cmd[..n]);
        JOBS[slot].cmd_len = n;
        JOBS[slot].pid = pid;
        JOBS[slot].pgid = pgid;
        JOBS[slot].state = JS_RUNNING;
        JOBS[slot].done = false;
        JOBS[slot].is_bg = is_bg;
        slot + 1
    }
}

/// 按 pid 找槽位（wait 返回时用）。
pub(crate) fn job_by_pid(pid: u32) -> Option<usize> {
    unsafe {
        for i in 0..MAX_JOBS {
            if JOBS[i].state != JS_FREE && JOBS[i].pid == pid {
                return Some(i);
            }
        }
    }
    None
}

/// 最近一个仍存在的作业号(1-based);无作业返回 None。
pub(crate) fn job_last() -> Option<usize> {
    unsafe {
        let mut i = MAX_JOBS;
        while i > 0 {
            i -= 1;
            if JOBS[i].state != JS_FREE {
                return Some(i + 1);
            }
        }
    }
    None
}

/// 按 1-based 作业号找槽位（fg/bg 用）。
pub(crate) fn job_by_num(n: usize) -> Option<usize> {
    if n == 0 || n > MAX_JOBS {
        return None;
    }
    unsafe {
        let i = n - 1;
        if JOBS[i].state != JS_FREE {
            return Some(i);
        }
    }
    None
}

pub(crate) fn job_update(pid: u32, state: u8, done: bool) {
    if let Some(i) = job_by_pid(pid) {
        unsafe {
            JOBS[i].state = state;
            JOBS[i].done = done;
        }
    }
}

pub(crate) fn job_remove(pid: u32) {
    if let Some(i) = job_by_pid(pid) {
        unsafe {
            JOBS[i].state = JS_FREE;
            JOBS[i].done = false;
            JOBS[i].pid = 0;
        }
    }
}

pub(crate) fn job_cmd(i: usize) -> ([u8; 64], usize) {
    unsafe { (JOBS[i].cmd, JOBS[i].cmd_len) }
}

pub(crate) fn job_pgid(i: usize) -> u32 {
    unsafe { JOBS[i].pgid }
}

pub(crate) fn job_pid(i: usize) -> u32 {
    unsafe { JOBS[i].pid }
}

pub(crate) fn job_state(i: usize) -> u8 {
    unsafe { JOBS[i].state }
}

pub(crate) fn job_is_bg(i: usize) -> bool {
    unsafe { JOBS[i].is_bg }
}

pub(crate) fn job_set_state(i: usize, s: u8) {
    unsafe { JOBS[i].state = s; }
}

pub(crate) fn job_done(i: usize) -> bool {
    unsafe { JOBS[i].done }
}

/// 主循环顶部：非阻塞回收 done 的后台/stopped 作业并报告。
pub(crate) fn job_poll() {
    unsafe {
        for i in 0..MAX_JOBS {
            if JOBS[i].state == JS_FREE || JOBS[i].done {
                continue;
            }
            if JOBS[i].state != JS_STOPPED {
                let mut st = 0i32;
                let r = unsafe { libc::waitpid(JOBS[i].pid as i32, &mut st, 1) }; // WNOHANG
                if r == JOBS[i].pid as i32 {
                    let stopped = (st & 0xff) == 0x7f;
                    if stopped {
                        JOBS[i].state = JS_STOPPED;
                        let (cmd, n) = (JOBS[i].cmd, JOBS[i].cmd_len);
                        io::puts(b"\n[");
                        let mut t = [0u8; 4];
                        let tn = crate::utils::u32_to_dec((i + 1) as u32, &mut t);
                        io::puts(&t[..tn]);
                        io::puts(b"]+ Stopped ");
                        io::puts(&cmd[..n]);
                        io::puts(b"\n");
                    } else {
                        let (cmd, n) = (JOBS[i].cmd, JOBS[i].cmd_len);
                        if JOBS[i].is_bg {
                            io::puts(b"\n[");
                            let mut t = [0u8; 4];
                            let tn = crate::utils::u32_to_dec((i + 1) as u32, &mut t);
                            io::puts(&t[..tn]);
                            io::puts(b"]+ Done ");
                            io::puts(&cmd[..n]);
                            io::puts(b"\n");
                        }
                        // 报告后立即移除：Done 作业不再占用作业号（否则 fg/bg
                        // 可能误操作已回收作业，waitpid 会因无此子进程而报错）。
                        JOBS[i].state = JS_FREE;
                        JOBS[i].done = false;
                        JOBS[i].pid = 0;
                    }
                } else if r < 0 {
                    // 子已消失（ECHILD 等）：移除
                    JOBS[i].state = JS_FREE;
                    JOBS[i].done = false;
                }
            }
        }
    }
}

/// jobs 内建：列出作业。
pub(crate) fn job_print() {
    unsafe {
        for i in 0..MAX_JOBS {
            if JOBS[i].state == JS_FREE {
                continue;
            }
            let st = if JOBS[i].state == JS_STOPPED {
                b"Stopped".as_slice()
            } else if JOBS[i].done {
                b"Done".as_slice()
            } else {
                b"Running".as_slice()
            };
            let (cmd, n) = (JOBS[i].cmd, JOBS[i].cmd_len);
            io::puts(b"[");
            let mut t = [0u8; 4];
            let tn = crate::utils::u32_to_dec((i + 1) as u32, &mut t);
            io::puts(&t[..tn]);
            io::puts(b"]  ");
            io::puts(&cmd[..n]);
            io::puts(b"  ");
            io::puts(st);
            io::puts(b"\n");
        }
    }
}
