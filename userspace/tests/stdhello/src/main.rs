#![feature(restricted_std)]

// 入口（_start / unwind ABI）由用户态运行时（libc/libsystem）提供，程序零
// 认知；libc 移植身份符号走 libsystem-sys 声明层(2026-10-21 起不手抄 extern)。
use libsystem::api::libc_version_patch;

fn main() {
    use std::io::Write;
    let mut out = std::io::stdout();
    let _ = out.write_all(b"Hello FormaOS\n");
    let _ = out.flush();

    // Allow the user runtime and console output to settle before checking the
    // patched libc identity.  This avoids treating early startup as a failed
    // compatibility probe on a slow disk image.
    std::thread::sleep(std::time::Duration::from_millis(100));
    if unsafe { libc_version_patch() } == 189 {
        let _ = out.write_all(b"libc 0.2.189: PASS\n");
    } else {
        let _ = out.write_all(b"libc version: FAIL\n");
    }
    let _ = out.flush();
}
