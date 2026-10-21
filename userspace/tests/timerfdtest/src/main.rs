// timerfdtest — P2 timerfd 用户态回归（syscall 381/382/383，经 libc 封装，零裸 syscall）。
//   1) create(CLOCK_MONOTONIC) → 合法 fd；
//   2) one-shot 相对：settime({0, 200ms})，read 返回 1，实测 ≈200ms；
//   3) periodic：settime({100ms, 300ms})，连续 3 次 read 各返回 1，间隔 ≈100ms；
//   4) 绝对模式 TFD_TIMER_ABSTIME：deadline=now+150ms，read 返回 1，实测 ≈150ms；
//   5) disarm：settime({0,0}) 后 gettime remaining==0；
//   6) 非法 fd settime → -1 / errno=EBADF；
//   7) close 后 read → -1 / errno=EBADF。


use std::io::Write;

use libc::{
    c_int, c_void, close, clock_gettime, clockid_t, read, ssize_t, timerfd_create,
    timerfd_gettime, timerfd_settime, timespec, itimerspec, CLOCK_MONOTONIC,
    TFD_TIMER_ABSTIME, EBADF,
};

fn errno() -> c_int {
    // errno 定位走 libc 声明层(__errno_location 为唯一符号,2026-10-21)。
    unsafe { *libc::__errno_location() }
}

fn now_ns() -> u64 {
    let mut ts = timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    let r = unsafe { clock_gettime(CLOCK_MONOTONIC as clockid_t, &mut ts) };
    assert_eq!(r, 0);
    ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64
}

fn tfd_settime(fd: c_int, flags: c_int, interval_ns: u64, value_ns: u64) -> c_int {
    let it = timespec {
        tv_sec: (interval_ns / 1_000_000_000) as i64,
        tv_nsec: (interval_ns % 1_000_000_000) as i64,
    };
    let val = timespec {
        tv_sec: (value_ns / 1_000_000_000) as i64,
        tv_nsec: (value_ns % 1_000_000_000) as i64,
    };
    let its = itimerspec {
        it_interval: it,
        it_value: val,
    };
    unsafe { timerfd_settime(fd, flags, &its, std::ptr::null_mut()) }
}

fn tfd_gettime(fd: c_int) -> (c_int, u64, u64) {
    let mut its = itimerspec {
        it_interval: timespec { tv_sec: 0, tv_nsec: 0 },
        it_value: timespec { tv_sec: 0, tv_nsec: 0 },
    };
    let r = unsafe { timerfd_gettime(fd, &mut its) };
    let iv = its.it_interval.tv_sec as u64 * 1_000_000_000 + its.it_interval.tv_nsec as u64;
    let rem = its.it_value.tv_sec as u64 * 1_000_000_000 + its.it_value.tv_nsec as u64;
    (r, iv, rem)
}

fn tfd_read(fd: c_int) -> (ssize_t, u64) {
    let mut cnt = 0u64;
    let r = unsafe { read(fd, &mut cnt as *mut u64 as *mut c_void, 8) };
    (r, cnt)
}

fn main() {
    let mut out = std::io::stdout();
    let mut fail = 0usize;
    let _ = out.write_all(b"[timerfdtest] start\n");
    let _ = out.flush();

    // 1) create
    let fd = unsafe { timerfd_create(CLOCK_MONOTONIC as clockid_t, 0) };
    let ok1 = fd >= 0;
    let _ = out.write_all(format!("[timerfdtest] create -> fd={fd} ok={ok1}\n").as_bytes());
    if !ok1 {
        fail += 1;
        let _ = out.write_all(format!("[timerfdtest] FAILED {fail}/7\n").as_bytes());
        return;
    }

    // 2) one-shot 相对 200ms
    let t0 = now_ns();
    let r2 = tfd_settime(fd, 0, 0, 200_000_000);
    let (rr, cnt2) = tfd_read(fd);
    let t1 = now_ns();
    let el2 = t1 - t0;
    let ok2 = r2 == 0 && rr == 8 && cnt2 == 1 && el2 >= 200_000_000 && el2 < 2_000_000_000;
    let _ = out.write_all(format!("[timerfdtest] one-shot 200ms -> set={r2} read={rr} cnt={cnt2} elapsed={}ms ok={ok2}\n", el2 / 1_000_000).as_bytes());
    if !ok2 {
        fail += 1;
    }

    // 3) periodic：首 300ms，周期 100ms；连续 3 次 read 各 1 次
    let r3 = tfd_settime(fd, 0, 100_000_000, 300_000_000);
    let mut el3 = [0u64; 3];
    let mut all3 = true;
    for i in 0..3 {
        let t0i = now_ns();
        let (rr, cnt) = tfd_read(fd);
        el3[i] = now_ns() - t0i;
        all3 &= rr == 8 && cnt == 1;
    }
    // 每次 read 的等待时间：首周期 300ms；后续各周期 100ms，
    // 允许调度/消费时序抖动（首周期只长不短，后续周期可略短）。
    let ok3 = r3 == 0
        && all3
        && el3[0] >= 290_000_000 && el3[0] < 2_000_000_000
        && el3[1] >= 85_000_000 && el3[1] < 200_000_000
        && el3[2] >= 85_000_000 && el3[2] < 200_000_000;
    let _ = out.write_all(format!(
        "[timerfdtest] periodic(100/300ms) -> set={r3} el=[{} {} {}]ms ok={ok3}\n",
        el3[0] / 1_000_000, el3[1] / 1_000_000, el3[2] / 1_000_000
    ).as_bytes());
    if !ok3 {
        fail += 1;
    }

    // 4) 绝对模式：deadline = now + 150ms
    let deadline = now_ns() + 150_000_000;
    let t4 = now_ns();
    let r4 = tfd_settime(fd, TFD_TIMER_ABSTIME, 0, deadline);
    let (rr4, cnt4) = tfd_read(fd);
    let el4 = now_ns() - t4;
    let ok4 = r4 == 0 && rr4 == 8 && cnt4 == 1 && el4 >= 150_000_000 && el4 < 2_000_000_000;
    let _ = out.write_all(format!("[timerfdtest] abstime 150ms -> set={r4} read={rr4} cnt={cnt4} elapsed={}ms ok={ok4}\n", el4 / 1_000_000).as_bytes());
    if !ok4 {
        fail += 1;
    }

    // 5) disarm 后 gettime remaining==0
    let r5 = tfd_settime(fd, 0, 0, 0);
    let (rg, iv, rem) = tfd_gettime(fd);
    let ok5 = r5 == 0 && rg == 0 && iv == 0 && rem == 0;
    let _ = out.write_all(format!("[timerfdtest] disarm+gettime -> set={r5} get={rg} interval={iv} remaining={rem} ok={ok5}\n").as_bytes());
    if !ok5 {
        fail += 1;
    }

    // 6) 非法 fd settime → -1 / EBADF
    let rp = unsafe { close(-1) };
    let ep = errno();
    let _ = out.write_all(format!("[timerfdtest] probe close(-1) -> {rp} errno={ep}\n").as_bytes());
    let r6 = tfd_settime(9999, 0, 0, 100_000_000);
    let e6 = errno();
    let ok6 = r6 == -1 && e6 == EBADF;
    let _ = out.write_all(format!("[timerfdtest] badfd settime -> {r6} errno={e6} (expect EBADF={EBADF}) ok={ok6}\n").as_bytes());
    if !ok6 {
        fail += 1;
    }

    // 7) close 后 read → -1 / EBADF
    let rc = unsafe { close(fd) };
    let (rr7, _) = tfd_read(fd);
    let e7 = errno();
    let ok7 = rc == 0 && rr7 == -1 && e7 == EBADF;
    let _ = out.write_all(format!("[timerfdtest] close+read -> close={rc} read={rr7} errno={e7} ok={ok7}\n").as_bytes());
    if !ok7 {
        fail += 1;
    }

    if fail == 0 {
        let _ = out.write_all(b"[timerfdtest] all PASS\n");
    } else {
        let _ = out.write_all(format!("[timerfdtest] FAILED {fail}/7\n").as_bytes());
    }
    let _ = out.flush();
}
