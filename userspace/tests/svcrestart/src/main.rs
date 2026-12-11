// tests/svcrestart/src/main.rs — B7 重连/维护验收的对端：通过 sysmgr 的 `svc:ctl`
// 把 compd 真正停掉再拉起（不是模拟断链）。
//
// 控制协议没有 `restart` 动作，只有 enable/disable/start/stop（TUI 的
// 「重启」也是 stop→start 两步）。身份凭据与 sysmgr TUI 相同：
// `/State/services/ctl/<euid>.token`，payload 是 `"<action> <service> <token>"`。
//
// 用法：
//   run svcrestart           stop → 200ms 后连发 3 次 start（B7 重连用例）
//   run svcrestart off       disable → stop → 等 3s → enable → start（维护模式用例）
//
// `off` 先把服务 disable 掉，sysmgr 不会按 restart=true 自动拉起，桌面会连续
// 连接失败进入维护模式；3s 后 enable+start，桌面应退回重连并重新 READY。

use libsystem::api;

fn send(cap: u32, token: &str, action: &str) -> i64 {
    let payload = format!("{action} compd {token}");
    unsafe {
        api::port_send(
            cap as i64,
            payload.as_ptr(),
            payload.len(),
            core::ptr::null(),
            0,
        )
    }
}

fn sleep_ms(ms: u64) {
    let ts = libc::timespec { tv_sec: (ms / 1000) as i64, tv_nsec: ((ms % 1000) * 1_000_000) as i64 };
    unsafe { libc::nanosleep(&ts, core::ptr::null_mut()) };
}

fn main() {
    let token_path = format!("/State/services/ctl/{}.token", unsafe { libc::geteuid() });
    let token = match std::fs::read_to_string(&token_path) {
        Ok(t) => t.trim().to_string(),
        Err(e) => {
            println!("[svcrestart] token read {token_path}: {e}");
            unsafe { libc::exit(1) };
        }
    };
    let mut cap: u32 = 0;
    let rc = unsafe { api::ns_lookup(b"svc:ctl\0".as_ptr(), &mut cap) };
    if rc < 0 {
        println!("[svcrestart] svc:ctl lookup = {rc}");
        unsafe { libc::exit(1) };
    }

    let mode = std::env::args().nth(1).unwrap_or_default();

    if mode == "off" {
        // 维护模式：关掉自动重启，让桌面真的连不上 compd。
        let rc = send(cap, &token, "disable");
        if rc < 0 {
            println!("[svcrestart] disable send = {rc}");
            unsafe { libc::exit(1) };
        }
        println!("[svcrestart] off: disabled compd");
        sleep_ms(200);
        let rc = send(cap, &token, "stop");
        if rc < 0 {
            println!("[svcrestart] stop send = {rc}");
            unsafe { libc::exit(1) };
        }
        println!("[svcrestart] sent stop compd");
        // 留 3s 给桌面累计 3 次失败并进入维护模式。
        sleep_ms(3000);
        let rc = send(cap, &token, "enable");
        if rc < 0 {
            println!("[svcrestart] enable send = {rc}");
            unsafe { libc::exit(1) };
        }
        println!("[svcrestart] sent enable compd");
        sleep_ms(200);
        for _ in 0..3 {
            let rc = send(cap, &token, "start");
            if rc < 0 {
                println!("[svcrestart] start send = {rc}");
                unsafe { libc::exit(1) };
            }
            sleep_ms(200);
        }
        println!("[svcrestart] sent start compd (off mode)");
        return;
    }

    let rc = send(cap, &token, "stop");
    if rc < 0 {
        println!("[svcrestart] stop send = {rc}");
        unsafe { libc::exit(1) };
    }
    println!("[svcrestart] sent stop compd");

    // 等 sysmgr 回收旧 pid（start 只在 pids[i]==0 时生效），多发一次兜底。
    for _ in 0..3 {
        sleep_ms(200);
        let rc = send(cap, &token, "start");
        if rc < 0 {
            println!("[svcrestart] start send = {rc}");
            unsafe { libc::exit(1) };
        }
    }
    println!("[svcrestart] sent start compd");
}
