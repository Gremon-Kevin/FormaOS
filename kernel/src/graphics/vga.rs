// vga.rs — 内核维护模式 text console(80x24,含 ANSI/VT100 解析)。
//
// 架构(用户拍板 2026-10-09):字体渲染(TTF/OTF 解析+光栅化)、字形
// alpha 位图 LRU(原内核 glyph_store,已删)、宽字符判定**全部在用户态**
// libsystem 进程内字体栈;内核 console 只用内置 Terminus 8x16 点阵渲染
// **内核自身**输出(早期启动/panic/维护模式),一切码点单格放置。
// 用户字节流的 CJK 渲染由用户态 fbconsole 合成像素后经 SYS_FB_BLIT
// 搬运;SYS_FB_TAKEOVER 后内核 GPU 镜像/硬件光标/指针 sprite 停用
// (串口、boot log、cells 网格照旧维护)。
use crate::io;
use core::fmt;
use core::ptr;
use abi::kmod::{Kfn_gpu_cb_cursor, Kfn_gpu_cb_flush, Kfn_gpu_cb_flush_rect};
// console 协议层(UTF-8 增量解码 + ANSI/CSI 状态机)唯一实现源:
// 内核 vga.rs 与用户态 libsystem fbconsole.rs 共用 forma-concore,
// 字节流端口语义(sys_console_write / console_write)零漂移。
use concore::{
    control_action, decode_utf8_step, palette_rgb, AnsiParser, ColorSlot, ControlAction,
    ParserStep, Style, Utf8State, Utf8Step,
};

const VGA_BASE: usize = 0xB8000;
const COLS: usize = 80;
const ROWS: usize = 24;
mod font_8x16;
const FONT_WIDTH: usize = 8;
const FONT_HEIGHT: usize = 16;

/// Boot log ring buffer: every console write is mirrored here so the
/// RedoxFS rootfs can flush it to /State/boot.log after mount.
const BOOT_LOG_CAP: usize = 128 * 1024;
static mut BOOT_LOG: [u8; BOOT_LOG_CAP] = [0; BOOT_LOG_CAP];
static mut BOOT_LOG_LEN: usize = 0;

pub fn boot_log_push(data: &[u8]) {
    unsafe {
        for &b in data {
            if BOOT_LOG_LEN < BOOT_LOG_CAP {
                BOOT_LOG[BOOT_LOG_LEN] = b;
                BOOT_LOG_LEN += 1;
            }
        }
    }
}

pub fn boot_log_take() -> &'static [u8] {
    unsafe { &BOOT_LOG[..BOOT_LOG_LEN] }
}

/// Firmware-provided GOP framebuffer used to mirror the legacy text console.
/// The framebuffer is mapped only after the kernel owns page tables.
#[derive(Clone, Copy)]
struct FramebufferConsole {
    pixels: usize,
    pixels2: usize,   // second framebuffer for double-buffering (0 = disabled)
    width: usize,
    height: usize,
    stride: usize,
    bgr: bool,
    scale: usize,
    flush: Option<Kfn_gpu_cb_flush>,
    flush_rect: Option<Kfn_gpu_cb_flush_rect>,
}

impl FramebufferConsole {
    fn from_boot_info(info: &crate::boot_info::BootInfo) -> Option<Self> {
        if info.loader_flags & crate::boot_info::BOOT_INFO_FRAMEBUFFER_VALID == 0
            || info.framebuffer_base == 0
            || info.framebuffer_width == 0
            || info.framebuffer_height == 0
            || info.framebuffer_stride < info.framebuffer_width
            || !matches!(
                info.framebuffer_format,
                crate::boot_info::PIXEL_FORMAT_RGB | crate::boot_info::PIXEL_FORMAT_BGR
            )
        {
            return None;
        }
        let pixels =
            (info.framebuffer_stride as usize).checked_mul(info.framebuffer_height as usize)?;
        let bytes = pixels.checked_mul(core::mem::size_of::<u32>())?;
        if info.framebuffer_size < bytes as u64
            || !crate::vmm::map_physical_range(info.framebuffer_base, bytes)
        {
            return None;
        }
        let scale = if (info.framebuffer_width as usize) >= COLS * (FONT_WIDTH + 1) * 2
            && (info.framebuffer_height as usize) >= ROWS * (FONT_HEIGHT + 1) * 2
        {
            2
        } else {
            1
        };
        Some(Self {
            pixels: crate::vmm::phys_win(info.framebuffer_base) as usize,
            pixels2: 0,
            width: info.framebuffer_width as usize,
            height: info.framebuffer_height as usize,
            stride: info.framebuffer_stride as usize,
            bgr: info.framebuffer_format == crate::boot_info::PIXEL_FORMAT_BGR,
            scale,
            flush: None,
            flush_rect: None,
        })
    }

    /// ColorSlot → framebuffer u32。Default 色:前景白(15)、背景黑(0);
    /// Palette 经共享 palette_rgb;Rgb 直接取。bgr 由 framebuffer 几何携带。
    fn resolve_color(&self, slot: ColorSlot, is_fg: bool) -> u32 {
        let (r, g, b) = match slot {
            ColorSlot::Default => {
                if is_fg {
                    palette_rgb(15)
                } else {
                    palette_rgb(0)
                }
            }
            ColorSlot::Palette(n) => palette_rgb(n),
            ColorSlot::Rgb(r, g, b) => (r, g, b),
        };
        // u32 写入 framebuffer 时按小端展开成 4 个字节:
        //   BGR 屏(GOP PixelBlueGreenRed)要求内存 [B,G,R,X] → (r<<16)|(g<<8)|b
        //   RGB 屏(GOP PixelRedGreenBlue)要求内存 [R,G,B,X] → (b<<16)|(g<<8)|r
        // 此前两个分支反着写:16 色基色靠 ANSI 索引的反向错误抵消看不出,
        // 256 色/真彩(如 48;2;32;40;64)会变成红蓝互换(实测 rgb(64,40,32))。
        if self.bgr {
            ((r as u32) << 16) | ((g as u32) << 8) | (b as u32)
        } else {
            ((b as u32) << 16) | ((g as u32) << 8) | (r as u32)
        }
    }


    /// Draw an underline cursor at (row,col) — a 2px bright white bar at the
    /// bottom of the cell. Used because VGA hw cursor does not exist on virtio-gpu.
    fn draw_underline(&self, row: usize, col: usize) {
        let cell_w = (FONT_WIDTH + 1) * self.scale;
        let cell_h = (FONT_HEIGHT + 1) * self.scale;
        let x0 = 16 + col * cell_w;
        let y0 = 16 + row * cell_h;
        let y_base = y0 + FONT_HEIGHT * self.scale - 2 * self.scale;
        for sy in 0..2 * self.scale {
            for x in 0..FONT_WIDTH * self.scale {
                self.put_pixel(x0 + x, y_base + sy, 0xFFFFFF);
            }
        }
    }
    fn put_pixel(&self, x: usize, y: usize, color: u32) {
        if x < self.width && y < self.height {
            let pixel = (self.pixels as *mut u32).wrapping_add(y * self.stride + x);
            // 普通存储(不是 volatile):framebuffer 是普通 RAM，设备只在
            // flush 命令之后读它。逐像素 volatile 会禁止编译器合并/向量化，
            // 一个 18x34 的字符格就是 612 次不可优化写。可见性由
            // flush_dirty 里的 compiler_fence + flush 命令保证。
            unsafe { *pixel = color };
        }
    }

    fn clear(&self) {
        for y in 0..self.height {
            for x in 0..self.width {
                self.put_pixel(x, y, 0);
            }
        }
    }

    /// 双缓冲写像素。base 是 BYTE 地址(phys_win 返回 *mut u8),
    /// 像素 (x,y) 的字节偏移是 (y*stride + x) * 4 —— 行项必须乘 4,
    /// 否则 pitch 变成 1/4 走花;并且必须与 put_pixel 一样裁剪到
    /// width/height,避免网格比 framebuffer 宽时越界写。
    fn put_pixel_at(&self, base: usize, x: usize, y: usize, color: u32) {
        if x < self.width && y < self.height {
            let pixel = (base + (y * self.stride + x) * 4) as *mut u32;
            unsafe { *pixel = color };
        }
    }
    /// 单格渲染(维护模式)。字形来源只有内置 Terminus 8x16 点阵;
    /// 未承载(BMP 外或 font_lookup 无映射)画占位框。用户字节流的
    /// TTF/CJK 渲染在用户态 fbconsole,不经此路径。
    fn draw_cell(&self, row: usize, col: usize, ch: u32, style: Style) {
        let cell_w = (FONT_WIDTH + 1) * self.scale;
        let cell_h = (FONT_HEIGHT + 1) * self.scale;
        let x0 = 16 + col * cell_w;
        let y0 = 16 + row * cell_h;
        // reverse:交换前景/背景槽。
        let (fg_slot, bg_slot) = if style.reverse {
            (style.bg, style.fg)
        } else {
            (style.fg, style.bg)
        };
        let fg_slot = if style.bold { brighten_slot(fg_slot) } else { fg_slot };
        let mut fg = self.resolve_color(fg_slot, true);
        let bg = self.resolve_color(bg_slot, false);
        // dim:前景向背景做 50% 混合(Terminus 二值点阵,无 alpha)。
        if style.dim {
            fg = blend_u32(fg, bg, 128, self.bgr);
        }

        // 背景铺满单格
        for x in 0..cell_w {
            for sy in 0..cell_h {
                self.put_pixel(x0 + x, y0 + sy, bg);
                if self.pixels2 != 0 {
                    self.put_pixel_at(self.pixels2, x0 + x, y0 + sy, bg);
                }
            }
        }

        if ch == b' ' as u32 || is_blank_codepoint(ch) {
            if style.underline {
                self.draw_ker_underline(x0, y0, cell_w, fg);
            }
            if style.strike {
                self.draw_ker_strike(x0, y0, cell_w, fg);
            }
            return; // 空格/空白码点:背景已铺,无前景
        }

        // ① Terminus 8x16 点阵(BMP 内、font_lookup 有映射)
        if ch <= 0xFFFF {
            let glyph = font_8x16::font_lookup(ch as u16);
            if glyph != 0 {
                for y in 0..FONT_HEIGHT {
                    let row_byte = font_8x16::FONT_BYTES[glyph * 16 + y];
                    for x in 0..FONT_WIDTH {
                        let on = row_byte & (0x80 >> x) != 0;
                        let color = if on { fg } else { bg };
                        for sy in 0..self.scale {
                            for sx in 0..self.scale {
                                self.put_pixel(x0 + x * self.scale + sx, y0 + y * self.scale + sy, color);
                                if self.pixels2 != 0 {
                                    self.put_pixel_at(self.pixels2, x0 + x * self.scale + sx, y0 + y * self.scale + sy, color);
                                }
                            }
                        }
                    }
                }
                if style.underline {
                    self.draw_ker_underline(x0, y0, cell_w, fg);
                }
                if style.strike {
                    self.draw_ker_strike(x0, y0, cell_w, fg);
                }
                return;
            }
        }

        // ② 占位框(细线,明确"未承载字形")
        draw_placeholder_box(self, x0, y0, cell_w - 1, cell_h - 1, fg);
    }

    /// 文本下划线:贴格底 2*scale 高的前景线。
    fn draw_ker_underline(&self, x0: usize, y0: usize, cell_w: usize, fg: u32) {
        let cell_h = (FONT_HEIGHT + 1) * self.scale;
        let y_base = y0 + cell_h - 2 * self.scale;
        for sy in 0..(2 * self.scale) {
            for x in 0..cell_w {
                self.put_pixel(x0 + x, y_base + sy, fg);
                if self.pixels2 != 0 {
                    self.put_pixel_at(self.pixels2, x0 + x, y_base + sy, fg);
                }
            }
        }
    }

    /// 删除线:基线略上方的 1*scale 高前景线。
    fn draw_ker_strike(&self, x0: usize, y0: usize, cell_w: usize, fg: u32) {
        let y_base = y0 + (FONT_HEIGHT / 2) * self.scale;
        for sy in 0..self.scale {
            for x in 0..cell_w {
                self.put_pixel(x0 + x, y_base + sy, fg);
                if self.pixels2 != 0 {
                    self.put_pixel_at(self.pixels2, x0 + x, y_base + sy, fg);
                }
            }
        }
    }
}

// ANSI 状态机:2026-10-21 起收敛至 forma-concore(AnsiParser),本文件
// 不再有本地副本;渲染侧只保留 dispatch_csi 命令解释。

#[derive(Clone, Copy)]
struct Cell {
    /// Unicode 码点(UTF-8 解码后)。legacy B8000 文本缓冲只取低 8 位
    /// (ASCII 截断);framebuffer 渲染走全码点。宽字符判定/双格放格
    /// 在用户态 fbconsole,内核维护 console 一律单格。
    ch: u32,
    style: Style,
}

const EMPTY_CELL: Cell = Cell { ch: b' ' as u32, style: Style::terminal_default() };

/// 空白码点:Unicode 各类空格/零宽/格式符。Terminus 8x16 只承载可见
/// 字符,这些码点没有点阵但语义是"空白"——必须留白,不能落进占位框
/// (否则显示为空心方块)。用户态 fbconsole 用 libsystem 的
/// `font::is_blank`,两表需保持同步。
fn is_blank_codepoint(ch: u32) -> bool {
    matches!(
        ch,
        0x00A0            // NO-BREAK SPACE
        | 0x00AD          // SOFT HYPHEN
        | 0x1680          // OGHAM SPACE MARK
        | 0x180E          // MONGOLIAN VOWEL SEPARATOR
        | 0x2000..=0x200F // en/em/thin/hair space … ZWSP/ZWNJ/ZWJ
        | 0x2028 | 0x2029 // LINE/PARAGRAPH SEPARATOR
        | 0x202F          // NARROW NO-BREAK SPACE
        | 0x205F          // MEDIUM MATHEMATICAL SPACE
        | 0x2060..=0x2064 // WORD JOINER … INVISIBLE PLUS
        | 0x3000          // IDEOGRAPHIC SPACE
        | 0xFE00..=0xFE0F // VARIATION SELECTOR-1..16
        | 0xFEFF          // ZERO WIDTH NO-BREAK SPACE / BOM
    )
}

/// 未承载字形时画细框(1px 边,内部 bg),单格宽。
fn draw_placeholder_box(fb: &FramebufferConsole, x0: usize, y0: usize, w: usize, h: usize, fg: u32) {
    // 顶/底
    for x in 0..=w {
        for d in 0..1usize {
            fb.put_pixel(x0 + x, y0 + d, fg);
            fb.put_pixel(x0 + x, y0 + h - d, fg);
        }
    }
    // 左/右
    for y in 0..=h {
        fb.put_pixel(x0, y0 + y, fg);
        if w > 1 {
            fb.put_pixel(x0 + w, y0 + y, fg);
        }
    }
}

// -----------------------------------------------------------------------
// UTF-8 增量解码与 ANSI/CSI 协议层:forma-concore 唯一实现源(本文件
// 此前的手抄副本已删)。sys_console_write 是字节流端口,所有调用方
// 无论是 tty 还是内核自身 print! 都自动获得解码。
// -----------------------------------------------------------------------

/// Foreground/background colour nibbles (standard CGA palette).
#[allow(dead_code)]
#[derive(Clone, Copy)]
#[repr(u8)]
pub enum Colour {
    Black = 0,
    Blue = 1,
    Green = 2,
    Cyan = 3,
    Red = 4,
    Magenta = 5,
    Brown = 6,
    LightGray = 7,
    DarkGray = 8,
    LightBlue = 9,
    LightGreen = 10,
    LightCyan = 11,
    LightRed = 12,
    Pink = 13,
    Yellow = 14,
    White = 15,
}

/// 两个 framebuffer u32 按权重 a(0..255,fg 占比)逐通道混合。
/// 通道字节位置与 bgr 无关,直接对三字节做线性插值。
fn blend_u32(fg: u32, bg: u32, a: u32, _bgr: bool) -> u32 {
    let mut out = 0u32;
    for shift in [0u32, 8, 16] {
        let f = (fg >> shift) & 0xff;
        let b = (bg >> shift) & 0xff;
        out |= (((f * a) + (b * (255 - a))) / 255) << shift;
    }
    out
}

/// bold 的 ANSI 惯例:标准 8 色提亮为高亮 8 色;256 色/真彩保持原色。
fn brighten_slot(slot: ColorSlot) -> ColorSlot {
    match slot {
        ColorSlot::Palette(n) if n < 8 => ColorSlot::Palette(n + 8),
        other => other,
    }
}

/// Style → legacy CGA u8(供 B8000 文本缓冲)。Palette 取索引低4位;
/// Default/Rgb 无法在文本模式表达,回退默认(fg15/bg0);bold 置 0x08。
fn style_to_legacy(s: Style) -> u8 {
    let fg = match s.fg {
        ColorSlot::Palette(n) => n & 0x0f,
        ColorSlot::Default => 15,
        ColorSlot::Rgb(..) => 7,
    };
    let bg = match s.bg {
        ColorSlot::Palette(n) => n & 0x0f,
        ColorSlot::Default | ColorSlot::Rgb(..) => 0,
    };
    let mut attr = (bg << 4) | fg;
    if s.bold {
        attr |= 0x08;
    }
    attr
}

/// Global VGA writer — single-instance, column/row tracked.
pub struct Writer {
    col: usize,
    row: usize,
    style: Style,
    utf8: Utf8State,
    /// ANSI/CSI 协议状态机(forma-concore,与用户态 fbconsole 同源)
    ansi: AnsiParser,
    framebuffer: Option<FramebufferConsole>,
    flush: Option<Kfn_gpu_cb_flush>,
    flush_rect: Option<Kfn_gpu_cb_flush_rect>,
    cells: [Cell; COLS * ROWS],
    sw_row: usize,
    sw_col: usize,
    sw_dirty: bool,
    cursor_move: Option<Kfn_gpu_cb_cursor>,
    /// 待刷新的脏矩形 (x, y, w, h)。
    ///
    /// 性能关键：virtio-gpu 的 flush_rect 是**同步命令**(TRANSFER_TO_HOST_2D
    /// + RESOURCE_FLUSH，每次都要自旋等 used ring)。原实现每个字符调用一次
    /// ——打印 80 列就是 160 次 GPU 往返，QEMU TCG 下一行要几十毫秒。
    /// 改为累积脏矩形，每个字符串只刷一次。
    dirty: Option<(u32, u32, u32, u32)>,
    /// DECSTBM 滚动区域(上/下边界,含);默认整屏。
    margin_top: usize,
    margin_bottom: usize,
    /// Alt Screen 状态:备用网格 + 保存光标。
    alt_active: bool,
    alt_cells: [Cell; COLS * ROWS],
    saved_cursor: (usize, usize),
    /// DECSCUSR 光标样式。
    cursor_style: u8,
}

// -----------------------------------------------------------------------
// 软件鼠标指针覆盖层(USB 绝对定位设备 → 内核渲染,任务 P5b 渲染端)
//
// 数据面:hidmouse 的 "usbmouse" 环 → SYS_POINTER_POLL(devmgr 每 10ms
// 进程上下文调用;含 framebuffer 像素写,绝不可在 IRQ 上下文做——与卷
// 对账同款纪律)。锁序:先 WRITER 后 POINTER,两者均短临界区不睡眠;
// write_cell_attr 重绘单元格后若与指针 bbox 相交即补盖 sprite,
// scroll/redraw 全量重绘后统一补盖一次。
// -----------------------------------------------------------------------

const PTR_W: usize = 9;
const PTR_H: usize = 12;
/// '#'=黑描边 '*'=白填充 '.'=透明;热区=左上(箭头尖)。
const PTR_BITMAP: [&str; PTR_H] = [
    "#........",
    "##.......",
    "#*#......",
    "#**#.....",
    "#***#....",
    "#****#...",
    "#*****#..",
    "#******#.",
    "#***####.",
    "#*#*#....",
    "##..##...",
    "....##...",
];
const PTR_NONE: (usize, usize, usize, usize) = (0, 0, 0, 0);

struct PointerState {
    px: usize,
    py: usize,
    seen: bool,                                   // 收到过绝对定位报表
    bbox: (usize, usize, usize, usize),           // 屏上 sprite 覆盖区(x0,y0,x1,y1 独占)
}

static POINTER: SpinLock<PointerState> = SpinLock::new(PointerState {
    px: 0,
    py: 0,
    seen: false,
    bbox: PTR_NONE,
});

impl Writer {
    pub const fn new() -> Self {
        Writer {
            col: 0,
            row: 0,
            style: Style::terminal_default(),
            utf8: Utf8State {
                need: 0,
                acc: 0,
                min: 0,
            },
            ansi: AnsiParser::new(),
            framebuffer: None,
            flush: None,
            flush_rect: None,
            cells: [EMPTY_CELL; COLS * ROWS],
            sw_row: 0,
            sw_col: 0,
            sw_dirty: false,
            cursor_move: None,
            dirty: None,
            margin_top: 0,
            margin_bottom: ROWS - 1,
            alt_active: false,
            alt_cells: [EMPTY_CELL; COLS * ROWS],
            saved_cursor: (0, 0),
            cursor_style: 0,
        }
    }

    pub fn set_colour(&mut self, fg: Colour, bg: Colour) {
        self.style = Style {
            fg: ColorSlot::Palette(fg as u8),
            bg: ColorSlot::Palette(bg as u8),
            ..Style::terminal_default()
        };
    }

    pub fn clear(&mut self) {
        for r in 0..ROWS {
            for c in 0..COLS {
                self.write_cell(r, c, b' ' as u32);
            }
        }
        self.col = 0;
        self.row = 0;
    }

    fn write_cell(&mut self, row: usize, col: usize, ch: u32) {
        self.write_cell_attr(row, col, ch, self.style);
    }

    /// 把一个矩形并入待刷新区域（纯记账，不做任何 I/O）。
    fn mark_dirty(&mut self, x: u32, y: u32, w: u32, h: u32) {
        self.dirty = Some(match self.dirty {
            None => (x, y, w, h),
            Some((dx, dy, dw, dh)) => {
                let x0 = dx.min(x);
                let y0 = dy.min(y);
                let x1 = (dx + dw).max(x + w);
                let y1 = (dy + dh).max(y + h);
                (x0, y0, x1 - x0, y1 - y0)
            }
        });
    }

    /// 一次性把累积的脏矩形推给 GPU。整串输出只调一次。
    fn flush_dirty(&mut self) {
        let Some((x, y, w, h)) = self.dirty.take() else { return };
        if takeover_active() {
            return;
        }
        // 编译器屏障：上面的像素是普通存储（可被向量化/合并），必须在
        // 发起 DMA 之前对编译器可见。设备侧的可见性由 flush 命令保证。
        core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::Release);
        if let Some(fr) = self.flush_rect {
            unsafe { fr(x, y, w, h); }
        } else if let Some(flush) = self.flush {
            unsafe { flush() };
        }
    }

    fn write_cell_attr(&mut self, row: usize, col: usize, ch: u32, style: Style) {
        let offset = (row * COLS + col) * 2;
        self.cells[row * COLS + col] = Cell { ch, style };
        let legacy = style_to_legacy(style);
        unsafe {
            ptr::write_volatile((VGA_BASE + offset) as *mut u8, (ch & 0xFF) as u8);
            ptr::write_volatile((VGA_BASE + offset + 1) as *mut u8, legacy);
        }
        // 用户态渲染器接管后 GPU 归其所有:内核只维护 cells/B8000/
        // boot log/串口,不再向 framebuffer 写像素。
        if takeover_active() {
            return;
        }
        if let Some(framebuffer) = self.framebuffer {
            framebuffer.draw_cell(row, col, ch, style);
        }
        // 只记账,不立即 flush(见 dirty 字段的注释)。
        let scale = self.framebuffer.map(|fb| fb.scale).unwrap_or(1);
        let cell_w = (FONT_WIDTH + 1) * scale;
        let cell_h = (FONT_HEIGHT + 1) * scale;
        let x0 = 16 + col * cell_w;
        let y0 = 16 + row * cell_h;
        self.mark_dirty(x0 as u32, y0 as u32, cell_w as u32, cell_h as u32);
        // 指针覆盖层:单元格重绘若盖掉 sprite 则原位补盖
        if let Some(fb) = &self.framebuffer {
            let bbox = POINTER.lock().bbox;
            if ptr_cell_hit(fb, row, col, bbox) {
                ptr_stamp(fb);
            }
        }
    }

    fn redraw_framebuffer(&self) {
        if takeover_active() {
            return; // GPU 已由用户态渲染器接管,不重绘
        }
        let Some(framebuffer) = self.framebuffer else {
            return;
        };
        framebuffer.clear();
        for row in 0..ROWS {
            for col in 0..COLS {
                let cell = self.cells[row * COLS + col];
                framebuffer.draw_cell(row, col, cell.ch, cell.style);
            }
        }
        // 全量重绘覆盖了指针 sprite——重盖一次
        ptr_stamp(&framebuffer);
    }

    fn scroll(&mut self) {
        // 区域滚动(DECSTBM):只搬 margin_top..=margin_bottom 内的行。
        let top = self.margin_top;
        let bottom = self.margin_bottom;
        for r in (top + 1)..=bottom {
            for c in 0..COLS {
                let cell = self.cells[r * COLS + c];
                self.cells[(r - 1) * COLS + c] = cell;
            }
        }
        let blank = Cell { ch: b' ' as u32, style: self.style };
        for c in 0..COLS {
            self.cells[bottom * COLS + c] = blank;
        }
        // B8000 文本内存一次性同步（旧路径经 write_cell_attr 顺带写过）。
        self.sync_text_memory();
        self.row = bottom;
        if takeover_active() {
            return;
        }
        self.redraw_framebuffer();
        // 整屏脏区，由调用方（write_str_raw）统一 flush 一次。
        let (w, h) = self
            .framebuffer
            .map(|fb| (fb.width as u32, fb.height as u32))
            .unwrap_or((1024, 768));
        self.mark_dirty(0, 0, w, h);
    }

    /// 把 cells 数组整体写回 VGA 文本内存（B8000）。
    fn sync_text_memory(&self) {
        for i in 0..COLS * ROWS {
            let cell = self.cells[i];
            let offset = i * 2;
            unsafe {
                ptr::write_volatile((VGA_BASE + offset) as *mut u8, (cell.ch & 0xFF) as u8);
                ptr::write_volatile((VGA_BASE + offset + 1) as *mut u8, style_to_legacy(cell.style));
            }
        }
    }

    pub fn write_byte(&mut self, byte: u8) {
        // 协议状态机在 forma-concore:Raw 走控制字符/UTF-8 上屏路径,
        // Csi 终结分派渲染侧命令,转义序列内部字节吞掉不上屏(与用户态
        // fbconsole 字节级同构)。
        match self.ansi.feed(byte) {
            ParserStep::Raw(b) => self.write_raw(b),
            ParserStep::Csi { cmd, subparam, .. } => self.dispatch_csi(cmd, subparam),
            ParserStep::Osc => {}
            ParserStep::Consumed => {}
        }
        // self.paint_sw_cursor(); // disabled: hangs at dynlinker_entry
    }

    /// 画/擦软件下划线光标。先重画旧位置的字符，再在新位置画下划线。
    fn paint_sw_cursor(&mut self) {
        if let Some(fb) = self.framebuffer {
            // 重画旧光标位置的字符（擦掉旧下划线）
            if self.sw_dirty {
                let old = self.cells[self.sw_row * COLS + self.sw_col];
                fb.draw_cell(self.sw_row, self.sw_col, old.ch, old.style);
            }
            // 画新位置下划线
            fb.draw_underline(self.row, self.col);
            self.sw_row = self.row;
            self.sw_col = self.col;
            self.sw_dirty = true;
        }
    }

    /// CSI 命令分派(参数经 ansi.get_param 取,subparam 为 ESC [ ? 私有
    /// 模式前缀)。渲染侧命令解释是本文件职责,协议解析全在 concore。
    fn dispatch_csi(&mut self, cmd: u8, subparam: bool) {
        match cmd {
            // ESC [2J — 清屏
            b'J' => {
                let ps = self.ansi.get_param(0, 0);
                if ps == 2 || ps == 0 {
                    self.clear_from(ps);
                }
            }
            // ESC [2K — 清行
            b'K' => {
                let ps = self.ansi.get_param(0, 0);
                self.erase_line(ps);
            }
            // ESC [H  / ESC [row;colH — 光标定位（1-based）
            b'H' | b'f' => {
                let r = self.ansi.get_param(0, 1).saturating_sub(1).min(ROWS - 1);
                let c = self.ansi.get_param(1, 1).saturating_sub(1).min(COLS - 1);
                self.row = r;
                self.col = c;
            }
            // ESC [A — 光标上移
            b'A' => {
                let n = self.ansi.get_param(0, 1);
                self.row = self.row.saturating_sub(n);
            }
            // ESC [B — 光标下移
            b'B' => {
                let n = self.ansi.get_param(0, 1);
                self.row = (self.row + n).min(ROWS - 1);
            }
            // ESC [C — 光标右移
            b'C' => {
                let n = self.ansi.get_param(0, 1);
                self.col = (self.col + n).min(COLS - 1);
            }
            // ESC [D — 光标左移
            b'D' => {
                let n = self.ansi.get_param(0, 1);
                self.col = self.col.saturating_sub(n);
            }
            // ESC [m — 完整 SGR 语义在 concore(AnsiParser::apply_sgr)。
            b'm' => {
                self.ansi.apply_sgr(&mut self.style);
            }
            // DECSTBM:ESC [ top ; bottom r
            b'r' if !subparam => {
                let top = self.ansi.get_param_opt(0).unwrap_or(0);
                let bottom = self.ansi.get_param_opt(1).unwrap_or(ROWS - 1);
                let top = top.min(ROWS - 1);
                let bottom = bottom.min(ROWS - 1);
                if top < bottom {
                    self.margin_top = top;
                    self.margin_bottom = bottom;
                }
            }
            // DECSCUSR:ESC [ n q
            b'q' if !subparam => {
                if let Some(n) = self.ansi.get_param_opt(0) {
                    self.cursor_style = (n as u8).min(6);
                }
            }
            b'G' | b'`' => {
                let n = self.ansi.get_param_opt(0).unwrap_or(1);
                self.col = n.saturating_sub(1).min(COLS - 1);
            }
            b'd' => {
                let n = self.ansi.get_param_opt(0).unwrap_or(1);
                self.row = n.saturating_sub(1).min(ROWS - 1);
            }
            b's' if !subparam => self.saved_cursor = (self.row, self.col),
            b'u' if !subparam => {
                self.row = self.saved_cursor.0.min(ROWS - 1);
                self.col = self.saved_cursor.1.min(COLS - 1);
            }
            b'E' => {
                let n = self.ansi.get_param_opt(0).unwrap_or(1);
                self.col = 0;
                self.row = (self.row + n).min(ROWS - 1);
            }
            b'F' => {
                let n = self.ansi.get_param_opt(0).unwrap_or(1);
                self.col = 0;
                self.row = self.row.saturating_sub(n);
            }
            b'S' => self.scroll(),
            b'T' => {
                let top = self.margin_top;
                let bottom = self.margin_bottom;
                for r in (top..bottom).rev() {
                    for c in 0..COLS {
                        self.cells[(r + 1) * COLS + c] = self.cells[r * COLS + c];
                    }
                }
                let blank = Cell { ch: b' ' as u32, style: self.style };
                for c in 0..COLS {
                    self.cells[top * COLS + c] = blank;
                }
                self.sync_text_memory();
                if !takeover_active() {
                    self.redraw_framebuffer();
                }
            }
            // ESC [?25l/h — 光标隐藏/显示（硬件层操作）
            b'l' if subparam => match self.ansi.get_param_opt(0) {
                Some(25) => self.disable_hw_cursor(),
                Some(47) | Some(1049) => self.alt_screen_exit(),
                _ => {}
            },
            b'h' if subparam => match self.ansi.get_param_opt(0) {
                Some(25) => self.enable_hw_cursor(),
                Some(47) | Some(1049) => self.alt_screen_enter(),
                _ => {}
            },
            _ => {}
        }
    }

    /// 进入备用屏:保存主 cells 与光标,清空当前网格。
    fn alt_screen_enter(&mut self) {
        if self.alt_active {
            return;
        }
        self.alt_cells = self.cells;
        self.saved_cursor = (self.row, self.col);
        self.cells = [Cell { ch: b' ' as u32, style: self.style }; COLS * ROWS];
        self.alt_active = true;
        self.row = 0;
        self.col = 0;
        self.margin_top = 0;
        self.margin_bottom = ROWS - 1;
        self.sync_text_memory();
        if !takeover_active() {
            self.redraw_framebuffer();
        }
    }

    /// 退出备用屏:还原主 cells 与光标。
    fn alt_screen_exit(&mut self) {
        if !self.alt_active {
            return;
        }
        self.cells = self.alt_cells;
        self.alt_active = false;
        self.row = self.saved_cursor.0.min(ROWS - 1);
        self.col = self.saved_cursor.1.min(COLS - 1);
        self.margin_top = 0;
        self.margin_bottom = ROWS - 1;
        self.sync_text_memory();
        if !takeover_active() {
            self.redraw_framebuffer();
        }
    }

    fn clear_from(&mut self, mode: usize) {
        match mode {
            // ESC[0J — 光标到屏幕末尾
            0 => {
                let r0 = self.row;
                let c0 = self.col;
                for c in c0..COLS {
                    self.write_cell(r0, c, b' ' as u32);
                }
                for r in (r0 + 1)..ROWS {
                    for c in 0..COLS {
                        self.write_cell(r, c, b' ' as u32);
                    }
                }
            }
            // ESC[2J — 全屏清除，光标归 (0,0)
            2 => {
                for r in 0..ROWS {
                    for c in 0..COLS {
                        self.write_cell(r, c, b' ' as u32);
                    }
                }
                self.row = 0;
                self.col = 0;
            }
            _ => {}
        }
    }

    fn erase_line(&mut self, mode: usize) {
        match mode {
            0 => {
                for c in self.col..COLS {
                    self.write_cell(self.row, c, b' ' as u32);
                }
            }
            1 => {
                for c in 0..=self.col {
                    self.write_cell(self.row, c, b' ' as u32);
                }
            }
            2 => {
                for c in 0..COLS {
                    self.write_cell(self.row, c, b' ' as u32);
                }
            }
            _ => {}
        }
    }

    /// 写入原始字节（不经过 ANSI 解析）
    fn write_raw(&mut self, byte: u8) {
        // 控制字符直接处理(不打断 UTF-8 序列也无妨:序列中途出现控制
        // 字符本就不合法,让它走 Invalid 替身路径)。必须在 UTF-8 解码
        // **之前**拦——此前漏拦导致换行/回车/退格全部失效(2026-10-09),
        // 且 TAB 会被当成缺字画占位框。统一走 concore::control_action。
        if let Some(action) = control_action(byte) {
            match action {
                ControlAction::Newline => {
                    self.col = 0;
                    if self.row >= self.margin_bottom {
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
                    // BS:光标左移一格(维护模式单格;宽字符整字回退由用户
                    // 态渲染器的行规程/回显路径负责)。
                    if self.col > 0 {
                        self.col -= 1;
                    } else if self.row > 0 {
                        self.row -= 1;
                        self.col = COLS - 1;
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
        // UTF-8 增量解码:完整性检查(overlong/代理/越界)不发,非法字节
        // 立即出 U+FFFD 单格并复位。多字节序列收完后一次性上屏(推进
        // col),中途不产生格。
        match decode_utf8_step(&mut self.utf8, byte) {
            Utf8Step::None => {}
            Utf8Step::Char(ch) => self.put_codepoint(ch),
            Utf8Step::Invalid => {
                self.utf8 = Utf8State::default();
                self.put_codepoint(0xFFFD);
            }
        }
    }

    /// TAB:前进到下一个 8 列制表位,途经格填空格。
    fn tab_forward(&mut self) {
        const TAB_SIZE: usize = 8;
        let stop = (((self.col / TAB_SIZE) + 1) * TAB_SIZE).min(COLS - 1);
        while self.col < stop {
            self.write_cell(self.row, self.col, b' ' as u32);
            self.col += 1;
        }
    }

    /// 单码点上屏。宽字符判定/双格放格在用户态 fbconsole;内核维护
    /// console 一律单格(Terminus/占位框)。
    fn put_codepoint(&mut self, ch: u32) {
        if ch < 0x20 || (0x7F..=0x9F).contains(&ch) {
            return;
        }
        if self.col >= COLS {
            self.col = 0;
            self.row += 1;
            if self.row >= ROWS {
                self.scroll();
            }
        }
        self.write_cell(self.row, self.col, ch);
        self.col += 1;
    }

    pub fn write_str_raw(&mut self, s: &str) {
        boot_log_push(s.as_bytes());
        for b in s.bytes() {
            self.write_byte(b);
        }
        self.update_hw_cursor();
        // 整串只 flush 一次（脏矩形累积），而不是每字符一次 + 整屏一次。
        self.flush_dirty();
    }

    /// 删除光标前一个字符（用空格覆盖并左移光标）
    pub fn backspace(&mut self) {
        if self.col > 0 {
            self.col -= 1;
        } else if self.row > 0 {
            self.row -= 1;
            self.col = COLS - 1;
        } else {
            return;
        }
        self.write_cell(self.row, self.col, b' ' as u32);
        self.update_hw_cursor();
        // Backspace is a standalone operation that may not be followed by a
        // string write, so flush explicitly or the erased cell lingers on
        // the virtio-gpu framebuffer until the next write.
        self.flush_dirty();
    }

    /// Get current cursor position.
    pub fn cursor(&self) -> (usize, usize) {
        (self.row, self.col)
    }

    fn enable_framebuffer(&mut self, info: &crate::boot_info::BootInfo) -> bool {
        let Some(framebuffer) = FramebufferConsole::from_boot_info(info) else {
            return false;
        };
        self.framebuffer = Some(framebuffer);
        self.redraw_framebuffer();
        true
    }

    fn enable_virtio_framebuffer(
        &mut self,
        pixels: usize,
        pixels2: usize,
        width: usize,
        height: usize,
        stride: usize,
        bgr: bool,
        flush: Kfn_gpu_cb_flush,
        flush_rect: Kfn_gpu_cb_flush_rect,
        cursor_move: Kfn_gpu_cb_cursor,
    ) -> bool {
        if pixels == 0 || width == 0 || height == 0 || stride < width {
            return false;
        }
        let scale = if width >= COLS * (FONT_WIDTH + 1) * 2
            && height >= ROWS * (FONT_HEIGHT + 1) * 2 { 2 } else { 1 };
        self.framebuffer = Some(FramebufferConsole {
            pixels, pixels2, width, height, stride, bgr, scale,
            flush: Some(flush), flush_rect: Some(flush_rect),
        });
        self.flush = Some(flush);
        self.flush_rect = Some(flush_rect);
        self.cursor_move = Some(cursor_move);
        self.redraw_framebuffer();
        true
    }

    /// Update VGA hardware text cursor to the current (row, col).
    pub fn update_hw_cursor(&self) {
        let pos: u16 = (self.row * COLS + self.col) as u16;
        unsafe {
            io::outb(0x3D4, 0x0F);
            io::outb(0x3D5, (pos & 0xFF) as u8);
            io::outb(0x3D4, 0x0E);
            io::outb(0x3D5, ((pos >> 8) & 0xFF) as u8);
        }
        if let Some(cm) = self.cursor_move {
            if let Some(fb) = &self.framebuffer {
                if takeover_active() {
                    return; // 硬件光标归用户态渲染器管理
                }
                let scale = fb.scale as u32;
                let cell_w = ((FONT_WIDTH + 1) as usize) * (scale as usize);
                let cell_h = ((FONT_HEIGHT + 1) as usize) * (scale as usize);
                let x = (16 + self.col * cell_w) as u32;
                let yoff = ((FONT_HEIGHT - 8) as usize) * scale as usize;
                let y = (16 + self.row * cell_h + yoff) as u32;
                unsafe { cm(x, y, 1); }
            }
        }
    }

    /// Enable the hardware cursor (underline style).
    pub fn enable_hw_cursor(&self) {
        unsafe {
            io::outb(0x3D4, 0x0A);
            io::outb(0x3D5, (io::inb(0x3D5) & 0xC0) | 13);
            io::outb(0x3D4, 0x0B);
            io::outb(0x3D5, (io::inb(0x3D5) & 0xE0) | 15);
        }
    }

    /// Disable the hardware cursor.
    pub fn disable_hw_cursor(&self) {
        unsafe {
            io::outb(0x3D4, 0x0A);
            io::outb(0x3D5, 0x20);
        }
    }
}

impl fmt::Write for Writer {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.write_str_raw(s);
        crate::idt::serial_write(s);
        Ok(())
    }
}

// ------------------------------------------------------------------
// Global singleton accessed via macros.
// ------------------------------------------------------------------
use crate::sync::{SpinLock, SpinLockGuard};

pub struct GlobalWriter(SpinLock<Writer>);

pub static WRITER: GlobalWriter = GlobalWriter(SpinLock::new(Writer::new()));

impl GlobalWriter {
    pub fn get(&self) -> SpinLockGuard<'_, Writer> {
        self.0.lock()
    }

    /// 有界获取：**控制台输出永远不允许把整机拖死**。
    ///
    /// 现场（bootprobe 约 1/3 概率在 10~25 条命令后整块控制台死掉，串口
    /// 注入也无响应，而 CPU0 停在 idle）：只要有一个线程持着 WRITER 之后
    /// 卡住（或在持锁期间被更慢的东西拖住），所有打印都会无限自旋——
    /// 而且不少调用点关着中断，等于该 CPU 直接报废；tty 的每次输出也走
    /// 这里，于是"控制台死、输入也没回显"。
    ///
    /// 这里给打印路径加一个有界自旋（约数百毫秒的量级）：拿不到就**放弃
    /// 这次输出**。丢几行屏幕文本，好过整机冻死。
    pub fn try_get_bounded(&self) -> Option<SpinLockGuard<'_, Writer>> {
        for _ in 0..500_000u32 {
            if let Some(g) = self.0.try_lock() {
                return Some(g);
            }
            core::hint::spin_loop();
        }
        None
    }
}

/// 强制释放控制台相关的自旋锁（仅限**致命路径**：即将强杀线程/停机）。
///
/// 现场：线程在打印时触发坏帧，强杀会绕过 `SpinLockGuard::drop`，
/// `WRITER.owner` 永远留在本核；之后任何打印都会命中
/// `[LOCK] REENTRY addr=...WRITER` 并自旋到死（IF=0，串口/屏幕全静）。
/// 这里在终结线程前把锁放掉，宁可让正在进行的这一次绘制不完整。
pub fn force_release_console_locks() {
    WRITER.0.force_unlock();
    POINTER.force_unlock();
}

/// Enable GOP framebuffer mirroring after the kernel has installed its own
/// page tables. A missing or unsupported framebuffer leaves the legacy VGA
/// console untouched.
pub fn enable_framebuffer(info: &crate::boot_info::BootInfo) -> bool {
    WRITER.get().enable_framebuffer(info)
}

/// Render user bytes into the kernel console (mirrors to GPU framebuffer).
/// Used by SYS_console_write. 用户态 fbconsole 接管前为用户字节流的
/// GPU 渲染入口;接管后退化为维护模式入口(串口/boot log,不写 GPU)。
/// 控制台锁被占时暂存的待渲染字节（0005 §12.82）。
///
/// `try_get_bounded` 拿不到 WRITER 时旧实现**直接丢弃**这一帧；tty 在
/// `console_write` 里曾持锁 2.8 s，正好把用户进程的 stdout 吃掉（isolation
/// 第二个子进程的 `try high` 就是这样消失的）。这里改成：拿不到锁就暂存到
/// 独立的无锁域（自己的 SpinLock，且**从不**在持 WRITER 时嵌套取它以外的
/// 顺序），下一次成功持锁时先把暂存内容冲出去。
/// 上限 8 KiB；满了才丢弃，并计入 `PEND_DROPPED`。
const PEND_CAP: usize = 8192;
static PEND_BUF: SpinLock<([u8; PEND_CAP], usize)> = SpinLock::new(([0; PEND_CAP], 0));
static PEND_DROPPED: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

fn pend_push(data: &[u8]) {
    let mut p = PEND_BUF.lock();
    let len = p.1;
    let space = PEND_CAP - len;
    let n = data.len().min(space);
    p.0[len..len + n].copy_from_slice(&data[..n]);
    p.1 = len + n;
    if n < data.len() {
        PEND_DROPPED.fetch_add((data.len() - n) as u64, core::sync::atomic::Ordering::Relaxed);
    }
}

/// 取一段暂存字节；锁内只做拷贝，**不**在持 WRITER 时嵌套（调用方先取走
/// 数据再写显存，避免与 pend_push 形成环）。
fn pend_pop(out: &mut [u8]) -> usize {
    let mut p = PEND_BUF.lock();
    let len = p.1;
    let n = len.min(out.len());
    out[..n].copy_from_slice(&p.0[..n]);
    p.0.copy_within(n..len, 0);
    p.1 = len - n;
    n
}

pub fn console_write(data: &[u8]) {
    // 串口镜像（0005 §12.83）：`SYS_console_write` 是终端输出入口，
    // 而串口是 harness 的权威文本通道。无论显示是否被用户渲染器接管，
    // 都必须镜像：接管前 GPU 由内核写、接管后 GPU 由用户态写，串口始终
    // 由这里补齐。镜像在取 WRITER 之前完成，控制台锁竞争不会拖累串口。
    if let Ok(s) = core::str::from_utf8(data) {
        crate::idt::serial_write(s);
    }
    if takeover_active() {
        // 属主已死但标记没清（被强杀/异常退出没走到 release）→ 控制台永久
        // 不写 GPU，屏幕停在最后一帧。每 256 次调用检查一次属主存活。
        static CHK: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
        if CHK.fetch_add(1, core::sync::atomic::Ordering::Relaxed) % 256 == 0 {
            let owner = TAKEOVER_OWNER.load(core::sync::atomic::Ordering::Acquire);
            if owner != 0 && !crate::process::alive(owner) {
                release_takeover(owner);
            }
        }
    }
    // 逐字节喂增量解码器:非法/被截断的 UTF-8 序列渲染成 U+FFFD,
    // 而不是整块丢弃(旧实现用 str::from_utf8,任何非法字节让整批
    // 数据静默消失,分片到达的多字节序列也永远上不了屏)。
    // 收尾与 write_str_raw 一致(光标/刷屏),否则渲染结果不落显存。
    //
    // 有界获取:tty 的每次输出都走这里。锁被卡住的持有者占着时先暂存，
    // 由下一次拿到锁的输出顺带冲出——绝不静默丢用户输出，也绝不无限自旋。
    let Some(mut w) = WRITER.try_get_bounded() else {
        pend_push(data);
        return;
    };
    // 先冲刷之前被挡住的字节（FIFO）。
    let mut tmp = [0u8; 512];
    loop {
        let n = pend_pop(&mut tmp);
        if n == 0 {
            break;
        }
        boot_log_push(&tmp[..n]);
        for &b in &tmp[..n] {
            w.write_byte(b);
        }
    }
    boot_log_push(data);
    for &b in data {
        w.write_byte(b);
    }
    w.update_hw_cursor();
    if let Some(flush) = w.flush {
        unsafe { flush() };
    }
}

// ------------------------------------------------------------------
// 显示服务(用户态 console 渲染器的窄门):内核零字体知识,只做纯
// 像素搬运与显示归属切换。渲染/字形 LRU/宽字符判定全在用户态。
// ------------------------------------------------------------------

/// 显示归属:0 = 内核维护,>0 = 接管的用户态渲染器 pid。接管独占
/// (2026-10-09 cjkout 挂死根因之一:tty 与 cjkout 两个 UCR 各持独立
/// 格栅互相覆画);第二接管者得 EBUSY 回退 fd1,由属主统一渲染。
static TAKEOVER_OWNER: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

pub fn takeover_active() -> bool {
    TAKEOVER_OWNER.load(core::sync::atomic::Ordering::Acquire) != 0
}

/// SYS_FB_TAKEOVER:独占接管显示。返回 0(含属主的幂等重入);无
/// framebuffer 返回 -1;已被其他进程接管返回 -16(EBUSY)。
pub fn fb_takeover(pid: u32) -> i32 {
    let w = WRITER.get();
    let Some(_fb) = w.framebuffer else {
        return -1;
    };
    match TAKEOVER_OWNER.compare_exchange(
        0,
        pid,
        core::sync::atomic::Ordering::AcqRel,
        core::sync::atomic::Ordering::Acquire,
    ) {
        Ok(_) => {
            // 硬件光标立即隐藏,由接管方自绘
            if let Some(cm) = w.cursor_move {
                unsafe { cm(0, 0, 0); }
            }
            drop(w);
            0
        }
        Err(owner) => {
            drop(w);
            if owner == pid { 0 } else { -16 } // EBUSY:回退 fd1 由属主渲染
        }
    }
}

/// 显示归属释放(SYS_FB_RELEASE 主动归还 / 进程退出自动回收):仅属主
/// 生效。释放后内核维护 console 恢复 GPU 绘制(串口与 cells 全程未断)。
pub fn release_takeover(pid: u32) {
    let _ = TAKEOVER_OWNER.compare_exchange(
        pid,
        0,
        core::sync::atomic::Ordering::AcqRel,
        core::sync::atomic::Ordering::Acquire,
    );
}

/// SYS_FB_INFO:48B 显示几何报告(布局见 abi::SYS_FB_INFO 注释)。
/// 无 framebuffer 返回 -1;out 不足 48B 返回 -22。
pub fn fb_info(out: &mut [u8]) -> i32 {
    if out.len() < 48 {
        return -22;
    }
    let w = WRITER.get();
    let Some(fb) = w.framebuffer else {
        return -1;
    };
    let mut put = |off: usize, v: u32| {
        out[off..off + 4].copy_from_slice(&v.to_le_bytes());
    };
    put(0, fb.width as u32);
    put(4, fb.height as u32);
    put(8, fb.stride as u32);
    let cell_w = (FONT_WIDTH + 1) * fb.scale;
    let cell_h = (FONT_HEIGHT + 1) * fb.scale;
    // 用户态 UCR 网格跟随 framebuffer 实际尺寸，而不是内核 legacy 文本面
    // 的 80x24。否则 1920x1080 窗口里文本只能蜷缩在左上角一块。
    let margin = 16usize;
    let cols = fb.width.saturating_sub(margin * 2) / cell_w.max(1);
    let rows = fb.height.saturating_sub(margin * 2) / cell_h.max(1);
    put(12, cell_w as u32);
    put(16, cell_h as u32);
    put(20, cols.max(20) as u32);
    put(24, rows.max(6) as u32);
    put(28, margin as u32);
    put(32, (FONT_HEIGHT * fb.scale) as u32); // 用户态光栅化像素高
    let mut flags = 0u32;
    if fb.bgr {
        flags |= 1;
    }
    put(36, flags);
    put(40, w.row as u32); // 内核 console 光标:接管续显
    put(44, w.col as u32);
    0
}

/// SYS_FB_SNAPSHOT:导出内核维护 console 的 cells 网格(1:1:码点+attr,
/// 全码点不截断)。接管方种子历史网格用——接管不清屏,新输出从内核
/// 光标处流式续写。布局:每格 8B(u32 LE 码点 + u32 LE attr),行主序,
/// 共 COLS*ROWS 格;out 不足返回 -22。
pub fn fb_snapshot(out: &mut [u8]) -> i32 {
    if out.len() < COLS * ROWS * 8 {
        return -22;
    }
    let w = WRITER.get();
    for i in 0..COLS * ROWS {
        let cell = w.cells[i];
        let o = i * 8;
        out[o..o + 4].copy_from_slice(&cell.ch.to_le_bytes());
        out[o + 4..o + 8].copy_from_slice(&(style_to_legacy(cell.style) as u32).to_le_bytes());
    }
    0
}

/// SYS_FB_BLIT:把用户态合成好的 u32 像素块写入 framebuffer(virtio
/// 双缓冲同写,收尾统一 flush_rect 一次)。越界 -22;数据不足 -14。
pub fn fb_blit(x: u32, y: u32, w: u32, h: u32, pixels: &[u32]) -> i32 {
    let bw = WRITER.get();
    let Some(fb) = bw.framebuffer else {
        return -1;
    };
    if w == 0 || h == 0 {
        return -22;
    }
    let (x, y, w, h) = (x as usize, y as usize, w as usize, h as usize);
    if x > fb.width || w > fb.width - x || y > fb.height || h > fb.height - y {
        return -22;
    }
    if pixels.len() < w.checked_mul(h).unwrap_or(usize::MAX) {
        return -14;
    }
    for row in 0..h {
        let src = &pixels[row * w..row * w + w];
        let dst = (fb.pixels + (y + row) * fb.stride * 4 + x * 4) as *mut u32;
        unsafe {
            // 整行 memcpy:framebuffer 是普通 RAM/线性映射,逐像素
            // write_volatile 会禁止向量化(2M 像素整屏滚动 = 秒级)。
            core::ptr::copy_nonoverlapping(src.as_ptr(), dst, w);
        }
        if fb.pixels2 != 0 {
            let dst2 = (fb.pixels2 + (y + row) * fb.stride * 4 + x * 4) as *mut u32;
            unsafe {
                core::ptr::copy_nonoverlapping(src.as_ptr(), dst2, w);
            }
        }
    }
    if let Some(fr) = fb.flush_rect {
        unsafe { fr(x as u32, y as u32, w as u32, h as u32); }
    }
    0
}

pub fn enable_virtio_framebuffer(
    pixels: usize,
    pixels2: usize,
    width: usize,
    height: usize,
    stride: usize,
    bgr: bool,
    flush: Kfn_gpu_cb_flush,
    flush_rect: Kfn_gpu_cb_flush_rect,
    cursor_move: Kfn_gpu_cb_cursor,
) -> bool {
    WRITER.get().enable_virtio_framebuffer(
        pixels, pixels2, width, height, stride, bgr, flush, flush_rect, cursor_move,
    )
}

// ------------------------------------------------------------------
// 软件鼠标指针:渲染实现(自由函数;调用方必须已持 WRITER 锁)
// ------------------------------------------------------------------

/// 单元格矩形与指针 bbox 是否相交。
fn ptr_cell_hit(
    fb: &FramebufferConsole,
    row: usize,
    col: usize,
    bbox: (usize, usize, usize, usize),
) -> bool {
    if bbox == PTR_NONE {
        return false;
    }
    let cell_w = (FONT_WIDTH + 1) * fb.scale;
    let cell_h = (FONT_HEIGHT + 1) * fb.scale;
    let x0 = 16 + col * cell_w;
    let y0 = 16 + row * cell_h;
    x0 < bbox.2 && bbox.0 < x0 + cell_w && y0 < bbox.3 && bbox.1 < y0 + cell_h
}

/// 在帧缓冲上补盖指针 sprite 并记录 bbox。无可见 sprite(未见过报表/
/// 无帧缓冲)时为 no-op。
fn ptr_stamp(fb: &FramebufferConsole) {
    let mut p = POINTER.lock();
    if !p.seen {
        return;
    }
    let sx = p.px as i64;
    let sy = p.py as i64;
    let mut x0 = usize::MAX;
    let mut y0 = usize::MAX;
    let mut x1 = 0usize;
    let mut y1 = 0usize;
    for (ry, line) in PTR_BITMAP.iter().enumerate() {
        for (rx, ch) in line.chars().enumerate() {
            if ch == '.' {
                continue;
            }
            let color = if ch == '#' { 0x000000 } else { 0xFFFFFF };
            for sy2 in 0..fb.scale {
                for sx2 in 0..fb.scale {
                    let x = sx + ((rx * fb.scale + sx2) as i64);
                    let y = sy + ((ry * fb.scale + sy2) as i64);
                    if x < 0 || y < 0 {
                        continue; // 箭头尖在屏外:clip(热区在尖上,右下仍可见)
                    }
                    let (xu, yu) = (x as usize, y as usize);
                    fb.put_pixel(xu, yu, color);
                    if xu < x0 {
                        x0 = xu;
                    }
                    if yu < y0 {
                        y0 = yu;
                    }
                    if xu + 1 > x1 {
                        x1 = xu + 1;
                    }
                    if yu + 1 > y1 {
                        y1 = yu + 1;
                    }
                }
            }
        }
    }
    p.bbox = if x1 > x0 && y1 > y0 { (x0, y0, x1, y1) } else { PTR_NONE };
    if p.bbox != PTR_NONE {
        if let Some(fr) = fb.flush_rect {
            unsafe { fr(x0 as u32, y0 as u32, (x1 - x0) as u32, (y1 - y0) as u32); }
        }
    }
}

/// 擦除屏上 sprite:按 cell 网格重绘 bbox 覆盖的单元格(cells 是内容
/// 权威来源,redraw 即恢复),清 bbox。
fn ptr_erase(w: &Writer, fb: &FramebufferConsole) {
    let bbox = {
        let mut p = POINTER.lock();
        let b = p.bbox;
        p.bbox = PTR_NONE;
        b
    };
    if bbox == PTR_NONE {
        return;
    }
    let cell_w = (FONT_WIDTH + 1) * fb.scale;
    let cell_h = (FONT_HEIGHT + 1) * fb.scale;
    let c0 = bbox.0.saturating_sub(16) / cell_w;
    let r0 = bbox.1.saturating_sub(16) / cell_h;
    let c1 = ((bbox.2.saturating_sub(16)) / cell_w + 1).min(COLS);
    let r1 = ((bbox.3.saturating_sub(16)) / cell_h + 1).min(ROWS);
    for row in r0..r1 {
        for col in c0..c1 {
            let cell = w.cells[row * COLS + col];
            fb.draw_cell(row, col, cell.ch, cell.style);
        }
    }
    if let Some(fr) = fb.flush_rect {
        unsafe { fr(bbox.0 as u32, bbox.1 as u32, (bbox.2 - bbox.0) as u32, (bbox.3 - bbox.1) as u32); }
    }
}

/// USB 定位设备渲染入口(SYS_POINTER_POLL;devmgr 进程上下文调用)。
/// 绝对坐标 0..0x7FFF → 屏幕尺寸;位置未变直接返回(10ms 轮询常态)。
/// 用户态渲染器接管后停用(指针 sprite 由接管方自绘)。
pub fn pointer_poll(ax: u32, ay: u32) -> i32 {
    if takeover_active() {
        return 0;
    }
    let mut w = WRITER.get();
    let Some(fb) = w.framebuffer else {
        return 0; // 无帧缓冲(纯文本 VGA)无指针
    };
    let nx = ((ax as u64) * (fb.width as u64) / 0x7FFF) as usize;
    let ny = ((ay as u64) * (fb.height as u64) / 0x7FFF) as usize;
    {
        let mut p = POINTER.lock();
        if p.seen && p.px == nx && p.py == ny {
            return 0;
        }
        p.px = nx;
        p.py = ny;
        p.seen = true;
    }
    ptr_erase(&w, &fb);
    ptr_stamp(&fb);
    0
}

// ------------------------------------------------------------------
// print! / println! macros
// ------------------------------------------------------------------
#[macro_export]
macro_rules! print {
    ($($arg:tt)*) => {{
        // 有界获取：控制台锁被卡住的持有者占着时，宁可丢这次输出也不能
        // 自旋死（见 GlobalWriter::try_get_bounded 的现场说明）。
        if let Some(mut w) = $crate::vga::WRITER.try_get_bounded() {
            let _ = core::fmt::write(&mut *w, format_args!($($arg)*));
        }
    }};
}

#[macro_export]
macro_rules! println {
    () => { $crate::print!("\n") };
    ($($arg:tt)*) => { $crate::print!("{}\n", format_args!($($arg)*)) };
}
