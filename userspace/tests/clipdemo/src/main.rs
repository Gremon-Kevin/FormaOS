// clipdemo — 给鼠标/选区/剪贴板测试提供一块固定画布。
// 清屏后在左上角打印 SELECT-ME;测试用 USB tablet 拖选这一行,松开后
// tty 自动复制到 /State/clipboard。程序睡 3 秒再清屏退出。
use std::io::Write;
use std::time::Duration;

fn main() {
    let out = std::io::stdout();
    let mut lock = out.lock();
    let _ = lock.write_all(b"\x1b[2J\x1b[H\x1b[0m");
    let _ = lock.write_all(b"SELECT-ME\n");
    let _ = lock.write_all(b"CLIPDEMO: READY\n");
    let _ = lock.flush();
    std::thread::sleep(Duration::from_secs(3));
    let _ = lock.write_all(b"\x1b[2J\x1b[H");
    let _ = lock.flush();
    println!("CLIPDEMO: DONE");
}
