// src/gdt.rs — Global Descriptor Table with Ring 3 + TSS (x86_64 long mode)
//
// GDT layout (顺序为满足 SYSCALL/SYSRET 的 selector 约束而定):
//   0x00  null
//   0x08  kernel code  (ring 0, L=1)   <- SYSCALL 加载 CS=STAR.SYSCALL_CS
//   0x10  kernel data  (ring 0)        <- SYSCALL 加载 SS=STAR.SYSCALL_CS+8
//   0x18  user data    (ring 3)        <- SYSRET  加载 SS=STAR.SYSRET_CS+8
//   0x20  user code    (ring 3, L=1)   <- SYSRET  加载 CS=STAR.SYSRET_CS+16
//   0x28  TSS          (16-byte system descriptor: slots 5 & 6)
//
// SYSCALL/SYSRET 硬性要求 user data 紧邻在 sysret 基址+8、user code 在 +16，
// 因此 user data 必须排在 user code 之前（与 32-bit 布局相反）。
//
// Selectors:
//   KERNEL_CODE_SEL = 0x08
//   KERNEL_DATA_SEL = 0x10
//   USER_DATA_SEL   = 0x18 | 3 = 0x1B
//   USER_CODE_SEL   = 0x20 | 3 = 0x23
//   TSS_SEL         = 0x28

use core::arch::asm;

// -----------------------------------------------------------------------
// GDT entry (8 bytes) — code/data descriptors
// In long mode base/limit are ignored for code/data; only access + L bit matter.
// -----------------------------------------------------------------------
#[derive(Clone, Copy)]
#[repr(C, packed)]
struct GdtEntry {
    limit_low: u16,
    base_low: u16,
    base_mid: u8,
    access: u8,
    granularity: u8,
    base_high: u8,
}

impl GdtEntry {
    const fn null() -> Self {
        GdtEntry {
            limit_low: 0,
            base_low: 0,
            base_mid: 0,
            access: 0,
            granularity: 0,
            base_high: 0,
        }
    }
    const fn new(access: u8, gran: u8) -> Self {
        GdtEntry {
            limit_low: 0xFFFF,
            base_low: 0,
            base_mid: 0,
            access,
            granularity: 0x0F | (gran & 0xF0),
            base_high: 0,
        }
    }
}

// -----------------------------------------------------------------------
// 64-bit TSS — we use rsp0 (kernel stack for ring 3 → ring 0) and IST1.
// -----------------------------------------------------------------------
#[repr(C, packed)]
struct Tss {
    _res0: u32,
    rsp0: u64, // kernel stack pointer (loaded on ring-3→ring-0)
    rsp1: u64,
    rsp2: u64,
    _res1: u64,
    ist1: u64,
    ist2: u64,
    ist3: u64,
    ist4: u64,
    ist5: u64,
    ist6: u64,
    ist7: u64,
    _res2: u64,
    _res3: u16,
    iopb: u16,
}

impl Tss {
    const fn zero() -> Self {
        Tss {
            _res0: 0,
            rsp0: 0,
            rsp1: 0,
            rsp2: 0,
            _res1: 0,
            ist1: 0,
            ist2: 0,
            ist3: 0,
            ist4: 0,
            ist5: 0,
            ist6: 0,
            ist7: 0,
            _res2: 0,
            _res3: 0,
            // iopb = sizeof(Tss) = TSS limit + 1：I/O 位图整体落在 limit 之外
            // = 无 I/O 位图（用户态 I/O 一律 #GP）。0 会让 CPU 把 TSS 本身
            // 当作位图解释。
            iopb: core::mem::size_of::<Tss>() as u16,
        }
    }
}

// -----------------------------------------------------------------------
// Access byte constants
// -----------------------------------------------------------------------
const P: u8 = 1 << 7; // present
const DPL0: u8 = 0 << 5;
const DPL3: u8 = 3 << 5;
const DT: u8 = 1 << 4; // descriptor type (1=segment, 0=system)
const EX: u8 = 1 << 3; // executable
const RW: u8 = 1 << 1; // readable/writable

const CODE0: u8 = P | DPL0 | DT | EX | RW;
const DATA0: u8 = P | DPL0 | DT | RW;
const CODE3: u8 = P | DPL3 | DT | EX | RW;
const DATA3: u8 = P | DPL3 | DT | RW;
const TSS_ACCESS: u8 = P | DPL0 | 0x09; // present, ring-0, 64-bit available TSS

// granularity byte high nibble: G=1 (4K), L=1 (long mode) for code
const GL: u8 = 0b1010_0000; // G | L
const GD: u8 = 0b1000_0000; // G only (data / no L)

// -----------------------------------------------------------------------
// Per-CPU GDT+TSS（SMP 阶段 4 第一块）。
//
// 单份 TSS 的局限：TSS.rsp0 是「中断从 ring3 进入 ring0」的栈指针；AP 一旦
// 运行用户线程，中断必须落到 AP 自己的内核栈。每个 CPU 一份 GDT+TSS，
// BSP 用 GDTS[0]，AP 按逻辑 cpu_id 用 GDTS[cpu_id]，selector 全局一致。
// 每核只写自己的槽，无跨核竞态（SyncCell 的 Sync 由该访问纪律背书）。
// -----------------------------------------------------------------------
pub const MAX_CPUS: usize = 64;

struct CpuGdt {
    entries: [GdtEntry; 7],
    tss: Tss,
    /// #DF 专用 IST 栈（每个 CPU 一份）。双故障常因内核栈损坏而触发，
    /// 复用坏栈会直接三重故障重启，故必须切到独立栈。
    ist: IstStack,
    /// #NMI 专用 IST 栈（ist2）。KPTI 的出口窗口（已把 iret 帧复制到入口栈、
    /// 还没 iretq）里来 NMI 时，若用当前栈会把未消费的帧压坏；独立栈后
    /// NMI 只在自己的栈上跑，返回后外层 iretq 原样继续。
    nmi_ist: IstStack,
}

/// IST1 栈：2 页足够 crash_dump（浅调用链）。
const IST_BYTES: usize = 2 * 4096;

#[repr(C, align(16))]
struct IstStack([u8; IST_BYTES]);

impl IstStack {
    const fn new() -> Self {
        IstStack([0; IST_BYTES])
    }
}

impl CpuGdt {
    const fn new() -> Self {
        CpuGdt {
            entries: [
                GdtEntry::null(),         // 0x00 null
                GdtEntry::new(CODE0, GL), // 0x08 kernel code (L=1)
                GdtEntry::new(DATA0, GD), // 0x10 kernel data
                GdtEntry::new(DATA3, GD), // 0x18 user data   (SYSRET SS base+8)
                GdtEntry::new(CODE3, GL), // 0x20 user code   (SYSRET CS base+16, L=1)
                GdtEntry::null(),         // 0x28 TSS low  (filled at runtime)
                GdtEntry::null(),         // 0x30 TSS high (filled at runtime)
            ],
            tss: Tss::zero(),
            ist: IstStack::new(),
            nmi_ist: IstStack::new(),
        }
    }
}

use core::cell::UnsafeCell;
struct SyncCell<T>(UnsafeCell<T>);
unsafe impl<T> Sync for SyncCell<T> {}
impl<T> SyncCell<T> {
    const fn new(value: T) -> Self {
        Self(UnsafeCell::new(value))
    }
    fn get(&self) -> *mut T {
        self.0.get()
    }
}

static GDTS: [SyncCell<CpuGdt>; MAX_CPUS] =
    [const { SyncCell::new(CpuGdt::new()) }; MAX_CPUS];

/// 当前 CPU 的 GDT（cpu_id 在 init_bsp/init_ap 之后可用）。
fn cpu_gdt() -> &'static mut CpuGdt {
    let id = crate::percpu::cpu_id() as usize;
    unsafe { &mut *GDTS[id.min(MAX_CPUS - 1)].get() }
}

/// 把 TSS 基址写进本核 GDT 的 5/6 槽（16 字节系统描述符）。
fn setup_tss_descriptor(gdt: &mut CpuGdt) {
    let tss_base = &raw const gdt.tss as u64;
    let tss_limit = (core::mem::size_of::<Tss>() - 1) as u64;
    gdt.entries[5] = GdtEntry {
        limit_low: (tss_limit & 0xFFFF) as u16,
        base_low: (tss_base & 0xFFFF) as u16,
        base_mid: ((tss_base >> 16) & 0xFF) as u8,
        access: TSS_ACCESS,
        granularity: ((tss_limit >> 16) & 0x0F) as u8,
        base_high: ((tss_base >> 24) & 0xFF) as u8,
    };
    let high = (&mut gdt.entries[6] as *mut GdtEntry) as *mut u64;
    unsafe {
        *high = (tss_base >> 32) & 0xFFFF_FFFF;
    }
}

/// 把 TSS.ist1/ist2 指向本核专用 IST 栈顶（栈向下生长）。
fn setup_ist(gdt: &mut CpuGdt) {
    let base = gdt.ist.0.as_ptr() as u64;
    gdt.tss.ist1 = base + IST_BYTES as u64;
    let nmi = gdt.nmi_ist.0.as_ptr() as u64;
    gdt.tss.ist2 = nmi + IST_BYTES as u64;
}

/// lgdt + 重载数据段 + 远跳重载 CS。
fn load_gdt_segments(entries_base: u64) {
    let gdtr = Gdtr {
        limit: (core::mem::size_of::<[GdtEntry; 7]>() - 1) as u16,
        base: entries_base,
    };
    unsafe {
        asm!(
            "lgdt [{gdtr}]",
            "mov ax, 0x10",
            "mov ds, ax",
            "mov es, ax",
            "mov fs, ax",
            "mov gs, ax",
            "mov ss, ax",
            // Reload CS via far return (push selector + label, lretq).
            "lea rax, [rip + 2f]",
            "push 0x08",
            "push rax",
            "retfq",
            "2:",
            gdtr = in(reg) &gdtr,
            out("rax") _,
            options(nostack),
        );
    }
}

/// ltr 到本核 TSS（load_gdt_segments 之后调用）。
fn load_tss() {
    unsafe {
        asm!("mov ax, 0x28", "ltr ax", options(nostack));
    }
}

#[repr(C, packed)]
struct Gdtr {
    limit: u16,
    base: u64,
}

// Public selector constants
pub const KERNEL_CODE_SEL: u16 = 0x08;
pub const KERNEL_DATA_SEL: u16 = 0x10;
pub const USER_DATA_SEL: u16 = 0x1B; // 0x18 | RPL=3
pub const USER_CODE_SEL: u16 = 0x23; // 0x20 | RPL=3
pub const TSS_SEL: u16 = 0x28;

// -----------------------------------------------------------------------
// init()
// -----------------------------------------------------------------------
pub fn init() {
    // BSP：cpu_id() 在 percpu::init_bsp 之后才可用，此处固定槽 0。
    let gdt = unsafe { &mut *GDTS[0].get() };
    setup_ist(gdt);
    setup_tss_descriptor(gdt);
    let base = &raw const gdt.entries as u64;
    load_gdt_segments(base);
    load_tss();
}

/// 记录"当前线程的内核栈顶"。
///
/// KPTI 下 TSS.RSP0 固定指每核入口栈（CPU 从 ring3 进 ring0 先压在那里），
/// 线程内核栈由入口 stub 从 `percpu.kernel_rsp` 取；所以这里**不再**写
/// TSS.rsp0，避免同一件事有两个来源。
pub fn set_kernel_stack(rsp0: u64) {
    crate::percpu::set_kernel_rsp(rsp0);
}

pub fn kernel_stack() -> u64 {
    crate::percpu::kernel_rsp()
}

/// 第 `cpu` 个 GDT+TSS+IST 块的地址/大小（KPTI 白名单用）。
pub fn slot_range(cpu: usize) -> (u64, usize) {
    let p = GDTS[cpu.min(MAX_CPUS - 1)].get();
    (p as u64, core::mem::size_of::<CpuGdt>())
}

/// KPTI：TSS.RSP0 指向该核入口栈。可写非本核槽（AP 上线前）。
pub fn set_tss_rsp0(cpu: usize, top: u64) {
    let gdt = unsafe { &mut *GDTS[cpu.min(MAX_CPUS - 1)].get() };
    gdt.tss.rsp0 = top;
}

/// AP（应用处理器）在长模式下加载**同一份全局 GDT** + 重载段寄存器。
/// GDT/TSS 已由 BSP 的 init() 建好（selector 全局一致），AP 只需 lgdt 并重载
/// CS/DS/... 即可。本阶段 AP 仅 park 在 idle、不进用户态，故**跳过 ltr**（无需
/// 自己的 TSS.rsp0；ring3→ring0 栈切换不会发生在 AP 上）。
pub fn load_on_ap(cpu_id: u32) {
    let id = cpu_id as usize;
    // 越界拒绝：GDTS 只有 MAX_CPUS 槽，越界索引会写到别的静态对象上。
    assert!(id < MAX_CPUS, "AP logical cpu_id {} >= MAX_CPUS {}", id, MAX_CPUS);
    let gdt = unsafe { &mut *GDTS[id].get() };
    setup_ist(gdt);
    setup_tss_descriptor(gdt);
    let base = &raw const gdt.entries as u64;
    load_gdt_segments(base);
    load_tss();
}
