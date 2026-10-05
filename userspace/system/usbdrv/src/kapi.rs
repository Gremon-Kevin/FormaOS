// kapi — usbdrv 与内核的 ABI 垫片(HID 外设类消费面)
//   hid_read / input_inject
//   driver_register / driver_set_state / driver_heartbeat(DSM,devmgr)
//   dbg_print(调试串口;勿用 stdout——login 占 pts 后会挂死主循环)

#![allow(dead_code, static_mut_refs)]

use alloc::vec::Vec;

// ---- 时间 ----

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Timespec {
    pub tv_sec: isize,
    pub tv_nsec: isize,
}

pub fn now_ns() -> u64 {
    unsafe {
        let mut ts = Timespec { tv_sec: 0, tv_nsec: 0 };
        if clock_gettime(1, &mut ts) != 0 {
            return 0;
        }
        ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64
    }
}

// ---- DSM 设备模型(devmgr) ----

pub unsafe fn driver_register(name: *const u8, class: u32) -> i32 {
    forma_driver_register(name, class)
}

pub unsafe fn driver_set_state(slot: u32, state: u32) -> i32 {
    forma_driver_set_state(slot, state)
}

pub unsafe fn driver_heartbeat(slot: u32) -> i32 {
    forma_driver_heartbeat(slot)
}

// ---- HID 类消费面 ----

/// 弹出一份原始 HID 报表;返回 1=取到。
pub unsafe fn hid_read(kind: *mut u32, buf: *mut u8) -> i32 {
    forma_udrv_hid_read(kind, buf)
}

pub unsafe fn input_inject(kind: u32, data: &[u8]) -> i32 {
    forma_udrv_input_inject(kind, data.as_ptr(), data.len())
}

// ---- 调试通道(真串口) ----

pub fn klog(s: &str) {
    unsafe {
        forma_udrv_dbg_print(s.as_ptr(), s.len() as u32);
    }
}

extern "C" {
    fn clock_gettime(clk: i32, ts: *mut Timespec) -> i32;
    fn nanosleep(req: *const Timespec, rem: *mut Timespec) -> i32;
    fn forma_udrv_hid_read(kind: *mut u32, buf: *mut u8) -> i32;
    fn forma_udrv_input_inject(kind: u32, ptr: *const u8, len: usize) -> i32;
    fn forma_udrv_dbg_print(buf: *const u8, len: u32) -> i32;
    fn forma_driver_register(name: *const u8, class: u32) -> i32;
    fn forma_driver_set_state(slot: u32, state: u32) -> i32;
    fn forma_driver_heartbeat(slot: u32) -> i32;
}

/// 睡 n ms(内核定时器堆;不烧 CPU)。HID 报表在内核 IRQ 环缓冲,
/// 轮询间隔内不丢键。
pub fn sleep_ms(ms: u64) {
    let ts = Timespec { tv_sec: (ms / 1000) as isize, tv_nsec: ((ms % 1000) * 1_000_000) as isize };
    unsafe {
        nanosleep(&ts, core::ptr::null_mut());
    }
}
