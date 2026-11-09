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

/// 色块风格:两段实底色块直角相邻(无特殊字形依赖,仅 ASCII + ANSI)。
/// 段1 身份(深蓝底白字),段2 cwd(深灰底白字),色块结束后接
/// POSIX 惯例特权符号(普通用户 $,root #)。
fn build_prompt_powerline(buf: &mut [u8]) -> usize {
    let mut n = 0usize;
    // 段1:256 色 25(Powerline 蓝),白字(97),单空格内边距。
    // 色板 BGR 映射已在 bootloader 修正,索引色可精确还原。
    put_bytes(buf, &mut n, b"\x1b[48;5;25;97m ");
    put_user(buf, &mut n, unsafe { libc::geteuid() as i32 });
    put_bytes(buf, &mut n, b"@");
    put_hostname(buf, &mut n);
    put_bytes(buf, &mut n, b" ");
    // 色块硬切换:不依赖任何特殊字形(无 Nerd Font 时三角会变豆腐块),
    // 直接切到段2深灰(256色238),两色块直角相邻。
    put_bytes(buf, &mut n, b"\x1b[48;5;238;97m ");
    // 段2:白字 cwd,只留前导内边距,避免背景过宽。
    let mut cwd = [0u8; CWD_MAX];
    unsafe { libc::getcwd(cwd.as_mut_ptr() as *mut libc::c_char, cwd.len()) };
    let mut disp = [0u8; CWD_MAX];
    let dlen = shorten_home(cstr(&cwd), &mut disp);
    put_bytes(buf, &mut n, &disp[..dlen]);
    // 色块结束:背景回默认(49)并重置全部属性,无分隔字符。
    put_bytes(buf, &mut n, b"\x1b[49m\x1b[0m ");
    // 特权符号:POSIX 惯例(普通用户 $,root #),不套任何颜色。
    if unsafe { libc::geteuid() } == 0 {
        put_bytes(buf, &mut n, b"# ");
    } else {
        put_bytes(buf, &mut n, b"$ ");
    }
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

/// 交互 shell 的原始 termios（启动时保存，退出/重启前恢复）。
///
/// pty 的 termios 是内核槽位级状态，slave 关闭不会重置；sh 退出后 login
/// 会复用同一个 pty。如果不恢复，下一次登录会继承 raw 模式：用户名输入
/// 不回显、退格变成用户名字符、^C 也失效。
static mut SAVED_TIO: Option<libc::termios> = None;

/// 保存当前 termios 并切到 raw（ICANON/ECHO/ISIG 关闭）。
pub(crate) fn enter_raw_mode() {
    let mut tio: libc::termios = unsafe { core::mem::zeroed() };
    if unsafe { libc::ioctl(0, 0x5401 as _, &mut tio as *mut _ as *mut libc::c_void) } < 0 {
        return;
    }
    unsafe { SAVED_TIO = Some(tio) };
    tio.c_lflag &= !(libc::ICANON | libc::ECHO | libc::ISIG);
    unsafe { libc::ioctl(0, 0x5402 as _, &tio as *const _ as *mut libc::c_void) };
}

/// 恢复进入 raw 前的 termios，并关闭 bracketed paste。
/// 所有退出路径（exit 内建 / set -e / EOF / 正常结束）都必须调用。
pub(crate) fn restore_terminal() {
    unsafe {
        if let Some(t) = SAVED_TIO.take() {
            io::puts(b"\x1b[?2004l");
            libc::ioctl(0, 0x5402 as _, &t as *const _ as *mut libc::c_void);
        }
    }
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
