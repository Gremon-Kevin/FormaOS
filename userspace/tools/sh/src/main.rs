#![feature(restricted_std)]

// 标准 Rust 程序：_start 由 build-std 内建 entry 提供，POSIX 面经 libc 共享库。

mod command;
mod config;
mod editor;
mod completion;
mod execute;
mod highlight;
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
        // 栈哨兵（临时取证，0005 §12.79.A2）：expanded/parse 路径越界写会打穿
        // 这一块；正常时四个字必须原样。
        const MC: [u64; 4] = [
            0xa1a2_a3a4_a5a6_a7a8,
            0xb1b2_b3b4_b5b6_b7b8,
            0xc1c2_c3c4_c5c6_c7c8,
            0xd1d2_d3d4_d5d6_d7d8,
        ];
        let main_canary: [u64; 4] = core::hint::black_box(MC);
        let elen = vars::expand_vars(cmd_bytes, &mut expanded);
        command::parse_and_run(&expanded[..elen]);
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
