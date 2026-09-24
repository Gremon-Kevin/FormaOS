//! Copy-on-write cloning and write-fault handling.

use super::access::leaf_pte_ptr;
use super::*;
use crate::pmm::{alloc_frame_below, alloc_user_frame, free_frame};

const PAGE_TABLE_LIMIT: u64 = 0x4000_0000;

unsafe fn clone_subtree(src_phys: u64, level: u32) -> Option<u64> {
    let dst = alloc_frame_below(PAGE_TABLE_LIMIT)?;
    crate::pmm::count_table_page(1);
    let destination = phys_win(dst) as *mut u64;
    for index in 0..512 {
        *destination.add(index) = 0;
    }

    let source = phys_win(src_phys) as *const u64;
    for index in 0..512usize {
        if level == 4 && index >= 256 {
            // 内核高端物理映射区：直接共享内核条目（不克隆、保持 supervisor）。
*destination.add(index) = *source.add(index);
            continue;
        }
        if level == 3 && index == 3 {
            // 用户 PDPT[3] = 内核 MMIO 区（LAPIC 0xFEE0_0000 等，见 vmm_user::create_user_pd）。直接共享，不克隆：否则会把
            // LAPIC PTE 递归克隆成 PTE_USER（用户可写 LAPIC，安全式派），且对 0xFEE00000 帧不计 refcount。
            // 涓斿 0xFEE00000 甯ц璁?refcount銆?
*destination.add(index) = *source.add(index);
            continue;
        }
        let entry = *source.add(index);
        if entry & PTE_PRESENT == 0 {
            continue;
        }
        if entry & PTE_HUGE != 0 || entry & PTE_KSHARED != 0 {
            // Forked user address spaces must retain the U/S permission at
            // every level. The low identity region is shared only while in
            // user mode; trap entry switches CR3 back to the kernel table.
            *destination.add(index) = entry | PTE_USER;
            continue;
        }
        if level == 1 {
            let frame = entry & ADDR_MASK;
            if entry & PTE_SHM != 0 {
                // POSIX-style shared memory stays shared across fork. It must
                // not acquire PTE_COW or parent and child will silently write
                // private copies of the same region.
                *destination.add(index) = entry | PTE_USER;
                crate::pmm::inc_refcount(frame);
                continue;
            }
            let cow = (entry & !PTE_WRITABLE) | PTE_COW | PTE_USER;
            *(phys_win(src_phys) as *mut u64).add(index) = cow;
            *destination.add(index) = cow;
            crate::pmm::inc_refcount(frame);
        } else {
            let child = match clone_subtree(entry & ADDR_MASK, level - 1) {
                Some(child) => child,
                None => {
                    free_frame(dst);
                    return None;
                }
            };
            *destination.add(index) = child | (entry & 0xFFF) | PTE_USER;
        }
    }
    Some(dst)
}

pub fn clone_user_pd(src: &UserPageDir) -> Option<UserPageDir> {
    if !src.is_valid() {
        return Some(UserPageDir::invalid());
    }
    let new_phys = unsafe { under_kern_pd(|| clone_subtree(src.phys, 4)) }?;
    unsafe {
        let cr3: u64;
        core::arch::asm!("mov {0}, cr3", out(reg) cr3);
        let flags: u64;
        core::arch::asm!("pushfq", "pop {0}", "cli", out(reg) flags);
        core::arch::asm!("mov cr3, {0}", in(reg) cr3);
        core::arch::asm!("push {0}", "popfq", in(reg) flags);
    }
    Some(UserPageDir { phys: new_phys, pcid: super::alloc_pcid() })
}

/// COW 缺页处理返回值。`NotCow` 表示该页不是 COW（未映射或非 COW 标记），走普通路径（交给 demand paging / SIGSEGV 处理）。
/// 只有 `Resolved` 表示 COW 已解除（页已可写）。
#[derive(Clone, Copy, PartialEq, Eq)]
/// `Failed` 表示页确实是 COW 但解析失败（例如复制帧 OOM），需要告警。
pub enum CowResult {
    Resolved,
    NotCow,
    Failed,
}

pub fn cow_fault(pd: &UserPageDir, fault_virt: u64) -> CowResult {
    let handled = unsafe {
        under_kern_pd(|| {
            let pte_ptr = match leaf_pte_ptr(pd.phys, fault_virt) {
                Some(pointer) => pointer,
                None => return CowResult::NotCow,
            };
            let pte = *pte_ptr;
            if pte & PTE_PRESENT == 0 || pte & PTE_COW == 0 {
                return CowResult::NotCow;
            }
            let old_frame = pte & ADDR_MASK;
            match crate::pmm::get_refcount(old_frame) {
                // A zero PMM count means this leaf predates explicit COW
                // accounting (or is an exclusively owned loader page). It
                // cannot have a registered sibling, so resolve it exactly as
                // the single-reference case instead of killing the process.
                0 | 1 => {
                    *pte_ptr = (pte & !PTE_COW) | PTE_WRITABLE;
                    CowResult::Resolved
                }
                _ => {
                    let new_frame = match alloc_user_frame() {
                        Some(frame) => frame,
                        None => return CowResult::Failed,
                    };
                    let source = phys_win(old_frame) as *const u8;
                    let destination = phys_win(new_frame);
                    for offset in 0..PAGE_SIZE {
                        *destination.add(offset) = *source.add(offset);
                    }
                    // Preserve the original leaf flags (NX, PWT, PCD, USER,
                    // PRESENT) exactly like the single-reference branch above.
                    // Hard-coding only USER|WRITABLE|PRESENT dropped PTE_NX on
                    // a non-executable data page, turning a COW write-fault
                    // into a W^X violation: the freshly copied page became
                    // executable until the next mprotect. Clear COW and the old
                    // frame address, then install the new frame writable.
                    *pte_ptr = (pte & !(PTE_COW | ADDR_MASK)) | new_frame | PTE_WRITABLE;
                    crate::pmm::dec_refcount(old_frame);
                    crate::pmm::inc_refcount(new_frame);
                    CowResult::Resolved
                }
            }
        })
    };
    if handled == CowResult::Resolved {
        unsafe {
            core::arch::asm!("invlpg [{0}]", in(reg) fault_virt, options(nostack));
        }
    }
    handled
}

/// 确保 `virt` 页可写。已映射：解 COW / 检查 PTE_W。未映射：若落在 VMA
/// 区间内则惰分配匿名帧（demand paging 的内核 copy 兜底）。`vmas`
pub fn ensure_user_writable(pd: &UserPageDir, vmas: &[Vma], virt: u64) -> bool {
/// 传空切片不做惰分配（纯权限检查场景）。
    let pte = unsafe { under_kern_pd(|| leaf_pte_ptr(pd.phys, virt).map(|pointer| *pointer)) };
    let pte = match pte {
        Some(entry) if entry & PTE_PRESENT != 0 && entry & PTE_USER != 0 => entry,
        _ => return super::user::lazy_alloc_user_page(pd, vmas, virt, true),
    };
    if pte & PTE_COW != 0 {
        return cow_fault(pd, virt) == CowResult::Resolved;
    }
    pte & PTE_WRITABLE != 0
}
