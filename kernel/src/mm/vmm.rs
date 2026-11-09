//! Virtual-memory facade. Public VMM APIs remain here; implementations are
//! separated by responsibility so callers need read only the relevant file.

use crate::pmm::{PhysAddr, PAGE_SIZE};
use crate::sync::SpinLock;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU16, AtomicU64, AtomicUsize, Ordering};

// Keep user images above the bootstrap physical mapping and kernel low region.
// User page directories retain low identity mappings for kernel entry code.
pub const USER_BASE: u64 = 0x0000_0001_0000_0000;
pub const USER_STACK: u64 = 0x0000_7FFF_FFFF_0000;
pub const USER_STACK_PAGES: usize = 64;
pub const USER_STACK_GUARD_PAGES: usize = 1;
pub const USER_MAX: u64 = USER_STACK;
pub const USER_MMAP_MAX: u64 = USER_MAX;
pub const KERNEL_BASE: u64 = 0xC000_0000;
pub const PHYS_MAP_BASE: u64 = 0xFFFF_8000_0000_0000;

/// SMP TLB shootdown（最佳努力）：PTE 修改后递增 epoch，并向其它核发
/// 定时器 IPI；对端在 on_apic_timer 入口调 tlb_sync()，发现 epoch 变化
/// 就刷本核 CR3。没有严格 ack，但能覆盖“改映射后另一核继续用旧翻译”的
/// 常见窗口；真正需要等待确认的路径后续再加。
static TLB_EPOCH: AtomicU64 = AtomicU64::new(1);
static TLB_SEEN: [AtomicU64; crate::gdt::MAX_CPUS] =
    [const { AtomicU64::new(0) }; crate::gdt::MAX_CPUS];
/// 上次广播 shootdown IPI 的时间（ns），用于限频。
static TLB_IPI_AT: AtomicU64 = AtomicU64::new(0);
/// 调试开关：远程 shootdown IPI。怀疑 IPI 与登录停摆相关时可临时置 false。
const TLB_SHOOTDOWN: bool = false;

/// 待各核 `invlpg` 的 guard 直接映射 VA。直接映射叶项带 PTE_GLOBAL，
/// 写 CR3 刷不掉；只在本核 invlpg 不足以覆盖"栈在 A 核分配、B 核使用"。
/// 小环形覆盖式记录，`tlb_sync` 在每核定时器入口排空。
const GUARD_VA_SLOTS: usize = 64;
static GUARD_VAS: [AtomicU64; GUARD_VA_SLOTS] =
    [const { AtomicU64::new(0) }; GUARD_VA_SLOTS];
static GUARD_VA_NEXT: AtomicUsize = AtomicUsize::new(0);

/// 登记一个需要全核 invlpg 的 guard VA（best-effort，环形覆盖）。
pub fn note_guard_va(va: u64) {
    if va == 0 {
        return;
    }
    let i = GUARD_VA_NEXT.fetch_add(1, Ordering::Relaxed) % GUARD_VA_SLOTS;
    GUARD_VAS[i].store(va, Ordering::Release);
    // 让其它核的 epoch 检查也触发一次（即使没有普通 PTE 变更）。
    TLB_EPOCH.fetch_add(1, Ordering::AcqRel);
}

pub fn tlb_sync() {
    let cpu = crate::percpu::cpu_id() as usize;
    if cpu >= TLB_SEEN.len() {
        return;
    }
    // GLOBAL 叶项（直接映射/guard）写 CR3 刷不掉，必须逐 VA invlpg。
    for i in 0..GUARD_VA_SLOTS {
        let va = GUARD_VAS[i].swap(0, Ordering::AcqRel);
        if va != 0 {
            unsafe {
                core::arch::asm!("invlpg [{0}]", in(reg) va, options(nostack));
            }
        }
    }
    let epoch = TLB_EPOCH.load(Ordering::Acquire);
    if TLB_SEEN[cpu].load(Ordering::Relaxed) != epoch {
        kernel::flush_local_tlb();
        TLB_SEEN[cpu].store(epoch, Ordering::Relaxed);
    }
}

pub fn tlb_flush_all() {
    let epoch = TLB_EPOCH.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
    let cpu = crate::percpu::cpu_id() as usize;
    if cpu < TLB_SEEN.len() {
        TLB_SEEN[cpu].store(epoch, Ordering::Relaxed);
    }
    kernel::flush_local_tlb();
    // 远程 shootdown 做**限频**：每次 PTE 变更都发 IPI 会在 fork/exec
    // 映射几百页时形成 IPI 风暴（实测把 shell 启动打成偶发停摆）。
    // epoch 每次都递增；对端在定时器入口发现 epoch 落后就整刷，最坏
    // 延迟一个 tick。这里最多每 2ms 唤醒一次对端。
    if !TLB_SHOOTDOWN || !crate::apic::is_ready() || crate::smp::online_cpus() <= 1 {
        return;
    }
    let now = crate::time::now_ns();
    let last = TLB_IPI_AT.load(Ordering::Relaxed);
    if now.saturating_sub(last) < 2_000_000 {
        return;
    }
    if TLB_IPI_AT
        .compare_exchange(last, now, Ordering::AcqRel, Ordering::Relaxed)
        .is_err()
    {
        return;
    }
    for c in 0..crate::smp::online_cpus() as usize {
        if c == cpu {
            continue;
        }
        if crate::apic::apic_id_of(c as u8) != 0xFF {
            crate::apic::send_ipi(c as u8);
        }
    }
}
/// The bootstrap page tables permanently identity-map the first GiB.  Keep
/// metadata and early allocations on this path; higher physical memory uses
/// the sparse high-half direct map below.
pub const BOOTSTRAP_IDENTITY_LIMIT: u64 = 0x4000_0000;
/// Temporary uncached 2 MiB kernel MMIO aperture.
pub const MMIO_WINDOW_BASE: u64 = 0x0000_0000_C000_0000;

#[inline(always)]
pub fn phys_win(phys: PhysAddr) -> *mut u8 {
    // 一律走共享高端别名,不走 <1GiB identity 捷径:identity VA 只在
    // 内核 CR3 下指向该物理页,用户 CR3 上下文(syscall 内的块 I/O、
    // 服务 rpc)下会写到用户地址空间——同物理地址在高端窗口(经
    // PML4[256] 共享)任何 CR3 都指向同一物理页。启动预映射
    // (premap_high_map)已覆盖全部 RAM,这里的 ensure 对 RAM 是纯查询。
    let page = phys & !(PAGE_SIZE as u64 - 1);
    kernel::ensure_phys_mapping(page);
    (PHYS_MAP_BASE + phys) as *mut u8
}

pub fn kern_pml4_phys() -> PhysAddr {
    (&raw const KERN_PML4) as u64
}

/// **唯一**的"物理地址 → 内核可访问指针"入口（0005 §12.18.1①）。
///
/// 外部代码一律用这三个函数，禁止再手写 `PHYS_MAP_BASE + phys` 算术：
/// 本会话就因为手算换算把内核栈区间错算了 10 倍，得出"插件零命中"的假象。
#[inline]
pub fn phys_ptr<T>(phys: PhysAddr) -> *mut T {
    phys_win(phys) as *mut T
}

/// 物理区间 → 可读写切片（长度按字节）。
#[inline]
pub fn phys_slice_mut(phys: PhysAddr, len: usize) -> &'static mut [u8] {
    unsafe { core::slice::from_raw_parts_mut(phys_ptr::<u8>(phys), len) }
}

/// 物理区间 → 只读切片。
#[inline]
pub fn phys_slice(phys: PhysAddr, len: usize) -> &'static [u8] {
    unsafe { core::slice::from_raw_parts(phys_ptr::<u8>(phys), len) }
}

/// 高端别名指针 → 物理地址（`phys_per_win` 的逆运算，唯一实现）。
#[inline]
pub fn win_to_phys(virt: u64) -> Option<PhysAddr> {
    if virt >= PHYS_MAP_BASE {
        Some(virt - PHYS_MAP_BASE)
    } else {
        None
    }
}

pub const PTE_PRESENT: u64 = 1 << 0;
pub const PTE_WRITABLE: u64 = 1 << 1;
pub(super) const PTE_USER: u64 = 1 << 2;
pub const PTE_PWT: u64 = 1 << 3;
pub const PTE_PCD: u64 = 1 << 4;
pub(super) const PTE_HUGE: u64 = 1 << 7;
pub(super) const PTE_GLOBAL: u64 = 1 << 8; // G bit: not flushed by CR3 writes
pub(super) const PTE_COW: u64 = 1 << 9;
pub(super) const PTE_KSHARED: u64 = 1 << 10;

// -----------------------------------------------------------------------
// VMA 区间记录（demand paging 的虚拟地址占位符）。
//
// 匿名映射（mmap / exec 初始栈）可惰登记虚拟区间并建立页表目录层；物理页
// 按需分配。区间 [base, end) 记录惰分配的页范围，与已映射页表项解耦。
//
pub const VMA_READ: u32 = 1;
pub const VMA_WRITE: u32 = 2;
pub const VMA_EXEC: u32 = 4;
/// POSIX mlock: never swap this interval.  The bit is part of `prot` so the
/// existing VMA split/merge logic preserves it for free.
pub const VMA_PINNED: u32 = 8;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum VmaKind {
    Stack,
    /// exec 初始用户栈（guard 之上）。
    Mmap,
    // mmap 匿名映射 / brk 堆扩展。
}

#[derive(Clone, Copy, Debug)]
pub struct Vma {
    /// 页对齐起始地址（含）。
    pub base: u64,
    /// 页对齐结束地址（不含）。
    pub end: u64,
    /// VMA_READ | VMA_WRITE | VMA_EXEC。
    pub prot: u32,
    pub kind: VmaKind,
    /// MAP_SHARED：叶帧跨进程/跨 fork 共享（PTE_SHM），写直达共享帧、
    /// 不 COW。false 为 MAP_PRIVATE（匿名 COW / 文件私有副本语义）。
    pub shared: bool,
    /// 匿名共享对象 id（MAP_SHARED|MAP_ANON 时非零）。同一次匿名共享
    /// mmap 的所有页共享同一 id；fork 后父子 VMA 保留同一 id，缺页懒
    /// 分配时经 anon 共享帧登记表解析到同一物理帧（跨 fork 共享，语义
    /// 等价 POSIX shmem）。文件映射与私有映射为 0。
    pub shm: u64,
}

impl Vma {
    pub fn contains(&self, addr: u64) -> bool {
        addr >= self.base && addr < self.end
    }
    pub fn overlaps(&self, start: u64, end: u64) -> bool {
        start < self.end && end > self.base
    }
    pub fn writable(&self) -> bool {
        self.prot & VMA_WRITE != 0
    }
}

/// 插入 VMA，保持按 base 升序；与相邻同 prot/kind 区间合并。区间必须
/// 与现有 VMA 不重叠（调用方先做冲突检查）。
pub fn vma_insert(vmas: &mut Vec<Vma>, vma: Vma) {
    if vma.end <= vma.base {
        return;
    }
    let pos = vmas
        .iter()
        .position(|v| v.base >= vma.end)
        .unwrap_or(vmas.len());
    let mut merged = vma;
    let mut idx = pos;
    // 向后合并（与同 kind+prot+shared+shm 的相邻区间）。
    while idx < vmas.len()
        && vmas[idx].base == merged.end
        && vmas[idx].kind == merged.kind
        && vmas[idx].prot == merged.prot
        && vmas[idx].shared == merged.shared
        && vmas[idx].shm == merged.shm
    {
        merged.end = vmas[idx].end;
        idx += 1;
    }
    vmas.splice(pos..idx, [merged]);
    if pos > 0 {
    // 向前合并（新区间与上一个区间相邻且同质）。
        let prev = &mut vmas[pos - 1];
        if prev.kind == merged.kind
            && prev.prot == merged.prot
            && prev.shared == merged.shared
            && prev.shm == merged.shm
            && prev.end == merged.base
        {
            prev.end = merged.end;
            vmas.remove(pos);
        }
    }
}

/// 返回包含 `addr` 的 VMA（若有）。
pub fn vma_find(vmas: &[Vma], addr: u64) -> Option<&Vma> {
    // 线性扫描即可（进程的匿名区间数量级为个位到几十个）。
    vmas.iter().find(|v| v.contains(addr))
}

/// 区间 [start, end) 是否与任一 VMA 重叠。
pub fn vma_overlaps(vmas: &[Vma], start: u64, end: u64) -> bool {
    vmas.iter().any(|v| v.overlaps(start, end))
}

/// munmap 语义：从 [base, end) 裁剪/删除重叠的 VMA 条目。
pub fn vma_remove_range(vmas: &mut Vec<Vma>, base: u64, end: u64) {
    if end <= base {
        return;
    }
    let mut kept: Vec<Vma> = Vec::new();
    for v in vmas.drain(..) {
        if !v.overlaps(base, end) {
            kept.push(v);
            continue;
        }
        if v.base < base {
            kept.push(Vma { base: v.base, end: base, prot: v.prot, kind: v.kind, shared: v.shared, shm: v.shm });
        }
        if v.end > end {
            kept.push(Vma { base: end, end: v.end, prot: v.prot, kind: v.kind, shared: v.shared, shm: v.shm });
        }
    }
    *vmas = kept;
}
// User shared-memory leaf: fork retains this mapping writable and shared,
// unlike ordinary anonymous/private COW pages.
pub(super) const PTE_SHM: u64 = 1 << 11;
pub(super) const PTE_NX: u64 = 1 << 63;
pub(super) const ADDR_MASK: u64 = 0x000F_FFFF_FFFF_F000;

#[repr(align(4096))]
#[derive(Clone, Copy)]
pub(super) struct Table(pub(super) [u64; 512]);

pub(super) static mut KERN_PML4: Table = Table([0; 512]);
pub(super) static mut KERN_PDPT: Table = Table([0; 512]);
pub(super) static mut KERN_PD: Table = Table([0; 512]);
pub(super) static mut PHYS_ROOT_PDPT: Table = Table([0; 512]);
pub(super) static mut MMIO_PD: Table = Table([0; 512]);

/// Global PCID counter. PCIDs 1??094 are used for user processes.
/// PCID 0 is reserved for the kernel and for any CR3 load that must flush TLB.
/// PCID 4095 (0xFFF) is reserved by Intel.
static PCID_COUNTER: AtomicU16 = AtomicU16::new(1);

/// Allocate the next available PCID, wrapping around (excluding 0 and 4095).
pub(super) fn alloc_pcid() -> u16 {
    loop {
        let v = PCID_COUNTER.fetch_add(1, Ordering::Relaxed);
        let v = v & 0x0FFF; // keep within 12-bit range
        if v != 0 && v != 0xFFF {
            return v;
        }
    }
}

/// Whether the CPU supports PCID (CPUID.01H:ECX[17]).
pub fn cpu_has_pcid() -> bool {
    // Safety: CPUID is always available on x86_64.
    let ecx: u32;
    unsafe {
        core::arch::asm!(
            "push rbx",
            "cpuid",
            "pop rbx",
            inout("eax") 1u32 => _,
            out("ecx") ecx,
            out("edx") _,
            options(nostack, preserves_flags),
        );
    }
    ecx & (1 << 17) != 0
}

/// Enable CR4.PCIDE if the CPU supports it. Called once during boot.
pub fn enable_pcid() {
    if !cpu_has_pcid() {
        return;
    }
    unsafe {
        let mut cr4: u64;
        core::arch::asm!("mov {}, cr4", out(reg) cr4, options(nostack, nomem, preserves_flags));
        cr4 |= 1 << 17; // PCIDE
        core::arch::asm!("mov cr4, {}", in(reg) cr4, options(nostack, nomem, preserves_flags));
    }
}

/// Whether the CPU supports SMEP (CPUID.07H:EBX[7]).
pub fn cpu_has_smep() -> bool {
    let ebx: u32;
    unsafe {
        core::arch::asm!(
        // rbx 是 LLVM 的固定寄存器，cpuid 会破坏它，故需 push/pop 保护。
            "push rbx",
            "cpuid",
            "mov {0}, rbx",
            "pop rbx",
            out(reg) ebx,
            inout("eax") 7u32 => _,
            inout("ecx") 0u32 => _,
            out("edx") _,
            options(nostack, preserves_flags),
        );
    }
    ebx & (1 << 7) != 0
}

/// Enable CR4.SMEP (Supervisor Mode Execution Prevention) if supported.
///
/// 存量设计约束(2026-09-26 发现,-cpu max 首次真正启用 SMEP 时暴露):
/// 内核 syscall 全程运行在用户进程的 CR3 上(不切 CR3),而克隆用户页
/// 目录时 identity 2MiB 大页统一加 PTE_USER(vmm_cow.rs clone_subtree
/// ——同一大页同时含内核 text 与用户代码,无法在 2MiB 粒度区分 U/S)。
/// 结果:内核 text 在用户 CR3 里是"用户页",SMEP 一开内核取指即 #PF
/// (三重异常重启)。此前所有 QEMU 均为 qemu64(无 SMEP),从未暴露。
/// 修复前提:内核 text 在所有页目录中保持 supervisor(需把 identity
/// 大页在用户 PD 中拆 4K 并对内核 text 区间置 supervisor),或 syscall
/// 入口真正切 CR3。在此之前与 SMAP 同策略:检测但禁用。
pub fn enable_smep() {
    if !cpu_has_smep() {
        crate::err::degrade(
            crate::err::Code::SecSmepUnavail,
            "smep: CPU lacks SMEP; supervisor may execute user pages",
        );
        return;
    }
    // User page directories keep the kernel low identity map and high-half
    // direct map supervisor-only (create_user_pd clears PTE_USER; COW clone
    // preserves the parent U/S bit), so enabling SMEP no longer requires the
    // historical identity-page split.
    unsafe {
        let mut cr4: u64;
        core::arch::asm!("mov {}, cr4", out(reg) cr4, options(nostack, nomem, preserves_flags));
        cr4 |= 1 << 20; // SMEP
        core::arch::asm!("mov cr4, {}", in(reg) cr4, options(nostack, nomem, preserves_flags));
    }
    crate::dmesg::log(crate::dmesg::LOG_INFO, "smep: CR4.SMEP enabled");
}

/// Whether the CPU supports SMAP (CPUID.07H:EBX[20]).
pub fn cpu_has_smap() -> bool {
    let ebx: u32;
    unsafe {
        core::arch::asm!(
        // rbx 是 LLVM 固定寄存器，cpuid 破坏之，需 push/pop 保护（同 cpu_has_smep 模式）。
            "push rbx",
            "cpuid",
            "mov {0}, rbx",
            "pop rbx",
            out(reg) ebx,
            inout("eax") 7u32 => _,
            inout("ecx") 0u32 => _,
            out("edx") _,
            options(nostack, preserves_flags),
        );
    }
    ebx & (1 << 20) != 0
}

/// Whether the CPU supports NX (CPUID.80000001H:EDX[20]).
pub fn cpu_has_nx() -> bool {
    let edx: u32;
    unsafe {
        core::arch::asm!(
        // NX 位来自 CPUID.80000001H:EDX[20]；该 leaf 不破坏 rbx，无需 push/pop。
            "cpuid",
            inout("eax") 0x8000_0001u32 => _,
            inout("ecx") 0u32 => _,
            out("edx") edx,
            options(nostack, preserves_flags),
        );
    }
    edx & (1 << 20) != 0
}

pub fn enable_nxe() {
/// 启用 EFER.NXE（页不可执行位）。内核所有用户页（栈/数据）标 PTE_NX；只有代码段可执行。CPU 不支持则上报并继续（降级为页可执行）。
    if !cpu_has_nx() {
        crate::err::degrade(
            crate::err::Code::SecNxUnavail,
            "nx: CPU lacks NXE, data pages stay executable",
        );
        return;
    }
    let efer = unsafe { crate::percpu::rdmsr(crate::percpu::IA32_EFER) };
    unsafe {
        crate::percpu::wrmsr(crate::percpu::IA32_EFER, efer | (1 << 11)); // NXE
    }
    crate::dmesg::log(crate::dmesg::LOG_INFO, "nx: EFER.NXE enabled");
}

/// SMAP 能力检测与决策（P-4）。
pub fn detect_smap() {
/// 不直接启用：内核仍存在直接解引用用户指针（未全量审计），贸然开启会在内核态访问用户内存时 #PF。设计走 stac/clac 封装路径后再打开 CR4.SMAP。
    if !cpu_has_smap() {
        crate::err::degrade(
            crate::err::Code::SecSmapUnavail,
            "smap: CPU lacks SMAP, supervisor reads of user memory stay unchecked",
        );
        return;
    }
    crate::dmesg::log(
        crate::dmesg::LOG_INFO,
        "smap: CPU supports SMAP; deferred until copy paths are audited",
    );
}

#[derive(Clone, Copy)]
pub struct UserPageDir {
    pub phys: PhysAddr,
    /// Process Context Identifier (0 = unassigned / kernel).
    pub pcid: u16,
}

/// Per-process page-table lock stripes (P3).  Page-table writes are
/// serialised per stripe (current pid % PAGE_TABLE_STRIPES) instead of one
/// global lock: distinct processes never contend, and the stripe count
/// bounds worst-case contention for SMP.  Stripe 0 also covers kernel
/// contexts (pid 0).  The global `KMAP_LOCK` for kernel mappings is a P3
/// follow-up when the sparse physical mapper gains its own stripe set.
const PAGE_TABLE_STRIPES: usize = 64;
static PAGE_TABLE_LOCKS: [SpinLock<()>; PAGE_TABLE_STRIPES] =
    [const { SpinLock::new(()) }; PAGE_TABLE_STRIPES];

pub fn with_user_page_tables<R>(f: impl FnOnce() -> R) -> R {
    let stripe = (crate::sched::current_pid() as usize) % PAGE_TABLE_STRIPES;
    let _guard = PAGE_TABLE_LOCKS[stripe].lock();
    // 关中断原语统一来自 crate::irqsave（2026-10-21 去重）。
    let flags = crate::irqsave::save_cli();
    let result = f();
    crate::irqsave::restore(flags);
    result
}

impl UserPageDir {
    pub const fn invalid() -> Self {
        Self { phys: 0, pcid: 0 }
    }
    pub fn is_valid(&self) -> bool {
        self.phys != 0
    }
}

/// Runs physical page-table writes while the kernel page directory is active.
#[inline(never)]
pub(super) unsafe fn under_kern_pd<R>(f: impl FnOnce() -> R) -> R {
    // Keep all values in compiler-selected registers.  Fixed callee-saved
    // registers are unsafe here: `f` is an ordinary Rust call and LLVM is
    // entitled to use those registers for its own saved state.
    let flags = crate::irqsave::save_cli();
    let saved: u64;
    core::arch::asm!("mov {}, cr3", out(reg) saved, options(nomem, nostack, preserves_flags));
    let kpml4 = (&raw const KERN_PML4) as u64;
    // Switch to kernel PML4 with NOFLUSH if PCIDE is on.
    let cr4: u64;
    core::arch::asm!("mov {}, cr4", out(reg) cr4, options(nostack, nomem, preserves_flags));
    let kr3 = if cr4 & (1 << 17) != 0 {
        kpml4 | (1u64 << 63) // NOFLUSH | PCID 0
    } else {
        kpml4
    };
    core::arch::asm!(
        "mov cr3, {}",
        in(reg) kr3,
        options(nostack),
    );
    let result = f();
    // Restore the previous CR3. If it had a PCID, restore with NOFLUSH to
    // avoid evicting the user TLB entries we just set up.
    let restore = if cr4 & (1 << 17) != 0 {
        (saved & !0xFFF) | (saved & 0xFFF) | (1u64 << 63) // NOFLUSH | original PCID
    } else {
        saved
    };
    core::arch::asm!(
        "mov cr3, {}",
        in(reg) restore,
        options(nostack),
    );
    crate::irqsave::restore(flags);
    result
}

#[inline(always)]
pub unsafe fn with_kernel_pd<R>(f: impl FnOnce() -> R) -> R {
    under_kern_pd(f)
}

#[inline(always)]
pub(super) fn idx(virt: u64, level: u32) -> usize {
    ((virt >> (12 + 9 * (level - 1))) & 0x1FF) as usize
}

#[path = "vmm_access.rs"]
mod access;
#[path = "vmm_cow.rs"]
mod cow;
#[path = "vmm_kernel.rs"]
mod kernel;
#[path = "vmm_user.rs"]
mod user;
#[path = "lz4.rs"]
mod lz4;
#[path = "swap.rs"]
mod swap;
#[path = "vmm_audit.rs"]
pub mod audit;

pub use access::{
    is_user_page_mapped, leaf_pte_ptr, read_user, translate, user_page_entries, write_user,
};
pub use cow::{clone_user_pd, cow_fault, ensure_user_writable, CowResult};
pub use kernel::{
    init, init_pat, map_kernel_aperture, map_phys_pages, map_physical_range, premap_high_map,
    audit_table_refs, identity_restore, identity_unmap, direct_restore, direct_unmap,
    switch_kernel_pd, switch_pd,
};
pub use user::{
    create_user_pd, find_free_user_range, find_random_free_user_range, free_user_pd,
    lazy_alloc_user_page, map_user_frame, map_user_frame_uc, map_user_huge_frame, map_user_pages,
    map_user_range_reserve, protect_user_pages, replace_user_frame, unmap_user_pages, user_pte_raw,
};
pub use swap::{drop_slot, pool_used_slots, swap_in, swap_in_all, swap_out_pass, PTE_SWAPPED};

/// 强制高端物理映射并返回 PHYS_MAP_BASE+phys 的虚拟地址。
pub fn phys_win_high(phys: PhysAddr) -> *mut u8 {
/// 与 phys_win 不同，不走 <1 GiB identity 捷径：identity 仅在 CR3=内核页表时有效，而 service_fs 的 rpc 在用户进程页表上下文执行，identity 地址会写到错误页。用户页经 PML4[256] 与内核共享同一棵高端映射树，故高端映射在任何上下文都安全。
    let page = phys & !(PAGE_SIZE as u64 - 1);
    kernel::ensure_phys_mapping(page);
    (PHYS_MAP_BASE + phys) as *mut u8
}

/// 把设备 MMIO 区间映射进**共享高端窗口**(PML4[256] 树,所有 CR3 可见)。
/// 供会被用户 CR3 上下文访问的设备寄存器使用(xHCI 门铃/事件环在
/// syscall 内的块 I/O 中触碰);映射在 init(内核 CR3)时建立,GLOBAL
/// 位使各地址空间共享。返回的 VA 必须保存复用,勿每次重映射。
pub fn map_mmio_high(phys: u64, size: usize) -> *mut u8 {
    let aligned = phys & !0xFFF;
    let end = (phys + size as u64 + 0xFFF) & !0xFFF;
    let mut p = aligned;
    while p < end {
        kernel::ensure_phys_mapping(p);
        p += 0x1000;
    }
    (PHYS_MAP_BASE + phys) as *mut u8
}

/// Map the 2 MiB region containing `phys` into the kernel MMIO aperture.
///
/// Device BARs are commonly above the bootstrap identity map's first GiB.
/// This aperture is intentionally single-purpose: callers must keep the
/// returned mapping alive only while they own their device initialization.
pub fn map_mmio_2m(phys: u64) -> *mut u8 {
    let aligned = phys & !0x1F_FFFF;
    unsafe {
        MMIO_PD.0[0] = aligned | PTE_HUGE | PTE_PCD | PTE_WRITABLE | PTE_PRESENT;
        core::arch::asm!("invlpg [{}]", in(reg) MMIO_WINDOW_BASE, options(nostack, preserves_flags));
    }
    (MMIO_WINDOW_BASE + (phys & 0x1F_FFFF)) as *mut u8
}

/// 持久 MMIO 窗口:为设备分配一个**专属** 2MiB PDE 槽位(不再重映射),
/// 返回稳定的虚拟地址。供多 MMIO 设备并存使用(AHCI 走共享窗口 map_mmio_2m,
/// xHCI 等新驱动走这里——共享窗口会被任何 map_mmio_2m 调用重映射,
/// 两设备混用会互相踩踏寄存器访问)。
///
/// 槽位从 1 号起(0 号是共享窗口),PDE 索引即窗口序号;上限 512。
pub fn map_mmio_persistent(phys: u64) -> *mut u8 {
    static NEXT_SLOT: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(1);
    let slot = NEXT_SLOT.fetch_add(1, core::sync::atomic::Ordering::AcqRel);
    assert!(slot < 512, "MMIO persistent window slots exhausted");
    let aligned = phys & !0x1F_FFFF;
    unsafe {
        MMIO_PD.0[slot] = aligned | PTE_HUGE | PTE_PCD | PTE_WRITABLE | PTE_PRESENT;
        let window_base = MMIO_WINDOW_BASE + (slot as u64) * 0x20_0000;
        core::arch::asm!("invlpg [{}]", in(reg) window_base, options(nostack, preserves_flags));
        (window_base + (phys & 0x1F_FFFF)) as *mut u8
    }
}

// -----------------------------------------------------------------------
// MAP_SHARED 文件页共享：同一文件页的 MAP_SHARED 映射跨进程共享同一物理帧（写直达，非 COW）。
//
// 所有把同一文件页映射为 MAP_SHARED 的进程共享同一物理帧（写直达，
// 非 COW）。条目持有一个额外引用：进程 unmap 只释放自己的
// 映射引用，共享帧在最后一个引用释放后才回收。
// 做磁盘 IO 时，共享文件页在 mmap 时预填充，缓存不淘汰（容量满
// 拒绝新映射，ENOMEM 由调用方处理）；写回由调用方（sys_munmap 等）。
const SHARED_FRAME_CACHE_ENTRIES: usize = 256;

#[derive(Clone, Copy)]
struct SharedFrameEntry {
    node: u64,
    page: u64,
    frame: PhysAddr,
    backend: crate::fs_driver::FsBackend,
    in_use: bool,
}

const EMPTY_SHARED_FRAME: SharedFrameEntry =
    SharedFrameEntry { node: 0, page: 0, frame: 0, backend: crate::fs_driver::FsBackend::Redox, in_use: false };

static SHARED_FRAME_CACHE: SpinLock<[SharedFrameEntry; SHARED_FRAME_CACHE_ENTRIES]> =
    SpinLock::new([EMPTY_SHARED_FRAME; SHARED_FRAME_CACHE_ENTRIES]);

pub fn shared_file_frame_lookup(node: u64, page: u64) -> Option<PhysAddr> {
/// 查文件共享帧缓存：命中返回帧（调用方应把它映射进页表并 inc_refcount）。
    if node == 0 {
        return None;
    }
    let mut cache = SHARED_FRAME_CACHE.lock();
    cache
        .iter()
        .find(|e| e.in_use && e.node == node && e.page == page)
        .map(|e| e.frame)
}

pub fn shared_file_frame_insert(
// 登记文件共享帧：占用缓存引用（inc_refcount）。容量满返回 false。
    node: u64,
    page: u64,
    frame: PhysAddr,
    backend: crate::fs_driver::FsBackend,
) -> bool {
    if node == 0 || frame == 0 {
        return false;
    }
    let mut cache = SHARED_FRAME_CACHE.lock();
    if let Some(slot) = cache.iter_mut().find(|e| e.in_use && e.node == node && e.page == page) {
        crate::pmm::dec_refcount(frame);
        // (node,page) 已存在：丢弃新帧，保留缓存中的旧帧。
        return true;
    }
    match cache.iter_mut().find(|e| !e.in_use) {
        Some(slot) => {
            *slot = SharedFrameEntry { node, page, frame, backend, in_use: true };
            crate::pmm::inc_refcount(frame);
            true
        }
        None => false,
    }
}

pub fn shared_file_frame_present(node: u64, page: u64) -> bool {
/// 判断 (node,page) 是否在缓存中。
    if node == 0 {
        return false;
    }
    SHARED_FRAME_CACHE
        .lock()
        .iter()
        .any(|e| e.in_use && e.node == node && e.page == page)
}

pub fn shared_file_frame_release(node: u64, page: u64) {
/// 释放缓存中 (node,page) 的引用；refcount 归零则回收物理帧。
    if node == 0 {
        return;
    }
    let mut cache = SHARED_FRAME_CACHE.lock();
    if let Some(slot) = cache.iter_mut().find(|e| e.in_use && e.node == node && e.page == page) {
        let frame = slot.frame;
        slot.in_use = false;
        if crate::pmm::dec_refcount(frame) == 0 {
            crate::pmm::free_frame(frame)
        }
    }
}

pub fn shared_file_frame_snapshot() -> Vec<(u64, u64, PhysAddr, crate::fs_driver::FsBackend)> {
/// 快照所有缓存条目（诊断用）。
    let cache = SHARED_FRAME_CACHE.lock();
    cache
        .iter()
        .filter(|e| e.in_use)
        .map(|e| (e.node, e.page, e.frame, e.backend))
        .collect()
}

// -----------------------------------------------------------------------
// 匿名 MAP_SHARED 帧登记表（跨 fork 共享）。
// 匿名共享映射没有文件 backing，fork 时未触页的页在父写后才
// 分配。跨 fork 共享靠 (shm id, page) 索引。
// 生命周期：表项不持帧引用——引用由各进程映射 PTE 持有，全部
// unmap 后 refcount 归零。被释放后表项变 stale，解析时若命中项
// refcount 已为 0，视为 miss（分配新帧并更新表项）。
#[derive(Clone, Copy)]
struct AnonShmEntry {
    shm: u64,
    page: u64,
    frame: PhysAddr,
    in_use: bool,
}

/// Vec 扩容(存量修复:原固定 1024 项,超限时 insert 返回 false 被调用方
/// 吞掉——MAP_SHARED 超过 1024 页的部分每进程独立分配,POSIX shmem 语义
/// 静默破坏)。上限即全部共享内存总页数。
static ANON_SHM_CACHE: SpinLock<Vec<AnonShmEntry>> = SpinLock::new(Vec::new());

static ANON_SHM_NEXT: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(1);

pub fn anon_shm_alloc_id() -> u64 {
/// 分配一个新的匿名共享 id（保留 0 表示非匿名共享）。
    ANON_SHM_NEXT.fetch_add(1, core::sync::atomic::Ordering::Relaxed)
}

// ---- devmgr 命名查询 API（按名字查 id / attach）----
const ANON_SHM_NAME_CAP: usize = 32;
// 内核驱动（如 kbdchan）在 boot 时创建共享对象并注册名字，用户态驱动服务
#[derive(Clone, Copy)]
struct AnonShmName {
    shm: u64,
    name: [u8; 24],
    in_use: bool,
}
const EMPTY_ANON_SHM_NAME: AnonShmName = AnonShmName { shm: 0, name: [0; 24], in_use: false };
static ANON_SHM_NAMES: SpinLock<[AnonShmName; ANON_SHM_NAME_CAP]> =
    SpinLock::new([EMPTY_ANON_SHM_NAME; ANON_SHM_NAME_CAP]);

pub fn anon_shm_name_register(shm: u64, name: &[u8]) -> bool {
/// 为共享对象注册名字（内核驱动初始化时调用）。重名覆盖。
    if shm == 0 || name.is_empty() {
        return false;
    }
    let mut t = ANON_SHM_NAMES.lock();
    let n = name.len().min(23);
    if let Some(slot) = t.iter_mut().find(|e| e.in_use && &e.name[..n] == &name[..n]) {
        slot.shm = shm;
        return true;
    }
    if let Some(slot) = t.iter_mut().find(|e| !e.in_use) {
        slot.name[..n].copy_from_slice(&name[..n]);
        slot.shm = shm;
        slot.in_use = true;
        let used = t.iter().filter(|e| e.in_use).count();
        if used >= ANON_SHM_NAME_CAP - 8 {
            crate::dmesg::log(crate::dmesg::LOG_WARN, "[SHM] name table near full");
        }
        return true;
    }
    crate::dmesg::log(crate::dmesg::LOG_ERR, "[SHM] name table FULL");
    false
}

pub fn anon_shm_lookup(name: &[u8]) -> Option<u64> {
/// 鎸夊悕瀛楁煡鎵惧叡浜 ??id锛涙湭娉ㄥ唽杩斿 ?None??
    let t = ANON_SHM_NAMES.lock();
    let n = name.len().min(23);
    t.iter()
        .find(|e| e.in_use && &e.name[..n] == &name[..n])
        .map(|e| e.shm)
}

pub fn anon_shm_pages(shm: u64) -> u64 {
/// 为共享对象注册名字（内核驱动初始化时调用）。重名覆盖。
    let cache = ANON_SHM_CACHE.lock();
    cache
        .iter()
        .filter(|e| e.in_use && e.shm == shm)
        .map(|e| e.page + 1)
        .max()
        .unwrap_or(0)
}


pub fn anon_shm_frame_lookup(shm: u64, page: u64) -> Option<PhysAddr> {
/// 查匿名共享帧：命中返回帧（调用方 inc_refcount 记 PTE 引用）。
/// 条目自 insert 起持有租约引用(见 anon_shm_frame_insert),in_use 条目
/// 的帧 refcount 恒 ≥1;若读到 refcount=0 说明租约被别处误 dec——按
/// miss 处理(重新分配新帧),绝不把可能易主的帧映射进用户空间。
    if shm == 0 {
        return None;
    }
    let cache = ANON_SHM_CACHE.lock();
    cache
        .iter()
        .find(|e| e.in_use && e.shm == shm && e.page == page && crate::pmm::get_refcount(e.frame) > 0)
        .map(|e| e.frame)
}

/// 插入匿名共享帧。
/// 存量修复:①此前已存在 (shm,page) 条目时直接覆盖 frame——并发首触
/// 竞态下后到者的 insert 覆盖先到者,两进程拿到不同物理帧,MAP_SHARED
/// 静默退化为私有;现返回 Err(existing) 让调用方改用现有帧。②固定
/// 容量改为 Vec 扩容(见上)。
/// 返回 Ok(())=frame 已登记;Err(existing)=已有有效条目,调用方应改用
/// existing 并处置自己的新帧。
///
/// 租约引用(2026-10-10 真凶修复):条目登记即 inc 一份租约,条目在
/// cache 期间帧绝不进自由链。此前条目不持引用——最后一张 PTE 拆除
/// (munmap/exec/exit)就把帧还给 PMM,缓存里留下悬垂帧值;帧被改发给
/// 新属主(页表页/正文页,refs≥1)后,同 id 的 lazy fault 以
/// "refcount>0"复活命中,把活帧映射进窗口缓冲——fbconsole 渲染直接
/// 写穿 shell 自己的页表/正文(PD 槽变字形数据、正文页被清零、字形基
/// 指针被抹 NULL → cr2=3 崩溃;全程零 PMM 探针)。
pub fn anon_shm_frame_insert(shm: u64, page: u64, frame: PhysAddr) -> Result<(), PhysAddr> {
    if shm == 0 || frame == 0 {
        return Ok(());
    }
    let mut cache = ANON_SHM_CACHE.lock();
    if let Some(slot) = cache.iter().find(|e| e.in_use && e.shm == shm && e.page == page && crate::pmm::get_refcount(e.frame) > 0) {
        return Err(slot.frame);
    }
    // 空位或 stale 项(同 key 且 refcount=0,帧已释放,条目可复用)。
    if let Some(slot) = cache.iter_mut().find(|e| !e.in_use || (e.shm == shm && e.page == page)) {
        *slot = AnonShmEntry { shm, page, frame, in_use: true };
        crate::pmm::inc_refcount(frame); // 租约
        return Ok(());
    }
    cache.push(AnonShmEntry { shm, page, frame, in_use: true });
    crate::pmm::inc_refcount(frame); // 租约
    Ok(())
}
