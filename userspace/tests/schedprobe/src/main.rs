// schedprobe: 验证 SSM 看门狗数据源（sys_schedstat=349）。
// 打印自身 pid 的 CPU runtime（tick 粒度 10ms），间隔 1s 共 3 次。
// 期望：runtime 随运行持续增长；睡眠期间不增长（只统计实际运行）。

use libc;

fn main() {
    let pid = unsafe { libc::getpid() };
    println!("[schedprobe] pid={}", pid);
    for i in 0..3u32 {
        let rt = unsafe { libsystem::forma_api::forma_schedstat(pid) };
        println!("[schedprobe] sample {}: runtime_ticks={}", i, rt);
        let req = libc::timespec { tv_sec: 1, tv_nsec: 0 };
        let _ = unsafe { libc::nanosleep(&req, core::ptr::null_mut()) };
    }
    let rt = unsafe { libsystem::forma_api::forma_schedstat(pid) };
    println!("[schedprobe] final: runtime_ticks={}", rt);
    println!("[schedprobe] done");
}
