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
const TIMER_DIVIDE_BY_16: u32 = 0b0011;

// tickless 转换后的 AP timer 计数换算：初始为保守默认（bus≈100MHz、÷16
// 分频 → 160ns/count → 10ms ≈ 62500），init_ap_timer 里用 CURRENT COUNT
// 实测校准后覆盖。宁快勿慢：校准偏差只会让 slice/兜底变短（更频繁），
// 变长（更慢）才危险。
static APIC_COUNT_PER_10MS: AtomicU32 = AtomicU32::new(62_500);

// ICR delivery-mode / 控制位。
const ICR_DM_INIT: u32 = 0b101 << 8; // Delivery Mode = INIT
const ICR_DM_STARTUP: u32 = 0b110 << 8; // Delivery Mode = Start-Up (SIPI)
const ICR_LEVEL_ASSERT: u32 = 1 << 14; // Level = Assert
const ICR_DELIV_PENDING: u32 = 1 << 12; // Delivery Status = Send Pending

/// 当前使用的 LAPIC 基址（init_bsp 时从 MADT 读取，回退默认值）。
static LAPIC_BASE: AtomicU32 = AtomicU32::new(LAPIC_DEFAULT_BASE);
/// CPUID 报告 x2APIC 且 IA32_APIC_BASE.EXTD 已置位：寄存器走 MSR。
static X2APIC: AtomicBool = AtomicBool::new(false);
/// x2APIC 只有一个 64 位 ICR：保留 HIGH 写，LOW 写时合成。
static X2_ICR_HIGH: AtomicU32 = AtomicU32::new(0);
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
            REG_ICR_HIGH => {
                X2_ICR_HIGH.store(val, Ordering::Relaxed);
                return;
            }
            REG_ICR_LOW => {
                let hi = X2_ICR_HIGH.load(Ordering::Relaxed) as u64;
                let icr = (hi << 32) | val as u64;
                unsafe { crate::percpu::wrmsr(0x830, icr) };
                return;
            }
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
    write(REG_ICR_HIGH, 0);
    write(REG_ICR_LOW, ICR_DM_NMI | ICR_DEST_ALL_BUT_SELF);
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
    write(REG_ICR_HIGH, apic << 24);
    write(REG_ICR_LOW, ICR_DM_FIXED | vector as u32);
}

pub fn lapic_id() -> u8 {
    (read(REG_ID) >> 24) as u8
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

/// AP 的 LAPIC timer 初始化：校准 + 转 one-shot（tickless）。
///
/// 校准：以 ÷16 分频 + 周期模式 + 最大初始计数跑一小段忙等，
/// 读 CURRENT COUNT 递减量推出每 10ms 的计数量，之后由调度器按
/// 事件（slice / idle 兜底）one-shot 重臂。校准偏快是安全的：
/// 只会让 slice 更短、兜底更频繁，不会让任何 deadline 变晚。
pub fn init_ap_timer() {
    // x2APIC 是 per-CPU MSR 模式：AP 也要置 EXTD，否则 MSR 访问 #GP。
    if X2APIC.load(Ordering::Relaxed) {
        let base = unsafe { crate::percpu::rdmsr(0x1B) };
        if base & (1 << 10) == 0 {
            unsafe { crate::percpu::wrmsr(0x1B, base | (1 << 11) | (1 << 10)) };
        }
    }
    // AP 的 local APIC 需要自己软启用（BSP 在 init_bsp 已启用，AP 没有；
    // 重复写对 BSP 幂等）。否则 AP 的 LVT 定时器中断不会投递。
    write(REG_SVR, read(REG_SVR) | SVR_ENABLE | SPURIOUS_VEC);
    write(REG_TIMER_DIVIDE, TIMER_DIVIDE_BY_16);
    // 校准阶段：周期模式、满计数、忙等 ~80ms。
    write(REG_LVT_TIMER, TIMER_PERIODIC | AP_TIMER_VECTOR as u32);
    write(REG_TIMER_INITIAL, 0xFFFF_FFFF);
    let t0 = read(REG_TIMER_CURRENT);
    for _ in 0..80_000 {
        unsafe {
            crate::io::io_wait();
        }
    }
    let t1 = read(REG_TIMER_CURRENT);
    let elapsed = t0.wrapping_sub(t1);
    if elapsed > 0 {
        let per_10ms = elapsed / 8;
        // 合理性校验：LAPIC 定时器是「总线时钟 ÷16」（QEMU 100MHz → 6.25MHz
        // → 每 10ms ≈ 62500 个计数）。早期启动阶段定时器常常还没真正开始
        // 递减，`wrapping_sub` 会得到 ≈4.29e9 这种回绕值；旧代码直接除以 8
        // 存入 5.4e8 —— `arm_ap_timer()` 于是把 one-shot 装成"几小时"，
        // **vector 40 永不触发，所有超时只能等 PIT**（实测 p50 晚一个 tick）。
        // 超出合理范围就保留默认值。
        if (40_000..=100_000).contains(&per_10ms) {
            APIC_COUNT_PER_10MS.store(per_10ms, Ordering::Relaxed);
        } else {
            crate::err::degrade(
                crate::err::Code::ClkApicTimer,
                "APIC timer calibration implausible; keeping default 62500 counts/10ms",
            );
        }
    } else {
        // 校准失败：保留默认 160ns/count 估算，上报 err 模块供排错。
        crate::err::degrade(
            crate::err::Code::ClkApicTimer,
            "APIC timer calibration failed (zero count), using 160ns/count estimate",
        );
    }
    // 转 one-shot（bit17=0）并 arm 一个 idle 兜底，中断处理里由调度器重臂。
    write(REG_LVT_TIMER, AP_TIMER_VECTOR as u32);
    arm_ap_timer(idle_count());
}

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
    crate::dmesg::log(crate::dmesg::LOG_INFO, "apic: BSP local timer one-shot (tickless)");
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
pub fn arm_ap_timer(count: u32) {
    write(REG_TIMER_INITIAL, count);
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
pub fn isr_word(i: u32) -> u32 {
    read(0x100 + i * 0x10)
}

/// 诊断：LAPIC 挂起中断寄存器原始字。
pub fn irr_word(i: u32) -> u32 {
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
    const REG_ISR_BASE: u32 = 0x100;
    for i in (0..8u32).rev() {
        let word = read(REG_ISR_BASE + i * 0x10);
        if word != 0 {
            return ((i * 32) + (31 - word.leading_zeros())) as u8;
        }
    }
    0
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
    let dest = (apic_id as u32) << 24;

    // 1) INIT（assert）：ICR_HIGH 设目标，ICR_LOW 设 INIT + level assert。
    write(REG_ICR_HIGH, dest);
    write(REG_ICR_LOW, ICR_DM_INIT | ICR_LEVEL_ASSERT);
    icr_wait();
    udelay(10_000); // 10ms

    // 2) SIPI ×2（Intel MP 规范推荐发两次），间隔 ~200µs。
    for _ in 0..2 {
        write(REG_ICR_HIGH, dest);
        write(REG_ICR_LOW, ICR_DM_STARTUP | (vector as u32));
        icr_wait();
        udelay(200); // 200µs
    }
}
