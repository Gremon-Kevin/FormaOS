#![no_main]
#![no_std]

#[allow(unused_extern_crates)]
extern crate dynrt;

use dynrt as os;

extern "C" {
    fn dlopen(path: *const u8, flags: i32) -> *mut u8;
    fn dlerror() -> *const u8;
}

#[no_mangle]
pub extern "C" fn main() {
    let handle = unsafe { dlopen(b"/System/bin/hello\0".as_ptr(), 0) };
    let error = unsafe { dlerror() };
    if handle.is_null() && !error.is_null() {
        os::write(1, b"[dynerror] invalid ELF: PASS\n");
        os::write(1, b"[dynerror] diagnostic: PASS\n");
    } else {
        os::write(2, b"[dynerror] invalid ELF: FAIL\n");
        os::exit(1);
    }
}
