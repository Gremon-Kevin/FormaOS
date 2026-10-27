#![feature(restricted_std)]

//! sigaltprobe — POSIX 备用信号栈验收（WP2 收尾）。
//!
//! 语义来源：POSIX.1-2017 `sigaltstack()` 与 `sigaction(SA_ONSTACK)`。
//!   1) 安装备用栈后 `sigaltstack(NULL, &old)` 能读回；
//!   2) 带 `SA_ONSTACK` 的 handler **确实在备用栈上**执行（比对 RSP 区间）；
//!   3) `SS_DISABLE` 可撤销；
//!   4) 撤销后 handler 回到普通栈（RSP 不在备用区间内）。

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

static FAILED: AtomicBool = AtomicBool::new(false);
static IN_ALT: AtomicBool = AtomicBool::new(false);
static HIT: AtomicBool = AtomicBool::new(false);
static ALT_LO: AtomicU64 = AtomicU64::new(0);
static ALT_HI: AtomicU64 = AtomicU64::new(0);

fn check(name: &str, ok: bool) {
    println!("sigaltprobe: {} {}", if ok { "ok  " } else { "FAIL" }, name);
    if !ok {
        FAILED.store(true, Ordering::SeqCst);
    }
}

extern "C" fn on_signal(_sig: i32, _info: *mut u8, _ctx: *mut core::ffi::c_void) {
    let sp: u64;
    unsafe { core::arch::asm!("mov {}, rsp", out(reg) sp, options(nomem, nostack)) };
    let lo = ALT_LO.load(Ordering::SeqCst);
    let hi = ALT_HI.load(Ordering::SeqCst);
    IN_ALT.store(sp >= lo && sp < hi, Ordering::SeqCst);
    HIT.store(true, Ordering::SeqCst);
}

fn install(sig: i32, flags: libc::c_int) {
    let mut act: libc::sigaction = unsafe { core::mem::zeroed() };
    act.sa_sigaction = on_signal as usize;
    let mut mask: libc::sigset_t = unsafe { core::mem::zeroed() };
    unsafe { libc::sigemptyset(&mut mask) };
    act.sa_mask = mask;
    act.sa_flags = flags;
    act.sa_restorer = None;
    let r = unsafe { libc::sigaction(sig, &act, core::ptr::null_mut()) };
    assert_eq!(r, 0, "sigaction failed");
}

fn pump() {
    for _ in 0..8 {
        let _ = unsafe { libc::getpid() };
    }
}

fn main() {
    println!("sigaltprobe: start");
    const SZ: usize = 64 * 1024;
    let p = unsafe {
        libc::mmap(
            core::ptr::null_mut(),
            SZ,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
            -1,
            0,
        )
    };
    let mapped = p as isize > 0 && p as isize != -1;
    check("mmap alt stack", mapped);
    if !mapped {
        println!("sigaltprobe: FAIL");
        std::process::exit(1);
    }
    // 预触页（备用栈不负责缺页）。
    unsafe { core::ptr::write_bytes(p as *mut u8, 0, SZ) };
    ALT_LO.store(p as u64, Ordering::SeqCst);
    ALT_HI.store(p as u64 + SZ as u64, Ordering::SeqCst);

    // 1) 安装 + 读回。
    let ss = libc::stack_t {
        ss_sp: p,
        ss_flags: 0,
        ss_size: SZ,
    };
    check(
        "sigaltstack(install)",
        unsafe { libc::sigaltstack(&ss, core::ptr::null_mut()) } == 0,
    );
    let mut old: libc::stack_t = unsafe { core::mem::zeroed() };
    check(
        "sigaltstack(query)",
        unsafe { libc::sigaltstack(core::ptr::null(), &mut old) } == 0
            && old.ss_sp == p
            && old.ss_size == SZ,
    );

    // 2) SA_ONSTACK 生效。
    install(libc::SIGUSR1, libc::SA_ONSTACK);
    HIT.store(false, Ordering::SeqCst);
    IN_ALT.store(false, Ordering::SeqCst);
    unsafe { libc::kill(unsafe { libc::getpid() }, libc::SIGUSR1) };
    pump();
    check("handler ran", HIT.load(Ordering::SeqCst));
    check("handler on alt stack (SA_ONSTACK)", IN_ALT.load(Ordering::SeqCst));

    // 4) 撤销后回到普通栈。
    let off = libc::stack_t {
        ss_sp: core::ptr::null_mut(),
        ss_flags: libc::SS_DISABLE,
        ss_size: 0,
    };
    check(
        "sigaltstack(SS_DISABLE)",
        unsafe { libc::sigaltstack(&off, core::ptr::null_mut()) } == 0,
    );
    HIT.store(false, Ordering::SeqCst);
    IN_ALT.store(true, Ordering::SeqCst);
    unsafe { libc::kill(unsafe { libc::getpid() }, libc::SIGUSR1) };
    pump();
    check("handler ran after disable", HIT.load(Ordering::SeqCst));
    check(
        "handler back on normal stack",
        !IN_ALT.load(Ordering::SeqCst),
    );

    unsafe { libc::munmap(p, SZ) };
    if FAILED.load(Ordering::SeqCst) {
        println!("sigaltprobe: FAIL");
        std::process::exit(1);
    }
    println!("sigaltprobe: ALL GREEN");
}
