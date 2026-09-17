//! FormaOS 平台扩展绑定（libsystem.so 提供实现）。
//! 对标 macOS：libSystem 承载全部运行期符号，私有扩展接口由 libSystem
//! 自己的绑定层暴露，libc crate 保持官方纯净。
//!
//! 与 cdylib（../lib.rs）同属 libsystem 目录，但因 no_std 实现的
//! panic_handler 会污染依赖它的 std 程序，绑定层作为独立 rlib 目标存在。

#![no_std]

pub mod forma_api {
    use libc::{c_char, c_int, c_long, c_uint, size_t, ssize_t};

    extern "C" {
        pub fn forma_getenv(name: *const c_char, out: *mut c_char, out_len: size_t) -> ssize_t;
        pub fn system_write(enable: c_int) -> c_int;
        pub fn tty_col() -> c_int;
        pub fn poweroff() -> !;
        pub fn forma_dsm_lookup(name: *const c_char) -> c_long;
        pub fn forma_dsm_attach(shm: u64) -> c_long;
        pub fn forma_pty_alloc(path: *mut c_char, max_len: size_t, flags: c_uint) -> c_int;
        pub fn forma_pty_query(buf: *mut c_char, max_len: size_t) -> c_int;
        pub fn forma_driver_register(name: *const c_char, class: c_uint) -> c_int;
        pub fn forma_driver_heartbeat(slot: c_uint) -> c_int;
        pub fn forma_driver_set_state(slot: c_uint, state: c_uint) -> c_int;
        pub fn forma_getprocs(buf: *mut u8, len: usize) -> i64;
        pub fn forma_schedstat(pid: c_int) -> u64;
        pub fn forma_last_sched(pid: c_int) -> u64;
        pub fn forma_mmap(len: usize) -> i64;
        pub fn forma_swapout() -> i32;
    }
}
