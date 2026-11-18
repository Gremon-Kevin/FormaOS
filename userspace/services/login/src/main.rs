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

fn load_env_file(path: &[u8]) {
    let path = std::str::from_utf8(&path[..path.iter().position(|&b| b == 0).unwrap_or(path.len())]).ok();
    let Some(path) = path else { return; };
    let Ok(text) = std::fs::read_to_string(path) else { return; };
    for line in text.lines() {
        let line = line.strip_suffix('\r').unwrap_or(line);
        let trimmed = line.trim_start();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some(eq) = line.find('=') else { continue; };
        let key = line[..eq].trim();
        let value = &line[eq + 1..];
        if !valid_env_name(key) {
            continue;
        }
        let mut k = key.as_bytes().to_vec();
        k.push(0);
        let mut v = value.as_bytes().to_vec();
        v.push(0);
        let _ = setenv(&k, &v);
    }
}

/// 读取 `/Home/<user>/.config/environment.conf`，仅接受属主正确、不可被
/// group/other 写的普通文件；身份类变量不允许被用户文件覆盖。
fn load_user_environment(home: &[u8], uid: u32) {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let end = home.iter().position(|&b| b == 0).unwrap_or(home.len());
    let Ok(home) = std::str::from_utf8(&home[..end]) else { return; };
    let path = format!("{}/.config/environment.conf", home.trim_end_matches('/'));
    let Ok(meta) = std::fs::symlink_metadata(&path) else { return; };
    if !meta.file_type().is_file()
        || meta.uid() != uid
        || meta.permissions().mode() & 0o022 != 0
    {
        return;
    }
    let Ok(text) = std::fs::read_to_string(&path) else { return; };
    for line in text.lines() {
        let line = line.strip_suffix('\r').unwrap_or(line);
        let trimmed = line.trim_start();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some(eq) = line.find('=') else { continue; };
        let key = line[..eq].trim();
        let value = &line[eq + 1..];
        if !valid_env_name(key) || matches!(key, "HOME" | "USER" | "LOGNAME" | "SHELL" | "UID" | "EUID" | "GID") {
            continue;
        }
        let mut k = key.as_bytes().to_vec();
        k.push(0);
        let mut v = value.as_bytes().to_vec();
        v.push(0);
        let _ = setenv(&k, &v);
    }
}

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
        // sysmgr 以空 envp exec login，不能指望继承 init 的环境；直接读系统
        // environment.conf，让系统变量修改对新登录生效。
        load_env_file(b"/Config/system/environment.conf\0");
        if std::env::var_os("PATH").is_none() {
            setenv(b"PATH\0", b"/Apps/system/tests:/Apps/system/coreutils:/Apps/system/shadow:/Apps/system/tools:/Apps/system/config:/Apps/system/service:/System/bin\0");
        }
        if std::env::var_os("TERM").is_none() {
            setenv(b"TERM\0", b"xterm-256color\0");
        }
        if std::env::var_os("TERMINFO").is_none() {
            setenv(b"TERMINFO\0", b"/System/share/terminfo\0");
        }
        setenv(b"HOME\0", &acct.home);
        let user_bytes = {
            let mut v = user.as_bytes().to_vec();
            v.push(0);
            v
        };
        setenv(b"USER\0", &user_bytes);
        setenv(b"LOGNAME\0", &user_bytes);
        setenv(b"SHELL\0", &acct.shell);
        load_user_environment(&acct.home, acct.uid);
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
