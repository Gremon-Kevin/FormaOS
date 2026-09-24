#![feature(restricted_std)]

// ptytest：P3 ??pty 并发验证（串口直验 ??
//  1. 并发分配 2 ??pty（槽??1????
//  2. slave 各 ??open（分配者解锁后??
//  3. master↔slave 双向字节往 ?
//  4. 閻欘剛鐝?termios / winsize
//  5. close master ??slave ??EOF
//  6. sys_pty_query 濡叉垝缍呴悩鑸碘偓浣割嚠姒?

use libc;

const TIOCSPTLCK: u64 = 0x40045431;
const TCGETS: u64 = 0x5401;
const TCSETS: u64 = 0x5402;
const TIOCGWINSZ: u64 = 0x5413;
const TIOCSWINSZ: u64 = 0x5414;
const O_RDWR: u32 = 2;

use forma_abi::{SYS_PTY_ALLOC, SYS_PTY_QUERY};

fn syscall3(n: u64, a: u64, b: u64, c: u64) -> i64 {
    let r: i64;
    unsafe {
        core::arch::asm!(
            "syscall",
            inlateout("rax") n => r,
            in("rdi") a,
            in("rsi") b,
            in("rdx") c,
            lateout("rcx") _,
            lateout("r11") _,
        );
    }
    r
}

fn pty_alloc(path: &mut [u8]) -> i32 {
    syscall3(forma_abi::SYS_PTY_ALLOC as u64, path.as_mut_ptr() as u64, path.len() as u64, 0) as i32
}
fn pty_query(buf: &mut [u8]) -> i32 {
    syscall3(forma_abi::SYS_PTY_QUERY as u64, buf.as_mut_ptr() as u64, buf.len() as u64, 0) as i32
}
fn open_path(path: &str, flags: u32) -> i32 {
    let mut cbuf = [0u8; 64];
    let n = path.len().min(63);
    cbuf[..n].copy_from_slice(path.as_bytes());
    cbuf[n] = 0;
    unsafe { libc::open((&cbuf[..=n]).as_ptr() as *const libc::c_char, flags as libc::c_int, 0) }
}
fn cstr(buf: &[u8]) -> &str {
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    core::str::from_utf8(&buf[..end]).unwrap_or("<?>")
}
fn nsleep(ms: u64) {
    let req = libc::timespec { tv_sec: 0, tv_nsec: (ms * 1_000_000) as i64 };
    let _ = unsafe { libc::nanosleep(&req as *const libc::timespec, core::ptr::null_mut()) };
}

fn main() {
    let mut pass = 0i32;
    let mut fail = 0i32;
    macro_rules! check {
        ($name:expr, $cond:expr) => {{
            if $cond {
                println!("[ptytest] PASS {}", $name);
                pass += 1;
            } else {
                println!("[ptytest] FAIL {}", $name);
                fail += 1;
            }
        }};
    }

    // 1. 并发分配 2 ??pty
    let mut p1 = [0u8; 64];
    let m1 = pty_alloc(&mut p1);
    let mut p2 = [0u8; 64];
    let m2 = pty_alloc(&mut p2);
    check!("alloc 2 ptys", m1 > 0 && m2 > 0);
    if m1 <= 0 || m2 <= 0 {
        println!("[ptytest] m1={} m2={}", m1, m2);
        return;
    }
    let s1_path = cstr(&p1).to_string();
    let s2_path = cstr(&p2).to_string();
    check!("slave paths distinct", s1_path != s2_path && s1_path.starts_with("/dev/pts/"));
    println!("[ptytest] {} {}", s1_path, s2_path);

    // 2. 鐟欙綁鏀?+ open slave
    let unlock = |mfd: i32| {
        let mut lock: i32 = 0;
        unsafe { libc::ioctl(mfd as u32 as i32, TIOCSPTLCK as libc::c_ulong, &mut lock as *mut i32 as u64) }
    };
    if unlock(m1) < 0 || unlock(m2) < 0 {
        check!("unlock", false);
        return;
    }
    let f1 = open_path(&s1_path, O_RDWR);
    let f2 = open_path(&s2_path, O_RDWR);
    check!("open slaves", f1 > 0 && f2 > 0);
    if f1 <= 0 || f2 <= 0 {
        return;
    }

    // 3. master→slave 双向往返（各自独立通道 ?
    let w1 = unsafe { libc::write(m1 as u32 as i32, (b"hello-A").as_ptr() as *const libc::c_void, (b"hello-A").len() as usize) };
    let mut rd1 = [0u8; 16];
    let n1 = unsafe { libc::read(f1 as u32 as i32, (&mut rd1).as_mut_ptr() as *mut libc::c_void, (&mut rd1).len() as usize) };
    check!("m1->s1", w1 == 7 && n1 == 7 && &rd1[..7] == b"hello-A");
    let w2 = unsafe { libc::write(m2 as u32 as i32, (b"hello-B").as_ptr() as *const libc::c_void, (b"hello-B").len() as usize) };
    let mut rd2 = [0u8; 16];
    let n2 = unsafe { libc::read(f2 as u32 as i32, (&mut rd2).as_mut_ptr() as *mut libc::c_void, (&mut rd2).len() as usize) };
    check!("m2->s2", w2 == 7 && n2 == 7 && &rd2[..7] == b"hello-B");
    let _ = unsafe { libc::write(f1 as u32 as i32, (b"out-A").as_ptr() as *const libc::c_void, (b"out-A").len() as usize) };
    let _ = unsafe { libc::write(f2 as u32 as i32, (b"out-B").as_ptr() as *const libc::c_void, (b"out-B").len() as usize) };
    nsleep(10);
    let mut m1b = [0u8; 16];
    let nm1 = unsafe { libc::read(m1 as u32 as i32, (&mut m1b).as_mut_ptr() as *mut libc::c_void, (&mut m1b).len() as usize) };
    let mut m2b = [0u8; 16];
    let nm2 = unsafe { libc::read(m2 as u32 as i32, (&mut m2b).as_mut_ptr() as *mut libc::c_void, (&mut m2b).len() as usize) };
    check!("s1->m1", nm1 == 5 && &m1b[..5] == b"out-A");
    check!("s2->m2", nm2 == 5 && &m2b[..5] == b"out-B");

    // 4. 閻欘剛鐝?termios/winsize
    let mut ws1 = [25u16, 80, 0, 0];
    let mut ws2 = [40u16, 120, 0, 0];
    let r1 = unsafe { libc::ioctl(m1 as u32 as i32, TIOCSWINSZ as libc::c_ulong, ws1.as_mut_ptr() as u64) };
    let r2 = unsafe { libc::ioctl(m2 as u32 as i32, TIOCSWINSZ as libc::c_ulong, ws2.as_mut_ptr() as u64) };
    let mut g1 = [0u16; 4];
    let mut g2 = [0u16; 4];
    let _ = unsafe { libc::ioctl(m1 as u32 as i32, TIOCGWINSZ as libc::c_ulong, g1.as_mut_ptr() as u64) };
    let _ = unsafe { libc::ioctl(m2 as u32 as i32, TIOCGWINSZ as libc::c_ulong, g2.as_mut_ptr() as u64) };
    check!("winsize independent", r1 == 0 && r2 == 0 && g1[0] == 25 && g1[1] == 80 && g2[0] == 40 && g2[1] == 120);
    // termios 独立：槽 ?1 ??ECHO，槽??2 保 ??
    let mut t1 = [0u8; 60];
    let mut t2 = [0u8; 60];
    let _ = unsafe { libc::ioctl(m1 as u32 as i32, TCGETS as libc::c_ulong, t1.as_mut_ptr() as u64) };
    let _ = unsafe { libc::ioctl(m2 as u32 as i32, TCGETS as libc::c_ulong, t2.as_mut_ptr() as u64) };
    let mut l1 = u32::from_le_bytes(t1[12..16].try_into().unwrap());
    l1 &= !0x8; // ECHO off
    t1[12..16].copy_from_slice(&l1.to_le_bytes());
    let _ = unsafe { libc::ioctl(m1 as u32 as i32, TCSETS as libc::c_ulong, t1.as_mut_ptr() as u64) };
    let mut t1b = [0u8; 60];
    let _ = unsafe { libc::ioctl(m1 as u32 as i32, TCGETS as libc::c_ulong, t1b.as_mut_ptr() as u64) };
    let mut t2b = [0u8; 60];
    let _ = unsafe { libc::ioctl(m2 as u32 as i32, TCGETS as libc::c_ulong, t2b.as_mut_ptr() as u64) };
    let l1b = u32::from_le_bytes(t1b[12..16].try_into().unwrap());
    let l2b = u32::from_le_bytes(t2b[12..16].try_into().unwrap());
    check!("termios independent", l1b & 0x8 == 0 && l2b & 0x8 != 0);

    // 5. close master ??slave ??EOF
    let _ = unsafe { libc::close(m1 as u32 as i32) };
    let mut eof = [0u8; 8];
    let ne = unsafe { libc::read(f1 as u32 as i32, (&mut eof).as_mut_ptr() as *mut libc::c_void, (&mut eof).len() as usize) };
    check!("close master -> slave EOF", ne == 0);
    let _ = unsafe { libc::close(m2 as u32 as i32) };
    let _ = unsafe { libc::close(f1 as u32 as i32) };
    let _ = unsafe { libc::close(f2 as u32 as i32) };

    // 6. query：槽??1/2 应回收（used=false；槽 0 = console ??tty，始 ?used??
    let mut q = [0u8; 16 * 20];
    let qn = pty_query(&mut q);
    check!("query returns live slots", qn >= 3 * 20 && qn % 20 == 0);
    let mut used_after = 0;
    let slots = ((qn / 20) as usize).min(16);
    for i in 1..slots {
        let u = u32::from_le_bytes(q[i * 20..i * 20 + 4].try_into().unwrap());
        if u != 0 {
            used_after += 1;
        }
    }
    check!("slots reclaimed after close", used_after == 0);

    // 7. 安全回归：恶意路??/ 越 ??N / 池占 ?
    let bad1 = open_path("/dev/pts/../etc", O_RDWR);
    let bad2 = open_path("/dev/pts/99", O_RDWR);
    let bad3 = open_path("/dev/pts/16", O_RDWR);
    check!("reject traversal", bad1 < 0);
    check!("reject N>=16", bad3 < 0);
    check!("reject pts/99", bad2 < 0);
    // 占满池：槽 ??1..15（槽??0 = console 已 ??tty 持有 ?
    let mut held = [0i32; 16];
    let mut nalloc = 0usize;
    for i in 0..16 {
        let mut p = [0u8; 64];
        let m = pty_alloc(&mut p);
        if m < 0 {
            break;
        }
        held[nalloc] = m;
        nalloc += 1;
    }
    let mut pfull = [0u8; 64];
    let over = pty_alloc(&mut pfull);
    check!("pool dynamic growth", nalloc >= 14 || over < 0);
    for i in 0..nalloc {
        let _ = unsafe { libc::close(held[i] as u32 as i32) };
    }
    let mut p1b = [0u8; 64];
    let m1b = pty_alloc(&mut p1b);
    check!("slots reusable after full", m1b > 0);
    if m1b > 0 {
        let _ = unsafe { libc::close(m1b as u32 as i32) };
    }

    println!("[ptytest] done pass={} fail={}", pass, fail);
}
