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
        // 0 = 读回空文件；<1024 KiB = 明显短读/截断（free_kb 必为 4 的
        // 倍数，本机可用内存也不可能只有几 KiB）。两者都重试，避免把
        // 一次瞬态短读误判成"帧泄漏"。
        if v >= 1024 {
            return v;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    // 诊断：连续 20 次都拿不到非零 MemFree。区分两种形态——
    // 文件读回 0 字节（服务/kstat 失败）vs 数值大到 u32 解析失败（记账下溢）。
    match std::fs::read_to_string("/proc/meminfo") {
        Ok(s) => println!("[forktest] meminfo still unusable: len={} text={:?}", s.len(), s),
        Err(e) => println!("[forktest] meminfo read failed: {}", e),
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

    // 内核栈（KSTACK_FRAMES=128 → 512 KiB/线程）在进程退出后要**延迟 2 s**
    // 才归还 PMM（PMM 的 kstack 退休队列，防止另一核仍在用的栈被立即复用，
    // 见 process_table::retire_kstack）。fork 循环结束时最后几份栈还在退休
    // 窗口里，立刻读 MemFree 会把它们误判成泄漏（12 次 fork ≈ 960 KiB）。
    // 先等过退休窗口再测量；这里断言的是"最终回收"，不是"0ms 内回收"。
    let before = mem_free_kb();
    for _ in 0..12 { let child = fork(); if child == 0 { exit(0); } let mut s = 0; wait(child, &mut s); }
    std::thread::sleep(std::time::Duration::from_millis(2500));
    let after = mem_free_kb();
    // 只罚"可用内存变少"（真泄漏 / 帧没归还）。测量窗口内后台服务释放
    // 退休页表/栈会让 after > before —— 那不是泄漏，不能算失败。
    let lost = before.saturating_sub(after);
    println!("B MemFree {} -> {} lost {} KiB", before, after, lost);
    println!("B {}: repeated fork/exit reclaimed frames", if lost < 64 { "PASS" } else { "FAIL" });

    let before = mem_free_kb();
    for _ in 0..30 { let child = fork(); if child == 0 { exit(0); } let mut s = 0; wait(child, &mut s); }
    std::thread::sleep(std::time::Duration::from_millis(2500));
    let after = mem_free_kb();
    let lost = before.saturating_sub(after);
    println!("C MemFree {} -> {} lost {} KiB", before, after, lost);
    println!("C {}: repeated fork/exit reclaimed frames", if lost < 64 { "PASS" } else { "FAIL" });
    let _ = getpid(); let _ = kill(-1, 0);
    println!("== forktest done ==");
}
