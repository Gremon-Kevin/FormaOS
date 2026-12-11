//! forma-target — 运行时换启动目标：`gui` ⇄ `tty`（0013 §4.6、§5.5）。
//!
//! `tty` 与 `gui` 是**两个并列的 boot target，互不从属**：GUI 目标下
//! `console`/`tty`/`login` 根本不启动（sysmgr 按 `target` 过滤），所以
//! 「切到文本模式」不是"再开一个 VT"，而是**换一组服务**：
//!
//! | 方向 | 关（有序） | 开（有序） |
//! | --- | --- | --- |
//! | GUI → TTY | greetd, compd | console, tty, login |
//! | TTY → GUI | login*, tty, console | compd, greetd |
//!
//! `*` `login` 单独收尾：`disable login` 会把调用它的 shell 一起杀掉，
//! 从文本模式回图形模式时本来就该结束那个 tty，所以放在最后。
//!
//! 只允许 root：`enable`/`disable` 在 sysmgr 侧是 root-only，这里先自己
//! 挡一道，错就明确报错，别让用户对着没反应的屏幕猜。
//!
//! 用法：`forma-target tty` / `forma-target gui`

use libsystem::api;

fn out(msg: &str) {
    let mut v = Vec::with_capacity(msg.len() + 1);
    v.extend_from_slice(msg.as_bytes());
    v.push(b'\n');
    unsafe { api::console_write_kernel(v.as_ptr(), v.len()) };
}

/// 读调用者 uid 的 ctl token（sysmgr 在开机时按 uid 落盘）。
fn token() -> Option<String> {
    let uid = unsafe { libc::geteuid() };
    let path = format!("/State/services/ctl/{uid}.token");
    std::fs::read_to_string(path).ok().map(|s| s.trim().to_string())
}

fn ctl(cmd: &str, name: &str, tok: &str) -> bool {
    let mut cap: u32 = 0;
    let rc = unsafe { api::ns_lookup(b"svc:ctl\0".as_ptr(), &mut cap) };
    if rc < 0 {
        out(&format!("[forma-target] svc:ctl 不可用 ({rc})"));
        return false;
    }
    let payload = format!("{cmd} {name} {tok}");
    let rc = unsafe {
        api::port_send(cap as i64, payload.as_ptr(), payload.len(), core::ptr::null(), 0)
    };
    if rc < 0 {
        out(&format!("[forma-target] ctl {cmd} {name} 失败 ({rc})"));
        return false;
    }
    out(&format!("[forma-target] {cmd} {name}"));
    true
}

/// 服务是否在跑：sysmgr 把 `pid=<n>` 暴露在 `/sys/<name>`。
fn alive(name: &str) -> bool {
    let Ok(text) = std::fs::read_to_string(format!("/sys/{name}")) else {
        return false;
    };
    let Some(rest) = text.trim().strip_prefix("pid=") else {
        return false;
    };
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse::<i32>().map(|p| p > 0).unwrap_or(false)
}

fn sleep_ms(ms: u32) {
    let ts = libc::timespec {
        tv_sec: (ms / 1000) as i64,
        tv_nsec: ((ms % 1000) as i64) * 1_000_000,
    };
    unsafe { libc::nanosleep(&ts, core::ptr::null_mut()) };
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let want = args.get(1).map(|s| s.as_str()).unwrap_or("");
    if want != "tty" && want != "gui" {
        out("用法：forma-target tty|gui");
        std::process::exit(2);
    }
    if unsafe { libc::geteuid() } != 0 {
        out("[forma-target] 需要 root");
        std::process::exit(1);
    }
    let Some(tok) = token() else {
        out("[forma-target] 读不到 ctl token（服务面未就绪？）");
        std::process::exit(1);
    };

    // 四张有序表：先关后开，关的时候"承重的"最后关，开的时候"基座"先开。
    let (down, up, check): (&[&str], &[&str], &str) = if want == "tty" {
        (&["greetd", "compd"], &["console", "tty", "login"], "login")
    } else {
        (&["login", "tty", "console"], &["compd", "greetd"], "greetd")
    };

    out(&format!("[forma-target] 切到 {want}"));
    for s in down {
        ctl("disable", s, &tok);
    }
    for s in up {
        ctl("enable", s, &tok);
    }

    // 验收 + 回滚：新组起不来就退回原样，别留一个"什么都看不见"的屏幕。
    sleep_ms(2000);
    if alive(check) {
        out(&format!("[forma-target] 已切到 {want}（{check} 在跑）"));
        return;
    }
    out(&format!("[forma-target] {check} 没起来，回滚"));
    for s in up {
        ctl("disable", s, &tok);
    }
    for s in down {
        ctl("enable", s, &tok);
    }
    std::process::exit(1);
}
