#![no_std]
#![feature(thread_local)]

use core::panic::PanicInfo;

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! { loop {} }

#[thread_local]
static mut TLS_VALUE: u64 = 7;

#[no_mangle]
pub extern "C" fn tlsprobe_increment() -> u64 {
    unsafe {
        TLS_VALUE = TLS_VALUE.wrapping_add(1);
        TLS_VALUE
    }
}
