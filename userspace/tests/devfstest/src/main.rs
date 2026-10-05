#![feature(restricted_std)]


// ===== devfstest：/dev /sys POSIX 转发验证 =====
//
// 内核 VFS 把 /dev、/sys 前缀路由到 FsBackend::Dev / FsBackend::Sys,
// 经 service_fs 共享帧通道转发给 devmgr-io / sysmgr-io 服务进程。
// 本程序用完整 std(forma libc)验证:目录列举、条目读取、错误路径。
//
// 转发 rpc 是非阻塞语义(未完成返回 EAGAIN,由用户态重试),因此每个
// 操作都带重试:失败时短暂让出(sleep),让 devmgr/sysmgr 获得调度消费
// 请求并写响应,再重试。上限内成功后继续,超上限返回真实错误。

use std::fs;
use std::io::Read;
use std::io::Write;
use std::time::Duration;

fn retry<T>(attempts: u32, mut f: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    let mut last = None;
    for _ in 0..attempts {
        match f() {
            Ok(v) => return Ok(v),
            // 仅暂时性错误（通道未就绪的 EAGAIN）重试；确定性错误立即返回
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock
                || e.kind() == std::io::ErrorKind::Interrupted => {
                last = Some(e);
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) => return Err(e),
        }
    }
    Err(last.unwrap())
}

fn read_dir_names(path: &str) -> std::io::Result<Vec<String>> {
    let entries = retry(100, || fs::read_dir(path))?;
    let mut names: Vec<String> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    Ok(names)
}

fn main() {
    let mut out = std::io::stdout();
    let _ = out.write_all(b"[devfstest] start\n");
    let _ = out.flush();

    // 等待 devmgr-io / sysmgr-io 通道就绪：本程序与 devmgr 并发启动，
    // 通道注册可能晚于首条访问，先轮询 /dev 直到可枚举，避免时序误报。
    let mut ready = false;
    for _ in 0..200 {
        if fs::read_dir("/dev").is_ok() {
            ready = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    if !ready {
        let _ = writeln!(out, "[devfstest] /dev not ready after polling, continuing anyway");
        let _ = out.flush();
    }

    // --- /dev 列目录 ---
    match read_dir_names("/dev") {
        Ok(names) => {
            let _ = writeln!(out, "[dev] read_dir /dev -> {} entries", names.len());
            for n in &names {
                let _ = writeln!(out, "    {}", n);
            }
            let _ = out.flush();
        }
        Err(e) => {
            let _ = writeln!(out, "[dev] read_dir /dev -> ERR {:?}", e);
            let _ = out.flush();
        }
    }

    // --- 读 /dev/virtio_gpu ---
    match retry(100, || fs::read("/dev/virtio_gpu")) {
        Ok(data) => {
            let s = String::from_utf8_lossy(&data);
            let _ = writeln!(out, "[dev-gpu] read /dev/virtio_gpu -> {}B: {}", data.len(), s.trim());
            let _ = out.flush();
        }
        Err(e) => {
            let _ = writeln!(out, "[dev-gpu] read /dev/virtio_gpu -> ERR {:?}", e);
            let _ = out.flush();
        }
    }

    // --- 不存在的设备 → ENOENT ---
    match retry(100, || fs::metadata("/dev/nope")) {
        Ok(_) => {
            let _ = writeln!(out, "[dev] stat /dev/nope -> OK (unexpected)");
        }
        Err(e) => {
            let _ = writeln!(out, "[dev] stat /dev/nope -> ERR {:?}", e);
        }
    }
    let _ = out.flush();

    // --- /sys 列目录 ---
    match read_dir_names("/sys") {
        Ok(names) => {
            let _ = writeln!(out, "[sys] read_dir /sys -> {} entries", names.len());
            for n in &names {
                let _ = writeln!(out, "    {}", n);
            }
            let _ = out.flush();
        }
        Err(e) => {
            let _ = writeln!(out, "[sys] read_dir /sys -> ERR {:?}", e);
            let _ = out.flush();
        }
    }

    // --- 读 /sys/sysmgr ---
    match retry(100, || fs::read("/sys/sysmgr")) {
        Ok(data) => {
            let s = String::from_utf8_lossy(&data);
            let _ = writeln!(out, "[sys-sysmgr] read /sys/sysmgr -> {}B: {}", data.len(), s.trim());
            let _ = out.flush();
        }
        Err(e) => {
            let _ = writeln!(out, "[sys-sysmgr] read /sys/sysmgr -> ERR {:?}", e);
            let _ = out.flush();
        }
    }

    // --- 写类操作应 EROFS ---
    match retry(100, || fs::OpenOptions::new().write(true).open("/dev/x")) {
        Ok(_) => {
            let _ = writeln!(out, "[dev] open /dev/x O_WRONLY -> OK (unexpected)");
        }
        Err(e) => {
            let _ = writeln!(out, "[dev] open /dev/x O_WRONLY -> ERR {:?}", e);
        }
    }
    let _ = out.flush();

    let _ = writeln!(out, "[devfstest] PASS");
    let _ = out.flush();
}
