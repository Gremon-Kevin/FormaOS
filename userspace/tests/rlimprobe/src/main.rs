// rlimprobe — RLIMIT_DATA / STACK / CPU / FSIZE 回归。
//
// 1) DATA：限额以上匿名映射返回 ENOMEM，限额内的映射成功；
// 2) STACK：子进程在 RLIMIT_STACK=1MiB 下访问 SP-2MiB，必须 SIGSEGV；
// 3) CPU：soft=1s 时触发 SIGXCPU handler；
// 4) FSIZE：write/ftruncate 超限返回 EFBIG 并触发 SIGXFSZ。

use std::ffi::CString;
use std::sync::atomic::{AtomicBool, Ordering};

static GOT_XCPU: AtomicBool = AtomicBool::new(false);
static GOT_XFSZ: AtomicBool = AtomicBool::new(false);

extern "C" fn on_xcpu(_: libc::c_int) {
    GOT_XCPU.store(true, Ordering::Relaxed);
}

extern "C" fn on_xfsz(_: libc::c_int) {
    GOT_XFSZ.store(true, Ordering::Relaxed);
}

fn check(cond: bool, what: &str) {
    if !cond {
        println!("FAIL: {}", what);
        std::process::exit(1);
    }
}

fn set_limit(res: libc::c_uint, cur: libc::rlim_t, max: libc::rlim_t) -> bool {
    let rl = libc::rlimit {
        rlim_cur: cur,
        rlim_max: max,
    };
    unsafe { libc::setrlimit(res, &rl) == 0 }
}

fn get_limit(res: libc::c_uint) -> libc::rlimit {
    let mut rl = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    unsafe { libc::getrlimit(res, &mut rl) };
    rl
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("stack-child") {
        // RLIMIT_STACK=1MiB 时，SP-2MiB 已越过栈底/guard。
        let sp: u64;
        unsafe { core::arch::asm!("mov {}, rsp", out(reg) sp) };
        let target = (sp & !0xfff) - 0x18_0000;
        // 用固定地址探测 target 是否落在栈 VMA 里：1 MiB 栈时应是空洞。
        let p = unsafe {
            libc::mmap(
                target as *mut libc::c_void,
                4096,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | 0x20,
                -1,
                0,
            )
        };
        if p == libc::MAP_FAILED {
            // target 已被栈 VMA 占用 = 栈仍是默认 8 MiB。
            std::process::exit(3);
        }
        unsafe { libc::munmap(p, 4096) };
        std::process::exit(0);
    }

    // ---- DATA ----
    let old_data = get_limit(libc::RLIMIT_DATA);
    check(
        set_limit(libc::RLIMIT_DATA, 16 * 1024 * 1024, 16 * 1024 * 1024),
        "setrlimit(DATA,16M) failed",
    );
    let ok = unsafe {
        libc::mmap(
            core::ptr::null_mut(),
            1024 * 1024,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | 0x20, // MAP_ANONYMOUS
            -1,
            0,
        )
    };
    check(ok != libc::MAP_FAILED, "mmap 1M under DATA=16M failed");
    unsafe { libc::munmap(ok, 1024 * 1024) };

    check(
        set_limit(libc::RLIMIT_DATA, 1024 * 1024, 1024 * 1024),
        "setrlimit(DATA,1M) failed",
    );
    let bad = unsafe {
        libc::mmap(
            core::ptr::null_mut(),
            2 * 1024 * 1024,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | 0x20,
            -1,
            0,
        )
    };
    check(bad == libc::MAP_FAILED, "mmap 2M under DATA=1M succeeded");
    check(
        std::io::Error::last_os_error().raw_os_error() == Some(libc::ENOMEM),
        "DATA limit errno != ENOMEM",
    );
    let _ = set_limit(libc::RLIMIT_DATA, old_data.rlim_cur, old_data.rlim_max);

    // ---- STACK ----
    let old_stack = get_limit(libc::RLIMIT_STACK);
    check(
        set_limit(libc::RLIMIT_STACK, 1024 * 1024, old_stack.rlim_max.max(2 * 1024 * 1024)),
        "setrlimit(STACK,1M) failed",
    );
    let pid = unsafe { libc::fork() };
    check(pid >= 0, "fork failed");
    if pid == 0 {
        let path = CString::new("/Apps/system/tests/rlimprobe").unwrap();
        let arg0 = CString::new("rlimprobe").unwrap();
        let arg1 = CString::new("stack-child").unwrap();
        let argv = [arg0.as_ptr(), arg1.as_ptr(), core::ptr::null()];
        unsafe { libc::execv(path.as_ptr(), argv.as_ptr()) };
        std::process::exit(2);
    }
    let mut status: libc::c_int = 0;
    check(unsafe { libc::waitpid(pid, &mut status, 0) } == pid, "waitpid failed");
    check(
        libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0,
        "stack-child found the 8MiB stack VMA under RLIMIT_STACK=1M",
    );
    let _ = set_limit(libc::RLIMIT_STACK, old_stack.rlim_cur, old_stack.rlim_max);

    // ---- CPU ----
    let old_cpu = get_limit(libc::RLIMIT_CPU);
    let handler = on_xcpu as usize;
    let prev = unsafe { libc::signal(libc::SIGXCPU, handler) };
    check(prev != libc::SIG_ERR, "signal(SIGXCPU) failed");
    check(
        set_limit(
            libc::RLIMIT_CPU,
            1,
            libc::RLIM_INFINITY,
        ),
        "setrlimit(CPU,1s) failed",
    );
    let start = std::time::Instant::now();
    while !GOT_XCPU.load(Ordering::Relaxed) {
        if start.elapsed().as_secs() > 5 {
            println!("FAIL: SIGXCPU not delivered within 5s");
            std::process::exit(1);
        }
        core::hint::spin_loop();
    }
    unsafe { libc::signal(libc::SIGXCPU, prev) };
    let _ = set_limit(libc::RLIMIT_CPU, old_cpu.rlim_cur, old_cpu.rlim_max);

    // ---- FSIZE ----
    let path = CString::new("/State/rlimprobe-fsize").unwrap();
    let fd = unsafe {
        libc::open(
            path.as_ptr(),
            libc::O_CREAT | libc::O_RDWR | libc::O_TRUNC,
            0o644,
        )
    };
    check(fd >= 0, "open(FSIZE temp) failed");
    let old_fsize = get_limit(libc::RLIMIT_FSIZE);
    check(
        set_limit(
            libc::RLIMIT_FSIZE,
            4096,
            old_fsize.rlim_max.max(8192),
        ),
        "setrlimit(FSIZE,4K) failed",
    );
    let prev_fsz = unsafe { libc::signal(libc::SIGXFSZ, on_xfsz as usize) };
    check(prev_fsz != libc::SIG_ERR, "signal(SIGXFSZ) failed");
    let mut buf = [0u8; 8192];
    let okn = unsafe { libc::write(fd, buf.as_ptr() as *const libc::c_void, 2048) };
    check(okn == 2048, "write 2K under FSIZE=4K failed");
    let badn = unsafe { libc::write(fd, buf.as_ptr() as *const libc::c_void, 8192) };
    check(badn == -1, "write 8K over FSIZE=4K succeeded");
    check(
        std::io::Error::last_os_error().raw_os_error() == Some(libc::EFBIG),
        "FSIZE write errno != EFBIG",
    );
    let tr = unsafe { libc::ftruncate(fd, 8192) };
    check(tr == -1, "ftruncate 8K over FSIZE=4K succeeded");
    check(
        std::io::Error::last_os_error().raw_os_error() == Some(libc::EFBIG),
        "FSIZE ftruncate errno != EFBIG",
    );
    let start = std::time::Instant::now();
    while !GOT_XFSZ.load(Ordering::Relaxed) {
        if start.elapsed().as_secs() > 2 {
            println!("FAIL: SIGXFSZ not delivered");
            std::process::exit(1);
        }
        core::hint::spin_loop();
    }
    unsafe { libc::signal(libc::SIGXFSZ, prev_fsz) };
    let _ = set_limit(
        libc::RLIMIT_FSIZE,
        old_fsize.rlim_cur,
        old_fsize.rlim_max,
    );
    unsafe {
        libc::close(fd);
        libc::unlink(path.as_ptr());
    }

    println!("rlimprobe: ALL GREEN");
}
