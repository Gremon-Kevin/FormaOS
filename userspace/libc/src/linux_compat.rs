// Auto-converted pure-declaration file: implementations moved to libsystem.so.
// Original: D:\forma-rust-std\library\forma-libc\src\linux_compat.rs

// Linux source-compatibility declarations backed by the FormaOS libc.
//
// This module deliberately exposes Linux/POSIX names without changing the
// target ABI. Implemented operations are forwarded through Forma libc; APIs
// without an equivalent return `ENOSYS` until the kernel facility exists.

use crate::*;

use crate::*;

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
pub struct flock {
    pub l_type: c_short,
    pub l_whence: c_short,
    pub l_start: off_t,
    pub l_len: off_t,
    pub l_pid: pid_t,
}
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
pub type __u8 = c_uchar;
pub type __u16 = c_ushort;
pub type __u32 = c_uint;
pub type __u64 = c_ulonglong;
pub type __s8 = c_schar;
pub type __s16 = c_short;
pub type __s32 = c_int;
pub type __s64 = c_longlong;
pub type Ioctl = c_ulong;
pub const fn _IO(t: c_uint, nr: c_uint) -> Ioctl { ((t as Ioctl) << 8) | nr as Ioctl }
pub const fn _IOR<T>(t: c_uint, nr: c_uint) -> Ioctl {
    (2 << 30) | ((core::mem::size_of::<T>() as Ioctl) << 16) | ((t as Ioctl) << 8) | nr as Ioctl
}
pub const fn _IOW<T>(t: c_uint, nr: c_uint) -> Ioctl {
    (1 << 30) | ((core::mem::size_of::<T>() as Ioctl) << 16) | ((t as Ioctl) << 8) | nr as Ioctl
}
pub const fn _IOWR<T>(t: c_uint, nr: c_uint) -> Ioctl {
    (3 << 30) | ((core::mem::size_of::<T>() as Ioctl) << 16) | ((t as Ioctl) << 8) | nr as Ioctl
}
pub const SYS_pidfd_open: c_long = 434;
pub const PIDFD_NONBLOCK: c_uint = O_NONBLOCK as c_uint;
pub const PIDFD_THREAD: c_uint = O_EXCL as c_uint;
pub const PIDFD_SIGNAL_THREAD: c_uint = 1 << 0;
pub const PIDFD_SIGNAL_THREAD_GROUP: c_uint = 1 << 1;
pub const PIDFD_SIGNAL_PROCESS_GROUP: c_uint = 1 << 2;
pub const PIDFD_INFO_PID: c_uint = 1 << 0;
pub const PIDFD_INFO_CREDS: c_uint = 1 << 1;
pub const PIDFD_INFO_CGROUPID: c_uint = 1 << 2;
pub const PIDFD_INFO_EXIT: c_uint = 1 << 3;
pub const PIDFD_INFO_SIZE_VER0: c_uint = 64;
    pub struct pidfd_info {
        pub mask: __u64,
        pub cgroupid: __u64,
        pub pid: __u32,
        pub tgid: __u32,
        pub ppid: __u32,
        pub ruid: __u32,
        pub rgid: __u32,
        pub euid: __u32,
        pub egid: __u32,
        pub suid: __u32,
        pub sgid: __u32,
        pub fsuid: __u32,
        pub fsgid: __u32,
        pub exit_code: __s32,
    }
const PIDFS_IOCTL_MAGIC: c_uint = 0xFF;
pub const PIDFD_GET_CGROUP_NAMESPACE: Ioctl = _IO(PIDFS_IOCTL_MAGIC, 1);
pub const PIDFD_GET_IPC_NAMESPACE: Ioctl = _IO(PIDFS_IOCTL_MAGIC, 2);
pub const PIDFD_GET_MNT_NAMESPACE: Ioctl = _IO(PIDFS_IOCTL_MAGIC, 3);
pub const PIDFD_GET_NET_NAMESPACE: Ioctl = _IO(PIDFS_IOCTL_MAGIC, 4);
pub const PIDFD_GET_PID_NAMESPACE: Ioctl = _IO(PIDFS_IOCTL_MAGIC, 5);
pub const PIDFD_GET_PID_FOR_CHILDREN_NAMESPACE: Ioctl = _IO(PIDFS_IOCTL_MAGIC, 6);
pub const PIDFD_GET_TIME_NAMESPACE: Ioctl = _IO(PIDFS_IOCTL_MAGIC, 7);
pub const PIDFD_GET_TIME_FOR_CHILDREN_NAMESPACE: Ioctl = _IO(PIDFS_IOCTL_MAGIC, 8);
pub const PIDFD_GET_USER_NAMESPACE: Ioctl = _IO(PIDFS_IOCTL_MAGIC, 9);
pub const PIDFD_GET_UTS_NAMESPACE: Ioctl = _IO(PIDFS_IOCTL_MAGIC, 10);
pub const PIDFD_GET_INFO: Ioctl = _IOWR::<pidfd_info>(PIDFS_IOCTL_MAGIC, 11);
pub const TCP_QUICKACK: c_int = 12;
pub const SO_PASSCRED: c_int = 16;
pub const MSG_CMSG_CLOEXEC: c_int = 0x40000000;
pub const SYS_pidfd_send_signal: c_long = 424;
pub const P_PIDFD: c_int = 3;
    pub struct msghdr {
        pub msg_name: *mut c_void,
        pub msg_namelen: socklen_t,
        pub msg_iov: *mut iovec,
        pub msg_iovlen: size_t,
        pub msg_control: *mut c_void,
        pub msg_controllen: size_t,
        pub msg_flags: c_int,
    }

// -- Declarations: implementations provided by libsystem.so --
extern "C" {
    pub fn dlsym(_: *mut c_void, _: *const c_char) -> *mut c_void;
    pub fn rewinddir(_: *mut DIR);
    pub fn seekdir(_: *mut DIR, _: c_long);
    pub fn readdir(_: *mut DIR) -> *mut dirent;
    pub fn statfs(_: *const c_char, _: *mut statfs) -> c_int;
    pub fn fstatfs(_: c_int, _: *mut statfs) -> c_int;
    pub fn statvfs(_: *const c_char, _: *mut statvfs) -> c_int;
    pub fn fstatvfs(_: c_int, _: *mut statvfs) -> c_int;
    pub fn fdatasync(fd: c_int) -> c_int;
    pub fn sync();
    pub fn flock(_: c_int, _: c_int) -> c_int;
    pub fn posix_fadvise(_: c_int, _: off_t, _: off_t, _: c_int) -> c_int;
    pub fn posix_fallocate(_: c_int, _: off_t, _: off_t) -> c_int;
    pub fn dup3(oldfd: c_int, newfd: c_int, flags: c_int) -> c_int;
    pub fn preadv(fd: c_int, iov: *const iovec, iovcnt: c_int, offset: off_t) -> ssize_t;
    pub fn pwritev(fd: c_int, iov: *const iovec, iovcnt: c_int, offset: off_t) -> ssize_t;
    pub fn nice(_: c_int) -> c_int;
    pub fn getpriority(_: c_int, _: c_int) -> c_int;
    pub fn setpriority(_: c_int, _: c_int, _: c_int) -> c_int;
    pub fn getgroups(size: c_int, list: *mut gid_t) -> c_int;
    pub fn waitid(_: c_int, _: c_uint, _: *mut siginfo_t, _: c_int) -> c_int;
    pub fn sethostname(_: *const c_char, _: size_t) -> c_int;
    pub fn setdomainname(_: *const c_char, _: size_t) -> c_int;
    pub fn tcgetattr(fd: c_int, term: *mut termios) -> c_int;
    pub fn tcsetattr(fd: c_int, _actions: c_int, term: *const termios) -> c_int;
    pub fn pthread_atfork(_: core::option::Option<unsafe extern "C" fn()>, _: core::option::Option<unsafe extern "C" fn()>, _: core::option::Option<unsafe extern "C" fn()>) -> c_int;
    pub fn tcsendbreak(_: c_int, _: c_int) -> c_int;
    pub fn tcdrain(_: c_int) -> c_int;
    pub fn tcflush(_: c_int, _: c_int) -> c_int;
    pub fn tcflow(_: c_int, _: c_int) -> c_int;
    pub fn tcgetsid(_: c_int) -> pid_t;
    pub fn cfsetspeed(termios: *mut crate::termios, speed: speed_t) -> c_int;
    pub fn cfsetospeed(termios: *mut crate::termios, speed: speed_t) -> c_int;
    pub fn cfsetispeed(termios: *mut crate::termios, speed: speed_t) -> c_int;
    pub fn cfmakeraw(termios: *mut crate::termios);
    pub fn ttyname_r(_: c_int, _: *mut c_char, _: size_t) -> c_int;
    pub fn clock_settime(_: clockid_t, _: *const timespec) -> c_int;
    pub fn readlinkat(_: c_int, _: *const c_char, _: *mut c_char, _: size_t) -> ssize_t;
    pub fn pselect(nfds: c_int, readfds: *mut fd_set, writefds: *mut fd_set, errorfds: *mut fd_set, timeout: *const timespec, _: *const sigset_t) -> c_int;
    pub fn sigwait(_: *const sigset_t, _: *mut c_int) -> c_int;
    pub fn sigsuspend(_: *const sigset_t) -> c_int;
    pub fn pthread_sigmask(how: c_int, set: *const sigset_t, oldset: *mut sigset_t) -> c_int;
    pub fn raise(sig: c_int) -> c_int;
    pub fn mknod(_: *const c_char, _: mode_t, _: dev_t) -> c_int;
    pub fn utimes(_: *const c_char, _: *const timeval) -> c_int;
    pub fn lutimes(_: *const c_char, _: *const timeval) -> c_int;
    pub fn sem_init(sem: *mut sem_t, _: c_int, value: c_uint) -> c_int;
    pub fn sem_post(sem: *mut sem_t) -> c_int;
    pub fn sem_wait(sem: *mut sem_t) -> c_int;
    pub fn mkfifoat(_: c_int, _: *const c_char, _: mode_t) -> c_int;
    pub fn execv(_: *const c_char, _: *const *const c_char) -> c_int;
    pub fn truncate(_: *const c_char, _: off_t) -> c_int;
    pub fn seteuid(uid: uid_t) -> c_int;
    pub fn setegid(gid: gid_t) -> c_int;
    pub fn getgrouplist(_: *const c_char, group: gid_t, groups: *mut gid_t, ngroups: *mut c_int) -> c_int;
    pub fn initgroups(_: *const c_char, _: gid_t) -> c_int;
    pub fn pause() -> c_int;
    pub fn alarm(_: c_uint) -> c_uint;
    pub fn sleep(seconds: c_uint) -> c_uint;
    pub fn mkstemp(_: *mut c_char) -> c_int;
    pub fn mkdtemp(_: *mut c_char) -> *mut c_char;
    pub fn fpathconf(_: c_int, _: c_int) -> c_long;
    pub fn pathconf(_: *const c_char, _: c_int) -> c_long;
    pub fn getpwnam_r(_: *const c_char, _: *mut passwd, _: *mut c_char, _: size_t, result: *mut *mut passwd) -> c_int;
    pub fn getgrgid_r(_: gid_t, _: *mut group, _: *mut c_char, _: size_t, result: *mut *mut group) -> c_int;
    pub fn getgrnam_r(_: *const c_char, _: *mut group, _: *mut c_char, _: size_t, result: *mut *mut group) -> c_int;
    pub fn getpwnam(_: *const c_char) -> *mut passwd;
    pub fn getpwuid(_: uid_t) -> *mut passwd;
    pub fn getgrnam(_: *const c_char) -> *mut group;
    pub fn getgrgid(_: gid_t) -> *mut group;
    pub fn strerror(_: c_int) -> *mut c_char;
    pub fn setlocale(_: c_int, locale: *const c_char) -> *mut c_char;
    pub fn nl_langinfo(item: nl_item) -> *mut c_char;
    pub fn renameat(_: c_int, _: *const c_char, _: c_int, _: *const c_char) -> c_int;
    pub fn symlinkat(_: *const c_char, _: c_int, _: *const c_char) -> c_int;
    pub fn faccessat(_: c_int, _: *const c_char, _: c_int, _: c_int) -> c_int;
    pub fn fchmodat(_: c_int, _: *const c_char, _: mode_t, _: c_int) -> c_int;
    pub fn fchownat(_: c_int, _: *const c_char, _: uid_t, _: gid_t, _: c_int) -> c_int;
    pub fn mknodat(_: c_int, _: *const c_char, _: mode_t, _: dev_t) -> c_int;
    pub fn link(_: *const c_char, _: *const c_char) -> c_int;
    pub fn makedev(major: c_uint, minor: c_uint) -> dev_t;
    pub fn major(dev: dev_t) -> c_uint;
    pub fn minor(dev: dev_t) -> c_uint;
    pub fn recvmsg(_fd: c_int, _msg: *mut msghdr, _flags: c_int) -> isize;
    pub fn sendmsg(_fd: c_int, _msg: *const msghdr, _flags: c_int) -> isize;
}
