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
    // P6: 閸楁洝鐨熺痪宕囶潡鐠?TSC(now_ns),娑撳秴鍟€閻?PIT tick 缁鐭戞惔锔藉腹缁犳ぜ鈧?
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
    // P3.5: 閻紕婀㈤弨閫涜礋閵嗗苯鐣鹃弮璺烘珤閸?+ 鐠佲晛鍤?CPU閵嗗稄绱濇稉宥呭晙韫囨瑧鐡?spin_loop 閻懷勭壋閵?    // P6: deadline 娑撳搫宕熺拫鍐捈缁?TSC),娑?tick_ap() 閻?pop_due(now_ns) 鐎靛綊缍堥妴?
    if total == 0 {
        return 0;
    }
    sleep_until_deadline(crate::time::now_ns().saturating_add(total), rem_ptr)
}

/// P6-1b: hrtimer 閻劍鍩涢幀浣瑰复閸?閳ユ柡鈧?clock_nanosleep閵?/// a=clock_id(娴?CLOCK_MONOTONIC=1), b=flags(0 閻╃顕?/ 1 TIMER_ABSTIME),
/// c=req timespec, d=rem timespec閵?/// 缂佹繂顕Ο鈥崇础閿涙瓰eadline 閻╁瓨甯撮崣?req 閻ㄥ嫬宕熺拫鍐捈缁夋帒鈧》绱欐稉?clock_gettime(MONOTONIC) 閸氬本绨?TSC閿涘绱?
pub(super) fn sys_clock_nanosleep(clock_id: u32, flags: u32, req_ptr: u64, rem_ptr: u64) -> i32 {
/// 闂婃娊顣?鐎圭偞妞傜痪璺ㄢ柤閸欘垳鏁ら妴瀹痮w + 閸涖劍婀￠妴宥堫吀缁犳ぞ绗呮稉鈧▎锛勭卜鐎?deadline閿涘矂浼╅崗宥嗙磽缁夎崵鐤粔顖樷偓?
    if clock_id != 1 {
        return EINVAL;
        // 閸欘亜鐤勯悳?CLOCK_MONOTONIC閿涙被EALTIME 缂佹繂顕幑銏㈢暬娓氭繆绂?RTC 閺嶁剝妞傞敍灞炬畯娑撳秵鏁幐浣碘偓?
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
        total // TIMER_ABSTIME閿涙艾宕熺拫鍐╂闁界喍绗傞惃鍕卜鐎佃鍩呭銏㈠仯
    } else {
        crate::time::now_ns().saturating_add(total)
    };
    if total == 0 && flags == 0 {
        return 0;
    }
    sleep_until_deadline(deadline, rem_ptr)
}

pub(super) fn sleep_until_deadline(deadline: u64, rem_ptr: u64) -> i32 {
/// 鐎规碍妞傞崳銊ョ垻閻紕婀㈤崗顒€鍙＄捄顖氱窞閿涙氨鐤?sleep_until + Blocked閿涘本鏁為崘灞界暰閺冭泛娅掗崼鍡礉鐠佲晛鍤?CPU閵?/// 閸掔増婀￠悽?tick_ap() 娴犲骸鐖㈠鐟板毉閸炪倝鍟嬮敍娑欐￥娣団€冲娇娑擃厽鏌囬敍瀹篹m 閹帒鍟?0閵?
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
        // 鐎规碍妞傞崳銊ョ垻閿涘潤evel 3閿涘婀潻娑氣柤鐞涖劑鏀ｉ敍鍧檈vel 2閿涘鍞村▔銊ュ斀閿涙岸鏀ｆ惔?2閳? 閸氬牊纭堕妴?        // 閸氬矂鏀ｉ崘鍛暚閹存劕褰查柆鍨帳閵嗗leep_until 瀹歌尙鐤嗘担鍡楃垻閺冪姵娼惄顔衡偓宥囨畱娑撱垹銇戦崬銈夊晪缁愭褰涢妴?
    }
    // 鐠囬攱鐪伴柌宥堢殶鎼达讣绱版潻鏂挎礀鐠侯垰绶為敍鍧眗ap stub閿涘濡搁張顒傚殠缁嬪鍨忕挧甯幢閸掔増婀￠悽?tick_ap()
    crate::sched::schedule();
    // 娴犲骸鐣鹃弮璺烘珤閸棗鑴婇崙鍝勮嫙閸炪倝鍟嬮妴淇縧eep 閺堫亣顫︽穱鈥冲娇娑擃厽鏌囬敍瀹篹m 閹帊璐?0閵?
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
// P2: timerfd閿涘牆鐣鹃弮璺烘珤閺傚洣娆㈤幓蹇氬牚缁楋讣绱氶垾鏂衡偓鏂剧皑娴犺泛鎯婇悳顖氱唨鎼囱佲偓?// new/old/curr 閸у洣璐?16 鐎涙濡?{it_interval: u64, it_value: u64}閿涘牏鎾肩粔鎺炵礆閵?// -----------------------------------------------------------------------

pub(super) fn sys_timerfd_create(clock_id: u32, flags: u32) -> i32 {
/// timerfd_create(clock_id, flags)閿涙艾鍨卞?timerfd閿涘矁绻戦崶?fd閵?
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
/// timerfd_settime(fd, flags, new_ptr, old_ptr)閿涙瓫rm/disarm閵?/// flags 娴?0 = TFD_TIMER_ABSTIME閿涘牏绮风€电懓宕熺拫鍐╁焻濮濄垻鍋ｉ敍澶堚偓?
    let slot = current_proc_slot();
    let entry = fd_entry(slot, fd as usize);
    let process::CapObject::TimerFd(idx) = entry.object else {
        return if entry.is_free() { EBADF } else { EINVAL };
    };
    let mut kv = [0u8; 32];
    // POSIX itimerspec閿涙it_interval, it_value}閿涘苯鎮囨稉?{tv_sec: i64, tv_nsec: i64}閵?    // 缁惧磭顫?= sec*1e9 + nsec閿涘牐绀?nsec 閹稿鈧喍缍呯拠顓濈疅閸欐牗顒滈敍澶堚偓?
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
/// timerfd_gettime(fd, curr_ptr)閿涙俺绻戦崶?{it_interval, it_value(閸撯晙缍戠痪宕囶潡)}閵?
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
