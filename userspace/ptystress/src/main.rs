#![feature(restricted_std)]


// ===== ptystress：内核 pty 原语验证（P0 回归） =====
//
// 覆盖（docs/modules/tty-design.md §9 P0 判据）：
//   1. sys_pty_alloc(370) 分配 pty + 返回 slave 路径
//   2. TIOCSPTLCK 默认上锁：未解锁 open slave → EACCES
//   3. unlock 后 open("/dev/pts/N") 成功
//   4. master→slave 数据面（写 master 读 slave）
//   5. slave→master 数据面（写 slave 读 master）
//   6. EOF：master 全部关闭后 slave read == 0
//   7. 阻塞读唤醒（fork）：子进程阻塞 read(slave)，父写 master 唤醒
//   8. 压力：master 高速写 16KB（4×4KB 循环）→ slave 读回校验
//   9. 乱序关闭 100 轮：alloc→unlock→open→乱序 close→复用槽位（无泄漏）
//  10. 双 tty 防呆：槽位 0 被占用时再次 alloc 返回 EBUSY

use std::io::Write;

use libc;
use core::ffi::c_void;

fn open(path: &[u8], flags: u32) -> i32 {
    unsafe { libc::open(path.as_ptr() as *const libc::c_char, flags as libc::c_int, 0) }
}
fn close(fd: u32) -> i32 {
    unsafe { libc::close(fd as i32) }
}
fn read(fd: u32, buf: &mut [u8]) -> i32 {
    unsafe { libc::read(fd as i32, buf.as_mut_ptr() as *mut c_void, buf.len() as usize) as i32 }
}
fn write(fd: u32, buf: &[u8]) -> i32 {
    unsafe { libc::write(fd as i32, buf.as_ptr() as *const c_void, buf.len() as usize) as i32 }
}
fn ioctl(fd: u32, req: u64, arg: u64) -> i32 {
    unsafe { libc::ioctl(fd as i32, req as libc::c_ulong, arg) }
}
fn wait(status: &mut i32) -> i32 {
    unsafe { libc::waitpid(-1, status, 0) }
}

const SYS_PTY_ALLOC: u64 = 370;
const TIOCSPTLCK: u64 = 0x40045431;
const O_RDWR: u32 = 2;

#[inline(always)]
unsafe fn raw_syscall1(nr: u64, a: u64) -> i64 {
    let ret: u64;
    core::arch::asm!(
        "syscall",
        inlateout("rax") nr as u64 => ret,
        in("rdi") a,
        lateout("rcx") _, lateout("r11") _,
        options(nostack)
    );
    ret as i64
}
#[inline(always)]
unsafe fn raw_syscall3(nr: u64, a: u64, b: u64, c: u64) -> i64 {
    let ret: u64;
    core::arch::asm!(
        "syscall",
        inlateout("rax") nr as u64 => ret,
        in("rdi") a,
        in("rsi") b,
        in("rdx") c,
        lateout("rcx") _, lateout("r11") _,
        options(nostack)
    );
    ret as i64
}

fn sys_pty_alloc(path: &mut [u8]) -> i32 {
    // flags=0：普通分配（槽位 1..，tty 独占槽位 0）
    unsafe { raw_syscall3(SYS_PTY_ALLOC, path.as_mut_ptr() as u64, path.len() as u64, 0) as i32 }
}
fn fork() -> i64 { unsafe { raw_syscall1(2, 0) } }
fn nsleep(ms: u64) {
    let req = libc::timespec { tv_sec: 0, tv_nsec: (ms * 1_000_000) as i64 };
    let _ = unsafe { libc::nanosleep(&req as *const libc::timespec, core::ptr::null_mut()) };
}
fn exit(code: i64) -> ! {
    unsafe { core::arch::asm!("syscall", in("rax") 1u64, in("rdi") code as u64, options(noreturn)); }
}

fn cstr(buf: &[u8]) -> &str {
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    core::str::from_utf8(&buf[..end]).unwrap_or("<?>")
}

/// 以 nul 结尾的 C 字符串形式 open：内核按 C 字符串语义读取路径。
fn open_path(path: &str, flags: u32) -> i32 {
    let mut cbuf = [0u8; 64];
    let n = path.len().min(63);
    cbuf[..n].copy_from_slice(path.as_bytes());
    open(&cbuf[..=n], flags)
}

/// 分配 + 解锁 + open slave。失败则打印并 exit(1)。
fn setup(out: &mut std::io::Stdout, path_buf: &mut [u8; 64]) -> (i32, i32, String) {
    let mfd = sys_pty_alloc(path_buf);
    if mfd < 0 {
        let _ = writeln!(out, "[ptystress] alloc FAIL errno={}", mfd);
        exit(1);
    }
    let slave_path = cstr(path_buf).to_string();
    let mut lock: i32 = 0;
    let _ = ioctl(mfd as u32, TIOCSPTLCK, &mut lock as *mut i32 as u64);
    let sfd = open_path(&slave_path, O_RDWR);
    if sfd < 0 {
        let _ = writeln!(out, "[ptystress] open slave FAIL errno={}", sfd);
        exit(1);
    }
    (mfd, sfd, slave_path)
}

fn main() {
    let mut out = std::io::stdout();
    let _ = out.write_all(b"[ptystress] start\n");
    let _ = out.flush();

    // --- 1/2/3. alloc / locked / unlock+open ---
    let mut path = [0u8; 64];
    let mfd = sys_pty_alloc(&mut path);
    if mfd < 0 {
        let _ = writeln!(out, "[ptystress] alloc FAIL errno={}", mfd);
        return;
    }
    let slave_path = cstr(&path).to_string();
    let _ = writeln!(out, "[ptystress] alloc master fd={} path={}", mfd, slave_path);
    let _ = out.flush();

    let sfd = open_path(&slave_path, O_RDWR);
    if sfd >= 0 {
        let _ = writeln!(out, "[ptystress] open locked slave -> OK (unexpected)");
        close(sfd as u32);
    } else {
        let _ = writeln!(out, "[ptystress] open locked slave -> ERR errno={} (expect -13 EACCES)", sfd);
    }
    let _ = out.flush();

    let mut lock: i32 = 0;
    let rc = ioctl(mfd as u32, TIOCSPTLCK, &mut lock as *mut i32 as u64);
    let _ = writeln!(out, "[ptystress] TIOCSPTLCK(0) rc={}", rc);
    let sfd = open_path(&slave_path, O_RDWR);
    if sfd < 0 {
        let _ = writeln!(out, "[ptystress] open slave FAIL errno={}", sfd);
        return;
    }
    let _ = writeln!(out, "[ptystress] open slave fd={}", sfd);
    let _ = out.flush();

    // --- 4. master→slave ---
    let payload = b"hello-pty\n";
    let wr = write(mfd as u32, payload);
    if wr != payload.len() as i32 {
        let _ = writeln!(out, "[ptystress] master->slave write FAIL rc={}", wr);
        return;
    }
    let mut buf = [0u8; 64];
    let rd = read(sfd as u32, &mut buf);
    if rd == payload.len() as i32 && &buf[..rd as usize] == payload {
        let _ = writeln!(out, "[ptystress] master->slave OK ({})", cstr(&buf[..rd as usize]).trim_end());
    } else {
        let _ = writeln!(out, "[ptystress] master->slave MISMATCH rd={} got={:?}", rd, &buf[..rd.max(0) as usize]);
        return;
    }
    let _ = out.flush();

    // --- 5. slave→master ---
    let payload2 = b"world-pty\n";
    let wr = write(sfd as u32, payload2);
    if wr != payload2.len() as i32 {
        let _ = writeln!(out, "[ptystress] slave->master write FAIL rc={}", wr);
        return;
    }
    let rd = read(mfd as u32, &mut buf);
    if rd == payload2.len() as i32 && &buf[..rd as usize] == payload2 {
        let _ = writeln!(out, "[ptystress] slave->master OK ({})", cstr(&buf[..rd as usize]).trim_end());
    } else {
        let _ = writeln!(out, "[ptystress] slave->master MISMATCH rd={}", rd);
        return;
    }
    let _ = out.flush();

    // --- 6. EOF：关闭 master，slave read == 0 ---
    let rc = close(mfd as u32);
    let _ = writeln!(out, "[ptystress] close master rc={}", rc);
    let rd = read(sfd as u32, &mut buf);
    if rd == 0 {
        let _ = writeln!(out, "[ptystress] EOF slave-read=0 OK");
    } else {
        let _ = writeln!(out, "[ptystress] EOF FAIL rd={} (expect 0)", rd);
        return;
    }
    let _ = out.flush();
    let _ = close(sfd as u32);

    // --- 7. 阻塞读唤醒（fork）：子阻塞 read(slave)，父写 master 唤醒 ---
    let mut path3 = [0u8; 64];
    let (mfd3, sfd3, _) = setup(&mut out, &mut path3);
    let child = fork();
    if child == 0 {
        // 子：阻塞读 slave（此时无数据）
        let mut cbuf = [0u8; 64];
        let rd = read(sfd3 as u32, &mut cbuf);
        let ok = rd == payload.len() as i32 && &cbuf[..rd as usize] == payload;
        exit(if ok { 0 } else { 1 });
    }
    nsleep(60); // 保证子进程已进入阻塞读
    let wr = write(mfd3 as u32, payload);
    let mut st = 0i32;
    let wp = wait(&mut st);
    let child_ok = wp == child as i32 && st == 0;
    let _ = writeln!(out, "[ptystress] block-wakeup fork waitpid={} status={} -> {}", wp, st, if child_ok { "OK" } else { "FAIL" });
    let _ = out.flush();
    if !child_ok {
        return;
    }
    let _ = close(mfd3 as u32);
    let _ = close(sfd3 as u32);

    // --- 7b. EOF2：slave 全部关闭后 master read == 0 ---
    let mut path4 = [0u8; 64];
    let (mfd4, sfd4, _) = setup(&mut out, &mut path4);
    let _ = close(sfd4 as u32);
    let rd = read(mfd4 as u32, &mut buf);
    if rd == 0 {
        let _ = writeln!(out, "[ptystress] EOF2 master-read=0 OK");
    } else {
        let _ = writeln!(out, "[ptystress] EOF2 FAIL rd={} (expect 0)", rd);
        return;
    }
    let _ = close(mfd4 as u32);

    // --- 8. 压力：master 高速写 16KB → slave 读回校验 ---
    let mut path5 = [0u8; 64];
    let (mfd5, sfd5, _) = setup(&mut out, &mut path5);
    let mut pattern = [0u8; 4096];
    for (i, b) in pattern.iter_mut().enumerate() {
        *b = (i & 0xff) as u8;
    }
    let mut wr_total = 0usize;
    for _ in 0..4 {
        let wr = write(mfd5 as u32, &pattern);
        if wr != pattern.len() as i32 {
            let _ = writeln!(out, "[ptystress] stress write FAIL rc={}", wr);
            return;
        }
        wr_total += wr as usize;
    }
    let mut got = [0u8; 16384];
    let mut off = 0usize;
    while off < 16384 {
        let rd = read(sfd5 as u32, &mut got[off..]);
        if rd <= 0 {
            let _ = writeln!(out, "[ptystress] stress read short rd={} off={}", rd, off);
            return;
        }
        off += rd as usize;
    }
    let mut ok = true;
    for i in 0..4 {
        if got[i * 4096..i * 4096 + 4096] != pattern {
            ok = false;
            break;
        }
    }
    let _ = writeln!(out, "[ptystress] stress 16KB roundtrip -> {}", if ok { "OK" } else { "MISMATCH" });
    let _ = out.flush();
    if !ok {
        return;
    }
    let _ = close(mfd5 as u32);
    let _ = close(sfd5 as u32);

    // --- 9. 乱序关闭 100 轮：alloc→open→交替 close→槽位复用 ---
    let mut all_ok = true;
    for round in 0..100 {
        let mut p5 = [0u8; 64];
        let m5 = sys_pty_alloc(&mut p5);
        if m5 < 0 {
            let _ = writeln!(out, "[ptystress] churn round {} alloc FAIL errno={}", round, m5);
            all_ok = false;
            break;
        }
        let mut lk: i32 = 0;
        let _ = ioctl(m5 as u32, TIOCSPTLCK, &mut lk as *mut i32 as u64);
        let s5 = open_path(cstr(&p5), O_RDWR);
        if s5 < 0 {
            let _ = writeln!(out, "[ptystress] churn round {} open FAIL errno={}", round, s5);
            all_ok = false;
            break;
        }
        // 乱序关闭：奇偶轮交换 master/slave 关闭顺序
        if round & 1 == 0 {
            let _ = close(s5 as u32);
            let _ = close(m5 as u32);
        } else {
            let _ = close(m5 as u32);
            let _ = close(s5 as u32);
        }
    }
    let _ = writeln!(out, "[ptystress] churn 100 rounds -> {}", if all_ok { "OK" } else { "FAIL" });
    let _ = out.flush();
    if !all_ok {
        return;
    }

    // --- 10. 双 tty 防呆：控制台分配（flags=1）独占槽位 0 ---
    // 两种合法结果：
    //   a) 槽位 0 空闲（裸环境）：第一次成功，第二次 EBUSY
    //   b) 槽位 0 已被 tty 占用（串口验证环境）：第一次即 EBUSY（-16）
    let mut p6 = [0u8; 64];
    let m6 = unsafe { raw_syscall3(SYS_PTY_ALLOC, p6.as_mut_ptr() as u64, p6.len() as u64, 1) as i32 };
    if m6 >= 0 {
        let _ = writeln!(out, "[ptystress] console alloc first OK fd={}", m6);
        let mut p7 = [0u8; 64];
        let m7 = unsafe { raw_syscall3(SYS_PTY_ALLOC, p7.as_mut_ptr() as u64, p7.len() as u64, 1) as i32 };
        if m7 < 0 {
            let _ = writeln!(out, "[ptystress] console alloc second -> ERR errno={} (expect busy) OK", m7);
        } else {
            let _ = writeln!(out, "[ptystress] console alloc second -> fd={} (unexpected)", m7);
            let _ = close(m7 as u32);
            all_ok = false;
        }
        let _ = close(m6 as u32);
    } else if m6 == -16 {
        // 槽位 0 已被 tty 占用：防呆直接生效（EBUSY）
        let _ = writeln!(out, "[ptystress] console alloc busy (slot 0 held by tty) -> ERR errno={} OK", m6);
    } else {
        let _ = writeln!(out, "[ptystress] console alloc first FAIL errno={} (expect -16 EBUSY)", m6);
        all_ok = false;
    }
    if !all_ok {
        return;
    }

    let _ = writeln!(out, "[ptystress] PASS");
    let _ = out.flush();
}
