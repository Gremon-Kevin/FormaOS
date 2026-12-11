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
fn valid_env_name(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}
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

fn field<'a>(line: &'a str, index: usize) -> &'a str { line.split(':').nth(index).unwrap_or("") }

/// passwd 字段是 NUL 结尾的定长缓冲（内核 ABI 友好），转回 String 交给
/// libconfig 的共享装配函数。
fn cstr_to_string(buf: &[u8]) -> String {
    let end = buf.iter().position(|b| *b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).into_owned()
}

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

/// 口令验证：**实现只有一份**，在 `libconfig::auth`（shadow 解析 +
/// sha-crypt 比较 + 常量时间比对）。登录与锁屏共用，避免两边口径漂移。
fn verify_password(user: &str, pass: &str) -> bool {
    libconfig::auth::verify_password(user, pass)
}

/// 常量时间比较（长度不等直接 false；等长时逐字节异或累积）。
fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    libconfig::auth::ct_eq(a, b)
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
    if !libservice::require("login") {
        std::process::exit(1);
    }
    // 作业控制：登录会话 = 新会话（会话首）。sh 继承本 sid，
    // tcsetpgrp 的"同会话"校验（fg/bg 前台切换）基于它。
    let _ = setsid();
    // 启动段不再由本进程抬升调度策略：优先级/实时带是系统（内核调度器）
    // 的职责，用户态服务不该自己改调度类。内核侧已有 FIFO 2 s 占用上限与
    // 唤醒优先级提升，启动延迟由调度器统一处理（0005 §12.93）。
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

    // fd 接管自检（0005 §12.75）：**必须**确认 0/1/2 已经是 console pty
    // slave。历史现场：某次 dup2 没生效，sh 的 fd0 变成内核 `Stdin`，
    // 于是它与 tty 抢 uartchan、pty 里的命令永远读不到——表现正是
    // "提示符打出后再也不响应、stuck dump 里 `block_nr=3 (read)`
    // `kind=0 inw=0` 永不返回"。这里显式报出来，别再静默退化。
    if unsafe { libc::isatty(0) } == 0 {
        println!("login: fd0 is not a tty after dup2 (session would be deaf)");
        exit(1);
    }
    // 更严格的判定：`isatty` 对内核 `Stdin`（控制台）也返回真，区分不了
    // "拿到的其实是 Stdin"。`TCGETS` 只有 pty slave 侧能成功。
    {
        let mut probe = [0u8; 60];
        if ioctl(0, TCGETS, probe.as_mut_ptr() as u64) < 0 {
            println!("login: fd0 is not the console pty (TCGETS failed)");
            exit(1);
        }
    }

    print!("FormaOS login: ");
    let _ = std::io::stdout().flush();
    let user = read_line();
    print!("Password: ");
    let _ = std::io::stdout().flush();
    set_echo(false); // 密码不回显
    let pass = read_line();
    set_echo(true);  // 恢复回显（shell 阶段需要）
    if let Some(acct) = authenticate(&user, &pass, &passwd) {
        // 仍持 root：把登录 pts 划给该用户（DAC 下 shell 才能读写自己的
        // tty；属主表在内核 ServiceFs，chown 经 /dev 转发写入）。
        let _ = chown(&pts_path, acct.uid, acct.gid);
        if setgid(acct.gid) < 0 || setuid(acct.uid) < 0 { println!("login: cannot switch identity"); exit(1); }
        let _ = unsafe { libc::chdir(acct.home.as_ptr() as *const libc::c_char) };
        // sysmgr 以空 envp exec login，不能指望继承 init 的环境。环境装配
        // 统一走 libconfig::apply_login_env —— 与图形终端里的 shell 同一份
        // 实现，避免"控制台能跑的 echo 在 terminal 里找不到"。
        let acct_cfg = libconfig::Account {
            uid: acct.uid,
            gid: acct.gid,
            home: cstr_to_string(&acct.home),
            shell: cstr_to_string(&acct.shell),
        };
        let _applied = libconfig::apply_login_env(&user, &acct_cfg);
        // 上次登录由**登录层**打印（login 之于控制台 = session.rs 之于 pty），
        // 终端模拟器不参与这件事。
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        if let Some(line) = libconfig::wtmp_last_login(&user, "console", now) {
            println!("{line}");
        }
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
