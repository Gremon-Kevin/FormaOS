// src/vga.rs — VGA text-mode 80x25 driver（含 ANSI/VT100 转义序列解析）
use crate::io;
use core::fmt;
use core::ptr;

const VGA_BASE: usize = 0xB8000;
const COLS: usize = 80;
const ROWS: usize = 25;
const FONT_WIDTH: usize = 5;
const FONT_HEIGHT: usize = 7;
const FONT_TILES_PER_ROW: usize = 16;
const FONT_BYTES_PER_ROW: usize = 10;
const FONT_5X7: &[u8] = include_bytes!("assets/font_5x7.raw");

/// Firmware-provided GOP framebuffer used to mirror the legacy text console.
/// The framebuffer is mapped only after the kernel owns page tables.
#[derive(Clone, Copy)]
struct FramebufferConsole {
    pixels: usize,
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

    fn draw_cell(&self, row: usize, col: usize, byte: u8, attr: u8) {
        let cell_w = (FONT_WIDTH + 1) * self.scale;
        let cell_h = (FONT_HEIGHT + 1) * self.scale;
        let x0 = 16 + col * cell_w;
        let y0 = 16 + row * cell_h;
        let fg = self.color(attr & 0x0f);
        let bg = self.color(attr >> 4);
        let glyph = byte.saturating_sub(b' ').min(95) as usize;
        let tile_x = (glyph % FONT_TILES_PER_ROW) * FONT_WIDTH;
        let tile_y = (glyph / FONT_TILES_PER_ROW) * FONT_HEIGHT;
        for y in 0..FONT_HEIGHT {
            for x in 0..FONT_WIDTH {
                let font_byte = FONT_5X7[(tile_y + y) * FONT_BYTES_PER_ROW + (tile_x + x) / 8];
                let on = font_byte & (0x80 >> ((tile_x + x) & 7)) != 0;
                let color = if on { fg } else { bg };
                for sy in 0..self.scale {
                    for sx in 0..self.scale {
                        self.put_pixel(x0 + x * self.scale + sx, y0 + y * self.scale + sy, color);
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
        if let Some(flush_rect) = self.flush_rect {
            unsafe { flush_rect(x0 as u32, y0 as u32, cell_w as u32, cell_h as u32) };
        }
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
}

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
        self.update_hw_cursor();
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
        for b in s.bytes() {
            self.write_byte(b);
        }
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
    }

    /// Get current cursor position.
    pub fn cursor(&self) -> (usize, usize) {
        (self.row, self.col)
    }

    /// Move cursor to an absolute position (row, col).
    pub fn move_cursor(&mut self, row: usize, col: usize) {
        self.row = row.min(ROWS - 1);
        self.col = col.min(COLS - 1);
        self.update_hw_cursor();
    }

    /// Write a character at a specific cell without moving the main cursor.
    pub fn write_at(&mut self, row: usize, col: usize, byte: u8) {
        if row < ROWS && col < COLS {
            self.write_cell(row, col, byte);
        }
    }

    /// Write a string starting at (row, col) with explicit attribute byte.
    pub fn write_str_at(&mut self, row: usize, col: usize, s: &str, attr: u8) {
        let old = self.attr;
        self.attr = attr;
        let mut c = col;
        for b in s.bytes() {
            if c >= COLS {
                break;
            }
            self.write_cell(row, c, b);
            c += 1;
        }
        self.attr = old;
    }

    /// Fill an entire row with spaces using the given attribute.
    pub fn clear_row_attr(&mut self, row: usize, attr: u8) {
        for c in 0..COLS {
            self.write_cell_attr(row, c, b' ', attr);
        }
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
        width: usize,
        height: usize,
        stride: usize,
        bgr: bool,
        flush: unsafe fn(),
        flush_rect: unsafe extern "C" fn(x: u32, y: u32, w: u32, h: u32),
    ) -> bool {
        if pixels == 0 || width == 0 || height == 0 || stride < width {
            return false;
        }
        let scale = if width >= COLS * (FONT_WIDTH + 1) * 2
            && height >= ROWS * (FONT_HEIGHT + 1) * 2 { 2 } else { 1 };
        self.framebuffer = Some(FramebufferConsole {
            pixels, width, height, stride, bgr, scale,
            flush: Some(flush), flush_rect: Some(flush_rect),
        });
        self.flush = Some(flush);
        self.flush_rect = Some(flush_rect);
        self.redraw_framebuffer();
        true
    }

    /// Read the character at (row, col).
    pub fn read_char_at(&self, row: usize, col: usize) -> u8 {
        self.cells[row * COLS + col].byte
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

pub fn enable_virtio_framebuffer(
    pixels: usize,
    width: usize,
    height: usize,
    stride: usize,
    bgr: bool,
    flush: unsafe fn(),
    flush_rect: unsafe extern "C" fn(x: u32, y: u32, w: u32, h: u32),
) -> bool {
    WRITER.get().enable_virtio_framebuffer(
        pixels, width, height, stride, bgr, flush, flush_rect,
    )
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
