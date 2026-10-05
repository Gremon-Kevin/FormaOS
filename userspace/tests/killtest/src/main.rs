// killtest：诊断 kill 原始返回值（SYS_kill=37）。
// 用法: killtest <pid> <sig>   —— 打印 raw syscall 返回 + errno(经 libc)
use libc;

use forma_abi::SYS_KILL;

fn syscall2(n: u64, a: u64, b: u64) -> i64 {
    let r: i64;
    unsafe {
        core::arch::asm!(
            "syscall",
            inlateout("rax") n => r,
            in("rdi") a,
            in("rsi") b,
            lateout("rcx") _,
            lateout("r11") _,
        );
    }
    r
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let pid: i64 = args.get(1).and_then(|a| a.parse().ok()).unwrap_or(0);
    let sig: i64 = args.get(2).and_then(|a| a.parse().ok()).unwrap_or(0);
    let r = syscall2(forma_abi::SYS_KILL as u64, pid as u64, sig as u64);
    println!("raw kill({}, {}) = {}", pid, sig, r);
    let r2 = unsafe { libc::kill(pid as libc::c_int, sig as libc::c_int) };
    println!("libc kill({}, {}) = {}", pid, sig, r2);
    let uid = unsafe { libc::getuid() };
    let gid = unsafe { libc::getgid() };
    println!("uid={} gid={}", uid, gid);
}
