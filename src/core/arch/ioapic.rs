// src/core/arch/ioapic.rs：I/O APIC（x86_64）。
//
// P6-1c：将外设中断从 8259 直通迁移到 I/O APIC。IOAPIC 接管 legacy IRQ
// （键盘 IRQ1、串口 IRQ4 等），并为 MSI/MSI-X 统一转发到 LAPIC，
// 为后续负载均衡和 MSI 扩展打基础。
// 映射：IOAPIC 默认 MMIO 基址为 0xFEC0_0000，LAPIC 为 0xFEE0_0000；
// 二者位于内核 MMIO 区（PML4[0] -> PDPT[3] -> MMIO_PD）。
// 用户页表共享 PDPT[3]（supervisor，由 vmm_user/vmm_cow 建立），内核可在任意 CR3
// 下访问这些寄存器。
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{AtomicU32, Ordering};

pub const IOAPIC_DEFAULT_BASE: u32 = 0xFEC0_0000;

const REG_SEL: usize = 0x00;
const REG_WIN: usize = 0x10;
const REG_VER: u8 = 0x01;
const REG_REDIR_BASE: u32 = 0x10;
// IOREDTBL[n]：低 32 位寄存器为 0x10+2n，高 32 位寄存器为 0x10+2n+1。

const REDIR_MASK: u64 = 1 << 16;
const REDIR_TRIGGER_LEVEL: u64 = 1 << 15;
const REDIR_POLARITY_LOW: u64 = 1 << 13;
const REDIR_DM_FIXED: u64 = 0;

static IOAPIC_BASE: AtomicU32 = AtomicU32::new(IOAPIC_DEFAULT_BASE);

fn read_reg(reg: u8) -> u32 {
    let base = IOAPIC_BASE.load(Ordering::Relaxed) as usize;
    unsafe {
        write_volatile((base + REG_SEL) as *mut u32, reg as u32);
        read_volatile((base + REG_WIN) as *mut u32)
    }
}

fn write_reg(reg: u8, val: u32) {
    let base = IOAPIC_BASE.load(Ordering::Relaxed) as usize;
    unsafe {
        write_volatile((base + REG_SEL) as *mut u32, reg as u32);
        write_volatile((base + REG_WIN) as *mut u32, val);
    }
}

pub fn read_redir(gsi: u32) -> u64 {
/// 读取重定向表项（gsi 为全局系统中断号，减去 gsi_base 后作为索引）。
    let reg = REG_REDIR_BASE + gsi * 2;
    let lo = read_reg(reg as u8) as u64;
    let hi = read_reg((reg + 1) as u8) as u64;
    lo | (hi << 32)
}

/// 写入重定向表项：先写高 32 位（目标），再写低 32 位（向量和屏蔽位）。
pub fn write_redir(gsi: u32, entry: u64) {
// 这样可避免中间状态将中断投递到错误向量。
    let reg = REG_REDIR_BASE + gsi * 2;
    write_reg((reg + 1) as u8, ((entry >> 32) & 0xFFFF_FFFF) as u32);
    write_reg(reg as u8, (entry & 0xFFFF_FFFF) as u32);
}

pub fn mask_gsi(gsi: u32) {
    write_redir(gsi, read_redir(gsi) | REDIR_MASK);
}

pub fn route(gsi: u32, vector: u8, level: bool, active_high: bool) -> Result<(), ()> {
/// ??GSI 路由到本 CPU（BSP）LAPIC 的固定向量 ?/// level / active_high： ??MADT IRQ source override 或设备事实决定 ??
    let ver = read_reg(REG_VER);
    let max_gsi = ((ver >> 16) & 0xFF) as u32;
    if gsi > max_gsi {
        return Err(());
    }
    let mut entry: u64 = REDIR_DM_FIXED | (vector as u64);
    if level {
        entry |= REDIR_TRIGGER_LEVEL;
    }
    if !active_high {
        entry |= REDIR_POLARITY_LOW;
    }
    // 物理目标 = BSP ??LAPIC ID（当前固定投 ?BSP；SMP 亲和改造后再扩展）??
entry |= ((crate::apic::lapic_id() as u64) & 0xFF) << 56;
    write_redir(gsi, entry & !REDIR_MASK);
    Ok(())
}

fn mask_all_pic() {
// 8259 全屏蔽：IOAPIC 接管后双投递会乱 ?
    use crate::io::{io_wait, outb};
    unsafe {
        outb(0x21, 0xFE); // IRQ0 (PIT) 保留 8259，其余 mask（BSP 时钟走 8259）
        io_wait();
        outb(0xA1, 0xFF);
    }
}

/// 初始 ?I/O APIC 并接 ?legacy 外设中断??///
/// 路由表（Q35 标准，与 IDT 现有向量一一对应）：
///   IRQ1 (PS/2 键 ??       -> GSI1      -> vector 33
///   IRQ4 (COM1 串口输入)   -> GSI4      -> vector 36
///   IRQ9/10/11 (AHCI/virtio 直通备 ? -> GSI9/10/11 -> vector 41/42/43
///   IRQ0 (PIT) 不路由：P6 起调度由 LAPIC one-shot 驱动，PIT 不再需要中断 ?///   其 ??GSI 全 ??mask??/// MADT ??IRQ source override 时按其极 ?触发；无则 ??legacy 默 ??
pub fn init() {
// （edge、active-high）路由 ?
    let base = crate::acpi::ioapic_addr();
    if base == 0 {
        crate::err::degrade(
            crate::err::Code::IrqIoapicMissing,
            "no I/O APIC in MADT; keeping 8259 routing",
        );
        return;
    }
    IOAPIC_BASE.store(base, Ordering::Relaxed);

    let ver = read_reg(REG_VER);
    let max_gsi = ((ver >> 16) & 0xFF) as u32;
    crate::println!(
        "[IOAPIC] base={:#010x} ver={:#x} max_gsi={}",
        base,
        ver,
        max_gsi
    );

    for gsi in 0..=max_gsi {
    // 1) ??mask，避免初始化期间误投递 ?
        mask_gsi(gsi);
    }

    let mut routed_ok = true;
    // 2) legacy IRQ -> 向量路由（先 ?MADT override 决定极 ?触发） ?
    let mut do_route = |irq: u8, vector: u8, def_level: bool, def_high: bool| {
        let (gsi, level, high) = match crate::acpi::irq_override(irq) {
            Some((g, flags)) => {
                let pol = flags & 0b11;
                let trig = (flags >> 2) & 0b11;
                let high = match pol {
                // 极性：1=active-high??=active-low??=conforms（用默认） ??
                    1 => true,
                    3 => false,
                    _ => def_high,
                };
                let level = match trig {
                // 触发 ?=edge??=level??=conforms（用默认） ??
                    1 => false,
                    3 => true,
                    _ => def_level,
                };
                (g, level, high)
            }
            None => (irq as u32, def_level, def_high),
        };
        match route(gsi, vector, level, high) {
            Ok(()) => {
                crate::dmesg::log(
                    crate::dmesg::LOG_INFO,
                    "ioapic: legacy IRQ routed to IOAPIC",
                );
            }
            Err(()) => {
                routed_ok = false;
                crate::err::report(
                    crate::err::Code::IrqIoapicRoute,
                    "ioapic: redirection entry programming failed",
                );
            }
        }
    };
    do_route(1, 33, false, true);
    // P6-2: BSP 时钟恢复走 PIT（vector 32）：TCG 下 LAPIC one-shot 到期中断
    // 不注入（QEMU TCG 限制），BSP 调度/timer 唤醒必须由 PIT 10ms tick 驱动。
    // AP 仍走 LAPIC one-shot（vector 40）。
    do_route(4, 36, false, true);
    do_route(9, 41, false, true);
    do_route(10, 42, false, true);
    do_route(11, 43, false, true);

    // 3) 键盘(IRQ1)回退到 8259 直连:实测 IOAPIC/LAPIC 路径在长 IF 关窗
    //    (大进程 exec/exit)下会整段丢边沿(QEMU PS/2 队列溢出),而 8259
    //    IRR 会锁存边沿、sti 后补交付(延迟但不丢)。屏蔽 IOAPIC GSI1
    //    防双投递,IMR 放行 IRQ1。
    mask_gsi(1);

    // 4) 8259 掩码:放行 IRQ0(PIT) 与 IRQ1(键盘),其余全屏蔽(中断只走 IOAPIC)。
    {
        use crate::io::{io_wait, outb};
        unsafe {
            outb(0x21, 0xFC);
            io_wait();
            outb(0xA1, 0xFF);
        }
    }

    if routed_ok {
        crate::dmesg::log(
            crate::dmesg::LOG_INFO,
            "ioapic: legacy IRQs routed; keyboard on 8259, rest via IOAPIC",
        );
    }
}
