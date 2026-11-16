// sh Tab 补全。匹配集用 Vec(无上限——旧 [ [u8;280];32 ] 固定数组在
// /Apps/coreutils 全量扫描时静默截断,是"补全覆盖不全"的根因)。
// 多匹配列举按 COMPLETION_SHOW_MAX 节流。额外支持:
//   $<Tab>   变量名补全
//   cd <Tab> 仅列目录
use crate::editor::LineEditor;
use crate::utils;
use crate::{config::COMPLETION_MENU_MAX_ITEMS, config::COMPLETION_MENU_ROWS, config::PATH_MAX};
use crate::io;
use libc;

#[derive(Clone)]
struct Cand {
    name: Vec<u8>,
    kind: u8,
}

const KIND_FILE: u8 = 0;
const KIND_DIR: u8 = 1;
const KIND_EXEC: u8 = 2;

pub(crate) fn tab_complete(ed: &mut LineEditor, prompt: &[u8]) {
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

    let mut names: Vec<Cand> = Vec::new();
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
                    // PATH 里的非目录项按可执行处理:省掉每项一次 access,
                    // 空前缀列全部命令时 TCG 下也不会卡。
                    collect_dir_matches(dir, &file_prefix, insensitive, &mut names, dirs_only, true);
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
        collect_dir_matches(&dir_buf, &file_prefix, insensitive, &mut names, dirs_only, false);
    }
    if names.is_empty() {
        return;
    }
    // 去重(多目录同名命令)
    names.sort_by(|a, b| a.name.cmp(&b.name));
    names.dedup_by(|a, b| a.name == b.name);

    if names.len() == 1 {
        let full = &names[0].name;
        if full.len() > file_prefix.len() {
            for &c in &full[file_prefix.len()..] {
                ed.insert(c);
                io::puts(&[c]);
            }
        }
        if names[0].kind == KIND_DIR {
            ed.insert(b'/');
            io::puts(b"/");
        } else {
            ed.insert(b' ');
            io::puts(b" ");
        }
        return;
    }

    // 多匹配:第一次 Tab 只补公共前缀;已经到公共前缀才列菜单(zsh 风格)。
    let mut lcp = names[0].name.len();
    for c in names.iter().skip(1) {
        let mut n = file_prefix.len();
        while n < lcp && n < c.name.len() && names[0].name[n] == c.name[n] {
            n += 1;
        }
        lcp = n;
    }
    if lcp > file_prefix.len() {
        for &c in &names[0].name[file_prefix.len()..lcp] {
            ed.insert(c);
            io::puts(&[c]);
        }
        ed.redraw_line(prompt);
        return;
    }

    // 已到公共前缀:交给统一菜单(分列 + 超页 y/n)。
    show_menu(ed, prompt, &names);
}

/// 列出候选菜单:按终端宽度分列(单空格间隔),候选超过一页
/// (COMPLETION_MENU_ROWS 行)时先显示首页,再询问 y/n 是否全部显示。
fn show_menu(ed: &mut LineEditor, prompt: &[u8], names: &[Cand]) {
    if names.is_empty() {
        return;
    }
    let cols = term_cols();
    let per_page = page_capacity(names, cols);
    let total = names.len();

    io::puts(b"\r\n");
    let first = total.min(per_page);
    print_menu(&names[..first], cols);
    if total > first {
        io::puts(b"\r\n  ... and ");
        let mut nb = [0u8; 12];
        let n = utils::u32_to_dec((total - first) as u32, &mut nb);
        io::puts(&nb[..n]);
        io::puts(b" more -- show all? (y/n) ");
        // 原始模式下单字节读取即可;回显所按的键。
        let mut ch = [0u8; 1];
        let n = unsafe { libc::read(0, ch.as_mut_ptr() as *mut libc::c_void, 1) };
        if n == 1 {
            io::puts(&ch);
            io::puts(b"\r\n");
            if ch[0] == b'y' || ch[0] == b'Y' {
                print_menu(&names[first..], cols);
            }
        }
    }
    io::puts(b"\r\n");
    ed.redraw_line(prompt);
}

/// cd/rmdir 的参数位只补目录。
fn is_dirs_only_context(ed: &LineEditor, tok_start: usize) -> bool {
    let front = &ed.buf[..tok_start];
    let first_end = front.iter().position(|&c| c == b' ' || c == b'\t').unwrap_or(front.len());
    let first = &front[..first_end];
    first == b"cd" || first == b"rmdir"
}

/// 单个候选项的显示宽度(目录额外算 `/`)。
fn item_w(c: &Cand) -> usize {
    utils::display_width(&c.name) + if c.kind == KIND_DIR { 1 } else { 0 }
}

/// 终端列数;优先 pty winsize(TIOCGWINSZ),取不到时按 80 列。
fn term_cols() -> usize {
    let cols = unsafe { libsystem::api::tty_cols() };
    if cols >= 20 {
        cols as usize
    } else {
        80
    }
}

/// 一页能放多少项:从第一项开始按"项 + 单空格"贪心填行,行满换行,
/// 最多 COMPLETION_MENU_ROWS 行且不超过 COMPLETION_MENU_MAX_ITEMS 项。
fn page_capacity(names: &[Cand], cols: usize) -> usize {
    let mut rows = 1usize;
    let mut used = 0usize;
    let mut n = 0usize;
    for item in names {
        if n >= COMPLETION_MENU_MAX_ITEMS {
            break;
        }
        let w = item_w(item);
        if used == 0 {
            used = w;
        } else if used + 1 + w <= cols {
            used += 1 + w;
        } else {
            rows += 1;
            if rows > COMPLETION_MENU_ROWS {
                break;
            }
            used = w;
        }
        n += 1;
    }
    n.max(1)
}

/// 打印一页候选:每项之间**只用空格**分隔,行放不下下一项时才换行。
/// 目录柔蓝并加 `/`,可执行柔青,普通项默认色。
fn print_menu(names: &[Cand], cols: usize) {
    if names.is_empty() {
        return;
    }
    let mut used = 0usize;
    for item in names {
        let w = item_w(item);
        if used > 0 && used + 1 + w > cols {
            io::puts(b"\r\n");
            used = 0;
        }
        if used > 0 {
            io::puts(b" ");
            used += 1;
        }
        let color = match item.kind {
            KIND_DIR => crate::theme::COMP_DIR,
            KIND_EXEC => crate::theme::COMP_EXEC,
            _ => crate::theme::RESET,
        };
        io::puts(color);
        io::puts(&item.name);
        if item.kind == KIND_DIR {
            io::puts(b"/");
        }
        io::puts(crate::theme::RESET);
        used += w;
    }
    io::puts(b"\r\n");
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
        for &c in &names[0][prefix.len()..] {
            ed.insert(c);
            io::puts(&[c]);
        }
        return;
    }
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
        for &c in &names[0][prefix.len()..lcp] {
            ed.insert(c);
            io::puts(&[c]);
        }
    }
    // 多匹配:统一菜单(前缀 `$` 显示,分列 + 超页 y/n)。
    let mut cands: Vec<Cand> = Vec::new();
    for name in &names {
        let mut v = Vec::with_capacity(name.len() + 1);
        v.push(b'$');
        v.extend_from_slice(name);
        cands.push(Cand { name: v, kind: KIND_FILE });
    }
    show_menu(ed, prompt, &cands);
}

fn collect_dir_matches(
    dir: &[u8],
    prefix: &[u8],
    insensitive: bool,
    names: &mut Vec<Cand>,
    dirs_only: bool,
    trust_exec: bool,
) {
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
                // 先按前缀过滤,再 stat/access:否则 /Apps 大目录会对每个
                // 不相关条目做一次路径探测,TCG 下补全可能几秒都出不来。
                if !starts_with(name, prefix, insensitive) {
                    off += reclen;
                    continue;
                }
                let is_dir = dtype == 4 || (dtype == 0 && probe_is_dir(dir, name));
                if dirs_only && !is_dir {
                    off += reclen;
                    continue;
                }
                let kind = if is_dir {
                    KIND_DIR
                } else if trust_exec || is_executable(dir, name) {
                    KIND_EXEC
                } else {
                    KIND_FILE
                };
                names.push(Cand { name: name.to_vec(), kind });
            }
            off += reclen;
        }
        // 内核 sys_getdents 每次最多吐 ~1024 字节(内核栈缓冲上限),
        // 返回值几乎总是小于用户缓冲 → 短读不代表目录读完,只有 0 才是。
        if nr <= 0 {
            break;
        }
    }
    unsafe { libc::close(fd) };
}

/// 完整路径是否可执行(用于补全菜单着色)。
fn is_executable(parent: &[u8], name: &[u8]) -> bool {
    let mut full = parent.to_vec();
    if full.last() != Some(&b'/') {
        full.push(b'/');
    }
    full.extend_from_slice(name);
    full.push(0);
    unsafe { libc::access(full.as_ptr() as *const libc::c_char, libc::X_OK) == 0 }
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

fn completion_case_insensitive() -> bool {
    let path = b"/Config/system/filesystem.conf\0";
    let fd = unsafe { libc::open(path.as_ptr() as *const libc::c_char, libc::O_RDONLY) };
    if fd < 0 {
        return true;
    }
    let mut buf = [0u8; 128];
    let n = unsafe { libc::read(fd, buf.as_mut_ptr() as *mut libc::c_void, buf.len()) };
    unsafe { libc::close(fd) };
    if n <= 0 {
        return true;
    }
    !buf[..n as usize]
        .windows(b"case_sensitive=true".len())
        .any(|w| w == b"case_sensitive=true")
}
