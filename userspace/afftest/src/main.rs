// afftest — P6 SMP CPU 亲和回归（sys_sched_setaffinity/getaffinity, 378/379）。
//   1) 默认亲和 = 全部在线核；
//   2) set {cpu0} → get 读回一致；
//   3) set 全在线核 → 恢复；
//   4) set 0（无在线核）→ EINVAL；
//   5) 亲和受限下 spawn 4 线程（含 sleep）→ 全部 join（调度仍正常）。


use std::io::Write;

const SYS_sched_setaffinity: u64 = 378;
const SYS_sched_getaffinity: u64 = 379;
const EINVAL: i64 = 22;

fn syscall3(n: u64, a: u64, b: u64, c: u64) -> i64 {
    unsafe { libc::syscall(n as libc::c_long, a, b, c) as i64 }
}

fn main() {
    let mut out = std::io::stdout();
    let mut fail = 0usize;

    let mut def: u64 = 0;
    let r1 = syscall3(SYS_sched_getaffinity, 0, 8, &mut def as *mut u64 as u64);
    let online = (0..64).filter(|&c| (def >> c) & 1 == 1).collect::<Vec<_>>();
    let _ = out.write_all(format!("[afftest] default mask={:#x} online={online:?}\n", def).as_bytes());
    if r1 != 0 || online.is_empty() {
        fail += 1;
        let _ = out.write_all(format!("[afftest] FAIL get default r={r1}\n").as_bytes());
    }

    // 2) 限定到第一个在线核
    let cpu0 = online[0];
    let mut m: u64 = 1u64 << cpu0;
    let r2 = syscall3(SYS_sched_setaffinity, 0, 8, &m as *const u64 as u64);
    let mut got: u64 = 0;
    let r3 = syscall3(SYS_sched_getaffinity, 0, 8, &mut got as *mut u64 as u64);
    let ok2 = r2 == 0 && r3 == 0 && got == m;
    let _ = out.write_all(format!("[afftest] set {{cpu{cpu0}}} -> get={:#x} ok={ok2}\n", got).as_bytes());
    if !ok2 {
        fail += 1;
    }

    // 3) 恢复全部在线核
    m = 0;
    for &c in &online {
        m |= 1u64 << c;
    }
    let r4 = syscall3(SYS_sched_setaffinity, 0, 8, &m as *const u64 as u64);
    let _ = out.write_all(format!("[afftest] restore mask={:#x} r={r4}\n", m).as_bytes());
    if r4 != 0 {
        fail += 1;
    }

    // 4) 空掩码 → EINVAL
    let z: u64 = 0;
    let r5 = syscall3(SYS_sched_setaffinity, 0, 8, &z as *const u64 as u64);
    let _ = out.write_all(format!("[afftest] empty mask -> {r5} (expect -{EINVAL})\n").as_bytes());
    if r5 != -EINVAL {
        fail += 1;
    }

    // 5) 亲和受限（仅 cpu0）下起 4 线程，sleep 后 join
    m = 1u64 << cpu0;
    let r6 = syscall3(SYS_sched_setaffinity, 0, 8, &m as *const u64 as u64);
    let handles: Vec<_> = (0..4)
        .map(|i| {
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis((i * 7) as u64));
                i
            })
        })
        .collect();
    let mut sum = 0usize;
    for h in handles {
        sum += h.join().unwrap_or(99);
    }
    let ok6 = r6 == 0 && sum == 0 + 1 + 2 + 3;
    let _ = out.write_all(format!("[afftest] 4 threads on cpu{cpu0} joined sum={sum} ok={ok6}\n").as_bytes());
    if !ok6 {
        fail += 1;
    }

    if fail == 0 {
        let _ = out.write_all(b"[afftest] all PASS\n");
    } else {
        let _ = out.write_all(format!("[afftest] FAIL count={fail}\n").as_bytes());
    }
    let _ = out.flush();
}
