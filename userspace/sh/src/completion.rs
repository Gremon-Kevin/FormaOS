use crate::{editor::LineEditor, utils};
use crate::config::PATH_MAX;
use crate::io;
use libc;

pub(crate) fn tab_complete(ed: &mut LineEditor, prompt: &[u8]) {
    let tok_start = { let front = &ed.buf[..ed.cursor]; front.iter().rposition(|&c| c == b' ' || c == b'\t').map(|i| i + 1).unwrap_or(0) };
    let tok = &ed.buf[tok_start..ed.cursor];
    let is_cmd = tok_start == 0;
    let has_slash = tok.iter().any(|&c| c == b'/');
    let insensitive = completion_case_insensitive();
    let file_prefix = if let Some(slash) = tok.iter().rposition(|&c| c == b'/') { &tok[slash + 1..] } else { tok };
    // Keep owned names because command completion now scans every PATH entry;
    // the directory buffer is reused for each getdents call.
    let mut names = [[0u8; PATH_MAX]; 32];
    let mut lens = [0usize; 32];
    let mut mc = 0usize;
    if is_cmd && !has_slash {
        // Commands installed by the image are grouped below /Apps; walk that
        // tree so completion does not depend on which subdirectory happens to
        // be first in PATH.
        collect_tree_matches(b"/Apps", file_prefix, insensitive, &mut names, &mut lens, &mut mc, 0);
        let mut path_buf = [0u8; PATH_MAX];
        let plen = unsafe { libsystem::forma_api::forma_getenv(b"PATH\0".as_ptr() as *const libc::c_char, path_buf.as_mut_ptr() as *mut libc::c_char, path_buf.len()) };
        if plen <= 0 { return; }
        let path = &path_buf[..(plen as usize).min(PATH_MAX)];
        let mut start = 0usize;
        for i in 0..=path.len() {
            if i != path.len() && path[i] != b':' { continue; }
            let dir = &path[start..i];
            // /Apps was already scanned recursively. Keep PATH entries outside
            // it (for example /System/bin) available as well.
            if !dir.is_empty() && !starts_with(dir, b"/Apps", false) { collect_dir_matches(dir, file_prefix, insensitive, &mut names, &mut lens, &mut mc); }
            start = i + 1;
        }
    } else {
        let mut dir_buf = [0u8; PATH_MAX];
        if let Some(slash) = tok.iter().rposition(|&c| c == b'/') {
            utils::copy_cstr(&tok[..slash + 1], &mut dir_buf);
        } else {
            // Arguments without an explicit slash are relative to the shell's cwd.
            if unsafe { libc::getcwd(dir_buf.as_mut_ptr() as *mut libc::c_char, dir_buf.len()) }.is_null() { return; }
        }
        collect_dir_matches(&dir_buf, file_prefix, insensitive, &mut names, &mut lens, &mut mc);
    }
    if mc == 0 { return; }
    if mc == 1 {
        // 单匹配：逐字打印补全内容（与正常输入一致），不要调 redraw
        // 否则 prompt 会追加在旧 prompt 之后造成重复。
        let add = &names[0][file_prefix.len()..lens[0]];
        for &c in add {
            ed.insert(c);
            io::puts(&[c]);
        }
        ed.insert(b' ');
        io::puts(b" ");
        return;
    }
    io::puts(b"\n"); for i in 0..mc { unsafe { libc::write(1, names[i][..lens[i]].as_ptr() as *const libc::c_void, lens[i]) }; io::puts(b"  "); } io::puts(b"\n");
    let mut lcp = lens[0];
    for i in 1..mc { let mut n = file_prefix.len(); while n < lcp && n < lens[i] && names[0][n] == names[i][n] { n += 1; } lcp = n; }
    if lcp > file_prefix.len() { let add = &names[0][file_prefix.len()..lcp]; for &c in add { ed.insert(c); io::puts(&[c]); } }
    // 多匹配列出后需要重绘当前行：用 \r 回到行首再打印
    io::puts(b"\r");
    io::puts(prompt);
    unsafe { libc::write(1, ed.buf[..ed.len].as_ptr() as *const libc::c_void, ed.len) };
    let right = ed.len - ed.cursor;
    if right > 0 { let mut mv = [0u8; 12]; let n = utils::fmt_esc_n(right, b'D', &mut mv); unsafe { libc::write(1, mv[..n].as_ptr() as *const libc::c_void, n) }; }
}

fn collect_dir_matches(dir: &[u8], prefix: &[u8], insensitive: bool, names: &mut [[u8; PATH_MAX]; 32], lens: &mut [usize; 32], mc: &mut usize) {
    let mut dir_buf = [0u8; PATH_MAX];
    utils::copy_cstr(dir, &mut dir_buf);
    let fd = unsafe { libc::open(dir_buf.as_ptr() as *const libc::c_char, libc::O_RDONLY) }; if fd < 0 { return; }
    let mut buf = [0u8; 8192];
    loop {
        let nr = unsafe { libc::getdents64(fd, buf.as_mut_ptr() as *mut libc::dirent64, buf.len()) };
        if nr <= 0 { break; }
        let data = &buf[..(nr as usize).min(buf.len())];
        let mut off = 0usize;
        while off + 19 <= data.len() {
            let reclen = u16::from_le_bytes([data[off + 16], data[off + 17]]) as usize;
            if reclen < 20 || off + reclen > data.len() { break; }
            let name_start = off + 19;
            let name_end = data[name_start..off + reclen].iter().position(|&c| c == 0).map(|n| name_start + n).unwrap_or(off + reclen);
            let name = &data[name_start..name_end];
            if !name.is_empty() && name != b"." && name != b".." { add_match(name, prefix, insensitive, names, lens, mc); }
            off += reclen;
        }
        // 缓冲区未填满则无更多条目
        if (nr as usize) < buf.len() { break; }
    }
    unsafe { libc::close(fd) };
}

fn collect_tree_matches(path: &[u8], prefix: &[u8], insensitive: bool, names: &mut [[u8; PATH_MAX]; 32], lens: &mut [usize; 32], mc: &mut usize, depth: usize) {
    if depth > 8 { return; }
    let mut path_buf = [0u8; PATH_MAX]; utils::copy_cstr(path, &mut path_buf);
    let fd = unsafe { libc::open(path_buf.as_ptr() as *const libc::c_char, libc::O_RDONLY) }; if fd < 0 { return; }
    let mut buf = [0u8; 8192];
    loop {
        let nr = unsafe { libc::getdents64(fd, buf.as_mut_ptr() as *mut libc::dirent64, buf.len()) };
        if nr <= 0 { break; }
        let data = &buf[..(nr as usize).min(buf.len())];
        let mut off = 0usize;
        while off + 19 <= data.len() {
            let reclen = u16::from_le_bytes([data[off + 16], data[off + 17]]) as usize;
            if reclen < 20 || off + reclen > data.len() { break; }
            let dtype = data[off + 18]; let name_start = off + 19;
            let name_end = data[name_start..off + reclen].iter().position(|&c| c == 0).map(|n| name_start + n).unwrap_or(off + reclen);
            let name = &data[name_start..name_end];
            if !name.is_empty() && name != b"." && name != b".." {
                // dtype==4 是目录；dtype==0 是 DT_UNKNOWN，需要探测
                let is_dir = dtype == 4 || (dtype == 0 && probe_is_dir(path, name));
                if !is_dir { add_match(name, prefix, insensitive, names, lens, mc); }
                if is_dir {
                    let mut child = [0u8; PATH_MAX]; utils::copy_cstr(path, &mut child);
                    let mut n = child.iter().position(|&c| c == 0).unwrap_or(child.len());
                    if n + 1 + name.len() < PATH_MAX { if n > 0 && child[n - 1] != b'/' { child[n] = b'/'; n += 1; } child[n..n + name.len()].copy_from_slice(name); child[n + name.len()] = 0; collect_tree_matches(&child, prefix, insensitive, names, lens, mc, depth + 1); }
                }
            }
            off += reclen;
        }
        // 缓冲区未填满则无更多条目
        if (nr as usize) < buf.len() { break; }
    }
    unsafe { libc::close(fd) };
}

/// 探测文件是否为目录（用于 dtype==0 的 DT_UNKNOWN 场景）
fn probe_is_dir(parent: &[u8], name: &[u8]) -> bool {
    let mut full = [0u8; PATH_MAX];
    utils::copy_cstr(parent, &mut full);
    let mut n = full.iter().position(|&c| c == 0).unwrap_or(full.len());
    if n + 1 + name.len() >= PATH_MAX { return false; }
    if n > 0 && full[n - 1] != b'/' { full[n] = b'/'; n += 1; }
    full[n..n + name.len()].copy_from_slice(name);
    full[n + name.len()] = 0;
    let fd = unsafe { libc::open(full.as_ptr() as *const libc::c_char, libc::O_RDONLY) };
    if fd < 0 { return false; }
    // 尝试 getdents64：如果成功返回 >0 则是目录
    let mut probe = [0u8; 4096];
    let r = unsafe { libc::getdents64(fd, probe.as_mut_ptr() as *mut libc::dirent64, probe.len()) };
    unsafe { libc::close(fd) };
    r > 0
}

fn add_match(name: &[u8], prefix: &[u8], insensitive: bool, names: &mut [[u8; PATH_MAX]; 32], lens: &mut [usize; 32], mc: &mut usize) {
    if name.is_empty() || !starts_with(name, prefix, insensitive) || *mc >= 32 { return; }
    let n = name.len().min(PATH_MAX);
    if (0..*mc).any(|i| lens[i] == n && names[i][..n] == name[..n]) { return; }
    names[*mc][..n].copy_from_slice(&name[..n]); lens[*mc] = n; *mc += 1;
}

fn starts_with(s: &[u8], prefix: &[u8], insensitive: bool) -> bool {
    s.len() >= prefix.len() && s[..prefix.len()].iter().zip(prefix.iter()).all(|(&a, &b)| {
        if insensitive { ascii_lower(a) == ascii_lower(b) } else { a == b }
    })
}

fn ascii_lower(c: u8) -> u8 { if c.is_ascii_uppercase() { c + (b'a' - b'A') } else { c } }

fn completion_case_insensitive() -> bool {
    let path = b"/Config/system/filesystem.conf\0";
    let fd = unsafe { libc::open(path.as_ptr() as *const libc::c_char, libc::O_RDONLY) };
    if fd < 0 { return true; }
    let mut buf = [0u8; 128];
    let n = unsafe { libc::read(fd, buf.as_mut_ptr() as *mut libc::c_void, buf.len()) };
    unsafe { libc::close(fd) };
    if n <= 0 { return true; }
    !buf[..n as usize].windows(b"case_sensitive=true".len())
        .any(|w| w == b"case_sensitive=true")
}
