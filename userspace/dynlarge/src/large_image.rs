#![no_main]
#![no_std]

use libos as os;

extern "C" {
    fn dlopen(path: *const u8, flags: i32) -> *mut u8;
    fn dlsym(handle: *mut u8, name: *const u8) -> *mut u8;
    fn dlclose(handle: *mut u8) -> i32;
}

#[no_mangle]
pub extern "C" fn main() {
    let handle = unsafe { dlopen(b"/System/lib/liblargeimage.so\0".as_ptr(), 0) };
    let symbol = unsafe { dlsym(handle, b"largeimage_touch\0".as_ptr()) };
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
