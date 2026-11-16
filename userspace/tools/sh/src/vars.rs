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
const MAX_ARGS: usize = 16;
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

/// 变量展开:$VAR / ${VAR} / $?(上一命令退出码)。
/// 在引号处理之前整行执行(与既有行为一致)。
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
        if c == b'$' && !single && i + 1 < src.len() {
            // $?
            if src[i + 1] == b'?' {
                let st = unsafe { LAST_STATUS };
                let mut nb = [0u8; 12];
                let n = crate::utils::i32_to_dec(st, &mut nb);
                let cp = n.min(dst.len().saturating_sub(o));
                dst[o..o + cp].copy_from_slice(&nb[..cp]);
                o += cp;
                i += 2;
                continue;
            }
            // $$
            if src[i + 1] == b'$' {
                let pid = unsafe { libc::getpid() };
                let mut nb = [0u8; 12];
                let n = crate::utils::i32_to_dec(pid, &mut nb);
                let cp = n.min(dst.len().saturating_sub(o));
                dst[o..o + cp].copy_from_slice(&nb[..cp]);
                o += cp;
                i += 2;
                continue;
            }
            let braced = src[i + 1] == b'{';
            // 位置参数:$0 $1..$9 $# $@ $*(脚本/函数共用同一份状态)
            let pc = src[i + 1];
            if pc.is_ascii_digit() {
                let d = (pc - b'0') as usize;
                let text: &[u8] = if d == 0 { script_name() } else { arg_at(d - 1) };
                let cp = text.len().min(dst.len().saturating_sub(o));
                dst[o..o + cp].copy_from_slice(&text[..cp]);
                o += cp;
                i += 2;
                continue;
            }
            if pc == b'#' {
                let mut nb = [0u8; 12];
                let n = crate::utils::u32_to_dec(arg_count() as u32, &mut nb);
                let cp = n.min(dst.len().saturating_sub(o));
                dst[o..o + cp].copy_from_slice(&nb[..cp]);
                o += cp;
                i += 2;
                continue;
            }
            if pc == b'@' || pc == b'*' {
                for k in 0..arg_count() {
                    if k > 0 && o < dst.len() {
                        dst[o] = b' ';
                        o += 1;
                    }
                    let a = arg_at(k);
                    let cp = a.len().min(dst.len().saturating_sub(o));
                    dst[o..o + cp].copy_from_slice(&a[..cp]);
                    o += cp;
                }
                i += 2;
                continue;
            }
            let mut j = i + 1 + if braced { 1 } else { 0 };
            let name_start = j;
            while j < src.len() {
                let b = src[j];
                if !(b.is_ascii_alphanumeric() || b == b'_') {
                    break;
                }
                j += 1;
            }
            let name = &src[name_start..j];
            if braced && j < src.len() && src[j] == b'}' {
                j += 1;
            }
            if !name.is_empty() {
                let mut key = [0u8; 64];
                let kn = name.len().min(63);
                key[..kn].copy_from_slice(&name[..kn]);
                key[kn] = 0;
                let mut val = [0u8; 256];
                let vn = unsafe { libsystem::api::getenv_raw(key.as_ptr() as *const libc::c_char, val.as_mut_ptr() as *mut libc::c_char, val.len()) };
                if vn > 0 {
                    let vn = (vn as usize).min(val.len());
                    let cp = vn.min(dst.len().saturating_sub(o));
                    dst[o..o + cp].copy_from_slice(&val[..cp]);
                    o += cp;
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
