#![feature(restricted_std)]

//! aioprobe — POSIX 异步 I/O 验收（WP7）。
//!
//! 语义来源：POSIX.1-2017 `aio_read/aio_write/aio_error/aio_return/aio_suspend/
//! aio_cancel` 与 `sigevent`。
//!   1) `aio_read` 后 `aio_suspend` 返回 0，`aio_error==0`，`aio_return` 为字节数，
//!      数据与写入一致；
//!   2) `aio_suspend` 对未完成的请求按超时返回 `ETIMEDOUT`；
//!   3) `aio_write` + `SIGEV_SIGNAL`：完成事件携带 `sigev_value` 且
//!      `si_code == SI_ASYNCIO`；
//!   4) `aio_cancel` 对已完成请求返回 `AIO_ALLDONE`。

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

static FAILED: AtomicBool = AtomicBool::new(false);
static HIT: AtomicBool = AtomicBool::new(false);
static CODE: AtomicI32 = AtomicI32::new(0);
static VALUE: AtomicU64 = AtomicU64::new(0);

fn check(name: &str, ok: bool) {
    println!("aioprobe: {} {}", if ok { "ok  " } else { "FAIL" }, name);
    if !ok {
        FAILED.store(true, Ordering::SeqCst);
    }
}

extern "C" fn on_async(_sig: i32, info: *mut u8, _ctx: *mut core::ffi::c_void) {
    if !info.is_null() {
        unsafe {
            CODE.store(*(info.add(8) as *const i32), Ordering::SeqCst);
            VALUE.store(*(info.add(24) as *const u64), Ordering::SeqCst);
        }
    }
    HIT.store(true, Ordering::SeqCst);
}

fn install(sig: i32) {
    let mut act: libc::sigaction = unsafe { core::mem::zeroed() };
    act.sa_sigaction = on_async as usize;
    let mut mask: libc::sigset_t = unsafe { core::mem::zeroed() };
    unsafe { libc::sigemptyset(&mut mask) };
    act.sa_mask = mask;
    act.sa_flags = 0;
    act.sa_restorer = None;
    unsafe { libc::sigaction(sig, &act, core::ptr::null_mut()) };
}

fn main() {
    println!("aioprobe: start");
    const N: usize = 4096;
    let path = b"/State/temp/aioprobe.bin\0";

    let fd = unsafe {
        libc::open(
            path.as_ptr() as *const libc::c_char,
            libc::O_CREAT | libc::O_RDWR | libc::O_TRUNC,
            0o600,
        )
    };
    check("open temp file", fd >= 0);
    if fd < 0 {
        println!("aioprobe: FAIL");
        std::process::exit(1);
    }

    let mut src = vec![0u8; N];
    for (i, b) in src.iter_mut().enumerate() {
        *b = (i % 251) as u8;
    }
    let w = unsafe { libc::write(fd, src.as_ptr() as *const libc::c_void, N) };
    check("seed file", w == N as isize);

    // 1) 异步读。
    let mut dst = vec![0u8; N];
    let mut cb: libc::aiocb = unsafe { core::mem::zeroed() };
    cb.aio_fildes = fd;
    cb.aio_buf = dst.as_mut_ptr() as *mut libc::c_void;
    cb.aio_nbytes = N;
    cb.aio_offset = 0;
    let r = unsafe { libc::aio_read(&mut cb) };
    check("aio_read submit", r == 0);
    let ts = libc::timespec { tv_sec: 3, tv_nsec: 0 };
    let list = [&cb as *const libc::aiocb];
    let r = unsafe { libc::aio_suspend(list.as_ptr(), 1, &ts) };
    check("aio_suspend", r == 0);
    check("aio_error == 0", unsafe { libc::aio_error(&cb) } == 0);
    let n = unsafe { libc::aio_return(&mut cb) };
    check("aio_return == N", n == N as isize);
    check("data matches", dst == src);

    // 2) 未提交的请求 → aio_suspend 超时。
    let mut idle: libc::aiocb = unsafe { core::mem::zeroed() };
    idle.__state = 0;
    let ts2 = libc::timespec { tv_sec: 0, tv_nsec: 30_000_000 };
    let t0 = Instant::now();
    let r = unsafe { libc::aio_suspend([&idle as *const libc::aiocb].as_ptr(), 1, &ts2) };
    let e = unsafe { *libc::__errno_location() };
    check(
        "aio_suspend timeout -> ETIMEDOUT",
        r != 0 && e == libc::ETIMEDOUT && t0.elapsed() < Duration::from_millis(900),
    );
    println!("aioprobe:       timeout elapsed={:?}", t0.elapsed());

    // 3) 异步写 + sigevent。
    install(libc::SIGUSR1);
    let mut src2 = vec![0x5Au8; 512];
    let mut cb2: libc::aiocb = unsafe { core::mem::zeroed() };
    cb2.aio_fildes = fd;
    cb2.aio_buf = src2.as_mut_ptr() as *mut libc::c_void;
    cb2.aio_nbytes = 512;
    cb2.aio_offset = 0;
    cb2.aio_sigevent.sigev_notify = libc::SIGEV_SIGNAL;
    cb2.aio_sigevent.sigev_signo = libc::SIGUSR1;
    cb2.aio_sigevent.sigev_value = libc::sigval {
        sival_ptr: 0x4149_4F00_0000_0001u64 as *mut libc::c_void,
    };
    let r = unsafe { libc::aio_write(&mut cb2) };
    check("aio_write submit", r == 0);
    let t0 = Instant::now();
    while !HIT.load(Ordering::SeqCst) && t0.elapsed() < Duration::from_secs(3) {
        std::thread::sleep(Duration::from_millis(5));
    }
    check("aio completion signal", HIT.load(Ordering::SeqCst));
    check("si_code == SI_ASYNCIO", CODE.load(Ordering::SeqCst) == -4);
    check(
        "sigev_value carried",
        VALUE.load(Ordering::SeqCst) == 0x4149_4F00_0000_0001u64,
    );
    println!(
        "aioprobe:       code={} value={:#x}",
        CODE.load(Ordering::SeqCst),
        VALUE.load(Ordering::SeqCst)
    );
    let _ = unsafe { libc::aio_return(&mut cb2) };

    // 4) 已完成 → AIO_ALLDONE。
    check(
        "aio_cancel on done -> AIO_ALLDONE",
        unsafe { libc::aio_cancel(fd, &mut cb) } == libc::AIO_ALLDONE,
    );

    unsafe {
        libc::close(fd);
        libc::unlink(path.as_ptr() as *const libc::c_char);
    }

    if FAILED.load(Ordering::SeqCst) {
        println!("aioprobe: FAIL");
        std::process::exit(1);
    }
    println!("aioprobe: ALL GREEN");
}
