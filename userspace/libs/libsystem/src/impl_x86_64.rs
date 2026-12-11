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
include!("macros.rs");
use core::iter::Iterator;
use core::result::Result::{Err, Ok};

core::arch::global_asm!(r#"
    .global __pthread_start
__pthread_start:
    mov rdi, [rsp]
    and rsp, -16
    call __pthread_start_inner
1:
    pause
    jmp 1b
"#);

unsafe extern "C" {
    fn __pthread_start();
}

// The Unix std PAL expects these process-wide C symbols. Forma keeps the
// environment in the kernel; this exported pointer is the ABI placeholder
// until a caller needs a directly mutable environ vector.
// exp/log/log2/log10/exp2/pow 已由 C 运行时（FreeBSD msun，P4）提供，
// 见 userspace/libs/libsystem/c/exports.txt。这里原先的几项泰勒展开只是
// 给 uutils 的临时占位（log10 误差达 1e-6），P4 起不再保留第二份实现。

#[unsafe(no_mangle)]
pub static mut environ: *mut *mut c_char = core::ptr::null_mut();

// ---------------------------------------------------------------------------
// Raw syscall wrappers
// ---------------------------------------------------------------------------

#[inline(always)]
pub(crate) unsafe fn syscall0(nr: c_ulong) -> i64 {
    let ret: u64;
    core::arch::asm!(
        "syscall",
        inlateout("rax") nr as u64 => ret,
        lateout("rcx") _, lateout("r11") _,
        options(nostack)
    );
    ret as i64
}

#[inline(always)]
pub(crate) unsafe fn syscall1(nr: c_ulong, a: u64) -> i64 {
    let ret: u64;
    core::arch::asm!(
        "syscall",
        inlateout("rax") nr as u64 => ret,
        in("rdi") a,
        lateout("rcx") _, lateout("r11") _,
        options(nostack)
    );
    ret as i64
}

#[inline(always)]
pub(crate) unsafe fn syscall2(nr: c_ulong, a: u64, b: u64) -> i64 {
    let ret: u64;
    core::arch::asm!(
        "syscall",
        inlateout("rax") nr as u64 => ret,
        in("rdi") a,
        in("rsi") b,
        lateout("rcx") _, lateout("r11") _,
        options(nostack)
    );
    ret as i64
}

#[inline(always)]
pub(crate) unsafe fn syscall3(nr: c_ulong, a: u64, b: u64, c: u64) -> i64 {
    let ret: u64;
    core::arch::asm!(
        "syscall",
        inlateout("rax") nr as u64 => ret,
        in("rdi") a,
        in("rsi") b,
        in("rdx") c,
        lateout("rcx") _, lateout("r11") _,
        options(nostack)
    );
    ret as i64
}

#[inline(always)]
pub(crate) unsafe fn syscall4(nr: c_ulong, a: u64, b: u64, c: u64, d: u64) -> i64 {
    let ret: u64;
    core::arch::asm!(
        "syscall",
        inlateout("rax") nr as u64 => ret,
        in("rdi") a, in("rsi") b, in("rdx") c, in("r10") d,
        lateout("rcx") _, lateout("r11") _,
        options(nostack)
    );
    ret as i64
}

#[inline(always)]
pub(crate) unsafe fn syscall5(nr: c_ulong, a: u64, b: u64, c: u64, d: u64, e: u64) -> i64 {
    let ret: u64;
    core::arch::asm!(
        "syscall",
        inlateout("rax") nr as u64 => ret,
        in("rdi") a, in("rsi") b, in("rdx") c, in("r10") d, in("r8") e,
        lateout("rcx") _, lateout("r11") _,
        options(nostack)
    );
    ret as i64
}

#[inline(always)]
pub(crate) unsafe fn syscall6(nr: c_ulong, a: u64, b: u64, c: u64, d: u64, e: u64, f: u64) -> i64 {
    let ret: u64;
    core::arch::asm!(
        "syscall",
        inlateout("rax") nr as u64 => ret,
        in("rdi") a, in("rsi") b, in("rdx") c, in("r10") d, in("r8") e, in("r9") f,
        lateout("rcx") _, lateout("r11") _,
        options(nostack)
    );
    ret as i64
}

// ---------------------------------------------------------------------------
// Basic I/O
// ---------------------------------------------------------------------------

#[no_mangle]
pub extern "C" fn read(fd: c_int, buf: *mut c_void, count: size_t) -> ssize_t {
    let ret = unsafe { syscall3(SYS_read, fd as u64, buf as u64, count as u64) };
    if ret < 0 { return posix_error_ssize((-ret) as c_int); }
    ret as ssize_t
}

#[no_mangle]
pub extern "C" fn write(fd: c_int, buf: *const c_void, count: size_t) -> ssize_t {
    let ret = unsafe { syscall3(SYS_write, fd as u64, buf as u64, count as u64) };
    if ret < 0 { return posix_error_ssize((-ret) as c_int); }
    ret as ssize_t
}

// Real libc declares open as variadic: open(path, flags, ...).
// std always calls it with 3 args (path, flags, mode). Provide the symbol
// via #[no_mangle] and expose the variadic signature via an extern "C" decl.
//
// 存量修复(H-76):mode 只在 O_CREAT/O_TMPFILE 时才是实参。此前无条件读
// rdx——两参调用(open(path, O_RDONLY))取的是未初始化寄存器(UB)。现按
// flags 判定:仅当调用点真的压了 mode 槽位时才读 rdx,否则显式传 0。
//
// POSIX 兼容层：内核 VFS 已无 /dev 概念。open("/dev/pts/N") 在此处拦截，
// 解析出 N 后转调 SYS_pty_open_slave，其他路径走 SYS_open。
#[inline]
fn open_takes_mode(flag: c_int) -> bool {
    const O_TMPFILE: c_int = 0o20000000 | O_DIRECTORY;
    flag & O_CREAT != 0 || flag & O_TMPFILE == O_TMPFILE
}

/// 变参 mode 槽位读取:x86_64 SysV 里第 3/第 4 个实参在 rdx / rcx。
/// 只在 flags 真的消费 mode 时读,否则返回 0(避免读未初始化寄存器)。
#[inline]
unsafe fn open_vararg_mode(flag: c_int, from_rcx: bool) -> u64 {
    if !open_takes_mode(flag) {
        return 0;
    }
    let m: u64;
    if from_rcx {
        unsafe { core::arch::asm!("mov {}, rcx", out(reg) m, options(nostack, nomem, preserves_flags)); }
    } else {
        unsafe { core::arch::asm!("mov {}, rdx", out(reg) m, options(nostack, nomem, preserves_flags)); }
    }
    m
}

/// open 的实体(含 /dev/pts/N 翻译)。所有 open* 入口共用,保证别名不会
/// 绕过 pty 兼容层。
unsafe fn open_common(path: *const c_char, flag: c_int, mode: u64) -> c_int {
    if !path.is_null() {
        let p = unsafe { core::ffi::CStr::from_ptr(path) };
        if let Some(idx) = parse_pts_path(p.to_bytes()) {
            let ret = unsafe { syscall2(SYS_pty_open_slave, idx as u64, flag as u64) as c_int };
            return if ret < 0 { posix_error(-ret) } else { ret };
        }
    }
    let ret = unsafe { syscall3(SYS_open, path as u64, flag as u64, mode) as c_int };
    if ret < 0 { posix_error(-ret) } else { ret }
}

#[no_mangle]
pub unsafe extern "C" fn open(path: *const c_char, flag: c_int, _: ...) -> c_int {
    let mode = unsafe { open_vararg_mode(flag, false) };
    unsafe { open_common(path, flag, mode) }
}

// ---- 64-bit off_t 别名（Linux gnu ABI：x86_64 上 *64 ≡ 非 *64）----
// Rust std（os=forma, env=gnu）按 Linux gnu 分支调用 open64/fstat64/lseek64 等，
// 这些符号必须由运行期库提供；语义与现有 64 位实现完全一致，直接委托。
// 非 variadic open 别名：fork 子进程的 variadic libc 调用存在参数丢失
// 问题（flags 寄存器在子进程首次 syscall 时为 0），固定 3 参 ABI 绕开。
#[no_mangle]
pub unsafe extern "C" fn open3(path: *const c_char, flags: c_int, mode: c_uint) -> c_int {
    // 定长 3 参入口:mode 显式给出,不进变参寄存器推断。
    unsafe { open_common(path, flags, mode as u64) }
}
#[no_mangle]
pub unsafe extern "C" fn open64(path: *const c_char, flag: c_int, _: ...) -> c_int {
    // 变参别名:std 的 File::create 走 open64(path, flags, mode) 三参,
    // 故 mode 仍按 flags 判定是否可读(不读未初始化的 rdx)。
    let mode = unsafe { open_vararg_mode(flag, false) };
    unsafe { open_common(path, flag, mode) }
}
#[no_mangle]
pub unsafe extern "C" fn openat64(dirfd: c_int, path: *const c_char, flag: c_int, _: ...) -> c_int {
    let mode = unsafe { open_vararg_mode(flag, true) };
    unsafe { openat_common(dirfd, path, flag, mode) }
}
#[no_mangle]
pub unsafe extern "C" fn fcntl64(fd: c_int, cmd: c_int, _: ...) -> c_int {
    fcntl(fd, cmd)
}
#[no_mangle]
pub extern "C" fn lseek64(fd: c_int, offset: off_t, whence: c_int) -> off_t {
    lseek(fd, offset, whence)
}
#[no_mangle]
pub extern "C" fn stat64(path: *const c_char, buf: *mut stat) -> c_int {
    stat(path, buf)
}
#[no_mangle]
pub extern "C" fn fstat64(fd: c_int, buf: *mut stat) -> c_int {
    fstat(fd, buf)
}
#[no_mangle]
pub extern "C" fn lstat64(path: *const c_char, buf: *mut stat) -> c_int {
    lstat(path, buf)
}
#[no_mangle]
pub extern "C" fn pread64(fd: c_int, buf: *mut c_void, count: size_t, offset: off_t) -> ssize_t {
    pread(fd, buf, count, offset)
}
#[no_mangle]
pub extern "C" fn pwrite64(fd: c_int, buf: *const c_void, count: size_t, offset: off_t) -> ssize_t {
    pwrite(fd, buf, count, offset)
}
#[no_mangle]
pub extern "C" fn mmap64(addr: *mut c_void, length: size_t, prot: c_int, flags: c_int,
    fd: c_int, offset: off_t) -> *mut c_void {
    mmap(addr, length, prot, flags, fd, offset)
}
#[no_mangle]
pub extern "C" fn ftruncate64(fd: c_int, length: off_t) -> c_int {
    ftruncate(fd, length)
}
#[no_mangle]
pub extern "C" fn truncate64(path: *const c_char, length: off_t) -> c_int {
    truncate(path, length)
}

/// 解析 "/dev/pts/N"（POSIX 兼容层专用：纯十进制、无多余路径段）。
/// 非该形态返回 None → 走普通 VFS open。
fn parse_pts_path(p: &[u8]) -> Option<u32> {
    let rest = p.strip_prefix(b"/dev/pts/")?;
    if rest.is_empty() || !rest.iter().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mut v: u32 = 0;
    for &b in rest {
        v = v.checked_mul(10)?.checked_add((b - b'0') as u32)?;
    }
    Some(v)
}

// Real libc declares openat as variadic: openat(dirfd, path, oflag, ...).
// std calls it with either 3 args (no mode) or 4 args (with mode). The 4th
// arg arrives in rcx (SysV x86_64 vararg convention). Provide the symbol via
// #[no_mangle] and expose the variadic signature via an extern "C" decl in lib.rs.
//
// 存量修复(H-76):同上,只有 O_CREAT/O_TMPFILE 才读 rcx(mode),其余显式 0。
#[no_mangle]
pub unsafe extern "C" fn openat(dirfd: c_int, path: *const c_char, flag: c_int, _: ...) -> c_int {
    let mode = unsafe { open_vararg_mode(flag, true) };
    unsafe { openat_common(dirfd, path, flag, mode) }
}

/// openat 的实体:openat(AT_FDCWD, "/dev/pts/N") ≡ open("/dev/pts/N")。
unsafe fn openat_common(dirfd: c_int, path: *const c_char, flag: c_int, mode: u64) -> c_int {
    if dirfd == -100 && !path.is_null() {
        let p = unsafe { core::ffi::CStr::from_ptr(path) };
        if let Some(idx) = parse_pts_path(p.to_bytes()) {
            let ret = unsafe { syscall2(SYS_pty_open_slave, idx as u64, flag as u64) as c_int };
            return if ret < 0 { posix_error(-ret) } else { ret };
        }
    }
    let ret = unsafe { syscall4(SYS_openat, dirfd as u64, path as u64, flag as u64, mode) as c_int };
    if ret < 0 { posix_error(-ret) } else { ret }
}

#[no_mangle]
pub extern "C" fn close(fd: c_int) -> c_int {
    let ret = unsafe { syscall1(SYS_close, fd as u64) };
    if ret < 0 { posix_error((-ret) as c_int) } else { 0 }
}

// ---------------------------------------------------------------------------
// Process control
// ---------------------------------------------------------------------------

#[no_mangle]
pub extern "C" fn fork() -> pid_t {
    // POSIX: 失败返回 -1 并置 errno。内核直通返回的是**负 errno**
    // （例如 RLIMIT_NPROC 拒绝 = -EAGAIN）；原实现直接 `as pid_t` 返回
    // -11，调用方按 `fork() == -1` 判错会漏掉，`errno` 也一直是旧值
    // （实测 dactest 的 rlimit-nproc 因此永远判不出"被拒"）。
    errno_wrap(unsafe { syscall0(SYS_fork) }) as pid_t
}

#[no_mangle]
pub extern "C" fn vfork() -> pid_t {
    fork()
}

/// 在新地址空间直接 spawn（内核原语；不克隆调用者页表）。
/// 语义同 fork+execve：成功返回子 pid，失败返回 -1 并置 errno。
#[no_mangle]
pub extern "C" fn spawn(
    path: *const c_char,
    argv: *const *const c_char,
    envp: *const *const c_char,
    uid: uid_t,
    gid: gid_t,
) -> pid_t {
    errno_wrap(unsafe {
        syscall5(
            SYS_spawn,
            path as u64,
            argv as u64,
            envp as u64,
            uid as u64,
            gid as u64,
        )
    }) as pid_t
}

#[no_mangle]
pub extern "C" fn execve(path: *const c_char, argv: *const *const c_char, envp: *const *const c_char) -> c_int {
    errno_wrap(unsafe { syscall3(SYS_execve, path as u64, argv as u64, envp as u64) }) as c_int
}

#[no_mangle]
pub extern "C" fn wait4(pid: pid_t, status: *mut c_int, options: c_int, rusage: *mut rusage) -> pid_t {
    errno_wrap(unsafe { syscall3(SYS_wait4, pid as u64, status as u64, options as u64) }) as pid_t
}

// stdio 退出刷新：C 层的 __forma_stdio_exit 会 fflush(NULL)。exit 是唯一
// 退出入口（C 标准要求退出前刷新所有流），所以钩子挂在这里，而不是另起
// 一个 atexit 机制。
extern "C" {
    fn __forma_stdio_exit();
}

#[no_mangle]
pub extern "C" fn exit(status: c_int) -> ! {
    unsafe { __forma_stdio_exit() };
    unsafe { syscall1(SYS_exit, status as u64) };
    loop { unsafe { core::hint::unreachable_unchecked() } }
}

#[no_mangle]
pub extern "C" fn getpid() -> pid_t {
    unsafe { syscall0(SYS_getpid) as pid_t }
}

#[no_mangle]
pub extern "C" fn getppid() -> pid_t {
    // 存量修复:此前调 SYS_getpid——返回自己的 pid,ps 的 PPID、孤儿检测全错。
    unsafe { syscall0(crate::abi::SYS_GETPPID as u64) as pid_t }
}

#[no_mangle]
pub extern "C" fn getuid() -> uid_t {
    unsafe { syscall0(SYS_getuid) as uid_t }
}

#[no_mangle]
pub extern "C" fn geteuid() -> uid_t {
    unsafe { syscall0(SYS_geteuid) as uid_t }
}

#[no_mangle]
pub extern "C" fn getgid() -> gid_t {
    unsafe { syscall0(SYS_getgid) as gid_t }
}

#[no_mangle]
pub extern "C" fn getegid() -> gid_t {
    unsafe { syscall0(SYS_getegid) as gid_t }
}

#[no_mangle]
pub extern "C" fn setuid(uid: uid_t) -> c_int {
    errno_wrap(unsafe { syscall1(SYS_setuid, uid as u64) }) as c_int
}

#[no_mangle]
pub extern "C" fn setgid(gid: gid_t) -> c_int {
    errno_wrap(unsafe { syscall1(SYS_setgid, gid as u64) }) as c_int
}

#[no_mangle]
pub extern "C" fn seteuid(uid: uid_t) -> c_int {
    errno_wrap(unsafe { syscall1(SYS_seteuid, uid as u64) }) as c_int
}

#[no_mangle]
pub extern "C" fn setegid(gid: gid_t) -> c_int {
    errno_wrap(unsafe { syscall1(SYS_setegid, gid as u64) }) as c_int
}

#[no_mangle]
pub extern "C" fn setreuid(ruid: uid_t, euid: uid_t) -> c_int {
    errno_wrap(unsafe { syscall2(SYS_setreuid, ruid as u64, euid as u64) }) as c_int
}

#[no_mangle]
pub extern "C" fn setregid(rgid: gid_t, egid: gid_t) -> c_int {
    errno_wrap(unsafe { syscall2(SYS_setregid, rgid as u64, egid as u64) }) as c_int
}

#[no_mangle]
pub extern "C" fn setresuid(ruid: uid_t, euid: uid_t, suid: uid_t) -> c_int {
    errno_wrap(unsafe { syscall3(SYS_setresuid, ruid as u64, euid as u64, suid as u64) }) as c_int
}

#[no_mangle]
pub extern "C" fn setresgid(rgid: gid_t, egid: gid_t, sgid: gid_t) -> c_int {
    errno_wrap(unsafe { syscall3(SYS_setresgid, rgid as u64, egid as u64, sgid as u64) }) as c_int
}

#[no_mangle]
pub extern "C" fn getresuid(
    ruid: *mut uid_t,
    euid: *mut uid_t,
    suid: *mut uid_t,
) -> c_int {
    errno_wrap(unsafe { syscall3(SYS_getresuid, ruid as u64, euid as u64, suid as u64) }) as c_int
}

#[no_mangle]
pub extern "C" fn getresgid(
    rgid: *mut gid_t,
    egid: *mut gid_t,
    sgid: *mut gid_t,
) -> c_int {
    errno_wrap(unsafe { syscall3(SYS_getresgid, rgid as u64, egid as u64, sgid as u64) }) as c_int
}

#[no_mangle]
pub extern "C" fn faccessat(
    dirfd: c_int,
    path: *const c_char,
    mode: c_int,
    flags: c_int,
) -> c_int {
    errno_wrap(unsafe { syscall4(SYS_faccessat, dirfd as u64, path as u64, mode as u64, flags as u64) }) as c_int
}

#[no_mangle]
pub extern "C" fn fchmodat(
    dirfd: c_int,
    path: *const c_char,
    mode: mode_t,
    flags: c_int,
) -> c_int {
    errno_wrap(unsafe { syscall4(SYS_fchmodat, dirfd as u64, path as u64, mode as u64, flags as u64) }) as c_int
}

#[no_mangle]
pub extern "C" fn fchownat(
    dirfd: c_int,
    path: *const c_char,
    owner: uid_t,
    group: gid_t,
    flags: c_int,
) -> c_int {
    // 存量修复:此前只发 4 个参数,sys_fchownat 读第 5 个(r8=flags)拿到
    // 未初始化寄存器。内核分发签名是 (dirfd, path, owner, group, flags)。
    errno_wrap(unsafe {
        syscall5(
            SYS_fchownat,
            dirfd as u64,
            path as u64,
            owner as u64,
            group as u64,
            flags as u64,
        )
    }) as c_int
}

#[no_mangle]
pub extern "C" fn getgroups(size: c_int, list: *mut gid_t) -> c_int {
    unsafe { syscall2(SYS_getgroups, size as u64, list as u64) as c_int }
}

#[no_mangle]
pub extern "C" fn setgroups(size: size_t, list: *const gid_t) -> c_int {
    unsafe { syscall2(SYS_setgroups, size as u64, list as u64) as c_int }
}

// ---------------------------------------------------------------------------
// Signals
// ---------------------------------------------------------------------------

// 存量修复:此处硬编码旧 Linux 号 119(rt_sigreturn)——bc73c92 重编号后
// 119 已是别的调用,handler 返回必落 ud2 → 信号处理器静默 #UD 死亡。
// 现取 ABI 单一来源的 SYS_SIGRETURN=103,并用编译期断言锁死漂移。
// 信号返回蹦床:号取自 abi 单一来源(用户约束:禁止硬编码
// syscall 号)。naked + 无栈帧,内核侧按注册地址跳回后立即陷入
// SYS_SIGRETURN;syscall 若异常返回则 ud2 兜底。
#[unsafe(no_mangle)]
#[unsafe(naked)]
pub unsafe extern "C" fn __sigreturn() -> ! {
    core::arch::naked_asm!(
        "mov rax, {nr}",
        "syscall",
        "ud2",
        nr = const crate::abi::SYS_SIGRETURN as u64,
    );
}


static SIGRESTORER_INSTALLED: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

fn ensure_sigrestorer() -> c_int {
    use core::sync::atomic::Ordering;

    if SIGRESTORER_INSTALLED.load(Ordering::Acquire) {
        return 0;
    }
    let ret = unsafe {
        syscall1(SYS_sigrestorer, __sigreturn as *const () as u64)
    } as c_int;
    if ret >= 0 {
        SIGRESTORER_INSTALLED.store(true, Ordering::Release);
        0
    } else {
        ret
    }
}

#[no_mangle]
pub extern "C" fn kill(pid: pid_t, sig: c_int) -> c_int {
    errno_wrap(unsafe { syscall2(SYS_kill, pid as u64, sig as u64) }) as c_int
}

/// `sigqueue(pid, sig, sigval)` —— 带值投递（POSIX.1b）。
/// `sigval` 是 8 字节联合体：按整数视图交给内核，指针视图由接收方按同一
/// 8 字节解释（`siginfo_t.si_value`）。
#[no_mangle]
pub extern "C" fn sigqueue(pid: pid_t, sig: c_int, value: sigval) -> c_int {
    let raw = unsafe { value.sival_ptr as u64 };
    errno_wrap(unsafe { syscall3(SYS_sigqueue, pid as u64, sig as u64, raw) }) as c_int
}

/// 完成事件投递（`sigevent` 的 SIGEV_SIGNAL 形态）——投递给当前进程。
/// `code` 决定接收方看到的 `si_code`：SI_TIMER / SI_MESGQ / SI_ASYNCIO。
pub fn sigevent_post(signo: c_int, value: u64, code: c_int) -> c_int {
    errno_wrap(unsafe {
        syscall4(
            SYS_sigevent,
            getpid() as u64,
            signo as u64,
            value,
            code as u64,
        )
    }) as c_int
}

/// `shm_open` —— POSIX 命名内存对象。返回普通 fd，可 `ftruncate`/`mmap`/`fstat`。
/// 名字空间在核内小表，不经文件系统：`shm_unlink` 后 fd 与映射继续有效。
#[no_mangle]
pub extern "C" fn shm_open(name: *const c_char, flags: c_int, mode: mode_t) -> c_int {
    if name.is_null() {
        return posix_error(EINVAL);
    }
    errno_wrap(unsafe { syscall3(SYS_shm_open, name as u64, flags as u64, mode as u64) }) as c_int
}

#[no_mangle]
pub extern "C" fn shm_unlink(name: *const c_char) -> c_int {
    if name.is_null() {
        return posix_error(EINVAL);
    }
    errno_wrap(unsafe { syscall1(SYS_shm_unlink, name as u64) }) as c_int
}

/// POSIX 驻留保证：锁定区间禁止换出（内核 VMA_PINNED + RLIMIT_MEMLOCK）。
#[no_mangle]
pub extern "C" fn mlock(addr: *const c_void, len: size_t) -> c_int {
    if addr.is_null() || len == 0 {
        return posix_error(EINVAL);
    }
    errno_wrap(unsafe { syscall2(SYS_mlock, addr as u64, len as u64) }) as c_int
}

#[no_mangle]
pub extern "C" fn munlock(addr: *const c_void, len: size_t) -> c_int {
    if addr.is_null() || len == 0 {
        return posix_error(EINVAL);
    }
    errno_wrap(unsafe { syscall2(SYS_munlock, addr as u64, len as u64) }) as c_int
}

#[no_mangle]
pub extern "C" fn mlockall(flags: c_int) -> c_int {
    errno_wrap(unsafe { syscall1(SYS_mlockall, flags as u64) }) as c_int
}

#[no_mangle]
pub extern "C" fn munlockall() -> c_int {
    errno_wrap(unsafe { syscall1(SYS_munlockall, 0) }) as c_int
}

// 信号处理函数用户态缓存表(H-74)。
//
// 内核 sys_sigaction 的返回值是 `old as i32`——旧处理函数地址被截断成
// 32 位,而用户地址恒 >= USER_BASE(0x1_0000_0000):0x1_0000_1234 回来
// 只剩 0x1234。用户态无法从返回值恢复旧地址,故在此按 signum 缓存
// 最近一次安装的 handler 与 sa_mask,由本表回答 oldact。
// 局限(已知):被 SIG_DFL/SIG_IGN 之外的外部路径改写(如 exec 后重置)
// 不会经本表,首次安装前的旧值按 SIG_DFL 报——与 POSIX 允许的近似一致。
// 内核侧正确修法见报告:回填用户指针或改用 64 位返回槽。
const SIG_NSIG: usize = 64;
static SIG_HANDLER_CACHE: [core::sync::atomic::AtomicUsize; SIG_NSIG] =
    [const { core::sync::atomic::AtomicUsize::new(0) }; SIG_NSIG]; // 0 = SIG_DFL
static SIG_MASK_CACHE: [[core::sync::atomic::AtomicUsize; 4]; SIG_NSIG] =
    [const { [const { core::sync::atomic::AtomicUsize::new(0) }; 4] }; SIG_NSIG];

/// 内核返回值是否真的是 errno:内核错误恒在 (-4096, 0),其余负数是被
/// 截断的旧值(掩码 bit31 / 处理函数低 32 位)而非错误(IS_ERR_VALUE)。
#[inline]
fn kernel_is_error(ret: i64) -> bool {
    ret < 0 && ret > -4096
}

#[no_mangle]
pub extern "C" fn sigaction(signum: c_int, act: *const sigaction, oldact: *mut sigaction) -> c_int {
    if signum <= 0 || signum as usize >= SIG_NSIG {
        return posix_error(EINVAL);
    }
    use core::sync::atomic::Ordering;
    let slot = signum as usize;
    let mut old_mask = [0usize; 4];
    for i in 0..4 {
        old_mask[i] = SIG_MASK_CACHE[slot][i].load(Ordering::Acquire);
    }
    let old_handler = SIG_HANDLER_CACHE[slot].load(Ordering::Acquire);
    // 纯查询(act == NULL)不得改动内核状态:此前仍以 handler=0 调内核,
    // 等于把处理函数悄悄重置为 SIG_DFL。
    if act.is_null() {
        if oldact.is_null() {
            return 0;
        }
        unsafe {
            (*oldact).sa_sigaction = old_handler;
            (*oldact).sa_mask = sigset_t { __val: [old_mask[0] as u64, old_mask[1] as u64, old_mask[2] as u64, old_mask[3] as u64] };
            (*oldact).sa_flags = 0;
            (*oldact).sa_restorer = core::option::Option::None;
        }
        return 0;
    }
    let handler = unsafe { (*act).sa_sigaction as u64 };
    let restorer = ensure_sigrestorer();
    if restorer < 0 { return posix_error(-restorer); }
    // 带 flags 的入口：SA_ONSTACK 等由内核记录（旧入口保留兼容）。
    let flags = unsafe { (*act).sa_flags } as u64;
    let ret = unsafe { syscall3(SYS_sigaction_ex, signum as u64, handler, flags) };
    if kernel_is_error(ret) {
        return posix_error((-ret) as c_int);
    }
    SIG_HANDLER_CACHE[slot].store(handler as usize, Ordering::Release);
    for i in 0..4 {
        SIG_MASK_CACHE[slot][i].store(unsafe { (*act).sa_mask.__val[i] as usize }, Ordering::Release);
    }
    if !oldact.is_null() {
        unsafe {
            (*oldact).sa_sigaction = old_handler;
            (*oldact).sa_mask = sigset_t { __val: [old_mask[0] as u64, old_mask[1] as u64, old_mask[2] as u64, old_mask[3] as u64] };
            (*oldact).sa_flags = 0;
            (*oldact).sa_restorer = core::option::Option::None;
        }
    }
    0
}

#[no_mangle]
pub extern "C" fn sigprocmask(how: c_int, set: *const sigset_t, oldset: *mut sigset_t) -> c_int {
    // 存量修复:libc sigset 用 POSIX 约定(信号 N = bit N-1),内核用
    // bit N——原样透传导致掩码整体错一位(SIGINT 被当成 SIGHUP)。
    // 边界转换:libc_mask << 1 进内核,旧掩码 >> 1 写回。
    let mask = if set.is_null() {
        0
    } else {
        unsafe { (*set).__val[0] << 1 }
    };    // 内核自定义 ABI：成功返回旧掩码值，失败返回 -errno。
    // POSIX 语义：成功必须返回 0，旧掩码经 oldset 指针写回——原样透传
    // 旧掩码会被 shadow 的 `ret != 0` 检查误判为失败（errno 0）。
    // 旧掩码是 64 位值的低 32 位,符号扩展会把 bit31 变成 32 个伪 bit,
    // 且 bit31 置位时返回值看起来像 errno——两者都按无符号 + IS_ERR_VALUE
    // 判定修正。
    let ret = unsafe { syscall2(SYS_sigprocmask, how as u64, mask) } as i64;
    if kernel_is_error(ret) {
        return posix_error((-ret) as c_int);
    }
    if !oldset.is_null() {
        unsafe { (*oldset).__val = [((ret as u64) >> 1), 0, 0, 0]; }
    }
    0
}

#[no_mangle]
pub extern "C" fn sigreturn(uc: *mut c_void) -> c_int {
    unsafe { syscall0(SYS_sigreturn) };
    loop { unsafe { core::hint::unreachable_unchecked() } }
}

// ---------------------------------------------------------------------------
// File descriptor manipulation
// ---------------------------------------------------------------------------

#[no_mangle]
pub extern "C" fn dup(oldfd: c_int) -> c_int {
    let ret = unsafe { syscall1(SYS_dup, oldfd as u64) };
    if ret < 0 { posix_error((-ret) as c_int) } else { ret as c_int }
}

#[no_mangle]
pub extern "C" fn dup2(oldfd: c_int, newfd: c_int) -> c_int {
    let ret = unsafe { syscall2(SYS_dup2, oldfd as u64, newfd as u64) };
    if ret < 0 { posix_error((-ret) as c_int) } else { ret as c_int }
}

#[no_mangle]
pub extern "C" fn pipe(fds: *mut c_int) -> c_int {
    let ret = unsafe { syscall1(SYS_pipe, fds as u64) };
    if ret < 0 { posix_error((-ret) as c_int) } else { 0 }
}

#[no_mangle]
pub extern "C" fn pipe2(fds: *mut c_int, flags: c_int) -> c_int {
    const O_CLOEXEC: c_int = 0o2000000;
    const O_NONBLOCK: c_int = 0o4000;
    if flags & !(O_CLOEXEC | O_NONBLOCK) != 0 {
        return posix_error(EINVAL);
    }
    let ret = pipe(fds);
    if ret != 0 { return ret; }
    // O_CLOEXEC：经 fcntl F_SETFD 写入内核 CAP_CLOEXEC 位（存量修复:
    // 此前忽略,sudo-rs errpipe 在 exec 后泄漏写端,父进程 EOF 读永久阻塞）。
    if flags & O_CLOEXEC != 0 {
        for i in 0..2 {
            let _ = unsafe { fcntl(unsafe { *fds.add(i) }, libc::F_SETFD, libc::FD_CLOEXEC) };
        }
    }
    0
}

// The signature used by std::sys::pal::unix (variadic, like real libc).
// Provide the symbol via #[no_mangle]; declare the variadic signature in lib.rs.
#[no_mangle]
#[no_mangle]
pub unsafe extern "C" fn fcntl(fd: c_int, cmd: c_int, _: ...) -> c_int {
    match cmd {
        F_DUPFD | F_GETFD | F_GETFL => {
            let ret = unsafe { syscall2(SYS_fcntl, fd as u64, cmd as u64) };
            if ret < 0 { posix_error((-ret) as c_int) } else { ret as c_int }
        }
        F_DUPFD_CLOEXEC | F_SETFD | F_SETFL
        // 记录锁：arg 是用户态 `struct flock*`，原样透传（BSD 序布局
        // 见 libc forma/mod.rs；内核按同一布局解析）。常量取 libc 路径
        //（crate::* 与 libc::* 双 glob 下裸名歧义）。
        | libc::F_GETLK | libc::F_SETLK | libc::F_SETLKW => {
            // Read the optional third arg from rdx (SysV x86_64 vararg convention)
            let arg: u64;
            unsafe { core::arch::asm!("mov {}, rdx", out(reg) arg, options(nostack, nomem, preserves_flags)); }
            let ret = unsafe { syscall3(SYS_fcntl, fd as u64, cmd as u64, arg) };
            if ret < 0 { posix_error((-ret) as c_int) } else { ret as c_int }
        }
        _ => -EINVAL,
    }
}

/// close_range(2)（SYS_CLOSE_RANGE=726）：批量关闭 fd 或置 exec-关闭位
/// （CLOSE_RANGE_CLOEXEC）。sudo-rs mark_fds_as_cloexec 依赖。
#[no_mangle]
pub unsafe extern "C" fn close_range(first: c_uint, last: c_uint, flags: c_int) -> c_int {
    let ret = syscall3(
        crate::abi::SYS_CLOSE_RANGE as u64,
        first as u64,
        last as u64,
        flags as u64,
    ) as c_int;
    if ret < 0 {
        crate::impl_x86_64::set_errno((-ret) as c_int);
        -1
    } else {
        0
    }
}

// ---------------------------------------------------------------------------
// getauxval(3) — 初始栈 auxv 读取（shadow multicall 的 setuid 加固用
// AT_EXECFN 校验 argv[0]）。
//
// FormaOS 初始栈 = 内核 sys_exec 布局：argv[]·NULL·envp[]·NULL·auxv 对…
// (0,0)。__FORMA_ARGV（entry.rs，_start 早期已存）即 argv 首地址，从它
// 越过两个 NULL 终结符就是 auxv。AT_EXECFN 由内核在 sys_exec 压入。
// ---------------------------------------------------------------------------

#[no_mangle]
pub unsafe extern "C" fn getauxval(t: c_ulong) -> c_ulong {
    let argv = crate::entry::__FORMA_ARGV;
    if argv.is_null() {
        return 0;
    }
    let mut p = argv as *const u64;
    while *p != 0 {
        p = p.add(1);
    }
    p = p.add(1); // envp 起始
    while *p != 0 {
        p = p.add(1);
    }
    p = p.add(1); // auxv 起始
    loop {
        let k = *p;
        let v = *p.add(1);
        if k == 0 {
            return 0;
        }
        if k as c_ulong == t {
            return v;
        }
        p = p.add(2);
    }
}

// ---------------------------------------------------------------------------
// utmpx 家族 — FormaOS 无 utmp/wtmp 数据库，按 musl 同款语义实现为
// no-op（shadow-utils 文档明说：无 utmp 的机器是正常机器，记账失败
// 不得阻断会话）。pututxline 返回内部静态副本以满足签名。
// ---------------------------------------------------------------------------

#[no_mangle]
pub unsafe extern "C" fn setutxent() {}

#[no_mangle]
pub unsafe extern "C" fn endutxent() {}

#[no_mangle]
pub unsafe extern "C" fn getutxent() -> *mut libc::utmpx {
    core::ptr::null_mut()
}

#[no_mangle]
pub unsafe extern "C" fn pututxline(ut: *const libc::utmpx) -> *mut libc::utmpx {
    ut as *mut libc::utmpx
}

#[no_mangle]
pub unsafe extern "C" fn updwtmpx(_file: *const c_char, _ut: *const libc::utmpx) {}

// ---------------------------------------------------------------------------
// POSIX pty 家族 — 对接 FormaOS pty 池。posix_openpt 经 SYS_PTY_ALLOC
// 分配 master fd（内核同时回填 slave 路径）；FormaOS pty 创建即锁定，
// unlockpt 映射为内核 TIOCSPTLCK（pty_unlock，0x40045431）；grantpt 无
// 权限协商语义——slave 开启的 DAC 检查在内核 pty_slave_open。
// ---------------------------------------------------------------------------

// BSD/macOS/Linux 通用 termios 速度接口：FormaOS termios 有独立
// c_ispeed/c_ospeed 字段，直读直返。
#[no_mangle]
pub unsafe extern "C" fn syslog(priority: c_int, format: *const c_char, _: ...) -> c_int {
    // FormaOS：syslog 守护进程面不存在（审计由内核 audit 环承担），
    // 按上游 "silently succeeds" 语义吞掉。
    let _ = (priority, format);
    0
}

#[no_mangle]
pub unsafe extern "C" fn cfgetispeed(termios_p: *const libc::termios) -> c_uint {
    if termios_p.is_null() { return 0; }
    unsafe { (*termios_p).c_ispeed }
}

#[no_mangle]
pub unsafe extern "C" fn cfgetospeed(termios_p: *const libc::termios) -> c_uint {
    if termios_p.is_null() { return 0; }
    unsafe { (*termios_p).c_ospeed }
}

/// POSIX openpty：FormaOS pty 池分配 master + 解锁 + 打开 slave；
/// termp/winp 经 ioctl 应用到 master 端。
#[no_mangle]
pub unsafe extern "C" fn openpty(
    amaster: *mut c_int,
    aslave: *mut c_int,
    name: *mut c_char,
    termp: *const libc::termios,
    winp: *const libc::winsize,
) -> c_int {
    let mut path = [0u8; 32];
    let m = pty_alloc(path.as_mut_ptr() as *mut c_char, 32, 0);
    if m < 0 {
        set_errno(ENOSYS);
        return -1;
    }
    // FormaOS pty 创建即锁定：先 TIOCSPTLCK 解锁再开 slave。
    let zero: c_int = 0;
    if syscall3(SYS_ioctl, m as u64, 0x40045431, &zero as *const c_int as u64) < 0 {
        unsafe { close(m) };
        set_errno(ENOENT);
        return -1;
    }
    let s = unsafe { open(path.as_ptr() as *const c_char, libc::O_RDWR as c_int) };
    if s < 0 {
        unsafe { close(m) };
        return -1;
    }
    if !amaster.is_null() {
        *amaster = m;
    }
    if !aslave.is_null() {
        *aslave = s;
    }
    if !name.is_null() {
        let n = path.iter().position(|&b| b == 0).unwrap_or(path.len());
        let cp = n.min(127);
        core::ptr::copy_nonoverlapping(path.as_ptr(), name as *mut u8, cp);
        *name.add(cp) = 0;
    }
    if !termp.is_null() {
        let _ = syscall3(SYS_ioctl, m as u64, 0x5402, termp as u64); // TCSETS
    }
    if !winp.is_null() {
        let _ = syscall3(SYS_ioctl, m as u64, 0x5414, winp as u64); // TIOCSWINSZ
    }
    0
}

#[no_mangle]
pub unsafe extern "C" fn posix_openpt(flags: c_int) -> c_int {
    let mut path = [0u8; 32];
    pty_alloc(path.as_mut_ptr() as *mut c_char, path.len() as size_t, flags as c_uint)
}

#[no_mangle]
pub unsafe extern "C" fn grantpt(_fd: c_int) -> c_int {
    0
}

#[no_mangle]
pub unsafe extern "C" fn unlockpt(fd: c_int) -> c_int {
    let zero: c_int = 0;
    let arg = &zero as *const c_int as u64;
    unsafe { syscall3(SYS_ioctl, fd as u64, 0x40045431, arg) as c_int }
}

// ---------------------------------------------------------------------------
// crypt(3) — POSIX 口令哈希接口，sha-crypt 后端（$5$/$6$，与 libxcrypt
// 字节兼容）。消费者：shadow-utils 的 crypt.rs FFI（-lcrypt 由
// forma-lld-wrapper 映射到本 .so）、login、init 口令迁移。
//
// 返回静态缓冲指针（POSIX 允许的经典行为）；不支持的方法返 NULL，
// 调用方一律 fail-closed。盐由调用方生成（getrandom），本实现不做盐
// 随机化——glibc crypt 同样不做。
// ---------------------------------------------------------------------------

/// crypt(3) 结果静态缓冲（单调用约定；crypt 结果消费在持有者下一次
/// 调用前完成——login/init/shadow 皆如此）。Sync wrapper 仿 posix.rs
/// PwCell 先例。
struct CryptCell(core::cell::UnsafeCell<[u8; 256]>);
unsafe impl Sync for CryptCell {}
static CRYPT_BUF: CryptCell = CryptCell(core::cell::UnsafeCell::new([0; 256]));

/// SHA-512 MCF 输出置换表（Drepper 规格输出序，64 字节全表；末组不满
/// 3 字节的残余由 base64ct 的 unpadded 编码自然处理）。
const SHA512_TT: [usize; 64] = [
    42, 21, 0, 1, 43, 22, 23, 2, 44, 45, 24, 3, 4, 46, 25, 26, 5, 47, 48, 27, 6, 7, 49, 28, 29,
    8, 50, 51, 30, 9, 10, 52, 31, 32, 11, 53, 54, 33, 12, 13, 55, 34, 35, 14, 56, 57, 36, 15,
    16, 58, 37, 38, 17, 59, 60, 39, 18, 19, 61, 40, 41, 20, 62, 63,
];

/// SHA-256 MCF 输出置换表（32 字节全表）。
const SHA256_TT: [usize; 32] = [
    20, 10, 0, 11, 1, 21, 2, 22, 12, 23, 13, 3, 14, 4, 24, 5, 25, 15, 26, 16, 6, 17, 7, 27, 8,
    28, 18, 29, 19, 9, 30, 31,
];

/// 摘要 → crypt(3) MCF digest 段：按规格置换表重排后整体走
/// base64ct::Base64ShaCrypt（crypt 字母表 LSB-first）。
/// 宿主侧已用 Drepper 公开向量验证字节兼容（$6$/$5$ 各一）。
fn mcf_encode_digest(algo: u8, d: &[u8]) -> alloc::string::String {
    use base64ct::Encoding;
    let tt: &[usize] = if algo == b'6' { &SHA512_TT } else { &SHA256_TT };
    let permuted: alloc::vec::Vec<u8> = tt.iter().map(|&i| d[i]).collect();
    base64ct::Base64ShaCrypt::encode_string(&permuted)
}

/// sha-crypt 后端边界：按 rounds 哈希，返回完整 MCF digest 段（不含
/// "$6$..." setting 前缀——上层重组）。核心轮函数来自 sha-crypt 0.6。
fn sha_crypt_backend(algo: u8, pass: &[u8], salt: &str, rounds: Option<u32>) -> Option<alloc::string::String> {
    match algo {
        b'6' => {
            let params = match rounds {
                Some(r) => sha_crypt::Params::new(r).ok()?,
                None => sha_crypt::Params::new(5_000).ok()?,
            };
            let digest = sha_crypt::sha512_crypt(pass, salt.as_bytes(), params);
            Some(mcf_encode_digest(b'6', &digest))
        }
        b'5' => {
            let params = match rounds {
                Some(r) => sha_crypt::Params::new(r).ok()?,
                None => sha_crypt::Params::new(5_000).ok()?,
            };
            let digest = sha_crypt::sha256_crypt(pass, salt.as_bytes(), params);
            Some(mcf_encode_digest(b'5', &digest))
        }
        _ => None,
    }
}

#[no_mangle]
pub unsafe extern "C" fn crypt(key: *const c_char, salt: *const c_char) -> *mut c_char {
    // 读 NUL 结尾 C 串（有界）。
    let read_cstr = |p: *const c_char| -> Option<&'static [u8]> {
        if p.is_null() {
            return None;
        }
        let mut n = 0usize;
        loop {
            if n >= 256 {
                return None;
            }
            if *p.add(n) as u8 == 0 {
                break;
            }
            n += 1;
        }
        Some(core::slice::from_raw_parts(p as *const u8, n))
    };
    let key = match read_cstr(key) {
        Some(v) => v,
        None => return core::ptr::null_mut(),
    };
    let setting = match read_cstr(salt) {
        Some(v) => v,
        None => return core::ptr::null_mut(),
    };

    // 解析 setting：$5$ / $6$ [rounds=N$] salt（≤16 字符）
    if setting.len() < 3 || setting[0] != b'$' {
        return core::ptr::null_mut();
    }
    let algo = setting[1];
    if algo != b'5' && algo != b'6' {
        return core::ptr::null_mut(); // yescrypt $y$ 等不支持
    }
    if setting[2] != b'$' {
        return core::ptr::null_mut();
    }
    let mut rest = &setting[3..];
    let mut rounds: Option<u32> = None;
    let mut had_rounds = false;
    if rest.starts_with(b"rounds=") {
        rest = &rest[7..];
        let end = rest.iter().position(|&b| b == b'$').unwrap_or(rest.len());
        let n = core::str::from_utf8(&rest[..end]).ok().and_then(|s| s.parse::<u32>().ok());
        rounds = n;
        had_rounds = true;
        rest = &rest[(end + 1).min(rest.len())..];
    }
    let salt_end = rest.iter().position(|&b| b == b'$').unwrap_or(rest.len()).min(16);
    let salt = match core::str::from_utf8(&rest[..salt_end]) {
        Ok(s) => s,
        Err(_) => return core::ptr::null_mut(),
    };

    let digest = match sha_crypt_backend(algo, key, salt, rounds) {
        Some(d) => d,
        None => return core::ptr::null_mut(),
    };
    // 重组完整结果：sha-crypt 若返回带 "$N$" 前缀的完整串则原样用；
    // 否则拼出 setting 前缀（rounds 段仅在原始 setting 携带时保留）。
    let out = if digest.starts_with('$') {
        digest
    } else {
        let mut s = alloc::string::String::with_capacity(64);
        s.push('$');
        s.push(algo as char);
        s.push('$');
        if had_rounds {
            use alloc::format;
            s.push_str(&format!("rounds={}", rounds.unwrap_or(0)));
            s.push('$');
        }
        s.push_str(salt);
        s.push('$');
        s.push_str(&digest);
        s
    };
    let buf = CRYPT_BUF.0.get();
    unsafe {
        let ob = out.as_bytes();
        if ob.len() >= 255 {
            return core::ptr::null_mut();
        }
        core::ptr::copy_nonoverlapping(ob.as_ptr(), (*buf).as_mut_ptr(), ob.len());
        (*buf)[ob.len()] = 0;
        (*buf).as_ptr() as *mut c_char
    }
}

// ---------------------------------------------------------------------------
// File operations
// ---------------------------------------------------------------------------

#[no_mangle]
pub extern "C" fn unlink(path: *const c_char) -> c_int {
    errno_wrap(unsafe { syscall1(SYS_unlink, path as u64) }) as c_int
}

#[no_mangle]
pub extern "C" fn unlinkat(dirfd: c_int, path: *const c_char, flag: c_int) -> c_int {
    errno_wrap(unsafe { syscall3(SYS_unlinkat, dirfd as u64, path as u64, flag as u64) }) as c_int
}

#[no_mangle]
pub extern "C" fn rename(oldpath: *const c_char, newpath: *const c_char) -> c_int {
    errno_wrap(unsafe { syscall2(SYS_rename, oldpath as u64, newpath as u64) }) as c_int
}

#[no_mangle]
pub extern "C" fn renameat(olddirfd: c_int, oldpath: *const c_char,
                newdirfd: c_int, newpath: *const c_char) -> c_int {
    errno_wrap(unsafe { syscall4(SYS_renameat, olddirfd as u64, oldpath as u64,
                      newdirfd as u64, newpath as u64) }) as c_int
}

#[no_mangle]
pub extern "C" fn mkdir(path: *const c_char, mode: mode_t) -> c_int {
    errno_wrap(unsafe { syscall2(SYS_mkdir, path as u64, mode as u64) }) as c_int
}

#[no_mangle]
pub extern "C" fn mkdirat(dirfd: c_int, path: *const c_char, mode: mode_t) -> c_int {
    errno_wrap(unsafe { syscall3(SYS_mkdirat, dirfd as u64, path as u64, mode as u64) }) as c_int
}

#[no_mangle]
pub extern "C" fn rmdir(path: *const c_char) -> c_int {
    errno_wrap(unsafe { syscall1(SYS_rmdir, path as u64) }) as c_int
}

#[no_mangle]
pub extern "C" fn chdir(path: *const c_char) -> c_int {
    errno_wrap(unsafe { syscall1(SYS_chdir, path as u64) }) as c_int
}

#[no_mangle]
pub extern "C" fn fchdir(fd: c_int) -> c_int {
    errno_wrap(unsafe { syscall1(SYS_fchdir, fd as u64) }) as c_int
}

#[no_mangle]
pub extern "C" fn getcwd(buf: *mut c_char, size: size_t) -> *mut c_char {
    let ret = unsafe { syscall2(SYS_getcwd, buf as u64, size as u64) };
    if ret < 0 { posix_error((-ret) as c_int); core::ptr::null_mut() } else { buf }
}

#[no_mangle]
pub extern "C" fn access(path: *const c_char, amode: c_int) -> c_int {
    errno_wrap(unsafe { syscall2(SYS_access, path as u64, amode as u64) }) as c_int
}

#[no_mangle]
pub extern "C" fn umask(mask: mode_t) -> mode_t {
    unsafe { syscall1(SYS_umask, mask as u64) as mode_t }
}

// ---------------------------------------------------------------------------
// File status
// ---------------------------------------------------------------------------

// FormaOS FileMeta layout: 40 bytes = [size:u64, is_dir:u32, ctime:u64,
// mtime:u64, uid:u32, gid:u32, mode:u32].
// We map this to the full stat struct that std expects.

fn le_u32(buf: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([buf[offset], buf[offset + 1], buf[offset + 2], buf[offset + 3]])
}

fn le_u64(buf: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes([
        buf[offset], buf[offset + 1], buf[offset + 2], buf[offset + 3],
        buf[offset + 4], buf[offset + 5], buf[offset + 6], buf[offset + 7],
    ])
}

/// 稳定 inode：40 字节线上格式没有 inode 字段，用路径的 FNV-1a 作为稳定
/// 标识（同一路径多次 stat 稳定；rename 后变化——已知近似）。
fn path_ino_bytes(p: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in p {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

fn path_ino(p: *const c_char) -> u64 {
    if p.is_null() {
        return 0;
    }
    let mut len = 0usize;
    while len < 4096 {
        if unsafe { *p.add(len) } == 0 {
            break;
        }
        len += 1;
    }
    let s = unsafe { core::slice::from_raw_parts(p as *const u8, len) };
    path_ino_bytes(s)
}

fn decode_forma_meta(buf: &[u8; 40], out: &mut stat) {
    let size = le_u64(buf, 0);
    let is_dir = le_u32(buf, 8);
    let ctime = le_u64(buf, 12);
    let mtime = le_u64(buf, 20);
    let uid = le_u32(buf, 28);
    let gid = le_u32(buf, 32);
    let mode = le_u32(buf, 36);

    out.st_dev = 0;
    out.st_ino = 0;
    out.st_nlink = 1;
    out.st_mode = (if is_dir != 0 { S_IFDIR } else { S_IFREG }) | mode as mode_t;
    out.st_uid = uid as uid_t;
    out.st_gid = gid as gid_t;
    out.__pad0 = 0;
    out.st_rdev = 0;
    out.st_size = size as off_t;
    out.st_blksize = 4096;
    out.st_blocks = if size > 0 { ((size as u64 + 4095) / 4096 * 2) as blkcnt_t } else { 0 };
    out.st_atime = 0;
    out.st_atime_nsec = 0;
    out.st_mtime = mtime as time_t;
    out.st_mtime_nsec = 0;
    out.st_ctime = ctime as time_t;
    out.st_ctime_nsec = 0;
    out.__unused = [0; 3];
}

fn statx_zeroed() -> crate::abi::Statx {
    unsafe { core::mem::zeroed() }
}

fn decode_statx(sx: &crate::abi::Statx, out: &mut stat) {
    let type_bits: mode_t = match sx.kind {
        crate::abi::STATX_KIND_DIR => S_IFDIR,
        crate::abi::STATX_KIND_SYMLINK => S_IFLNK,
        crate::abi::STATX_KIND_FIFO => S_IFIFO,
        crate::abi::STATX_KIND_VIRTUAL => S_IFREG,
        _ => S_IFREG,
    };
    out.st_dev = sx.dev as _;
    out.st_ino = sx.ino as _;
    out.st_nlink = sx.nlink as _;
    out.st_mode = type_bits | (sx.mode & 0o7777) as mode_t;
    out.st_uid = sx.uid as _;
    out.st_gid = sx.gid as _;
    out.__pad0 = 0;
    out.st_rdev = sx.rdev as _;
    out.st_size = sx.size as _;
    out.st_blksize = sx.blksize as _;
    out.st_blocks = sx.blocks as _;
    out.st_atime = sx.atime_sec as _;
    out.st_atime_nsec = sx.atime_nsec as _;
    out.st_mtime = sx.mtime_sec as _;
    out.st_mtime_nsec = sx.mtime_nsec as _;
    out.st_ctime = sx.ctime_sec as _;
    out.st_ctime_nsec = sx.ctime_nsec as _;
    out.__unused = [0; 3];
}

fn statx_fallback_ok(ret: i64) -> bool {
    ret == -((crate::api::ENOSYS) as i64)
}

#[no_mangle]
pub extern "C" fn stat(path: *const c_char, buf: *mut stat) -> c_int {
    let mut sx = statx_zeroed();
    let ret = unsafe {
        syscall2(
            crate::abi::SYS_STATX as c_ulong,
            path as u64,
            &mut sx as *mut crate::abi::Statx as u64,
        )
    };
    if ret >= 0 {
        unsafe { decode_statx(&sx, &mut *buf) };
        return 0;
    }
    if !statx_fallback_ok(ret) {
        return posix_error((-ret) as c_int);
    }
    // 旧内核：退回 40 字节 meta。
    let mut raw = [0u8; 40];
    let ret = unsafe { syscall2(SYS_stat_meta, path as u64, raw.as_mut_ptr() as u64) };
    if ret < 0 {
        return posix_error((-ret) as c_int);
    }
    unsafe {
        decode_forma_meta(&raw, &mut *buf);
        (*buf).st_ino = path_ino(path);
    }
    0
}

#[no_mangle]
pub extern "C" fn fstat(fd: c_int, buf: *mut stat) -> c_int {
    let mut sx = statx_zeroed();
    let ret = unsafe {
        syscall2(
            crate::abi::SYS_FSTATX as c_ulong,
            fd as u64,
            &mut sx as *mut crate::abi::Statx as u64,
        )
    };
    if ret >= 0 {
        unsafe { decode_statx(&sx, &mut *buf) };
        return 0;
    }
    if !statx_fallback_ok(ret) {
        return posix_error((-ret) as c_int);
    }
    let mut raw = [0u8; 40];
    let ret = unsafe { syscall2(SYS_fstat_meta, fd as u64, raw.as_mut_ptr() as u64) };
    if ret < 0 {
        return posix_error((-ret) as c_int);
    }
    unsafe { decode_forma_meta(&raw, &mut *buf); }
    0
}

#[no_mangle]
pub extern "C" fn fstatat(dirfd: c_int, path: *const c_char, buf: *mut stat, flag: c_int) -> c_int {
    let mut sx = statx_zeroed();
    let ret = unsafe {
        syscall4(
            crate::abi::SYS_FSTATATX as c_ulong,
            dirfd as u64,
            path as u64,
            &mut sx as *mut crate::abi::Statx as u64,
            flag as u64,
        )
    };
    if ret >= 0 {
        unsafe { decode_statx(&sx, &mut *buf) };
        return 0;
    }
    if !statx_fallback_ok(ret) {
        return posix_error((-ret) as c_int);
    }
    let mut raw = [0u8; 40];
    let ret = unsafe { syscall4(SYS_fstatat, dirfd as u64, path as u64, raw.as_mut_ptr() as u64, flag as u64) };
    if ret < 0 {
        return posix_error((-ret) as c_int);
    }
    let size = le_u64(&raw, 0);
    let is_dir = le_u32(&raw, 8);
    let ctime = le_u64(&raw, 12);
    let mtime = le_u64(&raw, 20);
    let uid = le_u32(&raw, 28);
    let gid = le_u32(&raw, 32);
    let mode = le_u32(&raw, 36);

    unsafe {
        (*buf).st_dev = 0;
        (*buf).st_ino = 0;
        (*buf).st_nlink = 1;
        // vfs meta 契约：mode 为纯权限位，类型由 is_dir 表达；POSIX
        // S_IFMT 类型位在用户态合成（与 decode_forma_meta 一致）。
        (*buf).st_mode = (if is_dir != 0 { S_IFDIR } else { S_IFREG }) | (mode & 0o7777) as mode_t;
        (*buf).st_uid = uid as uid_t;
        (*buf).st_gid = gid as gid_t;
        (*buf).__pad0 = 0;
        (*buf).st_rdev = 0;
        (*buf).st_size = size as off_t;
        (*buf).st_blksize = 4096;
        (*buf).st_blocks = if size > 0 { ((size as u64 + 4095) / 4096 * 2) as blkcnt_t } else { 0 };
        (*buf).st_atime = 0;
        (*buf).st_atime_nsec = 0;
        (*buf).st_mtime = mtime as time_t;
        (*buf).st_mtime_nsec = 0;
        (*buf).st_ctime = ctime as time_t;
        (*buf).st_ctime_nsec = 0;
        (*buf).__unused = [0; 3];
    }
    0
}

#[no_mangle]
pub extern "C" fn fchmod(fd: c_int, mode: mode_t) -> c_int {
    errno_wrap(unsafe { syscall2(SYS_fchmod, fd as u64, mode as u64) }) as c_int
}

#[no_mangle]
pub extern "C" fn fchown(fd: c_int, owner: uid_t, group: gid_t) -> c_int {
    errno_wrap(unsafe { syscall3(SYS_fchown, fd as u64, owner as u64, group as u64) }) as c_int
}

// ---------------------------------------------------------------------------
// Seek / truncate
// ---------------------------------------------------------------------------

#[no_mangle]
pub extern "C" fn lseek(fd: c_int, offset: off_t, whence: c_int) -> off_t {
    // off_t 成功值可以是任意非负偏移;失败按 POSIX 返 -1 + errno。
    errno_wrap(unsafe { syscall3(SYS_lseek, fd as u64, offset as u64, whence as u64) }) as off_t
}

#[no_mangle]
pub extern "C" fn ftruncate(fd: c_int, length: off_t) -> c_int {
    errno_wrap(unsafe { syscall2(SYS_ftruncate, fd as u64, length as u64) }) as c_int
}

// ---------------------------------------------------------------------------
// Memory mapping
// ---------------------------------------------------------------------------

#[no_mangle]
pub extern "C" fn mmap(addr: *mut c_void, length: size_t, prot: c_int, flags: c_int,
            fd: c_int, offset: off_t) -> *mut c_void {
    let ret = unsafe {
        syscall6(SYS_mmap, addr as u64, length as u64, prot as u64,
                 flags as u64, fd as u64, offset as u64)
    };
    // 指针返回值保持 POSIX:mmap 失败返 MAP_FAILED(不是 -1),errno 置位。
    if ret < 0 {
        set_errno((-ret) as c_int);
        MAP_FAILED
    } else {
        ret as *mut c_void
    }
}

#[no_mangle]
pub extern "C" fn munmap(addr: *mut c_void, length: size_t) -> c_int {
    errno_wrap(unsafe { syscall2(SYS_munmap, addr as u64, length as u64) }) as c_int
}

#[no_mangle]
pub extern "C" fn mprotect(addr: *mut c_void, length: size_t, prot: c_int) -> c_int {
    errno_wrap(unsafe { syscall3(SYS_mprotect, addr as u64, length as u64, prot as u64) }) as c_int
}

/// madvise 是**提示性**接口：Forma 没有按页换出/回收，映射页始终驻留，
/// 因此任何 advice 都等价于已完成，返回 0。不能返回 ENOSYS——memmap2 等
/// crate 在 DONTNEED 失败后会退化成按页零填，反而制造额外系统调用。
#[no_mangle]
pub extern "C" fn madvise(_addr: *mut c_void, _length: size_t, _advice: c_int) -> c_int {
    0
}

#[no_mangle]
pub extern "C" fn msync(addr: *mut c_void, length: size_t, flags: c_int) -> c_int {
    errno_wrap(unsafe { syscall3(SYS_msync, addr as u64, length as u64, flags as u64) }) as c_int
}

#[no_mangle]
pub extern "C" fn brk(addr: *mut c_void) -> c_int {
    errno_wrap(unsafe { syscall1(SYS_brk, addr as u64) }) as c_int
}

// ---------------------------------------------------------------------------
// Time
// ---------------------------------------------------------------------------

#[no_mangle]
pub extern "C" fn clock_gettime(clock_id: clockid_t, tp: *mut timespec) -> c_int {
    let ret = unsafe { syscall2(SYS_clock_gettime, clock_id as u64, tp as u64) };
    if ret < 0 { return posix_error((-ret) as c_int); }
    ret as c_int
}

/// 会话锁（763）：op 0 = 查询（0/1），1 = 锁定，2 = 解锁（root）。
/// 返回 0/1 或负 errno。`role=lock` 的权限判据就是这里的锁位。
#[no_mangle]
pub extern "C" fn session_lock(op: u32) -> c_int {
    unsafe { syscall1(crate::abi::SYS_SESSION_LOCK as c_ulong, op as u64) as c_int }
}

#[no_mangle]
pub extern "C" fn clock_getres(clock_id: clockid_t, res: *mut timespec) -> c_int {
    unsafe {        if !res.is_null() {
            (*res).tv_sec = 0;
            (*res).tv_nsec = 1;
        }
    }
    0
}

#[no_mangle]
pub extern "C" fn nanosleep(req: *const timespec, rem: *mut timespec) -> c_int {
    // 存量修复:此前 rem 恒传 NULL——EINTR 早醒时调用方拿不到剩余时间
    // (std 的 sleep 循环会按整段重睡)。内核 nanosleep(a=req, b=rem)。
    errno_wrap(unsafe { syscall2(SYS_nanosleep, req as u64, rem as u64) }) as c_int
}

// P2 timerfd: timer file descriptors (syscall 381/382/383).
/**
 * timerfd_create(clockid, flags): allocate a timer fd in CLOCK_MONOTONIC.
 */
#[no_mangle]
pub extern "C" fn timerfd_create(clockid: clockid_t, flags: c_int) -> c_int {
    let ret = unsafe { syscall2(SYS_timerfd_create, clockid as u64, flags as u64) };
    if ret < 0 { return posix_error((-ret) as c_int); }
    ret as c_int
}

/**
 * timerfd_settime(fd, flags, new_value, old_value): arm/disarm.
 * flags bit 0 = TFD_TIMER_ABSTIME; itimerspec = {it_interval, it_value} timespecs.
 */
#[no_mangle]
pub unsafe extern "C" fn timerfd_settime(
    fd: c_int,
    flags: c_int,
    new_value: *const itimerspec,
    old_value: *mut itimerspec,
) -> c_int {
    let ret = syscall4(SYS_timerfd_settime, fd as u64, flags as u64, new_value as u64, old_value as u64);
    if ret < 0 { return posix_error((-ret) as c_int); }
    ret as c_int
}

/**
 * timerfd_gettime(fd, curr_value): return remaining {it_interval, it_value}.
 */
#[no_mangle]
pub unsafe extern "C" fn timerfd_gettime(fd: c_int, curr_value: *mut itimerspec) -> c_int {
    let ret = syscall2(SYS_timerfd_gettime, fd as u64, curr_value as u64);
    if ret < 0 { return posix_error((-ret) as c_int); }
    ret as c_int
}

// POSIX per-process timers:真实现于内核 timerfd 之上。SIGEV_NONE 纯
// timerfd;SIGEV_SIGNAL 由库内辅助线程阻塞 read(timerfd),到期后
// sigqueue(getpid(), sigev_signo, sigev_value) 投递——携带值，与
// POSIX `siginfo_t.si_value` 一致。仅支持 CLOCK_MONOTONIC(内核 timerfd
// 的唯一时钟);SIGEV_THREAD 无回调执行面,EINVAL。
// overrun 近似:每次 read 到期 N 次记 (N-1),getoverrun 读取后清零。
struct PosixTimerSlot {
    used: core::sync::atomic::AtomicU32,
    gen: core::sync::atomic::AtomicU32,
    fd: core::sync::atomic::AtomicI32,
    signo: core::sync::atomic::AtomicI32,
    notify: core::sync::atomic::AtomicU32,
    overruns: core::sync::atomic::AtomicU64,
    /// `sigevent.sigev_value`：随到期信号投递（si_value）。
    value: core::sync::atomic::AtomicU64,
    /// SIGEV_THREAD：到期后由辅助线程调用的函数地址（`_sigev_un[0]`）。
    notify_fn: core::sync::atomic::AtomicU64,
}
const POSIX_TIMER_SLOTS: usize = 32;
const fn posix_timer_slot_zero() -> PosixTimerSlot {
    PosixTimerSlot {
        used: core::sync::atomic::AtomicU32::new(0),
        gen: core::sync::atomic::AtomicU32::new(0),
        fd: core::sync::atomic::AtomicI32::new(-1),
        signo: core::sync::atomic::AtomicI32::new(0),
        notify: core::sync::atomic::AtomicU32::new(0),
        overruns: core::sync::atomic::AtomicU64::new(0),
        value: core::sync::atomic::AtomicU64::new(0),
        notify_fn: core::sync::atomic::AtomicU64::new(0),
    }
}
fn posix_timer_table() -> &'static [PosixTimerSlot; POSIX_TIMER_SLOTS] {
    static TABLE: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);
    let p = TABLE.load(core::sync::atomic::Ordering::Acquire);
    if p != 0 {
        return unsafe { &*(p as *const [PosixTimerSlot; POSIX_TIMER_SLOTS]) };
    }
    posix_timer_lock();
    if TABLE.load(core::sync::atomic::Ordering::Acquire) == 0 {
        let heap = unsafe { malloc(size_of::<[PosixTimerSlot; POSIX_TIMER_SLOTS]>()) }
            as *mut [PosixTimerSlot; POSIX_TIMER_SLOTS];
        unsafe {
            let mut i = 0;
            while i < POSIX_TIMER_SLOTS {
                (*heap)[i] = posix_timer_slot_zero();
                i += 1;
            }
        }
        TABLE.store(heap as usize, core::sync::atomic::Ordering::Release);
    }
    posix_timer_unlock();
    unsafe { &*(TABLE.load(core::sync::atomic::Ordering::Acquire) as *const [PosixTimerSlot; POSIX_TIMER_SLOTS]) }
}
fn posix_timer_slot(idx: usize) -> &'static PosixTimerSlot {
    &posix_timer_table()[idx]
}
static POSIX_TIMER_LOCK: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

fn posix_timer_lock() {
    while POSIX_TIMER_LOCK.compare_exchange(
        false, true,
        core::sync::atomic::Ordering::Acquire,
        core::sync::atomic::Ordering::Relaxed,
    ).is_err() {
        core::hint::spin_loop();
    }
}
fn posix_timer_unlock() {
    POSIX_TIMER_LOCK.store(false, core::sync::atomic::Ordering::Release);
}

/// timer_t(c_ulong)→ 槽位下标;0 或越界 = 非法。
fn posix_timer_index(id: timer_t) -> Option<usize> {
    let v = id as usize;
    if v == 0 || v > POSIX_TIMER_SLOTS { return None; }
    let idx = v - 1;
    if posix_timer_slot(idx).used.load(core::sync::atomic::Ordering::Acquire) != 1 { return None; }
    Some(idx)
}

/// SIGEV_SIGNAL 辅助线程:阻塞 read(timerfd) → 到期投递信号。
/// fd 被关闭(timer_delete:gen 递增 + fd 换 -1 + close)后 read 得
/// EBADF,线程退出,不再触碰槽位。
extern "C" fn posix_timer_thread(arg: *mut c_void) -> *mut c_void {
    let idx = arg as usize;
    let slot = posix_timer_slot(idx);
    let my_gen = slot.gen.load(core::sync::atomic::Ordering::Acquire);
    loop {
        if slot.gen.load(core::sync::atomic::Ordering::Acquire) != my_gen { break; }
        let fd = slot.fd.load(core::sync::atomic::Ordering::Acquire);
        if fd < 0 { break; }
        let mut exp: u64 = 0;
        let r = unsafe { read(fd, (&mut exp) as *mut u64 as *mut c_void, 8) };
        if slot.gen.load(core::sync::atomic::Ordering::Acquire) != my_gen { break; }
        if r < 0 {
            let e = unsafe { *__errno_location() };
            if e == EINTR { continue; }
            break; // EBADF:fd 已关闭
        }
        if r == 0 {
            // disarmed(timerfd EOF 语义):非退出条件;退避后再查,
            // 直到 timer_delete 关闭 fd(read 得 EBADF)才退出。
            let back = timespec { tv_sec: 0, tv_nsec: 10_000_000 };
            let _ = nanosleep(&back, core::ptr::null_mut());
            continue;
        }
        if exp > 1 {
            slot.overruns.fetch_add(exp - 1, core::sync::atomic::Ordering::Relaxed);
        }
        // 到期投递：SIGEV_SIGNAL 携带 si_value（si_code=SI_TIMER）；
        // SIGEV_THREAD 由本辅助线程直接调用通知函数。
        let value = slot.value.load(core::sync::atomic::Ordering::Relaxed);
        let signo = slot.signo.load(core::sync::atomic::Ordering::Relaxed);
        let notify = slot.notify.load(core::sync::atomic::Ordering::Relaxed);
        if notify == SIGEV_THREAD as u32 {
            let f = slot.notify_fn.load(core::sync::atomic::Ordering::Relaxed);
            if f != 0 {
                let func: extern "C" fn(sigval) = unsafe { core::mem::transmute(f as usize) };
                func(sigval { sival_ptr: value as *mut c_void });
            }
        } else {
            sigevent_post(signo, value, SI_TIMER);
        }
    }
    core::ptr::null_mut()
}

#[unsafe(no_mangle)]
#[no_mangle]
pub unsafe extern "C" fn timer_create(
    clockid: clockid_t,
    evp: *mut sigevent,
    timerid: *mut timer_t,
) -> c_int {
    if timerid.is_null() { return posix_error(EINVAL); }
    // evp 为 NULL → SIGEV_SIGNAL + SIGALRM(POSIX 默认)。
    let (notify, signo, value) = if evp.is_null() {
        (SIGEV_SIGNAL, SIGALRM, 0u64)
    } else {
        let ev = unsafe { &*evp };
        (
            ev.sigev_notify,
            ev.sigev_signo,
            unsafe { ev.sigev_value.sival_ptr as u64 },
        )
    };
    if notify != SIGEV_NONE && notify != SIGEV_SIGNAL && notify != SIGEV_THREAD {
        return posix_error(EINVAL);
    }
    let fd = unsafe { syscall2(SYS_timerfd_create, clockid as u64, 0) };
    if fd < 0 { return posix_error((-fd) as c_int); }
    // 注意:posix_timer_table() 内部也取锁,必须先取表指针再进临界区。
    let table = posix_timer_table();
    posix_timer_lock();
    let mut slot_idx = None;
    for (i, s) in table.iter().enumerate() {
        if s.used.load(core::sync::atomic::Ordering::Relaxed) == 0 {
            s.used.store(1, core::sync::atomic::Ordering::Relaxed);
            slot_idx = Some(i);
            break;
        }
    }
    posix_timer_unlock();
    let Some(idx) = slot_idx else {
        unsafe { close(fd as c_int) };
        return posix_error(EAGAIN);
    };
    let slot = posix_timer_slot(idx);
    slot.fd.store(fd as i32, core::sync::atomic::Ordering::Release);
    slot.signo.store(signo, core::sync::atomic::Ordering::Relaxed);
    slot.notify.store(notify as u32, core::sync::atomic::Ordering::Relaxed);
    slot.overruns.store(0, core::sync::atomic::Ordering::Relaxed);
    slot.value.store(value, core::sync::atomic::Ordering::Relaxed);
    // SIGEV_THREAD：`_sigev_un[0]` 存通知函数地址。
    let notify_fn = if notify == SIGEV_THREAD {
        unsafe { (*evp)._sigev_un[0] as u64 }
    } else {
        0
    };
    slot.notify_fn
        .store(notify_fn, core::sync::atomic::Ordering::Relaxed);
    // SIGEV_SIGNAL 与 SIGEV_THREAD 都需要辅助线程守着 timerfd；
    // SIGEV_NONE 是纯 timerfd，不需要线程。
    if notify != SIGEV_NONE {
        let mut th: pthread_t = 0;
        let r = pthread_create(&mut th, core::ptr::null(), posix_timer_thread, idx as usize as *mut c_void);
        if r != 0 {
            slot.gen.fetch_add(1, core::sync::atomic::Ordering::Release);
            slot.fd.store(-1, core::sync::atomic::Ordering::Release);
            slot.used.store(0, core::sync::atomic::Ordering::Release);
            unsafe { close(fd as c_int) };
            return posix_error(r);
        }
        pthread_detach(th);
    }
    unsafe { *timerid = (idx as timer_t) + 1 };
    0
}

#[unsafe(no_mangle)]
#[no_mangle]
pub unsafe extern "C" fn timer_settime(
    id: timer_t,
    flags: c_int,
    new: *const itimerspec,
    old: *mut itimerspec,
) -> c_int {
    let Some(idx) = posix_timer_index(id) else { return posix_error(EINVAL); };
    let slot = posix_timer_slot(idx);
    let fd = slot.fd.load(core::sync::atomic::Ordering::Acquire);
    if fd < 0 || new.is_null() { return posix_error(EINVAL); }
    // TIMER_ABSTIME 与 TFD_TIMER_ABSTIME 同值;MONOTONIC 时基一致。
    let r = unsafe { syscall4(SYS_timerfd_settime, fd as u64, flags as u64, new as u64, old as u64) };
    if r < 0 { return posix_error((-r) as c_int); }
    slot.overruns.store(0, core::sync::atomic::Ordering::Relaxed);
    0
}

#[unsafe(no_mangle)]
#[no_mangle]
pub unsafe extern "C" fn timer_gettime(id: timer_t, curr: *mut itimerspec) -> c_int {
    let Some(idx) = posix_timer_index(id) else { return posix_error(EINVAL); };
    let fd = posix_timer_slot(idx).fd.load(core::sync::atomic::Ordering::Acquire);
    if fd < 0 || curr.is_null() { return posix_error(EINVAL); }
    let r = unsafe { syscall3(SYS_timerfd_gettime, fd as u64, curr as u64, 0) };
    if r < 0 { return posix_error((-r) as c_int); }
    0
}

#[unsafe(no_mangle)]
#[no_mangle]
pub unsafe extern "C" fn timer_getoverrun(id: timer_t) -> c_int {
    let Some(idx) = posix_timer_index(id) else { return posix_error(EINVAL) };
    let v = posix_timer_slot(idx).overruns.swap(0, core::sync::atomic::Ordering::Relaxed);
    v.min(c_int::MAX as u64) as c_int
}

#[unsafe(no_mangle)]
#[no_mangle]
pub unsafe extern "C" fn timer_delete(id: timer_t) -> c_int {
    let Some(idx) = posix_timer_index(id) else { return posix_error(EINVAL); };
    let slot = posix_timer_slot(idx);
    // gen 先递增:辅助线程在下一轮检测到代际变化即退出,不再触碰槽位。
    slot.gen.fetch_add(1, core::sync::atomic::Ordering::AcqRel);
    let fd = slot.fd.swap(-1, core::sync::atomic::Ordering::AcqRel);
    if fd >= 0 {
        // 关闭不唤醒阻塞中的 read(timerfd 既有设计),先用 1ns one-shot
        // 唤醒,再 close —— 线程唤醒后 read 得 EBADF 退出。
        let wake = itimerspec {
            it_interval: timespec { tv_sec: 0, tv_nsec: 0 },
            it_value: timespec { tv_sec: 0, tv_nsec: 1 },
        };
        let _ = syscall4(SYS_timerfd_settime, fd as u64, 0, &wake as *const itimerspec as u64, 0);
        let _ = close(fd);
    }
    slot.used.store(0, core::sync::atomic::Ordering::Release);
    0
}

// ---------------------------------------------------------------------------
// I/O multiplexing
// ---------------------------------------------------------------------------

#[no_mangle]
pub extern "C" fn poll(fds: *mut pollfd, nfds: nfds_t, timeout: c_int) -> c_int {
    let ret = unsafe { syscall3(SYS_poll, fds as u64, nfds as u64, timeout as i64 as u64) };
    if ret < 0 { posix_error((-ret) as c_int) } else { ret as c_int }
}

#[no_mangle]
pub extern "C" fn select(nfds: c_int, readfds: *mut fd_set, writefds: *mut fd_set,
              errorfds: *mut fd_set, timeout: *mut timeval) -> c_int {
    let r = if readfds.is_null() { 0u64 } else { readfds as u64 };
    let w = if writefds.is_null() { 0u64 } else { writefds as u64 };
    let x = if errorfds.is_null() { 0u64 } else { errorfds as u64 };
    // Convert timeval to timespec for the syscall
    let ts_ptr;
    let t;
    if timeout.is_null() {
        t = 0u64;
    } else {
        // Stack-allocate a timespec
        let mut ts = timespec { tv_sec: 0, tv_nsec: 0 };
        unsafe {
            ts.tv_sec = (*timeout).tv_sec;
            ts.tv_nsec = (*timeout).tv_usec as c_longlong * 1000;
        }
        ts_ptr = ts;
        t = &ts_ptr as *const timespec as u64;
    }
    let ret = unsafe { syscall5(SYS_select, nfds as u64, r, w, x, t) };
    if ret < 0 { posix_error((-ret) as c_int) } else { ret as c_int }
}

// fd_set type (1024 bits = 128 bytes for 1024 fds)
pub const FD_SETSIZE: usize = 1024;

#[repr(C)]
pub struct fd_set {
    fds_bits: [c_ulonglong; 16],
}
impl_copy_clone!(fd_set);

#[no_mangle]
pub unsafe extern "C" fn FD_ZERO(set: *mut fd_set) {
    unsafe { (*set).fds_bits = [0; 16]; }
}

#[no_mangle]
pub unsafe extern "C" fn FD_SET(fd: c_int, set: *mut fd_set) {
    unsafe { (*set).fds_bits[(fd / 64) as usize] |= 1u64 << (fd as u64 % 64); }
}

#[no_mangle]
pub unsafe extern "C" fn FD_CLR(fd: c_int, set: *mut fd_set) {
    unsafe { (*set).fds_bits[(fd / 64) as usize] &= !(1u64 << (fd as u64 % 64)); }
}

#[no_mangle]
pub unsafe extern "C" fn FD_ISSET(fd: c_int, set: *const fd_set) -> bool {
    unsafe { (*set).fds_bits[(fd / 64) as usize] & (1u64 << (fd as u64 % 64)) != 0 }
}

pub type nfds_t = c_ulong;

// ---------------------------------------------------------------------------
// ioctl
// ---------------------------------------------------------------------------

#[no_mangle]
pub unsafe extern "C" fn ioctl(fd: c_int, request: c_ulong, _: ...) -> c_int {
    let arg: u64;
    unsafe { core::arch::asm!("mov {}, rdx", out(reg) arg, options(nostack, nomem, preserves_flags)); }
    errno_wrap(unsafe { syscall3(SYS_ioctl, fd as u64, request, arg) }) as c_int
}

pub const TIOCGWINSZ: c_ulong = 0x5413;
pub const FIONREAD: c_ulong = 0x541B;

#[repr(C)]
pub struct winsize {
    pub ws_row: c_ushort,
    pub ws_col: c_ushort,
    pub ws_xpixel: c_ushort,
    pub ws_ypixel: c_ushort,
}
impl_copy_clone!(winsize);

// ---------------------------------------------------------------------------
// Resource limits
// ---------------------------------------------------------------------------

#[no_mangle]
pub extern "C" fn getrlimit(resource: c_uint, rlim: *mut rlimit) -> c_int {
    if rlim.is_null() {
        return posix_error(EINVAL);
    }
    errno_wrap(unsafe { syscall2(SYS_getrlimit, resource as u64, rlim as u64) }) as c_int
}

#[no_mangle]
pub extern "C" fn setrlimit(resource: c_uint, rlim: *const rlimit) -> c_int {
    if rlim.is_null() {
        return posix_error(EINVAL);
    }
    errno_wrap(unsafe {
        syscall4(SYS_prlimit64, 0, resource as u64, rlim as u64, 0)
    }) as c_int
}

#[no_mangle]
pub extern "C" fn prlimit64(
    pid: pid_t,
    resource: c_uint,
    new_limit: *const rlimit,
    old_limit: *mut rlimit,
) -> c_int {
    errno_wrap(unsafe {
        syscall4(
            SYS_prlimit64,
            pid as u64,
            resource as u64,
            new_limit as u64,
            old_limit as u64,
        )
    }) as c_int
}

// ---------------------------------------------------------------------------
// Random
// ---------------------------------------------------------------------------

#[no_mangle]
pub extern "C" fn getrandom(buf: *mut c_void, buflen: size_t, flags: c_uint) -> ssize_t {
    // Backed by the kernel ChaCha20 CSPRNG (SYS_GETRANDOM).  The previous
    // userspace LCG was explicitly non-cryptographic.
    if buf.is_null() {
        return errno_wrap(unsafe { syscall3(SYS_getrandom, 0, 0, flags as u64) }) as ssize_t;
    }
    errno_wrap(unsafe {
        syscall3(SYS_getrandom, buf as u64, buflen as u64, flags as u64)
    }) as ssize_t
}

#[no_mangle]
pub extern "C" fn getentropy(buf: *mut c_void, len: size_t) -> c_int {
    // POSIX.1-2024: at most 256 bytes, EIO above that.
    if len > 256 {
        return posix_error(EIO);
    }
    let r = getrandom(buf, len, 0);
    if r == len as ssize_t { 0 } else { r as c_int }
}

// ---------------------------------------------------------------------------
// sysconf
// ---------------------------------------------------------------------------

#[no_mangle]
pub extern "C" fn sysconf(name: c_int) -> c_long {
    match name {
        _SC_PAGESIZE => 4096,
        _SC_CLK_TCK => 100,
        _SC_NPROCESSORS_CONF | _SC_NPROCESSORS_ONLN => {
            // 真实在线 CPU 数:走 SYS_SCHED_GETAFFINITY(0=不限 → 内核
            // 填 online_cpus 位图),数 popcount;失败保守回 1。
            let mut mask: u64 = 0;
            let n = unsafe { syscall3(crate::abi::SYS_SCHED_GETAFFINITY as c_ulong, 0, 8, &mut mask as *mut u64 as u64) };
            if n < 0 { 1 } else { mask.count_ones().max(1) as c_long }
        }
        _SC_CHILD_MAX => 256,
        _SC_OPEN_MAX => 256,
        _SC_ARG_MAX => 131072,
        // 与内核 security::NGROUPS_MAX(16) 对齐：sudo-rs 按此值分配
        // getgroups 缓冲，内核对超限值返回 EINVAL 会导致负数长度溢出。
        _SC_NGROUPS_MAX => 16,
        _SC_JOB_CONTROL => 1,
        _SC_SAVED_IDS => 1,
        _ => -1,
    }
}

// Additional sysconf names
pub const _SC_CHILD_MAX: c_int = 1;
pub const _SC_OPEN_MAX: c_int = 4;
pub const _SC_ARG_MAX: c_int = 0;
pub const _SC_NGROUPS_MAX: c_int = 3;
pub const _SC_JOB_CONTROL: c_int = 7;
pub const _SC_SAVED_IDS: c_int = 8;

// ---------------------------------------------------------------------------
// Scheduling
// ---------------------------------------------------------------------------

#[no_mangle]
pub extern "C" fn sched_yield() -> c_int {
    // 存量修复:此前是恒定返 0 的空桩——协作式让出完全失效(自旋等待
    // 线程占满单 vCPU)。内核 331 已实现,直通并转 POSIX errno。
    errno_wrap(unsafe { syscall0(SYS_sched_yield) }) as c_int
}

// ---------------------------------------------------------------------------
// Architecture-specific
// ---------------------------------------------------------------------------

#[no_mangle]
pub extern "C" fn arch_prctl(code: c_ulong, addr: c_ulong) -> c_int {
    unsafe { syscall2(SYS_arch_prctl, code, addr) as c_int }
}

#[no_mangle]
pub extern "C" fn set_tid_address(tidptr: *mut c_int) -> pid_t {
    // 存量修复:此前假成功——调用方(std/glibc 兼容路径)据此认为内核会
    // 在退出时清 *tidptr,实际永不发生。内核没有该 syscall(abi 675 未
    // 实现),如实报 ENOSYS 让调用方走回退路径。
    let _ = tidptr;
    posix_error(ENOSYS) as pid_t
}

#[no_mangle]
pub extern "C" fn gettid() -> pid_t {
    unsafe { syscall0(SYS_gettid) as pid_t }
}

#[no_mangle]
pub extern "C" fn futex(futex: *mut c_int, op: c_int, val: c_int,
             timeout: *const timespec, futex2: *mut c_int, val3: c_int) -> c_int {
    let ret = unsafe {
        syscall6(SYS_futex, futex as u64, op as u64, val as u64,
                 timeout as u64, futex2 as u64, val3 as u64)
    };
    if ret < 0 { posix_error((-ret) as c_int) } else { ret as c_int }
}

// ---------------------------------------------------------------------------
// Directory reading
// ---------------------------------------------------------------------------

#[no_mangle]
pub extern "C" fn getdents64(fd: c_int, dirp: *mut dirent64, count: size_t) -> ssize_t {
    let ret = unsafe { syscall3(SYS_getdents64, fd as u64, dirp as u64, count as u64) };
    if ret < 0 { return posix_error_ssize((-ret) as c_int); }
    ret as ssize_t
}

// ---------------------------------------------------------------------------
// Reboot / poweroff
// ---------------------------------------------------------------------------

#[no_mangle]
pub extern "C" fn reboot(magic: c_int, magic1: c_int, cmd: c_int, _: *mut c_void) -> c_int {
    // Linux 兼容语义:按 cmd 区分重启 / 关机 / 无操作。
    let _ = (magic, magic1);
    match cmd as u32 {
        0x0000_0000 | 0x89AB_CDEF => return 0, // CAD_OFF / CAD_ON:无副作用
        0x4321_FEDC | 0xCDEF_0123 => {
            // POWER_OFF / HALT
            unsafe { syscall0(SYS_reboot) };
        }
        0x0123_4567 | 0xA1B2_C3D4 => {
            // RESTART / RESTART2
            unsafe { syscall1(SYS_reboot, 1) };
        }
        _ => return -22, // EINVAL
    }
    loop { unsafe { core::hint::unreachable_unchecked() } }
}

// ---------------------------------------------------------------------------
// Clone (for threading)
// ---------------------------------------------------------------------------

#[no_mangle]
pub extern "C" fn clone(flags: c_int, stack: *mut c_void, parent_tid: *mut c_int,
             child_tid: *mut c_int, tls: *mut c_void) -> c_int {
    // FormaOS clone syscall: clone(entry, stack_top, fs_base)
    // We map: entry = flags (hack), stack_top = stack, fs_base = tls
    unsafe {
        syscall3(SYS_clone, flags as u64, stack as u64, tls as u64) as c_int
    }
}

// ---------------------------------------------------------------------------
// uname
// ---------------------------------------------------------------------------

#[no_mangle]
pub extern "C" fn uname(uts: *mut utsname) -> c_int {
    // 存量修复:此前 release/version 是"1.0.0"/"#1"这类编造值。内核无
    // 版本 syscall,唯一可推导的运行期身份是本库补丁号(libc_version_patch),
    // 故 release 取它、version 标注内核名——sysname/nodename/machine 本就
    // 是事实常量。
    if uts.is_null() {
        return posix_error(EINVAL);
    }
    let patch = crate::libc_version_patch();
    let mut rel = [0u8; 32];
    let rel_len = {
        let prefix = b"0.2.";
        let mut n = 0usize;
        while n < prefix.len() {
            rel[n] = prefix[n];
            n += 1;
        }
        let mut digits = [0u8; 12];
        let mut d = 0usize;
        let mut v = patch;
        loop {
            digits[d] = b'0' + (v % 10) as u8;
            v /= 10;
            d += 1;
            if v == 0 { break; }
        }
        while d > 0 {
            d -= 1;
            rel[n] = digits[d];
            n += 1;
        }
        n
    };
    unsafe {
        let name = b"FormaOS\0";
        let sys = &mut (*uts).sysname;
        for i in 0..name.len() { sys[i] = name[i] as c_char; }
        for i in name.len()..65 { sys[i] = 0; }

        let mut nodename = [0u8; 64];
        let nlen = crate::system::hostname_into(&mut nodename);
        nodename[nlen] = 0;
        let nod = &mut (*uts).nodename;
        for i in 0..=nlen { nod[i] = nodename[i] as c_char; }
        for i in nlen + 1..65 { nod[i] = 0; }

        let r = &mut (*uts).release;
        for i in 0..rel_len { r[i] = rel[i] as c_char; }
        for i in rel_len..65 { r[i] = 0; }

        let version = b"#1 forma\0";
        let ver = &mut (*uts).version;
        for i in 0..version.len() { ver[i] = version[i] as c_char; }
        for i in version.len()..65 { ver[i] = 0; }

        let machine = b"x86_64\0";
        let mach = &mut (*uts).machine;
        for i in 0..machine.len() { mach[i] = machine[i] as c_char; }
        for i in machine.len()..65 { mach[i] = 0; }

        let dom = &mut (*uts).domainname;
        for i in 0..65 { dom[i] = 0; }
    }
    0
}

// kstat 快照布局(abi 注释 = 内核 sys_kstat):40B LE
//   [0..8) mem_total_kb [8..16) mem_free_kb [16..24) idle_ticks
//   [24..32) ctx_switches [32..40) uptime_secs
fn kernel_kstat() -> Option<[u64; 5]> {
    let mut raw = [0u64; 5];
    let ret = unsafe { syscall1(crate::abi::SYS_KSTAT as c_ulong, raw.as_mut_ptr() as u64) };
    if ret < 0 {
        return None;
    }
    Some(raw)
}

#[no_mangle]
pub extern "C" fn sysinfo(info: *mut sysinfo) -> c_int {
    // 存量修复:此前返回整组编造数值(定时器 0、内存 256MB、1 个进程);
    // 现取内核 kstat 真实值;取不到就如实报 ENOSYS,不假装成功。
    if info.is_null() {
        return posix_error(EINVAL);
    }
    let Some(stat) = kernel_kstat() else {
        return posix_error(ENOSYS);
    };
    unsafe {
        (*info).uptime = stat[4] as c_long;
        (*info).loads = [0, 0, 0]; // 无负载均值面:保持 0(可推导,非编造)
        (*info).totalram = stat[0] as c_ulong;
        (*info).freeram = stat[1] as c_ulong;
        (*info).sharedram = 0;
        (*info).bufferram = 0;
        (*info).totalswap = 0;
        (*info).freeswap = 0;
        // 进程数经 SYS_GETPROCS 实数(最多 64 项),失败保守回 1(本进程)。
        let mut procs = [0u8; 28 * 64];
        let n = syscall2(crate::abi::SYS_GETPROCS as c_ulong, procs.as_mut_ptr() as u64, 64);
        (*info).procs = if n > 0 { n as c_ushort } else { 1 };
        (*info).pad = 0;
        (*info).totalhigh = 0;
        (*info).freehigh = 0;
        (*info).mem_unit = 1024; // totalram/freeram 单位为 KiB
        (*info)._padding = [0; 8];
    }
    0
}

// ---------------------------------------------------------------------------
// Pthread-related stubs (needed by std::thread on Unix)
// ---------------------------------------------------------------------------

#[no_mangle]
pub extern "C" fn pthread_self() -> pthread_t {
    // 与 pthread_create 同一命名空间:pthread_create 创建的线程返回
    // 自己的槽位地址(由线程启动时写入 TLS 行末位),主线程没有槽位,
    // 返回 tid+1 这一"非槽位"哨兵(slot 地址恒远大于它)。
    if let Some(row) = tls_current_row() {
        let handle = row[TLS_SELF].load(core::sync::atomic::Ordering::Acquire);
        if handle != 0 {
            return handle as pthread_t;
        }
    }
    (gettid() as pthread_t) + 1
}

#[no_mangle]
pub extern "C" fn pthread_setname_np(_: pthread_t, _: *const c_char) -> c_int { 0 }

static mut ERRNO: c_int = 0;

#[no_mangle]
pub unsafe extern "C" fn __errno_location() -> *mut c_int {
    core::ptr::addr_of_mut!(ERRNO)
}

// 2026-10-21 符号统一:裸名 errno_location 曾被当作 __errno_location 的
// 零调用者双胞胎删除——取证结论修正:一方源码确实零调用者,但预编译
// uutils coreutils(bin/coreutils,不随 build 重建)的 .rela.plt 里有指向
// 裸名的 JUMP_SLOT 重定位,且 .text 内有 70 处 E8/E9 直达其 PLT 桩。
// 惰性绑定下首次调用才解析,删名即运行时解析失败 → coreutils 崩溃。
// 二进制兼容优先于"同义唯一"规则,故保留该 ABI 别名(同 memcpy
// →memcpy 一类预编译契约);声明层(libc crate)不收编裸名,防止新增
// 一方调用点。
#[no_mangle]
pub unsafe extern "C" fn errno_location() -> *mut c_int {
    core::ptr::addr_of_mut!(ERRNO)
}

#[inline]
#[no_mangle]
pub extern "C" fn set_errno(errno: c_int) {
    unsafe { ERRNO = errno; }
}

#[inline]
pub(crate) fn posix_error(errno: c_int) -> c_int {
    set_errno(errno);
    -1
}

#[inline]
fn posix_error_ssize(errno: c_int) -> ssize_t {
    posix_error(errno) as ssize_t
}

/// 内核直通返回值(负 errno)→ POSIX 约定(返 -1 且置 errno)。
/// 存量修复:wait4/kill 等直通负 errno——nix 等调用方按 `== -1` 判错,
/// 负 errno(如 -10)会被误判为有效 pid。
#[inline]
pub(crate) fn errno_wrap(ret: i64) -> i64 {
    if ret < 0 {
        set_errno((-ret) as c_int);
        -1
    } else {
        ret
    }
}

/// 基础内存操作由 libc 自身提供，避免 dynlinker 闭包内 memcpy 成为

const RWLOCK_WRITER: u64 = 1 << 63;


#[inline]
unsafe fn atomic_u64_at(ptr: *mut c_ulong) -> &'static core::sync::atomic::AtomicU64 {
    unsafe { &*(ptr as *const core::sync::atomic::AtomicU64) }
}

/// 条件变量的等待字。`pthread_cond_t` 在本 ABI 里是 8 字节标量，
/// 前 4 字节即 futex 比较字（必须与内核的 i32 比较同宽）。
#[inline]
unsafe fn atomic_i32_at(ptr: *mut c_int) -> &'static core::sync::atomic::AtomicI32 {
    unsafe { &*(ptr as *const core::sync::atomic::AtomicI32) }
}

// ---------------------------------------------------------------------------
// POSIX 条件变量时钟（pthread_condattr_setclock / pthread_cond_timedwait）
//
// POSIX 规定 cond 记住创建时 attr 的时钟，之后 `pthread_cond_timedwait`
// 的 abstime 按该时钟解释（默认 CLOCK_REALTIME）。这里用「对象地址 → 属性」
// 的旁路表实现，绝不写调用方内存（与 pthread_attr 同做法），也绝不靠
// 数值大小去猜时钟。
// ---------------------------------------------------------------------------
const COND_SIDE_SLOTS: usize = 64;

struct CondSideEntry {
    key: core::sync::atomic::AtomicUsize,
    clock: core::sync::atomic::AtomicI32,
}

impl CondSideEntry {
    const fn new() -> Self {
        CondSideEntry {
            key: core::sync::atomic::AtomicUsize::new(0),
            clock: core::sync::atomic::AtomicI32::new(CLOCK_REALTIME),
        }
    }
}

static COND_ATTR_TABLE: [CondSideEntry; COND_SIDE_SLOTS] =
    [const { CondSideEntry::new() }; COND_SIDE_SLOTS];
static COND_CLOCK_TABLE: [CondSideEntry; COND_SIDE_SLOTS] =
    [const { CondSideEntry::new() }; COND_SIDE_SLOTS];

fn cond_side_bind(table: &[CondSideEntry], key: usize, clock: c_int) {
    for entry in table.iter() {
        let cur = entry.key.load(Ordering::Acquire);
        if cur == key {
            entry.clock.store(clock, Ordering::Release);
            return;
        }
        if cur == 0
            && entry
                .key
                .compare_exchange(0, key, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
        {
            entry.clock.store(clock, Ordering::Release);
            return;
        }
    }
}

fn cond_side_get(table: &[CondSideEntry], key: usize) -> c_int {
    for entry in table.iter() {
        if entry.key.load(Ordering::Acquire) == key {
            return entry.clock.load(Ordering::Acquire);
        }
    }
    CLOCK_REALTIME
}

fn cond_side_unbind(table: &[CondSideEntry], key: usize) {
    for entry in table.iter() {
        let _ = entry
            .key
            .compare_exchange(key, 0, Ordering::AcqRel, Ordering::Acquire);
    }
}

#[no_mangle]
pub extern "C" fn pthread_mutex_init(mutex: *mut pthread_mutex_t, _: *const c_void) -> c_int {
    if mutex.is_null() { return EINVAL; }
    unsafe { atomic_u64_at(mutex).store(0, core::sync::atomic::Ordering::Relaxed); }
    0
}

#[no_mangle]
pub extern "C" fn pthread_mutex_lock(mutex: *mut pthread_mutex_t) -> c_int {
    if mutex.is_null() { return EINVAL; }
    let lock = unsafe { atomic_u64_at(mutex) };
    while lock.compare_exchange_weak(0, 1, core::sync::atomic::Ordering::Acquire,
                                     core::sync::atomic::Ordering::Relaxed).is_err() {
        while lock.load(core::sync::atomic::Ordering::Relaxed) != 0 {
            let _ = futex(mutex as *mut c_int, FUTEX_WAIT | FUTEX_PRIVATE_FLAG, 1,
                          core::ptr::null(), core::ptr::null_mut(), 0);
        }
    }
    0
}

#[no_mangle]
pub extern "C" fn pthread_mutex_unlock(mutex: *mut pthread_mutex_t) -> c_int {
    if mutex.is_null() { return EINVAL; }
    unsafe { atomic_u64_at(mutex).store(0, core::sync::atomic::Ordering::Release); }
    let _ = futex(mutex as *mut c_int, FUTEX_WAKE | FUTEX_PRIVATE_FLAG, 1,
                  core::ptr::null(), core::ptr::null_mut(), 0);
    0
}

#[no_mangle]
pub extern "C" fn pthread_mutex_destroy(mutex: *mut pthread_mutex_t) -> c_int {
    if mutex.is_null() { return EINVAL; }
    0
}

#[no_mangle]
pub extern "C" fn pthread_rwlock_init(lock: *mut pthread_rwlock_t, _: *const c_void) -> c_int {
    pthread_mutex_init(lock as *mut pthread_mutex_t, core::ptr::null())
}

#[no_mangle]
pub extern "C" fn pthread_rwlock_rdlock(lock: *mut pthread_rwlock_t) -> c_int {
    if lock.is_null() { return EINVAL; }
    let state = unsafe { atomic_u64_at(lock) };
    loop {
        let current = state.load(core::sync::atomic::Ordering::Acquire);
        if current & RWLOCK_WRITER != 0 {
            core::hint::spin_loop();
            continue;
        }
        if state.compare_exchange_weak(current, current + 1, core::sync::atomic::Ordering::Acquire,
                                       core::sync::atomic::Ordering::Relaxed).is_ok() { return 0; }
    }
}

#[no_mangle]
pub extern "C" fn pthread_rwlock_wrlock(lock: *mut pthread_rwlock_t) -> c_int {
    if lock.is_null() { return EINVAL; }
    let state = unsafe { atomic_u64_at(lock) };
    while state.compare_exchange_weak(0, RWLOCK_WRITER, core::sync::atomic::Ordering::Acquire,
                                      core::sync::atomic::Ordering::Relaxed).is_err() {
        core::hint::spin_loop();
    }
    0
}

#[no_mangle]
pub extern "C" fn pthread_rwlock_unlock(lock: *mut pthread_rwlock_t) -> c_int {
    if lock.is_null() { return EINVAL; }
    let state = unsafe { atomic_u64_at(lock) };
    let current = state.load(core::sync::atomic::Ordering::Relaxed);
    if current & RWLOCK_WRITER != 0 { state.store(0, core::sync::atomic::Ordering::Release); }
    else if current != 0 { state.fetch_sub(1, core::sync::atomic::Ordering::Release); }
    else { return EINVAL; }
    0
}

#[no_mangle]
pub extern "C" fn pthread_rwlock_destroy(lock: *mut pthread_rwlock_t) -> c_int {
    if lock.is_null() { return EINVAL; }
    0
}

#[no_mangle]
pub extern "C" fn pthread_cond_init(cond: *mut pthread_cond_t, attr: *const c_void) -> c_int {
    if cond.is_null() { return EINVAL; }
    unsafe { atomic_i32_at(cond as *mut c_int).store(0, Ordering::Relaxed); }
    // 记住 attr 的时钟：timedwait 的 abstime 按它解释（默认 REALTIME）。
    let clock = if attr.is_null() {
        CLOCK_REALTIME
    } else {
        cond_side_get(&COND_ATTR_TABLE, attr as usize)
    };
    cond_side_bind(&COND_CLOCK_TABLE, cond as usize, clock);
    0
}

#[no_mangle]
pub extern "C" fn pthread_cond_wait(cond: *mut pthread_cond_t, mutex: *mut pthread_mutex_t) -> c_int {
    if cond.is_null() || mutex.is_null() { return EINVAL; }
    let sequence = unsafe { atomic_i32_at(cond as *mut c_int) };
    let observed = sequence.load(Ordering::Acquire);
    let result = pthread_mutex_unlock(mutex);
    if result != 0 { return result; }
    while sequence.load(Ordering::Acquire) == observed {
        let _ = futex(cond as *mut c_int, FUTEX_WAIT | FUTEX_PRIVATE_FLAG,
                      observed, core::ptr::null(), core::ptr::null_mut(), 0);
    }
    pthread_mutex_lock(mutex)
}

#[no_mangle]
pub extern "C" fn pthread_cond_signal(cond: *mut pthread_cond_t) -> c_int {
    if cond.is_null() { return EINVAL; }
    unsafe { atomic_i32_at(cond as *mut c_int).fetch_add(1, Ordering::Release); }
    let _ = futex(cond as *mut c_int, FUTEX_WAKE | FUTEX_PRIVATE_FLAG, 1,
                  core::ptr::null(), core::ptr::null_mut(), 0);
    0
}

#[no_mangle]
pub extern "C" fn pthread_cond_broadcast(cond: *mut pthread_cond_t) -> c_int {
    if cond.is_null() { return EINVAL; }
    unsafe { atomic_i32_at(cond as *mut c_int).fetch_add(1, Ordering::Release); }
    let _ = futex(cond as *mut c_int, FUTEX_WAKE | FUTEX_PRIVATE_FLAG, c_int::MAX,
                  core::ptr::null(), core::ptr::null_mut(), 0);
    0
}

#[no_mangle]
pub extern "C" fn pthread_cond_destroy(cond: *mut pthread_cond_t) -> c_int {
    if cond.is_null() { return EINVAL; }
    cond_side_unbind(&COND_CLOCK_TABLE, cond as usize);
    0
}

// ---------------------------------------------------------------------------
// 线程生命周期
//
// 存量修复(C-29):原实现由 worker 在**自己栈上跑着**的时候就发布
// PTHREAD_FINISHED,join 方见到即 munmap 工作栈 + free 记录 —— 正在
// 执行 futex()/clear_thread_specific()/SYS_THREAD_EXIT 的线程随即
// SIGSEGV,记录还是释放后使用。C-30:detach 分支更糟,永不回收
// (每线程泄漏 64KiB 栈 + 记录)。
//
// 现契约:
//   1. worker 先做完所有**会用到工作栈**的收尾(结果写回、TLS 清槽);
//   2. 终态发布 + 退出合并成一段**无栈裸汇编**
//      (__pthread_finish):发布终态之后该线程只剩寄存器与
//      syscall,不再读写记录与工作栈 —— join 方据此才可安全回收;
//   3. join 方以"自旋让出 + 1ms 有界睡眠"轮询终态(见 pthread_join:
//      本内核 FUTEX_WAIT 的"比较→入队"非原子,唯一一次唤醒可能丢失,
//      且不支持超时,阻塞等待会永久挂起);
//   4. detached 线程的终态是 DETACHED_FINISHED,由下一次线程操作
//      (create/join/detach)统一收割 —— 退出线程绝不解映射自己脚下
//      的栈。回收权由"状态 CAS"独占,记录体常驻静态数组、永不
//      free,因此并发收割不会踩到已释放内存。
//
// 已知限制:槽位(即 pthread_t 值)会重用;对已 join 过的旧 pthread_t
// 再 join 属 POSIX UB(与 glibc 相同),这里只保证不越界、不二次释放。
// ---------------------------------------------------------------------------

const PTHREAD_STACK_SIZE: usize = 2 * 1024 * 1024; // V10：与 _SC_ARG_MAX/主栈 8 MiB 匹配
const PTHREAD_STACK_MIN: usize = 16 * 1024;
const PTHREAD_STACK_MAX: usize = 8 * 1024 * 1024;
const PTHREAD_FREE: c_int = 0;
const PTHREAD_RUNNING: c_int = 1;
const PTHREAD_FINISHED: c_int = 2;
const PTHREAD_DETACHED: c_int = 3;
const PTHREAD_DETACHED_FINISHED: c_int = 4;
const PTHREAD_RECLAIMING: c_int = 5;

use core::sync::atomic::{AtomicI32, AtomicUsize};

/// 线程槽位数(同时是进程内并发 pthread 上限)。
const PTHREAD_SLOTS: usize = 128;

/// 线程记录。全部字段用原子量:槽位可被下一个 create 复用,而收割方
/// 可能还在读(记录本身常驻 .bss,永不解映射,故无 UAF)。
struct PthreadSlot {
    state: AtomicI32,
    result: AtomicUsize,
    start: AtomicUsize,
    arg: AtomicUsize,
    stack: AtomicUsize,
    map_len: AtomicUsize,
}

impl PthreadSlot {
    const fn new() -> Self {
        PthreadSlot {
            state: AtomicI32::new(PTHREAD_FREE),
            result: AtomicUsize::new(0),
            start: AtomicUsize::new(0),
            arg: AtomicUsize::new(0),
            stack: AtomicUsize::new(0),
            map_len: AtomicUsize::new(0),
        }
    }
}

static PTHREAD_TABLE: [PthreadSlot; PTHREAD_SLOTS] =
    [const { PthreadSlot::new() }; PTHREAD_SLOTS];

/// join 等待判据(worker 发布终态后递增并 FUTEX_WAKE)。join 侧实际以
/// 轮询为主(见 pthread_join 的说明:本内核 FUTEX_WAIT 存在丢唤醒窗口
/// 且不支持超时),此字保留为"退出通知"协议的一部分,供后续内核
/// futex 实现修正后直接改为阻塞等待。
static PTHREAD_EXIT_SEQ: AtomicI32 = AtomicI32::new(0);

/// 无栈收尾:发布终态 → (通知)唤醒 join 方 → SYS_THREAD_EXIT。
///
/// 参数:rdi = &slot.state,rsi = &PTHREAD_EXIT_SEQ。
/// 写完 [rdi] 之后不再访问 slot/工作栈(只有寄存器、一次静态字上的
/// FUTEX_WAKE 和 SYS_THREAD_EXIT),这是 join 方能立即 munmap 的
/// 唯一依据。join 侧不依赖该唤醒(见其轮询说明)。
#[unsafe(no_mangle)]
#[unsafe(naked)]
unsafe extern "C" fn __pthread_finish(_state: *mut c_int, _seq: *mut c_int) -> ! {
    core::arch::naked_asm!(
        // eax = DETACHED_FINISHED;若原状态不是 DETACHED 则取 FINISHED。
        "mov eax, 4",
        "mov ecx, 2",
        "cmp dword ptr [rdi], 3",
        "cmovne eax, ecx",
        "mov dword ptr [rdi], eax",
        // 静态序号递增(唤醒判据,防丢失唤醒)
        "lock inc dword ptr [rsi]",
        // futex(seq, FUTEX_WAKE|FUTEX_PRIVATE, INT_MAX, NULL, NULL, 0)
        "mov rax, {futex_nr}",
        "mov rdi, rsi",
        "mov esi, {wake}",
        "mov edx, 0x7fffffff",
        "xor r10d, r10d",
        "xor r8d, r8d",
        "xor r9d, r9d",
        "syscall",
        // SYS_THREAD_EXIT(0):不返回
        "mov rax, {exit_nr}",
        "xor edi, edi",
        "syscall",
        "2:",
        "pause",
        "jmp 2b",
        futex_nr = const crate::abi::SYS_FUTEX as u64,
        exit_nr = const crate::abi::SYS_THREAD_EXIT as u64,
        wake = const (FUTEX_WAKE | FUTEX_PRIVATE_FLAG) as u32,
    );
}

#[unsafe(no_mangle)]
extern "C" fn __pthread_start_inner(slot: *const PthreadSlot) -> ! {
    if slot.is_null() {
        // 无记录即无法登记/回收:直接退出线程,不执行用户函数。
        unsafe { syscall1(SYS_thread_exit, 0) };
        loop { core::hint::spin_loop(); }
    }
    let slot = unsafe { &*slot };
    // 自 handle:pthread_self() 必须与 pthread_create 交给调用方的
    // pthread_t 是同一命名空间(同一个槽位地址)。这里由线程自己写,
    // 父线程无需抢跑。
    if let Some(row) = tls_current_row() {
        row[TLS_SELF].store(slot as *const _ as usize, Ordering::Release);
    }
    let start: extern "C" fn(*mut c_void) -> *mut c_void =
        unsafe { core::mem::transmute(slot.start.load(Ordering::Acquire)) };
    let arg = slot.arg.load(Ordering::Acquire) as *mut c_void;
    let result = start(arg);
    // 用户态收尾:结果写回 + TLS 清槽(都可能用工作栈,必须在终态
    // 发布之前完成)。
    slot.result.store(result as usize, Ordering::Release);
    clear_thread_specific();
    unsafe {
        __pthread_finish(
            core::ptr::addr_of!(slot.state) as *mut c_int,
            core::ptr::addr_of!(PTHREAD_EXIT_SEQ) as *mut c_int,
        )
    }
}

#[inline]
fn pthread_slot_from_handle(thread: pthread_t) -> Option<&'static PthreadSlot> {
    // pthread_t 是 c_ulong;地址运算统一按 usize(同一 64 位宽)。
    let thread = thread as usize;
    let base = core::ptr::addr_of!(PTHREAD_TABLE) as usize;
    let stride = core::mem::size_of::<PthreadSlot>();
    let end = base + core::mem::size_of::<[PthreadSlot; PTHREAD_SLOTS]>();
    if thread < base || thread >= end || stride == 0 {
        return None;
    }
    let off = thread - base;
    if off % stride != 0 {
        return None;
    }
    let slot = &PTHREAD_TABLE[off / stride];
    match slot.state.load(Ordering::Acquire) {
        PTHREAD_FREE | PTHREAD_RECLAIMING => None,
        _ => Some(slot),
    }
}

fn pthread_alloc_slot() -> Option<&'static PthreadSlot> {
    for slot in PTHREAD_TABLE.iter() {
        if slot
            .state
            .compare_exchange(
                PTHREAD_FREE,
                PTHREAD_RUNNING,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok()
        {
            return Some(slot);
        }
    }
    None
}

/// 抢回收权。`expect` 为终态;抢到后调用方独占该记录(可以解映射栈)。
fn pthread_take(slot: &'static PthreadSlot, expect: c_int) -> bool {
    slot.state
        .compare_exchange(
            expect,
            PTHREAD_RECLAIMING,
            Ordering::AcqRel,
            Ordering::Acquire,
        )
        .is_ok()
}

/// 归还槽位:先解映射工作栈(含 guard 页),再放回空闲态,供下一次
/// pthread_create 复用。
fn pthread_release(slot: &'static PthreadSlot) {
    let stack = slot.stack.load(Ordering::Acquire) as *mut c_void;
    let len = slot.map_len.load(Ordering::Acquire);
    if !stack.is_null() && len != 0 {
        let _ = munmap(stack, len);
    }
    slot.stack.store(0, Ordering::Release);
    slot.map_len.store(0, Ordering::Release);
    slot.result.store(0, Ordering::Release);
    slot.start.store(0, Ordering::Release);
    slot.arg.store(0, Ordering::Release);
    slot.state.store(PTHREAD_FREE, Ordering::Release);
}

/// 收割已经退出的 detached 线程(终态 DETACHED_FINISHED)。由 create/
/// join/detach 顺带调用:无人再 create 的进程不会无限增长(线程数受
/// PTHREAD_SLOTS 约束),下一次线程操作即回收。
fn pthread_reap_detached() {
    for slot in PTHREAD_TABLE.iter() {
        if slot.state.load(Ordering::Acquire) == PTHREAD_DETACHED_FINISHED
            && pthread_take(slot, PTHREAD_DETACHED_FINISHED)
        {
            pthread_release(slot);
        }
    }
}

// -- pthread_attr_t:不透明 c_void 的旁路属性表 -------------------------------
// libc 把 pthread_attr_t 声明为 c_void(零尺寸),std 用 COpaque 分配,写
// 进调用方对象会踩栈。故按属性对象的**地址**登记栈大小,attr 本身仍
// 只当身份令牌(token)。表满则 create 回退默认栈,不报错。
const PTHREAD_ATTR_SLOTS: usize = 32;

struct PthreadAttrEntry {
    key: AtomicUsize,
    stack_size: AtomicUsize,
}

impl PthreadAttrEntry {
    const fn new() -> Self {
        PthreadAttrEntry { key: AtomicUsize::new(0), stack_size: AtomicUsize::new(0) }
    }
}

static PTHREAD_ATTR_TABLE: [PthreadAttrEntry; PTHREAD_ATTR_SLOTS] =
    [const { PthreadAttrEntry::new() }; PTHREAD_ATTR_SLOTS];

fn pthread_attr_bind(attr: *mut c_void, stack_size: usize) -> c_int {
    if attr.is_null() {
        return EINVAL;
    }
    let key = attr as usize;
    for entry in PTHREAD_ATTR_TABLE.iter() {
        let current = entry.key.load(Ordering::Acquire);
        if current == key {
            entry.stack_size.store(stack_size, Ordering::Release);
            return 0;
        }
        if current == 0
            && entry
                .key
                .compare_exchange(0, key, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
        {
            entry.stack_size.store(stack_size, Ordering::Release);
            return 0;
        }
    }
    0 // 表满:静默回退默认栈
}

fn pthread_attr_unbind(attr: *mut c_void) {
    if attr.is_null() {
        return;
    }
    let key = attr as usize;
    for entry in PTHREAD_ATTR_TABLE.iter() {
        let current = entry.key.load(Ordering::Acquire);
        if current == key
            && entry
                .key
                .compare_exchange(key, 0, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
        {
            entry.stack_size.store(0, Ordering::Release);
            return;
        }
    }
}

fn pthread_attr_stack_size(attr: *const c_void) -> usize {
    if attr.is_null() {
        return PTHREAD_STACK_SIZE;
    }
    let key = attr as usize;
    for entry in PTHREAD_ATTR_TABLE.iter() {
        if entry.key.load(Ordering::Acquire) == key {
            let size = entry.stack_size.load(Ordering::Acquire);
            if size >= PTHREAD_STACK_MIN && size <= PTHREAD_STACK_MAX {
                // mmap 长度与栈顶都按页对齐(非对齐长度会让 munmap/
                // 栈顶计算依赖内核的取整行为)。
                return (size + PAGE_SIZE - 1) & !(PAGE_SIZE - 1);
            }
            break;
        }
    }
    PTHREAD_STACK_SIZE
}

#[no_mangle]
pub extern "C" fn pthread_create(thread: *mut pthread_t, attr: *const c_void,
                      start: extern "C" fn(*mut c_void) -> *mut c_void,
                      arg: *mut c_void) -> c_int {
    if thread.is_null() {
        return EINVAL;
    }
    pthread_reap_detached();
    let Some(slot) = pthread_alloc_slot() else { return EAGAIN };
    let mut size = pthread_attr_stack_size(attr);
    // RLIMIT_STACK：线程栈不超过当前软上限（POSIX 语义；超限按上限收敛）。
    {
        let mut lim: rlimit = rlimit { rlim_cur: 0, rlim_max: 0 };
        let r = unsafe { syscall2(SYS_getrlimit, RLIMIT_STACK as u64, &mut lim as *mut _ as u64) };
        if r == 0 && lim.rlim_cur != u64::MAX && lim.rlim_cur >= 4096 && (size as u64) > lim.rlim_cur {
            size = lim.rlim_cur as usize;
        }
    }
    // 末尾多映射一页做 guard。
    //
    // 注意:当前内核 sys_mprotect 拒绝 prot==0(sys_mm.rs: "prot == 0 →
    // EINVAL"),所以 PROT_NONE 护栏**尚未生效**——这里保留调用,等内核
    // 支持 PROT_NONE 后无需再改用户态(报告已列为依赖项)。在此之前
    // 这多出的一页是无害的普通可读写页,栈仍是 size 字节。
    let map_len = size + PAGE_SIZE;
    let stack = mmap(core::ptr::null_mut(), map_len,
        PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if stack as usize == MAP_FAILED as usize {
        slot.state.store(PTHREAD_FREE, Ordering::Release);
        return EAGAIN;
    }
    let _ = mprotect(stack, PAGE_SIZE, PROT_NONE);
    slot.start.store(start as usize, Ordering::Relaxed);
    slot.arg.store(arg as usize, Ordering::Relaxed);
    slot.result.store(0, Ordering::Relaxed);
    slot.stack.store(stack as usize, Ordering::Relaxed);
    slot.map_len.store(map_len, Ordering::Release);
    let slot_addr = slot as *const PthreadSlot as usize;
    let stack_top = stack as usize + map_len;
    unsafe {
        let child_stack = (stack_top - core::mem::size_of::<usize>()) as *mut usize;
        *child_stack = slot_addr;
        let tid = syscall3(SYS_clone, __pthread_start as usize as u64, child_stack as u64, 0);
        if tid < 0 {
            let _ = munmap(stack, map_len);
            slot.stack.store(0, Ordering::Release);
            slot.map_len.store(0, Ordering::Release);
            slot.start.store(0, Ordering::Release);
            slot.arg.store(0, Ordering::Release);
            slot.state.store(PTHREAD_FREE, Ordering::Release);
            // POSIX:pthread_create 返回正的错误号(不是 -1+errno)。
            return (-tid) as c_int;
        }
        // 子线程槽位的旧 key 值由**退出线程自己**在退出前清掉
        // (clear_thread_specific)。此前父线程在 clone 之后清,既与
        // 子线程的首次 setspecific 抢跑,也按 tid%128 别名踩到别的
        // 线程(含主线程)的行。
        *thread = slot_addr as pthread_t;
    }
    0
}

#[no_mangle]
pub extern "C" fn pthread_join(thread: pthread_t, result: *mut *mut c_void) -> c_int {
    let Some(slot) = pthread_slot_from_handle(thread) else { return EINVAL };
    // 等待终态。**不用阻塞式 futex**:本内核 sys_futex 的 FUTEX_WAIT 是
    // "先比较值、再取进程表锁入队",两步之间有一个窗口——若 worker 的
    // 唯一一次 FUTEX_WAKE 正好落在窗口里,唤醒就丢了(该内核也不支持
    // WAIT 超时),join 会永久挂起。故:短自旋 + sched_yield,之后按 1ms
    // 有界睡眠轮询;最坏代价是长任务的 join 多 ≤1ms 延迟,但不会挂。
    let mut spins = 0u32;
    loop {
        let state = slot.state.load(Ordering::Acquire);
        if state == PTHREAD_FINISHED {
            break;
        }
        if state == PTHREAD_DETACHED
            || state == PTHREAD_DETACHED_FINISHED
            || state == PTHREAD_FREE
            || state == PTHREAD_RECLAIMING
        {
            return EINVAL;
        }
        if spins < 128 {
            spins += 1;
            let _ = sched_yield();
        } else {
            let tick = timespec { tv_sec: 0, tv_nsec: 1_000_000 };
            let _ = nanosleep(&tick, core::ptr::null_mut());
        }
    }
    // 独占回收:抢不到说明并发 detach 已接管(并发 join+detach 是 UB)。
    if !pthread_take(slot, PTHREAD_FINISHED) {
        return EINVAL;
    }
    if !result.is_null() {
        unsafe { *result = slot.result.load(Ordering::Acquire) as *mut c_void; }
    }
    pthread_release(slot);
    0
}

#[no_mangle]
pub extern "C" fn pthread_detach(thread: pthread_t) -> c_int {
    let Some(slot) = pthread_slot_from_handle(thread) else { return EINVAL };
    match slot.state.compare_exchange(
        PTHREAD_RUNNING,
        PTHREAD_DETACHED,
        Ordering::AcqRel,
        Ordering::Acquire,
    ) {
        Ok(_) => 0,
        Err(PTHREAD_FINISHED) => {
            // 已退出且无人 join:此刻工作栈确定不再使用,直接收割。
            // (worker 也能看到 DETACHED 并写 DETACHED_FINISHED,两条
            // 路径靠状态 CAS 互斥,栈只解映射一次。)
            let _ = slot.state.compare_exchange(
                PTHREAD_FINISHED,
                PTHREAD_DETACHED_FINISHED,
                Ordering::AcqRel,
                Ordering::Acquire,
            );
            if pthread_take(slot, PTHREAD_DETACHED_FINISHED) {
                pthread_release(slot);
            }
            0
        }
        Err(_) => EINVAL,
    }
}

// -- 线程私有数据(TLS key)-------------------------------------------------
// 行按内核真实线程槽位(tid = slot)直接索引,分块按需分配:此前是
// tid % 128 的固定表,进程线程槽位 >= 128 时新线程与**主线程**共用
// 一行,spawn 时清零直接踩掉主线程的 std CURRENT。
const TLS_KEY_LIMIT: usize = 32;
/// 行内末格存"自 handle"(见 pthread_self),键值只占前 TLS_KEY_LIMIT 格。
const TLS_SELF: usize = TLS_KEY_LIMIT;
const TLS_ROW_LEN: usize = TLS_KEY_LIMIT + 1;
const TLS_ROWS_PER_CHUNK: usize = 32;
/// 32 * 64 = 2048 个线程槽位(TLS 行 2KiB/块,按需映射)。
const TLS_CHUNKS: usize = 64;

type TlsRow = [AtomicUsize; TLS_ROW_LEN];
type TlsChunk = [TlsRow; TLS_ROWS_PER_CHUNK];

static TLS_NEXT_KEY: AtomicUsize = AtomicUsize::new(0);
static TLS_CHUNK_TABLE: [AtomicUsize; TLS_CHUNKS] =
    [const { AtomicUsize::new(0) }; TLS_CHUNKS];

fn tls_chunk(index: usize) -> Option<&'static TlsChunk> {
    if index >= TLS_CHUNKS {
        return None;
    }
    let published = TLS_CHUNK_TABLE[index].load(Ordering::Acquire);
    if published != 0 {
        return Some(unsafe { &*(published as *const TlsChunk) });
    }
    let fresh = malloc(core::mem::size_of::<TlsChunk>()) as *mut TlsChunk;
    if fresh.is_null() {
        return None;
    }
    unsafe { core::ptr::write_bytes(fresh as *mut u8, 0, core::mem::size_of::<TlsChunk>()) };
    match TLS_CHUNK_TABLE[index].compare_exchange(
        0,
        fresh as usize,
        Ordering::AcqRel,
        Ordering::Acquire,
    ) {
        Ok(_) => Some(unsafe { &*fresh }),
        Err(winner) => {
            free(fresh as *mut u8);
            Some(unsafe { &*(winner as *const TlsChunk) })
        }
    }
}

fn tls_row_for(tid: usize) -> Option<&'static TlsRow> {
    let chunk = tls_chunk(tid / TLS_ROWS_PER_CHUNK)?;
    Some(&chunk[tid % TLS_ROWS_PER_CHUNK])
}

fn tls_current_row() -> Option<&'static TlsRow> {
    tls_row_for(gettid() as usize)
}

fn clear_thread_specific() {
    if let Some(row) = tls_current_row() {
        // 只清键值,保留 TLS_SELF(自 handle,pthread_self 用)。
        for value in row[..TLS_KEY_LIMIT].iter() {
            value.store(0, Ordering::Release);
        }
    }
}

#[no_mangle]
pub extern "C" fn pthread_key_create(
    key: *mut pthread_key_t,
    _: core::option::Option<extern "C" fn(*mut c_void)>,
) -> c_int {
    if key.is_null() { return EINVAL; }
    let slot = TLS_NEXT_KEY.fetch_add(1, Ordering::Relaxed);
    if slot >= TLS_KEY_LIMIT { return EAGAIN; }
    unsafe { *key = (slot + 1) as pthread_key_t; }
    0
}

#[no_mangle]
pub extern "C" fn pthread_getspecific(key: pthread_key_t) -> *mut c_void {
    let slot = key as usize;
    if slot == 0 || slot > TLS_KEY_LIMIT { return core::ptr::null_mut(); }
    match tls_current_row() {
        Some(row) => row[slot - 1].load(Ordering::Acquire) as *mut c_void,
        None => core::ptr::null_mut(),
    }
}

#[no_mangle]
pub extern "C" fn pthread_setspecific(key: pthread_key_t, value: *mut c_void) -> c_int {
    let slot = key as usize;
    if slot == 0 || slot > TLS_KEY_LIMIT { return EINVAL; }
    match tls_current_row() {
        Some(row) => {
            row[slot - 1].store(value as usize, Ordering::Release);
            0
        }
        None => ENOMEM,
    }
}

#[no_mangle]
pub extern "C" fn pthread_equal(a: pthread_t, b: pthread_t) -> c_int {
    // pthread_t 在本实现里是"线程槽位地址"(主线程为 tid+1 哨兵),
    // 同一命名空间,故相等即同一线程。
    (a == b) as c_int
}

#[no_mangle]
pub extern "C" fn pthread_once(once: *mut pthread_once_t, init: extern "C" fn()) -> c_int {
    if once.is_null() { return EINVAL; }
    let state = unsafe { atomic_u64_at(once) };
    loop {
        match state.compare_exchange(0, 1, Ordering::Acquire,
                                     Ordering::Acquire) {
            Ok(_) => {
                init();
                state.store(2, Ordering::Release);
                return 0;
            }
            Err(2) => return 0,
            Err(_) => core::hint::spin_loop(),
        }
    }
}

#[no_mangle]
#[no_mangle]
pub extern "C" fn clock_nanosleep(
    clockid: clockid_t,
    flags: c_int,
    req: *const timespec,
    rem: *mut timespec,
) -> c_int {
    if req.is_null() {
        // POSIX clock_nanosleep 的错误码是**返回值本身**（不设置 errno）。
        return EINVAL;
    }
    // 存量缺陷修复：此前本函数**忽略 clockid 与 flags** 直接转给 nanosleep，
    // 于是 clock_nanosleep(CLOCK_MONOTONIC, TIMER_ABSTIME, t) 把"绝对时刻"
    // 当成"相对时长"睡（t 是从开机算起的秒数 → 实际睡几十秒到几小时）。
    // 这是帧节奏/周期任务的标准写法，必须真实现。
    const TIMER_ABSTIME: c_int = 1;
    let absolute = flags & TIMER_ABSTIME != 0;
    let t = unsafe { *req };
    if t.tv_sec < 0 || t.tv_nsec < 0 || t.tv_nsec >= 1_000_000_000 {
        return EINVAL;
    }
    // 内核只支持 CLOCK_MONOTONIC；REALTIME 的绝对时刻在这里换算。
    let (target, out_flags) = if absolute && clockid == CLOCK_REALTIME {
        let mut now_rt: timespec = unsafe { core::mem::zeroed() };
        let mut now_mono: timespec = unsafe { core::mem::zeroed() };
        unsafe {
            clock_gettime(CLOCK_REALTIME, &mut now_rt);
            clock_gettime(CLOCK_MONOTONIC, &mut now_mono);
        }
        let rt_ns = now_rt.tv_sec as i128 * 1_000_000_000 + now_rt.tv_nsec as i128;
        let mono_ns = now_mono.tv_sec as i128 * 1_000_000_000 + now_mono.tv_nsec as i128;
        let dl_ns = t.tv_sec as i128 * 1_000_000_000 + t.tv_nsec as i128;
        let mut mono_target = mono_ns + (dl_ns - rt_ns);
        if mono_target < 0 {
            mono_target = 0;
        }
        (
            timespec {
                tv_sec: (mono_target / 1_000_000_000) as i64,
                tv_nsec: (mono_target % 1_000_000_000) as i64,
            },
            TIMER_ABSTIME as u32,
        )
    } else {
        (t, (flags as u32) & TIMER_ABSTIME as u32)
    };
    let ret = unsafe {
        syscall4(
            SYS_clock_nanosleep,
            CLOCK_MONOTONIC as u64,
            out_flags as u64,
            &target as *const timespec as u64,
            rem as u64,
        )
    } as i64;
    // POSIX: clock_nanosleep 直接返回错误号（EINTR/EINVAL/...），不设 errno，
    // 也不返回 -1。Rust std 的 sleep 循环依赖 `EINTR == 4` 这个正值。
    if kernel_is_error(ret) {
        (-ret) as c_int
    } else {
        ret as c_int
    }
}

#[no_mangle]
pub extern "C" fn pthread_spin_init(lock: *mut pthread_spinlock_t, _: c_int) -> c_int {
    if lock.is_null() { return EINVAL; }
    unsafe { (&*(lock as *const core::sync::atomic::AtomicI32)).store(0, core::sync::atomic::Ordering::Relaxed); }
    0
}
#[no_mangle]
pub extern "C" fn pthread_spin_lock(lock: *mut pthread_spinlock_t) -> c_int {
    if lock.is_null() { return EINVAL; }
    let state = unsafe { &*(lock as *const core::sync::atomic::AtomicI32) };
    while state.compare_exchange_weak(0, 1, core::sync::atomic::Ordering::Acquire,
                                      core::sync::atomic::Ordering::Relaxed).is_err() { core::hint::spin_loop(); }
    0
}
#[no_mangle]
pub extern "C" fn pthread_spin_trylock(lock: *mut pthread_spinlock_t) -> c_int {
    if lock.is_null() { return EINVAL; }
    let state = unsafe { &*(lock as *const core::sync::atomic::AtomicI32) };
    if state.compare_exchange(0, 1, core::sync::atomic::Ordering::Acquire,
                              core::sync::atomic::Ordering::Relaxed).is_ok() { 0 } else { EBUSY }
}
#[no_mangle]
pub extern "C" fn pthread_spin_unlock(lock: *mut pthread_spinlock_t) -> c_int {
    if lock.is_null() { return EINVAL; }
    unsafe { (&*(lock as *const core::sync::atomic::AtomicI32)).store(0, core::sync::atomic::Ordering::Release); }
    0
}
#[no_mangle]
pub extern "C" fn pthread_spin_destroy(lock: *mut pthread_spinlock_t) -> c_int { if lock.is_null() { EINVAL } else { 0 } }

// ---------------------------------------------------------------------------
// Semaphores
// ---------------------------------------------------------------------------

#[no_mangle]
pub extern "C" fn sem_init(sem: *mut sem_t, pshared: c_int, value: c_uint) -> c_int {
    if sem.is_null() { return posix_error(EINVAL); }
    // An unnamed process-private POSIX semaphore maps directly to a kernel
    // Signal capability, so sem_wait blocks instead of burning a CPU.
    // Process-shared storage needs a shared-memory lifetime protocol and is
    // truthfully reported as unavailable rather than silently being private.
    if pshared != 0 { return posix_error(ENOSYS); }
    let ret = unsafe { syscall1(SYS_signal_create, value as u64) };
    if ret < 0 { return posix_error((-ret) as c_int); }
    unsafe { *sem = ret as sem_t; }
    0
}
#[no_mangle]
pub extern "C" fn sem_wait(sem: *mut sem_t) -> c_int {
    if sem.is_null() { return posix_error(EINVAL); }
    let ret = unsafe { syscall1(SYS_signal_wait, *sem as u64) };
    if ret < 0 { posix_error((-ret) as c_int) } else { 0 }
}
#[no_mangle]
pub extern "C" fn sem_trywait(sem: *mut sem_t) -> c_int {
    if sem.is_null() { return posix_error(EINVAL); }
    let ret = unsafe { syscall1(SYS_signal_trywait, *sem as u64) };
    if ret < 0 { posix_error((-ret) as c_int) } else { 0 }
}

/// `sem_timedwait`：一次阻塞到绝对截止（REALTIME），到点 `ETIMEDOUT`。
#[no_mangle]
pub extern "C" fn sem_timedwait(sem: *mut sem_t, abstime: *const timespec) -> c_int {
    if sem.is_null() || abstime.is_null() { return posix_error(EINVAL); }
    // 实时钟绝对值 → 单调绝对纳秒（内核定时器堆/截止点统一用单调 ns）。
    let deadline = unsafe { *abstime };
    let mut now_rt = timespec { tv_sec: 0, tv_nsec: 0 };
    let mut now_mono = timespec { tv_sec: 0, tv_nsec: 0 };
    unsafe {
        clock_gettime(CLOCK_REALTIME, &mut now_rt);
        clock_gettime(CLOCK_MONOTONIC, &mut now_mono);
    }
    let rt_ns = now_rt.tv_sec as i128 * 1_000_000_000 + now_rt.tv_nsec as i128;
    let mono_ns = now_mono.tv_sec as i128 * 1_000_000_000 + now_mono.tv_nsec as i128;
    let dl_ns = deadline.tv_sec as i128 * 1_000_000_000 + deadline.tv_nsec as i128;
    let target = mono_ns + (dl_ns - rt_ns);
    let target = if target < 0 { 0 } else { target as u64 };
    let ret = unsafe { syscall2(SYS_signal_wait_to, *sem as u64, target) };
    if ret < 0 { posix_error((-ret) as c_int) } else { 0 }
}

/// `sem_getvalue`：当前计数（POSIX 允许返回 0 表示"有等待者"）。
#[no_mangle]
pub extern "C" fn sem_getvalue(sem: *mut sem_t, sval: *mut c_int) -> c_int {
    if sem.is_null() || sval.is_null() { return posix_error(EINVAL); }
    let ret = unsafe { syscall1(SYS_signal_value, *sem as u64) };
    if ret < 0 { return posix_error((-ret) as c_int); }
    unsafe { *sval = ret as c_int };
    0
}

/// `sem_open`：POSIX 命名信号量，返回 `sem_t*`（本 ABI 为 8 字节，存 cap 号）。
/// 注意：C 侧是变参函数；这里按固定四参实现（x86-64 SysV 下寄存器布局一致），
/// 非创建路径忽略 `value`。
#[no_mangle]
pub extern "C" fn sem_open(
    name: *const c_char,
    oflag: c_int,
    mode: mode_t,
    value: c_uint,
) -> *mut sem_t {
    if name.is_null() {
        posix_error(EINVAL);
        return core::ptr::null_mut();
    }
    let ret = unsafe {
        syscall4(
            SYS_sem_open,
            name as u64,
            oflag as u64,
            mode as u64,
            value as u64,
        )
    };
    if ret < 0 {
        posix_error((-ret) as c_int);
        return core::ptr::null_mut();
    }
    let slot = unsafe { malloc(size_of::<sem_t>()) } as *mut sem_t;
    if slot.is_null() {
        unsafe { syscall1(SYS_cap_close, ret as u64) };
        posix_error(ENOMEM);
        return core::ptr::null_mut();
    }
    unsafe { *slot = ret as sem_t };
    slot
}

/// `sem_close`：关闭命名信号量句柄（名字仍在，直到 sem_unlink）。
#[no_mangle]
pub extern "C" fn sem_close(sem: *mut sem_t) -> c_int {
    if sem.is_null() { return posix_error(EINVAL); }
    let id = unsafe { *sem };
    let ret = unsafe { syscall1(SYS_cap_close, id as u64) };
    unsafe { free(sem as *mut u8) };
    if ret < 0 { posix_error((-ret) as c_int) } else { 0 }
}

#[no_mangle]
pub extern "C" fn sem_unlink(name: *const c_char) -> c_int {
    if name.is_null() { return posix_error(EINVAL); }
    errno_wrap(unsafe { syscall1(SYS_sem_unlink, name as u64) }) as c_int
}

// ---------------------------------------------------------------------------
// POSIX AIO：内核 AIO 队列 + 完成端口 + sigevent 投递
//
// 提交走 SYS_AIO_SUBMIT（内核 worker 用 pread/pwrite 执行），完成经每进程
// 一条 pipe 的 PortRecv 以 24 字节 CQE 返回，由 aio_decode 映射回 aiocb，
// 广播条件变量并投递 sigevent。aio_dispatch 后台线程负责驱动队列和收 CQE，
// 因此没有线程池、也没有每请求一个线程。
// ---------------------------------------------------------------------------

static mut AIO_MUTEX: pthread_mutex_t = 0;
static mut AIO_COND: pthread_cond_t = 0;

fn aio_mtx() -> *mut pthread_mutex_t {
    unsafe { core::ptr::addr_of_mut!(AIO_MUTEX) }
}
fn aio_cnd() -> *mut pthread_cond_t {
    unsafe { core::ptr::addr_of_mut!(AIO_COND) }
}

fn aio_init_sync() {
    static INIT: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
    if INIT.swap(1, core::sync::atomic::Ordering::AcqRel) == 0 {
        unsafe {
            pthread_mutex_init(aio_mtx(), core::ptr::null());
            pthread_cond_init(aio_cnd(), core::ptr::null());
        }
    }
}

/// 同时在途的 AIO 请求上限（每进程）。与内核 AIO 队列上限无关：这里限制
/// 的是 aiocb 槽位，取回（aio_return / 完成解码）即释放。
const AIO_MAX_PENDING: usize = 64;

#[derive(Clone, Copy)]
struct AioSlot {
    id: u64,
    cb: *mut aiocb,
}

static mut AIO_SLOTS: [AioSlot; AIO_MAX_PENDING] = [AioSlot {
    id: 0,
    cb: core::ptr::null_mut(),
}; AIO_MAX_PENDING];
static AIO_PORT_R: core::sync::atomic::AtomicI32 = core::sync::atomic::AtomicI32::new(-1);
static AIO_PORT_W: core::sync::atomic::AtomicI32 = core::sync::atomic::AtomicI32::new(-1);
static AIO_READY: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

/// 内核 AIO 完成端口（每进程一条 pipe；read 端是 PortRecv）。
fn aio_init() -> bool {
    aio_init_sync();
    if AIO_READY.load(core::sync::atomic::Ordering::Acquire) != 0 {
        return AIO_PORT_R.load(core::sync::atomic::Ordering::Relaxed) >= 0;
    }
    if AIO_READY.swap(1, core::sync::atomic::Ordering::AcqRel) != 0 {
        return AIO_PORT_R.load(core::sync::atomic::Ordering::Relaxed) >= 0;
    }
    let mut fds = [-1i32; 2];
    let r = unsafe { syscall1(SYS_pipe, fds.as_mut_ptr() as u64) };
    if r < 0 || fds[0] < 0 || fds[1] < 0 {
        // 失败不缓存：下次调用还可以重试。
        AIO_READY.store(0, core::sync::atomic::Ordering::Release);
        return false;
    }
    AIO_PORT_R.store(fds[0], core::sync::atomic::Ordering::Release);
    AIO_PORT_W.store(fds[1], core::sync::atomic::Ordering::Release);
    // 后台完成分发线程：驱动内核队列并投递 sigevent。创建失败也不影响
    // 正确性，aio_error/aio_return/aio_suspend 自己会 drain。
    let mut th: pthread_t = 0;
    if unsafe {
        pthread_create(
            &mut th,
            core::ptr::null(),
            aio_dispatch,
            core::ptr::null_mut(),
        )
    } == 0
    {
        unsafe { pthread_detach(th) };
    }
    true
}

extern "C" fn aio_dispatch(_: *mut c_void) -> *mut c_void {
    loop {
        aio_drain();
        let fd = AIO_PORT_R.load(core::sync::atomic::Ordering::Relaxed);
        if fd >= 0 {
            let mut pfd = pollfd { fd, events: POLLIN, revents: 0 };
            unsafe { poll(&mut pfd, 1, 50) };
        } else {
            let ts = timespec { tv_sec: 0, tv_nsec: 50_000_000 };
            let _ = unsafe { syscall1(SYS_nanosleep, &ts as *const timespec as u64) };
        }
    }
}

/// 发布完成结果并释放槽位。槽位只在解码时释放，保证 id→aiocb 映射存活到
/// 结果写入之后。
fn aio_decode(id: u64, result: i64) {
    let cb = unsafe {
        pthread_mutex_lock(aio_mtx());
        let slots = &mut *core::ptr::addr_of_mut!(AIO_SLOTS);
        let mut found = core::ptr::null_mut();
        for slot in slots.iter_mut() {
            if slot.id == id && !slot.cb.is_null() {
                found = slot.cb;
                (*found).__result = result as ssize_t;
                (*found).__error = if result < 0 { (-result) as c_int } else { 0 };
                (*found).__state = 1;
                *slot = AioSlot { id: 0, cb: core::ptr::null_mut() };
                break;
            }
        }
        if !found.is_null() {
            pthread_cond_broadcast(aio_cnd());
        }
        pthread_mutex_unlock(aio_mtx());
        found
    };
    if cb.is_null() {
        return;
    }
    let ev = unsafe { (*cb).aio_sigevent };
    if ev.sigev_notify == SIGEV_SIGNAL {
        let value = unsafe { ev.sigev_value.sival_ptr as u64 };
        sigevent_post(ev.sigev_signo, value, SI_ASYNCIO);
    } else if ev.sigev_notify == SIGEV_THREAD {
        let f = unsafe { ev._sigev_un[0] as usize };
        if f != 0 {
            let func: extern "C" fn(sigval) = unsafe { core::mem::transmute(f) };
            func(ev.sigev_value);
        }
    }
}

/// 驱动内核队列并收取所有已完成 CQE。
fn aio_drain() {
    if !aio_init() {
        return;
    }
    let _ = unsafe { syscall1(SYS_aio_poll, 32) };
    let fd = AIO_PORT_R.load(core::sync::atomic::Ordering::Relaxed);
    if fd < 0 {
        return;
    }
    loop {
        let mut pfd = pollfd { fd, events: POLLIN, revents: 0 };
        let r = unsafe { poll(&mut pfd, 1, 0) };
        if r <= 0 || pfd.revents & POLLIN == 0 {
            break;
        }
        let mut raw = [0u8; 24];
        let n = unsafe { syscall3(SYS_read, fd as u64, raw.as_mut_ptr() as u64, 24) };
        if n != 24 {
            break;
        }
        let id = u64::from_le_bytes(raw[0..8].try_into().unwrap());
        let result = i64::from_le_bytes(raw[8..16].try_into().unwrap());
        aio_decode(id, result);
    }
}

fn aio_submit(cb: *mut aiocb, opcode: c_int) -> c_int {
    if cb.is_null() || !aio_init() {
        return posix_error(EINVAL);
    }
    let port = AIO_PORT_R.load(core::sync::atomic::Ordering::Relaxed);
    unsafe {
        (*cb).aio_lio_opcode = opcode;
        (*cb).__state = 0;
        (*cb).__error = 0;
        (*cb).__result = -1;
    }
    let op = if opcode == LIO_WRITE { 1u64 } else { 0u64 };
    // 占槽 → 提交 → 回填 id 必须原子：否则完成 CQE 可能在占槽与回填之间
    // 被分发线程取走，id 无主，aiocb 永远停在 EINPROGRESS。
    unsafe {
        pthread_mutex_lock(aio_mtx());
        let slots = &mut *core::ptr::addr_of_mut!(AIO_SLOTS);
        let slot = match slots.iter_mut().find(|s| s.cb.is_null()) {
            Some(slot) => slot,
            None => {
                pthread_mutex_unlock(aio_mtx());
                return posix_error(EAGAIN);
            }
        };
        slot.id = 0;
        slot.cb = cb;
        let id = syscall6(
            SYS_aio_submit,
            (*cb).aio_fildes as u64,
            op,
            (*cb).aio_offset as u64,
            (*cb).aio_buf as u64,
            (*cb).aio_nbytes as u64,
            port as u64,
        );
        if id <= 0 {
            *slot = AioSlot { id: 0, cb: core::ptr::null_mut() };
            pthread_mutex_unlock(aio_mtx());
            return posix_error((-id) as c_int);
        }
        slot.id = id as u64;
        pthread_mutex_unlock(aio_mtx());
    }
    0
}

#[no_mangle]
pub extern "C" fn aio_read(cb: *mut aiocb) -> c_int {
    aio_submit(cb, LIO_READ)
}

#[no_mangle]
pub extern "C" fn aio_write(cb: *mut aiocb) -> c_int {
    aio_submit(cb, LIO_WRITE)
}

#[no_mangle]
pub extern "C" fn aio_error(cb: *const aiocb) -> c_int {
    if cb.is_null() {
        return posix_error(EINVAL);
    }
    aio_drain();
    let state = unsafe { (*cb).__state };
    if state == 0 {
        EINPROGRESS
    } else {
        unsafe { (*cb).__error }
    }
}

#[no_mangle]
pub extern "C" fn aio_return(cb: *mut aiocb) -> ssize_t {
    if cb.is_null() {
        return posix_error(EINVAL) as ssize_t;
    }
    aio_drain();
    unsafe {
        let r = (*cb).__result;
        (*cb).__state = 2;
        r
    }
}

#[no_mangle]
pub extern "C" fn aio_cancel(fd: c_int, cb: *mut aiocb) -> c_int {
    let _ = fd;
    if cb.is_null() {
        return AIO_NOTCANCELED;
    }
    aio_drain();
    if unsafe { (*cb).__state } != 0 {
        return AIO_ALLDONE;
    }
    let id = unsafe {
        pthread_mutex_lock(aio_mtx());
        let slots = &*core::ptr::addr_of!(AIO_SLOTS);
        let id = slots
            .iter()
            .find(|s| s.cb == cb)
            .map(|s| s.id)
            .unwrap_or(0);
        pthread_mutex_unlock(aio_mtx());
        id
    };
    if id == 0 {
        // 槽位已被完成解码回收：状态可能刚被写回。
        return if unsafe { (*cb).__state } != 0 {
            AIO_ALLDONE
        } else {
            AIO_NOTCANCELED
        };
    }
    let r = unsafe { syscall1(SYS_aio_cancel, id) };
    aio_drain();
    if unsafe { (*cb).__state } != 0 {
        AIO_CANCELED
    } else if r == 0 {
        AIO_CANCELED
    } else {
        AIO_NOTCANCELED
    }
}

#[no_mangle]
pub extern "C" fn aio_fsync(op: c_int, cb: *mut aiocb) -> c_int {
    let _ = op;
    if cb.is_null() {
        return posix_error(EINVAL);
    }
    let fd = unsafe { (*cb).aio_fildes };
    let r = fsync(fd);
    let err = if r != 0 {
        unsafe { *__errno_location() }
    } else {
        0
    };
    unsafe {
        (*cb).__result = r as ssize_t;
        (*cb).__error = err;
        (*cb).__state = 1;
    }
    0
}

/// aio_suspend：等到列表中任一请求完成，或超时（相对 timespec）。
#[no_mangle]
pub extern "C" fn aio_suspend(
    list: *const *const aiocb,
    nent: c_int,
    timeout: *const timespec,
) -> c_int {
    if list.is_null() || nent <= 0 {
        return posix_error(EINVAL);
    }
    let deadline_ns = if timeout.is_null() {
        0u64
    } else {
        let t = unsafe { *timeout };
        if t.tv_sec < 0 || t.tv_nsec < 0 || t.tv_nsec >= 1_000_000_000 {
            return posix_error(EINVAL);
        }
        let mut now: timespec = unsafe { core::mem::zeroed() };
        unsafe { clock_gettime(CLOCK_REALTIME, &mut now) };
        (now.tv_sec as u64 + t.tv_sec as u64)
            .saturating_mul(1_000_000_000)
            .saturating_add(now.tv_nsec as u64)
            .saturating_add(t.tv_nsec as u64)
    };
    loop {
        aio_drain();
        // 完成发布与槽位回收都在 AIO_MUTEX 内，因此"检查状态 → cond 等待"
        // 不会丢失唤醒（解码线程必须先拿到同一把锁才能广播）。
        unsafe { pthread_mutex_lock(aio_mtx()) };
        let any = (0..nent as usize).any(|i| {
            let cb = unsafe { *list.add(i) };
            !cb.is_null() && unsafe { (*cb).__state } >= 1
        });
        if any {
            unsafe { pthread_mutex_unlock(aio_mtx()) };
            return 0;
        }
        if deadline_ns != 0 {
            let mut now: timespec = unsafe { core::mem::zeroed() };
            unsafe { clock_gettime(CLOCK_REALTIME, &mut now) };
            let nn = (now.tv_sec as u64)
                .saturating_mul(1_000_000_000)
                .saturating_add(now.tv_nsec as u64);
            if nn >= deadline_ns {
                unsafe { pthread_mutex_unlock(aio_mtx()) };
                return posix_error(ETIMEDOUT);
            }
            let mut abs: timespec = unsafe { core::mem::zeroed() };
            abs.tv_sec = (deadline_ns / 1_000_000_000) as time_t;
            abs.tv_nsec = (deadline_ns % 1_000_000_000) as c_long;
            unsafe { pthread_cond_timedwait(aio_cnd(), aio_mtx(), &abs) };
        } else {
            unsafe { pthread_cond_wait(aio_cnd(), aio_mtx()) };
        }
        unsafe { pthread_mutex_unlock(aio_mtx()) };
    }
}

// ---------------------------------------------------------------------------
// POSIX 消息队列
// ---------------------------------------------------------------------------

#[no_mangle]
pub extern "C" fn mq_open(
    name: *const c_char,
    oflag: c_int,
    mode: mode_t,
    maxmsg: c_uint,
    msgsize: c_uint,
) -> mqd_t {
    if name.is_null() {
        posix_error(EINVAL);
        return -1;
    }
    let ret = unsafe {
        syscall5(
            SYS_mq_open,
            name as u64,
            oflag as u64,
            mode as u64,
            maxmsg as u64,
            msgsize as u64,
        )
    };
    if ret < 0 {
        posix_error((-ret) as c_int);
        return -1;
    }
    mqd_set_nonblock(ret as mqd_t, oflag & O_NONBLOCK != 0);
    ret as mqd_t
}

/// O_NONBLOCK 标记（按 mqd 记录；mqd 是内核 cap 号，范围很小）。
static MQD_NONBLOCK: [core::sync::atomic::AtomicU32; 64] =
    [const { core::sync::atomic::AtomicU32::new(0) }; 64];

fn mqd_set_nonblock(mqdes: mqd_t, on: bool) {
    if mqdes >= 0 && (mqdes as usize) < MQD_NONBLOCK.len() {
        MQD_NONBLOCK[mqdes as usize].store(on as u32, core::sync::atomic::Ordering::Release);
    }
}

fn mqd_nonblock(mqdes: mqd_t) -> bool {
    mqdes >= 0
        && (mqdes as usize) < MQD_NONBLOCK.len()
        && MQD_NONBLOCK[mqdes as usize].load(core::sync::atomic::Ordering::Acquire) != 0
}

/// POSIX：满队列时 `mq_send` 阻塞（除非 O_NONBLOCK）。阻塞实现走
/// `mq_timedsend`（deadline 0 = 永久），与接收共用同一套截止机制。
#[no_mangle]
pub extern "C" fn mq_send(
    mqdes: mqd_t,
    msg_ptr: *const c_char,
    msg_len: size_t,
    msg_prio: c_uint,
) -> c_int {
    if msg_ptr.is_null() {
        return posix_error(EINVAL);
    }
    let deadline = if mqd_nonblock(mqdes) {
        // 非阻塞：交给内核 send（满 → EAGAIN），不进入等待。
        return errno_wrap(unsafe {
            syscall4(SYS_mq_send, mqdes as u64, msg_ptr as u64, msg_len as u64, msg_prio as u64)
        }) as c_int;
    } else {
        0u64
    };
    errno_wrap(unsafe {
        syscall5(
            SYS_mq_timedsend,
            mqdes as u64,
            msg_ptr as u64,
            msg_len as u64,
            msg_prio as u64,
            deadline,
        )
    }) as c_int
}

fn mq_timedsend_impl(
    mqdes: mqd_t,
    msg_ptr: *const c_char,
    msg_len: size_t,
    msg_prio: c_uint,
    abstime: *const timespec,
) -> c_int {
    if msg_ptr.is_null() {
        return posix_error(EINVAL);
    }
    let deadline = if abstime.is_null() {
        0
    } else {
        let t = unsafe { *abstime };
        let mut now_rt: timespec = unsafe { core::mem::zeroed() };
        let mut now_mono: timespec = unsafe { core::mem::zeroed() };
        unsafe {
            clock_gettime(CLOCK_REALTIME, &mut now_rt);
            clock_gettime(CLOCK_MONOTONIC, &mut now_mono);
        }
        let rt_ns = now_rt.tv_sec as i128 * 1_000_000_000 + now_rt.tv_nsec as i128;
        let mono_ns = now_mono.tv_sec as i128 * 1_000_000_000 + now_mono.tv_nsec as i128;
        let dl_ns = t.tv_sec as i128 * 1_000_000_000 + t.tv_nsec as i128;
        let target = mono_ns + (dl_ns - rt_ns);
        if target < 0 { 0 } else { target as u64 }
    };
    errno_wrap(unsafe {
        syscall5(
            SYS_mq_timedsend,
            mqdes as u64,
            msg_ptr as u64,
            msg_len as u64,
            msg_prio as u64,
            deadline,
        )
    }) as c_int
}

#[no_mangle]
pub extern "C" fn mq_timedsend(
    mqdes: mqd_t,
    msg_ptr: *const c_char,
    msg_len: size_t,
    msg_prio: c_uint,
    abstime: *const timespec,
) -> c_int {
    mq_timedsend_impl(mqdes, msg_ptr, msg_len, msg_prio, abstime)
}

fn mq_timedreceive_impl(
    mqdes: mqd_t,
    msg_ptr: *mut c_char,
    msg_len: size_t,
    msg_prio: *mut c_uint,
    abstime: *const timespec,
) -> ssize_t {
    if msg_ptr.is_null() {
        return posix_error(EINVAL) as ssize_t;
    }
    let deadline = if abstime.is_null() {
        0
    } else {
        // REALTIME 绝对时刻 → 单调绝对纳秒。
        let t = unsafe { *abstime };
        let mut now_rt: timespec = unsafe { core::mem::zeroed() };
        let mut now_mono: timespec = unsafe { core::mem::zeroed() };
        unsafe {
            clock_gettime(CLOCK_REALTIME, &mut now_rt);
            clock_gettime(CLOCK_MONOTONIC, &mut now_mono);
        }
        let rt_ns = now_rt.tv_sec as i128 * 1_000_000_000 + now_rt.tv_nsec as i128;
        let mono_ns = now_mono.tv_sec as i128 * 1_000_000_000 + now_mono.tv_nsec as i128;
        let dl_ns = t.tv_sec as i128 * 1_000_000_000 + t.tv_nsec as i128;
        let target = mono_ns + (dl_ns - rt_ns);
        if target < 0 { 0 } else { target as u64 }
    };
    let ret = unsafe {
        syscall5(
            SYS_mq_recv,
            mqdes as u64,
            msg_ptr as u64,
            msg_len as u64,
            msg_prio as u64,
            deadline,
        )
    };
    if ret < 0 {
        posix_error_ssize((-ret) as c_int)
    } else {
        ret as ssize_t
    }
}

#[no_mangle]
pub extern "C" fn mq_receive(
    mqdes: mqd_t,
    msg_ptr: *mut c_char,
    msg_len: size_t,
    msg_prio: *mut c_uint,
) -> ssize_t {
    mq_timedreceive_impl(mqdes, msg_ptr, msg_len, msg_prio, core::ptr::null())
}

#[no_mangle]
pub extern "C" fn mq_timedreceive(
    mqdes: mqd_t,
    msg_ptr: *mut c_char,
    msg_len: size_t,
    msg_prio: *mut c_uint,
    abstime: *const timespec,
) -> ssize_t {
    mq_timedreceive_impl(mqdes, msg_ptr, msg_len, msg_prio, abstime)
}

#[no_mangle]
pub extern "C" fn mq_notify(mqdes: mqd_t, sevp: *const sigevent) -> c_int {
    let (signo, value, enable) = if sevp.is_null() {
        (0u32, 0u64, 0u32)
    } else {
        let ev = unsafe { &*sevp };
        if ev.sigev_notify == SIGEV_NONE {
            (0u32, 0u64, 0u32)
        } else if ev.sigev_notify == SIGEV_THREAD {
            // SIGEV_THREAD 需要内核回调用户函数（当前内核没有这条路径）。
            // 明确返回 ENOTSUP，而不是静默当成 SIGEV_SIGNAL 处理。
            return posix_error(ENOTSUP);
        } else {
            let v = unsafe { ev.sigev_value.sival_ptr as u64 };
            (ev.sigev_signo as u32, v, 1u32)
        }
    };
    errno_wrap(unsafe {
        syscall4(SYS_mq_notify, mqdes as u64, signo as u64, value, enable as u64)
    }) as c_int
}

#[no_mangle]
pub extern "C" fn mq_unlink(name: *const c_char) -> c_int {
    if name.is_null() {
        return posix_error(EINVAL);
    }
    errno_wrap(unsafe { syscall1(SYS_mq_unlink, name as u64) }) as c_int
}

#[no_mangle]
pub extern "C" fn mq_getattr(mqdes: mqd_t, attr: *mut mq_attr) -> c_int {
    if attr.is_null() {
        return posix_error(EINVAL);
    }
    let mut raw = [0u8; 16];
    let r = unsafe { syscall2(SYS_mq_getattr, mqdes as u64, raw.as_mut_ptr() as u64) };
    if r < 0 {
        return posix_error((-r) as c_int);
    }
    let maxmsg = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]) as c_long;
    let msgsize = u32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]) as c_long;
    let cur = u32::from_le_bytes([raw[8], raw[9], raw[10], raw[11]]) as c_long;
    unsafe {
        (*attr).mq_flags = 0;
        (*attr).mq_maxmsg = maxmsg;
        (*attr).mq_msgsize = msgsize;
        (*attr).mq_curmsgs = cur;
        (*attr).__pad = [0; 4];
    }
    0
}

/// 诊断：读回 `[armed_at, deadline, woke_at]`（纳秒），用于定位唤醒延迟。
#[no_mangle]
pub extern "C" fn time_diag(out: *mut u64) -> c_int {
    if out.is_null() {
        return posix_error(EINVAL);
    }
    errno_wrap(unsafe { syscall1(SYS_time_diag, out as u64) }) as c_int
}

/// `sigaltstack`：备用信号栈（配合 SA_ONSTACK，栈溢出时仍能执行 handler）。
#[no_mangle]
pub extern "C" fn sigaltstack(ss: *const stack_t, old: *mut stack_t) -> c_int {
    errno_wrap(unsafe { syscall2(SYS_sigaltstack, ss as u64, old as u64) }) as c_int
}

/// `pselect`：原子信号掩码 + 就绪等待（内核实现，不是两段拼接）。
#[no_mangle]
pub extern "C" fn pselect(
    nfds: c_int,
    readfds: *mut fd_set,
    writefds: *mut fd_set,
    exceptfds: *mut fd_set,
    timeout: *const timespec,
    sigmask: *const sigset_t,
) -> c_int {
    errno_wrap(unsafe {
        syscall6(
            SYS_pselect,
            nfds as u64,
            readfds as u64,
            writefds as u64,
            exceptfds as u64,
            timeout as u64,
            sigmask as u64,
        )
    }) as c_int
}
#[no_mangle]
pub extern "C" fn sem_post(sem: *mut sem_t) -> c_int {
    if sem.is_null() { return posix_error(EINVAL); }
    let ret = unsafe { syscall1(SYS_signal_post, *sem as u64) };
    if ret < 0 { posix_error((-ret) as c_int) } else { 0 }
}
#[no_mangle]
pub extern "C" fn sem_destroy(sem: *mut sem_t) -> c_int {
    if sem.is_null() { return posix_error(EINVAL); }
    let ret = unsafe { syscall1(SYS_cap_close, *sem as u64) };
    if ret < 0 { return posix_error((-ret) as c_int); }
    unsafe { *sem = -1; }
    0
}

// ---------------------------------------------------------------------------
// Socket(BSD 号,M4:内核 socket 层 = 记录队列端口 + 元数据)
// send/recv 家族对 port 流 fd(socketpair/pipe 适配)回退 read/write。
// ---------------------------------------------------------------------------

const SYS_SOCKET_NR: c_ulong = crate::abi::SYS_SOCKET as c_ulong;
const SYS_BIND_NR: c_ulong = crate::abi::SYS_BIND as c_ulong;
const SYS_LISTEN_NR: c_ulong = crate::abi::SYS_LISTEN as c_ulong;
const SYS_CONNECT_NR: c_ulong = crate::abi::SYS_CONNECT as c_ulong;
const SYS_SENDTO_NR: c_ulong = crate::abi::SYS_SENDTO as c_ulong;
const SYS_RECVFROM_NR: c_ulong = crate::abi::SYS_RECVFROM as c_ulong;
const SYS_SHUTDOWN_NR: c_ulong = crate::abi::SYS_SHUTDOWN as c_ulong;
const SYS_GETSOCKNAME_NR: c_ulong = crate::abi::SYS_GETSOCKNAME as c_ulong;
const SYS_GETPEERNAME_NR: c_ulong = crate::abi::SYS_GETPEERNAME as c_ulong;
const SYS_SETSOCKOPT_NR: c_ulong = crate::abi::SYS_SETSOCKOPT as c_ulong;
const SYS_GETSOCKOPT_NR: c_ulong = crate::abi::SYS_GETSOCKOPT as c_ulong;

#[no_mangle]
pub extern "C" fn socket(domain: c_int, type_: c_int, protocol: c_int) -> c_int {
    let ret = unsafe { syscall3(SYS_SOCKET_NR, domain as u64, type_ as u64, protocol as u64) };
    if ret < 0 { posix_error((-ret) as c_int) } else { ret as c_int }
}
#[no_mangle]
pub extern "C" fn connect(fd: c_int, addr: *const sockaddr, len: socklen_t) -> c_int {
    let ret = unsafe { syscall3(SYS_CONNECT_NR, fd as u64, addr as u64, len as u64) };
    if ret < 0 { posix_error((-ret) as c_int) } else { ret as c_int }
}
#[no_mangle]
pub extern "C" fn bind(fd: c_int, addr: *const sockaddr, len: socklen_t) -> c_int {
    let ret = unsafe { syscall3(SYS_BIND_NR, fd as u64, addr as u64, len as u64) };
    if ret < 0 { posix_error((-ret) as c_int) } else { ret as c_int }
}
#[no_mangle]
pub extern "C" fn listen(fd: c_int, backlog: c_int) -> c_int {
    let ret = unsafe { syscall2(SYS_LISTEN_NR, fd as u64, backlog as u64) };
    if ret < 0 { posix_error((-ret) as c_int) } else { ret as c_int }
}
#[no_mangle]
pub extern "C" fn accept(fd: c_int, addr: *mut sockaddr, len: *mut socklen_t) -> c_int {
    let ret = unsafe { syscall4(crate::abi::SYS_ACCEPT as c_ulong, fd as u64, addr as u64, len as u64, 0) };
    if ret < 0 { posix_error((-ret) as c_int) } else { ret as c_int }
}
// send/recv/sendto/recvfrom:socket fd 走 BSD 号;port 流 fd
// (socketpair/pipe 适配,EBADF 回落)退 read/write——内核 send/recv
// 按 cap 类型分流,此处回落仅为 AF_UNIX 既有行为兜底。
#[no_mangle]
pub extern "C" fn send(fd: c_int, buf: *const c_void, len: size_t, flags: c_int) -> ssize_t {
    let ret = unsafe { syscall6(SYS_SENDTO_NR, fd as u64, buf as u64, len as u64, flags as u64, 0, 0) };
    if ret < 0 {
        if (-ret) as c_int == libc::EBADF { return unsafe { write(fd, buf, len) }; }
        return posix_error_ssize((-ret) as c_int);
    }
    ret as ssize_t
}
#[no_mangle]
pub extern "C" fn recv(fd: c_int, buf: *mut c_void, len: size_t, flags: c_int) -> ssize_t {
    let ret = unsafe { syscall6(SYS_RECVFROM_NR, fd as u64, buf as u64, len as u64, flags as u64, 0, 0) };
    if ret < 0 {
        if (-ret) as c_int == libc::EBADF { return unsafe { read(fd, buf, len) }; }
        return posix_error_ssize((-ret) as c_int);
    }
    ret as ssize_t
}
#[no_mangle]
pub extern "C" fn sendto(fd: c_int, buf: *const c_void, len: size_t, flags: c_int, addr: *const sockaddr, addrlen: socklen_t) -> ssize_t {
    let ret = unsafe { syscall6(SYS_SENDTO_NR, fd as u64, buf as u64, len as u64, flags as u64, addr as u64, addrlen as u64) };
    if ret < 0 {
        if (-ret) as c_int == libc::EBADF { return unsafe { write(fd, buf, len) }; }
        return posix_error_ssize((-ret) as c_int);
    }
    ret as ssize_t
}
#[no_mangle]
pub extern "C" fn recvfrom(fd: c_int, buf: *mut c_void, len: size_t, flags: c_int, addr: *mut sockaddr, addrlen: *mut socklen_t) -> ssize_t {
    let ret = unsafe { syscall6(SYS_RECVFROM_NR, fd as u64, buf as u64, len as u64, flags as u64, addr as u64, addrlen as u64) };
    if ret < 0 {
        if (-ret) as c_int == libc::EBADF { return unsafe { read(fd, buf, len) }; }
        return posix_error_ssize((-ret) as c_int);
    }
    ret as ssize_t
}
#[no_mangle]
pub extern "C" fn shutdown(fd: c_int, how: c_int) -> c_int {
    let ret = unsafe { syscall2(SYS_SHUTDOWN_NR, fd as u64, how as u64) };
    if ret < 0 { posix_error((-ret) as c_int) } else { ret as c_int }
}
#[no_mangle]
pub extern "C" fn getsockopt(fd: c_int, level: c_int, opt: c_int, val: *mut c_void, vlen: *mut socklen_t) -> c_int {
    let ret = unsafe { syscall5(SYS_GETSOCKOPT_NR, fd as u64, level as u64, opt as u64, val as u64, vlen as u64) };
    if ret < 0 { posix_error((-ret) as c_int) } else { ret as c_int }
}
#[no_mangle]
pub extern "C" fn setsockopt(fd: c_int, level: c_int, opt: c_int, val: *const c_void, vlen: socklen_t) -> c_int {
    let ret = unsafe { syscall5(SYS_SETSOCKOPT_NR, fd as u64, level as u64, opt as u64, val as u64, vlen as u64) };
    if ret < 0 { posix_error((-ret) as c_int) } else { ret as c_int }
}
#[no_mangle]
pub extern "C" fn getpeername(fd: c_int, addr: *mut sockaddr, len: *mut socklen_t) -> c_int {
    let ret = unsafe { syscall3(SYS_GETPEERNAME_NR, fd as u64, addr as u64, len as u64) };
    if ret < 0 { posix_error((-ret) as c_int) } else { ret as c_int }
}
#[no_mangle]
pub extern "C" fn getsockname(fd: c_int, addr: *mut sockaddr, len: *mut socklen_t) -> c_int {
    let ret = unsafe { syscall3(SYS_GETSOCKNAME_NR, fd as u64, addr as u64, len as u64) };
    if ret < 0 { posix_error((-ret) as c_int) } else { ret as c_int }
}

pub const PF_INET: c_int = AF_INET;
pub const PF_UNIX: c_int = AF_UNIX;

// ---------------------------------------------------------------------------
// misc
// ---------------------------------------------------------------------------

#[no_mangle]
pub extern "C" fn sbrk(increment: c_long) -> *mut c_void {
    // Use mmap-backed bump allocation for predictable allocator behavior.
    //
    // 存量修复:此前把负增量当 u64 加(回绕成天文数字)、且游标更新无锁
    // (并发 sbrk 会给出重叠区间)。现按有符号偏移计算并整体持锁;
    // sbrk(0) 返回当前游标,sbrk(-n) 回退(不越过起点)。
    use core::sync::atomic::{AtomicU64, Ordering};
    // Keep the legacy sbrk arena in step with malloc's std-capable arena.
    const HEAP_SIZE: u64 = 16 * 1024 * 1024;
    static HEAP_BASE: AtomicU64 = AtomicU64::new(0);
    static HEAP_CURSOR: AtomicU64 = AtomicU64::new(0);
    static SBRK_LOCK: AtomicBool = AtomicBool::new(false);

    while SBRK_LOCK.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
        core::hint::spin_loop();
    }

    let mut base = HEAP_BASE.load(Ordering::Relaxed);
    if base == 0 {
        let ptr = mmap(core::ptr::null_mut(), HEAP_SIZE as size_t,
                       PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
        if ptr as u64 == MAP_FAILED as u64 {
            SBRK_LOCK.store(false, Ordering::Release);
            set_errno(ENOMEM);
            return core::ptr::null_mut();
        }
        base = ptr as u64;
        HEAP_BASE.store(base, Ordering::Relaxed);
        HEAP_CURSOR.store(base, Ordering::Relaxed);
    }

    let old = HEAP_CURSOR.load(Ordering::Relaxed);
    // 有符号偏移:wrapping_add 覆盖正负两种情况,再做区间校验。
    let new = old.wrapping_add(increment as i64 as u64);
    let ok = new >= base && new <= base + HEAP_SIZE;
    if ok {
        HEAP_CURSOR.store(new, Ordering::Relaxed);
    }
    SBRK_LOCK.store(false, Ordering::Release);
    if !ok {
        set_errno(ENOMEM);
        return !0 as *mut c_void; // (void*)-1
    }
    old as *mut c_void
}

#[no_mangle]
pub extern "C" fn isatty(fd: c_int) -> c_int {
    // 存量修复:此前用 ioctl(TIOCGWINSZ) 判定,而内核对非 pty fd 也返回
    // 成功——isatty 恒返 0,连真终端都报非终端(test -t、ls --color、
    // std IsTerminal 全部失效)。现用 TCGETS 探测:pty fd 成功→1;
    // 非 pty 内核返 ENOTTY→0 + errno。
    let mut t: termios = unsafe { core::mem::zeroed() };
    let r = unsafe { syscall3(SYS_ioctl, fd as u64, 0x5401, &mut t as *mut termios as u64) };
    if r == 0 { 1 } else { posix_error(ENOTTY) }
}

#[no_mangle]
pub extern "C" fn tcgetattr(fd: c_int, termios_p: *mut termios) -> c_int {
    // 存量修复:此前 -ENOTTY stub,而内核 TCGETS 已实现——"tcgetattr→
    // cfmakeraw→tcsetattr" 模式整体无效,sudo-rs(rustix termios)的
    // raw mode 静默失效,直接阻碍 sudo 移植。termios 结构布局与内核
    // 60 字节线格式一致(repr(C)),直接 ioctl 进结构体。
    if termios_p.is_null() {
        return posix_error(EINVAL);
    }
    let r = unsafe { syscall3(SYS_ioctl, fd as u64, 0x5401, termios_p as u64) };
    if r < 0 { posix_error((-r) as c_int) } else { 0 }
}

#[no_mangle]
pub extern "C" fn tcsetattr(fd: c_int, _actions: c_int, termios_p: *const termios) -> c_int {
    // 可选动作(TCSANOW 等)内核暂不区分,恒立即生效。
    if termios_p.is_null() {
        return posix_error(EINVAL);
    }
    let r = unsafe { syscall3(SYS_ioctl, fd as u64, 0x5402, termios_p as u64) };
    if r < 0 { posix_error((-r) as c_int) } else { 0 }
}



// termios 定义集中在 posix.rs(60 字节 u32 线格式,与内核 sys_poll.rs
// 的 TCGETS/TCSETS 布局一致)。此前此处另有一套 88 字节 c_ulong 版本,
// 导出的 tcgetattr/tcsetattr 用的是错误那套 → 内核按 60 字节写入,
// 用户侧字段全部错位。已删除重复定义,统一使用 posix.rs 的 termios。

pub const TCSANOW: c_int = 0;
pub const ICANON: c_ulong = 0x00000002;
pub const ECHO: c_ulong = 0x00000008;
pub const ISIG: c_ulong = 0x00000040;
pub const ICRNL: c_ulong = 0x00000200;
pub const INLCR: c_ulong = 0x00000040;
pub const IGNCR: c_ulong = 0x00000000;
pub const OPOST: c_ulong = 0x00000001;
pub const ONLCR: c_ulong = 0x00000004;
pub const CS8: c_ulong = 0x00000300;
pub const CLOCAL: c_ulong = 0x00004000;
pub const CREAD: c_ulong = 0x00000800;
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

// stat mode constants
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

#[inline]
pub const fn S_ISDIR(m: mode_t) -> bool { (m & S_IFMT) == S_IFDIR }
#[inline]
pub const fn S_ISREG(m: mode_t) -> bool { (m & S_IFMT) == S_IFREG }
#[inline]
pub const fn S_ISLNK(m: mode_t) -> bool { (m & S_IFMT) == S_IFLNK }
#[inline]
pub const fn S_ISFIFO(m: mode_t) -> bool { (m & S_IFMT) == S_IFIFO }
#[inline]
pub const fn S_ISBLK(m: mode_t) -> bool { (m & S_IFMT) == S_IFBLK }
#[inline]
pub const fn S_ISCHR(m: mode_t) -> bool { (m & S_IFMT) == S_IFCHR }
#[inline]
pub const fn S_ISSOCK(m: mode_t) -> bool { (m & S_IFMT) == S_IFSOCK }

// ---------------------------------------------------------------------------
// Memory allocation (malloc/free using mmap)
// ---------------------------------------------------------------------------

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

// Header stored before each allocation
#[repr(C, align(16))]
struct MallocHeader {
    size: size_t,
}

static HEAP_LOCK: AtomicBool = AtomicBool::new(false);
static HEAP_CURSOR: AtomicU64 = AtomicU64::new(0);
static HEAP_END: AtomicU64 = AtomicU64::new(0);
const HEAP_CHUNK_SIZE: u64 = 4 * 1024 * 1024;
const MALLOC_ALIGNMENT: size_t = 16;

fn reserve_heap(total: u64) -> *mut c_void {
    while HEAP_LOCK
        .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        core::hint::spin_loop();
    }

    let cursor = HEAP_CURSOR.load(Ordering::Relaxed);
    let end = HEAP_END.load(Ordering::Relaxed);
    if cursor != 0 && total <= end.saturating_sub(cursor) {
        HEAP_CURSOR.store(cursor + total, Ordering::Relaxed);
        HEAP_LOCK.store(false, Ordering::Release);
        return cursor as *mut c_void;
    }

    let chunk_size = match total
        .checked_add(HEAP_CHUNK_SIZE - 1)
        .map(|value| (value / HEAP_CHUNK_SIZE) * HEAP_CHUNK_SIZE)
    {
        core::option::Option::Some(value) => value,
        core::option::Option::None => {
            HEAP_LOCK.store(false, Ordering::Release);
            return core::ptr::null_mut();
        }
    };
    let ptr = mmap(
        core::ptr::null_mut(),
        chunk_size as size_t,
        PROT_READ | PROT_WRITE,
        MAP_PRIVATE | MAP_ANONYMOUS,
        -1,
        0,
    );
    if ptr as u64 == MAP_FAILED as u64 {
        HEAP_LOCK.store(false, Ordering::Release);
        return core::ptr::null_mut();
    }
    let base = ptr as u64;
    HEAP_CURSOR.store(base + total, Ordering::Relaxed);
    HEAP_END.store(base + chunk_size, Ordering::Relaxed);
    HEAP_LOCK.store(false, Ordering::Release);
    ptr
}












// ---------------------------------------------------------------------------
// abort / _exit
// ---------------------------------------------------------------------------

#[no_mangle]
pub extern "C" fn abort() -> ! {
    unsafe { syscall2(SYS_kill, getpid() as u64, SIGABRT as u64); }
    unsafe { syscall1(SYS_exit, 134); }
    loop { unsafe { core::hint::unreachable_unchecked() } }
}

#[no_mangle]
pub extern "C" fn _exit(status: c_int) -> ! {
    exit(status)
}

// ---------------------------------------------------------------------------
// Directory operations
// ---------------------------------------------------------------------------

#[no_mangle]
pub extern "C" fn opendir(path: *const c_char) -> *mut DIR {
    let fd = unsafe { open(path, O_RDONLY, 0) };
    if fd < 0 { return core::ptr::null_mut(); }
    fdopendir(fd)
}

#[repr(C)]
struct DirState {
    fd: c_int,
    pos: usize,
    len: usize,
    entry: dirent64,
    buf: [u8; 1024],
}

#[no_mangle]
pub extern "C" fn fdopendir(fd: c_int) -> *mut DIR {
    let dir = malloc(core::mem::size_of::<DirState>()) as *mut DirState;
    if dir.is_null() { return core::ptr::null_mut(); }
    unsafe { *dir = DirState { fd, pos: 0, len: 0, entry: core::mem::zeroed(), buf: [0; 1024] }; }
    dir as *mut DIR
}

#[no_mangle]
pub extern "C" fn closedir(dirp: *mut DIR) -> c_int {
    if dirp.is_null() { return posix_error(EINVAL); }
    let fd = unsafe { (*(dirp as *mut DirState)).fd };
    free(dirp as *mut u8);
    close(fd)
}

#[no_mangle]
pub extern "C" fn readdir_r(dirp: *mut DIR, entry: *mut dirent64, result: *mut *mut dirent64) -> c_int {
    if dirp.is_null() || entry.is_null() || result.is_null() { return EINVAL; }
    let dir = dirp as *mut DirState;
    unsafe {
        if (*dir).pos >= (*dir).len {
            let n = getdents64((*dir).fd, (*dir).buf.as_mut_ptr() as *mut dirent64, (*dir).buf.len());
            if n < 0 {
                *result = core::ptr::null_mut();
                return (-n) as c_int;
            }
            if n == 0 {
                *result = core::ptr::null_mut();
                return 0;
            }
            (*dir).pos = 0;
            (*dir).len = n as usize;
        }
        if (*dir).pos + 19 > (*dir).len {
            *result = core::ptr::null_mut();
            return EIO;
        }
        let reclen = u16::from_le_bytes([(*dir).buf[(*dir).pos + 16], (*dir).buf[(*dir).pos + 17]]) as usize;
        if reclen < 20 || (*dir).pos + reclen > (*dir).len || reclen > core::mem::size_of::<dirent64>() {
            *result = core::ptr::null_mut();
            return EIO;
        }
        // Linux dirent64 stores d_name at byte 19, while Rust's repr(C)
        // struct aligns its fixed name array after the header. Decode the
        // packed kernel record field-by-field instead of copying it into the
        // differently laid-out struct.
        let raw = (*dir).buf.as_ptr().add((*dir).pos);
        core::ptr::write_bytes(entry as *mut u8, 0, core::mem::size_of::<dirent64>());
        (*entry).d_ino = u64::from_le_bytes(core::ptr::read_unaligned(raw as *const [u8; 8]));
        (*entry).d_off = i64::from_le_bytes(core::ptr::read_unaligned(raw.add(8) as *const [u8; 8]));
        (*entry).d_reclen = reclen as c_ushort;
        (*entry).d_type = *raw.add(18);
        let available_name = reclen - 19;
        let name_capacity = (*entry).d_name.len() - 1;
        let name_len = if available_name < name_capacity {
            available_name
        } else {
            name_capacity
        };
        core::ptr::copy_nonoverlapping(
            raw.add(19),
            (*entry).d_name.as_mut_ptr() as *mut u8,
            name_len,
        );
        (*dir).pos += reclen;
        *result = entry;
    }
    0
}

#[no_mangle]
pub extern "C" fn dirfd(dirp: *mut DIR) -> c_int {
    if dirp.is_null() { return posix_error(EINVAL); }
    unsafe { (*(dirp as *mut DirState)).fd }
}#[no_mangle]
pub extern "C" fn readdir(dirp: *mut DIR) -> *mut dirent64 {
    if dirp.is_null() {
        set_errno(EINVAL);
        return core::ptr::null_mut();
    }
    let dir = dirp as *mut DirState;
    unsafe {
        let mut result: *mut dirent64 = core::ptr::null_mut();
        let rc = readdir_r(dirp, &mut (*dir).entry, &mut result);
        if rc != 0 {
            set_errno(rc);
            return core::ptr::null_mut();
        }
        result
    }
}

#[no_mangle]
pub extern "C" fn readdir64(dirp: *mut DIR) -> *mut dirent64 {
    readdir(dirp)
}

#[no_mangle]
pub extern "C" fn rewinddir(dirp: *mut DIR) {
    if dirp.is_null() { return; }
    let dir = dirp as *mut DirState;
    unsafe {
        (*dir).pos = 0;
        (*dir).len = 0;
        let _ = lseek((*dir).fd, 0, SEEK_SET);
    }
}

/// telldir(3):返回当前目录流位置cookie(缓冲区内的游标)。seekdir 在
/// 本实现里是 no-op,故此 cookie 只保证"同一流内单调、可用于判断是否
/// 走到流首",与 glibc 的 d_off cookie 语义一致的部分仅此而已。
#[no_mangle]
pub extern "C" fn telldir(dirp: *mut DIR) -> c_long {
    if dirp.is_null() {
        set_errno(EINVAL);
        return -1;
    }
    unsafe { (*(dirp as *mut DirState)).pos as c_long }
}

// ---------------------------------------------------------------------------
// File sync / metadata
// ---------------------------------------------------------------------------

#[no_mangle]
pub extern "C" fn fsync(fd: c_int) -> c_int {
    // 存量修复:此前假成功——落盘断言全靠它,失败被吞。
    errno_wrap(unsafe { syscall1(SYS_fsync, fd as u64) }) as c_int
}

#[no_mangle]
pub extern "C" fn chmod(path: *const c_char, mode: mode_t) -> c_int {
    errno_wrap(unsafe { syscall2(SYS_chmod, path as u64, mode as u64) }) as c_int
}

#[no_mangle]
pub extern "C" fn chown(path: *const c_char, owner: uid_t, group: gid_t) -> c_int {
    errno_wrap(unsafe { syscall3(SYS_chown, path as u64, owner as u64, group as u64) }) as c_int
}
#[no_mangle]
pub extern "C" fn lchown(path: *const c_char, owner: uid_t, group: gid_t) -> c_int {
    errno_wrap(unsafe { syscall3(SYS_lchown, path as u64, owner as u64, group as u64) }) as c_int
}
#[no_mangle]
pub extern "C" fn mkfifo(path: *const c_char, mode: mode_t) -> c_int {
    // 真实现:内核 SYS_MKNOD,S_IFIFO → FIFO 节点(登记流式端口)。
    let r = unsafe { syscall4(crate::abi::SYS_MKNOD as c_ulong, (-100i64) as u64, path as u64, (mode | 0o010000) as u64, 0) };
    if r < 0 { posix_error((-r) as c_int) } else { 0 }
}
#[no_mangle]
pub extern "C" fn mkfifoat(dirfd: c_int, path: *const c_char, mode: mode_t) -> c_int {
    let r = unsafe { syscall4(crate::abi::SYS_MKNOD as c_ulong, dirfd as u64, path as u64, (mode | 0o010000) as u64, 0) };
    if r < 0 { posix_error((-r) as c_int) } else { 0 }
}
#[no_mangle]
pub extern "C" fn readlink(path: *const c_char, buf: *mut c_char, bufsiz: size_t) -> ssize_t {
    errno_wrap(unsafe {
        syscall4(SYS_readlink, (-100i64) as u64, path as u64, buf as u64, bufsiz as u64)
    }) as ssize_t
}
#[no_mangle]
pub extern "C" fn symlink(target: *const c_char, linkpath: *const c_char) -> c_int {
    errno_wrap(unsafe { syscall3(SYS_symlink, target as u64, (-100i64) as u64, linkpath as u64) }) as c_int
}
#[no_mangle]
pub extern "C" fn linkat(olddirfd: c_int, oldpath: *const c_char, newdirfd: c_int, newpath: *const c_char, _flags: c_int) -> c_int {
    errno_wrap(unsafe { syscall4(SYS_link, olddirfd as u64, oldpath as u64, newdirfd as u64, newpath as u64) }) as c_int
}

#[no_mangle]
pub extern "C" fn realpath(path: *const c_char, resolved: *mut c_char) -> *mut c_char {
    // POSIX：resolved == NULL → malloc(PATH_MAX) 并返回拷贝（调用方 free）。
    // 本实现不做符号链接解析（FormaOS 路径无 symlinks 场景），仅按字面拷贝。
    // 存量修复:此前失败路径泄漏 malloc 缓冲,且先写调用方缓冲再判长度
    // (溢出时已破坏入参)。先量长度 + 校验,再一次性拷贝。
    if path.is_null() {
        set_errno(EINVAL);
        return core::ptr::null_mut();
    }
    let mut len = 0usize;
    loop {
        if len >= 4096 {
            // 超长:不写任何缓冲,如实报 ENAMETOOLONG。
            set_errno(ENAMETOOLONG);
            return core::ptr::null_mut();
        }
        if unsafe { *path.add(len) } == 0 {
            break;
        }
        len += 1;
    }
    let owned = resolved.is_null();
    let target = if owned {
        let buf = unsafe { libc::malloc(4096) } as *mut c_char;
        if buf.is_null() {
            set_errno(ENOMEM);
            return core::ptr::null_mut();
        }
        buf
    } else {
        resolved
    };
    unsafe {
        core::ptr::copy_nonoverlapping(path as *const u8, target as *mut u8, len);
        *target.add(len) = 0;
    }
    target
}
#[no_mangle]
pub extern "C" fn utimensat(dirfd: c_int, path: *const c_char, times: *const timespec, flags: c_int) -> c_int {
    // 存量修复:此前假成功(touch 的时间设置全被吞)。内核 547 已实现
    // (含 UTIME_OMIT/UTIME_NOW/dirfd 语义)。
    errno_wrap(unsafe {
        syscall4(
            crate::abi::SYS_UTIMENSAT as u64,
            dirfd as u64,
            path as u64,
            times as u64,
            flags as u64,
        )
    }) as c_int
}
#[no_mangle]
pub extern "C" fn futimens(fd: c_int, times: *const timespec) -> c_int {
    errno_wrap(unsafe {
        syscall2(crate::abi::SYS_FUTIMENS as u64, fd as u64, times as u64)
    }) as c_int
}

// ---------------------------------------------------------------------------
// pread/pwrite/readv/writev
//
// 内核没有 SYS_PREAD/SYS_PWRITE(报告已知缺陷:原子性只能靠内核补一个
// syscall)。此处的模拟严格化:lseek 失败不再被忽略,任何一步失败都
// 按 POSIX 报错并尽量恢复原文件偏移;管道/套接字这类不可 seek 的 fd
// 直接 ESPIPE(不再读出错误位置的数据却报成功)。
// ---------------------------------------------------------------------------

#[inline]
fn lseek_restore(fd: c_int, old: off_t) {
    if old >= 0 {
        let _ = lseek(fd, old, SEEK_SET);
    }
}

#[no_mangle]
pub extern "C" fn pread(fd: c_int, buf: *mut c_void, count: size_t, offset: off_t) -> ssize_t {
    let old = lseek(fd, 0, SEEK_CUR);
    if old < 0 {
        let errno = unsafe { *__errno_location() };
        if errno == ESPIPE { return posix_error_ssize(ESPIPE); }
        return -1 as ssize_t;
    }
    if lseek(fd, offset, SEEK_SET) < 0 {
        let errno = unsafe { *__errno_location() };
        lseek_restore(fd, old);
        return posix_error_ssize(if errno == 0 { EINVAL } else { errno });
    }
    let n = read(fd, buf, count);
    lseek_restore(fd, old);
    n
}

#[no_mangle]
pub extern "C" fn pwrite(fd: c_int, buf: *const c_void, count: size_t, offset: off_t) -> ssize_t {
    let old = lseek(fd, 0, SEEK_CUR);
    if old < 0 {
        let errno = unsafe { *__errno_location() };
        if errno == ESPIPE { return posix_error_ssize(ESPIPE); }
        return -1 as ssize_t;
    }
    if lseek(fd, offset, SEEK_SET) < 0 {
        let errno = unsafe { *__errno_location() };
        lseek_restore(fd, old);
        return posix_error_ssize(if errno == 0 { EINVAL } else { errno });
    }
    let n = write(fd, buf, count);
    lseek_restore(fd, old);
    n
}

#[no_mangle]
pub extern "C" fn readv(fd: c_int, iov: *const iovec, iovcnt: c_int) -> ssize_t {
    let mut total = 0 as ssize_t;
    for i in 0..iovcnt as isize {
        let v = unsafe { &*iov.offset(i) };
        let n = read(fd, v.iov_base, v.iov_len);
        if n < 0 { return if total > 0 { total } else { n }; }
        total += n;
        if n as size_t != v.iov_len { break; }
    }
    total
}

#[no_mangle]
pub extern "C" fn writev(fd: c_int, iov: *const iovec, iovcnt: c_int) -> ssize_t {
    let mut total = 0 as ssize_t;
    for i in 0..iovcnt as isize {
        let v = unsafe { &*iov.offset(i) };
        let n = write(fd, v.iov_base, v.iov_len);
        if n < 0 { return if total > 0 { total } else { n }; }
        total += n;
    }
    total
}

#[no_mangle]
pub extern "C" fn lstat(path: *const c_char, buf: *mut stat) -> c_int {
    fstatat(crate::api::AT_FDCWD, path, buf, crate::api::AT_SYMLINK_NOFOLLOW)
}

// ---------------------------------------------------------------------------
// Environment
// ---------------------------------------------------------------------------

#[no_mangle]
pub extern "C" fn setenv(name: *const c_char, value: *const c_char, overwrite: c_int) -> c_int {
    unsafe { syscall2(SYS_setenv, name as u64, value as u64) as c_int }
}

#[no_mangle]
pub extern "C" fn unsetenv(name: *const c_char) -> c_int {
    unsafe { syscall1(SYS_unsetenv, name as u64) as c_int }
}

#[no_mangle]
pub extern "C" fn getenv(name: *const c_char) -> *mut c_char {
    // 环境值最大 128 KiB；旧实现固定 256 字节，长值会被静默截断。
    // 先用 4 KiB，返回长度顶到缓冲上限就倍增重试。
    let mut cap = 4096usize;
    loop {
        let ptr = malloc(cap) as *mut c_char;
        if ptr.is_null() {
            return core::ptr::null_mut();
        }
        let ret = unsafe { syscall3(SYS_getenv, name as u64, ptr as u64, cap as u64) };
        if ret < 0 {
            unsafe { free(ptr as *mut u8) };
            return core::ptr::null_mut();
        }
        let len = ret as usize;
        if len + 1 < cap {
            return ptr;
        }
        unsafe { free(ptr as *mut u8) };
        if cap >= 128 * 1024 {
            return core::ptr::null_mut();
        }
        cap *= 2;
    }
}

#[no_mangle]
pub extern "C" fn gethostname(name: *mut c_char, len: size_t) -> c_int {
    if name.is_null() {
        return posix_error(EINVAL);
    }
    let mut buf = [0u8; 64];
    let n = crate::system::hostname_into(&mut buf);
    let copy_len = n.min(len.saturating_sub(1));
    unsafe {
        core::ptr::copy_nonoverlapping(buf.as_ptr() as *const c_char, name, copy_len);
        *name.add(copy_len) = 0 as c_char;
    }
    0
}

// ---------------------------------------------------------------------------
// getaddrinfo: numeric IPv4 and local-name resolver. DNS needs the future
// network stack, but this implementation is useful for local services and
// preserves the standard addrinfo allocation contract.
// ---------------------------------------------------------------------------

#[no_mangle]
pub extern "C" fn getaddrinfo(node: *const c_char, service: *const c_char,
                   hints: *const addrinfo, res: *mut *mut addrinfo) -> c_int {
    if res.is_null() { return EAI_SYSTEM; }
    unsafe { *res = core::ptr::null_mut(); }
    let (flags, family, socktype, protocol) = if hints.is_null() {
        (0, AF_UNSPEC, 0, 0)
    } else {
        unsafe { ((*hints).ai_flags, (*hints).ai_family, (*hints).ai_socktype, (*hints).ai_protocol) }
    };
    if flags & !AI_PASSIVE != 0 { return EAI_BADFLAGS; }
    if family != AF_UNSPEC && family != AF_INET { return EAI_FAMILY; }

    let mut port = 0u16;
    if !service.is_null() {
        let mut i = 0usize;
        loop {
            let ch = unsafe { *service.add(i) };
            if ch == 0 { break; }
            if ch < b'0' as c_char || ch > b'9' as c_char { return EAI_SERVICE; }
            let digit = (ch - b'0' as c_char) as u16;
            match port.checked_mul(10).and_then(|v| v.checked_add(digit)) {
                core::option::Option::Some(value) => port = value,
                core::option::Option::None => return EAI_SERVICE,
            }
            i += 1;
            if i > 5 { return EAI_SERVICE; }
        }
    }

    let addr = if node.is_null() {
        if flags & AI_PASSIVE != 0 { 0u32 } else { 0x7f00_0001 }
    } else if cstr_eq(node, b"localhost\0") {
        0x7f00_0001
    } else {
        match parse_ipv4(node) {
            core::option::Option::Some(value) => value,
            core::option::Option::None => return EAI_NONAME,
        }
    };

    let info = malloc(core::mem::size_of::<addrinfo>()) as *mut addrinfo;
    let socket_addr = malloc(core::mem::size_of::<sockaddr_in>()) as *mut sockaddr_in;
    if info.is_null() || socket_addr.is_null() {
        if !info.is_null() { free(info as *mut u8); }
        if !socket_addr.is_null() { free(socket_addr as *mut u8); }
        return EAI_MEMORY;
    }
    unsafe {
        core::ptr::write(socket_addr, sockaddr_in {
            sin_family: AF_INET as sa_family_t,
            sin_port: port.to_be(),
            sin_addr: in_addr { s_addr: addr.to_be() },
            sin_zero: [0; 8],
        });
        core::ptr::write(info, addrinfo {
            ai_flags: flags,
            ai_family: AF_INET,
            ai_socktype: socktype,
            ai_protocol: protocol,
            ai_addrlen: core::mem::size_of::<sockaddr_in>() as socklen_t,
            ai_addr: socket_addr as *mut sockaddr,
            ai_canonname: core::ptr::null_mut(),
            ai_next: core::ptr::null_mut(),
        });
        *res = info;
    }
    0
}

fn cstr_eq(value: *const c_char, expected: &[u8]) -> bool {
    for i in 0..expected.len() {
        if unsafe { *value.add(i) } != expected[i] as c_char { return false; }
    }
    true
}

fn parse_ipv4(value: *const c_char) -> core::option::Option<u32> {
    let mut octets = [0u8; 4];
    let mut part = 0usize;
    let mut current = 0u16;
    let mut digits = 0usize;
    for i in 0..16usize {
        let ch = unsafe { *value.add(i) };
        if ch == 0 || ch == b'.' as c_char {
            if digits == 0 || current > 255 || part >= 4 { return core::option::Option::None; }
            octets[part] = current as u8;
            part += 1;
            if ch == 0 {
                return if part == 4 {
                    core::option::Option::Some(u32::from_be_bytes(octets))
                } else {
                    core::option::Option::None
                };
            }
            current = 0;
            digits = 0;
        } else if ch >= b'0' as c_char && ch <= b'9' as c_char {
            current = current * 10 + (ch - b'0' as c_char) as u16;
            digits += 1;
            if digits > 3 { return core::option::Option::None; }
        } else {
            return core::option::Option::None;
        }
    }
    core::option::Option::None
}

#[no_mangle]
pub extern "C" fn freeaddrinfo(res: *mut addrinfo) {
    let mut current = res;
    while !current.is_null() {
        unsafe {
            let next = (*current).ai_next;
            free((*current).ai_addr as *mut u8);
            free(current as *mut u8);
            current = next;
        }
    }
}
#[no_mangle]
pub extern "C" fn gai_strerror(errcode: c_int) -> *const c_char {
    match errcode {
        EAI_BADFLAGS => b"invalid flags\0" as *const u8 as *const c_char,
        EAI_NONAME => b"name or service not known\0" as *const u8 as *const c_char,
        EAI_FAMILY => b"address family not supported\0" as *const u8 as *const c_char,
        EAI_SERVICE => b"service not supported\0" as *const u8 as *const c_char,
        EAI_MEMORY => b"out of memory\0" as *const u8 as *const c_char,
        _ => b"resolver failure\0" as *const u8 as *const c_char,
    }
}

#[no_mangle]
pub extern "C" fn socketpair(domain: c_int, type_: c_int, protocol: c_int, sv: *mut c_int) -> c_int {
    // std 的两个用途都要支持:SOCK_SEQPACKET(spawn 的 exec 错误握手,
    // Rust 1.8x 起)与 SOCK_STREAM(BinPipe/UnixStream::pair)。二者对
    // Forma 适配器而言都只是"一对 fd",用 pipe 实现;CLOEXEC/NONBLOCK
    // 旗标暂无内核语义,接受但忽略。
    const SOCK_SUPPORTED: c_int = SOCK_STREAM | SOCK_DGRAM | SOCK_SEQPACKET;
    if sv.is_null() || domain != AF_UNIX || protocol != 0 {
        return posix_error(EINVAL);
    }
    let base = type_ & !(SOCK_CLOEXEC | SOCK_NONBLOCK);
    // 存量修复:SOCK_SEQPACKET(5)=0b101 是独立类型常量而非位组合,
    // 旧 count_ones()==1 校验把它连同 std spawn 的 CLOEXEC 握手
    // socketpair 一起恒拒绝(用户态 EINVAL,无 syscall 可见)。
    if base != SOCK_STREAM && base != SOCK_DGRAM && base != SOCK_SEQPACKET
        || base & !SOCK_SUPPORTED != 0
    {
        return posix_error(EINVAL);
    }
    let mut fds = [-1; 2];
    let ret = unsafe { syscall1(SYS_pipe, fds.as_mut_ptr() as u64) };
    if ret < 0 { return posix_error((-ret) as c_int); }
    // SOCK_CLOEXEC：经 fcntl F_SETFD 写入内核 CAP_CLOEXEC 位。std spawn
    // 的握手 socketpair 依赖它——exec 后子进程写端自动关闭,父进程才能
    // 从握手管道读到 EOF;否则 spawn 在子进程存续期间永久阻塞。
    if type_ & SOCK_CLOEXEC != 0 {
        for f in fds {
            let _ = unsafe { fcntl(f, libc::F_SETFD, libc::FD_CLOEXEC) };
        }
    }
    unsafe { core::ptr::write(sv, fds[0]); core::ptr::write(sv.add(1), fds[1]); }
    0
}

// ---------------------------------------------------------------------------
// String utilities
// ---------------------------------------------------------------------------

// strlen 由 C 运行时层（third_party/freebsd/libc/string/strlen.c）提供：
// rustc 把 strlen 当运行时符号，Rust 侧定义既无法导出，也会和 C 定义冲突。
#[no_mangle]
pub extern "C" fn strnlen(s: *const c_char, maxlen: size_t) -> size_t {
    let mut len: size_t = 0;
    while len < maxlen {
        let c = unsafe { *s.add(len) };
        if c == 0 { break; }
        len += 1;
    }
    len
}

#[unsafe(no_mangle)]
pub extern "C" fn strerror_r(errnum: c_int, buf: *mut c_char, buflen: size_t) -> c_int {
    if buf.is_null() || buflen == 0 { return EINVAL; }
    // 与 strerror 共用同一张 errno 消息表(存量修复:此前恒 "FormaOS error")。
    let msg = crate::posix::error_message(errnum);
    let count = core::cmp::min(buflen as usize, msg.len());
    unsafe {
        core::ptr::copy_nonoverlapping(msg.as_ptr() as *const c_char, buf, count);
        *buf.add(count - 1) = 0;
    }
    0
}

// ---------------------------------------------------------------------------
// Process management
// ---------------------------------------------------------------------------

#[no_mangle]
pub extern "C" fn waitpid(pid: pid_t, status: *mut c_int, options: c_int) -> pid_t {
    wait4(pid, status, options, core::ptr::null_mut())
}

#[no_mangle]
pub extern "C" fn killpg(pgrp: pid_t, sig: c_int) -> c_int {
    kill(pgrp, sig)
}

#[no_mangle]
pub extern "C" fn setpgid(pid: pid_t, pgid: pid_t) -> c_int {
    unsafe { syscall2(SYS_setpgid, pid as u64, pgid as u64) as c_int }
}

#[no_mangle]
pub extern "C" fn getpgrp() -> pid_t {
    unsafe { syscall0(SYS_getpgrp) as pid_t }
}

#[no_mangle]
pub extern "C" fn getpgid(pid: pid_t) -> pid_t {
    unsafe { syscall1(SYS_getpgid, pid as u64) as pid_t }
}

#[no_mangle]
pub extern "C" fn getsid(pid: pid_t) -> pid_t {
    unsafe { syscall1(SYS_getsid, pid as u64) as pid_t }
}

#[no_mangle]
pub extern "C" fn tcgetpgrp(fd: c_int) -> pid_t {
    unsafe { syscall1(SYS_tcgetpgrp, fd as u64) as pid_t }
}

#[no_mangle]
pub extern "C" fn tcsetpgrp(fd: c_int, pgrp: pid_t) -> c_int {
    unsafe { syscall2(SYS_tcsetpgrp, fd as u64, pgrp as u64) as c_int }
}

/// Resize the mounted root filesystem (SYS_RESIZE=648).
#[no_mangle]
pub extern "C" fn redoxfs_resize(new_size: u64) -> c_long {
    unsafe { syscall1(crate::abi::SYS_RESIZE as c_ulong, new_size) as c_long }
}

/// FormaOS devmgr：按名查找共享内存段（name 需以 NUL 结尾）。
#[no_mangle]
pub extern "C" fn devmgr_lookup(name: *const c_char) -> c_long {
    unsafe { syscall1(SYS_devmgr_lookup, name as u64) as c_long }
}

/// FormaOS devmgr：映射共享内存段，返回用户虚拟地址。
#[no_mangle]
pub extern "C" fn devmgr_attach(shm: u64) -> c_long {
    unsafe { syscall1(SYS_devmgr_attach, shm) as c_long }
}

// 2026-10-21 符号统一：forma_system_write 与 system_write 是同义双胞胎
// (同一 SYS_SYSTEM_WRITE=743，仅多传一个被忽略的 0)，已删除前者；
// 调用方(init)统一走 system_write。
#[no_mangle]
pub extern "C" fn pty_alloc(path: *mut c_char, max_len: size_t, flags: c_uint) -> c_int {
    unsafe { syscall3(SYS_pty_alloc, path as u64, max_len as u64, flags as u64) as c_int }
}

// console_write(用户态 console 渲染入口)已上移至 fbconsole.rs:
// 架构(用户拍板 2026-10-09)字体渲染/字形 LRU/宽字符判定全在用户态,
// 本符号现为 fbconsole 的 UCR 渲染入口,不再透传内核维护 console。
// 旧 SYS_GLYPH_PUT/SYS_GLYPH_CLEAR(内核字形仓库)已随架构删除。
//
// 但"内核维护 console"这条路仍需要一个直通入口：fbconsole 在未接管时
// 返回 0（"请交给内核 console"），tty 需要据此兜底，否则显示只剩 fd1
// 一条路（0005 §12.84）。这里直接发 SYS_console_write。
#[no_mangle]
pub extern "C" fn console_write_kernel(buf: *const u8, len: usize) -> isize {
    unsafe { syscall2(SYS_console_write, buf as u64, len as u64) as isize }
}

/// 输入面:input_byte_pop — 弹出内核已解码的一个键盘字节（与 tty 同一份
/// 解码结果），队列空返回 -EAGAIN。GUI 会话用，避免用户态二次解码。
#[no_mangle]
pub extern "C" fn input_byte_pop() -> c_int {
    unsafe { syscall0(SYS_input_byte_pop) as c_int }
}

/// FormaOS 显示服务:fb_info — 48B 显示几何报告(布局见 abi 注释)。
#[no_mangle]
pub extern "C" fn fb_info(out: *mut u8, len: usize) -> c_int {
    unsafe { syscall2(SYS_fb_info, out as u64, len as u64) as c_int }
}

/// FormaOS 显示服务:fb_vblank — 合成器的显示时钟(24B: seq/period/next_ns)。
#[no_mangle]
pub extern "C" fn fb_vblank(out: *mut u8, len: usize, period_ns: u64) -> c_int {
    unsafe { syscall3(SYS_fb_vblank, out as u64, len as u64, period_ns) as c_int }
}

/// FormaOS 显示服务:fb_cursor_img — 换硬件光标位图(64×64 0xAARRGGBB)。
/// 返回 0 = 已换到平面;-1 = 没有硬件光标平面(退回软件 sprite)。
#[no_mangle]
pub extern "C" fn fb_cursor_img(buf: *const u8, len: usize, hot_x: u32, hot_y: u32) -> c_int {
    let packed = (hot_x as u64) | ((hot_y as u64) << 32);
    unsafe { syscall3(SYS_fb_cursor, buf as u64, len as u64, packed) as c_int }
}

/// FormaOS 显示服务:fb_cursor_move — 只搬硬件光标位置(不碰 scanout)。
#[no_mangle]
pub extern "C" fn fb_cursor_move(x: u32, y: u32, visible: u32) -> c_int {
    let packed_xy = (x as u64) | ((y as u64) << 32);
    unsafe { syscall2(SYS_fb_cursor_move, packed_xy, visible as u64) as c_int }
}

/// FormaOS 显示服务:fb_blit — 把用户态合成好的 u32 像素块写入
/// framebuffer(纯像素搬运;内核零字体知识)。
#[no_mangle]
pub extern "C" fn fb_blit(x: u32, y: u32, w: u32, h: u32, pixels: *const u32) -> c_int {
    let packed_xy = (x as u64) | ((y as u64) << 32);
    let packed_wh = (w as u64) | ((h as u64) << 32);
    unsafe { syscall3(SYS_fb_blit, packed_xy, packed_wh, pixels as u64) as c_int }
}

/// FormaOS 显示服务:fb_takeover — 用户态 console 渲染器接管显示
/// (内核 GPU 镜像/硬件光标/指针 sprite 停用)。独占:已归属其他
/// 进程返回 -16(EBUSY)。
#[no_mangle]
pub extern "C" fn fb_takeover() -> c_int {
    unsafe { syscall1(SYS_fb_takeover, 0) as c_int }
}

/// FormaOS 显示服务:fb_takeover_ex — `force != 0` 允许抢占现存属主。
/// 会话合成器(compd)用:文本渲染器(tty/fbconsole)懒接管后会一直占着
/// 显示,不抢占就只能等它退出。被抢占方的 fb_blit 之后返回 -16。
#[no_mangle]
pub extern "C" fn fb_takeover_ex(force: c_int) -> c_int {
    unsafe { syscall1(SYS_fb_takeover, force as u64) as c_int }
}

/// FormaOS 显示服务:fb_release — 接管方主动归还显示归属(字体
/// 加载失败回退内核维护 console 的路径);非属主调用为无害 no-op。
#[no_mangle]
pub extern "C" fn fb_release() -> c_int {
    unsafe { syscall1(SYS_fb_release, 0) as c_int }
}

/// FormaOS 显示服务:fb_snapshot — 导出内核 console cells 网格
/// (码点+attr,每格 8B,80*24 格)。接管方种子历史,接管不清屏。
#[no_mangle]
pub extern "C" fn fb_snapshot(out: *mut u8, len: usize) -> c_int {
    unsafe { syscall2(SYS_fb_snapshot, out as u64, len as u64) as c_int }
}

/// FormaOS 显示服务:fb_map — 把扫描输出的 DMA 后备缓冲映射进本进程。
/// 只有显示属主(已 `fb_takeover`)能拿到;返回用户 VA,失败 0/负 errno。
/// 拿到之后合成器直接把像素写进帧缓冲,不再需要 pack 缓冲 + fb_blit 搬运。
#[no_mangle]
pub extern "C" fn fb_map() -> usize {
    let r = unsafe { syscall1(SYS_fb_map, 0) };
    // syscall 层返回负 errno(补码):按有符号解释,负数一律当失败。
    if (r as i64) <= 0 { 0 } else { r as usize }
}

/// FormaOS 显示服务:fb_flush — 像素已经在 framebuffer 里,只把这块推给 GPU。
#[no_mangle]
pub extern "C" fn fb_flush(x: u32, y: u32, w: u32, h: u32) -> c_int {
    let packed_xy = (x as u64) | ((y as u64) << 32);
    let packed_wh = (w as u64) | ((h as u64) << 32);
    unsafe { syscall2(SYS_fb_flush, packed_xy, packed_wh) as c_int }
}

/// §6.23 真零拷贝：把客户端 shm 直接挂成 scanout 源。
/// `shm_fd` 是 `ipc_shm_create` 返回的 cap，`stride` 是行像素数。
#[no_mangle]
pub extern "C" fn scanout_bind(shm_fd: i64, stride: u32) -> c_int {
    unsafe { syscall2(SYS_scanout_bind, shm_fd as u64, stride as u64) as c_int }
}

/// 只把这块矩形从绑定的客户端缓冲推到宿主纹理（不读 framebuffer）。
#[no_mangle]
pub extern "C" fn scanout_flush(x: u32, y: u32, w: u32, h: u32) -> c_int {
    let packed_xy = (x as u64) | ((y as u64) << 32);
    let packed_wh = (w as u64) | ((h as u64) << 32);
    unsafe { syscall2(SYS_scanout_flush, packed_xy, packed_wh) as c_int }
}

/// 解绑：scanout 0 还给 framebuffer 资源（调用方随后必须整屏重画）。
#[no_mangle]
pub extern "C" fn scanout_unbind() -> c_int {
    unsafe { syscall0(SYS_scanout_unbind) as c_int }
}

/// §6.28 gbuf 三合一：`op=0` 把 `shm_fd` 挂成独立纹理（`wh` = `w|h<<32`、
/// `desc` = `stride|format<<32`），返回 rid（>0）；`op=1` 推矩形；
/// `op=2` 销毁。返回负数见 `abi::SYS_GBUF`。
#[no_mangle]
pub extern "C" fn gbuf(op: u32, a: u64, b: u64, c: u64) -> c_int {
    unsafe { syscall4(SYS_gbuf, op as u64, a, b, c) as c_int }
}

/// FormaOS 字体服务:font_warm — 预热 CJK 字体(16MB OTF 读盘+解析,
/// TCG 下分钟级)。tty 启动期调用一次,避免首个 CJK 字节到达时才
/// 懒加载导致 console 整体冻结(2026-10-09 cjkout 挂死根因)。
/// 返回 1=就绪,0=不可用(本会话回退内核 Terminus)。
#[no_mangle]
pub extern "C" fn font_warm() -> c_int {
    if crate::font::ensure_loaded() { 1 } else { 0 }
}

/// FormaOS pty：查询全部槽位状态到 buf（每槽 20B）。
#[no_mangle]
pub extern "C" fn pty_query(buf: *mut c_char, max_len: size_t) -> c_int {
    unsafe { syscall3(SYS_pty_query, buf as u64, max_len as u64, 0) as c_int }
}

/// FormaOS 设备层：用户态驱动注册（syscall 352）。class 见内核 DeviceClass
/// （0 console / 1 keyboard / 2 block / 3 display / 4 timer / 5 network /
/// 6 audio / 7 terminal）。成功返回稳定槽位（不复用）。
#[no_mangle]
pub extern "C" fn driver_register(name: *const c_char, class: c_uint) -> c_int {
    unsafe { syscall2(SYS_driver_register, name as u64, class as u64) as c_int }
}

/// FormaOS 设备层：驱动心跳（syscall 353）。仅注册者自身有效。
#[no_mangle]
pub extern "C" fn driver_heartbeat(slot: c_uint) -> c_int {
    unsafe { syscall1(SYS_driver_heartbeat, slot as u64) as c_int }
}

/// FormaOS 设备层：驱动状态更新（syscall 357）。
#[no_mangle]
pub extern "C" fn driver_set_state(slot: c_uint, state: c_uint) -> c_int {
    unsafe { syscall2(SYS_driver_set_state, slot as u64, state as u64) as c_int }
}
/// FormaOS 设备层：枚举内核设备表（syscall 351）。
#[no_mangle]
pub extern "C" fn devlist(buf: *mut u8, max: usize) -> i64 {
    unsafe { syscall2(SYS_devlist, buf as u64, max as u64) as i64 }
}

/// kmod 装载状态文本（syscall 812）。返回完整长度；`buf==0` 只查询长度。
#[no_mangle]
pub extern "C" fn kmod_status(buf: *mut u8, cap: usize) -> i64 {
    unsafe { syscall2(SYS_kmod_status, buf as u64, cap as u64) as i64 }
}

/// 运行时装载一个 kmod（syscall 813，root）。
#[no_mangle]
pub extern "C" fn kmod_load(name: *const c_char) -> c_int {
    unsafe { syscall1(SYS_kmod_load, name as u64) as c_int }
}

/// 运行时卸载一个空闲 kmod（syscall 814，root）。
#[no_mangle]
pub extern "C" fn kmod_unload(name: *const c_char) -> c_int {
    unsafe { syscall1(SYS_kmod_unload, name as u64) as c_int }
}

#[no_mangle]
pub extern "C" fn kmod_bind(device: *const c_char) -> c_int {
    unsafe { syscall1(SYS_kmod_bind, device as u64) as c_int }
}

#[no_mangle]
pub extern "C" fn kmod_unbind(device: *const c_char) -> c_int {
    unsafe { syscall1(SYS_kmod_unbind, device as u64) as c_int }
}

#[no_mangle]
pub extern "C" fn kmod_reset(device: *const c_char) -> c_int {
    unsafe { syscall1(SYS_kmod_reset, device as u64) as c_int }
}

/// FormaOS 设备层：读取设备事件队列（syscall 354）。
#[no_mangle]
pub extern "C" fn events(buf: *mut u8, max: usize) -> i64 {
    unsafe { syscall2(SYS_events, buf as u64, max as u64) as i64 }
}

/// FormaOS 设备层：查询驱动心跳年龄（syscall 355）。
#[no_mangle]
pub extern "C" fn hb_age(slot: u32) -> i64 {
    unsafe { syscall1(SYS_hb_age, slot as u64) as i64 }
}

/// FormaOS devmgr：按名创建共享内存段（syscall 358）。
#[no_mangle]
pub extern "C" fn shm_create(name: *const c_char, pages: u64) -> i64 {
    unsafe { syscall2(SYS_shm_create, name as u64, pages) as i64 }
}

/// FormaOS 服务：服务注册（syscall 361）。
#[no_mangle]
pub extern "C" fn svc_register(which: u64, shm: u64) -> i64 {
    unsafe { syscall2(SYS_svc_register, which, shm) as i64 }
}

/// FormaOS 服务：服务查询（syscall 362）。
#[no_mangle]
pub extern "C" fn svc_query(which: u64) -> i64 {
    unsafe { syscall1(SYS_svc_query, which) as i64 }
}


#[no_mangle]
pub extern "C" fn setsid() -> pid_t {
    // POSIX：失败返回 -1 并置 errno（内核直通是负 errno）。
    errno_wrap(unsafe { syscall0(SYS_setsid) }) as pid_t
}

#[no_mangle]
pub extern "C" fn execvp(file: *const c_char, argv: *const *const c_char) -> c_int {
    if file.is_null() || argv.is_null() { return posix_error(EINVAL); }
    let mut argv_len = 0usize;
    while !unsafe { (*argv.add(argv_len)).is_null() } { argv_len += 1; }
    let mut len = 0usize;
    while unsafe { *file.add(len) } != 0 { len += 1; }
    if len == 0 { return posix_error(ENOENT); }
    let has_slash = (0..len).any(|i| unsafe { *file.add(i) == b'/' as c_char });
    if has_slash {
        let ret = unsafe { syscall3(SYS_execve, file as u64, argv as u64, 0) };
        return posix_error((-ret) as c_int);
    }

    let mut path = [0u8; 4096];
    let path_name = b"PATH\0";
    let path_len = unsafe { syscall3(SYS_getenv, path_name.as_ptr() as u64, path.as_mut_ptr() as u64, path.len() as u64) };
    if path_len < 0 { return posix_error((-path_len) as c_int); }
    let path_len = path_len as usize;
    let mut start = 0usize;
    let mut saw_eacces = false;
    loop {
        let end = path[start..path_len].iter().position(|&b| b == b':')
            .map(|n| start + n).unwrap_or(path_len);
        let dir_len = end - start;
        // 空 PATH 分量 = 当前目录(POSIX):必须生成 "./prog" 而不是
        // "/prog"(后者是根目录下的绝对路径,execvp 会执行完全不同的
        // 程序——存量修复:此前 '.' 写在 0 又被 '/' 覆盖)。
        let prefix_len = if dir_len == 0 { 2 } else { dir_len + 1 };
        let total = prefix_len.saturating_add(len);
        if total + 1 <= 4096 {
            let mut candidate = [0u8; 4096];
            if dir_len == 0 {
                candidate[0] = b'.';
            } else {
                candidate[..dir_len].copy_from_slice(&path[start..end]);
            }
            candidate[prefix_len - 1] = b'/';
            for i in 0..len { candidate[prefix_len + i] = unsafe { *file.add(i) as u8 }; }
            candidate[total] = 0;
            let ret = unsafe { syscall3(SYS_execve, candidate.as_ptr() as u64, argv as u64, 0) };
            if ret == -(EACCES as i64) {
                saw_eacces = true;
            } else if ret == -(ENOEXEC as i64) {
                let mut shell_argv = [core::ptr::null::<c_char>(); 64];
                if argv_len + 2 > shell_argv.len() { return posix_error(E2BIG); }
                shell_argv[0] = b"/Apps/system/sh/sh\0".as_ptr() as *const c_char;
                shell_argv[1] = candidate.as_ptr() as *const c_char;
                for i in 1..argv_len {
                    shell_argv[i + 1] = unsafe { *argv.add(i) };
                }
                let ret = unsafe { syscall3(SYS_execve, shell_argv[0] as u64, shell_argv.as_ptr() as u64, 0) };
                return posix_error((-ret) as c_int);
            } else if ret != -(ENOENT as i64) && ret != -(ENOTDIR as i64) {
                return posix_error((-ret) as c_int);
            }
        }
        if end == path_len { break; }
        start = end + 1;
    }
    posix_error(if saw_eacces { EACCES } else { ENOENT })
}

#[no_mangle]
pub extern "C" fn signal(signum: c_int, handler: sig_t) -> sig_t {
    // 与 sigaction 同一条路径:旧处理函数由用户态缓存给出(H-74:内核
    // 返回的旧值被截断到 32 位,不能直接当 sig_t 用)。
    let act = sigaction {
        sa_sigaction: handler,
        sa_mask: sigset_t { __val: [0; 4] },
        sa_flags: 0,
        sa_restorer: core::option::Option::None,
    };
    let mut old: sigaction = unsafe { core::mem::zeroed() };
    if sigaction(signum, &act, &mut old) != 0 {
        return SIG_ERR;
    }
    old.sa_sigaction
}

#[no_mangle]
pub extern "C" fn chroot(path: *const c_char) -> c_int {
    let _ = path;
    posix_error(EPERM)
}

// ---------------------------------------------------------------------------
// pthread attribute stubs
// ---------------------------------------------------------------------------

#[no_mangle]
pub extern "C" fn pthread_attr_init(attr: *mut pthread_attr_t) -> c_int {
    // pthread_attr_t 在本 ABI 里是不透明 c_void(libc 侧零尺寸),真实
    // 属性值按对象地址记在旁路表里,绝不写调用方内存。
    pthread_attr_bind(attr as *mut c_void, PTHREAD_STACK_SIZE)
}
#[no_mangle]
pub extern "C" fn pthread_attr_destroy(attr: *mut pthread_attr_t) -> c_int {
    pthread_attr_unbind(attr as *mut c_void);
    0
}
#[no_mangle]
pub extern "C" fn pthread_attr_setstacksize(attr: *mut pthread_attr_t, stacksize: size_t) -> c_int {
    // 存量修复:此前恒返 0 并丢弃值(std 请求 >=256KiB 却拿到 64KiB)。
    // 现在真的存,并按 POSIX 用 EINVAL 拒绝过小/过大(要求页对齐由
    // 调用方负责:std 收到 EINVAL 会按页上取整后重试)。
    if attr.is_null() || stacksize < PTHREAD_STACK_MIN || stacksize > PTHREAD_STACK_MAX {
        return EINVAL;
    }
    pthread_attr_bind(attr as *mut c_void, stacksize)
}
#[no_mangle]
pub extern "C" fn pthread_attr_getstacksize(attr: *const pthread_attr_t, stacksize: *mut size_t) -> c_int {
    if stacksize.is_null() {
        return EINVAL;
    }
    unsafe { *stacksize = pthread_attr_stack_size(attr as *const c_void); }
    0
}

#[no_mangle]
pub extern "C" fn pthread_mutexattr_init(attr: *mut pthread_mutexattr_t) -> c_int { 0 }
#[no_mangle]
pub extern "C" fn pthread_mutexattr_destroy(attr: *mut pthread_mutexattr_t) -> c_int { 0 }
#[no_mangle]
pub extern "C" fn pthread_mutexattr_settype(attr: *mut pthread_mutexattr_t, type_: c_int) -> c_int { 0 }

#[no_mangle]
pub extern "C" fn pthread_condattr_init(attr: *mut pthread_condattr_t) -> c_int {
    if attr.is_null() { return EINVAL; }
    cond_side_bind(&COND_ATTR_TABLE, attr as usize, CLOCK_REALTIME);
    0
}
#[no_mangle]
pub extern "C" fn pthread_condattr_destroy(attr: *mut pthread_condattr_t) -> c_int {
    if attr.is_null() { return EINVAL; }
    cond_side_unbind(&COND_ATTR_TABLE, attr as usize);
    0
}
#[no_mangle]
pub extern "C" fn pthread_condattr_setclock(attr: *mut pthread_condattr_t, clock_id: clockid_t) -> c_int {
    if attr.is_null() { return EINVAL; }
    // POSIX 只允许 REALTIME/MONOTONIC；其余必须拒绝。存量实现无条件返回 0，
    // 于是 std 以为时钟是 MONOTONIC 而传 MONOTONIC 的 abstime，实现却按
    // REALTIME 比较 —— 超时因此永不触发（历史 asynctest 卡死点）。
    if clock_id != CLOCK_REALTIME && clock_id != CLOCK_MONOTONIC {
        return EINVAL;
    }
    cond_side_bind(&COND_ATTR_TABLE, attr as usize, clock_id as c_int);
    0
}

#[no_mangle]
pub extern "C" fn pthread_mutex_trylock(mutex: *mut pthread_mutex_t) -> c_int {
    // 存量修复:此前无条件返 0(获得锁)——所有调用者同时"持有"互斥锁,
    // 互斥完全失效。现与 pthread_mutex_lock 同一 CAS 语义,占用即 EBUSY。
    if mutex.is_null() { return EINVAL; }
    let lock = unsafe { atomic_u64_at(mutex) };
    match lock.compare_exchange(0, 1, core::sync::atomic::Ordering::Acquire,
                                core::sync::atomic::Ordering::Relaxed) {
        Ok(_) => 0,
        Err(_) => EBUSY,
    }
}
#[no_mangle]
pub extern "C" fn pthread_key_delete(key: pthread_key_t) -> c_int { 0 }
#[no_mangle]
pub extern "C" fn pthread_cond_timedwait(cond: *mut pthread_cond_t, mutex: *mut pthread_mutex_t,
                              abstime: *const timespec) -> c_int {
    if cond.is_null() || mutex.is_null() { return EINVAL; }
    if abstime.is_null() { return pthread_cond_wait(cond, mutex); }
    // abstime 的时钟基准由 pthread_condattr_setclock 决定（默认 REALTIME），
    // 直接交给内核按绝对截止阻塞 —— 不做 1ms 轮询、也不靠数值大小猜时钟。
    let clock = cond_side_get(&COND_CLOCK_TABLE, cond as usize);
    let sequence = unsafe { atomic_i32_at(cond as *mut c_int) };
    let observed = sequence.load(Ordering::Acquire);
    let result = pthread_mutex_unlock(mutex);
    if result != 0 { return result; }
    let mut rc: c_int = 0;
    while sequence.load(Ordering::Acquire) == observed {
        let op = if clock == CLOCK_REALTIME {
            FUTEX_WAIT_BITSET | FUTEX_PRIVATE_FLAG | FUTEX_CLOCK_REALTIME
        } else {
            FUTEX_WAIT_BITSET | FUTEX_PRIVATE_FLAG
        };
        rc = unsafe {
            syscall6(SYS_futex, cond as u64, op as u64, observed as u64,
                     abstime as u64, 0, FUTEX_BITSET_MATCH_ANY as u64) as c_int
        };
        // <0：到点(-ETIMEDOUT)或出错；其余是虚假唤醒，按同一绝对截止继续等。
        if rc < 0 { break; }
    }
    let lock = pthread_mutex_lock(mutex);
    if lock != 0 { return lock; }
    if rc == -ETIMEDOUT { return ETIMEDOUT; }
    0
}


// ---------------------------------------------------------------------------
// Forma 特有 / 内核直通(经 dynrt 同款封装, 供 sh/tty 使用)
// ---------------------------------------------------------------------------

/// getdents — 内核原始 dirent 流转换为 "名字\n" 列表(POSIX readdir 兼容封装)。
#[no_mangle]
pub extern "C" fn getdents(fd: c_int, buf: *mut c_char, count: size_t) -> ssize_t {
    let n = unsafe { syscall3(SYS_getdents64, fd as u64, buf as u64, count as u64) };
    if n <= 0 {
        return n as ssize_t;
    }
    let mut src = 0usize;
    let mut dst = 0usize;
    let raw = unsafe { core::slice::from_raw_parts_mut(buf as *mut u8, count) };
    while src + 19 <= n as usize {
        let reclen = u16::from_le_bytes([raw[src + 16], raw[src + 17]]) as usize;
        if reclen < 20 || src + reclen > n as usize {
            return -5;
        }
        let name_start = src + 19;
        let name_end = raw[name_start..src + reclen]
            .iter()
            .position(|&b| b == 0)
            .map(|i| name_start + i)
            .unwrap_or(src + reclen);
        let name_len = name_end - name_start;
        if dst + name_len + 1 > count {
            return -5;
        }
        raw.copy_within(name_start..name_end, dst);
        dst += name_len;
        raw[dst] = b'\n';
        dst += 1;
        src += reclen;
    }
    dst as ssize_t
}

/// vol_mount — 挂载 AHCI 数据盘到 /Volumes/diskN(root)。
#[no_mangle]
pub extern "C" fn vol_mount(disk: c_int) -> c_int {
    unsafe { syscall3(SYS_vol_mount, disk as u64, 0, 0) as c_int }
}

/// vol_umount — 按名卸载 /Volumes/<name>(root)。
#[no_mangle]
pub extern "C" fn vol_umount(name: *const c_char) -> c_int {
    unsafe { syscall3(SYS_vol_umount, name as u64, 0, 0) as c_int }
}

/// mkfs — 格式化数据盘(kind: b'x'=exFAT,0=FAT32;root)。
#[no_mangle]
pub extern "C" fn mkfs(disk: c_uint, kind: c_int) -> c_int {
    unsafe { syscall3(SYS_fs_mkfs, disk as u64, kind as u64, 0) as c_int }
}

/// vol_scan — USB 热插拔对账(devmgr 周期调用,root;进程上下文纪律)。
#[no_mangle]
pub extern "C" fn vol_scan() -> c_int {
    unsafe { syscall3(SYS_vol_scan, 0, 0, 0) as c_int }
}

/// pointer_poll — 取最新定位报表并渲染内核指针(devmgr 10ms 轮询)。
#[no_mangle]
pub extern "C" fn pointer_poll() -> c_int {
    unsafe { syscall3(SYS_pointer_poll, 0, 0, 0) as c_int }
}

// ---- 用户态驱动框架(UDRV;usbdrv 服务专用,root) ----

/// udrv_hid_read — 弹出一份原始 HID 报表(kind:1=键盘 2=鼠标)。
/// 返回 1=取到 0=无报表。
#[no_mangle]
pub extern "C" fn udrv_hid_read(kind: *mut u32, buf: *mut u8) -> c_int {
    unsafe { syscall3(SYS_udrv_hid_read, kind as u64, buf as u64, 0) as c_int }
}

/// udrv_dbg_print — 驱动调试串口(临时;root only)。
#[no_mangle]
pub extern "C" fn udrv_dbg_print(buf: *const u8, len: c_uint) -> c_int {
    unsafe { syscall3(SYS_udrv_dbg_print, buf as u64, len as u64, 0) as c_int }
}

/// udrv_input_inject — HID 解码注入内核输入路径。
/// kind:1=键盘(原始 Set-1 scancode 字节流) 2=鼠标(8B 绝对报表)。
#[no_mangle]
pub extern "C" fn udrv_input_inject(kind: c_uint, ptr: *const u8, len: usize) -> c_int {
    unsafe { syscall3(SYS_udrv_input_inject, kind as u64, ptr as u64, len as u64) as c_int }
}

/// vol_name — 查询卷挂载点名(不含 /Volumes/ 前缀;返回长度,-1 未登记)。
#[no_mangle]
pub extern "C" fn vol_name(disk: c_uint, buf: *mut c_char, max: usize) -> c_int {
    unsafe { syscall3(SYS_vol_name, disk as u64, buf as u64, max as u64) as c_int }
}

/// getenv_raw — 内核环境变量查询(key nul 结尾; 值写入 out, 返回长度)。
#[no_mangle]
pub extern "C" fn getenv_raw(name: *const c_char, out: *mut c_char, out_len: size_t) -> ssize_t {
    unsafe { syscall3(SYS_getenv, name as u64, out as u64, out_len as u64) as ssize_t }
}

/// system_write — 允许/禁止写串口(内核日志通道开关)。
#[no_mangle]
pub extern "C" fn system_write(enable: c_int) -> c_int {
    unsafe { syscall1(SYS_system_write, enable as u64) as c_int }
}

/// tty_col — 当前终端光标列(0 = 行首)。
#[no_mangle]
pub extern "C" fn tty_col() -> c_int {
    unsafe { syscall0(SYS_tty_col) as c_int }
}

/// tty_cols — 终端列数(TIOCGWINSZ;pty 默认 80)。取不到返回 0。
/// 注意与 tty_col(光标列)不是一回事:补全菜单必须用这个。
#[no_mangle]
pub extern "C" fn tty_cols() -> c_int {
    let mut ws = winsize { ws_row: 0, ws_col: 0, ws_xpixel: 0, ws_ypixel: 0 };
    let r = unsafe {
        ioctl(
            1,
            TIOCGWINSZ,
            &mut ws as *mut winsize as *mut core::ffi::c_void,
        )
    };
    if r == 0 && ws.ws_col > 0 {
        ws.ws_col as c_int
    } else {
        0
    }
}

/// poweroff — 关机。
#[no_mangle]
pub extern "C" fn poweroff() -> ! {
    unsafe { syscall0(SYS_reboot) };
    loop { core::hint::spin_loop() }
}

/// system_reboot — 系统复位(ACPI FADT reset → PCI 0xCF9 → 8042 → 三重故障)。
/// 与 POSIX `reboot(magic,magic1,cmd,...)` 分开命名,避免同一 no_mangle 符号冲突。
#[no_mangle]
pub extern "C" fn system_reboot() -> ! {
    unsafe { syscall1(SYS_reboot, 1) };
    loop { core::hint::spin_loop() }
}

/// swapout — 强制换出一轮压缩池, 返回本轮换出页数。
#[no_mangle]
pub extern "C" fn swapout() -> i32 {
    unsafe { syscall1(SYS_swapout, 0) as i32 }
}
// ===== forma IPC 原语封装（320-348）、ptrace(101)、sigrestorer(150)、sched(143-145) =====

/// port_create — 创建 IPC 端口（rt_class 实时类）。
#[no_mangle]
pub extern "C" fn udrv_pci_info(vendor: u32, device: u32, index: u32, out: *mut u8) -> i64 {
    unsafe {
        syscall4(
            abi::SYS_UDRV_PCI_INFO as c_ulong,
            vendor as u64,
            device as u64,
            index as u64,
            out as u64,
        )
    }
}

#[no_mangle]
pub extern "C" fn udrv_domain_create(bdf: u32) -> i64 {
    udrv_domain_create_ex(bdf, 0)
}

/// `flags & 1` = 独立 IOVA（需同时协商 VIRTIO_F_ACCESS_PLATFORM）。
#[no_mangle]
pub extern "C" fn udrv_domain_create_ex(bdf: u32, flags: u32) -> i64 {
    unsafe { syscall2(abi::SYS_UDRV_DOMAIN_CREATE as c_ulong, bdf as u64, flags as u64) }
}

/// 设备所有权：devmgr 写策略（root），驱动 claim，owner/root release。
#[no_mangle]
pub extern "C" fn udrv_device_grant(bdf: u32, driver: *const c_char) -> i64 {
    unsafe { syscall2(abi::SYS_UDRV_DEVICE_GRANT as c_ulong, bdf as u64, driver as u64) }
}

#[no_mangle]
pub extern "C" fn udrv_device_claim(bdf: u32) -> i64 {
    unsafe { syscall1(abi::SYS_UDRV_DEVICE_CLAIM as c_ulong, bdf as u64) }
}

#[no_mangle]
pub extern "C" fn udrv_device_release(bdf: u32) -> i64 {
    unsafe { syscall1(abi::SYS_UDRV_DEVICE_RELEASE as c_ulong, bdf as u64) }
}

/// 热插拔授权：按 PCI 基类给该类所有设备写策略（devmgr bind 用）。
#[no_mangle]
pub extern "C" fn udrv_device_grant_class(pci_class: u32, driver: *const c_char) -> i64 {
    unsafe {
        syscall2(
            abi::SYS_UDRV_DEVICE_GRANT_CLASS as c_ulong,
            pci_class as u64,
            driver as u64,
        )
    }
}

/// DMA 生命周期：free 撤用户映射 + 域映射 + 还帧；sync 在 x86 上为空操作。
#[no_mangle]
pub extern "C" fn udrv_dma_free(va: u64, pages: u64) -> i64 {
    unsafe { syscall2(abi::SYS_UDRV_DMA_FREE as c_ulong, va, pages) }
}

#[no_mangle]
pub extern "C" fn udrv_dma_sync(va: u64, pages: u64) -> i64 {
    unsafe { syscall2(abi::SYS_UDRV_DMA_SYNC as c_ulong, va, pages) }
}

#[no_mangle]
pub extern "C" fn udrv_mmio_map(bdf: u32, bar: u32, len: u64) -> i64 {
    unsafe {
        syscall3(
            abi::SYS_UDRV_MMIO_MAP as c_ulong,
            bdf as u64,
            bar as u64,
            len,
        )
    }
}

#[no_mangle]
pub extern "C" fn udrv_dma_alloc(pages: u64, bdf: u32, va: *mut u64, iova: *mut u64) -> i64 {
    unsafe {
        syscall4(
            abi::SYS_UDRV_DMA_ALLOC as c_ulong,
            pages,
            bdf as u64,
            va as u64,
            iova as u64,
        )
    }
}

#[no_mangle]
pub extern "C" fn udrv_irq_subscribe(bdf: u32, port_fd: i64) -> i64 {
    unsafe {
        syscall2(
            abi::SYS_UDRV_IRQ_SUBSCRIBE as c_ulong,
            bdf as u64,
            port_fd as u64,
        )
    }
}

#[no_mangle]
pub extern "C" fn udrv_pci_cfg_read(bdf: u32, off: u32, width: u32) -> i64 {
    unsafe {
        syscall3(
            abi::SYS_UDRV_PCI_CFG_READ as c_ulong,
            bdf as u64,
            off as u64,
            width as u64,
        )
    }
}

#[no_mangle]
pub extern "C" fn udrv_pci_cfg_write(bdf: u32, off: u32, width: u32, value: u32) -> i64 {
    unsafe {
        syscall4(
            abi::SYS_UDRV_PCI_CFG_WRITE as c_ulong,
            bdf as u64,
            off as u64,
            width as u64,
            value as u64,
        )
    }
}

#[no_mangle]
pub extern "C" fn net_res_deliver(ptr: *const u8, len: usize) -> i64 {
    unsafe { syscall2(abi::SYS_NET_RES_DELIVER as c_ulong, ptr as u64, len as u64) }
}

#[no_mangle]
pub extern "C" fn port_create(rt_class: u32) -> i64 {
    unsafe { syscall1(SYS_port_create, rt_class as u64) }
}

/// port_send — 发送消息（可携带权能）。
#[no_mangle]
pub extern "C" fn port_send(cap: i64, msg: *const u8, msg_len: usize, caps: *const u32, caps_len: usize) -> i64 {
    unsafe { syscall5(SYS_port_send, cap as u64, msg as u64, msg_len as u64, caps as u64, caps_len as u64) }
}

/// port_recv_timeout — 带超时接收（毫秒；0 = tryrecv；超时返 EAGAIN）。
#[no_mangle]
pub extern "C" fn port_recv_timeout(cap: i64, buf: *mut u8, buf_len: usize, caps: *mut u32, caps_len: usize, timeout_ms: u32) -> i64 {
    unsafe { syscall6(SYS_port_recv_timeout, cap as u64, buf as u64, buf_len as u64, caps as u64, caps_len as u64, timeout_ms as u64) }
}

/// ns_watch — 注册 namespace watch 端口（ns_filter=0 关注全部）。
#[no_mangle]
pub extern "C" fn ns_watch(watch_cap: i64, ns_filter: u32) -> i32 {
    unsafe { syscall2(SYS_ns_watch, watch_cap as u64, ns_filter as u64) as i32 }
}

/// ns_set_info — 设置服务条目类别与元数据。
#[no_mangle]
pub extern "C" fn ns_set_info(ns_cap: i64, name: *const c_char, kind: u32, meta: *const u8, meta_len: usize) -> i32 {
    unsafe { syscall5(SYS_ns_set_info, ns_cap as u64, name as u64, kind as u64, meta as u64, meta_len as u64) as i32 }
}

/// shm_resize — 调整共享内存区大小（无映射时允许；增长拷贝/缩短截尾）。
#[no_mangle]
pub extern "C" fn shm_resize(shm_cap: i64, new_size: u64) -> i32 {
    unsafe { syscall2(SYS_shm_resize, shm_cap as u64, new_size) as i32 }
}

/// blk_flush — 块层 flush(回写 + 设备 FLUSH)。
#[no_mangle]
pub extern "C" fn blk_flush() -> i64 {
    unsafe { syscall1(SYS_blk_flush, 0) }
}

/// snap_create — 创建块级快照,返回快照 id(负数 = errno)。
#[no_mangle]
pub extern "C" fn snap_create() -> i64 {
    unsafe { syscall1(SYS_snap_create, 0) }
}

/// snap_list — 列出活跃快照 id(每 id 8 字节 LE),返回个数。
#[no_mangle]
pub extern "C" fn snap_list(buf: *mut u8, max: usize) -> i64 {
    unsafe { syscall2(SYS_snap_list, buf as u64, max as u64) }
}

/// snap_restore — 恢复快照(整树回滚 + FS 重挂载)。
#[no_mangle]
pub extern "C" fn snap_restore(id: u64) -> i64 {
    unsafe { syscall1(SYS_snap_restore, id) }
}

/// snap_delete — 删除快照。
#[no_mangle]
pub extern "C" fn snap_delete(id: u64) -> i64 {
    unsafe { syscall1(SYS_snap_delete, id) }
}

/// ioq_submit — IOQ 统一提交原语（批量控制操作 + CQE 完成端口）。
#[no_mangle]
pub extern "C" fn ioq_submit(ops_ptr: u64, count: u32, cqe_port_fd: u32) -> i64 {
    unsafe { syscall3(SYS_ioq_submit, ops_ptr, count as u64, cqe_port_fd as u64) }
}

/// port_recv — 阻塞接收消息（可接收权能）。
#[no_mangle]
pub extern "C" fn port_recv(cap: i64, buf: *mut u8, buf_len: usize, caps: *mut u32, caps_len: usize) -> i64 {
    unsafe { syscall5(SYS_port_recv, cap as u64, buf as u64, buf_len as u64, caps as u64, caps_len as u64) }
}

/// port_peer — 最近一次出队消息的发送者 pid（写 `out`）。共享服务端口
/// 上按消息区分客户端用:受理完一条消息立刻读回，得到的就是它的发送者。
#[no_mangle]
pub extern "C" fn port_peer(cap: i64, out: *mut u32) -> c_int {
    unsafe { syscall2(SYS_port_peer, cap as u64, out as u64) as c_int }
}

/// port_tryrecv — 非阻塞接收（无消息返回 -EAGAIN）。
#[no_mangle]
pub extern "C" fn port_tryrecv(cap: i64, buf: *mut u8, buf_len: usize) -> i64 {
    unsafe { syscall3(SYS_port_tryrecv, cap as u64, buf as u64, buf_len as u64) }
}

/// port_setopt — 端口选项。
#[no_mangle]
pub extern "C" fn port_setopt(cap: i64, opt: u32) -> i64 {
    unsafe { syscall2(SYS_port_setopt, cap as u64, opt as u64) }
}

/// port_accept — 接受连接。
#[no_mangle]
pub extern "C" fn port_accept(cap: i64, out_ptr: u64) -> i64 {
    unsafe { syscall2(SYS_port_accept, cap as u64, out_ptr) }
}

/// port_poll — 查询端口就绪。
#[no_mangle]
pub extern "C" fn port_poll(cap: i64) -> i64 {
    unsafe { syscall1(SYS_port_poll, cap as u64) }
}

/// sig_create — 创建信号量（init 初始计数）。
#[no_mangle]
pub extern "C" fn sig_create(init: u32) -> i64 {
    unsafe { syscall1(SYS_signal_create, init as u64) }
}

/// sig_post — 信号量 V 操作。
#[no_mangle]
pub extern "C" fn sig_post(cap: i64) -> i64 {
    unsafe { syscall1(SYS_signal_post, cap as u64) }
}

/// sig_trywait — 信号量 P 操作（非阻塞）。
#[no_mangle]
pub extern "C" fn sig_trywait(cap: i64) -> i64 {
    unsafe { syscall1(SYS_signal_trywait, cap as u64) }
}

/// ipc_shm_create — 创建 IPC 共享内存对象（size 字节）。
#[no_mangle]
pub extern "C" fn ipc_shm_create(size: usize) -> i64 {
    unsafe { syscall1(SYS_shm_create_ipc, size as u64) }
}

/// ipc_shm_map — 映射 IPC 共享内存。
#[no_mangle]
pub extern "C" fn ipc_shm_map(cap: i64) -> i64 {
    unsafe { syscall1(SYS_shm_map, cap as u64) }
}

/// ipc_shm_unmap — 解除映射。
#[no_mangle]
pub extern "C" fn ipc_shm_unmap(cap: i64) -> i64 {
    unsafe { syscall1(SYS_shm_unmap, cap as u64) }
}

/// ipc_shm_get_attrs — 查询共享内存属性。
#[no_mangle]
pub extern "C" fn ipc_shm_get_attrs(cap: i64, out: *mut u8) -> i64 {
    unsafe { syscall2(SYS_shm_get_attrs, cap as u64, out as u64) }
}

/// ipc_shm_create_ex — 创建共享内存（带属性）。
#[no_mangle]
pub extern "C" fn ipc_shm_create_ex(size: usize, attrs: u32) -> i64 {
    unsafe { syscall2(SYS_shm_create_ex, size as u64, attrs as u64) }
}

/// ipc_shm_attrs_ex — 查询扩展属性。
#[no_mangle]
pub extern "C" fn ipc_shm_attrs_ex(cap: i64, out: *mut u8) -> i64 {
    unsafe { syscall2(SYS_shm_attrs_ex, cap as u64, out as u64) }
}

/// ns_create — 创建命名空间（name 指针或 NULL 匿名）。
#[no_mangle]
pub extern "C" fn ns_create(name: *const u8) -> i64 {
    unsafe { syscall1(SYS_ns_create, name as u64) }
}

/// ns_register — 在命名空间注册端口。
#[no_mangle]
pub extern "C" fn ns_register(ns: i64, port_cap: i64) -> i64 {
    unsafe { syscall2(SYS_ns_register, ns as u64, port_cap as u64) }
}

/// ns_lookup — 按名查找端口。
#[no_mangle]
pub extern "C" fn ns_lookup(name: *const u8, out_cap: *mut u32) -> i64 {
    unsafe { syscall2(SYS_ns_lookup, name as u64, out_cap as u64) }
}

/// ns_list — 枚举命名空间条目。
#[no_mangle]
pub extern "C" fn ns_list(buf: *mut u8, len: usize) -> i64 {
    unsafe { syscall2(SYS_ns_list, buf as u64, len as u64) }
}

/// ns_unregister — 注销命名空间。
#[no_mangle]
pub extern "C" fn ns_unregister(ns_cap: i64) -> i64 {
    unsafe { syscall1(SYS_ns_unregister, ns_cap as u64) }
}

/// ns_register_named — 在指定命名空间内按名注册端口。
#[no_mangle]
pub extern "C" fn ns_register_named(ns: i64, name: *const u8, port: i64) -> i64 {
    unsafe { syscall3(SYS_ns_register_n, ns as u64, name as u64, port as u64) }
}

/// ns_lookup_in — 在指定命名空间内按名查找。
#[no_mangle]
pub extern "C" fn ns_lookup_in(ns: i64, name: *const u8, out: *mut u32) -> i64 {
    unsafe { syscall3(SYS_ns_lookup_in, ns as u64, name as u64, out as u64) }
}

/// cap_close — 关闭权能。
#[no_mangle]
pub extern "C" fn cap_close(cap: i64) -> i64 {
    unsafe { syscall1(SYS_cap_close, cap as u64) }
}

/// cap_clone — 复制权能。
#[no_mangle]
pub extern "C" fn cap_clone(cap: i64) -> i64 {
    unsafe { syscall1(SYS_cap_clone, cap as u64) }
}

/// cap_get_type — 查询权能类型。
#[no_mangle]
pub extern "C" fn cap_get_type(cap: i64) -> i64 {
    unsafe { syscall1(SYS_cap_get_type, cap as u64) }
}

/// cap_clone_rights — 按权限集复制权能。
#[no_mangle]
pub extern "C" fn cap_clone_rights(cap: i64, rights: u32) -> i64 {
    unsafe { syscall2(SYS_cap_clone_r, cap as u64, rights as u64) }
}

#[no_mangle]
pub extern "C" fn cap_query(cap: i64, out: *mut c_void) -> c_int {
    errno_wrap(unsafe { syscall2(SYS_cap_query, cap as u64, out as u64) }) as c_int
}

#[no_mangle]
pub extern "C" fn cap_restrict(cap: i64, rights: u32) -> c_int {
    errno_wrap(unsafe { syscall2(SYS_cap_restrict, cap as u64, rights as u64) }) as c_int
}

#[no_mangle]
pub extern "C" fn cap_grant(cap: i64, pid: c_int, out: *mut c_int) -> c_int {
    errno_wrap(unsafe { syscall3(SYS_cap_grant, cap as u64, pid as u64, out as u64) }) as c_int
}

#[no_mangle]
pub extern "C" fn cap_transfer(cap: i64, pid: c_int, out: *mut c_int) -> c_int {
    errno_wrap(unsafe { syscall3(SYS_cap_transfer, cap as u64, pid as u64, out as u64) }) as c_int
}

#[no_mangle]
pub extern "C" fn cap_revoke(cap: i64) -> c_int {
    errno_wrap(unsafe { syscall1(SYS_cap_revoke, cap as u64) }) as c_int
}

#[no_mangle]
pub extern "C" fn sandbox_create(flags: u32, max_fds: u32) -> c_int {
    errno_wrap(unsafe { syscall2(SYS_sandbox_create, flags as u64, max_fds as u64) }) as c_int
}

#[no_mangle]
pub extern "C" fn sandbox_enter(token: c_int) -> c_int {
    errno_wrap(unsafe { syscall1(SYS_sandbox_enter, token as u64) }) as c_int
}

#[no_mangle]
pub extern "C" fn sandbox_set_policy(token: c_int, flags: u32, max_fds: u32) -> c_int {
    errno_wrap(unsafe {
        syscall3(SYS_sandbox_set_policy, token as u64, flags as u64, max_fds as u64)
    }) as c_int
}

#[no_mangle]
pub extern "C" fn sandbox_query_policy(token: c_int, out: *mut c_void) -> c_int {
    errno_wrap(unsafe { syscall2(SYS_sandbox_query, token as u64, out as u64) }) as c_int
}

#[no_mangle]
pub extern "C" fn audit_open(flags: u32) -> c_int {
    errno_wrap(unsafe { syscall1(SYS_audit_open, flags as u64) }) as c_int
}

#[no_mangle]
pub extern "C" fn audit_read(buf: *mut c_void, len: size_t) -> ssize_t {
    errno_wrap(unsafe { syscall2(SYS_audit_read, buf as u64, len as u64) }) as ssize_t
}

#[no_mangle]
pub extern "C" fn audit_set_filter(mask: u32) -> c_int {
    errno_wrap(unsafe { syscall1(SYS_audit_set_filter, mask as u64) }) as c_int
}

#[no_mangle]
pub extern "C" fn privilege_drop(flags: u32) -> c_int {
    errno_wrap(unsafe { syscall1(SYS_privilege_drop, flags as u64) }) as c_int
}

#[no_mangle]
pub extern "C" fn cred_get(out: *mut c_void) -> c_int {
    errno_wrap(unsafe { syscall1(SYS_cred_get, out as u64) }) as c_int
}

/// ptrace — 进程跟踪原语。
#[no_mangle]
pub extern "C" fn ptrace(request: u64, pid: u64, addr: u64, data: u64) -> i64 {
    unsafe { syscall4(SYS_ptrace, request, pid, addr, data) }
}

/// sigrestorer — 注册信号恢复蹦床。
#[no_mangle]
pub extern "C" fn sigrestorer(addr: u64) -> i32 {
    unsafe { syscall1(SYS_sigrestorer, addr) as i32 }
}

/// sched_setscheduler — 设置调度策略与优先级（POSIX sched_param 首字段即优先级）。
#[no_mangle]
/// SCHED_SPORADIC：扩展参数（24 字节）走同一内核入口。
#[no_mangle]
pub extern "C" fn sched_setscheduler_sporadic(
    pid: c_int,
    policy: c_int,
    param: *const sparam,
) -> c_int {
    if param.is_null() {
        return posix_error(EINVAL);
    }
    errno_wrap(unsafe { syscall3(SYS_sched_setscheduler, pid as u64, policy as u64, param as u64) })
        as c_int
}

#[no_mangle]
pub extern "C" fn sched_setscheduler(pid: c_int, policy: c_int, param: *const c_int) -> c_int {
    unsafe { syscall3(SYS_sched_setscheduler, pid as u64, policy as u64, param as u64) as c_int }
}

/// sched_getscheduler — 查询调度策略。
#[no_mangle]
pub extern "C" fn sched_getscheduler(pid: c_int) -> c_int {
    unsafe { syscall1(SYS_sched_getscheduler, pid as u64) as c_int }
}

/// sched_getparam — 查询调度参数。
#[no_mangle]
pub extern "C" fn sched_getparam(pid: c_int, param: *mut c_int) -> c_int {
    unsafe { syscall2(SYS_sched_getparam, pid as u64, param as u64) as c_int }
}

// 2026-10-21 符号精简：send_with_reply/rpc_inner(Phase B 同步 RPC 便捷
// 封装)零调用者，已删除；sysmgr 需要时按 RecordHeader 协议直接走
// port_send/port_recv_timeout 组合即可。

// -----------------------------------------------------------------------
// Phase P：内核统计/单进程查询（sysmgr 服务 /proc 数据面用）
// -----------------------------------------------------------------------

/// kstat — 内核全局统计快照（40B：mem_total_kb/mem_free_kb/
/// idle_ticks/ctx_switches/uptime_secs，各 u64 LE）。0 = 成功。
#[no_mangle]
pub extern "C" fn kstat(out: *mut u8) -> i32 {
    unsafe { syscall1(SYS_kstat, out as u64) as i32 }
}

/// proc_info — 单进程结构化查询（root-only；184B 记录见 ABI 注释）。
#[no_mangle]
pub extern "C" fn proc_info(pid: u32, out: *mut u8) -> i32 {
    unsafe { syscall2(SYS_proc_info, pid as u64, out as u64) as i32 }
}

/// proc_env — 单进程环境块拷贝（root-only），返回字节数。
#[no_mangle]
pub extern "C" fn proc_env(pid: u32, out: *mut u8, out_len: usize) -> i32 {
    unsafe { syscall3(SYS_proc_env, pid as u64, out as u64, out_len as u64) as i32 }
}

/// rtc_read — 读 CMOS RTC（20B "YYYY-MM-DD HH:MM:SS\n"，661）。
#[no_mangle]
pub extern "C" fn rtc_read(buf: *mut u8, buf_len: usize) -> i32 {
    unsafe { syscall2(SYS_rtc_read, buf as u64, buf_len as u64) as i32 }
}

/// ns_list_ex — 列出服务条目（含 kind/port/meta，128B/条），返回条数。
#[no_mangle]
pub extern "C" fn ns_list_ex(buf: *mut u8, buf_len: usize) -> i32 {
    unsafe { syscall2(SYS_ns_list_ex, buf as u64, buf_len as u64) as i32 }
}

/// port_create_ex — 扩展创建（flags 位 0 = 抢占式并发流，root-only）。
#[no_mangle]
pub extern "C" fn port_create_ex(rt_class: u32, flags: u32) -> i64 {
    unsafe { syscall2(SYS_port_create_ex, rt_class as u64, flags as u64) }
}

/// port_send_ex — 按带发送（band>0 需 root 且端口为抢占式）。
#[no_mangle]
pub extern "C" fn port_send_ex(cap: i64, msg: *const u8, msg_len: usize, caps: *const u32, caps_len: usize, band: u32) -> i64 {
    unsafe { syscall6(SYS_port_send_ex, cap as u64, msg as u64, msg_len as u64, caps as u64, caps_len as u64, band as u64) }
}
