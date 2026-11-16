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

/// 文件是否 ELF 可执行(`\x7fELF`)。读失败按"非 ELF"处理。
fn is_elf(path: &[u8]) -> bool {
    let mut z = [0u8; PATH_MAX];
    utils::copy_cstr(path, &mut z);
    let fd = unsafe { libc::open(z.as_ptr() as *const libc::c_char, libc::O_RDONLY) };
    if fd < 0 {
        return false;
    }
    let mut hdr = [0u8; 4];
    let n = unsafe { libc::read(fd, hdr.as_mut_ptr() as *mut libc::c_void, 4) };
    unsafe { libc::close(fd) };
    n == 4 && hdr == *b"\x7fELF"
}

/// command not found + 简单的 PATH 纠错建议(前缀/包含匹配首 2 字符)。
fn report_not_found(name: &[u8]) {
    io::puts(b"sh: command not found: ");
    io::puts(name);
    io::puts(b"\n");
    if let Some(s) = suggest(name) {
        io::puts(b"  did you mean: ");
        io::puts(&s);
        io::puts(b"?\n");
    }
}

fn suggest(name: &[u8]) -> Option<Vec<u8>> {
    if name.len() < 2 {
        return None;
    }
    let mut path = [0u8; PATH_MAX];
    let n = unsafe {
        libsystem::api::getenv_raw(
            b"PATH\0".as_ptr() as *const libc::c_char,
            path.as_mut_ptr() as *mut libc::c_char,
            path.len(),
        )
    };
    if n <= 0 {
        return None;
    }
    let path = &path[..(n as usize).min(path.len())];
    for dir in path.split(|&c| c == b':') {
        if dir.is_empty() {
            continue;
        }
        let mut d = [0u8; PATH_MAX];
        utils::copy_cstr(dir, &mut d);
        let fd = unsafe { libc::open(d.as_ptr() as *const libc::c_char, libc::O_RDONLY) };
        if fd < 0 {
            continue;
        }
        let mut buf = [0u8; 2048];
        loop {
            let nr = unsafe {
                libc::getdents64(fd, buf.as_mut_ptr() as *mut libc::dirent64, buf.len())
            };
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
                    .map(|k| name_start + k)
                    .unwrap_or(off + reclen);
                let cand = &data[name_start..name_end];
                if !cand.is_empty() && cand != b"." && cand != b".." {
                    let prefix = name.len().min(cand.len()).min(2);
                    if prefix >= 2
                        && (cand.starts_with(name) || name.starts_with(cand))
                        && cand[..prefix] == name[..prefix]
                    {
                        let out = cand.to_vec();
                        unsafe { libc::close(fd) };
                        return Some(out);
                    }
                }
                off += reclen;
            }
        }
        unsafe { libc::close(fd) };
    }
    None
}

/// 子进程公共路径:设进程组、接管已打开的重定向 fd、execve。
/// 禁止任何文件系统操作:fork 出的子进程持有 COW 的文件系统状态
/// 副本,子进程里 open/create 会以陈旧分配器视图写盘(块别名),
/// 踩坏父进程后续的解析——重定向文件必须由父进程先打开。
fn exec_child(path: &[u8], cmd: &Cmd, r_in: Option<i32>, r_out: Option<i32>, r_err: Option<i32>) -> ! {
    let _ = unsafe { libc::setpgid(0, 0) };
    for (fd, src) in [(0, r_in), (1, r_out), (2, r_err)] {
        if let Some(s) = src {
            unsafe { libc::dup2(s, fd) };
        }
    }
    let (pathz, _store, argptrs) = build_args(cmd);
    // _store 必须活到 execve:argptrs 指向其内部
    if unsafe { libc::execve(pathz.as_ptr() as *const libc::c_char, argptrs.as_ptr() as *const *const libc::c_char, core::ptr::null()) } < 0 {
        let e = unsafe { *libc::__errno_location() };
        io::puts(b"sh: exec failed (");
        io::print_i32(e);
        io::puts(b"): ");
        io::puts(&cmd.argv[0]);
        io::puts(b"\n");
    }
    unsafe { libc::exit(127) };
}

/// `exec` 内建:用目标程序替换当前 shell(不 fork)。失败返回 127。
pub(crate) fn exec_replace(cmd: &Cmd) -> i32 {
    let (pathz, _store, argptrs) = build_args(cmd);
    if unsafe {
        libc::execve(
            pathz.as_ptr() as *const libc::c_char,
            argptrs.as_ptr() as *const *const libc::c_char,
            core::ptr::null(),
        )
    } < 0
    {
        let e = unsafe { *libc::__errno_location() };
        io::puts(b"exec: failed (");
        io::print_i32(e);
        io::puts(b"): ");
        io::puts(&cmd.argv[0]);
        io::puts(b"\n");
    }
    127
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
        let flags = if cmd.append {
            O_WRONLY | O_CREAT | O_APPEND
        } else if crate::opts::noclobber() {
            // noclobber:`>` 不覆盖已存在文件;`>>` 不受影响。
            O_WRONLY | O_CREAT | libc::O_EXCL
        } else {
            O_WRONLY | O_CREAT | O_TRUNC
        };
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
        let flags = if crate::opts::noclobber() {
            O_WRONLY | O_CREAT | libc::O_EXCL
        } else {
            O_WRONLY | O_CREAT | O_TRUNC
        };
        let fd = open_high(&buf, flags);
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
    let (path, _, _) = build_args(cmd);
    if path.is_empty() || !probe_exists(&path) {
        report_not_found(&cmd.argv[0]);
        return 127;
    }
    // 非 ELF(脚本):在**本进程**按 source 语义执行。理由:子进程只允许
    // 继承已打开的 fd,不允许 create(COW 文件系统视图会写坏盘),而脚本
    // 引擎的 heredoc 要落临时文件。代价是脚本里的变量/cd 留在 shell 里。
    if !is_elf(&path) {
        let args: Vec<Vec<u8>> = cmd.argv.iter().skip(1).cloned().collect();
        return crate::script::run_script(&path, &args);
    }
    let redir = open_redirects(cmd);
    let pid = unsafe { libc::fork() };
    if pid == 0 {
        exec_child(&path, cmd, redir.0, redir.1, redir.2);
    } else if pid > 0 {
        close_redirects(&redir);
        let _ = unsafe { libc::setpgid(pid, pid) };
        let sh_pg = unsafe { libc::getpgrp() } as u32;
        let _ = unsafe { libc::tcsetpgrp(0, pid) };
        let saved_tio = utils::termios_cook_for_child();
        let mut status = 0i32;
        {
            let m = b"[sh] fg: wait\n";
            unsafe { libsystem::api::udrv_dbg_print(m.as_ptr(), m.len() as u32) };
        }
        // 等待**交给内核**（阻塞 waitpid）：用户态不再用 5 ms 轮询去"模拟"
        // 调度。此前的 WNOHANG+nanosleep 轮询是为了绕过内核丢唤醒（§12.71），
        // 现在内核侧已修好（park 在锁内完成、20 ms 有界重放、故障路径重查
        // 队列），POSIX 语义的阻塞等待就是正确做法；EINTR 才重试。
        let mut st = 0i32;
        let mut r = unsafe { libc::waitpid(pid, &mut st, 2 /* WUNTRACED */) };
        while r < 0 {
            let e = unsafe { *libc::__errno_location() };
            if e != 4 /* EINTR */ {
                break;
            }
            r = unsafe { libc::waitpid(pid, &mut st, 2) };
        }
        if r == pid as i32 {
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
        {
            let m = b"[sh] fg: child reaped\n";
            unsafe { libsystem::api::udrv_dbg_print(m.as_ptr(), m.len() as u32) };
        }
        utils::termios_restore(&saved_tio);
        {
            let m = b"[sh] fg: termios restored\n";
            unsafe { libsystem::api::udrv_dbg_print(m.as_ptr(), m.len() as u32) };
        }
        let _ = unsafe { libc::tcsetpgrp(0, sh_pg as i32) };
        {
            let m = b"[sh] fg: pgrp restored\n";
            unsafe { libsystem::api::udrv_dbg_print(m.as_ptr(), m.len() as u32) };
        }
        status
    } else {
        io::puts(b"fork: failed\n");
        1
    }
}

/// 后台单命令:登记作业,立即返回。
pub(crate) fn exec_background(cmd: &Cmd) {
    let (path, _, _) = build_args(cmd);
    if path.is_empty() || !probe_exists(&path) {
        report_not_found(&cmd.argv[0]);
        return;
    }
    let redir = open_redirects(cmd);
    let pid = unsafe { libc::fork() };
    if pid == 0 {
        exec_child(&path, cmd, redir.0, redir.1, redir.2);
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
        io::puts(b"fork: failed\n");
    }
}

/// 多级管道:N 段命令,N-1 条 pipe;返回最后一段的退出码。
/// background=true 时整体包一层 fork(作业 = 包裹进程),父立即返回 0。
pub(crate) fn run_pipeline(stages: &[Cmd], background: bool) -> i32 {
    if stages.is_empty() {
        return 0;
    }
    if background {
        let pid = unsafe { libc::fork() };
        if pid == 0 {
            // 包裹子进程内跑完整个管道(前台语义),退出码即管道尾。
            let st = pipeline_inner(stages);
            unsafe { libc::exit(st) };
        } else if pid > 0 {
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
            io::puts(b"fork: failed\n");
            return 1;
        }
    }
    pipeline_inner(stages)
}

fn pipeline_inner(stages: &[Cmd]) -> i32 {
    let n = stages.len();
    // 预建所有读端
    let mut pipes: Vec<[i32; 2]> = Vec::new();
    for _ in 0..n - 1 {
        let mut fds = [0i32; 2];
        if unsafe { libc::pipe(fds.as_mut_ptr()) } < 0 {
            io::puts(b"pipe: failed\n");
            return 1;
        }
        pipes.push(fds);
    }
    // 各段重定向文件先在父进程打开(子进程不得写文件系统)
    let redirs: Vec<(Option<i32>, Option<i32>, Option<i32>)> =
        stages.iter().map(open_redirects).collect();
    let mut pids: Vec<i32> = Vec::new();
    for (i, cmd) in stages.iter().enumerate() {
        let pid = unsafe { libc::fork() };
        if pid == 0 {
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
            let (pathz, _store, argptrs) = build_args(cmd);
            if unsafe { libc::execve(pathz.as_ptr() as *const libc::c_char, argptrs.as_ptr() as *const *const libc::c_char, core::ptr::null()) } < 0 {
                let e = unsafe { *libc::__errno_location() };
                io::puts(b"sh: exec failed (");
                io::print_i32(e);
                io::puts(b"): ");
                io::puts(&cmd.argv[0]);
                io::puts(b"\n");
            }
            unsafe { libc::exit(127) };
        } else if pid > 0 {
            let _ = unsafe { libc::setpgid(pid, pid) };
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
            io::puts(b"fork: failed\n");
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
    let _ = unsafe { libc::tcsetpgrp(0, *pids.last().unwrap_or(&0)) };
    let saved_tio = utils::termios_cook_for_child();
    let mut last_status = 0i32;
    let mut any_fail = 0i32;
    for (i, pid) in pids.iter().enumerate() {
        let mut st = 0i32;
        // 阻塞等待，交给内核（0005 §12.93）：旧实现用 WNOHANG + nanosleep
        // 轮询，是给内核丢唤醒打的补丁；内核侧修好后（park 锁内完成、有界
        // 重放、故障路径重查队列）用户态不该再自己"模拟调度"。
        // EINTR（被信号打断）重试，其余错误（ECHILD）直接结束本阶段。
        let mut r = unsafe { libc::waitpid(*pid, &mut st, 0) };
        while r < 0 {
            let e = unsafe { *libc::__errno_location() };
            if e != 4 /* EINTR */ {
                break;
            }
            r = unsafe { libc::waitpid(*pid, &mut st, 0) };
        }
        if r == *pid {
            if (st & 0xff) == 0x7f && i + 1 == n {
                // 尾段被 ^Z 停止:登记作业
                let jn = jobs::job_add(*pid as u32, *pid as u32, &stages[i].argv[0], false);
                if let Some(idx) = jobs::job_by_num(jn) {
                    jobs::job_set_state(idx, jobs::JS_STOPPED);
                }
            }
            last_status = exit_code(st);
            if last_status != 0 {
                any_fail = last_status;
            }
        }
    }
    utils::termios_restore(&saved_tio);
    let _ = unsafe { libc::tcsetpgrp(0, sh_pg as i32) };
    if crate::opts::pipefail() && any_fail != 0 {
        any_fail
    } else {
        last_status
    }
}
