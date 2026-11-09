//! 硬件写断点：盯 trap 帧里的 `rip` / `rsp` 槽，抓「谁把返回帧写坏」。
//!
//! 现场：`iretq` 弹出非法 CS/RIP，或 CPL3 中断帧里的用户 RSP 变成内核地址
//! （`#DF` 现场 `rsp=0xc567cc8`），但既有 `validate_outgoing_frame` 只能证明
//! **帧坏了**，说不出**是谁写的**。
//!
//! 做法：在最外层 trap 帧上开两个 8 字节写断点（DR0 = `frame.rip`，
//! DR1 = `frame.rsp`）。任何写入都会触发 #DB，`on_db` 把写入者 RIP 与
//! 槽内新值打出来。只在**非法值**上打印，避免信号投递等正常改写刷屏。

use core::arch::asm;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

const MAX_CPUS: usize = crate::gdt::MAX_CPUS;

/// 每核 trap 嵌套深度（判断"最外层"）。
static NEST: [AtomicU32; MAX_CPUS] = [const { AtomicU32::new(0) }; MAX_CPUS];
/// 每核正在监视的 `&frame.rip` / `&frame.rsp`（0 = 未布防）。
static SLOT_RIP: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];
static SLOT_RSP: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];

#[inline]
fn cpu() -> Option<usize> {
    let c = crate::percpu::cpu_id() as usize;
    if c < MAX_CPUS {
        Some(c)
    } else {
        None
    }
}

/// 布防：DR0=rip 槽、DR1=rsp 槽，均 8 字节写断点。
#[inline]
unsafe fn arm_at(rip_slot: u64, rsp_slot: u64) {
    if rip_slot == 0 || rsp_slot == 0 {
        return;
    }
    asm!("mov dr6, {}", in(reg) 0u64, options(nostack));
    asm!("mov dr0, {}", in(reg) rip_slot, options(nostack));
    asm!("mov dr1, {}", in(reg) rsp_slot, options(nostack));
    // L0|L1=1；RW0/RW1=01(写)；LEN0/LEN1=11(8 字节)。
    let dr7: u64 = 0b11 | (0b01 << 16) | (0b11 << 18) | (0b01 << 20) | (0b11 << 22);
    asm!("mov dr7, {}", in(reg) dr7, options(nostack));
    asm!("mov dr6, {}", in(reg) 0u64, options(nostack));
}

#[inline]
unsafe fn disarm() {
    asm!("mov dr7, {}", in(reg) 0u64, options(nostack));
    asm!("mov dr0, {}", in(reg) 0u64, options(nostack));
    asm!("mov dr1, {}", in(reg) 0u64, options(nostack));
    asm!("mov dr6, {}", in(reg) 0u64, options(nostack));
}

/// trap 入口：最外层 trap 且是用户进程时布防。#DB 自身不布防。
pub fn enter(frame: u64, int_no: u64, pid: u32) {
    let Some(c) = cpu() else { return };
    let prev = NEST[c].fetch_add(1, Ordering::Relaxed);
    if prev == 0 && int_no != 1 && pid != 0 {
        let rip = frame + core::mem::offset_of!(crate::idt::TrapFrame, rip) as u64;
        let rsp = frame + core::mem::offset_of!(crate::idt::TrapFrame, rsp) as u64;
        SLOT_RIP[c].store(rip, Ordering::Relaxed);
        SLOT_RSP[c].store(rsp, Ordering::Relaxed);
        unsafe { arm_at(rip, rsp) };
    }
}

/// trap 出口：退到最外层时撤销。
pub fn leave() {
    let Some(c) = cpu() else { return };
    if NEST[c].fetch_sub(1, Ordering::Relaxed) == 1 {
        SLOT_RIP[c].store(0, Ordering::Relaxed);
        SLOT_RSP[c].store(0, Ordering::Relaxed);
        unsafe { disarm() };
    }
}

/// #DB：若命中的是我们布防的槽，打印写入者并重新布防，返回 true。
pub fn on_db(writer_pc: u64) -> bool {
    let Some(c) = cpu() else { return false };
    let rip_slot = SLOT_RIP[c].load(Ordering::Relaxed);
    let rsp_slot = SLOT_RSP[c].load(Ordering::Relaxed);
    if rip_slot == 0 || rsp_slot == 0 {
        return false;
    }
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let new_rip = unsafe { *(rip_slot as *const u64) };
    let new_cs = unsafe { *((rip_slot + 8) as *const u64) };
    let new_rsp = unsafe { *(rsp_slot as *const u64) };
    // 与 validate_outgoing_frame 同一判据：只记录**非法**写入。
    let cs_ok = new_cs == 0x08 || new_cs == 0x23;
    let kernel_rip_ok = new_cs != 0x08 || new_rip >= 0x10_0000;
    let user_rip_ok = new_cs != 0x23 || new_rip >= 0x1000;
    // 用户 RSP 必须落在用户区（>= USER_BASE）；内核帧不检查 rsp。
    let rsp_ok = new_cs != 0x23 || new_rsp >= crate::vmm::USER_BASE;
    let bad = !(cs_ok && kernel_rip_ok && user_rip_ok && rsp_ok);
    if bad && n < 16 {
        crate::idt::serial_line("[WP] BAD frame write caught");
        crate::idt::serial_hex_line("[WP] writer_pc=", writer_pc);
        crate::idt::serial_hex_line("[WP] new_rip=", new_rip);
        crate::idt::serial_hex_line("[WP] new_cs=", new_cs);
        crate::idt::serial_hex_line("[WP] new_rsp=", new_rsp);
        crate::idt::serial_hex_line("[WP] pid=", crate::sched::current_pid() as u64);
        crate::idt::serial_hex_line("[WP] cpu=", c as u64);
    }
    unsafe { arm_at(rip_slot, rsp_slot) };
    true
}
