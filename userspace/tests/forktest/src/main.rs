#![feature(restricted_std)]


use libc::pid_t;

fn fork() -> pid_t { unsafe { libc::fork() } }
fn getpid() -> pid_t { unsafe { libc::getpid() } }
fn exit(code: i32) -> ! { unsafe { libc::exit(code) } }
fn kill(pid: pid_t, sig: i32) -> i32 { unsafe { libc::kill(pid, sig) } }
fn wait(pid: pid_t, status: &mut i32) -> pid_t { unsafe { libc::waitpid(pid, status, 0) } }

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
