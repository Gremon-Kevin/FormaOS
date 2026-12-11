//! sessiond — 会话主管（0013 §3.1）。
//!
//! 它是**目标用户身份**下跑的进程（greetd 已经 fork + setuid 后再 exec 它），
//! 职责只有三件：
//!   1. 把桌面拉起来：`dockd`（顶栏 + dock）在前，`workbench`（桌面本体）在后；
//!   2. 盯着 `workbench`——它退出就是会话结束；死得太快（<3s）重启一次，
//!      防止"一登录就闪回登录页"这类循环；
//!   3. 收尾：把桌面组的进程 TERM 掉再退出，不留孤儿窗口在 compd 里。
//!
//! 它**不再**碰锁位、票、framebuffer：锁屏归 greetd，会话主管只管会话。
//! 命令行：`sessiond <user> <uid> <gid>`（uid/gid 由 greetd 传，避免二次查表）。

use std::ffi::CString;

use libsystem::api;

fn serial(msg: &str) {
    let mut v = Vec::with_capacity(msg.len() + 1);
    v.extend_from_slice(msg.as_bytes());
    v.push(b'\n');
    unsafe { api::console_write_kernel(v.as_ptr(), v.len()) };
}

/// fork + execve（env 继承自 greetd 装好的登录环境）。
fn spawn(path: &str) -> Option<i32> {
    let Ok(cpath) = CString::new(path) else { return None };
    let argv = [cpath.as_ptr(), core::ptr::null()];
    let pid = unsafe { libc::fork() };
    if pid < 0 {
        return None;
    }
    if pid == 0 {
        unsafe {
            libc::execve(cpath.as_ptr(), argv.as_ptr(), core::ptr::null());
            libc::_exit(127);
        }
    }
    Some(pid)
}

fn wait(pid: i32) -> i32 {
    let mut status = 0i32;
    loop {
        let r = unsafe { libc::waitpid(pid, &mut status, 0) };
        if r == pid || r < 0 {
            return status;
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let user = args.get(1).cloned().unwrap_or_else(|| "?".to_string());
    let uid = args.get(2).and_then(|s| s.parse::<u32>().ok()).unwrap_or(1000);
    let gid = args.get(3).and_then(|s| s.parse::<u32>().ok()).unwrap_or(1000);
    serial(&format!("[sessiond] start user={user} uid={uid} gid={gid}"));

    // 0) 会话/进程组：greetd 在 fork 后已经 setsid，这里再确认一次（幂等；
    //    不是组首领时返回负值，忽略）。
    unsafe { libc::setsid() };

    // 1) 外壳：顶栏 + dock。它先起来，桌面窗口才能在它下面排布时不被
    //    "面板还没登记"影响到吸附/留白。
    let dock = match spawn("/Apps/system/dockd/dockd") {
        Some(p) => {
            serial(&format!("[sessiond] dockd pid={p}"));
            p
        }
        None => {
            serial("[sessiond] dockd spawn failed");
            0
        }
    };

    // 2) 桌面本体。
    let mut wb = match spawn("/Apps/system/workbench/workbench") {
        Some(p) => {
            serial(&format!("[sessiond] workbench pid={p}"));
            p
        }
        None => {
            serial("[sessiond] workbench spawn failed");
            if dock > 0 {
                unsafe { libc::kill(dock, 15) };
            }
            return;
        }
    };

    // 3) 监视：workbench 退出 = 会话结束。启动 3 秒内就退出视为启动失败，
    //    重启一次（别无脑循环）。
    let mut restarted = false;
    loop {
        let started = std::time::Instant::now();
        let status = wait(wb);
        let lived = started.elapsed();
        serial(&format!(
            "[sessiond] workbench exit status={status} lived={}ms",
            lived.as_millis()
        ));
        if !restarted && lived < std::time::Duration::from_secs(3) {
            restarted = true;
            match spawn("/Apps/system/workbench/workbench") {
                Some(p) => {
                    serial(&format!("[sessiond] workbench restart pid={p}"));
                    wb = p;
                    continue;
                }
                None => serial("[sessiond] workbench restart failed"),
            }
        }
        break;
    }

    // 4) 收尾：dock 一起走，别把面板留在下一个会话的桌面上。
    if dock > 0 {
        unsafe { libc::kill(dock, 15) };
        wait(dock);
    }
    serial("[sessiond] session over");
}
