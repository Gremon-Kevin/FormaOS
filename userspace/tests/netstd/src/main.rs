// netstd — std::net(loopback UDP)验收:证明 POSIX socket 面
// (libsystem 真实现 + 内核 socket 层)对 std 透明可用。
use std::net::UdpSocket;

fn main() {
    // T1:std::net::UdpSocket::bind
    let a = match UdpSocket::bind("127.0.0.1:7781") {
        Ok(s) => s,
        Err(e) => {
            println!("[FAIL] bind: {}", e);
            std::process::exit(1);
        }
    };
    println!("[PASS] UdpSocket::bind(127.0.0.1:7781)");
    println!("[PASS] local_addr = {}", a.local_addr().map(|a| a.to_string()).unwrap_or_default());

    // T2:send_to 自己
    let b = match UdpSocket::bind("127.0.0.1:7782") {
        Ok(s) => s,
        Err(e) => {
            println!("[FAIL] bind b: {}", e);
            std::process::exit(1);
        }
    };
    match b.send_to(b"std net works", "127.0.0.1:7781") {
        Ok(n) => println!("[PASS] send_to = {} bytes", n),
        Err(e) => {
            println!("[FAIL] send_to: {}", e);
            std::process::exit(1);
        }
    }

    // T3:recv_from
    let mut buf = [0u8; 64];
    match a.recv_from(&mut buf) {
        Ok((n, src)) => {
            let ok = &buf[..n] == b"std net works";
            println!("[PASS] recv_from {} bytes from {}", n, src);
            if !ok {
                println!("[FAIL] 内容不一致");
                std::process::exit(1);
            }
            println!("[PASS] 内容一致");
        }
        Err(e) => {
            println!("[FAIL] recv_from: {}", e);
            std::process::exit(1);
        }
    }
    // T4(v6):[::1] loopback
    let v6 = match UdpSocket::bind("[::1]:7783") {
        Ok(s) => s,
        Err(e) => {
            println!("[FAIL] bind v6: {}", e);
            std::process::exit(1);
        }
    };
    println!("[PASS] UdpSocket::bind([::1]:7783)");
    match v6.send_to(b"v6 hello", "[::1]:7783") {
        Ok(n) => println!("[PASS] v6 send_to = {} bytes", n),
        Err(e) => {
            println!("[FAIL] v6 send_to: {}", e);
            std::process::exit(1);
        }
    }
    let mut b6 = [0u8; 64];
    match v6.recv_from(&mut b6) {
        Ok((n, src)) => {
            let ok = &b6[..n] == b"v6 hello";
            println!("[PASS] v6 recv_from {} bytes from {}", n, src);
            if !ok {
                println!("[FAIL] v6 内容不一致");
                std::process::exit(1);
            }
        }
        Err(e) => {
            println!("[FAIL] v6 recv_from: {}", e);
            std::process::exit(1);
        }
    }

    // T5(egress v4):发 UDP 到 slirp 网关 10.0.2.2:9001,宿主响应器回包
    let g = match UdpSocket::bind("0.0.0.0:7785") {
        Ok(s) => s,
        Err(e) => {
            println!("[FAIL] bind egress: {}", e);
            std::process::exit(1);
        }
    };
    match g.send_to(b"egress test", "10.0.2.2:9001") {
        Ok(n) => println!("[PASS] egress send_to = {} bytes", n),
        Err(e) => {
            println!("[FAIL] egress send_to: {}", e);
            std::process::exit(1);
        }
    }
    let mut be = [0u8; 64];
    match g.recv_from(&mut be) {
        Ok((n, src)) => {
            println!("[PASS] egress recv_from {} bytes from {}", n, src);
            let ok = be[..n].starts_with(b"pong:");
            if !ok {
                println!("[FAIL] egress 回包内容不符");
                std::process::exit(1);
            }
        }
        Err(e) => {
            println!("[FAIL] egress recv_from: {}", e);
            std::process::exit(1);
        }
    }

    println!("netstd: all green");
}
