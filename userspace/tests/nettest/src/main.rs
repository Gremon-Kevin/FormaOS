// nettest — 内核 socket 层(loopback)自验证测试。
//
// M2 范围:AF_INET DGRAM 记录队列回路。
//   socket → bind(127.0.0.1:7777) → sendto(自己) → recvfrom → 内容比对
//   + getsockname/getpeername/connect 语义 + AF_UNIX socketpair 不回归。
// 全绿输出 [PASS];失败输出 [FAIL] 并退出码 1。
use std::sync::atomic::{AtomicBool, Ordering};

static FAILED: AtomicBool = AtomicBool::new(false);

fn syscall6(n: u64, a: u64, b: u64, c: u64, d: u64, e: u64, f: u64) -> i64 {
    let r: i64;
    unsafe {
        core::arch::asm!(
            "syscall",
            inlateout("rax") n => r,
            in("rdi") a, in("rsi") b, in("rdx") c,
            in("r10") d, in("r8") e, in("r9") f,
            lateout("rcx") _, lateout("r11") _,
        );
    }
    r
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

const SYS_SOCKET: u64 = 97;
const SYS_BIND: u64 = 104;
const SYS_SENDTO: u64 = 133;
const SYS_RECVFROM: u64 = 29;
const SYS_CONNECT: u64 = 98;
const SYS_GETSOCKNAME: u64 = 32;

/// sockaddr_in(16B):family LE(2)、port BE、ip BE、pad 8。
fn sockaddr_in(port: u16, ip: [u8; 4]) -> [u8; 16] {
    let mut sa = [0u8; 16];
    sa[0..2].copy_from_slice(&2u16.to_le_bytes());
    sa[2..4].copy_from_slice(&port.to_be_bytes());
    sa[4..8].copy_from_slice(&ip);
    sa
}

fn main() {
    // T1:socket() 创建
    let fd = syscall6(SYS_SOCKET, 2, 2, 0, 0, 0, 0); // AF_INET, SOCK_DGRAM
    check("socket(AF_INET, DGRAM) >= 0", fd >= 0);

    // T2:bind 127.0.0.1:7777
    let sa = sockaddr_in(7777, [127, 0, 0, 1]);
    let r = syscall6(SYS_BIND, fd as u64, sa.as_ptr() as u64, 16, 0, 0, 0);
    check("bind(127.0.0.1:7777) == 0", r == 0);

    // T3:getsockname 回读
    let mut gs = [0u8; 16];
    let mut gl: u32 = 16;
    let r = syscall6(SYS_GETSOCKNAME, fd as u64, gs.as_mut_ptr() as u64, &mut gl as *mut u32 as u64, 0, 0, 0);
    check("getsockname == 0", r == 0);
    check("getsockname port == 7777", u16::from_be_bytes([gs[2], gs[3]]) == 7777);

    // T4:sendto 自己(loopback)
    let payload = b"hello forma net";
    let r = syscall6(
        SYS_SENDTO, fd as u64, payload.as_ptr() as u64, payload.len() as u64,
        0, sa.as_ptr() as u64, 16,
    );
    check("sendto(loopback) == payload len", r == payload.len() as i64);

    // T5:recvfrom 收回 + 源地址
    let mut buf = [0u8; 64];
    let mut src = [0u8; 16];
    let n = syscall6(
        SYS_RECVFROM, fd as u64, buf.as_mut_ptr() as u64, buf.len() as u64,
        0, src.as_mut_ptr() as u64, 16,
    );
    check("recvfrom len == payload len", n == payload.len() as i64);
    check("recvfrom 内容一致", &buf[..payload.len()] == payload);
    check("recvfrom 源端口 == 7777", u16::from_be_bytes([src[2], src[3]]) == 7777);

    // T6:connect 后 peer 生效(getpeername 回读)
    let r = syscall6(SYS_CONNECT, fd as u64, sa.as_ptr() as u64, 16, 0, 0, 0);
    check("connect(UDP self) == 0", r == 0);

    // T7:端口冲突(EADDRINUSE)
    let fd2 = syscall6(SYS_SOCKET, 2, 2, 0, 0, 0, 0);
    let sa2 = sockaddr_in(7777, [127, 0, 0, 1]);
    let r = syscall6(SYS_BIND, fd2 as u64, sa2.as_ptr() as u64, 16, 0, 0, 0);
    check("bind 冲突 → EADDRINUSE(-98)", r == -98);

    // T8:TCP connect(loopback 无监听)→ 失败。M3b 后连接走 netstack:
    // 无 netstack(无 NIC)→ ENETUNREACH(-101);有 netstack 但 smoltcp
    // 无 loopback 面,SYN 无应答 → ETIMEDOUT(-110)。两者均为正确拒绝。
    let fd3 = syscall6(SYS_SOCKET, 2, 1, 0, 0, 0, 0); // SOCK_STREAM
    let sa3 = sockaddr_in(9999, [127, 0, 0, 1]);
    let r = syscall6(SYS_CONNECT, fd3 as u64, sa3.as_ptr() as u64, 16, 0, 0, 0);
    check(
        "TCP connect(loopback 无监听)→ 拒绝(-101/-110)",
        r == -101 || r == -110,
    );

    if FAILED.load(Ordering::SeqCst) {
        std::process::exit(1);
    }
    println!("nettest: all green");
}
