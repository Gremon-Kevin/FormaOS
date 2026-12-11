//! 常驻服务的启动守卫。
//!
//! sysmgr 在 fork/exec 前设置 `FORMA_SERVICE=<name>`；服务入口调用
//! `require(name)`。直接运行 `/Apps/system/<name>/<name>` 会因环境不匹配退出，
//! 统一提示用 `service enable <name>`。

pub fn require(name: &str) -> bool {
    if std::env::var("FORMA_SERVICE").ok().as_deref() == Some(name) {
        return true;
    }
    eprintln!(
        "[{name}] managed service: start it with `service enable {name}`"
    );
    false
}

/// sysmgr 子进程调用：写入服务身份（`name` 必须无 NUL）。
pub fn mark(name: &[u8]) {
    let mut key = b"FORMA_SERVICE\0".to_vec();
    let mut value = name.to_vec();
    value.push(0);
    unsafe {
        libc::setenv(
            key.as_mut_ptr() as *const libc::c_char,
            value.as_ptr() as *const libc::c_char,
            1,
        );
    }
}
