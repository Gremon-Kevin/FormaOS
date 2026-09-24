#![no_std]
#![feature(thread_local)]

use core::panic::PanicInfo;
use core::sync::atomic::{AtomicBool, Ordering};

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    loop {}
}

/// Exported data exercises R_X86_64_GLOB_DAT/RELATIVE handling.
#[no_mangle]
pub static DYNPROBE_VALUE: u64 = 0x_f0_17_2026;

/// Exported function exercises R_X86_64_JUMP_SLOT handling.
#[no_mangle]
pub extern "C" fn dynprobe_add(left: u64, right: u64) -> u64 {
    left.wrapping_add(right).wrapping_add(DYNPROBE_VALUE)
}

#[thread_local]
#[no_mangle]
pub static mut DYNPROBE_TLS_COUNTER: u64 = 41;

static INITIALIZED: AtomicBool = AtomicBool::new(false);

extern "C" fn dynprobe_init() {
    INITIALIZED.store(true, Ordering::Release);
}

extern "C" fn dynprobe_fini() {
    let bytes = b"[dynprobe] fini: PASS\n";
    unsafe {
        core::arch::asm!(
            "syscall",
            // SYS_WRITE = 4（BSD 谱系，见 abi/syscall_numbers.rs）
            inlateout("rax") 4u64 => _,
            in("rdi") 1u64,
            in("rsi") bytes.as_ptr() as u64,
            in("rdx") bytes.len() as u64,
            lateout("rcx") _, lateout("r11") _, options(nostack),
        );
    }
}

#[used]
#[link_section = ".init_array"]
static DYNP_INIT: extern "C" fn() = dynprobe_init;

#[used]
#[link_section = ".fini_array"]
static DYNP_FINI: extern "C" fn() = dynprobe_fini;

#[no_mangle]
pub extern "C" fn dynprobe_initialized() -> bool {
    INITIALIZED.load(Ordering::Acquire)
}

#[no_mangle]
pub extern "C" fn dynprobe_tls_increment() -> u64 {
    unsafe {
        DYNPROBE_TLS_COUNTER = DYNPROBE_TLS_COUNTER.wrapping_add(1);
        DYNPROBE_TLS_COUNTER
    }
}
