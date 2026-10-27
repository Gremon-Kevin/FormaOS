#![feature(restricted_std)]

//! jitterprobe — 唤醒延迟基线（WP0）：把「超时晚到」拆成三条路径分别测量。
//!
//! 目的：把「超时晚到」拆成三条独立路径，同一份程序里各测 30 次：
//!   A) `clock_nanosleep(ABSTIME, +10ms)`  —— 纯定时器路径
//!   B) `nanosleep(10ms)`                  —— 相对睡眠路径
//!   C) `pthread_cond_timedwait(10ms)`     —— 重放 + 截止路径
//! 输出 p50 / max 超调（实际 - 期望）。三者若都 2x，问题在定时器；
//! 只有 C 差，问题在重放/唤醒。
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

static FAILED: AtomicBool = AtomicBool::new(false);

fn check(name: &str, ok: bool) {
    println!("jitterprobe: {} {}", if ok { "ok  " } else { "FAIL" }, name);
    if !ok {
        FAILED.store(true, Ordering::SeqCst);
    }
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
    println!(
        "jitterprobe:       {} overshoot min={}us p50={}us max={}us",
        label,
        min / 1000,
        p50 / 1000,
        max / 1000
    );
}

/// A) 绝对截止睡眠（TIMER_ABSTIME）。
fn bench_clock_nanosleep(n: usize, ms: i64) -> Vec<i64> {
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        let start = now_mono_ns();
        let target = start + (ms as u64) * 1_000_000;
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
        let el = now_mono_ns().saturating_sub(target) as i64;
        out.push(el);
    }
    out
}

/// B) 相对睡眠。
fn bench_nanosleep(n: usize, ms: i64) -> Vec<i64> {
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        let t0 = Instant::now();
        let req = libc::timespec {
            tv_sec: ms / 1000,
            tv_nsec: (ms % 1000) * 1_000_000,
        };
        unsafe { libc::nanosleep(&req, core::ptr::null_mut()) };
        out.push(t0.elapsed().as_nanos() as i64 - ms * 1_000_000);
    }
    out
}

/// C) condvar 定时等待（重放 + 截止路径）。
fn bench_cond_timedwait(n: usize, ms: i64) -> Vec<i64> {
    let mut mtx: libc::pthread_mutex_t = unsafe { core::mem::zeroed() };
    let mut cond: libc::pthread_cond_t = unsafe { core::mem::zeroed() };
    unsafe {
        libc::pthread_mutex_init(&mut mtx, core::ptr::null());
        libc::pthread_cond_init(&mut cond, core::ptr::null());
    }
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        let t0 = Instant::now();
        let mut dl: libc::timespec = unsafe { core::mem::zeroed() };
        unsafe { libc::clock_gettime(libc::CLOCK_REALTIME, &mut dl) };
        dl.tv_nsec += ms * 1_000_000;
        if dl.tv_nsec >= 1_000_000_000 {
            dl.tv_nsec -= 1_000_000_000;
            dl.tv_sec += 1;
        }
        unsafe {
            libc::pthread_mutex_lock(&mut mtx);
            libc::pthread_cond_timedwait(&mut cond, &mut mtx, &dl);
            libc::pthread_mutex_unlock(&mut mtx);
        }
        out.push(t0.elapsed().as_nanos() as i64 - ms * 1_000_000);
    }
    unsafe {
        libc::pthread_cond_destroy(&mut cond);
        libc::pthread_mutex_destroy(&mut mtx);
    }
    out
}

fn main() {
    println!("jitterprobe: start");
    let n = 30;
    let ms = 10;

    let a = bench_clock_nanosleep(n, ms);
    stats(a.clone(), "clock_nanosleep(10ms)");
    let b = bench_nanosleep(n, ms);
    stats(b.clone(), "nanosleep(10ms)      ");
    let c = bench_cond_timedwait(n, ms);
    stats(c.clone(), "cond_timedwait(10ms) ");

    // 功能门槛：不能挂死、不能超调到一个数量级以上。
    let limit = 1_000_000_000i64; // 1s
    check(
        "clock_nanosleep bounded",
        a.iter().all(|v| *v < limit),
    );
    check("nanosleep bounded", b.iter().all(|v| *v < limit));
    check("cond_timedwait bounded", c.iter().all(|v| *v < limit));



    if FAILED.load(Ordering::SeqCst) {
        println!("jitterprobe: FAIL");
        std::process::exit(1);
    }
    println!("jitterprobe: ALL GREEN");
}
