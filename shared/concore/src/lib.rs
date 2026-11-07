//! forma-concore — console 协议核心(内核/用户态共享)。
//!
//! 2026-10-21 统一精简:此前 UTF-8 增量解码器与 ANSI/CSI 转义解析
//! 状态机在内核 vga.rs 与用户态 libsystem fbconsole.rs 各手抄一份,
//! 字符级同构却各自为政(协议语义有漂移风险:接管前后的控制台对同一
//! 字节流可能解析出不同结果)。本 crate 是二者的**唯一实现源**——
//! 渲染后端(网格/光栅化/上屏)留在各自一侧,协议层钉死在这里。
//!
//! 设计约束:
//! - `#![no_std]`、零依赖:内核(x86_64-unknown-none)与用户态动态
//!   库同图编译。
//! - 纯状态机:不持锁、不做 IO、不感知 Cell 网格;产出事件由调用方
//!   解释。
//! - 字节流端口语义(sys_console_write / console_write 是同一
//!   字节流):所有调用方无论 tty 还是内核 print! 都自动获得解码。
//! - 语义保全:Normal 态非 ESC 字节才走 Raw(上屏)路径;转义序列
//!   内部字节一律吞掉不上屏(两侧原实现即如此,不得"顺手"渲染出来)。

#![no_std]

// ---------------------------------------------------------------------------
// UTF-8 增量解码状态机
// ---------------------------------------------------------------------------

/// 跨字节序列的解码状态。
#[derive(Clone, Copy, Default, Debug)]
pub struct Utf8State {
    /// 还差多少连续字节:0=期待新序列
    pub need: u8,
    /// 已积累的码点高位
    pub acc: u32,
    /// overlong 下限(0=不校验)
    pub min: u32,
}

/// 单字节解码结果。
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Utf8Step {
    /// 序列未完,不下屏
    None,
    /// 完整码点
    Char(u32),
    /// 非法字节(立即替身并复位)
    Invalid,
}

/// UTF-8 增量解码一步。完整性检查(overlong/代理区/越界)不通过即
/// Invalid;多字节序列收完后一次性产出,中途不产生部分码点。
pub fn decode_utf8_step(st: &mut Utf8State, byte: u8) -> Utf8Step {
    if st.need == 0 {
        if byte < 0x80 {
            return Utf8Step::Char(byte as u32);
        }
        if byte >= 0xC2 && byte <= 0xDF {
            st.need = 1;
            st.acc = (byte & 0x1F) as u32;
            st.min = 0x80;
            return Utf8Step::None;
        }
        if byte >= 0xE0 && byte <= 0xEF {
            st.need = 2;
            st.acc = (byte & 0x0F) as u32;
            st.min = 0x800;
            return Utf8Step::None;
        }
        if byte >= 0xF0 && byte <= 0xF4 {
            st.need = 3;
            st.acc = (byte & 0x07) as u32;
            st.min = 0x10000;
            return Utf8Step::None;
        }
        // 0x80..0xC1 / 0xF5..0xFF:序列头非法,或孤续字节
        return Utf8Step::Invalid;
    }
    // 期望 continuation
    if byte & 0xC0 != 0x80 {
        return Utf8Step::Invalid;
    }
    st.acc = (st.acc << 6) | (byte & 0x3F) as u32;
    st.need -= 1;
    if st.need == 0 {
        let ch = st.acc;
        let min = st.min;
        *st = Utf8State::default();
        // overlong / surrogate / > U+10FFFF 都是非法 → 替身
        if ch < min || ch > 0x10FFFF || (0xD800..=0xDFFF).contains(&ch) {
            return Utf8Step::Invalid;
        }
        return Utf8Step::Char(ch);
    }
    Utf8Step::None
}

// ---------------------------------------------------------------------------
// ANSI/CSI 转义解析状态机
// ---------------------------------------------------------------------------

/// CSI 参数上限(ESC [ 后最多累积 32 个参数)。
///
/// 2026-11-07 由 4 提升至 32:真彩色 SGR(`38;2;r;g;b`)需要 5 个
/// 参数槽,语法高亮/未来图形序列需要更多;旧值 4 会截断真彩序列。
pub const MAX_PARAMS: usize = 32;
/// 单参数最大十进制位数。
pub const MAX_PARAM_LEN: usize = 8;
/// OSC 载荷缓冲上限(标题等;超出部分丢弃但仍消费,不回退到 Normal)。
pub const OSC_MAX: usize = 256;

#[derive(Clone, Copy, PartialEq, Debug)]
enum AnsiState {
    Normal,
    Esc,        // 收到 ESC (0x1B)
    CsiBracket, // 收到 ESC [
    CsiO,       // 收到 ESC O(SS3,方向键 backup,忽略)
    Param,      // 正在累积 CSI 参数
    Osc,        // 收到 ESC ],累积 OSC 载荷
    OscEsc,     // OSC 内收到 ESC,等待 '\'(ST 终结)
}

/// feed() 产出的事件。
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum ParserStep {
    /// Normal 态下的普通字节(控制字符/可打印字节/UTF-8 字节),
    /// 交给调用方的 write_raw 路径。转义序列内部字节**不会**以 Raw
    /// 产出——两侧原实现都将其吞掉不上屏。
    Raw(u8),
    /// CSI 序列终结:cmd 为终结字节,nparam 为参数个数,
    /// subparam 标记 ESC [ ? 私有模式前缀。终结后参数缓冲保持原样,
    /// 调用方随即用 get_param 取值,直至下一条 ESC [ 才被复位。
    Csi { cmd: u8, nparam: usize, subparam: bool },
    /// OSC 序列终结(BEL 或 ST):载荷经 get_osc() 读取。
    Osc,
    /// 被转义状态机消费的字节(不上屏、不分派)。
    Consumed,
}

/// ANSI/CSI 解析器(含参数累积缓冲)。
#[derive(Clone, Copy, Debug)]
pub struct AnsiParser {
    state: AnsiState,
    params: [[u8; MAX_PARAM_LEN]; MAX_PARAMS],
    plens: [usize; MAX_PARAMS],
    nparam: usize,
    subparam: bool,
    osc_buf: [u8; OSC_MAX],
    osc_len: usize,
}

impl AnsiParser {
    /// 常量构造(内核 static Writer 的 const fn new 需要)。
    pub const fn new() -> Self {
        AnsiParser {
            state: AnsiState::Normal,
            params: [[0u8; MAX_PARAM_LEN]; MAX_PARAMS],
            plens: [0usize; MAX_PARAMS],
            nparam: 0,
            subparam: false,
            osc_buf: [0u8; OSC_MAX],
            osc_len: 0,
        }
    }

    /// 喂一个字节,返回本字节的解析结果。
    pub fn feed(&mut self, byte: u8) -> ParserStep {
        match self.state {
            // -------- 正常字符流 --------
            AnsiState::Normal => {
                if byte == 0x1B {
                    self.state = AnsiState::Esc;
                    ParserStep::Consumed
                } else {
                    ParserStep::Raw(byte)
                }
            }
            // -------- ESC 已收到 --------
            AnsiState::Esc => match byte {
                b'[' => {
                    self.state = AnsiState::CsiBracket;
                    self.nparam = 0;
                    self.subparam = false;
                    for i in 0..MAX_PARAMS {
                        self.plens[i] = 0;
                    }
                    ParserStep::Consumed
                }
                b'O' => {
                    self.state = AnsiState::CsiO;
                    ParserStep::Consumed
                }
                b']' => {
                    // OSC 开始:清空载荷缓冲
                    self.state = AnsiState::Osc;
                    self.osc_len = 0;
                    ParserStep::Consumed
                }
                _ => {
                    self.state = AnsiState::Normal;
                    ParserStep::Consumed
                }
            },
            // -------- SS3 方向键(ESC O A/B/C/D)忽略 --------
            AnsiState::CsiO => {
                self.state = AnsiState::Normal;
                ParserStep::Consumed
            }
            // -------- OSC 载荷累积 --------
            AnsiState::Osc => match byte {
                0x07 => {
                    // BEL 终结
                    self.state = AnsiState::Normal;
                    ParserStep::Osc
                }
                0x1B => {
                    // 可能是 ST(ESC \)
                    self.state = AnsiState::OscEsc;
                    ParserStep::Consumed
                }
                _ => {
                    if self.osc_len < OSC_MAX {
                        self.osc_buf[self.osc_len] = byte;
                        self.osc_len += 1;
                    }
                    ParserStep::Consumed
                }
            },
            // -------- OSC 内 ESC 后,等待 '\' --------
            AnsiState::OscEsc => {
                self.state = AnsiState::Normal;
                if byte == b'\\' {
                    ParserStep::Osc
                } else {
                    // 畸形 ST:丢弃 OSC,不回送上屏
                    ParserStep::Consumed
                }
            }
            // -------- ESC [ 已收到,等待参数和命令 --------
            AnsiState::CsiBracket => match byte {
                b'?' => {
                    self.subparam = true;
                    ParserStep::Consumed
                }
                b'0'..=b'9' => {
                    // 开始积累第一个参数
                    self.nparam = 1;
                    let p = &mut self.params[0];
                    let l = &mut self.plens[0];
                    if *l < MAX_PARAM_LEN {
                        p[*l] = byte;
                        *l += 1;
                    }
                    self.state = AnsiState::Param;
                    ParserStep::Consumed
                }
                _ => {
                    self.state = AnsiState::Normal;
                    ParserStep::Csi { cmd: byte, nparam: 0, subparam: self.subparam }
                }
            },
            // -------- 正在累积 CSI 参数 --------
            AnsiState::Param => match byte {
                b'0'..=b'9' => {
                    let idx = if self.nparam == 0 { 0 } else { self.nparam - 1 };
                    let l = &mut self.plens[idx];
                    if *l < MAX_PARAM_LEN {
                        self.params[idx][*l] = byte;
                        *l += 1;
                    }
                    ParserStep::Consumed
                }
                b';' => {
                    if self.nparam < MAX_PARAMS {
                        self.nparam += 1;
                    }
                    ParserStep::Consumed
                }
                // 终止符,执行 CSI 命令
                _ => {
                    self.state = AnsiState::Normal;
                    let n = self.nparam;
                    let sub = self.subparam;
                    ParserStep::Csi { cmd: byte, nparam: n, subparam: sub }
                }
            },
        }
    }

    /// 取第 idx 个参数:None = 该位置**没有**参数(缺省),Some(0) = 显式写了 0。
    /// 调用方需要区分"缺省"与"显式 0"(如 CSI 光标位移)时必须用这个。
    pub fn get_param_opt(&self, idx: usize) -> Option<usize> {
        if idx >= self.nparam || self.plens[idx] == 0 {
            return None;
        }
        let mut v = 0usize;
        let l = self.plens[idx];
        for i in 0..l {
            v = v * 10 + (self.params[idx][i] - b'0') as usize;
        }
        Some(v)
    }

    /// 解析累积的十进制参数,默认值为 `default`(缺省或 0 值都取默认)。
    /// 保持既有语义供内核侧渲染器使用;需要区分显式 0 的调用方用
    /// get_param_opt。
    pub fn get_param(&self, idx: usize, default: usize) -> usize {
        match self.get_param_opt(idx) {
            Some(0) | None => default,
            Some(v) => v,
        }
    }

    /// 读取最近一条 OSC 载荷(终结后调用,下一条 OSC 开始时被清空)。
    pub fn get_osc(&self) -> &[u8] {
        &self.osc_buf[..self.osc_len]
    }
}

impl Default for AnsiParser {
    fn default() -> Self {
        AnsiParser::new()
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec;
    use std::vec::Vec;

    fn collect(seq: &[u8]) -> Vec<ParserStep> {
        let mut p = AnsiParser::new();
        seq.iter().map(|&b| p.feed(b)).collect()
    }

    #[test]
    fn plain_bytes_are_raw() {
        let steps = collect(b"abc");
        assert_eq!(steps, vec![ParserStep::Raw(b'a'), ParserStep::Raw(b'b'), ParserStep::Raw(b'c')]);
    }

    #[test]
    fn csi_supports_more_than_four_params() {
        // 真彩 SGR: ESC [ 38 ; 2 ; r ; g ; b m
        let mut p = AnsiParser::new();
        let mut last = ParserStep::Consumed;
        for &b in b"\x1b[38;2;10;20;30m" {
            last = p.feed(b);
        }
        match last {
            ParserStep::Csi { cmd, nparam, subparam } => {
                assert_eq!(cmd, b'm');
                assert_eq!(nparam, 5);
                assert!(!subparam);
                assert_eq!(p.get_param(0, 0), 38);
                assert_eq!(p.get_param(1, 0), 2);
                assert_eq!(p.get_param(2, 0), 10);
                assert_eq!(p.get_param(3, 0), 20);
                assert_eq!(p.get_param(4, 0), 30);
            }
            other => panic!("unexpected: {:?}", other),
        }
    }

    #[test]
    fn private_mode_flag() {
        let mut p = AnsiParser::new();
        let mut last = ParserStep::Consumed;
        for &b in b"\x1b[?25h" {
            last = p.feed(b);
        }
        match last {
            ParserStep::Csi { subparam, cmd, .. } => {
                assert!(subparam);
                assert_eq!(cmd, b'h');
            }
            other => panic!("unexpected: {:?}", other),
        }
    }

    #[test]
    fn osc_terminated_by_bel() {
        let mut p = AnsiParser::new();
        let mut last = ParserStep::Consumed;
        for &b in b"\x1b]0;hello\x07" {
            last = p.feed(b);
        }
        assert_eq!(last, ParserStep::Osc);
        assert_eq!(p.get_osc(), b"0;hello");
    }

    #[test]
    fn osc_terminated_by_st() {
        let mut p = AnsiParser::new();
        let mut last = ParserStep::Consumed;
        for &b in b"\x1b]2;title\x1b\\" {
            last = p.feed(b);
        }
        assert_eq!(last, ParserStep::Osc);
        assert_eq!(p.get_osc(), b"2;title");
    }

    #[test]
    fn escape_inner_bytes_never_raw() {
        let steps = collect(b"\x1b[31mX");
        // 只有最后的 X 是 Raw,序列内全部 Consumed/Csi
        assert!(steps[..steps.len() - 1].iter().all(|s| matches!(s, ParserStep::Consumed | ParserStep::Csi { .. })));
        assert_eq!(*steps.last().unwrap(), ParserStep::Raw(b'X'));
    }

    #[test]
    fn utf8_multibyte_decodes_once() {
        let mut st = Utf8State::default();
        let mut got = None;
        for &b in "中".as_bytes() {
            if let Utf8Step::Char(c) = decode_utf8_step(&mut st, b) {
                got = Some(c);
            }
        }
        assert_eq!(got, Some(0x4E2D));
    }
}
