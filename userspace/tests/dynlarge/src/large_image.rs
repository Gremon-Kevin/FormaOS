#![no_main]
#![no_std]

use dynrt as os;

// dl* 符号走 libc 声明层(2026-10-21 起不手抄 extern)。
use libc::{dlclose, dlopen, dlsym};

#[no_mangle]
pub extern "C" fn main() {
    let handle = unsafe { dlopen(b"/System/lib/liblargeimage.so\0".as_ptr() as *const libc::c_char, 0) };
    let symbol = unsafe { dlsym(handle, b"largeimage_touch\0".as_ptr() as *const libc::c_char) };
    let value = if symbol.is_null() {
        0
    } else {
        let touch: extern "C" fn() -> u64 = unsafe { core::mem::transmute(symbol) };
        touch()
    };
    if !handle.is_null() && value == 0x3000_0001 && unsafe { dlclose(handle) } == 0 {
        os::write(1, b"[dynlargeimage] PASS\n");
        return;
    }
    os::write(2, b"[dynlargeimage] FAIL\n");
    os::exit(1);
}
