//! FormaOS 用户态测试程序：进程内跑一遍 fpm 的完整功能链并打印 PASS/FAIL。
//!
//! 与 `fpm` 一同构建、随镜像进入 `/Apps/system/tests/fpm-selftest`，在设备内直接运行：
//!   fpm-selftest            # 根目录默认 std::env::temp_dir()/fpm-selftest
//!   fpm-selftest --root DIR # 指定根

use std::{env, path::{Path, PathBuf}, process::ExitCode};

fn main() -> ExitCode {
    let mut root = env::var("FORMA_FPM_ROOT").map(PathBuf::from).unwrap_or_else(|_| {
        // 设备上 /State/temp 存在（避免经 /tmp 符号链接）；宿主回退到临时目录。
        if Path::new("/State/temp").is_dir() { PathBuf::from("/State/temp/fpm-selftest") } else { env::temp_dir().join("fpm-selftest") }
    });
    let mut args = env::args().skip(1);
    while let Some(argument) = args.next() {
        if argument == "--root" { if let Some(value) = args.next() { root = PathBuf::from(value); } }
    }
    println!("fpm-selftest: running full fpm self-check under {}", root.display());
    let report = fpm_core::selfcheck::run(&root);
    for name in &report.passed { println!("PASS  {name}"); }
    for name in &report.failed { println!("FAIL  {name}"); }
    println!("fpm-selftest: {} passed, {} failed", report.passed.len(), report.failed.len());
    let _ = std::fs::remove_dir_all(&root);
    if report.is_success() { ExitCode::SUCCESS } else { ExitCode::from(1) }
}
