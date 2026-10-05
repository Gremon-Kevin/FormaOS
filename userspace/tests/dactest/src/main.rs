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

fn syscall1(n: u64, a: u64) -> i64 {
    let r: i64;
    unsafe {
        core::arch::asm!(
            "syscall",
            inlateout("rax") n => r,
            in("rdi") a,
            lateout("rcx") _,
            lateout("r11") _,
        );
    }
    r
}

fn syscall2(n: u64, a: u64, b: u64) -> i64 {
    let r: i64;
    unsafe {
        core::arch::asm!(
            "syscall",
            inlateout("rax") n => r,
            in("rdi") a,
            in("rsi") b,
            lateout("rcx") _,
            lateout("r11") _,
        );
    }
    r
}

fn syscall3(n: u64, a: u64, b: u64, c: u64) -> i64 {
    let r: i64;
    unsafe {
        core::arch::asm!(
            "syscall",
            inlateout("rax") n => r,
            in("rdi") a,
            in("rsi") b,
            in("rdx") c,
            lateout("rcx") _,
            lateout("r11") _,
        );
    }
    r
}

fn syscall4(n: u64, a: u64, b: u64, c: u64, d: u64) -> i64 {
    let r: i64;
    unsafe {
        core::arch::asm!(
            "syscall",
            inlateout("rax") n => r,
            in("rdi") a,
            in("rsi") b,
            in("rdx") c,
            in("r10") d,
            lateout("rcx") _,
            lateout("r11") _,
        );
    }
    r
}

fn check(name: &str, ok: bool) {
    println!("{} {}", if ok { "[PASS]" } else { "[FAIL]" }, name);
    if !ok {
        FAILED.store(true, Ordering::SeqCst);
    }
}

const AT_FDCWD: i64 = -100;
/// open(2) 的 flags 走用户态 ABI 约定值（O_CREAT=0x40），不是内核 vfs
/// 内部表示（O_CREAT=0x04）。
const O_CREAT: i64 = libc::O_CREAT as i64;
const O_RDWR: i64 = libc::O_RDWR as i64;
const NGROUPS_MAX: usize = 16;

fn main() {
    let me = syscall1(forma_abi::SYS_GETEUID as u64, 0);
    let is_root = me == 0;
    println!("dactest: euid={} root={}", me, is_root);

    // T1 身份三元组一致性：getresuid/getresgid 写回与 get* 一致。
    let mut r_uid: u32 = 0;
    let mut e_uid: u32 = 0;
    let mut s_uid: u32 = 0;
    let rc = syscall3(
        forma_abi::SYS_GETRESUID as u64,
        &mut r_uid as *mut u32 as u64,
        &mut e_uid as *mut u32 as u64,
        &mut s_uid as *mut u32 as u64,
    );
    check("getresuid-writeback", rc == 0 && e_uid == me as u32);
    let mut r_gid: u32 = 0;
    let mut e_gid: u32 = 0;
    let mut s_gid: u32 = 0;
    let rc = syscall3(
        forma_abi::SYS_GETRESGID as u64,
        &mut r_gid as *mut u32 as u64,
        &mut e_gid as *mut u32 as u64,
        &mut s_gid as *mut u32 as u64,
    );
    check("getresgid-writeback", rc == 0 && e_gid == syscall1(forma_abi::SYS_GETEGID as u64, 0) as u32);

    // T2 seteuid 边界：非 root 换到不在 {ruid, suid} 的值必须 EPERM；
    // root（特权进程）可设任意值，suid 保留旧 euid 供返回——POSIX 行为。
    if is_root {
        let rc1 = syscall1(forma_abi::SYS_SETEUID as u64, 1234);
        let now = syscall1(forma_abi::SYS_GETEUID as u64, 0);
        let rc2 = syscall1(forma_abi::SYS_SETEUID as u64, 0);
        let back = syscall1(forma_abi::SYS_GETEUID as u64, 0);
        check("seteuid-privileged-any", rc1 == 0 && now == 1234 && rc2 == 0 && back == 0);
    } else {
        let rc = syscall1(forma_abi::SYS_SETEUID as u64, 1234);
        check("seteuid-outside-set-eperm", rc < 0);
    }

    // T3 seteuid 往返（root 可降可升；非 root 仅原地）。
    if is_root {
        // 防御性复位：前面的测试不应残留非 root euid。
        let _ = syscall1(forma_abi::SYS_SETEUID as u64, 0);
        let rc1 = syscall1(forma_abi::SYS_SETEUID as u64, 1000);
        let mid = syscall1(forma_abi::SYS_GETEUID as u64, 0);
        let rc2 = syscall1(forma_abi::SYS_SETEUID as u64, 0);
        let back = syscall1(forma_abi::SYS_GETEUID as u64, 0);
        check("seteuid-roundtrip", rc1 == 0 && mid == 1000 && rc2 == 0 && back == 0);
    } else {
        let rc = syscall1(forma_abi::SYS_SETEUID as u64, 1000);
        check("seteuid-self-ok", rc == 0);
    }

    // T4 setreuid 语义：root 换 ruid 后用 setresuid 整体复位。
    if is_root {
        let rc1 = syscall2(forma_abi::SYS_SETREUID as u64, 1000, u64::MAX);
        let new_r = syscall1(forma_abi::SYS_GETUID as u64, 0);
        let rc2 = syscall3(
            forma_abi::SYS_SETRESUID as u64,
            0,
            0,
            0,
        );
        let restored = syscall1(forma_abi::SYS_GETUID as u64, 0);
        check("setreuid-swap-and-restore", rc1 == 0 && new_r == 1000 && rc2 == 0 && restored == 0);
    } else {
        let rc = syscall2(forma_abi::SYS_SETREUID as u64, u64::MAX, u64::MAX);
        check("setreuid-noop-ok", rc == 0);
    }

    // T5 setresuid 完整往返。
    if is_root {
        let rc = syscall3(forma_abi::SYS_SETRESUID as u64, u64::MAX, u64::MAX, u64::MAX);
        check("setresuid-noop-ok", rc == 0);
    } else {
        // 非 root：把 (r,e,s) 各写回自身是允许的。
        let rc = syscall3(forma_abi::SYS_SETRESUID as u64, 1000, 1000, 1000);
        check("setresuid-self-ok", rc == 0);
    }

    // T6 getgroups 查询：size=0 探测，再实际读取。
    let n = syscall2(forma_abi::SYS_GETGROUPS as u64, 0, 0);
    let mut gids = [0u32; NGROUPS_MAX];
    let n2 = if n > 0 {
        syscall2(
            forma_abi::SYS_GETGROUPS as u64,
            n as u64,
            gids.as_mut_ptr() as u64,
        )
    } else {
        0
    };
    check("getgroups-query", n >= 0 && (n <= NGROUPS_MAX as i64) && n2 == n);

    // T7 setgroups：root 可设 16 组、17 个拒绝；非 root 一律 EPERM。
    if is_root {
        let mut full = [1000u32; NGROUPS_MAX];
        let rc1 = syscall2(
            forma_abi::SYS_SETGROUPS as u64,
            NGROUPS_MAX as u64,
            full.as_mut_ptr() as u64,
        );
        let q = syscall2(forma_abi::SYS_GETGROUPS as u64, 0, 0);
        let mut over = [1000u32; NGROUPS_MAX + 1];
        let rc2 = syscall2(
            forma_abi::SYS_SETGROUPS as u64,
            (NGROUPS_MAX + 1) as u64,
            over.as_mut_ptr() as u64,
        );
        // 清空恢复
        let rc3 = syscall2(forma_abi::SYS_SETGROUPS as u64, 0, 0);
        check("setgroups-root-capacity", rc1 == 0 && q == NGROUPS_MAX as i64 && rc2 < 0 && rc3 == 0);
        let _ = &mut full;
    } else {
        let one = [1000u32; 1];
        let rc = syscall2(forma_abi::SYS_SETGROUPS as u64, 1, one.as_ptr() as u64);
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
    let rc_state = syscall3(forma_abi::SYS_OPEN as u64, p_state.as_ptr() as u64, 0, 0);
    if rc_state >= 0 {
        let _ = syscall1(forma_abi::SYS_CLOSE as u64, rc_state as u64);
    }
    let p_temp = b"/State/temp\0";
    let rc_temp = syscall3(forma_abi::SYS_OPEN as u64, p_temp.as_ptr() as u64, 0, 0);
    if rc_temp >= 0 {
        let _ = syscall1(forma_abi::SYS_CLOSE as u64, rc_temp as u64);
    }
    println!(
        "  pre-check open(/State)={} open(/State/temp)={}",
        rc_state, rc_temp
    );
    let path = b"/State/temp/dactest.tmp\0";
    let fd = syscall3(forma_abi::SYS_OPEN as u64, path.as_ptr() as u64, (O_CREAT | O_RDWR) as u64, 0);
    check("open-create", fd >= 0);
    if fd < 0 {
        println!("  open-create raw rc={} (errno={})", fd, -fd);
    }
    if fd >= 0 {
        let _ = syscall1(forma_abi::SYS_CLOSE as u64, fd as u64);
        let rc_chmod = syscall4(forma_abi::SYS_FCHMODAT as u64, AT_FDCWD as u64, path.as_ptr() as u64, 0o640, 0);
        let rc_acc = syscall4(
            forma_abi::SYS_FACCESSAT as u64,
            AT_FDCWD as u64,
            path.as_ptr() as u64,
            4, // R_OK
            0,
        );
        let rc_unlink = syscall3(forma_abi::SYS_UNLINKAT as u64, AT_FDCWD as u64, path.as_ptr() as u64, 0);
        check("chmod-access-unlink", rc_chmod == 0 && rc_acc == 0 && rc_unlink == 0);
    }

    // T10 exec 无 x 位文件拒绝（services.conf 是 0644）。
    let conf = b"/System/etc/services.conf\0";
    let mut argv = [conf.as_ptr(), core::ptr::null()];
    let rc = syscall2(forma_abi::SYS_EXECVE as u64, conf.as_ptr() as u64, argv.as_mut_ptr() as u64);
    check("exec-no-x-bit-eacces", rc < 0);
    let _ = &mut argv;

    // T11 审计环可见：/State/security/dac 可读且含记录头。
    let dac = b"/State/security/dac\0";
    let fd = syscall3(forma_abi::SYS_OPEN as u64, dac.as_ptr() as u64, 0, 0);
    if fd >= 0 {
        let mut buf = [0u8; 128];
        let n = syscall3(
            forma_abi::SYS_READ as u64,
            fd as u64,
            buf.as_mut_ptr() as u64,
            buf.len() as u64,
        );
        let _ = syscall1(forma_abi::SYS_CLOSE as u64, fd as u64);
        let text = core::str::from_utf8(&buf[..(n.max(0) as usize).min(buf.len())]).unwrap_or("");
        check("audit-dac-readable", n > 0 && text.contains("# dac audit"));
    } else {
        check("audit-dac-readable", false);
    }

    // T12 shadow 文件 DAC：口令哈希只对 root 可读（init 首启迁移产生
    // /Config/accounts/shadow，0400 root；passwd 字段 2 迁移后为 "x"）。
    let shp = b"/Config/accounts/shadow\0";
    if is_root {
        let fd = syscall3(forma_abi::SYS_OPEN as u64, shp.as_ptr() as u64, 0, 0);
        let mut ok = fd >= 0;
        if fd >= 0 {
            let mut buf = [0u8; 128];
            let n = syscall3(
                forma_abi::SYS_READ as u64,
                fd as u64,
                buf.as_mut_ptr() as u64,
                buf.len() as u64,
            );
            let _ = syscall1(forma_abi::SYS_CLOSE as u64, fd as u64);
            let text = core::str::from_utf8(&buf[..(n.max(0) as usize).min(buf.len())]).unwrap_or("");
            // 迁移后应含 $6$ 哈希行（明文种子已被 init 哈希化）
            ok = ok && text.contains("$6$");
        }
        check("shadow-root-readable", ok);
    } else {
        let fd = syscall3(forma_abi::SYS_OPEN as u64, shp.as_ptr() as u64, 0, 0);
        // 非 root：0400 root 属主 → open 必须 EACCES（-13）
        check("shadow-user-eacces", fd == -13);
        if fd >= 0 {
            let _ = syscall1(forma_abi::SYS_CLOSE as u64, fd as u64);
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

    if FAILED.load(Ordering::SeqCst) {
        println!("dactest: FAIL");
        std::process::exit(1);
    }
    println!("dactest: ALL GREEN");
}
