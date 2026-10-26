#![feature(restricted_std)]

use std::io::Write;

fn main() {
    // 一次性 write_all + flush：此前用 print!("{}") 走 std 的缓冲路径，
    // 进程退出时只冲出去半行（表头 + "0 0 1 i" 就没了），ps 输出被截断
    // （shell/stress 用例等 "idle" 稳定超时）。ps 的输出量很小，直接一次写。
    match std::fs::read_to_string("/proc/process") {
        Ok(text) => {
            let mut out = std::io::stdout();
            let _ = out.write_all(text.as_bytes());
            let _ = out.flush();
        }
        Err(_) => {
            let mut out = std::io::stdout();
            let _ = out.write_all(b"ps: cannot open /proc/process\n");
            let _ = out.flush();
        }
    }
}
