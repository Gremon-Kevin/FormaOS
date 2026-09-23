// FormaOS libSystem POSIX.1 libc supplement.
//
// FormaOS's own POSIX surface: the in-tree counterpart of what macOS ships
// inside libSystem. ABI constants/types/extern prototypes live in the `libc`
// crate's `target_os = "forma"` platform (the single source of truth); only
// function implementations belong here. Operations backed by the kernel are
// forwarded through the syscall layer; facilities that do not exist yet return
// ENOSYS or a safe fallback so standard Rust programs still link and load.
// This is NOT a Linux emulation layer.

use crate::*;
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
pub extern "C" fn flock(_: c_int, _: c_int) -> c_int { 0 }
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

#[no_mangle]
pub extern "C" fn nice(_: c_int) -> c_int { 0 }
#[no_mangle]
pub extern "C" fn getpriority(_: c_int, _: c_int) -> c_int { 0 }
#[no_mangle]
pub extern "C" fn setpriority(_: c_int, _: c_int, _: c_int) -> c_int { 0 }
#[no_mangle]
pub extern "C" fn getgroups(size: c_int, list: *mut gid_t) -> c_int {
    if size < 0 { return -EINVAL; }
    if size > 0 && !list.is_null() { unsafe { *list = getgid(); } }
    1
}
#[no_mangle]
pub extern "C" fn waitid(_: c_int, _: c_uint, _: *mut siginfo_t, _: c_int) -> c_int { -ECHILD }
#[no_mangle]
pub extern "C" fn sethostname(_: *const c_char, _: size_t) -> c_int { 0 }
#[no_mangle]
pub extern "C" fn setdomainname(_: *const c_char, _: size_t) -> c_int { 0 }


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
        (*termios).c_iflag &= !(IGNBRK | BRKINT | PARMRK | ISTRIP | ICRNL | IXON);
        (*termios).c_oflag &= !OPOST;
        (*termios).c_lflag &= !(ECHO | ICANON | ISIG);
        (*termios).c_cflag &= !0x0300;
        (*termios).c_cflag |= CS8;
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
pub extern "C" fn clock_settime(_: clockid_t, _: *const timespec) -> c_int { 0 }
#[no_mangle]
pub extern "C" fn readlinkat(dirfd: c_int, path: *const c_char, buf: *mut c_char, size: size_t) -> ssize_t {
    readlink(path, buf, size)
}
#[no_mangle]
pub extern "C" fn pselect(nfds: c_int, readfds: *mut fd_set, writefds: *mut fd_set, errorfds: *mut fd_set, timeout: *const timespec, _: *const sigset_t) -> c_int {
    let mut tv = timeval { tv_sec: 0, tv_usec: 0 };
    let tv_ptr = if timeout.is_null() {
        core::ptr::null_mut()
    } else {
        unsafe {
            tv.tv_sec = (*timeout).tv_sec;
            tv.tv_usec = ((*timeout).tv_nsec / 1000) as usec_t;
        }
        &mut tv
    };
    select(nfds, readfds, writefds, errorfds, tv_ptr)
}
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
pub extern "C" fn sigsuspend(_: *const sigset_t) -> c_int { -EINTR }
#[no_mangle]
pub extern "C" fn pthread_sigmask(how: c_int, set: *const sigset_t, oldset: *mut sigset_t) -> c_int {
    let rc = sigprocmask(how, set, oldset);
    if rc < 0 { -rc } else { rc }
}
#[no_mangle]
pub extern "C" fn raise(sig: c_int) -> c_int { kill(getpid(), sig) }
#[no_mangle]
pub extern "C" fn mknod(path: *const c_char, mode: mode_t, dev: dev_t) -> c_int {
    mknodat(AT_FDCWD, path, mode, dev)
}
#[no_mangle]
pub extern "C" fn utimes(_: *const c_char, _: *const timeval) -> c_int { 0 }
#[no_mangle]
pub extern "C" fn lutimes(_: *const c_char, _: *const timeval) -> c_int { 0 }



#[no_mangle]
pub extern "C" fn mkfifoat(_: c_int, _: *const c_char, _: mode_t) -> c_int { 0 }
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
#[no_mangle]
pub extern "C" fn seteuid(uid: uid_t) -> c_int { setuid(uid) }
#[no_mangle]
pub extern "C" fn setegid(gid: gid_t) -> c_int { setgid(gid) }
#[unsafe(no_mangle)]
pub extern "C" fn getgrouplist(_: *const c_char, group: gid_t, groups: *mut gid_t, ngroups: *mut c_int) -> c_int {
    if ngroups.is_null() { return -1; }
    unsafe {
        if *ngroups < 1 { *ngroups = 1; return -1; }
        if !groups.is_null() { *groups = group; }
        *ngroups = 1;
    }
    1
}
#[no_mangle]
pub extern "C" fn initgroups(_: *const c_char, _: gid_t) -> c_int { 0 }
#[no_mangle]
pub extern "C" fn pause() -> c_int {
    loop {
        let req = timespec { tv_sec: 1_000_000, tv_nsec: 0 };
        if nanosleep(&req, core::ptr::null_mut()) < 0 { return -EINTR; }
    }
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
        let len = unsafe { strlen(template) };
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
        let len = unsafe { strlen(template) };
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
#[no_mangle]
pub extern "C" fn getpwnam_r(_: *const c_char, _: *mut passwd, _: *mut c_char, _: size_t, result: *mut *mut passwd) -> c_int {
    if !result.is_null() { unsafe { *result = core::ptr::null_mut(); } }
    ENOENT
}
#[no_mangle]
pub extern "C" fn getgrgid_r(_: gid_t, _: *mut group, _: *mut c_char, _: size_t, result: *mut *mut group) -> c_int {
    if !result.is_null() { unsafe { *result = core::ptr::null_mut(); } }
    ENOENT
}
#[no_mangle]
pub extern "C" fn getgrnam_r(_: *const c_char, _: *mut group, _: *mut c_char, _: size_t, result: *mut *mut group) -> c_int {
    if !result.is_null() { unsafe { *result = core::ptr::null_mut(); } }
    ENOENT
}
#[no_mangle]
pub extern "C" fn getpwnam(_: *const c_char) -> *mut passwd { core::ptr::null_mut() }
#[no_mangle]
pub extern "C" fn getpwuid(_: uid_t) -> *mut passwd { core::ptr::null_mut() }
#[no_mangle]
pub extern "C" fn getgrnam(_: *const c_char) -> *mut group { core::ptr::null_mut() }
#[no_mangle]
pub extern "C" fn getgrgid(_: gid_t) -> *mut group { core::ptr::null_mut() }
#[no_mangle]
pub extern "C" fn strerror(_: c_int) -> *mut c_char { b"FormaOS error\0".as_ptr() as *mut c_char }
#[no_mangle]
pub extern "C" fn setlocale(_: c_int, locale: *const c_char) -> *mut c_char { locale as *mut c_char }
#[no_mangle]
pub extern "C" fn nl_langinfo(item: nl_item) -> *mut c_char {
    const MONTHS: [&[u8; 4]; 12] = [
        b"Jan\0", b"Feb\0", b"Mar\0", b"Apr\0", b"May\0", b"Jun\0",
        b"Jul\0", b"Aug\0", b"Sep\0", b"Oct\0", b"Nov\0", b"Dec\0",
    ];
    let index = item - ABMON_1;
    if (0..12).contains(&index) {
        MONTHS[index as usize].as_ptr() as *mut c_char
    } else if item == D_T_FMT {
        b"%a %b %e %H:%M:%S %Y\0".as_ptr() as *mut c_char
    } else {
        b"\0".as_ptr() as *mut c_char
    }
}

#[no_mangle]
pub extern "C" fn symlinkat(target: *const c_char, _dirfd: c_int, linkpath: *const c_char) -> c_int {
    unsafe { symlink(target, linkpath) }
}
#[no_mangle]
pub extern "C" fn faccessat(_dirfd: c_int, path: *const c_char, mode: c_int, _flags: c_int) -> c_int {
    access(path, mode)
}
#[no_mangle]
pub extern "C" fn fchmodat(_dirfd: c_int, path: *const c_char, mode: mode_t, _flags: c_int) -> c_int {
    chmod(path, mode)
}
#[no_mangle]
pub extern "C" fn fchownat(_dirfd: c_int, path: *const c_char, owner: uid_t, group: gid_t, _flags: c_int) -> c_int {
    chown(path, owner, group)
}
#[no_mangle]
pub extern "C" fn mknodat(_: c_int, path: *const c_char, mode: mode_t, _: dev_t) -> c_int {
    mkdir(path, mode)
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

// -- Socket / message (ENOSYS until Forma networking exists) --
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
pub extern "C" fn recvmsg(_fd: c_int, _msg: *mut msghdr, _flags: c_int) -> isize { set_errno(ENOSYS); -1 }
#[unsafe(no_mangle)]
pub extern "C" fn sendmsg(_fd: c_int, _msg: *const msghdr, _flags: c_int) -> isize { set_errno(ENOSYS); -1 }

// ---------------------------------------------------------------------------
// Runtime symbols expected by the Rust std port. Facilities the kernel does
// not implement yet degrade gracefully (ENOSYS/null); std falls back on its
// own (e.g. posix_spawn -> fork+exec).
// ---------------------------------------------------------------------------
#[unsafe(no_mangle)]
pub extern "C" fn accept4(_: c_int, _: *mut c_void, _: *mut c_void, _: c_int) -> c_int { -ENOSYS }
#[unsafe(no_mangle)]
pub extern "C" fn sendfile64(_: c_int, _: c_int, _: *mut c_void, _: usize) -> ssize_t { -(ENOSYS as isize) }
#[no_mangle]
pub extern "C" fn sendfile(out_fd: c_int, in_fd: c_int, offset: *mut off_t, count: usize) -> ssize_t {
    sendfile64(out_fd, in_fd, offset.cast(), count)
}
#[unsafe(no_mangle)]
pub extern "C" fn splice(_: c_int, _: *mut c_void, _: c_int, _: *mut c_void, _: usize, _: c_uint) -> ssize_t { -(ENOSYS as isize) }
#[unsafe(no_mangle)]
pub extern "C" fn res_init() -> c_int { 0 }
#[unsafe(no_mangle)]
pub extern "C" fn getauxval(_: c_ulong) -> c_ulong { 0 }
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
pub extern "C" fn sched_getaffinity(_: c_int, _: usize, _: *mut c_void) -> c_int { -ENOSYS }
#[unsafe(no_mangle)]
pub extern "C" fn sigaltstack(_: *const c_void, _: *mut c_void) -> c_int { 0 }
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
#[unsafe(no_mangle)]
pub extern "C" fn posix_spawnp(pid: *mut pid_t, file: *const c_char, actions: *const c_void, _: *const c_void,
    argv: *const *const c_char, _: *const *const c_char) -> c_int {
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
        let rc = execvp(file, argv);
        let _ = rc;
        exit(127);
    }

    let _ = close(0);
    let _ = close(1);
    let _ = close(2);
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
