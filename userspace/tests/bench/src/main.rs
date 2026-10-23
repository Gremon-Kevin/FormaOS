//! 运行速度基准（不是启动速度）。
//!
//! 输出形如
//! `bench cpu=<ms> syscall=<ms> w4k=<ms> w1m=<ms> read=<ms>`，
//! 便于跨构建直接对比（数值越小越快）。
//!
//! 设计要点：每段都用黑盒累加避免被优化掉；迭代数固定，不依赖外部负载。
//! `w4k` 与 `w1m` 写的是同样 1 MiB，区别只在系统调用次数：
//!   w4k = 256 次 write(4 KiB)  → 每个调用一次文件系统事务
//!   w1m =   1 次 write(1 MiB)  → 内核按 64 KiB 批量，共 16 次事务
//! 两者之比直接说明开销是"每事务"还是"每块"。

use std::time::Instant;

fn write_file(path: &[u8], chunk: usize, total: usize) -> u128 {
    let t = Instant::now();
    let fd = unsafe {
        libc::open(
            path.as_ptr() as *const libc::c_char,
            libc::O_CREAT | libc::O_TRUNC | libc::O_WRONLY,
            0o644,
        )
    };
    if fd < 0 {
        return u128::MAX;
    }
    let buf = vec![0xA5u8; chunk];
    let mut off = 0usize;
    let mut ok = true;
    while off < total {
        let n = unsafe { libc::write(fd, buf.as_ptr() as *const libc::c_void, buf.len()) };
        if n <= 0 {
            ok = false;
            break;
        }
        off += n as usize;
    }
    let ms = if ok { t.elapsed().as_millis() } else { u128::MAX };
    unsafe { libc::close(fd) };
    ms
}

fn main() {
    // ---- 1) 纯 CPU：整数 + 浮点混合，2_000_000 次 ----
    let t = Instant::now();
    let mut acc: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut f = 1.0f64;
    for i in 0..2_000_000u64 {
        acc = acc.wrapping_mul(6364136223846793005).wrapping_add(i);
        acc ^= acc >> 29;
        f = f * 1.0000001 + 0.5;
    }
    let cpu_ms = t.elapsed().as_millis();
    if acc == 0 && f == 0.0 {
        println!("impossible");
    }

    // ---- 2) 系统调用：getpid 200_000 次 ----
    let t = Instant::now();
    let mut s: i64 = 0;
    for _ in 0..200_000 {
        s = s.wrapping_add(unsafe { libc::getpid() } as i64);
    }
    let syscall_ms = t.elapsed().as_millis();
    if s == i64::MIN {
        println!("impossible");
    }

    // ---- 3) 写：256 次 4 KiB vs 1 次 1 MiB ----
    let w4k = write_file(b"/tmp/b4k.dat\0", 4096, 1024 * 1024);
    let w1m = write_file(b"/tmp/b1m.dat\0", 1024 * 1024, 1024 * 1024);

    // ---- 4) 读：同一个 1 MiB（分段 4 KiB）----
    let t = Instant::now();
    let path = b"/tmp/b1m.dat\0";
    let fd = unsafe { libc::open(path.as_ptr() as *const libc::c_char, libc::O_RDONLY, 0) };
    let read_ms;
    if fd < 0 {
        read_ms = u128::MAX;
    } else {
        let mut buf = [0u8; 4096];
        let mut total = 0usize;
        let mut ok = true;
        loop {
            let n = unsafe { libc::read(fd, buf.as_mut_ptr() as *mut libc::c_void, buf.len()) };
            if n < 0 {
                ok = false;
                break;
            }
            if n == 0 {
                break;
            }
            total += n as usize;
        }
        read_ms = if ok && total >= 1024 * 1024 {
            t.elapsed().as_millis()
        } else {
            u128::MAX
        };
        unsafe { libc::close(fd) };
    }
    unsafe {
        libc::unlink(b"/tmp/b1m.dat\0".as_ptr() as *const libc::c_char);
        libc::unlink(b"/tmp/b4k.dat\0".as_ptr() as *const libc::c_char);
    }

    println!(
        "bench cpu={} syscall={} w4k={} w1m={} read={}",
        cpu_ms, syscall_ms, w4k, w1m, read_ms
    );
}
