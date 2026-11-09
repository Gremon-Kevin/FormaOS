// sh Tab 补全。匹配集用 Vec(无上限——旧 [ [u8;280];32 ] 固定数组在
// /Apps/coreutils 全量扫描时静默截断,是"补全覆盖不全"的根因)。
// 多匹配列举按 COMPLETION_SHOW_MAX 节流。额外支持:
//   $<Tab>   变量名补全
//   cd <Tab> 仅列目录
use crate::editor::LineEditor;
use crate::utils;
use crate::config::PATH_MAX;
use crate::io;
use libc;

pub(crate) fn tab_complete(ed: &mut LineEditor, prompt: &[u8]) {
    // Tab 补全会直接改行内容；先压一个 undo 快照，否则 Ctrl+_ 会退回到
    // 输入前缀之前（丢得比用户预期多）。
    ed.snapshot();
    let tok_start = {
        let front = &ed.buf[..ed.cursor];
        front.iter().rposition(|&c| c == b' ' || c == b'\t').map(|i| i + 1).unwrap_or(0)
    };
    let tok = ed.buf[tok_start..ed.cursor].to_vec();

    // $<Tab>:变量名补全
    if tok.first() == Some(&b'$') {
        complete_var(ed, prompt, &tok[1..]);
        return;
    }

    // 命令位(行首无空格)与参数位
    let is_cmd = tok_start == 0;
    // cd/rmdir 的参数只列目录
    let dirs_only = is_dirs_only_context(ed, tok_start);

    let has_slash = tok.iter().any(|&c| c == b'/');
    let insensitive = completion_case_insensitive();
    let file_prefix: Vec<u8> = if let Some(slash) = tok.iter().rposition(|&c| c == b'/') {
        tok[slash + 1..].to_vec()
    } else {
        tok.clone()
    };

    let mut names: Vec<Vec<u8>> = Vec::new();
    if is_cmd && !has_slash {
        // 命令:扫 PATH 全部目录(含 /Apps/*;此前额外递归扫 /Apps 树,
        // 但 getdents 对部分目录只返回首条导致结果残缺,且镜像里存在
        // 自嵌套的 coreutils 目录会让递归空转——PATH 已覆盖全部可执行
        // 目录,直接扫平即可)。
        let mut path_buf = [0u8; PATH_MAX];
        let plen = unsafe {
            libsystem::api::getenv_raw(b"PATH\0".as_ptr() as *const libc::c_char, path_buf.as_mut_ptr() as *mut libc::c_char, path_buf.len())
        };
        if plen > 0 {
            let path = &path_buf[..(plen as usize).min(PATH_MAX)];
            let mut start = 0usize;
            for i in 0..=path.len() {
                if i != path.len() && path[i] != b':' {
                    continue;
                }
                let dir = &path[start..i];
                if !dir.is_empty() {
                    collect_dir_matches(dir, &file_prefix, insensitive, &mut names, dirs_only);
                }
                start = i + 1;
            }
        }
    } else {
        let mut dir_buf = [0u8; PATH_MAX];
        if let Some(slash) = tok.iter().rposition(|&c| c == b'/') {
            utils::copy_cstr(&tok[..slash + 1], &mut dir_buf);
        } else {
            if unsafe { libc::getcwd(dir_buf.as_mut_ptr() as *mut libc::c_char, dir_buf.len()) }.is_null() {
                return;
            }
        }
        collect_dir_matches(&dir_buf, &file_prefix, insensitive, &mut names, dirs_only);
    }
    if names.is_empty() {
        return;
    }
    // 去重(多目录同名命令)
    names.sort();
    names.dedup();

    if names.len() == 1 {
        // 单匹配:插入补全内容并补一个空格，回显合并成一次 write。
        let full = &names[0];
        let mut echo = Vec::new();
        if full.len() > file_prefix.len() {
            for &c in &full[file_prefix.len()..] {
                if !ed.insert(c) { break; }
                echo.push(c);
            }
        }
        if ed.insert(b' ') { echo.push(b' '); }
        io::puts(&echo);
        return;
    }
    // 多匹配:bash 风格,以空格分隔的多列紧凑列表直接打印,不进入模态菜单,
    // 然后重绘当前已输入行,用户可继续编辑。
    io::puts(b"\r\n");
    print_columns_menu(&names);
    ed.redraw_line(prompt);
}

/// cd/rmdir 的参数位只补目录。
fn is_dirs_only_context(ed: &LineEditor, tok_start: usize) -> bool {
    let front = &ed.buf[..tok_start];
    let first_end = front.iter().position(|&c| c == b' ' || c == b'\t').unwrap_or(front.len());
    let first = &front[..first_end];
    first == b"cd" || first == b"rmdir"
}

/// 多列补全列表（zsh 风格）：匹配项用空格横向排列成紧凑网格，
/// 每项不独占一行；列宽统一为最长名 + 2，行满自动换行。
/// 取终端列数(TIOCGWINSZ=0x5413),失败回退 80。
fn term_cols() -> usize {
    #[repr(C)]
    struct WinSize {
        row: u16,
        col: u16,
        xpixel: u16,
        ypixel: u16,
    }
    let mut ws = WinSize { row: 0, col: 0, xpixel: 0, ypixel: 0 };
    let r = unsafe { libc::ioctl(1, 0x5413 as _, &mut ws as *mut _ as *mut libc::c_void) };
    if r == 0 && ws.col > 0 {
        ws.col as usize
    } else {
        80
    }
}

fn print_columns_menu(names: &[Vec<u8>]) {
    if names.is_empty() {
        return;
    }
    let cols = term_cols();
    let maxw = names.iter().map(|n| n.len()).max().unwrap_or(0).min(cols.saturating_sub(4).max(20));
    let colw = maxw + 2;
    let per_row = (cols / colw).max(1);
    // 一次 write 输出整张菜单：以前每个空格一次 io::puts，几十项时是
    // 上千次系统调用。
    let mut out = Vec::with_capacity(names.len() * (colw + 2));
    for (i, name) in names.iter().enumerate() {
        out.extend_from_slice(name);
        if (i + 1) % per_row != 0 {
            let pad = colw.saturating_sub(name.len());
            out.extend(core::iter::repeat(b' ').take(pad));
        } else {
            out.extend_from_slice(b"\r\n");
        }
    }
    if names.len() % per_row != 0 {
        out.extend_from_slice(b"\r\n");
    }
    io::puts(&out);
}

/// $<Tab>:从全环境块里收集以 prefix 开头的变量名。
fn complete_var(ed: &mut LineEditor, prompt: &[u8], prefix: &[u8]) {
    let mut block = [0u8; 256];
    let n = unsafe {
        libsystem::api::getenv_raw(b"\0".as_ptr() as *const libc::c_char, block.as_mut_ptr() as *mut libc::c_char, block.len())
    };
    if n <= 0 {
        return;
    }
    let data = &block[..n as usize];
    let mut names: Vec<Vec<u8>> = Vec::new();
    let mut start = 0usize;
    for i in 0..data.len() {
        if data[i] != 0 {
            continue;
        }
        let entry = &data[start..i];
        start = i + 1;
        if let Some(eq) = entry.iter().position(|&b| b == b'=') {
            let name = &entry[..eq];
            if starts_with(name, prefix, true) && !name.is_empty() {
                names.push(name.to_vec());
            }
        }
    }
    if names.is_empty() {
        return;
    }
    if names.len() == 1 {
        let mut echo = Vec::new();
        for &c in &names[0][prefix.len()..] {
            if !ed.insert(c) { break; }
            echo.push(c);
        }
        io::puts(&echo);
        return;
    }
    let mut menu = Vec::new();
    menu.push(b'\n');
    for name in &names {
        menu.extend_from_slice(b"  $");
        menu.extend_from_slice(name);
        menu.push(b'\n');
    }
    io::puts(&menu);
    // 公共前缀
    let mut lcp = names[0].len();
    for name in names.iter().skip(1) {
        let mut k = prefix.len();
        while k < lcp && k < name.len() && names[0][k] == name[k] {
            k += 1;
        }
        lcp = k;
    }
    if lcp > prefix.len() {
        let mut echo = Vec::new();
        for &c in &names[0][prefix.len()..lcp] {
            if !ed.insert(c) { break; }
            echo.push(c);
        }
        io::puts(&echo);
    }
    ed.redraw_line(prompt);
}

fn collect_dir_matches(dir: &[u8], prefix: &[u8], insensitive: bool, names: &mut Vec<Vec<u8>>, dirs_only: bool) {
    let mut dir_buf = [0u8; PATH_MAX];
    utils::copy_cstr(dir, &mut dir_buf);
    let fd = unsafe { libc::open(dir_buf.as_ptr() as *const libc::c_char, libc::O_RDONLY) };
    if fd < 0 {
        return;
    }
    let mut buf = [0u8; 8192];
    loop {
        let nr = unsafe { libc::getdents64(fd, buf.as_mut_ptr() as *mut libc::dirent64, buf.len()) };
        if nr <= 0 {
            break;
        }
        let data = &buf[..(nr as usize).min(buf.len())];
        let mut off = 0usize;
        while off + 19 <= data.len() {
            let reclen = u16::from_le_bytes([data[off + 16], data[off + 17]]) as usize;
            if reclen < 20 || off + reclen > data.len() {
                break;
            }
            let dtype = data[off + 18];
            let name_start = off + 19;
            let name_end = data[name_start..off + reclen]
                .iter()
                .position(|&c| c == 0)
                .map(|n| name_start + n)
                .unwrap_or(off + reclen);
            let name = &data[name_start..name_end];
            if !name.is_empty() && name != b"." && name != b".." {
                if dirs_only {
                    // 只补目录:目录项 dtype 可靠(4=DIR);DT_UNKNOWN 才探测
                    let is_dir = dtype == 4 || (dtype == 0 && probe_is_dir(dir, name));
                    if !is_dir {
                        off += reclen;
                        continue;
                    }
                }
                add_match(name, prefix, insensitive, names);
            }
            off += reclen;
        }
        // 内核 sys_getdents 每次最多吐 ~1024 字节(内核栈缓冲上限),
        // 返回值几乎总是小于用户缓冲 → 短读不代表目录读完,只有 0 才是。
    }
    unsafe { libc::close(fd) };
}

/// 探测文件是否为目录（用于 dtype==0 的 DT_UNKNOWN 场景）
fn probe_is_dir(parent: &[u8], name: &[u8]) -> bool {
    let mut full = parent.to_vec();
    if full.last() != Some(&b'/') {
        full.push(b'/');
    }
    full.extend_from_slice(name);
    full.push(0);
    let fd = unsafe { libc::open(full.as_ptr() as *const libc::c_char, libc::O_RDONLY) };
    if fd < 0 {
        return false;
    }
    let mut probe = [0u8; 4096];
    let r = unsafe { libc::getdents64(fd, probe.as_mut_ptr() as *mut libc::dirent64, probe.len()) };
    unsafe { libc::close(fd) };
    r > 0
}

fn add_match(name: &[u8], prefix: &[u8], insensitive: bool, names: &mut Vec<Vec<u8>>) {
    if name.is_empty() || !starts_with(name, prefix, insensitive) {
        return;
    }
    names.push(name.to_vec());
}

fn starts_with(s: &[u8], prefix: &[u8], insensitive: bool) -> bool {
    s.len() >= prefix.len()
        && s[..prefix.len()]
            .iter()
            .zip(prefix.iter())
            .all(|(&a, &b)| if insensitive { ascii_lower(a) == ascii_lower(b) } else { a == b })
}

fn ascii_lower(c: u8) -> u8 {
    if c.is_ascii_uppercase() {
        c + (b'a' - b'A')
    } else {
        c
    }
}

/// 配置在会话内不变，缓存结果（每次 Tab 都 open/read 文件太浪费）。
static CASE_INSENSITIVE: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);

fn completion_case_insensitive() -> bool {
    use core::sync::atomic::Ordering;
    match CASE_INSENSITIVE.load(Ordering::Relaxed) {
        1 => true,
        2 => false,
        _ => {
            let path = b"/Config/system/filesystem.conf\0";
            let fd = unsafe { libc::open(path.as_ptr() as *const libc::c_char, libc::O_RDONLY) };
            if fd < 0 {
                return true;
            }
            let mut buf = [0u8; 128];
            let n = unsafe { libc::read(fd, buf.as_mut_ptr() as *mut libc::c_void, buf.len()) };
            unsafe { libc::close(fd) };
            let insensitive = if n <= 0 {
                true
            } else {
                !buf[..n as usize]
                    .windows(b"case_sensitive=true".len())
                    .any(|w| w == b"case_sensitive=true")
            };
            CASE_INSENSITIVE.store(if insensitive { 1 } else { 2 }, Ordering::Relaxed);
            insensitive
        }
    }
}
