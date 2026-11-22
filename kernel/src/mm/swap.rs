//! zram 式压缩换出：把不活跃用户页压缩存入内存换出池，
//! 缺页时解压恢复；物理内存压力大时由 swap_out_pass 主动触发。
//!   压缩用 LZ4 块格式；换出页用 PTE_SWAPPED 标记位记录槽号。
use super::lz4;
use super::{
    leaf_pte_ptr, phys_win, UserPageDir, PTE_COW, PTE_HUGE, PTE_KSHARED, PTE_NX,
    PTE_PRESENT, PTE_SHM, PTE_USER, PTE_WRITABLE, ADDR_MASK,
};
use crate::pmm::{self, PhysAddr, PAGE_SIZE};
use crate::process::{ProcState, Process};
use crate::sync::SpinLock;

pub const PTE_SWAPPED: u64 = 1 << 51;
/// SWAPPED PTE 位布局：高位存换出槽号，低位保留原页标志（NX/W/PWT/PCD）。

const SLOT_COUNT: usize = 2048;
const PASS_LIMIT: usize = 256;
/// 缺页恢复时按槽号读回解压，重装 PTE 并恢复原标志。

#[derive(Clone, Copy)]
struct Slot {
    data: PhysAddr,
    /// 换出扫描：遍历进程页表，挑冷页压缩写入换出池。
    len: usize,
    in_use: bool,
}

const EMPTY_SLOT: Slot = Slot { data: 0, len: 0, in_use: false };
static mut SLOTS: [Slot; SLOT_COUNT] = [EMPTY_SLOT; SLOT_COUNT];
static mut POOL_FRAMES: usize = 0;
static mut POOL_MAX_FRAMES: usize = 0;

static mut COMP_BUF: [u8; PAGE_SIZE + PAGE_SIZE / 255 + 16] = [0u8; PAGE_SIZE + PAGE_SIZE / 255 + 16];
/// 换出扫描入口（见模块文档）。

/// 换出池保护。
///
/// `swap_out_pass` 只由缺页路径在持有进程表锁时调用（自身串行），但
/// `swap_in` / `drop_slot` 会从别的 CPU 的缺页或进程退出路径并发进入。
/// 没有这把锁时槽位会被撕裂（data 来自旧条目、len/in_use 来自新条目）
/// → 把陈旧长度解压进用户页，或把已重新分配给别人的帧再 free 一次。
///
/// 锁序：PROCS(2) → SWAP → PMM(3)。
static SWAP_LOCK: SpinLock<()> = SpinLock::new(());

fn pool_ready() {
    unsafe {
        if POOL_MAX_FRAMES == 0 {
            let total = pmm::total_kb() * 1024 / PAGE_SIZE;
            POOL_MAX_FRAMES = (total / 4).max(256);
        }
    }
}

fn alloc_slot() -> Option<u32> {
    let _g = SWAP_LOCK.lock();
    unsafe {
        for i in 1..SLOT_COUNT {
            if !SLOTS[i].in_use {
                SLOTS[i].in_use = true;
                return Some(i as u32);
            }
        }
    }
    None
}

pub fn drop_slot(slot: u32) {
/// 缺页恢复：从换出槽读回解压，重装 PTE 并恢复原标志。
    let _g = SWAP_LOCK.lock();
    unsafe { free_slot_locked(slot) };
}

fn free_slot(slot: u32) {
    let _g = SWAP_LOCK.lock();
    unsafe { free_slot_locked(slot) };
}

/// 调用方必须已持有 `SWAP_LOCK`。
unsafe fn free_slot_locked(slot: u32) {
    unsafe {
        let i = slot as usize;
        if i < SLOT_COUNT && SLOTS[i].in_use {
            pmm::free_frame(SLOTS[i].data);
            SLOTS[i] = EMPTY_SLOT;
            if POOL_FRAMES > 0 {
                POOL_FRAMES -= 1;
            }
        }
    }
}

/// 池里当前有多少个槽在用。用于判断"是否值得走换出页相关的重活"。
pub fn pool_used_slots() -> usize {
    let _g = SWAP_LOCK.lock();
    unsafe {
        let mut n = 0usize;
        for i in 1..SLOT_COUNT {
            if SLOTS[i].in_use {
                n += 1;
            }
        }
        n
    }
}

pub fn swap_out_pass(procs: &mut [Process]) -> usize {
/// 释放换出槽：回收压缩块占用的物理帧。
    pool_ready();
    let mut freed = 0usize;
    let mut retired = false;
    'outer: for proc in procs.iter() {
        if proc.state != ProcState::Running && proc.state != ProcState::Sleeping {
            continue;
        }
        if !proc.page_dir.is_valid() {
            continue;
        }
        let pd = proc.page_dir;
        for vma in proc.vmas.iter() {
            if freed >= PASS_LIMIT {
                break 'outer;
            }
            if vma.prot & crate::vmm::VMA_PINNED != 0 {
                continue;
            }
            // 遍历页表项，识别可换出的冷页。
            let mut page = vma.base;
            // 跳过不可换出页（内核/共享/PIN）。
            while page < vma.end {
                if freed >= PASS_LIMIT {
                    break 'outer;
                }
                // POSIX mlock 的**页粒度**：命中 locked 区间的页不换出
                // （VMA_PINNED 只覆盖 mlockall 的整段）。
                if !proc.locked.is_empty()
                    && proc.locked.iter().any(|&(s, e)| page >= s && page < e)
                {
                    page += PAGE_SIZE as u64;
                    continue;
                }
                unsafe {
                // 压缩页内容到换出缓冲。
                    if POOL_FRAMES >= POOL_MAX_FRAMES {
                        break 'outer;
                    }
                }
                let pte = unsafe { leaf_pte_ptr(pd.phys, page).map(|p| *p) };
                let Some(e) = pte else {
                    page += PAGE_SIZE as u64;
                    continue;
                };
                if e & PTE_PRESENT != 0
                    && e & PTE_USER != 0
                    && e & PTE_COW == 0
                    && e & PTE_SHM == 0
                    && e & PTE_KSHARED == 0
                    && e & PTE_HUGE == 0
                {
                    let frame = e & ADDR_MASK;
                    let src = unsafe { core::slice::from_raw_parts(phys_win(frame), PAGE_SIZE) };
                    // 写入换出槽，记录槽号到 PTE_SWAPPED。
let clen = { let comp = unsafe { core::slice::from_raw_parts_mut(COMP_BUF.as_mut_ptr(), COMP_BUF.len()) }; let c = lz4::compress_max(src, comp, PAGE_SIZE); if c == 0 || c >= PAGE_SIZE { PAGE_SIZE } else { c } }; // lz4 compressed when beneficial: adversarial pages degrade and are slow under TCG
                    let slot_opt = alloc_slot();
                    if let Some(slot) = slot_opt {
                        if let Some(dst) = pmm::alloc_kind(pmm::FrameKind::Any) {
                            let d = unsafe {
                                core::slice::from_raw_parts_mut(phys_win(dst), clen)
                            };
                                if clen < PAGE_SIZE {
                                    let comp = unsafe { core::slice::from_raw_parts(COMP_BUF.as_ptr(), clen) };
                                    d.copy_from_slice(comp);
                                } else {
                                    d.copy_from_slice(src); // verbatim frame
                                }
                            unsafe { SLOTS[slot as usize] = Slot { data: dst, len: clen, in_use: true }; }
                            // 已换出页：跳过或合并处理。
                            let p = unsafe { leaf_pte_ptr(pd.phys, page) };
                            // 置 SWAPPED 位并写入槽号。
                            if freed % 512 == 0 {
                            }
                            if let Some(pp) = p {
                                unsafe {
                                    *pp = PTE_SWAPPED | ((slot as u64) << 12);
                                    core::arch::asm!(
                                        "invlpg [{0}]",
                                        in(reg) page,
                                        options(nostack)
                                    );
                                }
                                if crate::pmm::dec_refcount(frame) == 0 {
                                // 解压恢复页内容。
                                    crate::tlb::retire_frame(frame);
                                    retired = true;
                                }
                                unsafe { POOL_FRAMES += 1; }
                                freed += 1;
                            } else {
                                unsafe { SLOTS[slot as usize] = EMPTY_SLOT; }
                                // 重装 PTE，恢复原 NX/W 标志。
                                pmm::free_frame(dst);
                            }
                        } else {
                            unsafe { SLOTS[slot as usize] = EMPTY_SLOT; }
                                crate::dmesg::log(crate::dmesg::LOG_ERR, "[swap] swap-out alloc_kind failed");
                            // 释放换出槽。
                        }
                    }
                }
                page += PAGE_SIZE as u64;
            }
        }
    }
    if retired {
        // PTE 已全部改成 SWAPPED：发布失效事件；帧已在 50 ms 宽限队列里。
        crate::tlb::bump_lazy();
    }
    freed
}

/// fork 前把父进程所有换出页换回内存。
///
/// `clone_subtree` 以 `PTE_PRESENT` 判定"已映射",而换出页是
/// `PRESENT=0 | SWAPPED=1`。不先换回的话这些 VA 在子进程里变成完全
/// 未映射,首次访问走需求分页拿到一块全新的零页 —— fork 后子进程读到
/// 零而不是父进程的数据(静默数据损坏)。
///
/// **只在池里确实有换出页时才走这条重活**：常规场景(没有任何页被换出)
/// 直接返回,既省掉一次全页表遍历,也避免在 fork 热路径上引入额外行为。
pub fn swap_in_all(pd: &UserPageDir) -> bool {
    if !pd.is_valid() {
        return true;
    }
    if pool_used_slots() == 0 {
        return true;
    }
    unsafe { super::under_kern_pd(|| swap_in_all_walk(pd)) }
}

fn swap_in_all_walk(pd: &UserPageDir) -> bool {
    unsafe {
        for i4 in 0..256usize {
            let e4 = *(phys_win(pd.phys) as *const u64).add(i4);
            if e4 & PTE_PRESENT == 0 {
                continue;
            }
            for i3 in 0..512usize {
                let e3 = *(phys_win(e4 & ADDR_MASK) as *const u64).add(i3);
                if e3 & PTE_PRESENT == 0 || e3 & PTE_HUGE != 0 {
                    continue;
                }
                for i2 in 0..512usize {
                    let e2 = *(phys_win(e3 & ADDR_MASK) as *const u64).add(i2);
                    if e2 & PTE_PRESENT == 0 || e2 & PTE_HUGE != 0 {
                        continue;
                    }
                    for i1 in 0..512usize {
                        let pte = *(phys_win(e2 & ADDR_MASK) as *const u64).add(i1);
                        if pte & PTE_SWAPPED == 0 {
                            continue;
                        }
                        let virt = ((i4 as u64) << 39)
                            | ((i3 as u64) << 30)
                            | ((i2 as u64) << 21)
                            | ((i1 as u64) << 12);
                        let writable = pte & PTE_WRITABLE != 0;
                        let exec = pte & PTE_NX == 0;
                        if !swap_in(pd, virt, pte, writable, exec) {
                            return false;
                        }
                    }
                }
            }
        }
    }
    true
}

pub fn swap_in(pd: &UserPageDir, virt: u64, pte: u64, writable: bool, exec: bool) -> bool {
/// 换出扫描入口。
    let slot = ((pte >> 12) & 0xFFFF_FFFF) as u32;
    if slot == 0 {
        crate::dmesg::log(crate::dmesg::LOG_WARN, "[swap] swap-in: bad slot 0");
        return false;
    }
    // 槽位在解压期间必须稳定(见 SWAP_LOCK 的注释)。
    let _g = SWAP_LOCK.lock();
    let frame = match pmm::alloc_kind(pmm::FrameKind::Any) {
        Some(f) => f,
        None => {
            crate::dmesg::log(crate::dmesg::LOG_ERR, "[swap] swap-in: alloc failed");
            return false;
        }
    };
    let ok = unsafe {
        let i = slot as usize;
        if i >= SLOT_COUNT || !SLOTS[i].in_use {
            crate::dmesg::log(crate::dmesg::LOG_WARN, "[swap] swap-in: bad slot idx");
            pmm::free_frame(frame);
            return false;
        }
        // 先把目标帧清零:解压流若短于 PAGE_SIZE,未覆盖的尾部绝不能
        // 把上一任占用者的物理内存(内核堆/页表/别的进程数据)泄露给
        // 用户页。
        let dst = core::slice::from_raw_parts_mut(phys_win(frame), PAGE_SIZE);
        dst.fill(0);
        if SLOTS[i].len >= PAGE_SIZE {
            // verbatim frame (lz4 disabled): direct copy
            let s = core::slice::from_raw_parts(phys_win(SLOTS[i].data), PAGE_SIZE);
            dst.copy_from_slice(s);
            true
        } else {
            let comp = core::slice::from_raw_parts(phys_win(SLOTS[i].data), SLOTS[i].len);
            lz4::decompress(comp, dst)
        }
    };
    if !ok {
        crate::dmesg::log(crate::dmesg::LOG_ERR, "[swap] swap-in: decompress failed");
        pmm::free_frame(frame);
        return false;
    }
    // 槽内容已读入内存,回收它(仍持锁:释放的帧不能被并发 swap_in 复用)。
    unsafe { free_slot_locked(slot) };
    drop(_g);
    let mut flags = PTE_PRESENT | PTE_USER;
    // 压缩页内容到换出缓冲。
    if writable {
        flags |= PTE_WRITABLE;
    }
    if !exec {
        flags |= PTE_NX;
    }
    match unsafe { leaf_pte_ptr(pd.phys, virt) } {
        Some(p) => {
            // 页已换出：按槽号恢复。
            crate::pmm::inc_refcount(frame);
            // free 换出槽：回收压缩块物理帧。
            unsafe {
                *p = flags | frame;
                core::arch::asm!("invlpg [{0}]", in(reg) virt, options(nostack));
            }
            // 其它核可能缓存了该页的 SWAPPED/not-present 项：发布 epoch，
            // 让它们在下次 trap 出口整表冲刷，避免重复换入/误判缺页。
            crate::tlb::bump();
            true
        }
        None => {
            pmm::free_frame(frame);
            false
        }
    }
}

pub fn pool_stats() -> (usize, usize, usize) {
/// 释放换出槽。
    pool_ready();
    let _g = SWAP_LOCK.lock();
    let mut used_slots = 0usize;
    unsafe {
        for i in 1..SLOT_COUNT {
            if SLOTS[i].in_use {
                used_slots += 1;
            }
        }
        (used_slots, POOL_FRAMES, POOL_MAX_FRAMES)
    }
}
