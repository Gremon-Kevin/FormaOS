//! drivers/kernel/virtio_net — virtio-net 可装载内核驱动（slot 4）。
//!
//! 运行时装载模块：内核挂盘 worker 在 redoxfs 就绪后从 /System/drivers
//! 读入。出口面 = NetOps：tick（sched 每轮调：tx 环排空 + used 环兜底
//! + res demux 转交 socket 层）与 req_ring_push（netstack 出站帧入环）。
//! rx/tx/res 四条 SHM 环在 init 内经 anon_shm_* 建立，netstack 以名字
//! 挂接，不经 ABI。
//!
//! 硬件缺席不是装载失败：init 恒返回 0（present=0，tick 空转），与旧
//! 内核语义一致（Err 仅打印，无 devmgr 登记）。MSI-X 失败也不阻塞：vector
//! 69 钩子恒登记（无 MSI 时永不触发，tick 轮询兜底——旧内核 idt 69 号
//! 分支即无条件直调）。

#![no_std]
#![no_main]

extern crate alloc;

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
        EXPORTS.net = NetOps {
            tick: Some(x_tick),
            req_ring_push: Some(x_req_ring_push),
        };
        &raw const EXPORTS
    }
}

unsafe extern "sysv64" fn kmod_shutdown() -> u64 {
    driver::shutdown()
}

static mut EXPORTS: KmodExports = KmodExports::empty(KMOD_VIRTIO_NET);

unsafe extern "sysv64" fn kmod_init() -> u64 {
    match driver::init() {
        Ok(()) => {
            let slot = ksupport::driver::driver_register(
                b"net0",
                ksupport::driver::DeviceClass::Network,
            );
            ksupport::driver::driver_set_state(slot, ksupport::driver::DriverState::Ready);
            ksupport::idt::register_irq(69, x_irq);
        }
        Err(()) => {
            // 无设备：kmod 保持装载（present=0），tick 空转。
        }
    }
    0
}

unsafe extern "sysv64" fn x_irq() {
    driver::handle_interrupt();
}

unsafe extern "sysv64" fn x_tick() {
    driver::tick();
}

unsafe extern "sysv64" fn x_req_ring_push(buf: *const u8, len: usize) -> u8 {
    if buf.is_null() || len == 0 {
        return 0;
    }
    let b = unsafe { core::slice::from_raw_parts(buf, len) };
    driver::req_ring_push(b) as u8
}
