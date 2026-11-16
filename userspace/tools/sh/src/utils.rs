use crate::config::CWD_MAX;
use libc;

/// 当前登录用户名（euid → name，写入 out），返回字节数。供 shell 横幅展示。
pub(crate) fn current_user_name(out: &mut [u8]) -> usize {
    let mut n = 0usize;
    put_user(out, &mut n, unsafe { libc::geteuid() as i32 });
    n
}

pub(crate) fn build_prompt(buf: &mut [u8]) -> usize {
    let mut ps1 = [0u8; 256];
    let rc = unsafe {
        libsystem::api::getenv_raw(
            b"PS1\0".as_ptr() as *const libc::c_char,
            ps1.as_mut_ptr() as *mut libc::c_char,
            ps1.len(),
        )
    };
    if rc > 0 {
        let p = cstr(&ps1);
        if !p.is_empty() {
            return build_ps1(p, buf);
        }
    }
    match prompt_theme() {
        Theme::Plain => build_prompt_plain(buf),
        Theme::Color => build_prompt_color(buf),
    }
}

/// PS1 展开:`\u` 用户、`\h` 主机、`\w` cwd、`\$` #/$、`\e` ESC、
/// `\[`/`\]` 非打印标记忽略、`\n` 按空格处理(编辑器只支持单行)。
fn build_ps1(fmt: &[u8], buf: &mut [u8]) -> usize {
    let mut n = 0usize;
    let euid = unsafe { libc::geteuid() };
    let root = euid == 0;
    let mut i = 0usize;
    while i < fmt.len() {
        if fmt[i] == b'\\' && i + 1 < fmt.len() {
            let c = fmt[i + 1];
            i += 2;
            match c {
                b'u' => put_user(buf, &mut n, euid as i32),
                b'h' => put_hostname(buf, &mut n),
                b'w' => {
                    let mut cwd = [0u8; CWD_MAX];
                    unsafe { libc::getcwd(cwd.as_mut_ptr() as *mut libc::c_char, cwd.len()) };
                    let mut disp = [0u8; CWD_MAX];
                    let dlen = shorten_home(cstr(&cwd), &mut disp);
                    put_bytes(buf, &mut n, &disp[..dlen]);
                }
                b'$' => put_bytes(buf, &mut n, if root { b"#" } else { b"$" }),
                b'e' => put_bytes(buf, &mut n, b"\x1b"),
                b'n' => put_bytes(buf, &mut n, b" "),
                b'\\' => put_bytes(buf, &mut n, b"\\"),
                b'[' | b']' => {}
                other => put_bytes(buf, &mut n, &[other]),
            }
        } else {
            put_bytes(buf, &mut n, &[fmt[i]]);
            i += 1;
        }
    }
    if n == 0 || buf[n - 1] != b' ' {
        put_bytes(buf, &mut n, b" ");
    }
    n
}

/// 无颜色提示符(POSIX 惯例:user@host:cwd$)。
fn build_prompt_plain(buf: &mut [u8]) -> usize {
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
pub(crate) enum Theme { Plain, Color }

/// 读 FORMA_PROMPT_THEME:plain(无颜色)| color(默认)。
fn prompt_theme() -> Theme {
    let mut block = [0u8; 32];
    let rc = unsafe {
        libsystem::api::getenv_raw(
            b"FORMA_PROMPT_THEME\0".as_ptr() as *const libc::c_char,
            block.as_mut_ptr() as *mut libc::c_char,
            block.len(),
        )
    };
    if rc > 0 && cstr(&block) == b"plain" {
        Theme::Plain
    } else {
        Theme::Color
    }
}

/// 无三角 Powerline:user@host(柔和蓝底) + cwd(炭灰底)两段背景,
/// 命令提示符 #/$ 只着色、不加背景;段间只留一个空格。
fn build_prompt_color(buf: &mut [u8]) -> usize {
    use crate::theme;
    let mut n = 0usize;
    let euid = unsafe { libc::geteuid() };
    let root = euid == 0;
    // 上一条命令失败:在提示符前加柔和的 !N(非红/绿)。
    let st = crate::vars::last_status();
    if st != 0 {
        put_bytes(buf, &mut n, theme::PROMPT_STATUS);
        put_bytes(buf, &mut n, b"!");
        let mut nb = [0u8; 12];
        let nl = i32_to_dec(st, &mut nb);
        put_bytes(buf, &mut n, &nb[..nl]);
        put_bytes(buf, &mut n, theme::RESET);
        put_bytes(buf, &mut n, b" ");
    }
    // 段1:user@host(柔和蓝底,无前导空格)
    // 注意:user 与 @host 之间不能插 SGR——登录/测试框架用连续字节
    // `root@formaos` 判定登录成功。
    put_bytes(buf, &mut n, theme::PROMPT_USER);
    put_user(buf, &mut n, euid as i32);
    put_bytes(buf, &mut n, b"@");
    put_hostname(buf, &mut n);
    put_bytes(buf, &mut n, b" ");
    // 段2:cwd(炭灰底,HOME 缩写为 ~)
    put_bytes(buf, &mut n, theme::PROMPT_PATH);
    let mut cwd = [0u8; CWD_MAX];
    unsafe { libc::getcwd(cwd.as_mut_ptr() as *mut libc::c_char, cwd.len()) };
    let mut disp = [0u8; CWD_MAX];
    let dlen = shorten_home(cstr(&cwd), &mut disp);
    put_bytes(buf, &mut n, &disp[..dlen]);
    put_bytes(buf, &mut n, b" ");
    // 命令提示符:#/$ 仅前景色,无背景块
    put_bytes(buf, &mut n, theme::RESET);
    put_bytes(
        buf,
        &mut n,
        if root { theme::PROMPT_ROOT } else { theme::PROMPT_USER_SIGIL },
    );
    put_bytes(buf, &mut n, if root { b"#" } else { b"$" });
    put_bytes(buf, &mut n, theme::RESET);
    put_bytes(buf, &mut n, b" ");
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

/// UTF-8 首字节 → 字符字节数(非法/控制按 1)。
pub(crate) fn utf8_len(b: u8) -> usize {
    if b < 0x80 {
        1
    } else if b & 0xE0 == 0xC0 {
        2
    } else if b & 0xF0 == 0xE0 {
        3
    } else if b & 0xF8 == 0xF0 {
        4
    } else {
        1
    }
}

/// 光标前一个 UTF-8 字符的起点。
pub(crate) fn prev_char(buf: &[u8], i: usize) -> usize {
    if i == 0 {
        return 0;
    }
    let mut j = i - 1;
    while j > 0 && (buf[j] & 0xC0) == 0x80 {
        j -= 1;
    }
    j
}

/// 光标后一个 UTF-8 字符的终点(不超过 len)。
pub(crate) fn next_char(buf: &[u8], len: usize, i: usize) -> usize {
    if i >= len {
        return len;
    }
    (i + utf8_len(buf[i])).min(len)
}

fn decode_at(b: &[u8], i: usize) -> (u32, usize) {
    let n = utf8_len(b[i]);
    if i + n > b.len() {
        return (0xFFFD, 1);
    }
    match core::str::from_utf8(&b[i..i + n]) {
        Ok(s) => match s.chars().next() {
            Some(ch) => (ch as u32, n),
            None => (0xFFFD, 1),
        },
        Err(_) => (0xFFFD, 1),
    }
}

/// 单码点终端列宽:控制字符 0,东亚宽字符 2,其余 1。
pub(crate) fn cp_width(cp: u32) -> usize {
    if cp < 0x20 || (0x7F..=0x9F).contains(&cp) {
        return 0;
    }
    unsafe { libsystem::api::forma_is_wide(cp) as usize }
}

/// 字节串的终端显示宽度(UTF-8 解码 + 跳过 ANSI SGR/CSI/OSC)。
pub(crate) fn display_width(bytes: &[u8]) -> usize {
    let mut w = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b == 0x1B && i + 1 < bytes.len() {
            match bytes[i + 1] {
                b'[' => {
                    i += 2;
                    while i < bytes.len() {
                        let c = bytes[i];
                        i += 1;
                        if (0x40..=0x7E).contains(&c) {
                            break;
                        }
                    }
                    continue;
                }
                b']' => {
                    i += 2;
                    while i < bytes.len() {
                        let c = bytes[i];
                        i += 1;
                        if c == 0x07 {
                            break;
                        }
                        if c == 0x1B && i < bytes.len() && bytes[i] == b'\\' {
                            i += 1;
                            break;
                        }
                    }
                    continue;
                }
                _ => {}
            }
        }
        let (cp, n) = decode_at(bytes, i);
        w += cp_width(cp);
        i += n;
    }
    w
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
