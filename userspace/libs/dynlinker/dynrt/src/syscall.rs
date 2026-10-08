// userspace/dynrt/src/syscall.rs — 系统调用封装（x86_64 syscall/sysret 快速路径）
// （机制升级：从 int 0x80 改为 syscall 指令；ABI 采用 System-V 风格：
//  rax=nr, 参数 rdi/rsi/rdx/r10/r8/r9，返回值 rax；rcx/r11 被 syscall 指令占用。
//  内核 syscall_entry 会把这些参数归一到统一 TrapFrame 后交 dispatch 处理。）

use core::arch::asm;

// ABI 编号来自独立 crate（阶段一收敛）。
use forma_abi;

// 系统调用号（Linux i386）
pub const SYS_EXIT: u32 = forma_abi::SYS_EXIT;
pub const SYS_FORK: u32 = forma_abi::SYS_FORK;
pub const SYS_READ: u32 = forma_abi::SYS_READ;
pub const SYS_WRITE: u32 = forma_abi::SYS_WRITE;
pub const SYS_OPEN: u32 = forma_abi::SYS_OPEN;
pub const SYS_OPENAT: u32 = forma_abi::SYS_OPENAT;
pub const SYS_MKDIRAT: u32 = forma_abi::SYS_MKDIRAT;
pub const SYS_FSTATAT: u32 = forma_abi::SYS_FSTATAT;
pub const SYS_UNLINKAT: u32 = forma_abi::SYS_UNLINKAT;
pub const SYS_RENAMEAT: u32 = forma_abi::SYS_RENAMEAT;
pub const SYS_CLOSE: u32 = forma_abi::SYS_CLOSE;
pub const SYS_CREAT: u32 = forma_abi::SYS_CREAT;
pub const SYS_WAIT4: u32 = forma_abi::SYS_WAIT4;
pub const SYS_SETPGID: u32 = forma_abi::SYS_SETPGID;
pub const SYS_GETPGRP: u32 = forma_abi::SYS_GETPGRP;
pub const SYS_SETSID: u32 = forma_abi::SYS_SETSID;
pub const SYS_GETPGID: u32 = forma_abi::SYS_GETPGID;
pub const SYS_GETSID: u32 = forma_abi::SYS_GETSID;
pub const SYS_TCGETPGRP: u32 = forma_abi::SYS_TCGETPGRP;
pub const SYS_TCSETPGRP: u32 = forma_abi::SYS_TCSETPGRP;
pub const SYS_EXECVE: u32 = forma_abi::SYS_EXECVE;
pub const SYS_GETCWD: u32 = forma_abi::SYS_GETCWD;
pub const SYS_CHDIR: u32 = forma_abi::SYS_CHDIR;
pub const SYS_LSEEK: u32 = forma_abi::SYS_LSEEK;
pub const SYS_ACCESS: u32 = forma_abi::SYS_ACCESS;
pub const SYS_UMASK: u32 = forma_abi::SYS_UMASK;
pub const SYS_FTRUNCATE: u32 = forma_abi::SYS_FTRUNCATE;
pub const SYS_UNLINK: u32 = forma_abi::SYS_UNLINK;
pub const SYS_RENAME: u32 = forma_abi::SYS_RENAME;
pub const SYS_MKDIR: u32 = forma_abi::SYS_MKDIR;
pub const SYS_RMDIR: u32 = forma_abi::SYS_RMDIR;
pub const SYS_DUP: u32 = forma_abi::SYS_DUP;
pub const SYS_PIPE: u32 = forma_abi::SYS_PIPE;
pub const SYS_TTY_COL: u32 = forma_abi::SYS_TTY_COL;
pub const SYS_GETENV: u32 = forma_abi::SYS_GETENV;
pub const SYS_SETENV: u32 = forma_abi::SYS_SETENV;
pub const SYS_UNSETENV: u32 = forma_abi::SYS_UNSETENV;
pub const SYS_DUP2: u32 = forma_abi::SYS_DUP2;
pub const SYS_GETPID: u32 = forma_abi::SYS_GETPID;
pub const SYS_GETUID: u32 = forma_abi::SYS_GETUID;
pub const SYS_GETGID: u32 = forma_abi::SYS_GETGID;
pub const SYS_MMAP: u32 = forma_abi::SYS_MMAP;
pub const SYS_MUNMAP: u32 = forma_abi::SYS_MUNMAP;
pub const SYS_GETPROCS: u32 = forma_abi::SYS_GETPROCS;
pub const SYS_STAT: u32 = forma_abi::SYS_STAT;
pub const SYS_FSTAT: u32 = forma_abi::SYS_FSTAT;
pub const SYS_GETDENTS64: u32 = forma_abi::SYS_GETDENTS64;
pub const SYS_CHMOD: u32 = forma_abi::SYS_CHMOD;
pub const SYS_STAT_META: u32 = forma_abi::SYS_STAT_META;
pub const SYS_FSTAT_META: u32 = forma_abi::SYS_FSTAT_META;
pub const SYS_SETUID: u32 = forma_abi::SYS_SETUID;
pub const SYS_SETGID: u32 = forma_abi::SYS_SETGID;
pub const SYS_SYSTEM_WRITE: u32 = forma_abi::SYS_SYSTEM_WRITE;
pub const SYS_SCHEDSTAT: u32 = forma_abi::SYS_SCHEDSTAT;
pub const SYS_SWAPOUT: u32 = forma_abi::SYS_SWAPOUT;
pub const SYS_DSM_LOOKUP: u32 = forma_abi::SYS_DSM_LOOKUP;
pub const SYS_DSM_ATTACH: u32 = forma_abi::SYS_DSM_ATTACH;
pub const SYS_PTY_ALLOC: u32 = forma_abi::SYS_PTY_ALLOC;
pub const SYS_PTY_QUERY: u32 = forma_abi::SYS_PTY_QUERY;
pub const SYS_CLOCK_GETTIME: u32 = forma_abi::SYS_CLOCK_GETTIME;
pub const SYS_NANOSLEEP: u32 = forma_abi::SYS_NANOSLEEP;
pub const SYS_IOCTL: u32 = forma_abi::SYS_IOCTL;
pub const SYS_POLL: u32 = forma_abi::SYS_POLL;
pub const SYS_SELECT: u32 = forma_abi::SYS_SELECT;
pub const SYS_REBOOT: u32 = forma_abi::SYS_REBOOT;
pub const SYS_ARCH_PRCTL: u32 = forma_abi::SYS_ARCH_PRCTL;
pub const SYS_MPROTECT: u32 = forma_abi::SYS_MPROTECT;
pub const SYS_CLONE: u32 = forma_abi::SYS_CLONE;
pub const SYS_SCHED_YIELD: u32 = forma_abi::SYS_SCHED_YIELD;
/// S1: POSIX 调度类 syscall（内核编号 143/144/145，见 src/subsystem/syscall）。
pub const SYS_SCHED_GETPARAM: u32 = forma_abi::SYS_SCHED_GETPARAM;
pub const SYS_SCHED_SETSCHEDULER: u32 = forma_abi::SYS_SCHED_SETSCHEDULER;
pub const SYS_SCHED_GETSCHEDULER: u32 = forma_abi::SYS_SCHED_GETSCHEDULER;

/// POSIX 调度策略（与内核 sched.rs SCHED_* 一致）。
pub const SCHED_OTHER: i32 = 0;
pub const SCHED_FIFO: i32 = 1;
pub const SCHED_RR: i32 = 2;

/// POSIX struct sched_param（内核只读 sched_priority 字段）。
#[repr(C)]
pub struct SchedParam {
    pub sched_priority: i32,
}
pub const SYS_RTLD_REGISTER_FINI: u32 = forma_abi::SYS_RTLD_REGISTER_FINI;
pub const SYS_RTLD_REGISTER_TLS: u32 = forma_abi::SYS_RTLD_REGISTER_TLS;
pub const SYS_RTLD_UNREGISTER_TLS: u32 = forma_abi::SYS_RTLD_UNREGISTER_TLS;
pub const SYS_RTLD_ROLLBACK_TLS: u32 = forma_abi::SYS_RTLD_ROLLBACK_TLS;
/// Transfer from the dynamic linker to the program entry using the original
/// System-V entry stack. The kernel validates and installs the return frame.
pub const SYS_RTLD_ENTER: u32 = forma_abi::SYS_RTLD_ENTER;
/// Replace an dynlinker reservation page with a validated shared `/System/lib`
/// page.  This is intentionally not exposed as a general file-backed mmap.
pub const SYS_RTLD_MAP_LIBRARY_PAGE: u32 = forma_abi::SYS_RTLD_MAP_LIBRARY_PAGE;
pub const SYS_RTLD_MAP_LIBRARY_PAGES: u32 = forma_abi::SYS_RTLD_MAP_LIBRARY_PAGES;
pub const SYS_RTLD_MAP_SHARED_IMAGE_PAGES: u32 = forma_abi::SYS_RTLD_MAP_SHARED_IMAGE_PAGES;
/// Replace an dynlinker reservation page with a page from the validated
/// packed system shared image. The kernel owns cache-file and ELF checks.
pub const SYS_RTLD_MAP_SHARED_IMAGE_PAGE: u32 = forma_abi::SYS_RTLD_MAP_SHARED_IMAGE_PAGE;
/// Query the kernel-owned TP-relative offset for an active TLS module.
pub const SYS_RTLD_TLS_MODULE_OFFSET: u32 = forma_abi::SYS_RTLD_TLS_MODULE_OFFSET;
/// Enter/leave/query the kernel-owned loader read-side epoch protocol.
pub const SYS_RTLD_EPOCH: u32 = forma_abi::SYS_RTLD_EPOCH;

// 信号相关系统调用号（本内核自定，见 src/syscall.rs dispatch）
pub const SYS_KILL: u32 = forma_abi::SYS_KILL;
pub const SYS_SIGACTION: u32 = forma_abi::SYS_SIGACTION;
pub const SYS_RTC_READ: u32 = forma_abi::SYS_RTC_READ; // 读 CMOS RTC → "YYYY-MM-DD HH:MM:SS\n"
pub const SYS_SIGRETURN: u32 = forma_abi::SYS_SIGRETURN;
pub const SYS_SIGPROCMASK: u32 = forma_abi::SYS_SIGPROCMASK;
pub const SYS_SIGRESTORER: u32 = forma_abi::SYS_SIGRESTORER;

// POSIX 信号号（Linux i386 值）
pub const SIGHUP: u32 = 1;
pub const SIGINT: u32 = 2;
pub const SIGQUIT: u32 = 3;
pub const SIGKILL: u32 = 9;
pub const SIGTSTP: u32 = 20;
pub const SIGSEGV: u32 = 11;
pub const SIGTERM: u32 = 15;
pub const SIGCHLD: u32 = 17;

// sigprocmask how
pub const SIG_BLOCK: u32 = 0;
pub const SIG_UNBLOCK: u32 = 1;
pub const SIG_SETMASK: u32 = 2;

// 特殊 handler 值
pub const SIG_DFL: usize = 0;
pub const SIG_IGN: usize = 1;

// open flags (Linux i386 ABI)
pub const O_RDONLY: u32 = 0;
pub const O_WRONLY: u32 = 1;
pub const O_RDWR: u32 = 2;
pub const O_CREAT: u32 = 0o100;
pub const O_EXCL: u32 = 0o200;
pub const O_TRUNC: u32 = 0o1000;
pub const O_APPEND: u32 = 0o2000;

pub const PROT_READ: u32 = 1;
pub const PROT_WRITE: u32 = 2;
pub const PROT_EXEC: u32 = 4;

// 与内核 sys_mm.rs 的判定一致：MAP_ANONYMOUS=0x20；内核同时接受 fd==-1
// 作为匿名映射信号（libc 的 MAP_ANONYMOUS=0o2000 与内核位不同，libc 靠
// fd==-1 走匿名；dynrt 这里两者都给）。
pub const MAP_ANONYMOUS: u32 = 0x20;
pub const MAP_PRIVATE: u32 = 0x02;
pub const MAP_SHARED: u32 = 0x01;

pub const SEEK_SET: u32 = 0;
pub const SEEK_CUR: u32 = 1;
pub const SEEK_END: u32 = 2;
pub const F_OK: u32 = 0;
pub const X_OK: u32 = 1;
pub const W_OK: u32 = 2;
pub const R_OK: u32 = 4;
pub const AT_FDCWD: i32 = -100;
pub const AT_REMOVEDIR: u32 = 0x200;

/// syscall0 — 无参数系统调用
#[inline(always)]
pub unsafe fn syscall0(nr: u32) -> i32 {
    let ret: u64;
    asm!(
        "syscall",
        inlateout("rax") nr as u64 => ret,
        lateout("rcx") _, lateout("r11") _,
        options(nostack)
    );
    ret as i32
}

/// syscall1 — 1个参数（System-V: arg1=rdi）
#[inline(always)]
pub unsafe fn syscall1(nr: u32, a: u64) -> i32 {
    let ret: u64;
    asm!(
        "syscall",
        inlateout("rax") nr as u64 => ret,
        in("rdi") a,
        lateout("rcx") _, lateout("r11") _,
        options(nostack)
    );
    ret as i32
}

#[inline(always)]
pub unsafe fn syscall1_raw(nr: u32, a: u64) -> u64 {
    let ret: u64;
    asm!(
        "syscall",
        inlateout("rax") nr as u64 => ret,
        in("rdi") a,
        lateout("rcx") _, lateout("r11") _,
        options(nostack)
    );
    ret
}

/// syscall2 — 2个参数（rdi, rsi）
#[inline(always)]
pub unsafe fn syscall2(nr: u32, a: u64, b: u64) -> i32 {
    let ret: u64;
    asm!(
        "syscall",
        inlateout("rax") nr as u64 => ret,
        in("rdi") a,
        in("rsi") b,
        lateout("rcx") _, lateout("r11") _,
        options(nostack)
    );
    ret as i32
}

/// syscall2_raw preserves the full RAX value for pointer-returning calls such
/// as mmap. Negative errno values are sign-extended by the caller.
#[inline(always)]
pub unsafe fn syscall2_raw(nr: u32, a: u64, b: u64) -> u64 {
    let ret: u64;
    asm!(
        "syscall",
        inlateout("rax") nr as u64 => ret,
        in("rdi") a,
        in("rsi") b,
        lateout("rcx") _, lateout("r11") _,
        options(nostack)
    );
    ret
}

/// syscall3 — 3个参数（rdi, rsi, rdx）
#[inline(always)]
pub unsafe fn syscall3(nr: u32, a: u64, b: u64, c: u64) -> i32 {
    let ret: u64;
    asm!(
        "syscall",
        inlateout("rax") nr as u64 => ret,
        in("rdi") a,
        in("rsi") b,
        in("rdx") c,
        lateout("rcx") _, lateout("r11") _,
        options(nostack)
    );
    ret as i32
}

#[inline(always)]
pub unsafe fn syscall3_raw(nr: u32, a: u64, b: u64, c: u64) -> u64 {
    let ret: u64;
    asm!(
        "syscall",
        inlateout("rax") nr as u64 => ret,
        in("rdi") a,
        in("rsi") b,
        in("rdx") c,
        lateout("rcx") _, lateout("r11") _,
        options(nostack)
    );
    ret
}

#[inline(always)]
pub unsafe fn syscall4(nr: u32, a: u64, b: u64, c: u64, d: u64) -> i32 {
    let ret: u64;
    asm!(
        "syscall",
        inlateout("rax") nr as u64 => ret,
        in("rdi") a, in("rsi") b, in("rdx") c, in("r10") d,
        lateout("rcx") _, lateout("r11") _, options(nostack)
    );
    ret as i32
}

/// syscall5 鈥?x86_64 syscall ABI: arg4=r10, arg5=r8.
#[inline(always)]
pub unsafe fn syscall5(nr: u32, a: u64, b: u64, c: u64, d: u64, e: u64) -> i32 {
    let ret: u64;
    asm!(
        "syscall",
        inlateout("rax") nr as u64 => ret,
        in("rdi") a,
        in("rsi") b,
        in("rdx") c,
        in("r10") d,
        in("r8") e,
        lateout("rcx") _, lateout("r11") _,
        options(nostack)
    );
    ret as i32
}

/// x86_64 syscall ABI: the sixth argument is passed in r9.
#[inline(always)]
pub unsafe fn syscall6(nr: u32, a: u64, b: u64, c: u64, d: u64, e: u64, f: u64) -> i32 {
    let ret: u64;
    asm!(
        "syscall",
        inlateout("rax") nr as u64 => ret,
        in("rdi") a, in("rsi") b, in("rdx") c, in("r10") d, in("r8") e, in("r9") f,
        lateout("rcx") _, lateout("r11") _, options(nostack)
    );
    ret as i32
}

/// syscall6_raw — 6 参系统调用，返回完整 u64（mmap 地址可能高于 i32 范围）。
#[inline(always)]
pub unsafe fn syscall6_raw(nr: u32, a: u64, b: u64, c: u64, d: u64, e: u64, f: u64) -> u64 {
    let ret: u64;
    asm!(
        "syscall",
        inlateout("rax") nr as u64 => ret,
        in("rdi") a, in("rsi") b, in("rdx") c, in("r10") d, in("r8") e, in("r9") f,
        lateout("rcx") _, lateout("r11") _, options(nostack)
    );
    ret
}

// ---------- 类型安全封装 ----------

pub fn exit(code: i32) -> ! {
    unsafe { syscall1(SYS_EXIT, code as u64) };
    loop {}
}

pub fn fork() -> i32 {
    unsafe { syscall0(SYS_FORK) }
}

pub fn read(fd: u32, buf: &mut [u8]) -> i32 {
    unsafe {
        syscall3(
            SYS_READ,
            fd as u64,
            buf.as_mut_ptr() as u64,
            buf.len() as u64,
        )
    }
}

pub fn write(fd: u32, buf: &[u8]) -> i32 {
    unsafe { syscall3(SYS_WRITE, fd as u64, buf.as_ptr() as u64, buf.len() as u64) }
}

pub fn open(path: &[u8], flags: u32) -> i32 {
    unsafe { syscall2(SYS_OPEN, path.as_ptr() as u64, flags as u64) }
}

pub fn openat(dirfd: i32, path: &[u8], flags: u32) -> i32 {
    unsafe { syscall3(SYS_OPENAT, dirfd as u64, path.as_ptr() as u64, flags as u64) }
}

pub fn close(fd: u32) -> i32 {
    unsafe { syscall1(SYS_CLOSE, fd as u64) }
}

/// execve(path, argv, envp) — path 和 argv 均为裸指针
/// 简单封装：argv[0]=path, argv[1]=NULL, envp=NULL
/// argv 数组使用 8 字节槽（System-V x86_64），与内核 sys_exec 一致。
pub fn exec(path: &[u8]) -> i32 {
    // 构造 argv: [ptr_to_path, 0]
    let argv: [u64; 2] = [path.as_ptr() as u64, 0];
    unsafe { syscall3(SYS_EXECVE, path.as_ptr() as u64, argv.as_ptr() as u64, 0u64) }
}

/// execve 带完整 argv。argv_ptrs 必须是以 0 结尾的指针数组（8 字节/项），
/// 每个非零元素指向一个 nul 结尾的字符串。
pub fn exec_argv(path: &[u8], argv_ptrs: &[u64]) -> i32 {
    unsafe {
        syscall3(
            SYS_EXECVE,
            path.as_ptr() as u64,
            argv_ptrs.as_ptr() as u64,
            0u64,
        )
    }
}

pub fn wait(status: &mut i32) -> i32 {
    unsafe { syscall3(SYS_WAIT4, u32::MAX as u64, status as *mut i32 as u64, 0u64) }
}

pub fn waitpid(pid: u32, status: &mut i32) -> i32 {
    unsafe { syscall3(SYS_WAIT4, pid as u64, status as *mut i32 as u64, 0u64) }
}

/// waitpid with options（作业控制：WUNTRACED=2）。
/// FormaOS DSM：按名查找共享内存段（name 为 NUL 结尾字节串），返回句柄。
pub fn dsm_lookup(name: &[u8]) -> i32 {
    unsafe { syscall1(SYS_DSM_LOOKUP, name.as_ptr() as u64) }
}

/// FormaOS DSM：映射共享内存段，返回用户虚拟地址。
pub fn dsm_attach(shm: u64) -> i32 {
    unsafe { syscall1(SYS_DSM_ATTACH, shm) }
}

/// FormaOS pty：分配 pty（flags=1 为控制台槽位 0），路径写入 path。
pub fn pty_alloc(path: &mut [u8], max_len: usize, flags: u32) -> i32 {
    unsafe { syscall3(SYS_PTY_ALLOC, path.as_mut_ptr() as u64, max_len as u64, flags as u64) }
}

/// FormaOS pty：查询全部槽位状态到 buf（每槽 20B）。
pub fn pty_query(buf: &mut [u8], max_len: usize) -> i32 {
    unsafe { syscall3(SYS_PTY_QUERY, buf.as_mut_ptr() as u64, max_len as u64, 0) }
}

pub fn waitpid_opts(pid: u32, status: &mut i32, options: u32) -> i32 {
    unsafe { syscall3(SYS_WAIT4, pid as u64, status as *mut i32 as u64, options as u64) }
}

pub fn setpgid(pid: u32, pgid: u32) -> i32 {
    unsafe { syscall2(SYS_SETPGID, pid as u64, pgid as u64) }
}

pub fn getpgrp() -> i32 {
    unsafe { syscall0(SYS_GETPGRP) }
}

pub fn setsid() -> i32 {
    unsafe { syscall0(SYS_SETSID) }
}

pub fn tcgetpgrp(fd: u32) -> i32 {
    unsafe { syscall1(SYS_TCGETPGRP, fd as u64) }
}

pub fn tcsetpgrp(fd: u32, pgrp: u32) -> i32 {
    unsafe { syscall2(SYS_TCSETPGRP, fd as u64, pgrp as u64) }
}

pub fn pipe(fds: &mut [i32; 2]) -> i32 {
    unsafe { syscall1(SYS_PIPE, fds.as_mut_ptr() as u64) }
}

pub fn dup2(old: u32, new: u32) -> i32 {
    unsafe { syscall2(SYS_DUP2, old as u64, new as u64) }
}

pub fn dup(old: u32) -> i32 {
    unsafe { syscall1(SYS_DUP, old as u64) }
}

pub fn getcwd(buf: &mut [u8]) -> i32 {
    unsafe { syscall2(SYS_GETCWD, buf.as_mut_ptr() as u64, buf.len() as u64) }
}

#[repr(C)]
#[derive(Copy, Clone, Default)]
pub struct FileStat {
    pub size: u64,
    pub is_dir: u32,
    pub ctime: u64,
    pub mtime: u64,
}

#[repr(C)]
#[derive(Copy, Clone, Default)]
pub struct FileMeta {
    pub size: u64,
    pub is_dir: u32,
    pub ctime: u64,
    pub mtime: u64,
    pub uid: u32,
    pub gid: u32,
    pub mode: u32,
}

pub fn stat(path: &[u8], out: &mut FileStat) -> i32 {
    let mut raw = [0u8; 40];
    let ret = unsafe { syscall2(SYS_STAT, path.as_ptr() as u64, raw.as_mut_ptr() as u64) };
    if ret < 0 {
        return ret;
    }
    decode_stat(&raw, out);
    0
}

pub fn fstat(fd: u32, out: &mut FileStat) -> i32 {
    let mut raw = [0u8; 40];
    let ret = unsafe { syscall2(SYS_FSTAT, fd as u64, raw.as_mut_ptr() as u64) };
    if ret < 0 {
        return ret;
    }
    decode_stat(&raw, out);
    0
}

pub fn lseek(fd: u32, offset: i64, whence: u32) -> i64 {
    unsafe { syscall3_raw(SYS_LSEEK, fd as u64, offset as u64, whence as u64) as i64 }
}

pub fn ftruncate(fd: u32, len: u64) -> i32 {
    unsafe { syscall2(SYS_FTRUNCATE, fd as u64, len) }
}

fn decode_meta(raw: &[u8; 40], out: &mut FileMeta) {
    out.size = le_u64(raw, 0);
    out.is_dir = le_u32(raw, 8);
    out.ctime = le_u64(raw, 12);
    out.mtime = le_u64(raw, 20);
    out.uid = le_u32(raw, 28);
    out.gid = le_u32(raw, 32);
    out.mode = le_u32(raw, 36);
}

fn decode_stat(raw: &[u8; 40], out: &mut FileStat) {
    out.size = le_u64(raw, 0);
    out.is_dir = le_u32(raw, 8);
    out.ctime = le_u64(raw, 12);
    out.mtime = le_u64(raw, 20);
}

fn le_u32(raw: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        raw[offset],
        raw[offset + 1],
        raw[offset + 2],
        raw[offset + 3],
    ])
}

fn le_u64(raw: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes([
        raw[offset],
        raw[offset + 1],
        raw[offset + 2],
        raw[offset + 3],
        raw[offset + 4],
        raw[offset + 5],
        raw[offset + 6],
        raw[offset + 7],
    ])
}

pub fn stat_meta(path: &[u8], out: &mut FileMeta) -> i32 {
    let mut raw = [0u8; 40];
    let ret = unsafe { syscall2(SYS_STAT_META, path.as_ptr() as u64, raw.as_mut_ptr() as u64) };
    if ret < 0 {
        return ret;
    }
    decode_meta(&raw, out);
    0
}

pub fn fstat_meta(fd: u32, out: &mut FileMeta) -> i32 {
    let mut raw = [0u8; 40];
    let ret = unsafe { syscall2(SYS_FSTAT_META, fd as u64, raw.as_mut_ptr() as u64) };
    if ret < 0 {
        return ret;
    }
    decode_meta(&raw, out);
    0
}

pub fn fstatat(dirfd: i32, path: &[u8], out: &mut FileMeta, flags: u32) -> i32 {
    let mut raw = [0u8; 40];
    let ret = unsafe {
        syscall4(
            SYS_FSTATAT,
            dirfd as u64,
            path.as_ptr() as u64,
            raw.as_mut_ptr() as u64,
            flags as u64,
        )
    };
    if ret < 0 {
        return ret;
    }
    decode_meta(&raw, out);
    0
}

pub fn mkdirat(dirfd: i32, path: &[u8], mode: u32) -> i32 {
    unsafe { syscall3(SYS_MKDIRAT, dirfd as u64, path.as_ptr() as u64, mode as u64) }
}

pub fn unlinkat(dirfd: i32, path: &[u8], flags: u32) -> i32 {
    unsafe {
        syscall3(
            SYS_UNLINKAT,
            dirfd as u64,
            path.as_ptr() as u64,
            flags as u64,
        )
    }
}

pub fn renameat(old_dirfd: i32, old: &[u8], new_dirfd: i32, new: &[u8]) -> i32 {
    unsafe {
        syscall4(
            SYS_RENAMEAT,
            old_dirfd as u64,
            old.as_ptr() as u64,
            new_dirfd as u64,
            new.as_ptr() as u64,
        )
    }
}

pub fn chmod(path: &[u8], mode: u32) -> i32 {
    unsafe { syscall2(SYS_CHMOD, path.as_ptr() as u64, mode as u64) }
}

pub fn umask(mask: u32) -> i32 {
    unsafe { syscall1(SYS_UMASK, mask as u64) }
}
pub fn access(path: &[u8], mode: u32) -> i32 {
    unsafe { syscall2(SYS_ACCESS, path.as_ptr() as u64, mode as u64) }
}

/// Raw Linux dirent64 records from an open directory fd.
pub fn getdents64(fd: u32, buf: &mut [u8]) -> i32 {
    unsafe {
        syscall3(
            SYS_GETDENTS64,
            fd as u64,
            buf.as_mut_ptr() as u64,
            buf.len() as u64,
        )
    }
}

/// Compatibility iterator buffer for existing FormaOS programs.  New code
/// should use `getdents64`; this function compacts records to `name\n`.
pub fn getdents(fd: u32, buf: &mut [u8]) -> i32 {
    let n = getdents64(fd, buf);
    if n <= 0 {
        return n;
    }
    let mut src = 0usize;
    let mut dst = 0usize;
    while src + 19 <= n as usize {
        let reclen = u16::from_le_bytes([buf[src + 16], buf[src + 17]]) as usize;
        if reclen < 20 || src + reclen > n as usize {
            return -5;
        }
        let name_start = src + 19;
        let name_end = buf[name_start..src + reclen]
            .iter()
            .position(|&b| b == 0)
            .map(|i| name_start + i)
            .unwrap_or(src + reclen);
        let name_len = name_end - name_start;
        if dst + name_len + 1 > buf.len() {
            return -5;
        }
        buf.copy_within(name_start..name_end, dst);
        dst += name_len;
        buf[dst] = b'\n';
        dst += 1;
        src += reclen;
    }
    dst as i32
}

pub fn chdir(path: &[u8]) -> i32 {
    unsafe { syscall1(SYS_CHDIR, path.as_ptr() as u64) }
}

pub fn mkdir(path: &[u8]) -> i32 {
    unsafe { syscall2(SYS_MKDIR, path.as_ptr() as u64, 0o755u64) }
}

pub fn rmdir(path: &[u8]) -> i32 {
    unsafe { syscall1(SYS_RMDIR, path.as_ptr() as u64) }
}

pub fn getpid() -> i32 {
    unsafe { syscall0(SYS_GETPID) }
}

pub fn getuid() -> i32 {
    unsafe { syscall0(SYS_GETUID) }
}
pub fn getgid() -> i32 {
    unsafe { syscall0(SYS_GETGID) }
}
pub fn setuid(uid: u32) -> i32 {
    unsafe { syscall1(SYS_SETUID, uid as u64) }
}
pub fn setgid(gid: u32) -> i32 {
    unsafe { syscall1(SYS_SETGID, gid as u64) }
}
/// 动态虚拟内存：强制压缩池换出一轮，返回换出页数。
pub fn swapout() -> i32 {
    unsafe { syscall1(SYS_SWAPOUT, 0) }
}

/// SSM watchdog: 查询 pid 进程的总 CPU runtime（tick 粒度 10ms；0=未知）。
pub fn schedstat(pid: i32) -> u64 {
    unsafe { syscall1_raw(SYS_SCHEDSTAT, pid as u64) }
}

pub fn system_write(enable: bool) -> i32 {
    unsafe { syscall1(SYS_SYSTEM_WRITE, enable as u64) }
}

/// tty_col — 返回当前终端光标所在列（0 = 行首）。
pub fn tty_col() -> i32 {
    unsafe { syscall0(SYS_TTY_COL) }
}

/// getenv(key, out) — 查询环境变量。key 为 nul 结尾字节串，
/// 值（nul 结尾）写入 out，返回值长度（不含 nul），未设置返回负数。
pub fn getenv(key: &[u8], out: &mut [u8]) -> i32 {
    unsafe {
        syscall3(
            SYS_GETENV,
            key.as_ptr() as u64,
            out.as_mut_ptr() as u64,
            out.len() as u64,
        )
    }
}

/// setenv(key, val) — 设置环境变量。二者均为 nul 结尾字节串。
/// 返回 0 成功，负数失败（如空间不足）。
pub fn setenv(key: &[u8], val: &[u8]) -> i32 {
    unsafe { syscall2(SYS_SETENV, key.as_ptr() as u64, val.as_ptr() as u64) }
}

/// unsetenv(key) — 删除环境变量。key 为 nul 结尾字节串。
pub fn unsetenv(key: &[u8]) -> i32 {
    unsafe { syscall1(SYS_UNSETENV, key.as_ptr() as u64) }
}

/// mmap(addr=0, len) — 匿名内存映射，返回虚拟地址（负数=失败）
pub fn mmap(len: usize) -> i64 {
    unsafe {
        syscall6_raw(
            SYS_MMAP,
            0,
            len as u64,
            (PROT_READ | PROT_WRITE) as u64,
            MAP_ANONYMOUS as u64,
            (-1i64) as u64,
            0,
        ) as i64
    }
}

pub fn mmap_at(addr: u64, len: usize) -> i64 {
    unsafe {
        syscall6_raw(
            SYS_MMAP,
            addr,
            len as u64,
            (PROT_READ | PROT_WRITE) as u64,
            MAP_ANONYMOUS as u64,
            (-1i64) as u64,
            0,
        ) as i64
    }
}

pub fn mprotect(addr: u64, len: usize, prot: u32) -> i32 {
    unsafe { syscall3(SYS_MPROTECT, addr, len as u64, prot as u64) }
}

pub fn munmap(addr: u64, len: usize) -> i32 {
    unsafe { syscall2(SYS_MUNMAP, addr, len as u64) }
}

/// Start a new user thread at `entry` on `stack_top` with its own TLS base.
/// The runtime must allocate and initialize that TLS block before this call.
pub fn clone(entry: u64, stack_top: u64, fs_base: u64) -> i32 {
    unsafe { syscall3(SYS_CLONE, entry, stack_top, fs_base) }
}

/// Yield the current thread to the scheduler.
pub fn sched_yield() -> i32 {
    unsafe { syscall0(SYS_SCHED_YIELD) }
}

/// S1: sched_getscheduler(tid) -> 调度类（SCHED_OTHER/FIFO/RR），tid=0 表示
/// 当前线程。返回 -ESRCH（线程不存在）等负 errno。
pub fn sched_getscheduler(tid: u32) -> i32 {
    unsafe { syscall1(SYS_SCHED_GETSCHEDULER, tid as u64) as i32 }
}

/// S1: sched_getparam(tid, param)：读线程当前优先级到 param.sched_priority。
pub fn sched_getparam(tid: u32, param: &mut SchedParam) -> i32 {
    unsafe { syscall2(SYS_SCHED_GETPARAM, tid as u64, param as *mut SchedParam as u64) as i32 }
}

/// S1: sched_setscheduler(tid, policy, param)：设调度类 + 优先级。
/// RT 类（FIFO/RR）要求 sched_priority >= 224（实时带）。
pub fn sched_setscheduler(tid: u32, policy: i32, param: &SchedParam) -> i32 {
    unsafe {
        syscall3(
            SYS_SCHED_SETSCHEDULER,
            tid as u64,
            policy as u64,
            param as *const SchedParam as u64,
        ) as i32
    }
}

/// Register a one-shot dynamic-loader finalizer invoked by the kernel when
/// the process next exits. This is reserved for the Forma runtime.
pub fn rtld_register_fini(entry: u64) -> i32 {
    unsafe { syscall1(SYS_RTLD_REGISTER_FINI, entry) }
}
pub fn rtld_register_tls(
    id: u64,
    init: u64,
    filesz: u64,
    memsz: u64,
    align: u64,
    offset: i64,
) -> i32 {
    unsafe {
        syscall6(
            SYS_RTLD_REGISTER_TLS,
            id,
            init,
            filesz,
            memsz,
            align,
            offset as u64,
        )
    }
}
pub fn rtld_unregister_tls(id: u64) -> i32 {
    unsafe { syscall1(SYS_RTLD_UNREGISTER_TLS, id) }
}

/// Return the kernel-owned TP-relative offset for an active TLS module.
/// A zero result means that the module is inactive or unknown.
pub fn rtld_tls_module_offset(id: u64) -> i64 {
    unsafe { syscall1_raw(SYS_RTLD_TLS_MODULE_OFFSET, id) as i64 }
}

pub fn rtld_epoch(op: u64, value: u64) -> u64 {
    unsafe { syscall2_raw(SYS_RTLD_EPOCH, op, value) }
}
pub fn rtld_rollback_tls(id: u64) -> i32 {
    unsafe { syscall1(SYS_RTLD_ROLLBACK_TLS, id) }
}

/// Complete dynamic-loader handoff without exposing architecture-specific
/// stack manipulation to loader code. The call returns only when the kernel
/// rejects the entry or stack; success returns through the rewritten iret
/// frame directly to the executable.
pub fn rtld_enter(entry: u64, stack: u64) -> i32 {
    unsafe { syscall2(SYS_RTLD_ENTER, entry, stack) }
}

pub fn rtld_map_library_page(path: &[u8], target: u64, file_offset: u64) -> i32 {
    unsafe {
        syscall3(
            SYS_RTLD_MAP_LIBRARY_PAGE,
            path.as_ptr() as u64,
            target,
            file_offset,
        )
    }
}

pub fn rtld_map_shared_image_page(
    path: &[u8],
    target: u64,
    file_offset: u64,
    packed_offset: u64,
) -> i32 {
    unsafe {
        syscall4(
            SYS_RTLD_MAP_SHARED_IMAGE_PAGE,
            path.as_ptr() as u64,
            target,
            file_offset,
            packed_offset,
        )
    }
}

/// 批量只读页安装：源为 /System/lib 库本体（内核共享页缓存）。
pub fn rtld_map_library_pages(path: &[u8], target: u64, file_offset: u64, count: u64) -> i32 {
    unsafe {
        syscall4(
            SYS_RTLD_MAP_LIBRARY_PAGES,
            path.as_ptr() as u64,
            target,
            file_offset,
            count,
        )
    }
}

/// 批量只读页安装：源为打包共享镜像（内核校验 .map 索引覆盖）。
pub fn rtld_map_shared_image_pages(
    path: &[u8],
    target: u64,
    file_offset: u64,
    packed_offset: u64,
    count: u64,
) -> i32 {
    unsafe {
        syscall5(
            SYS_RTLD_MAP_SHARED_IMAGE_PAGES,
            path.as_ptr() as u64,
            target,
            file_offset,
            packed_offset,
            count,
        )
    }
}

pub const ARCH_SET_FS: u64 = 0x1002;
pub const ARCH_GET_FS: u64 = 0x1003;
pub fn arch_set_fs(base: u64) -> i32 {
    unsafe { syscall2(SYS_ARCH_PRCTL, ARCH_SET_FS, base) }
}
pub fn arch_get_fs(out: &mut u64) -> i32 {
    unsafe { syscall2(SYS_ARCH_PRCTL, ARCH_GET_FS, out as *mut u64 as u64) }
}

/// poweroff — 触发 ACPI S5 关机（不返回）
pub fn poweroff() -> ! {
    unsafe { syscall0(SYS_REBOOT) };
    loop {}
}

/// touch(path) — 创建文件，已存在则返回成功（POSIX creat 语义）
pub fn touch(path: &[u8]) -> i32 {
    unsafe { syscall1(SYS_CREAT, path.as_ptr() as u64) }
}

// -----------------------------------------------------------------------
// getprocs — 枚举进程列表
// 写入 buf 的每条 ProcInfo 结构（28 字节），返回写入条数。
// -----------------------------------------------------------------------

/// 与内核 sys_getprocs 共享的进程信息结构（28 字节）
#[repr(C)]
#[derive(Copy, Clone)]
pub struct ProcInfo {
    pub pid: u32,
    pub ppid: u32,
    pub state: u8, // 1=Running, 2=Sleeping, 3=Zombie
    pub _pad: [u8; 3],
    pub name: [u8; 16],
}

impl ProcInfo {
    pub const fn zero() -> Self {
        ProcInfo {
            pid: 0,
            ppid: 0,
            state: 0,
            _pad: [0; 3],
            name: [0; 16],
        }
    }
    pub fn state_str(&self) -> &'static str {
        match self.state {
            1 => "run",
            2 => "sleep",
            3 => "zombie",
            _ => "?",
        }
    }
    pub fn name_str(&self) -> &[u8] {
        let n = self.name.iter().position(|&c| c == 0).unwrap_or(16);
        &self.name[..n]
    }
}

/// 填充 buf，返回写入的条数（最多 buf.len() 条）
pub fn getprocs(buf: &mut [ProcInfo]) -> usize {
    let n = unsafe { syscall2(SYS_GETPROCS, buf.as_mut_ptr() as u64, buf.len() as u64) };
    if n < 0 {
        0
    } else {
        n as usize
    }
}

// -----------------------------------------------------------------------
// POSIX 信号封装
//
// sigreturn trampoline：内核在投递信号时，会把本 trampoline 的地址压成 handler
// 的返回地址。handler 正常 `ret` 时便跳到这里，由它发起 SYS_SIGRETURN，内核
// 从用户栈上的信号帧恢复被中断的现场，handler 遂“透明返回”到被打断处。
//
// trampoline 用裸汇编：进入时栈顶恰好是内核压好的 SigFrame（handler 的返回地址
// 已被 ret 弹掉），直接 `syscall`（rax=SYS_SIGRETURN）。内核 sys_sigreturn 读回
// SigFrame 覆写 TrapFrame，iretq 不会回到这里，故 trampoline 尾部不可达。
// -----------------------------------------------------------------------
core::arch::global_asm!(
    ".intel_syntax noprefix",
    ".global __libos_sigreturn",
    ".code64",
    "__libos_sigreturn:",
    // 存量修复:旧号 119 在 ABI 重编号后指向别的调用,handler 返回即
    // 触发 ud2 → 进程静默 #UD 死亡。号取自 forma_abi 单一来源。
    "    mov rax, {sigret}",
    "    syscall",
    "    ud2", // 不可达（内核已切走上下文）
    ".att_syntax prefix",
    sigret = const forma_abi::SYS_SIGRETURN as u64,
);

extern "C" {
    fn __libos_sigreturn();
}

use core::sync::atomic::{AtomicBool, Ordering};
static RESTORER_SET: AtomicBool = AtomicBool::new(false);

/// 首次登记 sigreturn trampoline VA（幂等）。signal() 内部自动调用。
fn ensure_restorer() {
    if !RESTORER_SET.swap(true, Ordering::Relaxed) {
        unsafe {
            syscall1(SYS_SIGRESTORER, __libos_sigreturn as usize as u64);
        }
    }
}

/// signal(sig, handler) — 登记信号处理函数。handler 为 `extern "C" fn(i32)`，
/// 或 SIG_DFL(0) / SIG_IGN(1)。返回旧 handler（作为 i32）。
pub fn signal(sig: u32, handler: usize) -> i32 {
    ensure_restorer();
    unsafe { syscall2(SYS_SIGACTION, sig as u64, handler as u64) }
}

/// kill(pid, sig) — 向进程发送信号。sig=0 仅探测存在性。
pub fn kill(pid: u32, sig: u32) -> i32 {
    unsafe { syscall2(SYS_KILL, pid as u64, sig as u64) }
}

/// sigprocmask(how, set) — 修改阻塞掩码，返回旧掩码。
pub fn sigprocmask(how: u32, set: u32) -> i32 {
    unsafe { syscall2(SYS_SIGPROCMASK, how as u64, set as u64) }
}

/// unlink(path) — 删除文件
pub fn unlink(path: &[u8]) -> i32 {
    unsafe { syscall1(SYS_UNLINK, path.as_ptr() as u64) }
}

/// rename(old, new) — 重命名/移动文件
pub fn rename(old: &[u8], new: &[u8]) -> i32 {
    unsafe { syscall2(SYS_RENAME, old.as_ptr() as u64, new.as_ptr() as u64) }
}

/// rtc_read(buf) — 读取 CMOS RTC 时间，写入 buf（至少 20 字节）。
/// 格式："YYYY-MM-DD HH:MM:SS\n"（20 字节），返回写入字节数，负值为错误。
pub fn rtc_read(buf: &mut [u8]) -> i32 {
    unsafe { syscall2(SYS_RTC_READ, buf.as_mut_ptr() as u64, buf.len() as u64) }
}

#[repr(C)]
#[derive(Copy, Clone, Default)]
pub struct Timespec {
    pub tv_sec: i64,
    pub tv_nsec: i64,
}

pub fn clock_gettime(clock_id: u32, out: &mut Timespec) -> i32 {
    unsafe {
        syscall2(
            SYS_CLOCK_GETTIME,
            clock_id as u64,
            out as *mut Timespec as u64,
        )
    }
}

pub fn nanosleep(req: &Timespec) -> i32 {
    unsafe { syscall2(SYS_NANOSLEEP, req as *const Timespec as u64, 0u64) }
}

#[repr(C)]
#[derive(Copy, Clone, Default)]
pub struct PollFd {
    pub fd: i32,
    pub events: i16,
    pub revents: i16,
}

pub const POLLIN: i16 = 0x0001;
pub const POLLOUT: i16 = 0x0004;
pub const POLLERR: i16 = 0x0008;
pub const POLLHUP: i16 = 0x0010;
pub const POLLNVAL: i16 = 0x0020;

pub fn poll(fds: &mut [PollFd], timeout_ms: i32) -> i32 {
    unsafe {
        syscall3(
            SYS_POLL,
            fds.as_mut_ptr() as u64,
            fds.len() as u64,
            timeout_ms as i64 as u64,
        )
    }
}

pub fn select(
    nfds: u32,
    readfds: Option<&mut u64>,
    writefds: Option<&mut u64>,
    exceptfds: Option<&mut u64>,
    timeout: Option<&Timespec>,
) -> i32 {
    let r = readfds.map_or(0, |p| p as *mut u64 as u64);
    let w = writefds.map_or(0, |p| p as *mut u64 as u64);
    let x = exceptfds.map_or(0, |p| p as *mut u64 as u64);
    let t = timeout.map_or(0, |p| p as *const Timespec as u64);
    unsafe { syscall5(SYS_SELECT, nfds as u64, r, w, x, t) }
}

pub fn ioctl(fd: u32, request: u64, arg_ptr: u64) -> i32 {
    unsafe { syscall3(SYS_IOCTL, fd as u64, request, arg_ptr) }
}

pub const TIOCGWINSZ: u64 = 0x5413;
pub const FIONREAD: u64 = 0x541B;
