#![feature(restricted_std)]

//! sigqueueprobe — POSIX 带值信号投递（`sigqueue` + `siginfo_t`）验收（WP2）。
//!
//! 语义来源：POSIX.1-2017 `sigqueue()` / `siginfo_t`。
//!   1) `sigqueue` 投递后，handler 收到的 `si_value` 与发送值一致；
//!   2) `si_code == SI_QUEUE`，`si_pid`/`si_uid` 为发送者；
//!   3) 普通 `kill()` 之后 `si_code == SI_USER` 且 `si_value` 归零
//!      （标准信号不排队，不得继承上一次 `sigqueue` 携带的值）；
//!   4) 同一信号连续两次 `sigqueue` 只保留最近一次的值（POSIX 允许）。
//!
//! 布局：本 ABI 的 `siginfo_t` 为 128 字节，`si_signo@0`、`si_errno@4`、
//! `si_code@8`、`si_pid@16`、`si_uid@20`、`si_value@24`。

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering};

static HIT: AtomicBool = AtomicBool::new(false);
static CODE: AtomicI32 = AtomicI32::new(0);
static PID: AtomicU32 = AtomicU32::new(0);
static UID: AtomicU32 = AtomicU32::new(0);
static VALUE: AtomicU64 = AtomicU64::new(0);
static FAILED: AtomicBool = AtomicBool::new(false);

fn check(name: &str, ok: bool) {
    println!("sigqueueprobe: {} {}", if ok { "ok  " } else { "FAIL" }, name);
    if !ok {
        FAILED.store(true, Ordering::SeqCst);
    }
}

extern "C" fn on_siginfo(_sig: i32, info: *mut u8, _ctx: *mut core::ffi::c_void) {
    if info.is_null() {
        HIT.store(true, Ordering::SeqCst);
        return;
    }
    unsafe {
        CODE.store(*(info.add(8) as *const i32), Ordering::SeqCst);
        PID.store(*(info.add(16) as *const u32), Ordering::SeqCst);
        UID.store(*(info.add(20) as *const u32), Ordering::SeqCst);
        VALUE.store(*(info.add(24) as *const u64), Ordering::SeqCst);
    }
    HIT.store(true, Ordering::SeqCst);
}

fn install(sig: i32) {
    let mut act: libc::sigaction = unsafe { core::mem::zeroed() };
    act.sa_sigaction = on_siginfo as usize;
    let mut mask: libc::sigset_t = unsafe { core::mem::zeroed() };
    unsafe { libc::sigemptyset(&mut mask) };
    act.sa_mask = mask;
    act.sa_flags = 0;
    act.sa_restorer = None;
    let r = unsafe { libc::sigaction(sig, &act, core::ptr::null_mut()) };
    assert_eq!(r, 0, "sigaction failed");
}

/// 让内核有机会在返回用户态时投递信号。
fn pump() {
    for _ in 0..8 {
        let _ = unsafe { libc::getpid() };
    }
}

fn reset() {
    HIT.store(false, Ordering::SeqCst);
    CODE.store(0, Ordering::SeqCst);
    PID.store(0, Ordering::SeqCst);
    UID.store(0, Ordering::SeqCst);
    VALUE.store(0, Ordering::SeqCst);
}

fn queue(sig: i32, value: u64) {
    let sv = libc::sigval {
        sival_ptr: value as *mut core::ffi::c_void,
    };
    let r = unsafe { libc::sigqueue(unsafe { libc::getpid() }, sig, sv) };
    assert_eq!(r, 0, "sigqueue failed");
}

/// 4) `sigevent` → `sigqueue` 的完整链路：POSIX 定时器到期必须携带
///    `sigev_value`，且 `si_code == SI_TIMER`。
fn test_timer_sigevent(magic: u64) {
    use std::time::{Duration, Instant};
    reset();
    let mut ev: libc::sigevent = unsafe { core::mem::zeroed() };
    ev.sigev_notify = libc::SIGEV_SIGNAL;
    ev.sigev_signo = libc::SIGUSR1;
    ev.sigev_value = libc::sigval {
        sival_ptr: magic as *mut core::ffi::c_void,
    };
    let mut id: libc::timer_t = 0;
    let r = unsafe { libc::timer_create(libc::CLOCK_MONOTONIC, &mut ev, &mut id) };
    check("timer_create(SIGEV_SIGNAL)", r == 0);
    let it = libc::itimerspec {
        it_interval: libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        },
        it_value: libc::timespec {
            tv_sec: 0,
            tv_nsec: 20_000_000,
        },
    };
    let r2 = unsafe { libc::timer_settime(id, 0, &it, core::ptr::null_mut()) };
    check("timer_settime(20ms)", r2 == 0);
    let t0 = Instant::now();
    while !HIT.load(Ordering::SeqCst) && t0.elapsed() < Duration::from_secs(3) {
        std::thread::sleep(Duration::from_millis(5));
    }
    check("timer expired -> signal", HIT.load(Ordering::SeqCst));
    check(
        "si_code == SI_TIMER",
        CODE.load(Ordering::SeqCst) == -2,
    );
    check(
        "si_value == sigev_value",
        VALUE.load(Ordering::SeqCst) == magic,
    );
    println!(
        "sigqueueprobe:       code={} value={:#x} elapsed={:?}",
        CODE.load(Ordering::SeqCst),
        VALUE.load(Ordering::SeqCst),
        t0.elapsed()
    );
    unsafe { libc::timer_delete(id) };
}

static THREAD_HIT: AtomicBool = AtomicBool::new(false);
static THREAD_VALUE: AtomicU64 = AtomicU64::new(0);

/// SIGEV_THREAD 的通知函数（由库辅助线程调用）。
extern "C" fn on_timer_thread(v: libc::sigval) {
    THREAD_VALUE.store(unsafe { v.sival_ptr as u64 }, Ordering::SeqCst);
    THREAD_HIT.store(true, Ordering::SeqCst);
}

/// 5) SIGEV_THREAD：库线程直接调用通知函数（不经信号）。
fn test_timer_thread_notify(magic: u64) {
    use std::time::{Duration, Instant};
    THREAD_HIT.store(false, Ordering::SeqCst);
    let mut ev: libc::sigevent = unsafe { core::mem::zeroed() };
    ev.sigev_notify = libc::SIGEV_THREAD;
    ev.sigev_value = libc::sigval {
        sival_ptr: magic as *mut core::ffi::c_void,
    };
    ev._sigev_un[0] = on_timer_thread as usize as libc::c_long;
    let mut id: libc::timer_t = 0;
    let r = unsafe { libc::timer_create(libc::CLOCK_MONOTONIC, &mut ev, &mut id) };
    check("timer_create(SIGEV_THREAD)", r == 0);
    let it = libc::itimerspec {
        it_interval: libc::timespec { tv_sec: 0, tv_nsec: 0 },
        it_value: libc::timespec { tv_sec: 0, tv_nsec: 20_000_000 },
    };
    let _ = unsafe { libc::timer_settime(id, 0, &it, core::ptr::null_mut()) };
    let t0 = Instant::now();
    while !THREAD_HIT.load(Ordering::SeqCst) && t0.elapsed() < Duration::from_secs(3) {
        std::thread::sleep(Duration::from_millis(5));
    }
    check("SIGEV_THREAD callback ran", THREAD_HIT.load(Ordering::SeqCst));
    check(
        "SIGEV_THREAD got sigev_value",
        THREAD_VALUE.load(Ordering::SeqCst) == magic,
    );
    unsafe { libc::timer_delete(id) };
}

fn main() {
    println!("sigqueueprobe: start");
    let me = unsafe { libc::getpid() } as u32;
    let my_uid = unsafe { libc::getuid() } as u32;
    let sig = libc::SIGUSR1;
    install(sig);

    // 1) 带值投递。
    reset();
    queue(sig, 0x1234_5678_9abc_def0);
    pump();
    check("sigqueue delivered", HIT.load(Ordering::SeqCst));
    check(
        "si_value carried",
        VALUE.load(Ordering::SeqCst) == 0x1234_5678_9abc_def0,
    );
    check(
        "si_code == SI_QUEUE",
        CODE.load(Ordering::SeqCst) == -1,
    );
    check(
        "si_pid/si_uid are sender",
        PID.load(Ordering::SeqCst) == me && UID.load(Ordering::SeqCst) == my_uid,
    );
    println!(
        "sigqueueprobe:       code={} pid={} uid={} value={:#x}",
        CODE.load(Ordering::SeqCst),
        PID.load(Ordering::SeqCst),
        UID.load(Ordering::SeqCst),
        VALUE.load(Ordering::SeqCst)
    );

    // 2) 普通 kill 不得继承上一次的 si_value。
    reset();
    let r = unsafe { libc::kill(me as i32, sig) };
    assert_eq!(r, 0, "kill failed");
    pump();
    check(
        "kill -> SI_USER, value cleared",
        HIT.load(Ordering::SeqCst)
            && CODE.load(Ordering::SeqCst) == 0
            && VALUE.load(Ordering::SeqCst) == 0,
    );
    println!(
        "sigqueueprobe:       code={} value={:#x}",
        CODE.load(Ordering::SeqCst),
        VALUE.load(Ordering::SeqCst)
    );

    // 3) 连续两次 sigqueue：只保留最近一次（标准信号不排队）。
    reset();
    queue(sig, 0xAAAA);
    queue(sig, 0xBBBB);
    pump();
    check(
        "latest sigval wins (no queueing)",
        HIT.load(Ordering::SeqCst) && VALUE.load(Ordering::SeqCst) == 0xBBBB,
    );
    println!(
        "sigqueueprobe:       value={:#x}",
        VALUE.load(Ordering::SeqCst)
    );

    // 4) sigevent → sigqueue（POSIX 定时器）。
    test_timer_sigevent(0x5555_aaaa_1234_0001);
    test_timer_thread_notify(0x5448_5245_4144_0002);

    if FAILED.load(Ordering::SeqCst) {
        println!("sigqueueprobe: FAIL");
        std::process::exit(1);
    }
    println!("sigqueueprobe: ALL GREEN");
}
