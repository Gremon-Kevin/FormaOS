#![feature(restricted_std)]


// ===== drvdemo：用户态驱动服务演示（M3 故障恢复闭环） =====
//
// 行为：
//   1. 经 SYS_DEVMGR_DRIVER_REGISTER(352) 注册为 user 驱动（class=Audio）
//   2. 每 500ms 心跳 touch（353）
//   3. 心跳 6 次后主动 exit(1)（模拟驱动崩溃）
//   SysMgr 检测到退出 → restart → 重新注册 → devmgr 看到 added 事件。
//
// 该程序证明：用户态驱动注册/心跳/注销链路 + 崩溃自动重启重绑定。
use libc;
// put_str/put_u64 统一来自 libsystem::util(2026-10-21 去重)。
use libsystem::util::{put_str, put_u64};

fn devmgr_register(name: &[u8], class: u32) -> i64 {
    unsafe { libsystem::api::driver_register(name.as_ptr() as *const libc::c_char, class) as i64 }
}
fn devmgr_heartbeat(slot: u64) -> i64 {
    unsafe { libsystem::api::driver_heartbeat(slot as u32) as i64 }
}
fn devmgr_set_state(slot: u64, state: u64) -> i64 {
    unsafe { libsystem::api::driver_set_state(slot as u32, state as u32) as i64 }
}
fn exit(code: i64) -> ! {
    unsafe { libc::exit(code as i32) }
}


fn main() {
    put_str("[drvdemo] user driver starting\n");
    let slot = devmgr_register(b"drvdemo\0", 6); // class=Audio
    if slot < 0 {
        put_str("[drvdemo] register failed err=");
        put_u64((-slot) as u64);
        put_str("\n");
        exit(1);
    }
    put_str("[drvdemo] registered slot=");
    put_u64(slot as u64);
    put_str("\n");
    let _ = devmgr_set_state(slot as u64, 2); // Ready

    let mut beats = 0u64;
    loop {
        beats += 1;
        if devmgr_heartbeat(slot as u64) < 0 {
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
