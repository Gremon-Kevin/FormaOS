// hrtest — P6-1b hrtimer 用户态接口回归（clock_nanosleep, 380）。
//   1) 相对模式 flags=0：睡 300ms，实测经过时间；
//   2) 绝对模式 flags=1（TIMER_ABSTIME）：deadline=now+200ms，
//      睡到绝对截止点，实测偏差（应接近 0 且为正）；
//   3) 非法 flags=2 → EINVAL。


use std::io::Write;

const SYS_clock_gettime: u64 = 228;
const SYS_clock_nanosleep: u64 = 380;
const CLOCK_MONOTONIC: u64 = 1;
const EINVAL: i64 = 22;

fn syscall2(n: u64, a: u64, b: u64) -> i64 {
    unsafe { libc::syscall(n as libc::c_long, a, b) as i64 }
}

fn syscall4(n: u64, a: u64, b: u64, c: u64, d: u64) -> i64 {
    unsafe { libc::syscall(n as libc::c_long, a, b, c, d) as i64 }
}

fn now_ns() -> u64 {
    let mut ts = [0u64; 2];
    let r = syscall2(SYS_clock_gettime, CLOCK_MONOTONIC, &mut ts as *mut u64 as u64);
    assert_eq!(r, 0);
    ts[0] * 1_000_000_000 + ts[1]
}

fn main() {
    let mut out = std::io::stdout();
    let mut fail = 0usize;

    // 1) 相对模式
    let t0 = now_ns();
    let rel = [0i64, 300_000_000i64]; // 300ms
    let r1 = syscall4(SYS_clock_nanosleep, CLOCK_MONOTONIC, 0, &rel as *const i64 as u64, 0);
    let t1 = now_ns();
    let elapsed = t1 - t0;
    let ok1 = r1 == 0 && elapsed >= 300_000_000 && elapsed < 2_000_000_000;
    let _ = out.write_all(format!("[hrtest] rel 300ms -> {r1} elapsed={}ms ok={ok1}\n", elapsed / 1_000_000).as_bytes());
    if !ok1 {
        fail += 1;
    }

    // 2) 绝对模式：deadline = now + 200ms
    let now = now_ns();
    let deadline = (now + 200_000_000) as i64;
    let abs = [deadline / 1_000_000_000, deadline % 1_000_000_000];
    let r2 = syscall4(SYS_clock_nanosleep, CLOCK_MONOTONIC, 1, &abs as *const i64 as u64, 0);
    let t2 = now_ns();
    let elapsed2 = t2 - now;
    // 绝对模式应睡到 deadline，偏差 = 实际 - 期望（正偏差为调度开销，负偏差为过早唤醒）
    let expect = 200_000_000u64;
    let drift = elapsed2 as i64 - expect as i64;
    let ok2 = r2 == 0 && drift >= 0 && drift < 1_000_000_000;
    let _ = out.write_all(format!("[hrtest] abs 200ms -> {r2} elapsed={}ms drift={}ms ok={ok2}\n", elapsed2 / 1_000_000, drift / 1_000_000).as_bytes());
    if !ok2 {
        fail += 1;
    }

    // 3) 非法 flags
    let r3 = syscall4(SYS_clock_nanosleep, CLOCK_MONOTONIC, 2, &rel as *const i64 as u64, 0);
    let ok3 = r3 == -EINVAL;
    let _ = out.write_all(format!("[hrtest] flags=2 -> {r3} (expect -22) ok={ok3}\n").as_bytes());
    if !ok3 {
        fail += 1;
    }

    if fail == 0 {
        let _ = out.write_all(b"[hrtest] all PASS\n");
    } else {
        let _ = out.write_all(format!("[hrtest] FAIL count={fail}\n").as_bytes());
    }
    let _ = out.flush();
}
