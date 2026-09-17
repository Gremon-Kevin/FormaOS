// sleep：标准 Rust 程序（官方 std + libc 动态链）。POSIX sleep 语义的最小集：
// 解析秒数参数（默认 1），nanosleep 阻塞到时间到。

use libc;

fn main() {
    let secs: u64 = std::env::args()
        .nth(1)
        .and_then(|a| a.parse().ok())
        .unwrap_or(1);
    let req = libc::timespec { tv_sec: secs as i64, tv_nsec: 0 };
    let _ = unsafe { libc::nanosleep(&req, core::ptr::null_mut()) };
}
