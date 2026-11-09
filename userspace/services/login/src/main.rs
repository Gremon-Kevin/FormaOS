#![feature(restricted_std)]

// 标准 Rust 程序：POSIX 面经 libc 共享库（libc.so），_start 由 build-std 内建 entry 提供。

use libc;
use std::io::Write;

fn setsid() -> i64 { unsafe { libc::setsid() as i64 } }
fn setuid(uid: u32) -> i64 { unsafe { libc::setuid(uid) as i64 } }
fn setgid(gid: u32) -> i64 { unsafe { libc::setgid(gid) as i64 } }
fn chown(path: &[u8], uid: u32, gid: u32) -> i64 {
    unsafe { libc::chown(path.as_ptr() as *const libc::c_char, uid, gid) as i64 }
}
fn chdir(path: &str) -> i64 { unsafe { libc::chdir(path.as_ptr() as *const libc::c_char) as i64 } }
fn setenv(key: &[u8], val: &[u8]) -> i64 { unsafe { libc::setenv(key.as_ptr() as *const libc::c_char, val.as_ptr() as *const libc::c_char, 1) as i64 } }
fn exit(code: i64) -> ! { unsafe { libc::exit(code as i32) } }
fn nsleep(ms: u64) { let req = libc::timespec { tv_sec: 0, tv_nsec: (ms * 1_000_000) as i64 }; let _ = unsafe { libc::nanosleep(&req, core::ptr::null_mut()) }; }
fn open(path: &[u8], flags: u32) -> i32 { unsafe { libc::open(path.as_ptr() as *const libc::c_char, flags as i32) } }
fn dup2(oldfd: u32, newfd: u32) -> i32 { unsafe { libc::dup2(oldfd as i32, newfd as i32) } }
fn close(fd: u32) -> i32 { unsafe { libc::close(fd as i32) } }
fn read(fd: u32, buf: &mut [u8]) -> i32 { unsafe { libc::read(fd as i32, buf.as_mut_ptr() as *mut libc::c_void, buf.len()) as i32 } }
fn ioctl(fd: u32, request: u64, arg: u64) -> i64 { unsafe { libc::ioctl(fd as i32, request as libc::c_ulong, arg as *mut libc::c_void) as i64 } }

const O_RDWR: u32 = 2;
const TCGETS: u64 = 0x5401;
const TCSETS: u64 = 0x5402;
const ECHO: u32 = 0x8;

/// 关/开控制台回显（termios lflag ECHO 位，内核 pty 权威状态；
/// tty 服务每键 TCGETS 同步，立即生效）。读密码时关闭。
fn set_echo(on: bool) {
    let mut raw = [0u8; 60];
    if ioctl(0, TCGETS, raw.as_mut_ptr() as u64) < 0 {
        return;
    }
    let mut lflag = u32::from_le_bytes(raw[12..16].try_into().unwrap());
    if on {
        lflag |= ECHO;
    } else {
        lflag &= !ECHO;
    }
    raw[12..16].copy_from_slice(&lflag.to_le_bytes());
    let _ = ioctl(0, TCSETS, raw.as_mut_ptr() as u64);
}

/// 防御性恢复 cooked 模式：sh 退出时如果没恢复 termios（历史 bug），
/// login 重启后仍会继承 raw。这里把 ICANON|ECHO|ISIG 一并置回。
fn set_cooked() {
    let mut raw = [0u8; 60];
    if ioctl(0, TCGETS, raw.as_mut_ptr() as u64) < 0 {
        return;
    }
    let mut lflag = u32::from_le_bytes(raw[12..16].try_into().unwrap());
    lflag |= 0x0001 | 0x0002 | 0x0008; // ISIG | ICANON | ECHO
    raw[12..16].copy_from_slice(&lflag.to_le_bytes());
    let _ = ioctl(0, TCSETS, raw.as_mut_ptr() as u64);
}

fn field<'a>(line: &'a str, index: usize) -> &'a str { line.split(':').nth(index).unwrap_or("") }

/// 认证命中的账号：uid/gid + passwd 行的 home/shell 字段（NUL 结尾 C 串）。
struct Account {
    uid: u32,
    gid: u32,
    home: [u8; 64],
    shell: [u8; 64],
}

fn authenticate(user: &str, pass: &str, file: &str) -> Option<Account> {
    file.lines().find_map(|line| {
        if field(line, 0) == user && verify_password(user, pass) {
            let mut acct = Account {
                uid: field(line, 2).parse().ok()?,
                gid: field(line, 3).parse().ok()?,
                home: [0; 64],
                shell: [0; 64],
            };
            let home = field(line, 5).as_bytes();
            let shell = field(line, 6).as_bytes();
            let hl = home.len().min(63);
            acct.home[..hl].copy_from_slice(&home[..hl]);
            let sl = shell.len().min(63);
            acct.shell[..sl].copy_from_slice(&shell[..sl]);
            Some(acct)
        } else { None }
    })
}

/// 口令验证：哈希存 /Config/accounts/shadow（$5$/$6$，sha-crypt 后端；
/// init 首启把 passwd 明文迁移成 shadow + 字段 2 改 "x"）。无 shadow 行、
/// 哈希不以 '$' 开头（锁定 "!" / "*" / 空）一律拒绝（fail-closed）。
const AUTH_DEBUG: bool = false; // 链路验证完毕；排查登录问题时临时置 true

fn verify_password(user: &str, pass: &str) -> bool {
    let shadow = match std::fs::read_to_string("/Config/accounts/shadow") {
        Ok(v) => v,
        Err(e) => {
            if AUTH_DEBUG { println!("login[dbg]: shadow read err={}", e); }
            return false; // shadow 文件缺失 = 全部拒绝
        }
    };
    let setting = match shadow.lines().find(|l| field(l, 0) == user).map(|l| field(l, 1)) {
        Some(h) if h.starts_with('$') => h.to_string(),
        Some(h) => {
            if AUTH_DEBUG { println!("login[dbg]: entry not $ (len {})", h.len()); }
            return false;
        }
        None => {
            if AUTH_DEBUG {
                let head: String = shadow.chars().take(60).collect();
                println!("login[dbg]: no entry; len={} head={:?}", shadow.len(), head);
            }
            return false;
        }
    };
    let cpass = match std::ffi::CString::new(pass) { Ok(v) => v, Err(_) => return false };
    let csalt = match std::ffi::CString::new(setting.as_str()) { Ok(v) => v, Err(_) => return false };
    let ret = unsafe { libc::crypt(cpass.as_ptr(), csalt.as_ptr()) };
    if ret.is_null() {
        if AUTH_DEBUG { println!("login[dbg]: crypt returned null"); }
        return false; // libsystem crypt(3)：不支持的方法返 NULL
    }
    let got = unsafe { std::ffi::CStr::from_ptr(ret) }.to_bytes();
    let ok = ct_eq(got, setting.as_bytes());
    if AUTH_DEBUG && !ok {
        println!("login[dbg]: mismatch (got len {}, stored len {})", got.len(), setting.len());
    }
    ok
}

/// 常量时间比较（长度不等直接 false；等长时逐字节异或累积）。
fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for i in 0..a.len() {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

/// 从 fd 读一整行（canonical 已由 tty 行规程交付，含 \n）。
/// 返回去除尾部 \r\n 的行。
fn read_line() -> String {
    let mut out = String::new();
    let mut ch = [0u8; 1];
    loop {
        let n = read(0, &mut ch);
        if n <= 0 {
            // 0/负 = 对端 EOF 或错误：登录会话终止。
            break;
        }
        let c = ch[0];
        if c == b'\n' || c == b'\r' { break; }
        out.push(c as char);
    }
    out
}

fn main() {
    // 作业控制：登录会话 = 新会话（会话首）。sh 继承本 sid，
    // tcsetpgrp 的"同会话"校验（fg/bg 前台切换）基于它。
    let _ = setsid();
    // 启动段临时进 RT 带:单核下本进程的启动(读 passwd/打开 pts/打印
    // 提示符)与 tty 的字体预热/接管、usbdrv/devmgr 启动重叠;CFS 下
    // 这段纯启动工作会被反复切走(实测 started→prompt ~8s)。提示符
    // 落屏后立刻降回 SCHED_OTHER,之后进入 read() 阻塞态,不受影响。
    let rt_param = libc::sched_param { sched_priority: 230 };
    let _ = unsafe { libc::sched_setscheduler(0, 1 /* SCHED_FIFO */, &rt_param) };
    let passwd = match std::fs::read_to_string("/Config/accounts/passwd") { Ok(v) => v, Err(_) => { println!("login: cannot open /Config/accounts/passwd"); exit(1); } };

    // ===== 控制台 pty 接入：open slave → dup2 到 0/1/2 =====
    // 路径来自 sysmgr 传参（argv[1]，service.conf 配置），缺省 /dev/pts/0。
    let mut pts_path = [0u8; 64];
    let mut pts_len = 0usize;
    if let Some(arg1) = std::env::args().nth(1) {
        let bytes = arg1.as_bytes();
        let n = bytes.len().min(63);
        pts_path[..n].copy_from_slice(&bytes[..n]);
        pts_len = n;
    }
    if pts_len == 0 {
        pts_path[..10].copy_from_slice(b"/dev/pts/0");
        pts_len = 10;
    }
    let pts = &pts_path[..pts_len];
    // tty 服务是动态加载程序，可能晚于本服务完成 console pty 分配；
    // open 失败时短等待重试（覆盖动态加载窗口），而非直接退出。
    let mut sfd = open(pts, O_RDWR);
    if sfd < 0 {
        for _ in 0..200 {
            nsleep(100);
            sfd = open(pts, O_RDWR);
            if sfd >= 0 {
                break;
            }
        }
    }
    if sfd < 0 {
        println!("login: cannot open {} err={}", {
            core::str::from_utf8(pts).unwrap_or("pts")
        }, sfd);
        exit(1);
    }
    // **必须**先把 sfd 挪到 ≥3 再 dup2/close。
    //
    // 现场（决定性取证）：卡死时 shell 的 fd0 是 `CapObject::Stdin` 而**不是**
    // console pty 的 slave —— 说明这次 fd 接管没生效，整个会话退化成"shell 与
    // tty 抢同一个内核 Stdin"，于是：pty 的 slave_refs 变 0、tty 看到
    // POLLIN|POLLHUP 空转（实测 405 syscall/s）、命令偶发回显一半/不执行。
    //
    // 成因就在下面这段：若 `open` 恰好返回 0/1/2（fd 表有空洞时可能），
    // `dup2(sfd, sfd)` 是 no-op，随后 `close(sfd)` 反而把那个标准 fd 关掉，
    // 之后再被内核的 Stdin/Stdout 占位——静默退化，没有任何报错。
    if sfd < 3 {
        let hi = unsafe { libc::fcntl(sfd as i32, libc::F_DUPFD, 3) };
        if hi >= 3 {
            let _ = close(sfd as u32);
            sfd = hi;
        }
    }
    for fd in 0..3u32 {
        if dup2(sfd as u32, fd) < 0 {
            println!("login: dup2(stdin/out/err) failed fd={}", fd);
            exit(1);
        }
    }
    let _ = close(sfd as u32);
    // 会话起始状态必须是 cooked：上一条会话（sh）可能把 pty 留在 raw。
    set_cooked();

    print!("FormaOS login: ");
    let _ = std::io::stdout().flush();
    // 启动段结束:降回普通调度类,进入交互阻塞读取。
    let normal = libc::sched_param { sched_priority: 128 };
    let _ = unsafe { libc::sched_setscheduler(0, 0 /* SCHED_OTHER */, &normal) };
    let user = read_line();
    print!("Password: ");
    let _ = std::io::stdout().flush();
    set_echo(false); // 密码不回显
    let pass = read_line();
    set_echo(true);  // 恢复回显（shell 阶段需要）
    if let Some(acct) = authenticate(&user, &pass, &passwd) {
        // 仍持 root：把登录 pts 划给该用户（DAC 下 shell 才能读写自己的
        // tty；属主表在内核 ServiceFs，chown 经 /dev 转发写入）。
        // root 登录跳过：/dev/pts/0 本来就是 root 属主，而这次 chown 会走
        // devmgr 的 service_fs 转发；devmgr 尚未就绪时可能阻塞，导致登录
        // 停在 Password 之后（实测偶发）。非 root 才需要真正划属主。
        if acct.uid != 0 {
            let _ = chown(&pts_path, acct.uid, acct.gid);
        }
        if setgid(acct.gid) < 0 || setuid(acct.uid) < 0 { println!("login: cannot switch identity"); exit(1); }
        let _ = unsafe { libc::chdir(acct.home.as_ptr() as *const libc::c_char) };
        setenv(b"PATH\0", b"/Apps/system/tests:/Apps/system/coreutils:/System/bin\0");
        setenv(b"HOME\0", &acct.home);
        let user_bytes = {
            let mut v = user.as_bytes().to_vec();
            v.push(0);
            v
        };
        setenv(b"USER\0", &user_bytes);
        setenv(b"LOGNAME\0", &user_bytes);
        setenv(b"SHELL\0", &acct.shell);
        println!("Welcome to FormaOS — logged in as {}", user);
        println!();
        let argv: [*const libc::c_char; 2] = [
            acct.shell.as_ptr() as *const libc::c_char,
            core::ptr::null(),
        ];
        let rc = unsafe {
            libc::execve(acct.shell.as_ptr() as *const libc::c_char, argv.as_ptr(), core::ptr::null())
        };
        if rc < 0 { println!("login: cannot start shell (errno={})", -rc); }
    } else { println!(); println!("Login incorrect"); }
    exit(1);
}
