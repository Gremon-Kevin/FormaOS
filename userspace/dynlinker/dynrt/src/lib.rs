// userspace/dynrt/src/lib.rs — 用户态 OS 库（syscall + io + 运行时 + 堆分配器）

#![no_std]
#![feature(alloc_error_handler)]

extern crate alloc;

#[path = "alloc.rs"]
pub mod heap;
pub mod io;
pub mod rt;
pub mod syscall; // free-list allocator（内部注册 #[global_allocator]）

// std 程序入口（_start + unwind ABI）已下沉 forma-libc（libSystem 角色）。
// feature "std-entry" 仅保留为 std/no_std 程序区分开关（控制 rt.rs 的
// memcpy/panic_handler 等是否导出），不再提供任何入口代码。

// 重导出常用 alloc 类型，方便 binary crate 使用
pub use alloc::{boxed::Box, format, string::String, vec, vec::Vec};

// -----------------------------------------------------------------------
// 顶层重导出：让用户程序写 `use dynrt::*;` 即可直接使用核心 API。
//
//   use dynrt::*;
//   #[no_mangle]
//   fn main() {
//       println!("hello");
//       let fd = open(b"/x\0", O_RDONLY);
//       ...
//   }
// -----------------------------------------------------------------------

// 进程 / 文件 系统调用（需求清单：read/write/open/close/fork/exec/wait）
pub use crate::syscall::{
    arch_get_fs, arch_set_fs, chdir, chmod, clock_gettime, clone, close, dup, dup2, exec,
    exec_argv, exit, fork, fstat, fstat_meta, getcwd, getdents, getdents64, getenv, getgid, getpid,
    getuid, ioctl, kill, lseek, mkdir, mmap, mmap_at, mprotect, munmap, nanosleep, open, openat,
    poll, poweroff, read, rmdir, rtld_enter, rtld_epoch, rtld_map_library_page,
    rtld_map_library_pages, rtld_map_shared_image_page, rtld_map_shared_image_pages,
    rtld_register_fini, rtld_register_tls, rtld_rollback_tls,
    rtld_tls_module_offset, rtld_unregister_tls, sched_getparam, sched_getscheduler,
    sched_setscheduler, sched_yield, select, setenv, setgid, setuid,
    signal, sigprocmask, stat, stat_meta, system_write, touch, wait, write, FileMeta, FileStat,
    PollFd, Timespec, ARCH_GET_FS, ARCH_SET_FS, FIONREAD, O_APPEND, O_CREAT, O_EXCL, O_RDONLY,
    O_RDWR, O_TRUNC, O_WRONLY, POLLERR, POLLHUP, POLLIN, POLLNVAL, POLLOUT, PROT_EXEC, PROT_READ,
    PROT_WRITE, SCHED_FIFO, SCHED_OTHER, SCHED_RR, SchedParam, SIGCHLD, SIGHUP, SIGINT,
    SIGKILL, SIGSEGV, SIGTERM, SIG_BLOCK, SIG_DFL, SIG_IGN, SIG_SETMASK, SIG_UNBLOCK, TIOCGWINSZ,
};

// IO 辅助函数
pub use crate::io::{eputs, print_i32, print_u32, puts};

// 说明：`print!` / `println!` 由 io.rs 的 `#[macro_export]` 导出到 crate 根，
// `use dynrt::*;` 的 glob 会一并带入，无需在此再 `pub use`（否则重复定义）。
