use super::*;

const NSEC_PER_SEC: u64 = 1_000_000_000;
const NSEC_PER_TICK: u64 = 10_000_000; // PIT is 100 Hz

fn realtime_seconds() -> u64 {
    crate::time::realtime_secs()
}

pub(super) fn sys_clock_gettime(clock_id: u32, tp_ptr: u64) -> i32 {
    if check_user_ptr(tp_ptr, 16).is_err() {
        return EFAULT;
    }
    // P6: 单调纳秒??TSC(now_ns),不再??PIT tick 粗粒度推算 ??
    // 存量修复:CLOCK_REALTIME 改 RTC 锚定插值(此前 tv_sec=RTC 整秒、
    // tv_nsec=TSC 纳秒独立走秒,每秒内回跳最多 1s)。
    let (seconds, nsecs) = match clock_id {
        // CLOCK_REALTIME: RTC calendar time, TSC-interpolated subsecond.
        0 => crate::time::realtime_now(),
        // CLOCK_MONOTONIC: boot-relative time, unaffected by RTC reads.
        1 => {
            let total_ns = crate::time::now_ns();
            (total_ns / NSEC_PER_SEC, total_ns % NSEC_PER_SEC)
        }
        _ => return EINVAL,
    };
    let ts = [seconds as i64, nsecs as i64];
    let mut raw = [0u8; 16];
    raw[0..8].copy_from_slice(&ts[0].to_le_bytes());
    raw[8..16].copy_from_slice(&ts[1].to_le_bytes());
    
    if copy_to_user(tp_ptr, &raw).is_err() {
        return EFAULT;
    }
    0
}

pub(super) fn sys_nanosleep(req_ptr: u64, rem_ptr: u64) -> i32 {
    if check_user_ptr(req_ptr, 16).is_err() {
        return EFAULT;
    }
    let mut raw = [0u8; 16];
    
    if copy_from_user(req_ptr, &mut raw).is_err() {
        return EFAULT;
    }
    let sec = i64::from_le_bytes([
        raw[0], raw[1], raw[2], raw[3], raw[4], raw[5], raw[6], raw[7],
    ]);
    let nsec = i64::from_le_bytes([
        raw[8], raw[9], raw[10], raw[11], raw[12], raw[13], raw[14], raw[15],
    ]);
    if sec < 0 || nsec < 0 || nsec >= 1_000_000_000 {
        return EINVAL;
    }

    let total = (sec as u64).saturating_mul(NSEC_PER_SEC) + nsec as u64;
    if total == 0 {
        return 0;
    }
    // 相对睡眠仍走重放：login/tty 依赖这条路径的既有唤醒语义。
    let pid = sched::current_pid();
    let tid = sched::current_tid();
    let stored = process::with_thread(pid, tid, |t| t.nanosleep_deadline_ns).unwrap_or(0);
    let dl = if stored != 0 {
        stored
    } else {
        let d = crate::time::now_ns().saturating_add(total);
        let _ = process::with_thread(pid, tid, |t| {
            t.nanosleep_deadline_ns = d;
        });
        d
    };
    if crate::time::now_ns() >= dl {
        let _ = process::with_thread(pid, tid, |t| {
            t.nanosleep_deadline_ns = 0;
        });
        if rem_ptr != 0 {
            if check_user_ptr(rem_ptr, 16).is_err() {
                return EFAULT;
            }
            let zero = [0u8; 16];
            if copy_to_user(rem_ptr, &zero).is_err() {
                return EFAULT;
            }
        }
        return 0;
    }
    let slice = dl.min(crate::time::now_ns().saturating_add(20_000_000));
    sleep_until_deadline_restart(slice, true)
}

fn clear_nanosleep_deadline(pid: u32, tid: u32) {
    let _ = process::with_thread(pid, tid, |t| {
        t.nanosleep_deadline_ns = 0;
        t.sleep_until = 0;
    });
}

/// P6-1b: hrtimer 用户态接??— ??clock_nanosleep??/// a=clock_id(??CLOCK_MONOTONIC=1), b=flags(0 相 ??/ 1 TIMER_ABSTIME),
/// c=req timespec, d=rem timespec??/// 绝对模式：deadline 直接 ?req 的单调纳秒值（ ?clock_gettime(MONOTONIC) 同 ??TSC） ??
pub(super) fn sys_clock_nanosleep(clock_id: u32, flags: u32, req_ptr: u64, rem_ptr: u64) -> i32 {
    let _ = rem_ptr;
/// 音 ??实时线程可用「now + 周期」计算下一次绝??deadline，避免漂移累积 ?
    if clock_id != 1 {
        return EINVAL;
        // 只实 ?CLOCK_MONOTONIC；REALTIME 绝对换算依 ??RTC 校时，暂不支持 ?
    }
    if flags > 1 {
        return EINVAL;
    }
    if check_user_ptr(req_ptr, 16).is_err() {
        return EFAULT;
    }
    let mut raw = [0u8; 16];
    
    if copy_from_user(req_ptr, &mut raw).is_err() {
        return EFAULT;
    }
    let sec = i64::from_le_bytes([
        raw[0], raw[1], raw[2], raw[3], raw[4], raw[5], raw[6], raw[7],
    ]);
    let nsec = i64::from_le_bytes([
        raw[8], raw[9], raw[10], raw[11], raw[12], raw[13], raw[14], raw[15],
    ]);
    if sec < 0 || nsec < 0 || nsec >= 1_000_000_000 {
        return EINVAL;
    }
    let total = (sec as u64).saturating_mul(NSEC_PER_SEC) + nsec as u64;
    let deadline = if flags == 1 {
        total // TIMER_ABSTIME：单调时钟上的绝对截止点
    } else {
        crate::time::now_ns().saturating_add(total)
    };
    if total == 0 && flags == 0 {
        return 0;
    }
    if crate::time::now_ns() >= deadline {
        return 0;
    }
    if crate::syscall::sys_signal::has_pending_unignored() {
        return EINTR;
    }
    sleep_wait(deadline)
}

/// V8：clock_nanosleep 的独立完成槽等待（不重放、不恢复内核 C 栈）。
fn sleep_wait(deadline: u64) -> i32 {
    let pid = sched::current_pid();
    let tid = sched::current_tid();
    let Some(token) =
        crate::completion::alloc(crate::completion::KIND_CLOCK_SLEEP, pid, tid)
    else {
        return ENOMEM;
    };
    {
        let Some(found) = process::with_thread(pid, tid, |t| {
            t.sleep_until = deadline;
            t.nanosleep_deadline_ns = deadline;
            t.state = process::ThreadState::Blocked;
            t.pending_completion = token;
            crate::timer::cancel_for(pid, tid);
            crate::timer::add(deadline, pid, tid);
            true
        }) else {
            crate::completion::free(token);
            return ESRCH;
        };
        let _ = found;
    }
    crate::sched::arm_timer_deadline_ns(deadline);
    loop {
        crate::sched::yield_current();
        if crate::completion::try_take(token).is_none() && crate::time::now_ns() >= deadline {
            crate::completion::complete(token, 0);
        }
        if let Some(result) = crate::completion::try_take(token) {
            let fr = crate::percpu::current_trapframe();
            if fr != 0 {
                unsafe { (*(fr as *mut crate::idt::TrapFrame)).rax = result as u64 };
            }
            let _ = process::with_thread(pid, tid, |t| {
                if t.pending_completion == token {
                    t.pending_completion = 0;
                }
                t.nanosleep_deadline_ns = 0;
                t.sleep_until = 0;
            });
            crate::completion::free(token);
            return result as i32;
        }
    }
}

/// 定时睡眠 + 重放整条 syscall（poll 有界超时专用）。
///
/// `arm_timer=false`：定时器条目已由首轮装好（deadline 未变），本次只阻塞。
/// 必须这样——每次重放都 cancel+add 会让定时器堆每秒进出上百次，与 tick 的
/// peek_due_try 抢堆时可能丢条目 → 等待线程永远不醒（实测 tty 在
/// "unified console active" 之后偶发不出 login 提示符）。
pub(crate) fn sleep_until_deadline_restart(deadline: u64, arm_timer: bool) -> i32 {
    let tid = sched::current_tid();
    let pid = sched::current_pid();
    {
        let Some(()) = process::with_thread(pid, tid, |thread| {
            thread.sleep_until = deadline;
            thread.state = process::ThreadState::Blocked;
            if arm_timer {
                // 先清同线程残留条目再重臂，保证 ≤1 条活条目（与上同款）。
                crate::timer::cancel_for(pid, tid);
                crate::timer::add(deadline, pid, tid);
            }
        }) else {
            return ESRCH;
        };
    }
    // 丢失唤醒防线（置状态后复查）：唤醒方只认 Blocked。若信号在"上一次
    // 检查"与"标成 Blocked"之间到达，唤醒方看到 Running、唤醒列表为空。
    if crate::syscall::sys_signal::has_pending_unignored() {
        let _ = process::with_thread(pid, tid, |t| {
            if t.state == process::ThreadState::Blocked {
                crate::sched::resume_current(t, pid, 16);
            }
            t.sleep_until = 0;
        });
        crate::timer::cancel_for(pid, tid);
        return crate::syscall::block_and_restart_syscall();
    }
    if arm_timer {
        crate::sched::arm_timer_deadline_ns(deadline);
    }
    crate::syscall::block_and_restart_syscall()
}

/// 688 — time_diag(out[3])：读回最近一次定时器唤醒的三个时刻
/// `[armed_at, deadline, woke_at]`（纳秒）。仅用于定位唤醒延迟。
pub(super) fn sys_time_diag(out_ptr: u64) -> i32 {
    if check_user_ptr(out_ptr, 40).is_err() {
        return EFAULT;
    }
    let pid = crate::sched::current_pid();
    let tid = crate::sched::current_tid();
    let (arm, dl, woke, tcount, tat) = {
        let procs = crate::process::table_locked();
        let t = procs
            .iter()
            .find(|p| p.pid == pid)
            .and_then(|p| p.threads.iter().find(|t| t.tid == tid));
        match t {
            Some(t) => (t.diag_arm, t.diag_dl, t.diag_woke, 0u64, 0u64),
            None => (0u64, 0u64, 0u64, 0u64, 0u64),
        }
    };
    let mut raw = [0u8; 40];
    raw[0..8].copy_from_slice(&arm.to_le_bytes());
    raw[8..16].copy_from_slice(&dl.to_le_bytes());
    raw[16..24].copy_from_slice(&woke.to_le_bytes());
    raw[24..32].copy_from_slice(&tcount.to_le_bytes());
    raw[32..40].copy_from_slice(&tat.to_le_bytes());
    if copy_to_user(out_ptr, &raw).is_err() {
        return EFAULT;
    }
    0
}

pub(crate) fn sleep_until_deadline(deadline: u64, rem_ptr: u64) -> i32 {
/// 定时器堆睡眠公共路径： ??sleep_until + Blocked，注册定时器堆，让 ??CPU??/// 到期 ?tick_ap() 从堆弹出唤醒；无信号中断，rem 恒 ??0??
    let tid = sched::current_tid();
    let pid = sched::current_pid();
    {
        let Some(()) = process::with_thread(pid, tid, |thread| {
            thread.sleep_until = deadline;
            thread.state = process::ThreadState::Blocked;
            // 先撤销同线程全部残留条目再重臂:IRQ 路径的 cancel_for_try 拿不到
            // 锁时会延迟到 sched 冲刷环,期间线程被虚假唤醒/重睡会双份入堆
            // (1ms 轮询线程 = 每秒上千条陈旧条目,虚假唤醒 + 堆无界增长)。
            // cancel_for 用完整锁(进程上下文,锁序 2->3 合法),保证 ≤1 条活条目。
            crate::timer::cancel_for(pid, tid);
            crate::timer::add(deadline, pid, tid);
        }) else {
            return ESRCH;
        };
    }
    // Tickless: arm the local one-shot timer before blocking.  Without this
    // a 1ms nanosleep on an idle AP can sleep forever (no periodic tick).
    // 诊断：记录本线程的注册时刻（按 tid 归属，避免被其它进程的睡眠污染）。
    {
        let now = crate::time::now_ns();
        let _ = crate::process::with_thread(pid, tid, |t| {
            t.diag_arm = now;
            t.diag_dl = deadline;
            t.diag_woke = 0;
        });
    }
    crate::sched::arm_timer_deadline_ns(deadline);
    // 请求重调度：返回路径（trap stub）把本线程切走；到期 ?tick_ap()
    crate::sched::schedule();
    // 从定时器堆弹出并唤醒。sleep 未被信号中断，rem 恒 ??0??
    if rem_ptr != 0 {
        if check_user_ptr(rem_ptr, 16).is_err() {
            return EFAULT;
        }
        let zero = [0u8; 16];
        
        if copy_to_user(rem_ptr, &zero).is_err() {
            return EFAULT;
        }
    }
    0
}

// -----------------------------------------------------------------------
// P2: timerfd（定时器文件描述符）——事件循环基座 ?// new/old/curr 均 ??16 字 ??{it_interval: u64, it_value: u64}（纳秒）??// -----------------------------------------------------------------------

pub(super) fn sys_timerfd_create(clock_id: u32, flags: u32) -> i32 {
/// timerfd_create(clock_id, flags)：创 ?timerfd，返 ?fd??
    let pid = crate::sched::current_pid();
    let idx = match crate::timerfd::timerfd_create(pid, clock_id, flags) {
        Ok(i) => i,
        Err(e) => return e,
    };
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let userfd = match alloc_fd(slot) {
        Some(f) => f,
        None => {
            crate::timerfd::timerfd_close(idx);
            return EMFILE;
        }
    };
    set_fd_entry(
        slot,
        userfd,
        CapEntry {
            object: process::CapObject::TimerFd(idx),
            rights: process::CAP_READ | process::CAP_WRITE | process::CAP_DUP,
        },
    );
    userfd as i32
}

pub(super) fn sys_timerfd_settime(fd: u32, flags: u32, new_ptr: u64, old_ptr: u64) -> i32 {
/// timerfd_settime(fd, flags, new_ptr, old_ptr)：arm/disarm??/// flags ??0 = TFD_TIMER_ABSTIME（绝对单调截止点） ?
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let entry = fd_entry(slot, fd as usize);
    let process::CapObject::TimerFd(idx) = entry.object else {
        return if entry.is_free() { EBADF } else { EINVAL };
    };
    if !entry.has(process::CAP_WRITE) {
        return EPERM;
    }
    let mut kv = [0u8; 32];
    // POSIX itimerspec：{it_interval, it_value}，各 ?{tv_sec: i64, tv_nsec: i64}??    // 纳 ??= sec*1e9 + nsec（ ??nsec 按借位语义取正） ?
    if check_user_ptr(new_ptr, 32).is_err() {
        return EFAULT;
    }
    if copy_from_user(new_ptr, &mut kv).is_err() {
        return EFAULT;
    }
    let iv_sec = i64::from_ne_bytes(kv[0..8].try_into().unwrap());
    let iv_nsec = i64::from_ne_bytes(kv[8..16].try_into().unwrap());
    let it_sec = i64::from_ne_bytes(kv[16..24].try_into().unwrap());
    let it_nsec = i64::from_ne_bytes(kv[24..32].try_into().unwrap());
    if iv_sec < 0 || it_sec < 0 {
        return EINVAL;
    }
    let interval = (iv_sec as u64)
        .saturating_mul(1_000_000_000)
        .saturating_add(iv_nsec.max(0) as u64);
    let value = (it_sec as u64)
        .saturating_mul(1_000_000_000)
        .saturating_add(it_nsec.max(0) as u64);
    let now = crate::time::now_ns();
    let old = match crate::timerfd::timerfd_arm(idx, flags, interval, value, now) {
        Ok(o) => o,
        Err(e) => return e,
    };
    if old_ptr != 0 {
        if check_user_ptr(old_ptr, 32).is_err() {
            return EFAULT;
        }
        let mut ob = [0u8; 32];
        ob[0..8].copy_from_slice(&((old.0 / 1_000_000_000) as i64).to_ne_bytes());
        ob[8..16].copy_from_slice(&((old.0 % 1_000_000_000) as i64).to_ne_bytes());
        ob[16..24].copy_from_slice(&((old.1 / 1_000_000_000) as i64).to_ne_bytes());
        ob[24..32].copy_from_slice(&((old.1 % 1_000_000_000) as i64).to_ne_bytes());
        if copy_to_user(old_ptr, &ob).is_err() {
            return EFAULT;
        }
    }
    0
}

pub(super) fn sys_timerfd_gettime(fd: u32, curr_ptr: u64) -> i32 {
/// timerfd_gettime(fd, curr_ptr)：返 ?{it_interval, it_value(剩余纳秒)}??
    let Some(slot) = current_proc_slot() else { return ESRCH; };
    let entry = fd_entry(slot, fd as usize);
    let process::CapObject::TimerFd(idx) = entry.object else {
        return if entry.is_free() { EBADF } else { EINVAL };
    };
    let now = crate::time::now_ns();
    let (interval, remaining) = match crate::timerfd::timerfd_get(idx, now) {
        Ok(v) => v,
        Err(e) => return e,
    };
    if check_user_ptr(curr_ptr, 32).is_err() {
        return EFAULT;
    }
    let mut ob = [0u8; 32];
    ob[0..8].copy_from_slice(&((interval / 1_000_000_000) as i64).to_ne_bytes());
    ob[8..16].copy_from_slice(&((interval % 1_000_000_000) as i64).to_ne_bytes());
    ob[16..24].copy_from_slice(&((remaining / 1_000_000_000) as i64).to_ne_bytes());
    ob[24..32].copy_from_slice(&((remaining % 1_000_000_000) as i64).to_ne_bytes());
    if copy_to_user(curr_ptr, &ob).is_err() {
        return EFAULT;
    }
    0
}
