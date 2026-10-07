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
    .global __forma_pthread_start
__forma_pthread_start:
    mov rdi, [rsp]
    and rsp, -16
    call __forma_pthread_start_inner
1:
    pause
    jmp 1b
"#);

unsafe extern "C" {
    fn __forma_pthread_start();
}

// The Unix std PAL expects these process-wide C symbols. Forma keeps the
// environment in the kernel; this exported pointer is the ABI placeholder
// until a caller needs a directly mutable environ vector.
#[unsafe(no_mangle)]
pub static mut environ: *mut *mut c_char = core::ptr::null_mut();

// uutils pulls these C math entry points through num-bigint/bigdecimal. Keep
// the small target-side implementation self-contained instead of linking a
// host math library.
fn forma_log2(x: f64) -> f64 {
    if x <= 0.0 { return f64::NAN; }
    let bits = x.to_bits();
    let exponent = ((bits >> 52) & 0x7ff) as i32 - 1023;
    let mantissa = f64::from_bits((bits & ((1u64 << 52) - 1)) | (1023u64 << 52));
    let z = (mantissa - 1.0) / (mantissa + 1.0);
    let z2 = z * z;
    let ln_m = 2.0 * z * (1.0 + z2 / 3.0 + z2 * z2 / 5.0 + z2 * z2 * z2 / 7.0);
    exponent as f64 + ln_m / core::f64::consts::LN_2
}

fn forma_exp2(x: f64) -> f64 {
    if x.is_nan() { return x; }
    let n = x as i32;
    let frac = x - n as f64;
    let mut term = 1.0;
    let mut sum = 1.0;
    let ln2 = core::f64::consts::LN_2 * frac;
    for i in 1..12 { term *= ln2 / i as f64; sum += term; }
    sum * f64::from_bits(((n + 1023) as u64) << 52)
}

fn forma_exp(x: f64) -> f64 {
    // exp(x) = 2^(x / ln(2)); keep the implementation self-contained so
    // Forma binaries do not acquire a host libm dependency.
    forma_exp2(x / core::f64::consts::LN_2)
}

fn forma_log(x: f64) -> f64 {
    forma_log2(x) * core::f64::consts::LN_2
}

#[unsafe(no_mangle)]
pub extern "C" fn exp(x: c_double) -> c_double { forma_exp(x) }

#[unsafe(no_mangle)]
pub extern "C" fn log(x: c_double) -> c_double { forma_log(x) }

#[unsafe(no_mangle)]
pub extern "C" fn log2(x: c_double) -> c_double { forma_log2(x) }

#[unsafe(no_mangle)]
pub extern "C" fn log10(x: c_double) -> c_double { forma_log2(x) * core::f64::consts::LOG10_2 }

#[unsafe(no_mangle)]
pub extern "C" fn exp2(x: c_double) -> c_double { forma_exp2(x) }

#[unsafe(no_mangle)]
pub extern "C" fn pow(x: c_double, y: c_double) -> c_double { forma_exp2(y * forma_log2(x)) }

// ---------------------------------------------------------------------------
// Raw syscall wrappers
// ---------------------------------------------------------------------------

#[inline(always)]
unsafe fn syscall0(nr: c_ulong) -> i64 {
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
unsafe fn syscall1(nr: c_ulong, a: u64) -> i64 {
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
unsafe fn syscall5(nr: c_ulong, a: u64, b: u64, c: u64, d: u64, e: u64) -> i64 {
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
unsafe fn syscall6(nr: c_ulong, a: u64, b: u64, c: u64, d: u64, e: u64, f: u64) -> i64 {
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
// POSIX 兼容层：内核 VFS 已无 /dev 概念。open("/dev/pts/N") 在此处拦截，
// 解析出 N 后转调 SYS_pty_open_slave，其他路径走 SYS_open。
#[no_mangle]
pub unsafe extern "C" fn open(path: *const c_char, flag: c_int, _: ...) -> c_int {
    let mode: u64;
    unsafe { core::arch::asm!("mov {}, rdx", out(reg) mode, options(nostack, nomem, preserves_flags)); }
    if !path.is_null() {
        let p = unsafe { core::ffi::CStr::from_ptr(path) };
        if let Some(idx) = parse_pts_path(p.to_bytes()) {
            let ret = unsafe { syscall2(SYS_pty_open_slave, idx as u64, flag as u64) as c_int };
            if ret < 0 { posix_error(-ret) } else { ret }
        } else {
            let ret = unsafe { syscall3(SYS_open, path as u64, flag as u64, mode) as c_int };
            if ret < 0 { posix_error(-ret) } else { ret }
        }
    } else {
        let ret = unsafe { syscall3(SYS_open, path as u64, flag as u64, mode) as c_int };
        if ret < 0 { posix_error(-ret) } else { ret }
    }
}

// ---- 64-bit off_t 别名（Linux gnu ABI：x86_64 上 *64 ≡ 非 *64）----
// Rust std（os=forma, env=gnu）按 Linux gnu 分支调用 open64/fstat64/lseek64 等，
// 这些符号必须由运行期库提供；语义与现有 64 位实现完全一致，直接委托。
// 非 variadic open 别名：fork 子进程的 variadic libc 调用存在参数丢失
// 问题（flags 寄存器在子进程首次 syscall 时为 0），固定 3 参 ABI 绕开。
#[no_mangle]
pub unsafe extern "C" fn open3(path: *const c_char, flags: c_int, mode: c_uint) -> c_int {
    open(path, flags, mode as c_int)
}
#[no_mangle]
pub unsafe extern "C" fn open64(path: *const c_char, flag: c_int, _: ...) -> c_int {
    open(path, flag)
}
#[no_mangle]
pub unsafe extern "C" fn openat64(dirfd: c_int, path: *const c_char, flag: c_int, _: ...) -> c_int {
    openat(dirfd, path, flag)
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
#[no_mangle]
pub unsafe extern "C" fn openat(dirfd: c_int, path: *const c_char, flag: c_int, _: ...) -> c_int {
    let mode: u64;
    unsafe { core::arch::asm!("mov {}, rcx", out(reg) mode, options(nostack, nomem, preserves_flags)); }
    // openat(AT_FDCWD, "/dev/pts/N") ≡ open("/dev/pts/N")：同样拦截翻译。
    if dirfd == -100 && !path.is_null() {
        let p = unsafe { core::ffi::CStr::from_ptr(path) };
        if let Some(idx) = parse_pts_path(p.to_bytes()) {
            let ret = unsafe { syscall2(SYS_pty_open_slave, idx as u64, flag as u64) as c_int };
            if ret < 0 { posix_error(-ret) } else { ret }
        } else {
            let ret = unsafe { syscall4(SYS_openat, dirfd as u64, path as u64, flag as u64, mode) as c_int };
            if ret < 0 { posix_error(-ret) } else { ret }
        }
    } else {
        let ret = unsafe { syscall4(SYS_openat, dirfd as u64, path as u64, flag as u64, mode) as c_int };
        if ret < 0 { posix_error(-ret) } else { ret }
    }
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
    unsafe { syscall0(SYS_fork) as pid_t }
}

#[no_mangle]
pub extern "C" fn vfork() -> pid_t {
    fork()
}

#[no_mangle]
pub extern "C" fn execve(path: *const c_char, argv: *const *const c_char, envp: *const *const c_char) -> c_int {
    unsafe { syscall3(SYS_execve, path as u64, argv as u64, envp as u64) as c_int }
}

#[no_mangle]
pub extern "C" fn wait4(pid: pid_t, status: *mut c_int, options: c_int, rusage: *mut rusage) -> pid_t {
    errno_wrap(unsafe { syscall3(SYS_wait4, pid as u64, status as u64, options as u64) }) as pid_t
}

#[no_mangle]
pub extern "C" fn exit(status: c_int) -> ! {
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
    unsafe { syscall0(crate::forma_abi::SYS_GETPPID as u64) as pid_t }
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
    unsafe { syscall1(SYS_setuid, uid as u64) as c_int }
}

#[no_mangle]
pub extern "C" fn setgid(gid: gid_t) -> c_int {
    unsafe { syscall1(SYS_setgid, gid as u64) as c_int }
}

#[no_mangle]
pub extern "C" fn seteuid(uid: uid_t) -> c_int {
    unsafe { syscall1(SYS_seteuid, uid as u64) as c_int }
}

#[no_mangle]
pub extern "C" fn setegid(gid: gid_t) -> c_int {
    unsafe { syscall1(SYS_setegid, gid as u64) as c_int }
}

#[no_mangle]
pub extern "C" fn setreuid(ruid: uid_t, euid: uid_t) -> c_int {
    unsafe { syscall2(SYS_setreuid, ruid as u64, euid as u64) as c_int }
}

#[no_mangle]
pub extern "C" fn setregid(rgid: gid_t, egid: gid_t) -> c_int {
    unsafe { syscall2(SYS_setregid, rgid as u64, egid as u64) as c_int }
}

#[no_mangle]
pub extern "C" fn setresuid(ruid: uid_t, euid: uid_t, suid: uid_t) -> c_int {
    unsafe { syscall3(SYS_setresuid, ruid as u64, euid as u64, suid as u64) as c_int }
}

#[no_mangle]
pub extern "C" fn setresgid(rgid: gid_t, egid: gid_t, sgid: gid_t) -> c_int {
    unsafe { syscall3(SYS_setresgid, rgid as u64, egid as u64, sgid as u64) as c_int }
}

#[no_mangle]
pub extern "C" fn getresuid(
    ruid: *mut uid_t,
    euid: *mut uid_t,
    suid: *mut uid_t,
) -> c_int {
    unsafe { syscall3(SYS_getresuid, ruid as u64, euid as u64, suid as u64) as c_int }
}

#[no_mangle]
pub extern "C" fn getresgid(
    rgid: *mut gid_t,
    egid: *mut gid_t,
    sgid: *mut gid_t,
) -> c_int {
    unsafe { syscall3(SYS_getresgid, rgid as u64, egid as u64, sgid as u64) as c_int }
}

#[no_mangle]
pub extern "C" fn faccessat(
    dirfd: c_int,
    path: *const c_char,
    mode: c_int,
    flags: c_int,
) -> c_int {
    unsafe { syscall4(SYS_faccessat, dirfd as u64, path as u64, mode as u64, flags as u64) as c_int }
}

#[no_mangle]
pub extern "C" fn fchmodat(
    dirfd: c_int,
    path: *const c_char,
    mode: mode_t,
    flags: c_int,
) -> c_int {
    unsafe { syscall4(SYS_fchmodat, dirfd as u64, path as u64, mode as u64, flags as u64) as c_int }
}

#[no_mangle]
pub extern "C" fn fchownat(
    dirfd: c_int,
    path: *const c_char,
    owner: uid_t,
    group: gid_t,
    flags: c_int,
) -> c_int {
    unsafe {
        syscall4(SYS_fchownat, dirfd as u64, path as u64, owner as u64, group as u64) as c_int
    }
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
// 信号返回蹦床:号取自 forma_abi 单一来源(用户约束:禁止硬编码
// syscall 号)。naked + 无栈帧,内核侧按注册地址跳回后立即陷入
// SYS_SIGRETURN;syscall 若异常返回则 ud2 兜底。
#[unsafe(no_mangle)]
#[unsafe(naked)]
pub unsafe extern "C" fn __forma_libc_sigreturn() -> ! {
    core::arch::naked_asm!(
        "mov rax, {nr}",
        "syscall",
        "ud2",
        nr = const crate::forma_abi::SYS_SIGRETURN as u64,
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
        syscall1(SYS_sigrestorer, __forma_libc_sigreturn as *const () as u64)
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

#[no_mangle]
pub extern "C" fn sigaction(signum: c_int, act: *const sigaction, oldact: *mut sigaction) -> c_int {
    let handler = if act.is_null() {
        0u64
    } else {
        unsafe { (*act).sa_sigaction as u64 }
    };
    if !act.is_null() {
        let restorer = ensure_sigrestorer();
        if restorer < 0 { return restorer; }
    }
    let ret = unsafe { syscall2(SYS_sigaction, signum as u64, handler) };
    if ret >= 0 && !oldact.is_null() {
        unsafe {
            (*oldact).sa_sigaction = ret as usize;
            (*oldact).sa_mask = sigset_t { __val: [0; 4] };
            (*oldact).sa_flags = 0;
            (*oldact).sa_restorer = core::option::Option::None;
        }
    }
    if ret < 0 { ret as c_int } else { 0 }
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
    };
    // 内核自定义 ABI：成功返回旧掩码值（>=0），失败返回 -errno。
    // POSIX 语义：成功必须返回 0，旧掩码经 oldset 指针写回——原样透传
    // 旧掩码会被 shadow 的 `ret != 0` 检查误判为失败（errno 0）。
    let ret = unsafe { syscall2(SYS_sigprocmask, how as u64, mask) } as c_int;
    if ret >= 0 {
        if !oldset.is_null() {
            unsafe { (*oldset).__val = [(ret as u64) >> 1, 0, 0, 0]; }
        }
        0
    } else {
        ret
    }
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
        crate::forma_abi::SYS_CLOSE_RANGE as u64,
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
    let m = forma_pty_alloc(path.as_mut_ptr() as *mut c_char, 32, 0);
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
    forma_pty_alloc(path.as_mut_ptr() as *mut c_char, path.len() as size_t, flags as c_uint)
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
    unsafe { syscall1(SYS_unlink, path as u64) as c_int }
}

#[no_mangle]
pub extern "C" fn unlinkat(dirfd: c_int, path: *const c_char, flag: c_int) -> c_int {
    unsafe { syscall3(SYS_unlinkat, dirfd as u64, path as u64, flag as u64) as c_int }
}

#[no_mangle]
pub extern "C" fn rename(oldpath: *const c_char, newpath: *const c_char) -> c_int {
    unsafe { syscall2(SYS_rename, oldpath as u64, newpath as u64) as c_int }
}

#[no_mangle]
pub extern "C" fn renameat(olddirfd: c_int, oldpath: *const c_char,
                newdirfd: c_int, newpath: *const c_char) -> c_int {
    unsafe { syscall4(SYS_renameat, olddirfd as u64, oldpath as u64,
                      newdirfd as u64, newpath as u64) as c_int }
}

#[no_mangle]
pub extern "C" fn mkdir(path: *const c_char, mode: mode_t) -> c_int {
    unsafe { syscall2(SYS_mkdir, path as u64, mode as u64) as c_int }
}

#[no_mangle]
pub extern "C" fn mkdirat(dirfd: c_int, path: *const c_char, mode: mode_t) -> c_int {
    unsafe { syscall3(SYS_mkdirat, dirfd as u64, path as u64, mode as u64) as c_int }
}

#[no_mangle]
pub extern "C" fn rmdir(path: *const c_char) -> c_int {
    unsafe { syscall1(SYS_rmdir, path as u64) as c_int }
}

#[no_mangle]
pub extern "C" fn chdir(path: *const c_char) -> c_int {
    unsafe { syscall1(SYS_chdir, path as u64) as c_int }
}

#[no_mangle]
pub extern "C" fn fchdir(fd: c_int) -> c_int {
    unsafe { syscall1(SYS_fchdir, fd as u64) as c_int }
}

#[no_mangle]
pub extern "C" fn getcwd(buf: *mut c_char, size: size_t) -> *mut c_char {
    let ret = unsafe { syscall2(SYS_getcwd, buf as u64, size as u64) };
    if ret < 0 { core::ptr::null_mut() } else { buf }
}

#[no_mangle]
pub extern "C" fn access(path: *const c_char, amode: c_int) -> c_int {
    unsafe { syscall2(SYS_access, path as u64, amode as u64) as c_int }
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

fn forma_le_u32(buf: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([buf[offset], buf[offset + 1], buf[offset + 2], buf[offset + 3]])
}

fn forma_le_u64(buf: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes([
        buf[offset], buf[offset + 1], buf[offset + 2], buf[offset + 3],
        buf[offset + 4], buf[offset + 5], buf[offset + 6], buf[offset + 7],
    ])
}

fn decode_forma_meta(buf: &[u8; 40], out: &mut stat) {
    let size = forma_le_u64(buf, 0);
    let is_dir = forma_le_u32(buf, 8);
    let ctime = forma_le_u64(buf, 12);
    let mtime = forma_le_u64(buf, 20);
    let uid = forma_le_u32(buf, 28);
    let gid = forma_le_u32(buf, 32);
    let mode = forma_le_u32(buf, 36);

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

#[no_mangle]
pub extern "C" fn stat(path: *const c_char, buf: *mut stat) -> c_int {
    let mut raw = [0u8; 40];
    let ret = unsafe { syscall2(SYS_stat_meta, path as u64, raw.as_mut_ptr() as u64) };
    if ret < 0 {
        return posix_error((-ret) as c_int);
    }
    unsafe { decode_forma_meta(&raw, &mut *buf); }
    0
}

#[no_mangle]
pub extern "C" fn fstat(fd: c_int, buf: *mut stat) -> c_int {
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
    let mut raw = [0u8; 40];
    let ret = unsafe { syscall4(SYS_fstatat, dirfd as u64, path as u64, raw.as_mut_ptr() as u64, flag as u64) };
    if ret < 0 {
        return posix_error((-ret) as c_int);
    }
    let size = forma_le_u64(&raw, 0);
    let is_dir = forma_le_u32(&raw, 8);
    let ctime = forma_le_u64(&raw, 12);
    let mtime = forma_le_u64(&raw, 20);
    let uid = forma_le_u32(&raw, 28);
    let gid = forma_le_u32(&raw, 32);
    let mode = forma_le_u32(&raw, 36);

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
    unsafe { syscall2(SYS_fchmod, fd as u64, mode as u64) as c_int }
}

#[no_mangle]
pub extern "C" fn fchown(fd: c_int, owner: uid_t, group: gid_t) -> c_int {
    unsafe { syscall3(SYS_fchown, fd as u64, owner as u64, group as u64) as c_int }
}

// ---------------------------------------------------------------------------
// Seek / truncate
// ---------------------------------------------------------------------------

#[no_mangle]
pub extern "C" fn lseek(fd: c_int, offset: off_t, whence: c_int) -> off_t {
    unsafe { syscall3(SYS_lseek, fd as u64, offset as u64, whence as u64) as off_t }
}

#[no_mangle]
pub extern "C" fn ftruncate(fd: c_int, length: off_t) -> c_int {
    unsafe { syscall2(SYS_ftruncate, fd as u64, length as u64) as c_int }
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
    if ret < 0 { MAP_FAILED } else { ret as *mut c_void }
}

#[no_mangle]
pub extern "C" fn munmap(addr: *mut c_void, length: size_t) -> c_int {
    unsafe { syscall2(SYS_munmap, addr as u64, length as u64) as c_int }
}

#[no_mangle]
pub extern "C" fn mprotect(addr: *mut c_void, length: size_t, prot: c_int) -> c_int {
    unsafe { syscall3(SYS_mprotect, addr as u64, length as u64, prot as u64) as c_int }
}

#[no_mangle]
pub extern "C" fn msync(addr: *mut c_void, length: size_t, flags: c_int) -> c_int {
    unsafe { syscall3(SYS_msync, addr as u64, length as u64, flags as u64) as c_int }
}

#[no_mangle]
pub extern "C" fn brk(addr: *mut c_void) -> c_int {
    unsafe { syscall1(SYS_brk, addr as u64) as c_int }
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

#[no_mangle]
pub extern "C" fn clock_getres(clock_id: clockid_t, res: *mut timespec) -> c_int {
    unsafe {
        if !res.is_null() {
            (*res).tv_sec = 0;
            (*res).tv_nsec = 1;
        }
    }
    0
}

#[no_mangle]
pub extern "C" fn nanosleep(req: *const timespec, rem: *mut timespec) -> c_int {
    unsafe { syscall2(SYS_nanosleep, req as u64, 0u64) as c_int }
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

// POSIX per-process timers:真实现于内核 timerfd 之上(此前为 ENOSYS
// stub)。SIGEV_NONE 纯 timerfd;SIGEV_SIGNAL 由库内辅助线程阻塞
// read(timerfd),到期后 kill(getpid(), sigev_signo)。仅支持
// CLOCK_MONOTONIC(内核 timerfd 的唯一时钟);SIGEV_THREAD 无回调
// 执行面,EINVAL。信号不携带 sigev_value(内核 kill 无 payload)。
// overrun 近似:每次 read 到期 N 次记 (N-1),getoverrun 读取后清零。
struct PosixTimerSlot {
    used: core::sync::atomic::AtomicU32,
    gen: core::sync::atomic::AtomicU32,
    fd: core::sync::atomic::AtomicI32,
    signo: core::sync::atomic::AtomicI32,
    notify: core::sync::atomic::AtomicU32,
    overruns: core::sync::atomic::AtomicU64,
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
        unsafe { kill(getpid(), slot.signo.load(core::sync::atomic::Ordering::Relaxed)) };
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
    let (notify, signo) = if evp.is_null() {
        (SIGEV_SIGNAL, SIGALRM)
    } else {
        let ev = unsafe { &*evp };
        (ev.sigev_notify, ev.sigev_signo)
    };
    if notify != SIGEV_NONE && notify != SIGEV_SIGNAL { return posix_error(EINVAL); }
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
    if notify == SIGEV_SIGNAL {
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
    unsafe { syscall3(SYS_ioctl, fd as u64, request, arg) as c_int }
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
    // No direct syscall; return reasonable defaults
    unsafe {
        (*rlim).rlim_cur = rlim_t::MAX / 2;
        (*rlim).rlim_max = rlim_t::MAX;
    }
    0
}

#[no_mangle]
pub extern "C" fn setrlimit(resource: c_uint, rlim: *const rlimit) -> c_int {
    0
}

#[no_mangle]
pub extern "C" fn prlimit64(pid: pid_t, resource: c_uint, new_limit: *const rlimit, old_limit: *mut rlimit) -> c_int {
    getrlimit(resource, old_limit)
}

// ---------------------------------------------------------------------------
// Random
// ---------------------------------------------------------------------------

#[no_mangle]
pub extern "C" fn getrandom(buf: *mut c_void, buflen: size_t, _flags: c_uint) -> ssize_t {
    // FormaOS doesn't have a getrandom syscall. Use a simple LCG seeded
    // from clock_gettime + address of this function for non-predictable output.
    // This is sufficient for Rust std's HashMap random keys (anti-collision),
    // not for cryptographic use.
    if buf.is_null() || buflen == 0 {
        return 0;
    }
    use core::sync::atomic::{AtomicU64, Ordering};
    static SEED: AtomicU64 = AtomicU64::new(0);

    let mut state = SEED.load(Ordering::Relaxed);
    if state == 0 {
        // Seed from clock + function pointer (unpredictable enough for hashing)
        let mut ts = timespec { tv_sec: 0, tv_nsec: 0 };
        unsafe { clock_gettime(0, &mut ts); }
        let seed: i64 = ts.tv_sec.wrapping_mul(1000000003)
            .wrapping_add(ts.tv_nsec as time_t)
            .wrapping_add(getrandom as i64);
        state = if seed == 0 { 1 } else { seed as u64 };
        SEED.store(state, Ordering::Relaxed);
    }

    unsafe {
        let bytes = core::slice::from_raw_parts_mut(buf as *mut u8, buflen as usize);
        for i in 0..bytes.len() {
            // LCG: state = state * a + c (Numerical Recipes parameters)
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            bytes[i] = ((state >> (i % 64) as u64) & 0xFF) as u8;
        }
        SEED.store(state, Ordering::Relaxed);
    }
    buflen as ssize_t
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
            let n = unsafe { syscall3(crate::forma_abi::SYS_SCHED_GETAFFINITY as c_ulong, 0, 8, &mut mask as *mut u64 as u64) };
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
    0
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
    0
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
    unsafe { syscall0(SYS_reboot) };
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
    unsafe {
        use core::slice::from_raw_parts_mut;
        let name = b"FormaOS\0";
        let sys = &mut (*uts).sysname;
        for i in 0..name.len() { sys[i] = name[i] as c_char; }
        for i in name.len()..65 { sys[i] = 0; }

        let nodename = b"formaos\0";
        let nod = &mut (*uts).nodename;
        for i in 0..nodename.len() { nod[i] = nodename[i] as c_char; }
        for i in nodename.len()..65 { nod[i] = 0; }

        let release = b"1.0.0\0";
        let rel = &mut (*uts).release;
        for i in 0..release.len() { rel[i] = release[i] as c_char; }
        for i in release.len()..65 { rel[i] = 0; }

        let version = b"#1\0";
        let ver = &mut (*uts).version;
        for i in 0..version.len() { ver[i] = version[i] as c_char; }
        for i in version.len()..65 { ver[i] = 0; }

        let machine = b"x86_64\0";
        let mach = &mut (*uts).machine;
        for i in 0..machine.len() { mach[i] = machine[i] as c_char; }
        for i in machine.len()..65 { mach[i] = 0; }

        let domain = b"\0";
        let dom = &mut (*uts).domainname;
        dom[0] = 0;
        for i in 1..65 { dom[i] = 0; }
    }
    0
}

#[no_mangle]
pub extern "C" fn sysinfo(info: *mut sysinfo) -> c_int {
    unsafe {
        (*info).uptime = 0;
        (*info).loads = [0, 0, 0];
        (*info).totalram = 256 * 1024 * 1024 / 4; // 256MB in kB
        (*info).freeram = 200 * 1024;
        (*info).sharedram = 0;
        (*info).bufferram = 0;
        (*info).totalswap = 0;
        (*info).freeswap = 0;
        (*info).procs = 1;
        (*info).pad = 0;
        (*info).totalhigh = 0;
        (*info).freehigh = 0;
        (*info).mem_unit = 4096;
        (*info)._padding = [0; 8];
    }
    0
}

// ---------------------------------------------------------------------------
// Pthread-related stubs (needed by std::thread on Unix)
// ---------------------------------------------------------------------------

#[no_mangle]
pub extern "C" fn pthread_self() -> pthread_t { (gettid() as pthread_t) + 1 }

#[no_mangle]
pub extern "C" fn pthread_setname_np(_: pthread_t, _: *const c_char) -> c_int { 0 }

static mut ERRNO: c_int = 0;

#[no_mangle]
pub unsafe extern "C" fn __errno_location() -> *mut c_int {
    core::ptr::addr_of_mut!(ERRNO)
}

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
pub extern "C" fn pthread_cond_init(cond: *mut pthread_cond_t, _: *const c_void) -> c_int {
    if cond.is_null() { return EINVAL; }
    unsafe { atomic_u64_at(cond).store(0, core::sync::atomic::Ordering::Relaxed); }
    0
}

#[no_mangle]
pub extern "C" fn pthread_cond_wait(cond: *mut pthread_cond_t, mutex: *mut pthread_mutex_t) -> c_int {
    if cond.is_null() || mutex.is_null() { return EINVAL; }
    let sequence = unsafe { atomic_u64_at(cond) };
    let observed = sequence.load(core::sync::atomic::Ordering::Acquire);
    let result = pthread_mutex_unlock(mutex);
    if result != 0 { return result; }
    while sequence.load(core::sync::atomic::Ordering::Acquire) == observed {
        let _ = futex(cond as *mut c_int, FUTEX_WAIT | FUTEX_PRIVATE_FLAG,
                      observed as c_int, core::ptr::null(), core::ptr::null_mut(), 0);
    }
    pthread_mutex_lock(mutex)
}

#[no_mangle]
pub extern "C" fn pthread_cond_signal(cond: *mut pthread_cond_t) -> c_int {
    if cond.is_null() { return EINVAL; }
    unsafe { atomic_u64_at(cond).fetch_add(1, core::sync::atomic::Ordering::Release); }
    let _ = futex(cond as *mut c_int, FUTEX_WAKE | FUTEX_PRIVATE_FLAG, 1,
                  core::ptr::null(), core::ptr::null_mut(), 0);
    0
}

#[no_mangle]
pub extern "C" fn pthread_cond_broadcast(cond: *mut pthread_cond_t) -> c_int {
    if cond.is_null() { return EINVAL; }
    unsafe { atomic_u64_at(cond).fetch_add(1, core::sync::atomic::Ordering::Release); }
    let _ = futex(cond as *mut c_int, FUTEX_WAKE | FUTEX_PRIVATE_FLAG, c_int::MAX,
                  core::ptr::null(), core::ptr::null_mut(), 0);
    0
}

#[no_mangle]
pub extern "C" fn pthread_cond_destroy(cond: *mut pthread_cond_t) -> c_int {
    if cond.is_null() { return EINVAL; }
    0
}

const PTHREAD_STACK_SIZE: usize = 64 * 1024;
const PTHREAD_RUNNING: c_int = 1;
const PTHREAD_FINISHED: c_int = 2;
const PTHREAD_DETACHED: c_int = 3;

#[repr(C)]
struct PthreadRecord {
    state: core::sync::atomic::AtomicI32,
    result: core::sync::atomic::AtomicUsize,
    start: extern "C" fn(*mut c_void) -> *mut c_void,
    arg: *mut c_void,
    stack: *mut c_void,
}

#[unsafe(no_mangle)]
extern "C" fn __forma_pthread_start_inner(record: *mut PthreadRecord) -> ! {
    let result = unsafe { ((*record).start)((*record).arg) };
    unsafe {
        (*record).result.store(result as usize, core::sync::atomic::Ordering::Release);
        if (*record).state.load(core::sync::atomic::Ordering::Acquire) != PTHREAD_DETACHED {
            (*record).state.store(PTHREAD_FINISHED, core::sync::atomic::Ordering::Release);
        }
        let _ = futex(
            core::ptr::addr_of_mut!((*record).state) as *mut c_int,
            FUTEX_WAKE | FUTEX_PRIVATE_FLAG,
            c_int::MAX,
            core::ptr::null(),
            core::ptr::null_mut(),
            0,
        );
        clear_thread_specific();
        let _ = syscall1(SYS_thread_exit, 0);
    }
    loop { core::hint::spin_loop(); }
}

#[no_mangle]
pub extern "C" fn pthread_create(thread: *mut pthread_t, _: *const c_void,
                      start: extern "C" fn(*mut c_void) -> *mut c_void,
                      arg: *mut c_void) -> c_int {
    if thread.is_null() { return EINVAL; }
    let stack = mmap(core::ptr::null_mut(), PTHREAD_STACK_SIZE,
        PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if stack as usize == MAP_FAILED as usize { return EAGAIN; }
    let record = malloc(core::mem::size_of::<PthreadRecord>()) as *mut PthreadRecord;
    if record.is_null() {
        let _ = munmap(stack, PTHREAD_STACK_SIZE);
        return EAGAIN;
    }
    unsafe {
        core::ptr::write(record, PthreadRecord {
            state: core::sync::atomic::AtomicI32::new(PTHREAD_RUNNING),
            result: core::sync::atomic::AtomicUsize::new(0), start, arg, stack,
        });
        let child_stack = (stack as usize + PTHREAD_STACK_SIZE - core::mem::size_of::<usize>()) as *mut usize;
        *child_stack = record as usize;
        let tid = syscall3(SYS_clone, __forma_pthread_start as usize as u64, child_stack as u64, 0);
        if tid < 0 {
            let _ = munmap(stack, PTHREAD_STACK_SIZE);
            free(record as *mut u8);
            return tid as c_int;
        }
        // P4.5 修复：内核线程槽位复用（tid=slot），新线程可能拿到已退出
        // 线程用过的槽，其 key 值（std CURRENT 等）残留非零 -> 启动即
        // abort。clone 成功后先清掉该槽的全部 key 值。
        let slot = (tid as usize) % TLS_THREAD_LIMIT;
        for value in TLS_VALUES[slot].iter() {
            value.store(0, core::sync::atomic::Ordering::Release);
        }
        *thread = record as pthread_t;
    }
    0
}

#[no_mangle]
pub extern "C" fn pthread_join(thread: pthread_t, result: *mut *mut c_void) -> c_int {
    if thread == 0 { return EINVAL; }
    let record = thread as *mut PthreadRecord;
    loop {
        let state = unsafe { (*record).state.load(core::sync::atomic::Ordering::Acquire) };
        if state == PTHREAD_FINISHED {
            break;
        }
        if state == PTHREAD_DETACHED { return EINVAL; }
        let _ = futex(
            unsafe { core::ptr::addr_of_mut!((*record).state) as *mut c_int },
            FUTEX_WAIT | FUTEX_PRIVATE_FLAG,
            PTHREAD_RUNNING,
            core::ptr::null(), core::ptr::null_mut(), 0,
        );
    }
    if !result.is_null() {
        unsafe { *result = (*record).result.load(core::sync::atomic::Ordering::Acquire) as *mut c_void; }
    }
    let stack = unsafe { (*record).stack };
    let _ = munmap(stack, PTHREAD_STACK_SIZE);
    free(record as *mut u8);
    0
}

#[no_mangle]
pub extern "C" fn pthread_detach(thread: pthread_t) -> c_int {
    if thread == 0 { return EINVAL; }
    let record = thread as *mut PthreadRecord;
    match unsafe { (*record).state.compare_exchange(PTHREAD_RUNNING, PTHREAD_DETACHED,
        core::sync::atomic::Ordering::AcqRel, core::sync::atomic::Ordering::Acquire) } {
        Ok(_) => 0,
        Err(PTHREAD_FINISHED) => {
            let stack = unsafe { (*record).stack };
            unsafe { (*record).state.store(PTHREAD_DETACHED, core::sync::atomic::Ordering::Release); }
            let _ = munmap(stack, PTHREAD_STACK_SIZE);
            free(record as *mut u8);
            0
        }
        Err(_) => EINVAL,
    }
}

const TLS_KEY_LIMIT: usize = 32;
// P4.5 修复：原实现只有 4 个线程槽，tid>=4 全部映射到槽 3——std 的
// CURRENT（pthread key）被所有高 tid 线程共享，并发 spawn 时第二个
// 线程 init 即看到残留 handle -> "current thread handle already set"
// abort。现在槽数对齐内核线程槽位（tid=slot 复用），并按 tid 取模。
const TLS_THREAD_LIMIT: usize = 128;
static TLS_NEXT_KEY: core::sync::atomic::AtomicUsize =
    core::sync::atomic::AtomicUsize::new(0);
static TLS_VALUES: [[core::sync::atomic::AtomicUsize; TLS_KEY_LIMIT]; TLS_THREAD_LIMIT] =
    [const { [const { core::sync::atomic::AtomicUsize::new(0) }; TLS_KEY_LIMIT] }; TLS_THREAD_LIMIT];

#[inline]
fn tls_thread_slot() -> usize {
    let tid = gettid() as usize;
    tid % TLS_THREAD_LIMIT
}

fn clear_thread_specific() {
    let thread = tls_thread_slot();
    for value in TLS_VALUES[thread].iter() {
        value.store(0, core::sync::atomic::Ordering::Release);
    }
}

#[no_mangle]
pub extern "C" fn pthread_key_create(
    key: *mut pthread_key_t,
    _: core::option::Option<extern "C" fn(*mut c_void)>,
) -> c_int {
    if key.is_null() { return EINVAL; }
    let slot = TLS_NEXT_KEY.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    if slot >= TLS_KEY_LIMIT { return EAGAIN; }
    unsafe { *key = (slot + 1) as pthread_key_t; }
    0
}

#[no_mangle]
pub extern "C" fn pthread_getspecific(key: pthread_key_t) -> *mut c_void {
    let slot = key as usize;
    if slot == 0 || slot > TLS_KEY_LIMIT { return core::ptr::null_mut(); }
    TLS_VALUES[tls_thread_slot()][slot - 1]
        .load(core::sync::atomic::Ordering::Relaxed) as *mut c_void
}

#[no_mangle]
pub extern "C" fn pthread_setspecific(key: pthread_key_t, value: *mut c_void) -> c_int {
    let slot = key as usize;
    if slot == 0 || slot > TLS_KEY_LIMIT { return EINVAL; }
    TLS_VALUES[tls_thread_slot()][slot - 1].store(value as usize, core::sync::atomic::Ordering::Relaxed);
    0
}

#[no_mangle]
pub extern "C" fn pthread_once(once: *mut pthread_once_t, init: extern "C" fn()) -> c_int {
    if once.is_null() { return EINVAL; }
    let state = unsafe { atomic_u64_at(once) };
    loop {
        match state.compare_exchange(0, 1, core::sync::atomic::Ordering::Acquire,
                                     core::sync::atomic::Ordering::Acquire) {
            Ok(_) => {
                init();
                state.store(2, core::sync::atomic::Ordering::Release);
                return 0;
            }
            Err(2) => return 0,
            Err(_) => core::hint::spin_loop(),
        }
    }
}

#[no_mangle]
pub extern "C" fn clock_nanosleep(
    _: clockid_t,
    _: c_int,
    req: *const timespec,
    rem: *mut timespec,
) -> c_int {
    nanosleep(req, rem)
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

const SYS_SOCKET_NR: c_ulong = crate::forma_abi::SYS_SOCKET as c_ulong;
const SYS_BIND_NR: c_ulong = crate::forma_abi::SYS_BIND as c_ulong;
const SYS_LISTEN_NR: c_ulong = crate::forma_abi::SYS_LISTEN as c_ulong;
const SYS_CONNECT_NR: c_ulong = crate::forma_abi::SYS_CONNECT as c_ulong;
const SYS_SENDTO_NR: c_ulong = crate::forma_abi::SYS_SENDTO as c_ulong;
const SYS_RECVFROM_NR: c_ulong = crate::forma_abi::SYS_RECVFROM as c_ulong;
const SYS_SHUTDOWN_NR: c_ulong = crate::forma_abi::SYS_SHUTDOWN as c_ulong;
const SYS_GETSOCKNAME_NR: c_ulong = crate::forma_abi::SYS_GETSOCKNAME as c_ulong;
const SYS_GETPEERNAME_NR: c_ulong = crate::forma_abi::SYS_GETPEERNAME as c_ulong;
const SYS_SETSOCKOPT_NR: c_ulong = crate::forma_abi::SYS_SETSOCKOPT as c_ulong;
const SYS_GETSOCKOPT_NR: c_ulong = crate::forma_abi::SYS_GETSOCKOPT as c_ulong;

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
    let ret = unsafe { syscall4(crate::forma_abi::SYS_ACCEPT as c_ulong, fd as u64, addr as u64, len as u64, 0) };
    if ret < 0 { posix_error((-ret) as c_int) } else { ret as c_int }
}
// send/recv/sendto/recvfrom:socket fd 走 BSD 号;port 流 fd
// (socketpair/pipe 适配,EBADF 回落)退 read/write——内核 send/recv
// 按 cap 类型分流,此处回落仅为 AF_UNIX 既有行为兜底。
#[no_mangle]
pub extern "C" fn send(fd: c_int, buf: *const c_void, len: size_t, flags: c_int) -> ssize_t {
    let ret = unsafe { syscall4(SYS_SENDTO_NR, fd as u64, buf as u64, len as u64, flags as u64) };
    if ret < 0 {
        if (-ret) as c_int == libc::EBADF { return unsafe { write(fd, buf, len) }; }
        return posix_error_ssize((-ret) as c_int);
    }
    ret as ssize_t
}
#[no_mangle]
pub extern "C" fn recv(fd: c_int, buf: *mut c_void, len: size_t, flags: c_int) -> ssize_t {
    let ret = unsafe { syscall4(SYS_RECVFROM_NR, fd as u64, buf as u64, len as u64, flags as u64) };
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
    use core::sync::atomic::{AtomicU64, Ordering};
    // Keep the legacy sbrk arena in step with malloc's std-capable arena.
    const HEAP_SIZE: u64 = 16 * 1024 * 1024;
    static HEAP_BASE: AtomicU64 = AtomicU64::new(0);
    static HEAP_CURSOR: AtomicU64 = AtomicU64::new(0);

    let base = HEAP_BASE.load(Ordering::Relaxed);
    if base == 0 {
        let ptr = mmap(core::ptr::null_mut(), HEAP_SIZE as size_t,
                       PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
        if ptr as u64 == MAP_FAILED as u64 { return core::ptr::null_mut(); }
        HEAP_BASE.store(ptr as u64, Ordering::Relaxed);
        HEAP_CURSOR.store(ptr as u64, Ordering::Relaxed);
        if increment == 0 { return ptr; }
        HEAP_CURSOR.store((ptr as u64) + increment as u64, Ordering::Relaxed);
        return ptr;
    }

    let old = HEAP_CURSOR.load(Ordering::Relaxed);
    let new = old + increment as u64;
    if new > base + HEAP_SIZE { return core::ptr::null_mut(); }
    HEAP_CURSOR.store(new, Ordering::Relaxed);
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



#[repr(C)]
pub struct termios {
    pub c_iflag: c_ulong,
    pub c_oflag: c_ulong,
    pub c_cflag: c_ulong,
    pub c_lflag: c_ulong,
    pub c_line: c_uchar,
    pub c_cc: [c_uchar; 32],
    pub c_ispeed: c_ulong,
    pub c_ospeed: c_ulong,
}
impl_copy_clone!(termios);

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
    unsafe { syscall2(SYS_chmod, path as u64, mode as u64) as c_int }
}

#[no_mangle]
pub extern "C" fn chown(path: *const c_char, owner: uid_t, group: gid_t) -> c_int {
    unsafe { syscall3(SYS_chown, path as u64, owner as u64, group as u64) as c_int }
}
#[no_mangle]
pub extern "C" fn lchown(path: *const c_char, owner: uid_t, group: gid_t) -> c_int {
    unsafe { syscall3(SYS_lchown, path as u64, owner as u64, group as u64) as c_int }
}
#[no_mangle]
pub extern "C" fn mkfifo(path: *const c_char, mode: mode_t) -> c_int {
    // 真实现:内核 SYS_MKNOD,S_IFIFO → FIFO 节点(登记流式端口)。
    let r = unsafe { syscall4(crate::forma_abi::SYS_MKNOD as c_ulong, (-100i64) as u64, path as u64, (mode | 0o010000) as u64, 0) };
    if r < 0 { posix_error((-r) as c_int) } else { 0 }
}
#[no_mangle]
pub extern "C" fn mkfifoat(dirfd: c_int, path: *const c_char, mode: mode_t) -> c_int {
    let r = unsafe { syscall4(crate::forma_abi::SYS_MKNOD as c_ulong, dirfd as u64, path as u64, (mode | 0o010000) as u64, 0) };
    if r < 0 { posix_error((-r) as c_int) } else { 0 }
}
#[no_mangle]
pub extern "C" fn readlink(path: *const c_char, buf: *mut c_char, bufsiz: size_t) -> ssize_t {
    unsafe { syscall4(SYS_readlink, (-100i64) as u64, path as u64, buf as u64, bufsiz as u64) as isize }
}
#[no_mangle]
pub extern "C" fn symlink(target: *const c_char, linkpath: *const c_char) -> c_int {
    unsafe { syscall3(SYS_symlink, target as u64, (-100i64) as u64, linkpath as u64) as c_int }
}
#[no_mangle]
pub extern "C" fn linkat(olddirfd: c_int, oldpath: *const c_char, newdirfd: c_int, newpath: *const c_char, _flags: c_int) -> c_int {
    unsafe { syscall4(SYS_link, olddirfd as u64, oldpath as u64, newdirfd as u64, newpath as u64) as c_int }
}

#[no_mangle]
pub extern "C" fn realpath(path: *const c_char, resolved: *mut c_char) -> *mut c_char {
    // POSIX：resolved == NULL → malloc(PATH_MAX) 并返回拷贝（调用方 free）。
    // 本实现不做符号链接解析（FormaOS 路径无 symlinks 场景），仅按字面拷贝。
    let target = if resolved.is_null() {
        let buf = unsafe { libc::malloc(4096) } as *mut c_char;
        if buf.is_null() { return core::ptr::null_mut(); }
        buf
    } else {
        resolved
    };
    unsafe {
        let mut i = 0usize;
        loop {
            let c = *path.add(i);
            *(target as *mut u8).add(i) = c as u8;
            if c == 0 { break; }
            i += 1;
            if i >= 4096 { return core::ptr::null_mut(); }
        }
    }
    target
}
#[no_mangle]
pub extern "C" fn utimensat(dirfd: c_int, path: *const c_char, times: *const timespec, flags: c_int) -> c_int {
    // 存量修复:此前假成功(touch 的时间设置全被吞)。内核 547 已实现
    // (含 UTIME_OMIT/UTIME_NOW/dirfd 语义)。
    errno_wrap(unsafe {
        syscall4(
            crate::forma_abi::SYS_UTIMENSAT as u64,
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
        syscall2(crate::forma_abi::SYS_FUTIMENS as u64, fd as u64, times as u64)
    }) as c_int
}

// ---------------------------------------------------------------------------
// pread/pwrite/readv/writev
// ---------------------------------------------------------------------------

#[no_mangle]
pub extern "C" fn pread(fd: c_int, buf: *mut c_void, count: size_t, offset: off_t) -> ssize_t {
    let old = lseek(fd, 0, SEEK_CUR);
    lseek(fd, offset, SEEK_SET);
    let n = read(fd, buf, count);
    if old >= 0 { lseek(fd, old, SEEK_SET); }
    n
}

#[no_mangle]
pub extern "C" fn pwrite(fd: c_int, buf: *const c_void, count: size_t, offset: off_t) -> ssize_t {
    let old = lseek(fd, 0, SEEK_CUR);
    lseek(fd, offset, SEEK_SET);
    let n = write(fd, buf, count);
    if old >= 0 { lseek(fd, old, SEEK_SET); }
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
    stat(path, buf)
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
    let mut buf = [0u8; 256];
    let ret = unsafe { syscall3(SYS_getenv, name as u64, buf.as_mut_ptr() as u64, 256) };
    if ret < 0 { return core::ptr::null_mut(); }
    let len = ret as usize;
    let ptr = malloc(len + 1) as *mut c_char;
    if ptr.is_null() { return core::ptr::null_mut(); }
    unsafe {
        core::ptr::copy_nonoverlapping(buf.as_ptr() as *const c_char, ptr, len);
        *ptr.add(len) = 0 as c_char;
    }
    ptr
}

#[no_mangle]
pub extern "C" fn gethostname(name: *mut c_char, len: size_t) -> c_int {
    let host = b"formaos\0";
    let copy_len = if (host.len() - 1) < len as usize { host.len() - 1 } else { len as usize };
    unsafe {
        core::ptr::copy_nonoverlapping(host.as_ptr() as *const c_char, name, copy_len);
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

#[no_mangle]
pub extern "C" fn strlen(s: *const c_char) -> size_t {
    strnlen(s, size_t::MAX)
}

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
pub extern "C" fn strerror_r(_: c_int, buf: *mut c_char, buflen: size_t) -> c_int {
    if buf.is_null() || buflen == 0 { return EINVAL; }
    let msg = b"FormaOS error\0";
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

/// FormaOS DSM：按名查找共享内存段（name 需以 NUL 结尾）。
#[no_mangle]
pub extern "C" fn forma_dsm_lookup(name: *const c_char) -> c_long {
    unsafe { syscall1(SYS_dsm_lookup, name as u64) as c_long }
}

/// FormaOS DSM：映射共享内存段，返回用户虚拟地址。
#[no_mangle]
pub extern "C" fn forma_dsm_attach(shm: u64) -> c_long {
    unsafe { syscall1(SYS_dsm_attach, shm) as c_long }
}

/// FormaOS pty：分配 pty（flags=1 为控制台槽位 0），路径写入 path。
#[no_mangle]
/// forma_system_write — 内核控制台写闸(1=开 0=关)。
#[no_mangle]
pub extern "C" fn forma_system_write(onoff: c_int) -> c_int {
    unsafe { syscall2(crate::forma_abi::SYS_SYSTEM_WRITE as c_ulong, onoff as u64, 0) as c_int }
}

#[no_mangle]
pub extern "C" fn forma_pty_alloc(path: *mut c_char, max_len: size_t, flags: c_uint) -> c_int {
    unsafe { syscall3(SYS_pty_alloc, path as u64, max_len as u64, flags as u64) as c_int }
}

/// FormaOS console：将字节流渲染到内核 text console（GPU framebuffer）。
/// tty 服务用它把终端输出镜像到显示设备。
#[no_mangle]
pub extern "C" fn forma_console_write(buf: *const u8, len: usize) -> isize {
    unsafe { syscall2(SYS_console_write, buf as u64, len as u64) as isize }
}

/// FormaOS pty：查询全部槽位状态到 buf（每槽 20B）。
#[no_mangle]
pub extern "C" fn forma_pty_query(buf: *mut c_char, max_len: size_t) -> c_int {
    unsafe { syscall3(SYS_pty_query, buf as u64, max_len as u64, 0) as c_int }
}

/// FormaOS 设备层：用户态驱动注册（syscall 352）。class 见内核 DeviceClass
/// （0 console / 1 keyboard / 2 block / 3 display / 4 timer / 5 network /
/// 6 audio / 7 terminal）。成功返回稳定槽位（不复用）。
#[no_mangle]
pub extern "C" fn forma_driver_register(name: *const c_char, class: c_uint) -> c_int {
    unsafe { syscall2(SYS_driver_register, name as u64, class as u64) as c_int }
}

/// FormaOS 设备层：驱动心跳（syscall 353）。仅注册者自身有效。
#[no_mangle]
pub extern "C" fn forma_driver_heartbeat(slot: c_uint) -> c_int {
    unsafe { syscall1(SYS_driver_heartbeat, slot as u64) as c_int }
}

/// FormaOS 设备层：驱动状态更新（syscall 357）。
#[no_mangle]
pub extern "C" fn forma_driver_set_state(slot: c_uint, state: c_uint) -> c_int {
    unsafe { syscall2(SYS_driver_set_state, slot as u64, state as u64) as c_int }
}
/// FormaOS 设备层：枚举内核设备表（syscall 351）。
#[no_mangle]
pub extern "C" fn forma_devlist(buf: *mut u8, max: usize) -> i64 {
    unsafe { syscall2(SYS_devlist, buf as u64, max as u64) as i64 }
}

/// FormaOS 设备层：读取设备事件队列（syscall 354）。
#[no_mangle]
pub extern "C" fn forma_events(buf: *mut u8, max: usize) -> i64 {
    unsafe { syscall2(SYS_events, buf as u64, max as u64) as i64 }
}

/// FormaOS 设备层：查询驱动心跳年龄（syscall 355）。
#[no_mangle]
pub extern "C" fn forma_hb_age(slot: u32) -> i64 {
    unsafe { syscall1(SYS_hb_age, slot as u64) as i64 }
}

/// FormaOS DSM：按名创建共享内存段（syscall 358）。
#[no_mangle]
pub extern "C" fn forma_shm_create(name: *const c_char, pages: u64) -> i64 {
    unsafe { syscall2(SYS_shm_create, name as u64, pages) as i64 }
}

/// FormaOS 服务：服务注册（syscall 361）。
#[no_mangle]
pub extern "C" fn forma_svc_register(which: u64, shm: u64) -> i64 {
    unsafe { syscall2(SYS_svc_register, which, shm) as i64 }
}

/// FormaOS 服务：服务查询（syscall 362）。
#[no_mangle]
pub extern "C" fn forma_svc_query(which: u64) -> i64 {
    unsafe { syscall1(SYS_svc_query, which) as i64 }
}


#[no_mangle]
pub extern "C" fn setsid() -> pid_t {
    unsafe { syscall0(SYS_setsid) as pid_t }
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

    let mut path = [0u8; 256];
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
        let prefix_len = if dir_len == 0 { 1 } else { dir_len + 1 };
        let total = prefix_len.saturating_add(len);
        if total + 1 <= 512 {
            let mut candidate = [0u8; 512];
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
                shell_argv[0] = b"/bin/sh\0".as_ptr() as *const c_char;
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
    let restorer = ensure_sigrestorer();
    if restorer < 0 { return SIG_ERR; }
    let ret = unsafe { syscall2(SYS_sigaction, signum as u64, handler as u64) };
    if ret < 0 { SIG_ERR } else { ret as sig_t }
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
pub extern "C" fn pthread_attr_init(attr: *mut pthread_attr_t) -> c_int { 0 }
#[no_mangle]
pub extern "C" fn pthread_attr_destroy(attr: *mut pthread_attr_t) -> c_int { 0 }
#[no_mangle]
pub extern "C" fn pthread_attr_setstacksize(attr: *mut pthread_attr_t, stacksize: size_t) -> c_int { 0 }

#[no_mangle]
pub extern "C" fn pthread_mutexattr_init(attr: *mut pthread_mutexattr_t) -> c_int { 0 }
#[no_mangle]
pub extern "C" fn pthread_mutexattr_destroy(attr: *mut pthread_mutexattr_t) -> c_int { 0 }
#[no_mangle]
pub extern "C" fn pthread_mutexattr_settype(attr: *mut pthread_mutexattr_t, type_: c_int) -> c_int { 0 }

#[no_mangle]
pub extern "C" fn pthread_condattr_init(attr: *mut pthread_condattr_t) -> c_int { 0 }
#[no_mangle]
pub extern "C" fn pthread_condattr_destroy(attr: *mut pthread_condattr_t) -> c_int { 0 }
#[no_mangle]
pub extern "C" fn pthread_condattr_setclock(attr: *mut pthread_condattr_t, clock_id: clockid_t) -> c_int { 0 }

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
    let deadline = unsafe { *abstime };
    let sequence = unsafe { atomic_u64_at(cond) };
    let observed = sequence.load(core::sync::atomic::Ordering::Acquire);
    let result = pthread_mutex_unlock(mutex);
    if result != 0 { return result; }
    // 用户态轮询实现(1ms 步长):内核 futex WAIT 当前不支持超时返回,
    // 轮询给出真实、有界的 ETIMEDOUT 语义;信号/signal 唤醒路径不受影响。
    let mut timed_out = false;
    let back = timespec { tv_sec: 0, tv_nsec: 1_000_000 };
    while sequence.load(core::sync::atomic::Ordering::Acquire) == observed {
        let mut now = timespec { tv_sec: 0, tv_nsec: 0 };
        if clock_gettime(CLOCK_REALTIME, &mut now) != 0 { break; }
        let dl_ns = deadline.tv_sec as i128 * 1_000_000_000 + deadline.tv_nsec as i128;
        let now_ns = now.tv_sec as i128 * 1_000_000_000 + now.tv_nsec as i128;
        if dl_ns - now_ns <= 0 { timed_out = true; break; }
        let _ = nanosleep(&back, core::ptr::null_mut());
    }
    let lock = pthread_mutex_lock(mutex);
    if timed_out && lock == 0 { return ETIMEDOUT; }
    lock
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

/// forma_vol_mount — 挂载 AHCI 数据盘到 /Volumes/diskN(root)。
#[no_mangle]
pub extern "C" fn forma_vol_mount(disk: c_int) -> c_int {
    unsafe { syscall3(SYS_vol_mount, disk as u64, 0, 0) as c_int }
}

/// forma_vol_umount — 按名卸载 /Volumes/<name>(root)。
#[no_mangle]
pub extern "C" fn forma_vol_umount(name: *const c_char) -> c_int {
    unsafe { syscall3(SYS_vol_umount, name as u64, 0, 0) as c_int }
}

/// forma_mkfs — 格式化数据盘(kind: b'x'=exFAT,0=FAT32;root)。
#[no_mangle]
pub extern "C" fn forma_mkfs(disk: c_uint, kind: c_int) -> c_int {
    unsafe { syscall3(SYS_fs_mkfs, disk as u64, kind as u64, 0) as c_int }
}

/// forma_vol_scan — USB 热插拔对账(devmgr 周期调用,root;进程上下文纪律)。
#[no_mangle]
pub extern "C" fn forma_vol_scan() -> c_int {
    unsafe { syscall3(SYS_vol_scan, 0, 0, 0) as c_int }
}

/// forma_pointer_poll — 取最新定位报表并渲染内核指针(devmgr 10ms 轮询)。
#[no_mangle]
pub extern "C" fn forma_pointer_poll() -> c_int {
    unsafe { syscall3(SYS_pointer_poll, 0, 0, 0) as c_int }
}

// ---- 用户态驱动框架(UDRV;usbdrv 服务专用,root) ----

/// forma_udrv_hid_read — 弹出一份原始 HID 报表(kind:1=键盘 2=鼠标)。
/// 返回 1=取到 0=无报表。
#[no_mangle]
pub extern "C" fn forma_udrv_hid_read(kind: *mut u32, buf: *mut u8) -> c_int {
    unsafe { syscall3(SYS_udrv_hid_read, kind as u64, buf as u64, 0) as c_int }
}

/// forma_udrv_dbg_print — 驱动调试串口(临时;root only)。
#[no_mangle]
pub extern "C" fn forma_udrv_dbg_print(buf: *const u8, len: c_uint) -> c_int {
    unsafe { syscall3(SYS_udrv_dbg_print, buf as u64, len as u64, 0) as c_int }
}

/// forma_udrv_input_inject — HID 解码注入内核输入路径。
/// kind:1=键盘(原始 Set-1 scancode 字节流) 2=鼠标(8B 绝对报表)。
#[no_mangle]
pub extern "C" fn forma_udrv_input_inject(kind: c_uint, ptr: *const u8, len: usize) -> c_int {
    unsafe { syscall3(SYS_udrv_input_inject, kind as u64, ptr as u64, len as u64) as c_int }
}

/// forma_vol_name — 查询卷挂载点名(不含 /Volumes/ 前缀;返回长度,-1 未登记)。
#[no_mangle]
pub extern "C" fn forma_vol_name(disk: c_uint, buf: *mut c_char, max: usize) -> c_int {
    unsafe { syscall3(SYS_vol_name, disk as u64, buf as u64, max as u64) as c_int }
}

/// forma_getenv — 内核环境变量查询(key nul 结尾; 值写入 out, 返回长度)。
#[no_mangle]
pub extern "C" fn forma_getenv(name: *const c_char, out: *mut c_char, out_len: size_t) -> ssize_t {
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

/// poweroff — 关机。
#[no_mangle]
pub extern "C" fn poweroff() -> ! {
    unsafe { syscall0(SYS_reboot) };
    loop { core::hint::spin_loop() }
}

/// forma_mmap — 内核匿名映射(len 字节, RW; 与 dynrt::syscall::mmap 同语义)。
#[no_mangle]
pub extern "C" fn forma_mmap(len: usize) -> i64 {
    unsafe { syscall6(SYS_mmap, 0, len as u64, (PROT_READ | PROT_WRITE) as u64, MAP_ANONYMOUS as u64, (-1i64) as u64, 0) }
}

/// forma_swapout — 强制换出一轮压缩池, 返回本轮换出页数。
#[no_mangle]
pub extern "C" fn forma_swapout() -> i32 {
    unsafe { syscall1(SYS_swapout, 0) as i32 }
}
// ===== forma IPC 原语封装（320-348）、ptrace(101)、sigrestorer(150)、sched(143-145) =====

/// forma_port_create — 创建 IPC 端口（rt_class 实时类）。
#[no_mangle]
pub extern "C" fn forma_port_create(rt_class: u32) -> i64 {
    unsafe { syscall1(SYS_port_create, rt_class as u64) }
}

/// forma_port_send — 发送消息（可携带权能）。
#[no_mangle]
pub extern "C" fn forma_port_send(cap: i64, msg: *const u8, msg_len: usize, caps: *const u32, caps_len: usize) -> i64 {
    unsafe { syscall5(SYS_port_send, cap as u64, msg as u64, msg_len as u64, caps as u64, caps_len as u64) }
}

/// forma_port_recv_timeout — 带超时接收（毫秒；0 = tryrecv；超时返 EAGAIN）。
#[no_mangle]
pub extern "C" fn forma_port_recv_timeout(cap: i64, buf: *mut u8, buf_len: usize, caps: *mut u32, caps_len: usize, timeout_ms: u32) -> i64 {
    unsafe { syscall6(SYS_port_recv_timeout, cap as u64, buf as u64, buf_len as u64, caps as u64, caps_len as u64, timeout_ms as u64) }
}

/// forma_ns_watch — 注册 namespace watch 端口（ns_filter=0 关注全部）。
#[no_mangle]
pub extern "C" fn forma_ns_watch(watch_cap: i64, ns_filter: u32) -> i32 {
    unsafe { syscall2(SYS_ns_watch, watch_cap as u64, ns_filter as u64) as i32 }
}

/// forma_ns_set_info — 设置服务条目类别与元数据。
#[no_mangle]
pub extern "C" fn forma_ns_set_info(ns_cap: i64, name: *const c_char, kind: u32, meta: *const u8, meta_len: usize) -> i32 {
    unsafe { syscall5(SYS_ns_set_info, ns_cap as u64, name as u64, kind as u64, meta as u64, meta_len as u64) as i32 }
}

/// forma_shm_resize — 调整共享内存区大小（无映射时允许；增长拷贝/缩短截尾）。
#[no_mangle]
pub extern "C" fn forma_shm_resize(shm_cap: i64, new_size: u64) -> i32 {
    unsafe { syscall2(SYS_shm_resize, shm_cap as u64, new_size) as i32 }
}

/// forma_blk_flush — 块层 flush(回写 + 设备 FLUSH)。
#[no_mangle]
pub extern "C" fn forma_blk_flush() -> i64 {
    unsafe { syscall1(SYS_blk_flush, 0) }
}

/// forma_snap_create — 创建块级快照,返回快照 id(负数 = errno)。
#[no_mangle]
pub extern "C" fn forma_snap_create() -> i64 {
    unsafe { syscall1(SYS_snap_create, 0) }
}

/// forma_snap_list — 列出活跃快照 id(每 id 8 字节 LE),返回个数。
#[no_mangle]
pub extern "C" fn forma_snap_list(buf: *mut u8, max: usize) -> i64 {
    unsafe { syscall2(SYS_snap_list, buf as u64, max as u64) }
}

/// forma_snap_restore — 恢复快照(整树回滚 + FS 重挂载)。
#[no_mangle]
pub extern "C" fn forma_snap_restore(id: u64) -> i64 {
    unsafe { syscall1(SYS_snap_restore, id) }
}

/// forma_snap_delete — 删除快照。
#[no_mangle]
pub extern "C" fn forma_snap_delete(id: u64) -> i64 {
    unsafe { syscall1(SYS_snap_delete, id) }
}

/// forma_ioq_submit — IOQ 统一提交原语（批量控制操作 + CQE 完成端口）。
#[no_mangle]
pub extern "C" fn forma_ioq_submit(ops_ptr: u64, count: u32, cqe_port_fd: u32) -> i64 {
    unsafe { syscall3(SYS_ioq_submit, ops_ptr, count as u64, cqe_port_fd as u64) }
}

/// forma_port_recv — 阻塞接收消息（可接收权能）。
#[no_mangle]
pub extern "C" fn forma_port_recv(cap: i64, buf: *mut u8, buf_len: usize, caps: *mut u32, caps_len: usize) -> i64 {
    unsafe { syscall5(SYS_port_recv, cap as u64, buf as u64, buf_len as u64, caps as u64, caps_len as u64) }
}

/// forma_port_tryrecv — 非阻塞接收（无消息返回 -EAGAIN）。
#[no_mangle]
pub extern "C" fn forma_port_tryrecv(cap: i64, buf: *mut u8, buf_len: usize) -> i64 {
    unsafe { syscall3(SYS_port_tryrecv, cap as u64, buf as u64, buf_len as u64) }
}

/// forma_port_setopt — 端口选项。
#[no_mangle]
pub extern "C" fn forma_port_setopt(cap: i64, opt: u32) -> i64 {
    unsafe { syscall2(SYS_port_setopt, cap as u64, opt as u64) }
}

/// forma_port_accept — 接受连接。
#[no_mangle]
pub extern "C" fn forma_port_accept(cap: i64, out_ptr: u64) -> i64 {
    unsafe { syscall2(SYS_port_accept, cap as u64, out_ptr) }
}

/// forma_port_poll — 查询端口就绪。
#[no_mangle]
pub extern "C" fn forma_port_poll(cap: i64) -> i64 {
    unsafe { syscall1(SYS_port_poll, cap as u64) }
}

/// forma_sig_create — 创建信号量（init 初始计数）。
#[no_mangle]
pub extern "C" fn forma_sig_create(init: u32) -> i64 {
    unsafe { syscall1(SYS_signal_create, init as u64) }
}

/// forma_sig_post — 信号量 V 操作。
#[no_mangle]
pub extern "C" fn forma_sig_post(cap: i64) -> i64 {
    unsafe { syscall1(SYS_signal_post, cap as u64) }
}

/// forma_sig_trywait — 信号量 P 操作（非阻塞）。
#[no_mangle]
pub extern "C" fn forma_sig_trywait(cap: i64) -> i64 {
    unsafe { syscall1(SYS_signal_trywait, cap as u64) }
}

/// forma_ipc_shm_create — 创建 IPC 共享内存对象（size 字节）。
#[no_mangle]
pub extern "C" fn forma_ipc_shm_create(size: usize) -> i64 {
    unsafe { syscall1(SYS_shm_create_ipc, size as u64) }
}

/// forma_ipc_shm_map — 映射 IPC 共享内存。
#[no_mangle]
pub extern "C" fn forma_ipc_shm_map(cap: i64) -> i64 {
    unsafe { syscall1(SYS_shm_map, cap as u64) }
}

/// forma_ipc_shm_unmap — 解除映射。
#[no_mangle]
pub extern "C" fn forma_ipc_shm_unmap(cap: i64) -> i64 {
    unsafe { syscall1(SYS_shm_unmap, cap as u64) }
}

/// forma_ipc_shm_get_attrs — 查询共享内存属性。
#[no_mangle]
pub extern "C" fn forma_ipc_shm_get_attrs(cap: i64, out: *mut u8) -> i64 {
    unsafe { syscall2(SYS_shm_get_attrs, cap as u64, out as u64) }
}

/// forma_ipc_shm_create_ex — 创建共享内存（带属性）。
#[no_mangle]
pub extern "C" fn forma_ipc_shm_create_ex(size: usize, attrs: u32) -> i64 {
    unsafe { syscall2(SYS_shm_create_ex, size as u64, attrs as u64) }
}

/// forma_ipc_shm_attrs_ex — 查询扩展属性。
#[no_mangle]
pub extern "C" fn forma_ipc_shm_attrs_ex(cap: i64, out: *mut u8) -> i64 {
    unsafe { syscall2(SYS_shm_attrs_ex, cap as u64, out as u64) }
}

/// forma_ns_create — 创建命名空间（name 指针或 NULL 匿名）。
#[no_mangle]
pub extern "C" fn forma_ns_create(name: *const u8) -> i64 {
    unsafe { syscall1(SYS_ns_create, name as u64) }
}

/// forma_ns_register — 在命名空间注册端口。
#[no_mangle]
pub extern "C" fn forma_ns_register(ns: i64, port_cap: i64) -> i64 {
    unsafe { syscall2(SYS_ns_register, ns as u64, port_cap as u64) }
}

/// forma_ns_lookup — 按名查找端口。
#[no_mangle]
pub extern "C" fn forma_ns_lookup(name: *const u8, out_cap: *mut u32) -> i64 {
    unsafe { syscall2(SYS_ns_lookup, name as u64, out_cap as u64) }
}

/// forma_ns_list — 枚举命名空间条目。
#[no_mangle]
pub extern "C" fn forma_ns_list(buf: *mut u8, len: usize) -> i64 {
    unsafe { syscall2(SYS_ns_list, buf as u64, len as u64) }
}

/// forma_ns_unregister — 注销命名空间。
#[no_mangle]
pub extern "C" fn forma_ns_unregister(ns_cap: i64) -> i64 {
    unsafe { syscall1(SYS_ns_unregister, ns_cap as u64) }
}

/// forma_ns_register_named — 在指定命名空间内按名注册端口。
#[no_mangle]
pub extern "C" fn forma_ns_register_named(ns: i64, name: *const u8, port: i64) -> i64 {
    unsafe { syscall3(SYS_ns_register_n, ns as u64, name as u64, port as u64) }
}

/// forma_ns_lookup_in — 在指定命名空间内按名查找。
#[no_mangle]
pub extern "C" fn forma_ns_lookup_in(ns: i64, name: *const u8, out: *mut u32) -> i64 {
    unsafe { syscall3(SYS_ns_lookup_in, ns as u64, name as u64, out as u64) }
}

/// forma_cap_close — 关闭权能。
#[no_mangle]
pub extern "C" fn forma_cap_close(cap: i64) -> i64 {
    unsafe { syscall1(SYS_cap_close, cap as u64) }
}

/// forma_cap_clone — 复制权能。
#[no_mangle]
pub extern "C" fn forma_cap_clone(cap: i64) -> i64 {
    unsafe { syscall1(SYS_cap_clone, cap as u64) }
}

/// forma_cap_get_type — 查询权能类型。
#[no_mangle]
pub extern "C" fn forma_cap_get_type(cap: i64) -> i64 {
    unsafe { syscall1(SYS_cap_get_type, cap as u64) }
}

/// forma_cap_clone_rights — 按权限集复制权能。
#[no_mangle]
pub extern "C" fn forma_cap_clone_rights(cap: i64, rights: u32) -> i64 {
    unsafe { syscall2(SYS_cap_clone_r, cap as u64, rights as u64) }
}

/// forma_ptrace — 进程跟踪原语。
#[no_mangle]
pub extern "C" fn forma_ptrace(request: u64, pid: u64, addr: u64, data: u64) -> i64 {
    unsafe { syscall4(SYS_ptrace, request, pid, addr, data) }
}

/// forma_sigrestorer — 注册信号恢复蹦床。
#[no_mangle]
pub extern "C" fn forma_sigrestorer(addr: u64) -> i32 {
    unsafe { syscall1(SYS_sigrestorer, addr) as i32 }
}

/// sched_setscheduler — 设置调度策略与优先级（POSIX sched_param 首字段即优先级）。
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

// -----------------------------------------------------------------------
// send_with_reply（Phase B）：基于 RecordHeader 的同步 RPC 便捷封装。
// 请求 = [RecordHeader][req]，caps[0] = 回复端口 PortRecv 能力；
// 回复 = [RecordHeader][payload]，correlation 必须原样带回。
// -----------------------------------------------------------------------
use forma_abi::ipc::{RecordHeader, REC_MAGIC, REC_FLAG_REPLY, REC_HDR_SIZE};

static NEXT_CORRELATION: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(1);

/// 同步 RPC：向 svc_cap 发送 what+req，阻塞等待回复（timeout_ms）。
/// 成功返回回复载荷字节数（不含头），负值 = errno。
/// reply_caps 收回复携带的能力（可为空切片）。
pub fn forma_send_with_reply(
    svc_cap: i64,
    what: u32,
    req: &[u8],
    reply: &mut [u8],
    reply_caps: &mut [u32],
    timeout_ms: u32,
) -> i64 {
    if req.len() > 4096 - REC_HDR_SIZE || reply.len() > 4096 - REC_HDR_SIZE {
        return -90; // EMSGSIZE
    }
    // 1. 回复端口（Control 类）。
    let reply_cap = unsafe { forma_port_create(0) };
    if reply_cap < 0 { return reply_cap; }
    let rc = rpc_inner(svc_cap, what, req, reply, reply_caps, timeout_ms, reply_cap);
    // 2. 关闭回复端口（无论成败）。
    unsafe { forma_cap_close(reply_cap) };
    rc
}

fn rpc_inner(
    svc_cap: i64,
    what: u32,
    req: &[u8],
    reply: &mut [u8],
    reply_caps: &mut [u32],
    timeout_ms: u32,
    reply_cap: i64,
) -> i64 {
    let correlation = NEXT_CORRELATION.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    // 3. 组帧：头 + 请求。
    let mut frame = [0u8; 4096];
    let hdr = RecordHeader {
        magic: REC_MAGIC,
        flags: REC_FLAG_REPLY,
        what,
        _pad: 0,
        correlation,
        reply_to: 0,
        reserved: 0,
    };
    let hdr_bytes = unsafe {
        core::slice::from_raw_parts(
            &hdr as *const RecordHeader as *const u8,
            core::mem::size_of::<RecordHeader>(),
        )
    };
    frame[..REC_HDR_SIZE].copy_from_slice(hdr_bytes);
    frame[REC_HDR_SIZE..REC_HDR_SIZE + req.len()].copy_from_slice(req);
    let total = REC_HDR_SIZE + req.len();
    // 4. 发送（caps[0] = 回复端口能力）。
    let reply_cap32 = reply_cap as u32;
    let sr = unsafe { forma_port_send(svc_cap, frame.as_ptr(), total, &reply_cap32, 1) };
    if sr < 0 { return sr; }
    // 5. 等回复（头+载荷一起收，校验后剥头；回复能力由内核写入 rcaps）。
    let mut rbuf = [0u8; 4096];
    let mut rcaps = [0u32; 8];
    let n = unsafe {
        forma_port_recv_timeout(reply_cap, rbuf.as_mut_ptr(), 4096, rcaps.as_mut_ptr(), 8, timeout_ms)
    };
    if n < 0 { return n; }
    if (n as usize) < REC_HDR_SIZE { return -22; } // EINVAL
    // 6. 校验 magic + correlation。
    let rh = unsafe { &*(rbuf.as_ptr() as *const RecordHeader) };
    if rh.magic != REC_MAGIC { return -22; }
    if rh.correlation != correlation { return -22; }
    let payload = (n as usize) - REC_HDR_SIZE;
    let take = payload.min(reply.len());
    reply[..take].copy_from_slice(&rbuf[REC_HDR_SIZE..REC_HDR_SIZE + take]);
    let cc = reply_caps.len().min(8);
    reply_caps[..cc].copy_from_slice(&rcaps[..cc]);
    take as i64
}

// -----------------------------------------------------------------------
// Phase P：内核统计/单进程查询（sysmgr 服务 /proc 数据面用）
// -----------------------------------------------------------------------

/// forma_kstat — 内核全局统计快照（40B：mem_total_kb/mem_free_kb/
/// idle_ticks/ctx_switches/uptime_secs，各 u64 LE）。0 = 成功。
#[no_mangle]
pub extern "C" fn forma_kstat(out: *mut u8) -> i32 {
    unsafe { syscall1(SYS_kstat, out as u64) as i32 }
}

/// forma_proc_info — 单进程结构化查询（root-only；184B 记录见 ABI 注释）。
#[no_mangle]
pub extern "C" fn forma_proc_info(pid: u32, out: *mut u8) -> i32 {
    unsafe { syscall2(SYS_proc_info, pid as u64, out as u64) as i32 }
}

/// forma_proc_env — 单进程环境块拷贝（root-only），返回字节数。
#[no_mangle]
pub extern "C" fn forma_proc_env(pid: u32, out: *mut u8, out_len: usize) -> i32 {
    unsafe { syscall3(SYS_proc_env, pid as u64, out as u64, out_len as u64) as i32 }
}

/// forma_rtc_read — 读 CMOS RTC（20B "YYYY-MM-DD HH:MM:SS\n"，661）。
#[no_mangle]
pub extern "C" fn forma_rtc_read(buf: *mut u8, buf_len: usize) -> i32 {
    unsafe { syscall2(SYS_rtc_read, buf as u64, buf_len as u64) as i32 }
}

/// forma_ns_list_ex — 列出服务条目（含 kind/port/meta，128B/条），返回条数。
#[no_mangle]
pub extern "C" fn forma_ns_list_ex(buf: *mut u8, buf_len: usize) -> i32 {
    unsafe { syscall2(SYS_ns_list_ex, buf as u64, buf_len as u64) as i32 }
}

/// forma_port_create_ex — 扩展创建（flags 位 0 = 抢占式并发流，root-only）。
#[no_mangle]
pub extern "C" fn forma_port_create_ex(rt_class: u32, flags: u32) -> i64 {
    unsafe { syscall2(SYS_port_create_ex, rt_class as u64, flags as u64) }
}

/// forma_port_send_ex — 按带发送（band>0 需 root 且端口为抢占式）。
#[no_mangle]
pub extern "C" fn forma_port_send_ex(cap: i64, msg: *const u8, msg_len: usize, caps: *const u32, caps_len: usize, band: u32) -> i64 {
    unsafe { syscall6(SYS_port_send_ex, cap as u64, msg as u64, msg_len as u64, caps as u64, caps_len as u64, band as u64) }
}
