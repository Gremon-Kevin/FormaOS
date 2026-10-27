#![feature(restricted_std)]

//! mqprobe — POSIX 消息队列验收（WP5）。
//!
//! 语义来源：POSIX.1-2017 `mq_open/mq_send/mq_receive/mq_timedreceive/
//! mq_notify/mq_getattr/mq_unlink`。
//!   1) 打开 + `mq_getattr` 报出 maxmsg/msgsize；
//!   2) 优先级：高优先消息先出队，同优先 FIFO；
//!   3) 队列满 → `mq_send` 返回 `EAGAIN`；
//!   4) 空队列 `mq_timedreceive` 到点 `ETIMEDOUT`；
//!   5) 阻塞 `mq_receive` 被另一个线程的 `mq_send` 唤醒；
//!   6) `mq_notify`：空→非空时投递 `si_code == SI_MESGQ` 且带 `sigev_value`；
//!   7) `mq_unlink` 后按名打开得 `ENOENT`，已有句柄仍可用。

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

static FAILED: AtomicBool = AtomicBool::new(false);
static HIT: AtomicBool = AtomicBool::new(false);
static CODE: AtomicI32 = AtomicI32::new(0);
static VALUE: AtomicU64 = AtomicU64::new(0);

fn check(name: &str, ok: bool) {
    println!("mqprobe: {} {}", if ok { "ok  " } else { "FAIL" }, name);
    if !ok {
        FAILED.store(true, Ordering::SeqCst);
    }
}

fn errno() -> i32 {
    unsafe { *libc::__errno_location() }
}

extern "C" fn on_notify(_sig: i32, info: *mut u8, _ctx: *mut core::ffi::c_void) {
    if !info.is_null() {
        unsafe {
            CODE.store(*(info.add(8) as *const i32), Ordering::SeqCst);
            VALUE.store(*(info.add(24) as *const u64), Ordering::SeqCst);
        }
    }
    HIT.store(true, Ordering::SeqCst);
}

const NAME: &[u8] = b"/forma-mqprobe\0";

fn main() {
    println!("mqprobe: start");
    let name = NAME.as_ptr() as *const libc::c_char;
    unsafe { libc::mq_unlink(name) };

    let q = unsafe { libc::mq_open(name, libc::O_CREAT | libc::O_RDWR, 0o600, 4, 64) };
    check("mq_open(O_CREAT)", q >= 0);
    if q < 0 {
        println!("mqprobe: FAIL errno={}", errno());
        std::process::exit(1);
    }

    // 1) attr
    let mut attr: libc::mq_attr = unsafe { core::mem::zeroed() };
    let r = unsafe { libc::mq_getattr(q, &mut attr) };
    check(
        "mq_getattr(maxmsg=4, msgsize=64)",
        r == 0 && attr.mq_maxmsg == 4 && attr.mq_msgsize == 64,
    );
    println!(
        "mqprobe:       maxmsg={} msgsize={} cur={}",
        attr.mq_maxmsg, attr.mq_msgsize, attr.mq_curmsgs
    );

    // 2) 优先级
    let lo = b"low";
    let hi = b"high";
    unsafe {
        libc::mq_send(q, lo.as_ptr() as *const libc::c_char, lo.len(), 1);
        libc::mq_send(q, hi.as_ptr() as *const libc::c_char, hi.len(), 5);
    }
    let mut buf = [0u8; 64];
    let mut prio: libc::c_uint = 0;
    let n = unsafe {
        libc::mq_receive(q, buf.as_mut_ptr() as *mut libc::c_char, 64, &mut prio)
    };
    check(
        "highest priority first",
        n == hi.len() as isize && prio == 5 && &buf[..n as usize] == hi,
    );
    let n = unsafe {
        libc::mq_receive(q, buf.as_mut_ptr() as *mut libc::c_char, 64, &mut prio)
    };
    check(
        "then lower priority",
        n == lo.len() as isize && prio == 1,
    );

    // 3) 队列满：O_NONBLOCK 句柄 EAGAIN；阻塞句柄按截止 ETIMEDOUT/成功。
    let qn = unsafe {
        libc::mq_open(
            name,
            libc::O_RDWR | libc::O_NONBLOCK,
            0o600,
            4,
            64,
        )
    };
    check("mq_open(O_NONBLOCK)", qn >= 0);
    for _ in 0..4 {
        unsafe { libc::mq_send(q, lo.as_ptr() as *const libc::c_char, lo.len(), 1) };
    }
    let r = unsafe { libc::mq_send(qn, hi.as_ptr() as *const libc::c_char, hi.len(), 9) };
    check("O_NONBLOCK full -> EAGAIN", r != 0 && errno() == libc::EAGAIN);
    // 已过期的截止 → ETIMEDOUT（不睡）
    let mut past: libc::timespec = unsafe { core::mem::zeroed() };
    unsafe { libc::clock_gettime(libc::CLOCK_REALTIME, &mut past) };
    past.tv_sec -= 1;
    let r = unsafe {
        libc::mq_timedsend(q, hi.as_ptr() as *const libc::c_char, hi.len(), 9, &past)
    };
    check(
        "full + past deadline -> ETIMEDOUT",
        r != 0 && errno() == libc::ETIMEDOUT,
    );
    // 腾一个位置后应能发送
    unsafe { libc::mq_receive(q, buf.as_mut_ptr() as *mut libc::c_char, 64, &mut prio) };
    let mut soon: libc::timespec = unsafe { core::mem::zeroed() };
    unsafe { libc::clock_gettime(libc::CLOCK_REALTIME, &mut soon) };
    soon.tv_sec += 1;
    let r = unsafe {
        libc::mq_timedsend(q, hi.as_ptr() as *const libc::c_char, hi.len(), 9, &soon)
    };
    check("timedsend after drain", r == 0);
    unsafe { libc::close(qn) };
    // 清空
    for _ in 0..4 {
        unsafe { libc::mq_receive(q, buf.as_mut_ptr() as *mut libc::c_char, 64, &mut prio) };
    }

    // 4) 超时
    let mut dl: libc::timespec = unsafe { core::mem::zeroed() };
    unsafe { libc::clock_gettime(libc::CLOCK_REALTIME, &mut dl) };
    dl.tv_nsec += 30_000_000;
    if dl.tv_nsec >= 1_000_000_000 {
        dl.tv_nsec -= 1_000_000_000;
        dl.tv_sec += 1;
    }
    let t0 = Instant::now();
    let n = unsafe {
        libc::mq_timedreceive(q, buf.as_mut_ptr() as *mut libc::c_char, 64, &mut prio, &dl)
    };
    check(
        "empty -> timedreceive ETIMEDOUT",
        n < 0 && errno() == libc::ETIMEDOUT && t0.elapsed() < Duration::from_millis(900),
    );
    println!("mqprobe:       timeout elapsed={:?}", t0.elapsed());

    // 5) 阻塞接收被唤醒
    let qv = q as i32;
    let poster = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(20));
        let m = b"wake";
        unsafe { libc::mq_send(qv, m.as_ptr() as *const libc::c_char, m.len(), 3) };
    });
    let t0 = Instant::now();
    let n = unsafe { libc::mq_receive(q, buf.as_mut_ptr() as *mut libc::c_char, 64, &mut prio) };
    poster.join().unwrap();
    check(
        "blocking receive woken by send",
        n == 4 && prio == 3 && t0.elapsed() < Duration::from_millis(1500),
    );
    println!("mqprobe:       wake elapsed={:?}", t0.elapsed());

    // 6) mq_notify
    let mut act: libc::sigaction = unsafe { core::mem::zeroed() };
    act.sa_sigaction = on_notify as usize;
    let mut mask: libc::sigset_t = unsafe { core::mem::zeroed() };
    unsafe { libc::sigemptyset(&mut mask) };
    act.sa_mask = mask;
    unsafe { libc::sigaction(libc::SIGUSR1, &act, core::ptr::null_mut()) };
    let mut ev: libc::sigevent = unsafe { core::mem::zeroed() };
    ev.sigev_notify = libc::SIGEV_SIGNAL;
    ev.sigev_signo = libc::SIGUSR1;
    ev.sigev_value = libc::sigval {
        sival_ptr: 0x4D51_0000_0000_0007u64 as *mut libc::c_void,
    };
    check("mq_notify register", unsafe { libc::mq_notify(q, &ev) } == 0);
    let m = b"notify";
    unsafe { libc::mq_send(q, m.as_ptr() as *const libc::c_char, m.len(), 1) };
    let t0 = Instant::now();
    while !HIT.load(Ordering::SeqCst) && t0.elapsed() < Duration::from_secs(3) {
        std::thread::sleep(Duration::from_millis(5));
    }
    check("notify delivered", HIT.load(Ordering::SeqCst));
    check("si_code == SI_MESGQ", CODE.load(Ordering::SeqCst) == -3);
    check(
        "sigev_value carried",
        VALUE.load(Ordering::SeqCst) == 0x4D51_0000_0000_0007u64,
    );
    println!(
        "mqprobe:       code={} value={:#x}",
        CODE.load(Ordering::SeqCst),
        VALUE.load(Ordering::SeqCst)
    );
    unsafe { libc::mq_receive(q, buf.as_mut_ptr() as *mut libc::c_char, 64, &mut prio) };

    // 7) unlink 语义
    check("mq_unlink", unsafe { libc::mq_unlink(name) } == 0);
    let again = unsafe { libc::mq_open(name, libc::O_RDWR, 0o600, 4, 64) };
    check(
        "open after unlink -> ENOENT",
        again < 0 && errno() == libc::ENOENT,
    );
    let r = unsafe { libc::mq_send(q, lo.as_ptr() as *const libc::c_char, lo.len(), 1) };
    check("existing handle still usable", r == 0);
    unsafe { libc::close(q) };

    if FAILED.load(Ordering::SeqCst) {
        println!("mqprobe: FAIL");
        std::process::exit(1);
    }
    println!("mqprobe: ALL GREEN");
}
