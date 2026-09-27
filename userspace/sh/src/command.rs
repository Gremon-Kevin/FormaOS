use crate::{config::{CWD_MAX, HIST_LEN, HIST_MAX, PATH_MAX}, execute, history, utils};
use crate::jobs;
use crate::io;
use libc;

pub(crate) struct Cmd<'a> {
    pub(crate) argv: [&'a [u8]; 16], pub(crate) argc: usize,
    pub(crate) stdin: Option<&'a [u8]>, pub(crate) stdout: Option<&'a [u8]>, pub(crate) append: bool,
}
impl<'a> Cmd<'a> { pub(crate) fn empty() -> Self { Cmd { argv: [b""; 16], argc: 0, stdin: None, stdout: None, append: false } } }

pub(crate) fn parse_and_run(line: &[u8]) {
    let line = utils::skip_ws(line); if line.is_empty() { return; }
    if let Some(p) = find_pipe(line) { execute::run_pipe(line, p); return; }
    let mut cmd = Cmd::empty(); parse_cmd(line, &mut cmd); if cmd.argc == 0 { return; }
    match cmd.argv[0] {
        b"exit" => unsafe { libc::exit(0) }, b"poweroff" => unsafe { libc::poweroff() },
        b"cd" => { let path = if cmd.argc >= 2 { cmd.argv[1] } else { b"/" }; let mut buf = [0u8; PATH_MAX]; utils::copy_cstr(path, &mut buf); if unsafe { libc::chdir(buf.as_ptr() as *const libc::c_char) } < 0 { let e = unsafe { *libc::__errno_location() }; io::puts(match e { libc::EACCES => b"cd: permission denied\n", libc::ENOTDIR => b"cd: not a directory\n", _ => b"cd: no such directory\n" }); } }
        b"pwd" => cmd_pwd(), b"export" => cmd_export(&cmd), b"unset" => cmd_unset(&cmd), b"env" => cmd_env(), b"system-write" => cmd_system_write(&cmd),
        b"mkdir" => { if cmd.argc < 2 { io::puts(b"usage: mkdir <dir>\n"); return; } let mut buf = [0u8; PATH_MAX]; utils::copy_cstr(cmd.argv[1], &mut buf); if unsafe { libc::mkdir(buf.as_ptr() as *const libc::c_char, 0o755) } < 0 { io::puts(b"mkdir: failed\n"); } }
        b"chmod" => cmd_chmod(&cmd),
        b"rmdir" => { if cmd.argc < 2 { io::puts(b"usage: rmdir <dir>\n"); return; } let mut buf = [0u8; PATH_MAX]; utils::copy_cstr(cmd.argv[1], &mut buf); if unsafe { libc::rmdir(buf.as_ptr() as *const libc::c_char) } < 0 { io::puts(b"rmdir: failed\n"); } }
        b"help" => cmd_help(), b"history" => cmd_history(),
        b"jobs" => { jobs::job_print(); }
        b"fg" => {
            if cmd.argc < 2 { io::puts(b"usage: fg <job>
"); }
            else { cmd_fg_bg(cmd.argv[1], false); }
        }
        b"bg" => {
            if cmd.argc < 2 { io::puts(b"usage: bg <job>
"); }
            else { cmd_fg_bg(cmd.argv[1], true); }
        }
        b"kill" => {
            if cmd.argc < 2 { io::puts(b"usage: kill <pid> [sig]\n"); }
            else {
                let pid = utils::dec_to_u32(cmd.argv[1]).unwrap_or(u32::MAX);
                let sig = if cmd.argc >= 3 { utils::dec_to_u32(cmd.argv[2]).unwrap_or(15) } else { 15 };
                if unsafe { libc::kill(pid as i32, sig as i32) } < 0 { io::puts(b"kill: failed\n"); }
            }
        }
        b"run" => { let mut bg = Cmd::empty(); bg.argc = cmd.argc.saturating_sub(1); for i in 0..bg.argc { bg.argv[i] = cmd.argv[i + 1]; } bg.stdin = cmd.stdin; bg.stdout = cmd.stdout; bg.append = cmd.append; if bg.argc == 0 { io::puts(b"usage: run <prog> [args]\n"); } else { execute::exec_background(&bg); } }
        _ => execute::exec_with_redirect(&cmd, true),
    }
}

fn cmd_pwd() { let mut buf = [0u8; CWD_MAX]; unsafe { libc::getcwd(buf.as_mut_ptr() as *mut libc::c_char, buf.len()) }; io::puts(utils::cstr(&buf)); io::puts(b"\n"); }
fn cmd_system_write(cmd: &Cmd) {
    let enable = if cmd.argc >= 2 && cmd.argv[1] == b"on" {
        true
    } else if cmd.argc >= 2 && cmd.argv[1] == b"off" {
        false
    } else {
        io::puts(b"usage: system-write <on|off>\n");
        return;
    };
    if unsafe { libsystem::forma_api::system_write(enable as libc::c_int) } < 0 { io::puts(b"system-write: root required\n"); }
}
fn cmd_chmod(cmd: &Cmd) {
    if cmd.argc < 3 { io::puts(b"usage: chmod <mode> <file>\n"); return; }
    let mode = parse_octal(cmd.argv[1]);
    if mode > 0o7777 { io::puts(b"chmod: invalid mode\n"); return; }
    let mut path = [0u8; PATH_MAX];
    utils::copy_cstr(cmd.argv[2], &mut path);
    if unsafe { libc::chmod(path.as_ptr() as *const libc::c_char, mode as libc::mode_t) } < 0 { io::puts(b"chmod: failed\n"); }
}

/// fg/bg 内建：按作业号恢复作业（SIGCONT），fg 还接管前台并阻塞等待。
fn cmd_fg_bg(arg: &[u8], is_bg: bool) {
    let num = match utils::dec_to_u32(arg) {
        Some(n) => n as usize,
        None => { io::puts(b"fg/bg: bad job number\n"); return; }
    };
    let idx = match jobs::job_by_num(num) {
        Some(i) => i,
        None => { io::puts(b"fg/bg: no such job\n"); return; }
    };
    let pid = jobs::job_pid(idx);
    let pgid = jobs::job_pgid(idx);
    if jobs::job_done(idx) {
        io::puts(b"fg/bg: job already done\n");
        return;
    }
    if is_bg {
        // bg：仅 SIGCONT
        let _ = unsafe { libc::kill(-(pgid as i32), 18) }; // SIGCONT
        jobs::job_set_state(idx, jobs::JS_RUNNING);
        return;
    }
    // fg：SIGCONT + 前台接管 + 阻塞等待
    let sh_pg = unsafe { libc::getpgrp() } as u32;
    let _ = unsafe { libc::tcsetpgrp(0, pgid as i32) };
    let _ = unsafe { libc::kill(-(pgid as i32), 18) };
    loop {
        let mut st = 0i32;
        let r = unsafe { libc::waitpid(pid as i32, &mut st, 2) };
        if r == pid as i32 {
            if (st & 0xff) == 0x7f {
                // 又停了：保留作业
                jobs::job_set_state(idx, jobs::JS_STOPPED);
                let (cmd, n) = jobs::job_cmd(idx);
                io::puts(b"\n[");
                let mut t = [0u8; 4];
                let tn = utils::u32_to_dec(num as u32, &mut t);
                io::puts(&t[..tn]);
                io::puts(b"]+ Stopped ");
                io::puts(&cmd[..n]);
                io::puts(b"\n");
            } else {
                // 退出：移除作业
                jobs::job_remove(pid);
            }
            break;
        }
        break;
    }
    let _ = unsafe { libc::tcsetpgrp(0, sh_pg as i32) };
}

fn parse_octal(s: &[u8]) -> u32 {
    let mut n = 0u32;
    for &c in s {
        if c == 0 { break; }
        if !(b'0'..=b'7').contains(&c) { return 0o10000; }
        n = (n << 3) | (c - b'0') as u32;
    }
    n
}
fn cmd_export(cmd: &Cmd) { if cmd.argc < 2 { cmd_env(); return; } for i in 1..cmd.argc { let arg = cmd.argv[i]; if let Some(eq) = arg.iter().position(|&b| b == b'=') { let mut kbuf = [0u8; 64]; let mut vbuf = [0u8; 256]; utils::copy_cstr(&arg[..eq], &mut kbuf); utils::copy_cstr(&arg[eq + 1..], &mut vbuf); if unsafe { libc::setenv(kbuf.as_ptr() as *const libc::c_char, vbuf.as_ptr() as *const libc::c_char, 1) } < 0 { io::puts(b"export: failed (env full)\n"); } } } }
fn cmd_unset(cmd: &Cmd) { if cmd.argc < 2 { io::puts(b"usage: unset VAR...\n"); return; } for i in 1..cmd.argc { let mut key = [0u8; 64]; utils::copy_cstr(cmd.argv[i], &mut key); unsafe { libc::unsetenv(key.as_ptr() as *const libc::c_char) }; } }
fn cmd_env() { let mut block = [0u8; 256]; let n = unsafe { libsystem::forma_api::forma_getenv(b"\0".as_ptr() as *const libc::c_char, block.as_mut_ptr() as *mut libc::c_char, block.len()) }; if n <= 0 { return; } let data = &block[..n as usize]; let mut start = 0usize; for i in 0..data.len() { if data[i] == 0 { if i > start { io::puts(&data[start..i]); io::puts(b"\n"); } start = i + 1; } } if start < data.len() { io::puts(&data[start..]); io::puts(b"\n"); } }
fn cmd_history() { let cnt = history::hist_count().min(HIST_MAX); let show = cnt.min(20); for i in (0..show).rev() { let mut tmp = [0u8; HIST_LEN]; let n = history::hist_get(i, &mut tmp); if n == 0 { continue; } let mut nb = [0u8; 8]; let nn = utils::u32_to_dec((show - i) as u32, &mut nb); io::puts(&nb[..nn]); io::puts(b"  "); io::puts(&tmp[..n]); io::puts(b"\n"); } }

fn cmd_help() {
    io::puts(b"  chmod <mode> <file>  Change file permission bits\n");
    io::puts(b"\n  FormaOS Shell v0.10\n  ==========================================\n\n  BUILTIN COMMANDS\n  ------------------------------------------\n  cd [dir]         Change directory (default: /)\n  pwd              Print working directory\n  export KEY=VAL   Set environment variable\n  unset KEY        Unset environment variable\n  env              List all environment variables\n  mkdir <dir>      Create directory\n  rmdir <dir>      Remove empty directory\n  history          Show command history\n  run <prog>       Run program in background\n  help             Show this help\n  exit             Exit shell\n  poweroff         Shut down system (ACPI S5)\n\n  EXTERNAL COMMANDS  (searched in $PATH, default /bin/)\n  ------------------------------------------\n  ls [dir]         List directory contents\n  cat [file]       Print file (stdin if no arg)\n  echo [args]      Print arguments\n  touch <file>     Create empty file\n  cp <src> <dst>   Copy file\n  mv <src> <dst>   Move / rename file\n  rm <file>        Remove file\n  head [-n N] <f>  Print first N lines (default 10)\n  tail [-n N] <f>  Print last N lines (default 10)\n  wc [-l|-w|-c] <f>  Count lines/words/bytes\n  grep <pat> [f]   Search for pattern\n  find <dir> <pat> Find files matching pattern\n  sort [file]      Sort lines\n  uniq [file]      Remove duplicate adjacent lines\n  cut -d D -f N    Cut fields by delimiter\n  ps               List running processes\n  kill <pid> [sig] Send signal to process (default 15)\n  sleep <secs>     Sleep for N seconds\n  uname            Print system name\n  date             Print current date/time\n  df               Show disk usage\n  du <file>        Show file/dir size\n  edit <file>      Open text editor\n\n  I/O REDIRECTION & PIPES\n  ------------------------------------------\n  cmd > file       Redirect stdout (overwrite)\n  cmd >> file      Redirect stdout (append)\n  cmd < file       Redirect stdin from file\n  cmd1 | cmd2      Pipe stdout to stdin\n\n  LINE EDITING\n  ------------------------------------------\n  Left/Right       Move cursor\n  Up/Down          Browse command history\n  Tab              Auto-complete command or path\n  Home/End         Jump to line start/end\n  Delete           Delete char at cursor\n  Backspace        Delete char before cursor\n  Ctrl+A/E         Line start / end\n  Ctrl+K/U         Kill to end / kill to line start\n  Ctrl+L           Clear screen\n  Ctrl+C           Cancel current line\n\n");
}

pub(crate) fn parse_cmd<'a>(line: &'a [u8], cmd: &mut Cmd<'a>) { let mut s = utils::skip_ws(line); loop { s = utils::skip_ws(s); if s.is_empty() || s[0] == 0 { break; } if s.len() >= 2 && s[0] == b'>' && s[1] == b'>' { s = utils::skip_ws(&s[2..]); let (tok, rest) = next_tok_plain(s); if !tok.is_empty() { cmd.stdout = Some(tok); cmd.append = true; } s = rest; continue; } if s[0] == b'>' { s = utils::skip_ws(&s[1..]); let (tok, rest) = next_tok_plain(s); if !tok.is_empty() { cmd.stdout = Some(tok); cmd.append = false; } s = rest; continue; } if s[0] == b'<' { s = utils::skip_ws(&s[1..]); let (tok, rest) = next_tok_plain(s); if !tok.is_empty() { cmd.stdin = Some(tok); } s = rest; continue; } let (tok, rest) = next_tok_redirect(s); if tok.is_empty() { break; } if cmd.argc < 16 { cmd.argv[cmd.argc] = tok; cmd.argc += 1; } s = rest; } }
fn next_tok_redirect(s: &[u8]) -> (&[u8], &[u8]) { let s = utils::skip_ws(s); let e = s.iter().position(|&c| c == b' ' || c == b'\t' || c == 0 || c == b'>' || c == b'<').unwrap_or(s.len()); (&s[..e], &s[e..]) }
fn next_tok_plain(s: &[u8]) -> (&[u8], &[u8]) { let s = utils::skip_ws(s); let e = s.iter().position(|&c| c == b' ' || c == b'\t' || c == 0).unwrap_or(s.len()); (&s[..e], &s[e..]) }
pub(crate) fn find_pipe(s: &[u8]) -> Option<usize> { s.iter().position(|&c| c == b'|') }
