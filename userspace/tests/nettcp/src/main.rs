// nettcp — std::net TCP 验收(M3b):证明 STREAM socket 面对 std 透明。
// T1:出站 TcpStream(slirp 网关 10.0.2.2:9004,宿主 TCP 响应器)
// T2:入站 TcpListener(guest 9003,宿主经 hostfwd 连入)
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};

fn main() {
    // T1:出站连接 + 回显
    let mut s = match TcpStream::connect("10.0.2.2:9004") {
        Ok(s) => s,
        Err(e) => {
            println!("[FAIL] connect: {}", e);
            std::process::exit(1);
        }
    };
    println!("[PASS] TcpStream::connect(10.0.2.2:9004)");
    match s.write_all(b"hello tcp") {
        Ok(()) => println!("[PASS] write_all"),
        Err(e) => {
            println!("[FAIL] write_all: {}", e);
            std::process::exit(1);
        }
    }
    let mut buf = [0u8; 32];
    match s.read(&mut buf) {
        Ok(n) if &buf[..n] == b"echo:hello tcp" => println!("[PASS] read echo = {:?}", String::from_utf8_lossy(&buf[..n])),
        Ok(n) => {
            println!("[FAIL] echo 内容不符: {:?}", String::from_utf8_lossy(&buf[..n]));
            std::process::exit(1);
        }
        Err(e) => {
            println!("[FAIL] read: {}", e);
            std::process::exit(1);
        }
    }

    // T2:入站连接(宿主 → hostfwd 19003 → guest 9003)
    let l = match TcpListener::bind("0.0.0.0:9003") {
        Ok(l) => l,
        Err(e) => {
            println!("[FAIL] bind listener: {}", e);
            std::process::exit(1);
        }
    };
    println!("[PASS] TcpListener::bind(0.0.0.0:9003)");
    match l.accept() {
        Ok((mut c, peer)) => {
            println!("[PASS] accept from {}", peer);
            let mut b = [0u8; 32];
            match c.read(&mut b) {
                Ok(n) if &b[..n] == b"ping" => {
                    println!("[PASS] read ping");
                }
                Ok(n) => {
                    println!("[FAIL] 收到 {:?}", String::from_utf8_lossy(&b[..n]));
                    std::process::exit(1);
                }
                Err(e) => {
                    println!("[FAIL] listener read: {}", e);
                    std::process::exit(1);
                }
            }
            match c.write_all(b"pong tcp") {
                Ok(()) => println!("[PASS] write pong"),
                Err(e) => {
                    println!("[FAIL] write pong: {}", e);
                    std::process::exit(1);
                }
            }
        }
        Err(e) => {
            println!("[FAIL] accept: {} raw={:?}", e, e.raw_os_error());
            std::process::exit(1);
        }
    }

    println!("nettcp: all green");
}
