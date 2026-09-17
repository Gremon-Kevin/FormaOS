
// shmstress — MAP_SHARED 共享内存回归测试（S0 内存地基）。
//
// 覆盖：
//   1) 匿名 MAP_SHARED + fork：父子共享同一物理帧，写直达、彼此可见。
//   2) 匿名 MAP_PRIVATE 对照：fork 后 COW 隔离，子写不影响父。
//   3) 文件 MAP_SHARED：父 mmap 文件共享帧 → fork → 子读父写值（跨进程
//      共享帧）→ munmap 触发写回磁盘 → 重新读文件验证持久化。
//
// 任何一步失败打印 FAIL 并退出码非零；全部通过打印 PASS。
#![feature(restricted_std)]


use std::io::Write;

const SYS_exit: u64 = 1;
const SYS_fork: u64 = 2;
const SYS_read: u64 = 3;
const SYS_write: u64 = 4;
const SYS_open: u64 = 5;
const SYS_close: u64 = 6;
const SYS_mmap: u64 = 90;
const SYS_munmap: u64 = 91;
const SYS_waitpid: u64 = 114;

const PROT_READ: u64 = 1;
const PROT_WRITE: u64 = 2;
const MAP_SHARED: u64 = 0x01;
const MAP_PRIVATE: u64 = 0x02;
const MAP_ANON: u64 = 0x20;
const O_RDWR: u64 = 2;
const O_CREAT: u64 = 0o100;

fn syscall0(n: u64) -> i64 {
    let r: i64;
    unsafe {
        core::arch::asm!("syscall", inlateout("rax") n => r, lateout("rcx") _, lateout("r11") _);
    }
    r
}
fn syscall1(n: u64, a: u64) -> i64 {
    let r: i64;
    unsafe {
        core::arch::asm!("syscall", inlateout("rax") n => r, in("rdi") a, lateout("rcx") _, lateout("r11") _);
    }
    r
}
fn syscall2(n: u64, a: u64, b: u64) -> i64 {
    let r: i64;
    unsafe {
        core::arch::asm!("syscall", inlateout("rax") n => r, in("rdi") a, in("rsi") b, lateout("rcx") _, lateout("r11") _);
    }
    r
}
fn syscall3(n: u64, a: u64, b: u64, c: u64) -> i64 {
    let r: i64;
    unsafe {
        core::arch::asm!("syscall", inlateout("rax") n => r, in("rdi") a, in("rsi") b, in("rdx") c, lateout("rcx") _, lateout("r11") _);
    }
    r
}
fn syscall6(n: u64, a: u64, b: u64, c: u64, d: u64, e: u64, f: u64) -> i64 {
    let r: i64;
    unsafe {
        core::arch::asm!("syscall", inlateout("rax") n => r, in("rdi") a, in("rsi") b, in("rdx") c, in("r10") d, in("r8") e, in("r9") f, lateout("rcx") _, lateout("r11") _);
    }
    r
}

fn fail(msg: &str) -> ! {
    let mut out = std::io::stdout();
    let _ = out.write_all(b"[shmstress] FAIL: ");
    let _ = out.write_all(msg.as_bytes());
    let _ = out.write_all(b"\n");
    unsafe { core::arch::asm!("syscall", in("rax") SYS_exit, in("rdi") 1u64, options(nostack)); }
    loop { core::hint::spin_loop(); }
}

fn ok(msg: &str) {
    let mut out = std::io::stdout();
    let _ = out.write_all(b"[shmstress] ");
    let _ = out.write_all(msg.as_bytes());
    let _ = out.write_all(b"\n");
}

fn wait_child(pid: i64, what: &str) {
    let mut status: i64 = 0;
    // 3 参 waitpid：显式 options=0，避免 rdx 垃圾值误置 WNOHANG。
    let r = syscall3(SYS_waitpid, pid as u64, &raw mut status as u64, 0);
    if r != pid {
        fail("waitpid mismatch");
    }
    if (status as u32) & 0x7f != 0 {
        let _ = write!(std::io::stdout(), "[shmstress] FAIL: {} status=0x{:x}\n", what, status);
        unsafe { core::arch::asm!("syscall", in("rax") SYS_exit, in("rdi") 1u64, options(nostack)); }
        loop { core::hint::spin_loop(); }
    }
}

fn main() {
    // ---- 1) 匿名 MAP_SHARED：fork 后父子共享同一帧 ----
    let p = syscall6(SYS_mmap, 0, 4096, PROT_READ | PROT_WRITE, MAP_ANON | MAP_SHARED, 0, 0);
    if p < 0 {
        fail("anon shared mmap");
    }
    unsafe {
        *(p as *mut u8) = 0xAB;
    }
    let child = syscall0(SYS_fork);
    if child < 0 {
        fail("fork anon shared");
    }
    if child == 0 {
        // 子：应看到父写的 0xAB（共享帧），再写 0xCD（写直达）。
        let v = unsafe { *(p as *const u8) };
        if v != 0xAB {
            fail("child sees parent write");
        }
        unsafe { *(p as *mut u8) = 0xCD; }
        syscall1(SYS_exit, 0);
        loop { core::hint::spin_loop(); }
    }
    wait_child(child, "anon shared child");
    if unsafe { *(p as *const u8) } != 0xCD {
        fail("parent sees child write (anon shared)");
    }
    ok("anon MAP_SHARED: fork shared frame, write-through OK");
    if syscall2(SYS_munmap, p as u64, 4096) != 0 {
        fail("munmap anon shared");
    }

    // ---- 2) 匿名 MAP_PRIVATE 对照：fork 后 COW 隔离 ----
    let p = syscall6(SYS_mmap, 0, 4096, PROT_READ | PROT_WRITE, MAP_ANON | MAP_PRIVATE, 0, 0);
    if p < 0 {
        fail("anon private mmap");
    }
    unsafe { *(p as *mut u8) = 0x11; }
    let child = syscall0(SYS_fork);
    if child < 0 {
        fail("fork anon private");
    }
    if child == 0 {
        // 子写私有副本（COW），不应影响父。
        unsafe { *(p as *mut u8) = 0x22; }
        syscall1(SYS_exit, 0);
        loop { core::hint::spin_loop(); }
    }
    wait_child(child, "anon private child");
    if unsafe { *(p as *const u8) } != 0x11 {
        fail("private mapping leaked into parent (COW broken)");
    }
    ok("anon MAP_PRIVATE: COW isolation OK");
    if syscall2(SYS_munmap, p as u64, 4096) != 0 {
        fail("munmap anon private");
    }

    // ---- 3) 文件 MAP_SHARED：跨进程共享帧 + 写回磁盘 ----
    const PATH: &[u8] = b"/State/Cache/shmstress.dat\0";
    let fd = syscall3(SYS_open, PATH.as_ptr() as u64, O_RDWR | O_CREAT, 0o644);
    if fd < 0 {
        fail("open shm file");
    }
    let seed = b"AB12";
    if syscall3(SYS_write, fd as u64, seed.as_ptr() as u64, seed.len() as u64) != seed.len() as i64 {
        fail("write shm file");
    }
    let p = syscall6(SYS_mmap, 0, 4096, PROT_READ | PROT_WRITE, MAP_SHARED, fd as u64, 0);
    if p < 0 {
        fail("file shared mmap");
    }
    // 文件内容应已预读入共享帧。
    let got = unsafe {
        let b0 = *(p as *const u8);
        let b1 = *((p + 1) as *const u8);
        [b0, b1]
    };
    if got[0] != b'A' || got[1] != b'B' {
        fail("file shared prefilled");
    }
    unsafe { *(p as *mut u8) = 0xE5; }
    let child = syscall0(SYS_fork);
    if child < 0 {
        fail("fork file shared");
    }
    if child == 0 {
        // 子：应看到父写的 0xE5（跨进程共享帧）。
        if unsafe { *(p as *const u8) } != 0xE5 {
            fail("child sees file shared write");
        }
        syscall1(SYS_exit, 0);
        loop { core::hint::spin_loop(); }
    }
    wait_child(child, "file shared child");
    if unsafe { *(p as *const u8) } != 0xE5 {
        fail("file shared write-through");
    }
    ok("file MAP_SHARED: cross-process frame + write-through OK");

    // munmap 触发写回（帧只剩缓存引用时写盘）。
    if syscall2(SYS_munmap, p as u64, 4096) != 0 {
        fail("munmap file shared");
    }
    // 重新打开读文件：内核应已写回 0xE5。
    let fd2 = syscall3(SYS_open, PATH.as_ptr() as u64, O_RDWR, 0);
    if fd2 < 0 {
        fail("reopen shm file");
    }
    let mut buf = [0u8; 4];
    let n = syscall3(SYS_read, fd2 as u64, buf.as_mut_ptr() as u64, 4);
    if n != 4 || buf[0] != 0xE5 || buf[1] != b'B' || buf[2] != b'1' || buf[3] != b'2' {
        let _ = write!(
            std::io::stdout(),
            "[shmstress] FAIL: writeback n={} bytes=[{:02x} {:02x} {:02x} {:02x}]\n",
            n, buf[0], buf[1], buf[2], buf[3]
        );
        unsafe { core::arch::asm!("syscall", in("rax") SYS_exit, in("rdi") 1u64, options(nostack)); }
        loop { core::hint::spin_loop(); }
    }
    syscall1(SYS_close, fd2 as u64);
    syscall1(SYS_close, fd as u64);
    ok("file MAP_SHARED: writeback to disk OK");

    let mut out = std::io::stdout();
    let _ = out.write_all(b"[shmstress] PASS\n");
    syscall1(SYS_exit, 0);
    loop { core::hint::spin_loop(); }
}
