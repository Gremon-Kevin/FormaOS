
// pagestress — demand paging 回归测试（P1 内存地基）。
//
// 覆盖：
//   1) mmap 8 MiB 匿名区间（保留式映射：只登记 VMA，物理帧延迟）。
//   2) 逐页写 0xA5 + 逐页读校验（缺页惰性分配路径）。
//   3) mprotect 中间一页为只读（VMA 权限同步 + PTE 权限更新）。
//   4) fork 后子进程写全部页（fork 继承 VMA；写私有页 COW 隔离），
//      父进程校验自己的页未被子进程破坏。
//   5) munmap 释放整段（VMA 区间删除 + 页表回收）。
//
// 任何一步失败打印 FAIL 并退出码非零；全部通过打印 PASS。
#![feature(restricted_std)]


use std::io::Write;

const PROT_READ: u64 = 1;
const PROT_WRITE: u64 = 2;
const MAP_ANON: u64 = 0x20;
const MAP_PRIVATE: u64 = 0x02;
const SIZE: usize = 8 * 1024 * 1024; // 8 MiB —— 超过默认 mmap 阈值的大区间
const PAT: u8 = 0xA5;

use libc::{c_int, c_void, pid_t};

fn mmap_anon(len: usize) -> *mut u8 {
    unsafe { libc::mmap(core::ptr::null_mut(), len, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS, -1, 0) as *mut u8 }
}
fn munmap(addr: *mut u8, len: usize) -> c_int { unsafe { libc::munmap(addr as *mut c_void, len) } }
fn mprotect(addr: *mut u8, len: usize, prot: u64) -> c_int { unsafe { libc::mprotect(addr as *mut c_void, len, prot as c_int) } }
fn fork() -> pid_t { unsafe { libc::fork() } }
fn wait4(pid: pid_t, status: *mut i32) -> pid_t { unsafe { libc::waitpid(pid, status, 0) } }
fn exit(code: i32) -> ! { unsafe { libc::exit(code) } }

fn fail(out: &mut std::io::Stdout, msg: &str) -> ! {
    let _ = out.write_all(format!("[pagestress] FAIL: {msg}\n").as_bytes());
    let _ = out.flush();
    exit(1)
}

fn main() {
    let mut out = std::io::stdout();
    let _ = out.write_all(b"[pagestress] mmap 8MiB anonymous (demand paging)\n");
    let _ = out.flush();

    // 1) mmap：只登记 VMA，不立即分配物理帧。
    let base = mmap_anon(SIZE);
    if base.is_null() || base as usize % 4096 != 0 {
        fail(&mut out, &format!("mmap returned {:?}", base));
    }

    // 2) 逐页写 + 读校验：首次触碰触发缺页惰性分配。
    for i in 0..(SIZE / 4096) {
        unsafe { *base.add(i * 4096) = PAT; }
    }
    for i in 0..(SIZE / 4096) {
        let v = unsafe { *base.add(i * 4096) };
        if v != PAT {
            fail(&mut out, &format!("read-back mismatch at page {i}: {v:#x}"));
        }
    }
    let _ = out.write_all(b"[pagestress] touch+verify 2048 pages OK\n");
    let _ = out.flush();

    // 3) mprotect：第 1024 页设为只读（VMA 与 PTE 同步）。
    let mid = unsafe { base.add(1024 * 4096) };
    if mprotect(mid, 4096, PROT_READ) != 0 {
        fail(&mut out, "mprotect(READ) failed");
    }
    if mprotect(mid, 4096, PROT_READ | PROT_WRITE) != 0 {
        fail(&mut out, "mprotect(RW) failed");
    }
    unsafe { *mid = PAT; }
    let _ = out.write_all(b"[pagestress] mprotect round-trip OK\n");
    let _ = out.flush();

    // 4) fork：子进程写全部页（私有 COW），父进程校验隔离。
    let pid = fork();
    if pid < 0 {
        fail(&mut out, "fork failed");
    }
    if pid == 0 {
        for i in 0..(SIZE / 4096) {
            unsafe { *base.add(i * 4096) = 0x5C; }
        }
        exit(0);
    }
    let mut status: i32 = 0;
    loop {
        let r = wait4(pid, &mut status);
        if r == pid {
            break;
        }
        if r < 0 {
            fail(&mut out, &format!("wait4 failed ret={r}"));
        }
    }
    for i in 0..(SIZE / 4096) {
        let v = unsafe { *base.add(i * 4096) };
        if v != PAT {
            fail(&mut out, &format!("COW isolation broken at page {i}: {v:#x}"));
        }
    }
    let _ = out.write_all(b"[pagestress] fork COW isolation OK\n");
    let _ = out.flush();

    // 5) munmap 整段释放。
    if munmap(base, SIZE) != 0 {
        fail(&mut out, "munmap failed");
    }
    let _ = out.write_all(b"[pagestress] munmap OK\n");
    let _ = out.flush();

    // 6) POSIX open-file 身份：unlink 后已打开的 fd 仍可读（V7）。
    //    内核应在 open 时登记节点使用中，unlink 只摘目录项、延迟回收。
    let path = "/State/temp/pagestress-unlinked.bin";
    let payload: Vec<u8> = (0..16 * 1024).map(|i| (i % 251) as u8).collect();
    {
        use std::io::Write as _;
        let mut w = match std::fs::File::create(path) {
            Ok(f) => f,
            Err(e) => fail(&mut out, &format!("create {path}: {e}")),
        };
        if let Err(e) = w.write_all(&payload) {
            fail(&mut out, &format!("write {path}: {e}"));
        }
        let _ = w.flush();
    }
    let mut r = match std::fs::OpenOptions::new().read(true).write(true).open(path) {
        Ok(f) => f,
        Err(e) => fail(&mut out, &format!("open {path}: {e}")),
    };
    if let Err(e) = std::fs::remove_file(path) {
        fail(&mut out, &format!("unlink {path}: {e}"));
    }
    {
        use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
        let mut got = vec![0u8; payload.len()];
        if let Err(e) = r.read_exact(&mut got) {
            fail(&mut out, &format!("read after unlink: {e}"));
        }
        if got != payload {
            fail(&mut out, "data mismatch after unlink");
        }
        // 写也必须在 unlinked fd 上继续有效（POSIX open-file 身份）。
        if let Err(e) = r.seek(SeekFrom::Start(0)).and_then(|_| r.write_all(b"HELLO")) {
            fail(&mut out, &format!("write after unlink: {e}"));
        }
        let mut head = [0u8; 5];
        if let Err(e) = r.seek(SeekFrom::Start(0)).and_then(|_| r.read_exact(&mut head)) {
            fail(&mut out, &format!("re-read after unlink write: {e}"));
        }
        if &head != b"HELLO" {
            fail(&mut out, &format!("write-after-unlink mismatch: {head:?}"));
        }
    }
    drop(r);
    if std::fs::metadata(path).is_ok() {
        fail(&mut out, "unlinked path still visible");
    }
    let _ = out.write_all(b"[pagestress] unlink-keeps-open-fd OK\n");
    let _ = out.flush();

    // 7) 文件映射（V7）：demand mmap 只回填被触碰的页；MAP_SHARED 写回。
    {
        use std::io::Write as _;
        let map_path = "/State/temp/pagestress-mmap.bin";
        let map_len = 256 * 1024usize;
        let map_payload: Vec<u8> = (0..map_len).map(|i| (i % 249) as u8).collect();
        {
            let mut f = match std::fs::File::create(map_path) {
                Ok(f) => f,
                Err(e) => fail(&mut out, &format!("create {map_path}: {e}")),
            };
            if let Err(e) = f.write_all(&map_payload) {
                fail(&mut out, &format!("write {map_path}: {e}"));
            }
            let _ = f.flush();
        }
        // 7a) MAP_PRIVATE 只读：缺页按页从文件回填。
        let cpath = b"/State/temp/pagestress-mmap.bin\0";
        let fd = unsafe { libc::open(cpath.as_ptr() as *const libc::c_char, libc::O_RDONLY) };
        if fd < 0 {
            fail(&mut out, "open mmap file failed");
        }
        let p = unsafe {
            libc::mmap(
                core::ptr::null_mut(),
                map_len,
                libc::PROT_READ,
                libc::MAP_PRIVATE,
                fd,
                0,
            ) as *mut u8
        };
        if p.is_null() || p as usize == usize::MAX {
            fail(&mut out, "file mmap MAP_PRIVATE failed");
        }
        for off in [0usize, 4096, 128 * 1024, map_len - 1] {
            let v = unsafe { *p.add(off) };
            if v != map_payload[off] {
                fail(&mut out, &format!("file mmap byte {off}: {v} != {}", map_payload[off]));
            }
        }
        if munmap(p, map_len) != 0 {
            fail(&mut out, "file mmap munmap failed");
        }
        unsafe { libc::close(fd) };

        // 7b) MAP_SHARED：写直达共享帧，最后解除映射时回写文件。
        let fd = unsafe {
            libc::open(cpath.as_ptr() as *const libc::c_char, libc::O_RDWR)
        };
        if fd < 0 {
            fail(&mut out, "reopen mmap file failed");
        }
        let p = unsafe {
            libc::mmap(
                core::ptr::null_mut(),
                4096,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd,
                0,
            ) as *mut u8
        };
        if p.is_null() || p as usize == usize::MAX {
            fail(&mut out, "file mmap MAP_SHARED failed");
        }
        unsafe { core::ptr::copy_nonoverlapping(b"SHARED!!".as_ptr(), p, 8) };
        if munmap(p, 4096) != 0 {
            fail(&mut out, "file mmap shared munmap failed");
        }
        let mut head = [0u8; 8];
        let n = unsafe {
            libc::lseek(fd, 0, libc::SEEK_SET);
            libc::read(fd, head.as_mut_ptr() as *mut libc::c_void, 8)
        };
        unsafe { libc::close(fd) };
        if n != 8 {
            fail(&mut out, &format!("re-read shared mmap: n={n}"));
        }
        if &head != b"SHARED!!" {
            fail(&mut out, &format!("shared mmap not written back: {head:?}"));
        }
        let _ = std::fs::remove_file(map_path);
    }
    let _ = out.write_all(b"[pagestress] file mmap demand + shared writeback OK\n");
    let _ = out.flush();

    // 8) mount(2)/umount(2)：运行期挂载表（V7）。
    {
        let mnt = "/State/temp/pagestress-mnt";
        let _ = std::fs::create_dir(mnt);
        let cpath = b"/State/temp/pagestress-mnt\0";
        let rc = unsafe {
            libc::syscall(
                libc::SYS_mount,
                cpath.as_ptr() as *const libc::c_char,
                0 as libc::c_long, // RedoxFS（已注册的后端）
            )
        };
        if rc != 0 {
            fail(&mut out, &format!("mount at {mnt} rc={rc}"));
        }
        // 重复挂载同一挂载点：EEXIST。
        let dup = unsafe {
            libc::syscall(
                libc::SYS_mount,
                cpath.as_ptr() as *const libc::c_char,
                0 as libc::c_long,
            )
        };
        if dup == 0 {
            fail(&mut out, "duplicate mount unexpectedly succeeded");
        }
        // 未注册后端：ENODEV。
        let bad = unsafe {
            libc::syscall(
                libc::SYS_mount,
                cpath.as_ptr() as *const libc::c_char,
                99 as libc::c_long,
            )
        };
        if bad == 0 {
            fail(&mut out, "mount of unknown backend unexpectedly succeeded");
        }
        // rootfs 布局冻结：顶层目录外挂载必须被拒绝。
        let outside = b"/tmp/pagestress-mnt\0";
        let rc = unsafe {
            libc::syscall(
                libc::SYS_mount,
                outside.as_ptr() as *const libc::c_char,
                0 as libc::c_long,
            )
        };
        if rc == 0 {
            fail(&mut out, "mount outside allowed top-level dirs succeeded");
        }
        let rc = unsafe {
            libc::syscall(
                libc::SYS_umount,
                cpath.as_ptr() as *const libc::c_char,
            )
        };
        if rc != 0 {
            fail(&mut out, &format!("umount {mnt} rc={rc}"));
        }
        // 已卸载：再次 umount 必须失败。
        let rc = unsafe {
            libc::syscall(
                libc::SYS_umount,
                cpath.as_ptr() as *const libc::c_char,
            )
        };
        if rc == 0 {
            fail(&mut out, "second umount unexpectedly succeeded");
        }
        let _ = std::fs::remove_dir(mnt);
    }
    let _ = out.write_all(b"[pagestress] mount/umount runtime table OK\n");
    let _ = out.flush();

    // 9) kmod 清单签名：只接受与内核编译期公钥匹配的清单。
    {
        let mut kbuf = [0u8; 4096];
        let n = unsafe {
            libc::syscall(
                libc::SYS_kmod_status,
                kbuf.as_mut_ptr() as *mut libc::c_char,
                kbuf.len() as libc::c_long,
            )
        };
        if n <= 0 {
            fail(&mut out, &format!("kmod_status rc={n}"));
        }
        let text = core::str::from_utf8(&kbuf[..(n as usize).min(kbuf.len())]).unwrap_or("");
        // xhci 只从盘上清单装载（非 boot-critical）；签名不通过时它不会出现。
        if !text.contains("name=xhci slot=2 state=loaded") {
            fail(&mut out, &format!("xhci kmod not loaded after verify: {text}"));
        }
    }
    let _ = out.write_all(b"[pagestress] kmod manifest signature OK\n");
    let _ = out.write_all(b"[pagestress] PASS\n");
    let _ = out.flush();
    exit(0);
}
