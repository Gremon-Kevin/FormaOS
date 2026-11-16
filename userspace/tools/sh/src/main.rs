#![feature(restricted_std)]

// 标准 Rust 程序：_start 由 build-std 内建 entry 提供，POSIX 面经 libc 共享库。

mod command;
mod config;
mod editor;
mod completion;
mod execute;
mod flow;
mod heredoc;
mod highlight;
mod history;
mod jobs;
mod alias;
mod opts;
mod script;
mod theme;
mod traps;
mod utils;
mod vars;

mod io;

use config::LINE_MAX;
use libc;

fn run_startup(path: &[u8]) {
    let Some(data) = script::read_script_file(path) else {
        return;
    };
    let logical = script::build_logical_lines(&data);
    flow::execute_stream(&logical);
    heredoc::cleanup_all();
}

/// 交互态单行函数定义 `name() { ...; }`:登记到脚本引擎。
/// 跨行定义不做交互收集(容易吞掉后续普通命令),请写进脚本文件后 `source`。
fn try_define_func(line: &[u8]) -> bool {
    if !script::is_func_def_line(line) {
        return false;
    }
    let t = utils::skip_ws(line);
    if !t.contains(&b'}') {
        io::puts(b"[sh] multi-line function: put it in a script file\n");
        return true;
    }
    let mut buf = [0u8; 1024];
    let n = t.len().min(buf.len() - 1);
    buf[..n].copy_from_slice(&t[..n]);
    buf[n] = b'\n';
    script::build_logical_lines(&buf[..n + 1]);
    true
}

/// 交互态多行块(if/for/while/until/case):收集到配平为止,
/// 再按 `;` 展开成逻辑行交给块执行器。
fn read_block(first: &[u8]) -> Vec<Vec<u8>> {
    let cont = b"> ";
    let mut raw: Vec<Vec<u8>> = Vec::new();
    raw.push(first.to_vec());
    while !flow::block_complete(&raw) {
        let mut ed = editor::LineEditor::new();
        let len = match editor::read_line(&mut ed, cont) {
            Ok(l) => l,
            Err(()) => break,
        };
        raw.push(ed.buf[..len].to_vec());
    }
    let mut out: Vec<Vec<u8>> = Vec::new();
    for line in raw {
        for clause in flow::expand_clauses(&line) {
            let c = utils::skip_ws(&clause);
            if !c.is_empty() {
                out.push(c.to_vec());
            }
        }
    }
    out
}

fn run_user_startup() {
    let mut home = [0u8; 256];
    let n = unsafe {
        libsystem::api::getenv_raw(
            b"HOME\0".as_ptr() as *const libc::c_char,
            home.as_mut_ptr() as *mut libc::c_char,
            home.len(),
        )
    };
    if n <= 0 {
        return;
    }
    let h = &home[..(n as usize).min(home.len())];
    let suffix = b"/.shrc\0";
    if h.len() + suffix.len() > 280 {
        return;
    }
    let mut path = [0u8; 280];
    path[..h.len()].copy_from_slice(h);
    path[h.len()..h.len() + suffix.len()].copy_from_slice(suffix);
    run_startup(&path[..h.len() + suffix.len()]);
}

/// 非交互入口:`sh script.sh [args...]` / `sh -c 'cmd' [name [args...]]`。
/// 返回值即进程退出码;脚本内的 `exit` 只结束脚本(SCRIPT_DEPTH)。
fn run_cli(args: &[Vec<u8>]) -> i32 {
    match args[0].as_slice() {
        b"-c" => {
            let Some(cmd) = args.get(1) else {
                io::eputs(b"sh: -c requires an argument\n");
                return 2;
            };
            let (name, rest): (&[u8], &[Vec<u8>]) = if args.len() > 2 {
                (args[2].as_slice(), &args[3..])
            } else {
                (b"sh".as_slice(), &[])
            };
            script::run_command_string(name, cmd, rest)
        }
        b"-h" | b"--help" => {
            io::puts(b"usage: sh [-c cmd [name [args...]]] [script [args...]]\n");
            0
        }
        _ => script::run_script(&args[0], &args[1..]),
    }
}

fn main() {
    // 非交互模式优先:带脚本/-c 参数,或 stdin 不是 tty(管道/重定向)。
    // 这些路径不设置 raw termios、不打印横幅,直接执行并返回退出码。
    let argv: Vec<Vec<u8>> = std::env::args().map(|s| s.into_bytes()).collect();
    if argv.len() > 1 {
        let st = run_cli(&argv[1..]);
        traps::run_exit();
        std::process::exit(st);
    }
    if unsafe { libc::isatty(0) } == 0 {
        let st = script::run_stdin();
        traps::run_exit();
        std::process::exit(st);
    }

    // 作业控制：sh 自成进程组（组首 = sh pid），前台命令组切换的基础。
    let _ = unsafe { libc::setpgid(0, 0) };

    // 默认别名:让 ls 在交互终端默认彩色。启动脚本可覆盖。
    alias::set(b"ls", b"ls --color=auto");
    alias::set(b"ll", b"ls -l");
    run_startup(b"/Config/system/shinit\0");
    run_user_startup();

    // POSIX 兼容：关闭 canonical/echo/signal 模式，进入 raw 行规程。
    // TCGETS=0x5401, TCSETS=0x5402（与内核 pty 一致）。
    let mut tio: libc::termios = unsafe { core::mem::zeroed() };
    unsafe { libc::ioctl(0, 0x5401 as _, &mut tio as *mut _ as *mut libc::c_void) };
    // 清 ICANON|ECHO|ISIG
    tio.c_lflag &= !(libc::ICANON | libc::ECHO | libc::ISIG);
    unsafe { libc::ioctl(0, 0x5402 as _, &tio as *const _ as *const libc::c_void) };

    // 跨会话历史:/State/.sh_history
    history::hist_load();

    // 启动横幅：版本 + 当前登录用户 + help 提示（单行块，无框）。
    let mut name = [0u8; 32];
    let nlen = utils::current_user_name(&mut name);
    let banner = format!(
        "\nFormaOS shell v0.20\nLogged in as {}\nType 'help' for available commands.\n\n",
        std::str::from_utf8(&name[..nlen]).unwrap_or("?"),
    );
    io::puts(banner.as_bytes());

    // 取证（0005 §12.70）：确认 **SYS_UDRV_DBG_PRINT** 这条取证通道可用，
    // 并让"主循环结束 → exit(0)"与"读 EOF / ^D / exit 内建"可区分。
    loop {
        // 非阻塞回收已完成/停止的后台作业
        jobs::job_poll();
        let mut prompt_buf = [0u8; config::CWD_MAX * 2 + 128];
        let plen = utils::build_prompt(&mut prompt_buf);
        let prompt = &prompt_buf[..plen];

        let mut ed = editor::LineEditor::new();
        let len = match editor::read_line(&mut ed, prompt) {
            Ok(l) => {
                // 执行态:恢复块光标并确保可见(闪烁可能停在隐藏相位)。
                io::puts(b"\x1b[?25h\x1b[1 q");
                l
            }
            Err(()) => break, // EOF：终端关闭，退出会话
        };
        if len == 0 {
            continue;
        }

        // 交互态函数定义 / 块结构:走脚本引擎(与脚本文件同一套执行器)。
        // 先判断再展开 $VAR:定义体里的 $ 必须原样保留到调用时。
        {
            let first = &ed.buf[..len];
            if try_define_func(first) {
                history::hist_push(first);
                continue;
            }
            if flow::is_block_start(first) {
                history::hist_push(first);
                let block = read_block(first);
                let st = flow::execute_stream(&block);
                vars::set_last_status(st);
                if opts::errexit() && st != 0 {
                    traps::run_exit();
                    std::process::exit(st);
                }
                continue;
            }
            // 已登记函数的调用:交给控制流执行器(它负责 $1.. 与局部作用域)。
            let name_end = first
                .iter()
                .position(|&b| b == b' ' || b == b'\t')
                .unwrap_or(first.len());
            if name_end > 0 && flow::has_func(&first[..name_end]) {
                history::hist_push(first);
                let st = flow::execute_stream(&[first.to_vec()]);
                vars::set_last_status(st);
                continue;
            }
        }

        let cmd_bytes = &ed.buf[..len];

        // `^old^new` 快速替换(只认行首 `^`)。
        let mut qs = [0u8; LINE_MAX * 2];
        let src0: &[u8] = match history::quick_subst(cmd_bytes, &mut qs) {
            Some(n) => {
                io::puts(&qs[..n]);
                io::puts(b"\n");
                &qs[..n]
            }
            None => cmd_bytes,
        };

        // 历史展开:!! / !n / !prefix / !$ / !:n / !:s/old/new/。
        // 必须先展开再入历史:否则 !!/!$ 会把刚推入的当前行当作"上一命令"。
        let mut bang = [0u8; LINE_MAX * 2];
        let src: &[u8] = match history::expand_bang(src0, &mut bang) {
            Some(n) => {
                io::puts(&bang[..n]);
                io::puts(b"\n");
                &bang[..n]
            }
            None => cmd_bytes,
        };
        history::hist_push(src);

        let mut expanded = [0u8; LINE_MAX * 2];
        // 栈哨兵（临时取证，0005 §12.79.A2）：expanded/parse 路径越界写会打穿
        // 这一块；正常时四个字必须原样。
        const MC: [u64; 4] = [
            0xa1a2_a3a4_a5a6_a7a8,
            0xb1b2_b3b4_b5b6_b7b8,
            0xc1c2_c3c4_c5c6_c7c8,
            0xd1d2_d3d4_d5d6_d7d8,
        ];
        let main_canary: [u64; 4] = core::hint::black_box(MC);
        let elen = vars::expand_vars(src, &mut expanded);
        if opts::xtrace() {
            io::puts(b"+ ");
            io::puts(&expanded[..elen]);
            io::puts(b"\n");
        }
        command::parse_and_run(&expanded[..elen]);
        if opts::errexit() && vars::last_status() != 0 {
            traps::run_exit();
            std::process::exit(vars::last_status());
        }
        if main_canary != MC {
            crate::io::puts(b"[sh] STACK SMASH after command (fd1)\n");
            let m = b"[sh] STACK SMASH after command\n";
            unsafe { libsystem::api::udrv_dbg_print(m.as_ptr(), m.len() as u32) };
            break;
        }

        // 自检（取证）：控制台孤儿化时，串口里 tty 会看到 slave_refs==0
        // 永远 POLLHUP 空转、而 shell 卡在读一个管道/端口。这里在每条命令
        // 之后检查 stdin 是否还是 tty，一旦不是就报出**上一条命令**，
        // 直接指认是哪类命令把 fd 0 弄丢的（只报前 3 次）。
        {
            use core::sync::atomic::{AtomicU32, Ordering};
            static LOST: AtomicU32 = AtomicU32::new(0);
            if LOST.load(Ordering::Relaxed) < 3 && unsafe { libc::isatty(0) } == 0 {
                LOST.fetch_add(1, Ordering::Relaxed);
                io::puts(b"[sh] stdin lost after: ");
                io::puts(&expanded[..elen.min(60)]);
                io::puts(b"\n");
            }
        }
    }
    traps::run_exit();
    history::hist_flush();
    // 取证（0005 §12.70）：正常退出（read_line 返回 Err 后 break）也必须留一行，
    // 否则"shell 静默消失"分不清是这条路径还是别处 exit(0)。
    // 双通道：fd1（pty→串口）与 udrv 各一条。现场出现过"只有 udrv 可用/不可用"
    // 的歧义，两条都打才能区分"main 没走到这里"与"udrv 那一刻失败"。
    io::puts(b"[sh] exit: main loop ended (fd1)\n");
    {
        let m = b"[sh] exit: main loop ended\n";
        unsafe { libsystem::api::udrv_dbg_print(m.as_ptr(), m.len() as u32) };
    }
}
