//! User-address translation and kernel-to-user copying.

use super::*;

pub fn translate(pd: &UserPageDir, virt: u64) -> Option<crate::pmm::PhysAddr> {
    // 只经 phys_win 高端别名访问页表(PML4[256] 在任意 CR3 下共享)。
    // 此前每页都包 under_kern_pd(两次 CR3 写 + 全 TLB 失效),ELF 装载
    // 1.4MB 段 = ~350 页,TCG 下累计 ~10s——exec 慢的根因。
    let pml4 = phys_win(pd.phys) as *const u64;
    let e4 = unsafe { *pml4.add(idx(virt, 4)) };
    if e4 & PTE_PRESENT == 0 {
        return None;
    }
    let pdpt = phys_win(e4 & ADDR_MASK) as *const u64;
    let e3 = unsafe { *pdpt.add(idx(virt, 3)) };
    if e3 & PTE_PRESENT == 0 {
        return None;
    }
    if e3 & PTE_HUGE != 0 {
        return Some(((e3 & ADDR_MASK) & !0x3FFF_FFFF) | (virt & 0x3FFF_FFFF));
    }
    let pd2 = phys_win(e3 & ADDR_MASK) as *const u64;
    let e2 = unsafe { *pd2.add(idx(virt, 2)) };
    if e2 & PTE_PRESENT == 0 {
        return None;
    }
    if e2 & PTE_HUGE != 0 {
        return Some(((e2 & ADDR_MASK) & !0x1F_FFFF) | (virt & 0x1F_FFFF));
    }
    let pt = phys_win(e2 & ADDR_MASK) as *const u64;
    let e1 = unsafe { *pt.add(idx(virt, 1)) };
    if e1 & PTE_PRESENT == 0 {
        return None;
    }
    Some((e1 & ADDR_MASK) | (virt & 0xFFF))
}

pub fn is_user_page_mapped(pd: &UserPageDir, virt: u64) -> bool {
    let pml4 = phys_win(pd.phys) as *const u64;
    let e4 = unsafe { *pml4.add(idx(virt, 4)) };
    if e4 & PTE_PRESENT == 0 || e4 & PTE_USER == 0 {
        return false;
    }
    let pdpt = phys_win(e4 & ADDR_MASK) as *const u64;
    let e3 = unsafe { *pdpt.add(idx(virt, 3)) };
    if e3 & PTE_PRESENT == 0 || e3 & PTE_USER == 0 {
        return false;
    }
    // 1 GiB 大页是**已映射**的用户页。此前返回 false 会让调用方(需求
    // 分页/ELF 装载/地址分配)把活映射当成空洞,在上面覆盖安装普通页。
    if e3 & PTE_HUGE != 0 {
        return true;
    }
    let pdt = phys_win(e3 & ADDR_MASK) as *const u64;
    let e2 = unsafe { *pdt.add(idx(virt, 2)) };
    if e2 & PTE_PRESENT == 0 || e2 & PTE_USER == 0 {
        return false;
    }
    // 2 MiB 大页同理(窗口/控制台共享缓冲走 map_user_huge_frame)。
    if e2 & PTE_HUGE != 0 {
        return true;
    }
    let pt = phys_win(e2 & ADDR_MASK) as *const u64;
    let e1 = unsafe { *pt.add(idx(virt, 1)) };
    // PTE_KSHARED denotes an identity-mapped kernel page produced
    // while splitting a legacy huge mapping. It is not an ELF page
    // and must be replaced by map_user_pages, even if the hierarchy
    // is user-accessible.
    e1 & (PTE_PRESENT | PTE_USER) == (PTE_PRESENT | PTE_USER) && e1 & PTE_KSHARED == 0
}

/// Return the four paging-structure entries covering `virt`.
///
/// This is intentionally read-only and is used by the serial page-fault
/// diagnostic while the kernel page table is active. A zero in a later slot
/// means that the preceding level was absent or a huge-page leaf.
pub fn user_page_entries(pd: &UserPageDir, virt: u64) -> [u64; 4] {
    unsafe {
        under_kern_pd(|| {
            let mut entries = [0u64; 4];
            if !pd.is_valid() {
                return entries;
            }
            let pml4 = phys_win(pd.phys) as *const u64;
            entries[0] = *pml4.add(idx(virt, 4));
            if entries[0] & PTE_PRESENT == 0 {
                return entries;
            }
            let pdpt = phys_win(entries[0] & ADDR_MASK) as *const u64;
            entries[1] = *pdpt.add(idx(virt, 3));
            if entries[1] & PTE_PRESENT == 0 || entries[1] & PTE_HUGE != 0 {
                return entries;
            }
            let pdt = phys_win(entries[1] & ADDR_MASK) as *const u64;
            entries[2] = *pdt.add(idx(virt, 2));
            if entries[2] & PTE_PRESENT == 0 || entries[2] & PTE_HUGE != 0 {
                return entries;
            }
            let pt = phys_win(entries[2] & ADDR_MASK) as *const u64;
            entries[3] = *pt.add(idx(virt, 1));
            entries
        })
    }
}

pub unsafe fn leaf_pte_ptr(pd_phys: u64, virt: u64) -> Option<*mut u64> {
    let pml4 = phys_win(pd_phys) as *const u64;
    let e4 = *pml4.add(idx(virt, 4));
    if e4 & PTE_PRESENT == 0 {
        return None;
    }
    let pdpt = phys_win(e4 & ADDR_MASK) as *const u64;
    let e3 = *pdpt.add(idx(virt, 3));
    if e3 & PTE_PRESENT == 0 || e3 & PTE_HUGE != 0 {
        return None;
    }
    let pd2 = phys_win(e3 & ADDR_MASK) as *const u64;
    let e2 = *pd2.add(idx(virt, 2));
    if e2 & PTE_PRESENT == 0 || e2 & PTE_HUGE != 0 {
        return None;
    }
    let pt = phys_win(e2 & ADDR_MASK) as *mut u64;
    Some(pt.add(idx(virt, 1)))
}

pub fn write_user(pd: &UserPageDir, mut virt: u64, data: &[u8]) {
    let mut src = 0usize;
    while src < data.len() {
        let phys = match translate(pd, virt) {
            Some(p) => p,
            None => break,
        };
        let page_off = (virt & 0xFFF) as usize;
        let chunk = (data.len() - src).min(PAGE_SIZE - page_off);
        // phys_win 返回 PML4[256] 共享高端别名,在任何 CR3(含用户页表)
        // 下都指向同一物理页——这里不需要切内核 CR3。此前每个 4KiB 块
        // 都包一次 under_kern_pd(两次 CR3 写 + 全 TLB 失效),1.4MB ELF
        // 段 = ~350 次切换,TCG 下实测拖成 ~10s(exec 主要开销)。
        let phys_dst = phys_win(phys);
        unsafe {
            core::ptr::copy_nonoverlapping(data[src..].as_ptr(), phys_dst, chunk);
        }
        src += chunk;
        virt += chunk as u64;
    }
}

pub fn read_user(pd: &UserPageDir, mut virt: u64, data: &mut [u8]) -> bool {
    let mut dst = 0usize;
    while dst < data.len() {
        let phys = match translate(pd, virt) {
            Some(p) => p,
            None => return false,
        };
        let page_off = (virt & 0xFFF) as usize;
        let chunk = (data.len() - dst).min(PAGE_SIZE - page_off);
        // 同 write_user:高端别名在任何 CR3 下有效,无需逐页切 CR3。
        let phys_src = phys_win(phys);
        unsafe {
            core::ptr::copy_nonoverlapping(phys_src, data[dst..].as_mut_ptr(), chunk);
        }
        dst += chunk;
        virt += chunk as u64;
    }
    true
}
