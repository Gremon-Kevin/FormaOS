#![feature(restricted_std)]


use std::io::{self, Write};

fn main() {
    let mut out = io::stdout();
    out.write_all(b"[stdtest] starting\n").ok();
    out.flush().ok();

    let argc = std::env::args().count();
    write_line(&mut out, b"[stdtest] argc=", argc);
    if argc == 1 {
        out.write_all(b"[stdtest] args: PASS\n").ok();
    } else {
        out.write_all(b"[stdtest] args: FAIL\n").ok();
    }

    std::env::set_var("STDTEST_KEY", "hello_formaos");
    if std::env::var("STDTEST_KEY").ok().as_deref() == Some("hello_formaos") {
        out.write_all(b"[stdtest] env: PASS\n").ok();
    } else {
        out.write_all(b"[stdtest] env: FAIL\n").ok();
    }

    match std::env::current_dir() {
        Ok(dir) => {
            out.write_all(b"[stdtest] cwd=").ok();
            out.write_all(dir.as_os_str().as_encoded_bytes()).ok();
            out.write_all(b"\n").ok();
        }
        Err(_) => { out.write_all(b"[stdtest] cwd: FAIL\n").ok(); }
    };

    let content = b"formaos stdtest file content\n";
    match std::fs::write("/tmp/stdtest.txt", content) {
        Ok(()) => match std::fs::read("/tmp/stdtest.txt") {
            Ok(bytes) if bytes == content => out.write_all(b"[stdtest] fs: PASS\n").ok(),
            _ => out.write_all(b"[stdtest] fs: FAIL\n").ok(),
        },
        Err(_) => out.write_all(b"[stdtest] fs write: FAIL\n").ok(),
    };

    match std::fs::metadata("/tmp/stdtest.txt") {
        Ok(meta) if meta.len() == content.len() as u64 && meta.is_file() => {
            out.write_all(b"[stdtest] stat: PASS\n").ok()
        }
        _ => out.write_all(b"[stdtest] stat: FAIL\n").ok(),
    };

    let values: Vec<u32> = (0..64).map(|i| i * i).collect();
    if values.iter().sum::<u32>() == 85344 {
        out.write_all(b"[stdtest] alloc: PASS\n").ok();
    } else {
        out.write_all(b"[stdtest] alloc: FAIL\n").ok();
    }

    let before = std::time::Instant::now();
    std::thread::sleep(std::time::Duration::from_millis(20));
    if before.elapsed() >= std::time::Duration::from_millis(1) {
        out.write_all(b"[stdtest] time: PASS\n").ok();
    } else {
        out.write_all(b"[stdtest] time: FAIL\n").ok();
    }

    let mut big = Vec::with_capacity(64 * 1024);
    for i in 0..big.capacity() { big.push((i & 0xff) as u8); }
    if big.iter().enumerate().all(|(i, &b)| b == (i & 0xff) as u8) {
        out.write_all(b"[stdtest] mmap-alloc: PASS\n").ok();
    } else {
        out.write_all(b"[stdtest] mmap-alloc: FAIL\n").ok();
    }

    out.write_all(b"[stdtest] done\n").ok();
}

fn write_line(out: &mut impl Write, prefix: &[u8], value: usize) {
    out.write_all(prefix).ok();
    let mut buf = [0u8; 20];
    let mut end = buf.len();
    let mut n = value;
    if n == 0 { end -= 1; buf[end] = b'0'; }
    while n != 0 {
        end -= 1;
        buf[end] = b'0' + (n % 10) as u8;
        n /= 10;
    }
    out.write_all(&buf[end..]).ok();
    out.write_all(b"\n").ok();
}
