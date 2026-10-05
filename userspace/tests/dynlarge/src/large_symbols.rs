#![no_main]
#![no_std]

use dynrt as os;

extern "C" {
    fn dlopen(path: *const u8, flags: i32) -> *mut u8;
    fn dlsym(handle: *mut u8, name: *const u8) -> *mut u8;
    fn dlclose(handle: *mut u8) -> i32;
}

#[no_mangle]
pub extern "C" fn main() {
    os::write(2, b"[dynlargesymbols] before dlopen\n");
    let handle = unsafe { dlopen(b"/System/lib/liblargesymbols.so\0".as_ptr(), 0) };
    os::write(2, b"[dynlargesymbols] after dlopen\n");
    let symbol = unsafe { dlsym(handle, b"large_symbol_69999\0".as_ptr()) };
    os::write(2, b"[dynlargesymbols] after dlsym\n");
    if !handle.is_null() && !symbol.is_null() && unsafe { dlclose(handle) } == 0 {
        os::write(2, b"[dynlargesymbols] after dlclose\n");
        os::write(1, b"[dynlargesymbols] PASS\n");
        return;
    }
    os::write(2, b"[dynlargesymbols] FAIL\n");
    os::exit(1);
}
