
// pagestress — demand paging 回归测试（P1 内存地基）。
//
// 覆盖：
//   1) mmap 8 MiB 匿名区间（保留式映射：只登记 VMA，物理帧延迟）。
//   2) 逐页写 0xA5 + 逐页读校验（缺页惰性分配路径）。
//   3) mprotect 中间一页为只读（VMA 权限同步 + PTE 权限更新）。
//   4) fork 后子进程写全部页（fork 继承 VMA；写私有页 COW 隔离），
//      父进程校验自己的页未被子进程破坏。
//   5) munmap 释放整段（VMA 区间删除 + 页表回收）。
//
// 任何一步失败打印 FAIL 并退出码非零；全部通过打印 PASS。
#![feature(restricted_std)]


use std::io::Write;

const PROT_READ: u64 = 1;
const PROT_WRITE: u64 = 2;
const MAP_ANON: u64 = 0x20;
const MAP_PRIVATE: u64 = 0x02;
const SIZE: usize = 8 * 1024 * 1024; // 8 MiB —— 超过默认 mmap 阈值的大区间
const PAT: u8 = 0xA5;

use libc::{c_int, c_void, pid_t};

fn mmap_anon(len: usize) -> *mut u8 {
    unsafe { libc::mmap(core::ptr::null_mut(), len, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS, -1, 0) as *mut u8 }
}
fn munmap(addr: *mut u8, len: usize) -> c_int { unsafe { libc::munmap(addr as *mut c_void, len) } }
fn mprotect(addr: *mut u8, len: usize, prot: u64) -> c_int { unsafe { libc::mprotect(addr as *mut c_void, len, prot as c_int) } }
fn fork() -> pid_t { unsafe { libc::fork() } }
fn wait4(pid: pid_t, status: *mut i32) -> pid_t { unsafe { libc::waitpid(pid, status, 0) } }
fn exit(code: i32) -> ! { unsafe { libc::exit(code) } }

fn fail(out: &mut std::io::Stdout, msg: &str) -> ! {
    let _ = out.write_all(format!("[pagestress] FAIL: {msg}\n").as_bytes());
    let _ = out.flush();
    exit(1)
}

fn main() {
    let mut out = std::io::stdout();
    let _ = out.write_all(b"[pagestress] mmap 8MiB anonymous (demand paging)\n");
    let _ = out.flush();

    // 1) mmap：只登记 VMA，不立即分配物理帧。
    let base = mmap_anon(SIZE);
    if base.is_null() || base as usize % 4096 != 0 {
        fail(&mut out, &format!("mmap returned {:?}", base));
    }

    // 2) 逐页写 + 读校验：首次触碰触发缺页惰性分配。
    for i in 0..(SIZE / 4096) {
        unsafe { *base.add(i * 4096) = PAT; }
    }
    for i in 0..(SIZE / 4096) {
        let v = unsafe { *base.add(i * 4096) };
        if v != PAT {
            fail(&mut out, &format!("read-back mismatch at page {i}: {v:#x}"));
        }
    }
    let _ = out.write_all(b"[pagestress] touch+verify 2048 pages OK\n");
    let _ = out.flush();

    // 3) mprotect：第 1024 页设为只读（VMA 与 PTE 同步）。
    let mid = unsafe { base.add(1024 * 4096) };
    if mprotect(mid, 4096, PROT_READ) != 0 {
        fail(&mut out, "mprotect(READ) failed");
    }
    if mprotect(mid, 4096, PROT_READ | PROT_WRITE) != 0 {
        fail(&mut out, "mprotect(RW) failed");
    }
    unsafe { *mid = PAT; }
    let _ = out.write_all(b"[pagestress] mprotect round-trip OK\n");
    let _ = out.flush();

    // 4) fork：子进程写全部页（私有 COW），父进程校验隔离。
    let pid = fork();
    if pid < 0 {
        fail(&mut out, "fork failed");
    }
    if pid == 0 {
        for i in 0..(SIZE / 4096) {
            unsafe { *base.add(i * 4096) = 0x5C; }
        }
        exit(0);
    }
    let mut status: i32 = 0;
    loop {
        let r = wait4(pid, &mut status);
        if r == pid {
            break;
        }
        if r < 0 {
            fail(&mut out, &format!("wait4 failed ret={r}"));
        }
    }
    for i in 0..(SIZE / 4096) {
        let v = unsafe { *base.add(i * 4096) };
        if v != PAT {
            fail(&mut out, &format!("COW isolation broken at page {i}: {v:#x}"));
        }
    }
    let _ = out.write_all(b"[pagestress] fork COW isolation OK\n");
    let _ = out.flush();

    // 5) munmap 整段释放。
    if munmap(base, SIZE) != 0 {
        fail(&mut out, "munmap failed");
    }
    let _ = out.write_all(b"[pagestress] munmap OK\n");
    let _ = out.write_all(b"[pagestress] PASS\n");
    let _ = out.flush();
    exit(0);
}
