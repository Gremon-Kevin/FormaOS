// src/idt.rs — Interrupt Descriptor Table (x86_64 long mode)
//
// Vectors:
//   0-14  : CPU exceptions (trap/interrupt gates, ring 0)
//   32    : IRQ0 — PIT timer → sched::tick() (BSP)
//   33    : IRQ1 — 保留防御空臂（PS/2 已删;GSI1/IMR 均屏蔽,防毛刺失控）
//   36    : IRQ4 — COM1 串口输入
//   40    : AP local LAPIC timer → per-CPU liveness counter
//
// In long mode IDT gates are 16 bytes.  Exception handlers print a full
// register dump before halting.

use super::entry::{
    irq0_stub, irq33_quiet_stub, irq10_stub, irq11_stub, irq9_stub, irq4_stub,
    irq_apic_timer_stub,
    irq_msix_stub, irq_msix_stub2, irq_msix_stub3, syscall_entry,
    irq_ahci_msi_stub, irq_xhci_msi_stub, irq_virtio_net_msi_stub,
    exc_bp_stub, exc_db_stub,
};
use super::traps::{
    exc_bp, exc_br, exc_db, exc_de, exc_df, exc_gp, exc_nm, exc_nmi, exc_np, exc_of, exc_pf,
    exc_ss, exc_ts, exc_ud,
};
use core::arch::asm;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

// -----------------------------------------------------------------------
// IDT entry (16 bytes, long mode)
// -----------------------------------------------------------------------
#[derive(Clone, Copy)]
#[repr(C, packed)]
struct IdtEntry {
    offset_low: u16,
    selector: u16,
    ist: u8, // bits 0..2 = IST index (0 = don't switch stack)
    type_attr: u8,
    offset_mid: u16,
    offset_high: u32,
    zero: u32,
}

impl IdtEntry {
    const fn missing() -> Self {
        IdtEntry {
            offset_low: 0,
            selector: 0,
            ist: 0,
            type_attr: 0,
            offset_mid: 0,
            offset_high: 0,
            zero: 0,
        }
    }
    fn new_ist(handler: u64, selector: u16, type_attr: u8, ist: u8) -> Self {
        IdtEntry {
            offset_low: (handler & 0xFFFF) as u16,
            selector,
            ist: ist & 0x7,
            type_attr,
            offset_mid: ((handler >> 16) & 0xFFFF) as u16,
            offset_high: ((handler >> 32) & 0xFFFF_FFFF) as u32,
            zero: 0,
        }
    }
}

// gate types (long mode: bit3 selects 64-bit; interrupt gate clears IF, trap keeps it)
const GATE_INT: u8 = 0x8E; // present, ring-0, 64-bit interrupt gate
const GATE_TRAP: u8 = 0x8F; // present, ring-0, 64-bit trap gate

#[repr(C, packed)]
struct Idtr {
    limit: u16,
    base: u64,
}

static mut IDT: [IdtEntry; 256] = [IdtEntry::missing(); 256];

pub fn init() {
    remap_pic();
    unsafe {
        // Exceptions
        set_handler(0, exc_de as u64, GATE_TRAP);
        set_handler(1, exc_db_stub as u64, GATE_INT);
        set_handler(2, exc_nmi as u64, GATE_INT);
        set_handler(3, exc_bp_stub as u64, GATE_INT);
        set_handler(4, exc_of as u64, GATE_TRAP);
        set_handler(5, exc_br as u64, GATE_TRAP);
        // #UD/#GP 的处理程序可调用 process::exit → zombie_reschedule 并切换
        // 内核栈；栈切换期间绝不能被中断（与 #PF 同理），故必须是中断门。
        set_handler(6, exc_ud as u64, GATE_INT);
        set_handler(7, exc_nm as u64, GATE_TRAP);
        // #DF 走 IST1（独立栈）：坏内核栈上的双故障仍能执行 crash_dump。
        set_handler_ist(8, exc_df as u64, GATE_INT, 1);
        set_handler(10, exc_ts as u64, GATE_TRAP);
        set_handler(11, exc_np as u64, GATE_TRAP);
        set_handler(12, exc_ss as u64, GATE_TRAP);
        set_handler(13, exc_gp as u64, GATE_INT);
        // 页错误处理程序必须用 **中断门**（IF 自动清零）。COW 解析过程中会读写
        // 当前进程的页表（用物理地址直接寻址），若用陷阱门（IF=1）则处理期间
        // 可能被 IRQ0 定时器打断 → sched::pick_next 切换 CR3 → 物理指针失效 →
        // 级联 #PF 直至三重错误。中断门保证 COW 处理是原子的。
        set_handler(14, exc_pf as u64, GATE_INT);
        // IRQs
        set_handler(32, irq0_stub as u64, GATE_INT);
        set_handler(33, irq33_quiet_stub as u64, GATE_INT);
        set_handler(36, irq4_stub as u64, GATE_INT);
        set_handler(40, irq_apic_timer_stub as u64, GATE_INT);
        set_handler(41, irq9_stub as u64, GATE_INT);
        set_handler(42, irq10_stub as u64, GATE_INT);
        set_handler(43, irq11_stub as u64, GATE_INT);
        set_handler(64, irq_msix_stub as u64, GATE_INT);
        set_handler(65, irq_msix_stub2 as u64, GATE_INT);
        set_handler(66, irq_msix_stub3 as u64, GATE_INT);
        set_handler(67, irq_ahci_msi_stub as u64, GATE_INT);
        set_handler(68, irq_xhci_msi_stub as u64, GATE_INT);
        // virtio-net MSI-X 使用向量 69（idt_entry 的 69 => 分支已存在）。
        // 此前 IDT 到 68 为止：首个入站中断命中不存在的表项 -> ring0 #GP
        // -> crash_dump+hlt，整机停机。
        set_handler(69, irq_virtio_net_msi_stub as u64, GATE_INT);
        // 统一 syscall 入口：仅保留 syscall/sysret 快速路径（LSTAR→syscall_entry），
        // 不再安装 int 0x80 中断门（旁路已移除）。
        load_idt();
        asm!("sti");
    }
    snapshot_idt();
}

// -----------------------------------------------------------------------
// IDT 完整性巡检（0005 §12.38）
//
// 现场：QEMU 在投递 AHCI MSI（vector 0x43）时命中 `bql_lock_impl` 断言，
// 之后再没有任何 guest 基本块。QEMU issue #2180 的形态正是"中断描述符
// 不可访问时 QEMU 死在 BQL 上"——也就是说 guest 的 IDT 很可能被写坏了。
// 这里在 init 后保存一份影子副本，由 BSP 每秒比对一次：一旦变化就报出
// 是哪个向量、旧值/新值，直接把"谁写坏 IDT"钉住。
// -----------------------------------------------------------------------
static mut IDT_SHADOW: [u64; 512] = [0; 512];
static IDT_SNAPSHOT_VALID: AtomicBool = AtomicBool::new(false);

fn snapshot_idt() {
    unsafe {
        let src = (&raw const IDT) as *const u64;
        let dst = (&raw mut IDT_SHADOW) as *mut u64;
        for i in 0..512 {
            *dst.add(i) = *src.add(i);
        }
    }
    IDT_SNAPSHOT_VALID.store(true, Ordering::Release);
}

/// 每秒调用一次：IDT 有任何变化就打印（限次）。
pub fn check_integrity() {
    if !IDT_SNAPSHOT_VALID.load(Ordering::Acquire) {
        return;
    }
    unsafe {
        let cur = (&raw const IDT) as *const u64;
        let sh = (&raw const IDT_SHADOW) as *const u64;
        for v in 0..256usize {
            let a = *cur.add(v * 2);
            let b = *cur.add(v * 2 + 1);
            let sa = *sh.add(v * 2);
            let sb = *sh.add(v * 2 + 1);
            if a != sa || b != sb {
                static N: AtomicU32 = AtomicU32::new(0);
                if N.fetch_add(1, Ordering::Relaxed) < 16 {
                    crate::idt::serial_hex_line("[IDT] corrupted vector=", v as u64);
                    crate::idt::serial_hex_line("[IDT]  was_lo=", sa);
                    crate::idt::serial_hex_line("[IDT]  was_hi=", sb);
                    crate::idt::serial_hex_line("[IDT]  now_lo=", a);
                    crate::idt::serial_hex_line("[IDT]  now_hi=", b);
                    crate::idt::serial_hex_line("[IDT]  cpu=", crate::percpu::cpu_id() as u64);
                }
                return;
            }
        }
    }
}

/// Load the initialized shared IDT on an application processor.
pub fn load_on_ap() {
    unsafe {
        load_idt();
    }
}

unsafe fn load_idt() {
    let idtr = Idtr {
        limit: (core::mem::size_of::<[IdtEntry; 256]>() - 1) as u16,
        base: (&raw const IDT) as u64,
    };
    asm!("lidt [{0}]", in(reg) &idtr, options(nostack));
}

unsafe fn set_handler(v: usize, h: u64, attr: u8) {
    set_handler_ist(v, h, attr, 0);
}

unsafe fn set_handler_ist(v: usize, h: u64, attr: u8, ist: u8) {
    let e = IdtEntry::new_ist(h, crate::gdt::KERNEL_CODE_SEL, attr, ist);
    (&raw mut IDT).cast::<IdtEntry>().add(v).write(e);
}

// -----------------------------------------------------------------------
// syscall/sysret MSR 配置
//
// 启用 SYSCALL/SYSRET 快速系统调用路径（与 int 0x80 并存）。必须在
// percpu::init_bsp() 之后调用（syscall_entry 依赖 GS-base 已指向 per-CPU）。
//
// STAR (0xC0000081):
//   [47:32] SYSCALL 时 CS=该值, SS=该值+8  -> 用 K-code(0x08) => SS=0x10 K-data ✓
//   [63:48] SYSRET  时 CS=该值+16, SS=该值+8 -> 用 0x10       => CS=0x20|3 U-code, SS=0x18|3 U-data ✓
// LSTAR = syscall_entry 入口。
// FMASK = 进入内核时要清零的 RFLAGS 位（清 IF 关中断，清 DF/TF/AC 等）。
// EFER.SCE(bit0) = 1 启用 SYSCALL。
// -----------------------------------------------------------------------
pub fn init_syscall() {
    use crate::percpu::{rdmsr, wrmsr, IA32_EFER, IA32_FMASK, IA32_LSTAR, IA32_STAR};
    unsafe {
        let star: u64 = (0x08u64 << 32) | (0x10u64 << 48);
        wrmsr(IA32_STAR, star);
        wrmsr(IA32_LSTAR, syscall_entry as u64);
        // 清 IF(0x200) TF(0x100) DF(0x400) AC(0x40000) 等，进入内核即关中断
        wrmsr(IA32_FMASK, 0x4_0700);
        let efer = rdmsr(IA32_EFER);
        wrmsr(IA32_EFER, efer | 1 | (1 << 11)); // SCE | NXE
    }
}

// -----------------------------------------------------------------------
// 8259 PIC remap
// -----------------------------------------------------------------------
const PIC1_CMD: u16 = 0x20;
const PIC1_DATA: u16 = 0x21;
const PIC2_CMD: u16 = 0xA0;
const PIC2_DATA: u16 = 0xA1;
const PIC_EOI: u8 = 0x20;

fn remap_pic() {
    use crate::io::{io_wait, outb};
    unsafe {
        outb(PIC1_CMD, 0x11);
        io_wait();
        outb(PIC2_CMD, 0x11);
        io_wait();
        outb(PIC1_DATA, 0x20);
        io_wait();
        outb(PIC2_DATA, 0x28);
        io_wait();
        outb(PIC1_DATA, 0x04);
        io_wait();
        outb(PIC2_DATA, 0x02);
        io_wait();
        outb(PIC1_DATA, 0x01);
        io_wait();
        outb(PIC2_DATA, 0x01);
        io_wait();
        // Unmask timer (IRQ0) and COM1 (IRQ4); IRQ1(PS/2 键盘) 已随 PS/2 移除屏蔽
        outb(PIC1_DATA, 0xF6);
        outb(PIC2_DATA, 0xFF);
    }
}

pub fn pic_eoi(irq: u8) {
    unsafe {
        if irq >= 8 {
            crate::io::outb(PIC2_CMD, PIC_EOI);
        }
        crate::io::outb(PIC1_CMD, PIC_EOI);
    }
}

// -----------------------------------------------------------------------
// Interrupt frame structs (x86_64: CPU always pushes rsp/ss)
// -----------------------------------------------------------------------
#[repr(C)]
pub struct InterruptFrame {
    pub rip: u64,
    pub cs: u64,
    pub rflags: u64,
    pub rsp: u64,
    pub ss: u64,
}
