// forma-libc/src/lib.rs 鈥?FormaOS libc replacement
//
// This crate provides a libc-compatible API using FormaOS syscall numbers.
// It is named "libc" ([lib] name = "libc" in Cargo.toml) so that when the
// real Rust std is built for the "forma" target via -Zbuild-std, its
// `extern crate libc` resolves to this crate.
//
// Syscall numbers match those defined in userspace/libos/src/syscall.rs:
//   read=3, write=4, open=5, close=6, fork=2, execve=11, exit=1,
//   mmap=90, munmap=91, mprotect=125, getpid=20, getuid=24, getgid=47,
//   clock_gettime=228, nanosleep=229, poll=168, select=142,
//   kill=37, sigaction=48, sigreturn=119, sigprocmask=126,
//   dup=41, dup2=63, pipe=42, getdents=217, arch_prctl=158,
//   wait4=114, chdir=12, getcwd=183, access=33, umask=60,
//   stat=106, fstat=108, mkdir=39, rmdir=40, unlink=10, rename=38,
//   lseek=19, ftruncate=93, chmod=230, fstatat=300, openat=295,
//   mkdirat=296, unlinkat=301, renameat=302, clone=120, reboot=88,

use crate::*;

// 动态链接 POSIX 函数声明（实现由 libsystem.so 提供）。
mod posix_decls;
pub use posix_decls::*;

#[cfg(target_arch = "x86_64")]
#[path = "../x86_64.rs"]
mod x86_64;
mod posix_constants;
pub use posix_constants::*;
pub mod posix_std_ext;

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
    fork, vfork, execve, wait4, exit,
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
    timer_create, timer_settime, timer_delete,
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
    setuid, setgid, setreuid, setregid,
    futex,
    // mode / socket constants defined in x86_64.rs
    S_IFMT, S_IFIFO, S_IFCHR, S_IFDIR, S_IFBLK, S_IFREG, S_IFLNK, S_IFSOCK,
    S_IRWXU, S_IRUSR, S_IWUSR, S_IXUSR, S_IRWXG, S_IRGRP, S_IWGRP, S_IXGRP,
    S_IRWXO, S_IROTH, S_IWOTH, S_IXOTH, S_ISUID, S_ISGID, S_ISVTX,
    S_ISDIR, S_ISREG, S_ISLNK, S_ISFIFO, S_ISBLK, S_ISCHR, S_ISSOCK,
    malloc, calloc, realloc, free, posix_memalign, abort, _exit,
    opendir, closedir, readdir_r, fdopendir, dirfd,
    fsync, chmod, chown, lchown, mkfifo, readlink, realpath, symlink,
    linkat, unlinkat, utimensat, futimens, pread, pwrite, readv, writev, lstat,
    setenv, unsetenv, getenv, gethostname, getpwuid_r,
    getaddrinfo, freeaddrinfo, gai_strerror, socketpair,
    socket, connect, bind, listen, accept, send, recv, sendto, recvfrom, shutdown, getsockname, getpeername, getsockopt, setsockopt,
    strlen, strnlen, strerror_r, waitpid, killpg, setpgid, setsid, setgroups, execvp,
    getpgrp, getpgid, getsid, tcgetpgrp, tcsetpgrp,
    forma_dsm_lookup, forma_dsm_attach, forma_pty_alloc, forma_pty_query,
    tty_col,
    signal, chroot,
    pthread_attr_init, pthread_attr_destroy, pthread_attr_setstacksize,
    pthread_mutexattr_init, pthread_mutexattr_destroy, pthread_mutexattr_settype,
    pthread_condattr_init, pthread_condattr_destroy, pthread_condattr_setclock,
    pthread_mutex_trylock, pthread_key_delete, pthread_cond_timedwait,
    pthread_create, pthread_join, pthread_detach, pthread_key_create, pthread_getspecific, pthread_setspecific,
    pthread_self, pthread_setname_np,
    __errno_location, errno_location, set_errno,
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

pub const SYS_read: c_long = 3;
pub const SYS_write: c_long = 4;
pub const SYS_open: c_long = 5;
pub const SYS_close: c_long = 6;
pub const SYS_fork: c_long = 2;
pub const SYS_exit: c_long = 1;
pub const SYS_execve: c_long = 11;
pub const SYS_wait4: c_long = 114;
pub const SYS_getpid: c_long = 20;
pub const SYS_getuid: c_long = 24;
pub const SYS_getgid: c_long = 47;
pub const SYS_kill: c_long = 37;
pub const SYS_getcwd: c_long = 183;
pub const SYS_chdir: c_long = 12;
pub const SYS_unlink: c_long = 10;
pub const SYS_rename: c_long = 38;
pub const SYS_mkdir: c_long = 39;
pub const SYS_rmdir: c_long = 40;
pub const SYS_dup: c_long = 41;
pub const SYS_pipe: c_long = 42;
pub const SYS_dup2: c_long = 63;
pub const SYS_lseek: c_long = 19;
pub const SYS_ftruncate: c_long = 93;
pub const SYS_fstat: c_long = 108;
pub const SYS_stat: c_long = 106;
pub const SYS_stat_meta: c_long = 231;
pub const SYS_fstat_meta: c_long = 232;
pub const SYS_fchmod: c_long = 230;
pub const SYS_chmod: c_long = 230;
pub const SYS_chown: c_long = 212;
pub const SYS_mmap: c_long = 90;
pub const SYS_munmap: c_long = 91;
pub const SYS_mprotect: c_long = 125;
pub const SYS_ioctl: c_long = 54;
pub const SYS_select: c_long = 142;
pub const SYS_poll: c_long = 168;
// FormaOS IPC primitives, used by the POSIX unnamed-semaphore adapter.
pub const SYS_forma_signal_create: c_long = 324;
pub const SYS_forma_signal_post: c_long = 325;
pub const SYS_forma_signal_wait: c_long = 326;
pub const SYS_forma_signal_trywait: c_long = 327;
pub const SYS_forma_cap_close: c_long = 338;
pub const SYS_forma_dsm_lookup: c_long = 360;
pub const SYS_forma_dsm_attach: c_long = 359;
pub const SYS_forma_pty_alloc: c_long = 370;
pub const SYS_forma_pty_query: c_long = 371;
pub const SYS_forma_pty_open_slave: c_long = 372;
pub const SYS_clock_gettime: c_long = 228;
pub const SYS_nanosleep: c_long = 229;
pub const SYS_timerfd_create: c_long = 381;
pub const SYS_timerfd_settime: c_long = 382;
pub const SYS_timerfd_gettime: c_long = 383;
pub const SYS_sigaction: c_long = 48;
pub const SYS_sigreturn: c_long = 119;
pub const SYS_sigprocmask: c_long = 126;
pub const SYS_sigrestorer: c_long = 150;
pub const SYS_getrlimit: c_long = 96;
pub const SYS_getrandom: c_long = 318;
pub const SYS_sysconf: c_long = 215;
pub const SYS_sched_yield: c_long = 24;
pub const SYS_fcntl: c_long = 72;
pub const SYS_arch_prctl: c_long = 158;
pub const SYS_getdents64: c_long = 217;
pub const SYS_set_tid_address: c_long = 257;
pub const SYS_reboot: c_long = 88;
pub const SYS_clone: c_long = 120;
pub const SYS_prlimit64: c_long = 302;
pub const SYS_access: c_long = 33;
pub const SYS_umask: c_long = 60;
pub const SYS_futex: c_long = 202;
pub const SYS_gettid: c_long = 253;
pub const SYS_thread_exit: c_long = 254;

pub const TIMER_ABSTIME: c_int = 1;
pub const TFD_TIMER_ABSTIME: c_int = 1;
pub const SYS_setuid: c_long = 233;
pub const SYS_setpgid: c_long = 57;
pub const SYS_getpgrp: c_long = 111;
pub const SYS_setsid: c_long = 112;
pub const SYS_getpgid: c_long = 121;
pub const SYS_getsid: c_long = 124;
pub const SYS_tcgetpgrp: c_long = 131;
pub const SYS_tcsetpgrp: c_long = 132;
pub const SYS_setgid: c_long = 234;
pub const SYS_fstatat: c_long = 300;
pub const SYS_openat: c_long = 295;
pub const SYS_mkdirat: c_long = 296;
pub const SYS_unlinkat: c_long = 301;
pub const SYS_renameat: c_long = 302;
pub const SYS_fchdir: c_long = 303;
pub const SYS_getenv: c_long = 44;
pub const SYS_setenv: c_long = 45;
pub const SYS_unsetenv: c_long = 46;
pub const SYS_brk: c_long = 45;
pub const SYS_msync: c_long = 92;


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
pub const O_CLOEXEC: c_int = 0o20000000;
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
pub const EOPNOTSUPP: c_int = 95;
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
    __val: [c_ulonglong; 4],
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
pub struct passwd {
    pub pw_name: *mut c_char,
    pub pw_passwd: *mut c_char,
    pub pw_uid: uid_t,
    pub pw_gid: gid_t,
    pub pw_gecos: *mut c_char,
    pub pw_dir: *mut c_char,
    pub pw_shell: *mut c_char,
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
    /// 通用 syscall 入口:运行时由 libsystem.so 提供实现,
    /// 与 POSIX libc::syscall(num, ...) 等价。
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
