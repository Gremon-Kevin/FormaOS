// forma-libc/src/lib.rs — FormaOS libc replacement
//
// This crate provides a libc-compatible API using FormaOS syscall numbers.
// It is named "libc" ([lib] name = "libc" in Cargo.toml) so that when the
// real Rust std is built for the "forma" target via -Zbuild-std, its
// `extern crate libc` resolves to this crate.
//
// Syscall numbers come from the forma-abi crate (abi/src/lib.rs, the single
// source of truth; BSD-lineage classification — see its header).

// ABI 编号来源：abi/src/lib.rs（forma-abi crate）。libc 是 build-std 依赖
// 图的一部分，cargo 对 build-std 图中经 patch 引入的依赖节点不注入 core
// 依赖边（forma-abi 会 E0463），因此这里用文件包含而非 crate 依赖；
// libsystem/dynlib 等普通路径仍走 forma-abi crate。
// libc 是 build-std 依赖图成员：cargo 对该图中经 patch 引入的新依赖节点
// 不注入 core（forma-abi 会 E0463），故用 #[path] 文件包含。
// 单一来源不变：指向 abi/src/lib.rs（forma-abi crate 本体）。
#[path = "../../../../../shared/abi/src/lib.rs"]
mod abi;

use crate::*;

// POSIX 兼容层委托给 libsystem.so（运行期库提供 errno/syscall 封装与补充符号）。
mod posix_decls;
pub use posix_decls::*;

#[cfg(target_arch = "x86_64")]
#[path = "../x86_64.rs"]
mod x86_64;
mod posix_constants;
pub use posix_constants::*;
pub mod posix_std_ext;
pub use posix_std_ext::{
    gmtime, gmtime_r, localtime, localtime_r, mktime, timegm, tm, tzset,
};

// c_size_t is unstable in core::ffi under no_core; define it manually.
pub type c_size_t = usize;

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

pub use self::x86_64::{
    read, write, open, openat, close,
    exp, log,
    fork, vfork, spawn, execve, wait4, exit,
    getpid, getppid, getuid, geteuid, getgid, getegid,
    kill, getcwd, chdir,
    unlink, rename, mkdir, rmdir,
    dup, dup2, pipe, pipe2,
    lseek, ftruncate,
    fstat, fstatat, stat,
    fchmod, fchown,
    brk, mmap, munmap, mprotect, msync,
    ioctl, select, poll,
    TIOCGWINSZ, FIONREAD,
    winsize,
    termios, TCSANOW, ICANON, ECHO, ISIG, ICRNL, INLCR, OPOST, ONLCR, VMIN, VTIME,
    clock_gettime, clock_getres,
    timer_create, timer_settime, timer_gettime, timer_delete,
    nanosleep,
    sigaction, sigprocmask, sigreturn,
    getrlimit, setrlimit,
    getrandom,
    sysconf,
    sched_yield,
    fcntl,
    arch_prctl,
    getdents64,
    timerfd_create, timerfd_settime, timerfd_gettime,
    set_tid_address,
    gettid,
    reboot,
    clone,
    prlimit64,
    access, umask, mkdirat, fchdir,
    setuid, setgid, seteuid, setegid, setreuid, setregid, setresuid, setresgid, getresuid, getresgid,
    futex,
    // mode / socket constants defined in x86_64.rs
    S_IFMT, S_IFIFO, S_IFCHR, S_IFDIR, S_IFBLK, S_IFREG, S_IFLNK, S_IFSOCK,
    S_IRWXU, S_IRUSR, S_IWUSR, S_IXUSR, S_IRWXG, S_IRGRP, S_IWGRP, S_IXGRP,
    S_IRWXO, S_IROTH, S_IWOTH, S_IXOTH, S_ISUID, S_ISGID, S_ISVTX,
    S_ISDIR, S_ISREG, S_ISLNK, S_ISFIFO, S_ISBLK, S_ISCHR, S_ISSOCK,
    malloc, calloc, realloc, free, posix_memalign, abort, _exit,
    opendir, closedir, readdir_r, rewinddir, seekdir, telldir, fdopendir, dirfd, statfs, fstatfs, statvfs, fstatvfs, readlinkat, symlinkat, faccessat, fchownat, mknodat, posix_fadvise, posix_fallocate, sync, dup3, nice, getpriority, setpriority, getgroups, sethostname, setdomainname, tcgetattr, tcsetattr, tcsendbreak, tcdrain, tcflush, tcflow, tcgetsid, cfsetspeed, cfsetospeed, cfsetispeed, cfmakeraw, ttyname_r, clock_settime,
    fsync, chmod, chown, lchown, mkfifo, readlink, realpath, symlink,
    linkat, unlinkat, utimensat, futimens, pread, pwrite, readv, writev, lstat,
    setenv, unsetenv, getenv, gethostname, getpwuid_r, getpwnam_r, getgrgid_r, getgrnam_r,
    getaddrinfo, freeaddrinfo, gai_strerror, socketpair,
    socket, connect, bind, listen, accept, send, recv, sendto, recvfrom, shutdown, getsockname, getpeername, getsockopt, setsockopt,
    strlen, strnlen, strerror_r, waitpid, killpg, setpgid, setsid, setgroups, execvp,
    // 用户管理面：group 成员扫描 + crypt(3) sha-crypt 后端 + close_range(ENOSYS)
    // + getauxval（初始栈 auxv）+ utmpx no-op 家族（musl 同款语义）
    initgroups, getgrouplist, crypt, close_range,
    posix_openpt, grantpt, unlockpt,
    cfgetispeed, cfgetospeed, openpty,
    syslog,
    setutxent, endutxent, getutxent, pututxline, updwtmpx,
    getpgrp, getpgid, getsid, tcgetpgrp, tcsetpgrp,
    signal, chroot,
    pthread_attr_init, pthread_attr_destroy, pthread_attr_setstacksize,
    pthread_mutexattr_init, pthread_mutexattr_destroy, pthread_mutexattr_settype,
    pthread_condattr_init, pthread_condattr_destroy, pthread_condattr_setclock,
    pthread_mutex_trylock, pthread_key_delete, pthread_cond_timedwait,
    pthread_create, pthread_join, pthread_detach, pthread_key_create, pthread_getspecific, pthread_setspecific,
    pthread_self, pthread_setname_np, pthread_equal,
    __errno_location, set_errno,
    pthread_mutex_init, pthread_mutex_lock, pthread_mutex_unlock, pthread_mutex_destroy,
    pthread_cond_init, pthread_cond_wait, pthread_cond_signal, pthread_cond_broadcast, pthread_cond_destroy,
    pthread_rwlock_rdlock, pthread_rwlock_wrlock, pthread_rwlock_unlock,
    pthread_spin_init, pthread_spin_lock, pthread_spin_trylock,
    pthread_spin_unlock, pthread_spin_destroy,
    sbrk, isatty, uname, sysinfo, clock_nanosleep,
    fd_set, FD_SETSIZE, FD_ZERO, FD_SET, FD_CLR, FD_ISSET,
};

// Names used by the unix std PAL are the 64-bit aliases on FormaOS.
pub type dirent = dirent64;

// -- Syscall numbers --

pub const SYS_read: c_long = abi::SYS_READ as c_long;
pub const SYS_write: c_long = abi::SYS_WRITE as c_long;
pub const SYS_open: c_long = abi::SYS_OPEN as c_long;
pub const SYS_mount: c_long = abi::SYS_MOUNT as c_long;
pub const SYS_umount: c_long = abi::SYS_UMOUNT as c_long;
pub const SYS_kmod_status: c_long = abi::SYS_KMOD_STATUS as c_long;
pub const SYS_close: c_long = abi::SYS_CLOSE as c_long;
pub const SYS_fork: c_long = abi::SYS_FORK as c_long;
pub const SYS_exit: c_long = abi::SYS_EXIT as c_long;
pub const SYS_execve: c_long = abi::SYS_EXECVE as c_long;
pub const SYS_wait4: c_long = abi::SYS_WAIT4 as c_long;
pub const SYS_getpid: c_long = abi::SYS_GETPID as c_long;
pub const SYS_getuid: c_long = abi::SYS_GETUID as c_long;
pub const SYS_getgid: c_long = abi::SYS_GETGID as c_long;
pub const SYS_kill: c_long = abi::SYS_KILL as c_long;
pub const SYS_getcwd: c_long = abi::SYS_GETCWD as c_long;
pub const SYS_chdir: c_long = abi::SYS_CHDIR as c_long;
pub const SYS_unlink: c_long = abi::SYS_UNLINK as c_long;
pub const SYS_rename: c_long = abi::SYS_RENAME as c_long;
pub const SYS_mkdir: c_long = abi::SYS_MKDIR as c_long;
pub const SYS_rmdir: c_long = abi::SYS_RMDIR as c_long;
pub const SYS_dup: c_long = abi::SYS_DUP as c_long;
pub const SYS_pipe: c_long = abi::SYS_PIPE as c_long;
pub const SYS_dup2: c_long = abi::SYS_DUP2 as c_long;
pub const SYS_lseek: c_long = abi::SYS_LSEEK as c_long;
pub const SYS_ftruncate: c_long = abi::SYS_FTRUNCATE as c_long;
pub const SYS_fstat: c_long = abi::SYS_FSTAT as c_long;
pub const SYS_stat: c_long = abi::SYS_STAT as c_long;
pub const SYS_stat_meta: c_long = abi::SYS_STAT_META as c_long;
pub const SYS_fstat_meta: c_long = abi::SYS_FSTAT_META as c_long;
pub const SYS_fchmod: c_long = abi::SYS_FCHMOD as c_long;
pub const SYS_fchown: c_long = abi::SYS_FCHOWN as c_long;
pub const SYS_chmod: c_long = abi::SYS_CHMOD as c_long;
pub const SYS_chown: c_long = abi::SYS_CHOWN as c_long;
pub const SYS_mmap: c_long = abi::SYS_MMAP as c_long;
pub const SYS_munmap: c_long = abi::SYS_MUNMAP as c_long;
pub const SYS_mprotect: c_long = abi::SYS_MPROTECT as c_long;
pub const SYS_ioctl: c_long = abi::SYS_IOCTL as c_long;
pub const SYS_select: c_long = abi::SYS_SELECT as c_long;
pub const SYS_poll: c_long = abi::SYS_POLL as c_long;
// FormaOS IPC primitives, used by the POSIX unnamed-semaphore adapter.
pub const SYS_signal_create: c_long = abi::SYS_SIGNAL_CREATE as c_long;
pub const SYS_signal_post: c_long = abi::SYS_SIGNAL_POST as c_long;
pub const SYS_signal_wait: c_long = abi::SYS_SIGNAL_WAIT as c_long;
pub const SYS_signal_trywait: c_long = abi::SYS_SIGNAL_TRYWAIT as c_long;
pub const SYS_cap_close: c_long = abi::SYS_CAP_CLOSE as c_long;
pub const SYS_devmgr_lookup: c_long = abi::SYS_DEVMGR_LOOKUP as c_long;
pub const SYS_devmgr_attach: c_long = abi::SYS_DEVMGR_ATTACH as c_long;
pub const SYS_swapout: c_long = abi::SYS_SWAPOUT as c_long;
pub const SYS_system_write: c_long = abi::SYS_SYSTEM_WRITE as c_long;
pub const SYS_tty_col: c_long = abi::SYS_TTY_COL as c_long;
pub const SYS_pty_alloc: c_long = abi::SYS_PTY_ALLOC as c_long;
pub const SYS_pty_query: c_long = abi::SYS_PTY_QUERY as c_long;
pub const SYS_pty_open_slave: c_long = abi::SYS_PTY_OPEN_SLAVE as c_long;
pub const SYS_clock_gettime: c_long = abi::SYS_CLOCK_GETTIME as c_long;
pub const SYS_nanosleep: c_long = abi::SYS_NANOSLEEP as c_long;
pub const SYS_timerfd_create: c_long = abi::SYS_TIMERFD_CREATE as c_long;
pub const SYS_timerfd_settime: c_long = abi::SYS_TIMERFD_SETTIME as c_long;
pub const SYS_timerfd_gettime: c_long = abi::SYS_TIMERFD_GETTIME as c_long;
pub const SYS_sigaction: c_long = abi::SYS_SIGACTION as c_long;
pub const SYS_sigreturn: c_long = abi::SYS_SIGRETURN as c_long;
pub const SYS_sigprocmask: c_long = abi::SYS_SIGPROCMASK as c_long;
pub const SYS_sigrestorer: c_long = abi::SYS_SIGRESTORER as c_long;
pub const SYS_getrlimit: c_long = abi::SYS_GETRLIMIT as c_long;
pub const SYS_getrandom: c_long = abi::SYS_GETRANDOM as c_long;
pub const SYS_sysconf: c_long = abi::SYS_SYSCONF as c_long;
pub const SYS_sched_yield: c_long = abi::SYS_SCHED_YIELD as c_long;
pub const SYS_fcntl: c_long = abi::SYS_FCNTL as c_long;
pub const SYS_arch_prctl: c_long = abi::SYS_ARCH_PRCTL as c_long;
pub const SYS_getdents64: c_long = abi::SYS_GETDENTS64 as c_long;
pub const SYS_set_tid_address: c_long = abi::SYS_SET_TID_ADDRESS as c_long;
pub const SYS_reboot: c_long = abi::SYS_REBOOT as c_long;
pub const SYS_clone: c_long = abi::SYS_CLONE as c_long;
pub const SYS_prlimit64: c_long = abi::SYS_PRLIMIT64 as c_long;
pub const SYS_access: c_long = abi::SYS_ACCESS as c_long;
pub const SYS_umask: c_long = abi::SYS_UMASK as c_long;
pub const SYS_futex: c_long = abi::SYS_FUTEX as c_long;
pub const SYS_gettid: c_long = abi::SYS_GETTID as c_long;
pub const SYS_thread_exit: c_long = abi::SYS_THREAD_EXIT as c_long;

pub const TIMER_ABSTIME: c_int = 1;
pub const TFD_TIMER_ABSTIME: c_int = 1;
pub const SYS_setuid: c_long = abi::SYS_SETUID as c_long;
pub const SYS_setpgid: c_long = abi::SYS_SETPGID as c_long;
pub const SYS_getpgrp: c_long = abi::SYS_GETPGRP as c_long;
pub const SYS_setsid: c_long = abi::SYS_SETSID as c_long;
pub const SYS_getpgid: c_long = abi::SYS_GETPGID as c_long;
pub const SYS_getsid: c_long = abi::SYS_GETSID as c_long;
pub const SYS_tcgetpgrp: c_long = abi::SYS_TCGETPGRP as c_long;
pub const SYS_tcsetpgrp: c_long = abi::SYS_TCSETPGRP as c_long;
pub const SYS_setgid: c_long = abi::SYS_SETGID as c_long;
pub const SYS_fstatat: c_long = abi::SYS_FSTATAT as c_long;
pub const SYS_openat: c_long = abi::SYS_OPENAT as c_long;
pub const SYS_mkdirat: c_long = abi::SYS_MKDIRAT as c_long;
pub const SYS_unlinkat: c_long = abi::SYS_UNLINKAT as c_long;
pub const SYS_renameat: c_long = abi::SYS_RENAMEAT as c_long;
pub const SYS_fchdir: c_long = abi::SYS_FCHDIR as c_long;
pub const SYS_getenv: c_long = abi::SYS_GETENV as c_long;
pub const SYS_setenv: c_long = abi::SYS_SETENV as c_long;
pub const SYS_unsetenv: c_long = abi::SYS_UNSETENV as c_long;
pub const SYS_brk: c_long = abi::SYS_BRK as c_long;
pub const SYS_if_nametoindex: c_long = abi::SYS_IF_NAMETOINDEX as c_long;
pub const SYS_boot_update_begin: c_long = abi::SYS_BOOT_UPDATE_BEGIN as c_long;
pub const SYS_boot_update_commit: c_long = abi::SYS_BOOT_UPDATE_COMMIT as c_long;
pub const SYS_boot_confirm: c_long = abi::SYS_BOOT_CONFIRM as c_long;
pub const SYS_boot_status: c_long = abi::SYS_BOOT_STATUS as c_long;
pub const SYS_snap_view_open: c_long = abi::SYS_SNAP_VIEW_OPEN as c_long;
pub const SYS_snap_view_close: c_long = abi::SYS_SNAP_VIEW_CLOSE as c_long;
pub const SYS_snap_view_read: c_long = abi::SYS_SNAP_VIEW_READ as c_long;
pub const SYS_aio_submit: c_long = abi::SYS_AIO_SUBMIT as c_long;
pub const SYS_aio_cancel: c_long = abi::SYS_AIO_CANCEL as c_long;
pub const SYS_aio_poll: c_long = abi::SYS_AIO_POLL as c_long;
pub const SYS_msync: c_long = abi::SYS_MSYNC as c_long;
pub const SYS_utimensat: c_long = abi::SYS_UTIMENSAT as c_long;
pub const SYS_futimens: c_long = abi::SYS_FUTIMENS as c_long;

// POSIX identity triplet + AT-suffixed ownership calls (Forma numbering).
pub const SYS_geteuid: c_long = abi::SYS_GETEUID as c_long;
pub const SYS_getegid: c_long = abi::SYS_GETEGID as c_long;
pub const SYS_getgroups: c_long = abi::SYS_GETGROUPS as c_long;
pub const SYS_setgroups: c_long = abi::SYS_SETGROUPS as c_long;
pub const SYS_seteuid: c_long = abi::SYS_SETEUID as c_long;
pub const SYS_setegid: c_long = abi::SYS_SETEGID as c_long;
pub const SYS_setreuid: c_long = abi::SYS_SETREUID as c_long;
pub const SYS_setregid: c_long = abi::SYS_SETREGID as c_long;
pub const SYS_setresuid: c_long = abi::SYS_SETRESUID as c_long;
pub const SYS_setresgid: c_long = abi::SYS_SETRESGID as c_long;
pub const SYS_getresuid: c_long = abi::SYS_GETRESUID as c_long;
pub const SYS_getresgid: c_long = abi::SYS_GETRESGID as c_long;
pub const SYS_lchown: c_long = abi::SYS_LCHOWN as c_long;
pub const SYS_faccessat: c_long = abi::SYS_FACCESSAT as c_long;
pub const SYS_fchmodat: c_long = abi::SYS_FCHMODAT as c_long;
pub const SYS_fchownat: c_long = abi::SYS_FCHOWNAT as c_long;

// Tripwires: libc's aliases must track abi/syscall_numbers.rs exactly.
// Written as zero-sized array checks instead of assert! because this crate
// compiles with #![no_core] under rustc-dep-of-std, where the assert! macro
// does not exist; a false condition makes the usize subtraction underflow
// and fails const evaluation.
const _: [(); 0] = [(); (SYS_read == 3) as usize - 1];
const _: [(); 0] = [(); (SYS_write == 4) as usize - 1];
const _: [(); 0] = [(); (SYS_open == 5) as usize - 1];
const _: [(); 0] = [(); (SYS_close == 6) as usize - 1];
const _: [(); 0] = [(); (SYS_chown == 16) as usize - 1];
const _: [(); 0] = [(); (SYS_openat == 499) as usize - 1];
const _: [(); 0] = [(); (SYS_fstatat == 493) as usize - 1];
const _: [(); 0] = [(); (SYS_utimensat == 547) as usize - 1];
const _: [(); 0] = [(); (SYS_futimens == 546) as usize - 1];
const _: [(); 0] = [(); (SYS_lseek == abi::SYS_LSEEK as c_long) as usize - 1];
const _: [(); 0] = [(); (SYS_sysconf == abi::SYS_SYSCONF as c_long) as usize - 1];
const _: [(); 0] = [(); (SYS_geteuid == 871) as usize - 1];
const _: [(); 0] = [(); (SYS_getegid == 872) as usize - 1];
const _: [(); 0] = [(); (SYS_getgroups == 873) as usize - 1];
const _: [(); 0] = [(); (SYS_setgroups == 874) as usize - 1];
const _: [(); 0] = [(); (SYS_seteuid == 875) as usize - 1];
const _: [(); 0] = [(); (SYS_setegid == 876) as usize - 1];
const _: [(); 0] = [(); (SYS_setreuid == 877) as usize - 1];
const _: [(); 0] = [(); (SYS_setregid == 878) as usize - 1];
const _: [(); 0] = [(); (SYS_setresuid == 879) as usize - 1];
const _: [(); 0] = [(); (SYS_setresgid == 880) as usize - 1];
const _: [(); 0] = [(); (SYS_getresuid == 881) as usize - 1];
const _: [(); 0] = [(); (SYS_getresgid == 882) as usize - 1];
const _: [(); 0] = [(); (SYS_lchown == 722) as usize - 1];
const _: [(); 0] = [(); (SYS_faccessat == 723) as usize - 1];
const _: [(); 0] = [(); (SYS_fchmodat == 724) as usize - 1];
const _: [(); 0] = [(); (SYS_fchownat == 725) as usize - 1];


// -- utmpx（shadow-utils 会话记账；本系统无数据库，no-op 后端）--
pub const USER_PROCESS: c_short = 7;
pub const DEAD_PROCESS: c_short = 8;

#[repr(C)]
pub struct utmpx {
    pub ut_type: c_short,
    pub ut_pid: pid_t,
    pub ut_line: [c_char; 32],
    pub ut_id: [c_char; 4],
    pub ut_user: [c_char; 32],
    pub ut_host: [c_char; 256],
    pub ut_exit: utmpx_exit,
    pub ut_session: c_long,
    pub ut_tv: utmpx_timeval,
    pub ut_addr_v6: [c_uint; 4],
    pub __glibc_reserved: [c_char; 20],
}
impl_copy_clone!(utmpx);

#[repr(C)]
pub struct utmpx_exit {
    pub e_termination: c_short,
    pub e_exit: c_short,
}
impl_copy_clone!(utmpx_exit);

// glibc x86_64 的 ut_tv 是 32 位字段兼容布局（shadow 按目标取舍后强转）。
#[repr(C)]
pub struct utmpx_timeval {
    pub tv_sec: c_int,
    pub tv_usec: c_int,
}
impl_copy_clone!(utmpx_timeval);

// -- syslog 优先级/设施（sudo-rs log 面使用；值为标准 syslog 编号）--
pub const LOG_AUTH: c_int = 4;
pub const LOG_ERR: c_int = 3;
pub const LOG_WARNING: c_int = 4;
pub const LOG_INFO: c_int = 6;
pub const LOG_DEBUG: c_int = 7;

pub const POLLRDHUP: c_short = 0x2000;
pub const CLOCK_BOOTTIME: c_int = 7;
pub const CLOSE_RANGE_CLOEXEC: c_uint = 4;

// -- auxv 类型（getauxval；AT_EXECFN 由内核 sys_exec 压入初始栈）--
pub const AT_EXECFN: c_ulong = 31;

// -- 网络编号常量（rustix net 后端编译所需；IANA/Linux x86_64 既定编号，
//    纯编译面。本系统内核 socket 层为 ENOSYS——Forma 的网络栈将按自己的
//    架构设计，不走 Linux 逻辑，届时以 forma 原生 ABI 重新表达）--
pub const MSG_OOB: c_int = 1;
pub const MSG_DONTROUTE: c_int = 4;
pub const MSG_DONTWAIT: c_int = 0x40;
pub const MSG_WAITALL: c_int = 0x100;
pub const MSG_CONFIRM: c_int = 0x800;
pub const MSG_ERRQUEUE: c_int = 0x2000;
pub const MSG_MORE: c_int = 8;

pub const SO_TYPE: c_int = 3;
pub const SO_SNDBUF: c_int = 7;
pub const SO_RCVBUF: c_int = 8;
pub const SO_OOBINLINE: c_int = 10;
pub const SO_REUSEPORT: c_int = 15;
pub const SO_ACCEPTCONN: c_int = 30;
pub const SO_DOMAIN: c_int = 39;

pub const SOCK_RAW: c_int = 3;
pub const SOCK_RDM: c_int = 4;
pub const SOCK_NONBLOCK: c_int = 0o4000;

pub const TCP_KEEPIDLE: c_int = 4;
pub const TCP_KEEPINTVL: c_int = 5;
pub const TCP_KEEPCNT: c_int = 9;

pub const IP_MULTICAST_IF: c_int = 32;
pub const IPV6_UNICAST_HOPS: c_int = 16;
pub const IPV6_MULTICAST_IF: c_int = 17;
pub const IPV6_MULTICAST_HOPS: c_int = 18;
pub const IPV6_TCLASS: c_int = 67;

pub const AF_AX25: c_int = 3;
pub const AF_DECnet: c_int = 12;
pub const AF_APPLETALK: c_int = 5;
pub const AF_IPX: c_int = 6;
pub const AF_NETROM: c_int = 6;
pub const AF_BRIDGE: c_int = 7;
pub const AF_ATMPVC: c_int = 8;
pub const AF_X25: c_int = 9;
pub const AF_ROSE: c_int = 11;
pub const AF_NETBEUI: c_int = 13;
pub const AF_SECURITY: c_int = 14;
pub const AF_KEY: c_int = 15;
pub const AF_NETLINK: c_int = 16;
pub const AF_PACKET: c_int = 17;
pub const AF_ASH: c_int = 18;
pub const AF_ECONET: c_int = 19;
pub const AF_ATMSVC: c_int = 20;
pub const AF_RDS: c_int = 21;
pub const AF_SNA: c_int = 22;
pub const AF_IRDA: c_int = 23;
pub const AF_PPPOX: c_int = 24;
pub const AF_WANPIPE: c_int = 25;
pub const AF_LLC: c_int = 26;
pub const AF_CAN: c_int = 29;
pub const AF_TIPC: c_int = 30;
pub const AF_BLUETOOTH: c_int = 31;
pub const AF_IUCV: c_int = 32;
pub const AF_RXRPC: c_int = 33;
pub const AF_ISDN: c_int = 34;
pub const AF_PHONET: c_int = 35;
pub const AF_IEEE802154: c_int = 36;

pub const IPPROTO_ICMP: c_int = 1;
pub const IPPROTO_IGMP: c_int = 2;
pub const IPPROTO_IPIP: c_int = 4;
pub const IPPROTO_EGP: c_int = 8;
pub const IPPROTO_PUP: c_int = 12;
pub const IPPROTO_IDP: c_int = 22;
pub const IPPROTO_TP: c_int = 29;
pub const IPPROTO_MTP: c_int = 29;
pub const IPPROTO_DCCP: c_int = 33;
pub const IPPROTO_ROUTING: c_int = 43;
pub const IPPROTO_FRAGMENT: c_int = 44;
pub const IPPROTO_RSVP: c_int = 46;
pub const IPPROTO_GRE: c_int = 47;
pub const IPPROTO_ESP: c_int = 50;
pub const IPPROTO_AH: c_int = 51;
pub const IPPROTO_ICMPV6: c_int = 58;
pub const IPPROTO_BEETPH: c_int = 94;
pub const IPPROTO_ENCAP: c_int = 98;
pub const IPPROTO_PIM: c_int = 103;
pub const IPPROTO_COMP: c_int = 108;
pub const IPPROTO_SCTP: c_int = 132;
pub const IPPROTO_MH: c_int = 135;
pub const IPPROTO_UDPLITE: c_int = 136;
pub const IPPROTO_MPLS: c_int = 137;
pub const IPPROTO_RAW: c_int = 255;
pub const IPPROTO_MPTCP: c_int = 262;

// -- fcntl(2) file locks --
pub const F_RDLCK: c_int = 0;
pub const F_WRLCK: c_int = 1;
pub const F_UNLCK: c_int = 2;
pub const F_SETLK: c_int = 6;
pub const F_SETLKW: c_int = 7;
pub const F_GETLK: c_int = 5;

// -- waitpid(2) options --
pub const WUNTRACED: c_int = 2;
pub const WNOWAIT: c_int = 0x01000000;
pub const WCONTINUED: c_int = 8;
pub const WSTOPPED: c_int = 2;

// -- struct flock --
#[repr(C)]
pub struct flock {
    pub l_start: off_t,
    pub l_len: off_t,
    pub l_pid: pid_t,
    pub l_type: c_short,
    pub l_whence: c_short,
}
impl_copy_clone!(flock);

// -- statfs / statvfs --
#[repr(C)]
pub struct statfs {
    pub f_type: c_ulong,
    pub f_bsize: c_ulong,
    pub f_blocks: fsblkcnt_t,
    pub f_bfree: fsblkcnt_t,
    pub f_bavail: fsblkcnt_t,
    pub f_files: fsfilcnt_t,
    pub f_ffree: fsfilcnt_t,
    pub f_fsid: fsid_t,
    pub f_namelen: c_ulong,
    pub f_frsize: c_ulong,
    pub f_flags: c_ulong,
    pub f_spare: [c_ulong; 4],
}
impl_copy_clone!(statfs);

#[repr(C)]
pub struct statvfs {
    pub f_bsize: c_ulong,
    pub f_frsize: c_ulong,
    pub f_blocks: fsblkcnt_t,
    pub f_bfree: fsblkcnt_t,
    pub f_bavail: fsblkcnt_t,
    pub f_files: fsfilcnt_t,
    pub f_ffree: fsfilcnt_t,
    pub f_fsid: c_ulong,
    pub f_namemax: c_ulong,
    pub f_fstr: c_uint,
    pub f_flag: c_ulong,
    pub f_rchar: c_ulong,
    pub f_wchar: c_ulong,
    pub f_fiovr: c_ulong,
    pub f_favail: c_ulong,
    pub f_funused: c_ulong,
    pub f_funused2: c_ulong,
}
impl_copy_clone!(statvfs);

pub type fsblkcnt_t = c_ulonglong;
pub type fsfilcnt_t = c_ulonglong;

// -- more at/ open flags --
pub const AT_EACCESS: c_int = 0x200;
pub const AT_SYMLINK_FOLLOW: c_int = 0x400;
pub const O_DSYNC: c_int = 0o10000; // glibc x86_64 ABI; keep in sync with libsystem/src/posix.rs
pub const O_NOCTTY: c_int = 0x200;
pub const O_ASYNC: c_int = 0x20000;
pub const POSIX_FADV_NORMAL: c_int = 0;
pub const POSIX_FADV_RANDOM: c_int = 1;
pub const POSIX_FADV_SEQUENTIAL: c_int = 2;
pub const POSIX_FADV_WILLNEED: c_int = 3;
pub const POSIX_FADV_DONTNEED: c_int = 4;
pub const POSIX_FADV_NOREUSE: c_int = 5;

// -- fallocate flags --
pub const FALLOC_FL_KEEP_SIZE: c_int = 1;
pub const FALLOC_FL_PUNCH_HOLE: c_int = 2;
pub const FALLOC_FL_COLLAPSE_RANGE: c_int = 8;
pub const FALLOC_FL_ZERO_RANGE: c_int = 16;
pub const FALLOC_FL_INSERT_RANGE: c_int = 32;
pub const FALLOC_FL_UNSHARE_RANGE: c_int = 64;
pub const FALLOC_FL_NO_HIDE_STALE: c_int = 4;

// -- mount flags (statvfs) --
pub const ST_NOSUID: c_ulong = 2;
pub const ST_RDONLY: c_ulong = 1;

// -- additional errno --
pub const EADV: c_int = 68;
pub const EAFNOSUPPORT: c_int = 97;
pub const EALREADY: c_int = 120;
pub const EBADE: c_int = 52;
pub const EBADFD: c_int = 77;
pub const EBADMSG: c_int = 74;
pub const EBADR: c_int = 53;
pub const EBADRQC: c_int = 56;
pub const EBADSLT: c_int = 57;
pub const EBFONT: c_int = 59;
pub const ECHRNG: c_int = 44;
pub const ECOMM: c_int = 70;
pub const EDEADLOCK: c_int = 35;
pub const EDESTADDRREQ: c_int = 89;
pub const EDOTDOT: c_int = 73;
pub const ECHILD: c_int = 10;
pub const ENOSTR: c_int = 60;
pub const ENODATA: c_int = 61;
pub const ETIME: c_int = 62;
pub const ENOSR: c_int = 63;
pub const ENONET: c_int = 64;
pub const ENOPKG: c_int = 65;
pub const EREMOTE: c_int = 66;
pub const ENOLINK: c_int = 67;
pub const EMULTIHOP: c_int = 72;
pub const EBADMSG2: c_int = 74;
pub const EOVERFLOW: c_int = 75;
pub const ENOTUNIQ: c_int = 76;
pub const EBADFD2: c_int = 77;
pub const EREMCHG: c_int = 78;
pub const ELIBACC: c_int = 79;
pub const ELIBBAD: c_int = 80;
pub const ELIBSCN: c_int = 81;
pub const ELIBMAX: c_int = 82;
pub const ELIBEXEC: c_int = 83;
pub const ENOSYS2: c_int = 38;
pub const ESTRPIPE: c_int = 86;
pub const EUCLEAN: c_int = 87;
pub const ENOTNAM: c_int = 114;
pub const ENAVAIL: c_int = 119;
pub const EISNAM: c_int = 120;
pub const EREMOTEIO: c_int = 121;
pub const EMEDIUMTYPE: c_int = 124;
pub const EOWNERDEAD: c_int = 130;
pub const ENOTRECOVERABLE: c_int = 131;
pub const ESTRPIPE2: c_int = 86;
pub const EPROTOTYPE: c_int = 91;
pub const EPROTONOSUPPORT: c_int = 93;
pub const ESOCKTNOSUPPORT: c_int = 94;
pub const EOPNOTSUPP2: c_int = 95;
pub const EPFNOSUPPORT: c_int = 96;
pub const ESHUTDOWN: c_int = 108;
pub const ETOOMANYREFS: c_int = 109;
pub const EUSERS: c_int = 87;
pub const ELOOP2: c_int = 40;
pub const ENAMETOOLONG2: c_int = 36;
pub const EHOSTDOWN: c_int = 112;
pub const EIDRM: c_int = 43;
pub const ENOMSG: c_int = 42;
pub const EDEADLK2: c_int = 35;
pub const ENFILE2: c_int = 23;
pub const EMLINK2: c_int = 31;
pub const EPIPE2: c_int = 32;
pub const ERANGE2: c_int = 34;
pub const EDEADLOCK2: c_int = 45;
pub const ENOLCK: c_int = 37;
pub const ENOSYS3: c_int = 38;
pub const EILSEQ: c_int = 84;
pub const ENOANO: c_int = 55;
pub const EBADRPC: c_int = 71;
pub const ERPCMISMATCH: c_int = 72;
pub const EPROGUNAVAIL: c_int = 83;
pub const EPROGMISMATCH: c_int = 84;
pub const EPROCUNAVAIL: c_int = 85;
pub const EKEYEXPIRED: c_int = 127;
pub const EKEYREVOKED: c_int = 128;
pub const EKEYREJECTED: c_int = 129;
pub const EDQUOT2: c_int = 122;

// -- full errno set (x86_64 Linux values, upstream target reference) --
pub const ECANCELED: c_int = 125;
pub const EDOM: c_int = 33;
pub const EHWPOISON: c_int = 133;
pub const EL2HLT: c_int = 51;
pub const EL2NSYNC: c_int = 45;
pub const EL3HLT: c_int = 46;
pub const EL3RST: c_int = 47;
pub const ELNRNG: c_int = 48;
pub const ENETRESET: c_int = 102;
pub const ENOBUFS: c_int = 105;
pub const ENOCSI: c_int = 50;
pub const ENODEV: c_int = 19;
pub const ENOEXEC: c_int = 8;
pub const ENOKEY: c_int = 126;
pub const ENOMEDIUM: c_int = 123;
pub const ENOPROTOOPT: c_int = 92;
pub const ENOTBLK: c_int = 15;
pub const ENOTSOCK: c_int = 88;
pub const EPROTO: c_int = 71;
pub const EPROBEDEAD: c_int = 120;
pub const ERESTARTSYS: c_int = 512;
pub const EXFULL: c_int = 54;
pub const ENOPKG2: c_int = 65;
pub const EBADRQC2: c_int = 56;
pub const EBADSLT2: c_int = 57;
pub const ENOTNAM2: c_int = 114;
pub const ENAVAIL2: c_int = 119;
pub const EISNAM2: c_int = 120;
pub const EREMOTEIO2: c_int = 121;
pub const EDQUOT3: c_int = 122;
pub const ENOMEDIUM2: c_int = 123;
pub const EMEDIUMTYPE2: c_int = 124;
pub const ECANCELED2: c_int = 125;
pub const ENOKEY2: c_int = 126;
pub const EKEYEXPIRED2: c_int = 127;
pub const EKEYREVOKED2: c_int = 128;
pub const EKEYREJECTED2: c_int = 129;
pub const EOWNERDEAD2: c_int = 130;
pub const ENOTRECOVERABLE2: c_int = 131;
pub const ERFKILL: c_int = 132;
pub const EHWPOISON2: c_int = 133;
pub const EDEADLOCK3: c_int = 45;
pub const EBADE2: c_int = 52;
pub const EBADR2: c_int = 53;
pub const EXFULL2: c_int = 54;
pub const ENOANO2: c_int = 55;
pub const EBADRQC3: c_int = 56;
pub const EBADSLT3: c_int = 57;
pub const EBFONT2: c_int = 59;
pub const ENOSTR2: c_int = 60;
pub const ENODATA2: c_int = 61;
pub const ETIME2: c_int = 62;
pub const ENOSR2: c_int = 63;
pub const ENONET2: c_int = 64;
pub const ENOPKG3: c_int = 65;
pub const EREMOTE2: c_int = 66;
pub const ENOLINK2: c_int = 67;
pub const EADV2: c_int = 68;
pub const ESRMNT: c_int = 69;
pub const ECOMM2: c_int = 70;
pub const EBADMSG3: c_int = 74;
pub const EOVERFLOW2: c_int = 75;
pub const ENOTUNIQ2: c_int = 76;
pub const EBADFD3: c_int = 77;
pub const EREMCHG2: c_int = 78;
pub const ELIBACC2: c_int = 79;
pub const ELIBBAD2: c_int = 80;
pub const ELIBSCN2: c_int = 81;
pub const ELIBMAX2: c_int = 82;
pub const ELIBEXEC2: c_int = 83;
pub const EILSEQ2: c_int = 84;
pub const ESTRPIPE3: c_int = 86;
pub const EUSERS2: c_int = 87;
pub const ENOTSOCK2: c_int = 88;
pub const EDESTADDRREQ2: c_int = 89;
pub const EMSGSIZE: c_int = 90;
pub const EPROTOTYPE2: c_int = 91;
pub const ENOPROTOOPT2: c_int = 92;
pub const EPROTONOSUPPORT2: c_int = 93;
pub const ESOCKTNOSUPPORT2: c_int = 94;
pub const EOPNOTSUPP3: c_int = 95;
pub const EPFNOSUPPORT2: c_int = 96;
pub const EAFNOSUPPORT2: c_int = 97;
pub const EADDRINUSE2: c_int = 98;
pub const EADDRNOTAVAIL2: c_int = 99;
pub const ENETDOWN2: c_int = 100;
pub const ENETUNREACH2: c_int = 101;
pub const ENETRESET2: c_int = 102;
pub const ECONNABORTED2: c_int = 103;
pub const ECONNRESET2: c_int = 104;
pub const ENOBUFS2: c_int = 105;
pub const EISCONN2: c_int = 106;
pub const ENOTCONN2: c_int = 107;
pub const ESHUTDOWN2: c_int = 108;
pub const ETOOMANYREFS2: c_int = 109;
pub const ETIMEDOUT2: c_int = 110;
pub const ECONNREFUSED2: c_int = 111;
pub const EHOSTDOWN2: c_int = 112;
pub const EHOSTUNREACH2: c_int = 113;
pub const EALREADY2: c_int = 120;
pub const EINPROGRESS2: c_int = 115;
pub const ESTALE2: c_int = 116;
pub const EUCLEAN2: c_int = 117;
pub const ENOTNAM3: c_int = 118;
pub const ENAVAIL3: c_int = 119;
pub const EISNAM3: c_int = 120;
pub const EREMOTEIO3: c_int = 121;
pub const EDQUOT4: c_int = 122;
pub const ENOMEDIUM3: c_int = 123;
pub const EMEDIUMTYPE3: c_int = 124;
pub const ECANCELED3: c_int = 125;
pub const ENOKEY3: c_int = 126;
pub const EKEYEXPIRED3: c_int = 127;
pub const EKEYREVOKED3: c_int = 128;
pub const EKEYREJECTED3: c_int = 129;
pub const EOWNERDEAD3: c_int = 130;
pub const ENOTRECOVERABLE3: c_int = 131;
pub const ERFKILL2: c_int = 132;
pub const EHWPOISON3: c_int = 133;

// -- more errno --
pub const ERESTART: c_int = 512;
pub const EUNATCH: c_int = 49;

// -- open flags --
pub const O_DIRECT: c_int = 0x4000;

// -- priority --
pub const PRIO_PROCESS: c_int = 0;
pub const PRIO_PGRP: c_int = 1;
pub const PRIO_USER: c_int = 2;

// -- wait4 who --
pub const P_ALL: c_uint = 0;
pub const P_PID: c_uint = 1;
pub const P_PGID: c_uint = 2;

// -- termios constants (x86_64 Linux values) --
pub const IGNBRK: tcflag_t = 0o000001;
pub const BRKINT: tcflag_t = 0o000002;
pub const IGNPAR: tcflag_t = 0o000004;
pub const PARMRK: tcflag_t = 0o000010;
pub const INPCK: tcflag_t = 0o000020;
pub const ISTRIP: tcflag_t = 0o000040;
pub const IGNCR: tcflag_t = 0o000200;
pub const IXON: tcflag_t = 0o002000;
pub const IXOFF: tcflag_t = 0o010000;
pub const IXANY: tcflag_t = 0o000400;
pub const IMAXBEL: tcflag_t = 0o020000;
pub const IUTF8: tcflag_t = 0o040000;
pub const ECHOE: tcflag_t = 0o000020;
pub const ECHOK: tcflag_t = 0o000040;
pub const ECHOCTL: tcflag_t = 0o001000;
pub const ECHOPRT: tcflag_t = 0o000400;
pub const ECHOKE: tcflag_t = 0o0010000;
pub const FLUSHO: tcflag_t = 0o0100000;
pub const PENDIN: tcflag_t = 0o1000000;
pub const TOSTOP: tcflag_t = 0o0004000;
pub const OLCUC: tcflag_t = 0o000002;
pub const OCRNL: tcflag_t = 0o000010;
pub const CREAD: tcflag_t = 0o0002000;
pub const CSTOPB: tcflag_t = 0o0001000;
pub const PARENB: tcflag_t = 0o0000400;
pub const PARODD: tcflag_t = 0o0001000;
pub const CSIZE: tcflag_t = 0o0000060;
pub const CS5: tcflag_t = 0;
pub const CS6: tcflag_t = 0o000020;
pub const CS7: tcflag_t = 0o000040;
pub const CS8: tcflag_t = 0o000060;
pub const B0: speed_t = 0;
pub const B50: speed_t = 50;
pub const B9600: speed_t = 9600;
pub const B38400: speed_t = 38400;
pub const VINTR: c_int = 0;
pub const VQUIT: c_int = 1;
pub const VERASE: usize = 2;
pub const VKILL: usize = 3;
pub const VEOF: usize = 4;
pub const VEOL: c_int = 11;
pub const VSWTCH: c_int = 7;
pub const VSTART: c_int = 8;
pub const VSTOP: c_int = 9;
pub const VREPRINT: c_int = 12;
pub const VDISCARD: c_int = 13;
pub const VWERASE: c_int = 14;
pub const VLNEXT: c_int = 15;
pub const VEOL2: c_int = 16;
pub const TIOCSCTTY: c_ulong = 0x540E;
pub const TIOCEXCL: c_ulong = 0x540C;
pub const TIOCNXCL: c_ulong = 0x540D;
pub const TIOCSWINSZ: c_ulong = 0x5414;

// -- termios output flags --
pub const ONOCR: tcflag_t = 0o000020;
pub const ONLRET: tcflag_t = 0o000040;
pub const OFILL: tcflag_t = 0o000100;
pub const OFDEL: tcflag_t = 0o000200;
pub const NLDLY: tcflag_t = 0o000400;
pub const NL0: tcflag_t = 0;
pub const NL1: tcflag_t = 0o000400;
pub const CRDLY: tcflag_t = 0o003000;
pub const CR0: tcflag_t = 0;
pub const CR1: tcflag_t = 0o001000;
pub const CR2: tcflag_t = 0o002000;
pub const CR3: tcflag_t = 0o003000;
pub const TABDLY: tcflag_t = 0o014000;
pub const TAB0: tcflag_t = 0;
pub const TAB1: tcflag_t = 0o004000;
pub const TAB2: tcflag_t = 0o010000;
pub const TAB3: tcflag_t = 0o014000;
pub const XTABS: tcflag_t = 0o014000;
pub const BSDLY: tcflag_t = 0o020000;
pub const BS0: tcflag_t = 0;
pub const BS1: tcflag_t = 0o020000;
pub const VTDLY: tcflag_t = 0o040000;
pub const VT0: tcflag_t = 0;
pub const VT1: tcflag_t = 0o040000;
pub const FFDLY: tcflag_t = 0o100000;
pub const FF0: tcflag_t = 0;
pub const FF1: tcflag_t = 0o100000;

// -- more termios --
pub const HUPCL: tcflag_t = 0o0020000;
pub const CLOCAL: tcflag_t = 0o0040000;
pub const CRTSCTS: tcflag_t = 0o20000000;
pub const CMSPAR: tcflag_t = 0o10000000;
pub const EXTPROC: tcflag_t = 0o20000;
pub const ECHONL: tcflag_t = 0o0000100;
pub const NOFLSH: tcflag_t = 0o0002000;
pub const IEXTEN: tcflag_t = 0o0000400;
pub const B75: speed_t = 75;
pub const B110: speed_t = 110;
pub const B134: speed_t = 134;
pub const B150: speed_t = 150;
pub const B200: speed_t = 200;
pub const B300: speed_t = 300;
pub const B600: speed_t = 600;
pub const B1200: speed_t = 1200;
pub const B1800: speed_t = 1800;
pub const B2400: speed_t = 2400;
pub const B4800: speed_t = 4800;
pub const B19200: speed_t = 19200;
pub const B57600: speed_t = 57600;
pub const B115200: speed_t = 115200;
pub const B230400: speed_t = 230400;

// -- high baud rates --
pub const B460800: speed_t = 460800;
pub const B500000: speed_t = 500000;
pub const B576000: speed_t = 576000;
pub const B921600: speed_t = 921600;
pub const B1000000: speed_t = 1000000;
pub const B1152000: speed_t = 1152000;
pub const B1500000: speed_t = 1500000;
pub const B2000000: speed_t = 2000000;
pub const B2500000: speed_t = 2500000;
pub const B3000000: speed_t = 3000000;
pub const B3500000: speed_t = 3500000;
pub const B4000000: speed_t = 4000000;

// -- termios actions & clock --
pub const VSWTC: c_int = 7;
pub const TCSADRAIN: c_int = 1;
pub const TCSAFLUSH: c_int = 2;
pub const TCOOFF: c_int = 0;
pub const TCOON: c_int = 1;
pub const TCIOFF: c_int = 2;
pub const TCION: c_int = 3;
pub const TCIFLUSH: c_int = 0;
pub const TCOFLUSH: c_int = 1;
pub const TCIOFLUSH: c_int = 2;
pub const CLOCK_PROCESS_CPUTIME_ID: clockid_t = 2;
pub const CLOCK_THREAD_CPUTIME_ID: clockid_t = 3;
pub const O_TMPFILE: c_int = 0o20000000 | 0o000020000 | 0o00200000;

// -- bsd-compat constants (needed by rustix bsd cfg path) --
pub const O_FSYNC: c_int = 0x10100000;
pub const EAUTH: c_int = 98;
pub const EFTYPE: c_int = 79;
pub const ENEEDAUTH: c_int = 112;
pub const ENOATTR: c_int = 99;
pub const EPROCLIM: c_int = 67;
pub const VDSUSP: c_int = 10;
pub const VSTATUS: c_int = 11;
pub const VSUSP: c_int = 10;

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
pub const MAP_ANONYMOUS: c_int = 0x20;
pub const MAP_FIXED: c_int = 0o100000;
pub const MAP_FAILED: *mut c_void = !0isize as _;

// -- madvise(2) advice --
// Linux 数值；Forma 无换页，内核把 advice 当提示（见 libsystem 的 madvise）。

pub const MADV_NORMAL: c_int = 0;
pub const MADV_RANDOM: c_int = 1;
pub const MADV_SEQUENTIAL: c_int = 2;
pub const MADV_WILLNEED: c_int = 3;
pub const MADV_DONTNEED: c_int = 4;
pub const MADV_FREE: c_int = 8;
pub const MADV_REMOVE: c_int = 9;
pub const MADV_DONTFORK: c_int = 10;
pub const MADV_DOFORK: c_int = 11;
pub const MADV_MERGEABLE: c_int = 12;
pub const MADV_UNMERGEABLE: c_int = 13;
pub const MADV_HUGEPAGE: c_int = 14;
pub const MADV_NOHUGEPAGE: c_int = 15;
pub const MADV_DONTDUMP: c_int = 16;
pub const MADV_DODUMP: c_int = 17;
pub const MADV_WIPEONFORK: c_int = 18;
pub const MADV_KEEPONFORK: c_int = 19;
pub const MADV_COLD: c_int = 20;
pub const MADV_PAGEOUT: c_int = 21;

// -- msync(2) flags --

pub const MS_ASYNC: c_int = 1;
pub const MS_INVALIDATE: c_int = 2;
pub const MS_SYNC: c_int = 4;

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

pub const SIGEMT: c_int = 77;
pub const SIGINFO: c_int = 30;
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
pub const SOCK_DGRAM: c_int = 2;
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
pub const RLIMIT_CORE: c_uint = 4;
pub const RLIMIT_RSS: c_uint = 5;
pub const RLIMIT_MEMLOCK: c_uint = 8;
pub const RLIMIT_AS: c_uint = 9;

// mlockall 标志（POSIX）。
pub const MCL_CURRENT: c_int = 1;

// POSIX 调度策略（3 = Forma 扩展 DEADLINE，4 = POSIX SPORADIC）。
pub const SCHED_OTHER: c_int = 0;
pub const SCHED_FIFO: c_int = 1;
pub const SCHED_RR: c_int = 2;
pub const SCHED_DEADLINE: c_int = 3;
pub const SCHED_SPORADIC: c_int = 4;
pub const MCL_FUTURE: c_int = 2;
pub const RLIMIT_LOCKS: c_uint = 10;
pub const RLIMIT_SIGPENDING: c_uint = 11;
pub const RLIMIT_MSGQUEUE: c_uint = 12;
pub const RLIMIT_NICE: c_uint = 13;
pub const RLIMIT_RTPRIO: c_uint = 14;
pub const RLIMIT_RTTIME: c_uint = 15;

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
pub const EFAULT: c_int = 14;
pub const EOPNOTSUPP: c_int = 95;
pub const ENOTSUP: c_int = 95;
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
pub const PATH_MAX: c_int = 512; // 与内核 vfs::MAX_PATH 一致（不再宣称 4096）

// -- Type definitions --

pub type sighandler_t = usize;
pub type sig_t = usize;

#[repr(C)]
pub struct timeval {
    pub tv_sec: time_t,
    pub tv_usec: suseconds_t,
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
    __val: [c_ulonglong; 4],
}
impl_copy_clone!(sigset_t);

#[repr(C)]
pub union sigval {
    pub sival_int: c_int,
    pub sival_ptr: *mut c_void,
}
impl_copy_clone!(sigval);

impl core::fmt::Debug for sigval {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("sigval(..)")
    }
}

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
    pub unsafe fn si_addr(&self) -> *mut c_void {
        #[repr(C)]
        struct siginfo_sigfault {
            _si_signo: c_int,
            _si_errno: c_int,
            _si_code: c_int,
            si_addr: *mut c_void,
        }
        (*(self as *const siginfo_t).cast::<siginfo_sigfault>()).si_addr
    }
}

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

// ---------------------------------------------------------------------------
// POSIX AIO（异步 I/O 控制块）。布局由本 ABI 定义并在 libsystem 中实现；
// 尾部三个字段是内核无关于的实现内核态（状态/错误/结果），由库独占。
// ---------------------------------------------------------------------------
#[repr(C)]
pub struct aiocb {
    pub aio_fildes: c_int,
    pub aio_lio_opcode: c_int,
    pub aio_reqprio: c_int,
    pub __pad0: c_int,
    pub aio_buf: *mut c_void,
    pub aio_nbytes: size_t,
    pub aio_offset: off_t,
    pub aio_sigevent: sigevent,
    /// 0 = 进行中，1 = 完成，2 = 已回收（内部字段）
    pub __state: c_int,
    pub __error: c_int,
    pub __pad1: c_int,
    pub __result: ssize_t,
}
impl_copy_clone!(aiocb);

pub const AIO_CANCELED: c_int = 0;
pub const AIO_NOTCANCELED: c_int = 1;
pub const AIO_ALLDONE: c_int = 2;

// POSIX 消息队列类型（stack_t 已在 posix_std_ext 定义，勿重复）。
pub type mqd_t = c_int;

#[repr(C)]
pub struct mq_attr {
    pub mq_flags: c_long,
    pub mq_maxmsg: c_long,
    pub mq_msgsize: c_long,
    pub mq_curmsgs: c_long,
    __pad: [c_long; 4],
}
impl_copy_clone!(mq_attr);

pub const LIO_READ: c_int = 0;
pub const LIO_WRITE: c_int = 1;
pub const LIO_NOP: c_int = 2;

extern "C" {
    pub fn aio_read(cb: *mut aiocb) -> c_int;
    pub fn aio_write(cb: *mut aiocb) -> c_int;
    pub fn aio_error(cb: *const aiocb) -> c_int;
    pub fn aio_return(cb: *mut aiocb) -> ssize_t;
    pub fn aio_suspend(list: *const *const aiocb, nent: c_int, timeout: *const timespec) -> c_int;
    pub fn aio_cancel(fd: c_int, cb: *mut aiocb) -> c_int;
    pub fn aio_fsync(op: c_int, cb: *mut aiocb) -> c_int;
}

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
// 10-field BSD-style layout (glibc-compatible first 7 fields + class/change/
// expire tail, consumed by vendored nix); must stay in sync with
// userspace/libsystem/src/api.rs, whose getpwuid_r fills this struct.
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

extern "C" {
    /// 形式 syscall：按 Linux ABI 调用号转发到 libsystem.so 间接调用。
    /// 即 POSIX libc::syscall(num, ...) 的弱定义。
    pub fn syscall(num: c_long, ...) -> c_long;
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


// -- manual extra_traits impls (no_core) --
macro_rules! impl_debug_eq_hash {
    ($t:ty) => {
        impl core::fmt::Debug for $t {
            fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                f.write_str("(..)")
            }
        }
        impl core::cmp::PartialEq for $t {
            fn eq(&self, other: &Self) -> bool {
                core::ptr::eq(self, other) || unsafe {
                    let a = self as *const _ as *const u8;
                    let b = other as *const _ as *const u8;
                    let n = core::mem::size_of::<$t>();
                    core::slice::from_raw_parts(a, n) == core::slice::from_raw_parts(b, n)
                }
            }
        }
        impl core::cmp::Eq for $t {}
        impl core::hash::Hash for $t {
            fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
                unsafe {
                    let p = self as *const _ as *const u8;
                    let n = core::mem::size_of::<$t>();
                    core::hash::Hash::hash(&core::slice::from_raw_parts(p, n), state)
                }
            }
        }
    };
}
impl_debug_eq_hash!(timeval);
impl_debug_eq_hash!(timespec);
impl_debug_eq_hash!(utsname);
impl_debug_eq_hash!(statvfs);
impl_debug_eq_hash!(pollfd);
impl_debug_eq_hash!(flock);
impl_debug_eq_hash!(passwd);
impl_debug_eq_hash!(fd_set);
impl_debug_eq_hash!(sigaction);

// sigevent contains a union; implement manually
impl core::fmt::Debug for sigevent {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("sigevent(..)")
    }
}
impl core::cmp::PartialEq for sigevent {
    fn eq(&self, other: &Self) -> bool {
        unsafe {
            let a = self as *const _ as *const u8;
            let b = other as *const _ as *const u8;
            let n = core::mem::size_of::<sigevent>();
            core::slice::from_raw_parts(a, n) == core::slice::from_raw_parts(b, n)
        }
    }
}
impl core::cmp::Eq for sigevent {}
impl core::hash::Hash for sigevent {
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        unsafe {
            let p = self as *const _ as *const u8;
            let n = core::mem::size_of::<sigevent>();
            core::hash::Hash::hash(&core::slice::from_raw_parts(p, n), state)
        }
    }
}

pub const O_EXLOCK: c_int = 0x00200000;
pub const O_SHLOCK: c_int = 0x00100000;
pub const O_NDELAY: c_int = 0x0004;
pub const POLLPRI: c_short = 0x0002; // kernel poll ABI bit 2; keep in sync with libsystem/src/posix.rs
pub const POLLRDBAND: c_short = 0x0080;
pub const POLLWRBAND: c_short = 0x0100;
pub type nfds_t = c_ulong;

pub const SA_NOCLDSTOP: c_ulong = 0x00000001;
pub const SA_NOCLDWAIT: c_ulong = 0x00000002;
pub const SA_NODEFER: c_ulong = 0x40000000;
pub const SA_RESETHAND: c_ulong = 0x80000000;
pub const SA_RESTART: c_int = 0x10000000;

pub const SIGEV_NONE: c_int = 1;
pub const SIGEV_SIGNAL: c_int = 0;
/// 由库创建线程执行 `sigev_notify_function(sigev_value)`。
pub const SIGEV_THREAD: c_int = 2;

extern "C" {
        pub fn pselect(nfds: c_int, readfds: *mut fd_set, writefds: *mut fd_set, errorfds: *mut fd_set, timeout: *const timespec, sigmask: *const sigset_t) -> c_int;
    pub fn sigwait(set: *const sigset_t, sig: *mut c_int) -> c_int;
    pub fn sigsuspend(mask: *const sigset_t) -> c_int;
    pub fn pthread_sigmask(how: c_int, newmask: *const sigset_t, oldmask: *mut sigset_t) -> c_int;
    pub fn raise(sig: c_int) -> c_int;
}

pub const SF_APPEND: c_uint = 0x00040000;
pub const SF_ARCHIVED: c_uint = 0x00080000;
pub const SF_IMMUTABLE: c_uint = 0x00020000;
pub const SF_SETTABLE: c_uint = 0x003f0000;
pub const UF_APPEND: c_uint = 0x00000004;
pub const UF_IMMUTABLE: c_uint = 0x00000002;

// bsd flags
pub const UF_NODUMP: c_uint = 0x1;
pub const UF_OPAQUE: c_uint = 0x8;
pub const UF_SETTABLE: c_uint = 0xffff;

// file ops（原返 -1/0 的假 stub 已改为链接 libSystem 真实现；
// mknod S_IFIFO → FIFO 节点、S_IFCHR/S_IFBLK → ENODEV）
unsafe extern "C" {
    pub fn mknod(path: *const c_char, mode: mode_t, dev: dev_t) -> c_int;
    pub fn utimes(path: *const c_char, times: *const timeval) -> c_int;
    pub fn lutimes(path: *const c_char, times: *const timeval) -> c_int;
    pub fn mkfifoat(dirfd: c_int, path: *const c_char, mode: mode_t) -> c_int;
}


// type of file flag
pub type type_of_file_flag = c_uint;


// file ops
pub unsafe fn truncate(_path: *const c_char, _len: off_t) -> c_int { -1 }

// exec
unsafe extern "C" {
    pub fn execv(path: *const c_char, argv: *const *const c_char) -> c_int;
}

// user/group（seteuid/setegid/getgrouplist/initgroups 由 libsystem.so
// 动态提供真实现，见 x86_64.rs extern 声明；此处不再留返 -1 的 stub）

// signal
pub unsafe fn alarm(_seconds: c_uint) -> c_uint { 0 }

// errno

// type of file flag

// misc
unsafe extern "C" {
    pub fn sleep(seconds: c_uint) -> c_uint;
    pub fn mkstemp(template: *mut c_char) -> c_int;
    pub fn mkdtemp(template: *mut c_char) -> *mut c_char;
}
pub unsafe fn fpathconf(_fd: c_int, _name: c_int) -> c_long { -1 }
pub unsafe fn pathconf(_path: *const c_char, _name: c_int) -> c_long { -1 }

// errno

// type of file flag

// poll

// user/group

// user/group

// file flags
pub unsafe fn chflags(_path: *const c_char, _flags: c_uint) -> c_int { -1 }



// statfs fn
