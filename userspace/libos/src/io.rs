// userspace/libos/src/io.rs — 用户态 IO 工具

use crate::syscall as sc;
use core::fmt;

/// 向 stdout (fd=1) 写字节切片
pub fn puts(s: &[u8]) {
    sc::write(1, s);
}

/// 向 stderr (fd=2) 写字节切片
pub fn eputs(s: &[u8]) {
    sc::write(2, s);
}

/// 将 u32 以十进制打印到 stdout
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

/// 将 i32 以十进制打印到 stdout
pub fn print_i32(n: i32) {
    if n < 0 {
        puts(b"-");
        print_u32(-(n as i64) as u32);
    } else {
        print_u32(n as u32);
    }
}

/// 实现 core::fmt::Write，可用 write! 宏
pub struct Writer;

impl fmt::Write for Writer {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        puts(s.as_bytes());
        Ok(())
    }
}

/// 宏：用 write! 向 stdout 输出格式化字符串
#[macro_export]
macro_rules! print {
    ($($arg:tt)*) => {{
        use core::fmt::Write;
        let _ = write!($crate::io::Writer, $($arg)*);
    }};
}

#[macro_export]
macro_rules! println {
    () => { $crate::print!("\n") };
    ($($arg:tt)*) => {{
        $crate::print!($($arg)*);
        $crate::print!("\n");
    }};
}
