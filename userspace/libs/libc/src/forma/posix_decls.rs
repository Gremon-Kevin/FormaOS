// FormaOS libc — 动态链接 POSIX 函数声明（新增 target_os=forma 适配）
//
// 声明实现由运行期共享库 libsystem.so 提供（对标 macOS libSystem：
// libc crate 只承载声明与类型，运行期符号全部由 libSystem 承载）。
// 这些声明与官方 libc 平台分支同构；不包含任何 forma 私有扩展
// （forma_* 自定义 API 一律在 libsystem-sys crate 声明）。

use crate::*;

extern "C" {
    pub fn sigemptyset(set: *mut sigset_t) -> c_int;
    pub fn sigfillset(set: *mut sigset_t) -> c_int;
    pub fn sigaddset(set: *mut sigset_t, signum: c_int) -> c_int;
    pub fn sigdelset(set: *mut sigset_t, signum: c_int) -> c_int;
    pub fn sigismember(set: *const sigset_t, signum: c_int) -> c_int;

    pub fn read(fd: c_int, buf: *mut c_void, count: size_t) -> ssize_t;
    pub fn write(fd: c_int, buf: *const c_void, count: size_t) -> ssize_t;
    pub fn open(path: *const c_char, flag: c_int, ...) -> c_int;
    pub fn close(fd: c_int) -> c_int;
    pub fn dup2(oldfd: c_int, newfd: c_int) -> c_int;
    pub fn execve(path: *const c_char, argv: *const *const c_char, envp: *const *const c_char) -> c_int;
    pub fn chdir(path: *const c_char) -> c_int;
    pub fn exit(status: c_int) -> !;
    // poweroff 为 FormaOS 私有扩展，2026-10-21 声明层去重：仅保留
    // libsystem-sys(libsystem::api) 一处声明。
    pub fn setuid(uid: uid_t) -> c_int;
    pub fn setgid(gid: gid_t) -> c_int;
    pub fn setsid() -> pid_t;
    pub fn setpgid(pid: pid_t, pgid: pid_t) -> c_int;
    pub fn getpgrp() -> pid_t;
    pub fn tcsetpgrp(fd: c_int, pgrp: pid_t) -> c_int;
    pub fn ioctl(fd: c_int, request: c_ulong, ...) -> c_int;
    pub fn poll(fds: *mut pollfd, nfds: usize, timeout: c_int) -> c_int;
    pub fn nanosleep(req: *const timespec, rem: *mut timespec) -> c_int;
    pub fn kill(pid: pid_t, sig: c_int) -> c_int;
    /// sigqueue(pid, sig, sigval)：带值投递（POSIX.1b）。
    pub fn sigqueue(pid: pid_t, sig: c_int, value: sigval) -> c_int;
    /// POSIX 命名内存对象。
    pub fn shm_open(name: *const c_char, flags: c_int, mode: mode_t) -> c_int;
    pub fn shm_unlink(name: *const c_char) -> c_int;

    /// POSIX 驻留保证：锁定页面禁止换出（受 RLIMIT_MEMLOCK 约束）。
    pub fn mlock(addr: *const c_void, len: size_t) -> c_int;
    pub fn munlock(addr: *const c_void, len: size_t) -> c_int;
    pub fn mlockall(flags: c_int) -> c_int;
    pub fn munlockall() -> c_int;

    /// POSIX 信号量（命名 + 带超时）。
    pub fn sem_timedwait(sem: *mut sem_t, abstime: *const timespec) -> c_int;
    pub fn sem_getvalue(sem: *mut sem_t, sval: *mut c_int) -> c_int;
    pub fn sem_open(name: *const c_char, oflag: c_int, mode: mode_t, value: c_uint) -> *mut sem_t;
    pub fn sem_close(sem: *mut sem_t) -> c_int;
    pub fn sem_unlink(name: *const c_char) -> c_int;

    /// 原子信号掩码 + 就绪等待。
    pub fn pselect(
        nfds: c_int,
        readfds: *mut fd_set,
        writefds: *mut fd_set,
        exceptfds: *mut fd_set,
        timeout: *const timespec,
        sigmask: *const sigset_t,
    ) -> c_int;

    // POSIX 消息队列（记录 + 优先级，容量受 attr 限制）。
    pub fn mq_open(
        name: *const c_char,
        oflag: c_int,
        mode: mode_t,
        maxmsg: c_uint,
        msgsize: c_uint,
    ) -> mqd_t;
    pub fn mq_send(mqdes: mqd_t, msg_ptr: *const c_char, msg_len: size_t, msg_prio: c_uint) -> c_int;
    pub fn mq_receive(
        mqdes: mqd_t,
        msg_ptr: *mut c_char,
        msg_len: size_t,
        msg_prio: *mut c_uint,
    ) -> ssize_t;
    pub fn mq_timedreceive(
        mqdes: mqd_t,
        msg_ptr: *mut c_char,
        msg_len: size_t,
        msg_prio: *mut c_uint,
        abstime: *const timespec,
    ) -> ssize_t;
    pub fn mq_notify(mqdes: mqd_t, sevp: *const sigevent) -> c_int;
    pub fn mq_timedsend(
        mqdes: mqd_t,
        msg_ptr: *const c_char,
        msg_len: size_t,
        msg_prio: c_uint,
        abstime: *const timespec,
    ) -> c_int;
    pub fn mq_unlink(name: *const c_char) -> c_int;
    pub fn mq_getattr(mqdes: mqd_t, attr: *mut mq_attr) -> c_int;

    pub fn setenv(name: *const c_char, value: *const c_char, overwrite: c_int) -> c_int;
    pub fn unsetenv(name: *const c_char) -> c_int;
    pub fn getpid() -> pid_t;
    pub fn getuid() -> uid_t;
    pub fn getgid() -> gid_t;
    pub fn getgrgid(gid: gid_t) -> *mut group;
    pub fn getgrnam(name: *const c_char) -> *mut group;
    pub fn getpwnam(name: *const c_char) -> *mut passwd;
    pub fn getpwuid(uid: uid_t) -> *mut passwd;
    pub fn getcwd(buf: *mut c_char, size: size_t) -> *mut c_char;
    pub fn mkdir(path: *const c_char, mode: mode_t) -> c_int;
    pub fn rmdir(path: *const c_char) -> c_int;
    pub fn chmod(path: *const c_char, mode: mode_t) -> c_int;
    pub fn pipe(fds: *mut c_int) -> c_int;
    pub fn waitpid(pid: pid_t, status: *mut c_int, options: c_int) -> pid_t;
    pub fn fork() -> pid_t;
    pub fn getdents(fd: c_int, buf: *mut c_char, count: size_t) -> ssize_t;
    pub fn getdents64(fd: c_int, dirp: *mut c_void, count: size_t) -> ssize_t;
    pub fn sem_init(sem: *mut sem_t, pshared: c_int, value: c_uint) -> c_int;
    pub fn sem_wait(sem: *mut sem_t) -> c_int;
    pub fn sem_trywait(sem: *mut sem_t) -> c_int;
    pub fn sem_post(sem: *mut sem_t) -> c_int;
    pub fn sem_destroy(sem: *mut sem_t) -> c_int;

    pub fn mmap(addr: *mut c_void, length: size_t, prot: c_int, flags: c_int, fd: c_int, offset: off_t) -> *mut c_void;
    pub fn munmap(addr: *mut c_void, length: size_t) -> c_int;
    pub fn mprotect(addr: *mut c_void, length: size_t, prot: c_int) -> c_int;
    pub fn madvise(addr: *mut c_void, length: size_t, advice: c_int) -> c_int;

    pub fn sched_yield() -> c_int;
    pub fn sched_setscheduler(pid: pid_t, policy: c_int, param: *const sched_param) -> c_int;
    pub fn sched_getscheduler(pid: pid_t) -> c_int;
    pub fn sched_getparam(pid: pid_t, param: *mut sched_param) -> c_int;
    pub fn strerror(errnum: c_int) -> *mut c_char;
    pub fn setlocale(category: c_int, locale: *const c_char) -> *mut c_char;
    pub fn nl_langinfo(item: nl_item) -> *mut c_char;

    // FormaOS capability / sandbox / audit primitives.  The wire formats are
    // documented in shared/abi/src/security.rs.
    pub fn cap_query(cap: c_int, out: *mut c_void) -> c_int;
    pub fn cap_restrict(cap: c_int, rights: u32) -> c_int;
    pub fn cap_grant(cap: c_int, pid: pid_t, out: *mut c_int) -> c_int;
    pub fn cap_transfer(cap: c_int, pid: pid_t, out: *mut c_int) -> c_int;
    pub fn cap_revoke(cap: c_int) -> c_int;
    pub fn sandbox_create(flags: u32, max_fds: u32) -> c_int;
    pub fn sandbox_enter(token: c_int) -> c_int;
    pub fn sandbox_set_policy(token: c_int, flags: u32, max_fds: u32) -> c_int;
    pub fn sandbox_query_policy(token: c_int, out: *mut c_void) -> c_int;
    pub fn audit_open(flags: u32) -> c_int;
    pub fn audit_read(buf: *mut c_void, len: size_t) -> ssize_t;
    pub fn audit_set_filter(mask: u32) -> c_int;
    pub fn privilege_drop(flags: u32) -> c_int;
    pub fn cred_get(out: *mut c_void) -> c_int;
}

#[repr(C)]
pub struct sched_param {
    pub sched_priority: c_int,
}

/// SCHED_SPORADIC 的扩展参数（POSIX ss_* 字段）；独立结构以免破坏
/// 既有 4 字节 `sched_param` 的调用方。
#[repr(C)]
pub struct sched_param_sporadic {
    pub sched_priority: c_int,
    pub sched_ss_low_priority: c_int,
    pub sched_ss_repl_period_ns: u64,
    pub sched_ss_init_budget_ns: u64,
}

extern "C" {
    pub fn sched_setscheduler_sporadic(
        pid: pid_t,
        policy: c_int,
        param: *const sched_param_sporadic,
    ) -> c_int;
}

// glibc ABI values; must stay in sync with userspace/libsystem/src/posix.rs
// (libsystem.so implements nl_langinfo and switches on these exact numbers).
pub type nl_item = c_int;
pub const LC_TIME: c_int = 2;
pub const LC_COLLATE: c_int = 3;
pub const ABMON_1: nl_item = 0x2000e;
pub const ABMON_2: nl_item = ABMON_1 + 1;
pub const ABMON_3: nl_item = ABMON_1 + 2;
pub const ABMON_4: nl_item = ABMON_1 + 3;
pub const ABMON_5: nl_item = ABMON_1 + 4;
pub const ABMON_6: nl_item = ABMON_1 + 5;
pub const ABMON_7: nl_item = ABMON_1 + 6;
pub const ABMON_8: nl_item = ABMON_1 + 7;
pub const ABMON_9: nl_item = ABMON_1 + 8;
pub const ABMON_10: nl_item = ABMON_1 + 9;
pub const ABMON_11: nl_item = ABMON_1 + 10;
pub const ABMON_12: nl_item = ABMON_1 + 11;
pub const D_T_FMT: nl_item = 0x20028;
