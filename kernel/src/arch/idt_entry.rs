// IRQ / syscall entry: unified trap stub
//
// All entries (IRQ0 timer, serial IRQ4, MSI vectors, int 0x80 syscall) share one
// assembly stub that:
//   1. pushes a synthetic "int_no" so the Rust handler knows the source,
//   2. pushes all 15 GPRs (no pusha in long mode) → a full TrapFrame on the
//      current thread's kernel stack,
//   3. calls trap_handler(&frame) which dispatches and, at the end, calls
//      sched::pick_next(rsp) to (optionally) switch to another thread by
//      returning that thread's saved kernel-stack RSP,
//   4. restores RSP to the returned value, pops regs, and iretq's.
//
// x86_64 iretq ALWAYS pops rip/cs/rflags/rsp/ss (unlike 32-bit, which only
// pops rsp/ss on a privilege change), so the TrapFrame is a fixed shape.
// -----------------------------------------------------------------------

use super::setup::pic_eoi;

core::arch::global_asm!(
    ".intel_syntax noprefix",
    ".section .text",
    ".global irq0_stub",
    "irq0_stub:",
    "    push 32",
    "    jmp trap_common",
    ".global irq33_quiet_stub",
    "irq33_quiet_stub:",
    "    push 33",
    "    jmp trap_common",
    ".global irq4_stub",
    "irq4_stub:",
    "    push 36",
    "    jmp trap_common",
    ".global irq9_stub",
    "irq9_stub:",
    "    push 41",
    "    jmp trap_common",
    ".global irq10_stub",
    "irq10_stub:",
    "    push 42",
    "    jmp trap_common",
    ".global irq11_stub",
    "irq11_stub:",
    "    push 43",
    "    jmp trap_common",
    ".global irq_msix_stub",
    "irq_msix_stub:",
    "    push 64",
    "    jmp trap_common",
    ".global irq_msix_stub2",
    "irq_msix_stub2:",
    "    push 65",
    "    jmp trap_common",
    ".global irq_msix_stub3",
    "irq_msix_stub3:",
    "    push 66",
    "    jmp trap_common",
    ".global irq_ahci_msi_stub",
    "irq_ahci_msi_stub:",
    "    push 67",
    "    jmp trap_common",
    ".global irq_xhci_msi_stub",
    "irq_xhci_msi_stub:",
    "    push 68",
    "    jmp trap_common",
    ".global irq_virtio_net_msi_stub",
    "irq_virtio_net_msi_stub:",
    "    push 69",
    "    jmp trap_common",
    ".global irq_apic_timer_stub",
    "irq_apic_timer_stub:",
    // AP 的 LAPIC timer / 跨核唤醒 IPI（vector 40）统一走 trap_common：
    // 与 PIT 相同的完整 TrapFrame 布局，让 ring-3 抢占走 pick_next，
    // 也让 idle 唤醒能在 trap_handler 里直接切到新入队线程。
    "    push 40",
    "    jmp trap_common",
    // -------------------------------------------------------------------
    // syscall/sysret 快速路径入口（由 IA32_LSTAR 指向）
    //
    // 进入时（CPU 自动）: RCX=用户RIP, R11=用户RFLAGS, RSP=用户栈(未切),
    //   IF 已按 FMASK 清零, GS=用户GS。
    //
    // 策略：构造一个与 int 0x80 完全一致的 TrapFrame，然后 `jmp trap_common`
    //   汇入唯一的通用后半段（压 15 GPR → trap_handler → pop → iretq）。
    //   关键：只在“获取内核栈”这一瞬使用 swapgs，取到栈后立即 swapgs 换回，
    //   使本路径与中断路径共享同一个不含 swapgs 的 iretq 出口。否则 pick_next
    //   在“有 swapgs 的 syscall 出口”与“无 swapgs 的中断出口”之间切换线程时，
    //   swapgs 无法配对，会导致用户/内核 GS 错乱累积。
    //
    // 用户 ABI（System-V 风格）: rax=nr, 参数 rdi,rsi,rdx,r10,r8,r9。
    //   rcx/r11 被 syscall 指令占用，第4参数用 r10（与 Linux 一致）。
    //   本路径用 int_no=0x81 标记；trap_handler 据此按 System-V 寄存器取参，
    //   **不修改**任何用户参数寄存器。这一点对 block_and_restart 重放 syscall
    //   至关重要：重放时 iretq 会从帧里恢复用户寄存器，若建帧前搬动 rsi/rcx，
    //   则恢复出的 rsi/rcx 已被污染，再次执行 syscall 会读到错误参数。
    // -------------------------------------------------------------------
    ".global exc_pf_stub",
    "exc_pf_stub:",
    // save error_code to global G_PF_ERROR (Rust symbol), then discard
    "    mov rax, [rsp]",
    "    mov qword ptr [rip + G_PF_ERROR], rax",
    "    add rsp, 8",
    "    push 14",
    "    jmp trap_common",
    ".global exc_gp_stub",
    "exc_gp_stub:",
    "    mov rax, [rsp]",
    "    mov qword ptr [rip + G_PF_ERROR], rax",
    "    add rsp, 8",
    "    push 13",
    "    jmp trap_common",
    ".global exc_bp_stub",
    "exc_bp_stub:",
    "    push 3",
    "    jmp trap_common",
    ".global exc_db_stub",
    "exc_db_stub:",
    "    push 1",
    "    jmp trap_common",
    ".global syscall_entry",
    "syscall_entry:",
    "    swapgs",             // GS 暂切内核 per-CPU
    "    mov gs:[0x08], rsp", // 暂存用户 RSP -> percpu.user_rsp_save
    "    mov rsp, gs:[0x00]", // 切到内核栈顶 (percpu.kernel_rsp)
    // 构造 CPU 帧部分（iretq 需要的 5 个字段, 从高到低压）: SS, RSP, RFLAGS, CS, RIP
    "    push 0x1B",      // SS = USER_DATA_SEL (0x18|3)
    "    push gs:[0x08]", // RSP = 保存的用户栈
    "    swapgs",         // 立即换回用户 GS —— 出口不再需要 swapgs
    "    push r11",       // RFLAGS = 用户 r11
    "    push 0x23",      // CS = USER_CODE_SEL (0x20|3)
    "    push rcx",       // RIP = 用户 rcx
    "    push 0x81",      // int_no = 0x81 —— syscall/sysret 专用标记
    // 关键：不再破坏用户参数寄存器。所有 15 GPR 原样入帧，trap_handler 依据
    //   int_no==0x81 按 System-V 约定 (rdi/rsi/rdx/r10/r8/r9) 取参。这样
    //   block_and_restart 重放 syscall 时，iretq 恢复的是**原始**用户寄存器，
    //   syscall_entry 再次读到正确的 rdi/rsi/rdx，参数不丢失。
    "    jmp trap_common", // 汇入通用后半段（压 GPR / dispatch / iretq）
    "trap_common:",
    // Save all 15 GPRs in a fixed order (r15 first / highest addr, rax last
    // at RSP).  This matches the TrapFrame layout below.
    "    push rax",
    "    push rbx",
    "    push rcx",
    "    push rdx",
    "    push rsi",
    "    push rdi",
    "    push rbp",
    "    push r8",
    "    push r9",
    "    push r10",
    "    push r11",
    "    push r12",
    "    push r13",
    "    push r14",
    "    push r15",
    // The saved frame contains 21 qwords. SysV requires RSP % 16 == 0 at the
    // call site (the call itself pushes 8, so the callee enters at %16 == 8).
    // After 5 CPU-pushed qwords + int_no + 15 GPRs RSP is %16 == 8 here, so
    // reserve one alignment slot. Frame pointer (rdi) stays the original RSP;
    // the return value in rax is still the frame base restored by `mov rsp,rax`.
    "    mov rdi, rsp",      // rdi = &TrapFrame (System-V arg1)
    "    sub rsp, 8",        // alignment slot: RSP % 16 == 0 before call
    "    call trap_handler", // returns RSP to restore in rax
    "    mov rsp, rax",      // switch to (possibly different) kernel stack
    "    pop r15",
    "    pop r14",
    "    pop r13",
    "    pop r12",
    "    pop r11",
    "    pop r10",
    "    pop r9",
    "    pop r8",
    "    pop rbp",
    "    pop rdi",
    "    pop rsi",
    "    pop rdx",
    "    pop rcx",
    "    pop rbx",
    "    pop rax",
    "    add rsp, 8", // discard int_no
    "    iretq",
    ".att_syntax prefix",
);

extern "C" {
    pub(super) fn exc_bp_stub();
    pub(super) fn exc_db_stub();
    pub(super) fn irq0_stub();
    pub(super) fn irq33_quiet_stub();
    pub(super) fn irq4_stub();
    pub(super) fn irq9_stub();
    pub(super) fn irq10_stub();
    pub(super) fn irq11_stub();
    pub(super) fn irq_msix_stub();
    pub(super) fn irq_msix_stub2();
    pub(super) fn irq_msix_stub3();
    pub(super) fn irq_ahci_msi_stub();
    pub(super) fn irq_xhci_msi_stub();
    pub(super) fn irq_virtio_net_msi_stub();
    pub(super) fn irq_apic_timer_stub();
    pub(super) fn syscall_entry();
}

// TrapFrame as laid out by trap_common (low → high address).
// rax is pushed last (lowest addr, at RSP); r15 pushed first (highest).
#[repr(C)]
pub struct TrapFrame {
    pub r15: u64,
    pub r14: u64,
    pub r13: u64,
    pub r12: u64,
    pub r11: u64,
    pub r10: u64,
    pub r9: u64,
    pub r8: u64,
    pub rbp: u64,
    pub rdi: u64,
    pub rsi: u64,
    pub rdx: u64,
    pub rcx: u64,
    pub rbx: u64,
    pub rax: u64,
    // pushed by stub
    pub int_no: u64,
    // pushed by CPU (always, in long mode)
    pub rip: u64,
    pub cs: u64,
    pub rflags: u64,
    pub rsp: u64,
    pub ss: u64,
}

/// 每核最后一条 trap 的 (int_no, 被中断的 RIP)——用于某核"不再进定时器"时看它停在哪。
pub static LAST_TRAP_INT: [core::sync::atomic::AtomicU64; crate::gdt::MAX_CPUS] =
    [const { core::sync::atomic::AtomicU64::new(0) }; crate::gdt::MAX_CPUS];
pub static LAST_TRAP_RIP: [core::sync::atomic::AtomicU64; crate::gdt::MAX_CPUS] =
    [const { core::sync::atomic::AtomicU64::new(0) }; crate::gdt::MAX_CPUS];

/// trap 收尾段阶段号（0 = 不在 trap 路径里）：
///   1 入口 → 2 dispatch 之后 → 3 deliver_signals 之后
///   → 4 pick_next 之前 → 5 pick_next 之后 → 6 出帧校验之后（即将 iretq）
/// 某核卡死在 IF=0 时，由别的核用这个号说出它停在哪一步。
pub static EPI_STAGE: [core::sync::atomic::AtomicU64; crate::gdt::MAX_CPUS] =
    [const { core::sync::atomic::AtomicU64::new(0) }; crate::gdt::MAX_CPUS];

#[inline]
fn epi(cpu: usize, stage: u64) {
    if cpu < crate::gdt::MAX_CPUS {
        EPI_STAGE[cpu].store(stage, core::sync::atomic::Ordering::Relaxed);
    }
}

/// 内核栈溢出哨兵：栈底 guard 帧之上写有固定 magic。只在当前栈确实是
/// 进程内核栈（PMM 有 kstack 标记）时检查，bootstrap/idle 栈跳过。
fn check_kstack_guard() {
    let top = crate::gdt::kernel_stack();
    let Some(phys) = crate::vmm::win_to_phys(top) else {
        return;
    };
    let base = phys.saturating_sub(
        (crate::process::KSTACK_FRAMES * crate::pmm::PAGE_SIZE) as u64,
    );
    if !crate::pmm::kstack_frame_marked_in(base) {
        return;
    }
    let magic = unsafe { core::ptr::read_volatile(crate::vmm::phys_win(base) as *const u64) };
    if magic != crate::pmm::KSTACK_GUARD_MAGIC {
        crate::idt::serial_line("[STACK] guard corrupted: kernel stack overflow");
        loop {
            unsafe { core::arch::asm!("cli; hlt") }
        }
    }
}

/// trap 帧是否落在本核**当前线程登记的内核栈**内？不在就说明 RSP/控制流
/// 已经跑到别的栈（双核共栈、野跳、栈被回收复用）。只记录前 8 次，打印
/// 帧附近的返回地址链（只认内核镜像内地址），用于定位"谁把 RSP 写飞"。
fn check_kstack_consistency(frame: *mut TrapFrame, int_no: u64, rip: u64, cs: u64) {
    // 只对"用户态 → 内核"的中断有意义：此时硬件必须用 TSS.rsp0 切栈，
    // 帧一定落在本线程登记的内核栈上。内核态（cs=0x08）中断不切栈，帧
    // 就在当前正在用的栈上——可能是 bootstrap/idle 栈，CUR_KSTACK 指向
    // 线程栈并不矛盾（实测 CPU1 的 timer 中断就是这种，属误报）。
    if cs != 0x23 {
        return;
    }
    let cpu = crate::percpu::cpu_id() as usize;
    if cpu >= crate::gdt::MAX_CPUS {
        return;
    }
    let cur = crate::sched::CUR_KSTACK[cpu].load(core::sync::atomic::Ordering::Relaxed);
    if cur == 0 || !crate::pmm::kstack_frame_marked_in(cur) {
        return; // bootstrap/idle/worker：没有登记栈，跳过
    }
    let total = (crate::process::KSTACK_TOTAL_FRAMES * crate::pmm::PAGE_SIZE) as u64;
    // TSS.rsp0 必须与 CUR_KSTACK 描述的是同一块栈；不一致说明当前在
    // idle/worker 栈上，跳过（避免误报）。
    let Some(top_phys) = crate::vmm::win_to_phys(crate::gdt::kernel_stack()) else {
        return;
    };
    if top_phys != cur.saturating_add(total) {
        return;
    }
    let Some(phys) = crate::vmm::win_to_phys(frame as u64) else {
        return;
    };
    if phys >= cur && phys < cur.saturating_add(total) {
        return;
    }
    use core::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    if N.fetch_add(1, Ordering::Relaxed) >= 8 {
        return;
    }
    crate::idt::serial_line("[STACK] trap frame outside current kstack");
    crate::idt::serial_hex_line("[STACK] cpu=", cpu as u64);
    crate::idt::serial_hex_line("[STACK] frame_phys=", phys);
    crate::idt::serial_hex_line("[STACK] cur_kstack=", cur);
    crate::idt::serial_hex_line("[STACK] krsp=", crate::percpu::kernel_rsp());
    crate::idt::serial_hex_line("[STACK] tss=", crate::gdt::kernel_stack());
    crate::idt::serial_hex_line("[STACK] int=", int_no);
    crate::idt::serial_hex_line("[STACK] rip=", rip);
    crate::idt::serial_hex_line("[STACK] cs=", cs);
    crate::idt::serial_hex_line(
        "[STACK] pid|tid=",
        ((crate::sched::current_pid() as u64) << 32)
            | crate::sched::current_tid() as u64,
    );
    // 只读帧所在页内的返回地址，避免跨到未映射页再触发二次异常。
    let off_in_page = (frame as u64) & 0xFFF;
    let max_q = ((0x1000u64 - off_in_page) / 8).min(32u64);
    crate::idt::serial_line("[STACK] chain (kernel-image returns):");
    for i in 0..max_q {
        let v = unsafe { core::ptr::read_volatile((frame as u64 + i * 8) as *const u64) };
        if let Some(off) = crate::boot_info::kernel_image_offset(v) {
            crate::idt::serial_hex_line("[STACK]  ret+", off);
        }
    }
}

#[no_mangle]
extern "C" fn trap_handler(frame: *mut TrapFrame) -> u64 {
    check_kstack_guard();
    let f = unsafe { &mut *frame };
    check_kstack_consistency(frame, f.int_no, f.rip, f.cs);
    // 注：这里曾试过"KERNEL_GS_BASE 高 16 位不是 0xffff 就报错"的 swapgs
    // 失衡检测，实测**通过的启动里也报 32 次** —— per-CPU 基址在 identity
    // 映射的低地址区（0x0c5…）本来就合法，判据不成立，已移除。
    // 若再查 swapgs 失衡，正确做法是维护一张"已知 per-CPU 基址"表做**成员
    // 判定**，而不是按地址范围猜（0005 §12.13）。
    // 现场（smp>=3 内存破坏）：`[LOCK] slow` 里 owner 字段是 0xffff8000
    // （内核栈地址的**高半**）、waiter_cpu 是 0x000054c6375adbd8 这种
    // **用户栈形态**的地址 —— 指向"指针的一半被写进错误位置"或
    // `percpu::cpu_id()` 读到垃圾，两种情况都值得再查。
    // 记录本核最后一条 trap（向量 + 被中断的 RIP）：某核"不再进定时器"时，
    // 由别的核把它停在哪里打出来（见 syscall::watchdog_check）。
    {
        let c = crate::percpu::cpu_id() as usize;
        if c < crate::gdt::MAX_CPUS {
            LAST_TRAP_INT[c].store(f.int_no, core::sync::atomic::Ordering::Relaxed);
            LAST_TRAP_RIP[c].store(f.rip, core::sync::atomic::Ordering::Relaxed);
            epi(c, 1);
        }
    }
    // 硬件写断点：盯 PID 1 最外层 trap 帧的 rip/cs 槽（见 arch/dbgwatch.rs）。
    crate::dbgwatch::enter(frame as u64, f.int_no, crate::sched::current_pid());
    // 诊断（2026-10-28）：入口帧的 CS 只可能是 0x08（内核）或 0x23（用户）——
    // 这两个字节由 CPU 压栈。若入口就已经非法，说明压栈用的内核栈本身不对
    // （RSP0 / percpu.kernel_rsp 被踩），而不是后面的处理把帧写坏了。
    {
        use core::sync::atomic::{AtomicU32, Ordering};
        static ENTRY_N: AtomicU32 = AtomicU32::new(0);
        if f.cs != 0x08 && f.cs != 0x23 && ENTRY_N.fetch_add(1, Ordering::Relaxed) < 4 {
            unsafe {
                crate::idt::serial_line(&alloc::format!(
                    "[TRAP] ENTRY-BAD {}",
                    describe_frame(frame as u64, frame as u64)
                ));
            }
        }
    }
    // 运行速度关键：这里**不再**切到内核页目录。
    //
    // 用户 PD（create_user_pd）已经把内核高半区（PML4[256..512]）和 MMIO
    // 嫁接（PDPT[3]）都映射进来了，内核态代码访问内核数据走的就是高半区，
    // 在用户 CR3 下同样有效。切到 KERN_PML4 再切回来意味着每个系统调用
    // 两次写 CR3（其中返回那次还带 TLB 刷新），把用户进程的 TLB 项全部
    // 作废——实测 syscall 13.3µs，是运行速度的最大单项开销。
    //
    // 不切之后，`pick_next` 里的 restore_current_address_space 会看到
    // "目标就是当前 CR3"直接跳过，一次 CR3 写都没有。
    //
    // 依赖前提：内核态在 trap 路径上不访问低 1GiB 恒等映射。低恒等区只有
    // 引导期代码在用；trap 路径的物理内存访问统一走 phys_win（高半区）。
    let _ = f.cs;
    match f.int_no {
        32 => {
            let _tc = crate::time::ticks();
            // P6-2: BSP 时钟由 PIT 驱动（IOAPIC GSI2 → vector 32）。LAPIC 需 EOI
            // 清 ISR，否则同 vector 后续中断被抑制（8259 已 mask，pic_eoi 仅兜底）。
            // PIT 是**可靠**的 100Hz 系统 tick（LAPIC one-shot 即使丢失也不会
            // 让时间停摆，故保留它）；vector 40 只负责排空到期定时器 + 重臂。
            crate::sched::tick();
            crate::apic::eoi();
            pic_eoi(0);
        }
        33 => {
            // IRQ1(PS/2 键盘)已随 PS/2 移除而注销:usb-kbd 是唯一键盘通路
            // (xHCI HID → kbdout::feed)。IOAPIC 侧 GSI1 同步掩蔽(ioapic.rs)。
            let _ = f.int_no;
            crate::apic::eoi();
            pic_eoi(1);
        }
        36 => {
                        // COM1 RX：读 LSR 直到无数据就绪，字节进串口输入共享通道。
            // 字节进串口输入共享通道，tty 经行规程消费。
            loop {
                let lsr = unsafe { crate::io::inb(0x3F8 + 5) };
                if lsr & 1 == 0 {
                    break;
                }
                let b = unsafe { crate::io::inb(0x3F8) };
                crate::driver::uartchan::push(b);
            }
            crate::syscall::wake_stdin_readers();
            // 同 IRQ1:IOAPIC 路径经 LAPIC 交付,漏 EOI 会抑制后续同向量。
            crate::apic::eoi();
            pic_eoi(4);
        }
        40 => {
            // BSP/AP 共用 LAPIC one-shot（tickless）。P6 起 PIT 停用，
            // BSP 也走完整 sched::tick()（墙钟/时间片/timer 唤醒/重臂），
            // AP 走 tick_ap（不含 pop_due，其 timer 由本核 tick_ap 重臂）。
            crate::apic::timer_tick();
            if crate::percpu::cpu_id() == 0 {
                crate::sched::tick();
            } else {
                crate::sched::tick_ap();
            }
            crate::apic::eoi();
            crate::sched::idle_wakeup_check();
        }
        41 | 42 | 43 => {
            // 驱动中断（kmod 注册制：ahci/virtio_gpu 各自按向量登记）。
            // INTx 兜底经 IOAPIC→LAPIC 交付：漏 LAPIC EOI 会把 ISR 位
            // 留置，同向量后续中断全被抑制（与向量 32 同机制）；pic_eoi
            // 仅 8259 侧兜底。双 EOI 与 32/33/IRQ4 分支同构。
            crate::kmod::irq_dispatch(f.int_no as u8);
            crate::apic::eoi();
            pic_eoi((f.int_no - 32) as u8);
        }
        64 | 65 | 66 => {
            crate::kmod::irq_dispatch(f.int_no as u8);
            crate::apic::eoi();
        }
        67 => {
            crate::kmod::irq_dispatch(f.int_no as u8);
            crate::apic::eoi();
        }
        68 => {
            // xHCI MSI:控制器驱动(kmod),事件环排空 + HID 报表入环。
            crate::kmod::irq_dispatch(f.int_no as u8);
            crate::apic::eoi();
        }
        69 => {
            // virtio-net MSI-X(表项 0,rx/tx 共享):排空 used 环。
            crate::kmod::irq_dispatch(f.int_no as u8);
            crate::apic::eoi();
        }
        0x80 => {
            if crate::sched::current_pid() == 7 {
            }
            crate::syscall::set_current_trapframe(frame as u64);
            if crate::syscall::ptrace_syscall_enter(frame) {
                f.rax = (crate::syscall::EINTR as i64) as u64;
            } else {
                crate::syscall::watch_enter(f.rax, f.rip);
                let ret = crate::syscall::dispatch(f.rax, f.rbx, f.rcx, f.rdx, f.rsi, f.rdi, f.rbp);
                crate::syscall::watch_leave();
                // rpc replay: svc_wait rewound rip-2 and yielded;
                // write back the original syscall number so the
                // userland replay (iret to rip-2) re-enters with the
                // correct nr in rax.
                let rp = crate::syscall::take_replay_nr();
                f.rax = if rp != 0 { rp } else { ret };
            }
        }
        0x81 => {
            if crate::sched::current_pid() == 7 {
            }
            crate::syscall::set_current_trapframe(frame as u64);
            if crate::syscall::ptrace_syscall_enter(frame) {
                f.rax = (crate::syscall::EINTR as i64) as u64;
            } else {
                // 看门狗登记：本核正在内核里执行哪个 syscall（见 syscall.rs）。
                crate::syscall::watch_enter(f.rax, f.rip);
                let ret = crate::syscall::dispatch(f.rax, f.rdi, f.rsi, f.rdx, f.r10, f.r8, f.r9);
                crate::syscall::watch_leave();
                let rp = crate::syscall::take_replay_nr();
                f.rax = if rp != 0 { rp } else { ret };
            }
        }
        3 | 1 => {
            // 硬件写断点优先：命中我们布防的 trap 帧槽位时，先取证再按普通
            // 中断返回（不能落进下面的 ptrace/gdbstub 路径，那会改写 rflags）。
            if f.int_no == 1 && crate::dbgwatch::on_db(f.rip) {
            } else {
            // 先检查是否是 ptrace 单步（trace_mode==3）
            let pid = crate::sched::current_pid();
            let is_ptrace_ss = {
                let procs = crate::process::table_locked();
                procs.iter().find(|p| p.pid == pid).map(|p| p.trace_mode == 3).unwrap_or(false)
            };
            if is_ptrace_ss {
                // ptrace 单步：保存寄存器，停在 tracer 前
                let regs = [
                    f.r15, f.r14, f.r13, f.r12, f.rbp, f.rbx,
                    f.r11, f.r10, f.r9, f.r8,
                    f.rax, f.rcx, f.rdx, f.rsi, f.rdi,
                    f.rax,
                    f.rip, f.cs, f.rflags, f.rsp, f.ss,
                    0, 0, 0, 0, 0, 0,
                ];
                let tracer_pid = {
                    let mut procs = crate::process::table_locked();
                    let p = procs.iter_mut().find(|p| p.pid == pid);
                    match p {
                        Some(p) => {
                            p.ptrace_regs = regs;
                            p.trace_mode = 2;
                            p.trace_reported = false;
                            p.tracer
                        }
                        None => 0,
                    }
                };
                if tracer_pid != 0 {
                    crate::sched::wake_thread(tracer_pid as u32, 0);
                    // 自旋让出，等 tracer 发 CONT/SYSCALL/SINGLESTEP/DETACH
                    loop {
                        let mode = crate::process::table_locked()
                            .iter().find(|p| p.pid == pid).map(|p| p.trace_mode).unwrap_or(0);
                        if mode != 2 { break; }
                        crate::sched::yield_current();
                    }
                    // 如果 tracer 发了 SINGLESTEP（mode=3），恢复时置 TF
                    if crate::process::table_locked()
                        .iter().find(|p| p.pid == pid).map(|p| p.trace_mode == 3).unwrap_or(false) {
                        f.rflags |= 0x100;
                    }
                }
            } else if f.cs & 3 == 3 {
                // C-01：ring-3 #DB/#BP 绝不允许进入内核 gdb stub（未认证的
                // 串口调试口可读写任意内核内存且会永久阻塞）。按 SIGTRAP
                // 投递给进程：出口 deliver_signals 调 handler，SIG_DFL 则
                // 以 128+SIGTRAP 终止该进程。已挂 tracer 的单步分支在上方。
                let mut procs = crate::process::table_locked();
                if let Some(p) = procs.iter_mut().find(|p| p.pid == pid) {
                    p.sig_pending |= 1u64 << 5; // SIGTRAP
                }
            } else if !code_ptr_valid(f.rip, f.cs) {
                // 内核态 #BP 且 RIP 不在合法代码区：这不是真的断点，而是
                // 控制流已经跑到非法地址（典型：被写坏的返回地址落进
                // 0x8000 AP trampoline 死页，现场 RIP=0x8019/0x800a）。
                // **绝不进 gdb stub**——那是未认证调试口，且会永久等客户端。
                // 直接留完整现场并停机，供自动化 harness 抓取。
                super::traps::crash_dump(
                    crate::err::Code::ExcBp,
                    "#BP rip outside code (wild jump)",
                    f.rip,
                    f.cs,
                    f.rflags,
                    None,
                );
                // 注意：这里**不能**无条件调 process::exit（它会再取 PROCS）。
                // 野跳可能正发生在持 PROCS 的 syscall 里，重入会自锁死。
                // 若本核没持 PROCS：杀掉当前进程并切走——一次坏帧只毁一个
                // 进程，不毁整机（"启动有概率无法登录"的主要放大路径就是
                // 这里原本的 cli;hlt：一个野跳让整机永久停机）。
                if !crate::process::procs_held_here() {
                    let pid = crate::sched::current_pid();
                    if pid != 0 {
                        // 线程可能正持有控制台锁（打印途中野跳）：强杀会绕过
                        // SpinLockGuard::drop，锁永久留在本核 → 后续打印
                        // `[LOCK] REENTRY` 自旋死。先把控制台锁放掉。
                        crate::vga::force_release_console_locks();
                        crate::idt::serial_line("[#BP] wild jump: kill current process");
                        let _ = crate::process::exit(
                            pid,
                            128 + crate::process::SIGSEGV as i32,
                        );
                        crate::sched::zombie_reschedule_from_exception();
                    }
                } else {
                    crate::process::force_unlock_procs();
                }
                loop {
                    unsafe { core::arch::asm!("cli", "hlt", options(nomem, nostack)) }
                }
            } else {
                // 内核态 #BP/#DB：进入 gdb stub
                let sig = 5u8;
                let cont = crate::debug::gdbstub::enter_full(f, sig);
                if cont {
                    unsafe { crate::debug::gdbstub::BREAKS.reinsert(f.rip); }
                } else {
                    f.rflags |= 0x100;
                }
            }
            } // dbgwatch 分支的 else
        }
        _ => {}
    }
    {
        let c = crate::percpu::cpu_id() as usize;
        epi(c, 2);
    }
    crate::syscall::set_current_trapframe(frame as u64);
    crate::syscall::deliver_signals(frame);
    {
        let c = crate::percpu::cpu_id() as usize;
        epi(c, 3);
    }
    // 交 CPU 之前清登记：阻塞型 syscall（block_and_restart 重放）不算挂住。
    crate::syscall::watch_leave();
    {
        let c = crate::percpu::cpu_id() as usize;
        epi(c, 4);
    }
    let next_rsp = crate::sched::pick_next(frame as u64);
    {
        let c = crate::percpu::cpu_id() as usize;
        epi(c, 5);
    }
    crate::dbgwatch::leave();
    if validate_outgoing_frame(next_rsp, frame as u64) {
        // 坏帧绝不能 iret：那等于把控制流交给被数据覆盖的 CS/RIP
        // （现场 0x8000 trampoline / 0x8001 #BP，随后整机停摆）。
        // 终止当前进程并切走，让坏帧只毁掉一个进程，不毁整机。
        let pid = crate::sched::current_pid();
        crate::idt::serial_line("[IRET] bad frame: kill current process, do not iret");
        if pid != 0 {
            // 同野跳路径：线程可能正持控制台锁，强杀前必须放掉，否则整机
            // 会卡在 `[LOCK] REENTRY ... WRITER` 的自旋里。
            crate::vga::force_release_console_locks();
            let _ = crate::process::exit(pid, 128 + crate::process::SIGSEGV as i32);
            crate::sched::zombie_reschedule_from_exception();
        }
        loop {
            unsafe { core::arch::asm!("cli", "hlt", options(nomem, nostack)) }
        }
    }
    {
        let c = crate::percpu::cpu_id() as usize;
        epi(c, 6);
        epi(c, 0);
    }
    next_rsp
}

/// 纯判据（无打印、无计数）：`rsp` 指向的 trap 帧能否安全 `iretq`。
///
/// 供 `activate_and_restore`（阻塞让出 / 唤醒恢复 / 异常重调度）使用：
/// 那条路径不经过 `trap_handler` 的出口校验，坏帧会被直接 iretq 出去
/// （现场：`[IRET] BAD` 只在 trap 出口报，激活路径直接跳到 0x8001）。
pub fn frame_iret_ok(rsp: u64) -> bool {
    if rsp < 0x1_0000 || rsp & 0x7 != 0 {
        return false;
    }
    unsafe {
        let f = &*(rsp as *const TrapFrame);
        let cs_ok = f.cs == 0x08 || f.cs == 0x23;
        let ss_ok = f.cs != 0x23 || f.ss == 0x1B;
        // 回用户态的帧：用户 RSP 必须落在用户区（≥ USER_BASE）。现场
        // `#DF` 帧里用户 RSP=0xc567cc8（内核镜像地址）→ 进程第一次压栈
        // 就 #PF，投递中再 fault 变 #DF。
        let user_rsp_ok = f.cs != 0x23 || f.rsp >= crate::vmm::USER_BASE;
        cs_ok && ss_ok && user_rsp_ok && code_ptr_valid(f.rip, f.cs)
    }
}

/// 诊断（2026-10-28）：启动期偶发 `iretq` 弹出非法 CS（`error_code=0x580`，
/// 即 GDT 索引 0xB0 不存在）。在真正 `iretq` 之前校验即将被弹出的那一帧，
/// 把「谁交出了坏帧」钉在第一条日志上，而不是等 iretq 自己 #GP。
///
/// 只做观测：不修改帧、不改变控制流（坏帧随后仍会 #GP，但现场先有了）。
/// 限次 4 条，避免故障循环把串口刷满。
/// 目标/故障 RIP 是否落在合法代码区（唯一实现，`validate_outgoing_frame`
/// 与 `exc_pf`/`exc_ud` 共用；AGENTS.md 单一职责）。
///
/// 现场（§12.16.4）：A 类崩溃的 RIP 是 0x93 / 0x97 / 0x800a 这种极小值，
/// 而 `x86-interrupt` 处理器绕过 `trap_common`，所以 iretq 校验抓不到它们。
pub fn code_ptr_valid(rip: u64, cs: u64) -> bool {
    if cs == 0x23 {
        // 用户态：低半区且不低于 64 KiB（0x800a 这种值会被判为非法）。
        rip >= 0x1_0000 && (rip >> 47) == 0
    } else {
        // 内核态：高半区（直映射 / kmod），或**本次启动实际加载的内核镜像**
        // 范围。不能再用写死的 [128 MB, 512 MB)：`-m 1G` 时引导器会把内核
        // 放到 ~1 GiB（实测 physical=0x3c3b2000），合法帧会被误判成坏帧
        // （`[IRET] BAD rip=0x3c3b5741 cs=8`），随后 halt，整机起不来。
        rip >= 0xffff_8000_0000_0000
            || crate::boot_info::kernel_image_offset(rip).is_some()
            || (rip >= 0x0800_0000 && rip < 0x2000_0000)
    }
}

fn validate_outgoing_frame(next_rsp: u64, cur_frame: u64) -> bool {
    use core::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    unsafe {
        let f = &*(next_rsp as *const TrapFrame);
        let cs_ok = f.cs == 0x08 || f.cs == 0x23;
        // 内核态帧的 SS 在长模式下不参与寻址（内核/AP 上可能是 0，实测 AP 上
        // 定时器嵌套帧就是 ss=0），只有回 ring 3 的帧才必须带 user SS。
        let ss_ok = f.cs != 0x23 || f.ss == 0x1B;
        // 目标 RIP 的**范围**校验（0005 §12.16.4）。
        //
        // 现场：A 类崩溃的 RIP 是 0x93 / 0x97 / 0x800a 这种极小值，CR2 是
        // -EFAULT/-ENOSYS —— 控制流跳到了一个"错误码/小整数"上。这比随机
        // 野写更具体：某个返回码被当成了返回地址。
        //
        // 规则（刻意只按"合法代码在哪"判断，不猜其它）：
        //   * 回用户态：RIP 必须在 0x10000..2^47（用户代码段低半区）；
        //   * 回内核态：RIP 要么在内核 identity 窗口 [0x0800_0000, 0x2000_0000)，
        //     要么在高半区（phys 映射 0xffff8000_… / kmod 0xffff9608_…）。
        let rip_ok = code_ptr_valid(f.rip, f.cs);
        if cs_ok && ss_ok && rip_ok {
            return false;
        }
        if N.fetch_add(1, Ordering::Relaxed) >= 4 {
            return true;
        }
        if !rip_ok {
            crate::idt::serial_hex_line("[IRET] BAD rip=", f.rip);
            crate::idt::serial_hex_line("[IRET] BAD cs=", f.cs);
            crate::idt::serial_hex_line("[IRET] BAD rsp|flags=", (f.rsp & 0xFFFF_FFFF) << 32 | (f.rflags & 0xFFFF_FFFF));
        }
        crate::idt::serial_line(&alloc::format!(
            "[IRET] BAD {}", describe_frame(next_rsp, cur_frame)
        ));
        // 坏帧所在物理页是否还在 PMM 的"已占用"集合里？用裸 out 打两个
        // 单字节标记（串口环可能丢长行）：'U'=仍占用，'F'=已空闲。
        {
            if let Some(off) = crate::vmm::win_to_phys(next_rsp) {
                let used = crate::pmm::frame_in_use(off);
                let pages = (crate::process::KSTACK_FRAMES * crate::pmm::PAGE_SIZE) as u64;
                let stack_base = off & !(pages - 1);
                let base_used = crate::pmm::frame_in_use(stack_base);
                unsafe {
                    core::arch::asm!(
                        "out dx, al",
                        in("dx") 0x3F8u16,
                        in("al") if used { b'U' } else { b'F' },
                    );
                    core::arch::asm!(
                        "out dx, al",
                        in("dx") 0x3F8u16,
                        in("al") if base_used { b'U' } else { b'F' },
                    );
                }
            }
        }
        true
    }
}

/// 一帧的全部诊断信息，**单行**输出：崩溃后多行日志会被截断。
unsafe fn describe_frame(next_rsp: u64, cur_frame: u64) -> alloc::string::String {
    let f = &*(next_rsp as *const TrapFrame);
    let mut s = alloc::format!(
        "rsp={:#x} cs={:#x} ss={:#x} rip={:#x} int={:#x} pid={} tid={} cpu={} same={}",
        next_rsp, f.cs, f.ss, f.rip, f.int_no,
        crate::sched::current_pid(), crate::sched::current_tid(), crate::percpu::cpu_id(),
        (next_rsp == cur_frame) as u8,
    );
    // 同一内核栈被多个线程使用 = 帧被另一线程踩掉的直接证据。
    let (mut phys, mut dup) = (0u64, alloc::string::String::new());
    {
        let procs = crate::process::table_locked();
        let pid = crate::sched::current_pid();
        let tid = crate::sched::current_tid();
        for p in procs.iter() {
            for t in p.threads.iter() {
                if p.pid == pid && t.tid == tid {
                    phys = t.kernel_stack_phys;
                }
            }
        }
        if phys != 0 {
            for p in procs.iter() {
                for t in p.threads.iter() {
                    if t.kernel_stack_phys == phys && !(p.pid == pid && t.tid == tid) {
                        dup.push_str(&alloc::format!(
                            " [dup {}:{} {:?} rsp={:#x}]", p.pid, t.tid, t.state, t.kstack_rsp
                        ));
                    }
                }
            }
        }
    }
    s.push_str(&alloc::format!(" stack_phys={:#x}", phys));
    s.push_str(&dup);
    s.push_str(" f:");
    for i in 0..21u64 {
        s.push_str(&alloc::format!(
            " {:x}",
            core::ptr::read_volatile((next_rsp + i * 8) as *const u64)
        ));
    }
    s
}

