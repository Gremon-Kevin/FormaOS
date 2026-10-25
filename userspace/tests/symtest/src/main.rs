#![feature(restricted_std)]

use std::io::{self, Write};

fn main() {
    let mut out = io::stdout();
    out.write_all(b"[symtest] start\n").ok();
    out.flush().ok();

    let payload = b"formaos symlink payload\n";
    let src = "/State/temp/symtest.src";
    let lnk = "/State/temp/symtest.lnk";
    let hard = "/State/temp/symtest.hard";

    // 幂等：镜像跨运行持久，上一次留下的链接会让 create 报"已存在"。
    // （内核侧又把 EEXIST 统一映射成 EIO，看起来像"文件系统不支持符号链接"
    //   ——实测删掉旧文件后 symlink()/hard_link() 都能 PASS。）
    let _ = std::fs::remove_file(lnk);
    let _ = std::fs::remove_file(hard);
    let _ = std::fs::remove_file(src);

    if std::fs::write(src, payload).is_ok() {
        out.write_all(b"[symtest] seed file: PASS\n").ok();
    } else {
        out.write_all(b"[symtest] seed file: FAIL\n").ok();
    }

    match std::os::unix::fs::symlink(src, lnk) {
        Ok(()) => { out.write_all(b"[symtest] symlink(): PASS\n").ok(); }
        Err(e) => {
            out.write_all(b"[symtest] symlink(): FAIL errno=").ok();
            out.write_all(e.raw_os_error().unwrap_or(0).to_string().as_bytes()).ok();
            out.write_all(b"\n").ok();
        }
    }

    match std::fs::read_link(lnk) {
        Ok(p) if p.to_string_lossy().as_ref() == src => {
            out.write_all(b"[symtest] readlink(): PASS\n").ok();
        }
        Ok(p) => {
            out.write_all(b"[symtest] readlink(): FAIL got ").ok();
            out.write_all(p.to_string_lossy().as_bytes()).ok();
            out.write_all(b"\n").ok();
        }
        Err(e) => {
            out.write_all(b"[symtest] readlink(): FAIL errno=").ok();
            out.write_all(e.raw_os_error().unwrap_or(0).to_string().as_bytes()).ok();
            out.write_all(b"\n").ok();
        }
    }

    match std::fs::hard_link(src, hard) {
        Ok(()) => { out.write_all(b"[symtest] hard_link(): PASS\n").ok(); }
        Err(e) => {
            out.write_all(b"[symtest] hard_link(): FAIL errno=").ok();
            out.write_all(e.raw_os_error().unwrap_or(0).to_string().as_bytes()).ok();
            out.write_all(b"\n").ok();
        }
    }

    let mut readback_ok = false;
    if let Ok(bytes) = std::fs::read(hard) {
        if bytes == payload { readback_ok = true; }
    }
    if readback_ok {
        out.write_all(b"[symtest] hardlink readback: PASS\n").ok();
    } else {
        out.write_all(b"[symtest] hardlink readback: FAIL\n").ok();
    }

    out.write_all(b"[symtest] done\n").ok();
    out.flush().ok();
}
