//! User page-directory lifecycle and anonymous mappings.

use super::*;
use crate::pmm::{self, alloc_kind, free_frame, FrameKind};

pub fn create_user_pd() -> Option<UserPageDir> {
    let pml4_phys = alloc_kind(FrameKind::Table)?;
    let created = unsafe {
        under_kern_pd(|| {
            let pml4 = phys_win(pml4_phys) as *mut u64;
            for i in 0..512 {
                *pml4.add(i) = 0;
            }
            let pdpt_phys = match alloc_kind(FrameKind::Table) {
                Some(frame) => frame,
                None => return None,
            };
            let pd_phys = match alloc_kind(FrameKind::Table) {
                Some(frame) => frame,
                None => {
                    crate::pmm::free_table_frame(pdpt_phys);
                    return None;
                }
            };
            let pdpt = phys_win(pdpt_phys) as *mut u64;
            for i in 0..512 {
                *pdpt.add(i) = 0;
            }
            let kti = crate::kti::enabled();
            if kti {
                // KPTI：低 1 GiB 只放共享的“入口页白名单”子树（supervisor）；
                // 用户 PD 不再包含内核恒等映射 / 高半区直映射 / MMIO 窗口。
                pmm::free_table_frame(pd_phys);
                *pdpt.add(0) =
                    crate::kti::pd_phys() | PTE_KSHARED | PTE_WRITABLE | PTE_PRESENT;
            } else {
            let pd = phys_win(pd_phys) as *mut u64;
            let kpd = (&raw const KERN_PD) as *const u64;
            for i in 0..512 {
                *pd.add(i) = *kpd.add(i) & !PTE_USER;
            }
            *pdpt.add(0) = pd_phys as u64 | PTE_USER | PTE_WRITABLE | PTE_PRESENT;
            // P6: 用户 PDPT[3] = 内核 MMIO 区（LAPIC 0xFEE0_0000 等，见 create_user_pd）。直接共享、不克隆：否则会把 LAPIC PTE 递归克隆成 PTE_USER（用户可写 LAPIC，安全式派），且对 0xFEE00000 帧不计 refcount。
            // PTE_KSHARED 必须置位：free_subtree 以此识别"内核嫁接的共享
            // 表"并跳过。漏标曾使每次用户进程退出把内核静态 MMIO_PD 表页
            // 归还 PMM 自由链，随后被下一次 exec 复用为用户数据/页表页，
            // 又被 map_mmio_2m/persistent 写回踩烂 → 第二次 cjkout exec 启动
            // 期 libsystem 代码页损坏、近 NULL 读 SIGSEGV、teardown 再沿
            // 垃圾条目 RSVD #PF 整机 panic（2026-10-10 确定性崩溃取证）。
            *pdpt.add(3) = (&raw const MMIO_PD) as u64 | PTE_KSHARED | PTE_WRITABLE | PTE_PRESENT;
            }
            *pml4.add(0) = pdpt_phys as u64 | PTE_USER | PTE_WRITABLE | PTE_PRESENT;
            if !crate::kti::enabled() {
            let kern_pml4 = (&raw const KERN_PML4.0) as *const u64;
            for hi in 256..512 {
                *pml4.add(hi) = *kern_pml4.add(hi) & !PTE_USER;
            }
            }
            Some((pdpt_phys, pd_phys))
        })
    };
    match created {
        Some(_) => {
            // 与 free_user_pd/free_subtree 的 -1/表 记账对称:这里建了
            // PML4/PDPT（KPTI 下 PD 已还给 PMM，只算两张），必须 +N，
            // 否则计数器单调变负，页表泄漏探测器彻底失真。
            crate::pmm::count_table_page(if crate::kti::enabled() { 2 } else { 3 });
            Some(UserPageDir { phys: pml4_phys, pcid: super::alloc_pcid() })
        }
        None => {
            crate::pmm::free_table_frame(pml4_phys);
            None
        }
    }
}

/// 浅拷贝一张页表（只复制本层 512 个表项，不递归）。
///
/// 复制出的表项仍指向子表；因此对每个子表 **inc_refcount**，并在源表与
/// 副本里都打 `PTE_TABLE_SHARED`：下一次任一进程要改该子表时再浅拷贝一层。
/// 这样 fork 后第一次写只克隆“根到叶”的 3 张表，而不是整棵子树。
unsafe fn clone_table_shallow(src_phys: u64, level: u32) -> Option<u64> {
    let dst = alloc_kind(FrameKind::Table)?;
    crate::pmm::count_table_page(1);
    let source = phys_win(src_phys) as *mut u64;
    let destination = phys_win(dst) as *mut u64;
    for index in 0..512usize {
        let mut entry = *source.add(index);
        if level >= 2
            && !(level == 4 && index >= 256)
            && entry & PTE_PRESENT != 0
            && entry & (PTE_HUGE | PTE_KSHARED) == 0
            && entry & PTE_USER != 0
        {
            crate::pmm::inc_refcount(entry & ADDR_MASK);
            entry |= PTE_TABLE_SHARED;
            *source.add(index) = entry;
        }
        *destination.add(index) = entry;
    }
    Some(dst)
}

/// 释放一张**引用已归零**的表：先归还它对子表的引用，再退休自己。
unsafe fn release_zeroed_table(table_phys: u64, level: u32) {
    if level >= 2 {
        let table = phys_win(table_phys) as *mut u64;
        for index in 0..512usize {
            let entry = *table.add(index);
            if level == 4 && index >= 256 {
                continue;
            }
            if entry & PTE_PRESENT != 0
                && entry & (PTE_HUGE | PTE_KSHARED) == 0
                && entry & PTE_USER != 0
            {
                let child = entry & ADDR_MASK;
                if crate::pmm::dec_refcount(child) == 0 {
                    release_zeroed_table(child, level - 1);
                }
            }
        }
    }
    // 引用已归零：重新持有一份交给退休队列，按统一 dec 协议延迟释放。
    crate::pmm::inc_refcount(table_phys);
    crate::pmm::retire_table_frame(table_phys);
    crate::pmm::count_table_page(-1);
}

/// 释放共享树顶层引用；最后一个属主归还整棵表的引用关系。
unsafe fn release_shared_table(table_phys: u64, level: u32) {
    if crate::pmm::dec_refcount(table_phys) == 0 {
        release_zeroed_table(table_phys, level);
    }
}

/// 把非叶表项升级为私有：浅拷贝一层并替换。
unsafe fn privatize_child(
    parent: *mut u64,
    index: usize,
    entry: u64,
    level: u32,
) -> Option<u64> {
    let child = entry & ADDR_MASK;
    if entry & PTE_TABLE_SHARED == 0 {
        return Some(child);
    }
    let private = clone_table_shallow(child, level)?;
    let flags = entry & !(ADDR_MASK | PTE_PRESENT | PTE_HUGE | PTE_TABLE_SHARED);
    *parent.add(index) = private | flags | PTE_PRESENT;
    release_shared_table(child, level);
    Some(private)
}

/// Return the child table for `index` in a level-`parent_level` table.
///
/// A huge entry has different meaning at each level: a PDPTE maps 1 GiB and
/// must expand into 512 2 MiB PDEs, while a PDE maps 2 MiB and must expand
/// into 512 4 KiB PTEs. Keeping the level explicit prevents accidentally
/// treating a 1 GiB entry as a PTE table.
///
/// 返回的表一定是**当前进程私有**的：共享表在这里按路径浅拷贝（写时克隆）。
unsafe fn ensure_table(table_phys: u64, index: usize, parent_level: u32) -> Option<u64> {
    let parent = phys_win(table_phys) as *mut u64;
    let entry = *parent.add(index);
    if entry & PTE_PRESENT != 0 && entry & PTE_HUGE == 0 {
        return privatize_child(parent, index, entry, parent_level - 1);
    }
    if entry & PTE_PRESENT != 0 && (parent_level != 3 && parent_level != 2) {
        return None;
    }
    let child = alloc_kind(FrameKind::Table)?;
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
    *parent.add(index) = child | PTE_USER | PTE_WRITABLE | PTE_PRESENT;
    Some(child)
}

/// 只走已存在的页表链，必要时把共享子树私有化，返回可写的叶 PTE 指针。
/// 缺表/大页返回 None（不在这里创建新表）。
pub(super) unsafe fn private_leaf_pte(pd_phys: u64, virt: u64) -> Option<*mut u64> {
    let mut table = pd_phys;
    for level in (2..=4u32).rev() {
        let parent = phys_win(table) as *mut u64;
        let index = idx(virt, level);
        let entry = *parent.add(index);
        if entry & PTE_PRESENT == 0 || entry & PTE_HUGE != 0 {
            return None;
        }
        table = privatize_child(parent, index, entry, level - 1)?;
    }
    Some((phys_win(table) as *mut u64).add(idx(virt, 1)))
}

pub fn map_user_pages(pd: &UserPageDir, virt_base: u64, num_pages: usize) -> bool {
    if !pd.is_valid() {
        crate::dmesg::log(crate::dmesg::LOG_ERR, "[VMM] user map invalid page directory");
        return false;
    }
    if num_pages == 0 {
        return false;
    }
    if virt_base % PAGE_SIZE as u64 != 0 {
        return false;
    }
    let span = match (num_pages as u64).checked_mul(PAGE_SIZE as u64) {
        Some(v) => v,
        None => {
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
        let frame = match alloc_kind(FrameKind::Any) {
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
                // `ensure_table` 返回的是**物理地址**，必须经 phys_win 高端
                // 别名访问；直接当指针用只有在"恰好还被恒等映射"时才不炸，
                // 而内核栈帧的恒等别名已被 `kstack_mark` 摘掉（0005 §12.85）。
                *(phys_win(pt) as *mut u64).add(idx(virt, 1)) = frame | PTE_USER | PTE_WRITABLE | PTE_PRESENT;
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

/// 原始 PTE 读取(诊断用):返回用户 VA 的四级走查叶项(含 flag 位)。
pub fn user_pte_raw(pd: &UserPageDir, virt: u64) -> Option<u64> {
    if !pd.is_valid() {
        return None;
    }
    unsafe {
        under_kern_pd(|| {
            let pml4 = pd.phys;
            let e4 = *(phys_win(pml4) as *const u64).add(idx(virt, 4));
            if e4 & PTE_PRESENT == 0 {
                return None;
            }
            let e3 = *(phys_win(e4 & ADDR_MASK) as *const u64).add(idx(virt, 3));
            if e3 & PTE_PRESENT == 0 || e3 & PTE_HUGE != 0 {
                return Some(e3);
            }
            let e2 = *(phys_win(e3 & ADDR_MASK) as *const u64).add(idx(virt, 2));
            if e2 & PTE_PRESENT == 0 || e2 & PTE_HUGE != 0 {
                return Some(e2);
            }
            let e1 = *(phys_win(e2 & ADDR_MASK) as *const u64).add(idx(virt, 1));
            Some(e1)
        })
    }
}

pub fn map_user_range_reserve(pd: &UserPageDir, virt_base: u64, num_pages: usize) -> bool {
/// 预留 [base, base+n*PAGE_SIZE) 的虚拟区间：建立 pml4/pdpt/pd 目录层但不分配物理帧，留给 demand paging 按需填充。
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
            // 按 2 MiB 对齐推进：每轮确保 pml4/pdpt/pd 三层目录存在（不装叶 PTE）。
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
                // 跳过当前 2 MiB 内剩余的叶表项（512 - 当前 PT 索引）。
page += 512 - idx(virt, 1);
            }
            true
        });
    }
    true
}

/// 惰分配 `virt` 页。已映射：解 COW / 检查 PTE_W。未映射：若落在 VMA
/// 区间内则惰分配匿名帧（demand paging 的内核 copy 兜底）。`want_write`
/// 仅在 VMA 可写时才允许写入；ensure_table 失败返回 false。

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
    // 文件映射（V7）：按 (node, file page) 回填。MAP_SHARED 走全局共享帧
    // 缓存（写入在 munmap/最后引用释放时回写），MAP_PRIVATE 每进程私有帧。
    // 页缓存命中/填充由后端 read_at_node_id 负责（与 vfs::read 同一缓存）。
    let frame = if vma.file.node != 0 {
        match file_frame_for(vma, virt) {
            Some(f) => f,
            None => return false,
        }
    } else if vma.shared && vma.shm != 0 {
    // 未命中：分配新帧，清零，插入 anon shm 缓存（按 shm id 索引）。
        let page_idx = (virt - vma.base) / PAGE_SIZE as u64;
        match super::anon_shm_frame_lookup(vma.shm, page_idx) {
            Some(shared_frame) => {
                crate::pmm::inc_refcount(shared_frame);
                shared_frame
            }
            None => {
                // Zeroed 把"清零"契约放在分配点上，避免与手工清零分叉。
                let fresh = match alloc_kind(FrameKind::Zeroed) {
                    Some(f) => f,
                    None => return false,
                };
                // 存量修复:并发首触竞态下另一核可能已登记同页——此前 insert
                // 覆盖条目,两进程拿到不同物理帧,MAP_SHARED 静默退化为私有。
                // 现改用登记者的现有帧,释放本核新帧。
                match super::anon_shm_frame_insert(vma.shm, page_idx, fresh) {
                    Ok(()) => {
                        crate::pmm::inc_refcount(fresh);
                        fresh
                    }
                    Err(existing) => {
                        if crate::pmm::dec_refcount(fresh) == 0 {
                            free_frame(fresh)
                        }
                        crate::pmm::inc_refcount(existing);
                        existing
                    }
                }
            }
        }
    } else {
        let fresh = match alloc_kind(FrameKind::Zeroed) {
            Some(f) => f,
            None => { crate::dmesg::log(crate::dmesg::LOG_ERR, "[VMM] lazy anon alloc failed"); return false; }
        };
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
            let pte = (phys_win(pt) as *mut u64).add(idx(virt, 1));
            if *pte & super::PTE_SWAPPED != 0 {
                // PTE 带 SWAPPED 位：fallthrough 到 swap_in 路径，从换出槽恢复页。
                let e = *pte;
                // 从 VMA 取可写/可执行属性，传给 swap_in 恢复页时设 PTE 标志。
                let (writable, exec) = (vma.writable(), vma.prot & VMA_EXEC != 0);
                if crate::pmm::dec_refcount(frame) == 0 {
                    free_frame(frame)
                }
                return super::swap_in(pd, virt, e, writable, exec);
            }
            if *pte & PTE_PRESENT != 0 {
                if crate::pmm::dec_refcount(frame) == 0 {
                // 已映射：释放本路径分配的新帧（避免重复占用），返回 true。
                    free_frame(frame)
                }
                return true;
            }
            let mut flags = PTE_USER | PTE_PRESENT;
            if vma.writable() {
                flags |= PTE_WRITABLE;
            }
            if vma.shared {
                // MAP_SHARED 页设 PTE_SHM：fork 时 clone_subtree 见 PTE_SHM 跳过 COW，保持共享写直达。
                // 非 SHM 页 fork 后走 COW（clone_subtree 置 PTE_COW + inc_refcount）。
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
            free_frame(frame)
        }
        return false;
    }
    unsafe {
        core::arch::asm!("invlpg [{0}]", in(reg) virt, options(nostack));
    }
    true
}

/// 为一个文件映射页准备物理帧（V7 缺页回填）。
///
/// 返回时该帧已带**映射引用**（调用方按 `lazy_alloc_user_page` 的约定在
/// 失败路径 `dec_refcount`）。MAP_SHARED 另由共享帧缓存持一个引用。
fn file_frame_for(vma: &Vma, virt: u64) -> Option<u64> {
    // 缺页地址是精确地址（cr2），页回填必须按页对齐取文件页。
    let virt = virt & !(PAGE_SIZE as u64 - 1);
    let file_off = vma.file.off + (virt - vma.base);
    let page = file_off / PAGE_SIZE as u64;
    if vma.shared {
        let frame = match super::shared_file_frame_lookup(vma.file.node, page) {
            Some(f) => f,
            None => {
                let fresh = alloc_kind(FrameKind::Zeroed)?;
                let ok = {
                    let dst = unsafe {
                        core::slice::from_raw_parts_mut(phys_win(fresh) as *mut u8, PAGE_SIZE)
                    };
                    vma.file
                        .backend
                        .read_at_node_id(vma.file.node, file_off, dst)
                        .is_ok()
                };
                if !ok {
                    free_frame(fresh);
                    return None;
                }
                // insert 成功时缓存持有引用；失败（缓存满）丢弃本帧。
                if !super::shared_file_frame_insert(
                    vma.file.node,
                    page,
                    fresh,
                    vma.file.backend,
                ) {
                    free_frame(fresh);
                    return None;
                }
                fresh
            }
        };
        // 映射引用（缓存引用之外）。
        crate::pmm::inc_refcount(frame);
        Some(frame)
    } else {
        let fresh = alloc_kind(FrameKind::Zeroed)?;
        let ok = {
            let dst = unsafe {
                core::slice::from_raw_parts_mut(phys_win(fresh) as *mut u8, PAGE_SIZE)
            };
            vma.file
                .backend
                .read_at_node_id(vma.file.node, file_off, dst)
                .is_ok()
        };
        if !ok {
            free_frame(fresh);
            return None;
        }
        crate::pmm::inc_refcount(fresh);
        Some(fresh)
    }
}

/// Map an existing physical frame into a previously unmapped user page.
/// The caller owns one reference to `frame`; this mapping takes an additional
/// reference which is released by `unmap_user_pages` or address-space teardown.
pub fn map_user_frame(pd: &UserPageDir, virt: u64, frame: u64, executable: bool) -> bool {
    // 物理帧号必须落在 CPU 的物理地址位宽内（x86_64 上限 52 位）：高位为 1
    // 的"帧"写进 PTE 会变成保留位，访问时触发不可解析的 #PF。
    const MAX_PHYS: u64 = 0x0010_0000_0000_0000;
    if !pd.is_valid()
        || virt % PAGE_SIZE as u64 != 0
        || virt < USER_BASE
        || virt >= USER_MAX
        || frame & (PAGE_SIZE as u64 - 1) != 0
        || frame >= MAX_PHYS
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
            *(phys_win(pt) as *mut u64).add(idx(virt, 1)) = frame | flags;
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

/// 映射设备 MMIO 帧到用户空间:同 map_user_frame,但置 PCD(uncached)。
/// 帧不经 PMM 引用计数(设备内存不参与回收);PTE_SHM 防共享页被 COW 复制。
pub fn map_user_frame_uc(pd: &UserPageDir, virt: u64, frame: u64) -> bool {
    const MAX_PHYS: u64 = 0x0010_0000_0000_0000;
    if !pd.is_valid()
        || virt % PAGE_SIZE as u64 != 0
        || virt < USER_BASE
        || virt >= USER_MAX
        || frame & (PAGE_SIZE as u64 - 1) != 0
        || frame >= MAX_PHYS
    {
        return false;
    }
    unsafe {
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
            let flags = PTE_USER | PTE_PRESENT | PTE_WRITABLE | PTE_PCD | PTE_NX;
            *(phys_win(pt) as *mut u64).add(idx(virt, 1)) = frame | flags;
            true
        })
    }
}

/// Map an existing 2-MiB-aligned physical extent as a writable shared user
/// huge page. The mapping takes one PMM reference per 4-KiB constituent frame.
pub fn map_user_huge_frame(pd: &UserPageDir, virt: u64, frame: u64) -> bool {
    const HUGE: u64 = 2 * 1024 * 1024;
    // virt + HUGE 必须用 checked_add:溢出会回绕成一个小值绕过 USER_MAX,
    // 让 ensure_table 去解析 pml4[511](用户 PD 里那是内核高端表)。
    let Some(end) = virt.checked_add(HUGE) else { return false };
    if !pd.is_valid() || virt % HUGE != 0 || frame % HUGE != 0 || virt < USER_BASE || end > USER_MAX { return false; }
    let installed = unsafe { under_kern_pd(|| {
        if !range_is_free(pd, virt, 512) { return false; }
        let pdpt = match ensure_table(pd.phys, idx(virt, 4), 4) { Some(table) => table, None => return false };
        let pdt = match ensure_table(pdpt, idx(virt, 3), 3) { Some(table) => table, None => return false };
        let pde = (phys_win(pdt) as *mut u64).add(idx(virt, 2));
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
        // 页表访问全走 phys_win 高端别名(PML4[256] 共享),任意 CR3 下有效;
        // 此前每页一次 under_kern_pd(两次 CR3 写 + 全 TLB 失效)。共享页
        // 替换对 1.4MB 镜像约 350 页,TCG 下实测占 exec 的 ~8.7s。
        (|| -> Option<u64> {
            let pdpt = ensure_table(pd.phys, idx(virt, 4), 4)?;
            let pdt = ensure_table(pdpt, idx(virt, 3), 3)?;
            let pt = ensure_table(pdt, idx(virt, 2), 2)?;
            let pte_ref = (phys_win(pt) as *mut u64).add(idx(virt, 1));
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
        })()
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

/// 把已就绪的共享帧装进用户的**预留但尚未触碰**的虚拟页（demand paging 的
/// 反向操作：由装载器主动提交页）。与 `replace_user_frame` 的唯一区别是
/// 允许叶项本来不在（mmap 只建目录层、不装叶 PTE），这样 dynlinker 才能在
/// 流式读取之前就把只读段整页接成共享页。
///
/// 已经被 PTE_KSHARED 大页覆盖的地址拒绝——那里不能再插 4 KiB 叶项。
pub fn install_user_frame(pd: &UserPageDir, virt: u64, frame: u64, executable: bool) -> bool {
    if !pd.is_valid()
        || virt % PAGE_SIZE as u64 != 0
        || virt < USER_BASE
        || virt >= USER_MAX
        || frame & (PAGE_SIZE as u64 - 1) != 0
    {
        return false;
    }
    let displaced = unsafe {
        (|| -> Option<Option<u64>> {
            let pdpt = ensure_table(pd.phys, idx(virt, 4), 4)?;
            let pdt = ensure_table(pdpt, idx(virt, 3), 3)?;
            let pde = *(phys_win(pdt) as *const u64).add(idx(virt, 2));
            if pde & PTE_HUGE != 0 {
                return None;
            }
            let pt = ensure_table(pdt, idx(virt, 2), 2)?;
            let pte_ref = (phys_win(pt) as *mut u64).add(idx(virt, 1));
            let previous = *pte_ref;
            if previous & PTE_KSHARED != 0 {
                return None;
            }
            let mut flags = PTE_USER | PTE_PRESENT;
            if !executable {
                flags |= PTE_NX;
            }
            *pte_ref = frame | flags;
            crate::pmm::inc_refcount(frame);
            Some(if previous & PTE_PRESENT != 0 {
                Some(previous & ADDR_MASK)
            } else {
                None
            })
        })()
    };
    let Some(previous) = displaced else {
        return false;
    };
    if let Some(page) = previous {
        if crate::pmm::dec_refcount(page) == 0 {
            free_frame(page);
        }
    }
    unsafe {
        core::arch::asm!("invlpg [{0}]", in(reg) virt, options(nostack));
    }
    true
}

/// 把一个 2 MiB 物理连续段装成用户**只读**大页（共享页缓存用）。
///
/// 与 `map_user_huge_frame`（GUI 共享缓冲用的可写巨大页）不同：这里的页只
/// 承载 /System/lib 的只读段，必须不可写；可执行位跟随源 PT_LOAD。每 4 KiB
/// 组成帧各取一次引用，unmap/release 时逐帧归还。
pub fn install_user_huge_frame(pd: &UserPageDir, virt: u64, frame: u64, executable: bool) -> bool {
    const HUGE: u64 = 2 * 1024 * 1024;
    let Some(end) = virt.checked_add(HUGE) else { return false };
    if !pd.is_valid()
        || virt % HUGE != 0
        || frame % HUGE != 0
        || virt < USER_BASE
        || end > USER_MAX
    {
        return false;
    }
    let installed = unsafe {
        under_kern_pd(|| {
            if !range_is_free(pd, virt, 512) {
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
            let pde = (phys_win(pdt) as *mut u64).add(idx(virt, 2));
            if *pde & PTE_PRESENT != 0 {
                return false;
            }
            let mut flags = PTE_USER | PTE_SHM | PTE_HUGE | PTE_PRESENT;
            if !executable {
                flags |= PTE_NX;
            }
            *pde = frame | flags;
            for page in 0..512 {
                crate::pmm::inc_refcount(frame + page * PAGE_SIZE as u64);
            }
            true
        })
    };
    if installed {
        unsafe { core::arch::asm!("invlpg [{0}]", in(reg) virt, options(nostack)); }
    }
    installed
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
        if e3 & PTE_PRESENT == 0 {
            continue;
        }
        if e3 & PTE_HUGE != 0 {
            // 1 GiB 大页覆盖的 VA 是**已占用**,不是空闲。当成空闲会让
            // 匿名 mmap 落在活映射上,并把大页拆成用户可写叶子。
            return false;
        }
        let e2 = *(phys_win(e3 & ADDR_MASK) as *const u64).add(idx(virt, 2));
        if e2 & PTE_PRESENT == 0 {
            continue;
        }
        if e2 & PTE_HUGE != 0 {
            // 2 MiB huge 映射(窗口/控制台共享缓冲)同理:已占用。
            return false;
        }
        let pte = *(phys_win(e2 & ADDR_MASK) as *const u64).add(idx(virt, 1));
        // KSHARED pages are still occupied virtual addresses. Treating them
        // as free lets anonymous mmap overlap live loader buffers and causes
        // later user copies to fault on an apparently unrelated address.
        // 存量修复:SWAPPED 换出页同样占用虚拟地址与 swap 槽,此前被当
        // 空闲——覆盖会泄漏 swap 槽并破坏换回语义。
        if pte & (PTE_PRESENT | super::PTE_SWAPPED) != 0 {
            return false;
        }
    }
    true
}

pub fn unmap_user_pages(pd: &UserPageDir, virt_base: u64, num_pages: usize) {
    // 防御式边界：这是唯一会清 PTE + 释放帧的底层原语，绝不允许越界到
    // 内核恒等映射（PML4[0]）。调用方算错地址时这里也必须拒绝。
    if !pd.is_valid() || num_pages == 0 || virt_base < USER_BASE || virt_base >= USER_MAX {
        return;
    }
    let max_pages = ((USER_MAX - virt_base) / PAGE_SIZE as u64) as usize;
    let num_pages = num_pages.min(max_pages);
    let mut changed = false;
    unsafe {
        under_kern_pd(|| {
            for page in 0..num_pages {
                let virt = virt_base + page as u64 * PAGE_SIZE as u64;
                let e4 = *(phys_win(pd.phys) as *const u64).add(idx(virt, 4));
                if e4 & PTE_PRESENT == 0 {
                    continue;
                }
                // ensure_table 会把共享子树私有化；返回的每一级都可安全写。
                let pdpt = match ensure_table(pd.phys, idx(virt, 4), 4) {
                    Some(t) => t,
                    None => continue,
                };
                let e3 = *(phys_win(pdpt) as *const u64).add(idx(virt, 3));
                if e3 & PTE_PRESENT == 0 || e3 & PTE_HUGE != 0 {
                    continue;
                }
                let pdt = match ensure_table(pdpt, idx(virt, 3), 3) {
                    Some(t) => t,
                    None => continue,
                };
                let e2 = *(phys_win(pdt) as *const u64).add(idx(virt, 2));
                if e2 & PTE_PRESENT == 0 {
                    continue;
                }
                if e2 & PTE_HUGE != 0 {
                    // Low identity huge PDEs are inherited kernel mappings.
                    // Only huge shared-memory leaves own PMM references.
                    if e2 & PTE_SHM == 0 { continue; }
                    // Huge mappings are only removed as whole 2-MiB ranges.
                    if virt & (2 * 1024 * 1024 - 1) != 0 { continue; }
                    *(phys_win(pdt) as *mut u64).add(idx(virt, 2)) = 0;
                    changed = true;
                    let frame = e2 & ADDR_MASK;
                    for part in 0..512 {
                        let phys = frame + part * PAGE_SIZE as u64;
                        if crate::pmm::dec_refcount(phys) == 0 {
                            crate::tlb::retire_frame(phys);
                        }
                    }
                    continue;
                }
                let pt = match ensure_table(pdt, idx(virt, 2), 2) {
                    Some(t) => t,
                    None => continue,
                };
                let pte_ref = (phys_win(pt) as *mut u64).add(idx(virt, 1));
                let pte = *pte_ref;
                if pte & PTE_PRESENT == 0 {
                    continue;
                }
                *pte_ref = 0;
                changed = true;
                let frame = pte & ADDR_MASK;
                if crate::pmm::dec_refcount(frame) == 0 {
                    crate::tlb::retire_frame(frame);
                }
            }
        });
        if changed {
            // 逐页 invlpg 已做；其它核在下次 trap 出口冲刷。帧保留 2 s。
            crate::tlb::bump_lazy();
        }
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
            // 第一遍：只校验，绝不改动任何 PTE。
            // 原实现把 `return false` 放在改标志的循环里，中途遇到一个
            // huge/KSHARED 页就会在"前面几页已经改完"的状态下失败 ——
            // mprotect 报错但地址空间权限已被改了一半。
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
                let pte = *(phys_win(e2 & ADDR_MASK) as *const u64).add(idx(virt, 1));
                if pte & PTE_PRESENT == 0 {
                    continue;
                }
                if pte & PTE_KSHARED != 0 {
                    return false;
                }
            }
            // 第二遍：应用权限。校验已全部通过，这里不会再提前返回。
            for page in 0..num_pages {
                let virt = virt_base + page as u64 * PAGE_SIZE as u64;
                let e4 = *(phys_win(pd.phys) as *const u64).add(idx(virt, 4));
                if e4 & PTE_PRESENT == 0 {
                    continue;
                }
                let pdpt = match ensure_table(pd.phys, idx(virt, 4), 4) {
                    Some(t) => t,
                    None => continue,
                };
                let e3 = *(phys_win(pdpt) as *const u64).add(idx(virt, 3));
                if e3 & PTE_PRESENT == 0 {
                    continue;
                }
                let pdt = match ensure_table(pdpt, idx(virt, 3), 3) {
                    Some(t) => t,
                    None => continue,
                };
                let e2 = *(phys_win(pdt) as *const u64).add(idx(virt, 2));
                if e2 & PTE_PRESENT == 0 {
                    continue;
                }
                let pt = match ensure_table(pdt, idx(virt, 2), 2) {
                    Some(t) => t,
                    None => continue,
                };
                let pte_ref = (phys_win(pt) as *mut u64).add(idx(virt, 1));
                let pte = *pte_ref;
                if pte & PTE_PRESENT == 0 {
                    continue; // demand-paging reserve: VMA governs fault-time perms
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
        // 权限变了：发布 TLB epoch，其它核在下次 trap/switch 时整表冲刷；
        // 本核由 bump 立即冲刷。
        crate::tlb::bump();
        for page in 0..num_pages {
            let virt = virt_base + page as u64 * PAGE_SIZE as u64;
            unsafe {
                core::arch::asm!("invlpg [{0}]", in(reg) virt, options(nostack));
            }
        }
    })
    .is_some()
}

/// 释放共享子树时，每个属主各自归还自己在 fork 时为叶帧取得的引用。
/// 只递减、不修改表项（表仍被兄弟进程使用）。
unsafe fn dec_leaf_refs(table_phys: u64, level: u32) {
    let table = phys_win(table_phys) as *const u64;
    for index in 0..512usize {
        let entry = *table.add(index);
        if entry & PTE_PRESENT == 0 || entry & PTE_KSHARED != 0 {
            continue;
        }
        if level >= 2 && entry & PTE_USER == 0 {
            continue; // 内核嫁接子树：fork 未增引用
        }
        if entry & PTE_HUGE != 0 {
            if level == 2 && entry & PTE_SHM != 0 {
                let base = entry & ADDR_MASK;
                if base & (2 * 1024 * 1024 - 1) == 0
                    && base >= 2 * 1024 * 1024
                    && crate::pmm::frame_is_managed_relaxed(base)
                {
                    for page in 0..512 {
                        let frame = base + page * PAGE_SIZE as u64;
                        if crate::pmm::dec_refcount(frame) == 0 {
                            crate::tlb::retire_frame(frame);
                        }
                    }
                }
            }
            continue;
        }
        let child = entry & ADDR_MASK;
        if level == 1 {
            if entry & PTE_USER != 0 && crate::pmm::dec_refcount(child) == 0 {
                crate::tlb::retire_frame(child);
            }
        } else {
            dec_leaf_refs(child, level - 1);
        }
    }
}

unsafe fn free_subtree(table_phys: u64, level: u32) {
    let table = phys_win(table_phys) as *const u64;
    for index in 0..512 {
        if level == 4 && index >= 256 {
            continue;
        }
        let entry = *table.add(index);
        if entry & PTE_PRESENT == 0 {
        // SWAPPED 表项：清理换出槽，释放换出页。
            if entry & PTE_SWAPPED != 0 {
                let slot = ((entry >> 12) & 0xFFFF_FFFF) as u32;
                crate::vmm::drop_slot(slot);
            }
            continue;
        }
        if entry & PTE_KSHARED != 0 {
            continue;
        }
        // fork 后共享的整棵用户子树：本进程只归还叶帧引用；页表帧由
        // 最后一个属主退休（release_shared_table）。绝不能在这里 free。
        if level >= 2 && entry & PTE_TABLE_SHARED != 0 {
            let child = entry & ADDR_MASK;
            dec_leaf_refs(child, level - 1);
            release_shared_table(child, level - 1);
            continue;
        }
        // 非叶层的 supervisor（无 PTE_USER）表项 = 内核嫁接进来的共享结构
        // （identity 2MB 大页拷贝 / MMIO 窗口表），不属于本进程，绝不递归、
        // 绝不 free_frame。本进程自有的中间表项恒带 PTE_USER（create_user_pd
        // 与 ensure_table 都如此写入）。防呆：即使未来再有嫁接漏标
        // PTE_KSHARED，也不会把内核静态表页归还 PMM（2026-10-10 MMIO_PD
        // 被 free 后复用为用户页、map_mmio 写回踩烂 exec#2 代码页的教训）。
        if level >= 2 && entry & PTE_USER == 0 {
            continue;
        }
        if entry & PTE_HUGE != 0 {
            // User page directories inherit kernel identity huge mappings.
            // They have no PTE_SHM marker and must never be returned to PMM.
            if level == 2 && entry & PTE_SHM != 0 {
                let base = entry & ADDR_MASK;
                // 真 extent(map_user_huge_frame)基址恒 2MiB 对齐、≥2MiB 且
                // 落在 PMM 管理 RAM 内;损坏表里的垃圾 HUGE|SHM 条目三者必
                // 缺其一(cjk11 现场 0xbbff → base=0、0xdfdfdfdfdfdffbff →
                // 越界)。照常 dec 512 会把任意无关活帧 drain 到 0 再转手
                // ——偷帧级联的放大器。垃圾只取证,不递减。
                if base & (2 * 1024 * 1024 - 1) != 0
                    || base < 2 * 1024 * 1024
                    || !crate::pmm::frame_is_managed_relaxed(base)
                {
                    crate::idt::serial_hex_line("[VMM] free_subtree garbage shm pde=", entry);
                    continue;
                }
                for page in 0..512 {
                    let frame = base + page * PAGE_SIZE as u64;
                    if crate::pmm::dec_refcount(frame) == 0 {
                        crate::tlb::retire_frame(frame);
                    }
                }
            }
            continue;
        }
        let child = entry & ADDR_MASK;
        if level == 1 {
            if crate::pmm::dec_refcount(child) == 0 {
                // 用户页帧延迟到所有核 TLB 冲刷后再还 PMM。
                crate::tlb::retire_frame(child);
            }
        } else {
            // panic 放大器防线:PRESENT 中间表项指向未对齐/非管理帧 =
            // 损坏表里的垃圾链接(cjk7/cjk11 现场 0xe20004e4ff5b0045 → 子帧
            // 0x4e4ff5b0000≈48TB)。递归会经 phys_win 晚映射任意 phys,首次
            // 访问即 RSVD #PF 整机 panic;free_table_frame 还会错放别人的
            // 帧。垃圾链接只取证,不递归、不释放。
            if child & 0xFFF != 0 || !crate::pmm::frame_is_managed_relaxed(child) {
                crate::idt::serial_hex_line("[VMM] free_subtree garbage link=", entry);
                continue;
            }
            free_subtree(child, level - 1);
            // 延迟释放（§12.13）：另一个核可能仍持有该地址空间的 CR3，
            // 立即回 PMM 会让帧被复用后写坏别人。
            crate::pmm::retire_table_frame(child);
            crate::pmm::count_table_page(-1);
        }
    }
}

pub fn free_user_pd(pd: &UserPageDir) {
    if !pd.is_valid() {
        return;
    }
    // 该地址空间可能刚在别的核上跑过：发布失效事件；叶子帧由
    // free_subtree 挂延迟回收，所有核冲刷后由 pick_next 统一归还。
    crate::tlb::bump();
    unsafe {
        under_kern_pd(|| free_subtree(pd.phys, 4));
    }
    // 根表同样延迟释放（§12.13）。
    crate::pmm::retire_table_frame(pd.phys);
    crate::pmm::count_table_page(-1);
}
