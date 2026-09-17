//! User page-directory lifecycle and anonymous mappings.

use super::*;
use crate::pmm::{alloc_frame_below, alloc_user_frame, free_frame};

const PAGE_TABLE_LIMIT: u64 = 0x4000_0000;

pub fn create_user_pd() -> Option<UserPageDir> {
    let pml4_phys = alloc_frame_below(PAGE_TABLE_LIMIT)?;
    let created = unsafe {
        under_kern_pd(|| {
            let pml4 = phys_win(pml4_phys) as *mut u64;
            for i in 0..512 {
                *pml4.add(i) = 0;
            }
            let pdpt_phys = match alloc_frame_below(PAGE_TABLE_LIMIT) {
                Some(frame) => frame,
                None => return None,
            };
            let pd_phys = match alloc_frame_below(PAGE_TABLE_LIMIT) {
                Some(frame) => frame,
                None => {
                    free_frame(pdpt_phys);
                    return None;
                }
            };
            let pdpt = phys_win(pdpt_phys) as *mut u64;
            for i in 0..512 {
                *pdpt.add(i) = 0;
            }
            let pd = phys_win(pd_phys) as *mut u64;
            let kpd = (&raw const KERN_PD) as *const u64;
            for i in 0..512 {
                *pd.add(i) = *kpd.add(i) & !PTE_USER;
            }
            *pdpt.add(0) = pd_phys as u64 | PTE_USER | PTE_WRITABLE | PTE_PRESENT;
            // P6: 鍏变韩鍐呮牳 3-4GiB MMIO 鍖猴紙LAPIC 0xFEE0_0000 浣嶄簬 PML4[0]鈫?            // PDPT[3]鈫扢MIO_PD[0x1F7]锛夈€傛潯鐩繚鎸?supervisor锛氬唴鏍革紙CPL0锛?            // 鍙闂紝鐢ㄦ埛鎬佽闂?鈫?#PF锛屾潨缁濈鏀广€?
*pdpt.add(3) = (&raw const MMIO_PD) as u64 | PTE_WRITABLE | PTE_PRESENT;
            *pml4.add(0) = pdpt_phys as u64 | PTE_USER | PTE_WRITABLE | PTE_PRESENT;
            *pml4.add(256) = *((&raw const KERN_PML4.0) as *const u64).add(256) & !PTE_USER;
            Some((pdpt_phys, pd_phys))
        })
    };
    match created {
        Some(_) => Some(UserPageDir { phys: pml4_phys, pcid: super::alloc_pcid() }),
        None => {
            free_frame(pml4_phys);
            None
        }
    }
}

/// Return the child table for `index` in a level-`parent_level` table.
///
/// A huge entry has different meaning at each level: a PDPTE maps 1 GiB and
/// must expand into 512 2 MiB PDEs, while a PDE maps 2 MiB and must expand
/// into 512 4 KiB PTEs. Keeping the level explicit prevents accidentally
/// treating a 1 GiB entry as a PTE table.
unsafe fn ensure_table(table_phys: u64, index: usize, parent_level: u32) -> Option<u64> {
    let entry = *(phys_win(table_phys) as *const u64).add(index);
    if entry & PTE_PRESENT != 0 && entry & PTE_HUGE == 0 {
        return Some(entry & ADDR_MASK);
    }
    if entry & PTE_PRESENT != 0 && (parent_level != 3 && parent_level != 2) {
        return None;
    }
    let child = alloc_frame_below(PAGE_TABLE_LIMIT)?;
    let child_table = phys_win(child) as *mut u64;
    if entry & PTE_PRESENT != 0 && entry & PTE_HUGE != 0 {
        let base = entry & ADDR_MASK;
        let (step, child_huge) = if parent_level == 3 {
            (2 * 1024 * 1024, PTE_HUGE)
        } else {
            (PAGE_SIZE as u64, 0)
        };
        // Preserve only flags meaningful on the child entries. The address
        // and HUGE bit belong to the new entry itself.
        let flags = entry & (PTE_WRITABLE | PTE_PWT | PTE_PCD | PTE_NX);
        for page in 0..512 {
            *child_table.add(page) = (base + page as u64 * step)
                | flags | PTE_USER | PTE_KSHARED | PTE_PRESENT | child_huge;
        }
    } else {
        for page in 0..512 {
            *child_table.add(page) = 0;
        }
    }
    *(phys_win(table_phys) as *mut u64).add(index) = child | PTE_USER | PTE_WRITABLE | PTE_PRESENT;
    Some(child)
}

pub fn map_user_pages(pd: &UserPageDir, virt_base: u64, num_pages: usize) -> bool {
    if !pd.is_valid() {
        crate::idt::serial_line("[VMM] user map invalid page directory");
        return false;
    }
    if num_pages == 0 {
        crate::idt::serial_line("[VMM] user map zero pages");
        return false;
    }
    if virt_base % PAGE_SIZE as u64 != 0 {
        crate::idt::serial_line("[VMM] user map unaligned base");
        return false;
    }
    let span = match (num_pages as u64).checked_mul(PAGE_SIZE as u64) {
        Some(v) => v,
        None => {
            crate::idt::serial_line("[VMM] user map span overflow");
            return false;
        }
    };
    let end = match virt_base.checked_add(span) {
        Some(v) => v,
        None => {
            crate::idt::serial_line("[VMM] user map end overflow");
            return false;
        }
    };
    if virt_base < USER_BASE || end > USER_MAX {
        crate::idt::serial_line("[VMM] user map outside user range");
        return false;
    }
    if !unsafe { under_kern_pd(|| range_is_free(pd, virt_base, num_pages)) } {
        crate::idt::serial_line("[VMM] user map occupied range");
        return false;
    }

    let mut mapped = 0;
    for page in 0..num_pages {
        let virt = virt_base + page as u64 * PAGE_SIZE as u64;
        let frame = match alloc_user_frame() {
            Some(frame) => frame,
            None => {
                crate::idt::serial_line("[VMM] user map out of frames");
                return false;
            }
        };
        crate::pmm::inc_refcount(frame);
        let mapped_page = unsafe {
            under_kern_pd(|| {
                let destination = phys_win(frame) as *mut u64;
                for word in 0..PAGE_SIZE / 8 {
                    *destination.add(word) = 0;
                }
                let pml4 = pd.phys;
                let pdpt = match ensure_table(pml4, idx(virt, 4), 4) {
                    Some(table) => table,
                    None => return false,
                };
                let pdt = match ensure_table(pdpt, idx(virt, 3), 3) {
                    Some(table) => table,
                    None => return false,
                };
                let pt = match ensure_table(pdt, idx(virt, 2), 2) {
                    Some(table) => table,
                    None => return false,
                };
                *(pt as *mut u64).add(idx(virt, 1)) = frame | PTE_USER | PTE_WRITABLE | PTE_PRESENT;
                true
            })
        };
        if !mapped_page {
            crate::idt::serial_line("[VMM] user map page-table install failed");
            if crate::pmm::dec_refcount(frame) == 0 {
                free_frame(frame);
            }
            if mapped != 0 {
                unmap_user_pages(pd, virt_base, mapped);
            }
            return false;
        }
        mapped += 1;
        unsafe {
            core::arch::asm!("invlpg [{0}]", in(reg) virt, options(nostack));
        }
    }
    true
}

pub fn map_user_range_reserve(pd: &UserPageDir, virt_base: u64, num_pages: usize) -> bool {
/// 淇濈暀寮忓尶鍚嶆槧灏勶紙demand paging锛夛細鍙缓 pml4/pdpt/pd 鐩綍灞傦紝鍙堕〉琛?/// 涓庣墿鐞嗗抚寤惰繜鍒伴娆¤闂紙缂洪〉锛夋椂鍒嗛厤銆傚ぇ鑼冨洿 mmap 涓嶅啀绔嬪嵆娑堣€?/// 鐗╃悊甯т笌鍙堕〉琛ㄢ€斺€? GiB 鏄犲皠浠庣害 1 GiB 鐗╃悊闄嶅埌绾?2 MiB 鐩綍琛ㄣ€?
    if !pd.is_valid() {
        return false;
    }
    if num_pages == 0 || virt_base % PAGE_SIZE as u64 != 0 {
        return false;
    }
    let span = match (num_pages as u64).checked_mul(PAGE_SIZE as u64) {
        Some(v) => v,
        None => return false,
    };
    let end = match virt_base.checked_add(span) {
        Some(v) => v,
        None => return false,
    };
    if virt_base < USER_BASE || end > USER_MAX {
        return false;
    }
    unsafe {
        under_kern_pd(|| {
            let mut page = 0usize;
            // 閫?2 MiB 娈电‘淇?pml4/pdpt/pd 瀛樺湪锛堝箓绛夛級锛汸T 琛ㄤ笌鍙跺抚缂洪〉鏃跺缓銆?
            while page < num_pages {
                let virt = virt_base + page as u64 * PAGE_SIZE as u64;
                let pml4 = pd.phys;
                let pdpt = match ensure_table(pml4, idx(virt, 4), 4) {
                    Some(t) => t,
                    None => return false,
                };
                if ensure_table(pdpt, idx(virt, 3), 3).is_none() {
                    return false;
                }
                // 璺宠繃鏁翠釜 2 MiB 娈碉紙鐩綍宸插缓锛屾棤闇€閫愰〉锛夈€?
page += 512 - idx(virt, 1);
            }
            true
        });
    }
    true
}

/// 缺页惰性分配（用户态 #PF 与内核 copy 兜底共用）：`virt` 落在 VMA
/// 区间内时分配匿名帧并填入页表。`want_write` 要求 VMA 可写；页表缺失
/// 的目录层用 ensure_table 现建。成功返回 true（指令重试即可）。
pub fn lazy_alloc_user_page(
    pd: &UserPageDir,
    vmas: &[Vma],
    virt: u64,
    want_write: bool,
) -> bool {
    if !pd.is_valid() || virt < USER_BASE || virt >= USER_MAX {
        return false;
    }
    let vma = match vma_find(vmas, virt) {
        Some(v) => v,
        None => return false,
    };
    if want_write && !vma.writable() {
        return false;
    }
    // 鍖垮悕 MAP_SHARED锛氫紭鍏堣В鏋愬凡鐧昏鐨勫叡浜抚锛堣法 fork 鍏变韩锛岃 vmm.rs
    let frame = if vma.shared && vma.shm != 0 {
    // 鍖垮悕鍏变韩鐧昏琛級锛涙湭鍛戒腑鍒欏垎閰嶆柊甯у苟鐧昏銆傞潪鍏变韩鏄犲皠鐩存帴鍒嗛厤銆?
        let page_idx = (virt - vma.base) / PAGE_SIZE as u64;
        match super::anon_shm_frame_lookup(vma.shm, page_idx) {
            Some(shared_frame) => {
                crate::pmm::inc_refcount(shared_frame);
                shared_frame
            }
            None => {
                let fresh = match alloc_user_frame() {
                    Some(f) => f,
                    None => return false,
                };
                // 鍖垮悕鏂板抚蹇呴』娓呴浂锛歅MM 澶嶇敤甯ф畫鐣欐棫杩涚▼鏁版嵁锛堝惈琚崲鍑洪〉
                unsafe {
                // 鐨?pattern锛夛紝涓嶆竻闆朵細閫犳垚鏁版嵁/浠ｇ爜鍐呭閿欎贡涓庝俊鎭硠婕忋€?
                    let dst = phys_win(fresh) as *mut u64;
                    for word in 0..PAGE_SIZE / 8 {
                        *dst.add(word) = 0;
                    }
                }
                let _ = super::anon_shm_frame_insert(vma.shm, page_idx, fresh);
                // 鐧昏琛ㄦ弧鏃朵笉瑙嗕负澶辫触锛氶€€鍖栦负鏈繘绋嬬鏈夊抚锛堢綍瑙侊紝瑙?                // vmm.rs 鍖垮悕鍏变韩鐧昏琛ㄦ敞閲婏級銆?
                crate::pmm::inc_refcount(fresh);
                fresh
            }
        }
    } else {
        let fresh = match alloc_user_frame() {
            Some(f) => f,
            None => return false,
        };
        unsafe {
        // 鍖垮悕鏂板抚娓呴浂锛堝悓涓婏細PMM 澶嶇敤甯у惈鏃у唴瀹癸級銆?
            let dst = phys_win(fresh) as *mut u64;
            for word in 0..PAGE_SIZE / 8 {
                *dst.add(word) = 0;
            }
        }
        crate::pmm::inc_refcount(fresh);
        fresh
    };
    let ok = unsafe {
        under_kern_pd(|| {
            let pml4 = pd.phys;
            let pdpt = match ensure_table(pml4, idx(virt, 4), 4) {
                Some(t) => t,
                None => return false,
            };
            let pdt = match ensure_table(pdpt, idx(virt, 3), 3) {
                Some(t) => t,
                None => return false,
            };
            let pt = match ensure_table(pdt, idx(virt, 2), 2) {
                Some(t) => t,
                None => return false,
            };
            let pte = (pt as *mut u64).add(idx(virt, 1));
            if *pte & super::PTE_SWAPPED != 0 {
                // 鎹㈠叆澶辫触鍚?fallthrough 鍒拌繖閲岋細椤典粛鏄?SWAPPED锛岀粷涓嶈兘娓呴浂瑕嗙洊
                let e = *pte;
                // 锛堜細涓?GOT/杩斿洖鍦板潃 鈫?鎵ц娴佽烦 0锛夈€傜洿鎺ヨ蛋鎹㈠叆鎭㈠銆?
                let (writable, exec) = (vma.writable(), vma.prot & VMA_EXEC != 0);
                if crate::pmm::dec_refcount(frame) == 0 {
                    unsafe { free_frame(frame) };
                }
                return super::swap_in(pd, virt, e, writable, exec);
            }
            if *pte & PTE_PRESENT != 0 {
                if crate::pmm::dec_refcount(frame) == 0 {
                // 绔炴€侊細鍙︿竴涓矾寰勫凡濉抚鈥斺€旈噴鏀炬湰甯э紝澶嶇敤鐜版垚鐨勩€?
                    unsafe { free_frame(frame) };
                }
                return true;
            }
            let mut flags = PTE_USER | PTE_PRESENT;
            if vma.writable() {
                flags |= PTE_WRITABLE;
            }
            if vma.shared {
                // MAP_SHARED 鍖垮悕椤碉細PTE_SHM 鏍囪浣?fork 鏃跺彾甯т繚鎸佸叡浜?                // 锛坈lone_subtree 瀵?PTE_SHM 涓嶇疆 COW 涓?inc_refcount锛夛紝
                // 鍐欑洿杈惧叡浜抚锛岀埗瀛愯繘绋嬪郊姝ゅ彲瑙併€?
flags |= PTE_SHM;
            }
            if vma.prot & VMA_EXEC == 0 {
                flags |= PTE_NX;
            }
            *pte = frame | flags;
            true
        })
    };
    if !ok {
        if crate::pmm::dec_refcount(frame) == 0 {
            unsafe { free_frame(frame) };
        }
        return false;
    }
    unsafe {
        core::arch::asm!("invlpg [{0}]", in(reg) virt, options(nostack));
    }
    true
}

/// Map an existing physical frame into a previously unmapped user page.
/// The caller owns one reference to `frame`; this mapping takes an additional
/// reference which is released by `unmap_user_pages` or address-space teardown.
pub fn map_user_frame(pd: &UserPageDir, virt: u64, frame: u64, executable: bool) -> bool {
    if !pd.is_valid()
        || virt % PAGE_SIZE as u64 != 0
        || virt < USER_BASE
        || virt >= USER_MAX
        || frame & (PAGE_SIZE as u64 - 1) != 0
    {
        return false;
    }
    let installed = unsafe {
        under_kern_pd(|| {
            if !range_is_free(pd, virt, 1) {
                return false;
            }
            let pdpt = match ensure_table(pd.phys, idx(virt, 4), 4) {
                Some(table) => table,
                None => return false,
            };
            let pdt = match ensure_table(pdpt, idx(virt, 3), 3) {
                Some(table) => table,
                None => return false,
            };
            let pt = match ensure_table(pdt, idx(virt, 2), 2) {
                Some(table) => table,
                None => return false,
            };
            // Shared-memory mappings are writable by design; otherwise the
            // first user store is misclassified as a COW fault.
            let mut flags = PTE_USER | PTE_PRESENT | PTE_WRITABLE | PTE_SHM;
            if !executable {
                flags |= PTE_NX;
            }
            *(pt as *mut u64).add(idx(virt, 1)) = frame | flags;
            crate::pmm::inc_refcount(frame);
            true
        })
    };
    if installed {
        true
    } else {
        false
    }
}

/// Map an existing 2-MiB-aligned physical extent as a writable shared user
/// huge page. The mapping takes one PMM reference per 4-KiB constituent frame.
pub fn map_user_huge_frame(pd: &UserPageDir, virt: u64, frame: u64) -> bool {
    const HUGE: u64 = 2 * 1024 * 1024;
    if !pd.is_valid() || virt % HUGE != 0 || frame % HUGE != 0 || virt < USER_BASE || virt + HUGE > USER_MAX { return false; }
    let installed = unsafe { under_kern_pd(|| {
        if !range_is_free(pd, virt, 512) { return false; }
        let pdpt = match ensure_table(pd.phys, idx(virt, 4), 4) { Some(table) => table, None => return false };
        let pdt = match ensure_table(pdpt, idx(virt, 3), 3) { Some(table) => table, None => return false };
        let pde = (pdt as *mut u64).add(idx(virt, 2));
        if *pde & PTE_PRESENT != 0 { return false; }
        *pde = frame | PTE_USER | PTE_WRITABLE | PTE_SHM | PTE_HUGE | PTE_PRESENT | PTE_NX;
        for page in 0..512 { crate::pmm::inc_refcount(frame + page * PAGE_SIZE as u64); }
        true
    }) };
    if installed { unsafe { core::arch::asm!("invlpg [{0}]", in(reg) virt, options(nostack)); } }
    installed
}

/// Atomically replace a user leaf mapping with an existing physical frame.
/// This is used by the ELF page cache after a private loader page has been
/// populated.  It must not be expressed as unmap followed by map: the old
/// mapping may sit below an inherited huge PDE, and a transient hole makes
/// the replacement depend on inconsistent range classification.
pub fn replace_user_frame(pd: &UserPageDir, virt: u64, frame: u64, executable: bool) -> bool {
    if !pd.is_valid()
        || virt % PAGE_SIZE as u64 != 0
        || virt < USER_BASE
        || virt >= USER_MAX
        || frame & (PAGE_SIZE as u64 - 1) != 0
    {
        return false;
    }
    let replaced = unsafe {
        under_kern_pd(|| {
            let pdpt = ensure_table(pd.phys, idx(virt, 4), 4)?;
            let pdt = ensure_table(pdpt, idx(virt, 3), 3)?;
            let pt = ensure_table(pdt, idx(virt, 2), 2)?;
            let pte_ref = (pt as *mut u64).add(idx(virt, 1));
            let previous = *pte_ref;
            if previous & PTE_PRESENT == 0 || previous & PTE_KSHARED != 0 {
                return None;
            }
            let mut flags = PTE_USER | PTE_PRESENT;
            if !executable {
                flags |= PTE_NX;
            }
            *pte_ref = frame | flags;
            crate::pmm::inc_refcount(frame);
            Some(previous & ADDR_MASK)
        })
    };
    let Some(previous) = replaced else {
        return false;
    };
    if crate::pmm::dec_refcount(previous) == 0 {
        free_frame(previous);
    }
    unsafe {
        core::arch::asm!("invlpg [{0}]", in(reg) virt, options(nostack));
    }
    true
}

/// Find the first page-aligned unmapped range in a user address space.
///
/// Callers keep ownership by mapping the returned range before releasing the
/// process-table lock. `hint` is only a placement preference, never an ABI.
pub fn find_free_user_range(
    pd: &UserPageDir,
    hint: u64,
    num_pages: usize,
    limit: u64,
) -> Option<u64> {
    if !pd.is_valid() || num_pages == 0 || limit > USER_MAX {
        return None;
    }
    let bytes = (num_pages as u64).checked_mul(PAGE_SIZE as u64)?;
    let mut page = hint.max(USER_BASE);
    page = (page + PAGE_SIZE as u64 - 1) & !(PAGE_SIZE as u64 - 1);
    while page.checked_add(bytes)? <= limit {
        let mut offset = 0usize;
        while offset < num_pages
            && !is_user_page_mapped(pd, page + offset as u64 * PAGE_SIZE as u64)
        {
            offset += 1;
        }
        if offset == num_pages {
            return Some(page);
        }
        page = page.checked_add((offset as u64 + 1) * PAGE_SIZE as u64)?;
    }
    None
}

/// Choose a randomized page-aligned free range. The seed generation is kept
/// inside the kernel so all user mappings share one replaceable entropy path.
pub fn find_random_free_user_range(
    pd: &UserPageDir,
    lower: u64,
    num_pages: usize,
    limit: u64,
) -> Option<u64> {
    if !pd.is_valid() || num_pages == 0 || lower < USER_BASE || limit > USER_MAX {
        return None;
    }
    let bytes = (num_pages as u64).checked_mul(PAGE_SIZE as u64)?;
    let floor = (lower + PAGE_SIZE as u64 - 1) & !(PAGE_SIZE as u64 - 1);
    let ceiling = limit.checked_sub(bytes)?;
    if ceiling < floor {
        return None;
    }
    let slots = ((ceiling - floor) / PAGE_SIZE as u64).checked_add(1)?;
    let seed = crate::entropy::next_u64()?;
    let hint = floor.checked_add((seed % slots) * PAGE_SIZE as u64)?;
    find_free_user_range(pd, hint, num_pages, limit)
        .or_else(|| find_free_user_range(pd, floor, num_pages, hint))
}

unsafe fn range_is_free(pd: &UserPageDir, virt_base: u64, num_pages: usize) -> bool {
    for page in 0..num_pages {
        let virt = virt_base + page as u64 * PAGE_SIZE as u64;
        let e4 = *(phys_win(pd.phys) as *const u64).add(idx(virt, 4));
        if e4 & PTE_PRESENT == 0 {
            continue;
        }
        let e3 = *(phys_win(e4 & ADDR_MASK) as *const u64).add(idx(virt, 3));
        if e3 & PTE_PRESENT == 0 || e3 & PTE_HUGE != 0 {
            continue;
        }
        let e2 = *(phys_win(e3 & ADDR_MASK) as *const u64).add(idx(virt, 2));
        if e2 & PTE_PRESENT == 0 || e2 & PTE_HUGE != 0 {
            continue;
        }
        let pte = *(phys_win(e2 & ADDR_MASK) as *const u64).add(idx(virt, 1));
        // KSHARED pages are still occupied virtual addresses. Treating them
        // as free lets anonymous mmap overlap live loader buffers and causes
        // later user copies to fault on an apparently unrelated address.
        if pte & PTE_PRESENT != 0 {
            return false;
        }
    }
    true
}

pub fn unmap_user_pages(pd: &UserPageDir, virt_base: u64, num_pages: usize) {
    unsafe {
        under_kern_pd(|| {
            for page in 0..num_pages {
                let virt = virt_base + page as u64 * PAGE_SIZE as u64;
                let e4 = *(phys_win(pd.phys) as *mut u64).add(idx(virt, 4));
                if e4 & PTE_PRESENT == 0 {
                    continue;
                }
                let e3 = *(phys_win(e4 & ADDR_MASK) as *mut u64).add(idx(virt, 3));
                if e3 & PTE_PRESENT == 0 || e3 & PTE_HUGE != 0 {
                    continue;
                }
                let e2 = *(phys_win(e3 & ADDR_MASK) as *mut u64).add(idx(virt, 2));
                if e2 & PTE_PRESENT == 0 {
                    continue;
                }
                if e2 & PTE_HUGE != 0 {
                    // Low identity huge PDEs are inherited kernel mappings.
                    // Only huge shared-memory leaves own PMM references.
                    if e2 & PTE_SHM == 0 { continue; }
                    // Huge mappings are only removed as whole 2-MiB ranges.
                    if virt & (2 * 1024 * 1024 - 1) != 0 { continue; }
                    * (phys_win(e3 & ADDR_MASK) as *mut u64).add(idx(virt, 2)) = 0;
                    let frame = e2 & ADDR_MASK;
                    for part in 0..512 {
                        let phys = frame + part * PAGE_SIZE as u64;
                        if crate::pmm::dec_refcount(phys) == 0 { free_frame(phys); }
                    }
                    continue;
                }
                let pte_ref = (phys_win(e2 & ADDR_MASK) as *mut u64).add(idx(virt, 1));
                let pte = *pte_ref;
                if pte & PTE_PRESENT == 0 {
                    continue;
                }
                *pte_ref = 0;
                let frame = pte & ADDR_MASK;
                if crate::pmm::dec_refcount(frame) == 0 {
                    free_frame(frame);
                }
            }
        });
        for page in 0..num_pages {
            let virt = virt_base + page as u64 * PAGE_SIZE as u64;
            core::arch::asm!("invlpg [{0}]", in(reg) virt, options(nostack));
        }
    }
}

/// Apply the final leaf-page permissions after an ELF image has been
/// relocated. Read access is implicit on x86_64; this controls write and NX.
pub fn protect_user_pages(
    pd: &UserPageDir,
    virt_base: u64,
    num_pages: usize,
    writable: bool,
    executable: bool,
) -> bool {
    if !pd.is_valid() || num_pages == 0 || virt_base % PAGE_SIZE as u64 != 0 {
        return false;
    }
    let span = match (num_pages as u64).checked_mul(PAGE_SIZE as u64) {
        Some(v) => v,
        None => return false,
    };
    let end = match virt_base.checked_add(span) {
        Some(v) => v,
        None => return false,
    };
    if virt_base < USER_BASE || end > USER_MAX {
        return false;
    }
    // A writable COW mapping must first become private. Re-enabling PTE_W on
    // the shared frame would let one process mutate its sibling's memory.
    // Non-COW pages need no pre-condition: mprotect itself controls the
    // permission bits (including read-only -> writable transitions). Pages
    // with no leaf PTE yet (demand-paging reserve) are skipped: their
    // permissions are decided by the VMA at fault time.
    if writable {
        for page in 0..num_pages {
            let virt = virt_base + page as u64 * PAGE_SIZE as u64;
            let pte = unsafe { under_kern_pd(|| leaf_pte_ptr(pd.phys, virt).map(|p| *p)) };
            match pte {
                Some(e) if e & PTE_PRESENT != 0 && e & PTE_USER != 0 => {
                    if e & PTE_COW != 0 && cow_fault(pd, virt) != CowResult::Resolved {
                        return false;
                    }
                }
                _ => {}
            }
        }
    }
    unsafe {
        under_kern_pd(|| {
            for page in 0..num_pages {
                let virt = virt_base + page as u64 * PAGE_SIZE as u64;
                let e4 = *(phys_win(pd.phys) as *const u64).add(idx(virt, 4));
                if e4 & PTE_PRESENT == 0 {
                    continue;
                }
                let e3 = *(phys_win(e4 & ADDR_MASK) as *const u64).add(idx(virt, 3));
                if e3 & PTE_PRESENT == 0 || e3 & PTE_HUGE != 0 {
                    return false;
                }
                let e2 = *(phys_win(e3 & ADDR_MASK) as *const u64).add(idx(virt, 2));
                if e2 & PTE_PRESENT == 0 {
                    continue; // demand-paging reserve: no PT yet, VMA governs
                }
                if e2 & PTE_HUGE != 0 {
                    return false;
                }
                let pte_ref = (phys_win(e2 & ADDR_MASK) as *mut u64).add(idx(virt, 1));
                let pte = *pte_ref;
                if pte & PTE_PRESENT == 0 {
                    continue; // demand-paging reserve: VMA governs fault-time perms
                }
                if pte & PTE_KSHARED != 0 {
                    return false;
                }
                let mut flags = pte;
                if writable {
                    flags |= PTE_WRITABLE;
                } else {
                    flags &= !PTE_WRITABLE;
                }
                if executable {
                    flags &= !PTE_NX;
                } else {
                    flags |= PTE_NX;
                }
                *pte_ref = flags;
            }
            true
        })
    }
    .then(|| {
        for page in 0..num_pages {
            let virt = virt_base + page as u64 * PAGE_SIZE as u64;
            unsafe {
                core::arch::asm!("invlpg [{0}]", in(reg) virt, options(nostack));
            }
        }
    })
    .is_some()
}

unsafe fn free_subtree(table_phys: u64, level: u32) {
    let table = phys_win(table_phys) as *const u64;
    for index in 0..512 {
        if level == 4 && index == 256 {
            continue;
        }
        let entry = *table.add(index);
        if entry & PTE_PRESENT == 0 {
        // SWAPPED 椤碉紙鍘嬬缉姹犻┗鐣欙級: 褰掕繕妲戒笌鍘嬬缉鏁版嵁甯э紝椤佃〃鍗冲皢鏁翠綋閲婃斁銆?
            if entry & PTE_SWAPPED != 0 {
                let slot = ((entry >> 12) & 0xFFFF_FFFF) as u32;
                crate::vmm::drop_slot(slot);
            }
            continue;
        }
        if entry & PTE_KSHARED != 0 {
            continue;
        }
        if entry & PTE_HUGE != 0 {
            // User page directories inherit kernel identity huge mappings.
            // They have no PTE_SHM marker and must never be returned to PMM.
            if level == 2 && entry & PTE_SHM != 0 {
                let base = entry & ADDR_MASK;
                for page in 0..512 {
                    let frame = base + page * PAGE_SIZE as u64;
                    if crate::pmm::dec_refcount(frame) == 0 { free_frame(frame); }
                }
            }
            continue;
        }
        let child = entry & ADDR_MASK;
        if level == 1 {
            if crate::pmm::dec_refcount(child) == 0 {
                free_frame(child);
            }
        } else {
            free_subtree(child, level - 1);
            free_frame(child);
            crate::pmm::count_table_page(-1);
        }
    }
}

pub fn free_user_pd(pd: &UserPageDir) {
    if !pd.is_valid() {
        return;
    }
    unsafe {
        under_kern_pd(|| free_subtree(pd.phys, 4));
    }
    free_frame(pd.phys);
    crate::pmm::count_table_page(-1);
}
