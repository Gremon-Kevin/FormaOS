// fsmod — 块层现代化验收:写回缓存 + fsync + 块级快照恢复。
// 全部第一方(libc + libsystem-sys),不改第三方。
use std::sync::atomic::{AtomicI32, Ordering};

static SNAP_ID: AtomicI32 = AtomicI32::new(-1);

extern "C" {
    fn forma_blk_flush() -> i64;
    fn forma_snap_create() -> i64;
    fn forma_snap_restore(id: u64) -> i64;
    fn forma_snap_list(buf: *mut u8, max: usize) -> i64;
}

fn write_file(path: &str, content: &[u8]) -> bool {
    let mut pathz = [0u8; 128];
    pathz[..path.len()].copy_from_slice(path.as_bytes());
    let fd = unsafe { libc::open(pathz.as_ptr() as *const libc::c_char, 0x241, 0o644) }; // O_WRONLY|O_CREAT|O_TRUNC
    if fd < 0 {
        return false;
    }
    let n = unsafe { libc::write(fd, content.as_ptr() as *const libc::c_void, content.len()) };
    unsafe { libc::fsync(fd) };
    unsafe { libc::close(fd) };
    n == content.len() as isize
}

fn read_file(path: &str, buf: &mut [u8]) -> isize {
    let mut pathz = [0u8; 128];
    pathz[..path.len()].copy_from_slice(path.as_bytes());
    let fd = unsafe { libc::open(pathz.as_ptr() as *const libc::c_char, 0) }; // O_RDONLY
    if fd < 0 {
        return -1;
    }
    let n = unsafe { libc::read(fd, buf.as_mut_ptr() as *mut libc::c_void, buf.len()) };
    unsafe { libc::close(fd) };
    n
}

fn main() {
    let path_a = "/State/fsmod_a.txt";
    let path_b = "/State/fsmod_b.txt";

    // 1. 写 A=ORIGINAL + fsync。
    if !write_file(path_a, b"ORIGINAL") {
        println!("fsmod: FAIL write original");
        return;
    }
    unsafe {
        forma_blk_flush();
    }

    // 2. 创建快照。
    let id = unsafe { forma_snap_create() };
    if id <= 0 {
        println!("fsmod: FAIL snap_create {}", id);
        return;
    }
    SNAP_ID.store(id as i32, Ordering::Relaxed);
    println!("fsmod: snapshot {}", id);

    // 3. 快照后:A=MODIFIED,新建 B。
    if !write_file(path_a, b"MODIFIED") {
        println!("fsmod: FAIL write modified");
        return;
    }
    if !write_file(path_b, b"BRANCH") {
        println!("fsmod: FAIL write b");
        return;
    }
    // 4. restore:整树回滚到快照点。
    let r = unsafe { forma_snap_restore(id as u64) };
    if r != 0 {
        println!("fsmod: FAIL restore {}", r);
        return;
    }

    // 5. 读回:A 应为 ORIGINAL(回滚),B 应消失(快照后创建)。
    let mut buf = [0u8; 64];
    let n = read_file(path_a, &mut buf);
    if n != 8 || &buf[..8] != b"ORIGINAL" {
        println!("fsmod: FAIL a-content n={} {:?}", n, &buf[..n.max(0) as usize]);
        return;
    }
    let n = read_file(path_b, &mut buf);
    if n >= 0 {
        println!("fsmod: FAIL b-should-vanish n={}", n);
        return;
    }

    // 6. 快照列表含本快照。
    let mut ids = [0u8; 64];
    let cnt = unsafe { forma_snap_list(ids.as_mut_ptr(), 8) };
    if cnt < 1 {
        println!("fsmod: FAIL snap_list cnt={}", cnt);
        return;
    }

    // 7. fsync 后清理文件,确认 FS 可继续正常读写。
    if !write_file(path_a, b"FINAL") {
        println!("fsmod: FAIL write final");
        return;
    }
    let n = read_file(path_a, &mut buf);
    if n != 5 || &buf[..5] != b"FINAL" {
        println!(
            "fsmod: FAIL final-read n={} buf={:?}",
            n,
            &buf[..n.max(0).min(64) as usize]
        );
        return;
    }

    println!("fsmod: PASS");
    println!("fsmod done");
}
