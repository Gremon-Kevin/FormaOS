#![feature(restricted_std)]

// 标准 Rust 程序：_start 由 build-std 内建 entry 提供，POSIX 面经 libc 共享库。

mod command;
mod config;
mod editor;
mod execute;
mod history;
mod jobs;
mod utils;
mod vars;

mod io;

use config::{CWD_MAX, LINE_MAX};
use libc;

fn main() {
    // 作业控制：sh 自成进程组（组首 = sh pid），前台命令组切换的基础。
    let _ = unsafe { libc::setpgid(0, 0) };
    io::puts(b"\n");
    io::puts(b"  +------------------------------------------+\n");
    io::puts(b"  |  FormaOS shell  v0.10                    |\n");
    io::puts(b"  |  type 'help' for available commands       |\n");
    io::puts(b"  +------------------------------------------+\n\n");

    loop {
        // 非阻塞回收已完成/停止的后台作业
        jobs::job_poll();
        let mut prompt_buf = [0u8; CWD_MAX + 32];
        let plen = utils::build_prompt(&mut prompt_buf);
        let prompt = &prompt_buf[..plen];

        let mut ed = editor::LineEditor::new();
        let len = editor::read_line(&mut ed, prompt);
        if len == usize::MAX {
            break; // EOF：终端关闭，退出会话
        }
        if len == 0 { continue; }

        let cmd_bytes = &ed.buf[..len];
        history::hist_push(cmd_bytes);

        let mut expanded = [0u8; LINE_MAX];
        let elen = vars::expand_vars(cmd_bytes, &mut expanded);
        command::parse_and_run(&expanded[..elen]);
    }
}
