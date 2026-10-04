// src/subsystem/syscall/sys_udrv.rs — 用户态驱动框架 syscall 面(root)
//
// usbdrv 服务进程专用:
//   MMIO_MAP   找 xHCI → PCI MEM/BUSMASTER/MSI → BAR0 映入用户(UC)
//   DMA_ALLOC  分配一页 <4G DMA 帧(PTE_SHM 共享映射,跨 fork 稳定)并回写物理
//   INPUT_INJECT 驱动解码 HID 后注入内核输入路径(kbdout::feed / hidmouse)
//   POLL       IRQ 计数提示(驱动轮询循环)
//   BLK_REGISTER / DEV_NOTIFY / CLR_REG / OWN
//
// 状态机在 modules/driver/udrv.rs;本文件只做参数拷贝与用户页表建立。

use super::{copy_from_user, copy_to_user, EFAULT, EINVAL, ENODEV, ENOMEM, EPERM};
use crate::vmm;
use crate::vmm::VmaKind;

fn root_guard() -> i32 {
    if crate::security::current().is_root() {
        0
    } else {
        EPERM
    }
}

fn current_pid() -> u32 {
    crate::sched::current_pid()
}

fn proc_mut<R>(f: impl FnOnce(&mut crate::process::Process) -> R) -> Option<R> {
    let pid = current_pid();
    let mut procs = crate::process::table_locked();
    procs.iter_mut().find(|p| p.pid == pid).map(f)
}

/// 在进程 mmap 区间找一个未占用 VA 槽(复用 sys_mm 的 VMA+栈互补扫描),
/// 保留页表区间并登记 VMA(MMIO/DMA 页为 eager 映射,不参与 demand paging;
/// VMA 只防后续分配撞区)。MMIO 页无 PTE_SHM:驱动进程禁止 fork。
fn reserve_range(proc: &mut crate::process::Process, pages: usize) -> Option<u64> {
    let base = super::sys_mm::find_non_stack_range(proc, pages)?;
    if !vmm::with_user_page_tables(|| {
        vmm::map_user_range_reserve(&proc.page_dir, base, pages)
    }) {
        return None;
    }
    vmm::vma_insert(
        &mut proc.vmas,
        vmm::Vma {
            base,
            end: base + (pages as u64) * crate::pmm::PAGE_SIZE as u64,
            prot: vmm::VMA_READ | vmm::VMA_WRITE,
            kind: VmaKind::Mmap,
            shared: true,
            shm: 0,
        },
    );
    Some(base)
}

// -----------------------------------------------------------------------
// SYS_UDRV_MMIO_MAP() -> i64(用户 VA / 负 errno)
// -----------------------------------------------------------------------

pub(super) fn sys_udrv_mmio_map() -> i64 {
    if root_guard() != 0 {
        return EPERM as i64;
    }
    let Some(pci) = crate::xhci::find_xhci() else {
        return ENODEV as i64;
    };
    let abar = pci.abar & !0xF;
    // 内核侧持久窗口(MSI 编程要写 BAR 内的 MSI-X 表)
    let kva = vmm::map_mmio_persistent(abar);
    unsafe {
        let command = crate::xhci::pci_read(pci.bus, pci.dev, pci.fun, 0x04);
        crate::xhci::pci_write(pci.bus, pci.dev, pci.fun, 0x04, (command | 0x2 | 0x4) & !0x400);
        if !crate::xhci::enable_msix0(pci.bus, pci.dev, pci.fun, kva) {
            crate::xhci::enable_msi(pci.bus, pci.dev, pci.fun);
        }
    }
    // BAR0 → 用户,512 页(2MiB)覆盖,UC;登记 VMA 防后续分配撞区
    const PAGES: usize = 512;
    let base = match proc_mut(|p| reserve_range(p, PAGES)) {
        Some(Some(b)) => b,
        _ => {
            crate::idt::serial_line("[UDRV] mmio_map: reserve_range failed");
            return ENOMEM as i64;
        }
    };
    let ok = proc_mut(|p| {
        for i in 0..PAGES {
            let frame = abar + (i as u64) * crate::pmm::PAGE_SIZE as u64;
            if !vmm::map_user_frame_uc(&p.page_dir, base + (i as u64) * crate::pmm::PAGE_SIZE as u64, frame) {
                return false;
            }
        }
        true
    });
    match ok {
        Some(true) => {
            crate::idt::serial_line("[UDRV] mmio mapped to user");
            base as i64
        }
        _ => {
            crate::idt::serial_line("[UDRV] mmio_map: leaf map failed");
            ENOMEM as i64
        }
    }
}

// -----------------------------------------------------------------------
// SYS_UDRV_DMA_ALLOC(pages, phys_out) -> i64(用户 VA / 负 errno)
// -----------------------------------------------------------------------

pub(super) fn sys_udrv_dma_alloc(pages: u64, phys_out: u64) -> i64 {
    if root_guard() != 0 {
        return EPERM as i64;
    }
    // xHCI 单页分配足以覆盖:环/上下文/ERST/bounce 均 ≤1 页
    if pages != 1 {
        return EINVAL as i64;
    }
    let Some(frame) = crate::pmm::alloc_frame_below(1u64 << 32) else {
        return ENOMEM as i64;
    };
    let base = match proc_mut(|p| reserve_range(p, pages as usize)) {
        Some(Some(b)) => b,
        _ => return ENOMEM as i64,
    };
    let ok = proc_mut(|p| {
        let mapped = vmm::map_user_frame(&p.page_dir, base, frame, false);
        // 回译验证:PTE 指向的帧 == 请求的帧(曾疑 PTE 落错页表致用户/内核
        // 各看各的内存——DMA 页两侧必须同帧)
        let back = vmm::translate(&p.page_dir, base);
        let msg = alloc::format!(
            "[UDRV] dma va={:x} frame={:x} back={:?}\n",
            base, frame, back
        );
        crate::idt::serial_line(&msg);
        mapped
    });
    if ok != Some(true) {
        return ENOMEM as i64;
    }
    if phys_out != 0 && copy_to_user(phys_out, &frame.to_le_bytes()).is_err() {
        return EFAULT as i64;
    }
    base as i64
}

// -----------------------------------------------------------------------
// SYS_UDRV_INPUT_INJECT(kind, ptr, len) -> i32
// -----------------------------------------------------------------------

pub(super) fn sys_udrv_input_inject(kind: u64, ptr: u64, len: u64) -> i32 {
    if root_guard() != 0 {
        return EPERM;
    }
    const MAX: usize = 8;
    if len == 0 || len > MAX as u64 {
        return EINVAL;
    }
    let mut buf = [0u8; MAX];
    if copy_from_user(ptr, &mut buf[..len as usize]).is_err() {
        return EFAULT;
    }
    // 取证:首笔注入打点(证明用户态 HID 链路通了;此后静默)
    static FIRST: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
    if FIRST.fetch_add(1, core::sync::atomic::Ordering::Relaxed) == 0 {
        crate::idt::serial_line("[UDRV] input_inject first report");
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
// SYS_UDRV_POLL() -> i64(低 32 位 IRQ 计数)
// -----------------------------------------------------------------------

pub(super) fn sys_udrv_poll() -> i64 {
    // 循环活性计数:驱动主循环每轮调用;取样打印 1/1k/10k/60k 次
    static CALLS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
    let n = CALLS.fetch_add(1, core::sync::atomic::Ordering::Relaxed) + 1;
    if n == 1 || n == 1000 || n == 10000 || n == 60000 {
        let msg = alloc::format!("[UDRV] poll call #{} alive\n", n);
        crate::idt::serial_line(&msg);
    }
    crate::udrv::poll_irq_count() as i64
}

// -----------------------------------------------------------------------
// SYS_UDRV_BLK_REGISTER(slot, ctl_phys, data_phys) -> i32
// -----------------------------------------------------------------------

pub(super) fn sys_udrv_blk_register(slot: u64, ctl_phys: u64, data_phys: u64) -> i32 {
    if root_guard() != 0 {
        return EPERM;
    }
    let msg = alloc::format!(
        "[UDRV] blk_register slot={} ctl={:x} data={:x}\n",
        slot, ctl_phys, data_phys
    );
    crate::idt::serial_line(&msg);
    crate::udrv::blk_register(current_pid(), slot, ctl_phys, data_phys, 0, 0)
}

// -----------------------------------------------------------------------
// SYS_UDRV_DEV_NOTIFY(slot, added, sectors, base_lba) -> i32
// -----------------------------------------------------------------------

pub(super) fn sys_udrv_dev_notify(slot: u64, added: u64, packed: u64) -> i32 {
    if root_guard() != 0 {
        return EPERM;
    }
    // libsystem 3 参 ABI:packed = (sectors u32) << 32 | base_lba u32
    let sectors = (packed >> 32) as u32;
    let base_lba = (packed & 0xFFFF_FFFF) as u64;
    let msg = alloc::format!(
        "[UDRV] dev_notify slot={} added={} sectors={} base_lba={}\n",
        slot, added, sectors, base_lba
    );
    crate::idt::serial_line(&msg);
    crate::udrv::dev_notify(slot, added, sectors, base_lba)
}

// -----------------------------------------------------------------------
// SYS_UDRV_CLR_REG(slot) -> i32
// -----------------------------------------------------------------------

pub(super) fn sys_udrv_clr_reg(slot: u64) -> i32 {
    if root_guard() != 0 {
        return EPERM;
    }
    crate::udrv::clr_registered(slot)
}

// -----------------------------------------------------------------------
// SYS_UDRV_OWN() -> i32
// -----------------------------------------------------------------------

pub(super) fn sys_udrv_own() -> i32 {
    if root_guard() != 0 {
        return EPERM;
    }
    crate::udrv::own()
}
