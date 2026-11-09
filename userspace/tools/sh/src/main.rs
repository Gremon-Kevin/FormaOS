#![feature(restricted_std)]

// 标准 Rust 程序：_start 由 build-std 内建 entry 提供，POSIX 面经 libc 共享库。
extern crate alloc;

mod arith;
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
mod script;
mod utils;
mod vars;

mod io;

use libc;

fn main() {
    // 非交互入口:sh SCRIPT [ARGS...]。argv[0] 为本程序名。
    let argv: std::vec::Vec<std::vec::Vec<u8>> = std::env::args()
        .map(|s| s.into_bytes())
        .collect();
    if argv.len() > 1 {
        let mut idx = 1;
        if idx < argv.len() && argv[idx] == b"--" {
            idx += 1;
        }
        if idx < argv.len() {
            let path = argv[idx].clone();
            let args = if idx + 1 < argv.len() {
                argv[idx + 1..].to_vec()
            } else {
                std::vec::Vec::new()
            };
            let code = script::run_script(&path, &args);
            unsafe { libc::exit(code) };
        }
    }

    // 作业控制：sh 自成进程组（组首 = sh pid），前台命令组切换的基础。
    let _ = unsafe { libc::setpgid(0, 0) };
    vars::init_interactive_name();

    // POSIX 兼容：保存原 termios 后关闭 canonical/echo/signal，进入 raw 行规程。
    // 退出时必须恢复（见 utils::restore_terminal），否则 login 复用同一 pty
    // 时会继承 raw 模式（用户名不回显、退格失效、^C 无效）。
    utils::enter_raw_mode();

    // 启用 bracketed paste:终端把粘贴内容包成 ESC[200~ ... 201~
    io::puts(b"\x1b[?2004h");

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

    loop {
        // 非阻塞回收已完成/停止的后台作业
        jobs::job_poll();
        // 余量 128:Powerline 主题含多段 256 色转义与特权符号,80 会截断。
        let mut prompt_buf = [0u8; config::CWD_MAX + 128];
        let plen = utils::build_prompt(&mut prompt_buf);
        let prompt = &prompt_buf[..plen];

        let mut ed = editor::LineEditor::new();
        let len = match editor::read_line(&mut ed, prompt) {
            Ok(editor::LINE_CANCEL) => continue, // Ctrl-C:放弃当前行,回到新提示符
            Ok(l) => l,
            Err(()) => break,                   // EOF:终端关闭,退出会话
        };
        if len == 0 {
            continue;
        }

        let mut cmd_bytes = ed.buf[..len].to_vec();
        // 交互 here-doc:收集到 MARK,改写为临时文件重定向
        if let Some(mark) = heredoc::detect_marker(&cmd_bytes) {
            let mut body = Vec::new();
            loop {
                let mut sub = editor::LineEditor::new();
                let sl = match editor::read_line(&mut sub, b"> ") {
                    Ok(l) => l,
                    Err(()) => break,
                };
                let sline = sub.buf[..sl].to_vec();
                if sline == mark {
                    break;
                }
                body.extend_from_slice(&sline);
                body.push(b'\n');
            }
            if let Some(tp) = heredoc::materialize(&body) {
                cmd_bytes = heredoc::rewrite(&cmd_bytes, &tp);
            }
        }
        history::hist_push(&cmd_bytes);
        if flow::is_block_start(&cmd_bytes) {
            // 交互块:收集后续行直到关键字配平,再交给 flow 执行。
            let mut block = std::vec::Vec::new();
            block.push(cmd_bytes.clone());
            let mut cancelled = false;
            while !flow::block_complete(&block) {
                let mut sub = editor::LineEditor::new();
                let sl = match editor::read_line(&mut sub, b"> ") {
                    Ok(editor::LINE_CANCEL) => { cancelled = true; break; }
                    Ok(l) => l,
                    Err(()) => { cancelled = true; break; }
                };
                let sline = sub.buf[..sl].to_vec();
                history::hist_push(&sline);
                block.push(sline);
            }
            // 仅在块完整配平时执行;Ctrl-C/EOF 取消则丢弃整个块。
            if !cancelled {
                flow::execute_stream(&block);
            }
        } else {
            command::parse_and_run(&cmd_bytes);
        }
        // here-doc 临时文件：子进程已继承打开的重定向 fd，父进程可以立刻
        // unlink（后台命令也能继续读）；不清理会永久堆在 /State。
        heredoc::cleanup_all();

        // 自检（取证）：控制台孤儿化时，串口里 tty 会看到 slave_refs==0
        // 永远 POLLHUP 空转、而 shell 卡在读一个管道/端口。这里在每条命令
        // 之后检查 stdin 是否还是 tty，一旦不是就报出**上一条命令**，
        // 直接指认是哪类命令把 fd 0 弄丢的（只报前 3 次）。
        {
            use core::sync::atomic::{AtomicU32, Ordering};
            static LOST: AtomicU32 = AtomicU32::new(0);
            if LOST.load(Ordering::Relaxed) < 3 && unsafe { libc::isatty(0) } == 0 {
                LOST.fetch_add(1, Ordering::Relaxed);
                io::eputs(b"[sh] stdin lost after: ");
                io::eputs(&cmd_bytes[..cmd_bytes.len().min(60)]);
                io::eputs(b"\n");
            }
        }
    }
    utils::restore_terminal();
    history::hist_flush();
}
