// sh 执行层:外部命令执行、多级管道、后台作业、退出码回传。
use crate::command::exit_code;
use crate::command::Cmd;
use crate::config::PATH_MAX;
use crate::jobs;
use crate::utils;
use crate::io;
use libc;

/// 构造 execve 的 argv。返回 (path, store, ptrs)。
/// ptrs 指向 store 内部、path 单独持有:调用方必须在 execve 返回前
/// 同时持有三者。旧版把 store 作为局部变量在 return 时释放,argv[1..]
/// 全部悬垂(指向分配器空闲链表垃圾)——外部命令收到乱码参数,
/// 这正是"输入乱码"假象的真凶。store 同时按精确容量 reserve:
/// 逐参数 push 的指针在 realloc 时也会悬垂。
fn build_args(cmd: &Cmd) -> (Vec<u8>, Vec<u8>, Vec<*const libc::c_char>) {
    let path = bin_path(&cmd.argv[0]);
    let total: usize = cmd.argv.iter().skip(1).map(|a| a.len() + 1).sum();
    let mut store: Vec<u8> = Vec::with_capacity(total);
    let mut ptrs: Vec<*const libc::c_char> = Vec::with_capacity(cmd.argv.len() + 1);
    ptrs.push(path.as_ptr() as *const libc::c_char);
    for arg in cmd.argv.iter().skip(1) {
        let base = store.len();
        store.extend_from_slice(arg);
        store.push(0);
        ptrs.push(unsafe { store.as_ptr().add(base) } as *const libc::c_char);
    }
    ptrs.push(core::ptr::null());
    (path, store, ptrs)
}

/// PATH 查找:含 / 直接用;否则逐 PATH 目录探测。
fn bin_path(tok: &[u8]) -> Vec<u8> {
    if tok.iter().any(|&c| c == b'/') {
        let mut out = tok.to_vec();
        out.push(0);
        return out;
    }
    let mut pathvar = [0u8; 256];
    let plen = unsafe {
        libsystem::api::getenv_raw(b"PATH\0".as_ptr() as *const libc::c_char, pathvar.as_mut_ptr() as *mut libc::c_char, pathvar.len())
    };
    if plen > 0 {
        let path = &pathvar[..plen as usize];
        let mut start = 0usize;
        let mut i = 0usize;
        loop {
            let at_end = i >= path.len();
            if at_end || path[i] == b':' {
                let dir = &path[start..i];
                if !dir.is_empty() {
                    let mut cand = dir.to_vec();
                    if cand.last() != Some(&b'/') {
                        cand.push(b'/');
                    }
                    cand.extend_from_slice(tok);
                    cand.push(0);
                    if probe_exists(&cand) {
                        return cand;
                    }
                }
                if at_end {
                    break;
                }
                start = i + 1;
            }
            i += 1;
        }
    }
    // 未找到:返回空串,execve 必败,调用方报 command not found。
    Vec::new()
}

fn probe_exists(path: &[u8]) -> bool {
    let fd = unsafe { libc::open(path.as_ptr() as *const libc::c_char, libc::O_RDONLY) };
    if fd >= 0 {
        unsafe { libc::close(fd) };
        true
    } else {
        false
    }
}

/// 子进程公共路径:设进程组、接管已打开的重定向 fd、execve。
/// 禁止任何文件系统操作:fork 出的子进程持有 COW 的文件系统状态
/// 副本,子进程里 open/create 会以陈旧分配器视图写盘(块别名),
/// 踩坏父进程后续的解析——重定向文件必须由父进程先打开。
fn exec_child(
    pathz: &[u8],
    _store: &[u8],
    argptrs: &[*const libc::c_char],
    cmd: &Cmd,
    r_in: Option<i32>,
    r_out: Option<i32>,
    r_err: Option<i32>,
) -> ! {
    let _ = unsafe { libc::setpgid(0, 0) };
    for (fd, src) in [(0, r_in), (1, r_out), (2, r_err)] {
        if let Some(s) = src {
            unsafe { libc::dup2(s, fd) };
        }
    }
    // _store 必须活到 execve:argptrs 指向其内部
    if unsafe { libc::execve(pathz.as_ptr() as *const libc::c_char, argptrs.as_ptr() as *const *const libc::c_char, core::ptr::null()) } < 0 {
        let e = unsafe { *libc::__errno_location() };
        io::eputs(b"sh: exec failed (");
        io::print_i32(e);
        io::eputs(b"): ");
        io::eputs(&cmd.argv[0]);
        io::eputs(b"\n");
    }
    unsafe { libc::exit(127) };
}

/// 父进程侧打开重定向文件,返回 (in_fd, out_fd, err_fd)。
/// 重定向的 open 必须发生在 fork 之前:子进程持有 COW 的文件系统
/// 状态副本,子进程里 create 会以陈旧分配器视图写盘(块别名)。
/// 打开一个重定向文件，并保证 fd ≥ 3。
///
/// **为什么必须挪到高位**：`open()` 返回 0/1/2 是可能的（fd 表有空洞时）。
/// 那样重定向文件会占住 shell 自己的 stdio，随后 `close_redirects` 一关，
/// shell 的 fd1 就没了 —— 之后**所有输出（含提示符）都写不出去**。
/// 现场：每次卡死都紧跟在一个带 `> file` 的管道命令之后（bootprobe 卡在
/// `echo ~`、shfeat 卡在 `echo "a b  c" | wc -w` 之后的命令），屏幕停在上
/// 一条命令的回显上，串口再无任何字节。与 `login` 的 dup2(x,x) 是同一类 bug。
fn open_high(path: &[u8], flags: i32) -> i32 {
    let mut fd = unsafe { libc::open(path.as_ptr() as *const libc::c_char, flags) };
    if fd < 0 {
        return fd;
    }
    if fd < 3 {
        let hi = unsafe { libc::fcntl(fd, libc::F_DUPFD, 3) };
        if hi >= 3 {
            unsafe { libc::close(fd) };
            fd = hi;
        }
    }
    fd
}

fn open_redirects(cmd: &Cmd) -> (Option<i32>, Option<i32>, Option<i32>) {
    use libc::{O_APPEND, O_CREAT, O_RDONLY, O_TRUNC, O_WRONLY};
    let mut r_in = None;
    let mut r_out = None;
    let mut r_err = None;
    if let Some(f) = &cmd.stdin {
        let mut buf = [0u8; PATH_MAX];
        utils::copy_cstr(f, &mut buf);
        let fd = open_high(&buf, O_RDONLY);
        if fd >= 0 {
            r_in = Some(fd);
        } else {
            io::puts(b"sh: cannot open input file\n");
        }
    }
    if let Some(f) = &cmd.stdout {
        let mut buf = [0u8; PATH_MAX];
        utils::copy_cstr(f, &mut buf);
        let flags = if cmd.append { O_WRONLY | O_CREAT | O_APPEND } else { O_WRONLY | O_CREAT | O_TRUNC };
        let fd = open_high(&buf, flags);
        if fd >= 0 {
            r_out = Some(fd);
        } else {
            io::puts(b"sh: cannot open output file\n");
        }
    }
    if let Some(f) = &cmd.stderr {
        let mut buf = [0u8; PATH_MAX];
        utils::copy_cstr(f, &mut buf);
        let fd = open_high(&buf, O_WRONLY | O_CREAT | O_TRUNC);
        if fd >= 0 {
            r_err = Some(fd);
        } else {
            io::puts(b"sh: cannot open error file\n");
        }
    }
    (r_in, r_out, r_err)
}

fn close_redirects(r: &(Option<i32>, Option<i32>, Option<i32>)) {
    for fd in [r.0, r.1, r.2].into_iter().flatten() {
        unsafe { libc::close(fd) };
    }
}

/// 前台单命令:阻塞等待,返回退出码。
pub(crate) fn exec_foreground(cmd: &Cmd) -> i32 {
    // 只算一次 argv（此前父进程算一次、子进程再算一次，子进程里还会
    // 重新探测 PATH；现在连同 exec 用的指针一起传给子进程）。
    let (path, store, ptrs) = build_args(cmd);
    if path.is_empty() || !probe_exists(&path) {
        io::eputs(b"sh: command not found: ");
        io::eputs(&cmd.argv[0]);
        io::eputs(b"\n");
        return 127;
    }
    let redir = open_redirects(cmd);
    let pid = unsafe { libc::fork() };
    if pid == 0 {
        exec_child(&path, &store, &ptrs, cmd, redir.0, redir.1, redir.2);
    } else if pid > 0 {
        close_redirects(&redir);
        let _ = unsafe { libc::setpgid(pid, pid) };
        let sh_pg = unsafe { libc::getpgrp() } as u32;
        let _ = unsafe { libc::tcsetpgrp(0, pid) };
        let saved_tio = utils::termios_cook_for_child();
        let mut st = 0i32;
        let r = unsafe { libc::waitpid(pid, &mut st, 2) };
        let mut status = 0i32;
        if r == pid {
            if (st & 0xff) == 0x7f {
                // ^Z：作业停止 → 登记 + 报告
                let n = jobs::job_add(pid as u32, pid as u32, &cmd.argv[0], false);
                if let Some(idx) = jobs::job_by_num(n) {
                    jobs::job_set_state(idx, jobs::JS_STOPPED);
                }
                io::puts(b"\n[");
                let mut t = [0u8; 4];
                let tn = utils::u32_to_dec(n as u32, &mut t);
                io::puts(&t[..tn]);
                io::puts(b"]+ Stopped ");
                io::puts(&cmd.argv[0]);
                io::puts(b"\n");
            }
            status = exit_code(st);
        }
        utils::termios_restore(&saved_tio);
        let _ = unsafe { libc::tcsetpgrp(0, sh_pg as i32) };
        status
    } else {
        io::eputs(b"fork: failed\n");
        1
    }
}

/// 后台单命令:登记作业,立即返回。
pub(crate) fn exec_background(cmd: &Cmd) {
    let (path, store, ptrs) = build_args(cmd);
    if path.is_empty() || !probe_exists(&path) {
        io::eputs(b"sh: command not found: ");
        io::eputs(&cmd.argv[0]);
        io::eputs(b"\n");
        return;
    }
    let redir = open_redirects(cmd);
    let pid = unsafe { libc::fork() };
    if pid == 0 {
        exec_child(&path, &store, &ptrs, cmd, redir.0, redir.1, redir.2);
    } else if pid > 0 {
        close_redirects(&redir);
        let _ = unsafe { libc::setpgid(pid, pid) };
        let n = jobs::job_add(pid as u32, pid as u32, &cmd.argv[0], true);
        io::puts(b"[");
        let mut t = [0u8; 4];
        let tn = utils::u32_to_dec(n as u32, &mut t);
        io::puts(&t[..tn]);
        io::puts(b"] ");
        let mut tmp = [0u8; 12];
        let m = utils::u32_to_dec(pid as u32, &mut tmp);
        io::puts(&tmp[..m]);
        io::puts(b"\n");
    } else {
        io::eputs(b"fork: failed\n");
    }
}

/// 多级管道:N 段命令,N-1 条 pipe;返回最后一段的退出码。
/// background=true 时整体包一层 fork(作业 = 包裹进程),父立即返回 0。
pub(crate) fn run_pipeline(stages: &[Cmd], background: bool) -> i32 {
    if stages.is_empty() {
        return 0;
    }
    if background {
        // 重定向文件必须在 fork 之前由父进程打开：heredoc 临时文件在
        // 命令返回后会被 unlink，wrapper 若等到子进程里才 open 就来不及。
        // PATH 探测同理（子进程不做文件系统操作）。
        let redirs: Vec<(Option<i32>, Option<i32>, Option<i32>)> =
            stages.iter().map(open_redirects).collect();
        let args = stages.iter().map(build_args).collect();
        let pid = unsafe { libc::fork() };
        if pid == 0 {
            // 包裹子进程 = 作业进程组的组长；所有 stage 加入这个组，
            // 这样 fg/bg/kill -pgid 能作用到整条管道，而不是只剩 wrapper。
            let _ = unsafe { libc::setpgid(0, 0) };
            let pgid = unsafe { libc::getpgrp() } as u32;
            let st = pipeline_inner(stages, pgid, false, Some(redirs), Some(args));
            unsafe { libc::exit(st) };
        } else if pid > 0 {
            for r in &redirs {
                close_redirects(r);
            }
            let _ = unsafe { libc::setpgid(pid, pid) };
            let n = jobs::job_add(pid as u32, pid as u32, &stages[0].argv[0], true);
            io::puts(b"[");
            let mut t = [0u8; 4];
            let tn = utils::u32_to_dec(n as u32, &mut t);
            io::puts(&t[..tn]);
            io::puts(b"] ");
            let mut tmp = [0u8; 12];
            let m = utils::u32_to_dec(pid as u32, &mut tmp);
            io::puts(&tmp[..m]);
            io::puts(b"\n");
            return 0;
        } else {
            for r in &redirs {
                close_redirects(r);
            }
            io::eputs(b"fork: failed\n");
            return 1;
        }
    }
    // 前台：新进程组以第一段为组长，整条管道共享同一个 pgid。
    pipeline_inner(stages, 0, true, None, None)
}

/// 等待单个 stage 的轮询上限：30s（1500 × 20ms）。
///
/// 旧值是 100 轮（2s），`sleep 5 | cat`、`find / | wc -l` 这类正常命令
/// 会被误杀。保留有界等待是为了自愈（管道阶段可能永远等不到 EOF）；
/// 但不能短到把正常运行当成挂死。
const PIPELINE_STAGE_TIMEOUT_ITERS: u32 = 1500;

fn pipeline_inner(
    stages: &[Cmd],
    pgid: u32,
    foreground: bool,
    preopened: Option<Vec<(Option<i32>, Option<i32>, Option<i32>)>>,
    preargs: Option<Vec<(Vec<u8>, Vec<u8>, Vec<*const libc::c_char>)>>,
) -> i32 {
    let n = stages.len();
    // 预建所有读端
    let mut pipes: Vec<[i32; 2]> = Vec::new();
    for _ in 0..n - 1 {
        let mut fds = [0i32; 2];
        if unsafe { libc::pipe(fds.as_mut_ptr()) } < 0 {
            io::eputs(b"pipe: failed\n");
            return 1;
        }
        pipes.push(fds);
    }
    // 各段重定向文件先在父进程打开(子进程不得写文件系统)
    let redirs: Vec<(Option<i32>, Option<i32>, Option<i32>)> = preopened
        .unwrap_or_else(|| stages.iter().map(open_redirects).collect());
    // PATH 探测/argv 分配也放在 fork 之前（子进程里不再做文件系统操作）。
    let args: Vec<(Vec<u8>, Vec<u8>, Vec<*const libc::c_char>)> =
        preargs.unwrap_or_else(|| stages.iter().map(build_args).collect());
    let mut pids: Vec<i32> = Vec::new();
    let mut group = pgid;
    for (i, cmd) in stages.iter().enumerate() {
        let pid = unsafe { libc::fork() };
        if pid == 0 {
            // 加入管道进程组：第一段自建组（pgid==0），其余加入 group。
            let _ = unsafe { libc::setpgid(0, if group == 0 { 0 } else { group as i32 }) };
            // 本段 stdin/stdout 接管管道
            if i > 0 {
                unsafe { libc::dup2(pipes[i - 1][0], 0) };
            }
            if i + 1 < n {
                unsafe { libc::dup2(pipes[i][1], 1) };
            }
            // 关闭全部 pipe fd(已 dup 的副本除外)
            for (j, p) in pipes.iter().enumerate() {
                if j + 1 != i {
                    unsafe { libc::close(p[0]) };
                }
                if j != i {
                    unsafe { libc::close(p[1]) };
                }
            }
            if let Some(s) = redirs[i].0 { unsafe { libc::dup2(s, 0) }; }
            if let Some(s) = redirs[i].1 { unsafe { libc::dup2(s, 1) }; }
            if let Some(s) = redirs[i].2 { unsafe { libc::dup2(s, 2) }; }
            // dup2 之后原始重定向 fd 不再需要，避免泄漏给程序。
            for r in &redirs {
                close_redirects(r);
            }
            let (pathz, _store, argptrs) = &args[i];
            if unsafe { libc::execve(pathz.as_ptr() as *const libc::c_char, argptrs.as_ptr() as *const *const libc::c_char, core::ptr::null()) } < 0 {
                let e = unsafe { *libc::__errno_location() };
                io::eputs(b"sh: exec failed (");
                io::print_i32(e);
                io::eputs(b"): ");
                io::eputs(&cmd.argv[0]);
                io::eputs(b"\n");
            }
            unsafe { libc::exit(127) };
        } else if pid > 0 {
            if group == 0 {
                group = pid as u32;
            }
            let _ = unsafe { libc::setpgid(pid, group as i32) };
            pids.push(pid);
        } else {
            // fork 失败：**必须把已建的管道端关掉**，否则残留的写端会让
            // 已跑起来的阶段永远等不到 EOF（实测控制台就卡在这里：
            // `echo x | wc -w` 回显后既无输出也无提示符）。
            for p in &pipes {
                unsafe { libc::close(p[0]) };
                unsafe { libc::close(p[1]) };
            }
            for r in &redirs {
                close_redirects(r);
            }
            io::eputs(b"fork: failed\n");
            return 1;
        }
    }
    // 父:关全部 pipe 端与重定向 fd,逐个 wait,取最后一段退出码
    for p in &pipes {
        unsafe { libc::close(p[0]) };
        unsafe { libc::close(p[1]) };
    }
    for r in &redirs {
        close_redirects(r);
    }
    let sh_pg = unsafe { libc::getpgrp() } as u32;
    let saved_tio = if foreground {
        let _ = unsafe { libc::tcsetpgrp(0, group as i32) };
        Some(utils::termios_cook_for_child())
    } else {
        None
    };
    let mut last_status = 0i32;
    let mut timed_out = false;
    let mut stop_registered = false;
    for (i, pid) in pids.iter().enumerate() {
        let mut st = 0i32;
        // **有界等待**（自愈）：管道阶段可能永远等不到 EOF / 不出结果，
        // 阻塞式 waitpid 会把整个会话永久挂死——现象是"命令回显了、既没有
        // 输出也没有提示符"（串口与屏幕内容完全一致，tty 本身没问题）。
        // 这里用 WNOHANG 轮询；30s 仍不退出就报点并 SIGKILL 整个进程组。
        // 注：不能用 std::time::Instant —— 本环境单调时钟不走，基于时间的
        // 超时永远不触发（已实测）；也不能用极小睡眠，调度粒度会把轮数
        // 拖成几分钟，所以取 20ms 一轮。
        let mut iters = 0u32;
        loop {
            // WNOHANG | WUNTRACED：既要非阻塞，又要能看到 ^Z 停止的 stage。
            let r = unsafe { libc::waitpid(*pid, &mut st, 3 /* WNOHANG|WUNTRACED */) };
            if r == *pid || r < 0 {
                if r == *pid {
                    if (st & 0xff) == 0x7f && !stop_registered {
                        // 任意一段被 ^Z 停止：整条管道共享 pgid，登记一次即可。
                        stop_registered = true;
                        let jn = jobs::job_add(*pid as u32, group, &stages[i].argv[0], false);
                        if let Some(idx) = jobs::job_by_num(jn) {
                            jobs::job_set_state(idx, jobs::JS_STOPPED);
                        }
                    }
                    last_status = exit_code(st);
                }
                break;
            }
            iters += 1;
            if iters >= PIPELINE_STAGE_TIMEOUT_ITERS {
                eprintln!(
                    "[sh] pipeline stage timeout: {}",
                    core::str::from_utf8(&stages[i].argv[0]).unwrap_or("?")
                );
                if group != 0 {
                    unsafe { libc::kill(-(group as i32), libc::SIGKILL) };
                } else {
                    unsafe { libc::kill(*pid, libc::SIGKILL) };
                }
                let _ = unsafe { libc::waitpid(*pid, &mut st, 0) };
                timed_out = true;
                break;
            }
            let ts = libc::timespec { tv_sec: 0, tv_nsec: 20_000_000 };
            let _ = unsafe { libc::nanosleep(&ts, core::ptr::null_mut()) };
        }
    }
    if let Some(saved) = saved_tio {
        utils::termios_restore(&saved);
        let _ = unsafe { libc::tcsetpgrp(0, sh_pg as i32) };
    }
    if timed_out { 124 } else { last_status }
}
