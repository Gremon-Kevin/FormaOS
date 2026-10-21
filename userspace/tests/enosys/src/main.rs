// enosys — libSystem ENOSYS 桩真实现化验收。
// 覆盖:mkfifo/mknod 数据路径(FIFO)、timer_create 族(SIGEV_NONE/SIGNAL)、
// recvmsg/sendmsg、sendfile、splice、nice/setpriority/getpriority、
// sched_getaffinity、pthread_cond_timedwait。
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};

static FAILED: AtomicBool = AtomicBool::new(false);
static SIGNAL_FIRED: AtomicBool = AtomicBool::new(false);

fn check(name: &str, ok: bool) {
    if ok {
        println!("[PASS] {}", name);
    } else {
        let e = unsafe { *libc::__errno_location() };
        println!("[FAIL] {} (errno={})", name, e);
        FAILED.store(true, Ordering::SeqCst);
    }
    let _ = std::io::stdout().flush();
}

extern "C" fn timer_handler(_: libc::c_int) {
    SIGNAL_FIRED.store(true, Ordering::SeqCst);
}

// timer_gettime 已收编 libc 声明层(2026-10-21),不再手抄 extern。

fn sockaddr_in(port: u16, ip: [u8; 4]) -> libc::sockaddr_in {
    libc::sockaddr_in {
        sin_family: 2,
        sin_port: port.to_be(),
        sin_addr: libc::in_addr { s_addr: u32::from_ne_bytes(ip) },
        sin_zero: [0; 8],
    }
}

unsafe fn test_fifo() {
    // FIFO 数据路径:mkfifo → 写端写入 → 读端读出 → 写端关闭 → 读端 EOF。
    let path = b"/Users/root/enosys_fifo\0";
    let _ = libc::unlink(path.as_ptr() as *const _);
    let r = libc::mkfifo(path.as_ptr() as *const _, 0o600);
    check("mkfifo == 0", r == 0);
    if r != 0 { return; }
    let w = libc::open(path.as_ptr() as *const _, libc::O_WRONLY);
    check("fifo open O_WRONLY >= 0", w >= 0);
    let rfd = libc::open(path.as_ptr() as *const _, libc::O_RDONLY);
    check("fifo open O_RDONLY >= 0", rfd >= 0);
    if w < 0 || rfd < 0 { return; }
    let msg = b"fifo hello";
    let n = libc::write(w, msg.as_ptr() as *const _, msg.len());
    check("fifo write == len", n == msg.len() as isize);
    let mut buf = [0u8; 64];
    let n = libc::read(rfd, buf.as_mut_ptr() as *mut _, 64);
    check("fifo read == len", n == msg.len() as isize);
    check("fifo 内容一致", &buf[..msg.len()] == msg);
    libc::close(w);
    // 全部写端关闭 → 读端 EOF(读 0)。
    let n = libc::read(rfd, buf.as_mut_ptr() as *mut _, 64);
    check("fifo EOF(写端关闭后 read==0)", n == 0);
    libc::close(rfd);
    // 设备号 mknod → ENODEV(无设备号命名空间)。
    let devpath = b"/Users/root/enosys_dev\0";
    let r = libc::mknod(devpath.as_ptr() as *const _, 0o020000 | 0o600, 0);
    check("mknod(S_IFCHR) → ENODEV", r == -1 && *libc::__errno_location() == libc::ENODEV);
    let _ = libc::unlink(devpath.as_ptr() as *const _);
    let _ = libc::unlink(path.as_ptr() as *const _);
}

unsafe fn test_timer_none() {
    // SIGEV_NONE:纯 timerfd 语义。
    let mut ev: libc::sigevent = std::mem::zeroed();
    ev.sigev_notify = libc::SIGEV_NONE;
    ev.sigev_signo = 0;
    let mut tid: libc::timer_t = 0;
    let r = libc::timer_create(libc::CLOCK_MONOTONIC, &mut ev, &mut tid);
    check("timer_create(SIGEV_NONE) == 0", r == 0);
    if r != 0 { return; }
    let new = libc::itimerspec {
        it_interval: libc::timespec { tv_sec: 0, tv_nsec: 0 },
        it_value: libc::timespec { tv_sec: 0, tv_nsec: 50_000_000 },
    };
    let r = libc::timer_settime(tid, 0, &new, std::ptr::null_mut());
    check("timer_settime == 0", r == 0);
    let mut cur: libc::itimerspec = std::mem::zeroed();
    let r = libc::timer_gettime(tid, &mut cur);
    check("timer_gettime == 0", r == 0);
    check("timer_gettime remaining <= 50ms",
          cur.it_value.tv_sec == 0 && cur.it_value.tv_nsec <= 50_000_000);
    std::thread::sleep(std::time::Duration::from_millis(150));
    let r = libc::timer_gettime(tid, &mut cur);
    check("timer 到期后 value==0", r == 0 && cur.it_value.tv_sec == 0 && cur.it_value.tv_nsec == 0);
    check("timer_delete == 0", libc::timer_delete(tid) == 0);
}

unsafe fn test_timer_signal() {
    let mut sa: libc::sigaction = std::mem::zeroed();
    sa.sa_sigaction = timer_handler as usize;
    sa.sa_flags = 0;
    let r = libc::sigaction(14 /* SIGALRM */, &sa, std::ptr::null_mut());
    check("sigaction(SIGALRM) == 0", r == 0);
    if r != 0 { return; }
    let mut ev: libc::sigevent = std::mem::zeroed();
    ev.sigev_notify = libc::SIGEV_SIGNAL;
    ev.sigev_signo = 14;
    let mut tid: libc::timer_t = 0;
    let r = libc::timer_create(libc::CLOCK_MONOTONIC, &mut ev, &mut tid);
    check("timer_create(SIGEV_SIGNAL) == 0", r == 0);
    if r != 0 { return; }
    let new = libc::itimerspec {
        it_interval: libc::timespec { tv_sec: 0, tv_nsec: 0 },
        it_value: libc::timespec { tv_sec: 0, tv_nsec: 50_000_000 },
    };
    let r = libc::timer_settime(tid, 0, &new, std::ptr::null_mut());
    check("timer_settime(SIGEV) == 0", r == 0);
    // 用 sched_yield 自旋等待(避开 nanosleep——信号×睡眠路径另有议题),
    // syscall 边界仍可触发 trap-exit 投递。
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(1500);
    while !SIGNAL_FIRED.load(Ordering::SeqCst) && std::time::Instant::now() < deadline {
        unsafe { libc::sched_yield(); }
    }
    check("SIGEV_SIGNAL 到期信号送达", SIGNAL_FIRED.load(Ordering::SeqCst));
    check("timer_delete(SIGEV) == 0", libc::timer_delete(tid) == 0);
}

unsafe fn test_msg() {
    let fd = libc::socket(2 /* AF_INET */, 2 /* DGRAM */, 0);
    check("socket >= 0", fd >= 0);
    if fd < 0 { return; }
    let sa = sockaddr_in(7771, [127, 0, 0, 1]);
    let r = libc::bind(fd, &sa as *const _ as *const libc::sockaddr, 16);
    check("bind == 0", r == 0);
    // 双 iovec 发送(经 gather scratch)。
    let part1 = b"msg:hello ";
    let part2 = b"world";
    let mut iov = [
        libc::iovec { iov_base: part1.as_ptr() as *mut _, iov_len: part1.len() },
        libc::iovec { iov_base: part2.as_ptr() as *mut _, iov_len: part2.len() },
    ];
    let dst = sockaddr_in(7771, [127, 0, 0, 1]);
    let mut msg: libc::msghdr = std::mem::zeroed();
    msg.msg_name = &dst as *const _ as *mut _;
    msg.msg_namelen = 16;
    msg.msg_iov = iov.as_mut_ptr();
    msg.msg_iovlen = 2;
    let n = libc::sendmsg(fd, &msg, 0);
    check("sendmsg(2 iovec) == 总长", n == (part1.len() + part2.len()) as isize);
    // 双 iovec 接收(经 scratch 分发)。
    let mut b1 = [0u8; 10];
    let mut b2 = [0u8; 16];
    let mut riov = [
        libc::iovec { iov_base: b1.as_mut_ptr() as *mut _, iov_len: b1.len() },
        libc::iovec { iov_base: b2.as_mut_ptr() as *mut _, iov_len: b2.len() },
    ];
    let mut src: libc::sockaddr_in = std::mem::zeroed();
    let mut rmsg: libc::msghdr = std::mem::zeroed();
    rmsg.msg_name = &mut src as *mut _ as *mut _;
    rmsg.msg_namelen = 16;
    rmsg.msg_iov = riov.as_mut_ptr();
    rmsg.msg_iovlen = 2;
    let n = libc::recvmsg(fd, &mut rmsg, 0);
    check("recvmsg(2 iovec) == 总长", n == (part1.len() + part2.len()) as isize);
    check("recvmsg 内容一致", &b1[..part1.len()] == part1 && &b2[..part2.len()] == part2);
    check("recvmsg 源端口回填", u16::from_be(src.sin_port) == 7771);
    libc::close(fd);
}

unsafe fn test_sendfile_splice() {
    let srcp = b"/Users/root/enosys_src\0";
    let dstp = b"/Users/root/enosys_dst\0";
    let _ = libc::unlink(srcp.as_ptr() as *const _);
    let _ = libc::unlink(dstp.as_ptr() as *const _);
    let payload: Vec<u8> = (0..20000u32).map(|i| (i % 251) as u8).collect();
    let f = libc::open(srcp.as_ptr() as *const _, libc::O_WRONLY | libc::O_CREAT, 0o600);
    check("open 源文件", f >= 0);
    // 内核单次 write 有 4096 分块上限(短写合法),循环写满。
    let mut w_total = 0usize;
    while w_total < payload.len() {
        let w = libc::write(f, payload.as_ptr().add(w_total) as *const _, payload.len() - w_total);
        if w <= 0 { break; }
        w_total += w as usize;
    }
    check("准备源文件", w_total == payload.len());
    libc::close(f);

    // sendfile:文件 → 文件。
    let src = libc::open(srcp.as_ptr() as *const _, libc::O_RDONLY);
    let dst = libc::open(dstp.as_ptr() as *const _, libc::O_WRONLY | libc::O_CREAT, 0o600);
    let n = libc::sendfile(dst, src, std::ptr::null_mut(), payload.len());
    check("sendfile == 总长", n == payload.len() as isize);
    // 2026-10-21 取证修正:回读不可用写 fd——read(O_WRONLY fd) 是 POSIX
    // 违例,vfs::read 访问检查拒之以 EACCES,sys_read 又把一切 Err 折叠成
    // EIO(故旧现场 errno=5 而非 13)。此检查自测试诞生(1df40c3)即红,
    // 与 sendfile/splice 实现无关。回读用独立 O_RDONLY fd。
    let mut got = vec![0u8; payload.len() + 16];
    libc::close(dst);
    let rd = libc::open(dstp.as_ptr() as *const _, libc::O_RDONLY);
    let n = libc::read(rd, got.as_mut_ptr() as *mut _, got.len());
    check("sendfile 内容一致", n == payload.len() as isize && got[..payload.len()] == payload[..]);
    libc::close(src);
    libc::close(rd);

    // splice:文件 → 文件(offset 非 NULL 语义)。
    let _ = libc::unlink(dstp.as_ptr() as *const _);
    let src = libc::open(srcp.as_ptr() as *const _, libc::O_RDONLY);
    let dst = libc::open(dstp.as_ptr() as *const _, libc::O_WRONLY | libc::O_CREAT, 0o600);
    let mut off_in: libc::off_t = 0;
    let n = libc::splice(src, &mut off_in as *mut _ as *mut _, dst, std::ptr::null_mut(), payload.len(), 0);
    check("splice == 总长", n == payload.len() as isize);
    // 同上:回读用独立 O_RDONLY fd,不在写 fd 上 read()。
    let mut got = vec![0u8; payload.len() + 16];
    libc::close(dst);
    let rd = libc::open(dstp.as_ptr() as *const _, libc::O_RDONLY);
    let n = libc::read(rd, got.as_mut_ptr() as *mut _, got.len());
    check("splice 内容一致", n == payload.len() as isize && got[..payload.len()] == payload[..]);
    libc::close(src);
    libc::close(rd);
    let _ = libc::unlink(srcp.as_ptr() as *const _);
    let _ = libc::unlink(dstp.as_ptr() as *const _);
}

unsafe fn test_priority() {
    let base = libc::getpriority(0 /* PRIO_PROCESS */, 0);
    check("getpriority 初次可读", base >= 0 || *libc::__errno_location() == 0);
    let r = libc::setpriority(0, 0, 8);
    check("setpriority(8) == 0", r == 0);
    let n = libc::getpriority(0, 0);
    check("getpriority 回读 == 8", n == 8);
    let r = libc::nice(3);
    check("nice(3) == 11", r == 11);
    let n = libc::getpriority(0, 0);
    check("getpriority == 11", n == 11);
    let r = libc::setpriority(0, 0, 0);
    check("setpriority(0) == 0", r == 0);
    let n = libc::getpriority(0, 0);
    check("getpriority == 0", n == 0);
}

unsafe fn test_affinity() {
    let mut mask: u64 = 0;
    let r = libc::sched_getaffinity(0, 8, &mut mask as *mut u64 as *mut _);
    check("sched_getaffinity > 0", r > 0);
    check("affinity 位图非零", mask != 0);
}

unsafe fn test_cond_timedwait() {
    let mut mtx: libc::pthread_mutex_t = std::mem::zeroed();
    let mut cond: libc::pthread_cond_t = std::mem::zeroed();
    libc::pthread_mutex_init(&mut mtx, std::ptr::null());
    libc::pthread_cond_init(&mut cond, std::ptr::null());
    libc::pthread_mutex_lock(&mut mtx);
    let mut deadline: libc::timespec = std::mem::zeroed();
    libc::clock_gettime(libc::CLOCK_REALTIME, &mut deadline);
    deadline.tv_nsec += 50_000_000;
    if deadline.tv_nsec >= 1_000_000_000 {
        deadline.tv_sec += 1;
        deadline.tv_nsec -= 1_000_000_000;
    }
    println!("[dbg] ct: pre mutex ops");
    let _ = std::io::stdout().flush();
    println!("[dbg] ct: pre clock read");
    let _ = std::io::stdout().flush();
    let mut pre = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    libc::clock_gettime(libc::CLOCK_REALTIME, &mut pre);
    println!("[dbg] ct: realtime ok {}s", pre.tv_sec);
    let _ = std::io::stdout().flush();
    println!("[dbg] ct: calling timedwait");
    let _ = std::io::stdout().flush();
    let t0 = std::time::Instant::now();
    let r = libc::pthread_cond_timedwait(&mut cond, &mut mtx, &deadline);
    println!("[dbg] ct: returned r={}", r);
    let _ = std::io::stdout().flush();
    let el = t0.elapsed();
    check("pthread_cond_timedwait → ETIMEDOUT", r == libc::ETIMEDOUT);
    check("超时耗时 ~50ms(非死等)", el < std::time::Duration::from_millis(900));
    libc::pthread_mutex_unlock(&mut mtx);
    libc::pthread_mutex_destroy(&mut mtx);
    libc::pthread_cond_destroy(&mut cond);
}

fn main() {
    println!("[enosys] starting");
    let _ = std::io::stdout().flush();
    unsafe {
        test_fifo();
        test_timer_none();
        test_timer_signal();
        test_msg();
        test_sendfile_splice();
        test_priority();
        test_affinity();
        test_cond_timedwait();
    }
    if FAILED.load(Ordering::SeqCst) {
        println!("enosys: FAIL");
        std::process::exit(1);
    }
    println!("enosys: all green");
}
