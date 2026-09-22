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
            // 鍐呮牳绋€鐤忕墿鐞嗘槧灏勫尯锛氱洿鎺ュ叡浜唴鏍告潯鐩紙涓嶅厠闅嗐€佷繚鎸?supervisor锛夈€?
*destination.add(index) = *source.add(index);
            continue;
        }
        if level == 3 && index == 3 {
            // 鐢ㄦ埛 PDPT[3] = 鍐呮牳 MMIO 鍖猴紙LAPIC 0xFEE0_0000 绛夛紝瑙?            // vmm_user::create_user_pd锛夈€傜洿鎺ュ叡浜紝涓嶅厠闅嗭細鍚﹀垯浼氭妸
            // LAPIC PTE 閫掑綊鍏嬮殕鎴?PTE_USER锛堢敤鎴峰彲鍐?LAPIC锛屽畨鍏ㄦ紡娲烇級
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

/// COW ȱҳ         `NotCow`   ʾ  ҳ     Ͳ ??COW ҳ  δӳ   δ  
/// COW 鏍囪锛夛紝灞炴甯歌矾寰勶紙浜ょ粰 demand paging / SIGSEGV 澶勭悊锛夛紱鍙湁
#[derive(Clone, Copy, PartialEq, Eq)]
/// `Failed` 琛ㄧず椤电‘瀹炴槸 COW 浣嗚В鏋愬け璐ワ紙渚嬪澶嶅埗甯?OOM锛夛紝闇€瑕佸憡璀︺€?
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
                    *pte_ptr = new_frame | PTE_USER | PTE_WRITABLE | PTE_PRESENT;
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

/// 纭繚 `virt` 椤靛彲鍐欍€傚凡鏄犲皠锛氳В COW / 妫€鏌?PTE_W銆傛湭鏄犲皠锛氳嫢钀藉湪 VMA
/// 鍖洪棿鍐呭垯鎯版€у垎閰嶅尶鍚嶅抚锛坉emand paging 鐨勫唴鏍?copy 鍏滃簳锛夆€斺€擿vmas`
pub fn ensure_user_writable(pd: &UserPageDir, vmas: &[Vma], virt: u64) -> bool {
/// 浼犵┖鍒囩墖鍒欎笉鍋氭儼鎬у垎閰嶏紙绾潈闄愭鏌ュ満鏅級銆?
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
