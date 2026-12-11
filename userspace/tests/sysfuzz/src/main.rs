// sysfuzz — 随机参数系统调用健壮性探针。
//
// 目标不是接口语义，而是内核的参数校验路径：随机 fd、路径、长度、时钟 id、
// 空指针。子进程可以因 EFAULT/SIGSEGV 被杀死，父进程必须仍然存活；内核
// panic 会让整个 QEMU 退出，测试失败。

use std::ffi::CString;

fn xorshift(state: &mut u64) -> u64 {
    let mut x = *state;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    *state = x;
    x
}

fn run_child(seed: u64) -> ! {
    let mut s = seed | 1;
    let paths = [
        "",
        "/",
        "/no/such/path",
        "/State/temp/../../../../etc/passwd",
        "/Apps/system/tests/hello",
        "/dev/null",
        "relative",
    ];
    let mut buf = [0u8; 4096];
    let mut st: libc::stat = unsafe { core::mem::zeroed() };
    let mut ts: libc::timespec = unsafe { core::mem::zeroed() };
    for _ in 0..800 {
        let r = xorshift(&mut s);
        let idx = (r as usize) % paths.len();
        let p = CString::new(paths[idx]).unwrap();
        match (r >> 8) % 12 {
            0 => {
                unsafe { libc::stat(p.as_ptr(), &mut st) };
            }
            1 => {
                unsafe { libc::lstat(p.as_ptr(), &mut st) };
            }
            2 => {
                unsafe { libc::access(p.as_ptr(), (r >> 16) as libc::c_int) };
            }
            3 => {
                unsafe { libc::open(p.as_ptr(), libc::O_RDONLY) };
            }
            4 => {
                unsafe {
                    libc::read(-1, buf.as_mut_ptr() as *mut libc::c_void, (r >> 20) as usize)
                };
            }
            5 => {
                unsafe {
                    libc::write(-1, buf.as_ptr() as *const libc::c_void, (r >> 20) as usize)
                };
            }
            6 => {
                unsafe { libc::fstat(-1, &mut st) };
            }
            7 => {
                unsafe {
                    libc::getdents64(-1, buf.as_mut_ptr() as *mut libc::dirent64, (r >> 20) as usize)
                };
            }
            8 => {
                unsafe { libc::clock_gettime((r >> 16) as libc::c_int, &mut ts) };
            }
            9 => {
                unsafe { libc::nanosleep(core::ptr::null(), core::ptr::null_mut()) };
            }
            10 => {
                unsafe { libc::poll(core::ptr::null_mut(), 0, 0) };
            }
            _ => {
                let len = (r >> 16) as usize & 0xffff;
                let p = unsafe {
                    libc::mmap(
                        core::ptr::null_mut(),
                        len,
                        libc::PROT_READ | libc::PROT_WRITE,
                        libc::MAP_PRIVATE | 0x20,
                        -1,
                        0,
                    )
                };
                if p != libc::MAP_FAILED {
                    unsafe { libc::munmap(p, len) };
                }
            }
        }
    }
    std::process::exit(0);
}

fn main() {
    let pid = unsafe { libc::fork() };
    if pid < 0 {
        println!("FAIL: fork failed");
        std::process::exit(1);
    }
    if pid == 0 {
        run_child(0x1234_5678_9abc_def1);
    }
    let mut status: libc::c_int = 0;
    let r = unsafe { libc::waitpid(pid, &mut status, 0) };
    if r != pid {
        println!("FAIL: waitpid failed");
        std::process::exit(1);
    }
    // 子进程被信号杀死是允许的（随机参数触发 EFAULT/SIGSEGV）；只要内核
    // 还活着、父进程还能打印，就说明没有 panic/三重错误。
    println!("sysfuzz: ALL GREEN");
}
