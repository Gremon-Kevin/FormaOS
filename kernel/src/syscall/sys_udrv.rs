// kernel/src/syscall/sys_udrv.rs — 用户态驱动 syscall 面（设备能力门）
//
// 分层契约:xHCI 控制器驱动 + MSC 大容量存储类驱动在内核(与 AHCI 同层,
// 块层直连);本文件只服务用户态 USB 外设类驱动(usbdrv 服务,devmgr):
//   HID_READ    弹出一份原始 HID 中断端点报表(IRQ 环;解码在类驱动)
//   INPUT_INJECT 类驱动解码后的输入注入内核路径(kbdout::feed/hidmouse)
//   DBG_PRINT   驱动调试串口(临时)

use super::{copy_from_user, copy_to_user, EFAULT, EINVAL, EPERM, ENOMEM, EBUSY, ENOSYS, ESRCH, EBADF};
use abi::udrv::PciInfo;

/// 用户态驱动的 DMA 缓冲登记（free/sync 的唯一天然来源）。
/// 帧由 `DMA_ALLOC` 从 PMM 取、映射进进程地址空间（inc_refcount）并写进
/// IOMMU 域；`DMA_FREE` 必须先撤用户映射（munmap 的唯一实现，dec_refcount）
/// 再释放属主引用，顺序反了就是双重释放。
struct DmaAlloc {
    pid: u32,
    bdf: u16,
    va: u64,
    iova: u64,
    phys: u64,
    pages: usize,
}

static DMA_ALLOCS: crate::sync::SpinLock<alloc::vec::Vec<DmaAlloc>> =
    crate::sync::SpinLock::new(alloc::vec::Vec::new());

fn root_guard() -> i32 {
    if crate::security::current().is_root() {
        0
    } else {
        EPERM
    }
}

/// HID 类消费面（usbdrv）：devmgr 通过 `DEVICE_GRANT(0xFE0C, "usbdrv")`
/// 授权，驱动 `DEVICE_CLAIM(0xFE0C)` 后才可读报表/注入输入。
fn hid_class_guard() -> i32 {
    if root_guard() == 0 {
        return 0;
    }
    match crate::device_owner::check(
        crate::device_owner::AUTHORITY_HID,
        crate::sched::current_pid(),
    ) {
        Ok(()) => 0,
        Err(e) => e,
    }
}

/// 任意已认领设备/类能力：调试打印等管理面的最小门槛。
fn any_claim_guard() -> i32 {
    if root_guard() == 0 {
        return 0;
    }
    if crate::device_owner::any_claim(crate::sched::current_pid()) {
        0
    } else {
        EPERM
    }
}

/// 调试打印：root / 已认领 / **认领前的合法驱动**（进程名与 exe basename
/// 都等于 devmgr 已写策略的服务名）。最后一条保证"授权失败"本身能打日志，
/// 而不是在 claim 之前静默。
fn dbg_guard() -> i32 {
    if any_claim_guard() == 0 {
        return 0;
    }
    let pid = crate::sched::current_pid();
    if service_identity_granted(pid) {
        0
    } else {
        EPERM
    }
}

fn service_identity_granted(pid: u32) -> bool {
    let mut name = [0u8; crate::device_owner::NAME_MAX];
    match crate::process::with_process(pid, |p| {
        let n = (p.name_len as usize).min(name.len());
        name[..n].copy_from_slice(&p.name[..n]);
        let base = p.exe.rsplit('/').next().unwrap_or("");
        (n, base.as_bytes() == &name[..n])
    }) {
        Some((n, true)) => crate::device_owner::granted_to(&name[..n]),
        _ => false,
    }
}

/// PCI 配置空间：root 直接可用（调试/管理）；非 root 必须是该 BDF 的
/// claim owner。能力命名空间不是真实设备。
fn cfg_guard(bdf: u16) -> i32 {
    if crate::device_owner::is_authority(bdf) {
        return EINVAL;
    }
    if root_guard() == 0 {
        return 0;
    }
    match crate::device_owner::check(bdf, crate::sched::current_pid()) {
        Ok(()) => 0,
        Err(e) => e,
    }
}

/// `NET_RES_DELIVER`：调用者必须拥有一个 PCI 基类为 0x02（网络）的设备。
/// 只有 netdrv 能往内核 socket 层投递 demux 记录。
fn net_owner_guard() -> i32 {
    if root_guard() == 0 {
        return 0;
    }
    let mut bdfs = [0u16; 8];
    let n = crate::device_owner::claimed_bdfs(crate::sched::current_pid(), &mut bdfs);
    for &bdf in &bdfs[..n] {
        let bus = ((bdf >> 8) & 0xFF) as u8;
        let dev = ((bdf >> 3) & 0x1F) as u8;
        let func = (bdf & 0x7) as u8;
        let class = unsafe { pci_read32(bus, dev, func, 0x08) } >> 24;
        if class as u8 == 0x02 {
            return 0;
        }
    }
    EPERM
}

// -----------------------------------------------------------------------
// SYS_UDRV_HID_READ(kind_ptr, buf_ptr) -> i32(1=取到 0=无报表)
// -----------------------------------------------------------------------

pub(super) fn sys_udrv_hid_read(kind_ptr: u64, buf_ptr: u64) -> i32 {
    if hid_class_guard() != 0 {
        return EPERM;
    }
    let mut kind = 0u32;
    let mut buf = [0u8; 8];
    // 先登记等待者再 pop(压掉 pop-fail/push 的竞态窗口);虚假唤醒无害
    let pid = crate::sched::current_pid();
    let tid = crate::sched::current_tid();
    crate::kmod::hid_waiter_register(pid, tid);
    if crate::kmod::hid_report_pop(&mut kind, &mut buf) {
        if copy_to_user(kind_ptr, &kind.to_le_bytes()).is_err() {
            return EFAULT;
        }
        if copy_to_user(buf_ptr, &buf).is_err() {
            return EFAULT;
        }
        return 1;
    }
    // 空手:阻塞至报表到达(IRQ 唤醒)或 100ms 兜底超时。标记 Blocked 后
    // **必须 set_resched**——pick_next 只在 need_resched 时切换,否则 trap
    // 出口照常 iret,驱动立即再打 syscall → 百万次/秒风暴拖垮全系统。
    let dl_ns = crate::time::deadline_ns_from_ticks(crate::time::ticks().saturating_add(10));
    {
        let mut procs = crate::process::table_locked();
        if let Some(p) = procs.iter_mut().find(|p| p.pid == pid) {
            if let Some(t) = p.threads.iter_mut().find(|t| t.tid == tid) {
                t.sleep_until = dl_ns;
                t.state = crate::process::ThreadState::Blocked;
                // 锁序 2->3:进程表锁内注册定时器,无丢失唤醒窗口。
                // 先 cancel 再 add:hid_waiter_wake 的 IRQ 路径 cancel_for_try
                // 拿不到锁时残留条目会随重臂累积(虚假唤醒 + 堆无界增长),
                // 此处进程上下文拿完整锁清场,保证 ≤1 条活条目。
                crate::timer::cancel_for(pid, tid);
                crate::timer::add(dl_ns, pid, tid);
            }
        }
    }
    // tickless:重臂 one-shot 到兜底死线(否则空闲期可能无 tick 兜底)
    crate::sched::arm_timer_deadline_ns(dl_ns);
    crate::sched::schedule();
    0
}

// -----------------------------------------------------------------------
// SYS_UDRV_INPUT_INJECT(kind, ptr, len) -> i32
// -----------------------------------------------------------------------

/// 诊断：INPUT_INJECT 注入次数（键盘/鼠标输入链路在**内核侧**的唯一入口）。
pub static INJECT_COUNT: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

pub(super) fn sys_udrv_input_inject(kind: u64, ptr: u64, len: u64) -> i32 {
    INJECT_COUNT.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    // 统一中枢：输入链路第 2 段（类驱动注入）。
    crate::diag::record(crate::diag::Domain::Input, 2, kind, len, 0);
    if hid_class_guard() != 0 {
        return EPERM;
    }
    // kind 1/2(键盘 scancode/鼠标 8B 报表)≤8;kind 3(UTF-8 注入)≤64。
    const MAX: usize = 8;
    const MAX_UTF8: usize = 64;
    if kind == 3 {
        if len == 0 || len > MAX_UTF8 as u64 {
            return EINVAL;
        }
        let mut buf = [0u8; MAX_UTF8];
        if copy_from_user(ptr, &mut buf[..len as usize]).is_err() {
            return EFAULT;
        }
        crate::driver::kbdout::feed_utf8(&buf[..len as usize]);
        return 0;
    }
    if len == 0 || len > MAX as u64 {
        return EINVAL;
    }
    let mut buf = [0u8; MAX];
    if copy_from_user(ptr, &mut buf[..len as usize]).is_err() {
        return EFAULT;
    }
    match kind {
        1 => {
            // 键盘:原始 Set-1 scancode 逐字节进 kbdout(与内核 HID 同语义)
            for i in 0..len as usize {
                crate::driver::kbdout::feed(buf[i]);
            }
            0
        }
        2 => {
            // 鼠标:8 字节绝对定位报表
            let mut report = [0u8; 8];
            report[..len as usize].copy_from_slice(&buf[..len as usize]);
            crate::driver::hidmouse::push_report(&report);
            0
        }
        _ => EINVAL,
    }
}

// -----------------------------------------------------------------------
// SYS_UDRV_DBG_PRINT(ptr, len) -> i32(临时调试通道:驱动 → COM1)
// -----------------------------------------------------------------------

// -----------------------------------------------------------------------
// 用户态 PCI / MMIO / DMA 原语（root only）
// -----------------------------------------------------------------------

const PCI_CONFIG_ADDR: u16 = 0xCF8;
const PCI_CONFIG_DATA: u16 = 0xCFC;

/// 传统 PCI 配置空间是**一对全局 I/O 端口**（0xCF8 地址 / 0xCFC 数据），
/// 一次寄存器访问必须是"写地址 + 读写数据"的原子序列。两个 CPU 并发访问
/// 且不加锁时，一方刚写的地址会被另一方覆盖，读回的是别人的寄存器值。
///
/// 现场（2026-11-22 udrvprobe 偶发挂死）：netdrv 在没有网卡时每 5ms 重新
/// 探一次 PCI（整条总线扫描），与 udrvprobe 的 BAR 探测并发，把 64 位 BAR4
/// 的高 32 位读成 **0xFFFFFFFF**（sizing 探测图案）。MMIO 于是把不存在的
/// 物理地址映射进用户空间；用户首访触发保留位 #PF，而 #PF 的伪缺页快路径
/// 只 invlpg 后重试，于是该线程在同一指令上无限缺页（串口仍有心跳、进程
/// 既不被杀也不前进）。
static PCI_CFG_LOCK: crate::sync::SpinLock<()> = crate::sync::SpinLock::new(());

unsafe fn pci_read32_raw(bus: u8, dev: u8, func: u8, off: u8) -> u32 {
    let addr = 0x8000_0000u32
        | ((bus as u32) << 16)
        | ((dev as u32) << 11)
        | ((func as u32) << 8)
        | ((off as u32) & 0xFC);
    crate::io::outl(PCI_CONFIG_ADDR, addr);
    crate::io::inl(PCI_CONFIG_DATA)
}

unsafe fn pci_write32_raw(bus: u8, dev: u8, func: u8, off: u8, value: u32) {
    let addr = 0x8000_0000u32
        | ((bus as u32) << 16)
        | ((dev as u32) << 11)
        | ((func as u32) << 8)
        | ((off as u32) & 0xFC);
    crate::io::outl(PCI_CONFIG_ADDR, addr);
    crate::io::outl(PCI_CONFIG_DATA, value);
}

unsafe fn pci_read32(bus: u8, dev: u8, func: u8, off: u8) -> u32 {
    let _g = PCI_CFG_LOCK.lock();
    pci_read32_raw(bus, dev, func, off)
}

unsafe fn pci_write32(bus: u8, dev: u8, func: u8, off: u8, value: u32) {
    let _g = PCI_CFG_LOCK.lock();
    pci_write32_raw(bus, dev, func, off, value);
}

fn pci_find(vendor: u16, device: u16, index: u32) -> Option<(u8, u8, u8)> {
    let mut seen = 0u32;
    for bus in 0..=255u8 {
        for dev in 0..32u8 {
            for func in 0..8u8 {
                let id = unsafe { pci_read32(bus, dev, func, 0) };
                if id == 0xFFFF_FFFF {
                    if func == 0 {
                        break;
                    }
                    continue;
                }
                if id as u16 == vendor && (id >> 16) as u16 == device {
                    if seen == index {
                        return Some((bus, dev, func));
                    }
                    seen += 1;
                }
            }
        }
    }
    None
}

/// 读取一个 BAR 的基址与长度。
///
/// 64 位 BAR 占**两个**连续的 32 位槽位：低 4 字节是 index，高 4 字节必须
/// 作为同一 BAR 的一部分读写，不能当成另一个 BAR 去探测（否则给高位写
/// 0xFFFFFFFF 的探测图案会污染低/高位的配对）。`is64` 交给调用方用于
/// 跳过紧随其后的高位槽位。
///
/// 整段探测必须在同一把 `PCI_CFG_LOCK` 下完成，否则中间插入一次别的
/// 访问就会读到 0xFFFFFFFF 之类的探测图案。
fn pci_bar(bus: u8, dev: u8, func: u8, index: u8) -> (u64, u32, bool) {
    let _g = PCI_CFG_LOCK.lock();
    let off = 0x10 + index * 4;
    unsafe {
        let raw = pci_read32_raw(bus, dev, func, off);
        if raw & 1 != 0 {
            return (0, 0, false); // I/O BAR：本次不暴露
        }
        let is64 = (raw & 0x6) == 0x4 && index < 5;
        let hi = if is64 { pci_read32_raw(bus, dev, func, off + 4) } else { 0 };
        let base = (raw & 0xFFFF_FFF0) as u64 | ((hi as u64) << 32);

        // sizing 探测：两个半区都要写 1，读回 mask 后再原样恢复。
        pci_write32_raw(bus, dev, func, off, 0xFFFF_FFFF);
        if is64 {
            pci_write32_raw(bus, dev, func, off + 4, 0xFFFF_FFFF);
        }
        let mask_lo = pci_read32_raw(bus, dev, func, off);
        let mask_hi = if is64 { pci_read32_raw(bus, dev, func, off + 4) } else { 0 };
        pci_write32_raw(bus, dev, func, off, raw);
        if is64 {
            pci_write32_raw(bus, dev, func, off + 4, hi);
        }

        let mask = if is64 {
            ((mask_hi as u64) << 32) | (mask_lo as u64)
        } else {
            mask_lo as u64
        };
        let len = (!(mask & 0xFFFF_FFFF_FFFF_FFF0u64)).wrapping_add(1);
        (base, len.min(u32::MAX as u64) as u32, is64)
    }
}

/// 把一段物理页映射进当前进程；`uc=true` 用于 MMIO。
fn map_user_range(phys: u64, pages: usize, uc: bool) -> Option<u64> {
    let pid = crate::sched::current_pid();
    let base = {
        let procs = crate::process::table_locked();
        let proc = procs.iter().find(|p| p.pid == pid)?;
        super::sys_mm::find_non_stack_range(proc, pages)?
    };
    let reserved = {
        let procs = crate::process::table_locked();
        let proc = procs.iter().find(|p| p.pid == pid)?;
        crate::vmm::with_user_page_tables(|| {
            crate::vmm::map_user_range_reserve(&proc.page_dir, base, pages)
        })
    };
    if !reserved {
        return None;
    }
    for i in 0..pages {
        let va = base + (i as u64) * crate::pmm::PAGE_SIZE as u64;
        let pa = phys + (i as u64) * crate::pmm::PAGE_SIZE as u64;
        let mapped = {
            let procs = crate::process::table_locked();
            let proc = procs.iter().find(|p| p.pid == pid)?;
            crate::vmm::with_user_page_tables(|| {
                if uc {
                    crate::vmm::map_user_frame_uc(&proc.page_dir, va, pa)
                } else {
                    crate::vmm::map_user_frame(&proc.page_dir, va, pa, false)
                }
            })
        };
        if !mapped {
            return None;
        }
    }
    let mut procs = crate::process::table_locked();
    if let Some(proc) = procs.iter_mut().find(|p| p.pid == pid) {
        crate::vmm::vma_insert(
            &mut proc.vmas,
            crate::vmm::Vma {
                base,
                end: base + (pages as u64) * crate::pmm::PAGE_SIZE as u64,
                prot: crate::vmm::VMA_READ | crate::vmm::VMA_WRITE,
                kind: crate::vmm::VmaKind::Mmap,
                shared: false,
                shm: 0,
                file: crate::vmm::NO_FILE,
            },
        );
    }
    Some(base)
}

/// SYS_UDRV_PCI_INFO(vendor, device, index, out) → bdf / -errno
///
/// 只读匹配原语，**不要求 root**（对齐 IOKit matching：非特权进程可以
/// 枚举 PCI 以找到自己要驱动的设备；能否真正使用由 grant/claim 决定）。
pub(super) fn sys_udrv_pci_info(vendor: u64, device: u64, index: u64, out: u64) -> i32 {
    if out == 0 || super::check_user_ptr(out, core::mem::size_of::<PciInfo>() as u64).is_err() {
        return EFAULT;
    }
    let Some((bus, dev, func)) = pci_find(vendor as u16, device as u16, index as u32) else {
        return super::ENOENT;
    };
    let mut info = PciInfo {
        bdf: ((bus as u16) << 8) | ((dev as u16) << 3) | func as u16,
        vendor: vendor as u16,
        device: device as u16,
        irq: unsafe { pci_read32(bus, dev, func, 0x3C) } as u8,
        _pad: 0,
        bar: [0; 6],
        bar_len: [0; 6],
    };
    let mut i = 0u8;
    while i < 6 {
        let (base, len, is64) = pci_bar(bus, dev, func, i);
        info.bar[i as usize] = base;
        info.bar_len[i as usize] = len;
        i += if is64 { 2 } else { 1 };
    }
    let bytes = unsafe {
        core::slice::from_raw_parts(&info as *const PciInfo as *const u8, core::mem::size_of::<PciInfo>())
    };
    if copy_to_user(out, bytes).is_err() {
        return EFAULT;
    }
    info.bdf as i32
}

/// SYS_UDRV_DEVICE_GRANT(bdf, driver_name_ptr) → 0 / -errno（root）
///
/// devmgr 是唯一匹配者：它按 `bindclass`/绑定表决定哪个服务驱动哪个 BDF，
/// 这里只写策略。策略变更会清掉现有 owner（旧驱动必须重新 claim）。
pub(super) fn sys_udrv_device_grant(bdf: u64, name_ptr: u64) -> i32 {
    if root_guard() != 0 {
        return EPERM;
    }
    let mut name = [0u8; crate::device_owner::NAME_MAX];
    let n = match super::copy_user_str(name_ptr, &mut name) {
        Ok(n) => n,
        Err(e) => return e,
    };
    match crate::device_owner::set_policy(bdf as u16, &name[..n]) {
        Ok(()) => 0,
        Err(e) => e,
    }
}

/// SYS_UDRV_DEVICE_CLAIM(bdf) → 0 / -errno
///
/// 驱动进程认领：进程名与可执行文件 basename 都必须与 devmgr 写的策略一致；
/// 同一 BDF/能力只能有一个 owner（别人再 claim = EBUSY）。
/// **不要求 root**：认领本身就是能力获取，策略由 devmgr（root）唯一写入。
pub(super) fn sys_udrv_device_claim(bdf: u64) -> i32 {
    let pid = crate::sched::current_pid();
    let mut name = [0u8; crate::device_owner::NAME_MAX];
    let (n, exe_ok) = match crate::process::with_process(pid, |p| {
        let n = (p.name_len as usize).min(name.len());
        name[..n].copy_from_slice(&p.name[..n]);
        // 身份校验：可执行文件 basename 必须等于策略名，防止 /Home 下
        // 一个同名二进制冒充驱动 claim 别人的设备（macOS 用签名身份，
        // 这里用 `/State/services/<name>` / `/System/bin/<name>` 的路径身份）。
        let base = p.exe.rsplit('/').next().unwrap_or("");
        (n, base.as_bytes() == &name[..n])
    }) {
        Some(v) => v,
        None => return ESRCH,
    };
    if !exe_ok {
        return EPERM;
    }
    match crate::device_owner::claim(bdf as u16, pid, &name[..n]) {
        Ok(()) => 0,
        Err(e) => e,
    }
}

/// SYS_UDRV_DEVICE_RELEASE(bdf) → 0 / -errno
/// owner 释放自己的设备；root（devmgr unbind）撤销策略并释放。
pub(super) fn sys_udrv_device_release(bdf: u64) -> i32 {
    let pid = crate::sched::current_pid();
    if root_guard() == 0 {
        // devmgr 路径：撤销策略（同时清 owner）。
        let _ = crate::device_owner::clear_policy(bdf as u16);
        return 0;
    }
    if crate::device_owner::release(bdf as u16, pid) {
        0
    } else {
        EPERM
    }
}

/// SYS_UDRV_DEVICE_GRANT_CLASS(pci_class, driver_name_ptr) → 命中设备数 / -errno
///
/// 热插拔 bindclass：devmgr 决定"这个设备类由哪个用户态服务驱动"后，按
/// **PCI 基类**（0x01 存储 / 0x02 网络 / 0x03 显示 / 0x04 多媒体 …）给该类
/// 所有在位设备写策略；驱动起来后按 BDF claim。
pub(super) fn sys_udrv_device_grant_class(pci_class: u64, name_ptr: u64) -> i32 {
    if root_guard() != 0 {
        return EPERM;
    }
    if pci_class > 0xff {
        return EINVAL;
    }
    let mut name = [0u8; crate::device_owner::NAME_MAX];
    let n = match super::copy_user_str(name_ptr, &mut name) {
        Ok(n) => n,
        Err(e) => return e,
    };
    if n == 0 {
        return EINVAL;
    }
    let want = pci_class as u8;
    let mut hits = 0i32;
    for bus in 0..=255u8 {
        for dev in 0..32u8 {
            for func in 0..8u8 {
                let id = unsafe { pci_read32(bus, dev, func, 0x00) };
                if id == 0xFFFF_FFFF || (id & 0xFFFF) == 0xFFFF {
                    continue;
                }
                // 0x08 bits 31:8 = (class << 16) | (subclass << 8) | prog-if
                let rev = unsafe { pci_read32(bus, dev, func, 0x08) };
                let class = ((rev >> 24) & 0xFF) as u8;
                if class != want {
                    continue;
                }
                let bdf = ((bus as u16) << 8) | ((dev as u16) << 3) | func as u16;
                if crate::device_owner::set_policy(bdf, &name[..n]).is_ok() {
                    hits += 1;
                }
            }
        }
    }
    hits
}

/// SYS_UDRV_DOMAIN_CREATE(bdf, flags) → 0 / -errno
///
/// 单 owner：同一 BDF 只能由一个进程建立受限域；别人再申请返回 EADDRINUSE。
/// 域在进程退出时由 `iommu::release_process` 撤销（context P=0，fail-closed）。
///
/// `flags & 1`：独立 IOVA（设备只见域内分配的地址）。驱动必须同时协商
/// `VIRTIO_F_ACCESS_PLATFORM`（否则设备按物理地址 DMA，独立 IOVA 会被
/// 翻译成不存在的地址）。未置位 = identity（旧行为）。
pub(super) fn sys_udrv_domain_create(bdf: u64, flags: u64) -> i32 {
    let bdf = bdf as u16;
    if crate::device_owner::is_authority(bdf) {
        return EINVAL;
    }
    let pid = crate::sched::current_pid();
    if let Err(e) = crate::device_owner::check(bdf, pid) {
        return e;
    }
    let independent = flags & 1 != 0;
    match crate::iommu::register_domain_mode(bdf, pid, independent) {
        Ok(()) => 0,
        Err(e) => e,
    }
}

/// SYS_UDRV_MMIO_MAP(bdf, bar, len) → VA / -errno
pub(super) fn sys_udrv_mmio_map(bdf: u64, bar: u64, len: u64) -> i64 {
    let bdf = bdf as u16;
    if crate::device_owner::is_authority(bdf) {
        return EINVAL as i64;
    }
    if bar >= 6 || len == 0 {
        return EINVAL as i64;
    }
    if let Err(e) = crate::device_owner::check(bdf, crate::sched::current_pid()) {
        return e as i64;
    }
    let bus = (bdf >> 8) as u8;
    let dev = ((bdf >> 3) & 0x1f) as u8;
    let func = (bdf & 0x7) as u8;
    let (base, bar_len, _is64) = pci_bar(bus, dev, func, bar as u8);
    // 物理地址必须页对齐且落在 CPU 支持的位宽内。BAR 探测读回的可能不是
    // 自己那条寄存器（并发 CF8/CFC 访问，见 PCI_CFG_LOCK），一旦读到
    // 0xFFFF_FFFF 之类的探测图案，这里必须 fail-closed：绝不能把带保留位
    // 的帧号写进用户 PTE（那会造成不可解析的 #PF 死循环）。
    const MAX_PHYS: u64 = 0x0010_0000_0000_0000; // 2^52
    if base == 0 || bar_len == 0 || base % 4096 != 0 || base >= MAX_PHYS {
        return EINVAL as i64;
    }
    let max = (bar_len as u64).min(len);
    if max == 0 || base.saturating_add(max) > MAX_PHYS {
        return EINVAL as i64;
    }
    let pages = ((max + 4095) / 4096) as usize;
    match map_user_range(base, pages, true) {
        Some(va) => va as i64,
        None => ENOMEM as i64,
    }
}

/// SYS_UDRV_DMA_ALLOC(pages, bdf, va_out, iova_out) → 0 / -errno
pub(super) fn sys_udrv_dma_alloc(pages: u64, bdf: u64, va_out: u64, iova_out: u64) -> i32 {
    if pages == 0 || pages > 4096 || va_out == 0 || iova_out == 0 {
        return EINVAL;
    }
    let bdf = bdf as u16;
    if crate::device_owner::is_authority(bdf) {
        return EINVAL;
    }
    let pid = crate::sched::current_pid();
    if let Err(e) = crate::device_owner::check(bdf, pid) {
        return e;
    }
    let Some(domain) = crate::iommu::lookup_domain(bdf) else {
        return EPERM; // 未建 IOMMU 域：fail-closed
    };
    if domain.owner != pid {
        return EPERM; // 域属于别的进程：单 owner
    }
    let Some(phys) = crate::pmm::alloc_kind(crate::pmm::FrameKind::ContigBelow(
        pages as usize,
        0x1_0000_0000,
    )) else {
        return ENOMEM;
    };
    for i in 0..pages {
        unsafe {
            core::ptr::write_bytes(
                crate::vmm::phys_win(phys + i * crate::pmm::PAGE_SIZE as u64),
                0,
                crate::pmm::PAGE_SIZE,
            );
        }
    }
    let Some(va) = map_user_range(phys, pages as usize, false) else {
        crate::pmm::free_frames(phys, pages as usize);
        return ENOMEM;
    };
    // IOVA 由域内分配器给（不再是物理地址）：设备只看到 IOVA，物理布局
    // 不外泄，也为将来把同一 IOVA 重映射到新帧留出空间。
    let Some(iova) = crate::iommu::alloc_dma(bdf, phys, pages as usize) else {
        return ENOMEM;
    };
    if copy_to_user(va_out, &va.to_le_bytes()).is_err()
        || copy_to_user(iova_out, &iova.to_le_bytes()).is_err() {
        return EFAULT;
    }
    DMA_ALLOCS.lock().push(DmaAlloc {
        pid,
        bdf,
        va,
        iova,
        phys,
        pages: pages as usize,
    });
    0
}

/// SYS_UDRV_DMA_FREE(va, pages) → 0 / -errno
///
/// 撤销用户映射（VMA + PTE，走 `sys_munmap` 的唯一实现）→ 撤 IOMMU 域映射
/// （域失效）→ 还帧给 PMM。三步顺序不能变。
pub(super) fn sys_udrv_dma_free(va: u64, pages: u64) -> i32 {
    if pages == 0 || pages > 4096 {
        return EINVAL;
    }
    let pid = crate::sched::current_pid();
    let idx = {
        let g = DMA_ALLOCS.lock();
        g.iter().position(|r| r.pid == pid && r.va == va && r.pages == pages as usize)
    };
    let Some(idx) = idx else {
        return EINVAL;
    };
    let rec = DMA_ALLOCS.lock().remove(idx);
    // 1) 用户映射 + VMA：munmap 会 dec_refcount（2→1）。
    let _ = super::sys_mm::sys_munmap(rec.va, (rec.pages as u64) * crate::pmm::PAGE_SIZE as u64);
    // 2) IOMMU 域映射（清 SLPT 项 + 域失效）。
    crate::iommu::free_dma(rec.bdf, rec.iova, rec.pages);
    // 3) 属主引用。
    crate::pmm::free_frames(rec.phys, rec.pages);
    0
}

/// SYS_UDRV_DMA_SYNC(va, pages) → 0 / -errno
///
/// x86 上设备 DMA 与 CPU 缓存一致（无 PCD/非一致内存），sync 是空操作；
/// 这里只校验参数并返回 0，不假装做了别的事。将来若支持非一致平台
/// （或需要 drain write buffer），实现落在这里。
pub(super) fn sys_udrv_dma_sync(va: u64, pages: u64) -> i32 {
    if pages == 0 || pages > 4096 {
        return EINVAL;
    }
    let pid = crate::sched::current_pid();
    let ok = DMA_ALLOCS
        .lock()
        .iter()
        .any(|r| r.pid == pid && r.va == va && r.pages == pages as usize);
    if ok {
        0
    } else {
        EINVAL
    }
}

/// 进程退出：登记表里的条目直接丢弃（用户帧由 `free_user_pd` 回收，
/// IOMMU 域由 `iommu::release_process` 撤销）。绝不在这里再 free 帧。
pub fn release_dma_process(pid: u32) {
    DMA_ALLOCS.lock().retain(|r| r.pid != pid);
}

/// SYS_UDRV_IRQ_SUBSCRIBE(bdf, port_fd) → vector / -errno。
///
/// 两种等待模式，一条向量只能选一种：
///   * `port_fd == 0`：thread-wake。中断到来时唤醒正在
///     `SYS_UDRV_IRQ_WAIT` 的驱动线程。
///   * `port_fd != 0`：`port_fd` 是驱动自建的**接收端口**。中断里只做原子
///     计数（不取端口锁），驱动在该端口上 `port_recv_timeout` 时把计数
///     合成一条 1 字节消息（值 = 合并次数）并返回；上界等待以首次阻塞的
///     tick 为起点，跨重放不刷新（见 sys_ipc.rs）。两者共用同一个 pending
///     计数，同一进程不要混用。
pub(super) fn sys_udrv_irq_subscribe(bdf: u64, port_fd: u64) -> i32 {
    let bdf = bdf as u16;
    if crate::device_owner::is_authority(bdf) {
        return EINVAL;
    }
    let pid = crate::sched::current_pid();
    if let Err(e) = crate::device_owner::check(bdf, pid) {
        return e;
    }
    // 端口事件模式：`port_fd` 是驱动自己创建的接收端口，事件以 1 字节消息
    // 投递（值 = 合并计数），配合 `port_recv_timeout` 当有界等待。
    let mut irq_port = 0u32;
    if port_fd != 0 {
        let Some(slot) = super::current_proc_slot() else { return ESRCH };
        irq_port = match super::sys_ipc::cap_recv_port(slot, port_fd as u32) {
            Some(id) => id,
            None => return EBADF,
        };
    }
    let bus = ((bdf >> 8) & 0xFF) as u8;
    let dev = ((bdf >> 3) & 0x1F) as u8;
    let func = (bdf & 0x7) as u8;
    let Some((cap_off, bir, table_off)) = find_msix(bus, dev, func) else {
        return super::ENODEV;
    };
    let (bar_base, bar_len, _is64) = pci_bar(bus, dev, func, bir);
    if bar_base == 0 || bar_len == 0 {
        return super::ENODEV;
    }
    let table_phys = bar_base + table_off as u64;
    let page = crate::vmm::map_mmio_persistent(table_phys & !0xFFF);
    if page.is_null() {
        return ENOMEM;
    }
    let entry = unsafe { page.add((table_phys & 0xFFF) as usize) as *mut u32 };
    let apic_id = unsafe { core::arch::x86_64::__cpuid(1).ebx >> 24 };
    let msi_addr = 0xFEE0_0000u32 | (apic_id << 12);
    unsafe {
        core::ptr::write_volatile(entry.add(0), msi_addr);
        core::ptr::write_volatile(entry.add(1), 0);
        core::ptr::write_volatile(entry.add(2), 69);
        core::ptr::write_volatile(entry.add(3), 0); // unmasked
        core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
    }
    // MSI-X Enable(bit15)
    unsafe {
        let cur = pci_read32(bus, dev, func, cap_off);
        let ctrl = ((cur >> 16) as u16) | 0x8000;
        pci_write32(bus, dev, func, cap_off, (cur & 0xFFFF) | ((ctrl as u32) << 16));
    }
    if !crate::driver::user_irq_arm(pid) {
        return EBUSY;
    }
    crate::driver::user_irq_set_port(irq_port);
    69
}

/// SYS_UDRV_IRQ_WAIT(timeout_ms) → 1=有中断 / 0=超时。
pub(super) fn sys_udrv_irq_wait(timeout_ms: u64) -> i32 {
    if any_claim_guard() != 0 {
        return EPERM;
    }
    if crate::driver::user_irq_take() {
        return 1;
    }
    let pid = crate::sched::current_pid();
    let tid = crate::sched::current_tid();
    crate::driver::user_irq_set_waiter(pid, tid);
    if crate::driver::user_irq_take() {
        crate::driver::user_irq_clear_waiter();
        return 1;
    }
    let ticks = (timeout_ms / 10).max(1);
    let dl_ns = crate::time::deadline_ns_from_ticks(crate::time::ticks().saturating_add(ticks));
    {
        let mut procs = crate::process::table_locked();
        if let Some(p) = procs.iter_mut().find(|p| p.pid == pid) {
            if let Some(t) = p.threads.iter_mut().find(|t| t.tid == tid) {
                t.sleep_until = dl_ns;
                t.state = crate::process::ThreadState::Blocked;
                crate::timer::cancel_for(pid, tid);
                crate::timer::add(dl_ns, pid, tid);
            }
        }
    }
    crate::sched::arm_timer_deadline_ns(dl_ns);
    crate::sched::schedule();
    crate::driver::user_irq_clear_waiter();
    if crate::driver::user_irq_take() {
        1
    } else {
        0
    }
}

fn find_msix(bus: u8, dev: u8, func: u8) -> Option<(u8, u8, u32)> {
    let status = unsafe { pci_read32(bus, dev, func, 0x04) } >> 16;
    if status & 0x10 == 0 {
        return None;
    }
    let mut ptr = (unsafe { pci_read32(bus, dev, func, 0x34) } & 0xFF) as u8;
    let mut guard = 0;
    while ptr != 0 && guard < 64 {
        guard += 1;
        let head = unsafe { pci_read32(bus, dev, func, ptr) };
        if head & 0xFF == 0x11 {
            let table = unsafe { pci_read32(bus, dev, func, ptr + 4) };
            let bir = (table & 0x7) as u8;
            let off = table & !0x7;
            return Some((ptr, bir, off));
        }
        ptr = ((head >> 8) & 0xFF) as u8;
    }
    None
}

fn width_mask(width: u64) -> Option<u32> {
    match width {
        1 => Some(0xFF),
        2 => Some(0xFFFF),
        4 => Some(0xFFFF_FFFF),
        _ => None,
    }
}

/// SYS_UDRV_PCI_CFG_READ(bdf, off, width) → value。
/// 只暴露 legacy CF8/CFC 窗口（bus/seg 0），与内核既有驱动同一口径。
pub(super) fn sys_udrv_pci_cfg_read(bdf: u64, off: u64, width: u64) -> i64 {
    let g = cfg_guard(bdf as u16);
    if g != 0 {
        return g as i64;
    }
    let Some(mask) = width_mask(width) else {
        return EINVAL as i64;
    };
    if off >= 4096 {
        return EINVAL as i64;
    }
    let bus = ((bdf >> 8) & 0xFF) as u8;
    let dev = ((bdf >> 3) & 0x1F) as u8;
    let func = (bdf & 0x7) as u8;
    let aligned = (off & !3) as u8;
    let word = unsafe { pci_read32(bus, dev, func, aligned) };
    let shift = ((off & 3) * 8) as u32;
    ((word >> shift) & mask) as i64
}

/// SYS_UDRV_PCI_CFG_WRITE(bdf, off, width, value) → 0。
pub(super) fn sys_udrv_pci_cfg_write(bdf: u64, off: u64, width: u64, value: u64) -> i32 {
    let g = cfg_guard(bdf as u16);
    if g != 0 {
        return g;
    }
    let Some(mask) = width_mask(width) else {
        return EINVAL;
    };
    if off >= 4096 {
        return EINVAL;
    }
    let bus = ((bdf >> 8) & 0xFF) as u8;
    let dev = ((bdf >> 3) & 0x1F) as u8;
    let func = (bdf & 0x7) as u8;
    let aligned = (off & !3) as u8;
    let shift = ((off & 3) * 8) as u32;
    unsafe {
        let cur = pci_read32(bus, dev, func, aligned);
        let merged = (cur & !(mask << shift)) | (((value as u32) & mask) << shift);
        pci_write32(bus, dev, func, aligned, merged);
    }
    0
}

/// SYS_NET_RES_DELIVER(ptr, len)：netdrv 把 net0-res 记录交给内核 demux。
/// 与 netstack→内核的批量路径共用 `socket::net_res_record`（单一实现）。
pub(super) fn sys_net_res_deliver(ptr: u64, len: u64) -> i32 {
    if net_owner_guard() != 0 {
        return EPERM;
    }
    if len < 4 || len > 4096 {
        return EINVAL;
    }
    let mut buf = [0u8; 4096];
    if copy_from_user(ptr, &mut buf[..len as usize]).is_err() {
        return EFAULT;
    }
    crate::socket::net_res_record(&buf[..len as usize]);
    0
}

pub(super) fn sys_udrv_dbg_print(ptr: u64, len: u32) -> i32 {
    if dbg_guard() != 0 {
        return EPERM;
    }
    if len == 0 || len > 512 {
        return EINVAL;
    }
    let mut buf = [0u8; 512];
    if copy_from_user(ptr, &mut buf[..len as usize]).is_err() {
        return EFAULT;
    }
    match core::str::from_utf8(&buf[..len as usize]) {
        Ok(s) => crate::idt::serial_write(s),
        Err(_) => return EINVAL,
    }
    0
}
