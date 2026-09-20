// IRQ / syscall entry: unified trap stub
//
// All three entries (IRQ0 timer, IRQ1 keyboard, int 0x80 syscall) share one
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
    ".global irq1_stub",
    "irq1_stub:",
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
    // The saved frame contains 21 qwords. Align RSP for the System-V call
    // and pass the frame immediately above the alignment slot.
    "    mov rdi, rsp",      // rdi = &TrapFrame (System-V arg1)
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
    pub(super) fn irq0_stub();
    pub(super) fn irq1_stub();
    pub(super) fn irq4_stub();
    pub(super) fn irq9_stub();
    pub(super) fn irq10_stub();
    pub(super) fn irq11_stub();
    pub(super) fn irq_msix_stub();
    pub(super) fn irq_msix_stub2();
    pub(super) fn irq_msix_stub3();
    pub(super) fn irq_ahci_msi_stub();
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

#[no_mangle]
extern "C" fn trap_handler(frame: *mut TrapFrame) -> u64 {
    let f = unsafe { &mut *frame };
    // Entering through an interrupt gate does not change CR3, so switch to the
    // kernel page directory before a Rust handler accesses kernel state.
    // `pick_next` restores the selected user page table before iretq.
    if f.cs & 3 == 3 {
        crate::vmm::switch_kernel_pd();
    }
    match f.int_no {
        32 => {
            let _tc = crate::time::ticks();
            // P6-2: BSP 时钟由 PIT 驱动（IOAPIC GSI2 → vector 32）。LAPIC 需 EOI
            // 清 ISR，否则同 vector 后续中断被抑制（8259 已 mask，pic_eoi 仅兜底）。
            crate::sched::tick();
            crate::apic::eoi();
            pic_eoi(0);
        }
        33 => {
            let sc = unsafe { crate::io::inb(0x60) };
            // M4：scancode 进共享通道（中断→用户态），由 keybdmgr 服务解码。
            crate::driver::kbdchan::push(sc);
            crate::syscall::wake_stdin_readers();
            pic_eoi(1);
        }
        36 => {
                        // COM1 RX：读 LSR 直到无数据就绪，字节进串口输入共享通道。
            // 用户态 keybdmgr 汇聚后写 kbdout，tty/login 经行规程消费。
            loop {
                let lsr = unsafe { crate::io::inb(0x3F8 + 5) };
                if lsr & 1 == 0 {
                    break;
                }
                let b = unsafe { crate::io::inb(0x3F8) };
                crate::driver::uartchan::push(b);
            }
            crate::syscall::wake_stdin_readers();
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
            crate::ahci::handle_interrupt();
            crate::virtio_gpu::handle_interrupt();
            pic_eoi((f.int_no - 32) as u8);
        }
        64 | 65 | 66 => {
            crate::virtio_gpu::handle_interrupt();
            crate::apic::eoi();
        }
        67 => {
            crate::ahci::handle_interrupt();
            crate::apic::eoi();
        }
        0x80 => {
            crate::syscall::set_current_trapframe(frame as u64);
            if crate::syscall::ptrace_syscall_enter(frame) {
                f.rax = (crate::syscall::EINTR as i64) as u64;
            } else {
                let ret = crate::syscall::dispatch(f.rax, f.rbx, f.rcx, f.rdx, f.rsi, f.rdi, f.rbp);
                // rpc replay: svc_wait rewound rip-2 and yielded;
                // write back the original syscall number so the
                // userland replay (iret to rip-2) re-enters with the
                // correct nr in rax.
                let rp = crate::syscall::take_replay_nr();
                if rp != 0 { crate::idt::serial_hex_line("[TRAP] replay nr=", rp); }
                f.rax = if rp != 0 { rp } else { ret };
            }
        }
        0x81 => {
            crate::syscall::set_current_trapframe(frame as u64);
            if crate::syscall::ptrace_syscall_enter(frame) {
                f.rax = (crate::syscall::EINTR as i64) as u64;
            } else {
                let ret = crate::syscall::dispatch(f.rax, f.rdi, f.rsi, f.rdx, f.r10, f.r8, f.r9);
                let rp = crate::syscall::take_replay_nr();
                f.rax = if rp != 0 { rp } else { ret };
            }
        }
        _ => {}
    }
    crate::syscall::set_current_trapframe(frame as u64);
    crate::syscall::deliver_signals(frame);
    let next_rsp = crate::sched::pick_next(frame as u64);
    next_rsp
}
