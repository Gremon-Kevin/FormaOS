// src/modules/driver/udrv.rs — 用户态驱动框架(UDRV)
//
// usbdrv 服务进程经本模块接管 xHCI 控制器:内核移交 MMIO/DMA/中断事件,
// 块 I/O 经"控制页+数据 bounce 页"共享协议转发给驱动进程。
// 用户地址空间的 MMIO/DMA 建立逻辑在 sys_udrv.rs(syscall 层)。
//
// 控制权移交语义(dsm-design §11:驱动重启 = 设备重置):SYS_UDRV_OWN 时
// 内核 xhci 停机清登记,usbdrv 复位控制器重新枚举,经 DEV_NOTIFY 重登记。
//
// 块请求协议(每盘两页,均为 <4G DMA 页,usbdrv 经 SYS_UDRV_DMA_ALLOC 分配):
//   控制页 ctl_phys(单请求槽;blkcache 4K 块粒度天然串行):
//     0x00 magic u32 = 0x5544_5256 ('UDRV')
//     0x04 rw u8(0=读 1=写)  0x05 count u8(512B 扇区,≤8)
//     0x08 lba u64           0x10 data_len u32
//     0x14 status i32(驱动写,0=成功)
//     0x18 req_cookie u64(内核写,驱动回读校验)
//     0x20 done u32(驱动写 1 = 完成)
//   数据页 data_phys:读=驱动填内核取;写=内核放驱动 DMA。
//
// 等待模型:内核线程提交后循环 sched_yield_current() 让出并轮询控制页
// done 位(合作调度保证 1 CPU 下驱动得以运行);usbdrv 以轮询+短睡为主
// 循环(SYS_UDRV_POLL 取 IRQ 计数,响应端口变更/事件环/BLOCK 请求)。

use crate::sync::SpinLock;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

pub const MAX_USB_DISKS: usize = 8;
const CTL_MAGIC: u32 = 0x5544_5256;

pub struct UdrvDisk {
    pub owner_pid: u32,
    pub ctl_phys: u64,
    pub data_phys: u64,
    pub sectors: u32,     // 全盘 512B 扇区数(READ CAPACITY)
    pub base_lba: u64,    // 第一分区起始 LBA(整盘=0)
    pub registered: bool, // 卷登记位(unmount 清,等价 msc_clear_registered)
    pub present: bool,    // 驱动侧在位状态(DEV_NOTIFY 维护)
}

struct State {
    active: bool,
    irq_count: u64,
    disks: [Option<UdrvDisk>; MAX_USB_DISKS],
}

static STATE: SpinLock<State> = SpinLock::new(State {
    active: false,
    irq_count: 0,
    disks: [const { None }; MAX_USB_DISKS],
});
static COOKIE: AtomicU64 = AtomicU64::new(1);

pub fn is_active() -> bool {
    STATE.lock().active
}

/// IDT 68 臂:udrv 接管后仅计数(设备寄存器全归 usbdrv,内核不碰 MMIO)。
pub fn on_irq() {
    STATE.lock().irq_count += 1;
}

/// SYS_UDRV_OWN:标记驱动接管(幂等)。USB 无内核态驱动,接管只是状态位;
/// 驱动重启 = 设备重置:重启进程重新枚举,sync 后经 DEV_NOTIFY 重登记。
pub fn own() -> i32 {
    let mut st = STATE.lock();
    st.active = true;
    crate::idt::serial_line("[UDRV] active: usbdrv owns xHCI (userspace driver)");
    0
}

/// SYS_UDRV_POLL:IRQ 计数(截断低 32 位),驱动感知中断到达的提示。
pub fn poll_irq_count() -> u32 {
    STATE.lock().irq_count as u32
}

// -----------------------------------------------------------------------
// 盘登记与容量(usbdrv 枚举 MSC 后经 syscall 登记)
// -----------------------------------------------------------------------

pub fn blk_register(pid: u32, slot: u64, ctl_phys: u64, data_phys: u64, sectors: u32, base_lba: u64) -> i32 {
    if slot as usize >= MAX_USB_DISKS || ctl_phys == 0 || data_phys == 0 {
        return crate::syscall::EINVAL;
    }
    let mut st = STATE.lock();
    st.disks[slot as usize] = Some(UdrvDisk {
        owner_pid: pid,
        ctl_phys,
        data_phys,
        sectors,
        base_lba,
        registered: false,
        present: false,
    });
    0
}

/// SYS_UDRV_CLR_REG(unmount 后):重置登记位,允许 DEV_NOTIFY 重登记。
pub fn clr_registered(slot: u64) -> i32 {
    let mut st = STATE.lock();
    match st.disks.get_mut(slot as usize).and_then(|d| d.as_mut()) {
        Some(d) => {
            d.registered = false;
            0
        }
        None => crate::syscall::ENODEV,
    }
}

/// DEV_NOTIFY:驱动侧在位状态维护。**不得做任何 FS/blkcache 操作**——
/// usbdrv 可能在 FS 线程持 CACHE 全局锁让出等待块请求完成时被调度,
/// 若此处再取 blkcache 锁即自死锁;卷登记/摘除由 devmgr 的
/// SYS_VOL_SCAN → reconcile() 在独立进程上下文执行。
pub fn dev_notify(slot: u64, added: u64, sectors: u32, base_lba: u64) -> i32 {
    if slot as usize >= MAX_USB_DISKS {
        return crate::syscall::EINVAL;
    }
    let mut st = STATE.lock();
    match st.disks[slot as usize].as_mut() {
        Some(d) => {
            d.sectors = sectors;
            d.base_lba = base_lba;
            d.present = added != 0;
            0
        }
        None => crate::syscall::ENODEV,
    }
}

/// 卷对账(devmgr 进程上下文):在位未登记 → register_pending(自动挂载
/// + DSM 事件);掉线已登记 → usb_detached(关 FS 实例/删占位目录/缓存失效)。
pub fn reconcile() {
    let mut attach: Vec<usize> = Vec::new();
    let mut detach: Vec<usize> = Vec::new();
    {
        let st = STATE.lock();
        for (i, d) in st.disks.iter().enumerate() {
            match d {
                Some(d) if d.present && !d.registered => attach.push(i),
                Some(d) if !d.present && d.registered => detach.push(i),
                _ => {}
            }
        }
    }
    {
        let mut st = STATE.lock();
        for &i in &attach {
            if let Some(d) = st.disks[i].as_mut() {
                d.registered = true;
            }
        }
        for &i in &detach {
            if let Some(d) = st.disks[i].as_mut() {
                d.registered = false;
            }
        }
    }
    // FS 操作全部在锁外(devmgr 上下文,与内核 xhci reconcile 同纪律)
    for i in attach {
        crate::volumes::register_pending(crate::xhci::USB_VOL_BASE + i);
    }
    for i in detach {
        crate::volumes::usb_detached(i);
    }
}

/// 容量查询(blkcache LIMITS / volumes 边界 / fat32 exfat vol_sectors)。
pub fn usb_sectors(disk: usize) -> u32 {
    let st = STATE.lock();
    st.disks.get(disk).and_then(|d| d.as_ref()).map(|d| d.sectors).unwrap_or(0)
}

pub fn usb_base_lba(disk: usize) -> u64 {
    let st = STATE.lock();
    st.disks.get(disk).and_then(|d| d.as_ref()).map(|d| d.base_lba).unwrap_or(0)
}

pub fn usb_disk_count() -> usize {
    let st = STATE.lock();
    st.disks.iter().filter(|d| d.is_some()).count()
}

pub fn disk_owned(disk: usize) -> bool {
    let st = STATE.lock();
    st.disks.get(disk).map(|d| d.is_some()).unwrap_or(false)
}

/// 块请求(blkcache phys_read/phys_write 调用,进程上下文):写控制页头 →
/// 合作让出轮询 done → 拷数据。上界 12s(墙钟;TCG 4K 传输远小于此)。
pub fn blk_request(disk: usize, write: bool, lba: u64, sectors: usize, buf: &mut [u8]) -> Result<(), ()> {
    let (ctl_phys, data_phys) = {
        let st = STATE.lock();
        let d = st.disks.get(disk).and_then(|d| d.as_ref()).ok_or(())?;
        (d.ctl_phys, d.data_phys)
    };
    let ctl = unsafe { crate::vmm::phys_win(ctl_phys) };
    let data = unsafe { crate::vmm::phys_win(data_phys) };
    let cookie = COOKIE.fetch_add(1, Ordering::Relaxed);
    {
        // 首请求取证:内核侧的 phys→va 解析(排查恒等/窗口别名)
        static FIRST_REQ: AtomicU64 = AtomicU64::new(0);
        if FIRST_REQ.fetch_add(1, Ordering::Relaxed) == 0 {
            crate::idt::serial_hex_line("[UDRV] ctl_phys=", ctl_phys);
            crate::idt::serial_hex_line("[UDRV] ctl kva=", ctl as u64);
        }
    }
    unsafe {
        core::ptr::write_volatile(ctl.add(0x00).cast::<u32>(), CTL_MAGIC);
        core::ptr::write_volatile(ctl.add(0x04).cast::<u8>(), write as u8);
        core::ptr::write_volatile(ctl.add(0x05).cast::<u8>(), sectors as u8);
        core::ptr::write_volatile(ctl.add(0x08).cast::<u64>(), lba);
        core::ptr::write_volatile(ctl.add(0x10).cast::<u32>(), (sectors * 512) as u32);
        core::ptr::write_volatile(ctl.add(0x14).cast::<i32>(), 0i32);
        core::ptr::write_volatile(ctl.add(0x18).cast::<u64>(), cookie);
        core::ptr::write_volatile(ctl.add(0x20).cast::<u32>(), 0u32);
    }
    if write {
        let dst = unsafe { core::slice::from_raw_parts_mut(data, buf.len()) };
        dst.copy_from_slice(buf);
    }
    // 45s:驱动单线程,枚举其它设备(每台控制传输在 TCG 下可达 10-30s)
    // 期间无法服务块请求;请求槽会被驱动循环尽快取走,这里只需容纳最坏
    // 的枚举时长
    let deadline = crate::time::now_ns() + 45_000_000_000u64;
    loop {
        let done = unsafe {
            core::ptr::read_volatile(ctl.add(0x20).cast::<u32>()) == 1
                && core::ptr::read_volatile(ctl.add(0x18).cast::<u64>()) == cookie
        };
        if done {
            break;
        }
        if crate::time::now_ns() > deadline {
            crate::idt::serial_line("[UDRV] blk request timeout");
            // 取证:恒等 VA 与高窗口 VA 各读一次对照(判定内核侧恒等映射
            // 是否真指向该物理帧)
            let hi = unsafe { crate::vmm::phys_win_high(ctl_phys) };
            let magic_id = unsafe { core::ptr::read_volatile(ctl.cast::<u32>()) };
            let magic_hi = unsafe { core::ptr::read_volatile(hi.cast::<u32>()) };
            let ck_hi = unsafe { core::ptr::read_volatile(hi.add(0x18).cast::<u64>()) };
            let heartbeat = unsafe { core::ptr::read_volatile(hi.add(0x2C).cast::<u64>()) };
            let seen = unsafe { core::ptr::read_volatile(hi.add(0x30).cast::<u64>()) };
            crate::idt::serial_hex_line("[UDRV] magic_id=", magic_id as u64);
            crate::idt::serial_hex_line("[UDRV] magic_hi=", magic_hi as u64);
            crate::idt::serial_hex_line("[UDRV] cookie_hi=", ck_hi);
            crate::idt::serial_hex_line("[UDRV] stage_mark=", heartbeat);
            crate::idt::serial_hex_line("[UDRV] driver_seen_cookie=", seen);
            return Err(());
        }
        // 合作让出:驱动线程得以推进(1 CPU 也安全;持 blkcache 锁让出
        // 无死锁——usbdrv 只碰 UDRV 状态,不取 blkcache/FS 锁)
        crate::sched::sched_yield_current();
    }
    let status = unsafe { core::ptr::read_volatile(ctl.add(0x14).cast::<i32>()) };
    if !write && status == 0 {
        let src = unsafe { core::slice::from_raw_parts(data, buf.len()) };
        buf.copy_from_slice(src);
    }
    if status == 0 {
        Ok(())
    } else {
        Err(())
    }
}
