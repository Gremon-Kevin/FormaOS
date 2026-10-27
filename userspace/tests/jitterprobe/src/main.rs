#![feature(restricted_std)]

//! jitterprobe — 唤醒延迟基线（WP0），**分区段**测量以便二分挂起点。
//!
//! 每段结束立即 `flush`，所以卡在哪一段从串口最后一行就能看出来：
//!   A) `clock_nanosleep(CLOCK_MONOTONIC, TIMER_ABSTIME, +10ms)`
//!   B) `nanosleep(10ms)`
//!   C) `pthread_cond_timedwait(10ms)`

use std::io::Write;
use std::time::Instant;

fn say(s: &str) {
    println!("jitterprobe: {}", s);
    let _ = std::io::stdout().flush();
}

fn now_mono_ns() -> u64 {
    let mut ts: libc::timespec = unsafe { core::mem::zeroed() };
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    (ts.tv_sec as u64) * 1_000_000_000 + ts.tv_nsec as u64
}

fn stats(mut v: Vec<i64>, label: &str) {
    v.sort_unstable();
    let p50 = v[v.len() / 2];
    let max = *v.last().unwrap();
    let min = v[0];
    say(&format!(
        "{} overshoot min={}us p50={}us max={}us",
        label,
        min / 1000,
        p50 / 1000,
        max / 1000
    ));
}

fn main() {
    const N: usize = 5;
    const MS: i64 = 10;
    say("start");

    // ---- A) 绝对截止睡眠 ----
    say("A begin clock_nanosleep");
    let mut a = Vec::new();
    for _ in 0..N {
        let start = now_mono_ns();
        let target = start + (MS as u64) * 1_000_000;
        let req = libc::timespec {
            tv_sec: (target / 1_000_000_000) as i64,
            tv_nsec: (target % 1_000_000_000) as i64,
        };
        unsafe {
            libc::clock_nanosleep(
                libc::CLOCK_MONOTONIC,
                libc::TIMER_ABSTIME,
                &req,
                core::ptr::null_mut(),
            )
        };
        a.push(now_mono_ns().saturating_sub(target) as i64);
    }
    stats(a, "clock_nanosleep(10ms)");
    say("A done");

    // ---- B) 相对睡眠 ----
    say("B begin nanosleep");
    let mut b = Vec::new();
    for _ in 0..N {
        let t0 = Instant::now();
        let req = libc::timespec {
            tv_sec: 0,
            tv_nsec: MS * 1_000_000,
        };
        unsafe { libc::nanosleep(&req, core::ptr::null_mut()) };
        b.push(t0.elapsed().as_nanos() as i64 - MS * 1_000_000);
    }
    stats(b, "nanosleep(10ms)      ");
    say("B done");

    // ---- C) condvar 定时等待 ----
    say("C begin cond_timedwait");
    let mut mtx: libc::pthread_mutex_t = unsafe { core::mem::zeroed() };
    let mut cond: libc::pthread_cond_t = unsafe { core::mem::zeroed() };
    unsafe {
        libc::pthread_mutex_init(&mut mtx, core::ptr::null());
        libc::pthread_cond_init(&mut cond, core::ptr::null());
    }
    let mut c = Vec::new();
    for _ in 0..N {
        let t0 = Instant::now();
        let mut dl: libc::timespec = unsafe { core::mem::zeroed() };
        unsafe { libc::clock_gettime(libc::CLOCK_REALTIME, &mut dl) };
        dl.tv_nsec += MS * 1_000_000;
        if dl.tv_nsec >= 1_000_000_000 {
            dl.tv_nsec -= 1_000_000_000;
            dl.tv_sec += 1;
        }
        unsafe {
            libc::pthread_mutex_lock(&mut mtx);
            libc::pthread_cond_timedwait(&mut cond, &mut mtx, &dl);
            libc::pthread_mutex_unlock(&mut mtx);
        }
        c.push(t0.elapsed().as_nanos() as i64 - MS * 1_000_000);
    }
    stats(c, "cond_timedwait(10ms) ");
    say("C done");

    say("ALL GREEN");
}
