// sh 自带 IO 工具(替代 dynrt::io; POSIX 面经 libc 共享库)
use libc;

/// 写满 fd：处理短写、EINTR，以及 pty 满时的 EAGAIN/EIO。
///
/// 背景：pty 的 `port_stream_write` 在环满时只接受部分字节（甚至返回
/// EAGAIN），而内核 sys_write 对 pty 会把 WouldBlock 映射成 EAGAIN、把
/// 其它错误映射成 EIO。只写一次会让命令输出被静默截断（可能截在 ANSI
/// 转义中间，屏幕直接花掉）。这里做有界重试：正常情况一次写完；真的
/// 写不动时最多等 ~500ms，避免 shell 永久卡在输出上。
pub fn write_all(fd: i32, s: &[u8]) {
    let mut off = 0usize;
    let mut waits = 0u32;
    while off < s.len() {
        let n = unsafe {
            libc::write(
                fd,
                s[off..].as_ptr() as *const libc::c_void,
                s.len() - off,
            )
        };
        if n > 0 {
            off += n as usize;
            waits = 0;
            continue;
        }
        if n == 0 {
            break;
        }
        let e = unsafe { *libc::__errno_location() };
        match e {
            libc::EINTR => continue,
            libc::EAGAIN | libc::EIO if waits < 500 => {
                waits += 1;
                let ts = libc::timespec { tv_sec: 0, tv_nsec: 1_000_000 };
                unsafe { libc::nanosleep(&ts, core::ptr::null_mut()) };
            }
            _ => break,
        }
    }
}

pub fn puts(s: &[u8]) {
    write_all(1, s);
}

pub fn eputs(s: &[u8]) {
    write_all(2, s);
}

pub fn print_u32(mut n: u32) {
    if n == 0 {
        puts(b"0");
        return;
    }
    let mut buf = [0u8; 10];
    let mut i = 10usize;
    while n > 0 {
        i -= 1;
        buf[i] = b'0' + (n % 10) as u8;
        n /= 10;
    }
    puts(&buf[i..]);
}

pub fn print_i32(n: i32) {
    if n < 0 {
        puts(b"-");
        print_u32(-(n as i64) as u32);
    } else {
        print_u32(n as u32);
    }
}

pub struct Writer;

impl core::fmt::Write for Writer {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        puts(s.as_bytes());
        Ok(())
    }
}
