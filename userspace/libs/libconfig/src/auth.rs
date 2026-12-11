//! 账户口令校验——**唯一实现**。
//!
//! login(1) 与 screen locker(sessiond) 必须验同一份 shadow、用同一套
//! 比较逻辑，否则"能登进系统、却解不开自己的锁"这种不一致几乎必然发生。
//! 所以这里不各写一份，而是 libconfig 统一出口（shadow 本身就是
//! /Config/accounts 下的配置）。

use std::ffi::CString;

/// shadow 文件位置（init 首启把 passwd 明文迁到这里，passwd 第二字段改 "x"）。
pub const ACCOUNTS_SHADOW: &str = "/Config/accounts/shadow";

/// passwd/shadow 行的第 `i` 个冒号字段（越界给空串）。
pub fn field(line: &str, i: usize) -> &str {
    line.split(':').nth(i).unwrap_or("")
}

/// 常量时间比较：长度不等直接 false；等长逐字节异或累积。
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for i in 0..a.len() {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

/// 校验 `user` 的口令 `pass`。fail-closed：shadow 缺失、无该账号、
/// 哈希不以 `$` 开头（`!`/`*`/空 = 锁定）、crypt 不支持该方法，全部拒绝。
pub fn verify_password(user: &str, pass: &str) -> bool {
    let shadow = match std::fs::read_to_string(ACCOUNTS_SHADOW) {
        Ok(v) => v,
        Err(_) => return false,
    };
    let setting = match shadow
        .lines()
        .find(|l| field(l, 0) == user)
        .map(|l| field(l, 1))
    {
        Some(h) if h.starts_with('$') => h.to_string(),
        _ => return false,
    };
    let cpass = match CString::new(pass) {
        Ok(v) => v,
        Err(_) => return false,
    };
    let csalt = match CString::new(setting.as_str()) {
        Ok(v) => v,
        Err(_) => return false,
    };
    let ret = unsafe { libc::crypt(cpass.as_ptr(), csalt.as_ptr()) };
    if ret.is_null() {
        return false;
    }
    let got = unsafe { std::ffi::CStr::from_ptr(ret) }.to_bytes();
    ct_eq(got, setting.as_bytes())
}

/// shadow 里该账号是否设置了口令（避免把"锁定账号"当成"口令对"）。
pub fn account_locked(user: &str) -> bool {
    match std::fs::read_to_string(ACCOUNTS_SHADOW) {
        Ok(s) => s
            .lines()
            .find(|l| field(l, 0) == user)
            .map(|l| !field(l, 1).starts_with('$'))
            .unwrap_or(true),
        Err(_) => true,
    }
}
