// kernel/src/syscall/sys_udrv.rs — 用户态 USB 外设类驱动 syscall 面(root)
//
// 分层契约:xHCI 控制器驱动 + MSC 大容量存储类驱动在内核(与 AHCI 同层,
// 块层直连);本文件只服务用户态 USB 外设类驱动(usbdrv 服务,devmgr):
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
    // 先登记等待者再 pop(压掉 pop-fail/push 的竞态窗口);虚假唤醒无害
    let pid = crate::sched::current_pid();
    let tid = crate::sched::current_tid();
    crate::kmod::hid_waiter_register(pid, tid);
    if crate::kmod::hid_report_pop(&mut kind, &mut buf) {
        if copy_to_user(kind_ptr, &kind.to_le_bytes()).is_err() {
            return EFAULT;
        }
        if copy_to_user(buf_ptr, &buf).is_err() {
            return EFAULT;
        }
        return 1;
    }
    // 空手:阻塞至报表到达(IRQ 唤醒)或 100ms 兜底超时。标记 Blocked 后
    // **必须 set_resched**——pick_next 只在 need_resched 时切换,否则 trap
    // 出口照常 iret,驱动立即再打 syscall → 百万次/秒风暴拖垮全系统。
    let dl_ns = crate::time::deadline_ns_from_ticks(crate::time::ticks().saturating_add(10));
    {
        let mut procs = crate::process::table_locked();
        if let Some(p) = procs.iter_mut().find(|p| p.pid == pid) {
            if let Some(t) = p.threads.iter_mut().find(|t| t.tid == tid) {
                t.sleep_until = dl_ns;
                t.state = crate::process::ThreadState::Blocked;
                // 锁序 2->3:进程表锁内注册定时器,无丢失唤醒窗口。
                // 先 cancel 再 add:hid_waiter_wake 的 IRQ 路径 cancel_for_try
                // 拿不到锁时残留条目会随重臂累积(虚假唤醒 + 堆无界增长),
                // 此处进程上下文拿完整锁清场,保证 ≤1 条活条目。
                crate::timer::cancel_for(pid, tid);
                crate::timer::add(dl_ns, pid, tid);
            }
        }
    }
    // tickless:重臂 one-shot 到兜底死线(否则空闲期可能无 tick 兜底)
    crate::sched::arm_timer_deadline_ns(dl_ns);
    crate::sched::schedule();
    0
}

// -----------------------------------------------------------------------
// SYS_UDRV_INPUT_INJECT(kind, ptr, len) -> i32
// -----------------------------------------------------------------------

/// 诊断：INPUT_INJECT 注入次数（键盘/鼠标输入链路在**内核侧**的唯一入口）。
pub static INJECT_COUNT: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

pub(super) fn sys_udrv_input_inject(kind: u64, ptr: u64, len: u64) -> i32 {
    INJECT_COUNT.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    // 统一中枢：输入链路第 2 段（类驱动注入）。
    crate::diag::record(crate::diag::Domain::Input, 2, kind, len, 0);
    if root_guard() != 0 {
        return EPERM;
    }
    // kind 1/2(键盘 scancode/鼠标 8B 报表)≤8;kind 3(UTF-8 注入)≤64。
    const MAX: usize = 8;
    const MAX_UTF8: usize = 64;
    if kind == 3 {
        if len == 0 || len > MAX_UTF8 as u64 {
            return EINVAL;
        }
        let mut buf = [0u8; MAX_UTF8];
        if copy_from_user(ptr, &mut buf[..len as usize]).is_err() {
            return EFAULT;
        }
        crate::driver::kbdout::feed_utf8(&buf[..len as usize]);
        return 0;
    }
    if len == 0 || len > MAX as u64 {
        return EINVAL;
    }
    let mut buf = [0u8; MAX];
    if copy_from_user(ptr, &mut buf[..len as usize]).is_err() {
        return EFAULT;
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
