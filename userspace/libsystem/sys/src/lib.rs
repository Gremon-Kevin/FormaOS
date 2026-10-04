//! FormaOS 平台扩展绑定（libsystem.so 提供实现）。
//! 对标 macOS：libSystem 承载全部运行期符号，私有扩展接口由 libSystem
//! 自己的绑定层暴露，libc crate 保持官方纯净。
//!
//! libsystem-sys 首先是标准 Rust std crate：其符号是对 std 的补充
//! （对标 macOS libSystem 私有符号），供用户态 std 程序链接。

// ---------------------------------------------------------------------------
// _start — 可执行程序入口（静态纳入每个 std 可执行文件）。
//
// lld 只把非共享输入里的符号当作入口候选：即使 libsystem.so 导出了
// global _start，可执行文件仍会报 "cannot find entry symbol _start"。
// 因此入口 stub 定义在本 rlib（静态链接进每个程序），立即跳转到
// libsystem.so 的 __forma_std_trampoline（System-V 参数三元组）。
//
// `#[used]` 的 FORCE_START 确保链接器在无人引用的情况下仍拉入 `_start`
// （入口符号本身不被任何代码引用，默认会被 rlib 裁剪掉）。
// ---------------------------------------------------------------------------
#[cfg(target_arch = "x86_64")]
#[unsafe(naked)]
#[no_mangle]
pub unsafe extern "C" fn _start() -> () {
    core::arch::naked_asm!(
        "mov rdi, [rsp]",        // rdi = argc
        "lea rsi, [rsp + 8]",    // rsi = &argv[0]
        "lea rdx, [rsp + 8]",    // rdx base, fixed below
        "lea rax, [rdi + 1]",
        "shl rax, 3",
        "add rdx, rax",          // rdx = &envp[0]
        "xor rbp, rbp",
        "and rsp, -16",
        "call __forma_std_trampoline",
        "ud2",
    );
}

#[cfg(target_arch = "x86_64")]
#[used]
static FORCE_START: unsafe extern "C" fn() -> () = _start;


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
        pub fn forma_console_write(buf: *const u8, len: usize) -> isize;
        pub fn forma_driver_register(name: *const c_char, class: c_uint) -> c_int;
        pub fn forma_driver_heartbeat(slot: c_uint) -> c_int;
        pub fn forma_driver_set_state(slot: c_uint, state: c_uint) -> c_int;        pub fn forma_devlist(buf: *mut u8, max: usize) -> i64;
        pub fn forma_events(buf: *mut u8, max: usize) -> i64;
        pub fn forma_hb_age(slot: c_uint) -> i64;
        pub fn forma_shm_create(name: *const c_char, pages: u64) -> i64;
        pub fn forma_svc_register(which: u64, shm: u64) -> i64;
        pub fn forma_svc_query(which: u64) -> i64;
        pub fn forma_getprocs(buf: *mut u8, len: usize) -> i64;
        pub fn forma_schedstat(pid: c_int) -> u64;
        pub fn forma_last_sched(pid: c_int) -> u64;
        pub fn forma_boot_log_dump(buf: *mut u8, len: size_t) -> ssize_t;
        pub fn forma_vol_mount(disk: c_uint) -> c_int;
        pub fn forma_vol_umount(name: *const c_char) -> c_int;
        pub fn forma_vol_scan() -> c_int;
        pub fn forma_vol_name(disk: c_uint, buf: *mut c_char, max: usize) -> c_int;
        pub fn forma_pointer_poll() -> c_int;
        pub fn forma_udrv_own() -> c_int;
        pub fn forma_udrv_mmio_map() -> i64;
        pub fn forma_udrv_dma_alloc(pages: c_uint, phys: *mut u64) -> i64;
        pub fn forma_udrv_poll() -> i64;
        pub fn forma_udrv_input_inject(kind: c_uint, ptr: *const u8, len: usize) -> c_int;
        pub fn forma_udrv_blk_register(slot: c_uint, ctl_phys: u64, data_phys: u64) -> c_int;
        pub fn forma_udrv_dev_notify(slot: c_uint, added: c_uint, sectors: u32, base_lba: u64) -> c_int;
        pub fn forma_udrv_clr_reg(slot: c_uint) -> c_int;
        pub fn forma_mkfs(disk: c_uint, kind: c_int) -> c_int;
        pub fn forma_mmap(len: usize) -> i64;
        pub fn forma_swapout() -> i32;        pub fn forma_port_create(rt_class: c_uint) -> i64;
        pub fn forma_port_send(cap: i64, msg: *const u8, msg_len: usize, caps: *const u32, caps_len: usize) -> i64;
        pub fn forma_port_recv(cap: i64, buf: *mut u8, buf_len: usize, caps: *mut u32, caps_len: usize) -> i64;
        pub fn forma_port_tryrecv(cap: i64, buf: *mut u8, buf_len: usize) -> i64;
        pub fn forma_port_setopt(cap: i64, opt: c_uint) -> i64;
        pub fn forma_port_accept(cap: i64, out_ptr: u64) -> i64;
        pub fn forma_port_poll(cap: i64) -> i64;
        pub fn forma_ioq_submit(ops_ptr: u64, count: u32, cqe_port_fd: u32) -> i64;
        pub fn forma_blk_flush() -> i64;
        pub fn forma_snap_create() -> i64;
        pub fn forma_snap_list(buf: *mut u8, max: usize) -> i64;
        pub fn forma_snap_restore(id: u64) -> i64;
        pub fn forma_snap_delete(id: u64) -> i64;
        pub fn forma_sig_create(init: c_uint) -> i64;
        pub fn forma_sig_post(cap: i64) -> i64;
        pub fn forma_sig_trywait(cap: i64) -> i64;
        pub fn forma_ipc_shm_create(size: usize) -> i64;
        pub fn forma_ipc_shm_map(cap: i64) -> i64;
        pub fn forma_ipc_shm_unmap(cap: i64) -> i64;
        pub fn forma_ipc_shm_get_attrs(cap: i64, out: *mut u8) -> i64;
        pub fn forma_ipc_shm_create_ex(size: usize, attrs: c_uint) -> i64;
        pub fn forma_ipc_shm_attrs_ex(cap: i64, out: *mut u8) -> i64;
        pub fn forma_ns_create(name: *const u8) -> i64;
        pub fn forma_ns_register(ns: i64, port_cap: i64) -> i64;
        pub fn forma_ns_lookup(name: *const u8, out_cap: *mut u32) -> i64;
        pub fn forma_ns_list(buf: *mut u8, len: usize) -> i64;
        pub fn forma_ns_unregister(ns_cap: i64) -> i64;
        pub fn forma_ns_register_named(ns: i64, name: *const u8, port: i64) -> i64;
        pub fn forma_ns_lookup_in(ns: i64, name: *const u8, out: *mut u32) -> i64;
        pub fn forma_ns_watch(watch_cap: i64, ns_filter: u32) -> i32;
        pub fn forma_ns_set_info(ns: i64, name: *const u8, kind: u32, meta: *const u8, meta_len: usize) -> i32;
        pub fn forma_port_recv_timeout(cap: i64, buf: *mut u8, buf_len: usize, caps: *mut u32, caps_len: usize, timeout_ms: u32) -> i64;
        pub fn forma_shm_resize(shm_cap: i64, new_size: u64) -> i32;
        pub fn forma_kstat(out: *mut u8) -> i32;
        pub fn forma_proc_info(pid: u32, out: *mut u8) -> i32;
        pub fn forma_proc_env(pid: u32, out: *mut u8, out_len: usize) -> i32;
        pub fn forma_rtc_read(buf: *mut u8, buf_len: usize) -> i32;
        pub fn forma_ns_list_ex(buf: *mut u8, buf_len: usize) -> i32;
        pub fn forma_port_create_ex(rt_class: u32, flags: u32) -> i64;
        pub fn forma_port_send_ex(cap: i64, msg: *const u8, msg_len: usize, caps: *const u32, caps_len: usize, band: u32) -> i64;
        pub fn forma_cap_close(cap: i64) -> i64;
        pub fn forma_cap_clone(cap: i64) -> i64;
        pub fn forma_cap_get_type(cap: i64) -> i64;
        pub fn forma_cap_clone_rights(cap: i64, rights: c_uint) -> i64;
        pub fn forma_ptrace(request: u64, pid: u64, addr: u64, data: u64) -> i64;
        pub fn forma_sigrestorer(addr: u64) -> c_int;
        pub fn sched_setscheduler(pid: c_int, policy: c_int, param: *const c_int) -> c_int;
        pub fn sched_getscheduler(pid: c_int) -> c_int;
        pub fn sched_getparam(pid: c_int, param: *mut c_int) -> c_int;
    }
}
