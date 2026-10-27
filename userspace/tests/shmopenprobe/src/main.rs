#![feature(restricted_std)]

//! shmopenprobe — POSIX 命名内存对象验收（WP8）。
//!
//! 语义来源：POSIX.1-2017 `shm_open()` / `shm_unlink()` / `mmap(MAP_SHARED)`。
//!   1) `shm_open(O_CREAT|O_RDWR)` 得到可用 fd；`O_CREAT|O_EXCL` 再来一次是 EEXIST；
//!   2) `ftruncate` 后 `fstat` 的长度正确；
//!   3) `mmap(MAP_SHARED)` 后写入的内容跨 `fork` 可见（真共享，不是拷贝）；
//!   4) `shm_unlink` 之后：新 `shm_open`（不带 O_CREAT）得 ENOENT，
//!      但**已有 fd 与已有映射继续有效**（正确 unlink-open 语义）；
//!   5) `munmap` / `close` 正常回收。

use std::sync::atomic::{AtomicBool, Ordering};

static FAILED: AtomicBool = AtomicBool::new(false);

fn check(name: &str, ok: bool) {
    println!("shmopenprobe: {} {}", if ok { "ok  " } else { "FAIL" }, name);
    if !ok {
        FAILED.store(true, Ordering::SeqCst);
    }
}

const NAME: &[u8] = b"/forma-shmprobe\0";
const SIZE: usize = 64 * 1024;

fn name_ptr() -> *const libc::c_char {
    NAME.as_ptr() as *const libc::c_char
}

fn main() {
    println!("shmopenprobe: start");
    unsafe {
        // 清理上一次残留（失败无所谓）。
        libc::shm_unlink(name_ptr());

        // 1) 创建。
        let fd = libc::shm_open(
            name_ptr(),
            libc::O_CREAT | libc::O_RDWR,
            0o600,
        );
        check("shm_open(O_CREAT|O_RDWR)", fd >= 0);
        if fd < 0 {
            println!("shmopenprobe: FAIL");
            std::process::exit(1);
        }

        // 独占创建必须 EEXIST。
        let dup = libc::shm_open(
            name_ptr(),
            libc::O_CREAT | libc::O_EXCL | libc::O_RDWR,
            0o600,
        );
        let dup_errno = *libc::__errno_location();
        check("O_EXCL on existing -> EEXIST", dup < 0 && dup_errno == libc::EEXIST);

        // 2) 定长 + fstat。
        let r = libc::ftruncate(fd, SIZE as libc::off_t);
        check("ftruncate", r == 0);
        let mut st: libc::stat = core::mem::zeroed();
        let r = libc::fstat(fd, &mut st);
        check(
            "fstat size matches ftruncate",
            r == 0 && st.st_size as usize == SIZE,
        );
        println!(
            "shmopenprobe:       st_size={} mode={:#o}",
            st.st_size, st.st_mode
        );

        // 3) mmap(MAP_SHARED) + 写模式。
        let p = libc::mmap(
            core::ptr::null_mut(),
            SIZE,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED,
            fd,
            0,
        );
        let mapped = p as isize > 0 && p as isize != -1;
        check("mmap(MAP_SHARED)", mapped);
        if !mapped {
            println!("shmopenprobe: FAIL");
            std::process::exit(1);
        }
        let magic = 0x5150_5348_4d31_0001u64;
        core::ptr::write_volatile(p as *mut u64, magic);

        // fork 后子进程必须看到同一份内存。
        let pid = libc::fork();
        if pid == 0 {
            let seen = core::ptr::read_volatile(p as *const u64);
            // 子进程再写一个值，让父进程验证反向可见性。
            core::ptr::write_volatile((p as *mut u64).add(1), 0xfeed_face_dead_beef);
            libc::_exit(if seen == magic { 0 } else { 1 });
        }
        let mut status: libc::c_int = -1;
        libc::waitpid(pid, &mut status, 0);
        let child_ok = (status >> 8) == 0;
        check("fork child sees shared data", child_ok);
        let back = core::ptr::read_volatile((p as *const u64).add(1));
        check(
            "parent sees child write (true sharing)",
            back == 0xfeed_face_dead_beef,
        );

        // 4) unlink 之后：名字消失，但 fd/映射继续有效。
        let r = libc::shm_unlink(name_ptr());
        check("shm_unlink", r == 0);
        let again = libc::shm_open(name_ptr(), libc::O_RDWR, 0o600);
        let again_errno = *libc::__errno_location();
        check(
            "open after unlink -> ENOENT",
            again < 0 && again_errno == libc::ENOENT,
        );
        let still = core::ptr::read_volatile(p as *const u64);
        check("mapping still valid after unlink", still == magic);
        // fd 仍有效：fstat 仍能读到对象长度。（映射期间不允许 resize，
        // 这是有意的：增长已映射区域会破坏映射语义，返回 EBUSY。）
        let mut st2: libc::stat = core::mem::zeroed();
        let fr = libc::fstat(fd, &mut st2);
        check(
            "fd still valid after unlink",
            fr == 0 && st2.st_size as usize == SIZE,
        );

        // 5) 回收。
        let r = libc::munmap(p, SIZE);
        check("munmap", r == 0);
        check("close", libc::close(fd) == 0);
    }

    if FAILED.load(Ordering::SeqCst) {
        println!("shmopenprobe: FAIL");
        std::process::exit(1);
    }
    println!("shmopenprobe: ALL GREEN");
}
