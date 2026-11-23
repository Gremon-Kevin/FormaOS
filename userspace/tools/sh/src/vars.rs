use libc;

static mut LAST_STATUS: i32 = 0;

pub(crate) fn last_status() -> i32 {
    unsafe { LAST_STATUS }
}

pub(crate) fn set_last_status(s: i32) {
    unsafe { LAST_STATUS = s; }
}

/// 读取环境变量(不存在返回 None)。shell 内唯一入口。
pub(crate) fn get_env(name: &[u8]) -> Option<Vec<u8>> {
    let mut key = [0u8; 64];
    let mut val = [0u8; 512];
    crate::utils::copy_cstr(name, &mut key);
    let n = unsafe {
        libsystem::api::getenv_raw(
            key.as_ptr() as *const libc::c_char,
            val.as_mut_ptr() as *mut libc::c_char,
            val.len(),
        )
    };
    if n > 0 {
        Some(val[..(n as usize).min(val.len())].to_vec())
    } else {
        None
    }
}

/// 设置环境变量。shell 内唯一入口。
pub(crate) fn set_env(name: &[u8], val: &[u8]) {
    let mut key = [0u8; 64];
    let mut v = [0u8; 256];
    crate::utils::copy_cstr(name, &mut key);
    crate::utils::copy_cstr(val, &mut v);
    unsafe {
        libc::setenv(
            key.as_ptr() as *const libc::c_char,
            v.as_ptr() as *const libc::c_char,
            1,
        );
    }
}

/// 位置参数状态($0 / $1.. / $# / $@)。函数调用与脚本执行共用一份,
/// 进入前 capture、退出后 restore。
const MAX_ARGS: usize = 128;
const ARG_LEN: usize = 128;
const ARG_NAME_MAX: usize = 64;

#[derive(Clone, Copy)]
pub(crate) struct ArgsSaved {
    name: [u8; ARG_NAME_MAX],
    name_len: usize,
    args: [[u8; ARG_LEN]; MAX_ARGS],
    lens: [usize; MAX_ARGS],
    nargs: usize,
}

static mut ARGS: ArgsSaved = ArgsSaved {
    name: [0; ARG_NAME_MAX],
    name_len: 0,
    args: [[0; ARG_LEN]; MAX_ARGS],
    lens: [0; MAX_ARGS],
    nargs: 0,
};

pub(crate) fn capture_args() -> ArgsSaved {
    unsafe { ARGS }
}

pub(crate) fn restore_args(s: ArgsSaved) {
    unsafe { ARGS = s };
}

pub(crate) fn set_script_args(name: &[u8], args: &[Vec<u8>]) {
    unsafe {
        ARGS.name_len = name.len().min(ARG_NAME_MAX);
        ARGS.name[..ARGS.name_len].copy_from_slice(&name[..ARGS.name_len]);
        ARGS.nargs = args.len().min(MAX_ARGS);
        for i in 0..ARGS.nargs {
            let n = args[i].len().min(ARG_LEN);
            ARGS.args[i][..n].copy_from_slice(&args[i][..n]);
            ARGS.lens[i] = n;
        }
    }
}

/// $0
pub(crate) fn script_name() -> &'static [u8] {
    unsafe { &ARGS.name[..ARGS.name_len] }
}

/// $1.. = arg_at(0..)
pub(crate) fn arg_at(i: usize) -> &'static [u8] {
    unsafe {
        if i < ARGS.nargs {
            &ARGS.args[i][..ARGS.lens[i]]
        } else {
            b""
        }
    }
}

pub(crate) fn arg_count() -> usize {
    unsafe { ARGS.nargs }
}

/// 函数作用域栈:`local` 在栈上记录被遮蔽的旧值,函数返回时恢复。
const MAX_LOCAL_SAVE: usize = 64;
const LOCAL_NAME_MAX: usize = 64;
const LOCAL_VAL_MAX: usize = 256;

#[derive(Clone, Copy)]
struct LocalSave {
    used: bool,
    depth: usize,
    name: [u8; LOCAL_NAME_MAX],
    name_len: usize,
    /// 旧值(had=false 表示原变量不存在,离开作用域时 unset)。
    had: bool,
    val: [u8; LOCAL_VAL_MAX],
    val_len: usize,
}

const EMPTY_SAVE: LocalSave = LocalSave {
    used: false,
    depth: 0,
    name: [0; LOCAL_NAME_MAX],
    name_len: 0,
    had: false,
    val: [0; LOCAL_VAL_MAX],
    val_len: 0,
};

static mut LOCAL_SAVES: [LocalSave; MAX_LOCAL_SAVE] = [EMPTY_SAVE; MAX_LOCAL_SAVE];
static mut SCOPE_DEPTH: usize = 0;

pub(crate) fn enter_scope() {
    unsafe { SCOPE_DEPTH += 1 };
}

/// 离开函数作用域:恢复本层 `local` 声明过的变量(含"原本不存在"的 unset)。
pub(crate) fn leave_scope() {
    unsafe {
        if SCOPE_DEPTH == 0 {
            return;
        }
        let d = SCOPE_DEPTH;
        let mut i = MAX_LOCAL_SAVE;
        while i > 0 {
            i -= 1;
            if !LOCAL_SAVES[i].used || LOCAL_SAVES[i].depth != d {
                continue;
            }
            let e = LOCAL_SAVES[i];
            LOCAL_SAVES[i] = EMPTY_SAVE;
            if e.had {
                set_env(&e.name[..e.name_len], &e.val[..e.val_len]);
            } else {
                let mut key = [0u8; LOCAL_NAME_MAX];
                crate::utils::copy_cstr(&e.name[..e.name_len], &mut key);
                libc::unsetenv(key.as_ptr() as *const libc::c_char);
            }
        }
        SCOPE_DEPTH = d - 1;
    }
}

/// `local NAME=VAL`:在当前函数作用域记录旧值并赋新值。函数外返回 false。
pub(crate) fn declare_local(name: &[u8], val: &[u8]) -> bool {
    unsafe {
        if SCOPE_DEPTH == 0 || name.is_empty() || name.len() >= LOCAL_NAME_MAX {
            return false;
        }
        let d = SCOPE_DEPTH;
        // 本层已记录过同名变量(重复 local):不覆盖最初的旧值。
        let mut already = false;
        for e in LOCAL_SAVES.iter() {
            if e.used && e.depth == d && &e.name[..e.name_len] == name {
                already = true;
                break;
            }
        }
        if !already {
            let mut slot = MAX_LOCAL_SAVE;
            for (i, e) in LOCAL_SAVES.iter().enumerate() {
                if !e.used {
                    slot = i;
                    break;
                }
            }
            if slot == MAX_LOCAL_SAVE {
                return false;
            }
            let old = get_env(name);
            let e = &mut LOCAL_SAVES[slot];
            e.used = true;
            e.depth = d;
            e.name[..name.len()].copy_from_slice(name);
            e.name_len = name.len();
            e.had = old.is_some();
            if let Some(v) = old {
                let n = v.len().min(LOCAL_VAL_MAX);
                e.val[..n].copy_from_slice(&v[..n]);
                e.val_len = n;
            }
        }
    }
    set_env(name, val);
    true
}

/// 变量/参数/命令替换展开:$VAR / ${VAR...} / $? / $1.. / $((...)) /
/// $(...) / `...`。在引号处理之前按**逻辑段**执行(见 command::parse_and_run),
/// 因此 `cmd; echo $?` / `x=1; echo $x` 能看到前一段的效果。
pub(crate) fn expand_vars(src: &[u8], dst: &mut [u8]) -> usize {
    let mut o = 0usize;
    let mut i = 0usize;
    let mut single = false;
    while i < src.len() {
        let c = src[i];
        // 单引号内不展开(与 POSIX 一致);双引号内仍展开。
        if c == b'\'' {
            single = !single;
        }
        // 反引号命令替换(单引号内不执行)。
        if c == b'`' && !single {
            if let Some(end) = find_backtick(src, i + 1) {
                let out = clean_subst(capture_subst(&src[i + 1..end]));
                put(dst, &mut o, &out);
                i = end + 1;
                continue;
            }
        }
        if c == b'$' && !single && i + 1 < src.len() {
            // $?
            if src[i + 1] == b'?' {
                let st = unsafe { LAST_STATUS };
                put_i32(dst, &mut o, st);
                i += 2;
                continue;
            }
            // $$
            if src[i + 1] == b'$' {
                let pid = unsafe { libc::getpid() };
                put_i32(dst, &mut o, pid);
                i += 2;
                continue;
            }
            // $(( ... )) 算术展开
            if src[i + 1] == b'(' && i + 2 < src.len() && src[i + 2] == b'(' {
                if let Some(end) = find_arith_end(src, i + 3) {
                    let v = crate::arith::eval(&src[i + 3..end]);
                    put_i32(dst, &mut o, v);
                    i = end + 2;
                    continue;
                }
            }
            // $( ... ) 命令替换
            if src[i + 1] == b'(' {
                if let Some(end) = find_cmd_subst_end(src, i + 2) {
                    let out = clean_subst(capture_subst(&src[i + 2..end]));
                    put(dst, &mut o, &out);
                    i = end + 1;
                    continue;
                }
            }
            // ${ ... } 参数展开
            if src[i + 1] == b'{' {
                if let Some(next) = expand_braced(src, i, dst, &mut o) {
                    i = next;
                    continue;
                }
            }
            // 位置参数:$0 $1..$9 $# $@ $*(脚本/函数共用同一份状态)
            let pc = src[i + 1];
            if pc.is_ascii_digit() {
                let d = (pc - b'0') as usize;
                let text: &[u8] = if d == 0 { script_name() } else { arg_at(d - 1) };
                put(dst, &mut o, text);
                i += 2;
                continue;
            }
            if pc == b'#' {
                put_u32(dst, &mut o, arg_count() as u32);
                i += 2;
                continue;
            }
            if pc == b'@' || pc == b'*' {
                for k in 0..arg_count() {
                    if k > 0 {
                        put(dst, &mut o, b" ");
                    }
                    put(dst, &mut o, arg_at(k));
                }
                i += 2;
                continue;
            }
            let mut j = i + 1;
            let name_start = j;
            while j < src.len() && (src[j].is_ascii_alphanumeric() || src[j] == b'_') {
                j += 1;
            }
            let name = &src[name_start..j];
            if !name.is_empty() {
                let mut val = [0u8; 512];
                if let Some(n) = lookup(name, &mut val) {
                    put(dst, &mut o, &val[..n]);
                }
                i = j;
                continue;
            }
        }
        if o < dst.len() {
            dst[o] = c;
            o += 1;
        }
        i += 1;
    }
    o
}

fn put(dst: &mut [u8], o: &mut usize, data: &[u8]) {
    let n = data.len().min(dst.len().saturating_sub(*o));
    dst[*o..*o + n].copy_from_slice(&data[..n]);
    *o += n;
}

fn put_u32(dst: &mut [u8], o: &mut usize, v: u32) {
    let mut nb = [0u8; 12];
    let n = crate::utils::u32_to_dec(v, &mut nb);
    put(dst, o, &nb[..n]);
}

fn put_i32(dst: &mut [u8], o: &mut usize, v: i32) {
    let mut nb = [0u8; 12];
    let n = crate::utils::i32_to_dec(v, &mut nb);
    put(dst, o, &nb[..n]);
}

/// 查环境变量或位置参数。返回 Some(len):len==0 表示"已设置但为空";
/// None 表示未设置(用于区分 `:-` 与 `-`)。
fn lookup(name: &[u8], out: &mut [u8]) -> Option<usize> {
    if name.is_empty() {
        return None;
    }
    if name.iter().all(|b| b.is_ascii_digit()) {
        let mut idx = 0usize;
        for &b in name {
            idx = idx.saturating_mul(10).saturating_add((b - b'0') as usize);
            if idx > 65535 { break; }
        }
        let text: &[u8] = if idx == 0 {
            script_name()
        } else if idx <= arg_count() {
            arg_at(idx - 1)
        } else {
            return None;
        };
        let n = text.len().min(out.len());
        out[..n].copy_from_slice(&text[..n]);
        return Some(n);
    }
    let mut key = [0u8; 64];
    crate::utils::copy_cstr(name, &mut key);
    let n = unsafe {
        libsystem::api::getenv_raw(
            key.as_ptr() as *const libc::c_char,
            out.as_mut_ptr() as *mut libc::c_char,
            out.len(),
        )
    };
    if n < 0 {
        None
    } else {
        Some((n as usize).min(out.len()))
    }
}

/// `${...}`:支持 `${V}` `${#V}` `${V:-w}` `${V-w}` `${V:+w}` `${V+w}`
/// `${V:=w}` `${V=w}`(默认值/替换值里的变量会递归展开)。
/// 返回 None 表示不是合法形式,调用方按字面量继续。
fn expand_braced(src: &[u8], start: usize, dst: &mut [u8], o: &mut usize) -> Option<usize> {
    let mut j = start + 2;
    let hash = j < src.len() && src[j] == b'#';
    if hash {
        j += 1;
    }
    let name_start = j;
    while j < src.len() && (src[j].is_ascii_alphanumeric() || src[j] == b'_') {
        j += 1;
    }
    let name = &src[name_start..j];
    if j < src.len() && src[j] == b'}' {
        let mut val = [0u8; 512];
        let set = lookup(name, &mut val);
        if hash {
            if name == b"@" || name == b"*" {
                put_u32(dst, o, arg_count() as u32);
            } else {
                put_u32(dst, o, set.unwrap_or(0) as u32);
            }
        } else if let Some(n) = set {
            put(dst, o, &val[..n]);
        }
        return Some(j + 1);
    }
    // 操作符形式:${name[:][-+=?]word}
    let colon = j < src.len() && src[j] == b':';
    let opj = j + colon as usize;
    if opj < src.len() && matches!(src[opj], b'-' | b'+' | b'=') {
        let word_start = opj + 1;
        let close = find_brace_close(src, word_start)?;
        let word = &src[word_start..close];
        let mut val = [0u8; 512];
        let set = lookup(name, &mut val);
        let nonempty = matches!(set, Some(n) if n > 0);
        let test = if colon { nonempty } else { set.is_some() };
        let op = src[opj];
        let need_word = match op {
            b'-' => !test,
            b'+' => test,
            b'=' => !test,
            _ => false,
        };
        if need_word {
            let mut expanded = [0u8; 512];
            let en = expand_vars(word, &mut expanded);
            put(dst, o, &expanded[..en]);
            if op == b'=' && !name.is_empty() && !name.iter().all(|b| b.is_ascii_digit()) {
                set_env(name, &expanded[..en]);
            }
        } else if let Some(n) = set {
            put(dst, o, &val[..n]);
        }
        return Some(close + 1);
    }
    None
}

/// 找 `${...}` 的收尾 `}`:跳过引号与嵌套 `${`。
fn find_brace_close(src: &[u8], mut k: usize) -> Option<usize> {
    let mut depth = 0i32;
    let mut quote = 0u8;
    while k < src.len() {
        let c = src[k];
        if quote != 0 {
            if c == quote {
                quote = 0;
            }
            k += 1;
            continue;
        }
        match c {
            b'\'' | b'"' => quote = c,
            b'$' if k + 1 < src.len() && src[k + 1] == b'{' => {
                depth += 1;
                k += 2;
                continue;
            }
            b'}' => {
                if depth == 0 {
                    return Some(k);
                }
                depth -= 1;
            }
            _ => {}
        }
        k += 1;
    }
    None
}

/// 找 `$(( ... ))` 的收尾(返回第二个 `)` 的下标)。
fn find_arith_end(src: &[u8], mut k: usize) -> Option<usize> {
    let mut depth = 0i32;
    while k + 1 < src.len() {
        match src[k] {
            b'(' => depth += 1,
            b')' => {
                if depth == 0 && src[k + 1] == b')' {
                    return Some(k);
                }
                if depth > 0 {
                    depth -= 1;
                }
            }
            _ => {}
        }
        k += 1;
    }
    None
}

/// 找 `$( ... )` 的收尾 `)`:跳过引号、反引号与嵌套括号。
fn find_cmd_subst_end(src: &[u8], mut k: usize) -> Option<usize> {
    let mut depth = 0i32;
    let mut quote = 0u8;
    while k < src.len() {
        let c = src[k];
        if quote != 0 {
            if c == quote {
                quote = 0;
            }
            k += 1;
            continue;
        }
        match c {
            b'\'' | b'"' => quote = c,
            b'(' => depth += 1,
            b')' => {
                if depth == 0 {
                    return Some(k);
                }
                depth -= 1;
            }
            _ => {}
        }
        k += 1;
    }
    None
}

/// 找反引号收尾(支持 `\`` 转义)。
fn find_backtick(src: &[u8], mut k: usize) -> Option<usize> {
    while k < src.len() {
        if src[k] == b'\\' && k + 1 < src.len() {
            k += 2;
            continue;
        }
        if src[k] == b'`' {
            return Some(k);
        }
        k += 1;
    }
    None
}

/// 执行命令替换并读回 stdout(在子进程里跑,父进程不改变状态)。
fn capture_subst(inner: &[u8]) -> Vec<u8> {
    let mut fds = [0i32; 2];
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return Vec::new();
    }
    let pid = unsafe { libc::fork() };
    if pid == 0 {
        unsafe {
            libc::close(fds[0]);
            libc::dup2(fds[1], 1);
            libc::close(fds[1]);
        }
        crate::command::parse_and_run(inner);
        let st = last_status();
        unsafe { libc::_exit(st) };
    }
    if pid < 0 {
        unsafe {
            libc::close(fds[0]);
            libc::close(fds[1]);
        }
        return Vec::new();
    }
    unsafe { libc::close(fds[1]) };
    let mut out = Vec::new();
    let mut buf = [0u8; 1024];
    loop {
        let n = unsafe { libc::read(fds[0], buf.as_mut_ptr() as *mut libc::c_void, buf.len()) };
        if n == 0 {
            break;
        }
        if n < 0 {
            // 被信号（SIGCHLD/WINCH 等）打断时继续读；旧实现把 EINTR 当成
            // EOF，命令替换偶发只剩前一段输出（现场：`SUB2-one two-END`
            // 变成只有 `SUB2-one`）。
            let e = unsafe { *libc::__errno_location() };
            if e == 4 {
                continue;
            }
            break;
        }
        // 超过上限仍继续读（丢弃多余数据），否则子进程写满管道会阻塞，
        // 父进程的 waitpid 永远等不到它。
        if out.len() < 128 * 1024 {
            let room = 128 * 1024 - out.len();
            let take = (n as usize).min(room);
            out.extend_from_slice(&buf[..take]);
        }
    }
    unsafe { libc::close(fds[0]) };
    let mut status = 0i32;
    unsafe { libc::waitpid(pid, &mut status, 0) };
    out
}

/// 去掉命令替换输出的结尾换行;中间换行按 POSIX 字段分隔转成空格
/// (控制台命令替换几乎都用于单行文本)。
fn clean_subst(mut v: Vec<u8>) -> Vec<u8> {
    while matches!(v.last(), Some(b'\n') | Some(b'\r')) {
        v.pop();
    }
    for b in v.iter_mut() {
        if *b == b'\n' || *b == b'\r' {
            *b = b' ';
        }
    }
    v
}
