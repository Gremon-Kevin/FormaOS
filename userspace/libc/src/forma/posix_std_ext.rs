// FormaOS libc std 兼容扩展: POSIX 类型/常量/函数, target_os=forma 专用
macro_rules! impl_cc {
    ($t:ty) => {
        impl core::clone::Clone for $t {
            #[inline]
            fn clone(&self) -> Self { *self }
        }
        impl core::marker::Copy for $t {}
    };
}

// 閺夆晜鐟ょ花铏圭箔閿曗偓瑜板潡寮伴姘辨毉闁?std 闁?unix/linux 闁告帒妫欓弫顕€宕?forma target 濞戞挸顑囩槐顏嗘嫚閹寸偞顦х€殿喗娲滈弫銈夋儍閸曞墎骞?// 濠㈠湱澧楀Σ鎴炵▔鎼达紕鏆柡?libc 妤犵偛鍟胯ぐ鎾礆閸℃ɑ鏆滈柛姘湰閻庮垶鏁嶇仦鐣屾澖闁绘粍澹嗛弫杈ㄦ交閹邦垼鏀介柡鍫㈠枎閸欌剝绂嶉銏㈡皑 libsystem.so 闁圭粯鍔掔欢鐢告晬閸繍鍤犻柡?macOS libSystem闁挎稑顦埀?
use crate::{c_char, c_double, c_float, c_int, c_long, c_longlong, c_short, c_uchar, c_uint, c_ulong, c_ushort, c_void, clockid_t, dirent, dirent64, iovec, mode_t, off_t, passwd, pid_t, sa_family_t, siginfo_t, sighandler_t, sigset_t, size_t, sockaddr, socklen_t, ssize_t, stat, time_t, timespec, uid_t, gid_t};

// ---------- 閻㈩垱鎮傞崳?----------

// errno

// 闁哄倸娲ｅ▎銏犖熼垾宕囩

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

// wait / signal 闁绘鍩栭埀顑跨閻ｎ垳鏁幖浣告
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

// ---------- 缂侇偉顕ч悗?----------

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

// ---------- 闁告垼濮ら弳鐔哥珶閻楀牊顫栭柨娑樼墕閻ゅ嫰鎮抽幍顔芥殸 libsystem.so 闁圭粯鍔掔欢鐢告晬?----------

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

// ---------- 闁告劕鎳撴禒鍫⑩偓鐟扮箰閸ら亶寮敮顔剧閻庝絻顫夐悥锝団偓瑙勆戦弻?libc 闁汇劌瀚悾?闁告劕鎳撴禒鍫⑩偓鍦仧楠炲洭鏁?----------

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


// -- CPU affinity閿涘澃td 閻?sys/pal/unix/thread 闂団偓鐟曚緤绱?-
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

// -- 閻㈩垱鎮傞崳娲晬閸︾垊nux ABI 闁稿﹦銆嬬槐婵囩▔鎼达紕鏆柡?libc 濞戞挴鍋撻柤鐤彧缁?-
pub const TCP_DEFER_ACCEPT: c_int = 9;
pub const SO_MARK: c_int = 36;

// -- 缂侇偉顕ч悗?--
pub type loff_t = c_longlong;

// -- extern 濠㈠湱澧楀Σ鎴︽晬閸繄鏉介柣婊勫閺佽鲸娼婚幇顖ｆ斀闁?libsystem.so 闁圭粯鍔掔欢鐢告晬?-
extern "C" {
    pub fn memcpy(dest: *mut c_void, src: *const c_void, n: size_t) -> *mut c_void;
    pub fn res_init() -> c_int;
    pub fn pthread_getattr_np(native: crate::pthread_t, attr: *mut crate::pthread_attr_t) -> c_int;
    pub fn pthread_attr_getstack(attr: *mut crate::pthread_attr_t, stackaddr: *mut *mut c_void, stacksize: *mut size_t) -> c_int;
    pub fn pthread_attr_getguardsize(attr: *mut crate::pthread_attr_t, guardsize: *mut size_t) -> c_int;
    pub fn posix_spawn(pid: *mut pid_t, path: *const c_char, file_actions: *const posix_spawn_file_actions_t, attrp: *const posix_spawnattr_t, argv: *const *mut c_char, envp: *const *mut c_char) -> c_int;
    pub fn posix_spawnp(pid: *mut pid_t, path: *const c_char, file_actions: *const posix_spawn_file_actions_t, attrp: *const posix_spawnattr_t, argv: *const *mut c_char, envp: *const *mut c_char) -> c_int;
    pub fn posix_spawn_file_actions_init(file_actions: *mut posix_spawn_file_actions_t) -> c_int;
    pub fn posix_spawn_file_actions_destroy(file_actions: *mut posix_spawn_file_actions_t) -> c_int;
    pub fn posix_spawn_file_actions_adddup2(file_actions: *mut posix_spawn_file_actions_t, fd: c_int, newfd: c_int) -> c_int;
    pub fn posix_spawn_file_actions_addclose(file_actions: *mut posix_spawn_file_actions_t, fd: c_int) -> c_int;
    pub fn posix_spawnattr_init(attr: *mut posix_spawnattr_t) -> c_int;
    pub fn posix_spawnattr_destroy(attr: *mut posix_spawnattr_t) -> c_int;
    pub fn posix_spawnattr_setflags(attr: *mut posix_spawnattr_t, flags: c_short) -> c_int;
    pub fn posix_spawnattr_setpgroup(attr: *mut posix_spawnattr_t, pgroup: pid_t) -> c_int;
    pub fn posix_spawnattr_setsigdefault(attr: *mut posix_spawnattr_t, sigdefault: *const sigset_t) -> c_int;
}

// ============================================================================
// std 闁?unix/linux PAL 闁?target_os=forma 濞戞挸顑囩槐顏嗘嫚閹寸偛顣查梻鍥ｅ亾闁汇劌瀚棢闁稿繐鎳庨敍鎰板及鎼存稈鍋?// 濞寸姴鎳忛弻濠冩櫠?forma 妤犵偛鍟胯ぐ鎾礆閸℃ɑ鏆滈柨娑樺缁楀寮ㄩ悷鏉啃楅悗瑙勆戦弻?libc 闁稿繑婀圭划顒勭嵁閸愭彃閰遍柨娑欑☉閻栧爼鏌岃箛鎾崇悼 Linux x86_64 ABI
// 闁稿﹦銆嬬槐妾歵d 閺夆晜鐟ょ花铏规崉椤栨氨绐為柟?Linux 閻犲浂鍘虹粻鐔奉嚕閺囩姵鏆忛柨娑橆檧缁辩渽xtern 闁告垼濮ら弳鐔哥閸涱剝绀嬮柛妯煎枎閻庣兘鏁嶇仦鐣屾澖闁绘粍澹嗛弫?libsystem.so
// 闁圭粯鍔掔欢鐢稿Υ娣囩Ψkedev/major/minor 闁哄嫷鍨抽崙鑺ユ媴瀹ュ牏绠ョ紒?const fn闁挎稑濂旂粭灞剧▔婵犲啰鍩?libc 濞戞挴鍋撻柡宥呭槻閸炴挳鎳曢弬鍓ц壘婵縿鍊戦埀?// ============================================================================

// -- errno闁挎稑娼妔m-generic/errno.h闁?-

// -- sigaction sa_flags闁挎稑娼妑ch/x86 include/uapi/asm/signal.h闁?-
pub const SA_SIGINFO: c_int = 0x0000_0004;
pub const SA_ONSTACK: c_int = 0x0800_0000;

// -- 濞ｅ洠鈧啿濞囩紓鍌涚墪瑜板潡鏁嶉崸鍗筩h/x86 include/uapi/asm/signal.h闁?-
pub const SIGSTKFLT: c_int = 16;
pub const SIGPWR: c_int = 30;

// -- TCP 闂侇偄顦甸妴宥夋晬閸ф樆clude/uapi/linux/tcp.h闁?-
pub const TCP_QUICKACK: c_int = 12;

// -- 闁告柣鍔嶉埀顑跨窔閹藉ジ骞掗妷顖滅glibc dlfcn.h闁挎稒鐡揟LD_DEFAULT 濞戞捁娅ｉ埞鏍矗閵夛妇鍔撮柨?-
pub const RTLD_DEFAULT: *mut c_void = 0 as *mut c_void;

// -- pidfd syscall 号（x86_64 asm/unistd_64.h）--

// std 的 linux-pal（forma target 复用）以弱探测形式引用以下 Linux ABI 编号：
// 本内核未实现时 libc::syscall 返回 -ENOSYS，std 自带回退路径，因此这里
// 只需保证常量存在且可编译。值即 Linux x86_64 编号，与 abi/syscall_numbers.rs
// 的 BSD 谱系方案无关。
pub const SYS_copy_file_range: c_long = 319;
pub const SYS_pidfd_open: c_long = 434;
pub const SYS_pidfd_send_signal: c_long = 424;
pub const SYS_preadv: c_long = 295;
pub const SYS_pwritev: c_long = 296;
pub const SYS_statx: c_long = 332;
pub const SYS_splice: c_long = 275;

// -- pidfd 閻㈩垱鎮傞崳娲晬閸ф樆clude/uapi/linux/pidfd.h闁?-
pub const PIDFD_INFO_PID: c_uint = 1 << 0;
pub const PIDFD_INFO_EXIT: c_uint = 1 << 3;
pub const PIDFD_SIGNAL_PROCESS_GROUP: c_uint = 1 << 2;
// _IOWR(0xFF, 11, struct pidfd_info)闁挎稑顔抜zeof(pidfd_info) == 64
pub const PIDFD_GET_INFO: c_ulong = 0xc040_ff0b;

// -- pidfd_info闁挎稑娼焠clude/uapi/linux/pidfd.h闁挎稑鑻粩椋庝沪閳?64 閻庢稒顨夋俊顓㈡晬?-
#[repr(C)]
pub struct pidfd_info {
    pub mask: u64,
    pub cgroupid: u64,
    pub pid: u32,
    pub tgid: u32,
    pub ppid: u32,
    pub ruid: u32,
    pub rgid: u32,
    pub euid: u32,
    pub egid: u32,
    pub suid: u32,
    pub sgid: u32,
    pub fsuid: u32,
    pub fsgid: u32,
    pub exit_code: i32,
}
impl_cc!(pidfd_info);

// -- 閻犱焦鍎抽ˇ顒勫矗妞嬪海妞介悷娆欑悼閻栨粓鏁嶉崸鎼噄bc sysmacros.h闁挎稑鐬奸崙鑺ユ媴瀹ュ牏绠ョ紒鐘愁殣缁辨繈寮悩鎻掓暥闁哄秹鏅茬欢椋庢導閺嶇數绀?-
pub const fn major(dev: crate::dev_t) -> u32 {
    ((dev >> 8) & 0xfff) as u32
}

pub const fn minor(dev: crate::dev_t) -> u32 {
    ((dev & 0xff) | ((dev >> 12) & 0xfff00)) as u32
}

pub const fn makedev(maj: u32, min: u32) -> crate::dev_t {
    let maj = maj as u64;
    let min = min as u64;
    ((maj & 0xfffff000) << 32)
        | ((maj & 0x0000_0fff) << 8)
        | ((min & 0xffff_ff00) << 12)
        | (min & 0x0000_00ff)
}

// -- 闁哄倸娲ｅ▎銏㈠寲閼姐倗鍩犻柨娑樼墔缁酣宕㈤悢椋庘偓鐑芥晬濞戞鏉介柣婊勫閺?libsystem.so 闁圭粯鍔掔欢鐢告晬鐏炵偓寮撻柡鈧娑樼槷闁哄啯鍎肩换鎴﹀炊?-ENOSYS闁?-
extern "C" {
    pub fn renameat(
        olddirfd: c_int,
        oldpath: *const c_char,
        newdirfd: c_int,
        newpath: *const c_char,
    ) -> c_int;
}
