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
    // 存量修复:硬编码旧 Linux 号 119 在 ABI 重编号后指向别的调用,
    // 随后 ud2 必然执行 → 用户态 #UD → 内核整机停机。改走 libc 常量。
    "mov rax, {sigret}",

    "syscall",
    "ud2",
    sigret = const libc::SYS_sigreturn,
);

unsafe extern "C" { fn __forma_sigreturn(); }

fn signal(sig: i64, handler: usize) -> i64 { unsafe { libc::signal(sig as i32, handler) as i64 } }
fn install_sigreturn() -> i64 { unsafe { libsystem::forma_api::forma_sigrestorer(__forma_sigreturn as *const () as u64) as i64 } }
fn kill(pid: i64, sig: i64) -> i64 { unsafe { libc::kill(pid as i32, sig as i32) as i64 } }
fn fork() -> i64 { unsafe { libc::fork() as i64 } }
fn wait(pid: i64, status: &mut i32) -> i64 { unsafe { libc::waitpid(pid as i32, status, 0) as i64 } }
fn sigprocmask(how: i64, mask: u64) -> i64 {
    let mut set = core::mem::MaybeUninit::<libc::sigset_t>::zeroed();
    let sp = set.as_mut_ptr();
    unsafe {
        libc::sigemptyset(sp);
        let mut m = mask;
        let mut bit = 0;
        while m != 0 {
            if m & 1 != 0 { libc::sigaddset(sp, bit); }
            m >>= 1; bit += 1;
        }
        libc::sigprocmask(how as i32, sp, core::ptr::null_mut()) as i64
    }
}
fn exit(code: i64) -> ! { unsafe { libc::exit(code as i32) } }

fn main() {
    let me = unsafe { libc::getpid() as i64 };
    let mut pass = true;
    if install_sigreturn() < 0 { println!("sigtest: cannot install sigreturn"); exit(1); }
    signal(SIGTERM, on_signal as usize);
    kill(me, SIGTERM);
    for _ in 0..3 { let _ = unsafe { libc::getpid() }; }
    if CAUGHT.load(Ordering::SeqCst) == SIGTERM as u32 { println!("test1 catch: PASS"); } else { println!("test1 catch: FAIL"); pass = false; }

    CAUGHT.store(0, Ordering::SeqCst);
    signal(SIGINT, on_signal as usize);
    sigprocmask(SIG_BLOCK, 1 << SIGINT);
    kill(me, SIGINT);
    for _ in 0..3 { let _ = unsafe { libc::getpid() }; }
    let blocked = CAUGHT.load(Ordering::SeqCst);
    sigprocmask(SIG_UNBLOCK, 1 << SIGINT);
    for _ in 0..3 { let _ = unsafe { libc::getpid() }; }
    let unblocked = CAUGHT.load(Ordering::SeqCst);
    if blocked == 0 && unblocked == SIGINT as u32 { println!("test2 mask: PASS"); } else { println!("test2 mask: FAIL blocked={} unblocked={:#x} want={:#x}", blocked, unblocked, SIGINT as u32); pass = false; }

    let pid = fork();
    if pid == 0 { loop { let _ = unsafe { libc::getpid() }; } }
    if pid > 0 {
        for _ in 0..5 { let _ = unsafe { libc::getpid() }; }
        kill(pid, SIGKILL);
        let mut status = 0;
        if wait(pid, &mut status) == pid { println!("test3 kill: PASS"); } else { println!("test3 kill: FAIL"); pass = false; }
    } else { println!("test3 kill: FAIL (fork)"); pass = false; }
    println!("sigtest: {}", if pass { "ALL PASS" } else { "FAIL" });
    if !pass { exit(1); }
}
