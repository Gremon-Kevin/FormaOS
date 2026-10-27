#![feature(restricted_std)]

//! mlockprobe — POSIX 驻留保证验收（WP9）。
//!
//! 语义来源：POSIX.1-2017 `mlock()` / `munlock()` / `mlockall()` / `munlockall()`
//! 与 `RLIMIT_MEMLOCK`。
//!   1) 默认（无限额）下 `mlock`/`munlock` 成功；
//!   2) `setrlimit(RLIMIT_MEMLOCK)` 压低后，超额 `mlock` 必须 `ENOMEM`；
//!   3) `mlockall(MCL_CURRENT)` 在限额不足时 `ENOMEM`，限额足够时成功；
//!   4) `munlockall` 清除 MCL_FUTURE 与所有锁定位，之后 `mlock` 重新受限额约束；
//!   5) 非法参数（空指针/越界 flags）返回 `EINVAL`。

use std::sync::atomic::{AtomicBool, Ordering};

static FAILED: AtomicBool = AtomicBool::new(false);

fn check(name: &str, ok: bool) {
    println!("mlockprobe: {} {}", if ok { "ok  " } else { "FAIL" }, name);
    if !ok {
        FAILED.store(true, Ordering::SeqCst);
    }
}

fn set_memlock(cur: u64, max: u64) -> bool {
    let lim = libc::rlimit { rlim_cur: cur, rlim_max: max };
    unsafe { libc::setrlimit(libc::RLIMIT_MEMLOCK, &lim) == 0 }
}

fn main() {
    println!("mlockprobe: start");
    const LEN: usize = 64 * 1024;

    // 一块已映射的匿名内存。
    let p = unsafe {
        libc::mmap(
            core::ptr::null_mut(),
            LEN,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
            -1,
            0,
        )
    };
    let mapped = p as isize > 0 && p as isize != -1;
    check("mmap anon for mlock", mapped);
    if !mapped {
        println!("mlockprobe: FAIL");
        std::process::exit(1);
    }
    // 先触碰，保证页已存在（mlock 不负责首次缺页）。
    unsafe { core::ptr::write_bytes(p as *mut u8, 0xA5, LEN) };

    unsafe {
        // 1) 默认无限额。
        check("mlock (unlimited)", libc::mlock(p, LEN) == 0);
        check("munlock", libc::munlock(p, LEN) == 0);

        // 5) 非法参数。
        let e1 = {
            let r = libc::mlock(core::ptr::null(), LEN);
            *libc::__errno_location()
        };
        check("mlock(NULL) -> EINVAL", e1 == libc::EINVAL);
        let e2 = {
            let r = libc::mlockall(0x40);
            *libc::__errno_location()
        };
        check("mlockall(bad flags) -> EINVAL", e2 == libc::EINVAL);

        // 2) 压低限额后超额 mlock 必须失败。
        check("setrlimit(RLIMIT_MEMLOCK, 8K)", set_memlock(8 * 1024, 8 * 1024));
        let r = libc::mlock(p, LEN);
        let e = *libc::__errno_location();
        check(
            "over-limit mlock -> ENOMEM",
            r != 0 && e == libc::ENOMEM,
        );
        println!("mlockprobe:       r={} errno={}", r, e);

        // 限额内仍然可以锁。
        let r2 = libc::mlock(p, 8 * 1024);
        check("within-limit mlock", r2 == 0);
        libc::munlock(p, 8 * 1024);

        // 3) mlockall(MCL_CURRENT) 在限额不足时失败。
        let ra = libc::mlockall(libc::MCL_CURRENT);
        let ea = *libc::__errno_location();
        check(
            "mlockall(MCL_CURRENT) over-limit -> ENOMEM",
            ra != 0 && ea == libc::ENOMEM,
        );

        // 4) 放开限额后可成功，再 munlockall 清理。
        check("setrlimit(MEMLOCK, infinity)", set_memlock(u64::MAX, u64::MAX));
        check("mlockall(MCL_CURRENT|MCL_FUTURE)", libc::mlockall(libc::MCL_CURRENT | libc::MCL_FUTURE) == 0);
        check("munlockall", libc::munlockall() == 0);

        check("munmap", libc::munmap(p, LEN) == 0);
    }

    if FAILED.load(Ordering::SeqCst) {
        println!("mlockprobe: FAIL");
        std::process::exit(1);
    }
    println!("mlockprobe: ALL GREEN");
}
