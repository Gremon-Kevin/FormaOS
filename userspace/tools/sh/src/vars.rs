use libc;

static mut LAST_STATUS: i32 = 0;
// 位置参数:$0=脚本名(交互时为 "sh"),$1.. 存 POSITIONAL。
static mut SCRIPT_NAME: Vec<u8> = Vec::new();
static mut POSITIONAL: Vec<Vec<u8>> = Vec::new();

pub(crate) fn last_status() -> i32 {
    unsafe { LAST_STATUS }
}

pub(crate) fn set_last_status(s: i32) {
    unsafe { LAST_STATUS = s; }
}

/// 设置脚本参数(非交互入口调用)。name=$0,args 依次为 $1..。
pub(crate) fn set_script_args(name: &[u8], args: &[alloc::vec::Vec<u8>]) {
    unsafe {
        SCRIPT_NAME.clear();
        SCRIPT_NAME.extend_from_slice(name);
        POSITIONAL.clear();
        for a in args {
            POSITIONAL.push(a.clone());
        }
    }
}

/// 交互模式默认 $0。
pub(crate) fn init_interactive_name() {
    unsafe {
        if SCRIPT_NAME.is_empty() {
            SCRIPT_NAME.extend_from_slice(b"sh");
        }
    }
}

/// 取第 n 个位置参数:n=0 给脚本名,n>=1 给 $n,越界 None。
pub(crate) fn positional(n: usize) -> Option<alloc::vec::Vec<u8>> {
    unsafe {
        if n == 0 {
            return Some(SCRIPT_NAME.clone());
        }
        POSITIONAL.get(n - 1).cloned()
    }
}

pub(crate) fn positional_count() -> usize {
    unsafe { POSITIONAL.len() }
}

/// 保存当前 $0 与位置参数,供函数返回后恢复。
pub(crate) fn capture_args() -> (Vec<u8>, Vec<Vec<u8>>) {
    unsafe { (SCRIPT_NAME.clone(), POSITIONAL.clone()) }
}

pub(crate) fn restore_args(saved: (Vec<u8>, Vec<Vec<u8>>)) {
    unsafe {
        SCRIPT_NAME = saved.0;
        POSITIONAL = saved.1;
    }
}

pub(crate) fn positional_all() -> alloc::vec::Vec<u8> {
    unsafe {
        let mut out = alloc::vec::Vec::new();
        for (i, a) in POSITIONAL.iter().enumerate() {
            if i > 0 { out.push(b' '); }
            out.extend_from_slice(a);
        }
        out
    }
}

/// 展开一整行:引号感知(单引号原样、双引号内 $ 展开)、
/// 命令替换 $(...)、算术 $((...))、变量/位置参数。
pub(crate) fn expand_line(src: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < src.len() {
        let c = src[i];
        match c {
            b'\\' if i + 1 < src.len() => {
                // 引号外转义:去掉反斜杠,保留后一字符
                out.push(src[i + 1]);
                i += 2;
            }
            b'\'' => {
                // 单引号:纯字面,到闭合为止,引号不写入
                let mut j = i + 1;
                while j < src.len() && src[j] != b'\'' {
                    out.push(src[j]);
                    j += 1;
                }
                i = j + 1; // 跳过闭引号(未闭合则到末尾)
            }
            b'"' => {
                // 双引号:内部 $ 展开,引号不写入
                let mut j = i + 1;
                while j < src.len() && src[j] != b'"' {
                    if src[j] == b'\\'
                        && j + 1 < src.len()
                        && matches!(src[j + 1], b'$' | b'"' | b'\\' | b'`')
                    {
                        out.push(src[j + 1]);
                        j += 2;
                        continue;
                    }
                    if src[j] == b'$' {
                        j = emit_dollar(src, j, &mut out, true);
                        continue;
                    }
                    out.push(src[j]);
                    j += 1;
                }
                i = j + 1;
            }
            b'$' => i = emit_dollar(src, i, &mut out, false),
            _ => {
                out.push(c);
                i += 1;
            }
        }
    }
    out
}

/// 处理 $ 起始的展开,返回消费后的下标。in_quote 标记是否在双引号内。
fn emit_dollar(src: &[u8], i: usize, out: &mut Vec<u8>, in_quote: bool) -> usize {
    if i + 1 >= src.len() {
        out.push(b'$');
        return i + 1;
    }
    let n = src[i + 1];
    match n {
        b'?' => {
            let mut nb = [0u8; 12];
            let l = crate::utils::i32_to_dec(unsafe { LAST_STATUS }, &mut nb);
            out.extend_from_slice(&nb[..l]);
            i + 2
        }
        b'#' => {
            let mut nb = [0u8; 12];
            let l = crate::utils::u32_to_dec(positional_count() as u32, &mut nb);
            out.extend_from_slice(&nb[..l]);
            i + 2
        }
        b'@' | b'*' => {
            out.extend_from_slice(&positional_all());
            i + 2
        }
        b'(' => {
            // $(( 算术 或 $( 命令替换
            if i + 2 < src.len() && src[i + 2] == b'(' {
                if let Some((end, inner)) = match_arith(src, i + 3) {
                    let v = crate::arith::eval(&inner);
                    let mut nb = [0u8; 16];
                    let l = crate::utils::i32_to_dec(v, &mut nb);
                    out.extend_from_slice(&nb[..l]);
                    return end;
                }
                out.extend_from_slice(&src[i..]);
                return src.len();
            }
            if let Some((end, inner)) = match_paren(src, i + 2) {
                let captured = crate::command::capture_command(&inner);
                out.extend_from_slice(&captured);
                return end;
            }
            out.extend_from_slice(&src[i..]);
            src.len()
        }
        b'{' => {
            let mut j = i + 2;
            let name_start = j;
            while j < src.len() && (src[j].is_ascii_alphanumeric() || src[j] == b'_') {
                j += 1;
            }
            let name = &src[name_start..j];
            let close = j < src.len() && src[j] == b'}';
            if close {
                j += 1;
            }
            push_env_value(name, out);
            let _ = in_quote;
            j
        }
        b'0'..=b'9' => {
            let mut j = i + 1;
            while j < src.len() && src[j].is_ascii_digit() {
                j += 1;
            }
            let mut idx = 0usize;
            for &b in &src[i + 1..j] {
                idx = idx.saturating_mul(10) + (b - b'0') as usize;
            }
            if let Some(v) = positional(idx) {
                out.extend_from_slice(&v);
            }
            j
        }
        b'a'..=b'z' | b'A'..=b'Z' | b'_' => {
            let mut j = i + 1;
            while j < src.len() && (src[j].is_ascii_alphanumeric() || src[j] == b'_') {
                j += 1;
            }
            push_env(&src[i + 1..j], out);
            j
        }
        _ => {
            out.push(b'$');
            i + 1
        }
    }
}

fn push_env(name: &[u8], out: &mut Vec<u8>) {
    let mut key = [0u8; 64];
    let kn = name.len().min(63);
    key[..kn].copy_from_slice(&name[..kn]);
    key[kn] = 0;
    let mut val = [0u8; 1024];
    let vn = unsafe {
        libsystem::api::getenv_raw(
            key.as_ptr() as *const libc::c_char,
            val.as_mut_ptr() as *mut libc::c_char,
            val.len(),
        )
    };
    if vn > 0 {
        out.extend_from_slice(&val[..vn as usize]);
    }
}

fn push_env_value(name: &[u8], out: &mut Vec<u8>) {
    push_env(name, out);
}

/// 匹配 $(...) 的闭合括号(忽略引号),返回 (闭合后下标, 内部切片)。
fn match_paren(src: &[u8], start: usize) -> Option<(usize, Vec<u8>)> {
    let mut depth = 1u32;
    let mut j = start;
    let mut quote = 0u8;
    let mut inner = Vec::new();
    while j < src.len() {
        let c = src[j];
        if quote != 0 {
            inner.push(c);
            if c == quote {
                quote = 0;
            }
            j += 1;
            continue;
        }
        match c {
            b'\'' | b'"' => {
                quote = c;
                inner.push(c);
            }
            b'(' => {
                depth += 1;
                inner.push(c);
            }
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some((j + 1, inner));
                }
                inner.push(c);
            }
            _ => inner.push(c),
        }
        j += 1;
    }
    None
}

/// 匹配 $((...)) 的双闭合,返回 (双闭合后下标, 内部切片)。
fn match_arith(src: &[u8], start: usize) -> Option<(usize, Vec<u8>)> {
    let mut depth = 1u32;
    let mut j = start;
    let mut inner = Vec::new();
    while j < src.len() {
        let c = src[j];
        match c {
            b'(' => {
                depth += 1;
                inner.push(c);
            }
            b')' => {
                if depth == 1 && j + 1 < src.len() && src[j + 1] == b')' {
                    return Some((j + 2, inner));
                }
                depth -= 1;
                inner.push(c);
            }
            _ => inner.push(c),
        }
        j += 1;
    }
    None
}

/// 旧 slice 接口(内部转 Vec)。
pub(crate) fn expand_vars(src: &[u8], dst: &mut [u8]) -> usize {
    let v = expand_line(src);
    let l = v.len().min(dst.len());
    dst[..l].copy_from_slice(&v[..l]);
    l
}
