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
use crate::vars::{get_env as env_get, set_env};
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
    let line = utils::skip_ws(line);
    if line.is_empty() {
        return;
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
        // 展开必须发生在**每个逻辑段执行前**:同一行里的
        // `x=1; echo $x` / `cmd; echo $?` 才能看到前一段的效果。
        let mut buf = [0u8; crate::config::LINE_MAX * 2];
        let n = vars::expand_vars(seg, &mut buf);
        if crate::opts::xtrace() {
            io::puts(b"+ ");
            io::puts(&buf[..n]);
            io::puts(b"\n");
        }
        if try_special(&buf[..n]) {
            status = vars::last_status();
            vars::set_last_status(status);
            return;
        }
        status = run_segment(&buf[..n]);
        vars::set_last_status(status);
    }
    vars::set_last_status(status);
}

/// `exit` / `poweroff` / `reboot` 需要看到**展开后**的参数(exit $code),
/// 因此放在逻辑段展开之后判定。
fn try_special(line: &[u8]) -> bool {
    let line = utils::skip_ws(line);
    if line == b"exit" || line.starts_with(b"exit ") {
        let code = utils::dec_to_u32(utils::skip_ws(&line[4.min(line.len())..]))
            .map(|n| n as i32)
            .unwrap_or(0);
        if crate::script::in_script() {
            vars::set_last_status(code);
            crate::flow::request_return(code);
            return true;
        }
        crate::traps::run_exit();
        history::hist_flush();
        let m = b"[sh] exit: builtin 'exit'\n";
        unsafe { libsystem::api::udrv_dbg_print(m.as_ptr(), m.len() as u32) };
        unsafe { libc::exit(code) };
    }
    if line == b"poweroff" || line == b"shutdown" {
        crate::traps::run_exit();
        history::hist_flush();
        unsafe { libsystem::api::poweroff() };
    }
    if line == b"reboot" {
        crate::traps::run_exit();
        history::hist_flush();
        unsafe { libsystem::api::system_reboot() };
    }
    false
}

/// 单行执行入口(控制流引擎/脚本用):交给 parse_and_run 按逻辑段展开,
/// 返回最终退出码。交互主循环有自己的 bang/xtrace 流程,不走这里。
pub(crate) fn run_line(line: &[u8]) -> i32 {
    parse_and_run(line);
    vars::last_status()
}

/// 按 `;` `&&` `||` 切分(引号外),返回 (段, 该段前面的连接词)。
/// `$(...)` / 反引号里的分隔符属于命令替换内部,不切。
fn split_logical(line: &[u8]) -> Vec<(&[u8], Conn)> {
    let mut out: Vec<(&[u8], Conn)> = Vec::new();
    let mut start = 0usize;
    let mut conn = Conn::First;
    let mut i = 0usize;
    let mut quote = 0u8;
    let mut depth = 0i32;
    let mut backtick = false;
    while i < line.len() {
        let c = line[i];
        if quote != 0 {
            if c == quote {
                quote = 0;
            }
            i += 1;
            continue;
        }
        if c == b'`' {
            backtick = !backtick;
            i += 1;
            continue;
        }
        if backtick {
            i += 1;
            continue;
        }
        match c {
            b'\'' | b'"' => quote = c,
            b'(' => depth += 1,
            b')' if depth > 0 => depth -= 1,
            b';' if depth == 0 => {
                out.push((&line[start..i], conn));
                conn = Conn::Always;
                start = i + 1;
            }
            b'&' if depth == 0 && i + 1 < line.len() && line[i + 1] == b'&' => {
                out.push((&line[start..i], conn));
                conn = Conn::And;
                i += 1;
                start = i + 1;
            }
            b'|' if depth == 0 && i + 1 < line.len() && line[i + 1] == b'|' => {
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
        let mut stages: Vec<Cmd> = stages_raw.iter().map(|s| parse_cmd(s)).collect();
        for st in stages.iter_mut() {
            consume_assignments(st);
        }
        if stages.iter().any(|c| c.argv.is_empty()) {
            io::puts(b"pipe: empty command\n");
            return 2;
        }
        return execute::run_pipeline(&stages, background);
    }
    let mut cmd = parse_cmd(line);
    if cmd.argv.is_empty() {
        return 0;
    }
    consume_assignments(&mut cmd);
    if cmd.argv.is_empty() {
        return 0;
    }
    run_single(cmd, background)
}

/// `NAME=VALUE [cmd ...]`:取出前导赋值并写入环境。只赋值时返回空 argv。
/// 说明:前缀形式对环境是持久的(不是"只给本条命令"),与 `export` 等价;
/// 当前 shell 的 exec 不做逐命令环境隔离。
fn consume_assignments(cmd: &mut Cmd) {
    loop {
        let Some(tok) = cmd.argv.first() else {
            return;
        };
        let Some(eq) = tok.iter().position(|&b| b == b'=') else {
            return;
        };
        let name = &tok[..eq];
        if name.is_empty()
            || !(name[0].is_ascii_alphabetic() || name[0] == b'_')
            || !name.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'_')
        {
            return;
        }
        let val = tok[eq + 1..].to_vec();
        vars::set_env(name, &val);
        cmd.argv.remove(0);
    }
}

/// 引号外的管道符切分。`$(...)` / 反引号里的 `|` 不切。
fn split_pipe(line: &[u8]) -> Vec<&[u8]> {
    let mut out: Vec<&[u8]> = Vec::new();
    let mut start = 0usize;
    let mut quote = 0u8;
    let mut depth = 0i32;
    let mut backtick = false;
    let mut i = 0usize;
    while i < line.len() {
        let c = line[i];
        if quote != 0 {
            if c == quote {
                quote = 0;
            }
        } else if c == b'`' {
            backtick = !backtick;
        } else if backtick {
            // 反引号内部不切
        } else if c == b'\'' || c == b'"' {
            quote = c;
        } else if c == b'(' {
            depth += 1;
        } else if c == b')' {
            if depth > 0 {
                depth -= 1;
            }
        } else if c == b'|' && depth == 0 && (i + 1 >= line.len() || line[i + 1] != b'|') {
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
    expand_alias(&mut cmd);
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
            let old = get_cwd();
            let back = cmd.argv.get(1).map(|p| p.as_slice()) == Some(b"-");
            let path = if back {
                match env_get(b"OLDPWD") {
                    Some(v) => v,
                    None => {
                        io::puts(b"cd: OLDPWD not set\n");
                        return 1;
                    }
                }
            } else {
                match cmd.argv.get(1) {
                    Some(p) => p.clone(),
                    None => home_dir(),
                }
            };
            let mut buf = [0u8; PATH_MAX];
            utils::copy_cstr(&path, &mut buf);
            if unsafe { libc::chdir(buf.as_ptr() as *const libc::c_char) } < 0 {
                let e = unsafe { *libc::__errno_location() };
                io::puts(match e {
                    libc::EACCES => b"cd: permission denied\n",
                    libc::ENOTDIR => b"cd: not a directory\n",
                    _ => b"cd: no such directory\n",
                });
                return 1;
            }
            if !old.is_empty() {
                set_env(b"OLDPWD", &old);
            }
            if back {
                let now = get_cwd();
                io::puts(&now);
                io::puts(b"\n");
            }
            0
        }
        b"pwd" => {
            cmd_pwd();
            0
        }
        // POSIX 无副作用的真/假命令(脚本条件常用)
        b"true" | b":" => 0,
        b"false" => 1,
        b"export" => cmd_export(&cmd),
        b"unset" => cmd_unset(&cmd),
        b"alias" => cmd_alias(&cmd),
        b"unalias" => cmd_unalias(&cmd),
        b"trap" => cmd_trap(&cmd),
        b"local" => cmd_local(&cmd),
        b"set" => cmd_set(&cmd),
        b"fontsize" => cmd_fontsize(&cmd),
        b"hostname" => cmd_hostname(&cmd),
        b"timezone" => cmd_timezone(&cmd),
        b"mouse" => cmd_mouse(&cmd),
        b"clipboard" => cmd_clipboard(&cmd),
        b"type" => cmd_type(&cmd),
        b"command" => cmd_command(&cmd),
        b"read" => cmd_read(&cmd),
        b"wait" => cmd_wait(&cmd),
        b"umask" => cmd_umask(&cmd),
        b"pushd" => cmd_pushd(&cmd),
        b"popd" => cmd_popd(&cmd),
        b"dirs" => cmd_dirs(),
        b"eval" => cmd_eval(&cmd),
        b"source" | b"." => cmd_source(&cmd),
        b"exec" => cmd_exec(&cmd),
        b"env" => {
            cmd_env();
            0
        }
        b"system-write" => cmd_system_write(&cmd),
        b"mkdir" => {
            if cmd.argv.len() < 2 {
                io::puts(b"usage: mkdir <dir>\n");
                return 2;
            }
            let mut buf = [0u8; PATH_MAX];
            utils::copy_cstr(&cmd.argv[1], &mut buf);
            if unsafe { libc::mkdir(buf.as_ptr() as *const libc::c_char, 0o755) } < 0 {
                io::puts(b"mkdir: failed\n");
                return 1;
            }
            0
        }
        b"chmod" => cmd_chmod(&cmd),
        b"rmdir" => {
            if cmd.argv.len() < 2 {
                io::puts(b"usage: rmdir <dir>\n");
                return 2;
            }
            let mut buf = [0u8; PATH_MAX];
            utils::copy_cstr(&cmd.argv[1], &mut buf);
            if unsafe { libc::rmdir(buf.as_ptr() as *const libc::c_char) } < 0 {
                io::puts(b"rmdir: failed\n");
                return 1;
            }
            0
        }
        b"help" => {
            cmd_help();
            0
        }
        b"history" => cmd_history_args(&cmd),
        b"jobs" => {
            jobs::job_print();
            0
        }
        b"fg" | b"bg" => {
            let is_bg = cmd.argv[0] == b"bg";
            cmd_fg_bg(cmd.argv.get(1).map(|v| v.as_slice()), is_bg)
        }
        b"kill" => {
            if cmd.argv.get(1).map(|v| v.as_slice()) == Some(b"-l") {
                for (sig, name) in crate::traps::SIGNALS.iter() {
                    io::puts(name);
                    io::puts(b" ");
                    let mut nb = [0u8; 4];
                    let l = utils::u32_to_dec(*sig as u32, &mut nb);
                    io::puts(&nb[..l]);
                    io::puts(b"\n");
                }
                return 0;
            }
            // kill [-SIGNAL] <pid|%job> ... ; 兼容 kill <pid> <signum>
            let mut argi = 1usize;
            let mut sig = 15i32;
            if let Some(a) = cmd.argv.get(argi) {
                if a.first() == Some(&b'-') && a.len() > 1 {
                    if let Some(s) = crate::traps::parse_signal(&a[1..]) {
                        sig = s;
                        argi += 1;
                    } else if let Some(n) = utils::dec_to_u32(&a[1..]) {
                        sig = n as i32;
                        argi += 1;
                    }
                }
            }
            if argi >= cmd.argv.len() {
                io::puts(b"usage: kill [-SIGNAL | -N] <pid|%job>...\n");
                return 2;
            }
            // 旧语法 kill <pid> <signum>
            let mut end = cmd.argv.len();
            if argi == 1 && cmd.argv.len() >= 3 {
                if let Some(n) = utils::dec_to_u32(&cmd.argv[2]) {
                    sig = n as i32;
                    end = 2;
                }
            }
            let mut rc = 0;
            for target in cmd.argv[argi..end].iter() {
                if let Some(n) = utils::dec_to_u32(target) {
                    // 纯数字:已被当作 pid;若后面还跟数字信号,按旧语法处理
                    if unsafe { libc::kill(n as i32, sig) } < 0 {
                        io::puts(b"kill: failed\n");
                        rc = 1;
                    }
                    continue;
                }
                if target.first() == Some(&b'%') {
                    let num = utils::dec_to_u32(&target[1..]).unwrap_or(0) as usize;
                    let Some(idx) = jobs::job_by_num(num) else {
                        io::puts(b"kill: no such job\n");
                        rc = 1;
                        continue;
                    };
                    let pgid = jobs::job_pgid(idx) as i32;
                    if unsafe { libc::kill(-pgid, sig) } < 0 {
                        io::puts(b"kill: failed\n");
                        rc = 1;
                    }
                    continue;
                }
                io::puts(b"kill: bad pid\n");
                rc = 2;
            }
            rc
        }
        b"run" => {
            // 兼容别名:run prog == prog &
            let mut bg = cmd.clone();
            bg.argv.remove(0);
            if bg.argv.is_empty() {
                io::puts(b"usage: run <prog> [args]\n");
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
        io::puts(b"usage: system-write <on|off>
");
        return 2;
    };
    if unsafe { libsystem::api::system_write(enable as libc::c_int) } < 0 {
        io::puts(b"system-write: root required
");
        return 1;
    }
    0
}

fn cmd_chmod(cmd: &Cmd) -> i32 {
    if cmd.argv.len() < 3 {
        io::puts(b"usage: chmod <mode> <file>
");
        return 2;
    }
    let mode = parse_octal(&cmd.argv[1]);
    if mode > 0o7777 {
        io::puts(b"chmod: invalid mode
");
        return 2;
    }
    let mut path = [0u8; PATH_MAX];
    utils::copy_cstr(&cmd.argv[2], &mut path);
    if unsafe { libc::chmod(path.as_ptr() as *const libc::c_char, mode as libc::mode_t) } < 0 {
        io::puts(b"chmod: failed
");
        return 1;
    }
    0
}

/// fg/bg 内建：按作业号恢复作业（SIGCONT），fg 还接管前台并阻塞等待。
fn cmd_fg_bg(arg: Option<&[u8]>, is_bg: bool) -> i32 {
    let num = match arg {
        Some(a) => {
            let s = if a.first() == Some(&b'%') { &a[1..] } else { a };
            match utils::dec_to_u32(s) {
                Some(n) => n as usize,
                None => {
                    io::puts(b"fg/bg: bad job number\n");
                    return 2;
                }
            }
        }
        None => match jobs::job_last() {
            Some(n) => n,
            None => {
                io::puts(b"fg/bg: no current job\n");
                return 1;
            }
        },
    };
    let idx = match jobs::job_by_num(num) {
        Some(i) => i,
        None => {
            io::puts(b"fg/bg: no such job\n");
            return 1;
        }
    };
    let pid = jobs::job_pid(idx);
    let pgid = jobs::job_pgid(idx);
    if jobs::job_done(idx) {
        io::puts(b"fg/bg: job already done\n");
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
                io::puts(b"export: failed (env full)\n");
            }
        }
    }
    0
}

fn cmd_unset(cmd: &Cmd) -> i32 {
    if cmd.argv.len() < 2 {
        io::puts(b"usage: unset VAR...\n");
        return 2;
    }
    for key in cmd.argv.iter().skip(1) {
        let mut kbuf = [0u8; 64];
        utils::copy_cstr(key, &mut kbuf);
        unsafe { libc::unsetenv(kbuf.as_ptr() as *const libc::c_char) };
    }
    0
}

fn cmd_alias(cmd: &Cmd) -> i32 {
    if cmd.argv.len() < 2 {
        crate::alias::list();
        return 0;
    }
    let mut rc = 0;
    for arg in cmd.argv.iter().skip(1) {
        if let Some(eq) = arg.iter().position(|&b| b == b'=') {
            if !crate::alias::set(&arg[..eq], &arg[eq + 1..]) {
                io::puts(b"alias: invalid name or value\n");
                rc = 1;
            }
        } else if !crate::alias::print_one(arg) {
            io::puts(b"alias: not found: ");
            io::puts(arg);
            io::puts(b"\n");
            rc = 1;
        }
    }
    rc
}

fn cmd_unalias(cmd: &Cmd) -> i32 {
    if cmd.argv.len() < 2 {
        io::puts(b"usage: unalias NAME... | unalias -a\n");
        return 2;
    }
    if cmd.argv[1] == b"-a" {
        crate::alias::clear();
        return 0;
    }
    let mut rc = 0;
    for name in cmd.argv.iter().skip(1) {
        if !crate::alias::unset(name) {
            rc = 1;
        }
    }
    rc
}

/// `trap [action] SIGNAL...`:
///   trap                    列出当前 trap
///   trap 'cmd' INT TERM     设置多个信号的 trap(EXIT 也可)
///   trap '' INT             忽略该信号
///   trap - INT              恢复默认处置
fn cmd_trap(cmd: &Cmd) -> i32 {
    if cmd.argv.len() < 2 {
        crate::traps::print();
        return 0;
    }
    // `trap -` / `trap - SIG`:重置。
    if cmd.argv.len() == 2 && cmd.argv[1] == b"-" {
        for (sig, _) in crate::traps::SIGNALS {
            crate::traps::reset_signal(sig);
        }
        crate::traps::clear_exit();
        return 0;
    }
    if cmd.argv.len() < 3 {
        io::puts(b"trap: usage: trap 'cmd' SIG... | trap - SIG...\n");
        return 2;
    }
    let action = &cmd.argv[1];
    let mut rc = 0;
    for name in cmd.argv.iter().skip(2) {
        if name.eq_ignore_ascii_case(b"EXIT") || name == b"0" {
            if action == b"-" || action.is_empty() {
                crate::traps::clear_exit();
            } else if !crate::traps::set_exit(action) {
                io::puts(b"trap: action too long\n");
                rc = 1;
            }
            continue;
        }
        let Some(sig) = crate::traps::parse_signal(name) else {
            io::puts(b"trap: unknown signal: ");
            io::puts(name);
            io::puts(b"\n");
            rc = 2;
            continue;
        };
        if !crate::traps::set_signal(sig, action) {
            io::puts(b"trap: failed to set signal\n");
            rc = 1;
        }
    }
    rc
}

/// `hostname [NAME]`:查看/设置主机名(设置需 root,持久化到
/// /Config/system/hostname)。
fn cmd_hostname(cmd: &Cmd) -> i32 {
    if let Some(arg) = cmd.argv.get(1) {
        let rc = unsafe {
            libc::sethostname(arg.as_ptr() as *const libc::c_char, arg.len())
        };
        if rc != 0 {
            io::puts(b"hostname: permission denied or invalid name\n");
            return 1;
        }
        return 0;
    }
    let mut buf = [0u8; 64];
    let rc = unsafe {
        libc::gethostname(buf.as_mut_ptr() as *mut libc::c_char, buf.len() - 1)
    };
    if rc != 0 {
        io::puts(b"hostname: unavailable\n");
        return 1;
    }
    let n = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    io::puts(&buf[..n]);
    io::puts(b"\n");
    0
}

/// `timezone [SPEC]`:查看/设置系统时区(/Config/system/timezone)。
/// SPEC 支持 UTC、UTC+8、+08:00、Asia/Shanghai 等(见 libsystem::system)。
fn cmd_timezone(cmd: &Cmd) -> i32 {
    let path = b"/Config/system/timezone\0";
    if let Some(arg) = cmd.argv.get(1) {
        let fd = unsafe {
            libc::open(
                path.as_ptr() as *const libc::c_char,
                libc::O_WRONLY | libc::O_CREAT | libc::O_TRUNC,
                0o644,
            )
        };
        if fd < 0 {
            io::puts(b"timezone: cannot write /Config/system/timezone\n");
            return 1;
        }
        unsafe {
            libc::write(fd, arg.as_ptr() as *const libc::c_void, arg.len());
            let nl = *b"\n";
            libc::write(fd, &nl as *const u8 as *const libc::c_void, 1);
            libc::close(fd);
            libc::tzset();
        }
        return 0;
    }
    let fd = unsafe { libc::open(path.as_ptr() as *const libc::c_char, libc::O_RDONLY) };
    if fd < 0 {
        io::puts(b"timezone: UTC\n");
        return 0;
    }
    let mut buf = [0u8; 64];
    let n = unsafe { libc::read(fd, buf.as_mut_ptr() as *mut libc::c_void, buf.len()) };
    unsafe { libc::close(fd) };
    if n <= 0 {
        io::puts(b"timezone: UTC\n");
        return 0;
    }
    let n = n as usize;
    let mut end = n;
    while end > 0 && (buf[end - 1] == b'\n' || buf[end - 1] == b'\r' || buf[end - 1] == b' ') {
        end -= 1;
    }
    if end == 0 {
        io::puts(b"timezone: UTC\n");
    } else {
        io::puts(&buf[..end]);
        io::puts(b"\n");
    }
    0
}

/// `mouse [on|off]`:终端鼠标开关(默认开启;关闭写 /State/mouse.disabled)。
fn cmd_mouse(cmd: &Cmd) -> i32 {
    let path = b"/State/mouse.disabled\0";
    match cmd.argv.get(1).map(|v| v.as_slice()) {
        Some(b"on") => {
            unsafe {
                libc::unlink(path.as_ptr() as *const libc::c_char);
            }
            0
        }
        Some(b"off") => {
            let fd = unsafe {
                libc::open(
                    path.as_ptr() as *const libc::c_char,
                    libc::O_WRONLY | libc::O_CREAT | libc::O_TRUNC,
                    0o644,
                )
            };
            if fd < 0 {
                io::puts(b"mouse: cannot disable\n");
                return 1;
            }
            unsafe { libc::close(fd) };
            0
        }
        _ => {
            let fd = unsafe { libc::open(path.as_ptr() as *const libc::c_char, libc::O_RDONLY) };
            let on = fd < 0;
            if fd >= 0 {
                unsafe { libc::close(fd) };
            }
            io::puts(if on { b"mouse: on\n" } else { b"mouse: off\n" });
            0
        }
    }
}

/// `local NAME[=VAL]`:函数内声明局部变量(函数返回时恢复旧值/删除)。
/// `fontsize [0|1..4]`:通过 OSC 50 切换控制台字号(0 = 恢复启动字号)。
fn cmd_fontsize(cmd: &Cmd) -> i32 {
    let Some(arg) = cmd.argv.get(1) else {
        io::puts(b"usage: fontsize 0|1..4\n");
        return 2;
    };
    let Some(n) = utils::dec_to_u32(arg) else {
        io::puts(b"usage: fontsize 0|1..4\n");
        return 2;
    };
    if n > 4 {
        io::puts(b"fontsize: 0..4\n");
        return 2;
    }
    io::puts(b"\x1b]50;scale=");
    let mut nb = [0u8; 4];
    let l = utils::u32_to_dec(n, &mut nb);
    io::puts(&nb[..l]);
    io::puts(b"\x07");
    0
}

/// `clipboard [set TEXT|clear|list|get N|history on|off|clear]`
/// 内部剪贴板的当前值/历史查询;历史默认开启。
fn cmd_clipboard(cmd: &Cmd) -> i32 {
    let sub = cmd.argv.get(1).map(|v| v.as_slice());
    let mut buf = vec![0u8; 16384];
    match sub {
        None => {
            let n = unsafe { libsystem::api::clipboard_get(buf.as_mut_ptr(), buf.len()) };
            if n > 0 {
                io::puts(&buf[..n as usize]);
                if buf[n as usize - 1] != b'\n' {
                    io::puts(b"\n");
                }
            }
            0
        }
        Some(b"set") => {
            let mut text = Vec::new();
            for (i, a) in cmd.argv.iter().skip(2).enumerate() {
                if i > 0 {
                    text.push(b' ');
                }
                text.extend_from_slice(a);
            }
            if unsafe { libsystem::api::clipboard_set(text.as_ptr(), text.len()) } != 0 {
                io::puts(b"clipboard: write failed\n");
                return 1;
            }
            0
        }
        Some(b"clear") => {
            unsafe { libsystem::api::clipboard_clear() };
            0
        }
        Some(b"get") => {
            let Some(idx) = cmd.argv.get(2).and_then(|v| utils::dec_to_u32(v)) else {
                io::puts(b"usage: clipboard get N\n");
                return 2;
            };
            let n = unsafe {
                libsystem::api::clipboard_history_get(idx as usize, buf.as_mut_ptr(), buf.len())
            };
            if n < 0 {
                io::puts(b"clipboard: no such entry\n");
                return 1;
            }
            if n > 0 {
                io::puts(&buf[..n as usize]);
                if buf[n as usize - 1] != b'\n' {
                    io::puts(b"\n");
                }
            }
            0
        }
        Some(b"list") => {
            let count = unsafe { libsystem::api::clipboard_history_count() };
            let enabled = unsafe { libsystem::api::clipboard_history_enabled() };
            io::puts(if enabled != 0 {
                b"clipboard history: on\n"
            } else {
                b"clipboard history: off\n"
            });
            for i in 0..count.max(0) as usize {
                let n = unsafe {
                    libsystem::api::clipboard_history_get(i, buf.as_mut_ptr(), buf.len())
                };
                if n < 0 {
                    break;
                }
                io::puts(b"  ");
                let mut nb = [0u8; 12];
                let l = utils::u32_to_dec(i as u32, &mut nb);
                io::puts(&nb[..l]);
                io::puts(b": ");
                let text = &buf[..n as usize];
                let end = text
                    .iter()
                    .position(|&b| b == b'\n' || b == b'\r')
                    .unwrap_or(text.len())
                    .min(60);
                io::puts(&text[..end]);
                if text.len() > end {
                    io::puts(b"...");
                }
                io::puts(b"\n");
            }
            0
        }
        Some(b"history") => match cmd.argv.get(2).map(|v| v.as_slice()) {
            Some(b"on") => {
                unsafe { libsystem::api::clipboard_history_set(1) };
                0
            }
            Some(b"off") => {
                unsafe { libsystem::api::clipboard_history_set(0) };
                0
            }
            Some(b"clear") => {
                unsafe { libsystem::api::clipboard_history_clear() };
                0
            }
            _ => {
                let on = unsafe { libsystem::api::clipboard_history_enabled() };
                io::puts(if on != 0 {
                    b"clipboard history: on\n"
                } else {
                    b"clipboard history: off\n"
                });
                0
            }
        },
        _ => {
            io::puts(b"usage: clipboard [set TEXT|clear|list|get N|history on|off|clear]\n");
            2
        }
    }
}

fn cmd_local(cmd: &Cmd) -> i32 {
    if cmd.argv.len() < 2 {
        return 0;
    }
    for arg in cmd.argv.iter().skip(1) {
        let (k, v): (&[u8], &[u8]) = match arg.iter().position(|&b| b == b'=') {
            Some(eq) => (&arg[..eq], &arg[eq + 1..]),
            None => (arg.as_slice(), &[][..]),
        };
        if !vars::declare_local(k, v) {
            io::puts(b"local: can only be used in a function\n");
            return 1;
        }
    }
    0
}

fn expand_alias(cmd: &mut Cmd) {
    if cmd.argv.is_empty() {
        return;
    }
    let mut name = cmd.argv[0].clone();
    let mut last: Vec<u8> = Vec::new();
    for _ in 0..8 {
        if !last.is_empty() && name == last {
            break;
        }
        let Some(val) = crate::alias::get(&name) else {
            break;
        };
        last = name.clone();
        let mut toks: Vec<Vec<u8>> = Vec::new();
        let mut cur: Vec<u8> = Vec::new();
        for &b in val {
            if b == b' ' || b == b'\t' {
                if !cur.is_empty() {
                    toks.push(core::mem::take(&mut cur));
                }
            } else {
                cur.push(b);
            }
        }
        if !cur.is_empty() {
            toks.push(cur);
        }
        if toks.is_empty() {
            break;
        }
        toks.extend_from_slice(&cmd.argv[1..]);
        cmd.argv = toks;
        name = cmd.argv[0].clone();
    }
}

fn get_cwd() -> Vec<u8> {
    let mut buf = [0u8; PATH_MAX];
    if unsafe { libc::getcwd(buf.as_mut_ptr() as *mut libc::c_char, buf.len()) }.is_null() {
        return Vec::new();
    }
    utils::cstr(&buf).to_vec()
}

fn cmd_set(cmd: &Cmd) -> i32 {
    let show = || {
        io::puts(b"pipefail\t");
        io::puts(if crate::opts::pipefail() { b"on\n" } else { b"off\n" });
        io::puts(b"errexit\t\t");
        io::puts(if crate::opts::errexit() { b"on\n" } else { b"off\n" });
        io::puts(b"xtrace\t\t");
        io::puts(if crate::opts::xtrace() { b"on\n" } else { b"off\n" });
        io::puts(b"noclobber\t");
        io::puts(if crate::opts::noclobber() { b"on\n" } else { b"off\n" });
    };
    if cmd.argv.len() < 2 {
        show();
        return 0;
    }
    let mut i = 1usize;
    while i < cmd.argv.len() {
        let a = &cmd.argv[i];
        let (on, name): (bool, &[u8]) = if a == b"-e" {
            (true, b"errexit")
        } else if a == b"+e" {
            (false, b"errexit")
        } else if a == b"-x" {
            (true, b"xtrace")
        } else if a == b"+x" {
            (false, b"xtrace")
        } else if a == b"-C" {
            (true, b"noclobber")
        } else if a == b"+C" {
            (false, b"noclobber")
        } else if a == b"-o" || a == b"+o" {
            if i + 1 >= cmd.argv.len() {
                show();
                return 0;
            }
            i += 1;
            (a == b"-o", cmd.argv[i].as_slice())
        } else {
            io::puts(b"set: unsupported option\n");
            return 2;
        };
        if name == b"pipefail" {
            crate::opts::set_pipefail(on);
        } else if name == b"errexit" {
            crate::opts::set_errexit(on);
        } else if name == b"xtrace" {
            crate::opts::set_xtrace(on);
        } else if name == b"noclobber" {
            crate::opts::set_noclobber(on);
        } else {
            io::puts(b"set: unknown option\n");
            return 2;
        }
        i += 1;
    }
    0
}

fn is_builtin_name(n: &[u8]) -> bool {
    matches!(
        n,
        b"cd" | b"pwd" | b"true" | b"false" | b":" | b"export" | b"unset" | b"env" | b"mkdir" | b"rmdir"
            | b"chmod" | b"help" | b"history" | b"jobs" | b"fg" | b"bg" | b"kill"
            | b"run" | b"exit" | b"poweroff" | b"reboot" | b"shutdown" | b"alias" | b"unalias" | b"set"
            | b"type" | b"command" | b"read" | b"wait" | b"umask" | b"pushd"
            | b"popd" | b"dirs" | b"eval" | b"exec" | b"trap" | b"local" | b"fontsize"
            | b"hostname" | b"timezone"
            | b"mouse"
            | b"clipboard"
            | b"source" | b"."
    )
}

fn find_in_path(name: &[u8]) -> Option<Vec<u8>> {
    if name.is_empty() {
        return None;
    }
    if name.contains(&b'/') {
        let mut z = name.to_vec();
        z.push(0);
        return if unsafe { libc::access(z.as_ptr() as *const libc::c_char, libc::X_OK) } == 0 {
            Some(name.to_vec())
        } else {
            None
        };
    }
    let path = env_get(b"PATH")?;
    for dir in path.split(|&c| c == b':') {
        if dir.is_empty() {
            continue;
        }
        let mut full = dir.to_vec();
        if full.last() != Some(&b'/') {
            full.push(b'/');
        }
        full.extend_from_slice(name);
        full.push(0);
        if unsafe { libc::access(full.as_ptr() as *const libc::c_char, libc::X_OK) } == 0 {
            full.pop();
            return Some(full);
        }
    }
    None
}

fn cmd_type(cmd: &Cmd) -> i32 {
    if cmd.argv.len() < 2 {
        io::puts(b"usage: type NAME...\n");
        return 2;
    }
    let mut rc = 0;
    for name in cmd.argv.iter().skip(1) {
        if let Some(v) = crate::alias::get(name) {
            io::puts(name);
            io::puts(b" is aliased to '");
            io::puts(v);
            io::puts(b"'\n");
        } else if is_builtin_name(name) {
            io::puts(name);
            io::puts(b" is a shell builtin\n");
        } else if let Some(p) = find_in_path(name) {
            io::puts(name);
            io::puts(b" is ");
            io::puts(&p);
            io::puts(b"\n");
        } else {
            io::puts(b"type: ");
            io::puts(name);
            io::puts(b": not found\n");
            rc = 1;
        }
    }
    rc
}

fn cmd_command(cmd: &Cmd) -> i32 {
    if cmd.argv.len() != 3 || cmd.argv[1] != b"-v" {
        io::puts(b"usage: command -v NAME\n");
        return 2;
    }
    let name = &cmd.argv[2];
    if let Some(v) = crate::alias::get(name) {
        io::puts(v);
        io::puts(b"\n");
        return 0;
    }
    if is_builtin_name(name) {
        io::puts(name);
        io::puts(b"\n");
        return 0;
    }
    if let Some(p) = find_in_path(name) {
        io::puts(&p);
        io::puts(b"\n");
        return 0;
    }
    1
}

fn cmd_read(cmd: &Cmd) -> i32 {
    if cmd.argv.len() < 2 {
        io::puts(b"usage: read VAR...\n");
        return 2;
    }
    let mut line = [0u8; 512];
    let mut n = 0usize;
    loop {
        let mut ch = [0u8; 1];
        let r = unsafe { libc::read(0, ch.as_mut_ptr() as *mut libc::c_void, 1) };
        if r <= 0 {
            if n == 0 {
                return 1;
            }
            break;
        }
        let c = ch[0];
        if c == b'\n' || c == b'\r' {
            break;
        }
        if c == 8 || c == 127 {
            if n > 0 {
                n = utils::prev_char(&line[..n], n);
                if unsafe { libsystem::api::tty_col() } > 0 {
                    io::puts(b"\x08 \x08");
                }
            }
            continue;
        }
        if n < line.len() {
            line[n] = c;
            n += 1;
            if unsafe { libsystem::api::tty_col() } > 0 {
                io::puts(&[c]);
            }
        }
    }
    if unsafe { libsystem::api::tty_col() } > 0 {
        io::puts(b"\r\n");
    }
    if cmd.argv.len() == 2 {
        set_env(&cmd.argv[1], &line[..n]);
    } else {
        let mut start = 0usize;
        let mut vi = 1usize;
        while vi < cmd.argv.len() {
            while start < n && (line[start] == b' ' || line[start] == b'\t') {
                start += 1;
            }
            let mut end = start;
            while end < n && line[end] != b' ' && line[end] != b'\t' {
                end += 1;
            }
            set_env(&cmd.argv[vi], &line[start..end]);
            vi += 1;
            start = end;
        }
    }
    0
}

fn cmd_wait(cmd: &Cmd) -> i32 {
    let mut status = 0i32;
    if cmd.argv.len() > 1 {
        let pid = utils::dec_to_u32(&cmd.argv[1]).unwrap_or(0) as i32;
        let mut st = 0i32;
        if unsafe { libc::waitpid(pid, &mut st, 0) } == pid {
            status = exit_code(st);
        }
        jobs::job_remove(pid as u32);
    } else {
        loop {
            let mut st = 0i32;
            let r = unsafe { libc::waitpid(-1, &mut st, 0) };
            if r <= 0 {
                break;
            }
            status = exit_code(st);
            jobs::job_remove(r as u32);
        }
    }
    status
}

fn cmd_umask(cmd: &Cmd) -> i32 {
    if cmd.argv.len() < 2 {
        let old = unsafe { libc::umask(0) };
        unsafe { libc::umask(old) };
        print_octal(old);
        return 0;
    }
    let mut v = 0u32;
    for &c in &cmd.argv[1] {
        if !(b'0'..=b'7').contains(&c) {
            io::puts(b"umask: invalid octal\n");
            return 2;
        }
        v = v * 8 + (c - b'0') as u32;
    }
    unsafe { libc::umask(v as libc::mode_t) };
    0
}

fn print_octal(v: libc::mode_t) {
    let mut buf = [b'0'; 4];
    let mut x = v as u32 & 0o7777;
    for i in (0..4).rev() {
        buf[i] = b'0' + (x & 7) as u8;
        x >>= 3;
    }
    io::puts(&buf);
    io::puts(b"\n");
}

const DIRS_MAX: usize = 16;
static mut DIR_STACK: [[u8; PATH_MAX]; DIRS_MAX] = [[0u8; PATH_MAX]; DIRS_MAX];
static mut DIR_LENS: [usize; DIRS_MAX] = [0usize; DIRS_MAX];
static mut DIR_DEPTH: usize = 0;

fn push_dir(path: &[u8]) {
    if unsafe { DIR_DEPTH } >= DIRS_MAX {
        return;
    }
    unsafe {
        let d = DIR_DEPTH;
        let n = path.len().min(PATH_MAX - 1);
        DIR_STACK[d][..n].copy_from_slice(&path[..n]);
        DIR_LENS[d] = n;
        DIR_DEPTH += 1;
    }
}

fn chdir_to(path: &[u8]) -> bool {
    let mut z = [0u8; PATH_MAX];
    utils::copy_cstr(path, &mut z);
    unsafe { libc::chdir(z.as_ptr() as *const libc::c_char) == 0 }
}

fn print_dirs() {
    let cwd = get_cwd();
    io::puts(&cwd);
    unsafe {
        let mut i = DIR_DEPTH;
        while i > 0 {
            i -= 1;
            io::puts(b" ");
            io::puts(&DIR_STACK[i][..DIR_LENS[i]]);
        }
    }
    io::puts(b"\n");
}

fn cmd_pushd(cmd: &Cmd) -> i32 {
    let cwd = get_cwd();
    if cmd.argv.len() < 2 {
        // 无参数:交换当前目录与栈顶
        unsafe {
            if DIR_DEPTH == 0 {
                io::puts(b"pushd: no other directory\n");
                return 1;
            }
            let i = DIR_DEPTH - 1;
            let mut old = [0u8; PATH_MAX];
            let n = DIR_LENS[i];
            old[..n].copy_from_slice(&DIR_STACK[i][..n]);
            if !chdir_to(&old[..n]) {
                io::puts(b"pushd: cannot change directory\n");
                return 1;
            }
            let m = cwd.len().min(PATH_MAX - 1);
            DIR_STACK[i][..m].copy_from_slice(&cwd[..m]);
            DIR_LENS[i] = m;
        }
    } else {
        let target = &cmd.argv[1];
        if !chdir_to(target) {
            io::puts(b"pushd: cannot change directory\n");
            return 1;
        }
        push_dir(&cwd);
    }
    print_dirs();
    0
}

fn cmd_popd(_cmd: &Cmd) -> i32 {
    unsafe {
        if DIR_DEPTH == 0 {
            io::puts(b"popd: directory stack empty\n");
            return 1;
        }
        let i = DIR_DEPTH - 1;
        let mut old = [0u8; PATH_MAX];
        let n = DIR_LENS[i];
        old[..n].copy_from_slice(&DIR_STACK[i][..n]);
        if !chdir_to(&old[..n]) {
            io::puts(b"popd: cannot change directory\n");
            return 1;
        }
        DIR_DEPTH -= 1;
    }
    print_dirs();
    0
}

fn cmd_dirs() -> i32 {
    print_dirs();
    0
}

fn cmd_eval(cmd: &Cmd) -> i32 {
    if cmd.argv.len() < 2 {
        return 0;
    }
    let mut buf = [0u8; 1024];
    let mut n = 0usize;
    for arg in cmd.argv.iter().skip(1) {
        if n > 0 && n < buf.len() {
            buf[n] = b' ';
            n += 1;
        }
        let c = arg.len().min(buf.len() - n);
        buf[n..n + c].copy_from_slice(&arg[..c]);
        n += c;
    }
    // eval 的参数已在命令行展开中处理过一轮;parse_and_run 会再展开一轮,
    // 与 POSIX 的"eval 执行前重新展开"语义一致(不要在这里再展开一次)。
    parse_and_run(&buf[..n]);
    0
}

fn cmd_source(cmd: &Cmd) -> i32 {
    if cmd.argv.len() < 2 {
        io::puts(b"usage: source FILE [args...] (also `. FILE`)\n");
        return 2;
    }
    let path = &cmd.argv[1];
    let Some(data) = crate::script::read_script_file(path) else {
        io::eputs(b"sh: cannot open script: ");
        io::eputs(path);
        io::eputs(b"\n");
        return 1;
    };
    let args: Vec<Vec<u8>> = cmd.argv.iter().skip(2).cloned().collect();
    crate::script::run_source_bytes(path, &data, &args)
}

fn cmd_exec(cmd: &Cmd) -> i32 {
    if cmd.argv.len() < 2 {
        io::puts(b"usage: exec CMD [args]\n");
        return 2;
    }
    let mut c = cmd.clone();
    c.argv.remove(0);
    execute::exec_replace(&c)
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

fn cmd_history_args(cmd: &Cmd) -> i32 {
    if cmd.argv.len() > 1 {
        if cmd.argv[1] == b"-c" {
            history::hist_clear();
            return 0;
        }
        if cmd.argv[1] == b"-w" || cmd.argv[1] == b"-a" {
            history::hist_flush();
            return 0;
        }
    }
    cmd_history();
    0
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
    io::puts(b"\n  FormaOS Shell v0.20\n  ==========================================\n\n  BUILTIN COMMANDS\n  ------------------------------------------\n  cd [dir]         Change directory (default: HOME)\n  pwd              Print working directory\n  true / false     No-op success / failure (also `:`)\n  export KEY=VAL   Set environment variable\n  unset KEY        Unset environment variable\n  env              List all environment variables\n  mkdir <dir>      Create directory\n  rmdir <dir>      Remove empty directory\n  chmod <m> <f>    Change file permission bits\n  history [-c|-w]  Show history (-c clear, -w flush to HISTFILE)\n  jobs             List background jobs\n  fg [n] / bg [n]  Resume job (default: last job)\n  kill [-SIG|-l]   Send signal / list signals (target pid or %job)\n  run <prog>       Run program in background (alias of prog &)\n  alias [n=v]      Define/list aliases\n  unalias n|-a     Remove alias(es)\n  trap 'cmd' SIG   Run cmds on signal traps (EXIT INT TERM HUP USR1 USR2 ...)\n  local NAME=VALUE Declare function-local variable\n  fontsize [0-4]   Console font scale (0 = boot default)\n  hostname [NAME]  Show/set hostname (persisted)\n  timezone [SPEC]  Show/set timezone (UTC, UTC+8, Asia/Shanghai)\n  mouse [on|off]   Terminal mouse/pointer (default on)\n  clipboard [set TEXT|clear|list|get N|history on|off|clear]  Internal clipboard/history\n  set [-o opt]     Show/set options (pipefail errexit xtrace noclobber)\n  type NAME        Show how NAME would be resolved\n  command -v NAME  Print resolution of NAME\n  read VAR...      Read a line into shell variables\n  wait [pid]       Wait for background job(s)\n  umask [octal]    Show/set file creation mask\n  pushd/popd/dirs  Directory stack\n  eval STR         Re-parse and run STR\n  source FILE      Execute FILE in this shell (also `. FILE`)\n  exec CMD [args]  Replace shell with CMD\n  help             Show this help\n  exit             Exit shell\n  poweroff         Shut down system (ACPI S5)\n  reboot           Reset the system (ACPI/PCI/8042 fallbacks)\n\n  SYNTAX\n  ------------------------------------------\n  cmd > f / >> f   Redirect stdout (truncate / append)\n  cmd < f          Redirect stdin\n  a | b | c        Pipeline\n  a ; b            Sequential\n  a && b / a || b  Conditional (by exit status)\n  cmd &            Run in background\n  'str' / \"str\"    Quoted argument (spaces kept)\n  ~  ~/path        HOME expansion\n  * ?              Glob expansion\n  $?               Exit status of previous command\n\n  LINE EDITING\n  ------------------------------------------\n  Left/Right       Move cursor\n  Up/Down          Browse history (PgUp/PgDn: jump 5)\n  Shift+Up/Down    Scroll console view by one line\n  Shift+PgUp/PgDn  Scroll console view by one page\n  Home/End         Jump to line start/end\n  Delete           Delete char at cursor\n  Tab              Auto-complete command or path\n  Ctrl+A/E         Line start / end\n  Ctrl+K/U         Kill to end / clear line\n  Ctrl+W           Delete previous word\n  Ctrl+L           Clear screen\n  Ctrl+R           Reverse history search\n  Ctrl+C           Cancel current line\n  Paste            Bracketed paste inserts text literally\n\n  HISTORY\n  ------------------------------------------\n  !!               Repeat last command\n  !n / !prefix     Re-run history entry n / most recent matching prefix\n  !$  !:n  !:*     Last word / word n / all args of last command\n  ^old^new         Replace old with new in the last command\n  !!:s/old/new/    Substitute (first match) in last command\n\n  ENVIRONMENT\n  ------------------------------------------\n  FORMA_LIVE_HIGHLIGHT=1  Enable live syntax highlighting (default off)\n\n");
}
