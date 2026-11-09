// sh 命令解析与内建。语法面:
//   cmd [args] [< in] [> out] [>> out]   单命令 + 重定向
//   cmd1 | cmd2 | ...                    多级管道
//   a ; b                                顺序执行
//   a && b / a || b                      按退出码串联
//   cmd &                                后台作业
//   '单引号' / "双引号"                   引号参数(含空格)
//   ~ / ~/path                           家目录展开(HOME)
//   * ?                                  通配符(未加引号的参数位)
//   $?                                   上一命令退出码
use crate::{config::PATH_MAX, execute, history, jobs, utils, vars};
use crate::io;
use libc;

/// 逻辑连接词(段与段之间)。
#[derive(Clone, Copy, PartialEq)]
enum Conn {
    First,
    Always, // ;
    And,    // &&
    Or,     // ||
}

pub(crate) fn parse_and_run(line: &[u8]) {
    let code = run_line(line);
    vars::set_last_status(code);
}

/// 命令替换:fork 子进程执行 inner,捕获其 stdout,去尾换行。
pub(crate) fn capture_command(inner: &[u8]) -> Vec<u8> {
    let mut fds = [0i32; 2];
    if unsafe { libc::pipe(fds.as_mut_ptr()) } < 0 {
        return Vec::new();
    }
    let pid = unsafe { libc::fork() };
    if pid == 0 {
        unsafe {
            libc::close(fds[0]);
            libc::dup2(fds[1], 1);
            libc::close(fds[1]);
        }
        let code = run_line(inner);
        unsafe { libc::exit(code) };
    } else if pid > 0 {
        unsafe { libc::close(fds[1]) };
        let mut out = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            let n = unsafe { libc::read(fds[0], chunk.as_mut_ptr() as *mut libc::c_void, chunk.len()) };
            if n <= 0 {
                break;
            }
            out.extend_from_slice(&chunk[..n as usize]);
        }
        let mut st = 0i32;
        let _ = unsafe { libc::waitpid(pid, &mut st, 0) };
        unsafe { libc::close(fds[0]) };
        while matches!(out.last(), Some(b'\n') | Some(b'\r')) {
            out.pop();
        }
        out
    } else {
        Vec::new()
    }
}

/// 执行一行,返回退出码。exit/poweroff 内建直接终止进程。
pub(crate) fn run_line(raw: &[u8]) -> i32 {
    // 统一展开入口(引号感知/命令替换/算术/变量),避免交互与脚本路径不一致。
    let expanded = vars::expand_line(raw);
    let line = utils::skip_ws(&expanded);
    if line.is_empty() {
        return vars::last_status();
    }
    // exit [N]:可选退出码,默认 0
    if line.starts_with(b"exit")
        && (line.len() == 4 || line[4] == b' ' || line[4] == b'\t')
    {
        let rest = utils::skip_ws(&line[4..]);
        let code = if rest.is_empty() {
            0
        } else {
            utils::dec_to_u32(rest).unwrap_or(0) as i32
        };
        utils::restore_terminal();
        crate::heredoc::cleanup_all();
        history::hist_flush();
        unsafe { libc::exit(code) };
    }
    if line == b"poweroff".as_slice() {
        utils::restore_terminal();
        crate::heredoc::cleanup_all();
        history::hist_flush();
        unsafe { libsystem::api::poweroff() };
    }
    let mut status = vars::last_status();
    for (seg, conn) in split_logical(line) {
        let run = match conn {
            Conn::First | Conn::Always => true,
            Conn::And => status == 0,
            Conn::Or => status != 0,
        };
        if !run {
            continue;
        }
        status = run_segment(seg);
    }
    status
}

/// 按 `;` `&&` `||` 切分(引号外),返回 (段, 该段前面的连接词)。
fn split_logical(line: &[u8]) -> Vec<(&[u8], Conn)> {
    let mut out: Vec<(&[u8], Conn)> = Vec::new();
    let mut start = 0usize;
    let mut conn = Conn::First;
    let mut i = 0usize;
    let mut quote = 0u8;
    while i < line.len() {
        let c = line[i];
        if quote != 0 {
            if c == quote {
                quote = 0;
            }
            i += 1;
            continue;
        }
        match c {
            b'\'' | b'"' => quote = c,
            b';' => {
                out.push((&line[start..i], conn));
                conn = Conn::Always;
                start = i + 1;
            }
            b'&' if i + 1 < line.len() && line[i + 1] == b'&' => {
                out.push((&line[start..i], conn));
                conn = Conn::And;
                i += 1;
                start = i + 1;
            }
            b'|' if i + 1 < line.len() && line[i + 1] == b'|' => {
                out.push((&line[start..i], conn));
                conn = Conn::Or;
                i += 1;
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    out.push((&line[start..], conn));
    out
}

/// 执行一个逻辑段(可能含管道/后台标记)。返回退出码。
fn run_segment(line: &[u8]) -> i32 {
    // 行尾 `&`(引号外)= 后台
    let mut line = line;
    let mut background = false;
    let trimmed = utils::skip_ws(line);
    if trimmed.last() == Some(&b'&') {
        // 排除 `&&`(已被 split_logical 切开,这里只剩单个 &)
        background = true;
        line = utils::skip_ws(&trimmed[..trimmed.len() - 1]);
    }
    if line.is_empty() {
        return 0;
    }
    // 多级管道切分(引号外)
    let stages_raw = split_pipe(line);
    if stages_raw.len() > 1 {
        let stages: Vec<Cmd> = stages_raw.iter().map(|s| parse_cmd(s)).collect();
        if stages.iter().any(|c| c.argv.is_empty()) {
            io::eputs(b"pipe: empty command\n");
            return 2;
        }
        return execute::run_pipeline(&stages, background);
    }
    let cmd = parse_cmd(line);
    if cmd.argv.is_empty() {
        return 0;
    }
    run_single(cmd, background)
}

/// 引号外的管道符切分。
fn split_pipe(line: &[u8]) -> Vec<&[u8]> {
    let mut out: Vec<&[u8]> = Vec::new();
    let mut start = 0usize;
    let mut quote = 0u8;
    let mut i = 0usize;
    while i < line.len() {
        let c = line[i];
        if quote != 0 {
            if c == quote {
                quote = 0;
            }
        } else if c == b'\'' || c == b'"' {
            quote = c;
        } else if c == b'|' && (i + 1 >= line.len() || line[i + 1] != b'|') {
            out.push(&line[start..i]);
            start = i + 1;
        }
        i += 1;
    }
    out.push(&line[start..]);
    out
}

#[derive(Clone)]
pub(crate) struct Cmd {
    pub(crate) argv: Vec<Vec<u8>>,
    pub(crate) stdin: Option<Vec<u8>>,
    pub(crate) stdout: Option<Vec<u8>>,
    pub(crate) stderr: Option<Vec<u8>>,
    pub(crate) append: bool,
}

/// 引号感知分词 + 重定向 + `~` 展开 + 通配符展开。
fn parse_cmd(line: &[u8]) -> Cmd {
    let mut cmd = Cmd {
        argv: Vec::new(),
        stdin: None,
        stdout: None,
        stderr: None,
        append: false,
    };
    let mut i = 0usize;
    while i < line.len() {
        // 跳过空白
        while i < line.len() && (line[i] == b' ' || line[i] == b'\t') {
            i += 1;
        }
        if i >= line.len() {
            break;
        }
        // stderr 重定向 2>
        if line[i] == b'2' && i + 1 < line.len() && line[i + 1] == b'>' {
            let append = i + 2 < line.len() && line[i + 2] == b'>';
            i = if append { i + 3 } else { i + 2 };
            // 必须先跳空白:read_token 从空格开始会立即 break 返回空
            // token,导致目标路径被当普通参数、重定向静默失效。
            while i < line.len() && (line[i] == b' ' || line[i] == b'\t') {
                i += 1;
            }
            let (tok, ni) = read_token(line, i);
            if !tok.is_empty() {
                cmd.stderr = Some(tok);
            }
            i = ni;
            continue;
        }
        // 重定向(引号外)
        if line[i] == b'>' {
            let append = i + 1 < line.len() && line[i + 1] == b'>';
            i = if append { i + 2 } else { i + 1 };
            while i < line.len() && (line[i] == b' ' || line[i] == b'\t') {
                i += 1;
            }
            let (tok, ni) = read_token(line, i);
            if !tok.is_empty() {
                cmd.stdout = Some(tok);
                cmd.append = append;
            }
            i = ni;
            continue;
        }
        if line[i] == b'<' {
            i += 1;
            while i < line.len() && (line[i] == b' ' || line[i] == b'\t') {
                i += 1;
            }
            let (tok, ni) = read_token(line, i);
            if !tok.is_empty() {
                cmd.stdin = Some(tok);
            }
            i = ni;
            continue;
        }
        let (tok, ni) = read_token(line, i);
        if tok.is_empty() {
            i = ni;
            continue;
        }
        // 通配符展开(含 * 或 ? 且非引号产物时;read_token 已剥引号,
        // glob 对展开结果为空的 pattern 保留字面量)
        for t in glob_expand(&tok) {
            cmd.argv.push(t);
        }
        i = ni;
    }
    cmd
}

/// 从位置 i 读取一个 token:处理引号(引号内空白/操作符不分割)、
/// `~` 展开、反斜杠转义(仅引号外)。返回 (token, 新位置)。
fn read_token(line: &[u8], mut i: usize) -> (Vec<u8>, usize) {
    let mut out: Vec<u8> = Vec::new();
    let mut tilde_check = true;
    while i < line.len() {
        let c = line[i];
        if c == b' ' || c == b'\t' || c == b'<' || c == b'>' || c == b'|' {
            break;
        }
        if c == b'\'' || c == b'"' {
            tilde_check = false;
            let q = c;
            i += 1;
            while i < line.len() && line[i] != q {
                out.push(line[i]);
                i += 1;
            }
            i += 1; // 跳过闭引号
            continue;
        }
        if c == b'\\' && i + 1 < line.len() {
            tilde_check = false;
            out.push(line[i + 1]);
            i += 2;
            continue;
        }
        if out.is_empty() && tilde_check && c == b'~' {
            // ~ 或 ~/path:展开为 HOME
            let home = home_dir();
            out.extend_from_slice(&home);
            i += 1;
            if i < line.len() && line[i] == b'/' {
                // 保留后面的 /path 由主循环继续拼接
            }
            tilde_check = false;
            continue;
        }
        out.push(c);
        tilde_check = false;
        i += 1;
    }
    (out, i)
}

fn home_dir() -> Vec<u8> {
    let mut buf = [0u8; PATH_MAX];
    let n = unsafe {
        libsystem::api::getenv_raw(b"HOME\0".as_ptr() as *const libc::c_char, buf.as_mut_ptr() as *mut libc::c_char, buf.len())
    };
    if n > 0 {
        return buf[..n as usize].to_vec();
    }
    match unsafe { libc::geteuid() } {
        0 => b"/Home/root".to_vec(),
        1000 => b"/Home/user1".to_vec(),
        _ => Vec::new(),
    }
}

/// 通配符展开:仅含 * 或 ? 的 token 按 dirname/basename 匹配。
/// 无匹配返回原 token(字面量),保持 POSIX 惯例。
fn glob_expand(tok: &[u8]) -> Vec<Vec<u8>> {
    if !tok.iter().any(|&c| c == b'*' || c == b'?') {
        return vec![tok.to_vec()];
    }
    let (dir, pattern) = match tok.iter().rposition(|&c| c == b'/') {
        Some(s) => (&tok[..s + 1], &tok[s + 1..]),
        None => (&tok[..0], tok),
    };
    let mut dir_buf = [0u8; PATH_MAX];
    if dir.is_empty() {
        if unsafe { libc::getcwd(dir_buf.as_mut_ptr() as *mut libc::c_char, dir_buf.len()) }.is_null() {
            return vec![tok.to_vec()];
        }
    } else {
        utils::copy_cstr(dir, &mut dir_buf);
    }
    let mut matches: Vec<Vec<u8>> = Vec::new();
    collect_glob_matches(&dir_buf, pattern, &mut matches);
    if matches.is_empty() {
        return vec![tok.to_vec()];
    }
    // 排序保证确定性
    matches.sort_by(|a, b| a.cmp(b));
    if dir.is_empty() {
        return matches;
    }
    matches
        .into_iter()
        .map(|m| {
            let mut full = dir.to_vec();
            full.extend_from_slice(&m);
            full
        })
        .collect()
}

fn glob_match(name: &[u8], pat: &[u8]) -> bool {
    // 迭代式通配:* 匹配任意序列,? 匹配单字符。
    let (mut ni, mut pi) = (0usize, 0usize);
    let (mut star, mut mark) = (false, 0usize);
    while ni < name.len() {
        if pi < pat.len() && (pat[pi] == b'?' || pat[pi] == name[ni]) {
            ni += 1;
            pi += 1;
        } else if pi < pat.len() && pat[pi] == b'*' {
            star = true;
            mark = pi;
            pi += 1;
        } else if star {
            pi = mark + 1;
            ni += 1;
        } else {
            return false;
        }
    }
    while pi < pat.len() && pat[pi] == b'*' {
        pi += 1;
    }
    pi == pat.len()
}

fn collect_glob_matches(dir_c: &[u8], pattern: &[u8], out: &mut Vec<Vec<u8>>) {
    let fd = unsafe { libc::open(dir_c.as_ptr() as *const libc::c_char, libc::O_RDONLY) };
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
            let name_start = off + 19;
            let name_end = data[name_start..off + reclen]
                .iter()
                .position(|&c| c == 0)
                .map(|n| name_start + n)
                .unwrap_or(off + reclen);
            let name = &data[name_start..name_end];
            if !name.is_empty() && name != b"." && name != b".." && glob_match(name, pattern) {
                out.push(name.to_vec());
            }
            off += reclen;
        }
        // 内核 sys_getdents 每次最多 ~1024 字节,短读不代表目录读完。
        if nr <= 0 {
            break;
        }
    }
    unsafe { libc::close(fd) };
}

fn run_single(cmd: Cmd, background: bool) -> i32 {
    if background {
        execute::exec_background(&cmd);
        return 0;
    }
    let a0: &[u8] = cmd.argv.first().map(|v| v.as_slice()).unwrap_or(b"");
    match a0 {
        b"cd" => {
            let path = match cmd.argv.get(1) {
                Some(p) => p.clone(),
                None => home_dir(),
            };
            let mut buf = [0u8; PATH_MAX];
            utils::copy_cstr(&path, &mut buf);
            if unsafe { libc::chdir(buf.as_ptr() as *const libc::c_char) } < 0 {
                let e = unsafe { *libc::__errno_location() };
                io::eputs(match e {
                    libc::EACCES => b"cd: permission denied\n",
                    libc::ENOTDIR => b"cd: not a directory\n",
                    _ => b"cd: no such directory\n",
                });
                return 1;
            }
            0
        }
        b"pwd" => {
            cmd_pwd();
            0
        }
        b"export" => cmd_export(&cmd),
        b"unset" => cmd_unset(&cmd),
        b"env" => {
            cmd_env();
            0
        }
        b"system-write" => cmd_system_write(&cmd),
        b"mkdir" => {
            if cmd.argv.len() < 2 {
                io::eputs(b"usage: mkdir <dir>\n");
                return 2;
            }
            let mut buf = [0u8; PATH_MAX];
            utils::copy_cstr(&cmd.argv[1], &mut buf);
            if unsafe { libc::mkdir(buf.as_ptr() as *const libc::c_char, 0o755) } < 0 {
                io::eputs(b"mkdir: failed\n");
                return 1;
            }
            0
        }
        b"chmod" => cmd_chmod(&cmd),
        b"rmdir" => {
            if cmd.argv.len() < 2 {
                io::eputs(b"usage: rmdir <dir>\n");
                return 2;
            }
            let mut buf = [0u8; PATH_MAX];
            utils::copy_cstr(&cmd.argv[1], &mut buf);
            if unsafe { libc::rmdir(buf.as_ptr() as *const libc::c_char) } < 0 {
                io::eputs(b"rmdir: failed\n");
                return 1;
            }
            0
        }
        b"help" => {
            cmd_help();
            0
        }
        b"history" => {
            cmd_history();
            0
        }
        b"jobs" => {
            jobs::job_print();
            0
        }
        b"fg" | b"bg" => {
            let is_bg = cmd.argv[0] == b"bg";
            match cmd.argv.get(1) {
                Some(arg) => cmd_fg_bg(arg, is_bg),
                None => {
                    io::eputs(b"usage: fg <job>\n");
                    2
                }
            }
        }
        b"kill" => {
            if cmd.argv.len() < 2 {
                io::eputs(b"usage: kill <pid> [sig]\n");
                return 2;
            }
            let pid = utils::dec_to_u32(&cmd.argv[1]).unwrap_or(u32::MAX);
            let sig = if cmd.argv.len() >= 3 {
                utils::dec_to_u32(&cmd.argv[2]).unwrap_or(15)
            } else {
                15
            };
            if unsafe { libc::kill(pid as i32, sig as i32) } < 0 {
                io::eputs(b"kill: failed\n");
                return 1;
            }
            0
        }
        b"run" => {
            // 兼容别名:run prog == prog &
            let mut bg = cmd.clone();
            bg.argv.remove(0);
            if bg.argv.is_empty() {
                io::eputs(b"usage: run <prog> [args]\n");
                return 2;
            }
            execute::exec_background(&bg);
            0
        }
        _ => execute::exec_foreground(&cmd),
    }
}

fn cmd_pwd() {
    let mut buf = [0u8; crate::config::CWD_MAX];
    unsafe { libc::getcwd(buf.as_mut_ptr() as *mut libc::c_char, buf.len()) };
    io::puts(utils::cstr(&buf));
    io::puts(b"\n");
}

fn cmd_system_write(cmd: &Cmd) -> i32 {
    let enable = if cmd.argv.get(1).map(|v| v == b"on").unwrap_or(false) {
        true
    } else if cmd.argv.get(1).map(|v| v == b"off").unwrap_or(false) {
        false
    } else {
        io::eputs(b"usage: system-write <on|off>
");
        return 2;
    };
    if unsafe { libsystem::api::system_write(enable as libc::c_int) } < 0 {
        io::eputs(b"system-write: root required
");
        return 1;
    }
    0
}

fn cmd_chmod(cmd: &Cmd) -> i32 {
    if cmd.argv.len() < 3 {
        io::eputs(b"usage: chmod <mode> <file>
");
        return 2;
    }
    let mode = parse_octal(&cmd.argv[1]);
    if mode > 0o7777 {
        io::eputs(b"chmod: invalid mode
");
        return 2;
    }
    let mut path = [0u8; PATH_MAX];
    utils::copy_cstr(&cmd.argv[2], &mut path);
    if unsafe { libc::chmod(path.as_ptr() as *const libc::c_char, mode as libc::mode_t) } < 0 {
        io::eputs(b"chmod: failed
");
        return 1;
    }
    0
}

/// fg/bg 内建：按作业号恢复作业（SIGCONT），fg 还接管前台并阻塞等待。
fn cmd_fg_bg(arg: &[u8], is_bg: bool) -> i32 {
    let num = match utils::dec_to_u32(arg) {
        Some(n) => n as usize,
        None => {
            io::eputs(b"fg/bg: bad job number\n");
            return 2;
        }
    };
    let idx = match jobs::job_by_num(num) {
        Some(i) => i,
        None => {
            io::eputs(b"fg/bg: no such job\n");
            return 1;
        }
    };
    let pid = jobs::job_pid(idx);
    let pgid = jobs::job_pgid(idx);
    if jobs::job_done(idx) {
        io::eputs(b"fg/bg: job already done\n");
        return 1;
    }
    if is_bg {
        // bg：仅 SIGCONT
        let _ = unsafe { libc::kill(-(pgid as i32), 18) }; // SIGCONT
        jobs::job_set_state(idx, jobs::JS_RUNNING);
        return 0;
    }
    // fg：SIGCONT + 前台接管 + 阻塞等待
    let sh_pg = unsafe { libc::getpgrp() } as u32;
    let _ = unsafe { libc::tcsetpgrp(0, pgid as i32) };
    let _ = unsafe { libc::kill(-(pgid as i32), 18) };
    let mut status = 0i32;
    loop {
        let mut st = 0i32;
        let r = unsafe { libc::waitpid(pid as i32, &mut st, 2) };
        if r == pid as i32 {
            if (st & 0xff) == 0x7f {
                // 又停了：保留作业
                jobs::job_set_state(idx, jobs::JS_STOPPED);
                let (cmdname, n) = jobs::job_cmd(idx);
                io::puts(b"\n[");
                let mut t = [0u8; 4];
                let tn = utils::u32_to_dec(num as u32, &mut t);
                io::puts(&t[..tn]);
                io::puts(b"]+ Stopped ");
                io::puts(&cmdname[..n]);
                io::puts(b"\n");
                status = 128 + 20;
            } else {
                // 退出：移除作业
                status = exit_code(st);
                jobs::job_remove(pid);
            }
            break;
        }
        break;
    }
    let _ = unsafe { libc::tcsetpgrp(0, sh_pg as i32) };
    status
}

/// waitpid 状态 → POSIX 退出码:正常退出取高 8 位;信号终止 128+sig。
pub(crate) fn exit_code(st: i32) -> i32 {
    if (st & 0xff) == 0x7f {
        128 + ((st >> 8) & 0x7f) as i32
    } else if st & 0xff == 0 {
        ((st >> 8) & 0xff) as i32
    } else {
        128 + (st & 0x7f)
    }
}

fn parse_octal(s: &[u8]) -> u32 {
    let mut n = 0u32;
    for &c in s {
        if c == 0 {
            break;
        }
        if !(b'0'..=b'7').contains(&c) {
            return 0o10000;
        }
        n = (n << 3) | (c - b'0') as u32;
    }
    n
}

fn cmd_export(cmd: &Cmd) -> i32 {
    if cmd.argv.len() < 2 {
        cmd_env();
        return 0;
    }
    for arg in cmd.argv.iter().skip(1) {
        if let Some(eq) = arg.iter().position(|&b| b == b'=') {
            let mut kbuf = [0u8; 64];
            let mut vbuf = [0u8; 256];
            utils::copy_cstr(&arg[..eq], &mut kbuf);
            utils::copy_cstr(&arg[eq + 1..], &mut vbuf);
            if unsafe { libc::setenv(kbuf.as_ptr() as *const libc::c_char, vbuf.as_ptr() as *const libc::c_char, 1) } < 0 {
                io::eputs(b"export: failed (env full)\n");
            }
        }
    }
    0
}

fn cmd_unset(cmd: &Cmd) -> i32 {
    if cmd.argv.len() < 2 {
        io::eputs(b"usage: unset VAR...\n");
        return 2;
    }
    for key in cmd.argv.iter().skip(1) {
        let mut kbuf = [0u8; 64];
        utils::copy_cstr(key, &mut kbuf);
        unsafe { libc::unsetenv(kbuf.as_ptr() as *const libc::c_char) };
    }
    0
}

fn cmd_env() {
    let mut block = [0u8; 256];
    let n = unsafe {
        libsystem::api::getenv_raw(b"\0".as_ptr() as *const libc::c_char, block.as_mut_ptr() as *mut libc::c_char, block.len())
    };
    if n <= 0 {
        return;
    }
    let data = &block[..n as usize];
    let mut start = 0usize;
    for i in 0..data.len() {
        if data[i] == 0 {
            if i > start {
                io::puts(&data[start..i]);
                io::puts(b"\n");
            }
            start = i + 1;
        }
    }
    if start < data.len() {
        io::puts(&data[start..]);
        io::puts(b"\n");
    }
}

fn cmd_history() {
    let cnt = history::hist_count().min(crate::config::HIST_MAX);
    let show = cnt.min(20);
    for i in (0..show).rev() {
        let mut tmp = [0u8; crate::config::HIST_LEN];
        let n = history::hist_get(i, &mut tmp);
        if n == 0 {
            continue;
        }
        let mut nb = [0u8; 8];
        let nn = utils::u32_to_dec((show - i) as u32, &mut nb);
        io::puts(&nb[..nn]);
        io::puts(b"  ");
        io::puts(&tmp[..n]);
        io::puts(b"\n");
    }
}

fn cmd_help() {
    io::puts(b"\n  FormaOS Shell v0.20\n  ==========================================\n\n  BUILTIN COMMANDS\n  ------------------------------------------\n  cd [dir]         Change directory (default: HOME)\n  pwd              Print working directory\n  export KEY=VAL   Set environment variable\n  unset KEY        Unset environment variable\n  env              List all environment variables\n  mkdir <dir>      Create directory\n  rmdir <dir>      Remove empty directory\n  chmod <m> <f>    Change file permission bits\n  history          Show command history\n  jobs             List background jobs\n  fg <n> / bg <n>  Resume job in foreground / background\n  kill <pid> [sig] Send signal to process (default 15)\n  run <prog>       Run program in background (alias of prog &)\n  help             Show this help\n  exit             Exit shell\n  poweroff         Shut down system (ACPI S5)\n\n  SYNTAX\n  ------------------------------------------\n  cmd > f / >> f   Redirect stdout (truncate / append)\n  cmd < f          Redirect stdin\n  a | b | c        Pipeline\n  a ; b            Sequential\n  a && b / a || b  Conditional (by exit status)\n  cmd &            Run in background\n  'str' / \"str\"    Quoted argument (spaces kept)\n  ~  ~/path        HOME expansion\n  * ?              Glob expansion\n  $?               Exit status of previous command\n\n  LINE EDITING\n  ------------------------------------------\n  Left/Right       Move cursor\n  Up/Down          Browse history (PgUp/PgDn: jump 5)\n  Home/End         Jump to line start/end\n  Delete           Delete char at cursor\n  Tab              Auto-complete command or path\n  Ctrl+A/E         Line start / end\n  Ctrl+K/U         Kill to end / clear line\n  Ctrl+W           Delete previous word\n  Ctrl+L           Clear screen\n  Ctrl+C           Cancel current line\n\n");
}
