// userspace/libos/src/rt.rs — 用户态运行时
//
// 栈布局（内核 exec 建立，System-V x86_64）：
//   [rsp+0]           = argc  (u64)
//   [rsp+8 .. ]       = argv[0..argc] (u64 ptrs), then NULL
//   [rsp+8+(argc+1)*8 ..] = envp[0..envc] (u64 ptrs), then NULL
//
// _start 提取 argc/argv/envp 存入全局，然后调 main()。

use crate::syscall as sc;
use core::arch::global_asm;
use core::fmt::Write;
use core::sync::atomic::{AtomicUsize, Ordering};

// -----------------------------------------------------------------------
// _start — 内核已在栈上布局 argc/argv/envp（静态 no_std 程序入口）
// std 程序（feature std-entry）用 crate::std_entry 的 _start，这里不编译。
// -----------------------------------------------------------------------
#[cfg(not(feature = "std-entry"))]
global_asm!(
    ".intel_syntax noprefix",
    ".global _start",
    ".code64",
    "_start:",
    // rdi = argc
    "mov  rdi, [rsp]",
    // rsi = &argv[0]  (rsp+8)
    "lea  rsi, [rsp + 8]",
    // rdx = &envp[0] = argv + (argc+1) entries of 8 bytes
    //   = rsp + 8 + (argc+1)*8
    "lea  rdx, [rsp + 8]", // rdx = argv base
    "lea  rax, [rdi + 1]", // rax = argc+1
    "shl  rax, 3",         // rax = (argc+1)*8
    "add  rdx, rax",       // rdx = &envp[0]
    "xor  rbp, rbp",
    "and  rsp, -16",
    "call __libos_trampoline",
    "ud2",
    ".att_syntax prefix",
);

// -----------------------------------------------------------------------
// argc / argv / envp 全局暂存
// -----------------------------------------------------------------------
static SAVED_ARGC: AtomicUsize = AtomicUsize::new(0);
static SAVED_ARGV: AtomicUsize = AtomicUsize::new(0);
static SAVED_ENVP: AtomicUsize = AtomicUsize::new(0);

/// 由 _start（静态或 std 版 trampoline）统一调用，保存进程初始参数。
#[inline]
pub(crate) fn save_stack(argc: usize, argv: *const *const u8, envp: *const *const u8) {
    SAVED_ARGC.store(argc, Ordering::Relaxed);
    SAVED_ARGV.store(argv as usize, Ordering::Relaxed);
    SAVED_ENVP.store(envp as usize, Ordering::Relaxed);
}

/// 获取 (argc, argv) 指针。
#[inline]
pub fn args() -> (usize, *const *const u8) {
    (
        SAVED_ARGC.load(Ordering::Relaxed),
        SAVED_ARGV.load(Ordering::Relaxed) as *const *const u8,
    )
}

/// 获取 envp 指针（NULL 结尾的指针数组）。
#[inline]
pub fn environ() -> *const *const u8 {
    SAVED_ENVP.load(Ordering::Relaxed) as *const *const u8
}

/// Return the original System-V entry stack saved by `_start`.
///
/// The dynamic linker uses this to transfer control to the main executable
/// without exposing its own loader stack as the program's initial stack.
#[inline]
pub fn initial_stack() -> *const u8 {
    let argv = SAVED_ARGV.load(Ordering::Relaxed);
    if argv < core::mem::size_of::<usize>() {
        core::ptr::null()
    } else {
        (argv - core::mem::size_of::<usize>()) as *const u8
    }
}

/// Return the System-V auxiliary vector immediately following envp's NULL.
pub fn auxv() -> *const u64 {
    let mut p = environ();
    if p.is_null() {
        return core::ptr::null();
    }
    unsafe {
        while !(*p).is_null() {
            p = p.add(1);
        }
        p.add(1) as *const u64
    }
}

/// 从 argv 取第 N 个参数的字节切片（nul 结尾）。
pub fn arg(n: usize) -> Option<&'static [u8]> {
    let (argc, argv) = args();
    if n >= argc {
        return None;
    }
    unsafe {
        let p = *argv.add(n);
        if p.is_null() {
            return None;
        }
        let mut len = 0usize;
        while len < 4096 {
            if *p.add(len) == 0 {
                break;
            }
            len += 1;
        }
        Some(core::slice::from_raw_parts(p, len))
    }
}

/// 在 envp 中查找 `KEY` 对应的值（返回 `VALUE` 的字节切片）。
pub fn getenv_from_environ(key: &[u8]) -> Option<&'static [u8]> {
    let envp = environ();
    if envp.is_null() {
        return None;
    }
    let mut i = 0usize;
    loop {
        let entry_ptr = unsafe { *envp.add(i) };
        if entry_ptr.is_null() {
            return None;
        }
        // entry is "KEY=VALUE\0"
        let entry = unsafe {
            let mut len = 0;
            while len < 4096 {
                if *entry_ptr.add(len) == 0 {
                    break;
                }
                len += 1;
            }
            core::slice::from_raw_parts(entry_ptr, len)
        };
        if entry.len() > key.len() && &entry[..key.len()] == key && entry[key.len()] == b'=' {
            return Some(&entry[key.len() + 1..]);
        }
        i += 1;
    }
}

// -----------------------------------------------------------------------
// __libos_trampoline — 由 _start 以 System-V 调用（rdi=argc, rsi=argv, rdx=envp）
// -----------------------------------------------------------------------
#[no_mangle]
pub extern "C" fn __libos_trampoline(
    argc: usize,
    argv: *const *const u8,
    envp: *const *const u8,
) -> ! {
    SAVED_ARGC.store(argc, Ordering::Relaxed);
    SAVED_ARGV.store(argv as usize, Ordering::Relaxed);
    SAVED_ENVP.store(envp as usize, Ordering::Relaxed);

    extern "C" {
        fn main();
    }
    unsafe {
        main();
    }

    sc::exit(0)
}

// Keep the basic C memory ABI available to dynamic executables even when the
// shared system library is not selected as a link-time definition.
// std 程序（std-entry）由 compiler_builtins(std) 提供，这里不重复导出。
#[cfg(not(feature = "std-entry"))]
#[no_mangle]
pub unsafe extern "C" fn memcpy(dst: *mut u8, src: *const u8, len: usize) -> *mut u8 {
    for index in 0..len {
        core::ptr::write_volatile(dst.add(index), core::ptr::read_volatile(src.add(index)));
    }
    dst
}

#[cfg(not(feature = "std-entry"))]
#[no_mangle]
pub unsafe extern "C" fn memset(dst: *mut u8, value: i32, len: usize) -> *mut u8 {
    for index in 0..len {
        core::ptr::write_volatile(dst.add(index), value as u8);
    }
    dst
}

#[cfg(not(feature = "std-entry"))]
#[no_mangle]
pub unsafe extern "C" fn memmove(dst: *mut u8, src: *const u8, len: usize) -> *mut u8 {
    if (dst as usize) <= (src as usize) {
        for index in 0..len {
            core::ptr::write_volatile(dst.add(index), core::ptr::read_volatile(src.add(index)));
        }
    } else {
        for index in (0..len).rev() {
            core::ptr::write_volatile(dst.add(index), core::ptr::read_volatile(src.add(index)));
        }
    }
    dst
}

#[cfg(not(feature = "std-entry"))]
#[no_mangle]
pub unsafe extern "C" fn memcmp(left: *const u8, right: *const u8, len: usize) -> i32 {
    for index in 0..len {
        let a = core::ptr::read_volatile(left.add(index));
        let b = core::ptr::read_volatile(right.add(index));
        if a != b {
            return a as i32 - b as i32;
        }
    }
    0
}

#[cfg(not(feature = "std-entry"))]
#[no_mangle]
pub unsafe extern "C" fn bcmp(left: *const u8, right: *const u8, len: usize) -> i32 {
    for index in 0..len {
        let a = core::ptr::read_volatile(left.add(index));
        let b = core::ptr::read_volatile(right.add(index));
        if a != b {
            return 1;
        }
    }
    0
}

#[cfg(not(feature = "std-entry"))]
#[no_mangle]
pub unsafe extern "C" fn strlen(value: *const u8) -> usize {
    let mut len = 0;
    while core::ptr::read_volatile(value.add(len)) != 0 {
        len += 1;
    }
    len
}

// The Forma target aborts on panic. These symbols satisfy alloc's dormant
// unwinding metadata; an attempted unwind must not resume normal execution.
// std 程序（std-entry）由 std 提供 rust_eh_personality/_Unwind_Resume，这里不重复导出。
#[cfg(not(feature = "std-entry"))]
#[no_mangle]
pub extern "C" fn rust_eh_personality() -> i32 {
    0
}

#[cfg(not(feature = "std-entry"))]
#[no_mangle]
pub extern "C" fn _Unwind_Resume() -> ! {
    sc::exit(127)
}

// -----------------------------------------------------------------------
// panic_handler（std 程序用 std 自带，feature std-entry 下不定义）
// -----------------------------------------------------------------------
#[cfg(not(feature = "std-entry"))]
#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    struct PanicBuffer {
        bytes: [u8; 512],
        len: usize,
    }
    impl Write for PanicBuffer {
        fn write_str(&mut self, value: &str) -> core::fmt::Result {
            let available = self.bytes.len().saturating_sub(self.len);
            let count = value.len().min(available);
            self.bytes[self.len..self.len + count].copy_from_slice(&value.as_bytes()[..count]);
            self.len += count;
            if count == value.len() { Ok(()) } else { Err(core::fmt::Error) }
        }
    }
    let mut buffer = PanicBuffer { bytes: [0; 512], len: 0 };
    let _ = write!(&mut buffer, "[panic] {}", info);
    let _ = sc::write(2, &buffer.bytes[..buffer.len]);
    let _ = sc::write(2, b"\n");
    /* Keep a compact location-only fallback when formatting is truncated. */
    let _ = sc::write(2, b"[panic-location] ");
    if let Some(location) = info.location() {
        let _ = sc::write(2, location.file().as_bytes());
        let _ = sc::write(2, b":");
        let mut digits = [0u8; 20];
        let mut value = location.line() as u64;
        let mut index = digits.len();
        if value == 0 {
            index -= 1;
            digits[index] = b'0';
        } else {
            while value != 0 {
                index -= 1;
                digits[index] = b'0' + (value % 10) as u8;
                value /= 10;
            }
        }
        let _ = sc::write(2, &digits[index..]);
    }
    let _ = sc::write(2, b"\n");
    sc::exit(1)
}

// -----------------------------------------------------------------------
// alloc_error_handler（std 程序用 std 自带）
// -----------------------------------------------------------------------
#[cfg(not(feature = "std-entry"))]
#[alloc_error_handler]
fn alloc_error(_layout: core::alloc::Layout) -> ! {
    sc::write(2, b"[oom]\n");
    sc::exit(1)
}

// -----------------------------------------------------------------------
// libc 补丁版本探测（libc crate 提供 forma_libc_version_patch 符号）
// std 程序（std-entry）链接 libc crate；静态程序不依赖 libc，不提供。
// -----------------------------------------------------------------------
#[cfg(feature = "std-entry")]
extern "C" {
    fn forma_libc_version_patch() -> u32;
}

/// 返回当前链接的 libc crate 补丁版本号（stdhello 等用它校验 libc 移植身份）。
#[cfg(feature = "std-entry")]
pub fn libc_version_patch() -> u32 {
    unsafe { forma_libc_version_patch() }
}
