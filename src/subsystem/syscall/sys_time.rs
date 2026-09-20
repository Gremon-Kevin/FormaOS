use super::*;

const NSEC_PER_SEC: u64 = 1_000_000_000;
const NSEC_PER_TICK: u64 = 10_000_000; // PIT is 100 Hz

fn is_leap_year(year: u16) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

fn realtime_seconds() -> u64 {
    const MONTH_DAYS: [u16; 12] = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];

    let dt = crate::time::DateTime::read();
    let mut days = 0u64;
    let mut year = 1970u16;
    while year < dt.year {
        days += if is_leap_year(year) { 366 } else { 365 };
        year += 1;
    }
    for month in 1..dt.month {
        days += MONTH_DAYS[(month - 1) as usize] as u64;
        if month == 2 && is_leap_year(dt.year) {
            days += 1;
        }
    }
    days += dt.day.saturating_sub(1) as u64;
    days * 86_400 + dt.hour as u64 * 3_600 + dt.minute as u64 * 60 + dt.second as u64
}

pub(super) fn sys_clock_gettime(clock_id: u32, tp_ptr: u64) -> i32 {
    if check_user_ptr(tp_ptr, 16).is_err() {
        return EFAULT;
    }
    let total_ns = crate::time::now_ns();
    // P6: 单调纳秒??TSC(now_ns),不再??PIT tick 粗粒度推算 ??
    let seconds = match clock_id {
        // CLOCK_REALTIME: RTC calendar time with PIT-derived subsecond precision.
        0 => realtime_seconds(),
        // CLOCK_MONOTONIC: boot-relative time, unaffected by RTC reads.
        1 => total_ns / NSEC_PER_SEC,
        _ => return EINVAL,
    };
    let ts = [seconds as i64, (total_ns % NSEC_PER_SEC) as i64];
    let mut raw = [0u8; 16];
    raw[0..8].copy_from_slice(&ts[0].to_le_bytes());
    raw[8..16].copy_from_slice(&ts[1].to_le_bytes());
    unsafe {
        if copy_to_user(tp_ptr, &raw).is_err() {
            return EFAULT;
        }
    }
    0
}

pub(super) fn sys_nanosleep(req_ptr: u64, rem_ptr: u64) -> i32 {
    if check_user_ptr(req_ptr, 16).is_err() {
        return EFAULT;
    }
    let mut raw = [0u8; 16];
    unsafe {
        if copy_from_user(req_ptr, &mut raw).is_err() {
            return EFAULT;
        }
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
    // P3.5: 睡眠改为「定时器??+ 让 ??CPU」，不再忙 ??spin_loop 烧核??    // P6: deadline 为单调纳??TSC),??tick_ap() ??pop_due(now_ns) 对齐 ?
    if total == 0 {
        return 0;
    }
    sleep_until_deadline(crate::time::now_ns().saturating_add(total), rem_ptr)
}

/// P6-1b: hrtimer 用户态接??— ??clock_nanosleep??/// a=clock_id(??CLOCK_MONOTONIC=1), b=flags(0 相 ??/ 1 TIMER_ABSTIME),
/// c=req timespec, d=rem timespec??/// 绝对模式：deadline 直接 ?req 的单调纳秒值（ ?clock_gettime(MONOTONIC) 同 ??TSC） ??
pub(super) fn sys_clock_nanosleep(clock_id: u32, flags: u32, req_ptr: u64, rem_ptr: u64) -> i32 {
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
    unsafe {
        if copy_from_user(req_ptr, &mut raw).is_err() {
            return EFAULT;
        }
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
    sleep_until_deadline(deadline, rem_ptr)
}

pub(super) fn sleep_until_deadline(deadline: u64, rem_ptr: u64) -> i32 {
/// 定时器堆睡眠公共路径： ??sleep_until + Blocked，注册定时器堆，让 ??CPU??/// 到期 ?tick_ap() 从堆弹出唤醒；无信号中断，rem 恒 ??0??
    let slot = current_proc_slot();
    let tid = sched::current_tid();
    let pid = sched::current_pid();
    {
        let mut procs = process::table_locked();
        let Some(thread) = procs[slot].threads.iter_mut().find(|t| t.tid == tid) else {
            return ESRCH;
        };
        thread.sleep_until = deadline;
        thread.state = process::ThreadState::Blocked;
        crate::timer::add(deadline, pid, tid);
        // 定时器堆（level 3）在进程表锁（level 2）内注册：锁 ?2?? 合法 ?        // 同锁内完成可避免「sleep_until 已置但堆无条目」的丢失唤醒窗口 ?
    }
    // 请求重调度：返回路径（trap stub）把本线程切走；到期 ?tick_ap()
    crate::sched::schedule();
    // 从定时器堆弹出并唤醒。sleep 未被信号中断，rem 恒 ??0??
    if rem_ptr != 0 {
        if check_user_ptr(rem_ptr, 16).is_err() {
            return EFAULT;
        }
        let zero = [0u8; 16];
        unsafe {
            if copy_to_user(rem_ptr, &zero).is_err() {
                return EFAULT;
            }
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
    let slot = current_proc_slot();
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
            rights: process::CAP_READ | process::CAP_DUP,
        },
    );
    userfd as i32
}

pub(super) fn sys_timerfd_settime(fd: u32, flags: u32, new_ptr: u64, old_ptr: u64) -> i32 {
/// timerfd_settime(fd, flags, new_ptr, old_ptr)：arm/disarm??/// flags ??0 = TFD_TIMER_ABSTIME（绝对单调截止点） ?
    let slot = current_proc_slot();
    let entry = fd_entry(slot, fd as usize);
    let process::CapObject::TimerFd(idx) = entry.object else {
        return if entry.is_free() { EBADF } else { EINVAL };
    };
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
        if unsafe { copy_to_user(old_ptr, &ob) }.is_err() {
            return EFAULT;
        }
    }
    0
}

pub(super) fn sys_timerfd_gettime(fd: u32, curr_ptr: u64) -> i32 {
/// timerfd_gettime(fd, curr_ptr)：返 ?{it_interval, it_value(剩余纳秒)}??
    let slot = current_proc_slot();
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
    if unsafe { copy_to_user(curr_ptr, &ob) }.is_err() {
        return EFAULT;
    }
    0
}
