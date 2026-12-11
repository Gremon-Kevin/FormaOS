// src/smp.rs — 对称多处理（SMP）：启动 AP 核并运行本地 idle loop
//
// 设计（见 plan calm-wobbling-globe.md 阶段4）：
//   * 构建链无 nasm，故 AP 16 位实模式 trampoline 用内核 `global_asm!` 编进内核
//     ELF，运行时 memcpy 到低于 1MiB 的固定物理页（TRAMPOLINE_PA=0x8000）。
//   * AP 收到 INIT-SIPI-SIPI 后从 CS=(vector<<8)、IP=0 开始执行（vector=0x08 →
//     物理 0x8000）。trampoline 内嵌自己的最小 GDT（16/32/64 位段），镜像
//     stage2.asm 的长模式进入序列：实模式→PE(32位)→PAE+LME+PG(长模式)→跳
//     `ap_main`。
//   * AP 复用内核已建好的 KERN_PML4（恒等映射低 1GiB）作 CR3，复用全局 GDT（在
//     ap_main 里 lgdt）。栈/PML4 物理地址/ap_main 入口 通过放在 trampoline 页固定
//     偏移的 `ApBootData` 传递。
//   * AP loads the shared IDT and runs a local LAPIC timer. User scheduling is
//     still BSP-only until the scheduler has per-CPU state and TSS instances.

use crate::println;
use core::sync::atomic::{AtomicU32, Ordering};

/// trampoline 拷贝到的固定物理页（4KiB 对齐，<1MiB）。SIPI 向量 = 0x8000>>12 = 0x08。
const TRAMPOLINE_PA: usize = 0x8000;
const TRAMPOLINE_VEC: u8 = (TRAMPOLINE_PA >> 12) as u8;

/// ApBootData 在 trampoline 页内的固定偏移（trampoline 代码 + 内嵌 GDT 之后，
/// 保守放在页尾 0xF00，远离代码）。trampoline 汇编里以绝对地址 0x8F00 读取。
const BOOTDATA_OFF: usize = 0xF00;

/// 每个 AP 的内核栈大小（页数）。
const AP_STACK_FRAMES: usize = 4;

/// trampoline 传参块（与 trampoline 汇编里硬编码的偏移一致）。
#[repr(C)]
struct ApBootData {
    pml4_phys: u32, // +0x00: bootstrap PML4 must remain below 4 GiB
    _pad: u32,      // +0x04
    ap_main: u64,   // +0x08: ap_main 的 64 位虚拟地址（= 物理，恒等映射）
    stack_top: u64, // +0x10: 本次启动的 AP 内核栈顶
}

// 在线计数与每核标志（AP 置位，BSP 忙等确认）。
static AP_ONLINE_COUNT: AtomicU32 = AtomicU32::new(0);

/// 当前在线核总数（BSP + 已上线 AP）。负载均衡只应在在线核范围内
/// 挑选目标——未上线的核队列为空但永远不会被调度（rq_enqueue_balance
/// 曾把线程入队到 CPU 3..63 导致线程永久滞留）。
pub fn online_cpus() -> u32 {
    AP_ONLINE_COUNT.load(Ordering::SeqCst) + 1
}

// -----------------------------------------------------------------------
// AP trampoline（16→32→64 位）。用 global_asm 编进内核，运行时 memcpy 到 0x8000。
// 全部地址以 TRAMPOLINE_PA=0x8000 为基绝对编码：
//   0x8000 ap_start (16位)      ...    0x8F00 ApBootData
// 内嵌 GDT 放在代码尾部、ApBootData 之前。
// -----------------------------------------------------------------------
core::arch::global_asm!(
    ".section .rodata",
    ".align 16",
    ".code16",
    ".global ap_trampoline_start",
    ".global ap_trampoline_end",
    "ap_trampoline_start:",
    "cli",
    "cld",
    "xor ax, ax",
    "mov ds, ax",
    "mov es, ax",
    "mov ss, ax",
    // 加载 GDT。GDTR 描述符运行时物理地址 = 0x8000 + (ap_gdtr - ap_trampoline_start)。
    // 用 .set 先把 label-label 差值算成纯常量（合法），再与 0x8000 相加得绝对地址，
    // 避免在内存操作数里出现 symbol±symbol（LLVM 汇编器不允许）。
    ".set OFF_GDTR, ap_gdtr - ap_trampoline_start",
    ".set OFF_PM32, ap_pm32 - ap_trampoline_start",
    ".set OFF_LM64, ap_lm64 - ap_trampoline_start",
    ".set OFF_GDT,  ap_gdt  - ap_trampoline_start",
    ".set OFF_FARPTR, ap_farptr - ap_trampoline_start",
    "lgdt [0x8000 + OFF_GDTR]",
    // 开 PE（CR0.PE = bit0）。
    "mov eax, cr0",
    "or  eax, 1",
    "mov cr0, eax",
    // 远跳到 32 位段（selector 0x08），目标绝对物理地址。
    ".byte 0xEA", // ljmp ptr16:16 (operand-size 16)
    ".word 0x8000 + OFF_PM32",
    ".word 0x08",
    ".code32",
    "ap_pm32:",
    "mov ax, 0x10", // 32 位数据段
    "mov ds, ax",
    "mov es, ax",
    "mov ss, ax",
    // The bootstrap page table is a static low-memory object, so the 32-bit
    // transition can load CR3 before entering long mode.
    "mov eax, [0x8F00 + 0]",
    "mov cr3, eax",
    // 开 PAE（CR4.PAE = bit5）、OSFXSR（bit9）与 OSXMMEXCPT（bit10）。
    // 这些是 per-CPU 寄存器，AP 必须自行设置。内核 target 为 soft-float
    // （-sse -avx），内核自身代码不会发 SIMD；OSFXSR 是用户态 SSE 执行
    // 与 XSAVE 语义的要求（CR4.OSXSAVE 由 ap_main 的 init_fpu_xsave 补）。
    "mov eax, cr4",
    "or  eax, (1 << 5) | (1 << 9) | (1 << 10)",
    "mov cr4, eax",
    // 设 EFER.LME（MSR 0xC0000080, bit8）。
    "mov ecx, 0xC0000080",
    "rdmsr",
    "or  eax, (1 << 8)",
    "wrmsr",
    // 开分页（CR0.PG = bit31），进入长模式（兼容模式）。
    // 显式写干净的 CR0（PG|WP? 仅需 PG|PE|ET），清掉 AP 复位默认的 CD/NW，
    // 与 BSP 长模式下 CR0=0x80000011 保持一致。
    "mov eax, 0x80000011",
    "mov cr0, eax",
    // 远跳到 64 位段（selector 0x18）。用间接 ljmp [far_ptr]（offset32:sel16），
    // 比 0x66,0xEA 立即数形式在兼容模式下更稳。
    ".byte 0xFF, 0x2D", // ljmp m16:32 (opcode FF /5, ModRM 0x2D disp32)
    ".long 0x8000 + OFF_FARPTR",
    ".align 4",
    "ap_farptr:",
    ".long 0x8000 + OFF_LM64", // 64 位目标偏移
    ".word 0x18",              // 64 位代码段选择子
    ".word 0",
    ".code64",
    "ap_lm64:",
    "mov ax, 0x20", // 64 位数据段
    "mov ds, ax",
    "mov es, ax",
    "mov ss, ax",
    // 取栈顶（ApBootData.stack_top @ 0x8F10）。同时作为第一个参数放进
    // rdi 传给 ap_main —— C-10：ap_main 绝不能在置在线计数后再读共享
    // 启动块，否则 BSP 可能已把下一颗 AP 的 stack_top 写进来（两核共用
    // 一个内核栈）。trampoline 先消费、ap_main 只收寄存器值。
    "mov rsp, [0x8F10]",
    "mov rdi, [0x8F10]",
    "xor rbp, rbp",
    // 取 ap_main 入口（@ 0x8F08）并跳转（不返回）。
    "mov rax, [0x8F08]",
    "jmp rax",
    // ---- 内嵌 GDT（16/32/64 位）----
    ".align 16",
    "ap_gdt:",
    ".quad 0x0000000000000000", // 0x00 null
    ".quad 0x00CF9A000000FFFF", // 0x08 32 位代码 (G=1,D=1,exec,ring0)
    ".quad 0x00CF92000000FFFF", // 0x10 32 位数据
    ".quad 0x00209A0000000000", // 0x18 64 位代码 (L=1,exec,ring0)
    ".quad 0x0000920000000000", // 0x20 64 位数据
    "ap_gdt_end:",
    ".align 4",
    "ap_gdtr:",
    ".word ap_gdt_end - ap_gdt - 1", // limit（label-label 差值为纯常量，合法）
    ".long 0x8000 + OFF_GDT",        // base（32 位实模式 lgdt 用绝对物理地址）
    ".word 0",                       // 对齐补齐
    "ap_trampoline_end:",
    ".code64",
);

extern "C" {
    static ap_trampoline_start: u8;
    static ap_trampoline_end: u8;
}

// -----------------------------------------------------------------------
// AP 内核入口：由 trampoline 跳入（长模式、复用 KERN_PML4、临时栈已就绪）。
// -----------------------------------------------------------------------
#[no_mangle]
extern "C" fn ap_main(stack_top: u64) -> ! {
    // C-10：stack_top 由 trampoline 在跳转前从共享启动块读出后经 rdi 传入。
    // 本函数置 AP_ONLINE_COUNT 之后 BSP 即可复用该启动块写下一颗 AP 的
    // stack_top，因此这里绝不能再回读 0x8F10（否则会装上别人的栈）。
    //
    // 用 LAPIC ID 作 cpu 索引最稳（与 apic_ids 对应），但本阶段简单起见用在线计数
    // 递增分配逻辑 cpu_id（BSP=0，AP 依启动顺序 1,2,3...）。
    let cpu_id = AP_ONLINE_COUNT.fetch_add(1, Ordering::SeqCst) + 1;

    crate::gdt::load_on_ap(cpu_id);
    crate::percpu::init_ap(cpu_id);
    // XCR0 是 per-CPU 寄存器:本核独立启用 CR4.OSXSAVE + 写 XCR0(掩码由
    // BSP 首次调用时算好)。缺失时本核上用户态 AVX 指令 #UD。
    crate::fpu::init_fpu_xsave();
    crate::vmm::enable_smap_this_cpu();
    crate::idt::load_on_ap();
    // AP 必须独立启用 EFER.SCE 并配置 STAR/LSTAR/FMASK：
    // 这些 MSR 是 per-CPU 的，BSP 的 init_syscall 不会传播到 AP。
    // 若缺失，AP 上任何 syscall 指令都会 #UD。
    crate::idt::init_syscall();

    // 本核先进入 x2APIC（per-CPU MSR 位），再读 LAPIC ID：否则 MSR 访问 #GP。
    crate::apic::enable_x2apic_this_cpu();
    let apic = crate::apic::lapic_id();
    // 登记本核 apic_id（跨核 IPI 需要 cpu_id → apic_id 映射）。
    crate::apic::register_cpu(cpu_id as u8, apic);
    // 只往串口打印，避免与 BSP 竞争非线程安全的 VGA WRITER。
    crate::idt::serial_smp_line(cpu_id, apic);

    // SMP 阶段 4 第一块：AP 要用自己的 TSS.rsp0 —— 中断从 ring3 进 ring0
    // 需要 AP 自己的内核栈（trampoline 经寄存器传入的 stack_top）。
    crate::gdt::set_kernel_stack(stack_top);
    crate::apic::init_ap_timer();

    // 多核并发堆压力：本核上线后立刻跑一段分配/释放，与其它正在启动的核
    // 以及 BSP 自己的压力形成真并发（验证 per-CPU 杂志不会串块）。
    // 默认关（诊断设施，纯启动开销）；见 heap::BOOT_HEAP_STRESS。
    if crate::heap::BOOT_HEAP_STRESS {
        crate::heap::slab_stress(3000, cpu_id);
    }

    // AP 进入调度器（idle + steal 负载均衡），不再空转。
    crate::sched::idle_loop()
}

// -----------------------------------------------------------------------
// BSP：拷贝 trampoline、填 ApBootData、逐个 INIT-SIPI-SIPI 启动 AP。
// -----------------------------------------------------------------------
/// 是否真的启动 AP（默认开：多核是设计目标）。
///
/// 2026-11-28 修复链（此前 AP 从未真正上线，整机一直单核运行）：
///   1. x2APIC INIT-SIPI/IPI 的目标编码错误（`<<24` 是 xAPIC 布局）；
///   2. AP 未先使能 per-CPU x2APIC 就读 LAPIC MSR → #GP；
///   3. x2APIC ICR 高/低半由全局变量拼装，并发 IPI 会串写目标核 → 改为
///      单条 wrmsr 写全 64 位；
///   4. 出场线程只在 Runnable 分支打 `in_transit`，Blocked 线程在"换栈前
///      最后一段"可被另一核认领 → 两核共栈；改为无条件打标；
///   5. KPTI 出口把已验证帧复制到入口栈后副本仍可能被写坏：出口统一归一化
///      用户帧的 SS/RFLAGS，并在 `iretq` #GP 时从源帧重建重试（兜底）。
///   6. **真正根因**：异常门用 trap gate（保留用户 IF=1），入口 stub 的
///      12-qword 搬帧可被 timer 嵌套；嵌套的 tick_ap→steal_work 切走线程后，
///      入口栈源帧在恢复前被后续 trap 覆盖，继续复制得到"寄存器像真的、
///      SS=1/3/指针"的坏帧 → iretq #GP。修法：入口第一条指令 `cli`，并把
///      所有异常门改成 interrupt gate（硬件清 IF）。
/// 验证：2 核核心用例连续 3 轮 19/19；4 核 3 轮 56/57（唯一失败是用户态
/// `source` 输出偶发丢失，无内核异常/坏帧）。
const SMP_APS_ENABLED: bool = true;

pub fn start_aps() {
    let ids = crate::acpi::cpu_apic_ids();
    // GDT/TSS 每核一份，索引上界 MAX_CPUS：多出来的核不启动（而不是越界）。
    let total = if SMP_APS_ENABLED {
        ids.len().min(crate::gdt::MAX_CPUS)
    } else {
        1
    };
    crate::percpu::prepare(total);
    if total <= 1 {
        println!(
            "[SMP] BSP only (AP bring-up gated off: unresolved iretq-frame race, {} CPU(s) reported)",
            ids.len()
        );
        return;
    }
    let bsp_apic = crate::apic::lapic_id();

    // 1) 拷贝 trampoline 代码到 0x8000（恒等映射下直接物理写）。
    unsafe {
        let src = &raw const ap_trampoline_start as *const u8;
        let end = &raw const ap_trampoline_end as *const u8;
        let len = end as usize - src as usize;
        let dst = TRAMPOLINE_PA as *mut u8;
        core::ptr::copy_nonoverlapping(src, dst, len);
    }

    // KERN_PML4 物理地址（内核在低地址恒等运行，取其虚拟地址即物理地址）。
    let pml4_phys = crate::vmm::kern_pml4_phys();

    println!("[SMP] starting {} AP(s), BSP apic={}", total - 1, bsp_apic);

    let mut started = 0u32;
    for &apic_id in ids.iter().take(total) {
        if apic_id == bsp_apic {
            continue;
        } // 跳过 BSP 自己

        // 2) 为该 AP 分配内核栈，填 ApBootData。
        let stack_phys = match crate::pmm::alloc_kind(crate::pmm::FrameKind::Contig(AP_STACK_FRAMES)) {
            Some(p) => p,
            None => {
                println!("[SMP] no memory for AP {} stack", apic_id);
                continue;
            }
        };
        let stack_top = crate::vmm::phys_win(stack_phys) as u64 + (AP_STACK_FRAMES as u64) * 4096;
        // **必须打标**（0005 §12.49，野跳根因之二）：AP 的内核栈同样要进
        // `KSTACK_MAP`，否则 PMM 会把这几页当空闲再发出去（先前只有
        // fork/clone/worker/init 打标，**AP 栈漏了**）。AP 上跑用户线程，
        // 栈被复用 = 同样的"trap 帧被数据覆盖 + 野跳"。
        crate::pmm::kstack_mark(stack_phys, AP_STACK_FRAMES);

        unsafe {
            let bd = (TRAMPOLINE_PA + BOOTDATA_OFF) as *mut ApBootData;
            assert!(pml4_phys <= u32::MAX as u64);
            (*bd).pml4_phys = pml4_phys as u32;
            (*bd)._pad = 0;
            (*bd).ap_main = ap_main as usize as u64;
            (*bd).stack_top = stack_top;
        }

        let before = AP_ONLINE_COUNT.load(Ordering::SeqCst);

        // 3) 发 INIT-SIPI-SIPI。
        crate::apic::send_init_sipi(apic_id, TRAMPOLINE_VEC);

        // 忙等该 AP 上线（在线计数递增），超时则 warn 继续。
        let mut ok = false;
        for _ in 0..100_000 {
            if AP_ONLINE_COUNT.load(Ordering::SeqCst) > before {
                ok = true;
                break;
            }
            unsafe {
                crate::io::io_wait();
            }
        }
        if ok {
            started += 1;
        } else {
            // C-10：超时说明该 AP 尚未消费启动块（也还没置在线计数）。
            // 继续下一颗会覆盖它尚未读取的 stack_top -> 两核共用栈，
            // 因此宁可停止后续 AP 启动，绝不复用未确认消费的槽位。
            println!("[SMP] AP apic={} did not come online (timeout); stopping AP bring-up", apic_id);
            break;
        }
    }

    println!("[SMP] {} of {} AP(s) online", started, total - 1);

    // 诊断加固（0005 §12.33）：AP 已按"在线计数"确认离开 trampoline，该页
    // 之后不再需要。它是低地址、恒等映射、可执行的"死代码页"：一旦返回
    // 地址/函数指针被写坏成 0x8000..0x8FFF 段的值（现场 RIP=0x8019/
    // 0x800a），CPU 会静默执行 16 位 trampoline 字节串，把状态越搅越乱
    // 却没有任何异常可抓。
    // 用 0xCC(int3) 填满：任意偏移落进来都立刻 #BP；配合 trap_handler 的
    // "内核态 #BP 且 RIP 不在合法代码区 → crash_dump + halt"分支，能把
    // 这种野跳变成可归因的崩溃现场（RIP/RSP/PID/TID/CR3 全部落串口）。
    // 该页在 PMM 的 `DYNAMIC_ALLOC_FLOOR_FRAME`（低 8 MiB）保留区内，
    // 不会被动态分配器复用。
    if started > 0 {
        unsafe {
            let p = TRAMPOLINE_PA as *mut u8;
            for i in 0..4096usize {
                core::ptr::write_volatile(p.add(i), 0xCC);
            }
        }
    }
}
