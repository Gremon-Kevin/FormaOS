#![feature(restricted_std)]

//! sigintrprobe — 信号必须能打断**阻塞的端口读**（`pipe()` 的读端）。
//!
//! 回归背景（V13）：两条路径都会把信号吞掉：
//!   * `settle_pending` 把"信号唤醒的端口读等待"重新塞回 Blocked，信号
//!     处理要拖到端口下一次有数据；
//!   * pty/stdin 的"睡 100ms 再重试"循环把 EINTR 当普通失败 `continue`，
//!     `read` 在核内被无限重启。
//! 两者共同表现为 `kill -USR1 $$` 的 trap 动作要等到下一次终端输入才执行
//! （`shscript` 偶发缺 `GOT-USR1`）。正确语义：未屏蔽信号到达时读等待按
//! `EINTR` 结束，用户态立刻处理信号。
//!
//! 判定：父进程阻塞读管道（写端由子进程持有 → 不 EOF、无数据）→ 子进程
//! 150 ms 后发 SIGUSR1 → `read` 必须返回 -1/EINTR 且 handler 已经跑过。

use std::sync::atomic::{AtomicBool, Ordering};

static HIT: AtomicBool = AtomicBool::new(false);

extern "C" fn on_usr1(_sig: libc::c_int) {
    HIT.store(true, Ordering::SeqCst);
}

fn main() {
    unsafe {
        let mut sa: libc::sigaction = std::mem::zeroed();
        sa.sa_sigaction = on_usr1 as libc::sighandler_t;
        sa.sa_flags = 0;
        if libc::sigaction(libc::SIGUSR1, &sa, core::ptr::null_mut()) != 0 {
            println!("sigintrprobe: FAIL sigaction");
            libc::exit(1);
        }
    }

    let mut fds = [0i32; 2];
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        println!("sigintrprobe: FAIL pipe");
        unsafe { libc::exit(1) };
    }

    let pid = unsafe { libc::fork() };
    if pid == 0 {
        // 子进程持有写端（保证读端不会 EOF），睡 150 ms 后给父进程发信号。
        unsafe { libc::close(fds[0]) };
        let ts = libc::timespec {
            tv_sec: 0,
            tv_nsec: 150_000_000,
        };
        unsafe { libc::nanosleep(&ts, core::ptr::null_mut()) };
        let r = unsafe { libc::kill(libc::getppid(), libc::SIGUSR1) };
        println!("sigintrprobe: child kill={}", r);
        unsafe { libc::_exit(0) };
    }
    if pid < 0 {
        println!("sigintrprobe: FAIL fork");
        unsafe { libc::exit(1) };
    }
    unsafe { libc::close(fds[1]) };

    println!("sigintrprobe: blocked");
    let mut b = [0u8; 1];
    let n = unsafe { libc::read(fds[0], b.as_mut_ptr() as *mut libc::c_void, 1) };
    let errno = unsafe { *libc::__errno_location() };
    let interrupted = n < 0 && errno == libc::EINTR;
    let handler_ran = HIT.load(Ordering::SeqCst);
    unsafe { libc::close(fds[0]) };

    let mut st = 0i32;
    unsafe { libc::waitpid(pid, &mut st, 0) };

    println!(
        "sigintrprobe: read n={} errno={} interrupted={}",
        n, errno, interrupted
    );
    println!("sigintrprobe: handler={}", handler_ran);
    if interrupted && handler_ran {
        println!("sigintrprobe: done");
    } else {
        println!("sigintrprobe: FAIL");
        unsafe { libc::exit(1) };
    }
}
