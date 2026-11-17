// clipdemo — 鼠标/键盘选区与剪贴板的固定画布。
//
// 阶段(用串口标记同步):
//   CLIPDEMO: READY       画布就绪;测试随后用 USB tablet 拖选第 0 行
//   CLIPDEMO: MOUSE=[..]  鼠标选区松开后自动复制的结果
//   CLIPDEMO: KBD=[..]    键盘选区(Shift+Right / Ctrl+Shift+C)的结果
//   CLIPDEMO: DONE        结束
//
// 光标停在 "KBDSEL2" 行首(第 2 行第 0 列),供键盘选区锚定。
use std::io::Write;
use std::time::{Duration, Instant};

fn clip_text() -> String {
    let mut buf = vec![0u8; 8192];
    let n = unsafe { libsystem::api::clipboard_get(buf.as_mut_ptr(), buf.len()) };
    if n <= 0 {
        return String::new();
    }
    String::from_utf8_lossy(&buf[..n as usize]).trim().to_string()
}

fn wait_for<F: Fn(&str) -> bool>(old: &str, ms: u64, changed: F) -> String {
    let t0 = Instant::now();
    loop {
        let cur = clip_text();
        if cur != old && changed(&cur) {
            return cur;
        }
        if t0.elapsed() >= Duration::from_millis(ms) {
            return cur;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn main() {
    let out = std::io::stdout();
    let mut lock = out.lock();
    let _ = lock.write_all(b"\x1b[2J\x1b[H\x1b[0m");
    let _ = lock.write_all(b"SELECT-ME\r\n");
    let _ = lock.write_all(b"CLIPDEMO: READY\r\n");
    let _ = lock.write_all(b"KBDSEL2\r\n");
    // 光标锚在第 2 行第 0 列(1-based [3;1H)。
    let _ = lock.write_all(b"\x1b[3;1H");
    let _ = lock.flush();
    // 从干净剪贴板开始,便于用"值变化"做阶段同步。
    unsafe { libsystem::api::clipboard_clear() };

    // ---- 阶段 1:鼠标拖选(测试在 READY 后拖选第 0 行)----
    let mouse = wait_for("", 12000, |s| !s.is_empty());
    let _ = writeln!(lock, "\x1b[4;1HCLIPDEMO: MOUSE=[{}]", mouse);
    let _ = lock.write_all(b"\x1b[3;1H");
    let _ = lock.flush();

    // ---- 阶段 2:键盘选区(测试发送 Shift+Right×7 + Ctrl+Shift+C)----
    let kbd = wait_for(&mouse, 12000, |s| !s.is_empty());
    let _ = writeln!(lock, "\x1b[5;1HCLIPDEMO: KBD=[{}]", kbd);
    let _ = lock.flush();

    // ---- 阶段 3:键盘光标闪烁 + 指针共存 ----
    // 把光标放到空白格(第 12 行第 5 列),用闪烁块样式;测试连续截图,
    // 应看到"有墨/无墨"交替,且鼠标指针仍在屏幕上。
    let _ = lock.write_all(b"\x1b[8;1HCLIPDEMO: CURSOR\x1b[1 q\x1b[13;6H");
    let _ = lock.flush();
    std::thread::sleep(Duration::from_millis(4000));

    let _ = lock.write_all(b"\x1b[2J\x1b[H");
    let _ = writeln!(lock, "CLIPDEMO: DONE");
    let _ = lock.flush();
}
