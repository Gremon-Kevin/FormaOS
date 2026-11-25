// kapi — usbdrv 与内核的 ABI 垫片(HID 外设类消费面)
//   hid_read / input_inject
//   driver_register / driver_set_state / driver_heartbeat(devmgr,devmgr)
//   dbg_print(调试串口;勿用 stdout——login 占 pts 后会挂死主循环)
//
// 2026-10-21 统一精简:forma_* 绑定不再本文件手抄 extern 块(与
// libsystem-sys::api 各自为政),统一引用单一声明源;时间/睡眠
// 改走 libc,Timespec 手抄结构删除。

#![allow(dead_code)]

use libsystem::api;

// ---- 时间 ----

pub fn now_ns() -> u64 {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    unsafe {
        if libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) != 0 {
            return 0;
        }
    }
    ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64
}

// ---- devmgr 设备模型(devmgr) ----

pub unsafe fn driver_register(name: *const u8, class: u32) -> i32 {
    api::driver_register(name as *const libc::c_char, class)
}

pub unsafe fn driver_set_state(slot: u32, state: u32) -> i32 {
    api::driver_set_state(slot, state)
}

pub unsafe fn driver_heartbeat(slot: u32) -> i32 {
    api::driver_heartbeat(slot)
}

// ---- HID 类消费面 ----

/// 弹出一份原始 HID 报表;返回 1=取到。
pub unsafe fn hid_read(kind: *mut u32, buf: *mut u8) -> i32 {
    api::udrv_hid_read(kind, buf)
}

/// 认领 HID 类能力（devmgr 启动时授予）。非 root 服务只有 claim 之后
/// 才能读报表/注入输入。
pub unsafe fn device_claim(bdf: u16) -> i32 {
    api::udrv_device_claim(bdf as u32) as i32
}

pub unsafe fn input_inject(kind: u32, data: &[u8]) -> i32 {
    api::udrv_input_inject(kind, data.as_ptr(), data.len())
}

// ---- 调试通道(真串口) ----

pub fn klog(s: &str) {
    unsafe {
        api::udrv_dbg_print(s.as_ptr(), s.len() as u32);
    }
}

/// 睡 n ms(内核定时器堆;不烧 CPU)。HID 报表在内核 IRQ 环缓冲,
/// 轮询间隔内不丢键。
pub fn sleep_ms(ms: u64) {
    let ts = libc::timespec {
        tv_sec: (ms / 1000) as i64,
        tv_nsec: ((ms % 1000) * 1_000_000) as i64,
    };
    unsafe {
        libc::nanosleep(&ts, core::ptr::null_mut());
    }
}
