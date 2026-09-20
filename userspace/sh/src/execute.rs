use crate::{command::Cmd, config::PATH_MAX, jobs, utils};
use crate::io;
use libc;

pub(crate) fn exec_with_redirect(cmd: &Cmd, auto_bin: bool) {
    let tok = cmd.argv[0]; let mut path = [0u8; PATH_MAX];
    if auto_bin { make_bin_path(tok, &mut path); } else { utils::copy_cstr(tok, &mut path); }
    let mut argstore = [0u8; 512]; let mut argptrs = [0u64; 17]; let mut nargs = 0usize; let mut used = 0usize;
    argptrs[nargs] = path.as_ptr() as u64; nargs += 1;
    for i in 1..cmd.argc { if nargs >= 16 { break; } let t = cmd.argv[i]; let n = t.len().min(512 - used - 1); argstore[used..used + n].copy_from_slice(&t[..n]); argstore[used + n] = 0; argptrs[nargs] = argstore[used..].as_ptr() as u64; nargs += 1; used += n + 1; }
    argptrs[nargs] = 0;
    let pid = unsafe { libc::fork() };
    if pid == 0 {
        // 子：自成进程组（作业控制）
        let _ = unsafe { libc::setpgid(0, 0) };
        setup_redirect(cmd.stdin, cmd.stdout, cmd.append);
        if unsafe { libc::execve(path.as_ptr() as *const libc::c_char, argptrs.as_ptr() as *const *const libc::c_char, core::ptr::null()) } < 0 {
            io::puts(b"sh: command not found: ");
            io::puts(tok);
            io::puts(b"\n");
        }
        unsafe { libc::exit(127) };
    }
    else if pid > 0 {
        // 父：确保子组 + 设前台 + 阻塞 wait（WUNTRACED：^Z 时返回 stopped）
        let _ = unsafe { libc::setpgid(pid, pid) };
        let sh_pg = unsafe { libc::getpgrp() } as u32;
        let _ = unsafe { libc::tcsetpgrp(0, pid) };
        loop {
            let mut st = 0i32;
            let r = unsafe { libc::waitpid(pid, &mut st, 2) };
            if r == pid as i32 {
                if (st & 0xff) == 0x7f {
                    // ^Z：作业停止 → 登记 + 报告
                    let n = jobs::job_add(pid as u32, pid as u32, tok, false);
                    if let Some(idx) = jobs::job_by_num(n) {
                        jobs::job_set_state(idx, jobs::JS_STOPPED);
                    }
                    io::puts(b"\n[");
                    let mut t = [0u8; 4];
                    let tn = utils::u32_to_dec(n as u32, &mut t);
                    io::puts(&t[..tn]);
                    io::puts(b"]+ Stopped ");
                    io::puts(tok);
                    io::puts(b"\n");
                }
                break;
            }
            break;
        }
        let _ = unsafe { libc::tcsetpgrp(0, sh_pg as i32) };
    }
    else { io::puts(b"fork: failed\n"); }
}

pub(crate) fn exec_background(cmd: &Cmd) {
    let tok = cmd.argv[0]; let mut path = [0u8; PATH_MAX]; make_bin_path(tok, &mut path);
    let mut argstore = [0u8; 512]; let mut argptrs = [0u64; 17]; let mut nargs = 0usize; let mut used = 0usize;
    argptrs[nargs] = path.as_ptr() as u64; nargs += 1;
    for i in 1..cmd.argc { if nargs >= 16 { break; } let t = cmd.argv[i]; let n = t.len().min(512 - used - 1); argstore[used..used + n].copy_from_slice(&t[..n]); argstore[used + n] = 0; argptrs[nargs] = argstore[used..].as_ptr() as u64; nargs += 1; used += n + 1; }
    argptrs[nargs] = 0;
    let pid = unsafe { libc::fork() };
    if pid == 0 {
        let _ = unsafe { libc::setpgid(0, 0) };
        setup_redirect(cmd.stdin, cmd.stdout, cmd.append);
        if unsafe { libc::execve(path.as_ptr() as *const libc::c_char, argptrs.as_ptr() as *const *const libc::c_char, core::ptr::null()) } < 0 { io::puts(b"sh: command not found\n"); }
        unsafe { libc::exit(127) };
    }
    else if pid > 0 {
        let _ = unsafe { libc::setpgid(pid, pid) };
        let n = jobs::job_add(pid as u32, pid as u32, tok, true);
        io::puts(b"[");
        let mut t = [0u8; 4];
        let tn = utils::u32_to_dec(n as u32, &mut t);
        io::puts(&t[..tn]);
        io::puts(b"] ");
        let mut tmp = [0u8; 12];
        let m = utils::u32_to_dec(pid as u32, &mut tmp);
        io::puts(&tmp[..m]);
        io::puts(b"\n");
    } else { io::puts(b"fork: failed\n"); }
}

pub(crate) fn setup_redirect(stdin: Option<&[u8]>, stdout: Option<&[u8]>, append: bool) {
    use libc::{O_APPEND, O_CREAT, O_RDONLY, O_TRUNC, O_WRONLY};
    if let Some(f) = stdin { let mut buf = [0u8; PATH_MAX]; utils::copy_cstr(f, &mut buf); let fd = unsafe { libc::open(buf.as_ptr() as *const libc::c_char, O_RDONLY) }; if fd >= 0 { unsafe { libc::dup2(fd, 0) }; unsafe { libc::close(fd) }; } }
    if let Some(f) = stdout { let mut buf = [0u8; PATH_MAX]; utils::copy_cstr(f, &mut buf); let flags = if append { O_WRONLY | O_CREAT | O_APPEND } else { O_WRONLY | O_CREAT | O_TRUNC }; let fd = unsafe { libc::open(buf.as_ptr() as *const libc::c_char, flags) }; if fd >= 0 { unsafe { libc::dup2(fd, 1) }; unsafe { libc::close(fd) }; } }
}

pub(crate) fn run_pipe(line: &[u8], p: usize) {
    let left_line = utils::skip_ws(&line[..p]); let right_line = utils::skip_ws(&line[p + 1..]); let mut left = Cmd::empty(); let mut right = Cmd::empty(); crate::command::parse_cmd(left_line, &mut left); crate::command::parse_cmd(right_line, &mut right);
    if left.argc == 0 || right.argc == 0 { io::puts(b"pipe: empty command\n"); return; }
    let mut lp = [0u8; PATH_MAX]; let mut rp = [0u8; PATH_MAX]; make_bin_path(left.argv[0], &mut lp); make_bin_path(right.argv[0], &mut rp);
    let mut fds = [0i32; 2]; if unsafe { libc::pipe(fds.as_mut_ptr()) } < 0 { io::puts(b"pipe: failed\n"); return; }
    let p1 = unsafe { libc::fork() };
    if p1 == 0 { unsafe { libc::dup2(fds[1], 1) }; unsafe { libc::close(fds[0]) }; unsafe { libc::close(fds[1]) }; setup_redirect(left.stdin, None, false); exec_cmd(&lp, &left); unsafe { libc::exit(127) }; }
    let p2 = unsafe { libc::fork() };
    if p2 == 0 { unsafe { libc::dup2(fds[0], 0) }; unsafe { libc::close(fds[0]) }; unsafe { libc::close(fds[1]) }; setup_redirect(None, right.stdout, right.append); exec_cmd(&rp, &right); unsafe { libc::exit(127) }; }
    unsafe { libc::close(fds[0]) }; unsafe { libc::close(fds[1]) }; let mut st = 0i32; unsafe { libc::waitpid(-1, &mut st, 0) }; unsafe { libc::waitpid(-1, &mut st, 0) };
}

fn exec_cmd(path: &[u8], cmd: &Cmd) {
    let mut argstore = [0u8; 512]; let mut argptrs = [0u64; 17]; let mut nargs = 0usize; let mut used = 0usize; argptrs[nargs] = path.as_ptr() as u64; nargs += 1;
    for i in 1..cmd.argc { if nargs >= 16 { break; } let t = cmd.argv[i]; let n = t.len().min(512 - used - 1); argstore[used..used + n].copy_from_slice(&t[..n]); argstore[used + n] = 0; argptrs[nargs] = argstore[used..].as_ptr() as u64; nargs += 1; used += n + 1; }
    argptrs[nargs] = 0; unsafe { libc::execve(path.as_ptr() as *const libc::c_char, argptrs.as_ptr() as *const *const libc::c_char, core::ptr::null()) };
}

fn make_bin_path(tok: &[u8], out: &mut [u8; PATH_MAX]) {
    if tok.iter().any(|&c| c == b'/') { utils::copy_cstr(tok, out); return; }
    let mut pathvar = [0u8; 256]; let plen = unsafe { libsystem::forma_api::forma_getenv(b"PATH\0".as_ptr() as *const libc::c_char, pathvar.as_mut_ptr() as *mut libc::c_char, pathvar.len()) };
    if plen > 0 { let path = &pathvar[..plen as usize]; let mut start = 0usize; let mut i = 0usize; loop { let at_end = i >= path.len(); if at_end || path[i] == b':' { let dir = &path[start..i]; if !dir.is_empty() { build_path(dir, tok, out); if probe_exists(out) { return; } } if at_end { break; } start = i + 1; } i += 1; } }
    // init seeds PATH from the image manifest. With no PATH, leave `out`
    // empty so exec reports the command as unavailable instead of searching a
    // second, compiled-in directory.
}

fn build_path(dir: &[u8], tok: &[u8], out: &mut [u8; PATH_MAX]) { let mut p = 0usize; let dn = dir.len().min(PATH_MAX - 2); out[..dn].copy_from_slice(&dir[..dn]); p += dn; if p == 0 || out[p - 1] != b'/' { out[p] = b'/'; p += 1; } let tn = tok.len().min(PATH_MAX - p - 1); out[p..p + tn].copy_from_slice(&tok[..tn]); p += tn; out[p] = 0; }
fn probe_exists(path: &[u8]) -> bool { let fd = unsafe { libc::open(path.as_ptr() as *const libc::c_char, libc::O_RDONLY) }; if fd >= 0 { unsafe { libc::close(fd) }; true } else { false } }
