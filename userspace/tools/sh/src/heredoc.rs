// here-doc 支持:<< MARK。收集后续行到 MARK,把 body 写入临时文件,
// 再把命令行里的 `<< MARK` 改写为 `< 临时文件`,复用现有重定向。
use crate::io;
use libc;

/// 检测行内(引号外)的 here-doc 标记,返回 MARK;无则 None。
pub(crate) fn detect_marker(line: &[u8]) -> Option<Vec<u8>> {
    let mut i = 0usize;
    let mut quote = 0u8;
    while i < line.len() {
        let c = line[i];
        if quote != 0 {
            if c == quote {
                quote = 0;
            }
            i += 1;
            continue;
        }
        if c == b'\'' || c == b'"' {
            quote = c;
            i += 1;
            continue;
        }
        // 排除 <<<
        if c == b'<' && i + 1 < line.len() && line[i + 1] == b'<'
            && (i + 2 >= line.len() || line[i + 2] != b'<')
        {
            let mut j = i + 2;
            while j < line.len() && (line[j] == b' ' || line[j] == b'\t') {
                j += 1;
            }
            let mut mark = Vec::new();
            while j < line.len() && line[j] != b' ' && line[j] != b'\t' {
                mark.push(line[j]);
                j += 1;
            }
            if !mark.is_empty() {
                return Some(mark);
            }
        }
        i += 1;
    }
    None
}

/// 本会话创建、尚未删除的 here-doc 临时文件。
/// 命令执行完（子进程已继承打开的重定向 fd）后统一 unlink。
static mut TEMP_FILES: Vec<Vec<u8>> = Vec::new();

/// 写 body 到唯一临时文件,返回路径(供 open)。
pub(crate) fn materialize(body: &[u8]) -> Option<Vec<u8>> {
    use core::sync::atomic::{AtomicU32, Ordering};
    static SEQ: AtomicU32 = AtomicU32::new(0);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let mut nb = [0u8; 8];
    let l = crate::utils::u32_to_dec(n, &mut nb);
    let mut path = b"/State/.heredoc.".to_vec();
    path.extend_from_slice(&nb[..l]);
    let mut z = path.clone();
    z.push(0);
    let fd = unsafe {
        libc::open(
            z.as_ptr() as *const libc::c_char,
            libc::O_WRONLY | libc::O_CREAT | libc::O_TRUNC,
            0o644 as libc::c_int,
        )
    };
    if fd < 0 {
        return None;
    }
    crate::io::write_all(fd, body);
    unsafe { libc::close(fd) };
    unsafe { TEMP_FILES.push(path.clone()) };
    Some(path)
}

/// 删除本会话产生的全部 here-doc 临时文件。
///
/// 重定向文件由父进程在 fork 前打开，子进程继承的是已打开的 fd；因此
/// 命令返回后立刻 unlink 不会影响后台命令继续读取。
pub(crate) fn cleanup_all() {
    let files = unsafe { core::mem::take(&mut TEMP_FILES) };
    for path in files {
        let mut z = path;
        z.push(0);
        unsafe { libc::unlink(z.as_ptr() as *const libc::c_char) };
    }
}

/// 把行内 `<< MARK` 改写为 `< path`。
pub(crate) fn rewrite(line: &[u8], path: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0usize;
    let mut quote = 0u8;
    let mut done = false;
    while i < line.len() {
        let c = line[i];
        if quote != 0 {
            out.push(c);
            if c == quote {
                quote = 0;
            }
            i += 1;
            continue;
        }
        if c == b'\'' || c == b'"' {
            quote = c;
            out.push(c);
            i += 1;
            continue;
        }
        if !done && c == b'<' && i + 1 < line.len() && line[i + 1] == b'<'
            && (i + 2 >= line.len() || line[i + 2] != b'<')
        {
            let mut j = i + 2;
            while j < line.len() && (line[j] == b' ' || line[j] == b'\t') {
                j += 1;
            }
            while j < line.len() && line[j] != b' ' && line[j] != b'\t' {
                j += 1;
            }
            out.push(b'<');
            out.push(b' ');
            out.extend_from_slice(path);
            i = j;
            done = true;
            continue;
        }
        out.push(c);
        i += 1;
    }
    let _ = io::puts;
    out
}
