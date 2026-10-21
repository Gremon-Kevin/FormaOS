#![no_main]
#![no_std]

use dynrt as os;

// dl* 符号走 libc 声明层(2026-10-21 起不手抄 extern)。
use libc::{dlclose, dlopen, dlsym};

#[no_mangle]
pub extern "C" fn main() {
    os::write(2, b"[dynlargesymbols] before dlopen\n");
    let handle = unsafe { dlopen(b"/System/lib/liblargesymbols.so\0".as_ptr() as *const libc::c_char, 0) };
    os::write(2, b"[dynlargesymbols] after dlopen\n");
    let symbol = unsafe { dlsym(handle, b"large_symbol_69999\0".as_ptr() as *const libc::c_char) };
    os::write(2, b"[dynlargesymbols] after dlsym\n");
    if !handle.is_null() && !symbol.is_null() && unsafe { dlclose(handle) } == 0 {
        os::write(2, b"[dynlargesymbols] after dlclose\n");
        os::write(1, b"[dynlargesymbols] PASS\n");
        return;
    }
    os::write(2, b"[dynlargesymbols] FAIL\n");
    os::exit(1);
}
