//! drivers/kernel/virtio_gpu — virtio-gpu 可装载内核驱动（slot 3）。
//!
//! 运行时装载模块：内核挂 redoxfs 后从 /System/drivers/kernel 读入。
//! GPU 的「出口」不是 ops 表——init 成功尾段经 api.fb_enable_virtio
//! 把 DMA 帧缓冲 + 三个回调（flush/flush_rect/cursor_move，Kfn_gpu_cb_*
//! 双向同型）交给内核 FramebufferConsole，此后控制台经函数指针直达
//! 本 kmod。故 exports 只填 init。
//!
//! 硬件缺席不是装载失败：init 恒返回 0，控制台留在 GOP 回退路径
//! （与旧内核语义一致：Err 仅打印，无 devmgr 登记）。
//! init 成功后经 api.register_irq 登记中断：MSI-X 多向量 =
//! 64/65/66（ctrl/cursor/config 三表项，同一处理函数读 ISR 排空）；
//! INTx 兜底 = 32+线号（内核 idt 只接 41..43 = PIC 线 9..11）。

#![no_std]
#![no_main]

use abi::kmod::*;
use ksupport;

mod driver;

#[global_allocator]
static ALLOC: ksupport::ApiAlloc = ksupport::ApiAlloc;

/// 入口约定：`kmod_main(&KmodApi) -> &KmodExports`。装载器先调本函数，
/// 再调 `exports.init`。
#[no_mangle]
pub extern "sysv64" fn kmod_main(api: *const KmodApi) -> *const KmodExports {
    ksupport::set_api(api);
    unsafe {
        EXPORTS.init = Some(kmod_init);
        EXPORTS.shutdown = Some(kmod_shutdown);
        &raw const EXPORTS
    }
}

unsafe extern "sysv64" fn kmod_shutdown() -> u64 {
    driver::shutdown()
}

static mut EXPORTS: KmodExports = KmodExports::empty(KMOD_VIRTIO_GPU);

unsafe extern "sysv64" fn kmod_init() -> u64 {
    ksupport::idt::serial_line("[vgpu-kmod] init entered");
    match driver::init() {
        Ok(()) => {
            ksupport::idt::serial_line("[vgpu-kmod] init ok: framebuffer handed to kernel");
            let slot = ksupport::driver::driver_register(
                b"virtio_gpu",
                ksupport::driver::DeviceClass::Display,
            );
            ksupport::driver::driver_set_state(slot, ksupport::driver::DriverState::Ready);
            if driver::msix_active() {
                ksupport::idt::serial_line("[vgpu-kmod] irq mode = msix 64/65/66");
                // 三表项共用一个处理函数：读 ISR 应答 + 排空 used 环，
                // 与向量号无关。
                ksupport::idt::register_irq(64, x_irq);
                ksupport::idt::register_irq(65, x_irq);
                ksupport::idt::register_irq(66, x_irq);
            } else {
                let line = driver::intx_line();
                ksupport::idt::serial_hex_line("[vgpu-kmod] irq mode = intx line=", line as u64);
                if (9..=11).contains(&line) {
                    ksupport::idt::register_irq(32 + line, x_irq);
                }
            }
        }
        Err(()) => {
            // 无设备：kmod 保持装载，控制台留在 GOP 回退路径。
            ksupport::idt::serial_line("[vgpu-kmod] init failed: no virtio-gpu device (GOP path kept)");
        }
    }
    0
}

unsafe extern "sysv64" fn x_irq() {
    driver::handle_interrupt();
}
