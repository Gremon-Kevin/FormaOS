// userspace/libs/libsystem/src/fpm.rs — FPM 内核 BundleRegistry 的 C ABI 封装
//
// fpm 用户态通过这里调用 sys_bundle_*（924-932）。返回值遵循 FormaOS 约定：
// 非负为结果，负数为 -errno。
#![allow(dead_code)]

use crate::abi;

#[inline(always)]
unsafe fn syscall1(nr: u64, a: u64) -> i64 {
    let ret: u64;
    core::arch::asm!(
        "syscall",
        inlateout("rax") nr => ret,
        in("rdi") a,
        lateout("rcx") _, lateout("r11") _,
        options(nostack)
    );
    ret as i64
}

#[inline(always)]
unsafe fn syscall2(nr: u64, a: u64, b: u64) -> i64 {
    let ret: u64;
    core::arch::asm!(
        "syscall",
        inlateout("rax") nr => ret,
        in("rdi") a,
        in("rsi") b,
        lateout("rcx") _, lateout("r11") _,
        options(nostack)
    );
    ret as i64
}

#[inline(always)]
unsafe fn syscall3(nr: u64, a: u64, b: u64, c: u64) -> i64 {
    let ret: u64;
    core::arch::asm!(
        "syscall",
        inlateout("rax") nr => ret,
        in("rdi") a,
        in("rsi") b,
        in("rdx") c,
        lateout("rcx") _, lateout("r11") _,
        options(nostack)
    );
    ret as i64
}

#[inline(always)]
unsafe fn syscall4(nr: u64, a: u64, b: u64, c: u64, d: u64) -> i64 {
    let ret: u64;
    core::arch::asm!(
        "syscall",
        inlateout("rax") nr => ret,
        in("rdi") a,
        in("rsi") b,
        in("rdx") c,
        in("r10") d,
        lateout("rcx") _, lateout("r11") _,
        options(nostack)
    );
    ret as i64
}

#[no_mangle]
pub unsafe extern "C" fn fpm_bundle_prepare(path: *const u8) -> i64 {
    syscall1(abi::SYS_BUNDLE_PREPARE as u64, path as u64)
}

#[no_mangle]
pub unsafe extern "C" fn fpm_bundle_commit(token: u64, path: *const u8) -> i64 {
    syscall2(abi::SYS_BUNDLE_COMMIT as u64, token, path as u64)
}

#[no_mangle]
pub unsafe extern "C" fn fpm_bundle_install_system(path: *const u8) -> i64 {
    syscall1(abi::SYS_BUNDLE_INSTALL_SYSTEM as u64, path as u64)
}

#[no_mangle]
pub unsafe extern "C" fn fpm_bundle_install_system_index(path: *const u8) -> i64 {
    syscall1(abi::SYS_BUNDLE_INSTALL_SYSTEM_INDEX as u64, path as u64)
}

#[no_mangle]
pub unsafe extern "C" fn fpm_bundle_uninstall(id: u32, orphans: *mut u8, orphans_len: u64) -> i64 {
    syscall3(
        abi::SYS_BUNDLE_UNINSTALL as u64,
        id as u64,
        orphans as u64,
        orphans_len,
    )
}

#[no_mangle]
pub unsafe extern "C" fn fpm_bundle_query(
    key: *const u8,
    out: *mut u8,
    out_len: u64,
    id: u32,
) -> i64 {
    syscall4(
        abi::SYS_BUNDLE_QUERY as u64,
        key as u64,
        out as u64,
        out_len,
        id as u64,
    )
}

#[no_mangle]
pub unsafe extern "C" fn fpm_bundle_list(out: *mut u8, out_len: u64) -> i64 {
    syscall2(abi::SYS_BUNDLE_LIST as u64, out as u64, out_len)
}

#[no_mangle]
pub unsafe extern "C" fn fpm_bundle_verify(id: u32, out: *mut u8, out_len: u64) -> i64 {
    syscall3(abi::SYS_BUNDLE_VERIFY as u64, id as u64, out as u64, out_len)
}

#[no_mangle]
pub unsafe extern "C" fn fpm_bundle_set_flags(id: u32, mask: u32, value: u32) -> i64 {
    syscall3(
        abi::SYS_BUNDLE_SET_FLAGS as u64,
        id as u64,
        mask as u64,
        value as u64,
    )
}

#[no_mangle]
pub unsafe extern "C" fn fpm_bundle_set_active(id: u32) -> i64 {
    syscall1(abi::SYS_BUNDLE_SET_ACTIVE as u64, id as u64)
}

#[no_mangle]
pub unsafe extern "C" fn fpm_bundle_set_runtime_binding(
    id: u32,
    runtime_ids: *const u32,
    count: u32,
) -> i64 {
    syscall3(
        abi::SYS_BUNDLE_SET_RUNTIME_BINDING as u64,
        id as u64,
        runtime_ids as u64,
        count as u64,
    )
}

#[no_mangle]
pub unsafe extern "C" fn fpm_bundle_system_lease(
    op: u32,
    pid: u32,
    update_id: *const u8,
) -> i64 {
    syscall3(
        abi::SYS_BUNDLE_SYSTEM_LEASE as u64,
        op as u64,
        pid as u64,
        update_id as u64,
    )
}
