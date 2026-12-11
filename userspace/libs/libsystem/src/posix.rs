// FormaOS libSystem POSIX.1 libc supplement.
//
// FormaOS's own POSIX surface: the in-tree counterpart of what macOS ships
// inside libSystem. ABI constants/types/extern prototypes live in the `libc`
// crate's `target_os = "forma"` platform (the single source of truth); only
// function implementations belong here. Operations backed by the kernel are
// forwarded through the syscall layer; sendmsg/recvmsg/sendfile/splice/
// mkfifo/timer 族等均已在用户态或内核上真实现。剩余诚实错误码:
// setpriority 的 PRIO_PGRP/PRIO_USER(EINVAL)、pshared 信号量(ENOSYS)、
// 设备号 mknod(ENODEV)。
// This is NOT a Linux emulation layer.

use crate::*;
use crate::impl_x86_64::posix_error;

#[inline]
fn posix_error_ssize(errno: c_int) -> ssize_t {
    posix_error(errno) as ssize_t
}
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, Ordering};
include!("macros.rs");

pub const AT_EACCESS: c_int = 0x200;
pub const AT_SYMLINK_FOLLOW: c_int = 0x400;
pub const O_DSYNC: c_int = 0o10000;
pub const O_NOCTTY: c_int = 0o400;
pub const O_ASYNC: c_int = 0o20000;
pub const O_NDELAY: c_int = O_NONBLOCK;
pub const POLLPRI: c_short = 0x0002;
pub const POLLRDBAND: c_short = 0x0080;
pub const POLLWRBAND: c_short = 0x0200;
pub type nfds_t = c_ulong;
pub type fsblkcnt_t = c_ulong;
pub type fsfilcnt_t = c_ulong;
pub type nl_item = c_int;
pub const LC_TIME: c_int = 2;
pub const LC_COLLATE: c_int = 3;
pub const ABMON_1: nl_item = 0x2000e;
pub const ABMON_2: nl_item = 0x2000f;
pub const ABMON_3: nl_item = 0x20010;
pub const ABMON_4: nl_item = 0x20011;
pub const ABMON_5: nl_item = 0x20012;
pub const ABMON_6: nl_item = 0x20013;
pub const ABMON_7: nl_item = 0x20014;
pub const ABMON_8: nl_item = 0x20015;
pub const ABMON_9: nl_item = 0x20016;
pub const ABMON_10: nl_item = 0x20017;
pub const ABMON_11: nl_item = 0x20018;
pub const ABMON_12: nl_item = 0x20019;
pub const D_T_FMT: nl_item = 0x20028;
pub const F_RDLCK: c_short = 0;
pub const F_WRLCK: c_short = 1;
pub const F_UNLCK: c_short = 2;
pub const F_SETLK: c_int = 6;
pub const F_SETLKW: c_int = 7;
pub const F_GETLK: c_int = 5;
pub const WUNTRACED: c_int = 2;
pub const WCONTINUED: c_int = 8;
pub const WEXITED: c_int = 4;
pub const WSTOPPED: c_int = 2;
pub const WNOWAIT: c_int = 0x0100_0000;
pub const LOCK_SH: c_int = 1;
pub const LOCK_EX: c_int = 2;
pub const LOCK_NB: c_int = 4;
pub const LOCK_UN: c_int = 8;
pub const ST_RDONLY: c_ulong = 1;
pub const ST_NOSUID: c_ulong = 2;
pub const POSIX_FADV_NORMAL: c_int = 0;
pub const POSIX_FADV_RANDOM: c_int = 1;
pub const POSIX_FADV_SEQUENTIAL: c_int = 2;
pub const POSIX_FADV_WILLNEED: c_int = 3;
pub const POSIX_FADV_DONTNEED: c_int = 4;
pub const POSIX_FADV_NOREUSE: c_int = 5;
pub const FALLOC_FL_KEEP_SIZE: c_int = 0x01;
pub const FALLOC_FL_PUNCH_HOLE: c_int = 0x02;
pub const FALLOC_FL_NO_HIDE_STALE: c_int = 0x04;
pub const FALLOC_FL_COLLAPSE_RANGE: c_int = 0x08;
pub const FALLOC_FL_ZERO_RANGE: c_int = 0x10;
pub const FALLOC_FL_INSERT_RANGE: c_int = 0x20;
pub const FALLOC_FL_UNSHARE_RANGE: c_int = 0x40;
pub const RTLD_DEFAULT: *mut c_void = core::ptr::null_mut();

// Additional errno values used by the POSIX surface. The kernel returns only a
// subset until the corresponding facilities land.
pub const EADV: c_int = 68;
pub const EAFNOSUPPORT: c_int = 97;
pub const EALREADY: c_int = 114;
pub const EBADE: c_int = 52;
pub const EBADFD: c_int = 77;
pub const EBADMSG: c_int = 74;
pub const EBADR: c_int = 53;
pub const EBADRQC: c_int = 56;
pub const EBADSLT: c_int = 57;
pub const EBFONT: c_int = 59;
pub const ECANCELED: c_int = 125;
pub const ECHILD: c_int = 10;
pub const ECHRNG: c_int = 44;
pub const ECOMM: c_int = 70;
pub const EDEADLOCK: c_int = EDEADLK;
pub const EDESTADDRREQ: c_int = 89;
pub const EDOM: c_int = 33;
pub const EDOTDOT: c_int = 73;
pub const EFAULT: c_int = 14;
pub const EHOSTDOWN: c_int = 112;
pub const EHWPOISON: c_int = 133;
pub const EIDRM: c_int = 43;
pub const EILSEQ: c_int = 84;
pub const EISNAM: c_int = 120;
pub const EKEYEXPIRED: c_int = 127;
pub const EKEYREJECTED: c_int = 129;
pub const EKEYREVOKED: c_int = 128;
pub const EL2HLT: c_int = 51;
pub const EL2NSYNC: c_int = 45;
pub const EL3HLT: c_int = 46;
pub const EL3RST: c_int = 47;
pub const ELIBACC: c_int = 79;
pub const ELIBBAD: c_int = 80;
pub const ELIBEXEC: c_int = 83;
pub const ELIBMAX: c_int = 82;
pub const ELIBSCN: c_int = 81;
pub const ELNRNG: c_int = 48;
pub const EMEDIUMTYPE: c_int = 124;
pub const EMSGSIZE: c_int = 90;
pub const EMULTIHOP: c_int = 72;
pub const ENAVAIL: c_int = 119;
pub const ENETRESET: c_int = 102;
pub const ENOANO: c_int = 55;
pub const ENOBUFS: c_int = 105;
pub const ENODATA: c_int = 61;
pub const ENOKEY: c_int = 126;
pub const ENOLINK: c_int = 67;
pub const ENOMEDIUM: c_int = 123;
pub const ENOMSG: c_int = 42;
pub const ENONET: c_int = 64;
pub const ENOPKG: c_int = 65;
pub const ENOPROTOOPT: c_int = 92;
pub const ENOSR: c_int = 63;
pub const ENOSTR: c_int = 60;
pub const ENOTRECOVERABLE: c_int = 131;
pub const ENOTSOCK: c_int = 88;
pub const ENOTSUP: c_int = EOPNOTSUPP;
pub const ENOTUNIQ: c_int = 76;
pub const EOWNERDEAD: c_int = 130;
pub const EPFNOSUPPORT: c_int = 96;
pub const EPROTO: c_int = 71;
pub const EPROTONOSUPPORT: c_int = 93;
pub const EPROTOTYPE: c_int = 91;
pub const EREMOTE: c_int = 66;
pub const EREMOTEIO: c_int = 121;
pub const ERESTART: c_int = 85;
pub const ERFKILL: c_int = 132;
pub const ESHUTDOWN: c_int = 108;
pub const ESOCKTNOSUPPORT: c_int = 94;
pub const ESRMNT: c_int = 69;
pub const ESTRPIPE: c_int = 86;
pub const ETIME: c_int = 62;
pub const EUCLEAN: c_int = 117;
pub const EUNATCH: c_int = 49;
pub const EUSERS: c_int = 87;
pub const EXFULL: c_int = 54;
pub const ENOCSI: c_int = 50;
pub const ENODEV: c_int = 19;
pub const ENOEXEC: c_int = 8;
pub const ENOLCK: c_int = 37;
pub const ENOTBLK: c_int = 15;
pub const ENOTNAM: c_int = 118;
pub const EOVERFLOW: c_int = 75;
pub const EREMCHG: c_int = 78;
pub const ETOOMANYREFS: c_int = 109;
pub const O_DIRECT: c_int = 0o40000;
pub const O_TMPFILE: c_int = 0o20200000;
pub const PRIO_PROCESS: c_int = 0;
pub const PRIO_PGRP: c_int = 1;
pub const PRIO_USER: c_int = 2;
pub const F_GETPIPE_SZ: c_int = 1032;
pub const F_SETPIPE_SZ: c_int = 1031;
pub const TCSADRAIN: c_int = 1;
pub const TCSAFLUSH: c_int = 2;
pub const TCIFLUSH: c_int = 0;
pub const TCOFLUSH: c_int = 1;
pub const TCIOFLUSH: c_int = 2;
pub const TCOOFF: c_int = 0;
pub const TCOON: c_int = 1;
pub const TCIOFF: c_int = 2;
pub const TCION: c_int = 3;
pub const VEOF: cc_t = 4;
pub const VEOL: cc_t = 11;
pub const VEOL2: cc_t = 16;
pub const VERASE: cc_t = 2;
pub const VWERASE: cc_t = 14;
pub const VKILL: cc_t = 3;
pub const VREPRINT: cc_t = 12;
pub const VINTR: cc_t = 0;
pub const VQUIT: cc_t = 1;
pub const VSUSP: cc_t = 10;
pub const VSTART: cc_t = 8;
pub const VSTOP: cc_t = 9;
pub const VLNEXT: cc_t = 15;
pub const VDISCARD: cc_t = 13;
pub const VTIME: cc_t = 5;
pub const VMIN: cc_t = 6;
pub const VSWTC: cc_t = 7;
pub const TCSANOW: c_int = 0;
pub const CLOCK_PROCESS_CPUTIME_ID: clockid_t = 2;
pub const CLOCK_THREAD_CPUTIME_ID: clockid_t = 3;
pub const SIGPWR: c_int = 30;
pub const SIGSTKFLT: c_int = 16;
pub const SA_NOCLDSTOP: c_int = 0x0000_0001;
pub const SA_NOCLDWAIT: c_int = 0x0000_0002;
pub const SA_SIGINFO: c_int = 0x0000_0004;
pub const SA_ONSTACK: c_int = 0x0800_0000;
pub const SA_RESTART: c_int = 0x1000_0000;
pub const SA_NODEFER: c_int = 0x4000_0000;
pub const SA_RESETHAND: c_int = 0x8000_0000u32 as c_int;
pub const SIGEV_SIGNAL: c_int = 0;
/// 由库线程执行 `sigev_notify_function(sigev_value)`。
pub const SIGEV_THREAD: c_int = 2;
pub const SIGEV_NONE: c_int = 1;
pub const PIPE_BUF: usize = 4096;
pub const P_ALL: c_int = 0;
pub const P_PID: c_int = 1;
pub const P_PGID: c_int = 2;
pub const CLD_EXITED: c_int = 1;
pub const CLD_KILLED: c_int = 2;
pub const CLD_DUMPED: c_int = 3;
pub const CLD_TRAPPED: c_int = 4;
pub const CLD_STOPPED: c_int = 5;
pub const CLD_CONTINUED: c_int = 6;
pub const RLIMIT_CORE: c_uint = 4;
pub const RLIMIT_RSS: c_uint = 5;
pub const RLIMIT_MEMLOCK: c_uint = 8;
pub const RLIMIT_AS: c_uint = 9;
pub const RLIMIT_LOCKS: c_uint = 10;
pub const RLIMIT_SIGPENDING: c_uint = 11;
pub const RLIMIT_MSGQUEUE: c_uint = 12;
pub const RLIMIT_NICE: c_uint = 13;
pub const RLIMIT_RTPRIO: c_uint = 14;
pub const RLIMIT_RTTIME: c_uint = 15;
pub const TCGETS: c_ulong = 0x5401;
pub const TCSETS: c_ulong = 0x5402;
pub const TCSETSW: c_ulong = 0x5403;
pub const TCSETSF: c_ulong = 0x5404;
pub const TIOCGPGRP: c_ulong = 0x540F;
pub const TIOCGWINSZ: c_ulong = 0x5413;
pub const TIOCSWINSZ: c_ulong = 0x5414;
pub const TIOCSCTTY: c_ulong = 0x540E;
pub const TIOCEXCL: c_ulong = 0x540C;
pub const TIOCNXCL: c_ulong = 0x540D;
pub const IGNBRK: tcflag_t = 0x0001;
pub const BRKINT: tcflag_t = 0x0002;
pub const IGNPAR: tcflag_t = 0x0004;
pub const PARMRK: tcflag_t = 0x0008;
pub const INPCK: tcflag_t = 0x0010;
pub const ISTRIP: tcflag_t = 0x0020;
pub const IXON: tcflag_t = 0x0400;
pub const IXANY: tcflag_t = 0x0800;
pub const IXOFF: tcflag_t = 0x1000;
pub const IMAXBEL: tcflag_t = 0x2000;
pub const IUTF8: tcflag_t = 0x4000;
pub const ICRNL: tcflag_t = 0x0100;
pub const OPOST: tcflag_t = 0x0001;
pub const CS8: tcflag_t = 0x0300;
pub const ISIG: tcflag_t = 0x0001;
pub const ICANON: tcflag_t = 0x0002;
pub const ECHO: tcflag_t = 0x0008;
pub const CMSPAR: tcflag_t = 0x40000000;
pub const ECHOE: tcflag_t = 0x0010;
pub const ECHOK: tcflag_t = 0x0020;
pub const ECHONL: tcflag_t = 0x0040;
pub const NOFLSH: tcflag_t = 0x0080;
pub const TOSTOP: tcflag_t = 0x0100;
pub const ECHOCTL: tcflag_t = 0x0200;
pub const ECHOPRT: tcflag_t = 0x0400;
pub const ECHOKE: tcflag_t = 0x0800;
pub const FLUSHO: tcflag_t = 0x1000;
pub const PENDIN: tcflag_t = 0x4000;
pub const IEXTEN: tcflag_t = 0x8000;
pub const EXTPROC: tcflag_t = 0x10000;
pub const B0: speed_t = 0;
pub const B50: speed_t = 1;
pub const B75: speed_t = 2;
pub const B110: speed_t = 3;
pub const B134: speed_t = 4;
pub const B150: speed_t = 5;
pub const B200: speed_t = 6;
pub const B300: speed_t = 7;
pub const B600: speed_t = 8;
pub const B1200: speed_t = 9;
pub const B1800: speed_t = 10;
pub const B2400: speed_t = 11;
pub const B4800: speed_t = 12;
pub const B9600: speed_t = 13;
pub const B19200: speed_t = 14;
pub const B38400: speed_t = 15;
pub const B57600: speed_t = 16;
pub const B115200: speed_t = 17;
pub const B230400: speed_t = 18;
pub const B460800: speed_t = 19;
pub const B500000: speed_t = 20;
pub const B576000: speed_t = 21;
pub const B921600: speed_t = 22;
pub const B1000000: speed_t = 23;
pub const B1152000: speed_t = 24;
pub const B1500000: speed_t = 25;
pub const B2000000: speed_t = 26;
pub const B2500000: speed_t = 27;
pub const B3000000: speed_t = 28;
pub const B3500000: speed_t = 29;
pub const B4000000: speed_t = 30;
pub const INLCR: tcflag_t = 0x0040;
pub const IGNCR: tcflag_t = 0x0080;
pub const IUCLC: tcflag_t = 0x0200;
pub const OLCUC: tcflag_t = 0x0002;
pub const ONLCR: tcflag_t = 0x0004;
pub const OCRNL: tcflag_t = 0x0008;
pub const ONOCR: tcflag_t = 0x0010;
pub const ONLRET: tcflag_t = 0x0020;
pub const OFILL: tcflag_t = 0x0040;
pub const OFDEL: tcflag_t = 0x0080;
pub const NLDLY: tcflag_t = 0x0100;
pub const NL0: tcflag_t = 0x0000;
pub const NL1: tcflag_t = 0x0100;
pub const CRDLY: tcflag_t = 0x0600;
pub const CR0: tcflag_t = 0x0000;
pub const CR1: tcflag_t = 0x0200;
pub const CR2: tcflag_t = 0x0400;
pub const CR3: tcflag_t = 0x0600;
pub const TABDLY: tcflag_t = 0x1800;
pub const TAB0: tcflag_t = 0x0000;
pub const TAB1: tcflag_t = 0x0800;
pub const TAB2: tcflag_t = 0x1000;
pub const TAB3: tcflag_t = 0x1800;
pub const XTABS: tcflag_t = TAB3;
pub const BSDLY: tcflag_t = 0x2000;
pub const BS0: tcflag_t = 0x0000;
pub const BS1: tcflag_t = 0x2000;
pub const FFDLY: tcflag_t = 0x8000;
pub const FF0: tcflag_t = 0x0000;
pub const FF1: tcflag_t = 0x8000;
pub const VTDLY: tcflag_t = 0x4000;
pub const VT0: tcflag_t = 0x0000;
pub const VT1: tcflag_t = 0x4000;
pub const CSIZE: tcflag_t = 0x0030;
pub const CS5: tcflag_t = 0x0000;
pub const CS6: tcflag_t = 0x0010;
pub const CS7: tcflag_t = 0x0020;
pub const CSTOPB: tcflag_t = 0x0040;
pub const CREAD: tcflag_t = 0x0080;
pub const PARENB: tcflag_t = 0x0100;
pub const PARODD: tcflag_t = 0x0200;
pub const HUPCL: tcflag_t = 0x0400;
pub const CLOCAL: tcflag_t = 0x0800;
pub const CRTSCTS: tcflag_t = 0x80000000;

#[repr(C)]
pub struct termios {
    pub c_iflag: tcflag_t,
    pub c_oflag: tcflag_t,
    pub c_cflag: tcflag_t,
    pub c_lflag: tcflag_t,
    pub c_line: cc_t,
    pub c_cc: [cc_t; NCCS],
    pub c_ispeed: speed_t,
    pub c_ospeed: speed_t,
}
impl_copy_clone!(termios);

#[repr(C)]
pub struct flock {
    pub l_type: c_short,
    pub l_whence: c_short,
    pub l_start: off_t,
    pub l_len: off_t,
    pub l_pid: pid_t,
}
impl_copy_clone!(flock);

#[repr(C)]
pub struct statfs {
    pub f_type: c_long,
    pub f_bsize: c_long,
    pub f_blocks: c_ulong,
    pub f_bfree: c_ulong,
    pub f_bavail: c_ulong,
    pub f_files: c_ulong,
    pub f_ffree: c_ulong,
    pub f_fsid: fsid_t,
    pub f_namelen: c_long,
    pub f_frsize: c_long,
    pub f_flags: c_long,
    pub f_spare: [c_long; 4],
}
impl_copy_clone!(statfs);

#[repr(C)]
pub struct statvfs {
    pub f_bsize: c_ulong,
    pub f_frsize: c_ulong,
    pub f_blocks: c_ulong,
    pub f_bfree: c_ulong,
    pub f_bavail: c_ulong,
    pub f_files: c_ulong,
    pub f_ffree: c_ulong,
    pub f_favail: c_ulong,
    pub f_fsid: c_ulong,
    pub f_flag: c_ulong,
    pub f_namemax: c_ulong,
    pub __f_spare: [c_int; 6],
}
impl_copy_clone!(statvfs);


#[no_mangle]
pub extern "C" fn seekdir(_: *mut DIR, _: c_long) {}

#[no_mangle]
pub extern "C" fn statfs(_: *const c_char, out: *mut statfs) -> c_int {
    if out.is_null() { return -EFAULT; }
    unsafe {
        let o = &mut *out;
        o.f_type = 0x464f524d; // "FORM"
        o.f_bsize = 4096;
        o.f_frsize = 4096;
        o.f_blocks = 0;
        o.f_bfree = 0;
        o.f_bavail = 0;
        o.f_files = 0;
        o.f_ffree = 0;
        o.f_fsid = unsafe { core::mem::zeroed() };
        o.f_namelen = 255;
        o.f_flags = 0;
        o.f_spare = [0; 4];
    }
    0
}
#[no_mangle]
pub extern "C" fn fstatfs(_: c_int, out: *mut statfs) -> c_int { statfs(core::ptr::null(), out) }
#[no_mangle]
pub extern "C" fn statvfs(_: *const c_char, out: *mut statvfs) -> c_int {
    if out.is_null() { return -EFAULT; }
    unsafe {
        let o = &mut *out;
        o.f_bsize = 4096;
        o.f_frsize = 4096;
        o.f_blocks = 0;
        o.f_bfree = 0;
        o.f_bavail = 0;
        o.f_files = 0;
        o.f_ffree = 0;
        o.f_favail = 0;
        o.f_fsid = unsafe { core::mem::zeroed() };
        o.f_flag = 0;
        o.f_namemax = 255;
        o.__f_spare = [0; 6];
    }
    0
}
#[no_mangle]
pub extern "C" fn fstatvfs(_: c_int, out: *mut statvfs) -> c_int { statvfs(core::ptr::null(), out) }
#[no_mangle]
pub extern "C" fn fdatasync(fd: c_int) -> c_int { fsync(fd) }
#[no_mangle]
pub extern "C" fn sync() {}
#[no_mangle]
pub extern "C" fn flock(fd: c_int, op: c_int) -> c_int {
    // 存量修复:假成功 → 真 syscall(内核 flock(2) 已实现;close 释放
    // 语义本轮已修)。
    (unsafe { crate::impl_x86_64::errno_wrap(crate::impl_x86_64::syscall2(SYS_flock, fd as u64, op as u64)) }) as c_int
}
#[no_mangle]
pub extern "C" fn posix_fadvise(_: c_int, _: off_t, _: off_t, _: c_int) -> c_int { 0 }
#[no_mangle]
pub extern "C" fn posix_fallocate(_: c_int, _: off_t, _: off_t) -> c_int { 0 }
#[no_mangle]
pub extern "C" fn dup3(oldfd: c_int, newfd: c_int, flags: c_int) -> c_int {
    if oldfd == newfd || flags & !O_CLOEXEC != 0 { return -EINVAL; }
    let fd = dup2(oldfd, newfd);
    if fd < 0 { return fd; }
    if flags & O_CLOEXEC != 0 {
        let ret = unsafe { fcntl(fd, F_SETFD, FD_CLOEXEC as c_ulong) };
        if ret < 0 { return ret; }
    }
    fd
}

#[no_mangle]
pub extern "C" fn preadv(fd: c_int, iov: *const iovec, iovcnt: c_int, mut offset: off_t) -> ssize_t {
    if iovcnt < 0 { return -EINVAL as ssize_t; }
    let mut total = 0usize;
    for index in 0..iovcnt as usize {
        let entry = unsafe { &*iov.add(index) };
        let n = pread(fd, entry.iov_base as *mut c_void, entry.iov_len, offset);
        if n < 0 { return if total == 0 { n } else { total as ssize_t }; }
        total += n as usize;
        offset += n as off_t;
        if n as usize != entry.iov_len { break; }
    }
    total as ssize_t
}

#[no_mangle]
pub extern "C" fn pwritev(fd: c_int, iov: *const iovec, iovcnt: c_int, mut offset: off_t) -> ssize_t {
    if iovcnt < 0 { return -EINVAL as ssize_t; }
    let mut total = 0usize;
    for index in 0..iovcnt as usize {
        let entry = unsafe { &*iov.add(index) };
        let n = pwrite(fd, entry.iov_base as *const c_void, entry.iov_len, offset);
        if n < 0 { return if total == 0 { n } else { total as ssize_t }; }
        total += n as usize;
        offset += n as off_t;
        if n as usize != entry.iov_len { break; }
    }
    total as ssize_t
}

// -- 进程优先级 --
// nice ∈ [-20,19] 映射到内核线程优先级带 prio = 20 - nice ∈ [1,40]
// (band 号越大优先级越高;经典 nice 区间落在 1..=40 低带,不与
// 实时/媒体高带冲突)。内核 sched_setparam/getparam 作用于线程,
// 这里取当前线程(POSIX 进程级语义的单线程进程下完全等价)。
// PRIO_PGRP / PRIO_USER 无进程组/用户枚举面,返 EINVAL。
const NICE_MIN: c_int = -20;
const NICE_MAX: c_int = 19;

#[no_mangle]
pub extern "C" fn nice(inc: c_int) -> c_int {
    let cur = getpriority(PRIO_PROCESS, 0);
    if cur < 0 { return -1; }
    let want = (cur + inc).clamp(NICE_MIN, NICE_MAX);
    // SUSv2/glibc 语义:成功返回新 nice 值。
    if setpriority(PRIO_PROCESS, 0, want) < 0 { -1 } else { want }
}
#[no_mangle]
pub extern "C" fn getpriority(which: c_int, who: c_int) -> c_int {
    if which != PRIO_PROCESS { return posix_error(EINVAL); }
    if who != 0 && who != unsafe { getpid() } { return posix_error(EACCES); }
    let mut prio: c_int = 0;
    let tid = unsafe { gettid() };
    let r = unsafe { crate::impl_x86_64::sched_getparam(tid, &mut prio) };
    if r < 0 { return -1; }
    // Linux 语义:成功返回 nice(可为 -1),调用方须清 errno 后判 -1。
    set_errno(0);
    20 - prio.clamp(1, 40)
}
#[no_mangle]
pub extern "C" fn setpriority(which: c_int, who: c_int, nice_val: c_int) -> c_int {
    if which != PRIO_PROCESS { return posix_error(EINVAL); }
    if !(NICE_MIN..=NICE_MAX).contains(&nice_val) { return posix_error(EINVAL); }
    if who != 0 && who != unsafe { getpid() } { return posix_error(EACCES); }
    let band = (20 - nice_val) as u64;
    let tid = unsafe { gettid() } as u64;
    let r = unsafe { crate::impl_x86_64::syscall2(crate::abi::SYS_SCHED_SETPARAM as c_ulong, tid, band) };
    if r < 0 { return posix_error((-r) as c_int); }
    0
}
#[no_mangle]
pub extern "C" fn waitid(_: c_int, _: c_uint, _: *mut siginfo_t, _: c_int) -> c_int {
    posix_error(ECHILD)
}
#[no_mangle]
pub extern "C" fn sethostname(name: *const c_char, len: size_t) -> c_int {
    if name.is_null() {
        return posix_error(EINVAL);
    }
    let s = unsafe { core::slice::from_raw_parts(name as *const u8, len) };
    match crate::system::set_hostname(s) {
        0 => 0,
        e => posix_error(-e),
    }
}
#[no_mangle]
pub extern "C" fn setdomainname(_: *const c_char, _: size_t) -> c_int {
    posix_error(EPERM)
}


#[no_mangle]
pub extern "C" fn pthread_atfork(_: core::option::Option<unsafe extern "C" fn()>, _: core::option::Option<unsafe extern "C" fn()>, _: core::option::Option<unsafe extern "C" fn()>) -> c_int { 0 }
#[no_mangle]
pub extern "C" fn tcsendbreak(_: c_int, _: c_int) -> c_int { 0 }
#[no_mangle]
pub extern "C" fn tcdrain(_: c_int) -> c_int { 0 }
#[no_mangle]
pub extern "C" fn tcflush(_: c_int, _: c_int) -> c_int { 0 }
#[no_mangle]
pub extern "C" fn tcflow(_: c_int, _: c_int) -> c_int { 0 }
#[no_mangle]
pub extern "C" fn tcgetsid(fd: c_int) -> pid_t {
    // Foreground session of the controlling terminal. The TTY service owns the
    // sid; answer with our own session id which std uses to verify ctl.
    getsid(fd)
}
#[no_mangle]
pub extern "C" fn cfsetspeed(termios: *mut crate::termios, speed: speed_t) -> c_int {
    if termios.is_null() { return -EINVAL; }
    unsafe { (*termios).c_ispeed = speed; (*termios).c_ospeed = speed; }
    0
}
#[no_mangle]
pub extern "C" fn cfsetospeed(termios: *mut crate::termios, speed: speed_t) -> c_int {
    if termios.is_null() { return -EINVAL; }
    unsafe { (*termios).c_ospeed = speed; }
    0
}
#[no_mangle]
pub extern "C" fn cfsetispeed(termios: *mut crate::termios, speed: speed_t) -> c_int {
    if termios.is_null() { return -EINVAL; }
    unsafe { (*termios).c_ispeed = speed; }
    0
}
#[no_mangle]
pub extern "C" fn cfmakeraw(termios: *mut crate::termios) {
    if termios.is_null() { return; }
    unsafe {
        // 存量修复:补全 POSIX raw 模式清除位(INLCR/IGNCR/ECHONL/IEXTEN/
        // CSIZE/PARENB)并设 VMIN=1/VTIME=0——sudo/su 关回显路径依赖完整
        // raw 语义。位值用字面量规避 u32/u64 常量类型冲突:
        // IGNBRK 0x1|BRKINT 0x2|PARMRK 0x8|ISTRIP 0x20|INLCR 0x40|
        // IGNCR 0x80|ICRNL 0x100|IXON 0x400。
        (*termios).c_iflag &= !0x05EB;
        (*termios).c_oflag &= !0x0001; // OPOST
        // ECHO 0x8|ECHONL 0x40|ICANON 0x2|ISIG 0x1|IEXTEN 0x8000。
        (*termios).c_lflag &= !0x804B;
        (*termios).c_cflag &= !0x0130; // CSIZE|PARENB
        (*termios).c_cflag |= 0x0300; // CS8
        (*termios).c_cc[6] = 1; // VMIN
        (*termios).c_cc[7] = 0; // VTIME
    }
}
#[no_mangle]
pub extern "C" fn ttyname_r(_fd: c_int, buf: *mut c_char, buflen: size_t) -> c_int {
    const NAME: &[u8] = b"/dev/tty\0";
    if buf.is_null() || buflen < NAME.len() { return -ERANGE; }
    unsafe {
        core::ptr::copy_nonoverlapping(NAME.as_ptr(), buf as *mut u8, NAME.len());
    }
    0
}
#[no_mangle]
pub extern "C" fn clock_settime(_: clockid_t, _: *const timespec) -> c_int {
    // 存量修复:假成功(内核无时钟设置能力)→ 诚实 EPERM。
    posix_error(EPERM)
}
#[no_mangle]
pub extern "C" fn readlinkat(dirfd: c_int, path: *const c_char, buf: *mut c_char, size: size_t) -> ssize_t {
    readlink(path, buf, size)
}
// pselect 由 impl_x86_64 提供（内核原子掩码实现），此处不再重复定义。

#[no_mangle]
pub extern "C" fn sigwait(_: *const sigset_t, sig: *mut c_int) -> c_int {
    // Block until a signal is delivered; report EINTR rather than ENOSYS so
    // std can fall back to its own signal handling.
    loop {
        let req = timespec { tv_sec: 1_000_000, tv_nsec: 0 };
        if nanosleep(&req, core::ptr::null_mut()) < 0 {
            if !sig.is_null() { unsafe { *sig = EINTR; } }
            return EINTR;
        }
    }
}
#[no_mangle]
pub extern "C" fn sigsuspend(set: *const sigset_t) -> c_int {
    // POSIX：原子换掩码 + 等信号。这里不依赖内核阻塞（阻塞型 syscall 会被
    // 调度器从头重放，和 trap 出口的 handler 投递有竞态），而是：
    //   1) 先换临时掩码（此刻已 pending 的信号会在本 syscall 出口投递）；
    //   2) 轮询 sigsuspend_hit()（handler 是否已运行）；
    //   3) 没有就 10ms 短睡（睡眠中信号到达会 EINTR，handler 已先执行）。
    // 最坏延迟 10ms，语义仍是“handler 先跑，sigsuspend 返回 -1/EINTR”。
    let mut old: sigset_t = unsafe { core::mem::zeroed() };
    if sigprocmask(2 /* SIG_SETMASK */, set, &mut old) != 0 {
        return -1;
    }
    loop {
        let hit = unsafe {
            crate::impl_x86_64::syscall0(crate::abi::SYS_SIGSUSPEND_HIT as c_ulong)
        };
        if hit == 1 {
            break;
        }
        let req = timespec { tv_sec: 0, tv_nsec: 10_000_000 };
        if nanosleep(&req, core::ptr::null_mut()) < 0 {
            break;
        }
    }
    sigprocmask(2 /* SIG_SETMASK */, &old, core::ptr::null_mut());
    posix_error(EINTR)
}
#[no_mangle]
pub extern "C" fn pthread_sigmask(how: c_int, set: *const sigset_t, oldset: *mut sigset_t) -> c_int {
    let rc = sigprocmask(how, set, oldset);
    if rc < 0 { -rc } else { rc }
}
#[no_mangle]
pub extern "C" fn raise(sig: c_int) -> c_int { kill(getpid(), sig) }
#[no_mangle]
pub extern "C" fn mknod(path: *const c_char, mode: mode_t, dev: dev_t) -> c_int {
    // 真实现:内核 SYS_MKNOD(dirfd=-100)。S_IFIFO → FIFO 节点;无类型
    // 位 → 普通文件;S_IFCHR/S_IFBLK/S_IFSOCK → ENODEV(无设备号命名空间)。
    let r = unsafe { crate::impl_x86_64::syscall4(crate::abi::SYS_MKNOD as c_ulong, (-100i64) as u64, path as u64, mode as u64, dev as u64) };
    if r < 0 { posix_error((-r) as c_int) } else { 0 }
}
#[no_mangle]
pub extern "C" fn utimes(path: *const c_char, times: *const timeval) -> c_int {
    // 存量修复:假成功 → 转换为 utimensat(内核已实现真语义)。
    let mut ts: [timespec; 2] = unsafe { core::mem::zeroed() };
    if !times.is_null() {
        for i in 0..2 {
            let tv = unsafe { *times.add(i) };
            ts[i].tv_sec = tv.tv_sec as i64;
            ts[i].tv_nsec = (tv.tv_usec as i64) * 1000;
        }
    }
    utimensat(-100, path, ts.as_ptr(), 0)
}
#[no_mangle]
pub extern "C" fn lutimes(path: *const c_char, times: *const timeval) -> c_int {
    // 真实现:转换为 utimensat。注:内核 utimensat 当前不区分
    // AT_SYMLINK_NOFOLLOW(symlink 最终分量一律跟随)——非 symlink
    // 路径行为与 POSIX 完全一致,symlink 参数作用于目标而非链接本身。
    let mut ts: [timespec; 2] = unsafe { core::mem::zeroed() };
    if !times.is_null() {
        for i in 0..2 {
            let tv = unsafe { *times.add(i) };
            ts[i].tv_sec = tv.tv_sec as i64;
            ts[i].tv_nsec = (tv.tv_usec as i64) * 1000;
        }
    }
    utimensat(-100, path, ts.as_ptr(), AT_SYMLINK_NOFOLLOW)
}



// mkfifoat 真实现见 impl_x86_64.rs(内核 SYS_MKNOD,S_IFIFO → FIFO 节点);
// 此处原"假成功 → 诚实 ENOSYS"过渡桩已由真实现取代。
#[no_mangle]
pub extern "C" fn execv(path: *const c_char, argv: *const *const c_char) -> c_int {
    execve(path, argv, core::ptr::null())
}
#[no_mangle]
pub extern "C" fn truncate(path: *const c_char, length: off_t) -> c_int {
    // Path-based truncate on top of the fd-based syscall: open write-only,
    // ftruncate, close.
    let fd = unsafe { open(path, O_WRONLY) };
    if fd < 0 { return fd; }
    let rc = unsafe { ftruncate(fd, length) };
    unsafe { close(fd); }
    rc
}
// getgrouplist/initgroups 真实现见本文件末尾（group 文件扫描；
// 此前的返 -1/0 stub 是假成功，已删除——stub 表审计教训）。
#[no_mangle]
pub extern "C" fn pause() -> c_int {
    loop {
        let req = timespec { tv_sec: 1_000_000, tv_nsec: 0 };
        if nanosleep(&req, core::ptr::null_mut()) < 0 { break; }
    }
    posix_error(EINTR)
}
#[no_mangle]
pub extern "C" fn alarm(_: c_uint) -> c_uint { 0 }
#[no_mangle]
pub extern "C" fn sleep(seconds: c_uint) -> c_uint {
    let req = timespec { tv_sec: seconds as time_t, tv_nsec: 0 };
    if nanosleep(&req, core::ptr::null_mut()) < 0 { seconds } else { 0 }
}
#[no_mangle]
pub extern "C" fn mkstemp(template: *mut c_char) -> c_int {
    if template.is_null() { return -EINVAL; }
    let pid = getpid() as c_uint;
    let mut attempt = 0u32;
    loop {
        // Replace the trailing "XXXXXX" with a pid/attempt hex token.
        let len = unsafe { libc::strlen(template) };
        if len < 6 { return -EINVAL; }
        unsafe {
            let p = template.add(len - 6) as *mut u8;
            let token = pid.wrapping_add(attempt).wrapping_mul(2654435761);
            const HEX: &[u8; 16] = b"0123456789abcdef";
            for i in 0..6 {
                *p.add(i) = HEX[((token >> (i * 4)) & 0xF) as usize];
            }
            let fd = open(template, O_RDWR | O_CREAT | O_EXCL, 0o600);
            if fd >= 0 { return fd; }
            if attempt > 1024 { return -EEXIST; }
        }
        attempt += 1;
    }
}
#[no_mangle]
pub extern "C" fn mkdtemp(template: *mut c_char) -> *mut c_char {
    if template.is_null() { return core::ptr::null_mut(); }
    let pid = getpid() as c_uint;
    let mut attempt = 0u32;
    loop {
        let len = unsafe { libc::strlen(template) };
        if len < 6 { return core::ptr::null_mut(); }
        unsafe {
            let p = template.add(len - 6) as *mut u8;
            let token = pid.wrapping_add(attempt).wrapping_mul(2654435761);
            const HEX: &[u8; 16] = b"0123456789abcdef";
            for i in 0..6 { *p.add(i) = HEX[((token >> (i * 4)) & 0xF) as usize]; }
            if mkdir(template, 0o700) == 0 { return template; }
            if attempt > 1024 { return core::ptr::null_mut(); }
        }
        attempt += 1;
    }
}
#[no_mangle]
pub extern "C" fn fpathconf(_: c_int, _: c_int) -> c_long { -1 }
#[no_mangle]
pub extern "C" fn pathconf(_: *const c_char, _: c_int) -> c_long { -1 }

// ---------------------------------------------------------------------------
// getpw*/getgr* — /Config/accounts/{passwd,group} 文件解析（正式路径；
// 内核 vfs_path.rs 的 /etc/* 别名仅为兼容行为，正式代码禁止依赖）。
//
// passwd 行 = 7 字段冒号分隔（POSIX），展开为 10 字段 BSD passwd
// 布局（pw_class=NULL、pw_change=pw_expire=0）；group 行 =
// name:passwd:gid:members（members 逗号分隔，成员指针数组一并放调用者
// 缓冲）。全部查找走固定静态缓冲——无 malloc 依赖路径；持自旋锁防并发
// 撕裂。_r 变体遵循 POSIX 返回值约定（0 成功 / ENOENT 未找到 / ERANGE
// 缓冲不足）；非 _r 变体返回静态存储指针（POSIX 允许），未找到返回 NULL。
// ---------------------------------------------------------------------------

const PW_FILE_MAX: usize = 4096;
/// 身份数据的正式路径（/etc 仅为未来兼容别名，禁止依赖）。
const PW_PATH_PASSWD: &[u8] = b"/Config/accounts/passwd\0";
const PW_PATH_GROUP: &[u8] = b"/Config/accounts/group\0";
/// group 成员指针数组容量（32 成员 + NULL 终止）。
const GR_MEM_MAX: usize = 33;

struct PwScratch {
    lock: AtomicBool,
    file: [u8; PW_FILE_MAX],
    /// 非 _r 变体的静态字符串区。
    out: [u8; PW_FILE_MAX],
    pwd: passwd,
    grp: group,
    grp_mem: [*mut c_char; GR_MEM_MAX],
}

/// Sync wrapper（PwScratch 仅在自旋锁内触碰；仿 lib.rs 的 Heap 先例）。
struct PwCell(UnsafeCell<PwScratch>);
unsafe impl Sync for PwCell {}

static PW_SCRATCH: PwCell = PwCell(UnsafeCell::new(PwScratch {
    lock: AtomicBool::new(false),
    file: [0; PW_FILE_MAX],
    out: [0; PW_FILE_MAX],
    pwd: passwd {
        pw_name: core::ptr::null_mut(),
        pw_passwd: core::ptr::null_mut(),
        pw_uid: 0,
        pw_gid: 0,
        pw_gecos: core::ptr::null_mut(),
        pw_dir: core::ptr::null_mut(),
        pw_shell: core::ptr::null_mut(),
        pw_class: core::ptr::null_mut(),
        pw_change: 0,
        pw_expire: 0,
    },
    grp: group {
        gr_name: core::ptr::null_mut(),
        gr_passwd: core::ptr::null_mut(),
        gr_gid: 0,
        gr_mem: core::ptr::null_mut(),
    },
    grp_mem: [core::ptr::null_mut(); GR_MEM_MAX],
}));

struct PwGuard;

impl PwGuard {
    fn acquire() -> Self {
        let s = unsafe { &*PW_SCRATCH.0.get() };
        while s.lock.swap(true, core::sync::atomic::Ordering::Acquire) {
            core::hint::spin_loop();
        }
        PwGuard
    }
}

impl Drop for PwGuard {
    fn drop(&mut self) {
        let s = unsafe { &*PW_SCRATCH.0.get() };
        s.lock.store(false, core::sync::atomic::Ordering::Release);
    }
}

/// 整文件读入 scratch.file，返回字节数（打开失败返回 0 → 视为空库）。
fn pw_read_file(s: *mut PwScratch, path: &[u8]) -> usize {
    let fd = unsafe { open(path.as_ptr() as *const c_char, O_RDONLY) };
    if fd < 0 {
        return 0;
    }
    let buf = unsafe { core::ptr::addr_of_mut!((*s).file) } as *mut u8;
    let mut total = 0usize;
    while total < PW_FILE_MAX {
        let n = unsafe {
            read(fd, buf.add(total) as *mut c_void, (PW_FILE_MAX - total) as size_t)
        };
        if n <= 0 {
            break;
        }
        total += n as usize;
    }
    unsafe { close(fd) };
    total
}

/// 按分隔符切一行，最多填 out.len() 段（最后一段吞下所有剩余内容）。
fn split_fields<'a>(line: &'a [u8], sep: u8, out: &mut [&'a [u8]]) -> usize {
    let mut n = 0usize;
    let mut start = 0usize;
    for (i, &b) in line.iter().enumerate() {
        if b == sep && n + 1 < out.len() {
            out[n] = &line[start..i];
            n += 1;
            start = i + 1;
        }
    }
    out[n] = &line[start..];
    n + 1
}

fn parse_u32(b: &[u8]) -> Option<u32> {
    if b.is_empty() {
        return None;
    }
    let mut v: u32 = 0;
    for &c in b {
        if !c.is_ascii_digit() {
            return None;
        }
        v = v.checked_mul(10)?.checked_add((c - b'0') as u32)?;
    }
    Some(v)
}

/// 调用者缓冲内的碰撞分配器：拷 NUL 结尾字符串 / 对齐后放指针数组。
struct Bump {
    base: *mut c_char,
    cap: usize,
    used: usize,
}

impl Bump {
    fn push(&mut self, s: &[u8]) -> Result<*mut c_char, c_int> {
        if self.used + s.len() + 1 > self.cap {
            return Err(ERANGE);
        }
        unsafe {
            let p = self.base.add(self.used);
            core::ptr::copy_nonoverlapping(s.as_ptr() as *const c_char, p, s.len());
            *p.add(s.len()) = 0;
            self.used += s.len() + 1;
            Ok(p)
        }
    }
    fn align(&mut self, a: usize) -> Result<(), c_int> {
        let r = self.used % a;
        if r != 0 {
            let pad = a - r;
            if self.used + pad > self.cap {
                return Err(ERANGE);
            }
            self.used += pad;
        }
        Ok(())
    }
}

unsafe fn cstr_bytes<'a>(p: *const c_char) -> Option<&'a [u8]> {
    if p.is_null() {
        return None;
    }
    let mut n = 0usize;
    loop {
        if *p.add(n) as u8 == 0 {
            break;
        }
        n += 1;
        if n > 256 {
            return None;
        }
    }
    Some(core::slice::from_raw_parts(p as *const u8, n))
}

/// 扫描 passwd 文件，找 uid 或 name 命中的行；命中则把字符串复制进
/// 调用者缓冲并填 pwd（10 字段 BSD 布局）。Ok(true)=命中。
unsafe fn lookup_passwd(
    want_uid: Option<uid_t>,
    want_name: &[u8],
    pwd: *mut passwd,
    buf: *mut c_char,
    buflen: size_t,
) -> Result<bool, c_int> {
    let _g = PwGuard::acquire();
    let s = PW_SCRATCH.0.get();
    let len = pw_read_file(s, PW_PATH_PASSWD);
    let file = unsafe {
        core::slice::from_raw_parts(core::ptr::addr_of!((*s).file) as *const u8, len)
    }
    .to_vec();
    let mut line_start = 0usize;
    for i in 0..=len {
        let at_end = i == len;
        if at_end || file[i] == b'\n' {
            let line = &file[line_start..i];
            line_start = i + 1;
            if line.is_empty() {
                continue;
            }
            let mut f: [&[u8]; 7] = [&[]; 7];
            if split_fields(line, b':', &mut f) < 7 {
                continue;
            }
            let uid_ok = match want_uid {
                Some(u) => parse_u32(f[2]) == Some(u),
                None => false,
            };
            let name_ok = !want_name.is_empty() && f[0] == want_name;
            if !uid_ok && !name_ok {
                continue;
            }
            let mut b = Bump { base: buf, cap: buflen as usize, used: 0 };
            let name = b.push(f[0])?;
            let pass = b.push(f[1])?;
            let gecos = b.push(f[4])?;
            let dir = b.push(f[5])?;
            let shell = b.push(f[6])?;
            (*pwd).pw_name = name;
            (*pwd).pw_passwd = pass;
            (*pwd).pw_uid = parse_u32(f[2]).unwrap_or(0);
            (*pwd).pw_gid = parse_u32(f[3]).unwrap_or(0);
            (*pwd).pw_gecos = gecos;
            (*pwd).pw_dir = dir;
            (*pwd).pw_shell = shell;
            (*pwd).pw_class = core::ptr::null_mut();
            (*pwd).pw_change = 0;
            (*pwd).pw_expire = 0;
            return Ok(true);
        }
    }
    Ok(false)
}

/// 扫描 group 文件，找 gid 或 name 命中的行；成员指针数组放调用者缓冲。
unsafe fn lookup_group(
    want_gid: Option<gid_t>,
    want_name: &[u8],
    grp: *mut group,
    buf: *mut c_char,
    buflen: size_t,
) -> Result<bool, c_int> {
    let _g = PwGuard::acquire();
    let s = PW_SCRATCH.0.get();
    let len = pw_read_file(s, PW_PATH_GROUP);
    let file = unsafe {
        core::slice::from_raw_parts(core::ptr::addr_of!((*s).file) as *const u8, len)
    }
    .to_vec();
    let mut line_start = 0usize;
    for i in 0..=len {
        let at_end = i == len;
        if at_end || file[i] == b'\n' {
            let line = &file[line_start..i];
            line_start = i + 1;
            if line.is_empty() {
                continue;
            }
            let mut f: [&[u8]; 4] = [&[]; 4];
            if split_fields(line, b':', &mut f) < 4 {
                continue;
            }
            let gid_ok = match want_gid {
                Some(g) => parse_u32(f[2]) == Some(g as u32),
                None => false,
            };
            let name_ok = !want_name.is_empty() && f[0] == want_name;
            if !gid_ok && !name_ok {
                continue;
            }
            let mut b = Bump { base: buf, cap: buflen as usize, used: 0 };
            let name = b.push(f[0])?;
            let pass = b.push(f[1])?;
            let mut mems: [*mut c_char; GR_MEM_MAX] = [core::ptr::null_mut(); GR_MEM_MAX];
            let mut nm = 0usize;
            let mut rest = f[3];
            loop {
                if nm + 1 >= GR_MEM_MAX {
                    break;
                }
                match rest.iter().position(|&c| c == b',') {
                    Some(p) => {
                        let m = &rest[..p];
                        rest = &rest[p + 1..];
                        if !m.is_empty() {
                            mems[nm] = b.push(m)?;
                            nm += 1;
                        }
                    }
                    None => {
                        if !rest.is_empty() {
                            mems[nm] = b.push(rest)?;
                            nm += 1;
                        }
                        break;
                    }
                }
            }
            b.align(core::mem::align_of::<*mut c_char>())?;
            if (nm + 1) * core::mem::size_of::<*mut c_char>() > b.cap - b.used {
                return Err(ERANGE);
            }
            let arr = b.base.add(b.used) as *mut *mut c_char;
            for k in 0..=nm {
                let v = if k < nm { mems[k] } else { core::ptr::null_mut() };
                core::ptr::write(arr.add(k), v);
            }
            b.used += (nm + 1) * core::mem::size_of::<*mut c_char>();
            (*grp).gr_name = name;
            (*grp).gr_passwd = pass;
            (*grp).gr_gid = parse_u32(f[2]).unwrap_or(0);
            (*grp).gr_mem = arr;
            return Ok(true);
        }
    }
    Ok(false)
}

#[no_mangle]
pub extern "C" fn getpwuid_r(uid: uid_t, pwd: *mut passwd, buf: *mut c_char, buflen: size_t, result: *mut *mut passwd) -> c_int {
    if result.is_null() {
        return EINVAL;
    }
    unsafe { *result = core::ptr::null_mut(); }
    match unsafe { lookup_passwd(Some(uid), b"", pwd, buf, buflen) } {
        Ok(true) => {
            unsafe { *result = pwd; }
            0
        }
        Ok(false) => ENOENT,
        Err(e) => e,
    }
}

#[no_mangle]
pub extern "C" fn getpwnam_r(name: *const c_char, pwd: *mut passwd, buf: *mut c_char, buflen: size_t, result: *mut *mut passwd) -> c_int {
    if result.is_null() {
        return EINVAL;
    }
    unsafe { *result = core::ptr::null_mut(); }
    let nb = match unsafe { cstr_bytes(name) } {
        Some(v) => v,
        None => return EINVAL,
    };
    match unsafe { lookup_passwd(None, nb, pwd, buf, buflen) } {
        Ok(true) => {
            unsafe { *result = pwd; }
            0
        }
        Ok(false) => ENOENT,
        Err(e) => e,
    }
}

#[no_mangle]
pub extern "C" fn getgrgid_r(gid: gid_t, grp: *mut group, buf: *mut c_char, buflen: size_t, result: *mut *mut group) -> c_int {
    if result.is_null() {
        return EINVAL;
    }
    unsafe { *result = core::ptr::null_mut(); }
    match unsafe { lookup_group(Some(gid), b"", grp, buf, buflen) } {
        Ok(true) => {
            unsafe { *result = grp; }
            0
        }
        Ok(false) => ENOENT,
        Err(e) => e,
    }
}

#[no_mangle]
pub extern "C" fn getgrnam_r(name: *const c_char, grp: *mut group, buf: *mut c_char, buflen: size_t, result: *mut *mut group) -> c_int {
    if result.is_null() {
        return EINVAL;
    }
    unsafe { *result = core::ptr::null_mut(); }
    let nb = match unsafe { cstr_bytes(name) } {
        Some(v) => v,
        None => return EINVAL,
    };
    match unsafe { lookup_group(None, nb, grp, buf, buflen) } {
        Ok(true) => {
            unsafe { *result = grp; }
            0
        }
        Ok(false) => ENOENT,
        Err(e) => e,
    }
}

// ---------------------------------------------------------------------------
// initgroups / getgrouplist — /Config/accounts/group 成员关系扫描。
// glibc 语义：getgrouplist 入参 *ngroups = 缓冲容量；全部装得下返回组数，
// 装不下返回 -1 并把 *ngroups 更新为需要的组数。base_gid（主组）总是
// 第一项，即使 group 文件里没有把 user 列为该组成员。
// ---------------------------------------------------------------------------

/// 扫描 group 文件（PwGuard 下复用 scratch 文件缓冲），收集 user 属于的
/// 组 gid：base_gid 先入，随后按文件顺序追加 members 命中的组。
/// 返回总数（可超过 out 容量；超出部分不写入）。
unsafe fn collect_member_gids(user: &[u8], base_gid: gid_t, out: &mut [gid_t]) -> usize {
    let s = PW_SCRATCH.0.get();
    let _g = PwGuard::acquire();
    let len = pw_read_file(s, PW_PATH_GROUP);
    let file = core::slice::from_raw_parts(
        core::ptr::addr_of!((*s).file) as *const u8,
        len,
    ).to_vec();

    let mut n = 0usize;
    let mut put = |gid: gid_t| {
        if n < out.len() {
            out[n] = gid;
        }
        n += 1;
    };
    put(base_gid);
    let mut line_start = 0usize;
    for i in 0..=len {
        let at_end = i == len;
        if at_end || file[i] == b'\n' {
            let line = &file[line_start..i];
            line_start = i + 1;
            if line.is_empty() {
                continue;
            }
            let mut f: [&[u8]; 4] = [&[]; 4];
            if split_fields(line, b':', &mut f) < 4 {
                continue;
            }
            if f[3].split(|&b| b == b',').any(|m| !m.is_empty() && m == user) {
                put(parse_u32(f[2]).unwrap_or(0) as gid_t);
            }
        }
    }
    n
}

/// initgroups 的组数上界（POSIX 无上限；本系统 group 文件规模远小于此）。
const INITGROUPS_MAX: usize = 64;

#[no_mangle]
pub extern "C" fn getgrouplist(user: *const c_char, base_gid: gid_t, groups: *mut gid_t, ngroups: *mut c_int) -> c_int {
    if ngroups.is_null() {
        return -1;
    }
    let cap = unsafe { *ngroups } as usize;
    let ub = match unsafe { cstr_bytes(user) } {
        Some(v) => v,
        None => {
            unsafe { *ngroups = 0; }
            return -1;
        }
    };
    let total = unsafe {
        collect_member_gids(ub, base_gid, if cap == 0 { &mut [] } else { unsafe { core::slice::from_raw_parts_mut(groups, cap) } })
    };
    unsafe { *ngroups = total as c_int; }
    if total <= cap {
        total as c_int
    } else {
        -1
    }
}

#[no_mangle]
pub extern "C" fn initgroups(user: *const c_char, group: gid_t) -> c_int {
    let ub = match unsafe { cstr_bytes(user) } {
        Some(v) => v,
        None => {
            crate::impl_x86_64::set_errno(EINVAL);
            return -1;
        }
    };
    let total = unsafe { collect_member_gids(ub, group, &mut []) };
    if total > INITGROUPS_MAX {
        crate::impl_x86_64::set_errno(ENOMEM);
        return -1;
    }
    let mut list = [0 as gid_t; INITGROUPS_MAX];
    unsafe { collect_member_gids(ub, group, &mut list[..]) };
    crate::impl_x86_64::setgroups(total, list.as_ptr())
}

/// 非 _r 变体：结果存静态 scratch（POSIX 允许）。
#[no_mangle]
pub extern "C" fn getpwuid(uid: uid_t) -> *mut passwd {
    let s = PW_SCRATCH.0.get();
    let mut res: *mut passwd = core::ptr::null_mut();
    let rc = unsafe {
        lookup_passwd(
            Some(uid),
            b"",
            core::ptr::addr_of_mut!((*s).pwd),
            (*s).out.as_mut_ptr() as *mut c_char,
            PW_FILE_MAX,
        )
    };
    if rc == Ok(true) {
        unsafe {
            res = core::ptr::addr_of_mut!((*s).pwd);
        }
    }
    res
}

#[no_mangle]
pub extern "C" fn getpwnam(name: *const c_char) -> *mut passwd {
    let s = PW_SCRATCH.0.get();
    let nb = match unsafe { cstr_bytes(name) } {
        Some(v) => v,
        None => return core::ptr::null_mut(),
    };
    let mut res: *mut passwd = core::ptr::null_mut();
    let rc = unsafe {
        lookup_passwd(
            None,
            nb,
            core::ptr::addr_of_mut!((*s).pwd),
            (*s).out.as_mut_ptr() as *mut c_char,
            PW_FILE_MAX,
        )
    };
    if rc == Ok(true) {
        unsafe {
            res = core::ptr::addr_of_mut!((*s).pwd);
        }
    }
    res
}

#[no_mangle]
pub extern "C" fn getgrgid(gid: gid_t) -> *mut group {
    let s = PW_SCRATCH.0.get();
    let mut res: *mut group = core::ptr::null_mut();
    let rc = unsafe {
        lookup_group(
            Some(gid),
            b"",
            core::ptr::addr_of_mut!((*s).grp),
            (*s).out.as_mut_ptr() as *mut c_char,
            PW_FILE_MAX,
        )
    };
    if rc == Ok(true) {
        unsafe {
            (*s).grp_mem[0] = core::ptr::null_mut();
            (*s).grp.gr_mem = (*s).grp_mem.as_mut_ptr();
            res = core::ptr::addr_of_mut!((*s).grp);
        }
    }
    res
}

#[no_mangle]
pub extern "C" fn getgrnam(name: *const c_char) -> *mut group {
    let s = PW_SCRATCH.0.get();
    let nb = match unsafe { cstr_bytes(name) } {
        Some(v) => v,
        None => return core::ptr::null_mut(),
    };
    let mut res: *mut group = core::ptr::null_mut();
    let rc = unsafe {
        lookup_group(
            None,
            nb,
            core::ptr::addr_of_mut!((*s).grp),
            (*s).out.as_mut_ptr() as *mut c_char,
            PW_FILE_MAX,
        )
    };
    if rc == Ok(true) {
        unsafe {
            (*s).grp_mem[0] = core::ptr::null_mut();
            (*s).grp.gr_mem = (*s).grp_mem.as_mut_ptr();
            res = core::ptr::addr_of_mut!((*s).grp);
        }
    }
    res
}
/// errno → 英文消息(glibc 同款措辞,含结尾 NUL 的静态字节串)。
/// strerror/strerror_r 共用;未知 errno 回 "Unknown error"(不编造)。
pub(crate) fn error_message(errnum: c_int) -> &'static [u8] {
    match errnum {
        1 => b"Operation not permitted\0",
        2 => b"No such file or directory\0",
        3 => b"No such process\0",
        4 => b"Interrupted system call\0",
        5 => b"Input/output error\0",
        6 => b"No such device or address\0",
        7 => b"Argument list too long\0",
        8 => b"Exec format error\0",
        9 => b"Bad file descriptor\0",
        10 => b"No child processes\0",
        11 => b"Resource temporarily unavailable\0",
        12 => b"Cannot allocate memory\0",
        13 => b"Permission denied\0",
        14 => b"Bad address\0",
        15 => b"Block device required\0",
        16 => b"Device or resource busy\0",
        17 => b"File exists\0",
        18 => b"Invalid cross-device link\0",
        19 => b"No such device\0",
        20 => b"Not a directory\0",
        21 => b"Is a directory\0",
        22 => b"Invalid argument\0",
        23 => b"Too many open files in system\0",
        24 => b"Too many open files\0",
        25 => b"Inappropriate ioctl for device\0",
        26 => b"Text file busy\0",
        27 => b"File too large\0",
        28 => b"No space left on device\0",
        29 => b"Illegal seek\0",
        30 => b"Read-only file system\0",
        31 => b"Too many links\0",
        32 => b"Broken pipe\0",
        33 => b"Numerical argument out of domain\0",
        34 => b"Numerical result out of range\0",
        35 => b"Resource deadlock avoided\0",
        36 => b"File name too long\0",
        37 => b"No locks available\0",
        38 => b"Function not implemented\0",
        39 => b"Directory not empty\0",
        40 => b"Too many levels of symbolic links\0",
        95 => b"Operation not supported\0",
        98 => b"Address already in use\0",
        99 => b"Cannot assign requested address\0",
        103 => b"Software caused connection abort\0",
        104 => b"Connection reset by peer\0",
        106 => b"Transport endpoint is already connected\0",
        107 => b"Transport endpoint is not connected\0",
        110 => b"Connection timed out\0",
        111 => b"Connection refused\0",
        113 => b"No route to host\0",
        116 => b"Stale file handle\0",
        122 => b"Disk quota exceeded\0",
        _ => b"Unknown error\0",
    }
}

#[no_mangle]
pub extern "C" fn strerror(errnum: c_int) -> *mut c_char {
    // 存量修复:此前恒返 "FormaOS error",errno 完全不可辨识。
    error_message(errnum).as_ptr() as *mut c_char
}
// setlocale/nl_langinfo 已由 C 运行时（c/src/forma_locale.c）实现：
// 同一 API 只保留一份实现，Rust 侧不再提供 locale 桩。

#[no_mangle]
pub extern "C" fn symlinkat(target: *const c_char, _dirfd: c_int, linkpath: *const c_char) -> c_int {
    unsafe { symlink(target, linkpath) }
}
#[no_mangle]
pub extern "C" fn mknodat(dirfd: c_int, path: *const c_char, mode: mode_t, dev: dev_t) -> c_int {
    let r = unsafe { crate::impl_x86_64::syscall4(crate::abi::SYS_MKNOD as c_ulong, dirfd as u64, path as u64, mode as u64, dev as u64) };
    if r < 0 { posix_error((-r) as c_int) } else { 0 }
}
#[no_mangle]
pub extern "C" fn link(oldpath: *const c_char, newpath: *const c_char) -> c_int {
    unsafe { linkat(-100, oldpath, -100, newpath, 0) }
}
#[no_mangle]
pub extern "C" fn makedev(major: c_uint, minor: c_uint) -> dev_t { ((major as dev_t) << 8) | minor as dev_t }
#[no_mangle]
pub extern "C" fn major(dev: dev_t) -> c_uint { (dev >> 8) as c_uint }
#[no_mangle]
pub extern "C" fn minor(dev: dev_t) -> c_uint { (dev & 0xff) as c_uint }

/// Variadic syscall shim. Declared variadic in libc; implemented
/// here with the full fixed-argument signature (same layout as the C ABI:
/// num/rdi, a1/rsi, a2/rdx, a3/rcx, a4/r8, a5/r9, a6/stack) and forwarded
/// through the regular syscall wrapper. The kernel only consumes what the
/// syscall number actually needs, so excess/undefined arguments are harmless.
#[no_mangle]
pub unsafe extern "C" fn syscall(
    num: c_long,
    a1: c_long,
    a2: c_long,
    a3: c_long,
    a4: c_long,
    a5: c_long,
    a6: c_long,
) -> c_long {
    crate::syscall6_raw(
        num as u64,
        a1 as u64,
        a2 as u64,
        a3 as u64,
        a4 as u64,
        a5 as u64,
        a6 as u64,
    ) as c_long
}

// -- Socket / message --
// recvmsg/sendmsg:M4 后内核 socket 层为真实现,数据通路 = msghdr 的
// iovec 打包/解包 + recvfrom/sendto 转发。Forma socket 不提供
// ancillary(SCM_* / cmsg)通道——msg_control 非 NULL 且 controllen>0
// 时显式 ENOPROTOOPT,而非静默丢弃。
pub const TCP_QUICKACK: c_int = 12;
pub const SO_PASSCRED: c_int = 16;
pub const MSG_CMSG_CLOEXEC: c_int = 0x40000000;

s! {
    pub struct msghdr {
        pub msg_name: *mut c_void,
        pub msg_namelen: socklen_t,
        pub msg_iov: *mut iovec,
        pub msg_iovlen: size_t,
        pub msg_control: *mut c_void,
        pub msg_controllen: size_t,
        pub msg_flags: c_int,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn recvmsg(fd: c_int, msg: *mut msghdr, flags: c_int) -> isize {
    if msg.is_null() { return posix_error_ssize(EFAULT); }
    let m = unsafe { &mut *msg };
    if !m.msg_control.is_null() && m.msg_controllen > 0 {
        return posix_error_ssize(ENOPROTOOPT);
    }
    if m.msg_iov.is_null() || m.msg_iovlen == 0 {
        // Linux 语义:空 iovec 仍消费一包(数据无处存放即丢弃)。
        let mut sink = 0u8;
        let n = unsafe { recvfrom(fd, &mut sink as *mut u8 as *mut c_void, 0, flags, m.msg_name as *mut sockaddr, &mut m.msg_namelen) };
        m.msg_flags = 0;
        return n;
    }
    let count = m.msg_iovlen as usize;
    if count == 1 {
        let iov = unsafe { &*m.msg_iov };
        let n = unsafe { recvfrom(fd, iov.iov_base, iov.iov_len, flags, m.msg_name as *mut sockaddr, &mut m.msg_namelen) };
        m.msg_flags = 0;
        return n;
    }
    // 多 iovec:整包收进连续 scratch,再按 iovec 分发(datagram 语义
    // 要求一次 recvfrom 完成,不能按 iovec 逐个 recv)。
    let mut total = 0usize;
    for i in 0..count {
        let iov = unsafe { &*m.msg_iov.add(i) };
        total = total.saturating_add(iov.iov_len);
    }
    let scratch = unsafe { malloc(total.max(1)) };
    if scratch.is_null() { return posix_error_ssize(ENOMEM); }
    let n = unsafe { recvfrom(fd, scratch as *mut c_void, total, flags, m.msg_name as *mut sockaddr, &mut m.msg_namelen) };
    m.msg_flags = 0;
    if n <= 0 {
        unsafe { free(scratch) };
        return n;
    }
    let n = n as usize;
    let mut done = 0usize;
    for i in 0..count {
        let iov = unsafe { &*m.msg_iov.add(i) };
        let take = (n - done).min(iov.iov_len);
        unsafe { core::ptr::copy_nonoverlapping(scratch.add(done), iov.iov_base as *mut u8, take); }
        done += take;
        if done == n { break; }
    }
    unsafe { free(scratch) };
    n as isize
}

#[unsafe(no_mangle)]
pub extern "C" fn sendmsg(fd: c_int, msg: *const msghdr, flags: c_int) -> isize {
    if msg.is_null() { return posix_error_ssize(EFAULT); }
    let m = unsafe { &*msg };
    if !m.msg_control.is_null() && m.msg_controllen > 0 {
        return posix_error_ssize(ENOPROTOOPT);
    }
    if m.msg_iov.is_null() || m.msg_iovlen == 0 {
        return unsafe { sendto(fd, core::ptr::null(), 0, flags, m.msg_name as *const sockaddr, m.msg_namelen) };
    }
    let count = m.msg_iovlen as usize;
    if count == 1 {
        let iov = unsafe { &*m.msg_iov };
        return unsafe { sendto(fd, iov.iov_base, iov.iov_len, flags, m.msg_name as *const sockaddr, m.msg_namelen) };
    }
    let mut total = 0usize;
    for i in 0..count {
        let iov = unsafe { &*m.msg_iov.add(i) };
        total = total.saturating_add(iov.iov_len);
    }
    let scratch = unsafe { malloc(total.max(1)) };
    if scratch.is_null() { return posix_error_ssize(ENOMEM); }
    let mut pos = 0usize;
    for i in 0..count {
        let iov = unsafe { &*m.msg_iov.add(i) };
        unsafe { core::ptr::copy_nonoverlapping(iov.iov_base as *const u8, scratch.add(pos), iov.iov_len); }
        pos += iov.iov_len;
    }
    let n = unsafe { sendto(fd, scratch as *const c_void, total, flags, m.msg_name as *const sockaddr, m.msg_namelen) };
    unsafe { free(scratch) };
    n
}

// ---------------------------------------------------------------------------
// Runtime symbols expected by the Rust std port. Facilities the kernel does
// not implement yet degrade gracefully (ENOSYS/null); std falls back on its
// own (e.g. posix_spawn -> fork+exec).
// ---------------------------------------------------------------------------
#[unsafe(no_mangle)]
pub extern "C" fn accept4(fd: c_int, addr: *mut sockaddr, len: *mut socklen_t, flags: c_int) -> c_int {
    // std::net::TcpListener::accept 走 accept4(SOCK_CLOEXEC);转发 BSD 号
    let ret = unsafe { crate::impl_x86_64::syscall4(crate::abi::SYS_ACCEPT as c_ulong, fd as u64, addr as u64, len as u64, flags as u64) };
    if ret < 0 { posix_error((-ret) as c_int) } else { ret as c_int }
}
// -- sendfile / splice --
// 内核无零拷贝专线;数据通路 = read/pread + write 循环(8KB 栈块)。
// offset 非 NULL 时走 pread/pwrite 且只按实际写出字节推进,与 Linux
// sendfile/splice 语义一致;SPLICE_F_* 旗标无对应内核能力,忽略。
const XFER_CHUNK: usize = 8 * 1024;

#[unsafe(no_mangle)]
pub extern "C" fn sendfile64(out_fd: c_int, in_fd: c_int, offset: *mut c_void, count: usize) -> ssize_t {
    let offset = offset as *mut off_t;
    let mut buf = [0u8; XFER_CHUNK];
    let mut sent = 0usize;
    while sent < count {
        let want = (count - sent).min(XFER_CHUNK);
        let n = unsafe {
            if offset.is_null() {
                read(in_fd, buf.as_mut_ptr() as *mut c_void, want)
            } else {
                pread(in_fd, buf.as_mut_ptr() as *mut c_void, want, *offset)
            }
        };
        if n < 0 {
            if sent == 0 { return posix_error_ssize((-n) as c_int); }
            break;
        }
        if n == 0 { break; }
        let mut w_total = 0usize;
        while w_total < n as usize {
            let w = unsafe { write(out_fd, buf.as_ptr().add(w_total) as *const c_void, n as usize - w_total) };
            if w <= 0 {
                if sent == 0 && w_total == 0 { return posix_error_ssize(if w < 0 { (-w) as c_int } else { EIO }); }
                // 部分成功:返回已写出量(POSIX sendfile 语义)。
                return (sent + w_total) as ssize_t;
            }
            w_total += w as usize;
        }
        if !offset.is_null() { unsafe { *offset += w_total as off_t; } }
        sent += w_total;
        if (n as usize) < want { break; }
    }
    sent as ssize_t
}
#[no_mangle]
pub extern "C" fn sendfile(out_fd: c_int, in_fd: c_int, offset: *mut off_t, count: usize) -> ssize_t {
    sendfile64(out_fd, in_fd, offset.cast(), count)
}
#[unsafe(no_mangle)]
pub extern "C" fn splice(fd_in: c_int, off_in: *mut c_void, fd_out: c_int, off_out: *mut c_void, len: usize, _flags: c_uint) -> ssize_t {
    let off_in = off_in as *mut off_t;
    let off_out = off_out as *mut off_t;
    if len == 0 { return 0; }
    let mut buf = [0u8; XFER_CHUNK];
    let mut moved = 0usize;
    while moved < len {
        let want = (len - moved).min(XFER_CHUNK);
        let n = unsafe {
            if off_in.is_null() {
                read(fd_in, buf.as_mut_ptr() as *mut c_void, want)
            } else {
                pread(fd_in, buf.as_mut_ptr() as *mut c_void, want, *off_in)
            }
        };
        if n < 0 {
            if moved == 0 { return posix_error_ssize((-n) as c_int); }
            break;
        }
        if n == 0 { break; }
        let mut w_total = 0usize;
        while w_total < n as usize {
            let w = unsafe {
                if off_out.is_null() {
                    write(fd_out, buf.as_ptr().add(w_total) as *const c_void, n as usize - w_total)
                } else {
                    pwrite(fd_out, buf.as_ptr().add(w_total) as *const c_void, n as usize - w_total, *off_out)
                }
            };
            if w <= 0 {
                if moved == 0 && w_total == 0 {
                    return posix_error_ssize(if w < 0 { (-w) as c_int } else { EIO });
                }
                return (moved + w_total) as ssize_t;
            }
            w_total += w as usize;
            if !off_out.is_null() { unsafe { *off_out += w as off_t; } }
        }
        if !off_in.is_null() { unsafe { *off_in += n as off_t; } }
        moved += n as usize;
        if (n as usize) < want { break; }
    }
    moved as ssize_t
}
#[unsafe(no_mangle)]
pub extern "C" fn res_init() -> c_int { 0 }
// getauxval 真实现见 impl_x86_64.rs（初始栈 auxv 走栈；原返 0 的假 stub
// 已删——它会让 shadow multicall 的 AT_EXECFN setuid 校验永远失败）。
#[unsafe(no_mangle)]
pub extern "C" fn gnu_get_libc_version() -> *const c_char { b"2.40\0".as_ptr() as *const c_char }
#[unsafe(no_mangle)]
pub extern "C" fn confstr(name: c_int, buf: *mut c_char, len: size_t) -> size_t {
    const _CS_GNU_LIBC_VERSION: c_int = 2;
    let value = if name == _CS_GNU_LIBC_VERSION { b"glibc 2.40\0" as &[u8] } else { return 0; };
    if !buf.is_null() && len > 0 {
        let count = (len - 1).min(value.len() - 1);
        unsafe { core::ptr::copy_nonoverlapping(value.as_ptr(), buf.cast(), count); *buf.add(count) = 0; }
    }
    value.len()
}
#[unsafe(no_mangle)]
pub extern "C" fn sched_getaffinity(pid: c_int, cpusetsize: usize, mask: *mut c_void) -> c_int {
    // 内核 SYS_SCHED_GETAFFINITY(754):位码写 mask_ptr(0 = 不限 → 内核
    // 填 online_cpus 全位图)。返回复制的字节数(Linux 语义)。
    if mask.is_null() || cpusetsize < 8 { return posix_error(EINVAL); }
    let r = unsafe { crate::impl_x86_64::syscall3(crate::abi::SYS_SCHED_GETAFFINITY as c_ulong, pid as u64, cpusetsize as u64, mask as u64) };
    if r < 0 { return posix_error((-r) as c_int); }
    cpusetsize.min(8) as c_int
}
// sigaltstack 由 impl_x86_64 提供（内核实现），此处不再提供空桩。
#[unsafe(no_mangle)]
pub extern "C" fn __xpg_strerror_r(errnum: c_int, buf: *mut c_char, buflen: size_t) -> c_int {
    strerror_r(errnum, buf, buflen)
}
#[unsafe(no_mangle)]
pub extern "C" fn pthread_attr_getguardsize(_: *const pthread_attr_t, guardsize: *mut usize) -> c_int {
    unsafe { *guardsize = 4096; }
    0
}
#[unsafe(no_mangle)]
pub extern "C" fn pthread_attr_getstack(_: *const pthread_attr_t, addr: *mut *mut c_void, size: *mut usize) -> c_int {
    unsafe { *addr = core::ptr::null_mut(); *size = 0; }
    0
}
#[unsafe(no_mangle)]
pub extern "C" fn pthread_getattr_np(_: pthread_t, attr: *mut pthread_attr_t) -> c_int {
    pthread_attr_init(attr)
}
const SPAWN_ACTION_DUP2: usize = 0;
const SPAWN_ACTION_CLOSE: usize = 1;
const SPAWN_ACTION_CAPACITY: usize = 8;

#[repr(C)]
struct SpawnFileActions { len: usize, entries: [[c_int; 3]; SPAWN_ACTION_CAPACITY] }

#[unsafe(no_mangle)]
pub extern "C" fn posix_spawn_file_actions_init(actions: *mut c_void) -> c_int {
    if actions.is_null() { return EINVAL; }
    unsafe { core::ptr::write(actions.cast::<SpawnFileActions>(), SpawnFileActions { len: 0, entries: [[0; 3]; SPAWN_ACTION_CAPACITY] }); }
    0
}
#[unsafe(no_mangle)]
pub extern "C" fn posix_spawn_file_actions_destroy(_: *mut c_void) -> c_int { 0 }
#[unsafe(no_mangle)]
pub extern "C" fn posix_spawn_file_actions_adddup2(actions: *mut c_void, fd: c_int, newfd: c_int) -> c_int {
    if actions.is_null() || fd < 0 || newfd < 0 { return EINVAL; }
    let actions = unsafe { &mut *actions.cast::<SpawnFileActions>() };
    if actions.len == SPAWN_ACTION_CAPACITY { return E2BIG; }
    actions.entries[actions.len] = [SPAWN_ACTION_DUP2 as c_int, fd, newfd];
    actions.len += 1;
    0
}
#[unsafe(no_mangle)]
pub extern "C" fn posix_spawnattr_init(_: *mut c_void) -> c_int { 0 }
#[unsafe(no_mangle)]
pub extern "C" fn posix_spawnattr_destroy(_: *mut c_void) -> c_int { 0 }
#[unsafe(no_mangle)]
pub extern "C" fn posix_spawnattr_setflags(_: *mut c_void, _: c_short) -> c_int { 0 }
#[unsafe(no_mangle)]
pub extern "C" fn posix_spawnattr_setpgroup(_: *mut c_void, _: pid_t) -> c_int { 0 }
#[unsafe(no_mangle)]
pub extern "C" fn posix_spawnattr_setsigdefault(_: *mut c_void, _: *const c_void) -> c_int { 0 }
#[unsafe(no_mangle)]
pub extern "C" fn posix_spawn_file_actions_addclose(actions: *mut c_void, fd: c_int) -> c_int {
    if actions.is_null() || fd < 0 { return EINVAL; }
    let actions = unsafe { &mut *actions.cast::<SpawnFileActions>() };
    if actions.len == SPAWN_ACTION_CAPACITY { return E2BIG; }
    actions.entries[actions.len] = [SPAWN_ACTION_CLOSE as c_int, fd, 0];
    actions.len += 1;
    0
}
/// 从 `envp` 里取 `name=` 之后的值。返回 (ptr, len)。
unsafe fn env_lookup(envp: *const *const c_char, name: &[u8]) -> Option<(*const c_char, usize)> {
    if envp.is_null() {
        return None;
    }
    let mut i = 0usize;
    loop {
        let e = *envp.add(i);
        if e.is_null() {
            return None;
        }
        let mut n = 0usize;
        while *e.add(n) != 0 && *e.add(n) as u8 != b'=' {
            n += 1;
        }
        if n == name.len() && *e.add(n) as u8 == b'=' {
            let mut same = true;
            for k in 0..n {
                if *e.add(k) as u8 != name[k] {
                    same = false;
                    break;
                }
            }
            if same {
                let val = e.add(n + 1);
                let mut len = 0usize;
                while *val.add(len) != 0 {
                    len += 1;
                }
                return Some((val, len));
            }
        }
        i += 1;
    }
}

/// execve，必要时按 PATH 搜索。`posix_spawn` 必须使用调用方给的 envp，
/// 不能退回 execvp（那会用本进程的 environ，`Command::env` 会失效）。
unsafe fn exec_with_path(
    file: *const c_char,
    argv: *const *const c_char,
    envp: *const *const c_char,
) -> c_int {
    let mut has_slash = false;
    let mut flen = 0usize;
    while *file.add(flen) != 0 {
        if *file.add(flen) as u8 == b'/' {
            has_slash = true;
        }
        flen += 1;
    }
    if has_slash {
        return execve(file, argv, envp);
    }
    let mut scratch = [0u8; 4096];
    // PATH 优先取调用方 envp 里的；**没有就退回本进程的 PATH**。
    //
    // 这一步是关键：Rust std 的 `Command` 在设置过 env 时可能传一个不含 PATH
    // 的环境数组。若这里不回退，`posix_spawnp("sysmgr", ...)` 就变成
    // `execve("sysmgr")` → ENOENT → 子进程 exit(127) → 服务起不齐 → 卡在登录
    // （这正是上一轮"启用 envp 就挂死"的原因）。
    let found = match env_lookup(envp, b"PATH") {
        Some((p, len)) => {
            let n = len.min(scratch.len());
            core::ptr::copy_nonoverlapping(p as *const u8, scratch.as_mut_ptr(), n);
            Some(n)
        }
        None => {
            let p = getenv(b"PATH\0".as_ptr() as *const c_char);
            if p.is_null() {
                None
            } else {
                let mut len = 0usize;
                while *p.add(len) != 0 && len < scratch.len() {
                    scratch[len] = *p.add(len) as u8;
                    len += 1;
                }
                Some(len)
            }
        }
    };
    if let Some(plen) = found {
        let path = &scratch[..plen];
        let mut buf = [0u8; 4096];
        let mut start = 0usize;
        loop {
            let end = path[start..]
                .iter()
                .position(|&b| b == b':')
                .map(|i| start + i)
                .unwrap_or(path.len());
            let seg = &path[start..end];
            if seg.len() + 1 + flen < buf.len() {
                buf[..seg.len()].copy_from_slice(seg);
                buf[seg.len()] = b'/';
                for k in 0..flen {
                    buf[seg.len() + 1 + k] = *file.add(k) as u8;
                }
                buf[seg.len() + 1 + flen] = 0;
                let _ = execve(buf.as_ptr() as *const c_char, argv, envp);
            }
            if end >= path.len() {
                break;
            }
            start = end + 1;
        }
    }
    execve(file, argv, envp)
}
#[unsafe(no_mangle)]
pub extern "C" fn posix_spawnp(pid: *mut pid_t, file: *const c_char, actions: *const c_void, _: *const c_void,
    argv: *const *const c_char, envp: *const *const c_char) -> c_int {
    if pid.is_null() || file.is_null() || argv.is_null() { return EINVAL; }
    let child = fork();
    if child < 0 { return (-child) as c_int; }
    if child == 0 {
        if !actions.is_null() {
            let action_list = unsafe { &*actions.cast::<SpawnFileActions>() };
            for entry in &action_list.entries[..action_list.len.min(SPAWN_ACTION_CAPACITY)] {
                match entry[0] as usize {
                    SPAWN_ACTION_DUP2 if entry[1] != entry[2] => { let _ = dup2(entry[1], entry[2]); }
                    SPAWN_ACTION_CLOSE => { let _ = close(entry[1]); }
                    _ => {}
                }
            }
        }
        // POSIX：envp 必须传给新进程（此前被丢弃，`Command::env` 之类失效）。
        // POSIX：envp 必须传给新进程；文件名不含 '/' 时按 PATH 搜索
        // （PATH 优先取 envp，缺失则退回本进程 PATH）。
        let rc = if envp.is_null() {
            execvp(file, argv)
        } else {
            unsafe { exec_with_path(file, argv, envp) }
        };
        let _ = rc;
        exit(127);
    }

    // 存量修复:父进程分支此前 close(0/1/2)——spawn 成功即丢掉调用者自己的
    // stdio(这应是子进程 file_actions 的事)。删除。
    unsafe { *pid = child; }
    0
}

// Forma's std PAL may select the non-PATH variant when the command contains
// an absolute path.  Keep both POSIX entry points backed by the same native
// fork/exec implementation; the caller already supplies an absolute path in
// that case, so PATH lookup is unnecessary.
#[unsafe(no_mangle)]
pub extern "C" fn posix_spawn(pid: *mut pid_t, file: *const c_char,
    file_actions: *const c_void, attrp: *const c_void,
    argv: *const *const c_char, envp: *const *const c_char) -> c_int {
    posix_spawnp(pid, file, file_actions, attrp, argv, envp)
}
#[unsafe(no_mangle)]
pub extern "C" fn fstatat64(dirfd: c_int, path: *const c_char, buf: *mut stat, flag: c_int) -> c_int {
    fstatat(dirfd, path, buf, flag)
}
