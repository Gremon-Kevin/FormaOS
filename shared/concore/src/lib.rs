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

// ---------------------------------------------------------------------------
// 终端样式模型(内核 vga 与用户态 fbconsole 共用)
// ---------------------------------------------------------------------------

/// 单个颜色槽:默认色 / 调色板索引(16 或 256 色)/ 24bit 真彩。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ColorSlot {
    /// 终端默认前景或背景(由渲染侧映射到具体 RGB)
    Default,
    /// 调色板索引:0-15 标准/亮色,16-255 扩展色
    Palette(u8),
    /// 24bit 真彩色
    Rgb(u8, u8, u8),
}

/// 单格完整样式:前景/背景 + 七个属性位。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Style {
    pub fg: ColorSlot,
    pub bg: ColorSlot,
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    pub underline: bool,
    pub blink: bool,
    pub reverse: bool,
    pub strike: bool,
}

impl Style {
    /// 终端默认样式:默认前景 on 默认背景,无属性。
    pub const fn terminal_default() -> Style {
        Style {
            fg: ColorSlot::Default,
            bg: ColorSlot::Default,
            bold: false,
            dim: false,
            italic: false,
            underline: false,
            blink: false,
            reverse: false,
            strike: false,
        }
    }
}

/// C0 控制字符动作。内核 vga 与用户态 fbconsole 共用这一张表:
/// 任何 C0/DEL 都**不得**进入 UTF-8 字形路径(否则会被当成缺字画占位框)。
/// ESC(0x1B)由 ANSI 状态机消费,不会作为 Raw 到达这里。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ControlAction {
    Tab,
    Newline,
    Backspace,
    CarriageReturn,
    Ignore,
}

/// 控制字节 → 动作;None 表示普通可打印字节/UTF-8 续字节。
pub fn control_action(byte: u8) -> Option<ControlAction> {
    match byte {
        0x08 => Some(ControlAction::Backspace),
        0x09 => Some(ControlAction::Tab),
        0x0A | 0x0B | 0x0C => Some(ControlAction::Newline),
        0x0D => Some(ControlAction::CarriageReturn),
        0x00 | 0x07 | 0x0E..=0x1A | 0x1C..=0x1F | 0x7F => Some(ControlAction::Ignore),
        _ => None,
    }
}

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
                // 中间字节(DECSCUSR 的 `CSI Ps SP q`):忽略但继续等终结符,
                // 不能把空格当终结命令,否则后面的 q 会作为普通字符上屏。
                b' ' => ParserStep::Consumed,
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

    /// CSI m(SGR):按 ECMA-48 顺序把当前序列参数应用到 `style`。
    ///
    /// 支持:0/1/2/3/4/5/6/7/9/22/23/24/25/27/29;30-37、40-47;
    /// 90-97、100-107;38;5;n、48;5;n;38;2;r;g;b、48;2;r;g;b;
    /// 39/49。空参数(裸 ESC[m)按 0 处理。21(双下划线)按单下划线
    /// 处理——点阵终端没有第二根线可画。
    pub fn apply_sgr(&self, style: &mut Style) {
        // 缺省参数(裸 m 或参数槽为空)按 0 处理。
        if self.nparam == 0 {
            *style = Style::terminal_default();
            return;
        }
        let val = |idx: usize| -> usize {
            if idx >= self.nparam {
                return 0;
            }
            let mut v = 0usize;
            for i in 0..self.plens[idx] {
                v = v * 10 + (self.params[idx][i] - b'0') as usize;
            }
            v
        };
        let mut i = 0usize;
        while i < self.nparam {
            let p = val(i);
            match p {
                0 => *style = Style::terminal_default(),
                1 => style.bold = true,
                2 => style.dim = true,
                3 => style.italic = true,
                4 => style.underline = true,
                5 | 6 => style.blink = true,
                7 => style.reverse = true,
                9 => style.strike = true,
                21 => style.underline = true,
                22 => {
                    style.bold = false;
                    style.dim = false;
                }
                23 => style.italic = false,
                24 => style.underline = false,
                25 => style.blink = false,
                27 => style.reverse = false,
                29 => style.strike = false,
                // ANSI 色号 → CGA 索引(红蓝顺序不同,见 ansi16_to_cga)。
                30..=37 => style.fg = ColorSlot::Palette(ansi16_to_cga((p - 30) as u8)),
                40..=47 => style.bg = ColorSlot::Palette(ansi16_to_cga((p - 40) as u8)),
                90..=97 => style.fg = ColorSlot::Palette(ansi16_to_cga((p - 90 + 8) as u8)),
                100..=107 => style.bg = ColorSlot::Palette(ansi16_to_cga((p - 100 + 8) as u8)),
                38 => {
                    if let Some((slot, adv)) = self.extended_color(i, val) {
                        style.fg = slot;
                        i += adv;
                    }
                }
                48 => {
                    if let Some((slot, adv)) = self.extended_color(i, val) {
                        style.bg = slot;
                        i += adv;
                    }
                }
                39 => style.fg = ColorSlot::Default,
                49 => style.bg = ColorSlot::Default,
                _ => {}
            }
            i += 1;
        }
    }

    /// 解析 38/48 后的扩展颜色,返回 (颜色, 额外消耗的参数数)。
    /// `38;5;n`(adv=2)或 `38;2;r;g;b`(adv=4)。
    fn extended_color(
        &self,
        i: usize,
        val: impl Fn(usize) -> usize,
    ) -> Option<(ColorSlot, usize)> {
        let mode = val(i + 1);
        match mode {
            5 => {
                let n = val(i + 2) as u8;
                // xterm 256 色表的前 16 项就是 ANSI 16 色(红=1、蓝=4),
                // 而 palette_rgb 的 0..16 是 CGA 硬件顺序,必须同 SGR
                // 一样换算;17.. 是标准立方体/灰阶,原样使用。
                let idx = if n < 16 { ansi16_to_cga(n) } else { n };
                Some((ColorSlot::Palette(idx), 2))
            }
            2 => {
                let r = val(i + 2) as u8;
                let g = val(i + 3) as u8;
                let b = val(i + 4) as u8;
                Some((ColorSlot::Rgb(r, g, b), 4))
            }
            _ => None,
        }
    }
}

impl Default for AnsiParser {
    fn default() -> Self {
        AnsiParser::new()
    }
}

/// ANSI SGR 颜色号(0..7)→ CGA 调色板索引。
///
/// 两套顺序**不同**:ANSI 是 黑红绿黄蓝紫青白(红=1、蓝=4),CGA 硬件
/// 调色板是 黑蓝绿青红紫棕白(蓝=1、红=4)。`30..=37` 直接相减会把红蓝
/// 对调——提示符 `44`(蓝底)变红底,`38;5;117` 的浅蓝高亮变橙。此前的
/// BGR/RGB 分支也正好反着,两个错在 8 个基色上恰好互相抵消,所以 16 色
/// 看着"对",只有 256 色/真彩(如 `48;2;32;40;64`)露馅(实机截图
/// `rgb(64,40,32)`)。
const ANSI_TO_CGA: [u8; 8] = [0, 4, 2, 6, 1, 5, 3, 7];
/// 亮色 90..97 / 100..107 同构,索引 +8。
const ANSI_TO_CGA_BRIGHT: [u8; 8] = [8, 12, 10, 14, 9, 13, 11, 15];

/// ANSI 16 色号(0..15,xterm 256 色表的前 16 项就是它)→ CGA 索引。
#[inline]
pub fn ansi16_to_cga(n: u8) -> u8 {
    if n < 8 {
        ANSI_TO_CGA[n as usize]
    } else {
        ANSI_TO_CGA_BRIGHT[(n & 7) as usize]
    }
}

/// 调色板索引 → RGB。0-15 标准 CGA 色;16-231 为 6×6×6 立方体;
/// 232-255 为 24 级灰阶。内核 vga 与 UCR 共用,保证同索引同色。
pub fn palette_rgb(index: u8) -> (u8, u8, u8) {
    const CGA: [(u8, u8, u8); 16] = [
        (0, 0, 0), (0, 0, 170), (0, 170, 0), (0, 170, 170),
        (170, 0, 0), (170, 0, 170), (170, 85, 0), (170, 170, 170),
        (85, 85, 85), (85, 85, 255), (85, 255, 85), (85, 255, 255),
        (255, 85, 85), (255, 85, 255), (255, 255, 85), (255, 255, 255),
    ];
    if index < 16 {
        return CGA[index as usize];
    }
    if index < 232 {
        const STEP: [u8; 6] = [0, 95, 135, 175, 215, 255];
        let n = (index - 16) as usize;
        let r = n / 36;
        let g = (n / 6) % 6;
        let b = n % 6;
        return (STEP[r], STEP[g], STEP[b]);
    }
    let v = 8 + (index - 232) * 10;
    (v, v, v)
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

    fn run_sgr(seq: &[u8]) -> Style {
        let mut p = AnsiParser::new();
        for &b in seq {
            p.feed(b);
        }
        let mut s = Style::terminal_default();
        p.apply_sgr(&mut s);
        s
    }

    #[test]
    fn sgr_bare_m_resets() {
        let s = run_sgr(b"\x1b[m");
        assert_eq!(s, Style::terminal_default());
    }

    #[test]
    fn sgr_basic_fg_color() {
        // ANSI 31 = 红 → CGA 4;CGA 1 是蓝。这两套顺序不同,不能直接相减。
        let s = run_sgr(b"\x1b[31m");
        assert_eq!(s.fg, ColorSlot::Palette(4));
        let s = run_sgr(b"\x1b[94m");
        assert_eq!(s.fg, ColorSlot::Palette(9));
        let s = run_sgr(b"\x1b[34m");
        assert_eq!(s.fg, ColorSlot::Palette(1));
        let s = run_sgr(b"\x1b[97m");
        assert_eq!(s.fg, ColorSlot::Palette(15));
    }

    #[test]
    fn sgr_256_color() {
        let s = run_sgr(b"\x1b[38;5;200m");
        assert_eq!(s.fg, ColorSlot::Palette(200));
        let s = run_sgr(b"\x1b[48;5;17m");
        assert_eq!(s.bg, ColorSlot::Palette(17));
        // 256 色表的前 16 项是 ANSI 16 色,同样要换算红蓝。
        let s = run_sgr(b"\x1b[38;5;1m");
        assert_eq!(s.fg, ColorSlot::Palette(4));
        let s = run_sgr(b"\x1b[38;5;12m");
        assert_eq!(s.fg, ColorSlot::Palette(9));
        let s = run_sgr(b"\x1b[38;5;15m");
        assert_eq!(s.fg, ColorSlot::Palette(15));
    }

    #[test]
    fn ansi16_to_cga_swaps_red_and_blue_only() {
        assert_eq!(ansi16_to_cga(0), 0); // 黑
        assert_eq!(ansi16_to_cga(1), 4); // 红
        assert_eq!(ansi16_to_cga(2), 2); // 绿
        assert_eq!(ansi16_to_cga(3), 6); // 黄(棕)
        assert_eq!(ansi16_to_cga(4), 1); // 蓝
        assert_eq!(ansi16_to_cga(5), 5); // 紫
        assert_eq!(ansi16_to_cga(6), 3); // 青
        assert_eq!(ansi16_to_cga(7), 7); // 白
        assert_eq!(ansi16_to_cga(9), 12); // 亮红
        assert_eq!(ansi16_to_cga(12), 9); // 亮蓝
        assert_eq!(ansi16_to_cga(15), 15); // 亮白
    }

    #[test]
    fn sgr_truecolor() {
        let s = run_sgr(b"\x1b[38;2;10;20;30m");
        assert_eq!(s.fg, ColorSlot::Rgb(10, 20, 30));
    }

    #[test]
    fn sgr_bold_and_reset() {
        let s = run_sgr(b"\x1b[1m");
        assert!(s.bold);
        let s = run_sgr(b"\x1b[1;0m");
        assert!(!s.bold);
        assert_eq!(s, Style::terminal_default());
    }

    #[test]
    fn palette_256_cube_and_gray() {
        assert_eq!(palette_rgb(16), (0, 0, 0));
        assert_eq!(palette_rgb(231), (255, 255, 255));
        assert_eq!(palette_rgb(232), (8, 8, 8));
        assert_eq!(palette_rgb(255), (238, 238, 238));
        assert_eq!(palette_rgb(1), (0, 0, 170));
    }

    #[test]
    fn sgr_attribute_flags() {
        let s = run_sgr(b"\x1b[2m");
        assert!(s.dim);
        let s = run_sgr(b"\x1b[3m");
        assert!(s.italic);
        let s = run_sgr(b"\x1b[4m");
        assert!(s.underline);
        let s = run_sgr(b"\x1b[5m");
        assert!(s.blink);
        let s = run_sgr(b"\x1b[6m");
        assert!(s.blink); // 6 也映射 blink
        let s = run_sgr(b"\x1b[7m");
        assert!(s.reverse);
        let s = run_sgr(b"\x1b[9m");
        assert!(s.strike);
        let s = run_sgr(b"\x1b[21m");
        assert!(s.underline); // 21 = 双下划线,点阵终端降级为单下划线
    }

    #[test]
    fn sgr_attribute_clears() {
        // 先置位再用对应关闭码清除
        let s = run_sgr(b"\x1b[1;2;22m");
        assert!(!s.bold);
        assert!(!s.dim);
        let s = run_sgr(b"\x1b[3;23m");
        assert!(!s.italic);
        let s = run_sgr(b"\x1b[4;24m");
        assert!(!s.underline);
        let s = run_sgr(b"\x1b[5;25m");
        assert!(!s.blink);
        let s = run_sgr(b"\x1b[7;27m");
        assert!(!s.reverse);
        let s = run_sgr(b"\x1b[9;29m");
        assert!(!s.strike);
    }

    #[test]
    fn csi_space_intermediate_reaches_final() {
        // DECSCUSR: ESC [ 5 SP q。空格是中间字节,不能当终结符,
        // 否则 q 会作为普通字符上屏。
        let mut p = AnsiParser::new();
        let mut last = None;
        for &b in b"\x1b[5 q" {
            if let ParserStep::Csi { cmd, nparam, subparam } = p.feed(b) {
                last = Some((cmd, nparam, subparam));
            }
        }
        assert_eq!(last, Some((b'q', 1, false)));
        assert_eq!(p.get_param(0, 0), 5);
    }

    #[test]
    fn control_actions_cover_c0() {
        assert_eq!(control_action(0x09), Some(ControlAction::Tab));
        assert_eq!(control_action(0x0A), Some(ControlAction::Newline));
        assert_eq!(control_action(0x0D), Some(ControlAction::CarriageReturn));
        assert_eq!(control_action(0x08), Some(ControlAction::Backspace));
        for b in [0x00u8, 0x07, 0x0E, 0x1A, 0x1C, 0x1F, 0x7F] {
            assert_eq!(control_action(b), Some(ControlAction::Ignore));
        }
        // 0x1B 由 ANSI 状态机消费;可打印字节与 UTF-8 续字节不受影响。
        assert_eq!(control_action(0x1B), None);
        assert_eq!(control_action(b'a'), None);
        assert_eq!(control_action(0x80), None);
    }

    #[test]
    fn sgr_background_colors() {
        let s = run_sgr(b"\x1b[42m");
        assert_eq!(s.bg, ColorSlot::Palette(2));
        let s = run_sgr(b"\x1b[104m");
        assert_eq!(s.bg, ColorSlot::Palette(9)); // 亮蓝底
        // 提示符实际用的 44(蓝底)必须是 CGA 1,否则整条提示符变红底。
        let s = run_sgr(b"\x1b[44m");
        assert_eq!(s.bg, ColorSlot::Palette(1));
    }

    #[test]
    fn sgr_default_color_reset() {
        let s = run_sgr(b"\x1b[31;39m");
        assert_eq!(s.fg, ColorSlot::Default);
        let s = run_sgr(b"\x1b[44;49m");
        assert_eq!(s.bg, ColorSlot::Default);
    }

    #[test]
    fn sgr_combined_attributes_and_color() {
        let s = run_sgr(b"\x1b[1;4;31;44m");
        assert!(s.bold);
        assert!(s.underline);
        assert_eq!(s.fg, ColorSlot::Palette(4));
        assert_eq!(s.bg, ColorSlot::Palette(1));
    }

    #[test]
    fn palette_cube_mid_values() {
        // n=1 → b=1 → (0,0,STEP[1]=95)
        assert_eq!(palette_rgb(17), (0, 0, 95));
        // n=6 → g=1,b=0 → (0,95,0)
        assert_eq!(palette_rgb(22), (0, 95, 0));
        // n=36 → r=1 → (95,0,0)
        assert_eq!(palette_rgb(52), (95, 0, 0));
        // 灰阶中间:232→8, 240 → 8+8*10=88
        assert_eq!(palette_rgb(240), (88, 88, 88));
    }
}
