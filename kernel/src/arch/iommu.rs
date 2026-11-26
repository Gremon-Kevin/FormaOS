// kernel/src/arch/iommu.rs — VT-d（Intel IOMMU）最小域初始化。
//
// 当前阶段（N1a）：
//   * root/context 表全设备 identity（AW=1 / 39-bit / 3-level SLPT）；
//   * identity SLPT 用 1 GiB 页覆盖 0–64 GiB；
//   * 启用 TE 后现有 AHCI/USB/virtio DMA 语义不变（已经 hello/fpm 回归）。
//
// QEMU 需要：intel-iommu,intremap=off,eim=off + caching-mode=on。
// 下一步：为单个 BDF 建受限域（独立 SLPT/DID），再暴露用户驱动原语。

use crate::pmm::{self, FrameKind};
use crate::sync::SpinLock;
use crate::vmm;

const REG_CAP: usize = 0x08;
const REG_GCMD: usize = 0x18;
const REG_GSTS: usize = 0x1C;
const REG_RTADDR: usize = 0x20;

const GCMD_TE: u32 = 1 << 31;
const GCMD_SRTP: u32 = 1 << 30;
const GSTS_TES: u32 = 1 << 31;
const GSTS_RTPS: u32 = 1 << 30;

const PAGE: usize = 4096;
const LOW_LIMIT: u64 = 0x1_0000_0000; // 4 GiB
/// 二级页表项：P=1, W=1；1 GiB 页再加 PS(bit7)。
const SLPT_RW: u64 = 0x3;
const SLPT_PS_1G: u64 = 0x80;
/// PD 层大页（2 MiB）的 PS 位与 1 GiB 相同（bit7）。
const SLPT_PS_2M: u64 = 0x80;
/// Context entry：P=1, T=00b（legacy 二级翻译）。
const CTX_LOW: u64 = 0x1;
/// Context entry 高 64 位：DID 在 bits 23:8，AW 在 bits 2:0。
///
/// **AW 必须与页表层级一致**（VT-d / QEMU `VTD_CE_AW_*`）：
/// 1 = 39-bit/3-level（PDPT→PD→PT），2 = 48-bit/4-level，3 = 57-bit/5-level。
/// 本文件建的是 3-level；旧实现把 AW 写成 bits 18:16 且值为 0，QEMU 按
/// "2-level" 走表，所有受限域的 DMA 都在第一级表项处 fault（netdrv
/// `iommu_platform=on` 下 ready 但一个包都发不出去）。
const CTX_AW_3LVL: u64 = 1; // bits 2:0，39-bit/3-level
const CTX_HIGH: u64 = (1 << 8) | CTX_AW_3LVL; // DID=1（identity 域）

/// 已映射的 VT-d 寄存器窗口（poll_faults 复用，避免重复 map）。
static IOMMU_REGS: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);
/// 每个总线一张 context 表（init 时分配并填充 identity）。
static CTX_TABLES: SpinLock<[u64; 256]> = SpinLock::new([0; 256]);

/// 周期读取故障状态。FSTS 变化时解析 fault record（最多 2 条）：
///   * 低 64 位：bits 11:0 = reason，bit12 = P，bits 47:32 = SID（BDF）；
///   * 高 64 位：触发故障的 IOVA。
///
/// **只读不写 FRCD**：寄存器偏移若与实现不符，读错最多是诊断失真，写错会
/// 踩到别的寄存器。清 FSTS（0x34）已足够让下一次故障重新上报；同一组
/// (FSTS, record) 只报一次，避免每 tick 刷屏。
pub fn poll_faults() {
    static REPORTED: SpinLock<(u32, u64, u64)> = SpinLock::new((0, 0, 0));
    static EMITS: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
    let regs = IOMMU_REGS.load(core::sync::atomic::Ordering::Relaxed) as *mut u8;
    if regs.is_null() {
        return;
    }
    let fsts = unsafe { read32(regs, 0x34) };
    if fsts == 0 {
        return;
    }
    // fault record 的偏移来自 CAP.FRO(bits 24..34，单位 16B)，
    // 条数来自 CAP.NFR(bits 40..48，值 = 条数-1)。旧实现读 0x60 是错的。
    let cap = unsafe { read64(regs, 0x08) };
    let fro = ((cap >> 24) & 0x3ff) as usize;
    let nfr = (((cap >> 40) & 0xff) as usize + 1).min(8);
    let mut first_low = 0u64;
    let mut first_addr = 0u64;
    let mut found = false;
    for i in 0..nfr {
        let base = fro * 16 + i * 16;
        let low = unsafe { read64(regs, base) };
        if low & (1 << 12) == 0 {
            continue; // P=0：该记录为空
        }
        let addr = unsafe { read64(regs, base + 8) };
        if !found {
            first_low = low;
            first_addr = addr;
            found = true;
        }
        // 限次：垃圾记录也只留前 16 条。
        if EMITS.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 16 {
            let sid = (low >> 32) & 0xffff;
            let reason = low & 0xfff;
            crate::diag::emit(crate::diag::Domain::Mm, 12, sid, reason, addr);
        }
    }
    let mut last = REPORTED.lock();
    if *last != (fsts, first_low, first_addr) {
        *last = (fsts, first_low, first_addr);
        unsafe { write32(regs, 0x34, 0xFFFF_FFFF) };
    }
}

unsafe fn read32(regs: *mut u8, off: usize) -> u32 {
    core::ptr::read_volatile(regs.add(off) as *const u32)
}
unsafe fn write32(regs: *mut u8, off: usize, value: u32) {
    core::ptr::write_volatile(regs.add(off) as *mut u32, value);
}
unsafe fn write64(regs: *mut u8, off: usize, value: u64) {
    core::ptr::write_volatile(regs.add(off) as *mut u64, value);
}

unsafe fn read64(regs: *mut u8, off: usize) -> u64 {
    core::ptr::read_volatile(regs.add(off) as *const u64)
}

fn wait_bit(regs: *mut u8, off: usize, bit: u32) -> bool {
    for _ in 0..1_000_000 {
        if unsafe { read32(regs, off) } & bit != 0 {
            return true;
        }
        core::hint::spin_loop();
    }
    false
}

fn zero_page(phys: u64) {
    unsafe {
        core::ptr::write_bytes(vmm::phys_win(phys), 0, PAGE);
    }
}

/// 初始化 VT-d：root/context 全 passthrough 后启用 TE。
/// 失败时保持翻译关闭（fail-open 以保启动；netdrv 自己 fail-closed）。
pub fn init() {
    let base = crate::acpi::iommu_drhd_base();
    if base == 0 {
        crate::println!("[IOMMU] VT-d: no DRHD, translation stays off");
        return;
    }
    let cap = crate::acpi::iommu_cap();
    if cap == 0 || cap == u64::MAX {
        crate::println!("[IOMMU] VT-d: CAP unreadable, translation stays off");
        return;
    }
    let regs = vmm::map_mmio_persistent(base);
    IOMMU_REGS.store(regs as usize, core::sync::atomic::Ordering::Relaxed);
    // 已被固件/引导启用时不要重写。
    let gsts = unsafe { read32(regs, REG_GSTS) };
    if gsts & GSTS_TES != 0 {
        crate::println!("[IOMMU] VT-d: already enabled");
        return;
    }

    let Some(root) = pmm::alloc_kind(FrameKind::ContigBelow(1, LOW_LIMIT)) else {
        crate::println!("[IOMMU] VT-d: root table alloc failed");
        return;
    };
    let Some(pdpt) = pmm::alloc_kind(FrameKind::ContigBelow(1, LOW_LIMIT)) else {
        crate::println!("[IOMMU] VT-d: pdpt alloc failed");
        return;
    };
    zero_page(root);
    zero_page(pdpt);
    IDENTITY_PDPT.store(pdpt, core::sync::atomic::Ordering::Relaxed);
    // 3-level SLPT（AW=0/39-bit）：PDPT 直接 1 GiB 页，identity 0–64 GiB。
    let pdpt_ptr = vmm::phys_win(pdpt) as *mut u64;
    for i in 0..64u64 {
        unsafe {
            core::ptr::write_volatile(
                pdpt_ptr.add(i as usize),
                (i << 30) | SLPT_RW | SLPT_PS_1G,
            );
        }
    }

    // Root: 每个总线一张独立 context 表（避免共享表的实现差异）。
    let root_ptr = vmm::phys_win(root) as *mut u64;
    for bus in 0..256usize {
        let Some(ctx) = pmm::alloc_kind(FrameKind::ContigBelow(1, LOW_LIMIT)) else {
            crate::println!("[IOMMU] VT-d: context table alloc failed");
            return;
        };
        zero_page(ctx);
        let ctx_ptr = vmm::phys_win(ctx) as *mut u64;
        for devfn in 0..256usize {
            unsafe {
                core::ptr::write_volatile(ctx_ptr.add(devfn * 2), (pdpt & !0xFFF) | CTX_LOW);
                core::ptr::write_volatile(ctx_ptr.add(devfn * 2 + 1), CTX_HIGH);
            }
        }
        unsafe {
            core::ptr::write_volatile(root_ptr.add(bus * 2), (ctx & !0xFFF) | 1);
            core::ptr::write_volatile(root_ptr.add(bus * 2 + 1), 0);
        }
        CTX_TABLES.lock()[bus] = ctx;
    }

    unsafe {
        // 清掉固件遗留的 fault 状态，便于区分新 fault。
        write32(regs, 0x34, 0xFFFF_FFFF);
        write32(regs, REG_GCMD, 0);
        write64(regs, REG_RTADDR, root & !0xFFF);
        write32(regs, REG_GCMD, GCMD_SRTP);
    }
    if !wait_bit(regs, REG_GSTS, GSTS_RTPS) {
        crate::println!("[IOMMU] VT-d: SRTP timeout, translation stays off");
        return;
    }
    // 规范要求：设置 root table 后必须全局失效 context cache 与 IOTLB，
    // 确保硬件只使用新的表。
    flush_global();
    unsafe {
        // 保持 SRTP，置 TE；部分实现要求两根命令位同时有效。
        write32(regs, REG_GCMD, GCMD_SRTP | GCMD_TE);
    }
    if !wait_bit(regs, REG_GSTS, GSTS_TES) {
        crate::println!("[IOMMU] VT-d: TE timeout, translation stays off");
        return;
    }
    let gsts = unsafe { read32(regs, REG_GSTS) };
    let _ = gsts;
    // 取证：IRO/FRO/NFR 决定失效寄存器与 fault record 的偏移，打出来便于核对。
    let cap = unsafe { read64(regs, 0x08) };
    let ecap = unsafe { read64(regs, 0x10) };
    crate::println!(
        "[IOMMU] ecap.iro=0x{:x} cap.fro=0x{:x} cap.nfr=0x{:x} cap.sagaw=0x{:x}",
        (ecap >> 8) & 0x3ff,
        (cap >> 24) & 0x3ff,
        (cap >> 40) & 0xff,
        (cap >> 8) & 0x1f
    );
    crate::println!("[IOMMU] VT-d enabled (identity 0-64GiB, AW=0/3-level)");
    selftest();
}

/// 受限域：独立 SLPT（3-level/AW=0）+ 独立 DID + **唯一 owner**。
///
/// 生命周期（本文件是唯一 owner）：
///   * `register_domain(bdf, pid)`：驱动进程经 SYS_UDRV_DOMAIN_CREATE 申请；
///     同一 BDF 只允许一个 owner（别人再申请 = EADDRINUSE）。
///   * `alloc_dma(bdf, phys, pages)`：把 phys 映射进域并返回设备可用地址
///     （当前 = phys，见函数内说明）。
///   * `release_process(pid)`：进程退出时调用——context 置 P=0（fail-closed，
///     设备再发 DMA 会 fault，而不是回落到 identity），回收 SLPT 表页。
///     被映射的数据帧由进程地址空间回收（free_user_pd），这里**不**重复释放。
///
/// 隔离前提：context entry 指向独立 SLPT，未映射的 IOVA 没有翻译。
#[derive(Clone, Copy)]
pub struct DomainInfo {
    pub bdf: u16,
    pub did: u16,
    pub pdpt: u64,
    pub owner: u32,
}

struct Domain {
    bdf: u16,
    did: u16,
    pdpt: u64,
    owner: u32,
    /// true = 独立 IOVA（驱动/DMA 只见 iova_free 里分配的地址）；
    /// false = identity（旧行为，设备按物理地址 DMA）。
    ///
    /// 独立 IOVA 需要设备协商 `VIRTIO_F_ACCESS_PLATFORM` 且 QEMU
    /// `iommu_platform=on`。本机 QEMU 11.0.50 的该路径实测“无包且无
    /// trace”，因此普通驱动域暂时保持 identity；自检域强制 independent，
    /// 用来验证分配/翻译/回收本身。真机或带 `intel_iommu_*` trace 的
    /// QEMU 上可把驱动域切到独立模式。
    independent: bool,
    /// 本域可用的 IOVA 区间（已排序、已合并）。
    iova_free: alloc::vec::Vec<(u64, u64)>,
}

/// 独立 IOVA 空间：4 GiB 起、512 GiB 止（AW=0/3-level，39 位）。
const IOVA_BASE: u64 = 0x1_0000_0000;
const IOVA_LIMIT: u64 = 0x80_0000_0000;

static IDENTITY_PDPT: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static DOMAINS: SpinLock<alloc::vec::Vec<Domain>> = SpinLock::new(alloc::vec::Vec::new());
/// DID 位图：bit0 保留（0 无效），bit1 永久归 identity 域；受限域从 10 起。
static DID_MAP: SpinLock<u64> = SpinLock::new(1 << 1);

pub const EPERM: i32 = -1;
pub const ENOMEM: i32 = -12;
pub const EADDRINUSE: i32 = -98;

fn alloc_did() -> Option<u16> {
    let mut g = DID_MAP.lock();
    for did in 10..64u16 {
        let bit = 1u64 << did;
        if *g & bit == 0 {
            *g |= bit;
            return Some(did);
        }
    }
    None
}

fn free_did(did: u16) {
    if (2..64).contains(&did) {
        *DID_MAP.lock() &= !(1u64 << did);
    }
}

fn set_context(bdf: u16, pdpt: u64, did: u16) -> bool {
    let bus = ((bdf >> 8) & 0xff) as usize;
    let devfn = (bdf & 0xff) as usize;
    let ctx = CTX_TABLES.lock()[bus];
    if ctx == 0 {
        return false;
    }
    let p = vmm::phys_win(ctx) as *mut u64;
    unsafe {
        core::ptr::write_volatile(p.add(devfn * 2), (pdpt & !0xFFF) | CTX_LOW);
        core::ptr::write_volatile(
            p.add(devfn * 2 + 1),
            ((did as u64) << 8) | CTX_AW_3LVL,
        );
    }
    // 设备可能缓存了旧 context（identity）的翻译：context 变更必须全局失效。
    flush_global();
    true
}

/// 撤销设备归属：context P=0。设备随后的 DMA 会被 IOMMU 拒绝（fail-closed），
/// 不会被悄悄放行到 identity 域。
fn clear_context(bdf: u16) {
    let bus = ((bdf >> 8) & 0xff) as usize;
    let devfn = (bdf & 0xff) as usize;
    let ctx = CTX_TABLES.lock()[bus];
    if ctx == 0 {
        return;
    }
    let p = vmm::phys_win(ctx) as *mut u64;
    unsafe {
        core::ptr::write_volatile(p.add(devfn * 2), 0);
        core::ptr::write_volatile(p.add(devfn * 2 + 1), 0);
    }
    // 撤销归属同样是 context 变更：必须全局失效，否则硬件继续用缓存的旧
    // context，fail-closed 只是一句空话。
    flush_global();
}

fn context_present(bdf: u16) -> bool {
    let bus = ((bdf >> 8) & 0xff) as usize;
    let devfn = (bdf & 0xff) as usize;
    let ctx = CTX_TABLES.lock()[bus];
    if ctx == 0 {
        return false;
    }
    let p = vmm::phys_win(ctx) as *const u64;
    unsafe { core::ptr::read_volatile(p.add(devfn * 2)) & 1 != 0 }
}

/// IOTLB Invalidate 寄存器的偏移：ECAP.IRO(bits 8..18) × 16 + 8。
fn iotlb_reg_offset(regs: *mut u8) -> usize {
    let ecap = unsafe { read64(regs, 0x10) };
    (((ecap >> 8) & 0x3ff) as usize) * 16 + 8
}

/// 等一个失效命令完成（ICC/IVT 由硬件清 0）。
fn wait_inval(regs: *mut u8, off: usize) {
    for _ in 0..1_000_000 {
        if unsafe { read64(regs, off) } & (1u64 << 63) == 0 {
            return;
        }
        core::hint::spin_loop();
    }
    crate::println!("[IOMMU] invalidation timeout");
}

/// 全局失效：context cache + IOTLB。
///
/// 位定义以 VT-d 4.1 §10.4.7 / §10.4.16 为准：
///   * CCMD (0x28)：ICC(63)，CIRG(62:61)，01 = 全局；
///   * IOTLB (ECAP.IRO×16+8)：IVT(63)，IIRG(61:60)，01 = 全局。
///
/// 旧实现写的是 `ICC | (1<<62)`：那是 **domain-selective + DID=0**，既不是
/// 全局、也不是我们的 DID —— context cache 从来没被清过。identity 域因为
/// 本来就指向物理地址看不出问题；一旦给设备换成受限域（BDF 的 context 变了）
/// 硬件仍用缓存的旧 context，设备 DMA 继续按 identity 走，用户态驱动的
/// IOVA 就永远翻译不到（netdrv egress 回包丢失的根因）。
fn flush_global() {
    let regs = IOMMU_REGS.load(core::sync::atomic::Ordering::Relaxed) as *mut u8;
    if regs.is_null() {
        return;
    }
    // 表项是普通内存写，失效命令是 MMIO 写：必须先让表项对 IOMMU 可见，
    // 否则失效可能在表项落盘前执行（x86 的 WB→UC 顺序需要显式屏障）。
    core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
    unsafe { write64(regs, 0x28, (1u64 << 63) | (1u64 << 61)) };
    wait_inval(regs, 0x28);
    let off = iotlb_reg_offset(regs);
    unsafe { write64(regs, off, (1u64 << 63) | (1u64 << 60)) };
    wait_inval(regs, off);
}

/// 域选择性失效（只清一个 DID 的 context + IOTLB）。
/// 映射变更（DMA 分配/释放）用它，避免每次都全局冲刷。
fn flush_did(did: u16) {
    let regs = IOMMU_REGS.load(core::sync::atomic::Ordering::Relaxed) as *mut u8;
    if regs.is_null() {
        return;
    }
    core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
    unsafe { write64(regs, 0x28, (1u64 << 63) | (1u64 << 62) | did as u64) };
    wait_inval(regs, 0x28);
    let off = iotlb_reg_offset(regs);
    unsafe {
        write64(
            regs,
            off,
            (1u64 << 63) | (1u64 << 61) | ((did as u64) << 32),
        )
    };
    wait_inval(regs, off);
}

pub fn register_domain(bdf: u16, owner: u32) -> Result<(), i32> {
    register_domain_mode(bdf, owner, false)
}

/// 建域。`independent` 决定 DMA 地址策略（见 `Domain::independent`）。
pub(crate) fn register_domain_mode(bdf: u16, owner: u32, independent: bool) -> Result<(), i32> {
    if let Some(d) = lookup_domain(bdf) {
        return if d.owner == owner { Ok(()) } else { Err(EADDRINUSE) };
    }
    let Some(pdpt) = pmm::alloc_kind(FrameKind::ContigBelow(1, LOW_LIMIT)) else {
        return Err(ENOMEM);
    };
    zero_page(pdpt);
    pmm::count_table_page(1);
    let Some(did) = alloc_did() else {
        pmm::free_table_frame(pdpt);
        pmm::count_table_page(-1);
        return Err(ENOMEM);
    };
    // 在注册锁内做最终判定 + 写 context：两个核同时申请同一 BDF 时只有一个
    // 能留下，另一个把刚分配的表页/DID 还回去（不覆盖已生效的域）。
    let mut g = DOMAINS.lock();
    if let Some(d) = g.iter().find(|d| d.bdf == bdf) {
        let same = d.owner == owner;
        drop(g);
        pmm::free_table_frame(pdpt);
        pmm::count_table_page(-1);
        free_did(did);
        return if same { Ok(()) } else { Err(EADDRINUSE) };
    }
    if !set_context(bdf, pdpt, did) {
        drop(g);
        pmm::free_table_frame(pdpt);
        pmm::count_table_page(-1);
        free_did(did);
        return Err(ENOMEM);
    }
    // MSI/MSI-X 是设备发起的 DMA 写。QEMU `intremap=off` 时 MSI 写不经过
    // 域 SLPT（实测：网卡中断在空 SLPT 下照常到达，也没有 fault record），
    // 所以这里**不**预映射 0xFEE0_0000——多映射一页只会让隔离面变大。
    // 若将来开启中断重映射后出现 MSI fault，应当在这个位置补映射，而不是
    // 在每个驱动里各写一份。
    g.push(Domain {
        bdf,
        did,
        pdpt,
        owner,
        independent,
        iova_free: alloc::vec![(IOVA_BASE, IOVA_LIMIT)],
    });
    Ok(())
}

pub fn lookup_domain(bdf: u16) -> Option<DomainInfo> {
    DOMAINS
        .lock()
        .iter()
        .find(|d| d.bdf == bdf)
        .map(|d| DomainInfo { bdf: d.bdf, did: d.did, pdpt: d.pdpt, owner: d.owner })
}

/// 从域的空闲区间里切一段 IOVA（页对齐）。first-fit，区间数很小。
fn iova_alloc(d: &mut Domain, pages: usize) -> Option<u64> {
    let need = (pages as u64) * PAGE as u64;
    for i in 0..d.iova_free.len() {
        let (s, e) = d.iova_free[i];
        if e.saturating_sub(s) >= need {
            if e - s == need {
                d.iova_free.remove(i);
            } else {
                d.iova_free[i].0 = s + need;
            }
            return Some(s);
        }
    }
    None
}

/// 归还 IOVA 并合并相邻区间（避免每次 open/close 泄漏地址空间）。
fn iova_release(d: &mut Domain, start: u64, pages: usize) {
    let end = start + (pages as u64) * PAGE as u64;
    d.iova_free.push((start, end));
    d.iova_free.sort_by_key(|r| r.0);
    let mut merged: alloc::vec::Vec<(u64, u64)> =
        alloc::vec::Vec::with_capacity(d.iova_free.len());
    for &(s, e) in d.iova_free.iter() {
        if let Some(last) = merged.last_mut() {
            if last.1 == s {
                last.1 = e;
                continue;
            }
        }
        merged.push((s, e));
    }
    d.iova_free = merged;
}

/// 给域分配一段 IOVA 并映射到 phys，返回**独立 IOVA**（不是物理地址）。
pub fn alloc_dma(bdf: u16, phys: u64, pages: usize) -> Option<u64> {
    if pages == 0 || pages > 4096 {
        return None;
    }
    let mut g = DOMAINS.lock();
    let d = g.iter_mut().find(|d| d.bdf == bdf)?;
    let iova = if d.independent {
        iova_alloc(d, pages)?
    } else {
        phys
    };
    if !map_range(d.pdpt, iova, phys, pages) {
        // map_range 可能已经写了前几页：失败必须回滚，避免留下半映射。
        unmap_range(d.pdpt, iova, pages);
        if d.independent {
            iova_release(d, iova, pages);
        }
        return None;
    }
    // 不变量：映射完每一页都必须能走通（否则调用方拿到的是死地址）。
    for p in 0..pages {
        let want = phys + (p as u64) * PAGE as u64;
        if sw_translate(d.pdpt, iova + (p as u64) * PAGE as u64) != Some(want) {
            crate::diag::emit(
                crate::diag::Domain::Mm,
                14,
                iova + (p as u64) * PAGE as u64,
                want,
                d.did as u64,
            );
            unmap_range(d.pdpt, iova, pages);
            if d.independent {
                iova_release(d, iova, pages);
            }
            return None;
        }
    }
    flush_did(d.did);
    Some(iova)
}

/// 释放一段 IOVA：先清 SLPT 项（防止设备 DMA 到已释放帧），再归还 IOVA。
/// `DMA_FREE` 的唯一实现；域释放时整棵子树由 `release_domain` 回收。
pub(crate) fn free_dma(bdf: u16, iova: u64, pages: usize) {
    if let Some(d) = DOMAINS.lock().iter_mut().find(|d| d.bdf == bdf) {
        unmap_range(d.pdpt, iova, pages);
        flush_did(d.did);
        if d.independent {
            iova_release(d, iova, pages);
        }
    }
}

fn unmap_range(pdpt_phys: u64, iova: u64, pages: usize) {
    let mut done = 0usize;
    while done < pages {
        let va = iova + (done as u64) * PAGE as u64;
        let pi = ((va >> 30) & 0x1ff) as usize;
        let pdi = ((va >> 21) & 0x1ff) as usize;
        let pti = ((va >> 12) & 0x1ff) as usize;
        let pdpt = vmm::phys_win(pdpt_phys) as *mut u64;
        let e = unsafe { core::ptr::read_volatile(pdpt.add(pi)) };
        if e & 1 == 0 || e & SLPT_PS_1G != 0 {
            done += 1;
            continue;
        }
        let pd = vmm::phys_win(e & !0xFFF) as *mut u64;
        let pe = unsafe { core::ptr::read_volatile(pd.add(pdi)) };
        if pe & 1 == 0 {
            done += 1;
            continue;
        }
        if pe & SLPT_PS_2M != 0 {
            // 大页整块清掉（分配器按整段释放，不会出现部分释放）。
            unsafe { core::ptr::write_volatile(pd.add(pdi), 0) };
            done += 512;
            continue;
        }
        let pt = vmm::phys_win(pe & !0xFFF) as *mut u64;
        unsafe { core::ptr::write_volatile(pt.add(pti), 0) };
        done += 1;
    }
}

fn map_range(pdpt_phys: u64, iova: u64, phys: u64, pages: usize) -> bool {
    let mut done = 0usize;
    while done < pages {
        let va = iova + (done as u64) * PAGE as u64;
        let pa = phys + (done as u64) * PAGE as u64;
        if pages - done >= 512
            && va & 0x1F_FFFF == 0
            && pa & 0x1F_FFFF == 0
            && map_2m(pdpt_phys, va, pa)
        {
            done += 512;
            continue;
        }
        if !map_page(pdpt_phys, va, pa) {
            return false;
        }
        done += 1;
    }
    true
}

fn map_2m(pdpt_phys: u64, iova: u64, phys: u64) -> bool {
    let pi = ((iova >> 30) & 0x1ff) as usize;
    let pdi = ((iova >> 21) & 0x1ff) as usize;
    let pdpt = vmm::phys_win(pdpt_phys) as *mut u64;
    let mut pd = unsafe { core::ptr::read_volatile(pdpt.add(pi)) };
    if pd & 1 == 0 {
        let Some(page) = pmm::alloc_kind(FrameKind::ContigBelow(1, LOW_LIMIT)) else {
            return false;
        };
        zero_page(page);
        pmm::count_table_page(1);
        pd = (page & !0xFFF) | SLPT_RW;
        unsafe { core::ptr::write_volatile(pdpt.add(pi), pd) };
    } else if pd & SLPT_PS_1G != 0 {
        return false;
    }
    let pd_ptr = vmm::phys_win(pd & !0xFFF) as *mut u64;
    let old = unsafe { core::ptr::read_volatile(pd_ptr.add(pdi)) };
    if old & 1 != 0 {
        if old & SLPT_PS_2M != 0 {
            return false; // 已是 2 MiB 大页：不重复覆盖
        }
        // 已有 4 KiB 页表：只有整张表都空了才能折叠成 2 MiB 大页，
        // 否则退回 4 KiB 路径（避免覆盖仍有效的映射）。
        let pt = vmm::phys_win(old & !0xFFF) as *const u64;
        let mut empty = true;
        for i in 0..512 {
            if unsafe { core::ptr::read_volatile(pt.add(i)) } & 1 != 0 {
                empty = false;
                break;
            }
        }
        if !empty {
            return false;
        }
        // 空页表回收：不回收会随每次 IOVA 复用泄漏一张表页。
        pmm::free_table_frame(old & !0xFFF);
        pmm::count_table_page(-1);
    }
    unsafe {
        core::ptr::write_volatile(pd_ptr.add(pdi), (phys & !0x1F_FFFF) | SLPT_RW | SLPT_PS_2M);
    }
    true
}

fn map_page(pdpt_phys: u64, iova: u64, phys: u64) -> bool {
    let pi = ((iova >> 30) & 0x1ff) as usize;
    let pdi = ((iova >> 21) & 0x1ff) as usize;
    let pti = ((iova >> 12) & 0x1ff) as usize;
    let pdpt = vmm::phys_win(pdpt_phys) as *mut u64;
    let mut pd = unsafe { core::ptr::read_volatile(pdpt.add(pi)) };
    if pd & 1 == 0 {
        let Some(page) = pmm::alloc_kind(FrameKind::ContigBelow(1, LOW_LIMIT)) else {
            return false;
        };
        zero_page(page);
        pmm::count_table_page(1);
        pd = (page & !0xFFF) | SLPT_RW;
        unsafe { core::ptr::write_volatile(pdpt.add(pi), pd) };
    } else if pd & SLPT_PS_1G != 0 {
        return false;
    }
    let pd = vmm::phys_win(pd & !0xFFF) as *mut u64;
    let mut pt = unsafe { core::ptr::read_volatile(pd.add(pdi)) };
    if pt & 1 == 0 {
        let Some(page) = pmm::alloc_kind(FrameKind::ContigBelow(1, LOW_LIMIT)) else {
            return false;
        };
        zero_page(page);
        pmm::count_table_page(1);
        pt = (page & !0xFFF) | SLPT_RW;
        unsafe { core::ptr::write_volatile(pd.add(pdi), pt) };
    } else if pt & SLPT_PS_2M != 0 {
        // 该 2 MiB 区间已是大页：不能再塞 4 KiB 页。
        return false;
    }
    let pt = vmm::phys_win(pt & !0xFFF) as *mut u64;
    unsafe { core::ptr::write_volatile(pt.add(pti), (phys & !0xFFF) | SLPT_RW) };
    true
}

/// 释放一个域：撤销设备归属（P=0）并回收它建过的 SLPT 表页。
/// 被映射的**数据帧**属于进程地址空间，由 free_user_pd 回收，这里不碰。
pub fn release_domain(bdf: u16) -> bool {
    let removed = {
        let mut g = DOMAINS.lock();
        match g.iter().position(|d| d.bdf == bdf) {
            Some(pos) => Some(g.remove(pos)),
            None => None,
        }
    };
    let Some(d) = removed else {
        return false;
    };
    clear_context(bdf); // 内部做全局失效（fail-closed）
    free_slpt(d.pdpt);
    free_did(d.did);
    true
}

/// 进程退出：回收它拥有的全部设备域（fail-closed）。
pub fn release_process(pid: u32) {
    let bdfs: alloc::vec::Vec<u16> = {
        let g = DOMAINS.lock();
        g.iter().filter(|d| d.owner == pid).map(|d| d.bdf).collect()
    };
    for bdf in bdfs {
        release_domain(bdf);
    }
}

fn free_slpt(pdpt_phys: u64) {
    let pdpt = vmm::phys_win(pdpt_phys) as *mut u64;
    for pi in 0..512 {
        let e = unsafe { core::ptr::read_volatile(pdpt.add(pi)) };
        if e & 1 == 0 || e & SLPT_PS_1G != 0 {
            continue;
        }
        let pd_phys = e & !0xFFF;
        let pd = vmm::phys_win(pd_phys) as *mut u64;
        for pdi in 0..512 {
            let pe = unsafe { core::ptr::read_volatile(pd.add(pdi)) };
            if pe & 1 == 0 || pe & SLPT_PS_2M != 0 {
                continue;
            }
            pmm::free_table_frame(pe & !0xFFF);
            pmm::count_table_page(-1);
        }
        pmm::free_table_frame(pd_phys);
        pmm::count_table_page(-1);
    }
    pmm::free_table_frame(pdpt_phys);
    pmm::count_table_page(-1);
}

/// 软件走表（自检/诊断用）：返回 IOVA 对应的物理地址。
fn sw_translate(pdpt_phys: u64, iova: u64) -> Option<u64> {
    if pdpt_phys == 0 {
        return None;
    }
    let pi = ((iova >> 30) & 0x1ff) as usize;
    let e = unsafe {
        core::ptr::read_volatile((vmm::phys_win(pdpt_phys) as *const u64).add(pi))
    };
    if e & 1 == 0 {
        return None;
    }
    if e & SLPT_PS_1G != 0 {
        return Some((e & !0x3FFF_FFFF) | (iova & 0x3FFF_FFFF));
    }
    let pdi = ((iova >> 21) & 0x1ff) as usize;
    let pe = unsafe {
        core::ptr::read_volatile((vmm::phys_win(e & !0xFFF) as *const u64).add(pdi))
    };
    if pe & 1 == 0 {
        return None;
    }
    if pe & SLPT_PS_2M != 0 {
        return Some((pe & !0x1F_FFFF) | (iova & 0x1F_FFFF));
    }
    let pti = ((iova >> 12) & 0x1ff) as usize;
    let te = unsafe {
        core::ptr::read_volatile((vmm::phys_win(pe & !0xFFF) as *const u64).add(pti))
    };
    if te & 1 == 0 {
        return None;
    }
    Some((te & !0xFFF) | (iova & 0xFFF))
}

/// 自检：建域 → 4 KiB 映射与隔离 → 2 MiB 大页 → identity 域对照 →
/// 释放后 context 必须 P=0（fail-closed）。
///
/// 这是安全不变量，失败必须让启动失败（与 heap selftest 同一纪律）：
/// 悄悄带着"受限域其实没隔离"继续跑，比开机失败更糟。
fn selftest() {
    let frame = pmm::alloc_kind(FrameKind::Contig(1))
        .expect("[IOMMU] domain selftest: frame alloc failed");
    zero_page(frame);
    let bdf = 0xFF00u16;
    if let Err(e) = register_domain_mode(bdf, 0, true) {
        panic!("[IOMMU] domain selftest: create failed err={}", e);
    }
    let pdpt = lookup_domain(bdf)
        .expect("[IOMMU] domain selftest: lookup failed")
        .pdpt;

    // ---- 4 KiB 映射 + 隔离 ----
    let iova = alloc_dma(bdf, frame, 1).expect("[IOMMU] domain selftest: map failed");
    if iova < IOVA_BASE || iova == frame {
        panic!("[IOMMU] domain selftest: IOVA is not independent (iova={:#x})", iova);
    }
    if sw_translate(pdpt, iova) != Some(frame) {
        panic!("[IOMMU] domain selftest: translate mismatch");
    }
    // 邻页没有映射：受限域必须拒绝未授权地址。
    if sw_translate(pdpt, iova + PAGE as u64).is_some() {
        panic!("[IOMMU] domain selftest: ISOLATION BROKEN (neighbour mapped)");
    }
    // 解除映射后必须真的没有翻译（否则设备能 DMA 到已释放帧）。
    free_dma(bdf, iova, 1);
    if sw_translate(pdpt, iova).is_some() {
        panic!("[IOMMU] domain selftest: unmap did not clear translation");
    }

    // ---- 2 MiB 大页：任意 4 MiB 连续物理段内必有一个 2 MiB 对齐窗口 ----
    {
        let run = pmm::alloc_kind(FrameKind::Contig(1024))
            .expect("[IOMMU] domain selftest: big run alloc failed");
        let aligned = (run + 0x1F_FFFF) & !0x1F_FFFF;
        if aligned + 0x20_0000 <= run + 1024 * PAGE as u64 {
            let big_iova = alloc_dma(bdf, aligned, 512)
                .expect("[IOMMU] domain selftest: 2m map failed");
            if sw_translate(pdpt, big_iova) != Some(aligned) {
                panic!("[IOMMU] domain selftest: 2m translate mismatch");
            }
            // PD 项必须是 PS 大页（而不是一张 4 KiB 页表）。
            let pi = ((big_iova >> 30) & 0x1ff) as usize;
            let pdi = ((big_iova >> 21) & 0x1ff) as usize;
            let e = unsafe {
                core::ptr::read_volatile((vmm::phys_win(pdpt) as *const u64).add(pi))
            };
            let pe = unsafe {
                core::ptr::read_volatile((vmm::phys_win(e & !0xFFF) as *const u64).add(pdi))
            };
            if pe & SLPT_PS_2M == 0 {
                panic!("[IOMMU] domain selftest: 2m entry is not a huge page");
            }
            free_dma(bdf, big_iova, 512);
        }
        pmm::free_frames(run, 1024);
    }

    // 对照：identity 域（内核设备）仍应翻译同一物理页。
    let identity = IDENTITY_PDPT.load(core::sync::atomic::Ordering::Relaxed);
    if sw_translate(identity, frame) != Some(frame) {
        panic!("[IOMMU] domain selftest: identity domain broken");
    }

    release_domain(bdf);
    if context_present(bdf) {
        panic!("[IOMMU] domain selftest: release is not fail-closed");
    }
    pmm::free_frame(frame);
    crate::println!("[IOMMU] domain selftest ok (isolation + unmap + 2m + fail-closed)");
}
