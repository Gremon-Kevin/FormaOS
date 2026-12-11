// Auto-converted pure-declaration file: implementations moved to libsystem.so.
// FormaOS target-specific libc declarations.


use crate::*;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
// forma-libc/src/x86_64.rs — FormaOS x86_64 syscall implementations
//
// Syscall ABI (System-V x86_64):
//   rax = syscall number
//   rdi, rsi, rdx, r10, r8, r9 = args 1..6
//   return in rax
//   rcx, r11 clobbered by syscall instruction
//
// FormaOS returns negative errno directly in rax on error. The raw syscall
// helpers retain that convention, while exported libc APIs translate failures
// to the POSIX `-1 + errno` contract expected by Rust's Unix PAL.

use crate::*;
use core::iter::Iterator;
use core::result::Result::{Err, Ok};

pub static mut environ: *mut *mut c_char = core::ptr::null_mut();
static SIGRESTORER_INSTALLED: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);
pub const FD_SETSIZE: usize = 1024;
pub struct fd_set {
    fds_bits: [c_ulonglong; 16],
}
impl_copy_clone!(fd_set);
pub type nfds_t = c_ulong;
pub const TIOCGWINSZ: c_ulong = 0x5413;
pub const FIONREAD: c_ulong = 0x541B;
pub struct winsize {
    pub ws_row: c_ushort,
    pub ws_col: c_ushort,
    pub ws_xpixel: c_ushort,
    pub ws_ypixel: c_ushort,
}
pub const _SC_CHILD_MAX: c_int = 1;
pub const _SC_OPEN_MAX: c_int = 4;
pub const _SC_ARG_MAX: c_int = 0;
pub const _SC_NGROUPS_MAX: c_int = 3;
pub const _SC_JOB_CONTROL: c_int = 7;
pub const _SC_SAVED_IDS: c_int = 8;
const RWLOCK_WRITER: u64 = 1 << 63;
const PTHREAD_STACK_SIZE: usize = 2 * 1024 * 1024;
const PTHREAD_RUNNING: c_int = 1;
const PTHREAD_FINISHED: c_int = 2;
const PTHREAD_DETACHED: c_int = 3;
const TLS_KEY_LIMIT: usize = 32;
const TLS_THREAD_LIMIT: usize = 128;
static TLS_NEXT_KEY: core::sync::atomic::AtomicUsize =
    core::sync::atomic::AtomicUsize::new(0);
static TLS_VALUES: [[core::sync::atomic::AtomicUsize; TLS_KEY_LIMIT]; TLS_THREAD_LIMIT] =
    [const { [const { core::sync::atomic::AtomicUsize::new(0) }; TLS_KEY_LIMIT] }; TLS_THREAD_LIMIT];
pub const PF_INET: c_int = AF_INET;
pub const PF_UNIX: c_int = AF_UNIX;
#[repr(C)]
pub struct termios {
    pub c_iflag: c_uint,
    pub c_oflag: c_uint,
    pub c_cflag: c_uint,
    pub c_lflag: c_uint,
    pub c_line: c_uchar,
    pub c_cc: [c_uchar; 32],
    pub c_ispeed: c_uint,
    pub c_ospeed: c_uint,
}
impl_copy_clone!(termios);
pub const TCSANOW: c_int = 0;
pub const ICANON: c_uint = 0x00000002;
pub const ECHO: c_uint = 0x00000008;
pub const ISIG: c_uint = 0x00000001;
pub const ICRNL: c_uint = 0x00000200;
pub const INLCR: c_uint = 0x00000040;
pub const IGNCR: c_uint = 0x00000000;
pub const OPOST: c_uint = 0x00000001;
pub const ONLCR: c_uint = 0x00000004;
pub const CS8: c_uint = 0x00000300;
pub const CLOCAL: c_uint = 0x00004000;
pub const CREAD: c_uint = 0x00000800;
pub const VMIN: c_uchar = 6;
pub const VTIME: c_uchar = 7;
pub const VEOL: c_uchar = 11;
pub const VEOL2: c_uchar = 12;
pub const VERASE: c_uchar = 3;
pub const VINTR: c_uchar = 0;
pub const VKILL: c_uchar = 13;
pub const VLNEXT: c_uchar = 15;
pub const VQUIT: c_uchar = 14;
pub const VSUSP: c_uchar = 23;
pub const S_IFMT: mode_t = 0o170000;
pub const S_IFIFO: mode_t = 0o010000;
pub const S_IFCHR: mode_t = 0o020000;
pub const S_IFDIR: mode_t = 0o040000;
pub const S_IFBLK: mode_t = 0o060000;
pub const S_IFREG: mode_t = 0o100000;
pub const S_IFLNK: mode_t = 0o120000;
pub const S_IFSOCK: mode_t = 0o140000;
pub const S_IRWXU: mode_t = 0o700;
pub const S_IRUSR: mode_t = 0o400;
pub const S_IWUSR: mode_t = 0o200;
pub const S_IXUSR: mode_t = 0o100;
pub const S_IRWXG: mode_t = 0o070;
pub const S_IRGRP: mode_t = 0o040;
pub const S_IWGRP: mode_t = 0o020;
pub const S_IXGRP: mode_t = 0o010;
pub const S_IRWXO: mode_t = 0o007;
pub const S_IROTH: mode_t = 0o004;
pub const S_IWOTH: mode_t = 0o002;
pub const S_IXOTH: mode_t = 0o001;
pub const S_ISUID: mode_t = 0o4000;
pub const S_ISGID: mode_t = 0o2000;
pub const S_ISVTX: mode_t = 0o1000;
pub const fn S_ISDIR(m: mode_t) -> bool { (m & S_IFMT) == S_IFDIR }
pub const fn S_ISREG(m: mode_t) -> bool { (m & S_IFMT) == S_IFREG }
pub const fn S_ISLNK(m: mode_t) -> bool { (m & S_IFMT) == S_IFLNK }
pub const fn S_ISFIFO(m: mode_t) -> bool { (m & S_IFMT) == S_IFIFO }
pub const fn S_ISBLK(m: mode_t) -> bool { (m & S_IFMT) == S_IFBLK }
pub const fn S_ISCHR(m: mode_t) -> bool { (m & S_IFMT) == S_IFCHR }
pub const fn S_ISSOCK(m: mode_t) -> bool { (m & S_IFMT) == S_IFSOCK }
static HEAP_LOCK: AtomicBool = AtomicBool::new(false);
static HEAP_CURSOR: AtomicU64 = AtomicU64::new(0);
static HEAP_END: AtomicU64 = AtomicU64::new(0);
const HEAP_CHUNK_SIZE: u64 = 4 * 1024 * 1024;
const MALLOC_ALIGNMENT: size_t = 16;

// -- Declarations: implementations provided by libsystem.so --
extern "C" {
    pub fn exp(x: c_double) -> c_double;
    pub fn log(x: c_double) -> c_double;
    pub fn log2(x: c_double) -> c_double;
    pub fn log10(x: c_double) -> c_double;
    pub fn exp2(x: c_double) -> c_double;
    pub fn pow(x: c_double, y: c_double) -> c_double;
    pub fn read(fd: c_int, buf: *mut c_void, count: size_t) -> ssize_t;
    pub fn write(fd: c_int, buf: *const c_void, count: size_t) -> ssize_t;
    pub fn open(path: *const c_char, flag: c_int, _: ...) -> c_int;
    pub fn openat(dirfd: c_int, path: *const c_char, flag: c_int, _: ...) -> c_int;
    pub fn close(fd: c_int) -> c_int;
    pub fn fork() -> pid_t;
    pub fn vfork() -> pid_t;
    /// 内核 spawn 原语：新地址空间直接装载 ELF（不克隆调用者页表）。
    pub fn spawn(
        path: *const c_char,
        argv: *const *const c_char,
        envp: *const *const c_char,
        uid: uid_t,
        gid: gid_t,
    ) -> pid_t;
    pub fn execve(path: *const c_char, argv: *const *const c_char, envp: *const *const c_char) -> c_int;
    pub fn wait4(pid: pid_t, status: *mut c_int, options: c_int, rusage: *mut rusage) -> pid_t;
    pub fn exit(status: c_int) -> !;
    pub fn getpid() -> pid_t;
    pub fn getppid() -> pid_t;
    pub fn getuid() -> uid_t;
    pub fn geteuid() -> uid_t;
    pub fn getgid() -> gid_t;
    pub fn getegid() -> gid_t;
    pub fn setuid(uid: uid_t) -> c_int;
    pub fn setgid(gid: gid_t) -> c_int;
    pub fn seteuid(uid: uid_t) -> c_int;
    pub fn setegid(gid: gid_t) -> c_int;
    pub fn setreuid(ruid: uid_t, euid: uid_t) -> c_int;
    pub fn setregid(rgid: gid_t, egid: gid_t) -> c_int;
    pub fn setresuid(ruid: uid_t, euid: uid_t, suid: uid_t) -> c_int;
    pub fn setresgid(rgid: gid_t, egid: gid_t, sgid: gid_t) -> c_int;
    pub fn getresuid(ruid: *mut uid_t, euid: *mut uid_t, suid: *mut uid_t) -> c_int;
    pub fn getresgid(rgid: *mut gid_t, egid: *mut gid_t, sgid: *mut gid_t) -> c_int;
    pub fn kill(pid: pid_t, sig: c_int) -> c_int;
    pub fn sigaction(signum: c_int, act: *const sigaction, oldact: *mut sigaction) -> c_int;
    pub fn sigprocmask(how: c_int, set: *const sigset_t, oldset: *mut sigset_t) -> c_int;
    pub fn sigreturn(uc: *mut c_void) -> c_int;
    pub fn dup(oldfd: c_int) -> c_int;
    pub fn dup2(oldfd: c_int, newfd: c_int) -> c_int;
    pub fn pipe(fds: *mut c_int) -> c_int;
    pub fn pipe2(fds: *mut c_int, flags: c_int) -> c_int;
    pub fn fcntl(fd: c_int, cmd: c_int, _: ...) -> c_int;
    pub fn unlink(path: *const c_char) -> c_int;
    pub fn unlinkat(dirfd: c_int, path: *const c_char, flag: c_int) -> c_int;
    pub fn rename(oldpath: *const c_char, newpath: *const c_char) -> c_int;
    pub fn renameat(olddirfd: c_int, oldpath: *const c_char, newdirfd: c_int, newpath: *const c_char) -> c_int;
    pub fn mkdir(path: *const c_char, mode: mode_t) -> c_int;
    pub fn mkdirat(dirfd: c_int, path: *const c_char, mode: mode_t) -> c_int;
    pub fn rmdir(path: *const c_char) -> c_int;
    pub fn chdir(path: *const c_char) -> c_int;
    pub fn fchdir(fd: c_int) -> c_int;
    pub fn getcwd(buf: *mut c_char, size: size_t) -> *mut c_char;
    pub fn access(path: *const c_char, amode: c_int) -> c_int;
    pub fn umask(mask: mode_t) -> mode_t;
    pub fn stat(path: *const c_char, buf: *mut stat) -> c_int;
    pub fn fstat(fd: c_int, buf: *mut stat) -> c_int;
    pub fn fstatat(dirfd: c_int, path: *const c_char, buf: *mut stat, flag: c_int) -> c_int;
    pub fn fchmod(fd: c_int, mode: mode_t) -> c_int;
    pub fn fchown(fd: c_int, owner: uid_t, group: gid_t) -> c_int;
    pub fn lseek(fd: c_int, offset: off_t, whence: c_int) -> off_t;
    pub fn ftruncate(fd: c_int, length: off_t) -> c_int;
    pub fn mmap(addr: *mut c_void, length: size_t, prot: c_int, flags: c_int, fd: c_int, offset: off_t) -> *mut c_void;
    pub fn munmap(addr: *mut c_void, length: size_t) -> c_int;
    pub fn mprotect(addr: *mut c_void, length: size_t, prot: c_int) -> c_int;
    pub fn msync(addr: *mut c_void, length: size_t, flags: c_int) -> c_int;
    pub fn brk(addr: *mut c_void) -> c_int;
    pub fn clock_gettime(clock_id: clockid_t, tp: *mut timespec) -> c_int;
    pub fn clock_getres(clock_id: clockid_t, res: *mut timespec) -> c_int;
    pub fn nanosleep(req: *const timespec, rem: *mut timespec) -> c_int;
    pub fn timer_create( _: clockid_t, _: *mut sigevent, _: *mut timer_t, ) -> c_int;
    pub fn timer_settime( _: timer_t, _: c_int, _: *const itimerspec, _: *mut itimerspec, ) -> c_int;
    pub fn timer_gettime( _: timer_t, _: *mut itimerspec, ) -> c_int;
    pub fn timer_delete(_: timer_t) -> c_int;
    pub fn poll(fds: *mut pollfd, nfds: nfds_t, timeout: c_int) -> c_int;
    pub fn select(nfds: c_int, readfds: *mut fd_set, writefds: *mut fd_set, errorfds: *mut fd_set, timeout: *mut timeval) -> c_int;
    pub fn FD_ZERO(set: *mut fd_set);
    pub fn FD_SET(fd: c_int, set: *mut fd_set);
    pub fn FD_CLR(fd: c_int, set: *mut fd_set);
    pub fn FD_ISSET(fd: c_int, set: *const fd_set) -> bool;
    pub fn ioctl(fd: c_int, request: c_ulong, _: ...) -> c_int;
    pub fn getrlimit(resource: c_uint, rlim: *mut rlimit) -> c_int;
    pub fn setrlimit(resource: c_uint, rlim: *const rlimit) -> c_int;
    pub fn prlimit64(pid: pid_t, resource: c_uint, new_limit: *const rlimit, old_limit: *mut rlimit) -> c_int;
    pub fn getrandom(buf: *mut c_void, buflen: size_t, _flags: c_uint) -> ssize_t;
    pub fn sysconf(name: c_int) -> c_long;
    pub fn sched_yield() -> c_int;
    pub fn arch_prctl(code: c_ulong, addr: c_ulong) -> c_int;
    pub fn set_tid_address(tidptr: *mut c_int) -> pid_t;
    pub fn gettid() -> pid_t;
    pub fn futex(futex: *mut c_int, op: c_int, val: c_int, timeout: *const timespec, futex2: *mut c_int, val3: c_int) -> c_int;
    pub fn getdents64(fd: c_int, dirp: *mut dirent64, count: size_t) -> ssize_t;
    pub fn timerfd_create(clockid: clockid_t, flags: c_int) -> c_int;
    pub fn timerfd_settime(fd: c_int, flags: c_int, new_value: *const itimerspec, old_value: *mut itimerspec) -> c_int;
    pub fn timerfd_gettime(fd: c_int, curr_value: *mut itimerspec) -> c_int;
    pub fn reboot(magic: c_int, magic1: c_int, cmd: c_int, _: *mut c_void) -> c_int;
    pub fn clone(flags: c_int, stack: *mut c_void, parent_tid: *mut c_int, child_tid: *mut c_int, tls: *mut c_void) -> c_int;
    pub fn uname(uts: *mut utsname) -> c_int;
    pub fn sysinfo(info: *mut sysinfo) -> c_int;
    pub fn pthread_self() -> pthread_t;
    pub fn pthread_equal(a: pthread_t, b: pthread_t) -> c_int;
    pub fn pthread_setname_np(_: pthread_t, _: *const c_char) -> c_int;
    pub fn __errno_location() -> *mut c_int;
    // 2026-10-21 符号统一:裸名 errno_location 声明已删(一方零调用者,
    // errno 定位唯一走 C ABI 标准名)。实现侧 libsystem.so 仍保留裸名
    // ABI 别名——预编译 coreutils 的 PLT 有 70 处调用点,属二进制兼容
    // 契约(见 impl_x86_64.rs 注释);声明层不收编,防止新增一方调用点。
    pub fn set_errno(errno: c_int);
    pub fn pthread_mutex_init(mutex: *mut pthread_mutex_t, _: *const c_void) -> c_int;
    pub fn pthread_mutex_lock(mutex: *mut pthread_mutex_t) -> c_int;
    pub fn pthread_mutex_unlock(mutex: *mut pthread_mutex_t) -> c_int;
    pub fn pthread_mutex_destroy(mutex: *mut pthread_mutex_t) -> c_int;
    pub fn pthread_rwlock_init(lock: *mut pthread_rwlock_t, _: *const c_void) -> c_int;
    pub fn pthread_rwlock_rdlock(lock: *mut pthread_rwlock_t) -> c_int;
    pub fn pthread_rwlock_wrlock(lock: *mut pthread_rwlock_t) -> c_int;
    pub fn pthread_rwlock_unlock(lock: *mut pthread_rwlock_t) -> c_int;
    pub fn pthread_rwlock_destroy(lock: *mut pthread_rwlock_t) -> c_int;
    pub fn pthread_cond_init(cond: *mut pthread_cond_t, _: *const c_void) -> c_int;
    pub fn pthread_cond_wait(cond: *mut pthread_cond_t, mutex: *mut pthread_mutex_t) -> c_int;
    pub fn pthread_cond_signal(cond: *mut pthread_cond_t) -> c_int;
    pub fn pthread_cond_broadcast(cond: *mut pthread_cond_t) -> c_int;
    pub fn pthread_cond_destroy(cond: *mut pthread_cond_t) -> c_int;
    pub fn pthread_create(thread: *mut pthread_t, _: *const c_void, start: extern "C" fn(*mut c_void) -> *mut c_void, arg: *mut c_void) -> c_int;
    pub fn pthread_join(thread: pthread_t, result: *mut *mut c_void) -> c_int;
    pub fn pthread_detach(thread: pthread_t) -> c_int;
    pub fn pthread_key_create( key: *mut pthread_key_t, _: core::option::Option<extern "C" fn(*mut c_void)>, ) -> c_int;
    pub fn pthread_getspecific(key: pthread_key_t) -> *mut c_void;
    pub fn pthread_setspecific(key: pthread_key_t, value: *mut c_void) -> c_int;
    pub fn pthread_once(once: *mut pthread_once_t, init: extern "C" fn()) -> c_int;
    pub fn clock_nanosleep( _: clockid_t, _: c_int, req: *const timespec, rem: *mut timespec, ) -> c_int;
    pub fn pthread_spin_init(lock: *mut pthread_spinlock_t, _: c_int) -> c_int;
    pub fn pthread_spin_lock(lock: *mut pthread_spinlock_t) -> c_int;
    pub fn pthread_spin_trylock(lock: *mut pthread_spinlock_t) -> c_int;
    pub fn pthread_spin_unlock(lock: *mut pthread_spinlock_t) -> c_int;
    pub fn pthread_spin_destroy(lock: *mut pthread_spinlock_t) -> c_int;
    pub fn sem_init(sem: *mut sem_t, pshared: c_int, value: c_uint) -> c_int;
    pub fn sem_wait(sem: *mut sem_t) -> c_int;
    pub fn sem_trywait(sem: *mut sem_t) -> c_int;
    pub fn sem_post(sem: *mut sem_t) -> c_int;
    pub fn sem_destroy(sem: *mut sem_t) -> c_int;
    pub fn socket(_: c_int, _: c_int, _: c_int) -> c_int;
    pub fn connect(_: c_int, _: *const sockaddr, _: socklen_t) -> c_int;
    pub fn bind(_: c_int, _: *const sockaddr, _: socklen_t) -> c_int;
    pub fn listen(_: c_int, _: c_int) -> c_int;
    pub fn accept(_: c_int, _: *mut sockaddr, _: *mut socklen_t) -> c_int;
    pub fn send(_: c_int, _: *const c_void, _: size_t, _: c_int) -> ssize_t;
    pub fn recv(_: c_int, _: *mut c_void, _: size_t, _: c_int) -> ssize_t;
    pub fn sendto(_: c_int, _: *const c_void, _: size_t, _: c_int, _: *const sockaddr, _: socklen_t) -> ssize_t;
    pub fn recvfrom(_: c_int, _: *mut c_void, _: size_t, _: c_int, _: *mut sockaddr, _: *mut socklen_t) -> ssize_t;
    pub fn shutdown(_: c_int, _: c_int) -> c_int;
    pub fn getsockopt(_: c_int, _: c_int, _: c_int, _: *mut c_void, _: *mut socklen_t) -> c_int;
    pub fn setsockopt(_: c_int, _: c_int, _: c_int, _: *const c_void, _: socklen_t) -> c_int;
    pub fn getpeername(_: c_int, _: *mut sockaddr, _: *mut socklen_t) -> c_int;
    pub fn getsockname(_: c_int, _: *mut sockaddr, _: *mut socklen_t) -> c_int;
    pub fn sbrk(increment: c_long) -> *mut c_void;
    pub fn isatty(fd: c_int) -> c_int;
    pub fn tcgetattr(_: c_int, _: *mut termios) -> c_int;
    pub fn tcsetattr(_: c_int, _: c_int, _: *const termios) -> c_int;
    pub fn malloc(size: size_t) -> *mut c_void;
    pub fn calloc(nmemb: size_t, size: size_t) -> *mut c_void;
    pub fn realloc(ptr: *mut c_void, size: size_t) -> *mut c_void;
    pub fn free(ptr: *mut c_void);
    pub fn posix_memalign(memptr: *mut *mut c_void, alignment: size_t, size: size_t) -> c_int;
    pub fn abort() -> !;
    pub fn _exit(status: c_int) -> !;
    pub fn opendir(path: *const c_char) -> *mut DIR;
    pub fn fdopendir(fd: c_int) -> *mut DIR;
    pub fn closedir(dirp: *mut DIR) -> c_int;
    pub fn readdir_r(dirp: *mut DIR, entry: *mut dirent64, result: *mut *mut dirent64) -> c_int;
    pub fn rewinddir(dirp: *mut DIR);
    pub fn seekdir(dirp: *mut DIR, loc: c_long);
    pub fn telldir(dirp: *mut DIR) -> c_long;
    pub fn statfs(path: *const c_char, buf: *mut statfs) -> c_int;
    pub fn fstatfs(fd: c_int, buf: *mut statfs) -> c_int;
    pub fn statvfs(path: *const c_char, buf: *mut statvfs) -> c_int;
    pub fn fstatvfs(fd: c_int, buf: *mut statvfs) -> c_int;
    pub fn dirfd(dirp: *mut DIR) -> c_int;
    pub fn fsync(fd: c_int) -> c_int;
    pub fn chmod(path: *const c_char, mode: mode_t) -> c_int;
    pub fn chown(path: *const c_char, owner: uid_t, group: gid_t) -> c_int;
    pub fn lchown(path: *const c_char, owner: uid_t, group: gid_t) -> c_int;
    pub fn mkfifo(path: *const c_char, mode: mode_t) -> c_int;
    pub fn readlink(_: *const c_char, _: *mut c_char, _: size_t) -> ssize_t;
    pub fn realpath(path: *const c_char, resolved: *mut c_char) -> *mut c_char;
    pub fn symlink(target: *const c_char, linkpath: *const c_char) -> c_int;
    pub fn linkat(olddirfd: c_int, oldpath: *const c_char, newdirfd: c_int, newpath: *const c_char, flags: c_int) -> c_int;
    pub fn utimensat(dirfd: c_int, path: *const c_char, times: *const timespec, flags: c_int) -> c_int;
    pub fn futimens(fd: c_int, times: *const timespec) -> c_int;
    pub fn pread(fd: c_int, buf: *mut c_void, count: size_t, offset: off_t) -> ssize_t;
    pub fn pwrite(fd: c_int, buf: *const c_void, count: size_t, offset: off_t) -> ssize_t;
    pub fn readv(fd: c_int, iov: *const iovec, iovcnt: c_int) -> ssize_t;
    pub fn writev(fd: c_int, iov: *const iovec, iovcnt: c_int) -> ssize_t;
    pub fn lstat(path: *const c_char, buf: *mut stat) -> c_int;
    pub fn tcgetsid(fd: c_int) -> pid_t;
    pub fn cfsetspeed(termios_p: *mut termios, speed: speed_t) -> c_int;
    pub fn cfsetospeed(termios_p: *mut termios, speed: speed_t) -> c_int;
    pub fn cfsetispeed(termios_p: *mut termios, speed: speed_t) -> c_int;
    pub fn cfmakeraw(termios_p: *mut termios);
    pub fn ttyname_r(fd: c_int, buf: *mut c_char, buflen: size_t) -> c_int;
    pub fn clock_settime(clk_id: clockid_t, tp: *const timespec) -> c_int;
    pub fn getgroups(size: c_int, list: *mut gid_t) -> c_int;
    pub fn sethostname(name: *const c_char, len: size_t) -> c_int;
    pub fn setdomainname(name: *const c_char, len: size_t) -> c_int;
    pub fn tcsendbreak(fd: c_int, duration: c_int) -> c_int;
    pub fn tcdrain(fd: c_int) -> c_int;
    pub fn tcflush(fd: c_int, queue_selector: c_int) -> c_int;
    pub fn tcflow(fd: c_int, action: c_int) -> c_int;
    pub fn dup3(oldfd: c_int, newfd: c_int, flags: c_int) -> c_int;
    pub fn nice(inc: c_int) -> c_int;
    pub fn getpriority(which: c_int, who: c_int) -> c_int;
    pub fn setpriority(which: c_int, who: c_int, prio: c_int) -> c_int;
    pub fn readlinkat(dirfd: c_int, path: *const c_char, buf: *mut c_char, bufsiz: size_t) -> ssize_t;
    pub fn symlinkat(target: *const c_char, newdirfd: c_int, linkpath: *const c_char) -> c_int;
    pub fn faccessat(dirfd: c_int, path: *const c_char, mode: c_int, flags: c_int) -> c_int;
    pub fn fchownat(dirfd: c_int, path: *const c_char, owner: uid_t, group: gid_t, flags: c_int) -> c_int;
    pub fn mknodat(dirfd: c_int, path: *const c_char, mode: mode_t, dev: dev_t) -> c_int;
    pub fn posix_fadvise(fd: c_int, offset: off_t, len: off_t, advice: c_int) -> c_int;
    pub fn posix_fallocate(fd: c_int, offset: off_t, len: off_t) -> c_int;
    pub fn sync();
    pub fn setenv(name: *const c_char, value: *const c_char, overwrite: c_int) -> c_int;
    pub fn unsetenv(name: *const c_char) -> c_int;
    pub fn getenv(name: *const c_char) -> *mut c_char;
    pub fn gethostname(name: *mut c_char, len: size_t) -> c_int;
    pub fn getpwuid_r(uid: uid_t, pwd: *mut passwd, buf: *mut c_char, buflen: size_t, result: *mut *mut passwd) -> c_int;
    pub fn getpwnam_r(name: *const c_char, pwd: *mut passwd, buf: *mut c_char, buflen: size_t, result: *mut *mut passwd) -> c_int;
    pub fn getgrgid_r(gid: gid_t, grp: *mut group, buf: *mut c_char, buflen: size_t, result: *mut *mut group) -> c_int;
    pub fn getgrnam_r(name: *const c_char, grp: *mut group, buf: *mut c_char, buflen: size_t, result: *mut *mut group) -> c_int;
    pub fn getaddrinfo(node: *const c_char, service: *const c_char, hints: *const addrinfo, res: *mut *mut addrinfo) -> c_int;
    pub fn freeaddrinfo(res: *mut addrinfo);
    pub fn gai_strerror(errcode: c_int) -> *const c_char;
    pub fn socketpair(domain: c_int, type_: c_int, protocol: c_int, sv: *mut c_int) -> c_int;
    pub fn strlen(s: *const c_char) -> size_t;
    pub fn strnlen(s: *const c_char, maxlen: size_t) -> size_t;
    pub fn strerror_r(_: c_int, buf: *mut c_char, buflen: size_t) -> c_int;
    pub fn waitpid(pid: pid_t, status: *mut c_int, options: c_int) -> pid_t;
    pub fn killpg(pgrp: pid_t, sig: c_int) -> c_int;
    pub fn setpgid(pid: pid_t, pgid: pid_t) -> c_int;
    pub fn getpgrp() -> pid_t;
    pub fn getpgid(pid: pid_t) -> pid_t;
    pub fn getsid(pid: pid_t) -> pid_t;
    pub fn tcgetpgrp(fd: c_int) -> pid_t;
    pub fn tcsetpgrp(fd: c_int, pgrp: pid_t) -> c_int;
    // 2026-10-21 声明层去重：devmgr_lookup/attach、pty_alloc/query
    // 与 libsystem-sys(libsystem::api) 的声明重复且经 libc 路径零调用者，
    // 已删除——私有扩展接口只由 libSystem 自己的绑定层暴露。
    pub fn setsid() -> pid_t;
    pub fn setgroups(size: size_t, list: *const gid_t) -> c_int;
    // -- 用户管理面（libsystem 动态符号）：initgroups/getgrouplist 为
    //    group 文件扫描实现；crypt(3) 为 sha-crypt 后端（$5$/$6$）；
    //    close_range 暂返 ENOSYS（sudo-rs 自带回退分支）；utmpx 家族为
    //    musl 同款 no-op（本系统无 utmp 数据库）；getauxval 走初始栈。
    pub fn initgroups(user: *const c_char, group: gid_t) -> c_int;
    pub fn getgrouplist(user: *const c_char, base_gid: gid_t, groups: *mut gid_t, ngroups: *mut c_int) -> c_int;
    pub fn crypt(key: *const c_char, salt: *const c_char) -> *mut c_char;
    pub fn close_range(first: c_uint, last: c_uint, flags: c_int) -> c_int;
    pub fn getauxval(type_: c_ulong) -> c_ulong;
    pub fn cfgetispeed(termios_p: *const termios) -> c_uint;
    pub fn cfgetospeed(termios_p: *const termios) -> c_uint;
    pub fn openpty(amaster: *mut c_int, aslave: *mut c_int, name: *mut c_char, termp: *const termios, winp: *const winsize) -> c_int;
    pub fn posix_openpt(flags: c_int) -> c_int;
    pub fn grantpt(fd: c_int) -> c_int;
    pub fn unlockpt(fd: c_int) -> c_int;
    pub fn syslog(priority: c_int, format: *const c_char, ...) -> c_int;
    pub fn setutxent();
    pub fn endutxent();
    pub fn getutxent() -> *mut utmpx;
    pub fn pututxline(ut: *const utmpx) -> *mut utmpx;
    pub fn updwtmpx(file: *const c_char, ut: *const utmpx);
    pub fn execvp(file: *const c_char, argv: *const *const c_char) -> c_int;
    pub fn signal(signum: c_int, handler: sig_t) -> sig_t;
    pub fn chroot(path: *const c_char) -> c_int;
    pub fn pthread_attr_init(attr: *mut pthread_attr_t) -> c_int;
    pub fn pthread_attr_destroy(attr: *mut pthread_attr_t) -> c_int;
    pub fn pthread_attr_setstacksize(attr: *mut pthread_attr_t, stacksize: size_t) -> c_int;
    pub fn pthread_mutexattr_init(attr: *mut pthread_mutexattr_t) -> c_int;
    pub fn pthread_mutexattr_destroy(attr: *mut pthread_mutexattr_t) -> c_int;
    pub fn pthread_mutexattr_settype(attr: *mut pthread_mutexattr_t, type_: c_int) -> c_int;
    pub fn pthread_condattr_init(attr: *mut pthread_condattr_t) -> c_int;
    pub fn pthread_condattr_destroy(attr: *mut pthread_condattr_t) -> c_int;
    pub fn pthread_condattr_setclock(attr: *mut pthread_condattr_t, clock_id: clockid_t) -> c_int;
    pub fn pthread_mutex_trylock(mutex: *mut pthread_mutex_t) -> c_int;
    pub fn pthread_key_delete(key: pthread_key_t) -> c_int;
    pub fn pthread_cond_timedwait(cond: *mut pthread_cond_t, mutex: *mut pthread_mutex_t, abstime: *const timespec) -> c_int;
    // tty_col 为 FormaOS 私有扩展，2026-10-21 声明层去重：仅保留
    // libsystem-sys(libsystem::api) 一处声明。
}
