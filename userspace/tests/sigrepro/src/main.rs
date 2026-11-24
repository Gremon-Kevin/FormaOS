// sigrepro — sudo-rs SIGCHLD→SignalStream 模式的最小复现。
// SA_SIGINFO handler 把内核写的 128B siginfo 转发到 socketpair 流;
// fork+子退出;parent poll+waitpid。50 轮循环放大竞态。
use std::sync::atomic::{AtomicI32, AtomicUsize, Ordering};

const SIGCHLD: i32 = 17;
const SA_SIGINFO: i32 = 4; // Linux/glibc 值

static TX_FD: AtomicI32 = AtomicI32::new(-1);
static SENT: AtomicUsize = AtomicUsize::new(0);

unsafe extern "C" fn handler(sig: i32, info: *const libc::siginfo_t, _ctx: *const libc::c_void) {
    libc::write(2, b"[sr] handler enter
" as *const u8 as *const libc::c_void, 17);
    let bytes = std::slice::from_raw_parts(info as *const u8, 128);
    let tx = TX_FD.load(Ordering::Relaxed);
    let n = libc::write(tx, bytes.as_ptr() as *const libc::c_void, 128);
    libc::write(2, b"[sr] handler wrote
" as *const u8 as *const libc::c_void, 18);
    if n == 128 {
        SENT.fetch_add(1, Ordering::Relaxed);
    }
}

fn main() {
    let mut sv = [0i32; 2];
    let r = unsafe { libc::socketpair(libc::AF_UNIX, libc::SOCK_STREAM | libc::SOCK_CLOEXEC, 0, sv.as_mut_ptr()) };
    if r != 0 { println!("sigrepro: socketpair failed"); return; }
    let (rx, tx) = (sv[0], sv[1]);
    TX_FD.store(tx, Ordering::Relaxed);

    unsafe {
        let mut act: libc::sigaction = std::mem::zeroed();
        act.sa_sigaction = handler as usize;
        act.sa_flags = SA_SIGINFO;
        if libc::sigaction(SIGCHLD, &act, std::ptr::null_mut()) != 0 {
            println!("sigrepro: sigaction failed");
            return;
        }
    }

    let mut ok = 0usize;
    for round in 0..50u32 {
        let pid = unsafe { libc::fork() };
        if pid < 0 {
            let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
            println!("sigrepro: round {} fork failed errno={} sent={} FAIL", round, errno, SENT.load(Ordering::Relaxed));
            return;
        }
        if pid == 0 {
            unsafe { libc::_exit(0) };
        }
        let mut fds = [libc::pollfd { fd: rx, events: libc::POLLIN, revents: 0 }];
        let t0 = std::time::Instant::now();
        // 信号在 poll 期间到达时 poll 返回 EINTR 是**正确**语义（handler 已经
        // 把 siginfo 写进 socketpair）——真实调用方（sudo-rs）同样在这里重试。
        // 旧断言把 EINTR 当失败，属测试自身过严。
        let pr = loop {
            let p = unsafe { libc::poll(fds.as_mut_ptr(), 1, 5000) };
            if p < 0 {
                let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
                if errno == 4 && t0.elapsed().as_millis() < 5000 {
                    continue;
                }
            }
            break p;
        };
        let dt = t0.elapsed().as_millis();
        if pr <= 0 {
            let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
            println!(
                "sigrepro: round {} poll={} errno={} dt={}ms sent={} FAIL",
                round,
                pr,
                errno,
                dt,
                SENT.load(Ordering::Relaxed)
            );
            return;
        }
        let mut info = [0u8; 128];
        let n = unsafe { libc::read(rx, info.as_mut_ptr() as *mut libc::c_void, 128) };
        if n != 128 {
            println!("sigrepro: round {} read={} FAIL", round, n);
            return;
        }
        let mut st = 0i32;
        let wp = unsafe { libc::waitpid(pid, &mut st, 0) };
        if wp != pid {
            println!("sigrepro: round {} waitpid={} FAIL", round, wp);
            return;
        }
        ok += 1;
    }
    println!("sigrepro: {} rounds ok, sent={}", ok, SENT.load(Ordering::Relaxed));
    println!("sigrepro done");
}
