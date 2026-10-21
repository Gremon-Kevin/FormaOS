//! Kernel-owned page-table construction and CR3 switching.

use super::*;
use crate::println;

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
    println!(
        "[VMM] 4-level paging active (identity 0-1 GiB, sparse physical map @ {:#x})",
        PHYS_MAP_BASE
    );
}

unsafe fn table_ptr(phys: u64) -> *mut u64 {
    assert!(phys < 0x4000_0000, "page-table page outside bootstrap map");
    phys as *mut u64
}

unsafe fn ensure_child(parent_phys: u64, index: usize) -> u64 {
    let parent = table_ptr(parent_phys);
    let entry = *parent.add(index);
    if entry & PTE_PRESENT != 0 {
        return entry & ADDR_MASK;
    }
    // Page-table metadata is kept in the permanently identity-mapped low
    // region. This is an implementation detail, not a limit on RAM: mapped
    // leaf pages may reside at any physical address reported by the handoff.
    // 表页走 alloc_table_frame(终身持 refs=1,见 pmm.rs):防错配 free_frame
    // 静默偷走活的高端映射页表页。
    let child = crate::pmm::alloc_table_frame()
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
            crate::idt::serial_hex_line("[VMM] ensure_phys_mapping overflow phys=", phys);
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
                    // (或漏登记的 RAM)——取证而非 panic,保持可用性。
                    // 逐页打印曾在 8MB GOP 帧缓冲上映射时刷出 2042 行串口噪音:
                    // 按 2MiB 区域去重,每区域只记首址,多设备各占一条,
                    // "VGA LFB 在 0xC00000000"一类的取证价值不丢。
                    static LAST_LATE_REGION: core::sync::atomic::AtomicU64 =
                        core::sync::atomic::AtomicU64::new(u64::MAX);
                    let region = page >> 21;
                    let prev =
                        LAST_LATE_REGION.swap(region, core::sync::atomic::Ordering::AcqRel);
                    if prev != region {
                        crate::idt::serial_hex_line("[VMM] late phys mapping phys=", phys);
                    }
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
                crate::idt::serial_hex_line("[VMM] map_phys_pages overflow page=", page);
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

pub fn switch_pd(pd: &UserPageDir) {
    unsafe {
        // 关中断原语统一来自 crate::irqsave（2026-10-21 去重）。
        let flags = crate::irqsave::save_cli();
        // CR3 with PCID: bits [11:0] = PCID, bit 63 = 0 (flush TLB for this PCID).
        // When PCIDE=0 the low 12 bits of CR3 must be 0, so check first.
        let cr4: u64;
        core::arch::asm!("mov {}, cr4", out(reg) cr4, options(nostack, nomem, preserves_flags));
        let cr3 = if cr4 & (1 << 17) != 0 {
            pd.phys | (pd.pcid as u64 & 0xFFF)
        } else {
            pd.phys
        };
        core::arch::asm!("mov cr3, {0}", in(reg) cr3);
        crate::irqsave::restore(flags);
    }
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
