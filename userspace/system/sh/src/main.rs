#![feature(restricted_std)]

// 标准 Rust 程序：_start 由 build-std 内建 entry 提供，POSIX 面经 libc 共享库。

mod command;
mod config;
mod editor;
mod completion;
mod execute;
mod history;
mod jobs;
mod utils;
mod vars;

mod io;

use config::LINE_MAX;
use libc;

fn main() {
    // 作业控制：sh 自成进程组（组首 = sh pid），前台命令组切换的基础。
    let _ = unsafe { libc::setpgid(0, 0) };

    // POSIX 兼容：关闭 canonical/echo/signal 模式，进入 raw 行规程。
    // TCGETS=0x5401, TCSETS=0x5402（与内核 pty 一致）。
    let mut tio: libc::termios = unsafe { core::mem::zeroed() };
    unsafe { libc::ioctl(0, 0x5401 as _, &mut tio as *mut _ as *mut libc::c_void) };
    // 清 ICANON|ECHO|ISIG
    tio.c_lflag &= !(libc::ICANON | libc::ECHO | libc::ISIG);
    unsafe { libc::ioctl(0, 0x5402 as _, &tio as *const _ as *const libc::c_void) };

    // 跨会话历史:/State/.sh_history
    history::hist_load();

    io::puts(b"\n");
    io::puts(b"  +------------------------------------------+\n");
    io::puts(b"  |  FormaOS shell  v0.20                    |\n");
    io::puts(b"  |  type 'help' for available commands       |\n");
    io::puts(b"  +------------------------------------------+\n\n");

    loop {
        // 非阻塞回收已完成/停止的后台作业
        jobs::job_poll();
        let mut prompt_buf = [0u8; config::CWD_MAX + 80];
        let plen = utils::build_prompt(&mut prompt_buf);
        let prompt = &prompt_buf[..plen];

        let mut ed = editor::LineEditor::new();
        let len = match editor::read_line(&mut ed, prompt) {
            Ok(l) => l,
            Err(()) => break, // EOF：终端关闭，退出会话
        };
        if len == 0 {
            continue;
        }

        let cmd_bytes = &ed.buf[..len];
        history::hist_push(cmd_bytes);

        let mut expanded = [0u8; LINE_MAX * 2];
        let elen = vars::expand_vars(cmd_bytes, &mut expanded);
        command::parse_and_run(&expanded[..elen]);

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
            // 取证：下一个空闲 fd 号（只前 8 次，避免污染串口）。
            // 已用它排除"shell fd 泄漏"：管道命令连打时 nextfd 恒定。
            static FD_N: AtomicU32 = AtomicU32::new(0);
            if FD_N.fetch_add(1, Ordering::Relaxed) < 8 {
                let nfd = unsafe {
                    libc::open(b"/State/.fdprobe\0".as_ptr() as *const libc::c_char,
                               libc::O_WRONLY | libc::O_CREAT, 0o644)
                };
                if nfd >= 0 {
                    let txt = format!("[sh] nextfd={}\n", nfd);
                    io::puts(txt.as_bytes());
                    unsafe { libc::close(nfd) };
                }
            }
        }
    }
    history::hist_flush();
}
