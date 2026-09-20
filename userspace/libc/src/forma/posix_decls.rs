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
    pub fn poweroff() -> !;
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
    pub fn setenv(name: *const c_char, value: *const c_char, overwrite: c_int) -> c_int;
    pub fn unsetenv(name: *const c_char) -> c_int;
    pub fn getpid() -> pid_t;
    pub fn getuid() -> uid_t;
    pub fn getgid() -> gid_t;
    pub fn getcwd(buf: *mut c_char, size: size_t) -> *mut c_char;
    pub fn mkdir(path: *const c_char, mode: mode_t) -> c_int;
    pub fn rmdir(path: *const c_char) -> c_int;
    pub fn chmod(path: *const c_char, mode: mode_t) -> c_int;
    pub fn pipe(fds: *mut c_int) -> c_int;
    pub fn waitpid(pid: pid_t, status: *mut c_int, options: c_int) -> pid_t;
    pub fn fork() -> pid_t;
    pub fn getdents(fd: c_int, buf: *mut c_char, count: size_t) -> ssize_t;
    pub fn getdents64(fd: c_int, dirp: *mut c_void, count: size_t) -> ssize_t;

    pub fn mmap(addr: *mut c_void, length: size_t, prot: c_int, flags: c_int, fd: c_int, offset: off_t) -> *mut c_void;
    pub fn munmap(addr: *mut c_void, length: size_t) -> c_int;
    pub fn mprotect(addr: *mut c_void, length: size_t, prot: c_int) -> c_int;

    pub fn sched_yield() -> c_int;
    pub fn sched_setscheduler(pid: pid_t, policy: c_int, param: *const sched_param) -> c_int;
    pub fn sched_getscheduler(pid: pid_t) -> c_int;
    pub fn sched_getparam(pid: pid_t, param: *mut sched_param) -> c_int;
}

#[repr(C)]
pub struct sched_param {
    pub sched_priority: c_int,
}
