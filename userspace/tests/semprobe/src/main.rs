#![feature(restricted_std)]

//! semprobe — POSIX 信号量验收（WP4）。
//!
//! 语义来源：POSIX.1-2017 `sem_init/sem_wait/sem_trywait/sem_post/sem_getvalue/
//! sem_timedwait/sem_open/sem_close/sem_unlink`。
//!   1) 计数语义：init(1) → getvalue=1 → trywait=0 → getvalue=0 → trywait=EAGAIN；
//!   2) post 后 count 回升，wait 可取走；
//!   3) `sem_timedwait` 到点返回 `ETIMEDOUT`（且真正等到了截止点附近）；
//!   4) `sem_timedwait` 在超时前被 post 唤醒 → 返回 0；
//!   5) 命名信号量：open(O_CREAT|O_EXCL) 带初值 → getvalue → close →
//!      unlink → 再 open（不带 O_CREAT）得到 ENOENT。

use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::time::{Duration, Instant};

static FAILED: AtomicBool = AtomicBool::new(false);

fn check(name: &str, ok: bool) {
    println!("semprobe: {} {}", if ok { "ok  " } else { "FAIL" }, name);
    if !ok {
        FAILED.store(true, Ordering::SeqCst);
    }
}

fn errno() -> i32 {
    unsafe { *libc::__errno_location() }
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

static SHARED_SEM: AtomicI32 = AtomicI32::new(-1);

// 这两个符号在 libc 声明层暂时缺失（libsystem 侧已实现），本地声明以直接
// 链接到运行期库——顺带把"声明层缺口"暴露成测试可运行，而不是编译失败。
extern "C" {
    fn sem_trywait(sem: *mut libc::sem_t) -> libc::c_int;
    fn sem_destroy(sem: *mut libc::sem_t) -> libc::c_int;
}

fn main() {
    println!("semprobe: start");

    // 1) 计数语义。
    let mut sem: libc::sem_t = 0;
    check("sem_init(1)", unsafe { libc::sem_init(&mut sem, 0, 1) } == 0);
    let mut v: libc::c_int = -1;
    check(
        "sem_getvalue == 1",
        unsafe { libc::sem_getvalue(&mut sem, &mut v) } == 0 && v == 1,
    );
    check("sem_trywait == 0", unsafe { libc::sem_trywait(&mut sem) } == 0);
    let r = unsafe { libc::sem_trywait(&mut sem) };
    check(
        "trywait on empty -> EAGAIN",
        r != 0 && errno() == libc::EAGAIN,
    );

    // 2) post / wait。
    check("sem_post", unsafe { libc::sem_post(&mut sem) } == 0);
    check(
        "sem_getvalue == 1 after post",
        unsafe { libc::sem_getvalue(&mut sem, &mut v) } == 0 && v == 1,
    );
    check("sem_wait", unsafe { libc::sem_wait(&mut sem) } == 0);

    // 3) 超时。
    let dl = abs_after_ms(30);
    let t0 = Instant::now();
    let r = unsafe { libc::sem_timedwait(&mut sem, &dl) };
    let el = t0.elapsed();
    check(
        "sem_timedwait 30ms -> ETIMEDOUT",
        r != 0
            && errno() == libc::ETIMEDOUT
            && el >= Duration::from_millis(10)
            && el < Duration::from_millis(900),
    );
    println!("semprobe:       elapsed={:?}", el);

    // 4) 超时前被唤醒。
    SHARED_SEM.store(sem as i32, Ordering::SeqCst);
    let t0 = Instant::now();
    let poster = std::thread::spawn(|| {
        std::thread::sleep(Duration::from_millis(20));
        let s = SHARED_SEM.load(Ordering::SeqCst) as libc::sem_t;
        let mut s = s;
        unsafe { libc::sem_post(&mut s) };
    });
    let dl = abs_after_ms(5_000);
    let r = unsafe { libc::sem_timedwait(&mut sem, &dl) };
    poster.join().unwrap();
    check(
        "sem_timedwait woken by post",
        r == 0 && t0.elapsed() < Duration::from_millis(1500),
    );
    println!("semprobe:       wake elapsed={:?}", t0.elapsed());
    let _ = unsafe { libc::sem_destroy(&mut sem) };

    // 5) 命名信号量。
    let name = b"/forma-semprobe\0";
    unsafe { libc::sem_unlink(name.as_ptr() as *const libc::c_char) };
    let sp = unsafe {
        libc::sem_open(
            name.as_ptr() as *const libc::c_char,
            libc::O_CREAT | libc::O_EXCL,
            0o600,
            2,
        )
    };
    check("sem_open(O_CREAT|O_EXCL, 2)", !sp.is_null());
    if sp.is_null() {
        println!("semprobe:       sem_open errno={}", errno());
    }
    if !sp.is_null() {
        let mut nv: libc::c_int = -1;
        check(
            "named sem getvalue == 2",
            unsafe { libc::sem_getvalue(sp, &mut nv) } == 0 && nv == 2,
        );
        check(
            "named sem_wait",
            unsafe { libc::sem_wait(sp) } == 0,
        );
        check("sem_close", unsafe { libc::sem_close(sp) } == 0);
        check(
            "sem_unlink",
            unsafe { libc::sem_unlink(name.as_ptr() as *const libc::c_char) } == 0,
        );
        let gone = unsafe {
            libc::sem_open(name.as_ptr() as *const libc::c_char, 0, 0o600, 0)
        };
        check(
            "open after unlink -> ENOENT",
            gone.is_null() && errno() == libc::ENOENT,
        );
    }

    if FAILED.load(Ordering::SeqCst) {
        println!("semprobe: FAIL");
        std::process::exit(1);
    }
    println!("semprobe: ALL GREEN");
}
