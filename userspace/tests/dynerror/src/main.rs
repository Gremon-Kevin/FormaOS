#![no_main]
#![no_std]

#[allow(unused_extern_crates)]
extern crate dynrt;

use dynrt as os;

// dl* 符号走 libc 声明层(2026-10-21 起不手抄 extern)。
use libc::{dlerror, dlopen};

#[no_mangle]
pub extern "C" fn main() {
    let handle = unsafe { dlopen(b"/Apps/system/tests/hello\0".as_ptr() as *const libc::c_char, 0) };
    let error = unsafe { dlerror() };
    if handle.is_null() && !error.is_null() {
        os::write(1, b"[dynerror] invalid ELF: PASS\n");
        os::write(1, b"[dynerror] diagnostic: PASS\n");
    } else {
        os::write(2, b"[dynerror] invalid ELF: FAIL\n");
        os::exit(1);
    }
}
