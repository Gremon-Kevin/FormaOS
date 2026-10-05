
// schedstress — 回归测试：多核调度路径（P4/P4.5 跨核原子 runqueue、
// 唤醒亲和 last_cpu、balance-on-spawn、steal、定时器堆 sleep 唤醒）。
//
// 目标：-smp N（N>=2）下 spawn 大量线程、每线程做不同时长的 sleep 后返回
// 唯一 id；主线程 join 全部并校验无丢失/无重复。若跨核队列/亲和/均衡/唤醒
// 有 bug（丢线程、线程挂死、重复入队），校验即 FAIL 或整机卡死/崩溃。
#![feature(restricted_std)]


use std::io::Write;

const N: usize = 48;

fn worker(id: usize) -> usize {
    // staggered sleep：覆盖 0ms 与分散时长，触发定时器堆唤醒 + last_cpu
    // 唤醒亲和（多核下线程被 balance 到不同核，睡眠后按上次运行核唤醒）。
    let ms = (id * 13) % 40;
    std::thread::sleep(std::time::Duration::from_millis(ms as u64));
    id
}

fn main() {
    let mut out = std::io::stdout();
    let _ = out.write_all(format!("[schedstress] launching {N} threads\n").as_bytes());
    let _ = out.flush();

    let mut handles = Vec::new();
    for i in 0..N {
        handles.push(std::thread::spawn(move || worker(i)));
    }

    let mut seen = vec![false; N];
    let mut bad = 0usize;
    for h in handles {
        match h.join() {
            Ok(id) => {
                if id < N && !seen[id] {
                    seen[id] = true;
                } else {
                    bad += 1; // 重复或越界 id
                }
            }
            Err(_) => bad += 1, // 线程 panic
        }
    }
    let missing: Vec<usize> = (0..N).filter(|&i| !seen[i]).collect();
    let _ = out.flush();
    if bad == 0 && missing.is_empty() {
        let _ = out
            .write_all(format!("[schedstress] all {N} joined OK\n").as_bytes());
    } else {
        let _ = out
            .write_all(format!("[schedstress] FAIL bad={bad} missing={missing:?}\n").as_bytes());
    }
    let _ = out.flush();
}
