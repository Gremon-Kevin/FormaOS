use crate::config::{HIST_LEN, HIST_MAX};
use libc;

static mut HIST_BUF: [[u8; HIST_LEN]; HIST_MAX] = [[0; HIST_LEN]; HIST_MAX];
static mut HIST_SIZES: [usize; HIST_MAX] = [0; HIST_MAX];
static mut HIST_COUNT: usize = 0;

const HIST_FILE: &[u8] = b"/State/.sh_history\0";

pub(crate) fn hist_push(line: &[u8]) {
    if line.is_empty() { return; }
    let count = unsafe { HIST_COUNT };
    if count > 0 {
        let last = (count - 1) % HIST_MAX;
        let llen = unsafe { HIST_SIZES[last] };
        if llen == line.len() && unsafe { &HIST_BUF[last][..llen] } == line { return; }
    }
    let slot = count % HIST_MAX;
    let n = line.len().min(HIST_LEN);
    unsafe {
        HIST_BUF[slot][..n].copy_from_slice(&line[..n]);
        HIST_SIZES[slot] = n;
        HIST_COUNT += 1;
    }
    hist_append_file(line);
}

pub(crate) fn hist_get(i: usize, dst: &mut [u8]) -> usize {
    let count = unsafe { HIST_COUNT };
    if i >= count || i >= HIST_MAX { return 0; }
    let slot = (count - 1 - i) % HIST_MAX;
    let len = unsafe { HIST_SIZES[slot] }.min(dst.len());
    dst[..len].copy_from_slice(unsafe { &HIST_BUF[slot][..len] });
    len
}

pub(crate) fn hist_count() -> usize { unsafe { HIST_COUNT } }

/// 启动时从 /State/.sh_history 装载(每行一条,最多 HIST_MAX 条)。
pub(crate) fn hist_load() {
    let fd = unsafe { libc::open(HIST_FILE.as_ptr() as *const libc::c_char, libc::O_RDONLY) };
    if fd < 0 { return; }
    let mut buf = [0u8; 8192];
    let n = unsafe { libc::read(fd, buf.as_mut_ptr() as *mut libc::c_void, buf.len()) };
    unsafe { libc::close(fd) };
    if n <= 0 { return; }
    let data = &buf[..n as usize];
    let mut start = 0usize;
    for i in 0..=data.len() {
        if i != data.len() && data[i] != b'\n' { continue; }
        let mut line = &data[start..i];
        if line.last() == Some(&b'\r') { line = &line[..line.len() - 1]; }
        // 装载阶段不回写文件(hist_push 会 append),直接进内存环。
        if !line.is_empty() { hist_push_mem(line); }
        start = i + 1;
    }
}

/// 退出时 fsync 历史文件(增量 append 已落一半,fsync 推进崩溃前沿)。
pub(crate) fn hist_flush() {
    let fd = unsafe { libc::open(HIST_FILE.as_ptr() as *const libc::c_char, libc::O_WRONLY) };
    if fd >= 0 {
        unsafe { libc::fsync(fd) };
        unsafe { libc::close(fd) };
    }
}

fn hist_push_mem(line: &[u8]) {
    let count = unsafe { HIST_COUNT };
    let slot = count % HIST_MAX;
    let n = line.len().min(HIST_LEN);
    unsafe {
        HIST_BUF[slot][..n].copy_from_slice(&line[..n]);
        HIST_SIZES[slot] = n;
        HIST_COUNT += 1;
    }
}

fn hist_append_file(line: &[u8]) {
    let fd = unsafe {
        libc::open(HIST_FILE.as_ptr() as *const libc::c_char, libc::O_WRONLY | libc::O_CREAT | libc::O_APPEND, 0o600)
    };
    if fd < 0 { return; }
    let mut tmp = [0u8; HIST_LEN + 1];
    let n = line.len().min(HIST_LEN);
    tmp[..n].copy_from_slice(line);
    tmp[n] = b'\n';
    unsafe { libc::write(fd, tmp.as_ptr() as *const libc::c_void, n + 1) };
    unsafe { libc::close(fd) };
}
