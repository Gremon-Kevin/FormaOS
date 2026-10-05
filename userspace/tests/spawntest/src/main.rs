// spawntest — std 进程派生链路逐段探测。
//
// 背景：sudo multicall 的 spawn 在 CLOEXEC 握手处失败（子进程回传
// ENOENT）。本程序逐段打印 socketpair / 管道写读 / fork+exec /
// std::process::Command 各环节的返回值与 errno，并探测 fork 子进程的
// 文件系统操作与 exec-dbg 文件日志。

use std::io::Write;

extern "C" {
    fn __errno_location() -> *mut i32;
    fn socketpair(domain: i32, type_: i32, protocol: i32, sv: *mut i32) -> i32;
    fn fork() -> i32;
    fn execve(path: *const u8, argv: *const *const u8, envp: *const *const u8) -> i32;
    fn waitpid(pid: i32, status: *mut i32, flags: i32) -> i32;
    fn close(fd: i32) -> i32;
    fn _exit(code: i32) -> !;
}

const AF_UNIX: i32 = libc::AF_UNIX;
const SOCK_SEQPACKET: i32 = libc::SOCK_SEQPACKET;
const SOCK_CLOEXEC: i32 = libc::SOCK_CLOEXEC;

fn errno() -> i32 {
    unsafe { *__errno_location() }
}

fn main() {
    println!("spawntest: begin");
    unsafe {
        // 1. socketpair（std spawn 的 exec 错误握手通道，经 FormaOS 适配器）
        let mut sv = [-1i32; 2];
        let rc = socketpair(AF_UNIX, SOCK_SEQPACKET | SOCK_CLOEXEC, 0, sv.as_mut_ptr());
        println!("1 socketpair rc={} errno={}", rc, errno());
        if rc != 0 {
            return;
        }
        // 2. 写 sv[1] / 读 sv[0]（8 字节握手语义）
        let payload = b"ERRNOPAY";
        let w = libc::write(sv[1], payload.as_ptr() as *const libc::c_void, 8);
        println!("2 write sv[1] rc={} errno={}", w, errno());
        let mut buf = [0u8; 8];
        let r = libc::read(sv[0], buf.as_mut_ptr() as *mut libc::c_void, 8);
        println!("3 read  sv[0] rc={} errno={} data={:?}", r, errno(), &buf);
        libc::close(sv[0]);
        libc::close(sv[1]);

        // 3. fork + 子进程 execve 不存在文件（父进程直接 wait，验证
        //    fork/execve 内核链路本身，不经 std）
        let pid = fork();
        if pid == 0 {
            let path = b"/no/such/file\0";
            let argv: [*const u8; 2] = [path.as_ptr(), core::ptr::null()];
            execve(path.as_ptr(), argv.as_ptr(), argv.as_ptr());
            _exit(127);
        }
        let mut st = 0i32;
        let wr = waitpid(pid as i32, &mut st, 0);
        println!("3b fork+exec-missing waitpid rc={} status={:#x} errno={}", wr, st, errno());
    }

    // 4. std spawn：不存在文件 → 预期 Err(ENOENT)（CLOEXEC 握手回传 errno）
    println!("4 spawn-missing begin");
    match std::process::Command::new("/no/such/file").status() {
        Ok(s) => println!("4 spawn-missing ok {:?}", s),
        Err(e) => println!("4 spawn-missing err: {} kind={:?}", e, e.kind()),
    }

    // 5. std spawn：真实程序
    println!("5 spawn-true begin");
    match std::process::Command::new("/System/bin/hello").status() {
        Ok(s) => println!("5 spawn-true ok {:?}", s),
        Err(e) => println!("5 spawn-true err: {} kind={:?}", e, e.kind()),
    }

    // 6. sudoers 元数据/读取
    match std::fs::metadata("/Config/sudoers") {
        Ok(m) => println!("6 sudoers stat len={} is_dir={}", m.len(), m.is_dir()),
        Err(e) => println!("6 sudoers stat err: {}", e),
    }

    // 7. exec-dbg 文件日志转储
    match std::fs::read_to_string("/State/temp/exec-dbg.txt") {
        Ok(t) => println!("7 exec-dbg file:\n{}", t),
        Err(e) => println!("7 exec-dbg read err: {} kind={:?}", e, e.kind()),
    }

    // 8. fork 子进程的 fs 操作探测（子进程 stdout 易丢，sleep 后退）
    println!("8 fork-fs begin");
    let pid = unsafe { libc::fork() };
    if pid == 0 {
        // 子进程：创建并写入探测文件
        let cpath = std::ffi::CString::new("/State/temp/fork-probe.txt").unwrap();
        let fd = unsafe {
            libc::open(cpath.as_ptr(), libc::O_WRONLY | libc::O_CREAT | libc::O_TRUNC, 0o644)
        };
        if fd >= 0 {
            let payload = b"child fs works";
            unsafe {
                libc::write(fd, payload.as_ptr() as *const libc::c_void, payload.len())
            };
            unsafe { libc::close(fd) };
        }
        unsafe {
            libc::write(2, b"[dbg] fs-child done\n".as_ptr() as *const libc::c_void, 16)
        };
        unsafe { libc::_exit(0) };
    }
    unsafe { libc::waitpid(pid as i32, core::ptr::null_mut(), 0) };
    match std::fs::read_to_string("/State/temp/fork-probe.txt") {
        Ok(t) => println!("8 fork-probe read ok: {}", t),
        Err(e) => println!("8 fork-probe read err: {} kind={:?}", e, e.kind()),
    }

    println!("spawntest: done");
}
