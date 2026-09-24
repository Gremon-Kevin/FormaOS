// libsystem/src/entry.rs — FormaOS 可执行程序入口（libSystem 角色）
//
// macOS 无 crt1.o：入口由系统库提供（LC_MAIN 指向 _main，unwind ABI 由
// libSystem 导出）。Forma 同样不引入 crt1.o，_start 与完整 Itanium _Unwind
// ABI 由 libsystem.so 提供——std 程序经 -lsystem 链接，lld 以 _start 为
// 默认 entry 自动提取，应用零认知。
//
//   _start (System-V x86_64) → __forma_std_trampoline
//     ├─ read_volatile(FORMA_UNWINDER) 保活 unwind ABI 实例
//     ├─ __forma_std_init_args（std patch 提供，让 std::env::args() work）
//     └─ main()（rustc 生成的 std shim → lang_start → 标准 fn main）

// Keep the complete Itanium _Unwind ABI in every Rust std executable. The
// dynamic loader registers all loaded ELF images with this instance before
// entering user code, so backtraces and personality lookups share one finder.
#[used]
static FORMA_UNWINDER: extern "C-unwind" fn(
    unwinding::abi::UnwindTraceFn,
    *mut core::ffi::c_void,
) -> unwinding::abi::UnwindReasonCode = unwinding::abi::_Unwind_Backtrace;

// -----------------------------------------------------------------------
// _start — entry point for Rust std executables on FormaOS.
//
// Stack layout on entry (System-V x86_64, established by the kernel or the
// dynamic linker's rtld_enter handoff):
//   [rsp+0]                    = argc  (u64)
//   [rsp+8 ..]                 = argv[0..argc] (u64 ptrs), then NULL
//   [rsp+8+(argc+1)*8 ..]      = envp[0..envc] (u64 ptrs), then NULL
// -----------------------------------------------------------------------
/// `_start` — entry point for Rust std executables on FormaOS.
///
/// Stack layout on entry (System-V x86_64, established by the kernel or the
/// dynamic linker's rtld_enter handoff):
///   [rsp+0]                = argc  (u64)
///   [rsp+8 ..]             = argv[0..argc] (u64 ptrs), then NULL
///   [rsp+8+(argc+1)*8 ..]  = envp[0..envc] (u64 ptrs), then NULL
///
/// Defined as a Rust naked function (not global_asm) so rustc includes it in
/// the cdylib export list: lld resolves the executable entry symbol from the
/// loaded libsystem.so dynsym, and global_asm symbols are stripped from it.
#[unsafe(naked)]
#[no_mangle]
pub unsafe extern "C" fn _start() -> () {
        core::arch::naked_asm!(
        "mov rdi, [rsp]",
        "lea rsi, [rsp + 8]",
        "lea rdx, [rsp + 8]",
        "lea rax, [rdi + 1]",
        "shl rax, 3",
        "add rdx, rax",
        "xor rbp, rbp",
        "and rsp, -16",
        "call __forma_std_trampoline",
        "ud2",
    );
}

/// 动态导出入口：dynlinker 解析此符号并 handoff（macOS dyld 语义）。
/// Must be a bare `jmp` with NO prologue: the compiler would otherwise emit
/// `push rax` for stack alignment, shifting [rsp] and corrupting the argc
/// that `_start` reads from the top of the initial stack.
/// Naked: compiler emits NO prologue, so [rsp] stays argc for `_start`.
#[no_mangle]
#[unsafe(naked)]
pub unsafe extern "C" fn __forma_entry() -> ! {
    core::arch::naked_asm!("jmp _start");
}

/// Trampoline called from `_start` with the full System-V argument triple.
///
/// 1. Calls `__forma_std_init_args` (provided by the Rust std patch) so that
///    `std::env::args()` works correctly.
/// 2. Calls `main()` (the Rust program's entry point).

// __forma_std_init_args — FormaOS 运行时参数初始化。
// 官方 std 的 unix sys 分支在 forma 上读取 /proc/self/cmdline 可能不可用，
// 由本库（libsystem，对标 macOS libSystem）保存 argc/argv 供 std::env::args()
// 及未来 forma std sys 实现读取。符号由本库导出，动态加载器可正常解析。
#[no_mangle]
pub static mut __FORMA_ARGC: usize = 0;
#[no_mangle]
pub static mut __FORMA_ARGV: *const *const u8 = core::ptr::null();

#[no_mangle]
pub unsafe extern "C" fn __forma_std_init_args(argc: isize, argv: *const *const u8) {
    __FORMA_ARGC = argc as usize;
    __FORMA_ARGV = argv;
}
#[no_mangle]
pub unsafe extern "C" fn __forma_std_trampoline(
    argc: usize,
    argv: *const *const u8,
    envp: *const *const u8,
) -> ! {
    // Keep the unwinder reachable: it is the source of the _Unwind_* ABI
    // symbols std links against.  This function is itself kept alive by
    // `_start` (the default ELF entry), so referencing the static here is
    // the minimal reliable anchor.  A volatile read cannot be optimized away
    // (`#[used]` alone is not enough when the linker runs with --gc-sections).
    unsafe {
        core::ptr::read_volatile(&FORMA_UNWINDER as *const _ as *const usize);
    }
    let _ = envp;

    unsafe extern "C" {
        fn __forma_std_init_args(argc: isize, argv: *const *const u8);
        // The compiler-generated `main` shim.  With "main-needs-argc-argv"
        // set on the forma target spec it has the System-V signature and
        // feeds argc/argv into std::rt::lang_start → args::init, which is
        // what makes std::env::args() work.
        fn main(argc: isize, argv: *const *const u8) -> isize;
    }
    let code = unsafe {
        __forma_std_init_args(argc as isize, argv);
        main(argc as isize, argv)
    };

    // exit(code) — inline syscall so we don't need extra machinery.
    unsafe {
        core::arch::asm!(
            "syscall",
            in("rax") crate::forma_abi::SYS_EXIT as u64,
            in("rdi") code as u64,
            options(noreturn),
        );
    }
}
