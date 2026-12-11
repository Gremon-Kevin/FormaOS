// src/apic.rs — Local APIC (LAPIC) driver, x86_64
//
// The BSP keeps using the PIT for the existing scheduler. APs use their local
// LAPIC timer only as an execution/liveness probe until per-CPU scheduling is
// ready. The AP timer handler must therefore stay scheduler-free.
//
// LAPIC MMIO 默认物理基址 0xFEE0_0000，经内核 MMIO 区（PML4[3]，3-4 GiB 窗口）
// 恒等映射，用户页表共享该条目（保持 supervisor，见 vmm_user/vmm_cow）。内核
// 中断处理在任意进程 CR3 下均可直接 volatile 读写，无需切换页表。多核共享
// 同一 MMIO 基址，但每个 CPU 访问到的是
// 自己的 LAPIC（硬件按执行核路由）。

use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

/// LAPIC MMIO 默认基址（IA32_APIC_BASE 复位默认值）。
pub const LAPIC_DEFAULT_BASE: u32 = 0xFEE0_0000;

// 寄存器偏移（相对 LAPIC 基址，均为 32 位对齐 MMIO）。
const REG_ID: u32 = 0x020; // Local APIC ID
#[allow(dead_code)]
const REG_VER: u32 = 0x030; // Local APIC Version
const REG_EOI: u32 = 0x0B0; // End Of Interrupt
const REG_SVR: u32 = 0x0F0; // Spurious Interrupt Vector Register
const REG_TPR: u32 = 0x080; // Task Priority Register（>0 会屏蔽同级及更低优先级中断）
const REG_LVT_TIMER: u32 = 0x320; // Local Vector Table: timer
const REG_TIMER_INITIAL: u32 = 0x380;
const REG_TIMER_CURRENT: u32 = 0x390; // current count (decrements toward 0)
const REG_TIMER_DIVIDE: u32 = 0x3E0;
#[allow(dead_code)]
const REG_ESR: u32 = 0x280; // Error Status
const REG_ICR_LOW: u32 = 0x300; // Interrupt Command Register [31:0]
const REG_ICR_HIGH: u32 = 0x310; // Interrupt Command Register [63:32]

// SVR bit8 = APIC Software Enable。
const SVR_ENABLE: u32 = 1 << 8;
const SPURIOUS_VEC: u32 = 0xFF;
pub const AP_TIMER_VECTOR: u8 = 40;
/// 跨核唤醒 IPI 的独立向量（0005 §12.80）。
///
/// 曾与定时器共用 40：定时器 ISR 位一旦残留，PPR=40 会把同优先级的 IPI
/// 一起挡在 IRR —— 被唤醒的核永远醒不过来，整机只剩它自己的 tick 在跑。
/// 独立向量（0xF0，高于 40）保证"叫醒"这条路径永远不被定时器状态影响。
pub const IPI_VECTOR: u8 = 0xF0;
/// 跨核 TLB shootdown（0xF1）：目标核整 TLB 冲刷后记账。
pub const TLB_VECTOR: u8 = 0xF1;
const ICR_DM_FIXED: u32 = 0x0000_0000;
/// Delivery Mode = NMI（用于 panic 停核）。
const ICR_DM_NMI: u32 = 0b100 << 8;
/// Destination shorthand = all excluding self（NMI 广播）。
const ICR_DEST_ALL_BUT_SELF: u32 = 0b11 << 18;
const TIMER_PERIODIC: u32 = 1 << 17;
/// LVT bit18 = TSC-deadline 模式（写 MSR 0x6E0 的绝对 TSC 值）。
const TIMER_DEADLINE: u32 = 1 << 18;
/// IA32_TSC_DEADLINE MSR。
const MSR_TSC_DEADLINE: u32 = 0x6E0;
const TIMER_DIVIDE_BY_16: u32 = 0b0011;

// tickless 转换后的 AP timer 计数换算：初始为保守默认（bus≈100MHz、÷16
// 分频 → 160ns/count → 10ms ≈ 62500），init_ap_timer 里用 CURRENT COUNT
// 实测校准后覆盖。宁快勿慢：校准偏差只会让 slice/兜底变短（更频繁），
// 变长（更慢）才危险。
static APIC_COUNT_PER_10MS: AtomicU32 = AtomicU32::new(62_500);
/// BSP 是否已完成 LAPIC 定时器校准。LAPIC 总线时钟是全机共用的，AP 不再
/// 各自测一遍：AP 的定时器在启动早期常常还没开始递减，测出来就是回绕值
/// （实测 cpu=!1 per10ms=!626558 / cpu=0 elapsed=4.29e9），于是每颗 AP 都
/// 落到默认值，全机 slice 周期被放大成数倍。
static APIC_CALIBRATED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
/// TSC 频率（kHz，0 = 未知）。TSC-deadline 模式要用它把纳秒换成 TSC 刻度。
static TSC_KHZ: AtomicU64 = AtomicU64::new(0);
/// LVT 定时器是否处于 TSC-deadline 模式（LVT bit18）。
static DEADLINE_MODE: AtomicBool = AtomicBool::new(false);

// ICR delivery-mode / 控制位。
const ICR_DM_INIT: u32 = 0b101 << 8; // Delivery Mode = INIT
const ICR_DM_STARTUP: u32 = 0b110 << 8; // Delivery Mode = Start-Up (SIPI)
const ICR_LEVEL_ASSERT: u32 = 1 << 14; // Level = Assert
const ICR_DELIV_PENDING: u32 = 1 << 12; // Delivery Status = Send Pending

/// 当前使用的 LAPIC 基址（init_bsp 时从 MADT 读取，回退默认值）。
static LAPIC_BASE: AtomicU32 = AtomicU32::new(LAPIC_DEFAULT_BASE);
/// CPUID 报告 x2APIC 且 IA32_APIC_BASE.EXTD 已置位：寄存器走 MSR。
static X2APIC: AtomicBool = AtomicBool::new(false);
/// LAPIC 已经软使能、MMIO 可安全访问。panic 可能发生在 init 之前，
/// 此时不能去写 ICR（未映射的 MMIO 会二次异常）。
static APIC_READY: AtomicBool = AtomicBool::new(false);
/// panic 已经广播 NMI；所有核的 NMI handler 见到后停在 hlt 循环。
static PANIC_STOP: AtomicBool = AtomicBool::new(false);
static AP_TIMER_TICKS: [AtomicU32; 64] = [const { AtomicU32::new(0) }; 64];

#[inline(always)]
fn reg_ptr(reg: u32) -> *mut u32 {
    (LAPIC_BASE.load(Ordering::Relaxed) as usize + reg as usize) as *mut u32
}

#[inline(always)]
fn read(reg: u32) -> u32 {
    if X2APIC.load(Ordering::Relaxed) {
        if reg == REG_ICR_LOW {
            return unsafe { crate::percpu::rdmsr(0x830) } as u32;
        }
        if let Some(msr) = x2_msr(reg) {
            return unsafe { crate::percpu::rdmsr(msr) } as u32;
        }
    }
    unsafe { read_volatile(reg_ptr(reg)) }
}

#[inline(always)]
fn write(reg: u32, val: u32) {
    if X2APIC.load(Ordering::Relaxed) {
        match reg {
            // ICR 不在此处写：x2APIC 的 ICR 是**一条 64 位 MSR**，必须用
            // `send_icr` 一次 wrmsr 写全。旧实现把高/低两半存进全局
            // `X2_ICR_HIGH` 再拼装，两个 CPU 并发发 IPI 会互相串写目标核
            // （TLB shootdown 打到错误 CPU → 陈旧映射 → iretq 坏帧）。
            REG_EOI => {
                // x2APIC EOI 是零操作数写。
                unsafe { crate::percpu::wrmsr(0x80B, 0) };
                return;
            }
            _ => {
                if let Some(msr) = x2_msr(reg) {
                    unsafe { crate::percpu::wrmsr(msr, val as u64) };
                    return;
                }
            }
        }
    }
    unsafe {
        write_volatile(reg_ptr(reg), val);
    }
}

fn x2_msr(reg: u32) -> Option<u32> {
    Some(match reg {
        REG_ID => 0x802,
        REG_VER => 0x803,
        REG_TPR => 0x808,
        REG_SVR => 0x80F,
        REG_ESR => 0x828,
        REG_LVT_TIMER => 0x832,
        REG_TIMER_INITIAL => 0x838,
        REG_TIMER_CURRENT => 0x839,
        REG_TIMER_DIVIDE => 0x83E,
        0x200..=0x270 if (reg - 0x200) % 0x10 == 0 => 0x810 + (reg - 0x200) / 0x10,
        _ => return None,
    })
}

/// 本 CPU 的 LAPIC ID（bits 24..31）。
/// 逻辑 cpu_id → 物理 APIC ID（SMP 阶段 4 第一块：跨核 IPI 需要）。
/// BSP=0 在 init_bsp 登记；AP 在 ap_main 里按在线顺序登记。
static CPU_APIC_IDS: [AtomicU32; 64] = [const { AtomicU32::new(0xFF) }; 64]; // 0xFF=未登记

pub fn register_cpu(cpu_id: u8, apic_id: u8) {
    if (cpu_id as usize) < CPU_APIC_IDS.len() {
        CPU_APIC_IDS[cpu_id as usize].store(apic_id as u32, Ordering::Relaxed);
    }
}

pub fn apic_id_of(cpu_id: u8) -> u32 {
    CPU_APIC_IDS[cpu_id as usize].load(Ordering::Relaxed)
}

/// 向指定逻辑 CPU 发送「唤醒」IPI（fixed delivery，vector 40 = APIC timer
/// handler）。目标核在 idle 的 sti;hlt 里被中断唤醒，其 handler 置
/// need_resched，trap 返回路径即进调度器。
pub fn send_ipi(cpu_id: u8) {
    send_ipi_vector(cpu_id, IPI_VECTOR);
}

/// 向指定核发 TLB shootdown IPI（0xF1）。
pub fn send_tlb_ipi(cpu_id: u8) {
    send_ipi_vector(cpu_id, TLB_VECTOR);
}

/// panic 停核：置全局标记，然后向所有其它核广播 NMI。
///
/// NMI 用 destination shorthand = all-excluding-self，不需要逐核 apic_id；
/// ICR 的 delivery status 只保证"已投递到总线"，对方在 NMI handler 里看到
/// `PANIC_STOP` 后 `cli; hlt`，不会再运行任何内核/用户代码。
pub fn panic_stop_others() {
    PANIC_STOP.store(true, Ordering::SeqCst);
    // 早期 panic（LAPIC 尚未软使能/映射）不能碰 ICR。
    if !APIC_READY.load(Ordering::Acquire) {
        return;
    }
    icr_wait();
    // shorthand=all-excluding-self：目标字段被忽略，dest 传 0。
    send_icr(0, ICR_DM_NMI | ICR_DEST_ALL_BUT_SELF);
    icr_wait();
}

/// NMI handler 用：panic 已开始，当前核必须停住。
#[inline]
pub fn panic_stopped() -> bool {
    PANIC_STOP.load(Ordering::Acquire)
}

fn send_ipi_vector(cpu_id: u8, vector: u8) {
    if (cpu_id as usize) >= CPU_APIC_IDS.len() {
        return;
    }
    let apic = apic_id_of(cpu_id);
    if apic == 0xFF {
        return; // 未登记（不存在的核）；0 是合法 APIC ID（BSP 通常为 0），必须发送
    }
    icr_wait();
    send_icr(apic, ICR_DM_FIXED | vector as u32);
}

pub fn lapic_id() -> u8 {
    // xAPIC 的 ID 在 MMIO ID 寄存器 [31:24]；x2APIC 的 ID 是 MSR 0x802 的
    // 低 32 位（不是把 MMIO 的布局再右移）。这里必须分开读，否则 APIC ID
    // 不是 0 的核会被读成 0（AP 全被登记成 BSP，跨核 IPI 全打到 BSP）。
    if X2APIC.load(Ordering::Relaxed) {
        (unsafe { crate::percpu::rdmsr(0x802) } & 0xFF) as u8
    } else {
        (read(REG_ID) >> 24) as u8
    }
}

/// 让**本核**进入 x2APIC 模式。
///
/// x2APIC 使能位在 per-CPU 的 IA32_APIC_BASE MSR 里：BSP 在 `init_bsp`
/// 打开后，AP 复位状态仍是 xAPIC。AP 必须在任何 LAPIC MSR 访问（`lapic_id`
/// / SVR / timer）之前调用本函数，否则 `rdmsr 0x802` 直接 #GP。
pub fn enable_x2apic_this_cpu() {
    if !X2APIC.load(Ordering::Relaxed) {
        return;
    }
    let base = unsafe { crate::percpu::rdmsr(0x1B) };
    if base & (1 << 10) == 0 {
        unsafe { crate::percpu::wrmsr(0x1B, base | (1 << 11) | (1 << 10)) };
    }
}

/// 通知 LAPIC 中断处理完成（本阶段未接管 IRQ，暂留作后续用）。
#[allow(dead_code)]
pub fn eoi() {
    write(REG_EOI, 0);
}

/// BSP 上启用 LAPIC：确定基址（MADT 优先），软启用 SVR。
/// 支持 x2APIC 时切到 MSR 访问（真机/较新 QEMU），否则保持 MMIO。
pub fn init_bsp() {
    let x2 = unsafe { core::arch::x86_64::__cpuid(1).ecx } & (1 << 21) != 0;
    if x2 {
        // IA32_APIC_BASE: bit11 = APIC global enable, bit10 = x2APIC enable。
        let base = unsafe { crate::percpu::rdmsr(0x1B) };
        unsafe { crate::percpu::wrmsr(0x1B, base | (1 << 11) | (1 << 10)) };
        X2APIC.store(true, Ordering::Release);
        // x2APIC ID 是 32 位；逻辑核表仍用 u8（QEMU/常见真机 <256）。
        register_cpu(0, (unsafe { crate::percpu::rdmsr(0x802) } & 0xFF) as u8);
        write(REG_SVR, read(REG_SVR) | SVR_ENABLE | SPURIOUS_VEC);
        APIC_READY.store(true, Ordering::Release);
        return;
    }
    // 登记 BSP 自身的 apic_id（cpu_id=0）。
    register_cpu(0, lapic_id());

    let madt_base = crate::acpi::lapic_addr();
    LAPIC_BASE.store(
        if madt_base != 0 {
            madt_base
        } else {
            LAPIC_DEFAULT_BASE
        },
        Ordering::Relaxed,
    );
    // 软启用 + 设置 spurious 向量。
    write(REG_SVR, read(REG_SVR) | SVR_ENABLE | SPURIOUS_VEC);
    APIC_READY.store(true, Ordering::Release);
}

/// LAPIC 定时器初始化（每个 CPU 各调一次，探测/校准只做一次）。
///
/// 时基优先级（与 Linux/Windows 的做法一致：参考时钟必须是独立硬件，
/// 不能是待校准对象自己）：
///   1. **TSC-deadline**（CPUID.1:ECX[24]）：写绝对 TSC 截止值，根本不需要
///      标定 LAPIC，只需 TSC 频率（CPUID 0x15/0x16 或对 PM Timer 实测）；
///   2. 没有 TSC-deadline 时，用 **ACPI PM Timer（3.579545MHz 写死）** 做参考
///      标定 LAPIC ÷16 计数；
///   3. 平台连 PM Timer 都没给 → 退回 PIT 通道 2 的 50ms 基准；
///   4. 全都不可信 → 按“是否虚拟机”取兜底常量（不是配置项，只是安全网）。
pub fn init_ap_timer() {
    // x2APIC 是 per-CPU MSR 模式：AP 也要置 EXTD，否则 MSR 访问 #GP。
    // （ap_main 已提前调用；这里保留一次，保证任何调用顺序都安全。）
    enable_x2apic_this_cpu();
    // AP 的 local APIC 需要自己软启用（BSP 在 init_bsp 已启用，AP 没有；
    // 重复写对 BSP 幂等）。否则 AP 的 LVT 定时器中断不会投递。
    write(REG_SVR, read(REG_SVR) | SVR_ENABLE | SPURIOUS_VEC);
    // 探测与校准全机只做一次（LAPIC/TSC 时钟全机一致）。
    if APIC_CALIBRATED.swap(true, Ordering::Relaxed) == false {
        write(REG_TIMER_DIVIDE, TIMER_DIVIDE_BY_16);
        detect_timebase();
    }
    if DEADLINE_MODE.load(Ordering::Relaxed) {
        // bit18 = TSC-deadline 模式：此后 INITIAL 写入被忽略，必须写 MSR 0x6E0。
        write(REG_LVT_TIMER, TIMER_DEADLINE | AP_TIMER_VECTOR as u32);
    } else {
        // 转 one-shot（bit17=0），中断处理里由调度器重臂。
        write(REG_LVT_TIMER, AP_TIMER_VECTOR as u32);
    }
    arm_ap_timer(idle_count());
}

/// 探测本机时基：TSC 频率、LAPIC 计数、以及要不要用 TSC-deadline。
fn detect_timebase() {
    // --- 1. TSC 频率：先对 PM Timer 实测（不依赖 CPUID 声称的晶振值） ---
    let measured_khz = measure_tsc_khz_pm().filter(|k| (100_000..=10_000_000).contains(k));
    let cpuid_khz = cpuid_tsc_khz();
    let tsc_khz = measured_khz.or(cpuid_khz);
    if let Some(k) = tsc_khz {
        TSC_KHZ.store(k, Ordering::Relaxed);
        crate::println!(
            "[CLK] tsc khz={} src={}",
            k,
            if measured_khz.is_some() { "pm" } else { "cpuid" }
        );
    }

    // --- 2. LAPIC ÷16 计数：用 TSC 当参考（见 measure_lapic_vs_tsc 的注释） ---
    let measured = measure_lapic_vs_tsc();
    if let Some(v) = measured {
        APIC_COUNT_PER_10MS.store(v, Ordering::Relaxed);
        crate::println!("[CLK] apic calib per10ms={} ref=tsc", v);
    } else if let Some(v) = calibrate_lapic_pit() {
        APIC_COUNT_PER_10MS.store(v, Ordering::Relaxed);
        crate::println!("[CLK] apic calib per10ms={} ref=pit", v);
    } else if let Some(v) = calibrate_lapic_pm() {
        APIC_COUNT_PER_10MS.store(v, Ordering::Relaxed);
        crate::println!("[CLK] apic calib per10ms={} ref=pm", v);
    } else {
        let hv = hypervisor_signature();
        let v = if hv { HV_COUNT_PER_10MS } else { 62_500 };
        APIC_COUNT_PER_10MS.store(v, Ordering::Relaxed);
        crate::dmesg::log(
            crate::dmesg::LOG_WARN,
            "apic: no usable reference clock; virtualization-aware default used",
        );
        crate::println!("[CLK] apic calib fallback per10ms={} hv={}", v, hv as u8);
    }

    // --- 3. 有 TSC-deadline 且 TSC 频率可信 → 用绝对截止值，绕开 LAPIC 校准 ---
    let deadline = cpuid_tsc_deadline() && TSC_KHZ.load(Ordering::Relaxed) > 0;
    DEADLINE_MODE.store(deadline, Ordering::Relaxed);
    crate::println!(
        "[CLK] timer mode={}",
        if deadline { "tsc-deadline" } else { "lapic-count" }
    );
}

/// TSC 频率（kHz）从 CPUID 读：0x15 给 晶振/分数，0x16 给标称 MHz。
/// 读不到返回 None（不猜）。
fn cpuid_tsc_khz() -> Option<u64> {
    unsafe {
        let l15 = core::arch::x86_64::__cpuid(0x15);
        if l15.eax != 0 && l15.ebx != 0 && l15.ecx != 0 {
            let hz = (l15.ecx as u64).saturating_mul(l15.ebx as u64) / l15.eax as u64;
            if hz > 0 {
                return Some(hz / 1000);
            }
        }
        let l16 = core::arch::x86_64::__cpuid(0x16);
        if l16.eax != 0 {
            return Some(l16.eax as u64 * 1000);
        }
        // CPUID 0x15 在 QEMU/TCG 常报 0：没有别的来源就交给实测。
        let _ = core::arch::x86_64::__cpuid(0);
    }
    None
}

/// CPUID.1:ECX[24] = TSC-deadline 定时器可用。
fn cpuid_tsc_deadline() -> bool {
    unsafe { core::arch::x86_64::__cpuid(1).ecx & (1 << 24) != 0 }
}

/// 用 ACPI PM Timer 的 50ms（178,977 tick）实测 TSC 频率（kHz）。
///
/// PM Timer 的 3.579545MHz 是规范常量，不受 TCG 调度影响；TSC 在
/// “对 PM Timer 的实测”与 “CPUID 声称值”之间若差得离谱，就退回 CPUID。
fn measure_tsc_khz_pm() -> Option<u64> {
    let p0 = crate::acpi::pm_timer_read()?;
    let t0 = unsafe { core::arch::x86_64::_rdtsc() };
    if !crate::acpi::pm_wait_ticks(PM_TICKS_50MS) {
        return None;
    }
    let p1 = crate::acpi::pm_timer_read()?;
    let t1 = unsafe { core::arch::x86_64::_rdtsc() };
    let pm_delta = p1.wrapping_sub(p0) as u64;
    if pm_delta == 0 || t1 <= t0 {
        return None;
    }
    // ns = pm_delta * 1e9 / 3_579_545；kHz = tsc_delta / (ns/1e6)
    let ns = pm_delta.saturating_mul(1_000_000_000) / PM_HZ;
    if ns == 0 {
        return None;
    }
    Some((t1 - t0).saturating_mul(1_000_000) / ns)
}

/// 用 TSC 当参考时钟标定 LAPIC ÷16 计数。
///
/// 为什么不用 PIT/PM Timer 做基准：那两者都要在等待窗口里**反复做端口 I/O**，
/// 每次 I/O 在 TCG 里都是一次 VM-exit，而 QEMU 会借每次 exit 把虚拟时钟
/// 追赶一次 —— 被测的 LAPIC 计数于是被“多算”了上千倍（实测 50ms 窗口读到
/// 4.29e9 = 整整一圈回绕）。TSC 与 LAPIC 都可以用 rdmsr 读，全程零端口 I/O，
/// 观测扰动最小；TSC 频率已由 PM Timer 实测（见 measure_tsc_khz_pm）。
fn measure_lapic_vs_tsc() -> Option<u32> {
    let khz = TSC_KHZ.load(Ordering::Relaxed);
    if khz == 0 {
        return None;
    }
    // 8.4M 计数：真机 ÷16 下约 134ms，TCG 下更短；一次性开销可接受。
    const C: u32 = 0x007F_FFFF;
    // one-shot 模式，装一个已知初始值。
    write(REG_LVT_TIMER, AP_TIMER_VECTOR as u32);
    write(REG_TIMER_INITIAL, C);
    let t0 = unsafe { core::arch::x86_64::_rdtsc() };
    let mut spins: u64 = 0;
    loop {
        // 递减到 0 = 到期；读 CURRENT 不产生端口 I/O。
        if read(REG_TIMER_CURRENT) == 0 {
            break;
        }
        spins += 1;
        if spins > 200_000_000 {
            return None;
        }
    }
    let t1 = unsafe { core::arch::x86_64::_rdtsc() };
    if t1 <= t0 {
        return None;
    }
    // ns = tsc_ticks * 1e6 / khz；counts/10ms = C / (ns/1e7) = C*1e7/ns
    let ns = (t1 - t0).saturating_mul(1_000_000) / khz;
    if ns == 0 {
        return None;
    }
    let v = (C as u64).saturating_mul(10_000_000) / ns;
    let v = v as u32;
    // 合理带放宽到 40k..40M：真机 ÷16 ≈ 62.5k，TCG 的 LAPIC 计数换算出来
    // 是 1.7e7/10ms（rdmsr 实测 8.4M 计数只走 ~5ms）。这是“平台差异”而不是
    // 伪值，超过 40M 才算回绕/停摆。
    if (40_000..=40_000_000).contains(&v) {
        Some(v)
    } else {
        crate::println!(
            "[CLK] lapic probe ref=tsc out-of-band per10ms={} ns={}",
            v,
            ns
        );
        None
    }
}


fn calibrate_lapic_pm() -> Option<u32> {
    let p0 = crate::acpi::pm_timer_read()?;
    write(REG_LVT_TIMER, TIMER_PERIODIC | AP_TIMER_VECTOR as u32);
    write(REG_TIMER_INITIAL, 0xFFFF_FFFF);
    let t0 = read(REG_TIMER_CURRENT);
    let ok = crate::acpi::pm_wait_ticks(PM_TICKS_50MS);
    let p1 = crate::acpi::pm_timer_read()?;
    let t1 = read(REG_TIMER_CURRENT);
    let v = pick_per_10ms(t0, t1);
    if v.is_none() {
        crate::println!(
            "[CLK] lapic probe ref=pm ok={} t0={:x} t1={:x} pm0={:x} pm1={:x} dpm={}",
            ok as u8,
            t0,
            t1,
            p0,
            p1,
            p1.wrapping_sub(p0)
        );
    }
    v
}

/// 旧路径：PIT 通道 2 的 50ms 基准（平台没有 PM Timer 时才用）。
fn calibrate_lapic_pit() -> Option<u32> {
    write(REG_LVT_TIMER, TIMER_PERIODIC | AP_TIMER_VECTOR as u32);
    write(REG_TIMER_INITIAL, 0xFFFF_FFFF);
    let t0 = read(REG_TIMER_CURRENT);
    pit2_wait_50ms();
    let t1 = read(REG_TIMER_CURRENT);
    let v = pick_per_10ms(t0, t1);
    if v.is_none() {
        crate::println!(
            "[CLK] lapic probe ref=pit t0={:x} t1={:x} fwd={} rev={}",
            t0,
            t1,
            t0.wrapping_sub(t1),
            t1.wrapping_sub(t0)
        );
    }
    v
}

/// 由 50ms 窗口两端的 CURRENT 计数推出「每 10ms 计数」。
///
/// 正反两向都试：早期启动阶段寄存器可能还没开始递减，正向得到回绕值、
/// 反向才是真值；只有落进合理带的那个才收。
fn pick_per_10ms(t0: u32, t1: u32) -> Option<u32> {
    let fwd = t0.wrapping_sub(t1) / 5;
    let rev = t1.wrapping_sub(t0) / 5;
    // 真机 ÷16 ≈ 62.5k/10ms；TCG（-cpu max）LAPIC 跑在 ~1GHz 虚拟 CPU
    // 时钟上，÷16 → 6.25e5/10ms。太小=还没开始递减，太大=整圈回绕。
    let plausible = |v: u32| (40_000..=900_000).contains(&v);
    if plausible(fwd) {
        Some(fwd)
    } else if plausible(rev) {
        Some(rev)
    } else {
        None
    }
}

/// 是否运行在虚拟化环境中（CPUID.1:ECX[31] = hypervisor present）。
///
/// 早期实现去比 0x40000000 的 12 字节厂商串，但 TCG 在 `-cpu max` 下不一定
/// 把厂商串填成 "TCGTCGTCGTCG"，比对失败就退化成真机默认值（实测 hv=0）。
/// CPUID 的 hypervisor 位是标准位，任何 hypervisor 都必须置位，更可靠。
fn hypervisor_signature() -> bool {
    unsafe { core::arch::x86_64::__cpuid(1).ecx & (1 << 31) != 0 }
}

/// 虚拟化环境下 LAPIC 总线时钟的经验兜底值（每 10ms 计数）。
///
/// 实测 TCG `-cpu max` 的 LAPIC ÷16 约 6.25e5/10ms（PM/PIT 两种参考一致）。
/// 真机是 62.5k。这个常量只在前三级参考全部不可用时生效。
const HV_COUNT_PER_10MS: u32 = 625_000;
/// ACPI PM Timer 的固定频率（规范 3.579545MHz）。
const PM_HZ: u64 = 3_579_545;
/// PM Timer 走过 50ms 需要的 tick 数（PM_HZ × 0.05）。
const PM_TICKS_50MS: u32 = 178_977;

/// 每 10ms 的 APIC 计数量（校准后）。
pub fn count_per_10ms() -> u32 {
    APIC_COUNT_PER_10MS.load(Ordering::Relaxed)
}

/// BSP 的本地 APIC timer：与 AP 相同流程（÷16 校准 + 转 one-shot）。
/// P6 起 BSP 不再由 PIT 100Hz 固定 tick 驱动调度，改由本 timer 的
/// one-shot 重臂驱动（tickless）；PIT 仅保留墙钟/兜底。
/// 校准失败时上报 err 模块，由调度器降级回 PIT。
pub fn init_bsp_timer() {
    init_ap_timer();
    crate::dmesg::log(
        crate::dmesg::LOG_INFO,
        "apic: BSP local timer one-shot (tickless)",
    );
    crate::println!(
        "[CLK] apic timer counts/10ms={} (10ms slice = {} counts)",
        count_per_10ms(),
        count_per_10ms()
    );
}

/// 纳秒 → APIC 初始计数值（÷16 分频）。clamp 到 [1, 0xFFFF_FFFF]，
/// 超出 32 位范围时饱和到最大（≈11 分钟 @160ns/count，兜底足够）。
pub fn ns_to_count(ns: u64) -> u32 {
    let cpm = APIC_COUNT_PER_10MS.load(Ordering::Relaxed) as u64;
    let cnt = if cpm == 0 { 62_500 } else { cpm };
    let count = ns.saturating_mul(cnt) / 10_000_000;
    count.clamp(1, 0xFFFF_FFFF) as u32
}

/// one-shot 重臂：写入 INITIAL COUNT 即从新值开始递减，到期后不再自动重载。
///
/// TSC-deadline 模式下改为把「现在 + count 折算出的纳秒」写成绝对 TSC 值：
/// 这条路径完全不依赖 LAPIC 总线频率，也就没有校准误差。
pub fn arm_ap_timer(count: u32) {
    if DEADLINE_MODE.load(Ordering::Relaxed) {
        let khz = TSC_KHZ.load(Ordering::Relaxed);
        if khz == 0 {
            // 兜底：频率未知就退回计数模式（不应发生）。
            DEADLINE_MODE.store(false, Ordering::Relaxed);
            write(REG_TIMER_INITIAL, count);
            return;
        }
        let cpm = count_per_10ms() as u64;
        let ns = if cpm == 0 {
            10_000_000
        } else {
            (count as u64).saturating_mul(10_000_000) / cpm
        };
        // 至少 2µs：截止值落在过去会立刻触发（也会把 slice 打成忙循环）。
        let ns = ns.max(2_000);
        let ticks = ns.saturating_mul(khz) / 1_000_000;
        let deadline = unsafe { core::arch::x86_64::_rdtsc() }.saturating_add(ticks.max(1));
        unsafe { crate::percpu::wrmsr(MSR_TSC_DEADLINE, deadline) };
    } else {
        write(REG_TIMER_INITIAL, count);
    }
}

/// 当前 LAPIC timer 计数（诊断：单次读取，0 且 INITIAL>0 说明已到期/停摆）。
pub fn timer_current() -> u32 {
    read(REG_TIMER_CURRENT)
}

/// 诊断：本次 one-shot 的初始计数（0 = 没装）。
pub fn timer_initial() -> u32 {
    read(REG_TIMER_INITIAL)
}

/// 诊断：LAPIC 服务中寄存器原始字（0 = ISR[0..31]，7 = ISR[224..255]）。
///
/// x2APIC 模式下 **ISR/IRR 没有 MSR**：这两个寄存器只在 xAPIC 的 MMIO 页里
/// 有（0x100 / 0x200）。已经切到 x2APIC 之后再去读那段 MMIO，读到的是未映射
/// 的地址，实测全 1（`[APIC] vec=0xff`、`isr[i]=0xffffffff`）——任何基于它的
/// 判断都会恒为真。这里必须先分流，宁可返回"不知道"（0）。
pub fn isr_word(i: u32) -> u32 {
    if X2APIC.load(Ordering::Relaxed) {
        return 0;
    }
    read(0x100 + i * 0x10)
}

/// 诊断：LAPIC 挂起中断寄存器原始字（同上：x2APIC 下不可读）。
pub fn irr_word(i: u32) -> u32 {
    if X2APIC.load(Ordering::Relaxed) {
        return 0;
    }
    read(0x200 + i * 0x10)
}

/// 诊断：处理器优先级（PPR）。被 ISR 抬高的值会把同级/更低向量挡在 IRR。
pub fn ppr() -> u32 {
    read(REG_TPR)
}

/// 每 CPU 的 timer 中断 enter/exit 计数与"仍在 handler 内"标志。
///
/// 判据：`enter - exit > 0` 且 `in_handler=true` 说明该核卡在 vector 40
/// 的 handler 里（tick 内部自旋/阻塞）——这正是 tick 停摆、而其它核与
/// 设备 IRQ 仍工作的形态。`enter == exit` 却不 tick，则是投递层问题。
pub static TIMER_ENTER: [AtomicU64; crate::gdt::MAX_CPUS] =
    [const { AtomicU64::new(0) }; crate::gdt::MAX_CPUS];
pub static TIMER_EXIT: [AtomicU64; crate::gdt::MAX_CPUS] =
    [const { AtomicU64::new(0) }; crate::gdt::MAX_CPUS];
pub static TIMER_IN_HANDLER: [AtomicBool; crate::gdt::MAX_CPUS] =
    [const { AtomicBool::new(false) }; crate::gdt::MAX_CPUS];

pub fn timer_enter() {
    let c = crate::percpu::cpu_id() as usize;
    if c < crate::gdt::MAX_CPUS {
        TIMER_IN_HANDLER[c].store(true, Ordering::Relaxed);
        TIMER_ENTER[c].fetch_add(1, Ordering::Relaxed);
    }
}

pub fn timer_exit() {
    let c = crate::percpu::cpu_id() as usize;
    if c < crate::gdt::MAX_CPUS {
        TIMER_EXIT[c].fetch_add(1, Ordering::Relaxed);
        TIMER_IN_HANDLER[c].store(false, Ordering::Relaxed);
    }
}

/// idle 兜底周期（约 1s）对应的计数。
pub fn idle_count() -> u32 {
    // 输入延迟敏感:空闲重臂周期 = 10ms(与忙碌 tick 同频)。曾为省电
    // 用 1s——xHCI 事件环(TCG 下 MSI 不注入)靠 tick drain,空闲打字
    // 要等最长 1s 才上屏,即"输入卡"的主因。100 次/秒的空转 tick 代价
    // 可接受(每次仅数条 MMIO 读)。
    count_per_10ms()
}

/// 时间片（QUANTUM×10ms）对应的计数。
pub fn slice_count() -> u32 {
    count_per_10ms().saturating_mul(crate::sched::QUANTUM as u32)
}

pub fn timer_tick() {
    let cpu_id = crate::percpu::cpu_id() as usize;
    if cpu_id < AP_TIMER_TICKS.len() {
        let tick = AP_TIMER_TICKS[cpu_id].fetch_add(1, Ordering::Relaxed) + 1;
        if tick == 1 {
            crate::idt::serial_smp_tick(cpu_id as u32);
        }
    }
}

/// 本 CPU 的 APIC timer 向量是否仍在 ISR 中（= 上次 EOI 丢了）。
///
/// 现场（`info lapic`）：`LVTT` 未屏蔽、`current_count=0`，但
/// `ISR=0x40` 且 `IRR=0x40` —— 定时器中断被接受后 EOI 没落下，ISR 位
/// 永久卡住，之后 vector 40 全被挡在 IRR，整机不再 tick、控制台静默。
/// 空闲路径在 hlt 前补发一次 EOI 即可让挂起的那个重新投递。
pub fn timer_in_service() -> bool {
    if X2APIC.load(Ordering::Relaxed) {
        return false;
    }
    const REG_ISR_BASE: u32 = 0x100;
    let idx = AP_TIMER_VECTOR as u32 / 32;
    let bit = AP_TIMER_VECTOR as u32 % 32;
    read(REG_ISR_BASE + idx * 0x10) & (1 << bit) != 0
}

/// LAPIC 的 ISR 里是否还有任何向量（= 某次中断没 EOI）。
///
/// 空闲点（trap 出口、已不在任何 handler 里）如果 ISR 非空，那位就是
/// 漏掉的 EOI；它会把 PPR 抬高，把等于/更低优先级的向量（包括 40）永久
/// 挡在 IRR。现场：`ISR=68`（xHCI MSI）、`IRR=40`、`PPR=0x40`。返回最高
/// 在服务的向量号（0 = 无），供自愈打印。
pub fn any_in_service() -> u8 {
    // x2APIC 下 ISR 不可读（无 MSR），读 MMIO 恒得全 1。必须直接返回"无"，
    // 否则自愈会在每个空闲点都判定"有残留 ISR"→ 每次补 EOI + 重臂 10ms，
    // 把 tickless 空闲节拍打成 100Hz，整机（尤其开机阶段）显著变慢。
    if X2APIC.load(Ordering::Relaxed) {
        return 0;
    }
    const REG_ISR_BASE: u32 = 0x100;
    for i in (0..8u32).rev() {
        let word = read(REG_ISR_BASE + i * 0x10);
        if word != 0 {
            return ((i * 32) + (31 - word.leading_zeros())) as u8;
        }
    }
    0
}

/// 本核是否停在"进了 timer handler 却没出来"的状态（软件簿记）。
///
/// x2APIC 下没有 ISR 可读，判据只能回落到 enter/exit 计数与 in_handler 标志：
/// 在空闲点（trap 出口、已不在任何 handler 里）若 `in_handler` 仍为 true，
/// 说明某次进 handler 后没走到 `timer_exit`（漏 EOI/漏清标志），这就是
/// 真正的"卡住"，需要补一次 EOI 并重臂。
pub fn timer_handler_leaked() -> bool {
    let c = crate::percpu::cpu_id() as usize;
    c < crate::gdt::MAX_CPUS && TIMER_IN_HANDLER[c].load(Ordering::Relaxed)
}

/// 发一条 IPI/INIT-SIPI：`dest` 是物理 APIC ID，`low` 是 ICR 低字
/// （vector / delivery mode / level / shorthand）。
///
/// 两个关键点：
///  1. 目标编码不同：xAPIC（MMIO）在 ICR_HIGH[31:24]（`<<24`）；x2APIC 的
///     32 位目标在 ICR[63:32]（**不**移位）。曾把 `<<24` 用在 x2APIC 上，
///     目标变成不存在的 ID → INIT-SIPI 全丢、AP 永不上线，整机退化成单核。
///  2. x2APIC 必须**一条 wrmsr 写全 64 位**。若像旧代码那样把高/低两半
///     分别存进全局 `X2_ICR_HIGH` 再在写低字时拼装，两个 CPU 并发发 IPI
///     会互相串写目标核：TLB shootdown 打到错误 CPU，目标核留着陈旧映射，
///     随后就是 iretq 坏帧 / 内核结构体被写坏（smp=2 概率性 #GP）。
#[inline]
fn send_icr(dest: u32, low: u32) {
    if X2APIC.load(Ordering::Relaxed) {
        unsafe {
            crate::percpu::wrmsr(0x830, ((dest as u64) << 32) | low as u64);
        }
    } else {
        write(REG_ICR_HIGH, dest << 24);
        write(REG_ICR_LOW, low);
    }
}

/// PIT 通道 2 单次定时（mode 0）作为 LAPIC 校准的墙钟基准。
///
/// 旧校准用 `80_000 × io_wait` 当作 80ms：io_wait 的时长随宿主/TCG 变化，
/// 结果 per_10ms 系统性偏小（实测 4 核实测 ~356k vs 默认 62.5k，timer 中断
/// 频率是应有的 ~5.7 倍），而且 cpu0 还会读到回绕。PIT 的 1.193182MHz 是
/// 独立于中断/TCG 调度的硬件计数，50ms 单次定时可给出稳定的墙钟基准。
fn pit2_wait_50ms() {
    // 1.193182MHz × 50ms = 59659
    const DIVISOR: u16 = 59_659;
    unsafe {
        let p = crate::io::inb(0x61);
        // 先拉低 gate、关 speaker，再编程 mode 0（通道 2，lobyte/hibyte）。
        crate::io::outb(0x61, (p & !0x02) & !0x01);
        crate::io::outb(0x43, 0xB0);
        crate::io::outb(0x42, (DIVISOR & 0xFF) as u8);
        crate::io::outb(0x42, (DIVISOR >> 8) as u8);
        // 打开 gate 开始计数；OUT2 变高 = 计数到 0。
        crate::io::outb(0x61, (p & !0x02) | 0x01);
        for _ in 0..20_000_000u32 {
            if crate::io::inb(0x61) & 0x20 != 0 {
                return;
            }
        }
    }
}

/// 忙等 n 微秒的近似（用 io_wait ~1-4µs/次，不依赖中断/PIT）。
fn udelay(us: u32) {
    // io_wait 约 1-4µs，取保守下限按 1µs 计，多循环几次无妨。
    for _ in 0..us {
        unsafe {
            crate::io::io_wait();
        }
    }
}

/// 等待 ICR 的 Delivery Status 清零（上一条 IPI 已被接受）。
fn icr_wait() {
    for _ in 0..1000 {
        if read(REG_ICR_LOW) & ICR_DELIV_PENDING == 0 {
            return;
        }
        unsafe {
            crate::io::io_wait();
        }
    }
}

/// 向指定 APIC ID 的 AP 发送标准 INIT-SIPI-SIPI 序列。
/// `vector` = trampoline 物理页号（页地址 >> 12），如 0x8000 → 0x08。
pub fn send_init_sipi(apic_id: u8, vector: u8) {
    // 1) INIT（assert）：目标 + INIT + level assert（目标编码随 xAPIC/x2APIC）。
    send_icr(apic_id as u32, ICR_DM_INIT | ICR_LEVEL_ASSERT);
    icr_wait();
    udelay(10_000); // 10ms

    // 2) SIPI ×2（Intel MP 规范推荐发两次），间隔 ~200µs。
    for _ in 0..2 {
        send_icr(apic_id as u32, ICR_DM_STARTUP | (vector as u32));
        icr_wait();
        udelay(200); // 200µs
    }
}
