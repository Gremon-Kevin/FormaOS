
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



fn fail(msg: &str) -> ! {
    let mut out = std::io::stdout();
    let _ = out.write_all(b"[shmstress] FAIL: ");
    let _ = out.write_all(msg.as_bytes());
    let _ = out.write_all(b"\n");
    unsafe { libc::exit(1) }
}

fn ok(msg: &str) {
    let mut out = std::io::stdout();
    let _ = out.write_all(b"[shmstress] ");
    let _ = out.write_all(msg.as_bytes());
    let _ = out.write_all(b"\n");
}

fn wait_child(pid: i64, what: &str) {
    let mut status: i32 = 0;
    let r = unsafe { libc::waitpid(pid as libc::c_int, &mut status, 0) } as i64;
    if r != pid {
        fail("waitpid mismatch");
    }
    if (status as u32) & 0x7f != 0 {
        let _ = write!(std::io::stdout(), "[shmstress] FAIL: {} status=0x{:x}\n", what, status);
        unsafe { libc::exit(1) }
    }
}

fn main() {
    // ---- 1) 匿名 MAP_SHARED：fork 后父子共享同一帧 ----
    let p = unsafe { libc::mmap(core::ptr::null_mut(), 4096, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED | libc::MAP_ANONYMOUS, -1, 0) as i64 };
    if p < 0 {
        fail("anon shared mmap");
    }
    unsafe {
        *(p as *mut u8) = 0xAB;
    }
    let child = unsafe { libc::fork() as i64 };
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
        unsafe { libc::exit(0) }
    }
    wait_child(child, "anon shared child");
    if unsafe { *(p as *const u8) } != 0xCD {
        fail("parent sees child write (anon shared)");
    }
    ok("anon MAP_SHARED: fork shared frame, write-through OK");
    if unsafe { libc::munmap(p as *mut libc::c_void, 4096) } != 0 {
        fail("munmap anon shared");
    }

    // ---- 2) 匿名 MAP_PRIVATE 对照：fork 后 COW 隔离 ----
    let p = unsafe { libc::mmap(core::ptr::null_mut(), 4096, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS, -1, 0) as i64 };
    if p < 0 {
        fail("anon private mmap");
    }
    unsafe { *(p as *mut u8) = 0x11; }
    let child = unsafe { libc::fork() as i64 };
    if child < 0 {
        fail("fork anon private");
    }
    if child == 0 {
        // 子写私有副本（COW），不应影响父。
        unsafe { *(p as *mut u8) = 0x22; }
        unsafe { libc::exit(0) }
    }
    wait_child(child, "anon private child");
    if unsafe { *(p as *const u8) } != 0x11 {
        fail("private mapping leaked into parent (COW broken)");
    }
    ok("anon MAP_PRIVATE: COW isolation OK");
    if unsafe { libc::munmap(p as *mut libc::c_void, 4096) } != 0 {
        fail("munmap anon private");
    }

    // ---- 3) 文件 MAP_SHARED：跨进程共享帧 + 写回磁盘 ----
    const PATH: &[u8] = b"/State/cache/shmstress.dat\0";
    let fd = unsafe { libc::open(PATH.as_ptr() as *const libc::c_char, libc::O_RDWR | libc::O_CREAT, 0o644) } as i64;
    if fd < 0 {
        fail("open shm file");
    }
    let seed = b"AB12";
    if unsafe { libc::write(fd as libc::c_int, seed.as_ptr() as *const libc::c_void, seed.len()) } != seed.len() as libc::ssize_t {
        fail("write shm file");
    }
    let p = unsafe { libc::mmap(core::ptr::null_mut(), 4096, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED, fd as libc::c_int, 0) as i64 };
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
    let child = unsafe { libc::fork() as i64 };
    if child < 0 {
        fail("fork file shared");
    }
    if child == 0 {
        // 子：应看到父写的 0xE5（跨进程共享帧）。
        if unsafe { *(p as *const u8) } != 0xE5 {
            fail("child sees file shared write");
        }
        unsafe { libc::exit(0) }
    }
    wait_child(child, "file shared child");
    if unsafe { *(p as *const u8) } != 0xE5 {
        fail("file shared write-through");
    }
    ok("file MAP_SHARED: cross-process frame + write-through OK");

    // munmap 触发写回（帧只剩缓存引用时写盘）。
    if unsafe { libc::munmap(p as *mut libc::c_void, 4096) } != 0 {
        fail("munmap file shared");
    }
    // 重新打开读文件：内核应已写回 0xE5。
    let fd2 = unsafe { libc::open(PATH.as_ptr() as *const libc::c_char, libc::O_RDWR, 0) } as i64;
    if fd2 < 0 {
        fail("reopen shm file");
    }
    let mut buf = [0u8; 4];
    let n = unsafe { libc::read(fd2 as libc::c_int, buf.as_mut_ptr() as *mut libc::c_void, 4) } as i64;
    if n != 4 || buf[0] != 0xE5 || buf[1] != b'B' || buf[2] != b'1' || buf[3] != b'2' {
        let _ = write!(
            std::io::stdout(),
            "[shmstress] FAIL: writeback n={} bytes=[{:02x} {:02x} {:02x} {:02x}]\n",
            n, buf[0], buf[1], buf[2], buf[3]
        );
        unsafe { libc::exit(1) }
    }
    unsafe { libc::close(fd2 as libc::c_int) };
    unsafe { libc::close(fd as libc::c_int) };
    ok("file MAP_SHARED: writeback to disk OK");

    let mut out = std::io::stdout();
    let _ = out.write_all(b"[shmstress] PASS\n");
    unsafe { libc::exit(0) }
}
