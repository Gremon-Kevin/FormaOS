//! Copy-on-write cloning and write-fault handling.

use super::access::leaf_pte_ptr;
use super::*;
use crate::pmm::{alloc_kind, FrameKind};

/// fork 时把一整棵用户子树变成 COW：叶 PTE 原样留在共享表里，写位清除、
/// 加 PTE_COW，并为每个叶帧取一份本进程引用。页表页一个都不复制。
unsafe fn share_subtree(table_phys: u64, level: u32) {
    let table = phys_win(table_phys) as *mut u64;
    for index in 0..512usize {
        if level == 4 && index >= 256 {
            continue;
        }
        let entry = *table.add(index);
        if entry & PTE_PRESENT == 0 {
            continue;
        }
        if entry & (PTE_HUGE | PTE_KSHARED) != 0 || entry & PTE_USER == 0 {
            // 大页/KSHARED/内核嫁接项：原样共享，不参与 COW（与旧
            // clone_subtree 的语义一致）。Huge-SHM 每个 4K 组成帧各持一份引用。
            if level == 2 && entry & PTE_HUGE != 0 && entry & PTE_SHM != 0 {
                let base = entry & ADDR_MASK;
                for page in 0..512u64 {
                    crate::pmm::inc_refcount(base + page * crate::pmm::PAGE_SIZE as u64);
                }
            }
            continue;
        }
        if level == 1 {
            let frame = entry & ADDR_MASK;
            if entry & PTE_SHM != 0 {
                // MAP_SHARED 跨 fork 保持共享，不能加 COW。
                crate::pmm::inc_refcount(frame);
                continue;
            }
            let cow = (entry & !PTE_WRITABLE) | PTE_COW | PTE_USER;
            *table.add(index) = cow;
            crate::pmm::inc_refcount(frame);
        } else {
            share_subtree(entry & ADDR_MASK, level - 1);
        }
    }
}

unsafe fn clone_subtree(src_phys: u64, level: u32) -> Option<u64> {
    debug_assert_eq!(level, 4);
    let dst = alloc_kind(FrameKind::Table)?;
    crate::pmm::count_table_page(1);
    let source = phys_win(src_phys) as *const u64;
    let destination = phys_win(dst) as *mut u64;
    for index in 0..512usize {
        if level == 4 && index >= 256 {
            // 内核高端物理映射区：直接共享内核条目（不克隆、保持 supervisor）。
            *destination.add(index) = *source.add(index);
            continue;
        }
        let entry = *source.add(index);
        if entry & PTE_PRESENT == 0 {
            *destination.add(index) = 0;
            continue;
        }
        if entry & (PTE_HUGE | PTE_KSHARED) != 0 || entry & PTE_USER == 0 {
            // 非用户映射（恒等映射/MMIO 嫁接/KSHARED）原样共享。
            *destination.add(index) = entry;
            continue;
        }
        // 用户子树：父子共享同一棵页表，只做叶级 COW。
        share_subtree(entry & ADDR_MASK, 3);
        let child = entry & ADDR_MASK;
        crate::pmm::inc_refcount(child);
        let shared = entry | PTE_TABLE_SHARED;
        // 父进程也标记共享：它下一次改 PTE 同样要先私有化，否则会写穿
        // 到子进程。标记放在父 root（私有表）里。
        *(phys_win(src_phys) as *mut u64).add(index) = shared;
        *destination.add(index) = shared;
    }
    Some(dst)
}

pub fn clone_user_pd(src: &UserPageDir) -> Option<UserPageDir> {
    if !src.is_valid() {
        return Some(UserPageDir::invalid());
    }
    // 先把父进程的换出页全部换回：clone_subtree 不认 SWAPPED 表项，
    // 跳过会让子进程这些 VA 变成未映射、首次访问拿到全新零页。
    // 池为空时 swap_in_all 立即返回，不产生任何额外工作。
    if !super::swap_in_all(src) {
        return None;
    }
    let new_phys = unsafe { under_kern_pd(|| clone_subtree(src.phys, 4)) }?;
    unsafe {
        let cr3: u64;
        core::arch::asm!("mov {0}, cr3", out(reg) cr3);
        // 显式清 NOFLUSH(bit 63) 后重载 CR3。clone_subtree 已把父进程叶子
        // 改成只读,必须让 CPU 丢掉可能仍为可写的旧翻译;否则父进程写入
        // 会绕过 COW 直接落进与子进程共享的帧。PCID 低位原样保留。
        let flush = cr3 & !(1u64 << 63);
        // 关中断原语统一来自 crate::irqsave（2026-10-21 去重）。
        let flags = crate::irqsave::save_cli();
        core::arch::asm!("mov cr3, {0}", in(reg) flush, options(nostack));
        crate::irqsave::restore(flags);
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
            let pte_ptr = match super::user::private_leaf_pte(pd.phys, fault_virt) {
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
                    let new_frame = match alloc_kind(FrameKind::Any) {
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
