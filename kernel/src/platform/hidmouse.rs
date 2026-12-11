// kernel/src/platform/hidmouse.rs — USB HID 定位设备数据面(P5b)
//
// xHCI 的 usb-tablet(绝对定位 HID)报表 → "usbmouse" 共享环。
// 环布局与 kbdout 一致:head@0(消费者推进) tail@4(生产者推进)
// cap@8=2048 data@16,单记录 8 字节定长:
//   [0]=按钮位(bit0=左 bit1=中 bit2=右) [1..2]=X LE16(0..0x7FFF)
//   [3..4]=Y LE16 [5]=滚轮 dz [6..7]=0
//
// 内核只做**数据面**:把报表写进共享环，不解释、不消费、不画指针。
// 消费者是用户态 console 服务（指针图标、滚轮回滚、选区、SGR 上报都在
// 那里），所以改指针样式/滚轮步长不需要重启内核。

use core::sync::atomic::{AtomicU64, Ordering};

/// 帧物理地址在 init 后不变;xHCI IRQ 路径会读它,故用原子量而不是
/// spin lock(中断打断持锁的同 CPU 上下文会自死锁)。
static MOS_FRAME: AtomicU64 = AtomicU64::new(0);

const HEADER: usize = 16;
const MOS_BUF_SIZE: usize = 2048;

/// xHCI 报表投递(kind=2 路径调用)。
pub fn push_report(data: &[u8; 8]) {
    let frame = MOS_FRAME.load(Ordering::Acquire);
    if frame == 0 {
        return;
    }
    let ptr = frame as *mut u8;
    unsafe {
        let mut tail = core::ptr::read_volatile((ptr as *const u32).add(1));
        let head = core::ptr::read_volatile(ptr as *const u32);
        let next = (tail + 8) & (MOS_BUF_SIZE as u32 - 1);
        if next == head {
            return; // 满,丢新留旧
        }
        for (i, &b) in data.iter().enumerate() {
            core::ptr::write_volatile(
                ptr.add(HEADER + ((tail as usize + i) & (MOS_BUF_SIZE - 1))),
                b,
            );
        }
        tail = (tail + 8) & (MOS_BUF_SIZE as u32 - 1);
        core::ptr::write_volatile((ptr as *mut u32).add(1), tail);
    }
}

/// boot 时创建 "usbmouse" 共享环并在 devmgr 设备表登记。
pub fn init() {
    let Some(frame) = crate::pmm::alloc_kind(crate::pmm::FrameKind::Below(0x4000_0000)) else {
        crate::dmesg::log(crate::dmesg::LOG_ERR, "[usbmouse] no low frame");
        return;
    };
    crate::pmm::inc_refcount(frame);
    let shm = crate::vmm::anon_shm_alloc_id();
    let frame = match crate::vmm::anon_shm_frame_insert(shm, 0, frame) {
        Ok(()) => frame,
        Err(existing) => {
            if crate::pmm::dec_refcount(frame) == 0 {
                unsafe { crate::pmm::free_frames(frame, 1) };
            }
            crate::pmm::inc_refcount(existing);
            existing
        }
    };
    crate::ipc_namespace::shm_register(b"usbmouse", shm);
    let ptr = frame as *mut u8;
    unsafe {
        core::ptr::write_bytes(ptr, 0, crate::pmm::PAGE_SIZE);
        *(ptr.add(8) as *mut u32) = MOS_BUF_SIZE as u32;
    }
    MOS_FRAME.store(frame, Ordering::Release);
    crate::driver::driver_register(b"usbmouse", crate::driver::DeviceClass::Mouse);
}
