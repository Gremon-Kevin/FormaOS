//! libc.so：FormaOS libc 的共享库实现。
//!
//!  Ա  macOS ְ     :
//!   libsystem.so = 动态链接运行时 (dl*/eh/atexit/alloc/string/system_*)
//!   libc.so      = syscall 封装 + POSIX + forma 特有 (唯一实现)
//! 符号唯一性：与 libsystem 重叠的符号只保留 libsystem 一份；libc.so 不重复导出。
#[path = "primitives.rs"] mod primitives;
pub use primitives::*;
// ABI numbers come from the single crate-root include (lib.rs `abi`);
// do not add a second #[path] include of abi/syscall_numbers.rs here.

#[path = "posix_constants.rs"] mod posix_constants;
pub use posix_constants::*;

// prelude 依赖的平台类型(c_void；其余 size_t/intptr_t/uintptr_t/ssize_t 由 primitives 提供)
pub use core::ffi::c_void;

pub type c_size_t = usize;

// ---- 官方 prelude 宏（从 prelude，避免为 impl 模块 include 的宏冲突）----
include!("prelude_macro.rs");
// ---- forma 平台定义: impl_copy_clone 宏 + POSIX 类型 + 常量 + SYS 号 ----

// Helper macro for manual Copy+Clone impls (no_core removes #[derive])
#[macro_export]
macro_rules! impl_copy_clone {
    ($t:ty) => {
        impl core::clone::Clone for $t {
            #[inline]
            fn clone(&self) -> Self { *self }
        }
        impl core::marker::Copy for $t {}
    };
}

// -- POSIX type aliases --

pub type usec_t = c_long;
pub type clockid_t = c_int;
pub type timer_t = c_ulong;
pub type clock_t = c_long;
pub type time_t = c_longlong;
pub type suseconds_t = c_long;
pub type ino_t = c_ulonglong;
pub type ino64_t = c_ulonglong;
pub type off_t = c_longlong;
pub type off64_t = c_longlong;
pub type blkcnt_t = c_longlong;
pub type blkcnt64_t = c_longlong;
pub type blksize_t = c_longlong;
pub type gid_t = c_uint;
pub type uid_t = c_uint;
pub type nlink_t = c_ulong;
pub type nlink64_t = c_ulonglong;
pub type dev_t = c_ulonglong;
pub type mode_t = c_uint;
pub type ssize_t = isize;
pub type size_t = usize;
pub type ptrdiff_t = c_long;
pub type intptr_t = c_long;
pub type uintptr_t = c_ulong;
pub type pid_t = c_int;
pub type wchar_t = c_int;
pub type wctrans_t = *mut c_void;
pub type wctype_t = *mut c_void;
pub type c_passwd_p = *mut passwd;
pub type va_list = c_char;
pub type rlim_t = c_ulonglong;
pub type socklen_t = c_uint;
pub type sa_family_t = c_ushort;
pub type in_addr_t = c_uint;
pub type in_port_t = c_ushort;
pub type cc_t = c_uchar;
pub type speed_t = c_uint;
pub type tcflag_t = c_uint;
pub type pthread_t = c_ulong;
pub type pthread_mutex_t = c_ulong;
pub type pthread_rwlock_t = c_ulong;
pub type pthread_cond_t = c_ulong;
pub type pthread_key_t = c_ulong;
pub type pthread_once_t = c_ulong;
pub type pthread_spinlock_t = c_int;
pub type sem_t = c_long;

pub const NCCS: usize = 32;
pub const PTHREAD_RWLOCK_INITIALIZER: pthread_rwlock_t = 0;

// -- Core syscall functions --




// Names used by the unix std PAL are the 64-bit aliases on FormaOS.
pub type dirent = dirent64;

// -- Syscall numbers --

pub const SYS_read: c_ulong = crate::abi::SYS_READ as c_ulong;
pub const SYS_ioq_submit: c_ulong = crate::abi::SYS_IOQ_SUBMIT as c_ulong;
pub const SYS_blk_flush: c_ulong = crate::abi::SYS_BLK_FLUSH as c_ulong;
pub const SYS_snap_create: c_ulong = crate::abi::SYS_SNAP_CREATE as c_ulong;
pub const SYS_snap_list: c_ulong = crate::abi::SYS_SNAP_LIST as c_ulong;
pub const SYS_snap_restore: c_ulong = crate::abi::SYS_SNAP_RESTORE as c_ulong;
pub const SYS_snap_delete: c_ulong = crate::abi::SYS_SNAP_DELETE as c_ulong;
pub const SYS_write: c_ulong = crate::abi::SYS_WRITE as c_ulong;
pub const SYS_open: c_ulong = crate::abi::SYS_OPEN as c_ulong;
pub const SYS_close: c_ulong = crate::abi::SYS_CLOSE as c_ulong;
pub const SYS_fork: c_ulong = crate::abi::SYS_FORK as c_ulong;
pub const SYS_spawn: c_ulong = crate::abi::SYS_SPAWN as c_ulong;
pub const SYS_exit: c_ulong = crate::abi::SYS_EXIT as c_ulong;
pub const SYS_execve: c_ulong = crate::abi::SYS_EXECVE as c_ulong;
pub const SYS_wait4: c_ulong = crate::abi::SYS_WAIT4 as c_ulong;
pub const SYS_getpid: c_ulong = crate::abi::SYS_GETPID as c_ulong;
pub const SYS_getuid: c_ulong = crate::abi::SYS_GETUID as c_ulong;
pub const SYS_getgid: c_ulong = crate::abi::SYS_GETGID as c_ulong;
pub const SYS_kill: c_ulong = crate::abi::SYS_KILL as c_ulong;
/// sigqueue(pid, sig, sigval)：带值投递（POSIX.1b）。
pub const SYS_sigqueue: c_ulong = crate::abi::SYS_SIGQUEUE as c_ulong;
/// 完成事件投递（sigevent → 信号），code 决定 si_code。
pub const SYS_sigevent: c_ulong = crate::abi::SYS_SIGEVENT as c_ulong;
/// POSIX 命名内存对象：shm_open/shm_unlink（名字在核内小表）。
pub const SYS_shm_open: c_ulong = crate::abi::SYS_SHM_OPEN as c_ulong;
pub const SYS_shm_unlink: c_ulong = crate::abi::SYS_SHM_UNLINK as c_ulong;
/// POSIX 驻留保证（mlock 家族）。
pub const SYS_mlock: c_ulong = crate::abi::SYS_MLOCK as c_ulong;
pub const SYS_munlock: c_ulong = crate::abi::SYS_MUNLOCK as c_ulong;
pub const SYS_mlockall: c_ulong = crate::abi::SYS_MLOCKALL as c_ulong;
pub const SYS_munlockall: c_ulong = crate::abi::SYS_MUNLOCKALL as c_ulong;
/// 带截止的信号量等待 / 计数 / 命名信号量 / pselect。
pub const SYS_signal_wait_to: c_ulong = crate::abi::SYS_SIGNAL_WAIT_TO as c_ulong;
pub const SYS_signal_value: c_ulong = crate::abi::SYS_SIGNAL_VALUE as c_ulong;
pub const SYS_sem_open: c_ulong = crate::abi::SYS_SEM_OPEN as c_ulong;
pub const SYS_sem_unlink: c_ulong = crate::abi::SYS_SEM_UNLINK as c_ulong;
pub const SYS_pselect: c_ulong = crate::abi::SYS_PSELECT as c_ulong;
/// POSIX 消息队列。
pub const SYS_mq_open: c_ulong = crate::abi::SYS_MQ_OPEN as c_ulong;
pub const SYS_mq_send: c_ulong = crate::abi::SYS_MQ_SEND as c_ulong;
pub const SYS_mq_recv: c_ulong = crate::abi::SYS_MQ_RECV as c_ulong;
pub const SYS_mq_notify: c_ulong = crate::abi::SYS_MQ_NOTIFY as c_ulong;
pub const SYS_mq_unlink: c_ulong = crate::abi::SYS_MQ_UNLINK as c_ulong;
pub const SYS_mq_getattr: c_ulong = crate::abi::SYS_MQ_GETATTR as c_ulong;
pub const SYS_mq_timedsend: c_ulong = crate::abi::SYS_MQ_TIMEDSEND as c_ulong;
/// 带 flags 的 sigaction / 备用信号栈。
pub const SYS_sigaction_ex: c_ulong = crate::abi::SYS_SIGACTION_EX as c_ulong;
pub const SYS_sigaltstack: c_ulong = crate::abi::SYS_SIGALTSTACK as c_ulong;

pub const SA_ONSTACK: c_int = 0x0800_0000;
pub const SS_ONSTACK: c_int = 1;
pub const SS_DISABLE: c_int = 2;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct stack_t {
    pub ss_sp: *mut c_void,
    pub ss_flags: c_int,
    pub ss_size: size_t,
}

pub type mqd_t = c_int;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct mq_attr {
    pub mq_flags: c_long,
    pub mq_maxmsg: c_long,
    pub mq_msgsize: c_long,
    pub mq_curmsgs: c_long,
    pub __pad: [c_long; 4],
}
pub const SYS_getcwd: c_ulong = crate::abi::SYS_GETCWD as c_ulong;
pub const SYS_chdir: c_ulong = crate::abi::SYS_CHDIR as c_ulong;
pub const SYS_unlink: c_ulong = crate::abi::SYS_UNLINK as c_ulong;
pub const SYS_rename: c_ulong = crate::abi::SYS_RENAME as c_ulong;
pub const SYS_mkdir: c_ulong = crate::abi::SYS_MKDIR as c_ulong;
pub const SYS_rmdir: c_ulong = crate::abi::SYS_RMDIR as c_ulong;
pub const SYS_dup: c_ulong = crate::abi::SYS_DUP as c_ulong;
pub const SYS_pipe: c_ulong = crate::abi::SYS_PIPE as c_ulong;
pub const SYS_dup2: c_ulong = crate::abi::SYS_DUP2 as c_ulong;
pub const SYS_lseek: c_ulong = crate::abi::SYS_LSEEK as c_ulong;
pub const SYS_ftruncate: c_ulong = crate::abi::SYS_FTRUNCATE as c_ulong;
pub const SYS_fstat: c_ulong = crate::abi::SYS_FSTAT as c_ulong;
pub const SYS_stat: c_ulong = crate::abi::SYS_STAT as c_ulong;
pub const SYS_stat_meta: c_ulong = crate::abi::SYS_STAT_META as c_ulong;
pub const SYS_fstat_meta: c_ulong = crate::abi::SYS_FSTAT_META as c_ulong;
pub const SYS_statx: c_ulong = crate::abi::SYS_STATX as c_ulong;
pub const SYS_fstatx: c_ulong = crate::abi::SYS_FSTATX as c_ulong;
pub const SYS_fstatatx: c_ulong = crate::abi::SYS_FSTATATX as c_ulong;
pub const SYS_fchmod: c_ulong = crate::abi::SYS_FCHMOD as c_ulong;
pub const SYS_fchown: c_ulong = crate::abi::SYS_FCHOWN as c_ulong;
pub const SYS_chmod: c_ulong = crate::abi::SYS_CHMOD as c_ulong;
pub const SYS_fsync: c_ulong = crate::abi::SYS_FSYNC as c_ulong;
pub const SYS_flock: c_ulong = crate::abi::SYS_FLOCK as c_ulong;
pub const SYS_chown: c_ulong = crate::abi::SYS_CHOWN as c_ulong;
pub const SYS_mmap: c_ulong = crate::abi::SYS_MMAP as c_ulong;
pub const SYS_munmap: c_ulong = crate::abi::SYS_MUNMAP as c_ulong;
pub const SYS_mprotect: c_ulong = crate::abi::SYS_MPROTECT as c_ulong;
pub const SYS_ioctl: c_ulong = crate::abi::SYS_IOCTL as c_ulong;
pub const SYS_select: c_ulong = crate::abi::SYS_SELECT as c_ulong;
pub const SYS_poll: c_ulong = crate::abi::SYS_POLL as c_ulong;
// FormaOS IPC primitives, used by the POSIX unnamed-semaphore adapter.
pub const SYS_signal_create: c_ulong = crate::abi::SYS_SIGNAL_CREATE as c_ulong;
pub const SYS_signal_post: c_ulong = crate::abi::SYS_SIGNAL_POST as c_ulong;
pub const SYS_signal_wait: c_ulong = crate::abi::SYS_SIGNAL_WAIT as c_ulong;
pub const SYS_signal_trywait: c_ulong = crate::abi::SYS_SIGNAL_TRYWAIT as c_ulong;
pub const SYS_cap_close: c_ulong = crate::abi::SYS_CAP_CLOSE as c_ulong;
pub const SYS_devmgr_lookup: c_ulong = crate::abi::SYS_DEVMGR_LOOKUP as c_ulong;
pub const SYS_devmgr_attach: c_ulong = crate::abi::SYS_DEVMGR_ATTACH as c_ulong;
pub const SYS_driver_register: c_ulong = crate::abi::SYS_DEVMGR_DRIVER_REGISTER as c_ulong;
pub const SYS_driver_heartbeat: c_ulong = crate::abi::SYS_DEVMGR_DRIVER_HEARTBEAT as c_ulong;
pub const SYS_driver_set_state: c_ulong = crate::abi::SYS_DEVMGR_SET_STATE as c_ulong;
pub const SYS_pty_alloc: c_ulong = crate::abi::SYS_PTY_ALLOC as c_ulong;
pub const SYS_pty_query: c_ulong = crate::abi::SYS_PTY_QUERY as c_ulong;
pub const SYS_pty_open_slave: c_ulong = crate::abi::SYS_PTY_OPEN_SLAVE as c_ulong;
pub const SYS_console_write: c_ulong = crate::abi::SYS_CONSOLE_WRITE as c_ulong;
pub const SYS_fb_info: c_ulong = crate::abi::SYS_FB_INFO as c_ulong;
pub const SYS_fb_vblank: c_ulong = crate::abi::SYS_FB_VBLANK as c_ulong;
/// 761: 弹出一个**已解码**的键盘字节（与 tty 的 UTF-8 环同一份解码结果）。
/// GUI 会话用这条，避免在用户态再维护一张 scancode 表。
pub const SYS_input_byte_pop: c_ulong = crate::abi::SYS_INPUT_BYTE_POP as c_ulong;
pub const SYS_fb_blit: c_ulong = crate::abi::SYS_FB_BLIT as c_ulong;
pub const SYS_fb_takeover: c_ulong = crate::abi::SYS_FB_TAKEOVER as c_ulong;
pub const SYS_fb_release: c_ulong = crate::abi::SYS_FB_RELEASE as c_ulong;
pub const SYS_fb_snapshot: c_ulong = crate::abi::SYS_FB_SNAPSHOT as c_ulong;
pub const SYS_fb_map: c_ulong = crate::abi::SYS_FB_MAP as c_ulong;
pub const SYS_fb_flush: c_ulong = crate::abi::SYS_FB_FLUSH as c_ulong;
pub const SYS_fb_cursor: c_ulong = crate::abi::SYS_FB_CURSOR as c_ulong;
pub const SYS_fb_cursor_move: c_ulong = crate::abi::SYS_FB_CURSOR_MOVE as c_ulong;
/// 764/765/766：客户端 shm 直接当 scanout 源（真零拷贝，§6.23）。
pub const SYS_scanout_bind: c_ulong = crate::abi::SYS_SCANOUT_BIND as c_ulong;
pub const SYS_scanout_flush: c_ulong = crate::abi::SYS_SCANOUT_FLUSH as c_ulong;
pub const SYS_scanout_unbind: c_ulong = crate::abi::SYS_SCANOUT_UNBIND as c_ulong;
/// 767：独立 GPU 可见缓冲 gbuf（attach/flush/detach，§6.28）。
pub const SYS_gbuf: c_ulong = crate::abi::SYS_GBUF as c_ulong;
pub const SYS_devlist: c_ulong = crate::abi::SYS_DEVMGR_DEVLIST as c_ulong;
pub const SYS_kmod_status: c_ulong = crate::abi::SYS_KMOD_STATUS as c_ulong;
pub const SYS_kmod_load: c_ulong = crate::abi::SYS_KMOD_LOAD as c_ulong;
pub const SYS_kmod_unload: c_ulong = crate::abi::SYS_KMOD_UNLOAD as c_ulong;
pub const SYS_kmod_bind: c_ulong = crate::abi::SYS_KMOD_BIND as c_ulong;
pub const SYS_kmod_unbind: c_ulong = crate::abi::SYS_KMOD_UNBIND as c_ulong;
pub const SYS_kmod_reset: c_ulong = crate::abi::SYS_KMOD_RESET as c_ulong;
pub const SYS_events: c_ulong = crate::abi::SYS_DEVMGR_EVENTS as c_ulong;
pub const SYS_hb_age: c_ulong = crate::abi::SYS_DEVMGR_HB_AGE as c_ulong;
pub const SYS_swapout: c_ulong = crate::abi::SYS_SWAPOUT as c_ulong;
pub const SYS_system_write: c_ulong = crate::abi::SYS_SYSTEM_WRITE as c_ulong;
pub const SYS_tty_col: c_ulong = crate::abi::SYS_TTY_COL as c_ulong;
pub const SYS_shm_create: c_ulong = crate::abi::SYS_DEVMGR_SHM_CREATE as c_ulong;
pub const SYS_svc_register: c_ulong = crate::abi::SYS_DEVMGR_SVC_REGISTER as c_ulong;
pub const SYS_svc_query: c_ulong = crate::abi::SYS_DEVMGR_SVC_QUERY as c_ulong;
pub const SYS_ptrace: c_ulong = crate::abi::SYS_PTRACE as c_ulong;
pub const SYS_sched_getparam: c_ulong = crate::abi::SYS_SCHED_GETPARAM as c_ulong;
pub const SYS_sched_setscheduler: c_ulong = crate::abi::SYS_SCHED_SETSCHEDULER as c_ulong;
pub const SYS_sched_getscheduler: c_ulong = crate::abi::SYS_SCHED_GETSCHEDULER as c_ulong;
pub const SYS_port_create: c_ulong = crate::abi::SYS_PORT_CREATE as c_ulong;
pub const SYS_port_send: c_ulong = crate::abi::SYS_PORT_SEND as c_ulong;
pub const SYS_port_recv: c_ulong = crate::abi::SYS_PORT_RECV as c_ulong;
pub const SYS_port_peer: c_ulong = crate::abi::SYS_PORT_PEER as c_ulong;
pub const SYS_port_tryrecv: c_ulong = crate::abi::SYS_PORT_TRYRECV as c_ulong;
pub const SYS_port_setopt: c_ulong = crate::abi::SYS_PORT_SETOPT as c_ulong;
pub const SYS_port_accept: c_ulong = crate::abi::SYS_PORT_ACCEPT as c_ulong;
pub const SYS_port_poll: c_ulong = crate::abi::SYS_PORT_POLL as c_ulong;
pub const SYS_port_recv_timeout: c_ulong = crate::abi::SYS_PORT_RECV_TIMEOUT as c_ulong;
pub const SYS_port_create_ex: c_ulong = crate::abi::SYS_PORT_CREATE_EX as c_ulong;
pub const SYS_port_send_ex: c_ulong = crate::abi::SYS_PORT_SEND_EX as c_ulong;
pub const SYS_shm_create_ipc: c_ulong = crate::abi::SYS_SHM_CREATE as c_ulong;
pub const SYS_shm_map: c_ulong = crate::abi::SYS_SHM_MAP as c_ulong;
pub const SYS_shm_unmap: c_ulong = crate::abi::SYS_SHM_UNMAP as c_ulong;
pub const SYS_shm_get_attrs: c_ulong = crate::abi::SYS_SHM_GET_ATTRS as c_ulong;
pub const SYS_shm_create_ex: c_ulong = crate::abi::SYS_SHM_CREATE_EX as c_ulong;
pub const SYS_shm_attrs_ex: c_ulong = crate::abi::SYS_SHM_GET_ATTRS_EX as c_ulong;
pub const SYS_ns_create: c_ulong = crate::abi::SYS_NS_CREATE as c_ulong;
pub const SYS_ns_register: c_ulong = crate::abi::SYS_NS_REGISTER as c_ulong;
pub const SYS_ns_lookup: c_ulong = crate::abi::SYS_NS_LOOKUP as c_ulong;
pub const SYS_ns_list: c_ulong = crate::abi::SYS_NS_LIST as c_ulong;
pub const SYS_ns_unregister: c_ulong = crate::abi::SYS_NS_UNREGISTER as c_ulong;
pub const SYS_ns_register_n: c_ulong = crate::abi::SYS_NS_REGISTER_NAMED as c_ulong;
pub const SYS_ns_lookup_in: c_ulong = crate::abi::SYS_NS_LOOKUP_IN as c_ulong;
pub const SYS_kstat: c_ulong = crate::abi::SYS_KSTAT as c_ulong;
pub const SYS_proc_info: c_ulong = crate::abi::SYS_PROC_INFO as c_ulong;
pub const SYS_proc_env: c_ulong = crate::abi::SYS_PROC_ENV as c_ulong;
pub const SYS_rtc_read: c_ulong = crate::abi::SYS_RTC_READ as c_ulong;
pub const SYS_ns_watch: c_ulong = crate::abi::SYS_NS_WATCH as c_ulong;
pub const SYS_ns_set_info: c_ulong = crate::abi::SYS_NS_SET_INFO as c_ulong;
pub const SYS_ns_list_ex: c_ulong = crate::abi::SYS_NS_LIST_EX as c_ulong;
pub const SYS_shm_resize: c_ulong = crate::abi::SYS_SHM_RESIZE as c_ulong;
pub const SYS_cap_clone: c_ulong = crate::abi::SYS_CAP_CLONE as c_ulong;
pub const SYS_cap_get_type: c_ulong = crate::abi::SYS_CAP_GET_TYPE as c_ulong;
pub const SYS_cap_clone_r: c_ulong = crate::abi::SYS_CAP_CLONE_RIGHTS as c_ulong;
pub const SYS_cap_query: c_ulong = crate::abi::SYS_CAP_QUERY as c_ulong;
pub const SYS_cap_restrict: c_ulong = crate::abi::SYS_CAP_RESTRICT as c_ulong;
pub const SYS_cap_grant: c_ulong = crate::abi::SYS_CAP_GRANT as c_ulong;
pub const SYS_cap_transfer: c_ulong = crate::abi::SYS_CAP_TRANSFER as c_ulong;
pub const SYS_cap_revoke: c_ulong = crate::abi::SYS_CAP_REVOKE as c_ulong;
pub const SYS_sandbox_create: c_ulong = crate::abi::SYS_SANDBOX_CREATE as c_ulong;
pub const SYS_sandbox_enter: c_ulong = crate::abi::SYS_SANDBOX_ENTER as c_ulong;
pub const SYS_sandbox_set_policy: c_ulong = crate::abi::SYS_SANDBOX_SET_POLICY as c_ulong;
pub const SYS_sandbox_query: c_ulong = crate::abi::SYS_SANDBOX_QUERY_POLICY as c_ulong;
pub const SYS_audit_open: c_ulong = crate::abi::SYS_AUDIT_OPEN as c_ulong;
pub const SYS_audit_read: c_ulong = crate::abi::SYS_AUDIT_READ as c_ulong;
pub const SYS_audit_set_filter: c_ulong = crate::abi::SYS_AUDIT_SET_FILTER as c_ulong;
pub const SYS_privilege_drop: c_ulong = crate::abi::SYS_PRIVILEGE_DROP as c_ulong;
pub const SYS_cred_get: c_ulong = crate::abi::SYS_CRED_GET as c_ulong;
pub const SYS_clock_gettime: c_ulong = crate::abi::SYS_CLOCK_GETTIME as c_ulong;
pub const SYS_timerfd_create: c_ulong = crate::abi::SYS_TIMERFD_CREATE as c_ulong;
pub const SYS_timerfd_settime: c_ulong = crate::abi::SYS_TIMERFD_SETTIME as c_ulong;
pub const SYS_timerfd_gettime: c_ulong = crate::abi::SYS_TIMERFD_GETTIME as c_ulong;
pub const SYS_nanosleep: c_ulong = crate::abi::SYS_NANOSLEEP as c_ulong;
/// 绝对/相对睡眠（此前缺失：clock_nanosleep 直接退化成 nanosleep）。
pub const SYS_clock_nanosleep: c_ulong = crate::abi::SYS_CLOCK_NANOSLEEP as c_ulong;
/// 诊断：定时器唤醒时刻三件套（armed_at, deadline, woke_at）。
pub const SYS_time_diag: c_ulong = crate::abi::SYS_TIME_DIAG as c_ulong;
pub const SYS_sigaction: c_ulong = crate::abi::SYS_SIGACTION as c_ulong;
pub const SYS_sigreturn: c_ulong = crate::abi::SYS_SIGRETURN as c_ulong;
pub const SYS_sigprocmask: c_ulong = crate::abi::SYS_SIGPROCMASK as c_ulong;
pub const SYS_sigrestorer: c_ulong = crate::abi::SYS_SIGRESTORER as c_ulong;
pub const SYS_getrlimit: c_ulong = crate::abi::SYS_GETRLIMIT as c_ulong;
pub const SYS_getrandom: c_ulong = crate::abi::SYS_GETRANDOM as c_ulong;
pub const SYS_sysconf: c_ulong = crate::abi::SYS_SYSCONF as c_ulong;
pub const SYS_sched_yield: c_ulong = crate::abi::SYS_SCHED_YIELD as c_ulong;
pub const SYS_fcntl: c_ulong = crate::abi::SYS_FCNTL as c_ulong;
pub const SYS_arch_prctl: c_ulong = crate::abi::SYS_ARCH_PRCTL as c_ulong;
pub const SYS_getdents64: c_ulong = crate::abi::SYS_GETDENTS64 as c_ulong;
pub const SYS_set_tid_address: c_ulong = crate::abi::SYS_SET_TID_ADDRESS as c_ulong;
pub const SYS_reboot: c_ulong = crate::abi::SYS_REBOOT as c_ulong;
pub const SYS_clone: c_ulong = crate::abi::SYS_CLONE as c_ulong;
pub const SYS_prlimit64: c_ulong = crate::abi::SYS_PRLIMIT64 as c_ulong;
pub const SYS_access: c_ulong = crate::abi::SYS_ACCESS as c_ulong;
pub const SYS_umask: c_ulong = crate::abi::SYS_UMASK as c_ulong;
pub const SYS_futex: c_ulong = crate::abi::SYS_FUTEX as c_ulong;
pub const SYS_gettid: c_ulong = crate::abi::SYS_GETTID as c_ulong;
pub const SYS_thread_exit: c_ulong = crate::abi::SYS_THREAD_EXIT as c_ulong;

pub const TIMER_ABSTIME: c_int = 1;
pub const SYS_setuid: c_ulong = crate::abi::SYS_SETUID as c_ulong;
pub const SYS_setpgid: c_ulong = crate::abi::SYS_SETPGID as c_ulong;
pub const SYS_getpgrp: c_ulong = crate::abi::SYS_GETPGRP as c_ulong;
pub const SYS_setsid: c_ulong = crate::abi::SYS_SETSID as c_ulong;
pub const SYS_getpgid: c_ulong = crate::abi::SYS_GETPGID as c_ulong;
pub const SYS_getsid: c_ulong = crate::abi::SYS_GETSID as c_ulong;
pub const SYS_tcgetpgrp: c_ulong = crate::abi::SYS_TCGETPGRP as c_ulong;
pub const SYS_tcsetpgrp: c_ulong = crate::abi::SYS_TCSETPGRP as c_ulong;
pub const SYS_setgid: c_ulong = crate::abi::SYS_SETGID as c_ulong;
pub const SYS_fstatat: c_ulong = crate::abi::SYS_FSTATAT as c_ulong;
pub const SYS_openat: c_ulong = crate::abi::SYS_OPENAT as c_ulong;
pub const SYS_mkdirat: c_ulong = crate::abi::SYS_MKDIRAT as c_ulong;
pub const SYS_unlinkat: c_ulong = crate::abi::SYS_UNLINKAT as c_ulong;
pub const SYS_renameat: c_ulong = crate::abi::SYS_RENAMEAT as c_ulong;
pub const SYS_fchdir: c_ulong = crate::abi::SYS_FCHDIR as c_ulong;
pub const SYS_symlink: c_ulong = crate::abi::SYS_SYMLINK as c_ulong;
pub const SYS_link: c_ulong = crate::abi::SYS_LINK as c_ulong;
pub const SYS_readlink: c_ulong = crate::abi::SYS_READLINK as c_ulong;
pub const SYS_getenv: c_ulong = crate::abi::SYS_GETENV as c_ulong;
pub const SYS_vol_mount: c_ulong = crate::abi::SYS_VOL_MOUNT as c_ulong;
pub const SYS_vol_umount: c_ulong = crate::abi::SYS_VOL_UMOUNT as c_ulong;
pub const SYS_fs_mkfs: c_ulong = crate::abi::SYS_FS_MKFS as c_ulong;
pub const SYS_vol_scan: c_ulong = crate::abi::SYS_VOL_SCAN as c_ulong;
pub const SYS_vol_name: c_ulong = crate::abi::SYS_VOL_NAME as c_ulong;
pub const SYS_pointer_poll: c_ulong = crate::abi::SYS_POINTER_POLL as c_ulong;
// ---- 用户态 USB 外设类驱动(usbdrv 服务专用) ----
pub const SYS_udrv_hid_read: c_ulong = crate::abi::SYS_UDRV_HID_READ as c_ulong;
pub const SYS_udrv_input_inject: c_ulong = crate::abi::SYS_UDRV_INPUT_INJECT as c_ulong;
pub const SYS_udrv_dbg_print: c_ulong = crate::abi::SYS_UDRV_DBG_PRINT as c_ulong;
pub const SYS_setenv: c_ulong = crate::abi::SYS_SETENV as c_ulong;
pub const SYS_unsetenv: c_ulong = crate::abi::SYS_UNSETENV as c_ulong;
pub const SYS_brk: c_ulong = crate::abi::SYS_BRK as c_ulong;
pub const SYS_if_nametoindex: c_ulong = crate::abi::SYS_IF_NAMETOINDEX as c_ulong;
pub const SYS_boot_update_begin: c_ulong = crate::abi::SYS_BOOT_UPDATE_BEGIN as c_ulong;
pub const SYS_boot_update_commit: c_ulong = crate::abi::SYS_BOOT_UPDATE_COMMIT as c_ulong;
pub const SYS_boot_confirm: c_ulong = crate::abi::SYS_BOOT_CONFIRM as c_ulong;
pub const SYS_boot_status: c_ulong = crate::abi::SYS_BOOT_STATUS as c_ulong;
pub const SYS_snap_view_open: c_ulong = crate::abi::SYS_SNAP_VIEW_OPEN as c_ulong;
pub const SYS_snap_view_close: c_ulong = crate::abi::SYS_SNAP_VIEW_CLOSE as c_ulong;
pub const SYS_snap_view_read: c_ulong = crate::abi::SYS_SNAP_VIEW_READ as c_ulong;
pub const SYS_aio_submit: c_ulong = crate::abi::SYS_AIO_SUBMIT as c_ulong;
pub const SYS_aio_cancel: c_ulong = crate::abi::SYS_AIO_CANCEL as c_ulong;
pub const SYS_aio_poll: c_ulong = crate::abi::SYS_AIO_POLL as c_ulong;
pub const SYS_msync: c_ulong = crate::abi::SYS_MSYNC as c_ulong;
pub const SYS_utimensat: c_ulong = crate::abi::SYS_UTIMENSAT as c_ulong;
pub const SYS_futimens: c_ulong = crate::abi::SYS_FUTIMENS as c_ulong;

// POSIX identity triplet + AT-suffixed ownership calls (Forma numbering).
pub const SYS_geteuid: c_ulong = crate::abi::SYS_GETEUID as c_ulong;
pub const SYS_getegid: c_ulong = crate::abi::SYS_GETEGID as c_ulong;
pub const SYS_getgroups: c_ulong = crate::abi::SYS_GETGROUPS as c_ulong;
pub const SYS_setgroups: c_ulong = crate::abi::SYS_SETGROUPS as c_ulong;
pub const SYS_seteuid: c_ulong = crate::abi::SYS_SETEUID as c_ulong;
pub const SYS_setegid: c_ulong = crate::abi::SYS_SETEGID as c_ulong;
pub const SYS_setreuid: c_ulong = crate::abi::SYS_SETREUID as c_ulong;
pub const SYS_setregid: c_ulong = crate::abi::SYS_SETREGID as c_ulong;
pub const SYS_setresuid: c_ulong = crate::abi::SYS_SETRESUID as c_ulong;
pub const SYS_setresgid: c_ulong = crate::abi::SYS_SETRESGID as c_ulong;
pub const SYS_getresuid: c_ulong = crate::abi::SYS_GETRESUID as c_ulong;
pub const SYS_getresgid: c_ulong = crate::abi::SYS_GETRESGID as c_ulong;
pub const SYS_lchown: c_ulong = crate::abi::SYS_LCHOWN as c_ulong;
pub const SYS_faccessat: c_ulong = crate::abi::SYS_FACCESSAT as c_ulong;
pub const SYS_fchmodat: c_ulong = crate::abi::SYS_FCHMODAT as c_ulong;
pub const SYS_fchownat: c_ulong = crate::abi::SYS_FCHOWNAT as c_ulong;

// Cross-check the public userspace ABI against the canonical kernel table.
// Keep these assertions here until all generated bindings consume the table
// directly; a number drift then fails the libsystem build immediately.
const _: () = {
    assert!(SYS_read == 3);
    assert!(SYS_write == 4);
    assert!(SYS_open == 5);
    assert!(SYS_close == 6);
    assert!(SYS_chown == 16);
    assert!(SYS_openat == 499);
    assert!(SYS_fstatat == 493);
    assert!(SYS_utimensat == 547);
    assert!(SYS_futimens == 546);
    assert!(SYS_lseek == crate::abi::SYS_LSEEK as c_ulong);
    assert!(SYS_sysconf == crate::abi::SYS_SYSCONF as c_ulong);
    assert!(SYS_geteuid == 871);
    assert!(SYS_getegid == 872);
    assert!(SYS_getgroups == 873);
    assert!(SYS_setgroups == 874);
    assert!(SYS_seteuid == 875);
    assert!(SYS_setegid == 876);
    assert!(SYS_setreuid == 877);
    assert!(SYS_setregid == 878);
    assert!(SYS_setresuid == 879);
    assert!(SYS_setresgid == 880);
    assert!(SYS_getresuid == 881);
    assert!(SYS_getresgid == 882);
    assert!(SYS_lchown == 722);
    assert!(SYS_faccessat == 723);
    assert!(SYS_fchmodat == 724);
    assert!(SYS_fchownat == 725);
};

// -- open(2) flags --

pub const O_RDONLY: c_int = 0;
pub const O_WRONLY: c_int = 1;
pub const O_RDWR: c_int = 2;
pub const O_CREAT: c_int = 0o100;
pub const O_EXCL: c_int = 0o200;
pub const O_TRUNC: c_int = 0o1000;
pub const O_APPEND: c_int = 0o2000;
pub const O_NONBLOCK: c_int = 0o4000;
pub const O_SYNC: c_int = 0o4010000;
pub const O_CLOEXEC: c_int = 0o2000000;
pub const O_DIRECTORY: c_int = 0o200000;
pub const O_NOFOLLOW: c_int = 0o100000;

// -- fcntl(2) commands --

pub const F_DUPFD: c_int = 0;
pub const F_GETFD: c_int = 1;
pub const F_SETFD: c_int = 2;
pub const F_GETFL: c_int = 3;
pub const F_SETFL: c_int = 4;
// 记录锁命令 F_GETLK/F_SETLK/F_SETLKW 不在此定义：libc（forma/mod.rs）
// 已有同值常量，重复 glob 导出会造成歧义（E0659）。使用处写 libc:: 路径。
pub const FD_CLOEXEC: c_int = 1;

// -- at-fd constants --

pub const AT_FDCWD: c_int = -100;
pub const AT_SYMLINK_NOFOLLOW: c_int = 0x100;
pub const AT_REMOVEDIR: c_int = 0x200;
pub const AT_EMPTY_PATH: c_int = 0x1000;
pub const AT_STATX_SYNC_AS_STAT: c_int = 0;

// -- mmap(2) flags --

pub const PROT_READ: c_int = 1;
pub const PROT_WRITE: c_int = 2;
pub const PROT_EXEC: c_int = 4;
pub const PROT_NONE: c_int = 0;
pub const MAP_PRIVATE: c_int = 2;
pub const MAP_SHARED: c_int = 1;
// 0x20 与内核 sys_mm.rs(MAP_ANONYMOUS=0x20)及 libc 侧一致;
// 此前的 0o2000 是另一套编号,内核不认(仅因 fd==-1 才碰巧走匿名分支)。
pub const MAP_ANONYMOUS: c_int = 0x20;
pub const MAP_FIXED: c_int = 0o100000;
pub const MAP_FAILED: *mut c_void = !0isize as _;

// -- poll(2) flags --

pub const POLLIN: c_short = 0x0001;
pub const POLLOUT: c_short = 0x0004;
pub const POLLERR: c_short = 0x0008;
pub const POLLHUP: c_short = 0x0010;
pub const POLLNVAL: c_short = 0x0020;
pub const POLLRDNORM: c_short = 0x0040;
pub const POLLWRNORM: c_short = 0x0100;

// -- lseek(2) whitence --

pub const SEEK_SET: c_int = 0;
pub const SEEK_CUR: c_int = 1;
pub const SEEK_END: c_int = 2;

// -- access(2) modes --

pub const F_OK: c_int = 0;
pub const X_OK: c_int = 1;
pub const W_OK: c_int = 2;
pub const R_OK: c_int = 4;

// -- Signal numbers --

pub const SIGHUP: c_int = 1;
pub const SIGINT: c_int = 2;
pub const SIGQUIT: c_int = 3;
pub const SIGILL: c_int = 4;
pub const SIGTRAP: c_int = 5;
pub const SIGABRT: c_int = 6;
pub const SIGBUS: c_int = 7;
pub const SIGFPE: c_int = 8;
pub const SIGKILL: c_int = 9;
pub const SIGUSR1: c_int = 10;
pub const SIGSEGV: c_int = 11;
pub const SIGUSR2: c_int = 12;
pub const SIGPIPE: c_int = 13;
pub const SIGALRM: c_int = 14;

// ---------------------------------------------------------------------------
// POSIX AIO 控制块（与 libc 侧同一布局；尾部为库内部状态）
// ---------------------------------------------------------------------------
#[repr(C)]
#[derive(Clone, Copy)]
pub struct aiocb {
    pub aio_fildes: c_int,
    pub aio_lio_opcode: c_int,
    pub aio_reqprio: c_int,
    pub __pad0: c_int,
    pub aio_buf: *mut c_void,
    pub aio_nbytes: size_t,
    pub aio_offset: off_t,
    pub aio_sigevent: sigevent,
    pub __state: c_int,
    pub __error: c_int,
    pub __pad1: c_int,
    pub __result: ssize_t,
}

pub const AIO_CANCELED: c_int = 0;
pub const AIO_NOTCANCELED: c_int = 1;
pub const AIO_ALLDONE: c_int = 2;
pub const LIO_READ: c_int = 0;
pub const LIO_WRITE: c_int = 1;
pub const LIO_NOP: c_int = 2;

/// `mlockall` 标志（POSIX）。
pub const MCL_CURRENT: c_int = 1;
pub const SCHED_OTHER: c_int = 0;
pub const SCHED_FIFO: c_int = 1;
pub const SCHED_RR: c_int = 2;
pub const SCHED_DEADLINE: c_int = 3;
pub const SCHED_SPORADIC: c_int = 4;

/// SCHED_SPORADIC 扩展参数（与内核 24 字节布局一致）。
#[repr(C)]
#[derive(Clone, Copy)]
pub struct sparam {
    pub sched_priority: c_int,
    pub sched_ss_low_priority: c_int,
    pub sched_ss_repl_period_ns: u64,
    pub sched_ss_init_budget_ns: u64,
}
pub const MCL_FUTURE: c_int = 2;

// `siginfo_t.si_code` 来源码（POSIX/Linux 数值）。
pub const SI_USER: c_int = 0;
pub const SI_QUEUE: c_int = -1;
pub const SI_TIMER: c_int = -2;
pub const SI_MESGQ: c_int = -3;
pub const SI_ASYNCIO: c_int = -4;
pub const SIGTERM: c_int = 15;
pub const SIGCONT: c_int = 18;
pub const SIGSTOP: c_int = 19;
pub const SIGTSTP: c_int = 20;
pub const SIGURG: c_int = 23;
pub const SIGSYS: c_int = 31;
pub const SIGCHLD: c_int = 17;
pub const SIGIO: c_int = 29;
pub const SIGPROF: c_int = 27;
pub const SIGTTIN: c_int = 21;
pub const SIGTTOU: c_int = 22;
pub const SIGVTALRM: c_int = 26;
pub const SIGWINCH: c_int = 28;
pub const SIGXCPU: c_int = 24;
pub const SIGXFSZ: c_int = 25;
pub const SIGRTMIN: c_int = 32;
pub const SIGRTMAX: c_int = 63;

// -- Standard file descriptors --
pub const STDIN_FILENO: c_int = 0;
pub const STDOUT_FILENO: c_int = 1;
pub const STDERR_FILENO: c_int = 2;

// -- open(2) masks --
pub const O_ACCMODE: c_int = 0o3;

// -- fcntl(2) extra commands --
pub const F_DUPFD_CLOEXEC: c_int = 1030;
pub const F_GETPATH: c_int = 0;
pub const F_KINFO: c_int = 0;

// -- ioctl requests --
pub const FIOCLEX: c_ulong = 0x5451;
pub const FIONBIO: c_ulong = 0x5421;

// -- clock ids --
pub const CLOCK_REALTIME: clockid_t = 0;
pub const CLOCK_MONOTONIC: clockid_t = 1;

// -- wait(2) options --
pub const WNOHANG: c_int = 1;

// -- utimensat(2) --
pub const UTIME_NOW: c_int = 0x3fffffff;
pub const UTIME_OMIT: c_int = 0x3ffffffe;

// -- getaddrinfo --
pub const EAI_SYSTEM: c_int = -11;
pub const EAI_BADFLAGS: c_int = -1;
pub const EAI_NONAME: c_int = -2;
pub const EAI_FAMILY: c_int = -6;
pub const EAI_SERVICE: c_int = -8;
pub const EAI_MEMORY: c_int = -10;
pub const AI_PASSIVE: c_int = 0x0001;

// -- pthread constants --
pub const PTHREAD_MUTEX_NORMAL: c_int = 0;
pub const PTHREAD_STACK_MIN: usize = 16384;
// These scalar types are used by the FormaOS pthread implementation.  Zero is
// the unlocked/unsignalled state, matching static POSIX initializers.
pub const PTHREAD_MUTEX_INITIALIZER: pthread_mutex_t = 0;
pub const PTHREAD_COND_INITIALIZER: pthread_cond_t = 0;

// -- Additional socket constants --
pub const AF_INET: c_int = 2;
pub const AF_INET6: c_int = 10;
pub const AF_UNIX: c_int = 1;
pub const AF_UNSPEC: c_int = 0;
pub const SOCK_STREAM: c_int = 1;
pub const SOCK_SEQPACKET: c_int = 5;
pub const SOCK_DGRAM: c_int = 2;
pub const SOCK_NONBLOCK: c_int = 0x800;
// 存量修复:原值 0o20000000 多一个八进制位(Linux SOCK_CLOEXEC =
// 0o2000000 = 0x80000),导致 std spawn 的 socketpair(SOCK_SEQPACKET |
// SOCK_CLOEXEC)被 EINVAL 拒绝 → sudo 无法 exec 任何命令。
pub const SOCK_CLOEXEC: c_int = 0o2000000;
pub const SOL_SOCKET: c_int = 1;
pub const SO_REUSEADDR: c_int = 2;
pub const SO_ERROR: c_int = 4;
pub const SO_KEEPALIVE: c_int = 9;
pub const SO_BROADCAST: c_int = 6;
pub const SO_LINGER: c_int = 13;
pub const SO_RCVTIMEO: c_int = 20;
pub const SO_SNDTIMEO: c_int = 21;
pub const SOMAXCONN: c_int = 128;
pub const MSG_PEEK: c_int = 2;
pub const IPPROTO_IP: c_int = 0;
pub const IPPROTO_IPV6: c_int = 41;
pub const IPPROTO_TCP: c_int = 6;
pub const IPPROTO_UDP: c_int = 17;
pub const TCP_NODELAY: c_int = 1;
pub const IP_TTL: c_int = 2;
pub const IP_MULTICAST_TTL: c_int = 33;
pub const IP_MULTICAST_LOOP: c_int = 34;
pub const IP_ADD_MEMBERSHIP: c_int = 35;
pub const IP_DROP_MEMBERSHIP: c_int = 36;
pub const IPV6_V6ONLY: c_int = 26;
pub const IPV6_MULTICAST_LOOP: c_int = 19;
pub const IPV6_ADD_MEMBERSHIP: c_int = 20;
pub const IPV6_DROP_MEMBERSHIP: c_int = 21;
pub const SHUT_RD: c_int = 0;
pub const SHUT_WR: c_int = 1;
pub const SHUT_RDWR: c_int = 2;

// -- Signal action constants --

pub const SIG_DFL: sig_t = 0;
pub const SIG_IGN: sig_t = 1;
pub const SIG_ERR: sig_t = !0;

// -- sigprocmask how --

pub const SIG_BLOCK: c_int = 0;
pub const SIG_UNBLOCK: c_int = 1;
pub const SIG_SETMASK: c_int = 2;

// -- rlimit resources --

pub const RLIM_INFINITY: rlim_t = !0;
pub const RLIMIT_CPU: c_uint = 0;
pub const RLIMIT_FSIZE: c_uint = 1;
pub const RLIMIT_DATA: c_uint = 2;
pub const RLIMIT_STACK: c_uint = 3;
pub const RLIMIT_NOFILE: c_uint = 7;
pub const RLIMIT_NPROC: c_uint = 6;

// -- futex operations --

pub const FUTEX_WAIT: c_int = 0;
pub const FUTEX_WAKE: c_int = 1;
pub const FUTEX_REQUEUE: c_int = 3;
pub const FUTEX_WAIT_BITSET: c_int = 9;
pub const FUTEX_WAKE_BITSET: c_int = 10;
pub const FUTEX_BITSET_MATCH_ANY: c_int = -1;
pub const FUTEX_PRIVATE_FLAG: c_int = 128;
/// 绝对超时按实时钟解释（仅对 FUTEX_WAIT_BITSET/WAKE_BITSET 有意义）。
pub const FUTEX_CLOCK_REALTIME: c_int = 256;

// -- arch_prctl codes --

pub const ARCH_SET_FS: c_ulong = 0x1002;
pub const ARCH_GET_FS: c_ulong = 0x1003;
pub const ARCH_SET_GS: c_ulong = 0x1000;
pub const ARCH_GET_GS: c_ulong = 0x1001;

// -- dirent64 record magic --

pub const DT_UNKNOWN: c_uchar = 0;
pub const DT_FIFO: c_uchar = 1;
pub const DT_CHR: c_uchar = 2;
pub const DT_DIR: c_uchar = 4;
pub const DT_BLK: c_uchar = 6;
pub const DT_REG: c_uchar = 8;
pub const DT_LNK: c_uchar = 10;
pub const DT_SOCK: c_uchar = 12;

// -- errno values (FormaOS returns negative errno directly) --

pub const EEXIST: c_int = 17;
pub const ENOENT: c_int = 2;
pub const EACCES: c_int = 13;
pub const EAGAIN: c_int = 11;
pub const EBUSY: c_int = 16;
pub const EINTR: c_int = 4;
pub const EINVAL: c_int = 22;
pub const EIO: c_int = 5;
pub const EISDIR: c_int = 21;
pub const EMFILE: c_int = 24;
pub const ENAMETOOLONG: c_int = 36;
pub const ENFILE: c_int = 23;
pub const ENOMEM: c_int = 12;
pub const ENOSPC: c_int = 28;
pub const ENOSYS: c_int = 38;
pub const ENOTDIR: c_int = 20;
pub const ENOTEMPTY: c_int = 39;
pub const ENOTTY: c_int = 25;
pub const ENXIO: c_int = 6;
pub const EPERM: c_int = 1;
pub const EROFS: c_int = 30;
pub const ESRCH: c_int = 3;
pub const ETXTBSY: c_int = 26;
pub const EDEADLK: c_int = 35;
pub const EBADF: c_int = 9;
pub const E2BIG: c_int = 7;
pub const EADDRINUSE: c_int = 98;
pub const EADDRNOTAVAIL: c_int = 99;
pub const ECONNABORTED: c_int = 103;
pub const ECONNREFUSED: c_int = 111;
pub const ECONNRESET: c_int = 104;
pub const EDQUOT: c_int = 122;
pub const EFBIG: c_int = 27;
pub const EHOSTUNREACH: c_int = 113;
pub const EINPROGRESS: c_int = 115;
pub const EISCONN: c_int = 106;
pub const ELOOP: c_int = 40;
pub const EMLINK: c_int = 31;
pub const ENETDOWN: c_int = 100;
pub const ENETUNREACH: c_int = 101;
pub const ENOTCONN: c_int = 107;
pub const EOPNOTSUPP: c_int = 95;
pub const EAFNOSUPPORT: c_int = 97;
pub const EPIPE: c_int = 32;
pub const ERANGE: c_int = 34;
pub const ESPIPE: c_int = 29;
pub const ESTALE: c_int = 116;
pub const ETIMEDOUT: c_int = 110;
pub const EWOULDBLOCK: c_int = 11;
pub const EXDEV: c_int = 18;
pub const EXIT_SUCCESS: c_int = 0;
pub const EXIT_FAILURE: c_int = 1;

// -- Exit status helpers --

pub const fn WEXITSTATUS(status: c_int) -> c_int { (status >> 8) & 0xff }
pub const fn WIFEXITED(status: c_int) -> bool { (status & 0xff) == 0 }
pub const fn WIFSIGNALED(status: c_int) -> bool { (status & 0xff) != 0 && (status >> 8) == 0 }
pub const fn WTERMSIG(status: c_int) -> c_int { status & 0x7f }
pub const fn WIFSTOPPED(status: c_int) -> bool { false }
pub const fn WCOREDUMP(status: c_int) -> bool { false }
pub const fn WSTOPSIG(status: c_int) -> c_int { 0 }
pub const fn WIFCONTINUED(status: c_int) -> bool { false }

// -- dirent constants --

pub const NAME_MAX: c_int = 255;
pub const PATH_MAX: c_int = 4096;

// -- Type definitions --

pub type sighandler_t = usize;
pub type sig_t = usize;

#[repr(C)]
pub struct timeval {
    pub tv_sec: time_t,
    pub tv_usec: usec_t,
}
impl_copy_clone!(timeval);

#[repr(C)]
pub struct timespec {
    pub tv_sec: time_t,
    pub tv_nsec: c_longlong,
}
impl_copy_clone!(timespec);

#[repr(C)]
pub struct itimerspec {
    pub it_interval: timespec,
    pub it_value: timespec,
}
impl_copy_clone!(itimerspec);

impl timespec {
    pub const fn default() -> Self {
        timespec { tv_sec: 0, tv_nsec: 0 }
    }
}

impl core::default::Default for timespec {
    fn default() -> Self { Self::default() }
}

#[repr(C)]
pub struct timezone {
    pub tz_minuteswest: c_int,
    pub tz_dsttime: c_int,
}
impl_copy_clone!(timezone);

#[repr(C)]
pub struct rlimit {
    pub rlim_cur: rlim_t,
    pub rlim_max: rlim_t,
}
impl_copy_clone!(rlimit);

#[repr(C)]
pub struct rusage {
    pub ru_utime: timeval,
    pub ru_stime: timeval,
    pub ru_maxrss: c_long,
    pub ru_ixrss: c_long,
    pub ru_idrss: c_long,
    pub ru_isrss: c_long,
    pub ru_minflt: c_long,
    pub ru_majflt: c_long,
    pub ru_nswap: c_long,
    pub ru_inblock: c_long,
    pub ru_oublock: c_long,
    pub ru_msgsnd: c_long,
    pub ru_msgrcv: c_long,
    pub ru_nsignals: c_long,
    pub ru_nvcsw: c_long,
    pub ru_nivcsw: c_long,
    pub _pad: [c_long; 12],
}
impl_copy_clone!(rusage);

#[repr(C)]
pub struct stat {
    pub st_dev: dev_t,
    pub st_ino: ino_t,
    pub st_nlink: nlink_t,
    pub st_mode: mode_t,
    pub st_uid: uid_t,
    pub st_gid: gid_t,
    pub __pad0: c_int,
    pub st_rdev: dev_t,
    pub st_size: off_t,
    pub st_blksize: blksize_t,
    pub st_blocks: blkcnt_t,
    // glibc deprecated scalar fields (std accesses st_mtime, st_atime, etc.)
    pub st_atime: time_t,
    pub st_atime_nsec: c_long,
    pub st_mtime: time_t,
    pub st_mtime_nsec: c_long,
    pub st_ctime: time_t,
    pub st_ctime_nsec: c_long,
    pub __unused: [c_long; 3],
}
impl_copy_clone!(stat);

pub type stat64 = stat;

#[repr(C)]
pub struct pollfd {
    pub fd: c_int,
    pub events: c_short,
    pub revents: c_short,
}
impl_copy_clone!(pollfd);

#[repr(C)]
#[cfg_attr(not(feature = "rustc-dep-of-std"), derive(PartialEq, Eq, Hash, Debug))]
pub struct sigset_t {
    pub __val: [c_ulonglong; 4],
}
impl_copy_clone!(sigset_t);

#[repr(C)]
pub union sigval {
    pub sival_int: c_int,
    pub sival_ptr: *mut c_void,
}
impl_copy_clone!(sigval);

#[repr(C)]
pub struct siginfo_t {
    pub si_signo: c_int,
    pub si_errno: c_int,
    pub si_code: c_int,
    pub _pad: c_int,
    pub _pad2: c_ulonglong,
    __pad: [c_ulonglong; 7],
}
impl_copy_clone!(siginfo_t);

impl siginfo_t {
    pub unsafe fn si_status(&self) -> c_int {
        self._pad
    }
    pub unsafe fn si_pid(&self) -> c_int {
        self._pad
    }
}

#[repr(C)]
#[repr(C)]
pub struct sigaction {
    pub sa_sigaction: sighandler_t,
    pub sa_mask: sigset_t,
    pub sa_flags: c_int,
    pub sa_restorer: core::option::Option<extern "C" fn()>,
}
impl_copy_clone!(sigaction);

#[repr(C)]
pub struct sigevent {
    pub sigev_value: sigval,
    pub sigev_signo: c_int,
    pub sigev_notify: c_int,
    pub _sigev_un: [c_long; 12],
}
impl_copy_clone!(sigevent);

#[repr(C)]
pub struct dirent64 {
    pub d_ino: ino64_t,
    pub d_off: off64_t,
    pub d_reclen: c_ushort,
    pub d_type: c_uchar,
    pub d_name: [c_char; 256],
}
impl_copy_clone!(dirent64);

#[repr(C)]
// 10-field BSD-style layout; must stay in sync with userspace/libc/src/forma/mod.rs
// (user programs compile against libc's passwd).
pub struct passwd {
    pub pw_name: *mut c_char,
    pub pw_passwd: *mut c_char,
    pub pw_uid: uid_t,
    pub pw_gid: gid_t,
    pub pw_gecos: *mut c_char,
    pub pw_dir: *mut c_char,
    pub pw_shell: *mut c_char,
    pub pw_class: *mut c_char,
    pub pw_change: time_t,
    pub pw_expire: time_t,
}
impl_copy_clone!(passwd);

#[repr(C)]
pub struct utsname {
    pub sysname: [c_char; 65],
    pub nodename: [c_char; 65],
    pub release: [c_char; 65],
    pub version: [c_char; 65],
    pub machine: [c_char; 65],
    pub domainname: [c_char; 65],
}
impl_copy_clone!(utsname);

#[repr(C)]
pub struct sysinfo {
    pub uptime: c_long,
    pub loads: [c_ulong; 3],
    pub totalram: c_ulong,
    pub freeram: c_ulong,
    pub sharedram: c_ulong,
    pub bufferram: c_ulong,
    pub totalswap: c_ulong,
    pub freeswap: c_ulong,
    pub procs: c_ushort,
    pub pad: c_ushort,
    pub totalhigh: c_ulong,
    pub freehigh: c_ulong,
    pub mem_unit: c_uint,
    pub _padding: [c_char; 8],
}
impl_copy_clone!(sysinfo);

#[repr(C)]
pub struct fsid_t {
    __val: [c_int; 2],
}
impl_copy_clone!(fsid_t);

// -- Socket / network types --
#[repr(C)]
pub struct sockaddr {
    pub sa_family: sa_family_t,
    pub sa_data: [c_char; 14],
}
impl_copy_clone!(sockaddr);

#[repr(C)]
#[cfg_attr(not(feature = "rustc-dep-of-std"), derive(PartialEq, Eq, Hash, Debug))]
pub struct in_addr {
    pub s_addr: c_uint,
}
impl_copy_clone!(in_addr);

#[repr(C)]
pub struct group {
    pub gr_name: *mut c_char,
    pub gr_passwd: *mut c_char,
    pub gr_gid: gid_t,
    pub gr_mem: *mut *mut c_char,
}
impl_copy_clone!(group);

#[repr(C)]
#[cfg_attr(not(feature = "rustc-dep-of-std"), derive(PartialEq, Eq, Hash, Debug))]
pub struct in6_addr {
    pub s6_addr: [c_uchar; 16],
}
impl_copy_clone!(in6_addr);

#[repr(C)]
pub struct sockaddr_in {
    pub sin_family: sa_family_t,
    pub sin_port: c_ushort,
    pub sin_addr: in_addr,
    pub sin_zero: [c_char; 8],
}
impl_copy_clone!(sockaddr_in);

#[repr(C)]
pub struct sockaddr_in6 {
    pub sin6_family: sa_family_t,
    pub sin6_port: c_ushort,
    pub sin6_flowinfo: c_uint,
    pub sin6_addr: in6_addr,
    pub sin6_scope_id: c_uint,
}
impl_copy_clone!(sockaddr_in6);

#[repr(C)]
pub struct sockaddr_un {
    pub sun_family: sa_family_t,
    pub sun_path: [c_char; 108],
}
impl_copy_clone!(sockaddr_un);

#[repr(C)]
pub struct sockaddr_storage {
    pub ss_family: sa_family_t,
    pub __ss_padding: [c_char; 118],
    pub __ss_align: c_longlong,
}
impl_copy_clone!(sockaddr_storage);

#[repr(C)]
pub struct ip_mreq {
    pub imr_multiaddr: in_addr,
    pub imr_interface: in_addr,
}
impl_copy_clone!(ip_mreq);

#[repr(C)]
pub struct ipv6_mreq {
    pub ipv6mr_multiaddr: in6_addr,
    pub ipv6mr_interface: c_uint,
}
impl_copy_clone!(ipv6_mreq);

#[repr(C)]
pub struct linger {
    pub l_onoff: c_int,
    pub l_linger: c_int,
}
impl_copy_clone!(linger);

#[repr(C)]
pub struct iovec {
    pub iov_base: *mut c_void,
    pub iov_len: size_t,
}
impl_copy_clone!(iovec);

// netdb.h
#[repr(C)]
pub struct addrinfo {
    pub ai_flags: c_int,
    pub ai_family: c_int,
    pub ai_socktype: c_int,
    pub ai_protocol: c_int,
    pub ai_addrlen: socklen_t,
    pub ai_addr: *mut sockaddr,
    pub ai_canonname: *mut c_char,
    pub ai_next: *mut addrinfo,
}
impl_copy_clone!(addrinfo);

// dirent.h
pub type DIR = c_void;

// pthread types
pub type pthread_attr_t = c_void;
pub type pthread_mutexattr_t = c_void;
pub type pthread_condattr_t = c_void;

// sigemptyset / sigfillset / sigaddset / sigdelset / sigismember
pub fn sigemptyset(set: *mut sigset_t) -> c_int {
    unsafe { (*set).__val = [0; 4]; }
    0
}

pub fn sigfillset(set: *mut sigset_t) -> c_int {
    unsafe { (*set).__val = [!0; 4]; }
    0
}

pub fn sigaddset(set: *mut sigset_t, signum: c_int) -> c_int {
    unsafe {
        let idx = (signum - 1) / 64;
        let bit = (signum - 1) % 64;
        if idx >= 0 && idx < 4 {
            (*set).__val[idx as usize] |= 1u64 << bit;
        }
    }
    0
}

pub fn sigdelset(set: *mut sigset_t, signum: c_int) -> c_int {
    unsafe {
        let idx = (signum - 1) / 64;
        let bit = (signum - 1) % 64;
        if idx >= 0 && idx < 4 {
            (*set).__val[idx as usize] &= !(1u64 << bit);
        }
    }
    0
}

pub fn sigismember(set: *const sigset_t, signum: c_int) -> c_int {
    let idx = (signum - 1) / 64;
    let bit = (signum - 1) % 64;
    if idx >= 0 && idx < 4 {
        if unsafe { (*set).__val[idx as usize] } & (1u64 << bit) != 0 {
            return 1;
        }
    }
    0
}



