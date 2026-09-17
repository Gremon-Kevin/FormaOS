#![feature(restricted_std)]


use core::sync::atomic::{AtomicU32, Ordering};

const SIG_BLOCK: i64 = 0;
const SIG_UNBLOCK: i64 = 1;
const SIGINT: i64 = 2;
const SIGTERM: i64 = 15;
const SIGKILL: i64 = 9;
static CAUGHT: AtomicU32 = AtomicU32::new(0);

extern "C" fn on_signal(sig: i32) { CAUGHT.store(sig as u32, Ordering::SeqCst); }

core::arch::global_asm!(
    ".global __forma_sigreturn",
    ".type __forma_sigreturn,@function",
    "__forma_sigreturn:",
    "mov rax, 119",
    "syscall",
    "ud2",
);

unsafe extern "C" { fn __forma_sigreturn(); }

fn syscall0(n: u64) -> i64 { let r: i64; unsafe { core::arch::asm!("syscall", inlateout("rax") n => r, lateout("rcx") _, lateout("r11") _); } r }
fn syscall2(n: u64, a: u64, b: u64) -> i64 { let r: i64; unsafe { core::arch::asm!("syscall", inlateout("rax") n => r, in("rdi") a, in("rsi") b, lateout("rcx") _, lateout("r11") _); } r }
fn syscall4(n: u64, a: u64, b: u64, c: u64, d: u64) -> i64 { let r: i64; unsafe { core::arch::asm!("syscall", inlateout("rax") n => r, in("rdi") a, in("rsi") b, in("rdx") c, in("r10") d, lateout("rcx") _, lateout("r11") _); } r }
fn signal(sig: i64, handler: usize) -> i64 { syscall2(48, sig as u64, handler as u64) }
fn install_sigreturn() -> i64 { syscall2(150, __forma_sigreturn as *const () as u64, 0) }
fn kill(pid: i64, sig: i64) -> i64 { syscall2(37, pid as u64, sig as u64) }
fn fork() -> i64 { syscall0(2) }
fn wait(pid: i64, status: &mut i32) -> i64 { syscall4(114, pid as u64, status as *mut i32 as u64, 0, 0) }
fn sigprocmask(how: i64, mask: u64) -> i64 { syscall2(126, how as u64, mask) }
fn exit(code: i64) -> ! { unsafe { core::arch::asm!("syscall", in("rax") 1u64, in("rdi") code as u64, options(noreturn)); } }

fn main() {
    let me = syscall0(20);
    let mut pass = true;
    if install_sigreturn() < 0 { println!("sigtest: cannot install sigreturn"); exit(1); }
    signal(SIGTERM, on_signal as usize);
    kill(me, SIGTERM);
    for _ in 0..3 { let _ = syscall0(20); }
    if CAUGHT.load(Ordering::SeqCst) == SIGTERM as u32 { println!("test1 catch: PASS"); } else { println!("test1 catch: FAIL"); pass = false; }

    CAUGHT.store(0, Ordering::SeqCst);
    signal(SIGINT, on_signal as usize);
    sigprocmask(SIG_BLOCK, 1 << SIGINT);
    kill(me, SIGINT);
    for _ in 0..3 { let _ = syscall0(20); }
    let blocked = CAUGHT.load(Ordering::SeqCst);
    sigprocmask(SIG_UNBLOCK, 1 << SIGINT);
    for _ in 0..3 { let _ = syscall0(20); }
    let unblocked = CAUGHT.load(Ordering::SeqCst);
    if blocked == 0 && unblocked == SIGINT as u32 { println!("test2 mask: PASS"); } else { println!("test2 mask: FAIL"); pass = false; }

    let pid = fork();
    if pid == 0 { loop { let _ = syscall0(20); } }
    if pid > 0 {
        for _ in 0..5 { let _ = syscall0(20); }
        kill(pid, SIGKILL);
        let mut status = 0;
        if wait(pid, &mut status) == pid { println!("test3 kill: PASS"); } else { println!("test3 kill: FAIL"); pass = false; }
    } else { println!("test3 kill: FAIL (fork)"); pass = false; }
    println!("sigtest: {}", if pass { "ALL PASS" } else { "FAIL" });
    if !pass { exit(1); }
}
