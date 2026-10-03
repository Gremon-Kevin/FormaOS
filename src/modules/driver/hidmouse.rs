// src/modules/driver/hidmouse.rs — USB HID 定位设备数据面(P5b)
//
// xHCI 的 usb-tablet(绝对定位 HID)报表 → "usbmouse" 共享环。
// 环布局与 kbdout 一致:head@0(消费者推进) tail@4(生产者推进)
// cap@8=2048 data@16,单记录 8 字节定长:
//   [0]=按钮位(bit0=左 bit1=中 bit2=右) [1..2]=X LE16(0..0x7FFF)
//   [3..4]=Y LE16 [5]=滚轮 dz [6..7]=0
//
// 消费者暂缺(图形合成器后续接入);devmgr 设备表以 Mouse 类登记,
// 设备可见即为本阶段验收。数据面先行,渲染挂到显示合成层后零改动。

use crate::sync::SpinLock;

static MOS_FRAME: SpinLock<u64> = SpinLock::new(0);

const HEADER: usize = 16;
const MOS_BUF_SIZE: usize = 2048;

/// xHCI 报表投递(kind=2 路径调用)。
pub fn push_report(data: &[u8; 8]) {
    let frame = *MOS_FRAME.lock();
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

/// boot 时创建 "usbmouse" 共享环并在 DSM 设备表登记。
pub fn init() {
    let Some(frame) = crate::pmm::alloc_frame_below(0x4000_0000) else {
        crate::idt::serial_line("[usbmouse] no low frame");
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
    crate::vmm::anon_shm_name_register(shm, b"usbmouse");
    let ptr = frame as *mut u8;
    unsafe {
        core::ptr::write_bytes(ptr, 0, crate::pmm::PAGE_SIZE);
        *(ptr.add(8) as *mut u32) = MOS_BUF_SIZE as u32;
    }
    *MOS_FRAME.lock() = frame;
    crate::driver::driver_register(b"usbmouse", crate::driver::DeviceClass::Mouse);
    crate::idt::serial_line("[usbmouse] kernel pointing device ready");
}
