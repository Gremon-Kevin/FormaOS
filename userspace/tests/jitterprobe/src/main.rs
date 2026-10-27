#![feature(restricted_std)]

//! jitterprobe — 唤醒延迟定位（WP0）。
//!
//! 对每次 10ms 绝对睡眠打印三段（纳秒）：
//!   arm→dl   注册定时器到截止点应到的时间
//!   dl→woke  截止点到内核真正唤醒线程（定时器堆弹出）之间
//!   woke→ret 内核唤醒到用户态恢复执行之间（调度/返回开销）
//! 若 `dl→woke` ≈ 0 而 `woke→ret` 大 ⇒ 调度问题；
//! 若 `dl→woke` 大 ⇒ 定时器/中断问题。

use std::io::Write;
use std::time::Instant;

fn say(s: &str) {
    println!("jitterprobe: {}", s);
    let _ = std::io::stdout().flush();
}

fn now_mono_ns() -> u64 {
    let mut ts: libc::timespec = unsafe { core::mem::zeroed() };
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    (ts.tv_sec as u64) * 1_000_000_000 + ts.tv_nsec as u64
}

extern "C" {
    fn forma_time_diag(out: *mut u64) -> libc::c_int;
}

/// [armed_at, deadline, woke_at, tick_count, tick_at]
fn time_diag() -> Option<(u64, u64, u64, u64, u64)> {
    let mut raw = [0u64; 5];
    let r = unsafe { forma_time_diag(raw.as_mut_ptr()) };
    if r != 0 {
        return None;
    }
    Some((raw[0], raw[1], raw[2], raw[3], raw[4]))
}

fn stats(mut v: Vec<i64>, label: &str) {
    if v.is_empty() {
        return;
    }
    v.sort_unstable();
    let p50 = v[v.len() / 2];
    let max = *v.last().unwrap();
    let min = v[0];
    say(&format!(
        "{} min={}us p50={}us max={}us",
        label,
        min / 1000,
        p50 / 1000,
        max / 1000
    ));
}

fn main() {
    const N: usize = 8;
    const MS: i64 = 10;
    say("start");

    let mut overshoot = Vec::new();
    let mut dl_to_woke = Vec::new();
    let mut woke_to_ret = Vec::new();

    for i in 0..N {
        let start = now_mono_ns();
        let target = start + (MS as u64) * 1_000_000;
        let req = libc::timespec {
            tv_sec: (target / 1_000_000_000) as i64,
            tv_nsec: (target % 1_000_000_000) as i64,
        };
        unsafe {
            libc::clock_nanosleep(
                libc::CLOCK_MONOTONIC,
                libc::TIMER_ABSTIME,
                &req,
                core::ptr::null_mut(),
            )
        };
        let ret = now_mono_ns();
        let d = time_diag();
        overshoot.push(target.saturating_sub(start) as i64 - (MS * 1_000_000));
        let os = ret as i64 - target as i64;
        overshoot.pop();
        overshoot.push(os);
        if let Some((armed, dl, woke, _, _)) = d {
            if woke != 0 && dl != 0 && armed != 0 {
                dl_to_woke.push(woke as i64 - dl as i64);
                woke_to_ret.push(ret as i64 - woke as i64);
                if i < 3 {
                    say(&format!(
                        "iter{} arm+{}us dl_to_woke={}us woke_to_ret={}us total_os={}us",
                        i,
                        (dl as i64 - armed as i64) / 1000,
                        (woke as i64 - dl as i64) / 1000,
                        (ret as i64 - woke as i64) / 1000,
                        os / 1000
                    ));
                }
            }
        }
    }

    stats(overshoot, "clock_nanosleep(10ms) overshoot ");
    stats(dl_to_woke, "  deadline -> wake     ");
    stats(woke_to_ret, "  wake -> user return  ");

    // 相对睡眠做一次对照（它不经过绝对时刻换算）。
    let mut rel = Vec::new();
    for _ in 0..N {
        let t0 = Instant::now();
        let req = libc::timespec {
            tv_sec: 0,
            tv_nsec: MS * 1_000_000,
        };
        unsafe { libc::nanosleep(&req, core::ptr::null_mut()) };
        rel.push(t0.elapsed().as_nanos() as i64 - MS * 1_000_000);
    }
    stats(rel, "nanosleep(10ms)       overshoot ");

    // 中断源计数（诊断 syscall 现在只回本线程三个时刻，tick 计数为 0）。
    if let Some((_, _, _, p0, a0)) = time_diag() {
        let t0 = now_mono_ns();
        let req = libc::timespec { tv_sec: 0, tv_nsec: 100_000_000 };
        unsafe { libc::nanosleep(&req, core::ptr::null_mut()) };
        let t1 = now_mono_ns();
        if let Some((_, _, _, p1, a1)) = time_diag() {
            let dt = t1.saturating_sub(t0);
            say(&format!(
                "irqs in {}us: pit(32)={} apic(40)={}",
                dt / 1000,
                p1 - p0,
                a1 - a0
            ));
        }
    }

    say("ALL GREEN");
}
