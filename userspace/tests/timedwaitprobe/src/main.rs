#![feature(restricted_std)]

//! timedwaitprobe — POSIX 定时等待验收（WP1）。
//!
//! 被测语义全部来自 POSIX，而不是某个库的包装：
//!   1) 默认时钟（REALTIME）的 `pthread_cond_timedwait` 到点返回 `ETIMEDOUT`；
//!   2) `pthread_condattr_setclock(CLOCK_MONOTONIC)` 后，abstime 按单调钟解释；
//!   3) 显式唤醒优先于超时（等 5s 的等待者应在 20ms 被 signal 唤醒）；
//!   4) `broadcast` 唤醒两个等待者；
//!   5) 超时与唤醒竞争：200 轮 1ms 超时不得挂死；
//!   6) 非法时钟被 `pthread_condattr_setclock` 拒绝（EINVAL）；
//!   7) 已经过期的绝对截止立即返回 `ETIMEDOUT`（不睡）。

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};

static FAILED: AtomicBool = AtomicBool::new(false);

fn check(name: &str, ok: bool) {
    println!("timedwaitprobe: {} {}", if ok { "ok  " } else { "FAIL" }, name);
    if !ok {
        FAILED.store(true, Ordering::SeqCst);
    }
}

/// 目标时钟上「现在 + ms」的绝对 timespec。
fn abs_deadline(clock: libc::clockid_t, ms: i64) -> libc::timespec {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    let r = unsafe { libc::clock_gettime(clock, &mut ts) };
    assert_eq!(r, 0, "clock_gettime failed");
    ts.tv_nsec += ms * 1_000_000;
    while ts.tv_nsec >= 1_000_000_000 {
        ts.tv_nsec -= 1_000_000_000;
        ts.tv_sec += 1;
    }
    while ts.tv_nsec < 0 {
        ts.tv_nsec += 1_000_000_000;
        ts.tv_sec -= 1;
    }
    ts
}

/// 一个 cond/mutex 对 + 外部可见的判据字。
struct Pair {
    mtx: libc::pthread_mutex_t,
    cond: libc::pthread_cond_t,
    ready: AtomicU32,
}

impl Pair {
    fn new(cond_clock: Option<libc::clockid_t>) -> Box<Pair> {
        let mut pair = Box::new(Pair {
            mtx: unsafe { core::mem::zeroed() },
            cond: unsafe { core::mem::zeroed() },
            ready: AtomicU32::new(0),
        });
        unsafe {
            libc::pthread_mutex_init(&mut pair.mtx, core::ptr::null());
            match cond_clock {
                None => {
                    libc::pthread_cond_init(&mut pair.cond, core::ptr::null());
                }
                Some(clock) => {
                    // attr 在本 ABI 里是不透明对象；用一块对齐存储承载，只取其地址。
                    let mut attr_storage: u64 = 0;
                    let attr = &mut attr_storage as *mut u64 as *mut libc::pthread_condattr_t;
                    libc::pthread_condattr_init(attr);
                    let r = libc::pthread_condattr_setclock(attr, clock);
                    assert_eq!(r, 0, "pthread_condattr_setclock failed");
                    libc::pthread_cond_init(&mut pair.cond, attr);
                    libc::pthread_condattr_destroy(attr);
                }
            }
        }
        pair
    }
}

impl Drop for Pair {
    fn drop(&mut self) {
        unsafe {
            libc::pthread_cond_destroy(&mut self.cond);
            libc::pthread_mutex_destroy(&mut self.mtx);
        }
    }
}

fn pair_ptr(pair: &Pair) -> usize {
    pair as *const Pair as usize
}

fn cond_at(addr: usize) -> *mut libc::pthread_cond_t {
    (addr + core::mem::offset_of!(Pair, cond)) as *mut libc::pthread_cond_t
}

/// 1) 默认时钟（REALTIME）+ 30ms 超时。
fn test_default_clock_timeout() {
    let mut pair = Pair::new(None);
    let dl = abs_deadline(libc::CLOCK_REALTIME, 30);
    let t0 = Instant::now();
    unsafe {
        libc::pthread_mutex_lock(&mut pair.mtx);
        let r = libc::pthread_cond_timedwait(&mut pair.cond, &mut pair.mtx, &dl);
        libc::pthread_mutex_unlock(&mut pair.mtx);
        let el = t0.elapsed();
        check(
            "realtime 30ms -> ETIMEDOUT",
            r == libc::ETIMEDOUT
                && el >= Duration::from_millis(10)
                && el < Duration::from_millis(900),
        );
        println!("timedwaitprobe:       elapsed={:?} r={}", el, r);
    }
}

/// 2) MONOTONIC 时钟：abstime 按单调钟解释。
fn test_monotonic_clock_timeout() {
    let mut pair = Pair::new(Some(libc::CLOCK_MONOTONIC));
    let dl = abs_deadline(libc::CLOCK_MONOTONIC, 30);
    let t0 = Instant::now();
    unsafe {
        libc::pthread_mutex_lock(&mut pair.mtx);
        let r = libc::pthread_cond_timedwait(&mut pair.cond, &mut pair.mtx, &dl);
        libc::pthread_mutex_unlock(&mut pair.mtx);
        let el = t0.elapsed();
        check(
            "monotonic 30ms -> ETIMEDOUT",
            r == libc::ETIMEDOUT
                && el >= Duration::from_millis(10)
                && el < Duration::from_millis(900),
        );
        println!("timedwaitprobe:       elapsed={:?} r={}", el, r);
    }
}

/// 7) 过期的绝对截止必须立即返回，不入睡。
fn test_past_deadline() {
    let mut pair = Pair::new(None);
    let dl = abs_deadline(libc::CLOCK_REALTIME, -1000);
    let t0 = Instant::now();
    unsafe {
        libc::pthread_mutex_lock(&mut pair.mtx);
        let r = libc::pthread_cond_timedwait(&mut pair.cond, &mut pair.mtx, &dl);
        libc::pthread_mutex_unlock(&mut pair.mtx);
        let el = t0.elapsed();
        check(
            "past deadline -> immediate ETIMEDOUT",
            r == libc::ETIMEDOUT && el < Duration::from_millis(200),
        );
        println!("timedwaitprobe:       elapsed={:?} r={}", el, r);
    }
}

/// 3) 显式唤醒优先于超时。
fn test_wakeup_wins() {
    let mut pair = Pair::new(None);
    let addr = pair_ptr(&pair);
    let t0 = Instant::now();
    let waiter = std::thread::spawn(move || {
        let pair = unsafe { &*(addr as *const Pair) };
        let dl = abs_deadline(libc::CLOCK_REALTIME, 5_000);
        let mtx = addr as *mut libc::pthread_mutex_t;
        let cond = cond_at(addr);
        unsafe {
            libc::pthread_mutex_lock(mtx);
            while pair.ready.load(Ordering::Acquire) == 0 {
                let r = libc::pthread_cond_timedwait(cond, mtx, &dl);
                if r != 0 {
                    break;
                }
            }
            libc::pthread_mutex_unlock(mtx);
        }
    });
    std::thread::sleep(Duration::from_millis(20));
    unsafe {
        libc::pthread_mutex_lock(&mut pair.mtx);
        pair.ready.store(1, Ordering::Release);
        libc::pthread_cond_signal(&mut pair.cond);
        libc::pthread_mutex_unlock(&mut pair.mtx);
    }
    let joined = waiter.join().is_ok();
    let el = t0.elapsed();
    check(
        "wakeup wins over 5s timeout",
        joined && el < Duration::from_millis(1500),
    );
    println!("timedwaitprobe:       elapsed={:?}", el);
}

/// 4) broadcast 唤醒两个等待者。
fn test_broadcast() {
    let mut pair = Pair::new(None);
    let addr = pair_ptr(&pair);
    let mut waiters = Vec::new();
    for _ in 0..2 {
        waiters.push(std::thread::spawn(move || {
            let pair = unsafe { &*(addr as *const Pair) };
            let dl = abs_deadline(libc::CLOCK_REALTIME, 5_000);
            let mtx = addr as *mut libc::pthread_mutex_t;
            let cond = cond_at(addr);
            unsafe {
                libc::pthread_mutex_lock(mtx);
                while pair.ready.load(Ordering::Acquire) == 0 {
                    let r = libc::pthread_cond_timedwait(cond, mtx, &dl);
                    if r != 0 {
                        break;
                    }
                }
                libc::pthread_mutex_unlock(mtx);
            }
        }));
    }
    std::thread::sleep(Duration::from_millis(30));
    let t0 = Instant::now();
    unsafe {
        libc::pthread_mutex_lock(&mut pair.mtx);
        pair.ready.store(1, Ordering::Release);
        libc::pthread_cond_broadcast(&mut pair.cond);
        libc::pthread_mutex_unlock(&mut pair.mtx);
    }
    let ok = waiters.into_iter().all(|h| h.join().is_ok());
    check(
        "broadcast wakes both waiters",
        ok && t0.elapsed() < Duration::from_millis(1500),
    );
}

/// 5) 超时/唤醒竞争：200 轮 1ms 超时，不得挂死。
fn test_timeout_storm() {
    let mut pair = Pair::new(None);
    let mut timed_out = 0u32;
    let t0 = Instant::now();
    for _ in 0..200 {
        let dl = abs_deadline(libc::CLOCK_REALTIME, 1);
        unsafe {
            libc::pthread_mutex_lock(&mut pair.mtx);
            let r = libc::pthread_cond_timedwait(&mut pair.cond, &mut pair.mtx, &dl);
            libc::pthread_mutex_unlock(&mut pair.mtx);
            if r == libc::ETIMEDOUT {
                timed_out += 1;
            }
        }
    }
    let el = t0.elapsed();
    check(
        "200 x 1ms timeout storm",
        timed_out == 200 && el < Duration::from_secs(10),
    );
    println!(
        "timedwaitprobe:       timed_out={} elapsed={:?}",
        timed_out, el
    );
}

/// 6) 非法时钟必须被拒绝。
fn test_bad_clock_rejected() {
    let mut attr_storage: u64 = 0;
    let attr = &mut attr_storage as *mut u64 as *mut libc::pthread_condattr_t;
    let r = unsafe {
        libc::pthread_condattr_init(attr);
        libc::pthread_condattr_setclock(attr, 42)
    };
    let r2 = unsafe {
        // 合法时钟仍要接受。
        libc::pthread_condattr_setclock(attr, libc::CLOCK_MONOTONIC)
    };
    unsafe { libc::pthread_condattr_destroy(attr) };
    check("invalid clock -> EINVAL", r == libc::EINVAL && r2 == 0);
    println!("timedwaitprobe:       r={} r2={}", r, r2);
}

fn main() {
    println!("timedwaitprobe: start");
    test_default_clock_timeout();
    test_monotonic_clock_timeout();
    test_past_deadline();
    test_wakeup_wins();
    test_broadcast();
    test_timeout_storm();
    test_bad_clock_rejected();
    if FAILED.load(Ordering::SeqCst) {
        println!("timedwaitprobe: FAIL");
        std::process::exit(1);
    }
    println!("timedwaitprobe: ALL GREEN");
}
