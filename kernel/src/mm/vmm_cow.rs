//! Copy-on-write cloning and write-fault handling.

use super::access::leaf_pte_ptr;
use super::*;
use crate::pmm::{alloc_kind, FrameKind};

unsafe fn clone_subtree(src_phys: u64, level: u32) -> Option<u64> {
    let dst = alloc_kind(FrameKind::Table)?;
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
        // 教训(2026-10-10 fork 偷帧根因)：这里曾有一个
        // 「level==3 && index==3 → 原样共享」捷径，前提是"PDPT[3] 恒为内核
        // MMIO 嫁接"——不成立：随机化的用户库/窗口区同样会落在某个 PML4 槽位
        // 的 PDPT[3]（现场：shell lib 区 0x7180_c000_0000 = PML4[227].PDPT[3]）。
        // 捷径把父进程活 PD 整页共享且不计引用，子进程 exec/exit teardown 对它
        // free_table_frame → 静默 dec 1→0 + free(refs==0) + 转手（三步全躲过
        // PMM 探针，仅周期审计 kind=1 能抓到）→ 父进程整 GB 范围变垃圾 PDE。
        // 真正的 MMIO 嫁接（PML4[0] 的 PDPT[3] = MMIO_PD）带 PTE_KSHARED
        // （见 vmm_user::create_user_pd），走下方 KSHARED 分支原样共享；
        // 普通用户 PDPT[3] 必须递归克隆出全新 PD，teardown 才能各归各位。
        let entry = *source.add(index);
        if entry & PTE_PRESENT == 0 {
            continue;
        }
        if entry & PTE_HUGE != 0 || entry & PTE_KSHARED != 0 {
            // 越权教训(2026-10-10 dump 取证):此前 `entry | PTE_USER` 给克隆
            // 增设 U 位——父树 identity 2MB 大页是 supervisor(create_user_pd
            // 显式 `& !PTE_USER`),克隆后却成 0x1e7/0x187(父树 0x1e3/0x183),
            // fork 子进程可经自身页表直写全部 RAM/内核。USER_BASE=4GB,低位
            // identity 区永远不可能有合法用户映射。共享必须原样保留父级
            // U/S:用户自有 HUGE|SHM extent 本带 U(不受影响),identity 与
            // MMIO 嫁接保持 supervisor。
            *destination.add(index) = entry;
            // Huge-SHM extents (window/console buffers via
            // map_user_huge_frame) hold one PMM reference per 4-KiB
            // constituent, and free_subtree decs every constituent at
            // teardown — so the forked child MUST take its own references.
            // The verbatim copy without them let each forked child
            // exec/exit silently dec the parent's live window frames to
            // zero (dec 1→0 + free of refs==0 + re-hand are all
            // probe-silent), after which glyph rendering kept writing
            // through the dead mapping into re-handed pages: heap text
            // smeared into a live page directory (run-8 "GARBAGE lvl2" +
            // TBLREFS refs=0 + HUGESHM refs 0/0/0 signatures).
            if level == 2 && entry & PTE_SHM != 0 {
                let base = entry & ADDR_MASK;
                for page in 0..512u64 {
                    crate::pmm::inc_refcount(base + page * crate::pmm::PAGE_SIZE as u64);
                }
            }
            continue;
        }
        if level == 1 {
            // 内核 supervisor 叶子（恒等映射/直映射残留）绝不能 COW，更不能
            // 加 PTE_USER：否则子进程 CR3 下这些页变成"只读用户页"，中断
            // 投递写 rsp0 栈 → #PF while delivering → #DF → triple fault
            // （QEMU 直接把宿主 abort，guest 无记录）。原样共享即可，
            // teardown 的 free_subtree 也会跳过无 PTE_USER 的表项。
            if entry & PTE_USER == 0 {
                *destination.add(index) = entry;
                continue;
            }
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
            // 非叶层的 supervisor 表项 = 内核嫁接/恒等映射的共享子表：
            // 原样共享，不克隆（子进程 teardown 也会按同一条规则跳过）。
            // 递归克隆会把内核 PT 变成"用户可写 COW 表"，见上面的内核叶子说明。
            if entry & PTE_USER == 0 {
                *destination.add(index) = entry;
                continue;
            }
            let child = match clone_subtree(entry & ADDR_MASK, level - 1) {
                Some(child) => child,
                None => {
                    crate::pmm::free_table_frame(dst);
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
