// kapi — 内核 API 垫片:让移植的 xhci.rs 以原调用形态运行在用户态。
// crate::pmm::alloc_frame_below → forma_udrv_dma_alloc(1 页,<4G DMA)
// crate::vmm::phys_win          → (phys,va) 登记表查询
// crate::idt::serial_line/serial_hex_line → 内核 console 通道
// crate::time::now_ns           → clock_gettime(CLOCK_MONOTONIC)
// crate::sync::SpinLock         → RefCell(单线程服务,无争用)
// crate::driver::kbdout::feed / hidmouse::push_report → INPUT_INJECT
// crate::flight::trace          → 空操作

#![allow(dead_code)]

use std::cell::{RefCell, RefMut};

extern "C" {
    fn forma_udrv_dma_alloc(pages: u32, phys: *mut u64) -> i64;
    fn forma_udrv_input_inject(kind: u32, ptr: *const u8, len: usize) -> i32;
    fn clock_gettime(clk: i32, tp: *mut Timespec) -> i32;
}

#[repr(C)]
struct Timespec {
    tv_sec: i64,
    tv_nsec: i64,
}

// ---------------- 同步(单线程) ----------------

pub mod sync {
    use super::*;
    pub struct SpinLock<T>(RefCell<T>);
    unsafe impl<T> Sync for SpinLock<T> {}
    impl<T> SpinLock<T> {
        pub const fn new(v: T) -> Self {
            SpinLock(RefCell::new(v))
        }
        pub fn lock(&self) -> RefMut<'_, T> {
            match self.0.try_borrow_mut() {
                Ok(g) => g,
                Err(_) => {
                    // 服务单线程:重入即程序错误;落地诊断后中止
                    super::serial_line("[usbdrv] SpinLock reentry!");
                    std::process::exit(3);
                }
            }
        }
        pub fn try_lock(&self) -> Option<RefMut<'_, T>> {
            self.0.try_borrow_mut().ok()
        }
    }
}

// ---------------- DMA 页登记 ----------------

static mut PAGES: Option<Vec<(u64, usize)>> = None; // (phys, va)

pub fn dma_alloc_page() -> Option<(*mut u8, u64)> {
    unsafe {
        let mut phys = 0u64;
        let va = forma_udrv_dma_alloc(1, &mut phys);
        if va <= 0 || phys == 0 {
            return None;
        }
        pages().push((phys, va as usize));
        Some((va as *mut u8, phys))
    }
}

static mut STAGE: Option<(*mut u8, u64)> = None;

/// 控制传输数据阶段共用 DMA 暂存页(懒分配)。用户态栈/堆 VA 不可作
/// DMA 地址——内核态靠 <1GiB 恒等映射侥幸可用,用户态必须显式中转。
pub fn stage_page() -> (*mut u8, u64) {
    unsafe {
        let p = &raw mut STAGE;
        if (*p).is_none() {
            let Some(pg) = dma_alloc_page() else {
                return (core::ptr::null_mut(), 0);
            };
            *p = Some(pg);
        }
        (*p).unwrap()
    }
}

fn pages() -> &'static mut Vec<(u64, usize)> {
    unsafe {
        let p = &raw mut PAGES;
        if (*p).is_none() {
            *p = Some(Vec::new());
        }
        (*p).as_mut().unwrap()
    }
}

pub fn phys_to_va(phys: u64) -> Option<usize> {
    pages().iter().find(|(p, _)| *p == phys).map(|(_, v)| *v)
}

// ---------------- 内核模块形态 ----------------

pub mod pmm {
    pub fn alloc_frame_below(limit: u64) -> Option<u64> {
        let _ = limit; // 恒 <4G(kernel 协议)
        super::dma_alloc_page().map(|(_, phys)| phys)
    }
}

pub mod vmm {
    // 移植文件 dma_phys() 的恒等区判定常数;用户态经登记表查询,这些路径
    // 仅在 DMA 页缺登记时不可达
    pub const PHYS_MAP_BASE: u64 = 0xFFFF_8000_0000_0000;
    pub const BOOTSTRAP_IDENTITY_LIMIT: u64 = 0x4000_0000;
    pub fn phys_win(phys: u64) -> *mut u8 {
        match super::phys_to_va(phys) {
            Some(va) => va as *mut u8,
            None => core::ptr::null_mut(),
        }
    }
}

pub mod idt {
    pub fn serial_line(s: &str) {
        super::serial_line(s);
    }
    pub fn serial_hex_line(tag: &str, v: u64) {
        super::serial_line(&alloc::format!("{}{:x}\n", tag, v));
    }
}

pub mod time {
    use super::{Timespec, clock_gettime};
    pub fn now_ns() -> u64 {
        unsafe {
            let mut ts = Timespec { tv_sec: 0, tv_nsec: 0 };
            if clock_gettime(1, &mut ts) != 0 {
                return 0;
            }
            (ts.tv_sec as u64).wrapping_mul(1_000_000_000).wrapping_add(ts.tv_nsec as u64)
        }
    }
}

pub mod flight {
    pub fn trace(_code: u32, _arg: u64) {}
}

// PCI 配置空间端口访问:用户态无 IOPL,内核已在 OWN 时完成 PCI/MSI 编程;
// 移植文件中的 PCI 路径为死代码,触达即中止。
pub mod io {
    pub unsafe fn outl(_p: u16, _v: u32) { unreachable!("PCI cfg not available userspace"); }
    pub unsafe fn inl(_p: u16) -> u32 { unreachable!("PCI cfg not available userspace"); }
    pub unsafe fn outb(_p: u16, _v: u8) { unreachable!("8042 not available userspace"); }
    pub unsafe fn inb(_p: u16) -> u8 { unreachable!("8042 not available userspace"); }
    pub fn io_wait() {}
}

pub mod driver {
    pub mod kbdout {
        pub fn feed(sc: u8) {
            super::super::serial_inject(1, &[sc]);
        }
    }
    pub mod hidmouse {
        pub fn push_report(report: &[u8; 8]) {
            super::super::serial_inject(2, report);
        }
    }
}

fn serial_inject(kind: u32, data: &[u8]) {
    unsafe {
        forma_udrv_input_inject(kind, data.as_ptr(), data.len());
    }
}

pub fn serial_log(s: &str) {
    serial_line(s);
}

fn serial_line(s: &str) {
    // 诊断通道:console_write(内核 VGA,非阻塞 syscall)。绝不可用 stdout——
    // login 占用 pts 后,stdout 写会阻塞在 pty 缓冲上,挂死整个驱动主循环
    // (曾致块请求 45s 无人服务、mount 全超时)
    unsafe {
        forma_console_write(s.as_ptr(), s.len());
    }
}

extern "C" {
    fn forma_console_write(buf: *const u8, len: usize) -> i32;
}
