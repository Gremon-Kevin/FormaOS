#![no_std]

use core::panic::PanicInfo;

// One page beyond the former 256 MiB policy ceiling.
const LARGE_IMAGE_BYTES: usize = 256 * 1024 * 1024 + 4096;

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    loop {}
}

// BSS keeps the disk fixture small while forcing a PT_LOAD mapping larger than
// the retired 256 MiB image-size limit.
#[no_mangle]
pub static mut LARGE_IMAGE_BSS: [u8; LARGE_IMAGE_BYTES] = [0; LARGE_IMAGE_BYTES];

#[no_mangle]
pub extern "C" fn largeimage_touch() -> u64 {
    unsafe {
        LARGE_IMAGE_BSS[0] = 1;
        LARGE_IMAGE_BSS[LARGE_IMAGE_BYTES - 1] = 0x30;
        ((LARGE_IMAGE_BSS[LARGE_IMAGE_BYTES - 1] as u64) << 24) | LARGE_IMAGE_BSS[0] as u64
    }
}
