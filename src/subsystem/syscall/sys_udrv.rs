// src/subsystem/syscall/sys_udrv.rs — 用户态 USB 外设类驱动 syscall 面(root)
//
// 分层契约:xHCI 控制器驱动 + MSC 大容量存储类驱动在内核(与 AHCI 同层,
// 块层直连);本文件只服务用户态 USB 外设类驱动(usbdrv 服务,DSM):
//   HID_READ    弹出一份原始 HID 中断端点报表(IRQ 环;解码在类驱动)
//   INPUT_INJECT 类驱动解码后的输入注入内核路径(kbdout::feed/hidmouse)
//   DBG_PRINT   驱动调试串口(临时)

use super::{copy_from_user, copy_to_user, EFAULT, EINVAL, EPERM};

fn root_guard() -> i32 {
    if crate::security::current().is_root() {
        0
    } else {
        EPERM
    }
}

// -----------------------------------------------------------------------
// SYS_UDRV_HID_READ(kind_ptr, buf_ptr) -> i32(1=取到 0=无报表)
// -----------------------------------------------------------------------

pub(super) fn sys_udrv_hid_read(kind_ptr: u64, buf_ptr: u64) -> i32 {
    if root_guard() != 0 {
        return EPERM;
    }
    let mut kind = 0u32;
    let mut buf = [0u8; 8];
    if !crate::xhci::hid_report_pop(&mut kind, &mut buf) {
        return 0;
    }
    if copy_to_user(kind_ptr, &kind.to_le_bytes()).is_err() {
        return EFAULT;
    }
    if copy_to_user(buf_ptr, &buf).is_err() {
        return EFAULT;
    }
    1
}

// -----------------------------------------------------------------------
// SYS_UDRV_INPUT_INJECT(kind, ptr, len) -> i32
// -----------------------------------------------------------------------

pub(super) fn sys_udrv_input_inject(kind: u64, ptr: u64, len: u64) -> i32 {
    if root_guard() != 0 {
        return EPERM;
    }
    const MAX: usize = 8;
    if len == 0 || len > MAX as u64 {
        return EINVAL;
    }
    let mut buf = [0u8; MAX];
    if copy_from_user(ptr, &mut buf[..len as usize]).is_err() {
        return EFAULT;
    }
    // 取证:首笔注入打点(证明用户态 HID 链路通了;此后静默)
    static FIRST: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
    if FIRST.fetch_add(1, core::sync::atomic::Ordering::Relaxed) == 0 {
        crate::idt::serial_line("[UDRV] input_inject first report");
    }
    match kind {
        1 => {
            // 键盘:原始 Set-1 scancode 逐字节进 kbdout(与内核 HID 同语义)
            for i in 0..len as usize {
                crate::driver::kbdout::feed(buf[i]);
            }
            0
        }
        2 => {
            // 鼠标:8 字节绝对定位报表
            let mut report = [0u8; 8];
            report[..len as usize].copy_from_slice(&buf[..len as usize]);
            crate::driver::hidmouse::push_report(&report);
            0
        }
        _ => EINVAL,
    }
}

// -----------------------------------------------------------------------
// SYS_UDRV_DBG_PRINT(ptr, len) -> i32(临时调试通道:驱动 → COM1)
// -----------------------------------------------------------------------

pub(super) fn sys_udrv_dbg_print(ptr: u64, len: u32) -> i32 {
    if root_guard() != 0 {
        return EPERM;
    }
    if len == 0 || len > 512 {
        return EINVAL;
    }
    let mut buf = [0u8; 512];
    if copy_from_user(ptr, &mut buf[..len as usize]).is_err() {
        return EFAULT;
    }
    match core::str::from_utf8(&buf[..len as usize]) {
        Ok(s) => crate::idt::serial_write(s),
        Err(_) => return EINVAL,
    }
    0
}
