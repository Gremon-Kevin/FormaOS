#![feature(restricted_std)]


// ===== drvdemo：用户态驱动服务演示（M3 故障恢复闭环） =====
//
// 行为：
//   1. 经 SYS_DSM_DRIVER_REGISTER(352) 注册为 user 驱动（class=Audio）
//   2. 每 500ms 心跳 touch（353）
//   3. 心跳 6 次后主动 exit(1)（模拟驱动崩溃）
//   SysMgr 检测到退出 → restart → 重新注册 → DriverMgr 看到 added 事件。
//
// 该程序证明：用户态驱动注册/心跳/注销链路 + 崩溃自动重启重绑定。
use libc;

fn syscall1(n: u64, a: u64) -> i64 {
    let r: i64;
    unsafe {
        core::arch::asm!("syscall", inlateout("rax") n => r, in("rdi") a, lateout("rcx") _, lateout("r11") _);
    }
    r
}
fn syscall2(n: u64, a: u64, b: u64) -> i64 {
    let r: i64;
    unsafe {
        core::arch::asm!("syscall", inlateout("rax") n => r, in("rdi") a, in("rsi") b, lateout("rcx") _, lateout("r11") _);
    }
    r
}
fn dsm_register(name: &[u8], class: u32) -> i64 {
    syscall2(352, name.as_ptr() as u64, class as u64)
}
fn dsm_heartbeat(slot: u64) -> i64 {
    syscall1(353, slot)
}
fn dsm_set_state(slot: u64, state: u64) -> i64 {
    syscall2(357, slot, state)
}
fn exit(code: i64) -> ! {
    unsafe { core::arch::asm!("syscall", in("rax") 1u64, in("rdi") code as u64, options(noreturn)); }
}

fn put_str(s: &str) {
    let _ = unsafe { libc::write(1 as i32, s.as_bytes().as_ptr() as *const libc::c_void, s.as_bytes().len() as usize) };
}
fn put_u64(v: u64) {
    if v == 0 {
        put_str("0");
        return;
    }
    let mut buf = [0u8; 20];
    let mut n = v;
    let mut i = 19;
    while n > 0 {
        buf[i] = b'0' + (n % 10) as u8;
        n /= 10;
        i -= 1;
    }
    let _ = unsafe { libc::write(1 as i32, (&buf[i + 1..]).as_ptr() as *const libc::c_void, (&buf[i + 1..]).len() as usize) };
}

fn main() {
    put_str("[drvdemo] user driver starting\n");
    let slot = dsm_register(b"drvdemo\0", 6); // class=Audio
    if slot < 0 {
        put_str("[drvdemo] register failed err=");
        put_u64((-slot) as u64);
        put_str("\n");
        exit(1);
    }
    put_str("[drvdemo] registered slot=");
    put_u64(slot as u64);
    put_str("\n");
    let _ = dsm_set_state(slot as u64, 2); // Ready

    let mut beats = 0u64;
    loop {
        beats += 1;
        if dsm_heartbeat(slot as u64) < 0 {
            put_str("[drvdemo] heartbeat failed\n");
            exit(1);
        }
        put_str("[drvdemo] hb ");
        put_u64(beats);
        put_str("\n");
        if beats >= 6 {
            // 模拟驱动崩溃：异常退出，触发 SysMgr 重启。
            put_str("[drvdemo] crash now\n");
            exit(1);
        }
        let req = libc::timespec { tv_sec: 0, tv_nsec: 500_000_000 };
        let _ = unsafe { libc::nanosleep(&req as *const libc::timespec, core::ptr::null_mut()) };
    }
}
