// dactest — DAC（自主访问控制）模块自验证测试。
//
// 覆盖：三元组身份查询一致性、seteuid/setreuid/setresuid 语义与 EPERM
// 边界、setgroups 权限与容量、getpwuid_r 文件解析、文件 DAC（chmod/
// faccessat 链路）、exec 无 x 位拒绝、审计环可见性。
// 全绿输出 [PASS]；任何失败输出 [FAIL] 并以退出码 1 结束。
// 建议以 root 与 user1 两种身份各跑一次（服务身份降权后的行为差异由
// 条件分支覆盖）。
use libc;
use std::sync::atomic::{AtomicBool, Ordering};

static FAILED: AtomicBool = AtomicBool::new(false);

fn check(name: &str, ok: bool) {
    println!("{} {}", if ok { "[PASS]" } else { "[FAIL]" }, name);
    if !ok {
        FAILED.store(true, Ordering::SeqCst);
    }
}

const AT_FDCWD: libc::c_int = -100;
/// open(2) 的 flags 走用户态 ABI 约定值（O_CREAT=0x40），不是内核 vfs
/// 内部表示（O_CREAT=0x04）。
const O_CREAT: libc::c_int = libc::O_CREAT;
const O_RDWR: libc::c_int = libc::O_RDWR;
const NGROUPS_MAX: usize = 16;

// 统一走 libc(libSystem) 封装;程序禁止裸 syscall(用户约束,verify 强制)。
// libc 约定:失败返回 -1 并置 errno(旧裸调用为负 errno,断言已随之调整)。
unsafe fn x_getresuid(r: &mut u32, e: &mut u32, s: &mut u32) -> i32 {
    libc::getresuid(r, e, s)
}
unsafe fn x_getresgid(r: &mut u32, e: &mut u32, s: &mut u32) -> i32 {
    libc::getresgid(r, e, s)
}
unsafe fn x_open(path: &[u8], flags: libc::c_int) -> i32 {
    libc::open(path.as_ptr() as *const libc::c_char, flags)
}
unsafe fn x_close(fd: i32) -> i32 { libc::close(fd) }
unsafe fn x_read(fd: i32, buf: &mut [u8]) -> isize {
    libc::read(fd, buf.as_mut_ptr() as *mut libc::c_void, buf.len())
}
unsafe fn errno_now() -> i32 { *libc::__errno_location() }

fn main() {
    let me = unsafe { libc::geteuid() } as i64;
    let is_root = me == 0;
    println!("dactest: euid={} root={}", me, is_root);

    // T1 身份三元组一致性：getresuid/getresgid 写回与 get* 一致。
    let mut r_uid: u32 = 0;
    let mut e_uid: u32 = 0;
    let mut s_uid: u32 = 0;
    let rc = unsafe { x_getresuid(&mut r_uid, &mut e_uid, &mut s_uid) };
    check("getresuid-writeback", rc == 0 && e_uid == me as u32);
    let mut r_gid: u32 = 0;
    let mut e_gid: u32 = 0;
    let mut s_gid: u32 = 0;
    let rc = unsafe { x_getresgid(&mut r_gid, &mut e_gid, &mut s_gid) };
    check("getresgid-writeback", rc == 0 && e_gid == unsafe { libc::getegid() } as u32);

    // T2 seteuid 边界：非 root 换到不在 {ruid, suid} 的值必须 EPERM；
    // root（特权进程）可设任意值，suid 保留旧 euid 供返回——POSIX 行为。
    if is_root {
        let rc1 = unsafe { libc::seteuid(1234) };
        let now = unsafe { libc::geteuid() } as i64;
        let rc2 = unsafe { libc::seteuid(0) };
        let back = unsafe { libc::geteuid() } as i64;
        check("seteuid-privileged-any", rc1 == 0 && now == 1234 && rc2 == 0 && back == 0);
    } else {
        let rc = unsafe { libc::seteuid(1234) };
        check("seteuid-outside-set-eperm", rc < 0);
    }

    // T3 seteuid 往返（root 可降可升；非 root 仅原地）。
    if is_root {
        // 防御性复位：前面的测试不应残留非 root euid。
        let _ = unsafe { libc::seteuid(0) };
        let rc1 = unsafe { libc::seteuid(1000) };
        let mid = unsafe { libc::geteuid() } as i64;
        let rc2 = unsafe { libc::seteuid(0) };
        let back = unsafe { libc::geteuid() } as i64;
        check("seteuid-roundtrip", rc1 == 0 && mid == 1000 && rc2 == 0 && back == 0);
    } else {
        let rc = unsafe { libc::seteuid(1000) };
        check("seteuid-self-ok", rc == 0);
    }

    // T4 setreuid 语义：root 换 ruid 后用 setresuid 整体复位。
    if is_root {
        let rc1 = unsafe { libc::setreuid(1000, u32::MAX) };
        let new_r = unsafe { libc::getuid() } as i64;
        let rc2 = unsafe { libc::setresuid(0, 0, 0) };
        let restored = unsafe { libc::getuid() } as i64;
        check("setreuid-swap-and-restore", rc1 == 0 && new_r == 1000 && rc2 == 0 && restored == 0);
    } else {
        let rc = unsafe { libc::setreuid(u32::MAX, u32::MAX) };
        check("setreuid-noop-ok", rc == 0);
    }

    // T5 setresuid 完整往返。
    if is_root {
        let rc = unsafe { libc::setresuid(u32::MAX, u32::MAX, u32::MAX) };
        check("setresuid-noop-ok", rc == 0);
    } else {
        // 非 root：把 (r,e,s) 各写回自身是允许的。
        let rc = unsafe { libc::setresuid(1000, 1000, 1000) };
        check("setresuid-self-ok", rc == 0);
    }

    // T6 getgroups 查询：size=0 探测，再实际读取。
    let n = unsafe { libc::getgroups(0, core::ptr::null_mut()) } as i64;
    let mut gids = [0u32; NGROUPS_MAX];
    let n2 = if n > 0 {
        (unsafe { libc::getgroups(n as libc::c_int, gids.as_mut_ptr()) } as i64)
    } else {
        0
    };
    check("getgroups-query", n >= 0 && (n <= NGROUPS_MAX as i64) && n2 == n);

    // T7 setgroups：root 可设 16 组、17 个拒绝；非 root 一律 EPERM。
    if is_root {
        let mut full = [1000u32; NGROUPS_MAX];
        let rc1 = unsafe { libc::setgroups(NGROUPS_MAX, full.as_ptr()) };
        let q = unsafe { libc::getgroups(0, core::ptr::null_mut()) } as i64;
        let mut over = [1000u32; NGROUPS_MAX + 1];
        let rc2 = unsafe { libc::setgroups(NGROUPS_MAX + 1, over.as_ptr()) };
        // 清空恢复
        let rc3 = unsafe { libc::setgroups(0, core::ptr::null()) };
        check("setgroups-root-capacity", rc1 == 0 && q == NGROUPS_MAX as i64 && rc2 < 0 && rc3 == 0);
        let _ = &mut full;
    } else {
        let one = [1000u32; 1];
        let rc = unsafe { libc::setgroups(1, one.as_ptr()) };
        check("setgroups-noneroot-eperm", rc < 0);
    }

    // T8 getpwuid_r 文件解析（/Config/accounts/passwd）。
    let mut pwd: libc::passwd = unsafe { core::mem::zeroed() };
    let mut pwbuf = [0u8; 512];
    let mut result: *mut libc::passwd = core::ptr::null_mut();
    let rc = unsafe {
        libc::getpwuid_r(
            me as libc::uid_t,
            &mut pwd,
            pwbuf.as_mut_ptr() as *mut libc::c_char,
            pwbuf.len(),
            &mut result,
        )
    };
    let uid_match = !result.is_null() && unsafe { (*result).pw_uid } == me as u32;
    check("getpwuid-r-finds-entry", rc == 0 && uid_match);

    // T9 文件 DAC 链路：create → chmod → faccessat → unlink。
    // 预检：逐级 open /State 与 /State/temp，定位 ENOENT 来源。
    let p_state = b"/State\0";
    let rc_state = unsafe { x_open(p_state, 0) };
    if rc_state >= 0 {
        let _ = unsafe { x_close(rc_state) };
    }
    let p_temp = b"/State/temp\0";
    let rc_temp = unsafe { x_open(p_temp, 0) };
    if rc_temp >= 0 {
        let _ = unsafe { x_close(rc_temp) };
    }
    println!(
        "  pre-check open(/State)={} open(/State/temp)={}",
        rc_state, rc_temp
    );
    let path = b"/State/temp/dactest.tmp\0";
    let fd = unsafe { x_open(path, O_CREAT | O_RDWR) };
    check("open-create", fd >= 0);
    if fd < 0 {
        println!("  open-create rc={} (errno={})", fd, unsafe { errno_now() });
    }
    if fd >= 0 {
        let _ = unsafe { x_close(fd) };
        let rc_chmod = unsafe { libc::fchmodat(AT_FDCWD, path.as_ptr() as *const libc::c_char, 0o640, 0) };
        let rc_acc = unsafe {
            libc::faccessat(AT_FDCWD, path.as_ptr() as *const libc::c_char, 4, 0) // R_OK
        };
        let rc_unlink = unsafe { libc::unlinkat(AT_FDCWD, path.as_ptr() as *const libc::c_char, 0) };
        check("chmod-access-unlink", rc_chmod == 0 && rc_acc == 0 && rc_unlink == 0);
    }

    // T10 exec 无 x 位文件拒绝（service.conf 是 0644）。
    let conf = b"/Config/system/service.conf\0";
    let mut argv = [conf.as_ptr(), core::ptr::null()];
    let rc = unsafe { libc::execve(conf.as_ptr() as *const libc::c_char, argv.as_ptr() as *const *const libc::c_char, core::ptr::null()) };
    check("exec-no-x-bit-eacces", rc < 0);
    let _ = &mut argv;

    // T11 审计环可见：/State/security/dac 可读且含记录头。
    let dac = b"/State/security/dac\0";
    let fd = unsafe { x_open(dac, 0) };
    if fd >= 0 {
        let mut buf = [0u8; 128];
        let n = unsafe { x_read(fd, &mut buf) };
        let _ = unsafe { x_close(fd) };
        let text = core::str::from_utf8(&buf[..(n.max(0) as usize).min(buf.len())]).unwrap_or("");
        check("audit-dac-readable", n > 0 && text.contains("# dac audit"));
    } else {
        check("audit-dac-readable", false);
    }

    // T12 shadow 文件 DAC：口令哈希只对 root 可读（init 首启迁移产生
    // /Config/accounts/shadow，0400 root；passwd 字段 2 迁移后为 "x"）。
    let shp = b"/Config/accounts/shadow\0";
    if is_root {
        let fd = unsafe { x_open(shp, 0) };
        let mut ok = fd >= 0;
        if fd >= 0 {
            let mut buf = [0u8; 128];
            let n = unsafe { x_read(fd, &mut buf) };
            let _ = unsafe { x_close(fd) };
            let text = core::str::from_utf8(&buf[..(n.max(0) as usize).min(buf.len())]).unwrap_or("");
            // 迁移后应含 $6$ 哈希行（明文种子已被 init 哈希化）
            ok = ok && text.contains("$6$");
        }
        check("shadow-root-readable", ok);
    } else {
        let fd = unsafe { x_open(shp, 0) };
        // 非 root：0400 root 属主 → open 必须 EACCES
        check("shadow-user-eacces", fd == -1 && unsafe { errno_now() } == libc::EACCES);
        if fd >= 0 {
            let _ = unsafe { x_close(fd) };
        }
    }

    // T13 crypt(3) 字节兼容性：SHA-crypt 规格文档公开测试向量
    // （"Hello world!"），验证 libsystem crypt(3) 与 libxcrypt 字节一致。
    {
        use core::ffi::CStr;
        let vectors: [(&str, &str); 2] = [
            (
                "Hello world!",
                "$6$saltstring$svn8UoSVapNtMuq1ukKS4tPQd8iKwSMHWjl/O817G3uBnIFNjnQJuesI68u4OTLiBFdcbYEdFCoEOfaS35inz1",
            ),
            (
                "Hello world!",
                "$5$saltstring$5B8vYYiY.CVt1RlTTf8KbXBH3hsxY/GNooZaBBGWEc5",
            ),
        ];
        for (i, (pass, setting)) in vectors.iter().enumerate() {
            let name = if i == 0 { "crypt-sha512-vector" } else { "crypt-sha256-vector" };
            let cpass = std::ffi::CString::new(*pass).unwrap();
            let csalt = std::ffi::CString::new(*setting).unwrap();
            let ret = unsafe { libc::crypt(cpass.as_ptr(), csalt.as_ptr()) };
            let ok = if ret.is_null() {
                false
            } else {
                unsafe { CStr::from_ptr(ret) }.to_bytes() == setting.as_bytes()
            };
            check(name, ok);
        }
    }

    // T14 CSPRNG: the kernel getrandom must produce distinct, non-zero bytes.
    {
        let mut a = [0u8; 32];
        let mut b = [0u8; 32];
        let ra = unsafe { libc::getrandom(a.as_mut_ptr() as *mut libc::c_void, a.len(), 0) };
        let rb = unsafe { libc::getrandom(b.as_mut_ptr() as *mut libc::c_void, b.len(), 0) };
        let nonzero = a.iter().any(|&x| x != 0);
        check("getrandom-csprng", ra == 32 && rb == 32 && nonzero && a != b);
    }

    // T15 capability rights: an O_RDWR file starts with READ|WRITE, then
    // cap_restrict(CAP_READ) makes write() fail without closing the fd.
    {
        let path = b"/State/temp/sectest-cap\0";
        let fd = unsafe {
            libc::open(
                path.as_ptr() as *const libc::c_char,
                libc::O_RDWR | libc::O_CREAT,
                0o600 as libc::mode_t,
            )
        };
        let mut ok = fd >= 0;
        if fd >= 0 {
            let mut info = [0u8; abi::security::CAP_INFO_SIZE];
            let q = unsafe {
                libc::cap_query(fd, info.as_mut_ptr() as *mut libc::c_void)
            };
            let ty = u32::from_le_bytes(info[0..4].try_into().unwrap());
            let rights = u32::from_le_bytes(info[4..8].try_into().unwrap());
            let r = unsafe {
                libc::cap_restrict(fd, abi::security::CAP_READ)
            };
            let w = unsafe { libc::write(fd, b"x".as_ptr() as *const libc::c_void, 1) };
            ok = ok
                && q == 0
                && ty == abi::security::CAP_TYPE_FILE
                && rights & abi::security::CAP_READ != 0
                && rights & abi::security::CAP_WRITE != 0
                && r == 0
                && w == -1
                && unsafe { errno_now() } == libc::EACCES;
            let _ = unsafe { x_close(fd) };
            let _ = unsafe { libc::unlink(path.as_ptr() as *const libc::c_char) };
        }
        check("cap-rights-restrict", ok);
    }

    // T15b POSIX RLIMIT_NOFILE: run in a clean child so inherited fds do not
    // make the result depend on earlier tests.
    {
        let pid = unsafe { libc::fork() };
        if pid == 0 {
            for fd in 3..64 {
                let _ = unsafe { libc::close(fd) };
            }
            let mut old = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
            let got = unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut old) };
            let low = libc::rlimit { rlim_cur: 6, rlim_max: old.rlim_max };
            let set = unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &low) };
            let mut n = 0usize;
            let mut emfile = false;
            while n < 8 {
                let fd = unsafe {
                    libc::open(b"/State\0".as_ptr() as *const libc::c_char, libc::O_RDONLY)
                };
                if fd < 0 {
                    emfile = unsafe { errno_now() } == libc::EMFILE;
                    break;
                }
                n += 1;
            }
            let ok = got == 0 && set == 0 && n == 3 && emfile;
            unsafe { libc::_exit(if ok { 0 } else { 1 }) };
        } else if pid > 0 {
            let mut status = 0;
            let _ = unsafe { libc::waitpid(pid, &mut status, 0) };
            check("rlimit-nofile", status == 0);
        } else {
            check("rlimit-nofile", false);
        }
    }

    // T15c POSIX RLIMIT_NPROC is enforced at fork.
    {
        let mut old = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
        // 已知问题（0005 §12.95）：动态链接下 libc 的 getrlimit/setrlimit
        // （以及 prlimit64）都不会落内核——内核侧 sys_getrlimit /
        // sys_prlimit64 一次都没被调用（Vfs 21/22/23 探针为 0），
        // setrlimit 返回 0 但限制没生效。本用例因此在 rlimit-nproc 上失败，
        // 需要在 dynlinker/libsystem 的符号解析侧修复后再启用。
        let got = unsafe { libc::getrlimit(libc::RLIMIT_NPROC, &mut old) };
        let low = libc::rlimit { rlim_cur: 1, rlim_max: old.rlim_max };
        let set = unsafe { libc::setrlimit(libc::RLIMIT_NPROC, &low) };
        let pid = unsafe { libc::fork() };
        let denied = pid < 0 && unsafe { errno_now() } == libc::EAGAIN;
        if pid == 0 {
            unsafe { libc::_exit(0) };
        } else if pid > 0 {
            let mut status = 0;
            let _ = unsafe { libc::waitpid(pid, &mut status, 0) };
        }
        let restore = unsafe { libc::setrlimit(libc::RLIMIT_NPROC, &old) };
        if !(got == 0 && set == 0 && denied && restore == 0) {
            println!(
                "dactest: rlimit-nproc detail got={} set={} denied={} restore={} errno={}",
                got, set, denied, restore, unsafe { errno_now() }
            );
        }
        check("rlimit-nproc", got == 0 && set == 0 && denied && restore == 0);
    }

    // T16 audit: root can open the ring and read packed records.
    if is_root {
        let mut buf = [0u8; abi::security::AUDIT_RECORD_SIZE * 8];
        let opened = unsafe { libc::audit_open(abi::security::AUDIT_OPEN_FROM_START) };
        let n = if opened == 0 {
            unsafe { libc::audit_read(buf.as_mut_ptr() as *mut libc::c_void, buf.len()) }
        } else {
            -1
        };
        check("audit-open-read", opened == 0 && n >= abi::security::AUDIT_RECORD_SIZE as isize);
    }

    // T17 sandbox: READONLY_FS must deny a write open after entry.  This is
    // deliberately last (policies are monotonic and cannot be removed).
    {
        let token = unsafe { libc::sandbox_create(abi::security::SB_READONLY_FS, 0) };
        let entered = if token >= 0 {
            unsafe { libc::sandbox_enter(token) }
        } else {
            -1
        };
        let fd = unsafe {
            libc::open(
                b"/State/temp/sectest-sb\0".as_ptr() as *const libc::c_char,
                libc::O_WRONLY | libc::O_CREAT,
                0o600 as libc::mode_t,
            )
        };
        let denied = fd == -1 && unsafe { errno_now() } == libc::EPERM;
        if fd >= 0 {
            let _ = unsafe { x_close(fd) };
        }
        let mut info = [0u8; abi::security::SANDBOX_INFO_SIZE];
        let q = unsafe {
            libc::sandbox_query_policy(-1, info.as_mut_ptr() as *mut libc::c_void)
        };
        let flags = u32::from_le_bytes(info[0..4].try_into().unwrap());
        check(
            "sandbox-readonly-fs",
            token >= 0
                && entered == 0
                && denied
                && q == 0
                && flags & abi::security::SB_READONLY_FS != 0,
        );
        if token >= 0 {
            let _ = unsafe { x_close(token) };
        }
    }

    // T18 privilege drop: irreversible, sets privilege_locked and rejects a later
    // credential raise.
    {
        let r = unsafe { libc::privilege_drop(0) };
        let mut info = [0u8; abi::security::CRED_INFO_SIZE];
        let q = unsafe { libc::cred_get(info.as_mut_ptr() as *mut libc::c_void) };
        let flags = u32::from_le_bytes(info[96..100].try_into().unwrap());
        let raise = unsafe { libc::setuid(4242) };
        check(
            "privilege-drop",
            r == 0
                && q == 0
                && flags & abi::security::CRED_FLAG_PRIVILEGE_LOCKED != 0
                && raise == -1
                && unsafe { errno_now() } == libc::EPERM,
        );
    }

    if FAILED.load(Ordering::SeqCst) {
        println!("dactest: FAIL");
        std::process::exit(1);
    }
    println!("dactest: ALL GREEN");
}
