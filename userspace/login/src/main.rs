#![feature(restricted_std)]

// 标准 Rust 程序：POSIX 面经 libc 共享库（libc.so），_start 由 build-std 内建 entry 提供。

use libc;
use std::io::Write;

fn setsid() -> i64 { unsafe { libc::setsid() as i64 } }
fn setuid(uid: u32) -> i64 { unsafe { libc::setuid(uid) as i64 } }
fn setgid(gid: u32) -> i64 { unsafe { libc::setgid(gid) as i64 } }
fn chdir(path: &str) -> i64 { unsafe { libc::chdir(path.as_ptr() as *const libc::c_char) as i64 } }
fn setenv(key: &[u8], val: &[u8]) -> i64 { unsafe { libc::setenv(key.as_ptr() as *const libc::c_char, val.as_ptr() as *const libc::c_char, 1) as i64 } }
fn exec(path: &str) -> i64 {
    let argv: [*const libc::c_char; 2] = [path.as_ptr() as *const libc::c_char, core::ptr::null()];
    unsafe { libc::execve(path.as_ptr() as *const libc::c_char, argv.as_ptr(), core::ptr::null()) as i64 }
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
fn authenticate(user: &str, pass: &str, file: &str) -> Option<(u32, u32)> {
    file.lines().find_map(|line| {
        if field(line, 0) == user && field(line, 1) == pass {
            Some((field(line, 2).parse().ok()?, field(line, 3).parse().ok()?))
        } else { None }
    })
}

/// 从 fd 读一整行（canonical 已由 tty 行规程交付，含 \n）。
/// 返回去除尾部 \r\n 的行。
fn read_line() -> String {
    let mut out = String::new();
    let mut ch = [0u8; 1];
    loop {
        let n = read(0, &mut ch);
                if n <= 0 { break; }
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
    let passwd = match std::fs::read_to_string("/etc/passwd") { Ok(v) => v, Err(_) => { println!("login: cannot open /etc/passwd"); exit(1); } };

    // ===== 控制台 pty 接入：open slave → dup2 到 0/1/2 =====
    // 路径来自 sysmgr 传参（argv[1]，services.conf 配置），缺省 /dev/pts/0。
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
    let _ = dup2(sfd as u32, 0);
    let _ = dup2(sfd as u32, 1);
    let _ = dup2(sfd as u32, 2);
    let _ = close(sfd as u32);
    
    print!("FormaOS login: ");
    let _ = std::io::stdout().flush();
    let user = read_line();
    print!("Password: ");
    let _ = std::io::stdout().flush();
    set_echo(false); // 密码不回显
    let pass = read_line();
    set_echo(true);  // 恢复回显（shell 阶段需要）
    if let Some((uid, gid)) = authenticate(&user, &pass, &passwd) {
        if setgid(gid) < 0 || setuid(uid) < 0 { println!("login: cannot switch identity"); exit(1); }
        let home: &[u8] = if uid == 0 { b"/Users/root\0" } else { b"/Users/user1\0" };
        let _ = chdir(unsafe { core::str::from_utf8_unchecked(home) });
        setenv(b"PATH\0", b"/Apps/system/tests:/Apps/system/coreutils:/System/bin\0");
        setenv(b"HOME\0", home);
        let user_bytes = {
            let mut v = user.as_bytes().to_vec();
            v.push(0);
            v
        };
        setenv(b"USER\0", &user_bytes);
        setenv(b"SHELL\0", b"/System/bin/sh\0");
        println!();
        if exec("/System/bin/sh\0") < 0 { println!("login: cannot start shell"); }
    } else { println!(); println!("Login incorrect"); }
    exit(1);
}
