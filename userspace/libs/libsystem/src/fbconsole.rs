// fbconsole.rs — 用户态 console 渲染器(UCR):用户字节流 → 屏幕像素。
//
// 架构(用户拍板 2026-10-09):字体渲染(font.rs 字形 LRU 光栅化)、
// alpha 位图合成、宽字符判定与双格放格、行带合成全部在**用户态**
// (libsystem 进程内);内核只提供纯像素搬运服务(SYS_FB_BLIT)与显示
// 几何(SYS_FB_INFO)。SYS_FB_TAKEOVER 接管后,内核 console 的 GPU
// 镜像/硬件光标/指针 sprite 停用(串口与 boot log 照旧),GPU 显示
// 内容由本渲染器独占产出。
//
// 基线排版(2026-10-14 修复"拉丁字形基准线贴顶"):字形位图携带
// 基线锚点(font.rs GlyphBitmap.top),本端按 font::baseline_px 的
// 行基线把字形钉到统一基线上;接管激活时全屏重绘一次,把内核
// Terminus 烘焙的历史内容统一为 Noto 渲染(否则屏上两套字体混排)。
//
// 影子行带(2026-10-14 修复"滚动逐行卷动不丝滑"):band 是全文本区
// 像素的影子缓冲(rows*cell_h 行),行内容只在变脏时重合成;滚动 =
// 影子带内 copy_within 上移一格像素(免去 23/24 行重合成),末行
// 重合成;上屏把**连续**脏行合并为单次 fb_blit(滚动=整域一次
// present,不再逐行刷新可见卷动)。带内唯一烘焙下划线在光标行
// (flush 无条件重绘 prev/cur 两行维持该不变式;滚动时光标必在
// 底行,随末行重合成消去)。
//
// 激活(tty 启动期显式 console_activate,2026-10-10 用户拍板
// "拉丁/CJK 同一入口同一出口,像 Linux/mac 终端"):fb_info 对齐几何 →
// fb_takeover 接管 → fb_snapshot 种子历史网格(不洗屏)→ 字体就绪。
// 激活后一切字节(含 ASCII)经本渲染器:ANSI/UTF-8 解码、宽字符双格
// 放格、字形 alpha 合成、行带 blit、下划线光标;串口镜像由调用方
// (tty fd1)负责。懒激活(流内首条非 ASCII 字节)保留为兼容回退路径。
// 字体缺失/无 framebuffer:激活失败回退内核维护 console(返回 0)。
//
// 线程模型:进程内单线程使用(tty 输出线程),static mut 状态与
// font.rs 同纪律。
#![allow(static_mut_refs)]

use crate::font;
use alloc::collections::VecDeque;
use alloc::vec::Vec;
// console 协议层(UTF-8 增量解码 + ANSI/CSI 状态机)唯一实现源:
// 与内核 vga.rs 共用 forma-concore,接管前后字节流端口语义零漂移。
use concore::{
    control_action, ControlAction, decode_utf8_step, palette_rgb, AnsiParser, ColorSlot,
    ParserStep, Style, Utf8State, Utf8Step,
};

extern "C" {
    #[link_name = "fb_info"]
    fn fb_info(out: *mut u8, len: usize) -> i32;
    #[link_name = "fb_blit"]
    fn fb_blit(x: u32, y: u32, w: u32, h: u32, pixels: *const u32) -> i32;
    #[link_name = "fb_takeover"]
    fn fb_takeover() -> i32;
    #[link_name = "fb_release"]
    fn fb_release() -> i32;
    #[link_name = "fb_snapshot"]
    fn fb_snapshot(out: *mut u8, len: usize) -> i32;
}

/// 渲染器单例;None = 未接管(维护 console 模式)。
static mut UCR: Option<Ucr> = None;

#[derive(Clone, Copy)]
struct Cell {
    ch: u32,
    style: Style,
    /// 东亚宽字符:wide=true 本体格(字形跨两格画),wide_next=true
    /// continuation 格(不独立渲染,本体已覆盖)。
    wide: bool,
    wide_next: bool,
    /// 组合符(零宽重音等),最多 4 个;渲染时叠加在本体上。
    comb: [u32; 4],
    ncomb: u8,
}

impl Cell {
    fn space(style: Style) -> Cell {
        Cell {
            ch: b' ' as u32,
            style,
            wide: false,
            wide_next: false,
            comb: [0; 4],
            ncomb: 0,
        }
    }
}

// ANSI/UTF-8 协议状态机:2026-10-21 起收敛至 forma-concore(与内核
// vga.rs 同一份实现),本文件不再有本地副本;渲染侧只保留 dispatch_csi
// 命令解释与放格/合成。

/// 用户态 console 渲染器全部状态。几何字段在接管时从 SYS_FB_INFO
/// 取得,与内核维护 console 的格子网格严格一致(同 cols/rows/cell/
/// margin),接管续显不跳格。
/// 回滚历史容量上限(格数;按列宽换算行数,约 2MB 的 Cell)。
const HISTORY_MAX_CELLS: usize = 1 << 18;

struct Ucr {
    cols: usize,
    rows: usize,
    cell_w: usize,
    cell_h: usize,
    margin: usize,
    scale: usize,
    /// 接管时的原始缩放;OSC 50;scale=0 恢复到这里。
    boot_scale: usize,
    bgr: bool,
    /// 内容网格(权威来源;擦除/滚动/重绘全由它还原)
    cells: Vec<Cell>,
    col: usize,
    row: usize,
    style: Style,
    cur_visible: bool,
    /// DECAWM(ESC[?7h/?7l):true=自动换行。全屏 TUI 会关闭它。
    autowrap: bool,
    /// 上次 flush 时光标所在行(下划线随光标走,两行无条件重绘)
    flushed_row: usize,
    dirty: Vec<bool>,
    /// 影子行带(整文本区像素:rows*cell_h 行 × band_w 列),内容只在
    /// 脏行重合成时改写;滚动走带内 copy_within(见文件头)
    band: Vec<u32>,
    band_w: usize,
    /// 行基线(距格顶像素行数,font_ready 时定)
    baseline: usize,
    /// 内容网格发生过滚动:影子带不再做逐行像素搬移(满屏 8MB memmove,
    /// TCG 下 ~100ms/次),而是 flush 时按 cell 全量重合成后整屏一次
    /// blit(~50ms)。
    full_redraw: bool,
    /// 备用屏(Alt Screen):true 时当前 cells 为备用网格。
    alt_active: bool,
    /// 主屏网格副本(进入 Alt Screen 时保存主 cells,退出时还原)。
    main_cells: Vec<Cell>,
    /// 进入 Alt Screen 前保存的光标位置(1049 语义)。
    saved_cursor: (usize, usize),
    /// DECSTBM 滚动区域(上/下边界,含);默认整屏 0..rows-1。
    margin_top: usize,
    margin_bottom: usize,
    /// DECSCUSR 光标样式:0=默认块,1=闪烁块,2=稳态块,3=闪烁下划线,
    /// 4=稳态下划线,5=闪烁竖线,6=稳态竖线。
    cursor_style: u8,
    /// OSC 0/2 设置的终端标题。
    title: Vec<u8>,
    /// 滚出主屏顶部的行(全屏滚动时记录)。
    history: VecDeque<Vec<Cell>>,
    /// Alt Screen 自己的回滚历史(全屏程序里也能 Shift+PgUp)。
    alt_history: VecDeque<Vec<Cell>>,
    /// 视图回滚行数:0=实时,>0=正在看 history 尾部。
    view_offset: usize,
    /// SGR blink 相位:true=可见。每 500ms 由 console_blink() 翻转。
    blink_on: bool,
    blink_ms: u64,
    /// DSR/DA 查询的回复字节(tty 负责写回 pty 输入侧)。
    reply: Vec<u8>,
    /// OSC 4/10/11 调色板覆盖(已按 bgr 打包成 framebuffer u32)。
    palette: [u32; 256],
    default_fg: u32,
    default_bg: u32,
    /// framebuffer 像素尺寸(鼠标绝对坐标 0..0x7FFF 映射用)。
    fb_w: usize,
    fb_h: usize,
    /// 鼠标上报模式:0=关,1=?1000,2=?1002,3=?1003;mouse_sgr=?1006。
    mouse_mode: u8,
    mouse_sgr: bool,
    mouse_btn: u8,
    mouse_cell: (usize, usize),
    /// 选区(屏幕坐标;含端点)。
    sel_has: bool,
    sel_active: bool,
    sel_start: (usize, usize),
    sel_end: (usize, usize),
    /// 刚读到 ZWJ:下一个 emoji 基字并入前一格(不做形状合成,至少不爆格)。
    zwj: bool,
    /// 鼠标指针当前位置(屏幕像素,箭头尖端);None = 尚未收到定位报表。
    ptr_pos: Option<(usize, usize)>,
    /// 上一帧真正画到屏幕上的指针位置(用于擦除旧位置)。
    ptr_drawn: Option<(usize, usize)>,
    /// 指针是否允许显示(鼠标开关)。
    ptr_on: bool,
    /// 键盘光标闪烁相位(仅对 DECSCUSR 的"闪烁"样式生效)。
    cursor_phase: bool,
    /// ANSI/CSI 协议状态机(forma-concore,与内核 vga.rs 同源)
    ansi: AnsiParser,
    utf8: Utf8State,
}

/// fg 合成到 bg,权重 a = 0..255(0=全 bg,255=全 fg)。
/// 唯一实现放在 framebuffer 模块，console 只转发。
#[inline]
fn alpha_blend(fg: u32, bg: u32, a: u32) -> u32 {
    crate::fb::alpha_blend(fg, bg, a)
}

/// bold 的 ANSI 惯例:标准 8 色提亮为高亮 8 色;256 色/真彩保持原色。
fn brighten_slot(slot: ColorSlot) -> ColorSlot {
    match slot {
        ColorSlot::Palette(n) if n < 8 => ColorSlot::Palette(n + 8),
        other => other,
    }
}

/// 旧 CGA u8 attr(低4位 fg、高4位 bg)映射到新 Style。
/// 用于 fb_snapshot 种子网格与初始/回退样式,保持接管前后颜色一致。
fn legacy_style(attr: u8) -> Style {
    Style {
        fg: ColorSlot::Palette(attr & 0x0f),
        bg: ColorSlot::Palette(attr >> 4),
        ..Style::terminal_default()
    }
}

/// 逻辑 RGB → framebuffer u32(BGR 屏与 RGB 屏两种字节序)。
fn pack_rgb(r: u8, g: u8, b: u8, bgr: bool) -> u32 {
    if bgr {
        ((r as u32) << 16) | ((g as u32) << 8) | (b as u32)
    } else {
        ((b as u32) << 16) | ((g as u32) << 8) | (r as u32)
    }
}

/// 鼠标箭头位图(12x18):0=透明,1=白色填充,2=黑色描边。
/// 指针按字号缩放(scale 1..2),保证高 DPI 下仍清晰。
static PTR_MASK: [[u8; 12]; 18] = [
    *b"2...........",
    *b"22..........",
    *b"212.........",
    *b"2112........",
    *b"21112.......",
    *b"211112......",
    *b"2111112.....",
    *b"21111112....",
    *b"211111112...",
    *b"2111111112..",
    *b"21111111112.",
    *b"21111222222.",
    *b"21112.......",
    *b"2112........",
    *b"212.........",
    *b"22..........",
    *b"2...........",
    *b"............",
];

const PTR_W: usize = 12;
const PTR_H: usize = 18;

/// 组合符(Unicode Mn/Mc/Me 的常用区段);零宽,叠加到前一格。
fn is_combining(cp: u32) -> bool {    matches!(
        cp,
        0x0300..=0x036F
            | 0x0483..=0x0489
            | 0x0591..=0x05BD
            | 0x0610..=0x061A
            | 0x064B..=0x065F
            | 0x0670
            | 0x06D6..=0x06DC
            | 0x0900..=0x0903
            | 0x093A..=0x094F
            | 0x0951..=0x0957
            | 0x0962..=0x0963
            | 0x1AB0..=0x1AFF
            | 0x1DC0..=0x1DFF
            | 0x20D0..=0x20FF
            | 0xFE20..=0xFE2F
    )
}

fn hex_nibble(b: u8) -> Option<u32> {
    match b {
        b'0'..=b'9' => Some((b - b'0') as u32),
        b'a'..=b'f' => Some((b - b'a' + 10) as u32),
        b'A'..=b'F' => Some((b - b'A' + 10) as u32),
        _ => None,
    }
}

fn hex_byte(a: u8, b: u8) -> Option<u8> {
    Some(((hex_nibble(a)? << 4) | hex_nibble(b)?) as u8)
}

/// 解析 OSC 颜色规格:`#rgb` / `#rrggbb` / `rgb:r/g/b`(每段 1..4 位 hex)。
fn parse_color(spec: &[u8], bgr: bool) -> Option<u32> {
    let mut a = 0usize;
    let mut b = spec.len();
    while a < b && (spec[a] == b' ' || spec[a] == b'\t') {
        a += 1;
    }
    while b > a && (spec[b - 1] == b' ' || spec[b - 1] == b'\t') {
        b -= 1;
    }
    let spec = &spec[a..b];
    if let Some(h) = spec.strip_prefix(b"#") {
        if h.len() == 3 {
            let r = hex_nibble(h[0])? as u8 * 17;
            let g = hex_nibble(h[1])? as u8 * 17;
            let b = hex_nibble(h[2])? as u8 * 17;
            return Some(pack_rgb(r, g, b, bgr));
        }
        if h.len() == 6 {
            return Some(pack_rgb(
                hex_byte(h[0], h[1])?,
                hex_byte(h[2], h[3])?,
                hex_byte(h[4], h[5])?,
                bgr,
            ));
        }
        return None;
    }
    let rest = spec.strip_prefix(b"rgb:")?;
    let mut parts = rest.split(|&b| b == b'/');
    let mut vals = [0u8; 3];
    for v in vals.iter_mut() {
        let p = parts.next()?;
        if p.is_empty() || p.len() > 4 {
            return None;
        }
        let mut n = 0u32;
        for &d in p {
            n = (n << 4) | hex_nibble(d)?;
        }
        let max = (1u32 << (4 * p.len() as u32)) - 1;
        *v = ((n * 255 + max / 2) / max) as u8;
    }
    Some(pack_rgb(vals[0], vals[1], vals[2], bgr))
}

impl Ucr {
    /// 接管初始化:fb_info 对齐几何 → fb_takeover → fb_snapshot 种子
    /// 历史网格(接管不清屏,2026-10-10 用户要求:CJK 流式输出,不能
    /// 清掉以往记录)+ 内核光标续显。任一步失败返回 None(调用方永久
    /// 回退维护 console)。
    ///
    /// 种子语义:cells 与内核网格 1:1(码点+attr,单格镜像,wide=false)
    /// ——屏幕像素本来就是这个网格的内容,不标脏、不重绘,零光栅化
    /// 开销;此后一切新字节(含 CJK 宽字符)经本渲染器流式追加。
    /// 首次 flush 重绘光标行(清掉内核烘焙的下划线光标 + 渲染新文本)。
    /// 快照不可用(旧内核)退化为旧行为:空网格接管。
    fn takeover_init() -> Option<Ucr> {
        let mut info = [0u8; 48];
        unsafe {
            if fb_info(info.as_mut_ptr(), 48) != 0 {
                return None;
            }
        }
        let g32 = |o: usize| {
            u32::from_le_bytes([info[o], info[o + 1], info[o + 2], info[o + 3]])
        };
        let cols = g32(20) as usize;
        let rows = g32(24) as usize;
        let fb_w = g32(0) as usize;
        let fb_h = g32(4) as usize;
        let cell_w = g32(12) as usize;
        let cell_h = g32(16) as usize;
        let margin = g32(28) as usize;
        let font_px = g32(32);
        let scale = (font_px / 16) as usize; // font_px = FONT_HEIGHT(16)*scale
        let bgr = g32(36) & 1 != 0;
        // 显示归属按引导目标决定:只有 TTY 模式(framebuffer console)由
        // 文本渲染器接管 framebuffer;GUI 模式留给会话合成器(compd),
        // VGA 恢复模式留给内核 console。
        let target = (g32(36) >> 1) & 3;
        if target != 1 {
            return None;
        }
        let krow = g32(40) as usize;
        let kcol = g32(44) as usize;
        if cols == 0 || rows == 0 || cell_w == 0 || cell_h == 0 || font_px == 0 || scale == 0 {
            return None;
        }
        // 字形高(font_px = 16*scale)必须放得进一格:8*cell_h 是下划线/
        // 占位框等 8px 字形逻辑的硬上界,越界会写到影子带之外。
        if font_px > 8 * cell_h as u32 {
            return None;
        }
        unsafe {
            if fb_takeover() != 0 {
                return None;
            }
        }
        font::set_px(font_px as f32);
        let band_w = cols * cell_w;
        let row = krow.min(rows - 1);
        let col = kcol.min(cols - 1);
        let mut cells = alloc::vec![Cell::space(legacy_style(0x0f)); cols * rows]; // 种子历史:内核 cells 平移(全码点,含接管前已解码的 CJK/
        // 希腊等)。失败不阻断接管(旧内核无此 syscall 时退化为空网格)。
        //
        // `fb_snapshot` 的内核侧网格固定是 80x24(行主序),而 UCR 网格
        // 跟随 framebuffer 尺寸(通常更宽/更高)。按**行**对齐复制
        // min(80,cols) x min(24,rows):几何不同也不能丢历史——否则接管
        // 后整屏变黑(用户看到"启动日志被鼠标清掉")。
        const SNAP_COLS: usize = 80;
        const SNAP_ROWS: usize = 24;
        {
            let mut snap = alloc::vec![0u8; SNAP_COLS * SNAP_ROWS * 8];
            if unsafe { fb_snapshot(snap.as_mut_ptr(), snap.len()) } == 0 {
                let nr = rows.min(SNAP_ROWS);
                let nc = cols.min(SNAP_COLS);
                for r in 0..nr {
                    for c in 0..nc {
                        let i = r * SNAP_COLS + c;
                        let ch = u32::from_le_bytes([
                            snap[i * 8],
                            snap[i * 8 + 1],
                            snap[i * 8 + 2],
                            snap[i * 8 + 3],
                        ]);
                        let attr = snap[i * 8 + 4];
                        cells[r * cols + c] = Cell {
                            ch,
                            style: legacy_style(attr),
                            wide: false,
                            wide_next: false,
                            comb: [0; 4],
                            ncomb: 0,
                        };
                    }
                }
            }
        }
        // OSC 4/10/11 调色板初值:标准 256 色 + 默认白/黑。
        let mut palette = [0u32; 256];
        for (i, slot) in palette.iter_mut().enumerate() {
            let (r, g, b) = palette_rgb(i as u8);
            *slot = pack_rgb(r, g, b, bgr);
        }
        let default_fg = palette[15];
        let default_bg = palette[0];
        // 影子带:每个像素都会在首次 blit 前被 render_cell_into_band 写满
        // (每格先整块铺背景色,宽字符连第二格一起铺),无需先零初始化。
        // 4MB 的 memset/首次触碰在 TCG 单核下是数秒级开销(实测 band
        // 分配+清零占接管阶段的大头)。
        let band = {
            let n = band_w * cell_h * rows;
            let mut v: Vec<u32> = Vec::with_capacity(n);
            // SAFETY: 下面所有渲染路径都会在读取前写满 [0, n);u32 无非法
            // 位模式;若未来新增"只写部分行就 blit"的路径,必须改回清零。
            unsafe { v.set_len(n) };
            v
        };
        Some(Ucr {
            cols,
            rows,
            cell_w,
            cell_h,
            margin,
            scale,
            boot_scale: scale,
            bgr,
            cells,
            col,
            row,
            style: legacy_style(0x0F),
            cur_visible: true,
            flushed_row: row,
            dirty: alloc::vec![false; rows],
            band,
            band_w,
            baseline: 0, // font_ready 时定(接管先于字体加载)
            full_redraw: false,
            alt_active: false,
            main_cells: alloc::vec![],
            saved_cursor: (0, 0),
            autowrap: true,
            margin_top: 0,
            margin_bottom: rows - 1,
            cursor_style: 0,
            title: alloc::vec![],
            history: VecDeque::new(),
            alt_history: VecDeque::new(),
            view_offset: 0,
            blink_on: true,
            blink_ms: 0,
            reply: alloc::vec![],
            palette,
            default_fg,
            default_bg,
            fb_w,
            fb_h,
            mouse_mode: 0,
            mouse_sgr: false,
            mouse_btn: 0,
            mouse_cell: (0, 0),
            sel_has: false,
            sel_active: false,
            sel_start: (0, 0),
            sel_end: (0, 0),
            zwj: false,
            ptr_pos: None,
            ptr_drawn: None,
            ptr_on: true,
            cursor_phase: true,
            ansi: AnsiParser::new(),
            utf8: Utf8State::default(),
        })
    }

    /// 运行时字号缩放(OSC 50;scale=N):网格按比例重排。
    /// 字号变大 → 列/行变少,屏幕占用面积基本不变(band 尺寸近似恒定)。
    /// **不丢内容**:旧网格按行搬进新网格(变宽:左侧保留、右侧留白;
    /// 变窄:右侧截断;行数变少:滚掉顶部、保住光标行),重排后整屏重绘。
    /// 早先实现直接清屏,`fontsize`/`OSC 50` 会把用户正在看的输出抹掉。
    fn set_scale(&mut self, requested: usize) -> bool {
        let new_scale = if requested == 0 { self.boot_scale } else { requested };
        if new_scale == 0 || new_scale > 4 {
            return false;
        }
        if new_scale == self.scale {
            return true;
        }
        let unit_w = self.cell_w / self.scale;
        let unit_h = self.cell_h / self.scale;
        if unit_w == 0 || unit_h == 0 {
            return false;
        }
        let cols = ((self.cols * self.scale) / new_scale).max(20);
        let rows = ((self.rows * self.scale) / new_scale).max(6);
        let cell_w = unit_w * new_scale;
        let cell_h = unit_h * new_scale;
        let font_px = 16 * new_scale;
        // 与 takeover_init 同一约束:字形高必须放得进一格。
        if font_px > 8 * cell_h {
            return false;
        }

        // 先按旧几何把内容搬到新网格(变窄时保住光标行附近的尾部)。
        let old_cols = self.cols;
        let old_rows = self.rows;
        let old_row = self.row;
        let old_col = self.col;
        let old_cells = core::mem::take(&mut self.cells);
        let (copy_start, copy_rows) = if rows >= old_rows {
            (0, old_rows)
        } else {
            (old_row.saturating_sub(rows - 1), rows)
        };
        let st = self.style;
        // 行数变少时,被滚出顶部的**可见行**也要进回滚历史,否则字号
        // 切换会永久吞掉这些行(串口有、屏幕/回滚没有)。Alt Screen 用
        // 自己的历史。
        if copy_start > 0 {
            let hist = if self.alt_active {
                &mut self.alt_history
            } else {
                &mut self.history
            };
            for r in 0..copy_start {
                hist.push_back(old_cells[r * old_cols..(r + 1) * old_cols].to_vec());
            }
        }
        // 历史行按新列宽截断/补空,回看时不至于几何错位。
        for hist in [&mut self.history, &mut self.alt_history] {
            for row in hist.iter_mut() {
                row.resize(cols, Cell::space(st));
                if row.len() > cols {
                    row.truncate(cols);
                }
            }
            while hist.len().saturating_mul(cols) > HISTORY_MAX_CELLS {
                hist.pop_front();
            }
        }
        let hist_len = if self.alt_active {
            self.alt_history.len()
        } else {
            self.history.len()
        };
        if self.view_offset > hist_len {
            self.view_offset = hist_len;
        }
        // alt screen 中缩放:主屏备份也要按新几何重排(底部对齐),
        // 退出 alt 时才能恢复出正确尺寸的主屏。
        let alt_main = if self.alt_active {
            let old_main = core::mem::take(&mut self.main_cells);
            let old_mrows = if old_cols == 0 { 0 } else { old_main.len() / old_cols };
            let mut main = alloc::vec![Cell::space(st); cols * rows];
            let n2 = old_cols.min(cols);
            let src_start = old_mrows.saturating_sub(rows);
            for r in 0..rows.min(old_mrows) {
                let src = (src_start + r) * old_cols;
                let dst = r * cols;
                main[dst..dst + n2].copy_from_slice(&old_main[src..src + n2]);
            }
            main
        } else {
            alloc::vec![]
        };
        let mut cells = alloc::vec![Cell::space(st); cols * rows];
        let n = old_cols.min(cols);
        for r in 0..copy_rows {
            let src = (copy_start + r) * old_cols;
            let dst = r * cols;
            cells[dst..dst + n].copy_from_slice(&old_cells[src..src + n]);
            // 行宽截断恰好切在宽字符中间:丢掉这个半边,避免续格悬空。
            if n == cols && cells[dst + cols - 1].wide {
                cells[dst + cols - 1] = Cell::space(st);
            }
        }
        let new_row = old_row.saturating_sub(copy_start).min(rows - 1);
        let new_col = old_col.min(cols - 1);

        crate::font::set_px(font_px as f32);
        let band_w = cols * cell_w;
        let n = band_w * cell_h * rows;
        let mut band: Vec<u32> = Vec::with_capacity(n);
        // SAFETY: 渲染路径会在读取前写满 [0, n)(同 takeover_init)。
        unsafe { band.set_len(n) };
        self.cells = cells;
        self.dirty = alloc::vec![true; rows];
        self.cols = cols;
        self.rows = rows;
        self.cell_w = cell_w;
        self.cell_h = cell_h;
        self.scale = new_scale;
        self.band_w = band_w;
        self.band = band;
        self.row = new_row;
        self.col = new_col;
        self.margin_top = 0;
        self.margin_bottom = rows - 1;
        self.flushed_row = self.row;
        // alt screen 状态保持:缩放不改变"当前在备用屏"这一事实,
        // 主屏备份已按新几何重排,退出 alt 时仍能正确恢复。
        self.main_cells = alt_main;
        self.baseline = font::baseline_px(cell_h);
        self.full_redraw = true;
        true
    }

    /// 字体就绪收尾(console_activate 在 ensure_loaded 成功后调用):
    /// 定行基线 + 全屏重绘——接管前的屏幕像素是内核 Terminus 烘焙的,
    /// 与新输出的 Noto 排版/基线不一致(混排即"乱");一次性重合成
    /// 种子网格并整域单次 blit,屏幕统一切换为同一套字体与基线。
    fn font_ready(&mut self) {
        self.baseline = font::baseline_px(self.cell_h);
        for r in 0..self.rows {
            self.render_row_to_band(r, true);
            self.dirty[r] = false;
        }
        self.blit_rows(0, self.rows);
        self.flushed_row = self.row;
    }

    /// ColorSlot → framebuffer u32。Default 色:前景白(15)、背景黑(0);
    /// Palette 经共享 palette_rgb;Rgb 直接取。bgr 由 fb_info 传递。
    fn resolve_color(&self, slot: ColorSlot, is_fg: bool) -> u32 {
        match slot {
            ColorSlot::Default => {
                if is_fg {
                    self.default_fg
                } else {
                    self.default_bg
                }
            }
            ColorSlot::Palette(n) => self.palette[n as usize],
            ColorSlot::Rgb(r, g, b) => pack_rgb(r, g, b, self.bgr),
        }
    }

    /// 单格合成进行带缓冲(影子带,row*cell_h 行基址)。宽字符本体跨
    /// 两格画满;continuation 格不独立渲染(本体已覆盖)。字形按基线
    /// 锚点放格(见文件头),越格上下缘自动截断。
    fn render_cell_into_band(&mut self, row: usize, col: usize, cell: Cell) {
        if cell.wide_next {
            return;
        }
        let bw = self.band_w;
        let base = row * self.cell_h * bw;
        let x0 = col * self.cell_w;
        let gw = if cell.wide { self.cell_w * 2 } else { self.cell_w };
        let ch = self.cell_h;
        // reverse:交换前景/背景的**渲染角色**。Default 槽的前景/背景是
        // 同一个枚举值靠 is_fg 区分,只交换槽位会把默认色反转变回原样
        // (R 仍是白字黑底)——角色也要一起交换。
        // bold:ANSI 惯例 0-7 提亮到 8-15;作用在逻辑前景属性上(反显时
        // 它变成背景色),合成加粗在下面字形循环里做。
        let fg_attr = if cell.style.bold { brighten_slot(cell.style.fg) } else { cell.style.fg };
        let (fg, bg) = if cell.style.reverse {
            (
                self.resolve_color(cell.style.bg, false),
                self.resolve_color(fg_attr, true),
            )
        } else {
            (
                self.resolve_color(fg_attr, true),
                self.resolve_color(cell.style.bg, false),
            )
        };
        // dim:字形覆盖率减半(前景向背景收敛)。
        let dim_scale = if cell.style.dim { 1 } else { 0 };

        // 背景铺满(wide 时铺两格宽)
        for y in 0..ch {
            let line = base + y * bw;
            for x in 0..gw {
                let px = x0 + x;
                if px < bw {
                    self.band[line + px] = bg;
                }
            }
        }
        if cell.ch == b' ' as u32 {
            if cell.style.underline {
                self.draw_text_underline(base, x0, gw, bw, fg);
            }
            if cell.style.strike {
                self.draw_text_strike(base, x0, gw, bw, fg);
            }
            return; // 空格:背景已铺,无前景
        }
        // SGR blink 的隐藏相位:保留背景,前景(含下划线/删除线)整格不画。
        if cell.style.blink && !self.blink_on {
            return;
        }

        // 字形 alpha 合成(用户态字体栈 LRU;w==0 时按 blank 区分
        // "字形无轮廓"与"字体缺字形")。
        // 基线锚定:位图行 gy 落在格内像素行 baseline - top + gy。
        // 水平锚定:按 advance 在格内居中 + xbearing(左侧承距)落笔——
        // 直接贴格左缘会让 i/l 与 m/W 的视觉字距忽宽忽窄。
        let glyph = font::glyph(cell.ch);
        let mut drew = false;
        if let Some(g) = glyph.as_ref().filter(|g| g.w > 0) {
            let gw_src = g.w as usize;
            let adv = if g.advance > 0 { g.advance as usize } else { gw_src };
            let pad = gw.saturating_sub(adv.min(gw)) / 2;
            let pen = x0 as isize + pad as isize + g.xbearing as isize;
            let baseline = self.baseline as isize;
            let st = crate::fb::GlyphStyle {
                fg,
                bg,
                bold: cell.style.bold,
                italic: cell.style.italic,
                dim: dim_scale == 1,
                squeeze: !cell.wide && adv > gw && gw_src > 0,
            };
            let mut cv = crate::fb::Canvas {
                buf: &mut self.band,
                stride: bw,
                clip_w: bw,
                clip_h: ch,
                row_base: base,
            };
            cv.glyph(g, pen, baseline, x0, gw, &st);
            drew = true;
            // 组合符:零宽,叠加在基字原点,不占新格。
            let cst = crate::fb::GlyphStyle { fg, bg, ..Default::default() };
            for &cc in &cell.comb[..cell.ncomb as usize] {
                let Some(cg) = font::glyph(cc) else { continue };
                if cg.w == 0 {
                    continue;
                }
                let cpen = x0 as isize + pad as isize + cg.xbearing as isize;
                cv.glyph(&cg, cpen, baseline, x0, gw, &cst);
            }
        }
        // blank:cmap 有该码点但轮廓为空(Unicode 空格/零宽/组合符),
        // 或该码点语义上就是空白/零宽(字体可能根本没承载,如 ZWSP);
        // 私用区图标缺字体时也按空白处理,避免满屏"透明方块"。
        let blank = matches!(glyph.as_ref(), Some(g) if g.blank)
            || font::is_blank(cell.ch)
            || font::is_private_use(cell.ch);
        if !drew && !blank {
            // 占位框(细线,明确"字体未承载该字形")
            self.placeholder_into_band(row, x0, gw - 1, fg);
        }
        // underline/strike:格底/格中一条前景线(独立于光标下划线)。
        if cell.style.underline {
            self.draw_text_underline(base, x0, gw, bw, fg);
        }
        if cell.style.strike {
            self.draw_text_strike(base, x0, gw, bw, fg);
        }
    }

    /// 文本下划线:贴格底 1*scale 高的前景线(wide 时画两格宽)。
    fn draw_text_underline(&mut self, base: usize, x0: usize, gw: usize, bw: usize, fg: u32) {
        let y = (self.cell_h - self.scale).min(self.cell_h - 1);
        self.draw_text_line(base, x0, gw, bw, y, fg);
    }

    /// 删除线:基线略上方的 1px 前景线。
    fn draw_text_strike(&mut self, base: usize, x0: usize, gw: usize, bw: usize, fg: u32) {
        let y = self
            .baseline
            .saturating_sub(self.cell_h / 4)
            .min(self.cell_h - 1);
        self.draw_text_line(base, x0, gw, bw, y, fg);
    }

    fn draw_text_line(
        &mut self,
        base: usize,
        x0: usize,
        gw: usize,
        bw: usize,
        y: usize,
        fg: u32,
    ) {
        let line = base + y * bw;
        for x in 0..gw {
            let px = x0 + x;
            if px < bw {
                self.band[line + px] = fg;
            }
        }
    }

    /// 占位框:1px 边(顶/底/左/右),内部保持 bg。宽字符框宽两格。
    fn placeholder_into_band(&mut self, row: usize, x0: usize, w: usize, fg: u32) {
        let bw = self.band_w;
        let base = row * self.cell_h * bw;
        let ch = self.cell_h;
        for x in 0..=w {
            let px = x0 + x;
            if px < bw {
                self.band[base + px] = fg;
                self.band[base + (ch - 1) * bw + px] = fg;
            }
        }
        for y in 0..ch {
            let line = base + y * bw;
            if x0 < bw {
                self.band[line + x0] = fg;
            }
            if w > 0 && x0 + w < bw {
                self.band[line + x0 + w] = fg;
            }
        }
    }

    /// 渲染一整行内容进影子带(不 blit;上屏由 flush/blit_rows 统一)。
    /// with_cursor 且行 == 光标行时画下划线(8*scale 宽,2*scale 高,
    /// 贴格底,与内核维护 console 的 draw_underline 同构)。
    fn render_row_to_band(&mut self, row: usize, with_cursor: bool) {
        for col in 0..self.cols {
            let mut cell = self.view_cell(row, col);
            if self.is_selected(row, col) {
                cell.style.reverse = !cell.style.reverse;
            }
            self.render_cell_into_band(row, col, cell);
        }
        if with_cursor && self.cursor_visible_now() && self.view_offset == 0 && row == self.row {
            let bw = self.band_w;
            let base = row * self.cell_h * bw;
            let x0 = self.col * self.cell_w;
            match self.cursor_style {
                // 1/2: 块光标——反转当前格重绘,字符仍然可读。
                1 | 2 => {
                    let idx = row * self.cols + self.col;
                    if idx < self.cells.len() {
                        let orig = self.cells[idx];
                        let mut rev = orig;
                        rev.style.reverse = !rev.style.reverse;
                        self.cells[idx] = rev;
                        self.render_cell_into_band(row, self.col, rev);
                        self.cells[idx] = orig;
                    }
                }
                // 5/6: 竖向 beam 光标(2*scale 宽,整格高)。
                5 | 6 => {
                    let w = (2 * self.scale).min(self.cell_w);
                    for y in 0..self.cell_h {
                        let line = base + y * bw;
                        for x in 0..w {
                            let px = x0 + x;
                            if px < bw {
                                self.band[line + px] = 0xFFFFFF;
                            }
                        }
                    }
                }
                // 0/3/4 以及未知值:下划线光标(默认,与内核维护 console 同构)。
                _ => {
                    let cw = 8 * self.scale;
                    // 下划线贴格底:y_base 可能 < 2*scale(cell_h 很小的极端几何),
                    // 终点必须 clamp 到 cell_h,否则写到影子带下一行/带外。
                    let y_base = self.cell_h.saturating_sub(3 * self.scale);
                    let y_end = (y_base + 2 * self.scale).min(self.cell_h);
                    for y in y_base..y_end {
                        let line = base + y * bw;
                        for x in 0..cw {
                            let px = x0 + x;
                            if px < bw {
                                self.band[line + px] = 0xFFFFFF;
                            }
                        }
                    }
                }
            }
        }
    }

    /// 影子带行区间 [a,b) 上屏:连续行单次 fb_blit(rows 全相邻,同 x
    /// 同宽)。b<=a 不画。
    fn blit_rows(&self, a: usize, b: usize) {
        if b <= a {
            return;
        }
        unsafe {
            let _ = fb_blit(
                self.margin as u32,
                (self.margin + a * self.cell_h) as u32,
                self.band_w as u32,
                ((b - a) * self.cell_h) as u32,
                self.band.as_ptr().add(a * self.cell_h * self.band_w),
            );
        }
    }

    /// Keyboard cursor blink state (DECSCUSR blinking styles only).
    fn cursor_blinks(&self) -> bool {
        matches!(self.cursor_style, 0 | 1 | 3 | 5)
    }

    /// 当前是否应显示键盘光标(可见性 + 闪烁相位)。
    fn cursor_visible_now(&self) -> bool {
        self.cur_visible && (!self.cursor_blinks() || self.cursor_phase)
    }

    fn pointer_size(&self) -> (usize, usize) {
        let ps = self.scale.clamp(1, 2);
        (PTR_W * ps, PTR_H * ps)
    }

    /// 记录指针位置(箭头尖端),并夹到屏幕内。
    fn set_pointer_px(&mut self, px: usize, py: usize) {
        let (w, h) = self.pointer_size();
        let x = px.min(self.fb_w.saturating_sub(w));
        let y = py.min(self.fb_h.saturating_sub(h));
        self.ptr_pos = Some((x, y));
    }

    /// 屏幕像素 (x,y) 是否落在键盘光标格内(指针不得覆盖光标)。
    fn in_cursor_cell(&self, x: usize, y: usize) -> bool {
        if !self.cursor_visible_now() || self.view_offset != 0 {
            return false;
        }
        let cx = self.margin + self.col * self.cell_w;
        let cy = self.margin + self.row * self.cell_h;
        x >= cx && x < cx + self.cell_w && y >= cy && y < cy + self.cell_h
    }

    /// 影子带像素:带只覆盖文本区,带外按默认背景(黑)。
    fn band_pixel(&self, x: usize, y: usize) -> u32 {
        if x >= self.margin && y >= self.margin {
            let bx = x - self.margin;
            let by = y - self.margin;
            if bx < self.band_w && by < self.rows * self.cell_h {
                return self.band[by * self.band_w + bx];
            }
        }
        self.default_bg
    }

    /// 指针合成到屏幕：按 `band` 影子内容重算矩形像素，一次 blit 上屏。
    ///
    /// 影子带（band）永远**不含**指针像素（合成顺序：内容 → 选区 →
    /// 指针 → 键盘光标），所以任何位置都以 band 为基准重算：移动、隐藏、
    /// 以及内容在指针下重绘，都不会留下残影，也不需要"保存/恢复背景"。
    fn compose_pointer_rect(
        &mut self,
        x0: usize,
        y0: usize,
        x1: usize,
        y1: usize,
        new: Option<(usize, usize)>,
    ) {
        let x1 = x1.min(self.fb_w);
        let y1 = y1.min(self.fb_h);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let (pw, ph) = self.pointer_size();
        let ps = self.scale.clamp(1, 2);
        let (uw, uh) = (x1 - x0, y1 - y0);
        let mut pix = alloc::vec![0u32; uw * uh];
        for y in 0..uh {
            let sy = y0 + y;
            for x in 0..uw {
                let sx = x0 + x;
                let base = self.band_pixel(sx, sy);
                let mut c = base;
                if let Some((px, py)) = new {
                    if sx >= px && sy >= py && sx < px + pw && sy < py + ph {
                        // 掩码是 ASCII '1'(填充)/'2'(描边)，随字号逐块放大。
                        let m = PTR_MASK[((sy - py) / ps).min(PTR_H - 1)]
                            [((sx - px) / ps).min(PTR_W - 1)];
                        match m {
                            b'1' => c = 0xFFFFFF,
                            b'2' => c = 0x000000,
                            _ => {}
                        }
                        // 键盘光标最后画：指针像素让位给光标格。
                        if self.in_cursor_cell(sx, sy) {
                            c = base;
                        }
                    }
                }
                pix[y * uw + x] = c;
            }
        }
        unsafe {
            let _ = fb_blit(x0 as u32, y0 as u32, uw as u32, uh as u32, pix.as_ptr());
        }
    }

    /// 指针状态同步（用户态 console 渲染器自己的软件指针）。
    ///
    /// 数据面：usbmouse 绝对报表 → console_mouse → 本函数。只重合成
    /// 旧/新指针覆盖的像素，不重画整屏、不碰 framebuffer 其它区域。
    ///
    /// **必须一次 blit 完成**"擦旧 + 画新"：后端可能是翻页双缓冲
    /// （SET_SCANOUT），两次 blit 会落在不同缓冲上，擦除只改到后台，
    /// 显示屏上前一帧的箭头会残留成"幽灵指针"。
    fn sync_pointer(&mut self) {
        let new = if self.ptr_on { self.ptr_pos } else { None };
        let old = self.ptr_drawn;
        if old == new {
            return;
        }
        self.ptr_drawn = new;
        let (w, h) = self.pointer_size();
        let (ox, oy) = old.unwrap_or((0, 0));
        let (nx, ny) = new.unwrap_or((0, 0));
        let (ux0, uy0, ux1, uy1) = match (old, new) {
            (None, None) => return,
            (None, Some((px, py))) => (px, py, px + w, py + h),
            (Some((px, py)), None) => (px, py, px + w, py + h),
            (Some((ox, oy)), Some((px, py))) => (
                ox.min(px),
                oy.min(py),
                (ox + w).max(px + w),
                (oy + h).max(py + h),
            ),
        };
        self.compose_pointer_rect(ux0, uy0, ux1, uy1, new);
    }

    fn sel_ensure(&mut self) {
        if !self.sel_has {
            self.sel_has = true;
            self.sel_active = false;
            self.sel_start = (self.row, self.col);
            self.sel_end = (self.row, self.col);
        }
    }

    /// 键盘选区(op:0 左 / 1 右 / 2 行首 / 3 行尾 / 4 取消 / 5 全选)。
    fn selection_key(&mut self, op: u8) {
        match op {
            0 => {
                self.sel_ensure();
                let (mut r, mut c) = self.sel_end;
                if c > 0 {
                    c -= 1;
                } else if r > 0 {
                    r -= 1;
                    c = self.cols.saturating_sub(1);
                }
                self.sel_end = (r, c);
                self.redraw_all();
            }
            1 => {
                self.sel_ensure();
                let (mut r, mut c) = self.sel_end;
                if c + 1 < self.cols {
                    c += 1;
                } else if r + 1 < self.rows {
                    r += 1;
                    c = 0;
                }
                self.sel_end = (r, c);
                self.redraw_all();
            }
            2 => {
                self.sel_ensure();
                self.sel_end.1 = 0;
                self.redraw_all();
            }
            3 => {
                self.sel_ensure();
                self.sel_end.1 = self.cols.saturating_sub(1);
                self.redraw_all();
            }
            4 => {
                if self.sel_has {
                    self.sel_has = false;
                    self.sel_active = false;
                    self.redraw_all();
                }
            }
            5 => {
                self.sel_has = true;
                self.sel_active = false;
                self.sel_start = (0, 0);
                self.sel_end = (self.rows.saturating_sub(1), self.cols.saturating_sub(1));
                self.redraw_all();
            }
            _ => {}
        }
    }

    /// 把脏行合成 + 光标相关行上屏。连续脏行合并为单次 blit;发生过
    /// 滚动(full_redraw)则按 cell 全量重合成后整屏一次 blit。
    fn flush(&mut self) {        // 光标行(上一帧与本帧)无条件重绘:下划线随光标移动;这也维持
        // "带内唯一烘焙下划线必在光标行"不变式(滚动旧下划线随末行
        // 重合成消去)。
        let prev = self.flushed_row;
        self.dirty[prev] = true;
        self.dirty[self.row] = true;
        let mut painted: Option<(usize, usize)> = None;
        if self.full_redraw {
            // 整带按 cell 重合成后一次上屏。不做"延迟合并":控制台是被动
            // 渲染器,输出停止后没有后续写触发补刷,全屏应用(编辑器)会
            // 停在旧画面。滚动本身的 8MB 像素搬移已移除,这里只剩一次
            // 整屏 blit(~50ms)。
            for r in 0..self.rows {
                self.render_row_to_band(r, true);
                self.dirty[r] = false;
            }
            self.blit_rows(0, self.rows);
            self.full_redraw = false;
            painted = Some((0, self.rows));
        } else {
            let mut r = 0;
            while r < self.rows {
                if !self.dirty[r] {
                    r += 1;
                    continue;
                }
                let r0 = r;
                while r < self.rows && self.dirty[r] {
                    self.render_row_to_band(r, true);
                    self.dirty[r] = false;
                    r += 1;
                }
                self.blit_rows(r0, r);
                painted = Some(match painted {
                    Some((a, b)) => (a.min(r0), b.max(r)),
                    None => (r0, r),
                });
            }
        }
        self.flushed_row = self.row;
        // 指针是最后叠加的一层(但键盘光标仍优先,见 in_cursor_cell)。
        // 内容 blit 只有在与指针盒**相交**时才可能盖掉指针像素：只有这种
        // 情况才强制重合成，避免每次文本刷新都多一次指针 present。
        if let (Some((a, b)), Some((_, py))) = (painted, self.ptr_pos) {
            let (_, ph) = self.pointer_size();
            let y0 = self.margin + a * self.cell_h;
            let y1 = self.margin + b * self.cell_h;
            if py < y1 && py + ph > y0 {
                self.ptr_drawn = None;
            }
        }
        self.sync_pointer();
    }

    /// 字节流入口(ANSI 解析 → UTF-8 解码 → 放格)。
    fn write_bytes(&mut self, data: &[u8]) {
        for &b in data {
            self.write_byte(b);
        }
    }

    fn write_byte(&mut self, byte: u8) {
        // 协议状态机在 forma-concore(与内核 vga.rs 字节级同构):Raw 走
        // 控制字符/UTF-8 上屏路径,Csi 终结分派渲染侧命令,转义序列内部
        // 字节吞掉不上屏。
        match self.ansi.feed(byte) {
            ParserStep::Raw(b) => {
                self.snap_view();
                self.write_raw(b)
            }
            ParserStep::Csi { cmd, subparam, .. } => {
                self.snap_view();
                self.dispatch_csi(cmd, subparam)
            }
            ParserStep::Osc => {
                // 先把载荷拷到局部缓冲区:下面可能调用 &mut self 的方法
                // (字号切换),不能同时持有 self.ansi 的借用。
                let mut obuf = [0u8; 96];
                let n = {
                    let o = self.ansi.get_osc();
                    let n = o.len().min(obuf.len());
                    obuf[..n].copy_from_slice(&o[..n]);
                    n
                };
                let osc = &obuf[..n];
                // OSC 4/10/11:调色板 / 默认前景 / 默认背景。
                if let Some(rest) = osc.strip_prefix(b"4;") {
                    let mut it = rest.split(|&b| b == b';');
                    while let (Some(idx), Some(spec)) = (it.next(), it.next()) {
                        if let Ok(i) = core::str::from_utf8(idx).unwrap_or("").trim().parse::<usize>() {
                            if i < 256 {
                                if let Some(c) = parse_color(spec, self.bgr) {
                                    self.palette[i] = c;
                                }
                            }
                        }
                    }
                    return;
                }
                if let Some(rest) = osc.strip_prefix(b"10;") {
                    if let Some(c) = parse_color(rest, self.bgr) {
                        self.default_fg = c;
                    }
                    return;
                }
                if let Some(rest) = osc.strip_prefix(b"11;") {
                    if let Some(c) = parse_color(rest, self.bgr) {
                        self.default_bg = c;
                    }
                    return;
                }
                // FormaOS 扩展:OSC 50;scale=N —— 运行时字号(1..=4)。
                if let Some(rest) = osc.strip_prefix(b"50;scale=") {
                    if let Ok(s) = core::str::from_utf8(rest).unwrap_or("").trim().parse::<usize>() {
                        let _ = self.set_scale(s);
                    }
                    return;
                }
                // FormaOS 扩展:OSC 51;up=N / down=N / lineup=N / linedown=N
                // —— 视图回滚(Shift+PgUp/PgDn / Shift+Up/Down)。up 表示历史。
                if let Some(rest) = osc.strip_prefix(b"51;") {
                    let num = |p: &[u8]| -> i32 {
                        core::str::from_utf8(p)
                            .unwrap_or("")
                            .trim()
                            .parse::<i32>()
                            .unwrap_or(1)
                    };
                    if let Some(r) = rest.strip_prefix(b"up=") {
                        self.scroll_view(num(r).max(0), 0, true);
                    } else if let Some(r) = rest.strip_prefix(b"down=") {
                        self.scroll_view(-num(r).max(0), 0, true);
                    } else if let Some(r) = rest.strip_prefix(b"lineup=") {
                        self.scroll_view(0, num(r).max(0), false);
                    } else if let Some(r) = rest.strip_prefix(b"linedown=") {
                        self.scroll_view(0, -num(r).max(0), false);
                    }
                    return;
                }
                // OSC 0/2:标题。去掉 "0;" / "2;" 前缀后保存。
                let payload = if osc.len() > 1 && (osc[0] == b'0' || osc[0] == b'2') && osc[1] == b';' {
                    &osc[2..]
                } else {
                    osc
                };
                self.title.clear();
                self.title.extend_from_slice(payload);
            }
            ParserStep::Consumed => {}
        }
    }

    /// 写入原始字节(控制字符 + UTF-8 增量解码)。C0/DEL 统一走
    /// concore::control_action:尤其 TAB 必须展开成空格,否则 ulibc 的
    /// ls/term_grid 与 procfs 的 `Pid:\t` 会把 0x09 当字形画成占位框。
    fn write_raw(&mut self, byte: u8) {
        if let Some(action) = control_action(byte) {
            match action {
                ControlAction::Newline => {
                    self.col = 0;
                    if self.row >= self.margin_bottom {
                        // 已在滚动区域底行:区域内滚动,光标停在底行。
                        if self.row >= self.margin_top {
                            self.scroll();
                        } else {
                            self.row = self.margin_bottom;
                        }
                    } else {
                        self.row += 1;
                    }
                }
                ControlAction::Backspace => {
                    // BS:光标左移一格;当前格是宽字符 continuation 则整字回退
                    if self.col > 0 {
                        self.col -= 1;
                        if self.cells[self.row * self.cols + self.col].wide_next && self.col > 0 {
                            self.col -= 1;
                        }
                    } else if self.row > 0 {
                        self.row -= 1;
                        self.col = self.cols - 1;
                    }
                }
                ControlAction::CarriageReturn => {
                    self.col = 0;
                }
                ControlAction::Tab => self.tab_forward(),
                ControlAction::Ignore => {}
            }
            return;
        }
        match decode_utf8_step(&mut self.utf8, byte) {
            Utf8Step::None => {}
            Utf8Step::Char(ch) => self.put_codepoint(ch),
            Utf8Step::Invalid => {
                self.utf8 = Utf8State::default();
                self.put_codepoint(0xFFFD);
            }
        }
    }

    /// TAB:前进到下一个 8 列制表位,途经格全部填成当前 style 的空格。
    /// 行尾不做自动换行(标准终端行为),最多停在最后一格。
    fn tab_forward(&mut self) {
        const TAB_SIZE: usize = 8;
        let stop = (((self.col / TAB_SIZE) + 1) * TAB_SIZE).min(self.cols.saturating_sub(1));
        if stop <= self.col {
            return;
        }
        let r = self.row;
        let style = self.style;
        while self.col < stop {
            self.cells[r * self.cols + self.col] = Cell::space(style);
            self.col += 1;
        }
        self.dirty[r] = true;
    }

    /// 单码点上屏:宽字符(CJK 等)占两格——本体格 wide=true(跨格
    /// 画满),continuation 格 wide_next=true(记账不画)。行尾放不下
    /// 双宽字符:换行再放,不留半截。
    fn put_codepoint(&mut self, ch: u32) {
        // 防御:控制字符/格式控制绝不进字形查找(否则缺字占位框)。
        if ch < 0x20 || (0x7F..=0x9F).contains(&ch) {
            return;
        }
        // 组合符/ZWJ/变体选择符:零宽,叠加到前一格而不是新开格。
        if ch == 0x200D {
            self.zwj = true;
            return;
        }
        if ch == 0xFE0E || ch == 0xFE0F {
            return;
        }
        if is_combining(ch) {
            let (r, mut c) = (self.row, self.col);
            if c == 0 {
                if r == 0 {
                    return;
                }
                c = self.cols - 1;
                let rr = r - 1;
                let mut idx = rr * self.cols + c;
                if self.cells[idx].wide_next && idx > 0 {
                    idx -= 1;
                }
                let cell = &mut self.cells[idx];
                if (cell.ncomb as usize) < cell.comb.len() {
                    cell.comb[cell.ncomb as usize] = ch;
                    cell.ncomb += 1;
                    self.dirty[rr] = true;
                }
                return;
            }
            let mut idx = r * self.cols + c - 1;
            if self.cells[idx].wide_next && idx > 0 {
                idx -= 1;
            }
            let cell = &mut self.cells[idx];
            if (cell.ncomb as usize) < cell.comb.len() {
                cell.comb[cell.ncomb as usize] = ch;
                cell.ncomb += 1;
                self.dirty[r] = true;
            }
            return;
        }
        if self.zwj {
            self.zwj = false;
            if font::char_is_wide(ch) {
                // 简化:ZWJ emoji 只保留首个基字,后续基字不单独占格。
                return;
            }
        }
        let wide = font::char_is_wide(ch);
        if self.col >= self.cols {
            if self.autowrap {
                self.col = 0;
                self.row += 1;
                if self.row >= self.rows {
                    self.scroll();
                }
            } else {
                // DECAWM off:停在最后一列原地覆盖,不换行、不滚动。
                self.col = self.cols.saturating_sub(1);
            }
        }
        if wide && self.col + 1 >= self.cols {
            if self.autowrap {
                self.col = 0;
                self.row += 1;
                if self.row >= self.rows {
                    self.scroll();
                }
            } else {
                self.col = self.cols.saturating_sub(2);
            }
        }
        let style = self.style;
        if wide {
            let r = self.row;
            let c = self.col;
            self.cells[r * self.cols + c] = Cell { ch, style, wide: true, wide_next: false, comb: [0; 4], ncomb: 0 };
            self.col += 1;
            if self.col < self.cols {
                self.cells[r * self.cols + self.col] =
                    Cell { ch, style, wide: false, wide_next: true, comb: [0; 4], ncomb: 0 };
            }
            self.col += 1;
            self.dirty[r] = true;
        } else {
            let r = self.row;
            let c = self.col;
            self.cells[r * self.cols + c] = Cell { ch, style, wide: false, wide_next: false, comb: [0; 4], ncomb: 0 };
            self.col += 1;
            self.dirty[r] = true;
        }
    }

    /// 内容网格上移一行,末行清空。影子带**不做** 8MB copy_within:
    /// 满屏滚动曾是最大单笔开销(TCG 下每次 ~100ms)。改为标脏 +
    /// full_redraw,flush 时按 cell 全量重合成 + 整屏一次 blit。
    /// 滚动区域(DECSTBM)内上移一行,底行清空。区域外的行保持不动。
    /// 影子带不做 copy_within:标脏 + full_redraw,flush 时整域重合成。
    fn scroll(&mut self) {
        let top = self.margin_top;
        let bottom = self.margin_bottom;
        // 全屏滚动才进回滚历史(DECSTBM 区域滚动不记录)。Alt Screen 有
        // 自己的历史,全屏程序里也能回滚。
        if top == 0 && bottom + 1 >= self.rows {
            let hist = if self.alt_active {
                &mut self.alt_history
            } else {
                &mut self.history
            };
            hist.push_back(self.cells[0..self.cols].to_vec());
            while hist.len().saturating_mul(self.cols) > HISTORY_MAX_CELLS {
                hist.pop_front();
            }
            if self.view_offset > hist.len() {
                self.view_offset = hist.len();
            }
        }
        for r in (top + 1)..=bottom {
            for c in 0..self.cols {
                self.cells[(r - 1) * self.cols + c] = self.cells[r * self.cols + c];
            }
        }
        for c in 0..self.cols {
            self.cells[bottom * self.cols + c] = Cell::space(self.style);
        }
        for r in top..=bottom {
            self.dirty[r] = true;
        }
        self.full_redraw = true;
        self.row = bottom;
    }

    /// 区域下滚一行(DECSTBM 区域内;底行内容滚出,顶行清空)。
    /// 与上滚不同,滚出的内容不进入回滚历史(方向相反)。
    fn scroll_down(&mut self) {
        let top = self.margin_top;
        let bottom = self.margin_bottom;
        for r in (top..bottom).rev() {
            for c in 0..self.cols {
                self.cells[(r + 1) * self.cols + c] = self.cells[r * self.cols + c];
            }
        }
        for c in 0..self.cols {
            self.cells[top * self.cols + c] = Cell::space(self.style);
        }
        for r in top..=bottom {
            self.dirty[r] = true;
        }
        self.full_redraw = true;
    }

    /// 行内宽字符配对清理:移位/删除/插入把宽字对切断时,把残缺格变空格。
    fn sanitize_row(&mut self, row: usize) {
        let base = row * self.cols;
        for c in 0..self.cols {
            let cell = self.cells[base + c];
            if cell.wide_next {
                let ok = c > 0 && self.cells[base + c - 1].wide;
                if !ok {
                    self.cells[base + c] = Cell::space(self.style);
                }
            }
            if cell.wide {
                let ok = c + 1 < self.cols && self.cells[base + c + 1].wide_next;
                if !ok {
                    self.cells[base + c] = Cell::space(self.style);
                }
            }
        }
    }

    fn insert_lines(&mut self, n: usize) {
        let top = self.margin_top.max(self.row.min(self.margin_bottom));
        let bottom = self.margin_bottom;
        if top > bottom || n == 0 {
            return;
        }
        let n = n.min(bottom - top + 1);
        for r in (top..=bottom).rev() {
            for c in 0..self.cols {
                let src = r.saturating_sub(n);
                self.cells[r * self.cols + c] = if r >= top + n {
                    self.cells[src * self.cols + c]
                } else {
                    Cell::space(self.style)
                };
            }
        }
        for r in top..=bottom {
            self.sanitize_row(r);
            self.dirty[r] = true;
        }
        self.full_redraw = true;
    }

    fn delete_lines(&mut self, n: usize) {
        let top = self.margin_top.max(self.row.min(self.margin_bottom));
        let bottom = self.margin_bottom;
        if top > bottom || n == 0 {
            return;
        }
        let n = n.min(bottom - top + 1);
        for r in top..=bottom {
            for c in 0..self.cols {
                self.cells[r * self.cols + c] =
                    if r + n <= bottom { self.cells[(r + n) * self.cols + c] } else { Cell::space(self.style) };
            }
        }
        for r in top..=bottom {
            self.sanitize_row(r);
            self.dirty[r] = true;
        }
        self.full_redraw = true;
    }

    fn insert_chars(&mut self, n: usize) {
        if n == 0 || self.col >= self.cols {
            return;
        }
        let row = self.row;
        let base = row * self.cols;
        let n = n.min(self.cols - self.col);
        for c in (self.col..self.cols).rev() {
            self.cells[base + c] = if c >= self.col + n {
                self.cells[base + c - n]
            } else {
                Cell::space(self.style)
            };
        }
        self.sanitize_row(row);
        self.dirty[row] = true;
        self.full_redraw = true;
    }

    fn delete_chars(&mut self, n: usize) {
        if n == 0 || self.col >= self.cols {
            return;
        }
        let row = self.row;
        let base = row * self.cols;
        let n = n.min(self.cols - self.col);
        for c in self.col..self.cols {
            self.cells[base + c] = if c + n < self.cols {
                self.cells[base + c + n]
            } else {
                Cell::space(self.style)
            };
        }
        self.sanitize_row(row);
        self.dirty[row] = true;
        self.full_redraw = true;
    }

    fn erase_chars(&mut self, n: usize) {
        let row = self.row;
        let base = row * self.cols;
        let end = (self.col + n).min(self.cols);
        for c in self.col..end {
            self.cells[base + c] = Cell::space(self.style);
        }
        self.sanitize_row(row);
        self.dirty[row] = true;
        self.full_redraw = true;
    }

    fn push_num(&mut self, mut v: usize) {
        let mut buf = [0u8; 12];
        let mut n = 0usize;
        if v == 0 {
            buf[0] = b'0';
            n = 1;
        } else {
            while v > 0 && n < buf.len() {
                buf[n] = b'0' + (v % 10) as u8;
                v /= 10;
                n += 1;
            }
        }
        while n > 0 {
            n -= 1;
            self.reply.push(buf[n]);
        }
    }

    fn redraw_all(&mut self) {
        self.full_redraw = true;
        for r in 0..self.rows {
            self.dirty[r] = true;
        }
        self.flush();
    }

    fn selection_norm(&self) -> Option<((usize, usize), (usize, usize))> {
        if !self.sel_has {
            return None;
        }
        let a = self.sel_start;
        let b = self.sel_end;
        if a.0 < b.0 || (a.0 == b.0 && a.1 <= b.1) {
            Some((a, b))
        } else {
            Some((b, a))
        }
    }

    fn is_selected(&self, row: usize, col: usize) -> bool {
        let Some(((r0, c0), (r1, c1))) = self.selection_norm() else {
            return false;
        };
        if row < r0 || row > r1 {
            return false;
        }
        if r0 == r1 {
            col >= c0 && col <= c1
        } else if row == r0 {
            col >= c0
        } else if row == r1 {
            col <= c1
        } else {
            true
        }
    }

    /// 选区文本(按屏幕坐标;view_offset 时从历史取)。宽字符只取本体。
    fn selection_text(&self) -> Vec<u8> {
        let Some(((r0, c0), (r1, c1))) = self.selection_norm() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for r in r0..=r1 {
            let (a, b) = if r0 == r1 {
                (c0, c1)
            } else if r == r0 {
                (c0, self.cols.saturating_sub(1))
            } else if r == r1 {
                (0, c1)
            } else {
                (0, self.cols.saturating_sub(1))
            };
            let mut row_bytes = Vec::new();
            for c in a..=b.min(self.cols.saturating_sub(1)) {
                let cell = self.view_cell(r, c);
                if cell.wide_next {
                    continue;
                }
                if let Some(ch) = char::from_u32(cell.ch) {
                    let mut buf = [0u8; 4];
                    let s = ch.encode_utf8(&mut buf);
                    row_bytes.extend_from_slice(s.as_bytes());
                }
                for &cc in &cell.comb[..cell.ncomb as usize] {
                    if let Some(ch) = char::from_u32(cc) {
                        let mut buf = [0u8; 4];
                        let s = ch.encode_utf8(&mut buf);
                        row_bytes.extend_from_slice(s.as_bytes());
                    }
                }
            }
            while row_bytes.last() == Some(&b' ') {
                row_bytes.pop();
            }
            out.extend_from_slice(&row_bytes);
            if r != r1 {
                out.push(b'\n');
            }
            if out.len() > 64 * 1024 {
                break;
            }
        }
        out
    }

    fn selection_blank(&mut self) {
        let Some(((r0, c0), (r1, c1))) = self.selection_norm() else {
            return;
        };
        for r in r0..=r1 {
            for c in 0..self.cols {
                if self.is_selected(r, c) {
                    self.cells[r * self.cols + c] = Cell::space(self.style);
                }
            }
        }
        let _ = (c0, c1); // 已由 is_selected 判定
        self.sel_has = false;
        self.redraw_all();
    }

    fn mouse_report(&mut self, btn: u8, release: bool, row: usize, col: usize) {
        if self.mouse_sgr {
            self.reply.extend_from_slice(b"\x1b[<");
            self.push_num(btn as usize);
            self.reply.push(b';');
            self.push_num(col + 1);
            self.reply.push(b';');
            self.push_num(row + 1);
            self.reply.push(if release { b'm' } else { b'M' });
        } else {
            self.reply.extend_from_slice(b"\x1b[M");
            self.reply.push(32u8.saturating_add(btn).min(255));
            self.reply
                .push(32u8.saturating_add((col + 1).min(223) as u8));
            self.reply
                .push(32u8.saturating_add((row + 1).min(223) as u8));
        }
    }

    fn mouse_dispatch(&mut self, x: u16, y: u16, btn: u8, dz: i8) -> i32 {
        let fb_w = self.fb_w.max(1);
        let fb_h = self.fb_h.max(1);
        let px = (x as usize * fb_w / 0x7FFF) as isize;
        let py = (y as usize * fb_h / 0x7FFF) as isize;
        let col = ((px - self.margin as isize).max(0) as usize / self.cell_w).min(self.cols - 1);
        let row = ((py - self.margin as isize).max(0) as usize / self.cell_h).min(self.rows - 1);

        let prev = self.mouse_btn;
        let (pr, pc) = self.mouse_cell;
        let changed = (row, col) != (pr, pc);

        if self.mouse_mode != 0 {
            if self.view_offset != 0 {
                self.snap_view();
            }
            let mut ev: Option<(u8, bool)> = None; // (button code, release)
            if dz != 0 {
                ev = Some((64 + if dz > 0 { 0 } else { 1 }, false));
            }
            for (bit, code) in [(1u8, 0u8), (2, 1), (4, 2)] {
                let now = btn & bit != 0;
                let before = prev & bit != 0;
                if now && !before {
                    ev = Some((code, false));
                } else if !now && before && ev.is_none() {
                    ev = Some((code, true));
                }
            }
            if ev.is_none() && changed && self.mouse_mode >= 2 && (btn != 0 || self.mouse_mode == 3) {
                let base = if btn & 1 != 0 {
                    0
                } else if btn & 2 != 0 {
                    1
                } else if btn & 4 != 0 {
                    2
                } else {
                    3
                };
                ev = Some((base + 32, false));
            }
            self.mouse_btn = btn;
            self.mouse_cell = (row, col);
            if let Some((b, release)) = ev {
                self.mouse_report(b, release, row, col);
                return 1;
            }
            return 0;
        }

        // 滚轮：应用**没有**开启鼠标上报时滚动回滚视图（标准 xterm 行为）。
        // dz>0 = 滚轮向上 = 看更早的历史。每格 3 行；到顶/到底自然夹住。
        if dz != 0 {
            self.mouse_btn = btn;
            self.mouse_cell = (row, col);
            self.scroll_view(0, dz as i32 * 3, false);
            return 0;
        }

        // 选择:左键按下/拖动/松开;右键取消。
        let left = btn & 1 != 0;
        let was_left = prev & 1 != 0;
        if left && !was_left {
            self.sel_has = true;
            self.sel_active = true;
            self.sel_start = (row, col);
            self.sel_end = (row, col);
            self.mouse_btn = btn;
            self.mouse_cell = (row, col);
            self.redraw_all();
            return 0;
        }
        if left && self.sel_active {
            self.mouse_btn = btn;
            self.mouse_cell = (row, col);
            if (row, col) != self.sel_end {
                self.sel_end = (row, col);
                self.redraw_all();
            }
            return 0;
        }
        if !left && was_left && self.sel_active {
            self.sel_active = false;
            self.sel_end = (row, col);
            self.mouse_btn = btn;
            self.mouse_cell = (row, col);
            self.redraw_all();
            return 2; // tty: 复制到剪贴板
        }
        if btn & 4 != 0 && prev & 4 == 0 {
            self.sel_has = false;
            self.redraw_all();
        }
        self.mouse_btn = btn;
        self.mouse_cell = (row, col);
        0
    }

    /// 有新的可见输出:视图从回滚态回到实时(标准终端行为)。
    fn snap_view(&mut self) {
        if self.view_offset != 0 {
            self.view_offset = 0;
            self.full_redraw = true;
            for r in 0..self.rows {
                self.dirty[r] = true;
            }
        }
    }

    /// 取当前视图某行的单元格:view_offset>0 时顶部行来自 history。
    fn view_cell(&self, row: usize, col: usize) -> Cell {
        if row < self.view_offset {
            let hist = if self.alt_active {
                &self.alt_history
            } else {
                &self.history
            };
            let hi = hist.len() - self.view_offset + row;
            hist.get(hi)
                .and_then(|r| r.get(col))
                .copied()
                .unwrap_or_else(|| Cell::space(self.style))
        } else {
            self.cells[(row - self.view_offset) * self.cols + col]
        }
    }

    /// SGR blink + 键盘光标闪烁心跳(500ms):只有屏上存在 blink 格或
    /// 光标样式要求闪烁时才翻转并重绘,空闲零开销。
    fn tick_blink(&mut self) -> bool {
        let now = font::now_ms();
        if now.saturating_sub(self.blink_ms) < 500 {
            return false;
        }
        self.blink_ms = now;
        let has_sgr = self.cells.iter().any(|c| c.style.blink);
        let cursor = self.cur_visible && self.cursor_blinks();
        if !has_sgr && !cursor {
            return false;
        }
        if has_sgr {
            self.blink_on = !self.blink_on;
            self.full_redraw = true;
            for r in 0..self.rows {
                self.dirty[r] = true;
            }
        }
        if cursor {
            self.cursor_phase = !self.cursor_phase;
            self.dirty[self.row] = true;
        }
        self.flush();
        true
    }

    /// 视图回滚:delta>0 往历史尾部方向(更早),单位=页或行。
    fn scroll_view(&mut self, delta_pages: i32, delta_lines: i32, page: bool) -> bool {
        let hist_len = if self.alt_active {
            self.alt_history.len()
        } else {
            self.history.len()
        };
        if hist_len == 0 {
            return false;
        }
        let unit = if page {
            self.rows.saturating_sub(2).max(1)
        } else {
            1
        } as i32;
        let delta = delta_pages.saturating_mul(unit).saturating_add(delta_lines);
        if delta == 0 {
            return false;
        }
        let max = hist_len as i32;
        let next = (self.view_offset as i32 + delta).clamp(0, max);
        if next as usize == self.view_offset {
            return false;
        }
        self.view_offset = next as usize;
        self.full_redraw = true;
        for r in 0..self.rows {
            self.dirty[r] = true;
        }
        self.flush();
        true
    }

    /// CSI 命令分派(与内核维护 console 同构;光标隐藏/显示改为本
    /// 渲染器自绘下划线开关)。参数经 ansi.get_param 取,subparam 为
    /// ESC [ ? 私有模式前缀;协议解析全在 forma-concore。
    fn dispatch_csi(&mut self, cmd: u8, subparam: bool) {
        match cmd {
            b'J' => {
                let ps = self.ansi.get_param(0, 0);
                if ps == 2 || ps == 0 {
                    self.clear_from(ps);
                }
            }
            b'K' => {
                let ps = self.ansi.get_param(0, 0);
                self.erase_line(ps);
            }
            b'H' | b'f' => {
                let r = self.ansi.get_param(0, 1).saturating_sub(1).min(self.rows - 1);
                let c = self.ansi.get_param(1, 1).saturating_sub(1).min(self.cols - 1);
                // 光标换行必须重绘旧行：否则上一格的块光标留在屏幕上，
                // 出现"两个光标"（全屏 TUI 每帧都定位光标，必然触发）。
                if r != self.row {
                    self.dirty[self.row] = true;
                    self.dirty[r] = true;
                }
                self.row = r;
                self.col = c;
            }
            b'A' => {
                // 显式 0(ESC[0A)按 0 位移处理;缺省才取 1。
                let n = self.ansi.get_param_opt(0).unwrap_or(1);
                self.row = self.row.saturating_sub(n);
            }
            b'B' => {
                let n = self.ansi.get_param_opt(0).unwrap_or(1);
                self.row = (self.row + n).min(self.rows - 1);
            }
            b'C' => {
                let n = self.ansi.get_param_opt(0).unwrap_or(1);
                let next = (self.col + n).min(self.cols - 1);
                if next != self.col {
                    self.dirty[self.row] = true;
                }
                self.col = next;
            }
            b'D' => {
                let n = self.ansi.get_param_opt(0).unwrap_or(1);
                let next = self.col.saturating_sub(n);
                if next != self.col {
                    self.dirty[self.row] = true;
                }
                self.col = next;
            }
            b'm' => {
                // 完整 SGR 语义在 concore(AnsiParser::apply_sgr)。
                self.ansi.apply_sgr(&mut self.style);
            }
            // IL/DL/ICH/DCH/ECH(TUI 编辑器/刷新常用的行/字符编辑)。
            b'L' => {
                let n = self.ansi.get_param_opt(0).unwrap_or(1).max(1);
                self.insert_lines(n);
            }
            b'M' => {
                let n = self.ansi.get_param_opt(0).unwrap_or(1).max(1);
                self.delete_lines(n);
            }
            b'@' => {
                let n = self.ansi.get_param_opt(0).unwrap_or(1).max(1);
                self.insert_chars(n);
            }
            b'P' => {
                let n = self.ansi.get_param_opt(0).unwrap_or(1).max(1);
                self.delete_chars(n);
            }
            b'X' => {
                let n = self.ansi.get_param_opt(0).unwrap_or(1).max(1);
                self.erase_chars(n);
            }
            // DSR:CSI 5n -> 状态,CSI 6n -> 光标位置报告。
            b'n' => match self.ansi.get_param_opt(0).unwrap_or(0) {
                5 => self.reply.extend_from_slice(b"\x1b[0n"),
                6 => {
                    self.reply.extend_from_slice(b"\x1b[");
                    self.push_num(self.row + 1);
                    self.reply.push(b';');
                    self.push_num(self.col + 1);
                    self.reply.push(b'R');
                }
                _ => {}
            },
            // DA:主设备属性(VT100 + 颜色/ANSI)。
            b'c' => {
                self.reply
                    .extend_from_slice(b"\x1b[?62;1;2;6;9;15;22c");
            }
            // DECSTBM:ESC [ top ; bottom r,设置滚动区域(参数 1-based)。
            b'r' if !subparam => {
                let top = self
                    .ansi
                    .get_param_opt(0)
                    .unwrap_or(1)
                    .max(1)
                    .saturating_sub(1)
                    .min(self.rows - 1);
                let bottom = self
                    .ansi
                    .get_param_opt(1)
                    .unwrap_or(self.rows)
                    .max(1)
                    .saturating_sub(1)
                    .min(self.rows - 1);
                if top < bottom {
                    self.margin_top = top;
                    self.margin_bottom = bottom;
                }
            }
            // DECSCUSR:ESC [ n q,光标样式。
            b'q' if !subparam => {
                if let Some(n) = self.ansi.get_param_opt(0) {
                    self.cursor_style = (n as u8).min(6);
                }
            }
            // 列定位:ESC [ n G
            b'G' | b'`' => {
                let n = self.ansi.get_param_opt(0).unwrap_or(1);
                self.col = n.saturating_sub(1).min(self.cols - 1);
            }
            // 行定位:ESC [ n d
            b'd' => {
                let n = self.ansi.get_param_opt(0).unwrap_or(1);
                self.row = n.saturating_sub(1).min(self.rows - 1);
            }
            // 光标保存/恢复:ESC s / ESC u
            b's' if !subparam => self.saved_cursor = (self.row, self.col),
            b'u' if !subparam => {
                self.row = self.saved_cursor.0.min(self.rows - 1);
                self.col = self.saved_cursor.1.min(self.cols - 1);
            }
            // 下/上移并回车:ESC E / ESC F
            b'E' => {
                let n = self.ansi.get_param_opt(0).unwrap_or(1);
                self.col = 0;
                self.row = (self.row + n).min(self.rows - 1);
            }
            b'F' => {
                let n = self.ansi.get_param_opt(0).unwrap_or(1);
                self.col = 0;
                self.row = self.row.saturating_sub(n);
            }
            // 区域上滚(S)/下滚(T):参数 N = 行数(默认 1)。
            b'S' => {
                let n = self.ansi.get_param_opt(0).unwrap_or(1).max(1) as usize;
                for _ in 0..n {
                    self.scroll();
                }
            }
            b'T' => {
                let n = self.ansi.get_param_opt(0).unwrap_or(1).max(1) as usize;
                for _ in 0..n {
                    self.scroll_down();
                }
            }
            b'l' if subparam => {
                match self.ansi.get_param_opt(0) {
                    Some(25) => {
                        // 光标可见性变化必须立刻重绘当前行,否则 blink 只有在
                        // 下一次输出时才看得到。
                        self.cur_visible = false;
                        self.dirty[self.row] = true;
                        self.flush();
                    }
                    Some(47) | Some(1049) => self.alt_screen_exit(),
                    Some(1000) | Some(1002) | Some(1003) => self.mouse_mode = 0,
                    Some(1006) => self.mouse_sgr = false,
                    Some(7) => self.autowrap = false,
                    _ => {}
                }
            }
            b'h' if subparam => {
                match self.ansi.get_param_opt(0) {
                    Some(25) => {
                        self.cur_visible = true;
                        self.dirty[self.row] = true;
                        self.flush();
                    }
                    Some(47) | Some(1049) => self.alt_screen_enter(),
                    Some(1000) => self.mouse_mode = 1,
                    Some(1002) => self.mouse_mode = 2,
                    Some(1003) => self.mouse_mode = 3,
                    Some(1006) => self.mouse_sgr = true,
                    Some(7) => self.autowrap = true,
                    _ => {}
                }
            }
            _ => {}
        }
    }

    /// 进入备用屏:保存主 cells 与光标,切换到空白备用网格。
    fn alt_screen_enter(&mut self) {
        if self.alt_active {
            return;
        }
        self.main_cells = self.cells.clone();
        self.saved_cursor = (self.row, self.col);
        self.cells = alloc::vec![Cell::space(self.style); self.cols * self.rows];
        self.alt_active = true;
        self.alt_history.clear();
        self.view_offset = 0;
        self.row = 0;
        self.col = 0;
        self.margin_top = 0;
        self.margin_bottom = self.rows - 1;
        self.full_redraw = true;
    }

    /// 退出备用屏:还原主 cells 与光标。
    fn alt_screen_exit(&mut self) {
        if !self.alt_active {
            return;
        }
        self.cells = core::mem::take(&mut self.main_cells);
        self.alt_active = false;
        self.view_offset = 0;
        self.row = self.saved_cursor.0.min(self.rows - 1);
        self.col = self.saved_cursor.1.min(self.cols - 1);
        self.margin_top = 0;
        self.margin_bottom = self.rows - 1;
        self.full_redraw = true;
    }

    /// ESC[0J 光标到屏尾 / ESC[2J 全清(光标归位)。写空格 + 标脏。
    fn clear_from(&mut self, mode: usize) {
        match mode {
            0 => {
                let r0 = self.row;
                let c0 = self.col;
                for c in c0..self.cols {
                    self.cells[r0 * self.cols + c] = Cell::space(self.style);
                }
                self.dirty[r0] = true;
                for r in (r0 + 1)..self.rows {
                    for c in 0..self.cols {
                        self.cells[r * self.cols + c] = Cell::space(self.style);
                    }
                    self.dirty[r] = true;
                }
            }
            2 => {
                for r in 0..self.rows {
                    for c in 0..self.cols {
                        self.cells[r * self.cols + c] = Cell::space(self.style);
                    }
                    self.dirty[r] = true;
                }
                self.row = 0;
                self.col = 0;
            }
            _ => {}
        }
    }

    /// ESC[0K/1K/2K 清行。
    fn erase_line(&mut self, mode: usize) {
        let r = self.row;
        match mode {
            0 => {
                for c in self.col..self.cols {
                    self.cells[r * self.cols + c] = Cell::space(self.style);
                }
            }
            1 => {
                for c in 0..=self.col {
                    self.cells[r * self.cols + c] = Cell::space(self.style);
                }
            }
            2 => {
                for c in 0..self.cols {
                    self.cells[r * self.cols + c] = Cell::space(self.style);
                }
            }
            _ => {}
        }
        self.dirty[r] = true;
    }
}

// ------------------------------------------------------------------
// 模块入口(动态符号;tty/cjkout 等经 libsystem-sys 声明跨 crate 调用)
// ------------------------------------------------------------------

/// 用户态 console 渲染入口:字节流 → 用户态合成像素 → SYS_FB_BLIT。
/// 返回 1 = 已渲染(接管后一切字节都走本渲染器);返回 0 = 未渲染,
/// 调用方应把字节交给内核维护 console(串口 + Terminus GPU 兜底)。
#[no_mangle]
pub extern "C" fn console_write(bytes: *const u8, len: usize) -> isize {
    if bytes.is_null() {
        return 0;
    }
    let data = unsafe { core::slice::from_raw_parts(bytes, len) };
    unsafe { console_render(data) }
}

/// SGR blink 心跳(tty 主循环每轮调用):500ms 翻转一次可见相位。
/// 返回 1=本次翻转并重绘,0=无事可做。无 blink 格时零开销(只查 2k 格)。
#[no_mangle]
pub extern "C" fn console_blink() -> isize {
    unsafe {
        if let Some(ucr) = UCR.as_mut() {
            if ucr.tick_blink() {
                return 1;
            }
        }
    }
    0
}

/// 当前 UCR 网格尺寸(OSC 50 改字号后会变);tty 用它同步 pty winsize。
/// 返回 1=成功,0=未接管。
#[no_mangle]
pub extern "C" fn console_size(cols: *mut u16, rows: *mut u16) -> isize {
    unsafe {
        if let Some(ucr) = UCR.as_ref() {
            if !cols.is_null() {
                *cols = ucr.cols as u16;
            }
            if !rows.is_null() {
                *rows = ucr.rows as u16;
            }
            1
        } else {
            0
        }
    }
}

/// 取走 DSR/DA 的回复字节(tty 写回 pty master,应用从 stdin 读到)。
/// 返回写入 out 的字节数;0=无回复。out 不足时保留剩余,下次继续。
#[no_mangle]
pub extern "C" fn console_reply(out: *mut u8, len: usize) -> isize {
    if out.is_null() || len == 0 {
        return 0;
    }
    unsafe {
        let Some(ucr) = UCR.as_mut() else { return 0 };
        let n = ucr.reply.len().min(len);
        if n == 0 {
            return 0;
        }
        core::ptr::copy_nonoverlapping(ucr.reply.as_ptr(), out, n);
        ucr.reply.drain(..n);
        n as isize
    }
}

/// 回滚当前屏(主屏或 Alt Screen)的视图。tty 在输入层拦截
/// Shift+PgUp/PgDn/Up/Down 后直接调用;pages/lines 正数=更早。
#[no_mangle]
pub extern "C" fn console_scroll(pages: i32, lines: i32) -> isize {
    unsafe {
        let Some(ucr) = UCR.as_mut() else { return 0 };
        let mut did = false;
        if pages != 0 {
            did |= ucr.scroll_view(pages, 0, true);
        }
        if lines != 0 {
            did |= ucr.scroll_view(0, lines, false);
        }
        if did { 1 } else { 0 }
    }
}

/// 鼠标事件(x/y 为 0..0x7FFF 绝对坐标;btn bit0 左/1 中/2 右;dz 滚轮)。
/// 返回 1=已产生上报序列(在 console_reply 里),2=选区完成需要复制,0=无。
/// 指针合并不在这里做：一轮 60+ 条报表只应 present 一次，由调用方在
/// 排空本轮报表后调用 `console_pointer_sync`。
#[no_mangle]
pub extern "C" fn console_mouse(x: u16, y: u16, btn: u8, dz: i8) -> isize {
    unsafe {
        let Some(ucr) = UCR.as_mut() else { return 0 };
        let px = x as usize * ucr.fb_w.max(1) / 0x7FFF;
        let py = y as usize * ucr.fb_h.max(1) / 0x7FFF;
        ucr.set_pointer_px(px, py);
        ucr.mouse_dispatch(x, y, btn, dz) as isize
    }
}

/// 指针上屏（每轮鼠标报表排空后调用一次）。返回 1=已接管,0=未接管。
#[no_mangle]
pub extern "C" fn console_pointer_sync() -> isize {
    unsafe {
        let Some(ucr) = UCR.as_mut() else { return 0 };
        ucr.sync_pointer();
        1
    }
}

/// 显示/隐藏鼠标指针(用户关闭鼠标时调用)。返回 1=生效,0=未接管。
#[no_mangle]
pub extern "C" fn console_pointer_visible(on: i32) -> isize {
    unsafe {
        let Some(ucr) = UCR.as_mut() else { return 0 };
        ucr.ptr_on = on != 0;
        ucr.sync_pointer();
        1
    }
}

/// 键盘选区操作(0 左 / 1 右 / 2 行首 / 3 行尾 / 4 取消 / 5 全选)。
#[no_mangle]
pub extern "C" fn console_selection_key(op: u8) -> isize {
    unsafe {
        let Some(ucr) = UCR.as_mut() else { return 0 };
        ucr.selection_key(op);
        1
    }
}

/// 取当前选区文本;返回写入字节数(宽字符一次,行间 \n,行尾空格去掉)。
#[no_mangle]
pub extern "C" fn console_selection_copy(out: *mut u8, len: usize) -> isize {
    if out.is_null() || len == 0 {
        return 0;
    }
    unsafe {
        let Some(ucr) = UCR.as_mut() else { return 0 };
        let text = ucr.selection_text();
        let n = text.len().min(len);
        core::ptr::copy_nonoverlapping(text.as_ptr(), out, n);
        n as isize
    }
}

/// 剪切:清空选区对应的屏幕格(复制由调用方先做)。
#[no_mangle]
pub extern "C" fn console_selection_delete() -> isize {
    unsafe {
        let Some(ucr) = UCR.as_mut() else { return 0 };
        ucr.selection_blank();
        1
    }
}

/// 显式激活用户态渲染器(tty 启动期调用):单入口单出口收敛——拉丁
/// 与 CJK 从登录提示符第一字节起同一条渲染管线(2026-10-10 用户
/// 要求,对标 Linux/mac 终端)。返回 1=激活成功(此后一切字节含
/// 纯 ASCII 均由本渲染器渲染);0=失败(无 framebuffer/被其他进程
/// 独占/字体不可用),调用方回退内核 Terminus 维护 console。幂等。
#[no_mangle]
pub extern "C" fn console_activate() -> isize {
    unsafe { console_activate_impl() }
}

// 2026-10-21 符号统一:导出名原为 forma_console_activate,改名后与本地
// 实现同名(E0428)——本地实现让位为 _impl 后缀,导出名保持声明层
// api::console_activate 期望的 ABI 名。
/// 激活共享路径:接管(几何对齐 + fb_snapshot 种子)→ 字体确认 →
/// font_ready(基线 + 全屏重绘统一字体)。属主到手但字体不可用时
/// 归还显示归属(fb_release)。
unsafe fn console_activate_impl() -> isize {
    if UCR.is_some() {
        return 1;
    }
    let mut ucr = match Ucr::takeover_init() {
        Some(u) => u,
        None => return 0, // 无 framebuffer / 被其他渲染器独占(EBUSY)
    };
    // 激活方(tty)通常已 font_warm,此处为幂等快路径;加载失败:
    // 归还显示归属,回退内核维护 console。
    if !crate::font::ensure_loaded() {
        let _ = fb_release();
        return 0;
    }
    ucr.font_ready();
    UCR = Some(ucr);
    1
}

unsafe fn console_render(data: &[u8]) -> isize {
    if UCR.is_none() {
        // 快路:未激活且纯 ASCII 不触发懒接管(tty 已启动期显式激活;
        // 该分支仅服务未激活的兼容调用方,字节留给内核 Terminus)。
        if data.iter().all(|b| *b < 0x80) {
            return 0;
        }
        // 懒激活回退:探测显示归属(两条 cheap syscall),已归属其他
        // 渲染器(tty)时直接回退 fd1 由属主渲染——直连调用方不再各自
        // 重复分钟级字体加载(2026-10-09 cjkout 与 tty 双加载挂死根因)。
        if console_activate_impl() == 0 {
            return 0;
        }
    }
    let ucr = UCR.as_mut().expect("takeover_init guaranteed");
    ucr.write_bytes(data);
    ucr.flush();
    1
}


