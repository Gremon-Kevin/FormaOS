// 非交互脚本执行:读文件 → 逻辑行 → 块执行器。
// 支持:shebang/注释、反斜杠续行、here-doc、函数定义登记。
use crate::{flow, heredoc, io, vars};
use alloc::vec::Vec;
use libc;

/// 读取并执行脚本。path=$0,args 为 $1..;返回进程退出码。
pub(crate) fn run_script(path: &[u8], args: &[Vec<u8>]) -> i32 {
    let data = match read_file(path) {
        Some(d) => d,
        None => {
            io::eputs(b"sh: cannot open script: ");
            io::eputs(path);
            io::eputs(b"\n");
            return 127;
        }
    };
    vars::set_script_args(path, args);
    let logical = build_logical_lines(&data);
    let st = flow::execute_stream(&logical);
    heredoc::cleanup_all();
    st
}

/// 供 source 复用:读取脚本文件原始字节。
pub(crate) fn read_script_file(path: &[u8]) -> Option<Vec<u8>> {
    read_file(path)
}

/// 把原始字节构建为逻辑行数组(续行/注释/here-doc/函数定义)。
pub(crate) fn build_logical_lines(data: &[u8]) -> Vec<Vec<u8>> {
    let raw = split_lines(data);
    let mut out = Vec::new();
    let mut logical = Vec::new();
    let mut li = 0usize;
    while li < raw.len() {
        let line = trim_cr(raw[li]).to_vec();
        li += 1;
        if line.starts_with(b"#") {
            continue;
        }
        if line.last() == Some(&b'\\') {
            let n = line.len() - 1;
            logical.extend_from_slice(&line[..n]);
            logical.push(b' ');
            continue;
        }
        logical.extend_from_slice(&line);
        if crate::utils::skip_ws(&logical).is_empty() {
            logical.clear();
            continue;
        }
        // 函数定义:name() { ... }
        if is_func_start(&logical) {
            let name = func_name(&logical);
            let mut body = Vec::new();
            // 处理同行 { 之后的内容
            let after_brace = after_brace(&logical);
            if !crate::utils::skip_ws(&after_brace).is_empty() {
                body.push(after_brace);
            }
            let mut closed = logical.contains(&b'}');
            while li < raw.len() && !closed {
                let b = trim_cr(raw[li]).to_vec();
                li += 1;
                if crate::utils::skip_ws(&b) == b"}" {
                    closed = true;
                    break;
                }
                body.push(b);
            }
            flow::define_func(&name, body);
            logical.clear();
            continue;
        }
        // here-doc
        let mut current = logical.clone();
        if let Some(mark) = heredoc::detect_marker(&current) {
            let mut body = Vec::new();
            while li < raw.len() {
                let h = trim_cr(raw[li]).to_vec();
                li += 1;
                if h == mark {
                    break;
                }
                body.extend_from_slice(&h);
                body.push(b'\n');
            }
            if let Some(tp) = heredoc::materialize(&body) {
                current = heredoc::rewrite(&current, &tp);
            }
        }
        out.push(current);
        logical.clear();
    }
    if !logical.is_empty() {
        out.push(logical);
    }
    out
}

fn is_func_start(line: &[u8]) -> bool {
    line.contains(&b'(') && line.contains(&b')') && line.contains(&b'{')
}

fn func_name(line: &[u8]) -> Vec<u8> {
    let l = crate::utils::skip_ws(line);
    let p = l.iter().position(|&b| b == b'(').unwrap_or(l.len());
    l[..p].iter().copied().filter(|&b| b != b' ' && b != b'\t').collect()
}

fn after_brace(line: &[u8]) -> Vec<u8> {
    let p = line.iter().position(|&b| b == b'{').unwrap_or(line.len());
    let rest = &line[p + 1..];
    let end = rest.iter().position(|&b| b == b'}').unwrap_or(rest.len());
    rest[..end].to_vec()
}

fn read_file(path: &[u8]) -> Option<Vec<u8>> {
    let mut pbuf = [0u8; crate::config::PATH_MAX];
    crate::utils::copy_cstr(path, &mut pbuf);
    let fd = unsafe { libc::open(pbuf.as_ptr() as *const libc::c_char, libc::O_RDONLY) };
    if fd < 0 {
        return None;
    }
    let mut out = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let n = unsafe { libc::read(fd, chunk.as_mut_ptr() as *mut libc::c_void, chunk.len()) };
        if n <= 0 {
            break;
        }
        out.extend_from_slice(&chunk[..n as usize]);
    }
    unsafe { libc::close(fd) };
    Some(out)
}

fn split_lines(data: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    let mut start = 0usize;
    for (i, &b) in data.iter().enumerate() {
        if b == b'\n' {
            out.push(&data[start..i]);
            start = i + 1;
        }
    }
    if start < data.len() {
        out.push(&data[start..]);
    }
    out
}

fn trim_cr(line: &[u8]) -> &[u8] {
    if line.last() == Some(&b'\r') {
        &line[..line.len() - 1]
    } else {
        line
    }
}
