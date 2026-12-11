//! 统一 framebuffer 渲染模块（用户 2026-12-04 拍板的架构）。
//!
//! 边界：
//!   · 这里只有**像素与字形合成**：alpha 混合、字形位图落笔、单行文本推进，
//!     以及一个可被任意进程挂接的渲染目标（wire surface / 全屏 / 窗口）。
//!   · console 专属语义（UCR 网格、SGR、滚动、选区、光标、行带脏管理）继续
//!     留在 `fbconsole`；它只调用本模块完成落笔，不再自己写合成循环。
//!
//! 字形光栅化（font.rs）、像素合成（本模块）各只有一份实现，
//! console 与 Workbench 共享同一条文本渲染栈。

use crate::font::{self, GlyphBitmap};

/// fg 合成到 bg，权重 a = 0..255（0=全 bg，255=全 fg）。
#[inline]
pub fn alpha_blend(fg: u32, bg: u32, a: u32) -> u32 {
    let mut out = 0u32;
    for shift in [0u32, 8, 16] {
        let f = (fg >> shift) & 0xff;
        let b = (bg >> shift) & 0xff;
        out |= (((f * a) + (b * (255 - a))) / 255) << shift;
    }
    out
}

/// 字形落笔风格。console 会带 bold/italic/dim/squeeze；Workbench 用默认。
#[derive(Clone, Copy)]
pub struct GlyphStyle {
    pub fg: u32,
    pub bg: u32,
    pub bold: bool,
    pub italic: bool,
    pub dim: bool,
    /// 宽松字符（box/block，advance=1em）压进格宽，保持连线连续。
    pub squeeze: bool,
}

impl Default for GlyphStyle {
    fn default() -> Self {
        GlyphStyle { fg: 0x00ff_ffff, bg: 0, bold: false, italic: false, dim: false, squeeze: false }
    }
}

/// 一块可落笔的画布视图：`buf` 是整块像素，`row_base` 是第一行在 buf 内的偏移。
pub struct Canvas<'a> {
    pub buf: &'a mut [u32],
    pub stride: usize,
    pub clip_w: usize,
    pub clip_h: usize,
    pub row_base: usize,
}

impl<'a> Canvas<'a> {
    #[inline]
    pub fn fill_rect(&mut self, x0: usize, y0: usize, w: usize, h: usize, color: u32) {
        for y in y0..(y0 + h).min(self.clip_h) {
            let line = self.row_base + y * self.stride;
            let end = (x0 + w).min(self.clip_w);
            for x in x0..end {
                if line + x < self.buf.len() {
                    self.buf[line + x] = color;
                }
            }
        }
    }

    /// 画一个字形。坐标语义与 fbconsole 原实现一致：
    ///   · `baseline` 是格内基线像素行；
    ///   · 位图列落在 `cell_x0..cell_x0+cell_w` 内；
    ///   · `pen_x` 是含 xbearing 的落笔原点。
    pub fn glyph(
        &mut self,
        g: &GlyphBitmap,
        pen_x: isize,
        baseline: isize,
        cell_x0: usize,
        cell_w: usize,
        st: &GlyphStyle,
    ) {
        let gw_src = g.w as usize;
        if gw_src == 0 || g.h == 0 {
            return;
        }
        let adv = if g.advance > 0 { g.advance as usize } else { gw_src };
        let sw = (gw_src + st.bold as usize).min(cell_w.max(gw_src));
        let y_off = baseline - g.top as isize;
        let cell_l = cell_x0 as isize;
        // cell_w == 0 表示"不按格裁剪，只按画布宽裁"（比例排版与整行滚动画法）。
        let cell_r = if cell_w == 0 {
            self.clip_w as isize
        } else {
            (cell_x0 + cell_w) as isize
        };

        if st.squeeze && adv > cell_w && cell_w > 0 {
            for gy in 0..g.h as usize {
                let cy = y_off + gy as isize;
                if cy < 0 || cy >= self.clip_h as isize {
                    continue;
                }
                let src_row = gy * gw_src;
                let line = self.row_base + cy as usize * self.stride;
                for dx in 0..cell_w {
                    let sx = dx.saturating_mul(gw_src) / cell_w;
                    let mut a = if sx < gw_src { g.alpha[src_row + sx] as u32 } else { 0 };
                    if a == 0 {
                        continue;
                    }
                    if st.dim {
                        a /= 2;
                    }
                    let px = cell_x0 + dx;
                    if px < self.clip_w && line + px < self.buf.len() {
                        self.buf[line + px] = alpha_blend(st.fg, st.bg, a);
                    }
                }
            }
            return;
        }

        for gy in 0..g.h as usize {
            let cy = y_off + gy as isize;
            if cy < 0 || cy >= self.clip_h as isize {
                continue;
            }
            let shear = if st.italic { ((baseline - cy) * 2) / 10 } else { 0 };
            let src = gy * gw_src;
            let line = self.row_base + cy as usize * self.stride;
            for x in 0..sw {
                let mut a = if x < gw_src { g.alpha[src + x] as u32 } else { 0 };
                if st.bold && x > 0 && x - 1 < gw_src {
                    a = a.max((g.alpha[src + x - 1] as u32) * 3 / 4);
                }
                if a == 0 {
                    continue;
                }
                if st.dim {
                    a /= 2;
                }
                let px = pen_x + x as isize + shear;
                if px < cell_l || px >= cell_r || px < 0 {
                    continue;
                }
                let px = px as usize;
                if px < self.clip_w && line + px < self.buf.len() {
                    self.buf[line + px] = alpha_blend(st.fg, st.bg, a);
                }
            }
        }
    }

    /// 单行 UTF-8（比例排版：按 advance 推进，不做格居中）。返回结束 pen x。
    pub fn text(&mut self, x: isize, baseline: isize, s: &str, st: &GlyphStyle) -> isize {
        let mut pen = x;
        let clipw = self.clip_w;
        for ch in s.chars() {
            let cp = ch as u32;
            if let Some(g) = font::glyph(cp) {
                if g.w > 0 {
                    let mut gs = *st;
                    gs.squeeze = false;
                    // 绝对坐标排版：横向裁剪交给画布宽度，不能按单字形宽度裁。
                    self.glyph(&g, pen + g.xbearing as isize, baseline, 0, clipw, &gs);
                }
                let adv = if g.advance > 0 {
                    g.advance as isize
                } else {
                    font::cell_advance_px()
                };
                pen += adv.max(1);
            } else {
                pen += font::cell_advance_px();
            }
        }
        pen
    }

    /// 单行 UTF-8，**等距格排版**：每个字符固定占 `cell_w` 像素（等宽终端、
    /// 编辑器、任何按格定位的界面都用这一套）。
    ///
    /// 与 `text` 的差别是语义，不是风格：`text` 按字体自身 advance 推进
    /// （比例排版），格界面必须由"格"决定步进——否则 Maple Mono 的
    /// advance/紧致 bbox 与格宽不一致时，字会互相压上（实测"文字全堆在
    /// 一起"），空格也会缩成 0 宽看不见。字形在格内按 advance 居中
    /// （`advance < cell_w` 时居左/居中），超出格宽的部分由 clip 截掉。
    pub fn cell_text(
        &mut self,
        x: isize,
        baseline: isize,
        s: &str,
        st: &GlyphStyle,
        cell_w: usize,
    ) -> isize {
        if cell_w == 0 {
            return x;
        }
        let mut pen = x;
        for ch in s.chars() {
            let cp = ch as u32;
            if let Some(g) = font::glyph(cp) {
                if g.w > 0 {
                    let adv = if g.advance > 0 { g.advance as usize } else { g.w as usize };
                    // 宽字符（CJK/全角）占两格：advance 超过 1.5 格即判为宽。
                    // 判据来自字体自身 advance，不维护第二张宽度表。
                    let cells = if adv * 2 >= cell_w * 3 { 2usize } else { 1 };
                    let span = cells * cell_w;
                    let off = if adv < span { ((span - adv) / 2) as isize } else { 0 };
                    let mut gs = *st;
                    gs.squeeze = false;
                    // pen 为负（整行被滚到左边）时不按格裁，交给画布宽度裁。
                    let (cx0, cwn) = if pen >= 0 { (pen as usize, span) } else { (0, 0) };
                    self.glyph(&g, pen + off + g.xbearing as isize, baseline, cx0, cwn, &gs);
                }
            }
            pen += cell_w as isize;
        }
        pen
    }
}

/// 文本像素宽度（布局/换行/光标用）。
pub fn text_width(s: &str) -> isize {
    let mut w = 0isize;
    for ch in s.chars() {
        let cp = ch as u32;
        match font::glyph(cp) {
            Some(g) => {
                let adv = if g.advance > 0 { g.advance as isize } else { g.w as isize };
                w += adv.max(1);
            }
            None => w += font::cell_advance_px(),
        }
    }
    w
}

// ===== 进程级渲染目标（Workbench 的 wire surface / 其它无 console 的消费者）=====

struct Target {
    px: *mut u32,
    w: usize,
    h: usize,
    stride: usize,
}

static mut TARGET: Option<Target> = None;

/// 挂接一块像素缓冲（调用方保证生命周期覆盖使用期）。返回 0 成功。
#[no_mangle]
pub unsafe extern "C" fn fb_target_attach(px: *mut u32, w: u32, h: u32, stride: u32) -> i32 {
    if px.is_null() || w == 0 || h == 0 || stride < w {
        return -1;
    }
    TARGET = Some(Target { px, w: w as usize, h: h as usize, stride: stride as usize });
    0
}

#[no_mangle]
pub unsafe extern "C" fn fb_target_clear(color: u32) {
    if let Some(t) = TARGET.as_ref() {
        let len = t.stride * t.h;
        for i in 0..len {
            *t.px.add(i) = color;
        }
    }
}

/// 在已挂接目标上画一行 UTF-8（基线坐标）。返回画完的 pen x（相对 x）。
#[no_mangle]
pub unsafe extern "C" fn fb_text_draw(
    x: i32,
    baseline: i32,
    s: *const u8,
    len: usize,
    fg: u32,
    bg: u32,
) -> i32 {
    let Some(t) = TARGET.as_mut() else { return -1 };
    let Ok(text) = core::str::from_utf8(core::slice::from_raw_parts(s, len)) else { return -1 };
    let buf = core::slice::from_raw_parts_mut(t.px, t.stride * t.h);
    let mut cv = Canvas { buf, stride: t.stride, clip_w: t.w, clip_h: t.h, row_base: 0 };
    let st = GlyphStyle { fg, bg, ..Default::default() };
    cv.text(x as isize, baseline as isize, text, &st) as i32 - x
}

#[no_mangle]
pub unsafe extern "C" fn fb_text_measure(s: *const u8, len: usize) -> i32 {
    let Ok(text) = core::str::from_utf8(core::slice::from_raw_parts(s, len)) else { return -1 };
    text_width(text) as i32
}

/// 等距格绘制：每个字符固定推进 `cell_w` 像素（等宽终端/编辑器/任何格界面）。
///
/// 与 `fb_text_draw`（比例排版）互补，不是"给某个程序开的洞"：格排版是
/// 渲染栈的第二种基本排版语义，console 的 UCR 网格、terminal 的 VT 网格、
/// 将来的 editor 的行列光标都建立在它上面。
#[no_mangle]
pub unsafe extern "C" fn fb_text_draw_cell(
    x: i32,
    baseline: i32,
    s: *const u8,
    len: usize,
    fg: u32,
    bg: u32,
    cell_w: i32,
) -> i32 {
    let Some(t) = TARGET.as_mut() else { return -1 };
    if cell_w <= 0 {
        return -1;
    }
    let Ok(text) = core::str::from_utf8(core::slice::from_raw_parts(s, len)) else { return -1 };
    let buf = core::slice::from_raw_parts_mut(t.px, t.stride * t.h);
    let mut cv = Canvas { buf, stride: t.stride, clip_w: t.w, clip_h: t.h, row_base: 0 };
    let st = GlyphStyle { fg, bg, ..Default::default() };
    cv.cell_text(x as isize, baseline as isize, text, &st, cell_w as usize) as i32 - x
}

#[no_mangle]
pub extern "C" fn fb_font_px() -> i32 {
    font::px() as i32
}

#[no_mangle]
pub extern "C" fn fb_set_font_px(px: f32) {
    font::set_px(px);
}
/// 在已挂接目标上填充矩形（越界自动裁剪）。
#[no_mangle]
pub unsafe extern "C" fn fb_fill_rect(x: i32, y: i32, w: i32, h: i32, color: u32) {
    let Some(t) = TARGET.as_mut() else { return };
    if w <= 0 || h <= 0 || x < 0 || y < 0 {
        return;
    }
    let buf = core::slice::from_raw_parts_mut(t.px, t.stride * t.h);
    let mut cv = Canvas { buf, stride: t.stride, clip_w: t.w, clip_h: t.h, row_base: 0 };
    cv.fill_rect(x as usize, y as usize, w as usize, h as usize, color);
}