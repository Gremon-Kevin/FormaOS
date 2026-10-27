#![feature(restricted_std)]

//! fdraceprobe：同一 fd 上并发写的 POSIX 文件位置语义。
//!
//! 语义来源：POSIX.1-2017 `write()`——每次 write 都从当前文件位置开始并把
//! 位置推进 `n`；同一打开文件描述被多个线程共享时，两次 write 不得重叠。
//!
//! 旧内核实现在 `vfs::write` 里做「snapshot offset → 直接写 → store 新 offset」，
//! 两个线程会拿到同一个起点，后写覆盖先写；后完成的那个还会把 offset 改小。
//! 现在的实现先 `fetch_add` 预留区间、短写再归还，所以：
//!
//!   1) 两个线程各写 1 MiB → 文件大小恰好 2 MiB（没丢预留）；
//!   2) 每个 4 KiB 块内容必须**单一**（0xAA 或 0x55）——没有任何一块被
//!      两个线程各写一半（无重叠）；
//!   3) 两种图案各 256 块（各写满 1 MiB）。
//!
//! 若第 2 或第 3 条不成立，说明并发写重叠/丢写。

use std::sync::atomic::{AtomicI32, Ordering};

const CHUNK: usize = 4096;
const PER_THREAD: usize = 1024 * 1024;
const TOTAL: usize = PER_THREAD * 2;

fn errno() -> i32 {
    std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
}

fn fail(msg: &str) -> ! {
    println!("fdraceprobe: FAIL {}", msg);
    std::process::exit(1);
}

fn main() {
    println!("fdraceprobe: start");
    let path = b"/State/fdrace.dat\0";
    let fd = unsafe {
        libc::open(
            path.as_ptr() as *const libc::c_char,
            libc::O_RDWR | libc::O_CREAT | libc::O_TRUNC,
            0o644,
        )
    };
    if fd < 0 {
        let e = errno();
        println!("fdraceprobe: FAIL open errno={}", e);
        std::process::exit(1);
    }
    let fd = AtomicI32::new(fd);

    // 两个线程共享同一个打开文件描述（同一个 fd 号 → 同一个 vfd）。
    std::thread::scope(|s| {
        for t in 0..2u8 {
            let fd = &fd;
            s.spawn(move || {
                let f = fd.load(Ordering::Relaxed);
                let fill = if t == 0 { 0xAAu8 } else { 0x55u8 };
                let buf = [fill; CHUNK];
                let mut done = 0usize;
                while done < PER_THREAD {
                    let n = unsafe {
                        libc::write(f, buf.as_ptr() as *const libc::c_void, CHUNK)
                    };
                    if n <= 0 {
                        let e = errno();
                        println!("fdraceprobe: FAIL write errno={}", e);
                        std::process::exit(1);
                    }
                    done += n as usize;
                }
            });
        }
    });

    let f = fd.load(Ordering::Relaxed);
    // 落盘：关闭前内核会 flush 写后缓冲；这里先 fsync 再看大小。
    unsafe { libc::fsync(f) };
    let size = unsafe { libc::lseek(f, 0, libc::SEEK_END) };
    println!("fdraceprobe: size={}", size);
    if size != TOTAL as libc::off_t {
        fail("size != 2 MiB（并发写丢失或重叠）");
    }
    if unsafe { libc::lseek(f, 0, libc::SEEK_SET) } != 0 {
        fail("lseek(SEEK_SET) 失败");
    }

    let mut buf = vec![0u8; CHUNK];
    let mut n_aa = 0usize;
    let mut n_55 = 0usize;
    let mut off = 0usize;
    while off < TOTAL {
        let n = unsafe { libc::read(f, buf.as_mut_ptr() as *mut libc::c_void, CHUNK) };
        if n != CHUNK as isize {
            fail("短读：文件内容不完整");
        }
        let first = buf[0];
        if buf.iter().any(|&b| b != first) {
            fail("块内混有两种图案 → 两个线程写到了同一区间");
        }
        match first {
            0xAA => n_aa += 1,
            0x55 => n_55 += 1,
            _ => fail("出现了非预期字节"),
        }
        off += CHUNK;
    }
    println!("fdraceprobe: chunks aa={} 55={}", n_aa, n_55);
    let want = PER_THREAD / CHUNK;
    if n_aa != want || n_55 != want {
        fail("两种图案的块数不等于各自写入量");
    }

    unsafe {
        libc::close(f);
        libc::unlink(path.as_ptr() as *const libc::c_char);
    }
    println!("fdraceprobe: ALL GREEN");
}
