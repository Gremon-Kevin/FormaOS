//! 显示层：GOP framebuffer 图形渲染 + embedded-graphics
//!
//! 使用 UefiDisplay 作为统一渲染表面（双缓冲）。
//! 文本使用 embedded-graphics 高质量等宽字体，图标使用预渲染 SVG 光栅图。

use uefi::prelude::*;
use uefi::proto::console::gop::{GraphicsOutput, PixelFormat};

use embedded_graphics::mono_font::{ascii::FONT_10X20, ascii::FONT_6X12, MonoFont, MonoTextStyle};
use embedded_graphics::pixelcolor::Rgb888;
use embedded_graphics::prelude::*;
use embedded_graphics::primitives::{PrimitiveStyle, Rectangle};
use embedded_graphics::text::Text;
use embedded_graphics::Pixel;

use crate::font_cn::FontData;
use crate::generated_icons::IconData;
use alloc::vec::Vec;

/// GOP-aware double buffer. The visible width can be smaller than the
/// scanline stride; the buffer must therefore include the padding pixels.
struct FrameDisplay {
    fb_ptr: *mut u8,
    buffer: Vec<u8>,
    stride: usize,
    bytes_per_pixel: usize,
    width: usize,
    height: usize,
    /// GOP 像素格式:Bgr 屏内存字节序 [B,G,R,X],Rgb 屏 [R,G,B,X]。
    bgr: bool,
}

/// 按 GOP 像素格式打包 32 位像素。
///
/// 此前无条件按 BGR 写(`Rgb888::into_storage().to_le_bytes()`),在报告
/// `PixelFormat::Rgb` 的实机上红蓝互换;QEMU/OVMF 报 Bgr,所以只在实机
/// 暴露。内核与用户态 console 也用同一口径(见 kernel vga.rs /
/// libsystem fbconsole.rs 的 resolve_color)。
fn pack_pixel(color: Rgb888, bgr: bool) -> [u8; 4] {
    if bgr {
        [color.b(), color.g(), color.r(), 0]
    } else {
        [color.r(), color.g(), color.b(), 0]
    }
}

impl FrameDisplay {
    fn new(
        mut fb: uefi::proto::console::gop::FrameBuffer,
        info: uefi::proto::console::gop::ModeInfo,
    ) -> Self {
        let (width, height) = info.resolution();
        let reported = info.stride();
        // UEFI specifies stride in pixels per scanline. FrameBuffer::size()
        // is only the allocation bound and may include padding beyond the
        // visible mode, so it must not be used to infer the stride.
        let stride = reported.max(width);
        // GOP modes used by QEMU/OVMF are 32-bit packed pixels. Keep this
        // explicit so row copies never accidentally use a byte stride as a
        // pixel stride when firmware exposes a non-standard mode.
        let bytes_per_pixel = 4usize;
        let mut buffer = Vec::new();
        buffer.resize(stride.saturating_mul(height).saturating_mul(4), 0);
        let bgr = matches!(info.pixel_format(), PixelFormat::Bgr);
        Self {
            fb_ptr: fb.as_mut_ptr(),
            buffer,
            stride,
            bytes_per_pixel,
            width,
            height,
            bgr,
        }
    }

    fn flush(&self) {
        // Copy the complete stride, including alignment padding, row by row.
        unsafe {
            for y in 0..self.height {
                let len = self.stride * self.bytes_per_pixel;
                core::ptr::copy_nonoverlapping(
                    self.buffer.as_ptr().add(y * len),
                    self.fb_ptr.add(y * len),
                    len,
                );
            }
        }
    }

    fn flush_region(&self, x: usize, y: usize, width: usize, height: usize) {
        if x >= self.width || y >= self.height {
            return;
        }
        let width = width.min(self.width - x);
        let height = height.min(self.height - y);
        if width == 0 || height == 0 {
            return;
        }
        let bytes = width * 4;
        unsafe {
            for row in y..y + height {
                let off = (row * self.stride + x) * self.bytes_per_pixel;
                core::ptr::copy_nonoverlapping(
                    self.buffer.as_ptr().add(off),
                    self.fb_ptr.add(off),
                    bytes,
                );
            }
        }
    }

    fn blend_pixel(&mut self, x: usize, y: usize, color: Rgb888, alpha: u8) {
        if x >= self.width || y >= self.height || alpha == 0 {
            return;
        }
        let offset = (y * self.stride + x) * self.bytes_per_pixel;
        if alpha == 255 {
            let px = pack_pixel(color, self.bgr);
            self.buffer[offset..offset + 4].copy_from_slice(&px);
            return;
        }
        let a = alpha as u32;
        let inv = 255 - a;
        let (or, og, ob) = if self.bgr {
            (self.buffer[offset + 2], self.buffer[offset + 1], self.buffer[offset])
        } else {
            (self.buffer[offset], self.buffer[offset + 1], self.buffer[offset + 2])
        };
        let r = (or as u32 * inv + color.r() as u32 * a) / 255;
        let g = (og as u32 * inv + color.g() as u32 * a) / 255;
        let b = (ob as u32 * inv + color.b() as u32 * a) / 255;
        let px = pack_pixel(Rgb888::new(r as u8, g as u8, b as u8), self.bgr);
        self.buffer[offset..offset + 4].copy_from_slice(&px);
    }

    fn capture_region(&self, x: usize, y: usize, width: usize, height: usize) -> Vec<u8> {
        let mut saved = Vec::new();
        saved.resize(width * height * 4, 0);
        if x >= self.width || y >= self.height {
            return saved;
        }
        let copy_width = width.min(self.width - x);
        let copy_height = height.min(self.height - y);
        for row in 0..copy_height {
            let source = (y + row) * self.stride * 4 + x * 4;
            let target = row * width * 4;
            saved[target..target + copy_width * 4]
                .copy_from_slice(&self.buffer[source..source + copy_width * 4]);
        }
        saved
    }

    fn restore_region(&mut self, x: usize, y: usize, width: usize, height: usize, saved: &[u8]) {
        if x >= self.width || y >= self.height || saved.len() < width * height * 4 {
            return;
        }
        let copy_width = width.min(self.width - x);
        let copy_height = height.min(self.height - y);
        for row in 0..copy_height {
            let target = (y + row) * self.stride * 4 + x * 4;
            let source = row * width * 4;
            self.buffer[target..target + copy_width * 4]
                .copy_from_slice(&saved[source..source + copy_width * 4]);
        }
    }
}

impl OriginDimensions for FrameDisplay {
    fn size(&self) -> Size {
        Size::new(self.width as u32, self.height as u32)
    }
}

impl DrawTarget for FrameDisplay {
    type Color = Rgb888;
    type Error = core::convert::Infallible;
    fn draw_iter<I>(&mut self, pixels: I) -> Result<(), Self::Error>
    where
        I: IntoIterator<Item = Pixel<Self::Color>>,
    {
        for Pixel(Point { x, y }, color) in pixels {
            if x < 0 || y < 0 || x as usize >= self.width || y as usize >= self.height {
                continue;
            }
            let off = (y as usize * self.stride + x as usize) * self.bytes_per_pixel;
            let px = pack_pixel(color, self.bgr);
            self.buffer[off..off + 4].copy_from_slice(&px);
        }
        Ok(())
    }
}

/// 显示控制器
pub struct Display {
    pub gop_handle: Handle,
    pub fb_base: u64,
    pub fb_size: usize,
    pub fb_width: u32,
    pub fb_height: u32,
    /// 每行像素数（stride），用于直接 framebuffer 访问
    pub fb_stride: u32,
    pub fb_format: u32,
    eg: Option<FrameDisplay>,
}

impl Display {
    pub fn new() -> Self {
        let gop_handle =
            uefi::boot::get_handle_for_protocol::<GraphicsOutput>().expect("GOP not available");
        Self {
            gop_handle,
            fb_base: 0,
            fb_size: 0,
            fb_width: 0,
            fb_height: 0,
            fb_stride: 0,
            fb_format: 0,
            eg: None,
        }
    }

    /// 访问内部 UefiDisplay，用于嵌入式图形原语
    fn with_eg<R>(&mut self, f: impl FnOnce(&mut FrameDisplay) -> R) -> R {
        f(self.eg.as_mut().expect("Display not initialized"))
    }

    /// 刷新双缓冲到真实 framebuffer
    pub fn flush(&mut self) {
        self.with_eg(|eg| eg.flush());
    }

    /// Commit only the changed rectangle from the double buffer to GOP.
    pub fn flush_region(&mut self, x: i32, y: i32, width: usize, height: usize) {
        let x = x.max(0) as usize;
        let y = y.max(0) as usize;
        self.with_eg(|eg| eg.flush_region(x, y, width, height));
    }

    pub fn capture_region(&mut self, x: i32, y: i32, width: usize, height: usize) -> Vec<u8> {
        self.with_eg(|eg| eg.capture_region(x.max(0) as usize, y.max(0) as usize, width, height))
    }

    pub fn restore_region(&mut self, x: i32, y: i32, width: usize, height: usize, saved: &[u8]) {
        self.with_eg(|eg| {
            eg.restore_region(x.max(0) as usize, y.max(0) as usize, width, height, saved)
        });
    }

    /// 将 [B, G, R, A] 颜色数组转为 Rgb888
    fn bgra_to_rgb888(color: &[u8; 4]) -> Rgb888 {
        Rgb888::new(color[2], color[1], color[0])
    }

    pub fn init(&mut self, preferred_resolution: (usize, usize)) {
        let mut gop = uefi::boot::open_protocol_exclusive::<GraphicsOutput>(self.gop_handle)
            .expect("Failed to open GOP");
        // Select the configured mode before acquiring the framebuffer. If the
        // firmware does not expose it, retain its current mode.
        let mut selected = None;
        for mode in gop.modes() {
            if mode.info().resolution() == preferred_resolution {
                selected = Some(mode);
                break;
            }
        }
        if let Some(mode) = selected {
            let _ = gop.set_mode(&mode);
        }
        let mode_info = gop.current_mode_info();
        let (w, h) = mode_info.resolution();
        self.fb_width = w as u32;
        self.fb_height = h as u32;
        self.fb_stride = mode_info.stride() as u32;
        let fmt = mode_info.pixel_format();
        // BltOnly (virtio-gpu native) has no CPU-accessible linear fb;
        // uefi-rs frame_buffer() panics on it. Skip fb mapping; the kernel
        // sets up its own virtio scanout resource anyway.
        let (fb_base, fb_size, eg) = if matches!(fmt, PixelFormat::Rgb | PixelFormat::Bgr) {
            let mut fb = gop.frame_buffer();
            (fb.as_mut_ptr() as u64, fb.size(), Some(FrameDisplay::new(fb, mode_info)))
        } else {
            (0u64, 0usize, None)
        };
        self.fb_size = fb_size;
        self.fb_format = match fmt {
            PixelFormat::Rgb => crate::bootinfo::PIXEL_FORMAT_RGB,
            PixelFormat::Bgr => crate::bootinfo::PIXEL_FORMAT_BGR,
            PixelFormat::Bitmask | PixelFormat::BltOnly => 0,
        };
        self.fb_base = fb_base;
        log::info!("GOP framebuffer_base={:#x}", self.fb_base);
        log::info!(
            "GOP mode={}x{} stride={} framebuffer_bytes={} pixel_format={:?}",
            w,
            h,
            mode_info.stride(),
            fb_size,
            fmt
        );
        self.eg = eg;
    }

    /// 填充矩形（使用 embedded-graphics Rectangle 原语）
    pub fn fill_rect(&mut self, x: usize, y: usize, w: usize, h: usize, color: &[u8; 4]) {
        let c = Self::bgra_to_rgb888(color);
        let fw = self.fb_width as usize;
        let fh = self.fb_height as usize;
        if x >= fw || y >= fh {
            return;
        }
        let x_end = (x + w).min(fw);
        let y_end = (y + h).min(fh);
        let w = x_end - x;
        let h = y_end - y;
        if w == 0 || h == 0 {
            return;
        }
        self.with_eg(|eg| {
            Rectangle::new(
                Point::new(x as i32, y as i32),
                Size::new(w as u32, h as u32),
            )
            .into_styled(PrimitiveStyle::with_fill(c))
            .draw(eg)
            .ok();
        });
    }

    /// 用轴对齐矩形条近似绘制圆角矩形（无真圆角，视觉等效）
    pub fn fill_rounded_rect(
        &mut self,
        x: usize,
        y: usize,
        w: usize,
        h: usize,
        r: usize,
        color: &[u8; 4],
    ) {
        let half = (w.min(h)) / 2;
        let r = r.min(half);
        if w < 2 || h < 2 || r == 0 {
            return self.fill_rect(x, y, w, h, color);
        }
        self.draw_rounded_pixels(x, y, w, h, r, color, false);
    }

    /// 真 alpha 混合填充矩形。
    ///
    /// 先 flush 确保双缓冲与物理 framebuffer 同步，再从真实 framebuffer 读取当前像素，
    /// 按 `color[3]` 混合后写入双缓冲。
    pub fn blend_rect(&mut self, x: usize, y: usize, w: usize, h: usize, color: &[u8; 4]) {
        let alpha = color[3];
        if alpha == 0 {
            return;
        }
        let fw = self.fb_width as usize;
        let fh = self.fb_height as usize;
        if x >= fw || y >= fh {
            return;
        }
        let w = (x + w).min(fw) - x;
        let h = (y + h).min(fh) - y;
        let c = Self::bgra_to_rgb888(color);
        self.with_eg(|eg| {
            for row in 0..h {
                for col in 0..w {
                    eg.blend_pixel(x + col, y + row, c, alpha);
                }
            }
        });
        self.flush_region(x as i32, y as i32, w, h);
    }

    /*
        let alpha = color[3] as u32;
        if alpha == 0 { return; }
        if alpha >= 254 {
            return self.fill_rect(x, y, w, h, &[color[0], color[1], color[2], 0xFF]);
        }
        // 同步双缓冲到物理 framebuffer，确保后续读取的是最新像素
        let fw = self.fb_width as usize;
        let fh = self.fb_height as usize;
        if x >= fw || y >= fh { return; }
        let x_end = (x + w).min(fw);
        let y_end = (y + h).min(fh);
        let w = x_end - x;
        let h = y_end - y;
        if w == 0 || h == 0 { return; }

        // fb_base 由 GOP identity-map，可直接作为虚拟地址解引用
        self.with_eg(|eg| {
            for row in 0..h {
                for col in 0..w {
                    let off = ((y + row) * self.fb_stride as usize + (x + col)) * 4;
                    // 读真实 framebuffer（BGRA 字节序）
                    let bg_b = unsafe { *fb.add(off) };
                    let bg_g = unsafe { *fb.add(off + 1) };
                    let bg_r = unsafe { *fb.add(off + 2) };
                    let r = ((color[2] as u32 * alpha + bg_r as u32 * inv_alpha) / 255) as u8;
                    let g = ((color[1] as u32 * alpha + bg_g as u32 * inv_alpha) / 255) as u8;
                    let b = ((color[0] as u32 * alpha + bg_b as u32 * inv_alpha) / 255) as u8;
                    let c = Rgb888::new(r, g, b);
                    let _ = eg.draw_iter(core::iter::once(Pixel(Point::new((x + col) as i32, (y + row) as i32), c)));
                }
            }
        });
    }
    */

    /// 真 alpha 混合的圆角矩形（轴对齐矩形条近似）
    pub fn blend_rounded_rect(
        &mut self,
        x: usize,
        y: usize,
        w: usize,
        h: usize,
        r: usize,
        color: &[u8; 4],
    ) {
        let half = (w.min(h)) / 2;
        let r = r.min(half);
        if w < 2 || h < 2 || r == 0 {
            return self.blend_rect(x, y, w, h, color);
        }
        if color[3] >= 254 {
            return self.fill_rounded_rect(x, y, w, h, r, color);
        }
        self.draw_rounded_pixels(x, y, w, h, r, color, true);
    }

    fn draw_rounded_pixels(
        &mut self,
        x: usize,
        y: usize,
        w: usize,
        h: usize,
        r: usize,
        color: &[u8; 4],
        blend: bool,
    ) {
        let fw = self.fb_width as usize;
        let fh = self.fb_height as usize;
        if x >= fw || y >= fh {
            return;
        }
        let w = (x + w).min(fw) - x;
        let h = (y + h).min(fh) - y;
        let alpha = color[3];
        let c = Self::bgra_to_rgb888(color);
        self.with_eg(|eg| {
            let rr = r as i32 * r as i32;
            for row in 0..h {
                for col in 0..w {
                    let cx = if col < r {
                        r - 1
                    } else if col >= w.saturating_sub(r) {
                        w.saturating_sub(r)
                    } else {
                        col
                    };
                    let cy = if row < r {
                        r - 1
                    } else if row >= h.saturating_sub(r) {
                        h.saturating_sub(r)
                    } else {
                        row
                    };
                    let dx = col as i32 - cx as i32;
                    let dy = row as i32 - cy as i32;
                    if dx * dx + dy * dy <= rr {
                        if blend {
                            eg.blend_pixel(x + col, y + row, c, alpha);
                        } else {
                            let _ = eg.draw_iter(core::iter::once(Pixel(
                                Point::new((x + col) as i32, (y + row) as i32),
                                c,
                            )));
                        }
                    }
                }
            }
        });
        if blend {
            self.flush_region(x as i32, y as i32, w, h);
        }
    }

    /*
    fn draw_rounded_pixels_old(&mut self, x: usize, y: usize, w: usize, h: usize, r: usize, color: &[u8; 4], blend: bool) {
        let alpha = color[3] as u32;
        let stride = self.fb_stride.max(self.fb_width) as usize;
        let fw = self.fb_width as usize;
        let fh = self.fb_height as usize;
        if x >= fw || y >= fh { return; }
        let x_end = (x + w).min(fw);
        let y_end = (y + h).min(fh);
        let w = x_end - x;
        let h = y_end - y;
        if w == 0 || h == 0 { return; }
        // 混合模式下需先同步双缓冲
        if blend { self.flush(); }

        let fb = self.fb_base as *const u8;
        let inv_alpha = 255 - alpha;
        self.with_eg(|eg| {
            let rr = r as i32 * r as i32;
            for row in 0..h {
                for col in 0..w {
                    let cx = if col < r { r - 1 } else if col >= w.saturating_sub(r) { w.saturating_sub(r) } else { col };
                    let cy = if row < r { r - 1 } else if row >= h.saturating_sub(r) { h.saturating_sub(r) } else { row };
                    let dx = col as i32 - cx as i32;
                    let dy = row as i32 - cy as i32;
                    if dx * dx + dy * dy > rr { continue; }
                    let off = ((y + row) * stride + (x + col)) * 4;
                    let (r8, g8, b8) = if blend {
                        let bg_b = unsafe { *fb.add(off) } as u32;
                        let bg_g = unsafe { *fb.add(off + 1) } as u32;
                        let bg_r = unsafe { *fb.add(off + 2) } as u32;
                        (((color[2] as u32 * alpha + bg_r * inv_alpha) / 255) as u8,
                         ((color[1] as u32 * alpha + bg_g * inv_alpha) / 255) as u8,
                         ((color[0] as u32 * alpha + bg_b * inv_alpha) / 255) as u8)
                    } else { (color[2], color[1], color[0]) };
                    let _ = eg.draw_iter(core::iter::once(Pixel(Point::new((x + col) as i32, (y + row) as i32), Rgb888::new(r8, g8, b8))));
                }
            }
        });
    }
    */

    /// 使用 embedded-graphics 等宽字体绘制文字（推荐）
    pub fn draw_text_eg(
        &mut self,
        x: usize,
        y: usize,
        text: &[u8],
        color: &[u8; 4],
        font: &'static MonoFont<'static>,
    ) {
        let s = match core::str::from_utf8(text) {
            Ok(s) => s,
            Err(e) => {
                log::warn!(
                    "draw_text_eg: invalid UTF-8 at byte {}, using valid prefix only",
                    e.valid_up_to()
                );
                core::str::from_utf8(&text[..e.valid_up_to()]).unwrap_or("")
            }
        };
        let c = Self::bgra_to_rgb888(color);
        let style = MonoTextStyle::new(font, c);
        self.with_eg(|eg| {
            Text::new(s, Point::new(x as i32, y as i32), style)
                .draw(eg)
                .ok();
        });
    }

    /// 使用 10x20 字体绘制文字
    pub fn draw_text(&mut self, x: usize, y: usize, text: &[u8], color: &[u8; 4]) {
        self.draw_text_eg(x, y, text, color, &FONT_10X20);
    }

    /// 使用 6x12 小号字体绘制文字（提示信息）
    pub fn draw_text_small(&mut self, x: usize, y: usize, text: &[u8], color: &[u8; 4]) {
        self.draw_text_eg(x, y, text, color, &FONT_6X12);
    }

    /// 绘制 macOS 风格旋转加载环（12 个刻度，依次点亮）
    #[cfg(any())]
    pub fn draw_spinner(&mut self, frame: u32, cx: usize, cy: usize, color: &[u8; 4]) {
        let icon = match frame % 4 {
            0 => &SPINNER_0_ICON,
            1 => &SPINNER_1_ICON,
            2 => &SPINNER_2_ICON,
            _ => &SPINNER_3_ICON,
        };
        self.fill_rect(
            cx.saturating_sub(24),
            cy.saturating_sub(24),
            48,
            48,
            &[0xF7, 0xF8, 0xFA, 0xFF],
        );
        self.draw_icon_svg(cx.saturating_sub(24), cy.saturating_sub(24), icon, color);
    }

    #[cfg(any())]
    #[allow(dead_code)]
    pub fn draw_spinner_legacy(&mut self, frame: u32, cx: usize, cy: usize, color: &[u8; 4]) {
        const DIRS: [(f32, f32); 12] = [
            (1.0, 0.0),
            (0.866, 0.5),
            (0.5, 0.866),
            (0.0, 1.0),
            (-0.5, 0.866),
            (-0.866, 0.5),
            (-1.0, 0.0),
            (-0.866, -0.5),
            (-0.5, -0.866),
            (0.0, -1.0),
            (0.5, -0.866),
            (0.866, -0.5),
        ];
        // 清除之前的 spinner 区域
        self.fill_rect(
            cx.saturating_sub(18),
            cy.saturating_sub(18),
            36,
            36,
            &[0xF7, 0xF8, 0xFA, 0xFF],
        );
        let base = Self::bgra_to_rgb888(color);
        let fw = self.fb_width as i32;
        self.with_eg(|eg| {
            for d in 0..12 {
                let (dx, dy) = DIRS[d];
                let px_f = cx as f32 + dx * 10.0;
                let py_f = cy as f32 + dy * 10.0;
                let dist = ((d as i32 - (frame % 12) as i32).abs())
                    .min(12 - (d as i32 - (frame % 12) as i32).abs());
                let bright = if dist <= 2 { 255 - dist as u8 * 48 } else { 70 };
                let c = Rgb888::new(
                    base.r() * bright / 255,
                    base.g() * bright / 255,
                    base.b() * bright / 255,
                );
                for dy in 0..3 {
                    for dx in 0..3 {
                        let px = px_f as i32 + dx - 1;
                        let py = py_f as i32 + dy - 1;
                        if px >= 0 && py >= 0 && px < fw {
                            let _ = eg.draw_iter(core::iter::once(Pixel(Point::new(px, py), c)));
                        }
                    }
                }
            }
        });
    }

    /// 填充 macOS 风格渐变背景（顶部深色 → 底部浅色）
    pub fn draw_gradient_bg(&mut self) {
        self.draw_gradient_region(0, 0, self.fb_width as usize, self.fb_height as usize);
    }

    /// Repaint part of the startup-manager background without introducing a
    /// solid panel behind transient controls.
    pub fn draw_gradient_region(&mut self, x: usize, y: usize, w: usize, h: usize) {
        let screen_w = self.fb_width as usize;
        let screen_h = self.fb_height as usize;
        if x >= screen_w || y >= screen_h || w == 0 || h == 0 {
            return;
        }
        let width = w.min(screen_w - x);
        let bottom = y.saturating_add(h).min(screen_h);
        self.with_eg(|eg| {
            // Use the same globally aligned bands as the full background so
            // partial redraws are visually indistinguishable from it.
            const BAND: usize = 8;
            let first_band = y - y % BAND;
            for band_y in (first_band..bottom).step_by(BAND) {
                let t = band_y as f32 / screen_h as f32;
                let r = (236.0 + (244.0 - 236.0) * t) as u8;
                let g = (237.0 + (245.0 - 237.0) * t) as u8;
                let b = (239.0 + (247.0 - 239.0) * t) as u8;
                let c = Rgb888::new(r, g, b);
                let band_bottom = (band_y + BAND).min(screen_h);
                let draw_y = band_y.max(y);
                let draw_bottom = band_bottom.min(bottom);
                if draw_y >= draw_bottom {
                    continue;
                }
                Rectangle::new(
                    Point::new(x as i32, draw_y as i32),
                    Size::new(width as u32, (draw_bottom - draw_y) as u32),
                )
                .into_styled(PrimitiveStyle::with_fill(c))
                .draw(eg)
                .ok();
            }
        });
    }

    /// 绘制 Logo（使用 10x20 等宽字体）
    pub fn draw_logo(&mut self) {
        let text = b"FormaOS";
        let char_w = FONT_10X20.character_size.width as usize;
        let char_h = FONT_10X20.character_size.height as usize;
        let x = (self.fb_width as usize).saturating_sub(text.len() * char_w) / 2;
        let y = (self.fb_height as usize).saturating_sub(char_h) / 3;
        self.draw_text_eg(x, y, text, &[0x18, 0x18, 0x1C, 0xFF], &FONT_10X20);
        let sub = b"UEFI Bootloader";
        let sub_x = (self.fb_width as usize).saturating_sub(sub.len() * char_w) / 2;
        self.draw_text_eg(
            sub_x,
            y + char_h + 16,
            sub,
            &[0x86, 0x88, 0x92, 0xFF],
            &FONT_10X20,
        );
    }

    /// 绘制预渲染 SVG 图标（build.rs 从 assets/icons/*.svg 生成）
    /// 支持运行时着色：将白色 SVG 像素替换为 `color`
    pub fn draw_icon_svg(&mut self, x: usize, y: usize, icon: &IconData, color: &[u8; 4]) {
        let c = Self::bgra_to_rgb888(color);
        self.with_eg(|eg| {
            for row in 0..icon.h as usize {
                for col in 0..icon.w as usize {
                    let index = (row * icon.w as usize + col) * 4;
                    if index + 3 < icon.data.len() {
                        let alpha = (icon.data[index + 3] as u16 * color[3] as u16 / 255) as u8;
                        eg.blend_pixel(x + col, y + row, c, alpha);
                    }
                }
            }
        });
    }

    /// Draw an embedded icon at an integer scale without requiring a runtime SVG parser.
    pub fn draw_icon_svg_scaled(
        &mut self,
        x: usize,
        y: usize,
        icon: &IconData,
        color: &[u8; 4],
        scale: u32,
    ) {
        if scale <= 1 {
            return self.draw_icon_svg(x, y, icon, color);
        }
        let scale = scale as usize;
        let c = Self::bgra_to_rgb888(color);
        let fw = self.fb_width as usize;
        let fh = self.fb_height as usize;
        self.with_eg(|eg| {
            for row in 0..icon.h as usize {
                for col in 0..icon.w as usize {
                    let idx = (row * icon.w as usize + col) * 4;
                    if idx + 3 >= icon.data.len() || icon.data[idx + 3] <= 0x80 {
                        continue;
                    }
                    for dy in 0..scale {
                        for dx in 0..scale {
                            let px = x + col * scale + dx;
                            let py = y + row * scale + dy;
                            if px < fw && py < fh {
                                let _ = eg.draw_iter(core::iter::once(Pixel(
                                    Point::new(px as i32, py as i32),
                                    c,
                                )));
                            }
                        }
                    }
                }
            }
        });
    }

    /// Draw a single pixel (bounds-checked).
    pub fn draw_pixel(&mut self, x: i32, y: i32, color: Rgb888) {
        let fw = self.fb_width as i32;
        let fh = self.fb_height as i32;
        if x < 0 || y < 0 || x >= fw || y >= fh {
            return;
        }
        self.with_eg(|eg| {
            let _ = eg.draw_iter(core::iter::once(Pixel(Point::new(x, y), color)));
        });
    }

    /// Blend one glyph pixel over the already-flushed framebuffer.
    pub fn draw_pixel_alpha(&mut self, x: i32, y: i32, color: Rgb888, alpha: u8) {
        if alpha == 0 {
            return;
        }
        if alpha == 255 {
            return self.draw_pixel(x, y, color);
        }
        if x < 0 || y < 0 || x >= self.fb_width as i32 || y >= self.fb_height as i32 {
            return;
        }
        self.with_eg(|eg| eg.blend_pixel(x as usize, y as usize, color, alpha));
    }

    /// Draw UTF-8 text using build-time rasterized CJK+ASCII font.
    /// Missing glyphs (no bitmap) are silently skipped.
    pub fn draw_text_cn(
        &mut self,
        x: usize,
        y: usize,
        text: &str,
        color: &[u8; 4],
        font: &FontData,
    ) {
        if text.is_empty() {
            return;
        }
        let c = Self::bgra_to_rgb888(color);
        let mut cx = x as i32;
        for ch in text.chars() {
            if let Some(g) = font.glyph(ch) {
                for row in 0..g.height as usize {
                    for col in 0..g.width as usize {
                        let idx = row * g.width as usize + col;
                        if idx >= g.bitmap.len() {
                            break;
                        }
                        if g.bitmap[idx] != 0 {
                            let px = cx + col as i32 + g.x_offset as i32;
                            let py = y as i32 + row as i32;
                            self.draw_pixel_alpha(px, py, c, g.bitmap[idx]);
                        }
                    }
                }
                cx += g.advance as i32;
            } else {
                // Advance by one character width for missing glyphs
                cx += font.max_width as i32;
            }
        }
    }

    /// Draw UTF-8 text using a smaller scale (0.75x) for detail lines.
    pub fn draw_text_cn_small(
        &mut self,
        x: usize,
        y: usize,
        text: &str,
        color: &[u8; 4],
        font: &FontData,
    ) {
        if text.is_empty() {
            return;
        }
        let c = Self::bgra_to_rgb888(color);
        let mut cx = x as f32;
        let scale = 0.75_f32;
        for ch in text.chars() {
            if let Some(g) = font.glyph(ch) {
                for row in 0..g.height as usize {
                    for col in 0..g.width as usize {
                        let idx = row * g.width as usize + col;
                        if idx >= g.bitmap.len() {
                            break;
                        }
                        if g.bitmap[idx] != 0 {
                            let px = (cx + (col as f32 + g.x_offset as f32) * scale) as i32;
                            let py = (y as f32 + row as f32 * scale) as i32;
                            self.draw_pixel_alpha(px, py, c, g.bitmap[idx]);
                        }
                    }
                }
                cx += g.advance as f32 * scale;
            } else {
                cx += font.max_width as f32;
            }
        }
    }
}
