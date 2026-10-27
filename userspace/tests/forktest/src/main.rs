#![feature(restricted_std)]


use libc::pid_t;

fn fork() -> pid_t { unsafe { libc::fork() } }
fn getpid() -> pid_t { unsafe { libc::getpid() } }
fn exit(code: i32) -> ! { unsafe { libc::exit(code) } }
fn kill(pid: pid_t, sig: i32) -> i32 { unsafe { libc::kill(pid, sig) } }
fn wait(pid: pid_t, status: &mut i32) -> pid_t { unsafe { libc::waitpid(pid, status, 0) } }

/// MemFree（KiB）。`/proc/meminfo` 是内核**按读生成**的合成文件：实测偶发
/// 一次读回 0 字节（随后重读就正常），会把 before 记成 0 → 差值爆成整个
/// 物理内存、把「帧回收」断言误判成 FAIL。0 在本系统不可能是真值（内核
/// 永远有空闲帧），所以这里重试若干次，仍然拿到 0 才认输。
fn mem_free_kb() -> u32 {
    for _ in 0..20 {
        let v = std::fs::read_to_string("/proc/meminfo")
            .ok()
            .and_then(|s| {
                s.lines()
                    .find(|l| l.starts_with("MemFree:"))
                    .and_then(|l| l.split_whitespace().nth(1)?.parse::<u32>().ok())
            })
            .unwrap_or(0);
        if v != 0 {
            return v;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    0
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
