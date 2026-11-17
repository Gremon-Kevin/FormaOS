//! KI-4 最小复现程序（设备内运行）：构造 tar package → 立即读回校验，循环 N 次。
//!
//!   fpm-ki4            # 默认 5000 次
//!   fpm-ki4 20000      # 指定次数
//!
//! 打印首个（及所有）不一致；全部一致则退出码 0。

use std::{env, process::ExitCode};

fn main() -> ExitCode {
    let argument = env::args().nth(1);
    // 测试钩子：`fpm-ki4 w` 常驻直到被信号终止（PendingUninstall 用例使用）。
    if argument.as_deref() == Some("w") {
        use std::io::Write;
        println!("fpm-ki4: wait mode");
        let _ = std::io::stdout().flush();
        loop {
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
    }
    let iterations: usize = argument.and_then(|value| value.parse().ok()).unwrap_or(5000);
    println!("fpm-ki4: tar package round-trip probe x{iterations}");
    let report = fpm_core::probe::package_roundtrip(iterations);
    for (seed, error) in &report.failures { println!("MISMATCH at {seed}: {error}"); }
    println!("fpm-ki4: {} iterations, {} mismatches", report.iterations, report.failures.len());
    if report.is_clean() { ExitCode::SUCCESS } else { ExitCode::from(1) }
}
