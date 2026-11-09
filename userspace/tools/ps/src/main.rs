#![feature(restricted_std)]

use std::io::Write;

fn main() {
    // 一次性写满 + flush：此前用 print!("{}") 走 std 的缓冲路径，进程退出时
    // 只冲出去半行（表头 + "0 0 1 i" 就没了），ps 输出被截断。
    // 注意：pty 满时 write 可能返回 WouldBlock（EAGAIN），write_all 会直接
    // 返回错误；这里自己循环，短写继续、EAGAIN 退避重试，保证整段输出。
    match std::fs::read_to_string("/proc/process") {
        Ok(text) => write_all_retry(&text),
        Err(_) => write_all_retry("ps: cannot open /proc/process\n"),
    }
}

fn write_all_retry(text: &str) {
    let mut out = std::io::stdout();
    let bytes = text.as_bytes();
    let mut off = 0usize;
    while off < bytes.len() {
        // 分小块写：ps 的输出是一次突发，控制台/串口在突发下会丢中间一段
        // （实测表头之后直接跳到 6 2 2 sh）。cat 之所以正常，是因为它按
        // 块读写。这里每 64 字节让出 1ms，给 tty/串口排空。
        let end = (off + 64).min(bytes.len());
        match out.write(&bytes[off..end]) {
            Ok(0) => break,
            Ok(n) => {
                off += n;
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            Err(_) => break,
        }
    }
    let _ = out.flush();
}
