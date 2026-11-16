use crate::config::{HIST_LEN, HIST_MAX, PATH_MAX};
use libc;

static mut HIST_BUF: [[u8; HIST_LEN]; HIST_MAX] = [[0; HIST_LEN]; HIST_MAX];
static mut HIST_SIZES: [usize; HIST_MAX] = [0; HIST_MAX];
static mut HIST_COUNT: usize = 0;

const HIST_FILE: &[u8] = b"/State/.sh_history";

/// 历史文件路径:HISTFILE 环境变量优先,否则 /State/.sh_history。
fn hist_path() -> [u8; PATH_MAX] {
    let mut path = [0u8; PATH_MAX];
    let mut env = [0u8; PATH_MAX];
    let n = unsafe {
        libsystem::api::getenv_raw(
            b"HISTFILE\0".as_ptr() as *const libc::c_char,
            env.as_mut_ptr() as *mut libc::c_char,
            env.len(),
        )
    };
    let src: &[u8] = if n > 0 {
        &env[..(n as usize).min(env.len())]
    } else {
        HIST_FILE
    };
    let l = src.len().min(path.len() - 1);
    path[..l].copy_from_slice(&src[..l]);
    path
}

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

/// 从索引 start 向前找以 prefix 开头的历史条目。
pub(crate) fn hist_prefix(prefix: &[u8], start: usize) -> Option<usize> {
    let count = unsafe { HIST_COUNT };
    if count == 0 {
        return None;
    }
    let mut i = start.min(count - 1);
    loop {
        let mut buf = [0u8; HIST_LEN];
        let n = hist_get(i, &mut buf);
        if buf[..n].starts_with(prefix) {
            return Some(i);
        }
        if i == 0 {
            return None;
        }
        i -= 1;
    }
}

/// 历史条目的第 `which` 个词(0=命令名);`None` = 最后一个词。
fn hist_word(entry: &[u8], which: Option<usize>) -> Option<Vec<u8>> {
    let mut words: Vec<(usize, usize)> = Vec::new();
    let mut i = 0usize;
    while i < entry.len() {
        while i < entry.len() && (entry[i] == b' ' || entry[i] == b'\t') {
            i += 1;
        }
        let s = i;
        while i < entry.len() && entry[i] != b' ' && entry[i] != b'\t' {
            i += 1;
        }
        if i > s {
            words.push((s, i));
        }
    }
    let (s, e) = match which {
        Some(n) => *words.get(n)?,
        None => *words.last()?,
    };
    Some(entry[s..e].to_vec())
}

/// 取历史第 from 条(0=最新)的原文。
fn hist_text(from: usize) -> Vec<u8> {
    let mut buf = [0u8; HIST_LEN];
    let n = hist_get(from, &mut buf);
    buf[..n].to_vec()
}

/// 在 text 中把首个 old 换成 new。
fn replace_first(text: &[u8], old: &[u8], new: &[u8]) -> Option<Vec<u8>> {
    if old.is_empty() {
        return None;
    }
    let pos = text.windows(old.len()).position(|w| w == old)?;
    let mut out = Vec::with_capacity(text.len() - old.len() + new.len());
    out.extend_from_slice(&text[..pos]);
    out.extend_from_slice(new);
    out.extend_from_slice(&text[pos + old.len()..]);
    Some(out)
}

/// `^old^new` 快速替换:在上一命令里把 old 换成 new。
/// 也接受省略结尾 `^`(如 `^old^new`)。
pub(crate) fn quick_subst(line: &[u8], out: &mut [u8]) -> Option<usize> {
    if line.first() != Some(&b'^') || hist_count() == 0 {
        return None;
    }
    let rest = &line[1..];
    let p1 = rest.iter().position(|&b| b == b'^')?;
    let old = &rest[..p1];
    if old.is_empty() {
        return None;
    }
    let after = &rest[p1 + 1..];
    let (new, tail) = match after.iter().position(|&b| b == b'^') {
        Some(p) => (&after[..p], &after[p + 1..]),
        None => (after, &b""[..]),
    };
    let replaced = replace_first(&hist_text(0), old, new)?;
    let mut o = 0usize;
    for part in [replaced.as_slice(), tail] {
        let cp = part.len().min(out.len().saturating_sub(o));
        out[o..o + cp].copy_from_slice(&part[..cp]);
        o += cp;
    }
    Some(o)
}

/// 历史展开:`!!`、`!n`、`!prefix`、`!$`(上一命令末词)、
/// `!:n` / `!:$` / `!:*`(上一命令的第 n 词/末词/全部参数)。
/// 只处理单引号外的 `!`;返回 Some(长度) 表示发生了替换。
pub(crate) fn expand_bang(line: &[u8], out: &mut [u8]) -> Option<usize> {
    let mut o = 0usize;
    let mut i = 0usize;
    let mut changed = false;
    let mut single = false;
    while i < line.len() {
        let c = line[i];
        if c == b'\'' {
            single = !single;
        }
        if c == b'!' && !single && i + 1 < line.len() {
            let start = i + 1;
            let mut end = start;
            let mut repl: Option<Vec<u8>> = None;
            let has_hist = hist_count() > 0;
            if line[start] == b'!' {
                end = start + 1;
                if has_hist {
                    repl = Some(hist_text(0));
                }
            } else if line[start] == b'$' {
                end = start + 1;
                if has_hist {
                    repl = hist_word(&hist_text(0), None);
                }
            } else if line[start] == b':' {
                let mut j = start + 1;
                if j < line.len() && line[j] == b'$' {
                    end = j + 1;
                    if has_hist {
                        repl = hist_word(&hist_text(0), None);
                    }
                } else if j < line.len() && line[j] == b'*' {
                    end = j + 1;
                    if has_hist {
                        // 命令名之后的整段原文(保留原始空格形态)
                        let t = hist_text(0);
                        let mut k = 0usize;
                        while k < t.len() && (t[k] == b' ' || t[k] == b'\t') {
                            k += 1;
                        }
                        while k < t.len() && t[k] != b' ' && t[k] != b'\t' {
                            k += 1;
                        }
                        while k < t.len() && (t[k] == b' ' || t[k] == b'\t') {
                            k += 1;
                        }
                        repl = Some(t[k..].to_vec());
                    }
                } else if j < line.len() && line[j].is_ascii_digit() {
                    while j < line.len() && line[j].is_ascii_digit() {
                        j += 1;
                    }
                    end = j;
                    let n = core::str::from_utf8(&line[start + 1..end]).ok()?.parse::<usize>().ok()?;
                    if has_hist {
                        repl = hist_word(&hist_text(0), Some(n));
                    }
                }
            } else if line[start].is_ascii_digit() {
                while end < line.len() && line[end].is_ascii_digit() {
                    end += 1;
                }
                let n = core::str::from_utf8(&line[start..end]).ok()?.parse::<usize>().ok()?;
                let count = hist_count();
                if n > 0 && n <= count {
                    repl = Some(hist_text(count - n));
                }
            } else if line[start].is_ascii_alphabetic() {
                while end < line.len()
                    && (line[end].is_ascii_alphanumeric() || line[end] == b'_' || line[end] == b'-')
                {
                    end += 1;
                }
                repl = hist_prefix(&line[start..end], 0).map(hist_text);
            }
            // 修饰符 `:s/old/new/`:只替换本处事件结果里的首个 old。
            if repl.is_some() && line[end..].starts_with(b":s/") {
                let mut k = end + 3;
                let os = k;
                while k < line.len() && line[k] != b'/' {
                    k += 1;
                }
                if k < line.len() {
                    let old = line[os..k].to_vec();
                    let ns = k + 1;
                    k = ns;
                    while k < line.len() && line[k] != b'/' {
                        k += 1;
                    }
                    let new = line[ns..k].to_vec();
                    if k < line.len() {
                        k += 1;
                    }
                    if let Some(text) = repl.take() {
                        repl = replace_first(&text, &old, &new).or(Some(text));
                        end = k;
                    }
                }
            }
            if let Some(text) = repl {
                let cp = text.len().min(out.len().saturating_sub(o));
                out[o..o + cp].copy_from_slice(&text[..cp]);
                o += cp;
                i = end;
                changed = true;
                continue;
            }
        }
        if o < out.len() {
            out[o] = c;
            o += 1;
        }
        i += 1;
    }
    if changed {
        Some(o)
    } else {
        None
    }
}

/// 从索引 start(0=最新)向前查找包含 needle 的条目,返回历史索引。
pub(crate) fn hist_search(needle: &[u8], start: usize) -> Option<usize> {
    let count = unsafe { HIST_COUNT };
    if count == 0 {
        return None;
    }
    let mut i = start.min(count - 1);
    loop {
        let mut buf = [0u8; HIST_LEN];
        let n = hist_get(i, &mut buf);
        if needle.is_empty() || buf[..n].windows(needle.len()).any(|w| w == needle) {
            return Some(i);
        }
        if i == 0 {
            return None;
        }
        i -= 1;
    }
}

/// 启动时从 /State/.sh_history 装载(每行一条,最多 HIST_MAX 条)。
pub(crate) fn hist_load() {
    let path = hist_path();
    let fd = unsafe { libc::open(path.as_ptr() as *const libc::c_char, libc::O_RDONLY) };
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
    let path = hist_path();
    let fd = unsafe { libc::open(path.as_ptr() as *const libc::c_char, libc::O_WRONLY) };
    if fd >= 0 {
        unsafe { libc::fsync(fd) };
        unsafe { libc::close(fd) };
    }
}

/// 清空内存历史并截断文件(`history -c`)。
pub(crate) fn hist_clear() {
    unsafe {
        HIST_COUNT = 0;
    }
    let path = hist_path();
    let fd = unsafe {
        libc::open(
            path.as_ptr() as *const libc::c_char,
            libc::O_WRONLY | libc::O_CREAT | libc::O_TRUNC,
            0o600,
        )
    };
    if fd >= 0 {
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
    let path = hist_path();
    let fd = unsafe {
        libc::open(
            path.as_ptr() as *const libc::c_char,
            libc::O_WRONLY | libc::O_CREAT | libc::O_APPEND,
            0o600,
        )
    };
    if fd < 0 { return; }
    let mut tmp = [0u8; HIST_LEN + 1];
    let n = line.len().min(HIST_LEN);
    tmp[..n].copy_from_slice(line);
    tmp[n] = b'\n';
    unsafe { libc::write(fd, tmp.as_ptr() as *const libc::c_void, n + 1) };
    unsafe { libc::close(fd) };
}
