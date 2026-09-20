// FormaOS libc — std 编译所需的 POSIX 补充声明（新增 target_os=forma 适配）
macro_rules! impl_cc {
    ($t:ty) => {
        impl core::clone::Clone for $t {
            #[inline]
            fn clone(&self) -> Self { *self }
        }
        impl core::marker::Copy for $t {}
    };
}

// 这些符号是官方 std 的 unix/linux 分支在 forma target 下编译时引用的；
// 声明与官方 libc 平台分支同构，实现由运行期共享库 libsystem.so 提供（对标 macOS libSystem）。

use crate::{c_char, c_double, c_float, c_int, c_long, c_longlong, c_short, c_uchar, c_uint, c_ulong, c_ushort, c_void, clockid_t, dirent, dirent64, iovec, mode_t, off_t, passwd, pid_t, sa_family_t, siginfo_t, sighandler_t, sigset_t, size_t, sockaddr, socklen_t, ssize_t, stat, time_t, timespec, uid_t, gid_t};

// ---------- 常量 ----------

// errno
pub const EFAULT: c_int = 14;
pub const ENOTSUP: c_int = 95;
pub const ECHILD: c_int = 10;

// 文件模式

// 文件锁
pub const LOCK_SH: c_int = 1;
pub const LOCK_EX: c_int = 2;
pub const LOCK_NB: c_int = 4;
pub const LOCK_UN: c_int = 8;

// mmap
pub const MAP_ANON: c_int = 0x20;
pub const MAP_STACK: c_int = 0o1000200;

// socket
pub const MSG_NOSIGNAL: c_int = 0x4000;
pub const MSG_CTRUNC: c_int = 0x8;
pub const MSG_TRUNC: c_int = 0x20;
pub const MSG_EOR: c_int = 0x80;
pub const MSG_CMSG_CLOEXEC: c_int = 0x40000000;
pub const SO_PEERCRED: c_int = 17;
pub const SO_PASSCRED: c_int = 16;
pub const SO_NOSIGPIPE: c_int = 36;
pub const SCM_RIGHTS: c_int = 1;
pub const SCM_CREDENTIALS: c_int = 2;
pub const SOCK_CLOEXEC: c_int = 0o20000000;
pub const SOCK_SEQPACKET: c_int = 5;

// signal
pub const SS_DISABLE: c_int = 2;
pub const SIGSTKSZ: size_t = 8192;
pub const AT_MINSIGSTKSZ: c_ulong = 51;

// wait / signal 状态宏常量
pub const WEXITED: c_int = 0x00000004;
pub const CLD_EXITED: c_int = 1;
pub const CLD_KILLED: c_int = 2;
pub const CLD_DUMPED: c_int = 3;
pub const CLD_TRAPPED: c_int = 4;
pub const CLD_STOPPED: c_int = 5;
pub const CLD_CONTINUED: c_int = 6;

// statx
pub const STATX_TYPE: c_int = 0x00000001;
pub const STATX_MODE: c_int = 0x00000002;
pub const STATX_NLINK: c_int = 0x00000004;
pub const STATX_UID: c_int = 0x00000008;
pub const STATX_GID: c_int = 0x00000010;
pub const STATX_ATIME: c_int = 0x00000020;
pub const STATX_MTIME: c_int = 0x00000040;
pub const STATX_CTIME: c_int = 0x00000080;
pub const STATX_INO: c_int = 0x00000100;
pub const STATX_SIZE: c_int = 0x00000200;
pub const STATX_BLOCKS: c_int = 0x00000400;
pub const STATX_BASIC_STATS: c_uint = 0x000007ff;
pub const STATX_BTIME: c_uint = 0x00000800;

// 其他
pub const PIPE_BUF: size_t = 4096;
pub const IOV_MAX: c_int = 1024;
pub const UIO_MAXIOV: c_int = 1024;
pub const O_EXEC: c_int = 0o100000000;
pub const O_PATH: c_int = 0o10000000;
pub const O_SEARCH: c_int = 0o100000000;
pub const GRND_RANDOM: c_uint = 0;
pub const GRND_NONBLOCK: c_uint = 1;
pub const GRND_INSECURE: c_uint = 2;
pub const P_PIDFD: idtype_t = 3;
pub const PTHREAD_KEYS_MAX: c_int = 1024;
pub const POSIX_SPAWN_SETPGROUP: c_int = 0x02;
pub const POSIX_SPAWN_SETSID: c_int = 0x04;
pub const POSIX_SPAWN_SETSIGDEF: c_int = 0x10;

// ---------- 类型 ----------

#[repr(C)]
pub struct stack_t {
    pub ss_sp: *mut c_void,
    pub ss_flags: c_int,
    pub ss_size: size_t,
}
impl_cc!(stack_t);

#[repr(C)]
pub struct cmsghdr {
    pub cmsg_len: size_t,
    pub cmsg_level: c_int,
    pub cmsg_type: c_int,
}
impl_cc!(cmsghdr);

#[repr(C)]
pub struct msghdr {
    pub msg_name: *mut c_void,
    pub msg_namelen: socklen_t,
    pub msg_iov: *mut iovec,
    pub msg_iovlen: size_t,
    pub msg_control: *mut c_void,
    pub msg_controllen: size_t,
    pub msg_flags: c_int,
}
impl_cc!(msghdr);

#[repr(C)]
pub struct ucred {
    pub pid: pid_t,
    pub uid: uid_t,
    pub gid: gid_t,
}
impl_cc!(ucred);

#[repr(C)]
pub struct sockcred {
    pub sc_pid: pid_t,
    pub sc_uid: uid_t,
    pub sc_gid: gid_t,
}
impl_cc!(sockcred);

pub type idtype_t = c_uint;
pub type id_t = c_uint;

#[repr(C)]
pub struct statx_timestamp {
    pub tv_sec: c_longlong,
    pub tv_nsec: c_uint,
    pub __reserved: c_int,
}
impl_cc!(statx_timestamp);

#[repr(C)]
pub struct statx {
    pub stx_mask: u32,
    pub stx_blksize: u32,
    pub stx_attributes: u64,
    pub stx_nlink: u32,
    pub stx_uid: u32,
    pub stx_gid: u32,
    pub stx_mode: u16,
    pub __spare0: [u16; 1],
    pub stx_ino: u64,
    pub stx_size: u64,
    pub stx_blocks: u64,
    pub stx_attributes_mask: u64,
    pub stx_atime: statx_timestamp,
    pub stx_btime: statx_timestamp,
    pub stx_ctime: statx_timestamp,
    pub stx_mtime: statx_timestamp,
    pub stx_rdev_major: u32,
    pub stx_rdev_minor: u32,
    pub stx_dev_major: u32,
    pub stx_dev_minor: u32,
    pub stx_mnt_id: u64,
    pub __spare2: u64,
    pub __spare3: [u64; 12],
}
impl_cc!(statx);

#[repr(C)]
pub struct tm {
    pub tm_sec: c_int,
    pub tm_min: c_int,
    pub tm_hour: c_int,
    pub tm_mday: c_int,
    pub tm_mon: c_int,
    pub tm_year: c_int,
    pub tm_wday: c_int,
    pub tm_yday: c_int,
    pub tm_isdst: c_int,
    pub tm_gmtoff: c_long,
    pub tm_zone: *const c_char,
}
impl_cc!(tm);

#[repr(C)]
pub struct posix_spawn_file_actions_t {
    _unused: [u8; 0],
}
impl_cc!(posix_spawn_file_actions_t);

#[repr(C)]
pub struct posix_spawnattr_t {
    _unused: [u8; 0],
}
impl_cc!(posix_spawnattr_t);

// ---------- 函数声明（实现由 libsystem.so 提供） ----------

extern "C" {
    pub fn fchmodat(dirfd: c_int, pathname: *const c_char, mode: mode_t, flags: c_int) -> c_int;
    pub fn fdatasync(fd: c_int) -> c_int;
    pub fn flock(fd: c_int, operation: c_int) -> c_int;
    pub fn fstatat64(dirfd: c_int, pathname: *const c_char, statbuf: *mut crate::stat64, flags: c_int) -> c_int;
    pub fn link(oldpath: *const c_char, newpath: *const c_char) -> c_int;
    pub fn open64(path: *const c_char, flag: c_int, ...) -> c_int;
    pub fn pause() -> c_int;
    pub fn prctl(option: c_int, ...) -> c_int;
    pub fn preadv(fd: c_int, iov: *const iovec, iovcnt: c_int, offset: off_t) -> ssize_t;
    pub fn pwritev(fd: c_int, iov: *const iovec, iovcnt: c_int, offset: off_t) -> ssize_t;
    pub fn readdir(dirp: *mut c_void) -> *mut dirent;
    pub fn readdir64(dirp: *mut c_void) -> *mut dirent64;
    pub fn sched_getaffinity(pid: pid_t, cpusetsize: size_t, cpuset: *mut cpu_set_t) -> c_int;
    pub fn statx(dirfd: c_int, pathname: *const c_char, flags: c_int, mask: c_uint, statxbuf: *mut statx) -> c_int;
    pub fn confstr(name: c_int, buf: *mut c_char, len: size_t) -> size_t;
    pub fn usleep(usecs: u32) -> c_int;
    pub fn memalign(alignment: size_t, size: size_t) -> *mut c_void;
    pub fn mktime(tm: *mut tm) -> time_t;
    pub fn getauxval(type_: c_ulong) -> c_ulong;
    pub fn getentropy(buf: *mut c_void, buflen: size_t) -> c_int;
    pub fn splice(fd_in: c_int, off_in: *mut off_t, fd_out: c_int, off_out: *mut off_t, len: size_t, flags: c_uint) -> ssize_t;
    pub fn sendfile(out_fd: c_int, in_fd: c_int, offset: *mut off_t, count: size_t) -> ssize_t;
    pub fn sendfile64(out_fd: c_int, in_fd: c_int, offset: *mut off_t, count: size_t) -> ssize_t;
    pub fn mmap64(addr: *mut c_void, length: size_t, prot: c_int, flags: c_int, fd: c_int, offset: off_t) -> *mut c_void;
    pub fn lseek64(fd: c_int, offset: off_t, whence: c_int) -> off_t;
    pub fn ftruncate64(fd: c_int, length: off_t) -> c_int;
    pub fn fstat64(fd: c_int, statbuf: *mut crate::stat64) -> c_int;
    pub fn stat64(path: *const c_char, statbuf: *mut crate::stat64) -> c_int;
    pub fn lstat64(path: *const c_char, statbuf: *mut crate::stat64) -> c_int;
    pub fn pread64(fd: c_int, buf: *mut c_void, count: size_t, offset: off_t) -> ssize_t;
    pub fn pwrite64(fd: c_int, buf: *const c_void, count: size_t, offset: off_t) -> ssize_t;
    pub fn openat64(dirfd: c_int, pathname: *const c_char, flags: c_int, ...) -> c_int;
    pub fn sigaltstack(ss: *const stack_t, old_ss: *mut stack_t) -> c_int;
    pub fn waitid(idtype: idtype_t, id: id_t, infop: *mut siginfo_t, options: c_int) -> c_int;
    pub fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
    pub fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    pub fn dlclose(handle: *mut c_void) -> c_int;
    pub fn dlerror() -> *mut c_char;
    pub fn accept4(sockfd: c_int, addr: *mut sockaddr, addrlen: *mut socklen_t, flags: c_int) -> c_int;
    pub fn sendmsg(sockfd: c_int, msg: *const msghdr, flags: c_int) -> ssize_t;
    pub fn recvmsg(sockfd: c_int, msg: *mut msghdr, flags: c_int) -> ssize_t;
}

// ---------- 内联宏函数（对标官方 libc 的宏/内联实现） ----------

#[inline]
pub unsafe fn CMSG_FIRSTHDR(mhdr: *const msghdr) -> *mut cmsghdr {
    if (*mhdr).msg_controllen < core::mem::size_of::<cmsghdr>() as size_t {
        core::ptr::null_mut()
    } else {
        (*mhdr).msg_control as *mut cmsghdr
    }
}

#[inline]
pub unsafe fn CMSG_NXTHDR(mhdr: *const msghdr, cmsg: *const cmsghdr) -> *mut cmsghdr {
    let next = (cmsg as *mut u8).add(cmsg_alignment_next((*cmsg).cmsg_len)) as *mut cmsghdr;
    let max = ((*mhdr).msg_control as *mut u8).add((*mhdr).msg_controllen) as *mut cmsghdr;
    if next < max as *mut cmsghdr {
        next
    } else {
        core::ptr::null_mut()
    }
}

#[inline]
const fn cmsg_alignment_next(len: size_t) -> size_t {
    (len + core::mem::size_of::<size_t>() - 1) & !(core::mem::size_of::<size_t>() - 1)
}

#[inline]
pub unsafe fn CMSG_DATA(cmsg: *const cmsghdr) -> *mut c_uchar {
    (cmsg as *mut u8).add(cmsg_alignment_next(core::mem::size_of::<cmsghdr>() as size_t)) as *mut c_uchar
}

#[inline]
pub const unsafe fn CMSG_SPACE(length: c_uint) -> c_uint {
    (cmsg_alignment_next(core::mem::size_of::<cmsghdr>() as size_t) + cmsg_alignment_next(length as usize)) as c_uint
}

#[inline]
pub const unsafe fn CMSG_LEN(length: c_uint) -> c_uint {
    (cmsg_alignment_next(core::mem::size_of::<cmsghdr>() as size_t) + length as usize) as c_uint
}

// wait 状态宏
#[inline]
pub const fn WIFEXITED(status: c_int) -> bool {
    (status & 0x7f) == 0
}

#[inline]
pub const fn WIFSIGNALED(status: c_int) -> bool {
    ((status & 0x7f) + 1) as i8 >= 2
}

#[inline]
pub const fn WIFSTOPPED(status: c_int) -> bool {
    (status & 0xff) == 0x7f
}

#[inline]
pub const fn WIFCONTINUED(status: c_int) -> bool {
    (status & 0xffff) == 0xffff
}

#[inline]
pub const fn WEXITSTATUS(status: c_int) -> c_int {
    (status >> 8) & 0xff
}

#[inline]
pub const fn WTERMSIG(status: c_int) -> c_int {
    status & 0x7f
}

#[inline]
pub const fn WSTOPSIG(status: c_int) -> c_int {
    (status >> 8) & 0xff
}

// -- CPU affinity（std 的 sys/pal/unix/thread 需要）--
#[repr(C)]
pub struct cpu_set_t {
    bits: [c_ulong; 16],
}
impl_cc!(cpu_set_t);

#[inline]
pub fn CPU_COUNT(cpuset: &cpu_set_t) -> c_int {
    let mut count: usize = 0;
    for w in cpuset.bits.iter() {
        count += w.count_ones() as usize;
    }
    count as c_int
}

// -- 常量（Linux ABI 值，与官方 libc 一致）--
pub const TCP_DEFER_ACCEPT: c_int = 9;
pub const SO_MARK: c_int = 36;
pub const SYS_statx: c_long = 332;
pub const SYS_copy_file_range: c_long = 326;

// -- 类型 --
pub type loff_t = c_longlong;

// -- extern 声明（实现由运行期 libsystem.so 提供）--
extern "C" {
    pub fn memcpy(dest: *mut c_void, src: *const c_void, n: size_t) -> *mut c_void;
    pub fn res_init() -> c_int;
    pub fn pthread_getattr_np(native: crate::pthread_t, attr: *mut crate::pthread_attr_t) -> c_int;
    pub fn pthread_attr_getstack(attr: *mut crate::pthread_attr_t, stackaddr: *mut *mut c_void, stacksize: *mut size_t) -> c_int;
    pub fn pthread_attr_getguardsize(attr: *mut crate::pthread_attr_t, guardsize: *mut size_t) -> c_int;
    pub fn posix_spawnp(pid: *mut pid_t, path: *const c_char, file_actions: *const posix_spawn_file_actions_t, attrp: *const posix_spawnattr_t, argv: *const *mut c_char, envp: *const *mut c_char) -> c_int;
    pub fn posix_spawn_file_actions_init(file_actions: *mut posix_spawn_file_actions_t) -> c_int;
    pub fn posix_spawn_file_actions_destroy(file_actions: *mut posix_spawn_file_actions_t) -> c_int;
    pub fn posix_spawn_file_actions_adddup2(file_actions: *mut posix_spawn_file_actions_t, fd: c_int, newfd: c_int) -> c_int;
    pub fn posix_spawnattr_init(attr: *mut posix_spawnattr_t) -> c_int;
    pub fn posix_spawnattr_destroy(attr: *mut posix_spawnattr_t) -> c_int;
    pub fn posix_spawnattr_setflags(attr: *mut posix_spawnattr_t, flags: c_short) -> c_int;
    pub fn posix_spawnattr_setpgroup(attr: *mut posix_spawnattr_t, pgroup: pid_t) -> c_int;
    pub fn posix_spawnattr_setsigdefault(attr: *mut posix_spawnattr_t, sigdefault: *const sigset_t) -> c_int;
}
