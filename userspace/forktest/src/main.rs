#![feature(restricted_std)]


fn syscall0(n: u64) -> i64 { let r: i64; unsafe { core::arch::asm!("syscall", inlateout("rax") n => r, lateout("rcx") _, lateout("r11") _); } r }
fn syscall1(n: u64, a: u64) -> i64 { let r: i64; unsafe { core::arch::asm!("syscall", inlateout("rax") n => r, in("rdi") a, lateout("rcx") _, lateout("r11") _); } r }
fn syscall4(n: u64, a: u64, b: u64, c: u64, d: u64) -> i64 { let r: i64; unsafe { core::arch::asm!("syscall", inlateout("rax") n => r, in("rdi") a, in("rsi") b, in("rdx") c, in("r10") d, lateout("rcx") _, lateout("r11") _); } r }

fn fork() -> i64 { syscall0(2) }
fn getpid() -> i64 { syscall0(20) }
fn exit(code: i64) -> ! { unsafe { core::arch::asm!("syscall", in("rax") 1u64, in("rdi") code as u64, options(noreturn)); } }
fn kill(pid: i64, sig: i64) -> i64 { let r: i64; unsafe { core::arch::asm!("syscall", inlateout("rax") 37u64 => r, in("rdi") pid, in("rsi") sig, lateout("rcx") _, lateout("r11") _); } r }
fn wait(pid: i64, status: &mut i32) -> i64 { syscall4(114, pid as u64, status as *mut i32 as u64, 0, 0) }

fn mem_free_kb() -> u32 {
    std::fs::read_to_string("/proc/meminfo").ok().and_then(|s| s.lines()
        .find(|l| l.starts_with("MemFree:"))
        .and_then(|l| l.split_whitespace().nth(1)?.parse().ok())).unwrap_or(0)
}

fn main() {
    println!("== forktest: COW fork acceptance ==");
    let mut x = 1u32;
    let pid = fork();
    if pid == 0 { x = 2; exit(if x == 2 { 0 } else { 101 }); }
    let mut st = 0; wait(pid, &mut st);
    println!("A {}: parent x==1 (COW independent)", if x == 1 { "PASS" } else { "FAIL" });

    let before = mem_free_kb();
    for _ in 0..12 { let child = fork(); if child == 0 { exit(0); } let mut s = 0; wait(child, &mut s); }
    let after = mem_free_kb();
    let diff = before.abs_diff(after);
    println!("B MemFree {} -> {} diff {} KiB", before, after, diff);
    println!("B {}: repeated fork/exit reclaimed frames", if diff < 64 { "PASS" } else { "FAIL" });

    let before = mem_free_kb();
    for _ in 0..30 { let child = fork(); if child == 0 { exit(0); } let mut s = 0; wait(child, &mut s); }
    let after = mem_free_kb();
    let diff = before.abs_diff(after);
    println!("C MemFree {} -> {} diff {} KiB", before, after, diff);
    println!("C {}: repeated fork/exit reclaimed frames", if diff < 64 { "PASS" } else { "FAIL" });
    let _ = getpid(); let _ = kill(-1, 0);
    println!("== forktest done ==");
}
