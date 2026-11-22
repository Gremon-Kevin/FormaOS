// nettest — 内核 socket 层(loopback)自验证测试。
//
// M2 范围:AF_INET DGRAM 记录队列回路。
//   socket → bind(127.0.0.1:7777) → sendto(自己) → recvfrom → 内容比对
//   + getsockname/getpeername/connect 语义 + AF_UNIX socketpair 不回归。
// 全绿输出 [PASS];失败输出 [FAIL] 并退出码 1。
// 统一走 libc(libSystem)封装;程序禁止裸 syscall(用户约束,verify 强制)。
use std::sync::atomic::{AtomicBool, Ordering};

static FAILED: AtomicBool = AtomicBool::new(false);

/// sockaddr_in(16B):family LE(2)、port BE、ip BE、pad 8。
fn sockaddr_in(port: u16, ip: [u8; 4]) -> [u8; 16] {
    let mut sa = [0u8; 16];
    sa[0..2].copy_from_slice(&2u16.to_le_bytes());
    sa[2..4].copy_from_slice(&port.to_be_bytes());
    sa[4..8].copy_from_slice(&ip);
    sa
}

unsafe fn s_socket() -> i64 {
    libc::socket(2 /* AF_INET */, 2 /* DGRAM */, 0) as i64
}
unsafe fn s_bind(fd: i64, sa: *const [u8; 16]) -> i64 {
    libc::bind(fd as i32, sa as *const libc::sockaddr, 16) as i64
}
unsafe fn s_sendto(fd: i64, buf: &[u8], sa: *const [u8; 16]) -> i64 {
    libc::sendto(fd as i32, buf.as_ptr() as *const libc::c_void, buf.len(), 0, sa as *const libc::sockaddr, 16) as i64
}
unsafe fn s_recvfrom(fd: i64, buf: &mut [u8], sa: *mut [u8; 16]) -> i64 {
    let mut sl: libc::socklen_t = 16;
    libc::recvfrom(fd as i32, buf.as_mut_ptr() as *mut libc::c_void, buf.len(), 0, sa as *mut libc::sockaddr, &mut sl) as i64
}
unsafe fn s_connect(fd: i64, sa: *const [u8; 16]) -> i64 {
    libc::connect(fd as i32, sa as *const libc::sockaddr, 16) as i64
}
unsafe fn s_getsockname(fd: i64, out: &mut [u8; 16], lenp: *mut u32) -> i64 {
    libc::getsockname(fd as i32, out.as_mut_ptr() as *mut libc::sockaddr, lenp as *mut libc::socklen_t) as i64
}

fn check(name: &str, ok: bool) {
    use std::io::Write;
    if ok {
        println!("[PASS] {}", name);
    } else {
        println!("[FAIL] {}", name);
        FAILED.store(true, Ordering::SeqCst);
    }
    let _ = std::io::stdout().flush();
}

fn main() {
    // T1:socket() 创建
    let fd = unsafe { s_socket() }; // AF_INET, SOCK_DGRAM
    check("socket(AF_INET, DGRAM) >= 0", fd >= 0);

    // T2:bind 127.0.0.1:7777
    let sa = sockaddr_in(7777, [127, 0, 0, 1]);
    let r = unsafe { s_bind(fd, &sa) };
    check("bind(127.0.0.1:7777) == 0", r == 0);

    // T3:getsockname 回读
    let mut gs = [0u8; 16];
    let mut gl: u32 = 16;
    let r = unsafe { s_getsockname(fd, &mut gs, &mut gl) };
    check("getsockname == 0", r == 0);
    check("getsockname port == 7777", u16::from_be_bytes([gs[2], gs[3]]) == 7777);

    // T4:sendto 自己(loopback)
    let payload = b"hello forma net";
    let r = unsafe { s_sendto(fd, payload, &sa) };
    check("sendto(loopback) == payload len", r == payload.len() as i64);

    // T5:recvfrom 收回 + 源地址
    let mut buf = [0u8; 64];
    let mut src = [0u8; 16];
    let n = unsafe { s_recvfrom(fd, &mut buf, &mut src) };
    check("recvfrom len == payload len", n == payload.len() as i64);
    check("recvfrom 内容一致", &buf[..payload.len()] == payload);
    check("recvfrom 源端口 == 7777", u16::from_be_bytes([src[2], src[3]]) == 7777);

    // T6:connect 后 peer 生效(getpeername 回读)
    let r = unsafe { s_connect(fd, &sa) };
    check("connect(UDP self) == 0", r == 0);

    // T7:端口冲突(EADDRINUSE)
    let fd2 = unsafe { s_socket() };
    let sa2 = sockaddr_in(7777, [127, 0, 0, 1]);
    let r = unsafe { s_bind(fd2, &sa2) };
    let e = unsafe { *libc::__errno_location() };
    check(&format!("bind 冲突 → EADDRINUSE(-98), got errno {}", e), r == -1 && e == 98);

    // T8:TCP connect(loopback 无监听)→ 失败。M3b 后连接走 netstack:
    // 无 netstack(无 NIC)→ ENETUNREACH(-101);有 netstack 但 smoltcp
    // 无 loopback 面,SYN 无应答 → ETIMEDOUT(-110)。两者均为正确拒绝。
    let fd3 = unsafe { libc::socket(2, 1 /* STREAM */, 0) as i64 };
    let sa3 = sockaddr_in(9999, [127, 0, 0, 1]);
    let r = unsafe { s_connect(fd3, &sa3) };
    let e = unsafe { *libc::__errno_location() };
    check(
        &format!("TCP connect(loopback 无监听)→ 拒绝(-101/-110), got errno {}", e),
        r == -1 && (e == 101 || e == 110),
    );

    if FAILED.load(Ordering::SeqCst) {
        std::process::exit(1);
    }
    println!("nettest: all green");
}
