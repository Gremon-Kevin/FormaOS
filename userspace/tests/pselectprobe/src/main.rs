#![feature(restricted_std)]

//! pselectprobe — POSIX `pselect` 验收（WP6）。
//!
//! 语义来源：POSIX.1-2017 `pselect()`：
//!   1) 只有超时、没有就绪 fd → 返回 0 且确实等满截止；
//!   2) 管道可读时返回 1 且读集就位；
//!   3) `sigmask` 在等待期间生效，返回后**恢复**调用前的掩码；
//!   4) NULL 超时 + 已就绪 fd → 立即返回。

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

static FAILED: AtomicBool = AtomicBool::new(false);

fn check(name: &str, ok: bool) {
    println!("pselectprobe: {} {}", if ok { "ok  " } else { "FAIL" }, name);
    if !ok {
        FAILED.store(true, Ordering::SeqCst);
    }
}

fn abs_after_ms(ms: i64) -> libc::timespec {
    let mut ts: libc::timespec = unsafe { core::mem::zeroed() };
    unsafe { libc::clock_gettime(libc::CLOCK_REALTIME, &mut ts) };
    ts.tv_nsec += ms * 1_000_000;
    while ts.tv_nsec >= 1_000_000_000 {
        ts.tv_nsec -= 1_000_000_000;
        ts.tv_sec += 1;
    }
    ts
}

fn empty_fd_set() -> libc::fd_set {
    let mut s: libc::fd_set = unsafe { core::mem::zeroed() };
    unsafe { libc::FD_ZERO(&mut s) };
    s
}

fn is_set(s: &libc::fd_set, fd: i32) -> bool {
    unsafe { libc::FD_ISSET(fd, s) }
}

/// pselect 的 timeout 是**相对** timespec（POSIX），不是绝对时刻。
fn rel_ms(ms: i64) -> libc::timespec {
    libc::timespec {
        tv_sec: ms / 1000,
        tv_nsec: (ms % 1000) * 1_000_000,
    }
}

fn main() {
    println!("pselectprobe: start");

    // 1) 纯超时。
    let mut rset = empty_fd_set();
    let dl = rel_ms(40);
    let t0 = Instant::now();
    let r = unsafe {
        libc::pselect(0, core::ptr::null_mut(), core::ptr::null_mut(), core::ptr::null_mut(), &dl, core::ptr::null())
    };
    let el = t0.elapsed();
    check("timeout-only returns 0", r == 0);
    check(
        "waited ~40ms",
        el >= Duration::from_millis(20) && el < Duration::from_millis(900),
    );
    println!("pselectprobe:       elapsed={:?}", el);

    // 2) 管道可读。
    let mut fds = [0 as libc::c_int; 2];
    let pr = unsafe { libc::pipe(fds.as_mut_ptr()) };
    check("pipe", pr == 0);
    let (rfd, wfd) = (fds[0], fds[1]);
    let mut set = empty_fd_set();
    unsafe { libc::FD_SET(rfd, &mut set) };
    let dl = rel_ms(20);
    let r = unsafe {
        libc::pselect(rfd + 1, &mut set, core::ptr::null_mut(), core::ptr::null_mut(), &dl, core::ptr::null())
    };
    check("empty pipe times out", r == 0);
    unsafe {
        let b = b"x";
        libc::write(wfd, b.as_ptr() as *const libc::c_void, 1);
    }
    let mut set = empty_fd_set();
    unsafe { libc::FD_SET(rfd, &mut set) };
    let dl = rel_ms(2000);
    let r = unsafe {
        libc::pselect(rfd + 1, &mut set, core::ptr::null_mut(), core::ptr::null_mut(), &dl, core::ptr::null())
    };
    check("readable pipe -> 1", r == 1);
    check("read set has rfd", is_set(&set, rfd));

    // 4) NULL 超时 + 已就绪。
    let mut set = empty_fd_set();
    unsafe { libc::FD_SET(rfd, &mut set) };
    let r = unsafe {
        libc::pselect(rfd + 1, &mut set, core::ptr::null_mut(), core::ptr::null_mut(), core::ptr::null(), core::ptr::null())
    };
    check("NULL timeout + ready -> 1", r == 1);

    // 3) 掩码在返回后恢复。
    let mut before: libc::sigset_t = unsafe { core::mem::zeroed() };
    unsafe { libc::sigemptyset(&mut before) };
    // 先屏蔽 SIGUSR1，作为"调用前掩码"。
    let mut block: libc::sigset_t = unsafe { core::mem::zeroed() };
    unsafe {
        libc::sigemptyset(&mut block);
        libc::sigaddset(&mut block, libc::SIGUSR1);
        libc::sigprocmask(libc::SIG_BLOCK, &block, core::ptr::null_mut());
    }
    // pselect 期间换成空掩码。
    let mut empty: libc::sigset_t = unsafe { core::mem::zeroed() };
    unsafe { libc::sigemptyset(&mut empty) };
    let dl = rel_ms(20);
    let r = unsafe {
        libc::pselect(0, core::ptr::null_mut(), core::ptr::null_mut(), core::ptr::null_mut(), &dl, &empty)
    };
    let mut after: libc::sigset_t = unsafe { core::mem::zeroed() };
    unsafe { libc::sigprocmask(libc::SIG_BLOCK, core::ptr::null(), &mut after) };
    let still_blocked = unsafe { libc::sigismember(&after, libc::SIGUSR1) };
    check(
        "sigmask restored after pselect",
        r == 0 && still_blocked == 1,
    );
    println!("pselectprobe:       restored_blocked={}", still_blocked);
    unsafe {
        libc::sigprocmask(libc::SIG_UNBLOCK, &block, core::ptr::null_mut());
        libc::close(rfd);
        libc::close(wfd);
    }

    if FAILED.load(Ordering::SeqCst) {
        println!("pselectprobe: FAIL");
        std::process::exit(1);
    }
    println!("pselectprobe: ALL GREEN");
}
