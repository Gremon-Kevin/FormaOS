#![feature(restricted_std)]

//! v10probe — V10 POSIX 上限回归：
//!   1) 128 KiB 环境变量（setenv/getenv/std::env）
//!   2) 8 MiB 主栈（1.6 MiB 递归）
//!   3) pthread 默认栈 2 MiB
//!   4) 300+ 字节路径不再被 256 字节截断（ENOENT 而非 EFAULT）

use std::sync::atomic::{AtomicBool, Ordering};

static FAILED: AtomicBool = AtomicBool::new(false);

fn check(name: &str, ok: bool) {
    println!("v10probe: {} {}", if ok { "ok  " } else { "FAIL" }, name);
    if !ok {
        FAILED.store(true, Ordering::SeqCst);
    }
}

#[inline(never)]
fn deep(n: usize) -> u64 {
    let mut buf = [0u8; 4096];
    buf[0] = n as u8;
    let salt = std::hint::black_box(&buf)[0] as u64;
    if n == 0 {
        salt
    } else {
        deep(n - 1) + salt
    }
}

fn main() {
    // ---- 1) 128 KiB 环境 ----
    let value = vec![b'v'; 100_000];
    let key = b"FORMA_V10_BIG\0";
    let mut val = value.clone();
    val.push(0);
    let rc = unsafe {
        libc::setenv(
            key.as_ptr() as *const libc::c_char,
            val.as_ptr() as *const libc::c_char,
            1,
        )
    };
    let got = unsafe {
        let p = libc::getenv(key.as_ptr() as *const libc::c_char);
        if p.is_null() {
            Vec::new()
        } else {
            std::ffi::CStr::from_ptr(p).to_bytes().to_vec()
        }
    };
    check("env 100000 setenv", rc == 0);
    check("env 100000 roundtrip", got.len() == 100_000 && got[..] == value[..]);

    // ---- 2) 8 MiB 主栈：1.6 MiB 递归 ----
    let sum = deep(400);
    check("main stack 1.6MiB recursion", sum > 0);

    // ---- 3) pthread 默认栈：子线程跑 ~1 MiB 递归 ----
    let t = std::thread::spawn(|| deep(250));
    check("pthread stack 1MiB recursion", t.join().is_ok());

    // ---- 4) 长路径：不再被 256 字节缓冲截断 ----
    let mut path = String::from("/");
    path.push_str(&"a".repeat(300));
    let cpath = std::ffi::CString::new(path).unwrap();
    let fd = unsafe { libc::open(cpath.as_ptr(), libc::O_RDONLY) };
    let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
    if fd >= 0 {
        unsafe { libc::close(fd) };
    }
    check("long path ENOENT", fd < 0 && errno == libc::ENOENT);

    println!("v10probe: {}", if FAILED.load(Ordering::SeqCst) { "FAIL" } else { "done" });
    if FAILED.load(Ordering::SeqCst) {
        unsafe { libc::exit(1) };
    }
}
