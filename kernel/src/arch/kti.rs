// kernel/src/arch/kti.rs — KPTI 入口页白名单。
//
// 目标：用户 CR3 不再包含内核映射（PML4[256..] 直映射、低 1 GiB 恒等映射、
// MMIO 窗口）。系统调用/中断进入内核的第一段代码、以及返回用户态的最后
// 一段代码，必须在"用户 CR3"下也能取指/读写，所以只把这些页按**链接地址**
// 以 supervisor 身份映射进每个用户 PD 的低半区：
//
//   * `.text.kti`（stub / syscall 入口 / trap_common 尾部 / kti_return_frame）
//   * IDT 页
//   * 每核入口栈（TSS.RSP0 指向它，CPU 压入口帧用）
//   * 每核 GDT+TSS+IST 页（CPU 读描述符/TSS）
//   * 每核 PerCpu 块页（GS 基址指向它，入口读 kernel_rsp / kcr3 / ucr3）
//
// 这些页在 2 MiB 槽里其余 PTE 全为 0（不映射）。整棵子树 `PTE_KSHARED`，
// 一次分配、所有用户 PD 共用；COW 克隆/释放看到 KSHARED 整级跳过，因此
// 不会给内核页加 `PTE_USER`，也不会回收共享表页。
//
// 线程内核栈、内核堆、直映射**不**在白名单里：它们只在系统 CR3 下可见。
// 入口把硬件帧搬到线程内核栈后立刻 `mov cr3, ucr3`；出口反过来先把帧复制
// 到入口栈再切 CR3。

use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use crate::gdt::MAX_CPUS;

/// 每核入口栈（一页足够：入口只压 7 qword + 5 个临时寄存器）。
const ENTRY_STACK_BYTES: usize = 4096;

#[repr(C, align(4096))]
struct EntryStackMem([u8; ENTRY_STACK_BYTES]);

static ENTRY_STACKS: [EntryStackMem; MAX_CPUS] =
    [const { EntryStackMem([0; ENTRY_STACK_BYTES]) }; MAX_CPUS];

/// 共享入口子树：PML4[0] → PDPT[0] 指向这张 PD（覆盖 0..1 GiB）。
#[repr(C, align(4096))]
struct PageTable([u64; 512]);

static mut ENTRY_PD: PageTable = PageTable([0; 512]);

static ENABLED: AtomicBool = AtomicBool::new(false);
static KCR3: AtomicU64 = AtomicU64::new(0);

/// 白名单已覆盖的核数（= 在线核数，上限 MAX_CPUS）。
static COVERED_CPUS: AtomicU64 = AtomicU64::new(0);

const PAGE: u64 = 4096;
const PTE_PRESENT: u64 = 1 << 0;
const PTE_WRITABLE: u64 = 1 << 1;
const PTE_GLOBAL: u64 = 1 << 8;
const PTE_KSHARED: u64 = 1 << 10;
const ADDR_MASK: u64 = 0x000F_FFFF_FFFF_F000;

extern "C" {
    static __kti_text_start: u8;
    static __kti_text_end: u8;
    fn kti_return_frame();
}

/// 统一出口：`rsp` 指向一个 TrapFrame；由汇编决定是否切回用户 CR3。
pub unsafe fn return_to_frame(rsp: u64) -> ! {
    core::arch::asm!(
        "mov rsp, {rsp}",
        "jmp {f}",
        rsp = in(reg) rsp,
        f = sym kti_return_frame,
        options(noreturn),
    )
}

// ---------------------------------------------------------------------------
// 出口兜底：iret 帧在"校验通过 → 复制到入口栈 → iretq"之间被写坏时，
// 从 per-CPU 记录的**已验证源帧**重新复制并重试，而不是让整机停在 #GP。
//
// 现场（SMP）：trap 出口校验时帧完全合法（cs=0x23/ss=0x1B/rip 合法），
// 但 `iretq` 仍以非标准选择子或非 canonical RIP #GP。源帧在内核栈上、
// 受 trap 自身保护；被写坏的是入口栈上的副本。恢复 = 重新从源帧复制。
// ---------------------------------------------------------------------------
static EXIT_SRC: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];
static RETRY: [AtomicU32; MAX_CPUS] = [const { AtomicU32::new(0) }; MAX_CPUS];

pub fn set_exit_src(rsp: u64) {
    let c = crate::percpu::cpu_id() as usize;
    if c < MAX_CPUS {
        EXIT_SRC[c].store(rsp, Ordering::Release);
    }
}

/// #GP 发生在 `__kti_iretq` 上时调用。源帧仍合法就从它重拷贝并重新
/// iretq（成功时**不返回**）；否则返回 false，交给正常崩溃路径。
pub unsafe fn try_repair_iret() -> bool {
    let cpu = crate::percpu::cpu_id() as usize;
    if cpu >= MAX_CPUS {
        return false;
    }
    let src = EXIT_SRC[cpu].load(Ordering::Acquire);
    let top = crate::percpu::entry_top();
    if src == 0 || top == 0 {
        return false;
    }
    // 限次：同一核连续重试仍失败说明源帧也被写坏，进入正常崩溃。
    if RETRY[cpu].fetch_add(1, Ordering::Relaxed) >= 4 {
        return false;
    }
    let s = &*(src as *const crate::idt::TrapFrame);
    if s.cs != 0x23 || s.ss != 0x1B {
        return false;
    }
    if !crate::idt::code_ptr_valid(s.rip, s.cs) || (s.rsp >> 47) != 0 {
        return false;
    }
    let dst = (top - core::mem::size_of::<crate::idt::TrapFrame>() as u64) as *mut crate::idt::TrapFrame;
    core::ptr::copy_nonoverlapping(src as *const crate::idt::TrapFrame, dst, 1);
    // 源帧合法、副本已重建：重新走统一出口（cs=0x23 会再次复制并切 ucr3）。
    return_to_frame(dst as u64)
}

// ---------------------------------------------------------------------------
// 内核栈恢复（service RPC 的无重放等待）
//
// 普通阻塞只能"回退用户 RIP、重放 syscall"，因为 `kstack_rsp` 是 TrapFrame
// 指针。这里补上另一半能力：把**内核上下文**保存成一个 `cs=0x08` 的
// TrapFrame，唤醒时仍走统一出口（`kti_return_frame` 对 ring0 帧只弹寄存器
// + iretq，不切 CR3），从而在内核里继续执行调用点之后的代码。
//
// 帧布局见 `TrapFrame`：r15..rax 是 15 个寄存器，随后 int_no/err，再往后是
// rip/cs/rflags/rsp/ss。
// ---------------------------------------------------------------------------
core::arch::global_asm!(
    ".text",
    ".global forma_kernel_switch_to_frame",
    "forma_kernel_switch_to_frame:",
    // rdi = 自己的恢复帧, rsi = 目标线程的帧
    "    push rbp",
    "    push rbx",
    "    push r12",
    "    push r13",
    "    push r14",
    "    push r15",
    // 保存的 RSP 指向这 6 个寄存器，紧邻其上是 call 压的返回地址。
    "    mov rax, rsp",
    "    pushfq",
    "    pop rcx",
    "    cli",
    // 顺序有讲究：先写 rsp/rax，最后写 rip。任何"写了一半"的帧都会被
    // activate 路径的 code_ptr_valid(rip, cs) 判为非法并拒绝恢复。
    "    mov [rdi + 112], rax",   // rax 槽 = 恢复后的 RSP（供 trampoline 用）
    "    mov [rdi + 160], rax",   // iretq 的 RSP（同特权级可能被弹出）
    "    mov [rdi + 152], rcx",   // rflags（保留调用时的 IF）
    "    mov qword ptr [rdi + 168], 0x10", // ss = KERNEL_DATA_SEL
    "    mov qword ptr [rdi + 120], 0",    // int_no
    "    mov qword ptr [rdi + 128], 0",    // err
    "    mov qword ptr [rdi + 144], 0x08", // cs = KERNEL_CODE_SEL
    "    lea rcx, [rip + forma_kernel_resume_iret]",
    "    mov [rdi + 136], rcx",   // rip 最后写
    // 切到目标帧，交给唯一出口（ring0 帧：不切 CR3，直接 iretq）。
    "    mov rsp, rsi",
    "    jmp kti_return_frame",
    ".global forma_kernel_resume_iret",
    "forma_kernel_resume_iret:",
    // 由 iretq 进入：rax = 保存的 RSP（帧里的 rax 槽）。
    "    mov rsp, rax",
    "    pop r15",
    "    pop r14",
    "    pop r13",
    "    pop r12",
    "    pop rbx",
    "    pop rbp",
    "    ret",
);

extern "C" {
    /// 保存当前内核上下文到 `own_frame`，然后切换到 `target_frame` 继续执行
    /// （目标可以是 ring0 恢复帧，也可以是用户 TrapFrame）。
    /// 自己被唤醒并恢复时，从本调用点返回。
    pub fn forma_kernel_switch_to_frame(own_frame: u64, target_frame: u64);
    pub fn forma_kernel_resume_iret();
}


/// `rip` 是否落在入口/出口代码（`.text.kti`）里。
pub fn in_entry_text(rip: u64) -> bool {
    let start = (&raw const __kti_text_start) as u64;
    let end = (&raw const __kti_text_end) as u64;
    rip >= start && rip < end
}

/// 诊断：用户态缺页时，确认"被解析的 PD"就是"出口将要装进 CR3 的 PD"。
/// 两者不一致 = ucr3 记账漏了某条调度路径（会在 iretq 上反复重入）。
pub fn probe_pf(cr2: u64) {
    if !enabled() {
        return;
    }
    let have = crate::percpu::ucr3() & !0xFFF;
    let pid = crate::sched::current_pid();
    let want = crate::process::try_with_table(|procs| {
        procs
            .iter()
            .find(|p| p.pid == pid)
            .map(|p| p.page_dir.phys)
    })
    .flatten();
    if let Some(want) = want {
        if want != 0 && have != want {
            static N: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
            if N.fetch_add(1, Ordering::Relaxed) < 8 {
                crate::diag::emit(
                    crate::diag::Domain::Mm,
                    0x0C,
                    pid as u64,
                    have,
                    want,
                );
                crate::diag::emit(crate::diag::Domain::Mm, 0x0D, cr2, 0, 0);
            }
        }
    }
}

/// 首次进入用户态：构造初始帧后走同一个出口（会切 ucr3 再 iretq）。
pub fn enter_user(entry: u64, user_stack: u64) -> ! {
    let mut f: crate::idt::TrapFrame = unsafe { core::mem::zeroed() };
    f.rip = entry;
    f.cs = crate::gdt::USER_CODE_SEL as u64;
    f.rflags = 0x202;
    f.rsp = user_stack;
    f.ss = crate::gdt::USER_DATA_SEL as u64;
    unsafe { return_to_frame(&mut f as *mut crate::idt::TrapFrame as u64) }
}


pub fn enabled() -> bool {
    ENABLED.load(Ordering::Acquire)
}

pub fn pd_phys() -> u64 {
    (&raw const ENTRY_PD) as u64
}

/// 白名单覆盖到的核数（调试/说明用）。
pub fn covered_cpus() -> u64 {
    COVERED_CPUS.load(Ordering::Relaxed)
}

/// 首次初始化（BSP，PMM/页表已就绪、尚未进入用户态）。
///
/// 只建**共享入口子树**；每核字段在 `init_cpu` 里填（prepare/AP 上线时）。
pub fn init() {
    if enabled() {
        return;
    }
    let kern = crate::vmm::kern_pml4_phys();
    // PCID 0 + NOFLUSH(bit63)：内核页表映射在运行期不变（恒等/高端窗口的
    // 地址与权限固定），入口切 CR3 没必要清掉内核 TLB —— 否则每次 syscall/
    // 中断都要重走内核栈、堆、页表的页表项（TCG 下是主要开销）。
    let pcide = unsafe {
        let mut cr4: u64;
        core::arch::asm!("mov {}, cr4", out(reg) cr4, options(nostack, nomem, preserves_flags));
        cr4 & (1 << 17) != 0
    };
    let kern_load = {
        let _ = pcide;
        kern
    };
    KCR3.store(kern_load, Ordering::Relaxed);

    // 1. 入口代码页（`.text.kti` 整段）。
    let start = (&raw const __kti_text_start) as u64;
    let end = (&raw const __kti_text_end) as u64;
    map_range(start, end, false);
    // 2. IDT。
    let (idt, idt_len) = crate::idt::idt_range();
    map_range(idt, idt + idt_len as u64, false);
    // 3. 入口栈。
    let stacks = ENTRY_STACKS.as_ptr() as u64;
    map_range(
        stacks,
        stacks + (MAX_CPUS * ENTRY_STACK_BYTES) as u64,
        true,
    );
    ENABLED.store(true, Ordering::Release);
    crate::diag::emit(
        crate::diag::Domain::Boot,
        0x0B,
        start,
        end,
        crate::vmm::kern_pml4_phys(),
    );
}

/// 为某个 CPU 把 per-CPU 白名单页（GDT/TSS/IST + PerCpu 块）映射进共享子树，
/// 并填该核的 `kcr3 / entry_top` 与 TSS.RSP0。
///
/// 必须在 prepare()/AP 上线后调用；可重复调用（幂等）。
pub fn init_cpu(cpu: u32) {
    if !enabled() {
        return;
    }
    let id = cpu as usize;
    if id >= MAX_CPUS {
        return;
    }
    let (g, glen) = crate::gdt::slot_range(id);
    map_range(g, g + glen as u64, true);
    let (p, plen) = crate::percpu::slot_range(id);
    map_range(p, p + plen as u64, true);

    let top = entry_stack_top(cpu);
    crate::percpu::set_cpu_kti(id, KCR3.load(Ordering::Relaxed), top);
    crate::gdt::set_tss_rsp0(id, top);

    let n = (id + 1) as u64;
    let mut cur = COVERED_CPUS.load(Ordering::Relaxed);
    while cur < n {
        match COVERED_CPUS.compare_exchange_weak(
            cur,
            n,
            Ordering::AcqRel,
            Ordering::Relaxed,
        ) {
            Ok(_) => break,
            Err(c) => cur = c,
        }
    }
}

pub fn entry_stack_top(cpu: u32) -> u64 {
    let base = ENTRY_STACKS.as_ptr() as u64;
    base + ((cpu as usize + 1) * ENTRY_STACK_BYTES) as u64 - 16
}

/// 把 [start, end) 逐页映射进共享入口子树（supervisor）。
///
/// 内核镜像/静态数据在低 1 GiB 恒等区，虚拟地址即物理地址。
fn map_range(start: u64, end: u64, writable: bool) {
    let mut page = start & !(PAGE - 1);
    let stop = (end + PAGE - 1) & !(PAGE - 1);
    while page < stop {
        map_page(page, page, writable);
        page += PAGE;
    }
}

fn map_page(va: u64, phys: u64, writable: bool) {
    assert!(va < 0x4000_0000 && phys < 0x4000_0000, "[KTI] page outside identity window");
    let pd = &raw mut ENTRY_PD;
    let pd = unsafe { &mut *pd };
    let i2 = ((va >> 21) & 0x1FF) as usize;
    let i1 = ((va >> 12) & 0x1FF) as usize;
    if pd.0[i2] & PTE_PRESENT == 0 {
        let pt = crate::pmm::alloc_kind(crate::pmm::FrameKind::Table)
            .expect("[KTI] no frame for entry page table");
        crate::pmm::count_table_page(1);
        unsafe {
            core::ptr::write_bytes(crate::vmm::phys_win(pt) as *mut u64, 0, 512);
        }
        // 共享子树：KSHARED 让 COW 克隆/释放整级跳过。
        pd.0[i2] = pt | PTE_PRESENT | PTE_WRITABLE | PTE_KSHARED;
    }
    assert!(
        pd.0[i2] & (1 << 7) == 0,
        "[KTI] entry range collides with a huge page"
    );
    let pt_phys = pd.0[i2] & ADDR_MASK;
    let pt = unsafe { &mut *(crate::vmm::phys_win(pt_phys) as *mut [u64; 512]) };
    let mut flags = PTE_PRESENT | PTE_GLOBAL;
    if writable {
        flags |= PTE_WRITABLE;
    }
    pt[i1] = (phys & ADDR_MASK) | flags;
}
