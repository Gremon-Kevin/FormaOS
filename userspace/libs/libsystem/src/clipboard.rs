// clipboard.rs — 终端内部剪贴板 + 最近 20 条历史(唯一存储实现)。
//
// 存储:
//   /State/clipboard                 当前剪贴板(UTF-8 文本)
//   /State/clipboard.history         历史记录(最新在前;每条 u32 LE 长度 + 字节)
//   /State/clipboard.history.disabled  存在即禁用历史(默认启用)
//
// 终端选区复制、shell `clipboard set`、脚本都走这里的同一组 API。
#![allow(static_mut_refs)]

use alloc::vec::Vec;
use libc::{c_char, c_int, c_void, O_CREAT, O_RDONLY, O_TRUNC, O_WRONLY};

const CLIP: &[u8] = b"/State/clipboard\0";
const HIST: &[u8] = b"/State/clipboard.history\0";
const OFF: &[u8] = b"/State/clipboard.history.disabled\0";
const MAX_ENTRY: usize = 16384;
const MAX_HISTORY: usize = 20;

fn open(path: &[u8], flags: c_int) -> c_int {
    unsafe {
        libc::open(
            path.as_ptr() as *const c_char,
            flags,
            0o644 as libc::c_uint,
        )
    }
}

fn read_all(path: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    unsafe {
        let fd = open(path, O_RDONLY);
        if fd < 0 {
            return out;
        }
        let mut buf = [0u8; 1024];
        loop {
            let n = libc::read(fd, buf.as_mut_ptr() as *mut c_void, buf.len());
            if n <= 0 {
                break;
            }
            out.extend_from_slice(&buf[..n as usize]);
            if out.len() > 4 * 1024 * 1024 {
                break;
            }
        }
        libc::close(fd);
    }
    out
}

fn write_all(path: &[u8], data: &[u8]) -> bool {
    unsafe {
        let fd = open(path, O_WRONLY | O_CREAT | O_TRUNC);
        if fd < 0 {
            return false;
        }
        let mut off = 0usize;
        while off < data.len() {
            let n = libc::write(
                fd,
                data[off..].as_ptr() as *const c_void,
                data.len() - off,
            );
            if n <= 0 {
                libc::close(fd);
                return false;
            }
            off += n as usize;
        }
        libc::close(fd);
        true
    }
}

fn exists(path: &[u8]) -> bool {
    unsafe {
        let fd = open(path, O_RDONLY);
        if fd >= 0 {
            libc::close(fd);
            true
        } else {
            false
        }
    }
}

fn parse_history(data: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i + 4 <= data.len() {
        let n = u32::from_le_bytes([data[i], data[i + 1], data[i + 2], data[i + 3]]) as usize;
        i += 4;
        if n > MAX_ENTRY || i + n > data.len() {
            break;
        }
        out.push(data[i..i + n].to_vec());
        i += n;
        if out.len() >= MAX_HISTORY {
            break;
        }
    }
    out
}

fn history_bytes(entries: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::new();
    for e in entries.iter().take(MAX_HISTORY) {
        out.extend_from_slice(&(e.len() as u32).to_le_bytes());
        out.extend_from_slice(e);
    }
    out
}

/// 写入当前剪贴板;历史默认启用(去重、最新在前、最多 20 条)。
#[no_mangle]
pub extern "C" fn clipboard_set(data: *const u8, len: usize) -> c_int {
    if data.is_null() {
        return -22;
    }
    let text = unsafe { core::slice::from_raw_parts(data, len.min(MAX_ENTRY)) };
    if !write_all(CLIP, text) {
        return -5;
    }
    if exists(OFF) {
        return 0;
    }
    let mut entries = parse_history(&read_all(HIST));
    entries.retain(|e| e.as_slice() != text);
    entries.insert(0, text.to_vec());
    entries.truncate(MAX_HISTORY);
    let _ = write_all(HIST, &history_bytes(&entries));
    0
}

#[no_mangle]
pub extern "C" fn clipboard_get(out: *mut u8, len: usize) -> isize {
    if out.is_null() || len == 0 {
        return 0;
    }
    let data = read_all(CLIP);
    let n = data.len().min(len);
    unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), out, n) };
    n as isize
}

#[no_mangle]
pub extern "C" fn clipboard_clear() -> c_int {
    let _ = write_all(CLIP, b"");
    let _ = write_all(HIST, b"");
    0
}

#[no_mangle]
pub extern "C" fn clipboard_history_count() -> c_int {
    parse_history(&read_all(HIST)).len() as c_int
}

#[no_mangle]
pub extern "C" fn clipboard_history_get(idx: usize, out: *mut u8, len: usize) -> isize {
    if out.is_null() || len == 0 {
        return 0;
    }
    let entries = parse_history(&read_all(HIST));
    let Some(e) = entries.get(idx) else { return -1 };
    let n = e.len().min(len);
    unsafe { core::ptr::copy_nonoverlapping(e.as_ptr(), out, n) };
    n as isize
}

#[no_mangle]
pub extern "C" fn clipboard_history_clear() -> c_int {
    let _ = write_all(HIST, b"");
    0
}

#[no_mangle]
pub extern "C" fn clipboard_history_enabled() -> c_int {
    if exists(OFF) { 0 } else { 1 }
}

#[no_mangle]
pub extern "C" fn clipboard_history_set(enable: c_int) -> c_int {
    unsafe {
        if enable != 0 {
            if exists(OFF) {
                libc::unlink(OFF.as_ptr() as *const c_char);
            }
        } else if !exists(OFF) {
            let fd = open(OFF, O_WRONLY | O_CREAT | O_TRUNC);
            if fd >= 0 {
                libc::close(fd);
            } else {
                return -5;
            }
        }
    }
    0
}
