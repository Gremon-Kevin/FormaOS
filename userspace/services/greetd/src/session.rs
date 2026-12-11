//! 会话表：谁在跑、跑的是谁、什么时候结束。
//!
//! 这张表是 greetd 的「会话状态机」——**不是**锁位（锁位在内核），也**不是**
//! 票（票在 compd）。它只回答三个问题：有没有会话在跑、它的 pid、结束没结束。
//!
//! 结束检测在后台线程里 `waitpid`：sessiond 是 greetd 的孩子，它退出 = 会话
//! 结束（注销、崩溃、被 kill 都算）。线程只改标志位，不碰 UI——UI 在
//! `Anchor` 的 1 Hz 秒脉冲里轮询，读到 `ended` 就回收并重新上锁。

use std::ffi::CString;
use std::sync::{Mutex, MutexGuard};

use objectui_forma::FormaPlatform;

pub struct Session {
    /// sessiond 的 pid（0 = 没有会话）。
    pub pid: i32,
    /// 会话正在跑。
    pub running: bool,
    /// 已结束、待回收（`Anchor` 看到就回登录页）。
    pub ended: bool,
    /// 这个会话的账户名（锁屏/切换账户要知道是谁）。
    pub user: Option<String>,
}

static CUR: Mutex<Session> = Mutex::new(Session {
    pid: 0,
    running: false,
    ended: false,
    user: None,
});

/// 取会话表的锁。中毒（持锁线程 panic）时取回内层：这张表只有几个标志位，
/// 没有不变量可破坏，宁可继续用也不要让登录页直接卡死。
pub fn state() -> MutexGuard<'static, Session> {
    CUR.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn is_running() -> bool {
    state().running
}

/// 登录成功后登记会话。
pub fn mark_running(pid: i32, user: &str) {
    let mut s = state();
    s.pid = pid;
    s.running = true;
    s.ended = false;
    s.user = Some(user.to_string());
}

/// 回收：`Anchor` 回登录页之前调用，把表清空。
pub fn clear() {
    let mut s = state();
    s.pid = 0;
    s.running = false;
    s.ended = false;
    s.user = None;
}

/// 派生会话主管：fork → setsid → 降权 → 装配登录环境 → exec sessiond。
///
/// 环境在**子进程**里装配（`apply_login_env` 要读该用户自己的
/// `~/.config/environment.conf`，所有权检查按 euid 判），所以必须在 setuid
/// 之后。与 `login` 一致：execve 的 envp 传 null，内核沿用当前进程环境。
pub fn spawn(user: &str, acct: &libconfig::Account) -> Option<i32> {
    const PATH: &str = "/Apps/system/sessiond/sessiond";
    let cpath = CString::new(PATH).ok()?;
    let cuser = CString::new(user).ok()?;
    let cuid = CString::new(acct.uid.to_string()).ok()?;
    let cgid = CString::new(acct.gid.to_string()).ok()?;
    let chome = CString::new(acct.home.clone()).ok()?;
    let home = acct.home.clone();
    let uid = acct.uid;
    let gid = acct.gid;
    let user_owned = user.to_string();

    let pid = unsafe { libc::fork() };
    if pid < 0 {
        eprintln!("[greetd] fork failed: {pid}");
        return None;
    }
    if pid == 0 {
        unsafe {
            // 新会话 + 新进程组：注销时按组杀，不会漏掉 workbench 里的子进程。
            libc::setsid();
            if libc::setgid(gid) < 0 || libc::setuid(uid) < 0 {
                libc::_exit(126);
            }
            let _ = libc::chdir(chome.as_ptr());
            let _ = libconfig::apply_login_env(&user_owned, acct);
            let argv: [*const libc::c_char; 5] = [
                cpath.as_ptr(),
                cuser.as_ptr(),
                cuid.as_ptr(),
                cgid.as_ptr(),
                core::ptr::null(),
            ];
            libc::execve(cpath.as_ptr(), argv.as_ptr(), core::ptr::null());
            libc::_exit(127);
        }
    }

    // 父进程：起一个守候线程等孩子退出。
    let watched = pid;
    std::thread::spawn(move || {
        let mut status: i32 = 0;
        loop {
            let r = unsafe { libc::waitpid(watched, &mut status, 0) };
            if r == watched {
                break;
            }
            if r < 0 {
                // EINTR 之外还失败就没法等了：当作已结束，别把登录页钉死。
                break;
            }
        }
        let mut s = state();
        if s.pid == watched {
            s.running = false;
            s.ended = true;
            eprintln!("[greetd] session {watched} ended status={status}");
        }
    });

    // 会话一起，登录页就该消失；这里只做记账，窗口销毁由调用方负责。
    let _ = home;
    Some(pid)
}

/// 收尾：把会话的整个进程组打上 TERM（注销 / 关机前用）。
pub fn terminate() {
    let pid = {
        let s = state();
        s.pid
    };
    if pid > 0 {
        eprintln!("[greetd] terminate session group {pid}");
        unsafe {
            libc::kill(-pid, 15);
        }
    }
}

/// 让下一次秒脉冲去重画（锁位翻转后 UI 要重画）。
///
/// `request_full_repaint` 是线程局的，只能在主线程调——所以这个函数故意
/// 不做任何跨线程动作，只留给主线程的调用点用。
pub fn poke_repaint() {
    FormaPlatform::request_full_repaint();
}
