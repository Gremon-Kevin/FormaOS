// term/src/vt.rs — 最小但够用的 VT 终端状态机（xterm 子集）。
//
// 只实现"跑交互式 shell + 常见 TUI（less/vim/htop）"所必需的序列：
//   · C0 控制字符（BEL/BS/HT/LF/VT/FF/CR）
//   · ESC 7/8、D、E、M、c
//   · CSI：光标移动/定位、擦除、插入删除行/字符、滚动、SGR（16/256/24bit）、
//     DECSTBM 滚动区、DECSCUSR 光标形状、DSR 位置回传、?25 光标可见、
//     ?1049 备用屏
//   · OSC 0/2 标题（只取标题，其它 OSC 丢弃）
//   · UTF-8（含 CJK 双宽），自动换行 + 待换行标志（DECAWM）
//
// 明确不做：鼠标上报、括号粘贴、六点图（Sixel）、字符集切换、滚动条回看。
// 这些不影响"能用"，但会在文档里列成残余。

pub const COL_DEFAULT_FG: u32 = 0xFFFF_FFFF;
pub const COL_DEFAULT_BG: u32 = 0xFFFF_FFFE;

pub const A_BOLD: u8 = 1;
pub const A_DIM: u8 = 2;
pub const A_ITALIC: u8 = 4;
pub const A_UNDERLINE: u8 = 8;
pub const A_REVERSE: u8 = 16;
pub const A_INVIS: u8 = 32;

/// DECSCUSR 的光标形状。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CursorStyle {
    Block,
    Underline,
    Bar,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Cell {
    pub ch: char,
    pub fg: u32,
    pub bg: u32,
    pub attr: u8,
}

impl Cell {
    pub const fn blank() -> Self {
        Cell {
            ch: ' ',
            fg: COL_DEFAULT_FG,
            bg: COL_DEFAULT_BG,
            attr: 0,
        }
    }
}

/// 16 色基础调色板（ARGB）。深色主题下也能看清；SGR 30-37/90-97 直接取这里。
pub fn basic_color(i: u32) -> u32 {
    const P: [u32; 16] = [
        0x001C_1C22, // 0 black（不纯黑，避免和背景糊在一起）
        0x00E0_6C75, // 1 red
        0x009E_D07A, // 2 green
        0x00E5_C07B, // 3 yellow
        0x007A_A2F2, // 4 blue
        0x00C6_8DE0, // 5 magenta
        0x0062_C7C9, // 6 cyan
        0x00D8_D8E0, // 7 white
        0x005C_5C68, // 8 bright black
        0x00FF_8B95, // 9 bright red
        0x00B8_E994, // 10 bright green
        0x00FF_D9A0, // 11 bright yellow
        0x009D_C0FF, // 12 bright blue
        0x00E0_AEEF, // 13 bright magenta
        0x0088_E0E2, // 14 bright cyan
        0x00F5_F5FA, // 15 bright white
    ];
    P[(i & 15) as usize]
}

/// 256 色：0-15 基础，16-231 6×6×6 立方，232-255 灰阶。
fn color256(i: u32) -> u32 {
    if i < 16 {
        return basic_color(i);
    }
    if i < 232 {
        let n = i - 16;
        let r = n / 36;
        let g = (n % 36) / 6;
        let b = n % 6;
        let lv = |v: u32| -> u32 {
            if v == 0 {
                0
            } else {
                55 + v * 40
            }
        };
        return (lv(r) << 16) | (lv(g) << 8) | lv(b);
    }
    let v = 8 + (i - 232) * 10;
    (v << 16) | (v << 8) | v
}

/// CJK / emoji 双宽判定（覆盖常见区段，不追求 Unicode 全表）。
pub fn char_width(c: char) -> usize {
    let cp = c as u32;
    if cp < 0x20 {
        return 0;
    }
    if (0x1100..=0x115F).contains(&cp)
        || (0x2E80..=0x303E).contains(&cp)
        || (0x3041..=0x33FF).contains(&cp)
        || (0x3400..=0x4DBF).contains(&cp)
        || (0x4E00..=0x9FFF).contains(&cp)
        || (0xA000..=0xA4CF).contains(&cp)
        || (0xAC00..=0xD7A3).contains(&cp)
        || (0xF900..=0xFAFF).contains(&cp)
        || (0xFE10..=0xFE19).contains(&cp)
        || (0xFE30..=0xFE6F).contains(&cp)
        || (0xFF00..=0xFF60).contains(&cp)
        || (0xFFE0..=0xFFE6).contains(&cp)
        || (0x1F300..=0x1F64F).contains(&cp)
        || (0x1F900..=0x1F9FF).contains(&cp)
        || (0x20000..=0x3FFFD).contains(&cp)
    {
        2
    } else {
        1
    }
}

struct Saved {
    cx: usize,
    cy: usize,
    fg: u32,
    bg: u32,
    attr: u8,
    style: CursorStyle,
}

/// 备用屏：整块网格 + 光标（切回时主屏原样恢复）。
struct AltScreen {
    cells: Vec<Cell>,
    cx: usize,
    cy: usize,
}

/// 回滚历史保留行数（真实 xterm 默认 64 行起步，这里取 512 行就够用）。
pub const HIST_MAX: usize = 512;

pub struct Vt {
    pub cols: usize,
    pub rows: usize,
    cells: Vec<Cell>,
    pub cx: usize,
    pub cy: usize,
    fg: u32,
    bg: u32,
    attr: u8,
    top: usize,
    bot: usize,
    wrap_pending: bool,
    autowrap: bool,
    saved: Option<Saved>,
    alt: Option<AltScreen>,
    pub cursor_visible: bool,
    pub cursor_style: CursorStyle,
    pub reply: Vec<u8>,
    pub title: Option<String>,
    pub dirty: bool,

    /// 滚出主屏顶部的历史行（滚轮回滚用；备用屏不记录）。
    /// 上限见 `HIST_MAX`，满了丢最旧的一行——和 xterm 的
    /// `saveLines` 同语义，不做无限增长。
    history: Vec<Vec<Cell>>,

    // 解析器状态
    state: u8,
    params: [u32; 16],
    nparams: usize,
    private: bool,
    inter: u8,
    utf8: [u8; 4],
    utf8_n: usize,
    utf8_need: usize,
    osc: String,
}

const ST_GROUND: u8 = 0;
const ST_ESC: u8 = 1;
const ST_CSI: u8 = 2;
const ST_OSC: u8 = 3;
const ST_OSC_ESC: u8 = 4;

impl Vt {
    pub fn new(cols: usize, rows: usize) -> Self {
        let mut v = Vt {
            cols: cols.max(2),
            rows: rows.max(2),
            cells: Vec::new(),
            cx: 0,
            cy: 0,
            fg: COL_DEFAULT_FG,
            bg: COL_DEFAULT_BG,
            attr: 0,
            top: 0,
            bot: rows.max(2) - 1,
            wrap_pending: false,
            autowrap: true,
            saved: None,
            alt: None,
            cursor_visible: true,
            cursor_style: CursorStyle::Block,
            reply: Vec::new(),
            title: None,
            dirty: true,
            history: Vec::new(),
            state: ST_GROUND,
            params: [0; 16],
            nparams: 0,
            private: false,
            inter: 0,
            utf8: [0; 4],
            utf8_n: 0,
            utf8_need: 0,
            osc: String::new(),
        };
        v.fill_blank();
        v
    }

    fn fill_blank(&mut self) {
        self.cells = vec![Cell::blank(); self.cols * self.rows];
    }

    pub fn cell(&self, x: usize, y: usize) -> Cell {
        self.cells[y * self.cols + x]
    }

    /// 回滚历史行数（= 从顶端能往上滚多少行）。
    pub fn history_len(&self) -> usize {
        self.history.len()
    }

    /// 是否在主屏（没进 alt screen）。主屏才允许本地回滚快捷键：
    /// 全屏应用（vim/less 走 alternate screen）的 PageUp 必须原样给它。
    pub fn on_main_screen(&self) -> bool {
        self.alt.is_none()
    }

    /// 回滚视图：`y` 是"离当前画面顶部往上第几行"（0 = 屏幕第一行）。
    /// 落进历史区就取历史行，否则取当前网格——出界给空白单元，
    /// 这样调用者可以用同一个坐标空间画整屏，不用分两套循环。
    pub fn cell_scrolled(&self, x: usize, y: usize) -> Cell {
        let hl = self.history.len();
        if y < hl {
            let line = &self.history[hl - 1 - y];
            line.get(x).copied().unwrap_or_else(Cell::blank)
        } else {
            let ry = y - hl;
            if ry < self.rows {
                self.cell(x, ry)
            } else {
                Cell::blank()
            }
        }
    }

    pub fn resize(&mut self, cols: usize, rows: usize) {
        let (cols, rows) = (cols.max(2), rows.max(2));
        if cols == self.cols && rows == self.rows {
            return;
        }
        let mut nc = vec![Cell::blank(); cols * rows];
        let copy_rows = rows.min(self.rows);
        let copy_cols = cols.min(self.cols);
        for y in 0..copy_rows {
            for x in 0..copy_cols {
                nc[y * cols + x] = self.cells[y * self.cols + x];
            }
        }
        self.cols = cols;
        self.rows = rows;
        self.cells = nc;
        self.cx = self.cx.min(cols - 1);
        self.cy = self.cy.min(rows - 1);
        self.top = 0;
        self.bot = rows - 1;
        self.wrap_pending = false;
        self.dirty = true;
    }

    pub fn reset(&mut self) {
        let (cols, rows) = (self.cols, self.rows);
        *self = Vt::new(cols, rows);
    }

    pub fn feed(&mut self, data: &[u8]) {
        for &b in data {
            self.byte(b);
        }
        self.dirty = true;
    }

    fn byte(&mut self, b: u8) {
        match self.state {
            ST_GROUND => match b {
                0x1b => self.state = ST_ESC,
                0x00..=0x1f => self.control(b),
                0x7f => {}
                _ => self.utf8_byte(b),
            },
            ST_ESC => match b {
                b'[' => {
                    self.state = ST_CSI;
                    self.nparams = 0;
                    self.private = false;
                    self.inter = 0;
                    self.params = [0; 16];
                }
                b']' => self.state = ST_OSC,
                b'7' => {
                    self.save_cursor();
                    self.state = ST_GROUND;
                }
                b'8' => {
                    self.restore_cursor();
                    self.state = ST_GROUND;
                }
                b'D' => {
                    self.linefeed();
                    self.state = ST_GROUND;
                }
                b'E' => {
                    self.linefeed();
                    self.cx = 0;
                    self.state = ST_GROUND;
                }
                b'M' => {
                    self.reverse_index();
                    self.state = ST_GROUND;
                }
                b'c' => {
                    self.reset();
                    self.state = ST_GROUND;
                }
                b'(' | b')' | b'*' | b'+' | b'-' | b'#' | b'%' => {
                    // 字符集/线宽选择：吞掉下一个字节
                    self.state = ST_ESC + 0x10;
                }
                _ => self.state = ST_GROUND,
            },
            // 吞一字节的 ESC 中间态（字符集选择等）
            s if s == ST_ESC + 0x10 => {
                self.state = ST_GROUND;
            }
            ST_CSI => {
                if b.is_ascii_digit() {
                    let v = &mut self.params[self.nparams.min(15)];
                    *v = v.saturating_mul(10).saturating_add((b - b'0') as u32);
                } else if b == b';' {
                    if self.nparams < 15 {
                        self.nparams += 1;
                    }
                } else if b == b'?' {
                    self.private = true;
                } else if (0x40..=0x7e).contains(&b) {
                    let np = self.nparams + 1;
                    self.nparams = np;
                    let p0 = self.params[0];
                    let p1 = self.params[1];
                    let np_final = np;
                    self.csi(b, p0, p1, np_final);
                    self.state = ST_GROUND;
                } else if b >= 0x20 {
                    self.inter = b;
                }
            }
            ST_OSC => {
                if b == 0x07 {
                    self.osc_end();
                    self.state = ST_GROUND;
                } else if b == 0x1b {
                    self.state = ST_OSC_ESC;
                } else if self.osc.len() < 256 {
                    self.osc.push(b as char);
                }
            }
            ST_OSC_ESC => {
                if b == b'\\' {
                    self.osc_end();
                }
                self.state = ST_GROUND;
            }
            _ => self.state = ST_GROUND,
        }
    }

    fn osc_end(&mut self) {
        // OSC 0/2 = 窗口/图标标题：`0;标题` / `2;标题`。其它（超链接、颜色查询）
        // 一律丢弃，不改变网格。
        let s = core::mem::take(&mut self.osc);
        if let Some((cmd, val)) = s.split_once(';') {
            if cmd == "0" || cmd == "2" {
                let t = val.trim();
                if !t.is_empty() {
                    self.title = Some(t.to_string());
                }
            }
        }
    }

    fn control(&mut self, b: u8) {
        match b {
            0x07 => {}
            0x08 => {
                self.cx = self.cx.saturating_sub(1);
                self.wrap_pending = false;
            }
            0x09 => {
                let next = ((self.cx / 8) + 1) * 8;
                self.cx = next.min(self.cols - 1);
                self.wrap_pending = false;
            }
            0x0a | 0x0b | 0x0c => self.linefeed(),
            0x0d => {
                self.cx = 0;
                self.wrap_pending = false;
            }
            _ => {}
        }
    }

    fn utf8_byte(&mut self, b: u8) {
        if self.utf8_n == 0 {
            if b < 0x80 {
                self.put_char(b as char);
                return;
            }
            let need = if b >= 0xF0 {
                4
            } else if b >= 0xE0 {
                3
            } else if b >= 0xC0 {
                2
            } else {
                self.utf8_n = 0;
                return;
            };
            self.utf8[0] = b;
            self.utf8_n = 1;
            self.utf8_need = need;
            return;
        }
        self.utf8[self.utf8_n] = b;
        self.utf8_n += 1;
        if self.utf8_n == self.utf8_need {
            let n = self.utf8_n;
            self.utf8_n = 0;
            if let Ok(s) = core::str::from_utf8(&self.utf8[..n]) {
                if let Some(c) = s.chars().next() {
                    self.put_char(c);
                }
            }
        }
    }

    fn put_char(&mut self, c: char) {
        let w = char_width(c);
        if w == 0 {
            return;
        }
        if self.wrap_pending {
            if self.autowrap {
                self.cx = 0;
                self.linefeed();
            }
            self.wrap_pending = false;
        }
        if w == 2 && self.cx + 1 >= self.cols {
            if self.autowrap {
                self.cx = 0;
                self.linefeed();
            } else {
                self.cx = self.cols.saturating_sub(2);
            }
        }
        let idx = self.cy * self.cols + self.cx;
        self.cells[idx] = Cell {
            ch: c,
            fg: self.fg,
            bg: self.bg,
            attr: self.attr,
        };
        if w == 2 {
            let idx2 = idx + 1;
            if idx2 < self.cells.len() {
                self.cells[idx2] = Cell {
                    ch: '\0',
                    fg: self.fg,
                    bg: self.bg,
                    attr: self.attr,
                };
            }
        }
        self.cx += w;
        if self.cx >= self.cols {
            self.cx = self.cols - 1;
            self.wrap_pending = true;
        }
    }

    fn linefeed(&mut self) {
        self.wrap_pending = false;
        if self.cy == self.bot {
            self.scroll_up(1);
        } else if self.cy + 1 < self.rows {
            self.cy += 1;
        }
    }

    fn reverse_index(&mut self) {
        if self.cy == self.top {
            self.scroll_down(1);
        } else {
            self.cy = self.cy.saturating_sub(1);
        }
    }

    fn scroll_up(&mut self, n: usize) {
        let (top, bot, cols) = (self.top, self.bot, self.cols);
        let n = n.min(bot - top + 1);
        if n == 0 {
            return;
        }
        // 主屏整屏滚动（top==0、无备用屏）才进历史；DECSTBM 局部滚动
        // 和全屏应用（alt screen）滚出去的行本来就不该出现在回滚里。
        if top == 0 && self.alt.is_none() {
            for k in 0..n {
                let row = k * cols;
                self.history
                    .push(self.cells[row..row + cols].to_vec());
            }
            while self.history.len() > HIST_MAX {
                self.history.remove(0);
            }
        }
        let src = (top + n) * cols;
        let len = (bot + 1 - top - n) * cols;
        let dst = top * cols;
        self.cells.copy_within(src..src + len, dst);
        for i in 0..n * cols {
            self.cells[(bot + 1 - n) * cols + i] = Cell::blank();
        }
    }

    fn scroll_down(&mut self, n: usize) {
        let (top, bot, cols) = (self.top, self.bot, self.cols);
        let n = n.min(bot - top + 1);
        if n == 0 {
            return;
        }
        let src = top * cols;
        let len = (bot + 1 - top - n) * cols;
        let dst = (top + n) * cols;
        self.cells.copy_within(src..src + len, dst);
        for i in 0..n * cols {
            self.cells[top * cols + i] = Cell::blank();
        }
    }

    fn erase_cells(&mut self, from: usize, count: usize) {
        let end = (from + count).min(self.cy * self.cols + self.cols).min(self.cells.len());
        for i in from..end {
            self.cells[i] = Cell::blank();
        }
    }

    fn save_cursor(&mut self) {
        self.saved = Some(Saved {
            cx: self.cx,
            cy: self.cy,
            fg: self.fg,
            bg: self.bg,
            attr: self.attr,
            style: self.cursor_style,
        });
    }

    fn restore_cursor(&mut self) {
        if let Some(s) = self.saved.take() {
            self.cx = s.cx.min(self.cols - 1);
            self.cy = s.cy.min(self.rows - 1);
            self.fg = s.fg;
            self.bg = s.bg;
            self.attr = s.attr;
            self.cursor_style = s.style;
        }
    }

    fn csi(&mut self, fin: u8, p0: u32, p1: u32, np: usize) {
        let def1 = if p0 == 0 { 1 } else { p0 } as usize;
        match fin {
            b'A' => self.cy = self.cy.saturating_sub(def1),
            b'B' => {
                self.cy = (self.cy + def1).min(self.rows - 1);
            }
            b'C' => {
                self.cx = (self.cx + def1).min(self.cols - 1);
            }
            b'D' => self.cx = self.cx.saturating_sub(def1),
            b'E' => {
                self.cy = (self.cy + def1).min(self.rows - 1);
                self.cx = 0;
            }
            b'F' => {
                self.cy = self.cy.saturating_sub(def1);
                self.cx = 0;
            }
            b'G' | b'`' => self.cx = (def1 - 1).min(self.cols - 1),
            b'd' => self.cy = (def1 - 1).min(self.rows - 1),
            b'H' | b'f' => {
                let r = if p0 == 0 { 1 } else { p0 } as usize;
                let c = if np >= 2 && p1 != 0 { p1 } else { 1 } as usize;
                self.cy = (r - 1).min(self.rows - 1);
                self.cx = (c - 1).min(self.cols - 1);
                self.wrap_pending = false;
            }
            b'J' => {
                let base = self.cy * self.cols;
                match p0 {
                    0 => {
                        // 光标到屏幕末尾
                        let from = base + self.cx;
                        for i in from..self.cells.len() {
                            self.cells[i] = Cell::blank();
                        }
                    }
                    1 => {
                        let upto = base + self.cx + 1;
                        for i in 0..upto {
                            self.cells[i] = Cell::blank();
                        }
                    }
                    2 | 3 => self.fill_blank(),
                    _ => {}
                }
            }
            b'K' => {
                let base = self.cy * self.cols;
                match p0 {
                    0 => self.erase_cells(base + self.cx, self.cols - self.cx),
                    1 => {
                        for i in base..base + self.cx + 1 {
                            self.cells[i] = Cell::blank();
                        }
                    }
                    2 => self.erase_cells(base, self.cols),
                    _ => {}
                }
            }
            b'X' => self.erase_cells(self.cy * self.cols + self.cx, def1),
            b'L' => {
                if self.cy >= self.top && self.cy <= self.bot {
                    self.scroll_down_at(self.cy, def1);
                }
            }
            b'M' => {
                if self.cy >= self.top && self.cy <= self.bot {
                    self.scroll_up_at(self.cy, def1);
                }
            }
            b'P' => {
                let row = self.cy * self.cols;
                let from = row + self.cx;
                let n = def1.min(self.cols - self.cx);
                let end = row + self.cols;
                self.cells.copy_within(from + n..end, from);
                for i in 0..n {
                    self.cells[end - n + i] = Cell::blank();
                }
            }
            b'@' => {
                let row = self.cy * self.cols;
                let from = row + self.cx;
                let n = def1.min(self.cols - self.cx);
                let end = row + self.cols;
                let len = end - from - n;
                self.cells.copy_within(from..from + len, from + n);
                for i in 0..n {
                    self.cells[from + i] = Cell::blank();
                }
            }
            b'S' => self.scroll_up(def1),
            b'T' => self.scroll_down(def1),
            b'm' => self.sgr(np),
            b'r' => {
                let t = if p0 == 0 { 1 } else { p0 } as usize;
                let b = if p1 == 0 { self.rows } else { p1 as usize };
                if t < b && b <= self.rows {
                    self.top = t - 1;
                    self.bot = b - 1;
                    self.cx = 0;
                    self.cy = self.top;
                }
            }
            b'h' | b'l' => {
                let on = fin == b'h';
                if self.private {
                    match p0 {
                        25 => self.cursor_visible = on,
                        1049 | 1047 | 47 => {
                            if on {
                                self.enter_alt();
                            } else {
                                self.leave_alt();
                            }
                        }
                        7 => self.autowrap = on,
                        _ => {}
                    }
                }
            }
            b'n' => {
                if p0 == 6 {
                    self.reply.push(0x1b);
                    self.reply.push(b'[');
                    self.reply.extend_from_slice(format!("{};{}", self.cy + 1, self.cx + 1).as_bytes());
                    self.reply.push(b'R');
                } else if p0 == 5 {
                    self.reply.extend_from_slice(b"\x1b[0n");
                }
            }
            b'q' => {
                let v = p0;
                self.cursor_style = match v {
                    3 | 4 => CursorStyle::Underline,
                    5 | 6 => CursorStyle::Bar,
                    _ => CursorStyle::Block,
                };
            }
            b'b' => {
                // REP：重复上一个字符
                let last = if self.cx > 0 { self.cell(self.cx - 1, self.cy) } else { return };
                for _ in 0..def1 {
                    self.put_char(last.ch);
                }
            }
            b's' => self.save_cursor(),
            b'u' => self.restore_cursor(),
            _ => {}
        }
    }

    fn scroll_down_at(&mut self, from_row: usize, n: usize) {
        let (bot, cols) = (self.bot, self.cols);
        let n = n.min(bot + 1 - from_row);
        if n == 0 {
            return;
        }
        let src = from_row * cols;
        let len = (bot + 1 - from_row - n) * cols;
        self.cells.copy_within(src..src + len, (from_row + n) * cols);
        for i in 0..n * cols {
            self.cells[src + i] = Cell::blank();
        }
    }

    fn scroll_up_at(&mut self, from_row: usize, n: usize) {
        let (bot, cols) = (self.bot, self.cols);
        let n = n.min(bot + 1 - from_row);
        if n == 0 {
            return;
        }
        let src = (from_row + n) * cols;
        let len = (bot + 1 - from_row - n) * cols;
        self.cells.copy_within(src..src + len, from_row * cols);
        for i in 0..n * cols {
            self.cells[(bot + 1 - n) * cols + i] = Cell::blank();
        }
    }

    fn enter_alt(&mut self) {
        if self.alt.is_some() {
            return;
        }
        self.alt = Some(AltScreen {
            cells: self.cells.clone(),
            cx: self.cx,
            cy: self.cy,
        });
        self.fill_blank();
        self.cx = 0;
        self.cy = 0;
        self.top = 0;
        self.bot = self.rows - 1;
    }

    fn leave_alt(&mut self) {
        if let Some(a) = self.alt.take() {
            self.cells = a.cells;
            self.cx = a.cx;
            self.cy = a.cy;
            self.top = 0;
            self.bot = self.rows - 1;
        }
    }

    fn sgr(&mut self, np: usize) {
        if np == 0 {
            self.fg = COL_DEFAULT_FG;
            self.bg = COL_DEFAULT_BG;
            self.attr = 0;
            return;
        }
        let mut i = 0;
        while i < np {
            let p = self.params[i];
            match p {
                0 => {
                    self.fg = COL_DEFAULT_FG;
                    self.bg = COL_DEFAULT_BG;
                    self.attr = 0;
                }
                1 => self.attr |= A_BOLD,
                2 => self.attr |= A_DIM,
                3 => self.attr |= A_ITALIC,
                4 => self.attr |= A_UNDERLINE,
                7 => self.attr |= A_REVERSE,
                8 => self.attr |= A_INVIS,
                22 => self.attr &= !(A_BOLD | A_DIM),
                23 => self.attr &= !A_ITALIC,
                24 => self.attr &= !A_UNDERLINE,
                27 => self.attr &= !A_REVERSE,
                28 => self.attr &= !A_INVIS,
                30..=37 => self.fg = basic_color((p - 30) & 15),
                39 => self.fg = COL_DEFAULT_FG,
                40..=47 => self.bg = basic_color((p - 40) & 15),
                49 => self.bg = COL_DEFAULT_BG,
                90..=97 => self.fg = basic_color(((p - 90) + 8) & 15),
                100..=107 => self.bg = basic_color(((p - 100) + 8) & 15),
                38 | 48 => {
                    // 38;5;n 或 38;2;r;g;b
                    let fg = p == 38;
                    if i + 1 < np && self.params[i + 1] == 5 && i + 2 < np {
                        let c = color256(self.params[i + 2]);
                        if fg {
                            self.fg = c;
                        } else {
                            self.bg = c;
                        }
                        i += 2;
                    } else if i + 1 < np && self.params[i + 1] == 2 && i + 4 < np {
                        let r = self.params[i + 2].min(255);
                        let g = self.params[i + 3].min(255);
                        let b = self.params[i + 4].min(255);
                        let c = (r << 16) | (g << 8) | b;
                        if fg {
                            self.fg = c;
                        } else {
                            self.bg = c;
                        }
                        i += 4;
                    }
                }
                _ => {}
            }
            i += 1;
        }
    }
}
