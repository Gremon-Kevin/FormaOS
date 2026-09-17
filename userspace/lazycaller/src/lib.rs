#![no_std]

use core::panic::PanicInfo;

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    loop {}
}

extern "C" {
    fn dynprobe_add(left: u64, right: u64) -> u64;
}

/// The call is intentionally emitted through this image's PLT. The loader's
/// RTLD_LAZY regression invokes it only after the image is active.
#[no_mangle]
pub extern "C" fn lazycaller_add(left: u64, right: u64) -> u64 {
    unsafe { dynprobe_add(left, right) }
}
