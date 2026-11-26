//! zram 式压缩换出：把不活跃用户页压缩存入内存换出池，
//! 缺页时解压恢复；物理内存压力大时由 `swap_out_pass` 主动触发。
//! 压缩用 LZ4 块格式；换出页用 `PTE_SWAPPED` 标记位记录槽号。
//!
//! # 三段式换出
//!
//! 压缩是 CPU 密集操作（TCG 下更慢），绝不能发生在进程表写门内。因此
//! `swap_out_pass` 拆成三个阶段：
//!
//! 1. **收集（持进程表写门）**：只遍历页表挑候选页，记下 pid / 页目录物理
//!    地址 / 虚拟地址 / 帧号。不做压缩、不分配换出槽。这是短临界区。
//! 2. **压缩（不持任何进程表锁）**：读页内容、LZ4 压缩、分配换出槽与压缩帧。
//!    此段耗时最长，与 fork/exec/reap 完全并行。
//! 3. **提交（重新持写门）**：逐页重验快照仍然成立（同一 pid、同一页目录、
//!    VMA 仍可换出、PTE 仍指向同一帧），成立才改 PTE 为 SWAPPED 并
//!    `dec_refcount` 源帧；否则丢弃该槽回滚。
//!
//! 阶段 1→3 之间进程可能退出、页可能被 COW/munmap。阶段 3 的重验把这类
//! 竞态都吞掉：最坏只是白压缩一页。页表帧在 `free_user_pd` 后还要过 2 s
//! 宽限（`pmm::retire_table_frame`）才可能被复用，远长于一次 pass 的压缩
//! 时间，所以重验读页表不会踩到已复用的帧。
use super::lz4;
use super::{
    leaf_pte_ptr, phys_win, vma_find, UserPageDir, PTE_COW, PTE_HUGE, PTE_KSHARED, PTE_NX,
    PTE_PRESENT, PTE_SHM, PTE_USER, PTE_WRITABLE, VMA_PINNED, ADDR_MASK,
};
use crate::pmm::{self, PhysAddr, PAGE_SIZE};
use crate::process::{ProcState, Process};
use crate::sync::SpinLock;

pub const PTE_SWAPPED: u64 = 1 << 51;
/// SWAPPED PTE 位布局：高半区存换出槽号（`slot << 12`），PRESENT=0；
/// 原页标志（NX/W）由缺页路径按 VMA 重新推导。

const SLOT_COUNT: usize = 2048;
const PASS_LIMIT: usize = 256;

// -----------------------------------------------------------------------
// 水线与后台回收
//
// 换出不再只由缺页/SYS_SWAPOUT 被动触发：调度器空闲路径每秒检查若干次
// 物理内存水线，低于低水位才执行一轮三段式 pass，回到高水位即停。
// 这样内存压力上升时先由空闲 CPU 消化，而不是等分配路径失败。
// -----------------------------------------------------------------------
const WATERMARK_DIV_LOW: usize = 32; // 低水位 = 总帧 / 32（≈3.1%）
const WATERMARK_DIV_HIGH: usize = 16; // 高水位 = 总帧 / 16（≈6.3%）
const WATERMARK_MIN_FRAMES: usize = 512; // 小内存机保底 2 MiB
const RECLAIM_INTERVAL_TICKS: u64 = 20; // 低水位：至少 200 ms 一次
const RECLAIM_CRITICAL_TICKS: u64 = 5; // 危急：50 ms 一次

static RECLAIM_RUNNING: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);
static LAST_RECLAIM_TICKS: core::sync::atomic::AtomicU64 =
    core::sync::atomic::AtomicU64::new(0);
static RECLAIM_PASSES: core::sync::atomic::AtomicU64 =
    core::sync::atomic::AtomicU64::new(0);
static RECLAIM_PAGES: core::sync::atomic::AtomicU64 =
    core::sync::atomic::AtomicU64::new(0);
static LOW_WATER_LOGGED: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

fn watermarks() -> (usize, usize) {
    let total = pmm::total_kb() * 1024 / PAGE_SIZE;
    let low = (total / WATERMARK_DIV_LOW).max(WATERMARK_MIN_FRAMES);
    let high = (total / WATERMARK_DIV_HIGH).max(low + WATERMARK_MIN_FRAMES);
    (low, high)
}

/// 空闲路径调用：低于低水位时执行一轮换出；高水位以上立即返回。
///
/// 允许多核并发调用，但同一时刻只有一个 pass（`RECLAIM_RUNNING`），
/// 且用 ticks 做速率限制。函数可能睡眠/分配，因此只允许在进程上下文
/// （调度器 idle 循环）调用，不能在 IRQ 里调用。
pub fn reclaim_if_low() {
    let now = crate::time::ticks();
    let last = LAST_RECLAIM_TICKS.load(core::sync::atomic::Ordering::Relaxed);
    let free = pmm::free_kb() * 1024 / PAGE_SIZE;
    let (low, high) = watermarks();
    if free >= high {
        return;
    }
    // 水线判断在读 free 之后再做一次，避免刚被其它核填满还硬跑。
    let interval = if free < low / 2 {
        RECLAIM_CRITICAL_TICKS
    } else {
        RECLAIM_INTERVAL_TICKS
    };
    if now.saturating_sub(last) < interval {
        return;
    }
    // 只有一个核能刷新时间戳并进入 pass。
    if LAST_RECLAIM_TICKS
        .compare_exchange(
            last,
            now,
            core::sync::atomic::Ordering::AcqRel,
            core::sync::atomic::Ordering::Relaxed,
        )
        .is_err()
    {
        return;
    }
    if free >= low {
        return;
    }
    if RECLAIM_RUNNING
        .compare_exchange(
            false,
            true,
            core::sync::atomic::Ordering::AcqRel,
            core::sync::atomic::Ordering::Relaxed,
        )
        .is_err()
    {
        return;
    }
    let (used, cap, _) = pool_stats();
    if cap == 0 || used >= cap {
        // 换出池已满：再换也没有落点。低频记一次，避免每 50 ms 刷屏。
        if !LOW_WATER_LOGGED.swap(true, core::sync::atomic::Ordering::Relaxed) {
            crate::diag::emit(crate::diag::Domain::Mm, 32, free as u64, cap as u64, 0);
        }
        RECLAIM_RUNNING.store(false, core::sync::atomic::Ordering::Release);
        return;
    }
    if !LOW_WATER_LOGGED.swap(true, core::sync::atomic::Ordering::Relaxed) {
        crate::diag::emit(crate::diag::Domain::Mm, 31, free as u64, low as u64, high as u64);
    }
    let freed = swap_out_pass();
    RECLAIM_PASSES.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    RECLAIM_PAGES.fetch_add(freed as u64, core::sync::atomic::Ordering::Relaxed);
    RECLAIM_RUNNING.store(false, core::sync::atomic::Ordering::Release);
    // 回到高水位后重置日志门，下一次压力周期还能看到一条现场。
    if pmm::free_kb() * 1024 / PAGE_SIZE >= high {
        LOW_WATER_LOGGED.store(false, core::sync::atomic::Ordering::Relaxed);
    }
}

/// (已用槽, 槽上限, 后台 pass 次数, 后台换出页数)。
pub fn reclaim_stats() -> (usize, usize, u64, u64) {
    let (used, _, cap) = pool_stats();
    (
        used,
        cap,
        RECLAIM_PASSES.load(core::sync::atomic::Ordering::Relaxed),
        RECLAIM_PAGES.load(core::sync::atomic::Ordering::Relaxed),
    )
}

#[derive(Clone, Copy)]
struct Slot {
    data: PhysAddr,
    len: usize,
    in_use: bool,
}

const EMPTY_SLOT: Slot = Slot { data: 0, len: 0, in_use: false };
static mut SLOTS: [Slot; SLOT_COUNT] = [EMPTY_SLOT; SLOT_COUNT];
static mut POOL_FRAMES: usize = 0;
static mut POOL_MAX_FRAMES: usize = 0;

/// 换出池保护。
///
/// `swap_out_pass` 的收集/压缩/提交三段各自短暂持锁；`swap_in` /
/// `drop_slot` 会从别的 CPU 的缺页或进程退出路径并发进入。没有这把锁时
/// 槽位会被撕裂（data 来自旧条目、len/in_use 来自新条目）→ 把陈旧长度
/// 解压进用户页，或把已重新分配给别人的帧再 free 一次。
///
/// 锁序：PROCS(2) → SWAP → PMM(3)。压缩段只短暂持 SWAP 登记槽位，
/// 不在持锁期间做压缩或分配。
static SWAP_LOCK: SpinLock<()> = SpinLock::new(());

/// 阶段 1 的候选页快照。
#[derive(Clone, Copy)]
struct Candidate {
    pid: u32,
    pd_phys: u64,
    virt: u64,
    frame: u64,
}

const EMPTY_CANDIDATE: Candidate = Candidate {
    pid: 0,
    pd_phys: 0,
    virt: 0,
    frame: 0,
};

/// 阶段 2 的成果：已在池里登记好的压缩槽，等待阶段 3 提交或回滚。
#[derive(Clone, Copy)]
struct Prepared {
    cand: Candidate,
    slot: u32,
}

const EMPTY_PREPARED: Prepared = Prepared { cand: EMPTY_CANDIDATE, slot: 0 };

fn pool_ready() {
    unsafe {
        if POOL_MAX_FRAMES == 0 {
            let total = pmm::total_kb() * 1024 / PAGE_SIZE;
            POOL_MAX_FRAMES = (total / 4).max(256);
        }
    }
}

/// 分配一个换出槽并计入池占用量；池达到上限或槽位耗尽时返回 None。
fn alloc_slot() -> Option<u32> {
    pool_ready();
    let _g = SWAP_LOCK.lock();
    unsafe {
        if POOL_FRAMES >= POOL_MAX_FRAMES {
            return None;
        }
        for i in 1..SLOT_COUNT {
            if !SLOTS[i].in_use {
                SLOTS[i].in_use = true;
                // 从分配那一刻起就计入池占用量：这样 free_slot_locked 的
                // 递减永远与分配平衡（预压缩但未提交就回滚的槽也走同一条
                // 释放路径），且池上限在唯一的分配点原子生效。
                POOL_FRAMES += 1;
                return Some(i as u32);
            }
        }
    }
    None
}

/// 释放换出槽：回收压缩块占用的物理帧。
pub fn drop_slot(slot: u32) {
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

/// 可换出页判定：普通匿名/私有用户叶页（非 COW/共享/大页/已换出）。
#[inline]
fn evictable(e: u64) -> bool {
    e & PTE_PRESENT != 0
        && e & PTE_USER != 0
        && e & PTE_COW == 0
        && e & PTE_SHM == 0
        && e & PTE_KSHARED == 0
        && e & PTE_HUGE == 0
}

/// POSIX mlock 的**页粒度**锁定：命中 locked 区间的页不换出
/// （VMA_PINNED 只覆盖 mlockall 的整段）。
fn page_is_locked(proc: &Process, page: u64) -> bool {
    !proc.locked.is_empty() && proc.locked.iter().any(|&(s, e)| page >= s && page < e)
}

/// 页当前是否仍允许换出（阶段 3 重验用；mlock/munmap 可能发生在压缩期间）。
fn still_evictable(proc: &Process, page: u64) -> bool {
    match vma_find(&proc.vmas, page) {
        Some(v) => v.prot & VMA_PINNED == 0 && !page_is_locked(proc, page),
        None => false,
    }
}

/// 阶段 1：持进程表写门，只挑候选页。
fn collect_candidates(procs: &[Process], out: &mut [Candidate]) -> usize {
    let mut n = 0usize;
    'scan: for proc in procs.iter() {
        if proc.state != ProcState::Running && proc.state != ProcState::Sleeping {
            continue;
        }
        if !proc.page_dir.is_valid() {
            continue;
        }
        let pd_phys = proc.page_dir.phys;
        for vma in proc.vmas.iter() {
            if vma.prot & VMA_PINNED != 0 {
                continue;
            }
            let mut page = vma.base;
            while page < vma.end {
                if n >= out.len() {
                    break 'scan;
                }
                if page_is_locked(proc, page) {
                    page += PAGE_SIZE as u64;
                    continue;
                }
                let pte = unsafe { leaf_pte_ptr(pd_phys, page).map(|p| *p) };
                if let Some(e) = pte {
                    if evictable(e) {
                        out[n] = Candidate {
                            pid: proc.pid,
                            pd_phys,
                            virt: page,
                            frame: e & ADDR_MASK,
                        };
                        n += 1;
                    }
                }
                page += PAGE_SIZE as u64;
            }
        }
    }
    n
}

/// 阶段 2：**不持进程表锁**，读页内容、压缩、分配并登记换出槽。
fn prepare_slots(cands: &[Candidate], out: &mut [Prepared]) -> usize {
    let mut n = 0usize;
    for c in cands {
        if n >= out.len() {
            break;
        }
        let Some(slot) = alloc_slot() else {
            // 池满 / 槽位耗尽：停止本轮，已就绪的交给阶段 3。
            break;
        };
        let Some(dst) = pmm::alloc_kind(pmm::FrameKind::Any) else {
            free_slot(slot);
            crate::dmesg::log(crate::dmesg::LOG_ERR, "[swap] swap-out alloc_kind failed");
            break;
        };
        // 源帧在阶段 1→2 之间可能已被释放并被 PMM 重新分配给我们：此时
        // src/dst 是同一块物理内存，压缩/拷贝会自踩。直接放弃这一页
        // （阶段 3 的 PTE 重验本来也会拒绝它）。
        if dst == c.frame {
            free_slot(slot);
            continue;
        }
        let src = unsafe { core::slice::from_raw_parts(phys_win(c.frame), PAGE_SIZE) };
        // 压缩结果直接写进目标帧；不可压缩（或失败）时退化成整页原样拷贝。
        let scratch = unsafe { core::slice::from_raw_parts_mut(phys_win(dst), PAGE_SIZE) };
        let clen = lz4::compress_max(src, scratch, PAGE_SIZE);
        let len = if clen == 0 || clen >= PAGE_SIZE {
            scratch.copy_from_slice(src);
            PAGE_SIZE
        } else {
            clen
        };
        {
            let _g = SWAP_LOCK.lock();
            unsafe {
                SLOTS[slot as usize] = Slot { data: dst, len, in_use: true };
            }
        }
        out[n] = Prepared { cand: *c, slot };
        n += 1;
    }
    n
}

/// 阶段 3：持写门重验并提交；任何一页失效就回滚它的槽。
fn commit_evictions(procs: &mut [Process], prepared: &[Prepared]) -> (usize, bool) {
    let mut freed = 0usize;
    let mut retired = false;
    for p in prepared {
        let mut committed = false;
        if let Some(proc) = procs.iter().find(|x| x.pid == p.cand.pid) {
            if proc.page_dir.is_valid()
                && proc.page_dir.phys == p.cand.pd_phys
                && still_evictable(proc, p.cand.virt)
            {
                if let Some(pp) = unsafe { super::user::private_leaf_pte(p.cand.pd_phys, p.cand.virt) } {
                    // 硬件可能在这段时间里置 A/D 位，所以只比较帧号与
                    // 决定"可换出"的位，不要求整个 PTE 逐字节相等。
                    let e = unsafe { *pp };
                    if e & ADDR_MASK == p.cand.frame && evictable(e) {
                        unsafe {
                            *pp = PTE_SWAPPED | ((p.slot as u64) << 12);
                            core::arch::asm!(
                                "invlpg [{0}]",
                                in(reg) p.cand.virt,
                                options(nostack)
                            );
                        }
                        if crate::pmm::dec_refcount(p.cand.frame) == 0 {
                            crate::tlb::retire_frame(p.cand.frame);
                            retired = true;
                        }
                        // 槽在 alloc_slot 时已计入 POOL_FRAMES，这里只登记
                        // “已提交”这一事实（计数无需再变）。
                        freed += 1;
                        committed = true;
                    }
                }
            }
        }
        if !committed {
            // 页面在压缩期间变了（COW/unmap/退出/mlock）：丢弃预压缩结果。
            drop_slot(p.slot);
        }
    }
    (freed, retired)
}

/// 强制换出一轮：收集（持写门）→ 压缩（无进程表锁）→ 提交（持写门）。
/// 返回本轮真正换出的页数。
///
/// **调用方不得持有进程表门/锁**：函数自己会在阶段 1/3 取写门。
pub fn swap_out_pass() -> usize {
    let mut cands = [EMPTY_CANDIDATE; PASS_LIMIT];
    let nc = crate::process::with_table(|procs| collect_candidates(procs, &mut cands));
    if nc == 0 {
        return 0;
    }

    let mut prepared = [EMPTY_PREPARED; PASS_LIMIT];
    let np = prepare_slots(&cands[..nc], &mut prepared);
    if np == 0 {
        return 0;
    }

    let (freed, retired) =
        crate::process::with_table(|procs| commit_evictions(procs, &prepared[..np]));
    if retired {
        // PTE 已改成 SWAPPED：发布失效事件；源帧已在 50 ms 宽限队列里。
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

/// 缺页恢复：从换出槽读回解压，重装 PTE 并恢复原标志。
pub fn swap_in(pd: &UserPageDir, virt: u64, pte: u64, writable: bool, exec: bool) -> bool {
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
    if writable {
        flags |= PTE_WRITABLE;
    }
    if !exec {
        flags |= PTE_NX;
    }
    match unsafe { super::user::private_leaf_pte(pd.phys, virt) } {
        Some(p) => {
            crate::pmm::inc_refcount(frame);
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
