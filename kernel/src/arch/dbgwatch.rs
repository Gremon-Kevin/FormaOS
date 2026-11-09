//! 硬件写断点：盯 trap 帧里的 `rip` 槽，抓「谁把返回帧写坏」。
//!
//! 现场（0005 §9.4 / §12.4）：`iretq` 偶尔弹出非法 CS（`error 0x580`）或
//! RIP 变成 `0x800a` 这类残值，但既有的 `validate_outgoing_frame` 只能
//! 证明**帧坏了**，说不出**是谁写的**。
//!
//! 做法：只在 **PID 1 的最外层 trap 帧** 上开一个 8 字节写断点
//! （DR0 指向 `frame.rip`，`DR7` = L0 + RW0=写 + LEN0=8，顺带覆盖 `cs`）。
//! 任何写入该槽的指令都会触发 #DB，`on_db` 把**写入者 RIP**（数据断点是
//! trap 语义，指向触发指令的下一条）与槽内新值一起打出来，然后重新布防，
//! 继续抓后续写入；离开最外层 trap 时撤销。
//!
//! 只在 PID 1 上布防：启动期崩溃现场固定是 init 的帧，其它进程布防会把
//! 每次系统调用都变成 #DB 风暴（ptrace 单步另有一套 EFLAGS.TF 机制）。

use core::arch::asm;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

const MAX_CPUS: usize = crate::gdt::MAX_CPUS;

/// 每核 trap 嵌套深度（判断"最外层"）。
static NEST: [AtomicU32; MAX_CPUS] = [const { AtomicU32::new(0) }; MAX_CPUS];
/// 每核正在监视的 `&frame.rip`（0 = 未布防）。
static SLOT: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];

#[inline]
fn cpu() -> Option<usize> {
    let c = crate::percpu::cpu_id() as usize;
    if c < MAX_CPUS {
        Some(c)
    } else {
        None
    }
}

/// 布防：DR0 = slot，DR7 = L0 | RW0=01(写) | LEN0=11(8 字节)。
#[inline]
unsafe fn arm_at(slot: u64) {
    if slot == 0 {
        return;
    }
    asm!("mov dr6, {}", in(reg) 0u64, options(nostack));
    asm!("mov dr0, {}", in(reg) slot, options(nostack));
    let dr7: u64 = 1 | (0b01 << 16) | (0b11 << 18);
    asm!("mov dr7, {}", in(reg) dr7, options(nostack));
    asm!("mov dr6, {}", in(reg) 0u64, options(nostack));
}

#[inline]
unsafe fn disarm() {
    asm!("mov dr7, {}", in(reg) 0u64, options(nostack));
    asm!("mov dr0, {}", in(reg) 0u64, options(nostack));
    asm!("mov dr6, {}", in(reg) 0u64, options(nostack));
}

/// trap 入口：最外层 trap 且是用户进程时布防。#DB 自身不布防（否则会丢掉
/// 被监视的那一帧）。
///
/// 2026-11-09：原来只盯 PID 1（"启动期崩溃现场固定是 init 的帧"）。还原后
/// 的现场已经变成 pid=4/5（usbdrv/tty），同一类坏帧，故放宽到所有用户进程
/// （pid != 0）。只在**最外层**布防，嵌套帧仍由外层监视。
pub fn enter(frame: u64, int_no: u64, pid: u32) {
    let Some(c) = cpu() else { return };
    let prev = NEST[c].fetch_add(1, Ordering::Relaxed);
    if prev == 0 && int_no != 1 && pid != 0 {
        let slot = frame + core::mem::offset_of!(crate::idt::TrapFrame, rip) as u64;
        SLOT[c].store(slot, Ordering::Relaxed);
        unsafe { arm_at(slot) };
    }
}

/// trap 出口：退到最外层时撤销。
pub fn leave() {
    let Some(c) = cpu() else { return };
    if NEST[c].fetch_sub(1, Ordering::Relaxed) == 1 {
        SLOT[c].store(0, Ordering::Relaxed);
        unsafe { disarm() };
    }
}

/// #DB：若命中的是我们布防的槽，打印写入者并重新布防，返回 true。
///
/// `writer_pc` 是 #DB 帧里的 RIP —— 数据断点是 trap 语义，指向上一条
/// （真正执行写入的）指令之后的位置。
pub fn on_db(writer_pc: u64) -> bool {
    let Some(c) = cpu() else { return false };
    let slot = SLOT[c].load(Ordering::Relaxed);
    if slot == 0 {
        return false;
    }
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let new_rip = unsafe { *(slot as *const u64) };
    let new_cs = unsafe { *((slot + 8) as *const u64) };
    // 与 validate_outgoing_frame 同一判据：只记录**非法**写入。正常写入
    // 有很多（sys_rtld_enter / 信号投递 / exec 都会改写用户返回帧），
    // 全都打印会把配额和信噪比都耗光。
    let cs_ok = new_cs == 0x08 || new_cs == 0x23;
    let kernel_rip_ok = new_cs != 0x08 || new_rip >= 0x10_0000;
    let user_rip_ok = new_cs != 0x23 || new_rip >= 0x1000;
    let bad = !(cs_ok && kernel_rip_ok && user_rip_ok);
    if bad && n < 12 {
        crate::idt::serial_line("[WP] BAD frame write caught");
        crate::idt::serial_hex_line("[WP] writer_pc=", writer_pc);
        crate::idt::serial_hex_line("[WP] new_rip=", new_rip);
        crate::idt::serial_hex_line("[WP] new_cs=", new_cs);
        crate::idt::serial_hex_line("[WP] pid=", crate::sched::current_pid() as u64);
        crate::idt::serial_hex_line("[WP] cpu=", c as u64);
    }
    // 继续盯着同一个槽，抓后续写入者（例如"先写坏 rip 再写坏 cs"）。
    unsafe { arm_at(slot) };
    true
}
