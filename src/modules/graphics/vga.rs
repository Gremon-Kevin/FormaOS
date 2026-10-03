// src/vga.rs — VGA text-mode 80x25 driver（含 ANSI/VT100 转义序列解析）
use crate::io;
use core::fmt;
use core::ptr;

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
    flush: Option<unsafe fn()>,
    flush_rect: Option<unsafe extern "C" fn(x: u32, y: u32, w: u32, h: u32)>,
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

    fn color(&self, color: u8) -> u32 {
        const RGB: [u32; 16] = [
            0x000000, 0x0000aa, 0x00aa00, 0x00aaaa, 0xaa0000, 0xaa00aa, 0xaa5500, 0xaaaaaa,
            0x555555, 0x5555ff, 0x55ff55, 0x55ffff, 0xff5555, 0xff55ff, 0xffff55, 0xffffff,
        ];
        let rgb = RGB[color as usize & 0x0f];
        if self.bgr {
            rgb
        } else {
            ((rgb & 0xff) << 16) | (rgb & 0x00ff00) | ((rgb >> 16) & 0xff)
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
            unsafe { ptr::write_volatile(pixel, color) };
        }
    }

    fn clear(&self) {
        for y in 0..self.height {
            for x in 0..self.width {
                self.put_pixel(x, y, 0);
            }
        }
    }

    fn put_pixel_at(&self, base: usize, x: usize, y: usize, color: u32) {
        unsafe { *((base + y * self.stride + x * 4) as *mut u32) = color; }
    }
    fn draw_cell(&self, row: usize, col: usize, byte: u8, attr: u8) {
        let cell_w = (FONT_WIDTH + 1) * self.scale;
        let cell_h = (FONT_HEIGHT + 1) * self.scale;
        let x0 = 16 + col * cell_w;
        let y0 = 16 + row * cell_h;
        let fg = self.color(attr & 0x0f);
        let bg = self.color(attr >> 4);
        let glyph = font_8x16::font_lookup(byte as u16);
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
            for sx in 0..self.scale {
                self.put_pixel(x0 + FONT_WIDTH * self.scale + sx, y0 + y * self.scale, bg);
            }
        }
        for x in 0..cell_w {
            for sy in 0..self.scale {
                self.put_pixel(x0 + x, y0 + FONT_HEIGHT * self.scale + sy, bg);
            }
        }
        // batch flush by caller
    }
}

// ANSI 状态机状态
#[derive(Clone, Copy, PartialEq)]
enum AnsiState {
    Normal,
    Esc,        // 收到 ESC (0x1B)
    CsiBracket, // 收到 ESC [
    CsiO,       // 收到 ESC O （SS3，方向键 backup）
    Param,      // 正在累积 CSI 参数
}

#[derive(Clone, Copy)]
struct Cell {
    byte: u8,
    attr: u8,
}

const EMPTY_CELL: Cell = Cell {
    byte: b' ',
    attr: 0x0f,
};

const MAX_PARAMS: usize = 4;
const MAX_PARAM_LEN: usize = 8;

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

#[inline]
fn make_attr(fg: Colour, bg: Colour) -> u8 {
    (bg as u8) << 4 | (fg as u8)
}

/// Global VGA writer — single-instance, column/row tracked.
pub struct Writer {
    col: usize,
    row: usize,
    attr: u8,
    // ANSI 状态机
    ansi_state: AnsiState,
    ansi_params: [[u8; MAX_PARAM_LEN]; MAX_PARAMS],
    ansi_plens: [usize; MAX_PARAMS],
    ansi_nparam: usize,
    ansi_subparam: bool, // CSI ? 前缀（private mode）
    framebuffer: Option<FramebufferConsole>,
    flush: Option<unsafe fn()>,
    flush_rect: Option<unsafe extern "C" fn(x: u32, y: u32, w: u32, h: u32)>,
    cells: [Cell; COLS * ROWS],
    sw_row: usize,
    sw_col: usize,
    sw_dirty: bool,
    cursor_move: Option<unsafe fn(x: u32, y: u32, visible: bool)>,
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
            attr: 0x0F, // white on black
            ansi_state: AnsiState::Normal,
            ansi_params: [[0u8; MAX_PARAM_LEN]; MAX_PARAMS],
            ansi_plens: [0usize; MAX_PARAMS],
            ansi_nparam: 0,
            ansi_subparam: false,
            framebuffer: None,
            flush: None,
            flush_rect: None,
            cells: [EMPTY_CELL; COLS * ROWS],
            sw_row: 0,
            sw_col: 0,
            sw_dirty: false,
            cursor_move: None,
        }
    }

    pub fn set_colour(&mut self, fg: Colour, bg: Colour) {
        self.attr = make_attr(fg, bg);
    }

    pub fn clear(&mut self) {
        for r in 0..ROWS {
            for c in 0..COLS {
                self.write_cell(r, c, b' ');
            }
        }
        self.col = 0;
        self.row = 0;
    }

    fn write_cell(&mut self, row: usize, col: usize, byte: u8) {
        self.write_cell_attr(row, col, byte, self.attr);
    }

    fn write_cell_attr(&mut self, row: usize, col: usize, byte: u8, attr: u8) {
        let offset = (row * COLS + col) * 2;
        self.cells[row * COLS + col] = Cell { byte, attr };
        unsafe {
            ptr::write_volatile((VGA_BASE + offset) as *mut u8, byte);
            ptr::write_volatile((VGA_BASE + offset + 1) as *mut u8, attr);
        }
        if let Some(framebuffer) = self.framebuffer {
            framebuffer.draw_cell(row, col, byte, attr);
        }
        if let Some(fr) = self.flush_rect {
            let scale = self.framebuffer.map(|fb| fb.scale).unwrap_or(1);
            let cell_w = (FONT_WIDTH + 1) * scale;
            let cell_h = (FONT_HEIGHT + 1) * scale;
            let x0 = 16 + col * cell_w;
            let y0 = 16 + row * cell_h;
            unsafe { fr(x0 as u32, y0 as u32, cell_w as u32, cell_h as u32); }
        }
        // 指针覆盖层:单元格重绘若盖掉 sprite 则原位补盖
        if let Some(fb) = &self.framebuffer {
            let bbox = POINTER.lock().bbox;
            if ptr_cell_hit(fb, row, col, bbox) {
                ptr_stamp(fb);
            }
        }
    }

    fn redraw_framebuffer(&self) {
        let Some(framebuffer) = self.framebuffer else {
            return;
        };
        framebuffer.clear();
        for row in 0..ROWS {
            for col in 0..COLS {
                let cell = self.cells[row * COLS + col];
                framebuffer.draw_cell(row, col, cell.byte, cell.attr);
            }
        }
        // 全量重绘覆盖了指针 sprite——重盖一次
        ptr_stamp(&framebuffer);
    }

    fn scroll(&mut self) {
        // UEFI GOP mode does not guarantee reliable reads from legacy text
        // memory, so the writer-owned cells are the source of truth.
        for r in 1..ROWS {
            for c in 0..COLS {
                let cell = self.cells[r * COLS + c];
                self.write_cell_attr(r - 1, c, cell.byte, cell.attr);
            }
        }
        // Clear last row.
        for c in 0..COLS {
            self.write_cell(ROWS - 1, c, b' ');
        }
        self.row = ROWS - 1;
        self.redraw_framebuffer();
        if let Some(fr) = self.flush_rect {
            unsafe { fr(0, 0, 1024, 768); }
        }
    }

    pub fn write_byte(&mut self, byte: u8) {
        match self.ansi_state {
            // -------- 正常字符流 --------
            AnsiState::Normal => {
                if byte == 0x1B {
                    self.ansi_state = AnsiState::Esc;
                } else {
                    self.write_raw(byte);
                }
            }
            // -------- ESC 已收到 --------
            AnsiState::Esc => match byte {
                b'[' => {
                    self.ansi_state = AnsiState::CsiBracket;
                    self.ansi_nparam = 0;
                    self.ansi_subparam = false;
                    for i in 0..MAX_PARAMS {
                        self.ansi_plens[i] = 0;
                    }
                }
                b'O' => {
                    self.ansi_state = AnsiState::CsiO;
                }
                _ => {
                    self.ansi_state = AnsiState::Normal;
                }
            },
            // -------- SS3 方向键（ESC O A/B/C/D）忽略 --------
            AnsiState::CsiO => {
                self.ansi_state = AnsiState::Normal;
            }
            // -------- ESC [ 已收到，等待参数和命令 --------
            AnsiState::CsiBracket => {
                match byte {
                    b'?' => {
                        self.ansi_subparam = true;
                    }
                    b'0'..=b'9' => {
                        // 开始积累第一个参数
                        self.ansi_nparam = 1;
                        let p = &mut self.ansi_params[0];
                        let l = &mut self.ansi_plens[0];
                        if *l < MAX_PARAM_LEN {
                            p[*l] = byte;
                            *l += 1;
                        }
                        self.ansi_state = AnsiState::Param;
                    }
                    _ => {
                        self.ansi_state = AnsiState::Normal;
                        self.dispatch_csi(byte, 0);
                    }
                }
            }
            // -------- 正在累积 CSI 参数 --------
            AnsiState::Param => {
                match byte {
                    b'0'..=b'9' => {
                        let idx = if self.ansi_nparam == 0 {
                            0
                        } else {
                            self.ansi_nparam - 1
                        };
                        let l = &mut self.ansi_plens[idx];
                        if *l < MAX_PARAM_LEN {
                            self.ansi_params[idx][*l] = byte;
                            *l += 1;
                        }
                    }
                    b';' => {
                        if self.ansi_nparam < MAX_PARAMS {
                            self.ansi_nparam += 1;
                        }
                    }
                    _ => {
                        // 终止符，执行 CSI 命令
                        let n = self.ansi_nparam;
                        self.ansi_state = AnsiState::Normal;
                        self.dispatch_csi(byte, n);
                    }
                }
            }
        }
        // self.paint_sw_cursor(); // disabled: hangs at dynlinker_entry
    }

    /// 画/擦软件下划线光标。先重画旧位置的字符，再在新位置画下划线。
    fn paint_sw_cursor(&mut self) {
        if let Some(fb) = self.framebuffer {
            // 重画旧光标位置的字符（擦掉旧下划线）
            if self.sw_dirty {
                let old = self.cells[self.sw_row * COLS + self.sw_col];
                fb.draw_cell(self.sw_row, self.sw_col, old.byte, old.attr);
            }
            // 画新位置下划线
            fb.draw_underline(self.row, self.col);
            self.sw_row = self.row;
            self.sw_col = self.col;
            self.sw_dirty = true;
        }
    }

    /// 解析累积的十进制参数，默认值为 `default`
    fn get_param(&self, idx: usize, default: usize) -> usize {
        if idx >= self.ansi_nparam || self.ansi_plens[idx] == 0 {
            return default;
        }
        let mut v = 0usize;
        let l = self.ansi_plens[idx];
        for i in 0..l {
            v = v * 10 + (self.ansi_params[idx][i] - b'0') as usize;
        }
        if v == 0 {
            default
        } else {
            v
        }
    }

    /// CSI 命令分派
    fn dispatch_csi(&mut self, cmd: u8, _nparam: usize) {
        match cmd {
            // ESC [2J — 清屏
            b'J' => {
                let ps = self.get_param(0, 0);
                if ps == 2 || ps == 0 {
                    self.clear_from(ps);
                }
            }
            // ESC [2K — 清行
            b'K' => {
                let ps = self.get_param(0, 0);
                self.erase_line(ps);
            }
            // ESC [H  / ESC [row;colH — 光标定位（1-based）
            b'H' | b'f' => {
                let r = self.get_param(0, 1).saturating_sub(1).min(ROWS - 1);
                let c = self.get_param(1, 1).saturating_sub(1).min(COLS - 1);
                self.row = r;
                self.col = c;
            }
            // ESC [A — 光标上移
            b'A' => {
                let n = self.get_param(0, 1);
                self.row = self.row.saturating_sub(n);
            }
            // ESC [B — 光标下移
            b'B' => {
                let n = self.get_param(0, 1);
                self.row = (self.row + n).min(ROWS - 1);
            }
            // ESC [C — 光标右移
            b'C' => {
                let n = self.get_param(0, 1);
                self.col = (self.col + n).min(COLS - 1);
            }
            // ESC [D — 光标左移
            b'D' => {
                let n = self.get_param(0, 1);
                self.col = self.col.saturating_sub(n);
            }
            // ESC [m — 字符属性（粗体=高亮白、反显、重置）
            b'm' => {
                let ps = self.get_param(0, 0);
                match ps {
                    0 => {
                        self.attr = 0x07;
                    } // 重置：灰白 on 黑
                    1 => {
                        self.attr |= 0x08;
                    } // 粗体：高亮位
                    7 => {
                        self.attr = 0x70;
                    } // 反显：黑 on 灰白
                    _ => {}
                }
            }
            // ESC [?25l/h — 光标隐藏/显示（硬件层操作）
            b'l' if self.ansi_subparam => {
                self.disable_hw_cursor();
            }
            b'h' if self.ansi_subparam => {
                self.enable_hw_cursor();
            }
            _ => {}
        }
    }

    fn clear_from(&mut self, mode: usize) {
        match mode {
            // ESC[0J — 光标到屏幕末尾
            0 => {
                let r0 = self.row;
                let c0 = self.col;
                for c in c0..COLS {
                    self.write_cell(r0, c, b' ');
                }
                for r in (r0 + 1)..ROWS {
                    for c in 0..COLS {
                        self.write_cell(r, c, b' ');
                    }
                }
            }
            // ESC[2J — 全屏清除，光标归 (0,0)
            2 => {
                for r in 0..ROWS {
                    for c in 0..COLS {
                        self.write_cell(r, c, b' ');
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
                    self.write_cell(self.row, c, b' ');
                }
            }
            1 => {
                for c in 0..=self.col {
                    self.write_cell(self.row, c, b' ');
                }
            }
            2 => {
                for c in 0..COLS {
                    self.write_cell(self.row, c, b' ');
                }
            }
            _ => {}
        }
    }

    /// 写入原始字节（不经过 ANSI 解析）
    fn write_raw(&mut self, byte: u8) {
        match byte {
            b'\n' => {
                self.col = 0;
                self.row += 1;
                if self.row >= ROWS {
                    self.scroll();
                }
            }
            0x08 => {
                if self.col > 0 {
                    self.col -= 1;
                } else if self.row > 0 {
                    self.row -= 1;
                    self.col = COLS - 1;
                }
            }
            0x0D => {
                self.col = 0;
            } // CR
            byte => {
                if self.col >= COLS {
                    self.col = 0;
                    self.row += 1;
                    if self.row >= ROWS {
                        self.scroll();
                    }
                }
                self.write_cell(self.row, self.col, byte);
                self.col += 1;
            }
        }
    }

    pub fn write_str_raw(&mut self, s: &str) {
        boot_log_push(s.as_bytes());
        for b in s.bytes() {
            self.write_byte(b);
        }
        self.update_hw_cursor();
        if let Some(flush) = self.flush {
            unsafe { flush() };
        }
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
        self.write_cell(self.row, self.col, b' ');
        self.update_hw_cursor();
        // Backspace is a standalone operation that may not be followed by a
        // string write, so flush explicitly or the erased cell lingers on
        // the virtio-gpu framebuffer until the next write.
        if let Some(flush) = self.flush {
            unsafe { flush() };
        }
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
        flush: unsafe fn(),
        flush_rect: unsafe extern "C" fn(x: u32, y: u32, w: u32, h: u32),
        cursor_move: unsafe fn(x: u32, y: u32, visible: bool),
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
                let scale = fb.scale as u32;
                let cell_w = ((FONT_WIDTH + 1) as usize) * (scale as usize);
                let cell_h = ((FONT_HEIGHT + 1) as usize) * (scale as usize);
                let x = (16 + self.col * cell_w) as u32;
                let yoff = ((FONT_HEIGHT - 8) as usize) * scale as usize;
                let y = (16 + self.row * cell_h + yoff) as u32;
                unsafe { cm(x, y, true); }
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
}

/// Enable GOP framebuffer mirroring after the kernel has installed its own
/// page tables. A missing or unsupported framebuffer leaves the legacy VGA
/// console untouched.
pub fn enable_framebuffer(info: &crate::boot_info::BootInfo) -> bool {
    WRITER.get().enable_framebuffer(info)
}

/// Render user bytes into the kernel console (mirrors to GPU framebuffer).
/// Used by SYS_console_write.
pub fn console_write(data: &[u8]) {
    if let Ok(s) = core::str::from_utf8(data) {
        WRITER.get().write_str_raw(s);
    }
}

pub fn enable_virtio_framebuffer(
    pixels: usize,
    pixels2: usize,
    width: usize,
    height: usize,
    stride: usize,
    bgr: bool,
    flush: unsafe fn(),
    flush_rect: unsafe extern "C" fn(x: u32, y: u32, w: u32, h: u32),
    cursor_move: unsafe fn(x: u32, y: u32, visible: bool),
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
            fb.draw_cell(row, col, cell.byte, cell.attr);
        }
    }
    if let Some(fr) = fb.flush_rect {
        unsafe { fr(bbox.0 as u32, bbox.1 as u32, (bbox.2 - bbox.0) as u32, (bbox.3 - bbox.1) as u32); }
    }
}

/// USB 定位设备渲染入口(SYS_POINTER_POLL;devmgr 进程上下文调用)。
/// 绝对坐标 0..0x7FFF → 屏幕尺寸;位置未变直接返回(10ms 轮询常态)。
pub fn pointer_poll(ax: u32, ay: u32) -> i32 {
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
        let mut w = $crate::vga::WRITER.get();
        let _ = core::fmt::write(&mut *w, format_args!($($arg)*));
    }};
}

#[macro_export]
macro_rules! println {
    () => { $crate::print!("\n") };
    ($($arg:tt)*) => { $crate::print!("{}\n", format_args!($($arg)*)) };
}
