//! Kernel-owned page-table construction and CR3 switching.

use super::*;

pub fn init() {
    unsafe {
        // PTE_NX is used by mprotect and the dynamic loader. NXE must be
        // enabled before any user mapping can carry the non-executable bit;
        // otherwise bit 63 is reserved and causes err=0xc page faults.
        let efer = crate::percpu::rdmsr(crate::percpu::IA32_EFER);
        crate::percpu::wrmsr(crate::percpu::IA32_EFER, efer | (1 << 11));

        // Enable CR4.PGE so kernel Global pages survive CR3 switches.
        let mut cr4: u64;
        core::arch::asm!("mov {}, cr4", out(reg) cr4, options(nostack, nomem, preserves_flags));
        cr4 |= 1 << 7; // PGE
        core::arch::asm!("mov cr4, {}", in(reg) cr4, options(nostack, nomem, preserves_flags));

        let pd = &mut *(&raw mut KERN_PD.0);
        for i in 0..512usize {
            let phys = (i as u64) * 0x0020_0000;
            // Mark kernel identity-map 2 MiB pages as Global so they are not
            // flushed by user鈫攌ernel CR3 switches (PCID or plain MOV CR3).
            pd[i] = phys | PTE_HUGE | PTE_GLOBAL | PTE_WRITABLE | PTE_PRESENT;
        }
        let pdpt = &mut *(&raw mut KERN_PDPT.0);
        pdpt[0] = (&raw const KERN_PD) as u64 | PTE_WRITABLE | PTE_PRESENT;

        let pml4 = &mut *(&raw mut KERN_PML4.0);
        pml4[0] = (&raw const KERN_PDPT) as u64 | PTE_WRITABLE | PTE_PRESENT;

        PHYS_ROOT_PDPT.0.fill(0);
        pml4[256] = (&raw const PHYS_ROOT_PDPT) as u64 | PTE_WRITABLE | PTE_PRESENT;

        let mmio_pd = &mut *(&raw mut MMIO_PD.0);
        mmio_pd[0x1F6] = 0xFEC0_0000u64 | PTE_HUGE | PTE_PCD | PTE_WRITABLE | PTE_PRESENT; // IOAPIC
        mmio_pd[0x1F7] = 0xFEE0_0000u64 | PTE_HUGE | PTE_PCD | PTE_WRITABLE | PTE_PRESENT; // LAPIC
        pdpt[3] = (&raw const MMIO_PD) as u64 | PTE_WRITABLE | PTE_PRESENT;

        let cr3 = (&raw const KERN_PML4) as u64;
        core::arch::asm!("mov cr3, {0}", in(reg) cr3);
    }
}

unsafe fn table_ptr(phys: u64) -> *mut u64 {
    assert!(phys < 0x4000_0000, "page-table page outside bootstrap map");
    // 诊断：页表页（唯一常规使用恒等指针的地方）如果同时被标记成内核栈帧，
    // 说明同一物理帧被当成两种东西用——写 PTE 就会直接改栈内容（坏帧里出现
    // PTE 形态的值正是这个指纹）。只报告、不改变行为。
    if TABLE_ALIAS_GUARD && crate::pmm::kstack_frame_marked_in(phys) {
        static N: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
        if N.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 8 {
            crate::idt::serial_hex_line("[PT] table page is a kstack frame phys=", phys);
            crate::idt::serial_hex_line("[PT] cpu=", crate::percpu::cpu_id() as u64);
        }
    }
    phys as *mut u64
}

/// 调试开关：页表页与内核栈帧重叠检查。
pub const TABLE_ALIAS_GUARD: bool = true;

unsafe fn ensure_child(parent_phys: u64, index: usize) -> u64 {
    let parent = table_ptr(parent_phys);
    let entry = *parent.add(index);
    if entry & PTE_PRESENT != 0 {
        return entry & ADDR_MASK;
    }
    // Page-table metadata is kept in the permanently identity-mapped low
    // region. This is an implementation detail, not a limit on RAM: mapped
    // leaf pages may reside at any physical address reported by the handoff.
    // 表页走 FrameKind::Table(终身持 refs=1,见 pmm.rs):防错配 free_frame
    // 静默偷走活的高端映射页表页。
    let child = crate::pmm::alloc_kind(crate::pmm::FrameKind::Table)
        .expect("out of low memory for physical-map page tables");
    let child_ptr = table_ptr(child);
    for i in 0..512 {
        *child_ptr.add(i) = 0;
    }
    *parent.add(index) = child | PTE_WRITABLE | PTE_PRESENT;
    child
}

static PREMAP_LOCK: crate::sync::SpinLock<()> = crate::sync::SpinLock::new(());
static PREMAP_DONE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// Ensure a 4 KiB page in the sparse high-half physical map is present.
/// Callers may then retain the returned direct-map pointer.
///
/// 注意:本函数只在**启动预映射**(premap_high_map)覆盖不到的物理地址上
/// 才会写页表。预映射完成后它对全部 RAM 是纯查询(比较 PTE 即返回),
/// 因为运行时在任意 CR3 上下文写页表页(identity 指针)只在内核页表
 /// 激活时安全——曾有用户 CR3 上下文的调用静默把 PTE 写进用户地址空间,
 /// 内核随后 memcpy 到"已 ensure"的别名页 #PF(实测 phys 0x400f9000)。
pub(super) fn ensure_phys_mapping(phys: u64) {
    let _guard = PREMAP_LOCK.lock();
    unsafe {
        if PHYS_MAP_BASE.checked_add(phys).is_none() {
            panic!("physical map overflow phys={:#x}", phys);
        }
        let virt = PHYS_MAP_BASE + phys;
        let pml4_slot = idx(virt, 4);
        // The direct map consumes high-half PML4 entries on demand instead
        // of reserving a fixed number of physical-memory windows at link
        // time. Its architectural extent is the canonical high half.
        assert!(
            pml4_slot >= 256,
            "physical address exceeds direct-map virtual range"
        );
        let pml4 = (&raw const KERN_PML4) as u64;
        let pdpt = ensure_child(pml4, pml4_slot);
        let pd = ensure_child(pdpt, idx(virt, 3));
        let pt = ensure_child(pd, idx(virt, 2));
        let leaf = table_ptr(pt);
        let slot = idx(virt, 1);
        // target 必须用 4K 对齐页:phys 带偏移会把偏移位写进 PTE 标志位,
        // 同页不同偏移的调用互相覆盖(PTE 抖动 + 每次误判"新映射")
        let page = phys & !(crate::pmm::PAGE_SIZE as u64 - 1);
        let target = page | PTE_GLOBAL | PTE_WRITABLE | PTE_PRESENT;
        let current = *leaf.add(slot);
        if current != target {
            // 页已在(无论何种属性变体)则视为已映射,静默返回
            if current & PTE_PRESENT == 0 || current & ADDR_MASK != page {
                *leaf.add(slot) = target;
                core::arch::asm!("invlpg [{}]", in(reg) virt, options(nostack, preserves_flags));
                if PREMAP_DONE.load(core::sync::atomic::Ordering::Acquire) {
                    // 预映射覆盖全部管理 RAM;走到这里说明是 MMIO/非常规物理地址
                    // (或漏登记的 RAM)——静默按需映射,保持可用性。
                    // (曾逐页/逐区域打印,8MB GOP 帧缓冲映射会刷出上千行;
                    //  真机诊断改为串口显式探针而非常态日志。)
                }
            }
        }
    }
}

/// 启动预映射:把 PMM 管理的全部 RAM 帧一次性映射进 sparse 高端窗口。
/// **只在内核 CR3 激活的启动早期执行**(identity 页表写安全)。
/// 之后 phys_win/phys_win_high 对任何 RAM 页的 ensure 都是纯查询——
/// 运行时任何上下文(含用户 CR3 的 syscall/服务 rpc)访问高端别名都不
/// 依赖页表分配,页表页也绝不会被运行时复用/清零(此前 PT 页运行时
/// 分配曾被可疑地与数据帧重叠,清零抹掉已建 PTE → 内核 memcpy #PF)。
/// 启动期页表页审计：遍历内核 PML4 全部可达的表页，检查 refcount 是否
/// 恰好为 1（`FrameKind::Table` 的协议）。
///
/// 动机：若某个表页被提前释放（refs 归 0）后又被分配成数据/栈，它仍挂在
/// 页表里——之后任何"建立映射"的 PTE 写都会落到那块内存上。这能同时解释
/// 两类现场：内核栈被写坏（坏帧里出现 PTE 形态的值）、以及页后备堆块被
/// 莫名写入几十字节。返回 (表页数, 异常数)。
pub fn audit_table_refs() -> (u64, u64) {
    let mut tables = 0u64;
    let mut bad = 0u64;
    unsafe {
        let pml4 = (&raw const KERN_PML4) as *const u64;
        for i4 in 0..512usize {
            let e4 = core::ptr::read_volatile(pml4.add(i4));
            if e4 & PTE_PRESENT == 0 || e4 & PTE_HUGE != 0 {
                continue;
            }
            let t4 = table_ptr(e4 & ADDR_MASK);
            tables += 1;
            if crate::pmm::get_refcount(e4 & ADDR_MASK) != 1 {
                bad += 1;
            }
            for i3 in 0..512usize {
                let e3 = core::ptr::read_volatile(t4.add(i3));
                if e3 & PTE_PRESENT == 0 || e3 & PTE_HUGE != 0 {
                    continue;
                }
                let t3 = table_ptr(e3 & ADDR_MASK);
                tables += 1;
                if crate::pmm::get_refcount(e3 & ADDR_MASK) != 1 {
                    bad += 1;
                }
                for i2 in 0..512usize {
                    let e2 = core::ptr::read_volatile(t3.add(i2));
                    if e2 & PTE_PRESENT == 0 || e2 & PTE_HUGE != 0 {
                        continue;
                    }
                    tables += 1;
                    if crate::pmm::get_refcount(e2 & ADDR_MASK) != 1 {
                        bad += 1;
                    }
                }
            }
        }
    }
    (tables, bad)
}

pub fn premap_high_map() {
    let _guard = PREMAP_LOCK.lock();
    unsafe {
        crate::pmm::for_each_frame_range(|first_phys, frame_count| {
            for i in 0..frame_count {
                let phys = first_phys + (i as u64) * 0x1000;
                let virt = PHYS_MAP_BASE + phys;
                let pml4_slot = idx(virt, 4);
                if pml4_slot < 256 {
                    continue;
                }
                let pml4 = (&raw const KERN_PML4) as u64;
                let pdpt = ensure_child(pml4, pml4_slot);
                let pd = ensure_child(pdpt, idx(virt, 3));
                let pt = ensure_child(pd, idx(virt, 2));
                let leaf = table_ptr(pt);
                let slot = idx(virt, 1);
                let target = phys | PTE_GLOBAL | PTE_WRITABLE | PTE_PRESENT;
                // 新映射,无陈旧 TLB 项,无需 invlpg
                if *leaf.add(slot) != target {
                    *leaf.add(slot) = target;
                }
            }
        });
    }
    PREMAP_DONE.store(true, core::sync::atomic::Ordering::Release);
}

/// Make a physical byte range continuously available through the sparse
/// high-half direct map. Device framebuffers are not RAM and may sit outside
/// the bootstrap identity aperture, so callers must map every page before
/// retaining a raw direct-map pointer across page boundaries.
pub fn map_physical_range(phys: u64, len: usize) -> bool {
    if len == 0 {
        return false;
    }
    let start = phys & !(PAGE_SIZE as u64 - 1);
    let end = match phys
        .checked_add(len as u64)
        .and_then(|value| value.checked_add(PAGE_SIZE as u64 - 1))
    {
        Some(value) => value & !(PAGE_SIZE as u64 - 1),
        None => return false,
    };
    let mut page = start;
    while page < end {
        ensure_phys_mapping(page);
        page = match page.checked_add(PAGE_SIZE as u64) {
            Some(value) => value,
            None => return false,
        };
    }
    true
}

pub fn map_phys_pages(phys: u64, len: usize, flags: u64) -> *mut u8 {
    if len == 0 {
        return core::ptr::null_mut();
    }
    static LOCK: crate::sync::SpinLock<()> = crate::sync::SpinLock::new(());
    let _guard = LOCK.lock();
    unsafe {
        let start = phys & !(PAGE_SIZE as u64 - 1);
        let end = match phys
            .checked_add(len as u64)
            .and_then(|value| value.checked_add(PAGE_SIZE as u64 - 1))
        {
            Some(value) => value & !(PAGE_SIZE as u64 - 1),
            None => return core::ptr::null_mut(),
        };
        let mut page = start;
        while page < end {
            if PHYS_MAP_BASE.checked_add(page).is_none() {
                panic!("physical map overflow page={:#x}", page);
            }
            let virt = PHYS_MAP_BASE + page;
            let pml4_slot = idx(virt, 4);
            assert!(pml4_slot >= 256, "physical address exceeds direct-map range");
            let pml4 = (&raw const KERN_PML4) as u64;
            let pdpt = ensure_child(pml4, pml4_slot);
            let pd = ensure_child(pdpt, idx(virt, 3));
            let pt = ensure_child(pd, idx(virt, 2));
            let leaf = table_ptr(pt);
            *leaf.add(idx(virt, 1)) = page | flags;
            core::arch::asm!("invlpg [{}]", in(reg) virt, options(nostack, preserves_flags));
            page = match page.checked_add(PAGE_SIZE as u64) {
                Some(value) => value,
                None => return core::ptr::null_mut(),
            };
        }
        (PHYS_MAP_BASE + phys) as *mut u8
    }
}

pub fn map_kernel_aperture(va_base: usize, pages: &[u64], flags: u64) -> bool {
    if va_base == 0 || pages.is_empty() {
        return false;
    }
    static LOCK: crate::sync::SpinLock<()> = crate::sync::SpinLock::new(());
    let _guard = LOCK.lock();
    unsafe {
        let mut virt = va_base as u64;
        for &phys in pages {
            let page = phys & !(PAGE_SIZE as u64 - 1);
            let pml4_slot = idx(virt, 4);
            if pml4_slot < 256 {
                return false;
            }
            let pml4 = (&raw const KERN_PML4) as u64;
            let pdpt = ensure_child(pml4, pml4_slot);
            let pd = ensure_child(pdpt, idx(virt, 3));
            let pt = ensure_child(pd, idx(virt, 2));
            let leaf = table_ptr(pt);
            *leaf.add(idx(virt, 1)) = page | flags;
            core::arch::asm!("invlpg [{}]", in(reg) virt, options(nostack, preserves_flags));
            virt = match virt.checked_add(PAGE_SIZE as u64) {
                Some(value) => value,
                None => return false,
            };
        }
    }
    true
}

pub fn aperture_phys(va_base: usize, index: usize) -> Option<u64> {
    let virt = (va_base as u64).checked_add((index as u64) * PAGE_SIZE as u64)?;
    unsafe {
        let pml4e = *(&raw const KERN_PML4 as *const u64).add(idx(virt, 4));
        if pml4e & PTE_PRESENT == 0 { return None; }
        let pdpt = (pml4e & ADDR_MASK) as *const u64;
        let pdpte = *pdpt.add(idx(virt, 3));
        if pdpte & PTE_PRESENT == 0 { return None; }
        let pd = (pdpte & ADDR_MASK) as *const u64;
        let pde = *pd.add(idx(virt, 2));
        if pde & PTE_PRESENT == 0 { return None; }
        let pt = (pde & ADDR_MASK) as *const u64;
        let pte = *pt.add(idx(virt, 1));
        if pte & PTE_PRESENT == 0 { return None; }
        Some(pte & ADDR_MASK)
    }
}

// -----------------------------------------------------------------------
// 调试不变式（0005 §12.36.11）：目标地址空间必须映射 IDT 所在页
//
// CPU 在 CPL3 收到中断时会用**当前 CR3** 读 IDT；TSS 也同理。若这页在某个
// 用户页表里丢了（或从未建过），中断投递就会失败——真实硬件是 triple fault，
// 而 QEMU 11 会直接命中 `bql_lock_impl` 断言把宿主进程打掉（issue #2180
// 同类），guest 一点记录都没有。这个检查把"是哪一个 PD 丢了页"钉在串口上。
// -----------------------------------------------------------------------
// 默认关闭（排障开关）。注意：`tss_rsp0()` 的位域解析曾算错（base23:16 取
// `lo>>40`），导致误报 `rsp0=0xffff...ffff`；已按 64-bit 描述符布局修正。
const CHECK_IDT_MAPPED: bool = false;

unsafe fn sidt_base() -> u64 {
    let mut buf = [0u8; 10];
    core::arch::asm!("sidt [{}]", in(reg) buf.as_mut_ptr(), options(nostack));
    u64::from_le_bytes([buf[2], buf[3], buf[4], buf[5], buf[6], buf[7], buf[8], buf[9]])
}

unsafe fn sgdt_base() -> u64 {
    let mut buf = [0u8; 10];
    core::arch::asm!("sgdt [{}]", in(reg) buf.as_mut_ptr(), options(nostack));
    u64::from_le_bytes([buf[2], buf[3], buf[4], buf[5], buf[6], buf[7], buf[8], buf[9]])
}

/// `va` 在 `pml4_phys` 这个地址空间里的叶级 flags（None = 未映射）。
unsafe fn va_leaf_flags(pml4_phys: u64, va: u64) -> Option<u64> {
    let pml4 = phys_win(pml4_phys) as *const u64;
    let e4 = *pml4.add(idx(va, 4));
    if e4 & PTE_PRESENT == 0 {
        return None;
    }
    let pdpt = phys_win(e4 & ADDR_MASK) as *const u64;
    let e3 = *pdpt.add(idx(va, 3));
    if e3 & PTE_PRESENT == 0 {
        return None;
    }
    if e3 & PTE_HUGE != 0 {
        return Some(e3);
    }
    let pd = phys_win(e3 & ADDR_MASK) as *const u64;
    let e2 = *pd.add(idx(va, 2));
    if e2 & PTE_PRESENT == 0 {
        return None;
    }
    if e2 & PTE_HUGE != 0 {
        return Some(e2);
    }
    let pt = phys_win(e2 & ADDR_MASK) as *const u64;
    let e1 = *pt.add(idx(va, 1));
    if e1 & PTE_PRESENT == 0 {
        return None;
    }
    Some(e1)
}

/// `va` 在 `pml4_phys` 这个地址空间里是否可翻译（只看 PRESENT）。
unsafe fn va_mapped_in(pml4_phys: u64, va: u64) -> bool {
    va_leaf_flags(pml4_phys, va).is_some()
}

/// 读当前 TSS 的 rsp0（TSS64 布局：offset 4 起 8 字节）。
unsafe fn tss_rsp0() -> u64 {
    let sel: u16;
    core::arch::asm!("str {0:x}", out(reg) sel, options(nomem, nostack));
    if sel == 0 {
        return 0;
    }
    let gdt = sgdt_base();
    let idx = (sel >> 3) as u64;
    let desc = (gdt + idx * 8) as *const u64;
    let lo = *desc;
    let hi = *desc.add(1);
    // 64-bit 描述符位域：base15:0=lo[31:16]，base23:16=lo[39:32]，
    // base31:24=lo[63:56]，base63:32=hi[31:0]。
    let base = ((lo >> 16) & 0xFFFF)
        | (((lo >> 32) & 0xFF) << 16)
        | (((lo >> 56) & 0xFF) << 24)
        | ((hi & 0xFFFF_FFFF) << 32);
    let rsp0 = *((base + 4) as *const u64);
    rsp0
}

fn check_kernel_tables_mapped(pd: &UserPageDir) {
    unsafe {
        let idt = sidt_base();
        let gdt = sgdt_base();
        let rsp0 = tss_rsp0();
        let idt_ok = va_mapped_in(pd.phys, idt);
        let gdt_ok = va_mapped_in(pd.phys, gdt);
        // 中断投递要**写** rsp0-8 起的位置：只读/COW 会变成
        // "#PF while delivering" → #DF → triple fault（QEMU 直接 abort）。
        // 所以必须检查"可写"，不能只看 PRESENT。
        let rsp_flags = if rsp0 > 8 {
            va_leaf_flags(pd.phys, rsp0 - 8)
        } else {
            None
        };
        let rsp0_ok = rsp_flags.is_some_and(|f| f & PTE_WRITABLE != 0);
        if idt_ok && gdt_ok && rsp0_ok {
            return;
        }
        static N: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
        if N.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 8 {
            crate::idt::serial_hex_line("[VMM] PD missing kernel page idt_ok=", idt_ok as u64);
            crate::idt::serial_hex_line("[VMM]  gdt_ok=", gdt_ok as u64);
            crate::idt::serial_hex_line("[VMM]  rsp0_ok=", rsp0_ok as u64);
            crate::idt::serial_hex_line("[VMM]  rsp0_flags=", rsp_flags.unwrap_or(0));
            crate::idt::serial_hex_line("[VMM]  idt=", idt);
            crate::idt::serial_hex_line("[VMM]  gdt=", gdt);
            crate::idt::serial_hex_line("[VMM]  rsp0=", rsp0);
            crate::idt::serial_hex_line("[VMM]  pd=", pd.phys);
            crate::idt::serial_hex_line("[VMM]  pid=", crate::sched::current_pid() as u64);
        }
    }
}

pub fn switch_pd(pd: &UserPageDir) {
    if CHECK_IDT_MAPPED && pd.is_valid() {
        check_kernel_tables_mapped(pd);
    }
    unsafe {
        // 关中断原语统一来自 crate::irqsave（2026-10-21 去重）。
        let flags = crate::irqsave::save_cli();
        let cr4: u64;
        core::arch::asm!("mov {}, cr4", out(reg) cr4, options(nostack, nomem, preserves_flags));
        let pcide = cr4 & (1 << 17) != 0;
        let cr3 = if pcide {
            pd.phys | (pd.pcid as u64 & 0xFFF)
        } else {
            pd.phys
        };
        // 运行速度关键：这是**每次系统调用返回**的热路径。
        //
        // 若目标就是当前地址空间，直接返回——不写 CR3。写 CR3 即使带
        // NOFLUSH 也要打断流水/触发模拟器工作；而无条件带刷新的写还会
        // 把用户进程的 TLB 项全部作废，回来每条指令都要重走页表。
        //
        // 与 trap_handler 的配套改动：系统调用期间不再切到内核页表
        // （用户 PD 已映射内核高半区 + MMIO），所以进出内核 CR3 不变，
        // 这里命中 already 直接跳过。
        let cur: u64;
        core::arch::asm!("mov {}, cr3", out(reg) cur, options(nostack, nomem, preserves_flags));
        let already = if pcide {
            (cur & !(1u64 << 63)) == cr3
        } else {
            cur == cr3
        };
        if !already {
            // 真正切换地址空间时必须刷新（PCID 会被复用，留着旧翻译不安全）。
            core::arch::asm!("mov cr3, {0}", in(reg) cr3);
        }
        crate::irqsave::restore(flags);
    }
}

/// 本核全量 TLB 刷新（写 CR3）。SMP shootdown 的本地半部分。
pub fn flush_local_tlb() {
    unsafe { reload_cr3() }
}

pub fn switch_kernel_pd() {
    unsafe {
        let flags = crate::irqsave::save_cli();
        let cr4: u64;
        core::arch::asm!("mov {}, cr4", out(reg) cr4, options(nostack, nomem, preserves_flags));
        let kpml4 = (&raw const KERN_PML4) as u64;
        // Kernel uses PCID 0. With PCIDE set, bit 63=1 (NOFLUSH) avoids
        // invalidating the kernel's own TLB entries when returning from user.
        let cr3 = if cr4 & (1 << 17) != 0 {
            kpml4 | (1u64 << 63) // NOFLUSH | PCID 0
        } else {
            kpml4
        };
        core::arch::asm!("mov cr3, {0}", in(reg) cr3);
        crate::irqsave::restore(flags);
    }
}

/// Initialise the PAT MSR to guarantee PAT entry 1 = Write-Combining.
///
/// Mapping: PA[2:0] = { 0, PCD, PWT } selects PAT entry.
///   PAT0 (PCD=0,PWT=0): WB   (0x06)
///   PAT1 (PCD=0,PWT=1): WC   (0x01) ← use PTE_PWT alone for WC
///   PAT2 (PCD=1,PWT=0): UC-  (0x07)
///   PAT3 (PCD=1,PWT=1): UC   (0x00)
///   PAT4..7 mirror PAT0..3
///   PAT3 (PCD=1,PWT=1): UC   (0x00)
///   PAT4..7 mirror PAT0..3
pub fn init_pat() {
    const IA32_PAT: u32 = 0x277;
    const WB:  u64 = 0x06;
    const WC:  u64 = 0x01;
    const UCM: u64 = 0x07;
    const UC:  u64 = 0x00;
    let pat: u64 = WB | (WC << 8) | (UCM << 16) | (UC << 24)
                 | (WB << 32) | (WC << 40) | (UCM << 48) | (UC << 56);
    unsafe {
        crate::percpu::wrmsr(IA32_PAT, pat);
    }
}

// ——— 恒等映射别名控制（诊断设施，2026-10-30）———
//
// 内核栈经 `phys_win` 的高端别名访问，同一物理页在 <1 GiB 还有一份**恒等
// 映射**（2 MiB 大页）。残余崩溃的写者抓不到（DR 只匹配线性地址），如果是
// 经恒等别名写的，把栈帧那几页恒等映射**摘掉**，写者就会 #PF 停在它的 RIP
// 上。摘除/恢复都发生在栈的分配/回收路径（不在 trap 内），不影响 trap 自身
// 的栈使用。

/// 调试开关：为内核栈帧摘掉恒等别名。
///
/// 打开后，任何经低 1 GiB 恒等映射写栈帧的代码会立刻 #PF，RIP 就是写入者。
/// 这正是 trap frame 被覆盖（`[IRET] BAD cs=内核数据`）时需要的取证：
/// 高端直接映射上的写断点抓不到另一个线性别名的写入。
pub const IDENTITY_GUARD: bool = false;

fn reload_cr3() {
    unsafe {
        let cr3: u64;
        core::arch::asm!("mov {}, cr3", out(reg) cr3, options(nostack));
        core::arch::asm!("mov cr3, {}", in(reg) cr3, options(nostack));
    }
}

/// 把覆盖 `va` 的 2 MiB 大页拆成 4 KiB 页，返回对应 PT 的物理地址。
unsafe fn split_huge_for(va: u64) -> Option<u64> {
    let pml4 = (&raw const KERN_PML4) as *const u64;
    let e4 = core::ptr::read_volatile(pml4.add(idx(va, 4)));
    if e4 & PTE_PRESENT == 0 {
        return None;
    }
    let t3 = table_ptr(e4 & ADDR_MASK);
    let e3 = core::ptr::read_volatile(t3.add(idx(va, 3)));
    if e3 & PTE_PRESENT == 0 || e3 & PTE_HUGE != 0 {
        return None;
    }
    let t2 = table_ptr(e3 & ADDR_MASK);
    let slot2 = idx(va, 2);
    let e2 = core::ptr::read_volatile(t2.add(slot2));
    if e2 & PTE_PRESENT == 0 {
        return None;
    }
    if e2 & PTE_HUGE == 0 {
        return Some(e2 & ADDR_MASK);
    }
    let pt = crate::pmm::alloc_kind(crate::pmm::FrameKind::Table)?;
    let base = e2 & ADDR_MASK;
    let flags = (e2 & 0xFFF & !PTE_HUGE) | PTE_PRESENT | PTE_WRITABLE | PTE_GLOBAL;
    let ptp = table_ptr(pt);
    for i in 0..512usize {
        core::ptr::write_volatile(ptp.add(i), base + (i as u64) * 0x1000 | flags);
    }
    core::ptr::write_volatile(t2.add(slot2), pt | PTE_PRESENT | PTE_WRITABLE);
    Some(pt)
}

/// 摘掉 [phys, phys+len) 的恒等映射（4 KiB 粒度）。
pub fn identity_unmap(phys: u64, len: u64) -> bool {
    if !IDENTITY_GUARD || phys == 0 || len == 0 || phys >= 0x4000_0000 {
        return false;
    }
    unsafe {
        let mut page = phys & !0xFFF;
        let end = (phys + len + 0xFFF) & !0xFFF;
        let mut ok = true;
        while page < end {
            let Some(pt) = split_huge_for(page) else {
                ok = false;
                break;
            };
            let ptp = table_ptr(pt);
            core::ptr::write_volatile(ptp.add(idx(page, 1)), 0u64);
            page += 0x1000;
        }
        reload_cr3();
        ok
    }
}

/// 摘掉 [phys, phys+len) 在**高端直接映射**里的别名（4 KiB 粒度）。
/// 内核栈 guard 帧用这个：栈越界写会在这里 #PF，而不是静默写坏邻帧。
pub fn direct_unmap(phys: u64, len: u64) -> bool {
    if phys == 0 || len == 0 {
        return false;
    }
    unsafe {
        let mut page = phys & !0xFFF;
        let end = (phys + len + 0xFFF) & !0xFFF;
        let mut ok = true;
        while page < end {
            let va = PHYS_MAP_BASE + page;
            let Some(pt) = split_huge_for(va) else {
                ok = false;
                break;
            };
            let ptp = table_ptr(pt);
            core::ptr::write_volatile(ptp.add(idx(va, 1)), 0u64);
            // 直接映射叶项是 **GLOBAL**：写 CR3 不会刷掉它。必须对该 VA
            // 显式 invlpg，否则 guard 仍留在 TLB 里，栈越界照写不误
            // （现场：devmgr RSP 已越过 guard 到 guard 下方 7 KiB，仍未 #PF）。
            core::arch::asm!("invlpg [{0}]", in(reg) va, options(nostack));
            // 栈可能在另一核上使用：登记到全核 invlpg 队列。
            crate::vmm::note_guard_va(va);
            page += 0x1000;
        }
        reload_cr3();
        ok
    }
}

/// 恢复 [phys, phys+len) 的高端直接映射（guard 帧释放前调用）。
pub fn direct_restore(phys: u64, len: u64) {
    if phys == 0 || len == 0 {
        return;
    }
    unsafe {
        let mut page = phys & !0xFFF;
        let end = (phys + len + 0xFFF) & !0xFFF;
        while page < end {
            let va = PHYS_MAP_BASE + page;
            if let Some(pt) = split_huge_for(va) {
                let ptp = table_ptr(pt);
                core::ptr::write_volatile(
                    ptp.add(idx(va, 1)),
                    page | PTE_PRESENT | PTE_WRITABLE | PTE_GLOBAL,
                );
                // 新映射也要 invlpg：旧的非 present TLB 项（或不同 phys）
                // 不清掉会让第一次访问用错翻译。
                core::arch::asm!("invlpg [{0}]", in(reg) va, options(nostack));
                crate::vmm::note_guard_va(va);
            }
            page += 0x1000;
        }
        reload_cr3();
    }
}

/// 恢复 [phys, phys+len) 的恒等映射。
pub fn identity_restore(phys: u64, len: u64) {
    if !IDENTITY_GUARD || phys == 0 || len == 0 || phys >= 0x4000_0000 {
        return;
    }
    unsafe {
        let mut page = phys & !0xFFF;
        let end = (phys + len + 0xFFF) & !0xFFF;
        while page < end {
            let pml4 = (&raw const KERN_PML4) as *const u64;
            let e4 = core::ptr::read_volatile(pml4.add(idx(page, 4)));
            if e4 & PTE_PRESENT != 0 {
                let t3 = table_ptr(e4 & ADDR_MASK);
                let e3 = core::ptr::read_volatile(t3.add(idx(page, 3)));
                if e3 & PTE_PRESENT != 0 && e3 & PTE_HUGE == 0 {
                    let t2 = table_ptr(e3 & ADDR_MASK);
                    let e2 = core::ptr::read_volatile(t2.add(idx(page, 2)));
                    if e2 & PTE_PRESENT != 0 && e2 & PTE_HUGE == 0 {
                        let ptp = table_ptr(e2 & ADDR_MASK);
                        core::ptr::write_volatile(
                            ptp.add(idx(page, 1)),
                            page | PTE_PRESENT | PTE_WRITABLE | PTE_GLOBAL,
                        );
                    }
                }
            }
            page += 0x1000;
        }
        reload_cr3();
    }
}
