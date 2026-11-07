use crate::config::CWD_MAX;
use crate::io;
use libc;

/// 当前登录用户名（euid → name，写入 out），返回字节数。供 shell 横幅展示。
pub(crate) fn current_user_name(out: &mut [u8]) -> usize {
    let mut n = 0usize;
    put_user(out, &mut n, unsafe { libc::geteuid() as i32 });
    n
}

pub(crate) fn build_prompt(buf: &mut [u8]) -> usize {
    if prompt_theme() == Theme::Powerline {
        return build_prompt_powerline(buf);
    }
    let mut n = 0usize;
    // POSIX 惯例:user@host:cwd$。身份取 euid(降权后所见),
    // 主机名取 gethostname(内核未设时退回 "formaos")。
    put_user(buf, &mut n, unsafe { libc::geteuid() as i32 });
    put_bytes(buf, &mut n, b"@");
    put_hostname(buf, &mut n);
    put_bytes(buf, &mut n, b":");
    let mut cwd = [0u8; CWD_MAX];
    unsafe { libc::getcwd(cwd.as_mut_ptr() as *mut libc::c_char, cwd.len()) };
    let cwd_s = cstr(&cwd);
    put_bytes(buf, &mut n, cwd_s);
    // root 提示符以 # 结尾,惯例区分特权
    if unsafe { libc::geteuid() } == 0 {
        put_bytes(buf, &mut n, b"# ");
    } else {
        put_bytes(buf, &mut n, b"$ ");
    }
    n
}

#[derive(PartialEq)]
pub(crate) enum Theme { Plain, Powerline }

/// 读 FORMA_PROMPT_THEME:plain(默认)|powerline。
fn prompt_theme() -> Theme {
    let mut block = [0u8; 32];
    let rc = unsafe {
        libsystem::api::getenv_raw(
            b"FORMA_PROMPT_THEME\0".as_ptr() as *const libc::c_char,
            block.as_mut_ptr() as *mut libc::c_char,
            block.len(),
        )
    };
    // 默认 Powerline（zsh 风格背景高亮）；仅显式 plain 才关闭。
    if rc > 0 && cstr(&block) == b"plain" {
        Theme::Plain
    } else {
        Theme::Powerline
    }
}

/// Powerline 风格:两段实底色块 + 三角分隔符(U+E0B0)。
/// 段1 身份(蓝底白字),段2 cwd(深灰底白字),结尾三角回默认底。
fn build_prompt_powerline(buf: &mut [u8]) -> usize {
    let mut n = 0usize;
    // 段1:蓝底(44)白字(97)。
    put_bytes(buf, &mut n, b"\x1b[44;97m ");
    put_user(buf, &mut n, unsafe { libc::geteuid() as i32 });
    put_bytes(buf, &mut n, b"@");
    put_hostname(buf, &mut n);
    put_bytes(buf, &mut n, b" ");
    // 分隔三角:前景=段1蓝(34),背景=段2深灰(48;5;238)。
    put_bytes(buf, &mut n, b"\x1b[34;48;5;238m\xee\x82\xb0");
    // 段2:白字 cwd。
    put_bytes(buf, &mut n, b"\x1b[97m ");
    let mut cwd = [0u8; CWD_MAX];
    unsafe { libc::getcwd(cwd.as_mut_ptr() as *mut libc::c_char, cwd.len()) };
    let mut disp = [0u8; CWD_MAX];
    let dlen = shorten_home(cstr(&cwd), &mut disp);
    put_bytes(buf, &mut n, &disp[..dlen]);
    put_bytes(buf, &mut n, b" ");
    // 结尾三角:前景=段2深灰,背景默认(49),随后重置属性。
    put_bytes(buf, &mut n, b"\x1b[38;5;238;49m\xee\x82\xb0\x1b[0m ");
    n
}

fn put_hostname(buf: &mut [u8], n: &mut usize) {
    let mut host = [0u8; 64];
    let rc = unsafe { libc::gethostname(host.as_mut_ptr() as *mut libc::c_char, host.len() - 1) };
    if rc == 0 {
        let h = cstr(&host);
        if !h.is_empty() {
            put_bytes(buf, n, h);
            return;
        }
    }
    put_bytes(buf, n, b"formaos");
}

/// 未知 uid 从 /Config/accounts/passwd 解析用户名（getpwuid_r 文件实现），
/// 返回写入 out 的字节数。
fn pw_name(uid: u32, out: &mut [u8]) -> Option<usize> {
    let mut pwd: libc::passwd = unsafe { core::mem::zeroed() };
    let mut pwbuf = [0u8; 256];
    let mut result: *mut libc::passwd = core::ptr::null_mut();
    let rc = unsafe {
        libc::getpwuid_r(
            uid as libc::uid_t,
            &mut pwd,
            pwbuf.as_mut_ptr() as *mut libc::c_char,
            pwbuf.len(),
            &mut result,
        )
    };
    if rc != 0 || result.is_null() {
        return None;
    }
    let mut len = 0usize;
    unsafe {
        while *pwd.pw_name.add(len) != 0 && len < out.len() {
            out[len] = *pwd.pw_name.add(len) as u8;
            len += 1;
        }
    }
    if len == 0 {
        None
    } else {
        Some(len)
    }
}

fn put_user(buf: &mut [u8], n: &mut usize, uid: i32) {
    match uid {
        0 => put_bytes(buf, n, b"root"),
        1000 => put_bytes(buf, n, b"user1"),
        _ => {
            let mut name = [0u8; 32];
            match pw_name(uid as u32, &mut name) {
                Some(l) => put_bytes(buf, n, &name[..l]),
                None => put_id(buf, n, uid),
            }
        }
    }
}

fn put_group(buf: &mut [u8], n: &mut usize, gid: i32) {
    match gid {
        0 => put_bytes(buf, n, b"root"),
        1000 => put_bytes(buf, n, b"users"),
        _ => put_id(buf, n, gid),
    }
}

fn put_id(buf: &mut [u8], n: &mut usize, id: i32) {
    if id < 0 { put_bytes(buf, n, b"?"); return; }
    let mut digits = [0u8; 10];
    let count = u32_to_dec(id as u32, &mut digits);
    put_bytes(buf, n, &digits[..count]);
}

fn put_bytes(dst: &mut [u8], at: &mut usize, src: &[u8]) {
    let available = dst.len().saturating_sub(*at);
    let n = src.len().min(available);
    dst[*at..*at + n].copy_from_slice(&src[..n]);
    *at += n;
}

pub(crate) fn print_prompt(buf: &[u8]) {
    if unsafe { libsystem::api::tty_col() } > 0 { io::puts(b"\n"); }
    unsafe { libc::write(1, buf.as_ptr() as *const libc::c_void, buf.len()) };
}

pub(crate) fn fmt_esc_n(n: usize, dir: u8, buf: &mut [u8]) -> usize {
    buf[0] = 0x1b; buf[1] = b'[';
    let ns = u32_to_dec(n as u32, &mut buf[2..]);
    buf[2 + ns] = dir;
    3 + ns
}

/// 前台子进程运行期间:保存 sh 的 raw termios,恢复 ISIG|ICANON|ECHO,
/// 使 tty 服务的行规程把 ^C/^\/^Z 转为对前台进程组的信号(真实 shell 语义)。
/// 返回保存的 raw termios,结束后用 termios_restore 还原。
pub(crate) fn termios_cook_for_child() -> libc::termios {
    let mut saved: libc::termios = unsafe { core::mem::zeroed() };
    unsafe {
        libc::ioctl(0, 0x5401 as _, &mut saved as *mut _ as *mut libc::c_void);
    }
    let mut t = saved;
    t.c_lflag |= libc::ISIG | libc::ICANON | libc::ECHO;
    unsafe {
        libc::ioctl(0, 0x5402 as _, &t as *const _ as *mut libc::c_void);
    }
    saved
}

/// 还原 sh 的 raw termios(前台等待结束后)。
pub(crate) fn termios_restore(saved: &libc::termios) {
    unsafe {
        libc::ioctl(0, 0x5402 as _, saved as *const _ as *mut libc::c_void);
    }
}

pub(crate) fn skip_ws(s: &[u8]) -> &[u8] {
    let i = s.iter().position(|&c| c != b' ' && c != b'\t' && c != 0).unwrap_or(s.len());
    &s[i..]
}

pub(crate) fn copy_cstr(src: &[u8], dst: &mut [u8]) {
    let n = src.len().min(dst.len() - 1);
    dst[..n].copy_from_slice(&src[..n]);
    dst[n] = 0;
}

pub(crate) fn cstr(buf: &[u8]) -> &[u8] {
    let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    &buf[..n]
}

/// 把 cwd 中的 $HOME 前缀缩写为 `~`（zsh 风格），结果写入 out，返回长度。
/// 非 home 路径或取不到 HOME 时原样写入。
pub(crate) fn shorten_home(cwd: &[u8], out: &mut [u8]) -> usize {
    let mut home = [0u8; CWD_MAX];
    let rc = unsafe {
        libsystem::api::getenv_raw(
            b"HOME\0".as_ptr() as *const libc::c_char,
            home.as_mut_ptr() as *mut libc::c_char,
            home.len(),
        )
    };
    if rc > 0 {
        let h = cstr(&home);
        if !h.is_empty() && cwd.starts_with(h) {
            let rest = &cwd[h.len()..];
            let n = 1 + rest.len();
            out[0] = b'~';
            out[1..n].copy_from_slice(rest);
            return n;
        }
    }
    let n = cwd.len().min(out.len());
    out[..n].copy_from_slice(&cwd[..n]);
    n
}

pub(crate) fn u32_to_dec(mut v: u32, buf: &mut [u8]) -> usize {
    if v == 0 { buf[0] = b'0'; return 1; }
    let mut tmp = [0u8; 10];
    let mut i = 0usize;
    while v > 0 { tmp[i] = b'0' + (v % 10) as u8; v /= 10; i += 1; }
    for j in 0..i { buf[j] = tmp[i - 1 - j]; }
    i
}

pub(crate) fn dec_to_u32(s: &[u8]) -> Option<u32> {
    if s.is_empty() { return None; }
    let mut v: u32 = 0;
    for &c in s {
        if !c.is_ascii_digit() { return None; }
        v = v.checked_mul(10)?.checked_add((c - b'0') as u32)?;
    }
    Some(v)
}

/// 有符号十进制(vars 的 $? 展开)。
pub(crate) fn i32_to_dec(v: i32, buf: &mut [u8]) -> usize {
    if v < 0 {
        buf[0] = b'-';
        let n = u32_to_dec(-(v as i64) as u32, &mut buf[1..]);
        n + 1
    } else {
        u32_to_dec(v as u32, buf)
    }
}
