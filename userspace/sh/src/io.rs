// sh 自带 IO 工具(替代 libos::io; POSIX 面经 libc 共享库)
use libc;

pub fn puts(s: &[u8]) {
    unsafe { libc::write(1, s.as_ptr() as *const libc::c_void, s.len()) };
}

pub fn eputs(s: &[u8]) {
    unsafe { libc::write(2, s.as_ptr() as *const libc::c_void, s.len()) };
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
