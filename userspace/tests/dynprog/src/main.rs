#![no_main]
#![no_std]

#[allow(unused_extern_crates)]
extern crate dynrt;

use core::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
use dynrt as os;
static THREAD_RESULT: AtomicU8 = AtomicU8::new(0);
static TLSPROBE_INCREMENT: AtomicUsize = AtomicUsize::new(0);

fn print_dlerror() {
    let error = unsafe { dlerror() };
    if error.is_null() {
        return;
    }
    let mut len = 0usize;
    unsafe {
        while len < 128 && *error.add(len) != 0 {
            len += 1;
        }
    }
    if len != 0 {
        unsafe {
            os::write(2, core::slice::from_raw_parts(error as *const u8, len));
        }
    }
    os::write(2, b"\n");
}

extern "C" fn tls_thread() -> ! {
    let value = unsafe { dynprobe_tls_increment() };
    THREAD_RESULT.store(if value == 42 { 1 } else { 2 }, Ordering::Release);
    while TLSPROBE_INCREMENT.load(Ordering::Acquire) == 0 {
        core::hint::spin_loop();
    }
    let increment: extern "C" fn() -> u64 =
        unsafe { core::mem::transmute(TLSPROBE_INCREMENT.load(Ordering::Acquire)) };
    let probe_value = increment();
    THREAD_RESULT.store(
        if value == 42 && probe_value == 8 {
            3
        } else {
            4
        },
        Ordering::Release,
    );
    loop {
        core::hint::spin_loop();
    }
}

// dynprobe_* 为测试伴生 crate 符号(合法手写声明类别);dl* 走 libc
// 声明层(2026-10-21 起不手抄 extern)。system_abi_version 不入任何声明层
// (libsystem 私有平台符号;dynrt 族无法挂 libsystem-sys——与 dynrt 自带
// _start 冲突),改由 dlsym 路径取值,PLT 覆盖由 libc::dl* 保持。
extern "C" {
    static DYNPROBE_VALUE: u64;
    fn dynprobe_add(left: u64, right: u64) -> u64;
    fn dynprobe_initialized() -> bool;
    fn dynprobe_tls_increment() -> u64;
}

use libc::{dlclose, dlerror, dlopen, dlsym};

const RTLD_GLOBAL: i32 = 0x100;
const RTLD_LAZY: i32 = 1;
const RTLD_NEXT: *mut libc::c_void = usize::MAX as *mut libc::c_void;

#[no_mangle]
pub extern "C" fn main() {
    let value = unsafe { DYNPROBE_VALUE };
    let sum = unsafe { dynprobe_add(2, 3) };
    let dl_handle =
        unsafe { dlopen(b"/System/lib/libsystem.so\0".as_ptr() as *const libc::c_char, 0) };
    let dl_symbol =
        unsafe { dlsym(dl_handle, b"system_abi_version\0".as_ptr() as *const libc::c_char) };
    let dl_abi = if !dl_symbol.is_null() {
        let function: extern "C" fn() -> u32 = unsafe { core::mem::transmute(dl_symbol) };
        function()
    } else {
        0
    };
    // system_abi_version 取值走 dlsym 路径(理由见文件中部注释)。
    let abi = dl_abi;
    let dl_ok = !dl_handle.is_null() && dl_abi == 1 && unsafe { dlclose(dl_handle) } == 0;
    let next_symbol =
        unsafe { dlsym(RTLD_NEXT, b"system_abi_version\0".as_ptr() as *const libc::c_char) };
    let next_abi = if !next_symbol.is_null() {
        let function: extern "C" fn() -> u32 = unsafe { core::mem::transmute(next_symbol) };
        function()
    } else {
        0
    };
    let next_ok = next_abi == 1;
    let lazy_handle =
        unsafe { dlopen(b"/System/lib/liblazycaller.so\0".as_ptr() as *const libc::c_char, RTLD_LAZY) };
    let lazy_symbol =
        unsafe { dlsym(lazy_handle, b"lazycaller_add\0".as_ptr() as *const libc::c_char) };
    let lazy_value = if lazy_symbol.is_null() {
        0
    } else {
        let function: extern "C" fn(u64, u64) -> u64 = unsafe { core::mem::transmute(lazy_symbol) };
        function(2, 3)
    };
    let lazy_ok = !lazy_handle.is_null()
        && lazy_value == value + 5
        && unsafe { dlclose(lazy_handle) } == 0;
    if lazy_ok {
        os::write(1, b"[dynprog] lazy binding: PASS\n");
    }
    if next_ok {
        os::write(1, b"[dynprog] RTLD_NEXT: PASS\n");
    }
    let weak_handle =
        unsafe { dlopen(b"/System/lib/libweakprobe.so\0".as_ptr() as *const libc::c_char, 0) };
    let local_global_symbol =
        unsafe { dlsym(core::ptr::null_mut(), b"binding_value\0".as_ptr() as *const libc::c_char) };
    let local_symbol =
        unsafe { dlsym(weak_handle, b"binding_value\0".as_ptr() as *const libc::c_char) };
    let local_value = if local_symbol.is_null() {
        0
    } else {
        unsafe { *(local_symbol as *const u64) }
    };
    let strong_handle =
        unsafe { dlopen(b"/System/lib/libstrongprobe.so\0".as_ptr() as *const libc::c_char, RTLD_GLOBAL) };
    let binding_symbol =
        unsafe { dlsym(core::ptr::null_mut(), b"binding_value\0".as_ptr() as *const libc::c_char) };
    let binding_value = if binding_symbol.is_null() {
        0
    } else {
        unsafe { *(binding_symbol as *const u64) }
    };
    let strong_close = if strong_handle.is_null() {
        -1
    } else {
        unsafe { dlclose(strong_handle) }
    };
    let after_close =
        unsafe { dlsym(core::ptr::null_mut(), b"binding_value\0".as_ptr() as *const libc::c_char) };
    let strong_reload =
        unsafe { dlopen(b"/System/lib/libstrongprobe.so\0".as_ptr() as *const libc::c_char, RTLD_GLOBAL) };
    let reloaded_symbol =
        unsafe { dlsym(core::ptr::null_mut(), b"binding_value\0".as_ptr() as *const libc::c_char) };
    let reloaded_value = if reloaded_symbol.is_null() {
        0
    } else {
        unsafe { *(reloaded_symbol as *const u64) }
    };
    let strong_reload_close = if strong_reload.is_null() {
        -1
    } else {
        unsafe { dlclose(strong_reload) }
    };
    let weak_close = if weak_handle.is_null() {
        -1
    } else {
        unsafe { dlclose(weak_handle) }
    };
    let weak_binding_ok = !weak_handle.is_null()
        && local_global_symbol.is_null()
        && local_value == 7
        && !strong_handle.is_null()
        && binding_value == 99
        && strong_close == 0
        && after_close.is_null()
        && !strong_reload.is_null()
        && reloaded_value == 99
        && strong_reload_close == 0
        && weak_close == 0;
    if weak_binding_ok {
        os::write(1, b"[dynprog] weak/strong binding: PASS\n");
        os::write(1, b"[dynprog] RTLD_LOCAL scope: PASS\n");
    }
    let bad_handle = unsafe { dlopen(b"/Apps/system/tests/hello\0".as_ptr() as *const libc::c_char, 0) };
    let bad_elf_ok = bad_handle.is_null() && !unsafe { dlerror() }.is_null();
    if bad_elf_ok {
        os::write(1, b"[dynprog] error ELF: PASS\n");
    }
    let initialized = unsafe { dynprobe_initialized() };
    let tls_first = unsafe { dynprobe_tls_increment() };
    let tls_second = unsafe { dynprobe_tls_increment() };
    let mut fs_base = 0;
    let fs_ok = os::arch_get_fs(&mut fs_base) == 0 && fs_base != 0;
    let parent_tls = unsafe { dynprobe_tls_increment() };
    let stack = os::mmap(4096);
    let child = if stack > 0 {
        os::clone(tls_thread as usize as u64, stack as u64 + 4096, 0)
    } else {
        -1
    };
    for _ in 0..16 {
        let _ = os::sched_yield();
    }
    let tls_file = os::open(b"/System/lib/libtlsprobe.so\0", os::O_RDONLY);
    if tls_file >= 0 {
        let _ = os::close(tls_file as u32);
    }
    let tls_handle = unsafe { dlopen(b"/System/lib/libtlsprobe.so\0".as_ptr() as *const libc::c_char, 0) };
    if tls_handle.is_null() {
        os::write(2, b"[dynprog] tlsprobe dlopen: ");
        print_dlerror();
    }
    let tls_symbol = unsafe { dlsym(tls_handle, b"tlsprobe_increment\0".as_ptr() as *const libc::c_char) };
    TLSPROBE_INCREMENT.store(tls_symbol as usize, Ordering::Release);
    for _ in 0..16 {
        let _ = os::sched_yield();
    }
    let tls_parent = if !tls_symbol.is_null() {
        let increment: extern "C" fn() -> u64 = unsafe { core::mem::transmute(tls_symbol) };
        increment()
    } else {
        0
    };
    let tls_close = if tls_handle.is_null() {
        -1
    } else {
        unsafe { dlclose(tls_handle) }
    };
    let tls_unload_busy = tls_close == -16;
    let thread_ok = child >= 0
        && (parent_tls == 44 || parent_tls == 45) // clone TLS shared
        && THREAD_RESULT.load(Ordering::Acquire) == 3
        && tls_parent == 8
        && tls_unload_busy;
    if value == 0x_f0_17_2026
        && sum == value + 5
        && abi == 1
        && dl_ok
        && next_ok
        && lazy_ok
        && weak_binding_ok
        && initialized
        && tls_first >= 42
        && tls_second == tls_first + 1
        && fs_ok
        && thread_ok
    {
        os::write(1, b"[dynprog] system + reloc + tls + thread: PASS\n");
        os::write(1, b"[dynprog] TLS unload concurrency: PASS\n");
        return;
    }
    if child < 0 {
        os::write(2, b"[dynprog] thread: clone failed\n");
    } else if parent_tls != 44 {
        os::write(2, b"[dynprog] thread: parent TLS=");
        os::print_u32(parent_tls as u32);
        os::write(2, b"\n");
    } else if THREAD_RESULT.load(Ordering::Acquire) == 0 {
        os::write(2, b"[dynprog] thread: child not scheduled\n");
    } else {
        os::write(2, b"[dynprog] thread: child TLS shared\n");
    }
    os::write(2, b"[dynprog] tlsprobe handle=");
    os::print_u32(tls_handle as usize as u32);
    os::write(2, b" file=");
    os::print_u32(tls_file as u32);
    os::write(2, b" symbol=");
    os::print_u32(tls_symbol as usize as u32);
    os::write(2, b" child=");
    os::print_u32(THREAD_RESULT.load(Ordering::Acquire) as u32);
    os::write(2, b" parent=");
    os::print_u32(tls_parent as u32);
    os::write(2, b" close=");
    os::print_u32(tls_close as u32);
    os::write(2, b"\n");
    os::write(2, b"[dynprog] system + reloc + tls: FAIL\n");
    os::exit(1);
}
