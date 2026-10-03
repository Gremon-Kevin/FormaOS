// exfattest — exFAT 自研层验收(需先 mount exFAT 数据卷):
//   mkdir / 大文件(跨簇链扩展 12KB)/ 读写回环 / rename / unlink /
//   readdir / 重挂持久化。
// 用法: exfattest disk1   (卷挂载点 /Volumes/disk1)
use std::sync::atomic::AtomicI32;

static FAILS: AtomicI32 = AtomicI32::new(0);

extern "C" {
    fn forma_vol_umount(name: *const libc::c_char) -> c_int;
    fn forma_vol_mount(disk: libc::c_uint) -> c_int;
    fn forma_vol_name(disk: libc::c_uint, buf: *mut libc::c_char, max: usize) -> c_int;
}

/// mount 后实际挂载点名(顺序默认名可能与 diskN 不同;不可假设)。
fn mounted_at(disk: u32) -> Option<String> {
    let mut b = [0u8; 64];
    let n = unsafe { forma_vol_name(disk, b.as_mut_ptr() as *mut libc::c_char, b.len()) };
    if n <= 0 {
        return None;
    }
    Some(String::from_utf8_lossy(&b[..n as usize]).into_owned())
}

use libc::c_int;

fn fail(name: &str) {
    let e = unsafe { *libc::__errno_location() };
    eprintln!("FAIL: {} (errno={})", name, e);
    FAILS.fetch_add(1, Ordering::SeqCst);
}

fn ok(name: &str) {
    println!("PASS: {}", name);
}

fn check(cond: bool, name: &str) {
    if cond {
        ok(name);
    } else {
        fail(name);
    }
}

fn wpath(mount: &str, rel: &str) -> [u8; 128] {
    let mut p = [0u8; 128];
    let full = format!("{}/{}", mount, rel);
    p[..full.len()].copy_from_slice(full.as_bytes());
    p
}

fn write_file(path: &[u8; 128], data: &[u8]) -> bool {
    let fd = unsafe { libc::open(path.as_ptr() as *const libc::c_char, 0x241, 0o644) };
    if fd < 0 {
        return false;
    }
    let mut done = 0usize;
    while done < data.len() {
        let n = unsafe { libc::write(fd, data[done..].as_ptr() as *const libc::c_void, data.len() - done) };
        if n <= 0 {
            unsafe { libc::close(fd) };
            return false;
        }
        done += n as usize;
    }
    unsafe { libc::fsync(fd) };
    unsafe { libc::close(fd) };
    true
}

fn read_file(path: &[u8; 128], buf: &mut [u8]) -> isize {
    let fd = unsafe { libc::open(path.as_ptr() as *const libc::c_char, 0) };
    if fd < 0 {
        return -1;
    }
    let mut done = 0usize;
    while done < buf.len() {
        let n = unsafe { libc::read(fd, buf[done..].as_mut_ptr() as *mut libc::c_void, buf.len() - done) };
        if n < 0 {
            unsafe { libc::close(fd) };
            return -1;
        }
        if n == 0 {
            break;
        }
        done += n as usize;
    }
    unsafe { libc::close(fd) };
    done as isize
}

fn unlink(path: &[u8; 128]) -> c_int {
    unsafe { libc::unlink(path.as_ptr() as *const libc::c_char) }
}

fn rename(old: &[u8; 128], new: &[u8; 128]) -> c_int {
    unsafe { libc::rename(old.as_ptr() as *const libc::c_char, new.as_ptr() as *const libc::c_char) }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let disk = args.next().unwrap_or_else(|| "disk1".into());
    let n: u32 = disk.trim_start_matches("disk").parse().unwrap_or(1);
    // 卸载该盘既有登记(可能挂在意料之外的名字下),格式化后重挂
    if let Some(cur) = mounted_at(n) {
        unsafe { forma_vol_umount(format!("/Volumes/{}\0", cur).as_ptr() as *const libc::c_char) };
    } else {
        unsafe { forma_vol_umount(format!("/Volumes/{}\0", disk).as_ptr() as *const libc::c_char) };
    }
    let mk = unsafe { forma_mkfs(n, b'x' as c_int) };
    check(mk == 0, "mkfs exfat");
    let mo = unsafe { forma_vol_mount(n) };
    check(mo == 0, "mount");
    let Some(name) = mounted_at(n) else {
        fail("vol_name query");
        std::process::exit(1);
    };
    println!("mounted at /Volumes/{}", name);
    let mount = format!("/Volumes/{}", name);

    // 1. mkdir + 目录内文件
    let dirp = wpath(&mount, "sub");
    let dm = unsafe { libc::mkdir(dirp.as_ptr() as *const libc::c_char, 0o755) };
    if dm != 0 {
        let e = unsafe { *libc::__errno_location() };
        println!("mkdir rc={} errno={} mount={} dirp_ok={}", dm, e, mount, exists_dir(&mount));
    }
    check(dm == 0, "mkdir");

    // 2. 大文件:12KB(3 簇,4KB 簇)伪随机 pattern,验证链扩展 + 回环
    let mut big = vec![0u8; 12 * 1024];
    let mut x: u32 = 0x1234_5678;
    for b in big.iter_mut() {
        x = x.wrapping_mul(1664525).wrapping_add(1013904223);
        *b = (x >> 24) as u8;
    }
    let bigp = wpath(&mount, "sub/big.bin");
    check(write_file(&bigp, &big), "write 12KB");
    let mut rb = vec![0u8; big.len() + 16];
    let rn = read_file(&bigp, &mut rb);
    check(rn == big.len() as isize && rb[..big.len()] == big[..], "read-back 12KB");

    // 3. 小文件 + rename
    let sp = wpath(&mount, "small.txt");
    check(write_file(&sp, b"hello-exfat"), "write small");
    let sp2 = wpath(&mount, "small2.txt");
    check(rename(&sp, &sp2) == 0, "rename");
    let mut rb2 = [0u8; 32];
    let rn2 = read_file(&sp2, &mut rb2);
    check(rn2 == 11 && &rb2[..11] == b"hello-exfat", "read-back renamed");

    // 4. unlink + 确认消失
    check(unlink(&bigp) == 0, "unlink big.bin");
    check(read_file(&bigp, &mut rb2) < 0, "unlinked gone");

    // 5. 重挂持久化
    let um = unsafe { forma_vol_umount(format!("/Volumes/{}\0", name).as_ptr() as *const libc::c_char) };
    check(um == 0, "unmount");
    check(unsafe { forma_vol_mount(n) } == 0, "remount");
    let rn3 = read_file(&sp2, &mut rb2);
    check(rn3 == 11 && &rb2[..11] == b"hello-exfat", "persist after remount");

    // 6. 目录项探测:small2.txt 与 sub 存在,big.bin 已删
    let p = |name: &str| {
        let mut b = [0u8; 128];
        let full = format!("{}/{}", mount, name);
        b[..full.len()].copy_from_slice(full.as_bytes());
        b
    };
    let exists = |path: &[u8; 128]| {
        let fd = unsafe { libc::open(path.as_ptr() as *const libc::c_char, 0) };
        if fd >= 0 {
            unsafe { libc::close(fd) };
            true
        } else {
            false
        }
    };
    check(exists(&p("small2.txt")) && exists(&p("sub")), "entries exist");
    check(!exists(&p("big.bin")), "deleted gone");

    let f = FAILS.load(Ordering::SeqCst);
    if f == 0 {
        println!("exfattest: ALL PASS");
    } else {
        println!("exfattest: {} FAILURES", f);
        std::process::exit(1);
    }
}

use std::sync::atomic::Ordering;

fn exists_dir(path: &str) -> bool {
    let mut b = [0u8; 128];
    b[..path.len()].copy_from_slice(path.as_bytes());
    let st: libc::stat = unsafe { std::mem::zeroed() };
    let mut st = st;
    let r = unsafe { libc::stat(b.as_ptr() as *const libc::c_char, &mut st) };
    r == 0
}

fn forma_mkfs(disk: u32, kind: c_int) -> c_int {
    // libsystem-sys 未声明 mkfs(kind 版),走 SYS_FS_MKFS=886(b=kind)
    unsafe { libc::syscall(886, disk as libc::c_ulong, kind as libc::c_ulong) as c_int }
}
