// libtty — 用户态行规程库（no_std，纯 Rust）
//
// 设计定位（见 docs/modules/tty-design.md §3）：
//   tty 进程内嵌使用，供控制台 pty（槽位 0）做 canonical 行编辑。
//   内核只做原始字节通道 + termios 状态存储；行规程在用户态执行。
//
// 数据流：
//   键盘(按键) → tty_line_edit() → Echo(回显写串口) / Line(整行写 master)
//   信号字符 → Signal（P2 由 tty 杀前台 pid）
//
// 本库不发起任何 syscall；所有 IO 由调用者（tty 进程）执行。
#![no_std]
//
// 2026-10-21 统一精简：本文件是行规程的**唯一实现源**。此前
// system/tty/src/libtty.rs 内嵌了一份分叉副本（RawByte 增强、CR→LF
// 翻译、tab 直通），上游零消费者跟着漂移——分叉语义已合并回此处，
// tty 进程改为 path 依赖本库，内嵌副本删除。


pub const LINE_MAX: usize = 512;

/// 回显操作（调用者负责写出）
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EchoOp {
    /// 原样回显一个可见字符
    Char(u8),
    /// 退格回显：写 b"\x08 \x08"
    Backspace,
    /// 行结束回显：写 b"\r\n"
    Newline,
}

/// 单次按键处理结果
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LineEvent {
    /// 需要回显（ECHO 开启时）
    Echo(EchoOp),
    /// canonical 行结束：调用者把 buf[..len] 连同 \n 写 master，然后 clear()
    Line,
    /// 信号字符（ISIG 开启时）：调用者处理（P1 回显 ^X，P2 杀前台）
    Signal(u8),
    /// 吞掉（控制字符 / ECHO 关闭时的回显抑制）
    Ignore,
    /// raw 模式：逐字符交付给 master（canonical 模式下的行首 ^D 与
    /// tab 也走此通道，由调用者决定转发语义）
    RawByte(u8),
}

/// 控制字符索引（与内核 pty.rs / POSIX 一致）
pub const VINTR: usize = 0; // ^C
pub const VQUIT: usize = 1; // ^\
pub const VERASE: usize = 2;
pub const VKILL: usize = 3;
pub const VEOF: usize = 4; // ^D
pub const VSUSP: usize = 10; // ^Z

/// 每 pty 一行规程状态（termios 缓存 + 行缓冲）
pub struct LineState {
    pub buf: [u8; LINE_MAX],
    pub len: usize,
    /// ECHO：键入字符回显
    pub echo: bool,
    /// ICANON：行缓冲编辑（退格/整行交付）；关闭时逐字符交付
    pub icanon: bool,
    /// ISIG：信号字符生效
    pub isig: bool,
    /// 控制字符值表（来自内核 termios c_cc；tty 进程每键前 TCGETS 同步）
    pub cc: [u8; 32],
}

impl LineState {
    pub fn new() -> Self {
        LineState {
            buf: [0; LINE_MAX],
            len: 0,
            echo: true,
            icanon: true,
            isig: true,
            cc: [0x03, 0x1c, 0x7f, 0x15, 0x04, 0, 1, 0, 0x11, 0x13, 0x1a, 0, 0x12, 0x0f, 0x17,
                 0x16, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
        }
    }
    /// 从内核 termios 同步标志与控制字符（tty 进程每键处理前调用一次）。
    pub fn apply_termios(&mut self, lflag: u32, cc: &[u8]) {
        self.echo = lflag & 0x0008 != 0; // ECHO
        self.icanon = lflag & 0x0002 != 0; // ICANON
        self.isig = lflag & 0x0001 != 0; // ISIG
        let n = cc.len().min(self.cc.len());
        self.cc[..n].copy_from_slice(&cc[..n]);
    }
    pub fn clear(&mut self) {
        self.len = 0;
    }
}

/// 处理一个输入字节，返回事件。
///
/// canonical（ICANON）：
///   - 可见字符入缓冲并回显；退格删尾并回显退格
///   - \r/\n 结束行：回显 CRLF + 返回 Line
///   - ^C/^\（ISIG）→ Signal；^U（VKILL）清行；其余控制字符 RawByte 直通
///   - 行首 ^D 与 tab → RawByte 直通（EOF 交付/tab 转发由调用者定）
///
/// raw（ICANON 关，P2 由 tcsetattr 开启）：
///   - 逐字符返回（CR 翻译成 LF），调用者按字节写 master
pub fn tty_line_edit(ch: u8, st: &mut LineState) -> LineEvent {
    // 信号字符优先（ISIG；控制字符值来自内核 termios c_cc）
    if st.isig && (ch == st.cc[VINTR] || ch == st.cc[VQUIT] || ch == st.cc[VSUSP]) {
        // ^C / ^\ / ^Z：清空行缓冲，返回信号（动作由调用者决定：kill 前台 / 仅回显）
        st.clear();
        return LineEvent::Signal(ch);
    }
    // EOF：^D 在行首（P3 注入 EOF 前直通为 RawByte，由调用者转发）
    if ch == st.cc[VEOF] && st.len == 0 {
        return LineEvent::RawByte(ch);
    }

    if !st.icanon {
        // raw 模式：逐字符交付；CR 翻译成 LF（终端输入规范 ONLCR 侧）。
        if ch == 13 {
            return LineEvent::RawByte(10);
        }
        return LineEvent::RawByte(ch);
    }

    // ---- canonical ----
    match ch {
        b'\r' | b'\n' => {
            // 行结束：调用者在收到 Line 后先回显 CRLF，再把整行写 master。
            LineEvent::Line
        }
        8 | 127 => {
            if st.len > 0 {
                st.len -= 1;
                if st.echo {
                    LineEvent::Echo(EchoOp::Backspace)
                } else {
                    LineEvent::Ignore
                }
            } else {
                LineEvent::Ignore
            }
        }
        b'\t' => {
            LineEvent::RawByte(ch)
        }
        // VKILL（^U）：清空整行（canonical 行编辑）。回显 CRLF 让光标另起一行。
        x if x == st.cc[VKILL] => {
            st.clear();
            if st.echo {
                LineEvent::Echo(EchoOp::Newline)
            } else {
                LineEvent::Ignore
            }
        }
        0x01..=0x1f => {
            // 其余控制字符（Ctrl-S/Ctrl-Q/Ctrl-A 等）在此 termios 下不承担
            // 行规程特殊功能（信号字符已在上方拦截、IXON 关闭时无流控职责），
            // 作为原始字节直通前台程序，由全屏编辑器自行解释；否则 edit 的
            // 保存/退出等快捷键会在本行规程被永久吞掉。
            LineEvent::RawByte(ch)
        }
        c => {
            if st.len < LINE_MAX {
                st.buf[st.len] = c;
                st.len += 1;
            }
            if st.echo {
                LineEvent::Echo(EchoOp::Char(c))
            } else {
                LineEvent::Ignore
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_chars_pass_through_in_canonical() {
        let mut st = LineState::new();
        // Ctrl-S(19)/Ctrl-Q(17)/Ctrl-A(1)/Ctrl-K(11) 均 RawByte 直通，不再被吞
        for c in [1u8, 11, 17, 19, 5] {
            assert_eq!(tty_line_edit(c, &mut st), LineEvent::RawByte(c));
        }
        // 控制字符不入 canonical 行缓冲
        assert_eq!(st.len, 0);
    }

    #[test]
    fn vkill_clears_line() {
        let mut st = LineState::new();
        tty_line_edit(b'a', &mut st);
        tty_line_edit(b'b', &mut st);
        assert_eq!(st.len, 2);
        // ^U = cc[VKILL] = 0x15
        assert_eq!(tty_line_edit(0x15, &mut st),
                   LineEvent::Echo(EchoOp::Newline));
        assert_eq!(st.len, 0);
    }

    #[test]
    fn signal_chars_still_intercepted() {
        let mut st = LineState::new();
        assert_eq!(tty_line_edit(0x03, &mut st), LineEvent::Signal(0x03)); // ^C
        assert_eq!(tty_line_edit(0x1c, &mut st), LineEvent::Signal(0x1c)); // ^\
    }

    #[test]
    fn backspace_and_visible_chars_work() {
        let mut st = LineState::new();
        tty_line_edit(b'x', &mut st);
        assert_eq!(tty_line_edit(127, &mut st),
                   LineEvent::Echo(EchoOp::Backspace));
        assert_eq!(st.len, 0);
    }

    #[test]
    fn raw_mode_passes_every_byte() {
        let mut st = LineState::new();
        st.icanon = false;
        assert_eq!(tty_line_edit(0x13, &mut st), LineEvent::RawByte(0x13));
        assert_eq!(tty_line_edit(13, &mut st), LineEvent::RawByte(10)); // CR->LF
    }
}
