//! sh 键盘输入：从驱动输出共享环 "kbdout" 读（与 login 一致）。
//!
//! 键盘链路：IRQ1 → 内核 kbdchan → keybdmgr 解码 → kbdout 环 →
//! login/sh 按名 lookup(360) + attach(359) 轮询消费。
//! kbdout 布局：head(consumer 推进) tail(producer) cap data@16。

use libc;

fn syscall1(n: u64, a: u64) -> i64 {
    let r: i64;
    unsafe {
        core::arch::asm!("syscall", inlateout("rax") n => r, in("rdi") a, lateout("rcx") _, lateout("r11") _);
    }
    r
}

static mut KBD_PTR: *mut u8 = core::ptr::null_mut();

/// 懒初始化：按名查找并 attach "kbdout"。
fn kbdout_init() -> bool {
    unsafe {
        if !KBD_PTR.is_null() {
            return true;
        }
        let shm = syscall1(360, b"kbdout\0".as_ptr() as u64); // dsm_shm_lookup
        if shm <= 0 {
            return false;
        }
        let va = syscall1(359, shm as u64); // dsm_shm_attach
        if va <= 0 {
            return false;
        }
        KBD_PTR = va as *mut u8;
        true
    }
}

/// 从 kbdout 读一个字符；无输入返回 None。
pub fn kbd_char() -> Option<u8> {
    if !kbdout_init() {
        return None;
    }
    unsafe {
        let ptr = KBD_PTR;
        let head = core::ptr::read_volatile(ptr as *const u32);
        let tail = core::ptr::read_volatile((ptr as *const u32).add(1));
        if head == tail {
            return None;
        }
        let cap = core::ptr::read_volatile((ptr as *const u32).add(2)) as u32;
        let b = core::ptr::read_volatile(ptr.add(16 + (head & (cap - 1)) as usize));
        core::ptr::write_volatile(ptr as *mut u32, (head + 1) & (cap - 1));
        Some(b)
    }
}

/// kbdout 可用（登录会话后 keybdmgr 已就绪）。
pub fn kbd_ready() -> bool {
    kbdout_init()
}

/// 忙等 20ms（轮询节流，同 login）。
pub fn kbd_nsleep() {
    let req = libc::timespec { tv_sec: 0, tv_nsec: 20_000_000 };
    let _ = unsafe { libc::nanosleep(&req, core::ptr::null_mut()) };
}
