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
    // KPTI：入口/出口代码整段放进 .text.kti。只有这一段的页会被按链接
    // 地址、以 supervisor 身份映射进每个用户 PD（见 arch/kti.rs），因此入口
    // 的第一条指令到出口的最后一条 iretq 都能在用户 CR3 下执行。
    ".section .text.kti, \"ax\"",
    ".p2align 12",
    ".global __kti_text_start",
    "__kti_text_start:",
    // ---- 中断/异常 stub：压 err + int_no 后统一进 kti_trap_int ----
    ".global irq0_stub",
    "irq0_stub:",
    "    push 0",
    "    push 32",
    "    jmp kti_trap_int",
    ".global irq33_quiet_stub",
    "irq33_quiet_stub:",
    "    push 0",
    "    push 33",
    "    jmp kti_trap_int",
    ".global irq_ipi_stub",
    "irq_ipi_stub:",
    "    push 0",
    "    push 240",
    "    jmp kti_trap_int",
    ".global irq_tlb_stub",
    "irq_tlb_stub:",
    "    push 0",
    "    push 241",
    "    jmp kti_trap_int",
    ".global irq4_stub",
    "irq4_stub:",
    "    push 0",
    "    push 36",
    "    jmp kti_trap_int",
    ".global irq9_stub",
    "irq9_stub:",
    "    push 0",
    "    push 41",
    "    jmp kti_trap_int",
    ".global irq10_stub",
    "irq10_stub:",
    "    push 0",
    "    push 42",
    "    jmp kti_trap_int",
    ".global irq11_stub",
    "irq11_stub:",
    "    push 0",
    "    push 43",
    "    jmp kti_trap_int",
    ".global irq_msix_stub",
    "irq_msix_stub:",
    "    push 0",
    "    push 64",
    "    jmp kti_trap_int",
    ".global irq_msix_stub2",
    "irq_msix_stub2:",
    "    push 0",
    "    push 65",
    "    jmp kti_trap_int",
    ".global irq_msix_stub3",
    "irq_msix_stub3:",
    "    push 0",
    "    push 66",
    "    jmp kti_trap_int",
    ".global irq_ahci_msi_stub",
    "irq_ahci_msi_stub:",
    "    push 0",
    "    push 67",
    "    jmp kti_trap_int",
    ".global irq_xhci_msi_stub",
    "irq_xhci_msi_stub:",
    "    push 0",
    "    push 68",
    "    jmp kti_trap_int",
    ".global irq_virtio_net_msi_stub",
    "irq_virtio_net_msi_stub:",
    "    push 0",
    "    push 69",
    "    jmp kti_trap_int",
    ".global irq_apic_timer_stub",
    "irq_apic_timer_stub:",
    "    push 0",
    "    push 40",
    "    jmp kti_trap_int",
    ".global exc_de_stub",
    "exc_de_stub:",
    "    push 0",
    "    push 0",
    "    jmp kti_trap_int",
    ".global exc_nmi_stub",
    "exc_nmi_stub:",
    "    push 0",
    "    push 2",
    "    jmp kti_trap_int",
    ".global exc_of_stub",
    "exc_of_stub:",
    "    push 0",
    "    push 4",
    "    jmp kti_trap_int",
    ".global exc_br_stub",
    "exc_br_stub:",
    "    push 0",
    "    push 5",
    "    jmp kti_trap_int",
    ".global exc_ud_stub",
    "exc_ud_stub:",
    "    push 0",
    "    push 6",
    "    jmp kti_trap_int",
    ".global exc_nm_stub",
    "exc_nm_stub:",
    "    push 0",
    "    push 7",
    "    jmp kti_trap_int",
    ".global exc_db_stub",
    "exc_db_stub:",
    "    push 0",
    "    push 1",
    "    jmp kti_trap_int",
    ".global exc_bp_stub",
    "exc_bp_stub:",
    "    push 0",
    "    push 3",
    "    jmp kti_trap_int",
    ".global exc_df_stub",
    "exc_df_stub:",
    "    push 8",
    // #DF 已经说明栈不可信：不要再往线程栈搬帧，直接切内核 CR3 后在
    // IST 栈上跑 crash_dump（IST 页也在入口白名单里，用户 CR3 下同样可用）。
    "    jmp kti_trap_int_ist",
    ".global exc_ts_stub",
    "exc_ts_stub:",
    "    push 10",
    "    jmp kti_trap_int",
    ".global exc_np_stub",
    "exc_np_stub:",
    "    push 11",
    "    jmp kti_trap_int",
    ".global exc_ss_stub",
    "exc_ss_stub:",
    "    push 12",
    "    jmp kti_trap_int",
    ".global exc_gp_stub",
    "exc_gp_stub:",
    "    push 13",
    "    jmp kti_trap_int",
    ".global exc_pf_stub",
    "exc_pf_stub:",
    "    push 14",
    "    jmp kti_trap_int",
    // ---- syscall 入口（IA32_LSTAR）----
    // 进入：RCX=用户 RIP, R11=用户 RFLAGS, RSP=用户栈, IF=0, GS=用户 GS。
    // KPTI：先用 per-CPU 的 kcr3 切到内核 PD（此时只碰 GS 与代码页），
    // 再换到线程内核栈、建帧。用户 rax 经 scratch 槽临时保存。
    ".global syscall_entry",
    "syscall_entry:",
    "    swapgs",
    "    mov gs:[0x08], rsp",
    "    mov gs:[0x30], rax",
    "    mov rax, gs:[0x18]",
    "    test rax, rax",
    "    jz 4f",
    "    mov cr3, rax",
    "4:",
    "    mov rax, gs:[0x30]",
    "    mov rsp, gs:[0x00]",
    "    push 0x1B",
    "    push gs:[0x08]",
    "    swapgs",
    "    push r11",
    "    push 0x23",
    "    push rcx",
    "    push 0",
    "    push 0x81",
    "    jmp trap_common",
    // ---- 中断/异常公共入口 ----
    // 入口帧（低→高）：int_no, err, rip, cs, rflags, rsp, ss。
    // 来自 ring3：切内核 CR3，把整帧搬到线程内核栈（percpu.kernel_rsp），
    // 然后 jmp trap_common。来自 ring0：CR3/栈都不动。
    "kti_trap_int:",
    // **必须最先 cli**：中断门硬件已清 IF，但异常门（#DE/#UD/#NM/...，trap
    // gate）保留用户 IF=1。旧实现把 cli 放在 trap_common，入口的 12-qword
    // 搬帧（rep movsq）仍可被 timer 嵌套；嵌套的 tick_ap → steal_work 一旦
    // 切走线程，入口栈上的源帧会在恢复前被后续 trap 覆盖，恢复后继续复制
    // 就得到"寄存器像真的、SS 却是 1/3/用户指针"的坏帧（4 核实测），
    // iretq 随即 #GP。cli 放在第一条指令即可关闭整个搬帧窗口。
    "    cli",
    "    push rax",
    "    push rcx",
    "    push rdx",
    "    push rsi",
    "    push rdi",
    "    mov rdx, [rsp + 64]",
    "    test dl, 3",
    "    jnz 7f",
    // ring0：幂等确保内核 CR3（出口窗口里被 NMI/中断打断时可能还是用户 PD）。
    // kcr3==0 表示 KPTI 尚未初始化（引导早期/未配置的 AP）：保持旧行为，
    // 绝不写 CR3=0 —— 那会在下一条指令就三重故障。
    "    mov rax, gs:[0x18]",
    "    test rax, rax",
    "    jz 9f",
    "    mov rdx, cr3",
    "    btr rdx, 63",
    "    and rdx, -4096",
    "    cmp rax, rdx",
    "    je 9f",
    "    mov cr3, rax",
    "    jmp 9f",
    "7:",
    "    mov rax, gs:[0x18]",
    "    test rax, rax",
    "    jz 6f",
    "    mov cr3, rax",
    "6:",
    // 诊断：记录硬件入口帧在入口栈上的真实源指针（坏 SS 取证用）。
    // syscall_entry 的 scratch_rax 生命周期内 IF=0，不会被这里覆盖。
    "    mov gs:[0x30], rsp",
    "    mov rsi, rsp",
    "    mov rdi, gs:[0x00]",
    "    sub rdi, 96",
    "    mov rcx, 12",
    "    cld",
    "    rep movsq",
    "    lea rsp, [rdi - 56]",
    "    mov rax, [rsp - 8]",
    "    mov rcx, [rsp - 16]",
    "    mov rdx, [rsp - 24]",
    "    mov rsi, [rsp - 32]",
    "    mov rdi, [rsp - 40]",
    "    jmp trap_common",
"9:",
    "    pop rdi",
    "    pop rsi",
    "    pop rdx",
    "    pop rcx",
    "    pop rax",
    "    jmp trap_common",
    "kti_trap_int_ist:",
    "    cli",
    "    push rax",
    "    mov rax, gs:[0x18]",
    "    test rax, rax",
    "    jz 5f",
    "    mov cr3, rax",
    "5:",
    "    pop rax",
    "    jmp trap_common",
    // ---- 通用后半段 ----
    // SMAP：用户可在中断前置 RFLAGS.AC，supervisor 访问用户页必须被挡住。
    "trap_common:",
    // 统一 IF=0：trap gate（#DE/#OF/#BR/#NM/#TS/#NP/#SS）进来时 IF 仍为用户值，
    // 若在"出口复制帧"期间被可屏蔽中断打断，CPU 会把新帧压在同一栈上，
    // 覆盖尚未 iretq 的帧 → 用户态带着内核 CR3 恢复（rip==cr2 的取指故障）。
    // syscall 分发需要嵌套中断的地方自己 `sti`（syscall.rs 已显式开）。
    "    cli",
    "    pushfq",
    "    btr qword ptr [rsp], 18",
    "    popfq",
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
    "    mov rdi, rsp",
    "    and rsp, -16",
    "    call trap_handler",
    "    mov rsp, rax",
    "    jmp kti_return_frame",
    // ---- 唯一出口 ----
    // rsp = TrapFrame。ring3 帧：先复制 22 qword 到本核入口栈，再切回用户
    // CR3，然后在入口栈上弹寄存器 + iretq（内核栈不在用户 CR3 里）。
    ".global kti_return_frame",
    "kti_return_frame:",
    "    cli",
    "    mov rdx, [rsp + 144]",
    "    test dl, 3",
    "    jz 8f",
    // KPTI 未启用（ucr3==0）时不需要搬到入口栈、也不切 CR3：用户 PD 已
    // 映射内核高半区，直接在原内核栈上 iretq 即可。
    "    mov rax, gs:[0x20]",
    "    test rax, rax",
    "    jz 8f",
    "    cld",
    "    mov rsi, rsp",
    "    mov rdi, gs:[0x28]",
    "    sub rdi, 176",
    "    mov rcx, 22",
    "    rep movsq",
    "    lea rsp, [rdi - 176]",
    "    mov cr3, rax",
    "8:",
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
    "    add rsp, 16",
    ".global __kti_iretq",
    "__kti_iretq:",
    "    iretq",
    ".global __kti_text_end",
    "__kti_text_end:",
    ".att_syntax prefix",
);

extern "C" {
    pub(super) fn exc_de_stub();
    pub(super) fn exc_db_stub();
    pub(super) fn exc_nmi_stub();
    pub(super) fn exc_bp_stub();
    pub(super) fn exc_of_stub();
    pub(super) fn exc_br_stub();
    pub(super) fn exc_ud_stub();
    pub(super) fn exc_nm_stub();
    pub(super) fn exc_df_stub();
    pub(super) fn exc_ts_stub();
    pub(super) fn exc_np_stub();
    pub(super) fn exc_ss_stub();
    pub(super) fn exc_gp_stub();
    pub(super) fn exc_pf_stub();
    pub(super) fn irq0_stub();
    pub(super) fn irq33_quiet_stub();
    pub(super) fn irq_ipi_stub();
    pub(super) fn irq_tlb_stub();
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
    pub(super) fn __kti_iretq();
}

/// 统一出口的 `iretq` 地址（#GP 现场判定"是不是出口帧坏了"）。
pub fn kti_iretq_addr() -> u64 {
    __kti_iretq as usize as u64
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
    /// CPU 压入的 error code（无 error code 的向量由 stub 压 0）。
    /// 布局不变式：int_no 在低地址、err 在其上、rip 再往上。
    pub err: u64,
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

#[no_mangle]
extern "C" fn trap_handler(frame: *mut TrapFrame) -> u64 {
    let f = unsafe { &mut *frame };
    // 第一现场：入口帧的 SS 已经是坏的 ⇒ 问题在硬件压栈/入口搬帧之前。
    note_bad_ss(1, frame as *const TrapFrame);
    // 硬件 IRQ（≥32，除 0x80/0x81 syscall 向量）建立 IRQ 上下文：lockdep
    // 用它执行“IRQ 里拿进程锁 / 临界区里开中断”规则。异常与 syscall 不是 IRQ。
    let is_hw_irq = f.int_no >= 32 && f.int_no != 0x80 && f.int_no != 0x81;
    if is_hw_irq {
        crate::sync::lockdep::irq_enter();
    }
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
    // CPU 异常（0..31）：与 IRQ/syscall 共用同一个 TrapFrame 与唯一出口。
    // #BP/#DB 在下面的 match 里有 dbgwatch/ptrace 专用分支，这里的分发表
    // 不含它们。
    if f.int_no < 32 {
        super::traps::exception(f);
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
            //
            // **EOI 必须在 tick 之前**（0005 §12.72）：`sched::tick()` 会做
            // 定时器堆排空、丢唤醒自愈扫描、驱动 tick、watchdog……其中任何一步
            // 出长尾或异常，EOI 就永远发不出去 —— ISR 位留在 0x28，这一核的
            // 定时器从此不再投递，靠"睡一会儿再来"的所有兜底全部失效（现场：
            // `[APIC] heal inh=0 / tmr en==ex / isr[1]=0x100`，login 永不打印）。
            // MSI 分支（64/65/66/68/69）早就按这个顺序做，这里是对齐。
            crate::apic::eoi();
            crate::sched::tick();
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
            crate::syscall::wake_input_waiters();
            // 同 IRQ1:IOAPIC 路径经 LAPIC 交付,漏 EOI 会抑制后续同向量。
            crate::apic::eoi();
            pic_eoi(4);
        }
        40 => {
            // BSP/AP 共用 LAPIC one-shot（tickless）。P6 起 PIT 停用，
            // BSP 也走完整 sched::tick()（墙钟/时间片/timer 唤醒/重臂），
            // AP 走 tick_ap（不含 pop_due，其 timer 由本核 tick_ap 重臂）。
            //
            // **先 EOI 再做调度工作**：tick()/tick_ap() 里的负载均衡
            // （periodic_balance → steal_work）会 activate_and_restore
            // 直接切走（noreturn），旧顺序（tick 之后才 eoi）导致 EOI
            // 永远走不到 → ISR=40 卡死、PPR 挡住后续中断、整机停 tick
            // （256M/2 核现场：自愈反复命中 vec=0x28）。LAPIC timer 是
            // 边沿 one-shot，handler 期间 IF=0，提前 EOI 不会同向量再入。
            crate::apic::timer_enter();
            crate::apic::timer_tick();
            // 键盘自动重复：和 Linux 一样在内核输入层做（只有这里知道
            // make/break），每 10ms tick 检查一次；重复字节和真实按键走
            // 同一条 feed()，TTY 与 GUI 共用。
            crate::driver::kbdout::autorepeat_tick();
            crate::apic::eoi();
            crate::apic::timer_exit();
            // 记下"这次定时器打断时的 RIP"：`Sched 41` 用它给出用户态
            // 死循环卡在哪条指令（0005 §12.87）。
            crate::sched::note_tick_rip(f.rip);
            // **先装兜底重臂再做调度工作**：tick() 末尾的
            // `arm_default_or_deadline` 可能永远走不到——`steal_work`
            // 会在 tick 中途 activate_and_restore（noreturn）。这样该核
            // 就再也没有下一次 one-shot，整机少一个 tick 源。
            // 先按 10ms 兜底装一次；tick() 正常返回时会在末尾按真实
            // deadline 覆盖它（更早的截止点优先）。
            crate::apic::arm_ap_timer(crate::apic::idle_count());
            if crate::percpu::cpu_id() == 0 {
                crate::sched::tick();
            } else {
                crate::sched::tick_ap();
            }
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
            // MSI/MSI-X 是**边沿**触发：先 EOI 再处理是安全的（不会有同向量
            // 的再入——handler 期间 IF=0），而且能防止 handler 慢/卡住时
            // LAPIC 的 ISR 位长期占用、把 vector 40（定时器）挡在 IRR
            // （现场：stall 时 cpu0 ISR=68、IRR=40、PPR=0x40）。
            crate::apic::eoi();
            crate::kmod::irq_dispatch(f.int_no as u8);
        }
        67 => {
            crate::apic::eoi();
            crate::kmod::irq_dispatch(f.int_no as u8);
        }
        68 => {
            // xHCI MSI:控制器驱动(kmod),事件环排空 + HID 报表入环。
            // 先 EOI：事件环排空再慢，也只延迟本次返回后的定时器，不会
            // 把定时器永久挡在 IRR 里。
            crate::apic::eoi();
            crate::kmod::irq_dispatch(f.int_no as u8);
        }
        69 => {
            // 用户态驱动 IRQ（netdrv MSI-X 表项 0）：只做唤醒，不碰设备。
            crate::apic::eoi();
            crate::driver::user_irq_dispatch();
        }
        0x80 => {
            if crate::sched::current_pid() == 7 {
            }
            crate::syscall::set_current_trapframe(frame as u64);
            if crate::syscall::ptrace_syscall_enter(frame) {
                f.rax = (crate::syscall::EINTR as i64) as u64;
            } else {
                crate::syscall::watch_enter(f.rax, f.rip);
                // V8 IF 模型：分发期间开中断，让 timer/设备 IRQ 不被长
                // syscall（FS 事务/大块拷贝/RPC 等待）阻塞。内核帧上的
                // 中断在 pick_next 里被显式延后（不切 CR3/栈），只在
                // 外层用户 trap 出口切换，因此安全。
                unsafe {
                    core::arch::asm!("sti", options(nomem, nostack));
                }
                let ret = crate::syscall::dispatch(f.rax, f.rbx, f.rcx, f.rdx, f.rsi, f.rdi, f.rbp);
                unsafe {
                    core::arch::asm!("cli", options(nomem, nostack));
                }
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
                let nr_in = f.rax;
                crate::syscall::watch_enter(f.rax, f.rip);
                // V8 IF 模型：同 0x80，分发期间开中断。
                unsafe {
                    core::arch::asm!("sti", options(nomem, nostack));
                }
                let ret = crate::syscall::dispatch(f.rax, f.rdi, f.rsi, f.rdx, f.r10, f.r8, f.r9);
                unsafe {
                    core::arch::asm!("cli", options(nomem, nostack));
                }
                crate::syscall::watch_leave();
                let rp = crate::syscall::take_replay_nr();
                // 本核这次 dispatch 是否回退过用户 RIP（阻塞重放）。
                let rewound = crate::syscall::take_rewound();
                if rp != 0 {
                    f.rax = rp;
                } else {
                    // 安全网（0005 §12.79.A4）：回退过 RIP、但本次调用已经
                    // 返回了真实结果（ret != nr），且 RIP 仍停在 `syscall`
                    // 指令上——说明回退没被还原。若放行，用户态会把返回值
                    // 当系统调用号再执行一次（read 返回 1 → SYS_EXIT(0)）。
                    if rewound
                        && ret as u64 != nr_in
                        && crate::syscall::is_at_syscall_instruction(f.rip)
                    {
                        {
                            static NS: core::sync::atomic::AtomicU32 =
                                core::sync::atomic::AtomicU32::new(0);
                            if NS.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 8 {
                                crate::diag::emit(
                                    crate::diag::Domain::Sched,
                                    32,
                                    crate::sched::current_pid() as u64,
                                    f.rax,
                                    f.rip,
                                );
                            }
                        }
                        f.rip = f.rip.wrapping_add(2);
                    }
                    f.rax = ret;
                }
            }
        }
        3 | 1 => {
            // 硬件写断点优先：命中我们布防的 trap 帧槽位时，先取证再按普通
            // 中断返回（不能落进下面的 ptrace/gdbstub 路径，那会改写 rflags）。
            if f.int_no == 1 && crate::dbgwatch::on_db(f.rip) {
            } else {
            // 先检查是否是 ptrace 单步（trace_mode==3）
            let pid = crate::sched::current_pid();
            let is_ptrace_ss = crate::process::try_with_table(|procs| {
                procs.iter().find(|p| p.pid == pid).map(|p| p.trace_mode == 3).unwrap_or(false)
            })
            .unwrap_or(false);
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
                super::traps::crash_dump(
                    crate::err::Code::ExcBp,
                    "#BP rip outside code (wild jump)",
                    f.rip,
                    f.cs,
                    f.rflags,
                    None,
                );
                // 一次坏帧**不再让整机失去控制台**（0005 §12.36.3/§12.36.4）：
                // 旧行为是 `cli; hlt` 停掉本核，但**线程可能在打印/持锁途中
                // 被停住**，WRITER 的 owner 永远留在本核，之后任何打印都会
                // `[LOCK] REENTRY` 自旋到死（实测：野跳后紧跟
                // `[LOCK] REENTRY addr=vga::WRITER`，串口/屏幕全静）。
                // 先强制释放控制台锁，再停本核（其它核继续跑）。
                crate::vga::force_release_console_locks();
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
        0xF0 => {
            // 跨核唤醒 IPI：清 ISR 后立刻尝试激活本核队列里的线程。
            // 只靠 hlt 返回重查是不够的：idle_loop 只做 steal_work（不碰本核
            // 队列），队列里有活时它会直接再 hlt，线程永远等不到调度点。
            crate::apic::eoi();
            // 顺带自愈卡住的定时器 ISR 并重臂（0005 §12.88）：AP 的 LAPIC
            // one-shot 一旦卡在 ISR 里，该核就再也不进 tick，它名下的定时
            // 唤醒（sleep/poll/svc_wait 重放）全部停摆——表现为 `/proc/meminfo`
            // 读回 EIO（svc_wait 2 s 超时）、命令回显后无输出。0xF0 优先级
            // 高于 40，能穿透卡住的 ISR。
            crate::sched::ap_timer_heal();
            crate::sched::idle_wakeup_check();
        }
        0xF1 => {
            // 跨核 TLB shootdown：先 EOI，再做整 TLB 冲刷并记录 epoch。
            crate::apic::eoi();
            crate::tlb::on_ipi();
        }
        _ => {}
    }
    {
        let c = crate::percpu::cpu_id() as usize;
        epi(c, 2);
    }
    // 内核态嵌套中断（V8 IF=1 后可能出现）不得改写 per-CPU 的当前用户帧：
    // 否则回到被中断的 syscall 后，block_and_restart_syscall/完成槽结算
    // 拿到的是内核帧（cs=0x08），既不会回退 RIP，也会写错返回位置。
    let user_frame = f.cs & 3 == 3;
    if user_frame {
        crate::syscall::set_current_trapframe(frame as u64);
    }
    crate::syscall::deliver_signals(frame);
    {
        let c = crate::percpu::cpu_id() as usize;
        epi(c, 3);
    }
    // 交 CPU 之前清登记：阻塞型 syscall（block_and_restart 重放）不算挂住。
    // 只对用户帧清：内核帧是嵌套进 syscall 的中断，外层 syscall 仍在执行。
    if user_frame {
        crate::syscall::watch_leave();
    }
    {
        let c = crate::percpu::cpu_id() as usize;
        epi(c, 4);
    }
    let next_rsp = crate::sched::pick_next(frame as u64);
    {
        let c = crate::percpu::cpu_id() as usize;
        epi(c, 5);
    }
    // 切到另一条线程时，上面的 deliver_signals 只覆盖"被中断的那条"。
    // 目标线程若有待投递信号（典型：端口读被信号打断后返回 EINTR），
    // 必须在 iret 之前装好 handler 帧，否则用户态拿到 EINTR 却看不到
    // handler（trap 动作被拖到下一次按键）。current 已是目标线程。
    if next_rsp != frame as u64 {
        crate::syscall::deliver_signals(next_rsp as *mut TrapFrame);
    }
    crate::dbgwatch::leave();
    validate_outgoing_frame(next_rsp, frame as u64);
    {
        let c = crate::percpu::cpu_id() as usize;
        epi(c, 6);
        epi(c, 0);
    }
    if is_hw_irq {
        crate::sync::lockdep::irq_exit();
    }
    // 记录"即将交给统一出口的源帧"：出口副本若被写坏，#GP 处理可从这里
    // 重新复制并重试（见 kti::try_repair_iret）。
    crate::kti::set_exit_src(next_rsp);
    next_rsp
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
        // 区间。不能写死 [128MB,512MB)：`-m 1G` 时引导器会把内核放到 ~1 GiB
        // （实测 physical=0x3c3b2000），合法帧会被误判成坏帧
        // （`[IRET] BAD rip=0x3c3b5741 cs=8`）→ halt，整机起不来。
        rip >= 0xffff_8000_0000_0000
            || crate::boot_info::kernel_image_offset(rip).is_some()
            || (rip >= 0x0800_0000 && rip < 0x2000_0000)
    }
}

/// 诊断：回环内核栈上的**用户**帧 SS 必须是 0x1B。其它值说明该 qword 被
/// 非 SS 写入者踩过（实测 ss=1、ss=<用户指针>），iretq 随后以不存在的
/// 选择子 #GP。在帧生命周期的每个关键点各查一次，定位**第一现场**：
///   1 = trap 入口   2 = 切出保存   3 = 激活取出
///   4 = svc 等待捕获  5 = svc 等待写回
pub fn note_bad_ss(tag: u8, fr: *const TrapFrame) {
    if fr.is_null() {
        return;
    }
    let f = unsafe { &*fr };
    if f.cs != 0x23 || f.ss == 0x1B {
        return;
    }
    // 入口帧坏 SS：把入口栈源帧与硬件压栈的 SS 一起打出来。
    if tag == 1 {
        // Irq/0x25: a=int_no, b=rflags, c=rsp —— 判断是哪类 trap。
        crate::diag::emit(
            crate::diag::Domain::Irq,
            0x25,
            f.int_no,
            f.rflags,
            f.rsp,
        );
        crate::idt::dump_entry_src(
            crate::percpu::cpu_id(),
            crate::percpu::entry_top(),
            crate::percpu::kernel_rsp(),
            f.ss,
            crate::sched::current_pid(),
            crate::sched::current_tid(),
        );
    }
    use core::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    if N.fetch_add(1, Ordering::Relaxed) < 16 {
        // 结构化事件（唯一诊断出口）：Irq/0x21, a=ss, b=rip,
        // c = tag<<56 | pid<<32 | tid<<16 | cpu。
        crate::diag::emit(
            crate::diag::Domain::Irq,
            0x21,
            f.ss,
            f.rip,
            ((tag as u64) << 56)
                | ((crate::sched::current_pid() as u64) << 32)
                | ((crate::sched::current_tid() as u64) << 16)
                | crate::percpu::cpu_id() as u64,
        );
    }
}

fn validate_outgoing_frame(next_rsp: u64, cur_frame: u64) {
    use core::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    unsafe {
        // 回 ring3 的帧有一组**唯一合法**的段/标志不变量：
        //   cs == 0x23、ss == 0x1B、RFLAGS.IF == 1、RFLAGS.bit1 == 1。
        // 实测 SMP 下偶发 ss=1 / ss=<用户指针>（帧在入口就已带坏 SS），
        // iretq 会拿 ss 的低 12 位当选择子 → 不存在的 GDT 索引 → #GP，
        // 一个坏 qword 就把整台机器停掉。SS/IF 没有"部分正确"的语义，
        // 在唯一出口把它们归一化：坏值记录后修正，合法路径零成本。
        {
            let fm = &mut *(next_rsp as *mut TrapFrame);
            if fm.cs == 0x23 {
                let mut fixed = false;
                if fm.ss != 0x1B {
                    if N.fetch_add(1, Ordering::Relaxed) < 16 {
                        crate::diag::emit(
                            crate::diag::Domain::Irq,
                            0x22,
                            fm.ss,
                            fm.rip,
                            ((fm.rsp & 0xFFFF_FFFF) << 32)
                                | (crate::sched::current_pid() as u64 & 0xFFFF_FFFF),
                        );
                    }
                    fm.ss = 0x1B;
                    fixed = true;
                }
                if fm.rflags & 0x202 != 0x202 {
                    fm.rflags |= 0x202;
                    fixed = true;
                }
                if fixed {
                    // 用户帧不允许持特权位（NT/VM/IOPL）。
                    fm.rflags &= !((1 << 14) | (1 << 17) | (3 << 12));
                }
            }
        }
        let f = &*(next_rsp as *const TrapFrame);
        // KPTI 诊断：内核帧的 RIP 落在入口/出口代码段 = iretq 会跳回这段代码，
        // 是"退出自持循环"的直接证据（限 16 次）。
        if f.cs == 0x08 && crate::kti::in_entry_text(f.rip) {
            static M: AtomicU32 = AtomicU32::new(0);
            if M.fetch_add(1, Ordering::Relaxed) < 16 {
                crate::diag::emit(
                    crate::diag::Domain::Irq,
                    0x0E,
                    f.rip,
                    f.rsp,
                    f.int_no,
                );
            }
        }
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
            return;
        }
        if N.fetch_add(1, Ordering::Relaxed) >= 4 {
            return;
        }
        if !rip_ok {
            crate::idt::serial_hex_line("[IRET] BAD rip=", f.rip);
            crate::idt::serial_hex_line("[IRET] BAD cs=", f.cs);
            crate::idt::serial_hex_line("[IRET] BAD rsp|flags=", (f.rsp & 0xFFFF_FFFF) << 32 | (f.rflags & 0xFFFF_FFFF));
        }
        crate::idt::serial_line(&alloc::format!(
            "[IRET] BAD {}", describe_frame(next_rsp, cur_frame)
        ));
        // 交付坏帧的线程可能正持控制台锁（打印到一半被写坏）：先释放，
        // 否则后续任何打印都会同核重入自旋到死（0005 §12.36.4）。
        crate::vga::force_release_console_locks();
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
    //
    // **转储路径绝不能被 PROCS 卡住**：野跳/坏帧的现场往往正是"内核在持锁
    // 途中跳飞"，此时阻塞拿锁 = 转储永远打不出来，串口只剩静默
    // （0005 §12.83：`[PROCS] REENTRY at src\arch\idt_entry.rs:488` 后死等）。
    // 拿不到锁就跳过栈诊断，其余现场照常打印。
    let (mut phys, mut dup) = (0u64, alloc::string::String::new());
    let _ = crate::process::try_with_table(|procs| {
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
    });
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

