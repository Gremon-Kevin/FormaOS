#![feature(restricted_std)]

//! tcploop — TCP loopback 验收（netstack 内的 medium-ip 回环接口）。
//! listener(127.0.0.1) + 一个客户端线程，双向读写。

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};

fn main() {
    let l = match TcpListener::bind("127.0.0.1:7901") {
        Ok(l) => l,
        Err(e) => {
            println!("tcploop: FAIL bind: {}", e);
            std::process::exit(1);
        }
    };
    println!("tcploop: bound 127.0.0.1:7901");

    let cli = std::thread::spawn(|| {
        println!("tcploop: client connecting");
        let mut c = match TcpStream::connect("127.0.0.1:7901") {
            Ok(c) => c,
            Err(e) => {
                println!("tcploop: FAIL connect: {}", e);
                std::process::exit(2);
            }
        };
        println!("tcploop: client connected");
        if c.write_all(b"ping").is_err() {
            println!("tcploop: FAIL client write");
            std::process::exit(2);
        }
        println!("tcploop: client wrote");
        let mut b = [0u8; 8];
        let n = match c.read(&mut b) {
            Ok(n) => n,
            Err(e) => {
                println!("tcploop: FAIL client read: {}", e);
                std::process::exit(2);
            }
        };
        if &b[..n] != b"pong" {
            println!("tcploop: FAIL client got {:?}", &b[..n]);
            std::process::exit(2);
        }
    });

    let (mut s, _peer) = match l.accept() {
        Ok(v) => v,
        Err(e) => {
            println!("tcploop: FAIL accept: {}", e);
            std::process::exit(1);
        }
    };
    println!("tcploop: accepted");
    let mut b = [0u8; 8];
    let n = match s.read(&mut b) {
        Ok(n) => n,
        Err(e) => {
            println!("tcploop: FAIL accept read: {}", e);
            std::process::exit(1);
        }
    };
    if &b[..n] != b"ping" {
        println!("tcploop: FAIL server got {:?}", &b[..n]);
        std::process::exit(1);
    }
    if s.write_all(b"pong").is_err() {
        println!("tcploop: FAIL server write");
        std::process::exit(1);
    }
    let _ = cli.join();
    println!("tcploop: all green");
}
