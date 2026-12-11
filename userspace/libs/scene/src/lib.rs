//! `scene` —— 显示列表与单点光栅器。
//!
//! 设计（gui-design.md 附三）：客户端不再持有整窗像素缓冲，也不再自己光栅化；
//! 它把 UI 的绘制原语编码成一段小字节流（display list），交给 compd 唯一的
//! 光栅器画。字形/图标的小图（`Sprite`）随列表一起送，compd 侧按 key 复用。
//!
//! 编码是自描述的小端流：1 字节 tag + 定长字段（f32/f32x4/u32），
//! `Sprite`/`Tris` 尾部跟变长数据。任何长度越界、tag 不认识都返回 `None`，
//! 由 compd 丢掉这一帧而不是崩掉合成器。

extern crate alloc;

use alloc::vec::Vec;

pub type Color = u32; // 0xAARRGGBB，straight alpha

/// 圆角：左上、右上、右下、左下（像素）。
pub type Radii = [f32; 4];

/// 一条绘制原语。
#[derive(Clone, Debug)]
pub enum Op {
    /// 进入一层裁剪（窗口局部坐标；调用方负责与上一层求交）。
    Clip { x: f32, y: f32, w: f32, h: f32 },
    /// 离开一层裁剪。
    Unclip,
    /// 实心或线性渐变的圆角矩形，可带四边不等宽边框。
    Quad {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radii: Radii,
        /// 背景：`Some(color)` 实心；`None` 时看渐变字段。
        bg: Option<Color>,
        /// 线性渐变（角度 + 最多 4 个 stop），`bg` 为 None 时生效。
        grad: Option<Grad>,
        /// 上、右、下、左。
        bw: Radii,
        bc: Color,
    },
    /// 投影（圆角矩形 + 盒式模糊）。
    Shadow {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radii: Radii,
        color: Color,
        blur: f32,
    },
    /// 图上/字形片段：`tex` 是 premultiplied RGBA8，`tint` 时按 `color` 乘色。
    Sprite {
        key: u32,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        color: Color,
        opacity: f32,
        tint: bool,
        tex_w: u16,
        tex_h: u16,
        tex: Vec<u8>,
    },
    /// 三角面并集（SVG 图标走这条）。
    Tris { color: Color, pts: Vec<[f32; 2]> },
}

#[derive(Clone, Copy, Debug)]
pub struct Grad {
    /// CSS 角度：0 = 向上。
    pub angle: f32,
    pub stops: [(f32, Color); 4],
    pub n: u8,
}

// ---------------------------------------------------------------- 编码

const TAG_CLIP: u8 = 1;
const TAG_UNCLIP: u8 = 2;
const TAG_QUAD: u8 = 3;
const TAG_SHADOW: u8 = 4;
const TAG_SPRITE: u8 = 5;
const TAG_TRIS: u8 = 6;
const TAG_QUAD_GRAD: u8 = 7;

fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_i32(out: &mut Vec<u8>, v: i32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_f32(out: &mut Vec<u8>, v: f32) {
    out.extend_from_slice(&v.to_bits().to_le_bytes());
}

fn put_f32s(out: &mut Vec<u8>, v: &[f32]) {
    for x in v {
        put_f32(out, *x);
    }
}

impl Op {
    /// 图元自身覆盖的矩形（无 = 不影响像素，如 Clip/Unclip）。
    pub fn bounds(&self) -> Option<[f32; 4]> {
        match self {
            Op::Quad { x, y, w, h, .. }
            | Op::Shadow { x, y, w, h, .. }
            | Op::Sprite { x, y, w, h, .. } => Some([*x, *y, *w, *h]),
            Op::Tris { pts, .. } => {
                if pts.is_empty() {
                    return None;
                }
                let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
                for p in pts {
                    x0 = x0.min(p[0]);
                    y0 = y0.min(p[1]);
                    x1 = x1.max(p[0]);
                    y1 = y1.max(p[1]);
                }
                Some([x0, y0, x1 - x0, y1 - y0])
            }
            _ => None,
        }
    }

    pub fn encode(&self, out: &mut Vec<u8>) {
        match self {
            Op::Clip { x, y, w, h } => {
                out.push(TAG_CLIP);
                put_f32s(out, &[*x, *y, *w, *h]);
            }
            Op::Unclip => out.push(TAG_UNCLIP),
            Op::Quad { x, y, w, h, radii, bg, grad, bw, bc } => {
                match (bg, grad) {
                    (Some(c), _) => {
                        out.push(TAG_QUAD);
                        put_f32s(out, &[*x, *y, *w, *h]);
                        put_f32s(out, radii);
                        put_u32(out, *c);
                        put_f32s(out, bw);
                        put_u32(out, *bc);
                    }
                    (None, Some(g)) => {
                        out.push(TAG_QUAD_GRAD);
                        put_f32s(out, &[*x, *y, *w, *h]);
                        put_f32s(out, radii);
                        put_f32(out, g.angle);
                        out.push(g.n);
                        for i in 0..4 {
                            put_f32(out, g.stops[i].0);
                            put_u32(out, g.stops[i].1);
                        }
                        put_f32s(out, bw);
                        put_u32(out, *bc);
                    }
                    // 无背景、无渐变：只画边框。
                    (None, None) => {
                        out.push(TAG_QUAD);
                        put_f32s(out, &[*x, *y, *w, *h]);
                        put_f32s(out, radii);
                        put_u32(out, 0x0000_0000);
                        put_f32s(out, bw);
                        put_u32(out, *bc);
                    }
                }
            }
            Op::Shadow { x, y, w, h, radii, color, blur } => {
                out.push(TAG_SHADOW);
                put_f32s(out, &[*x, *y, *w, *h]);
                put_f32s(out, radii);
                put_u32(out, *color);
                put_f32(out, *blur);
            }
            Op::Sprite { key, x, y, w, h, color, opacity, tint: tinted, tex_w, tex_h, tex } => {
                out.push(TAG_SPRITE);
                put_u32(out, *key);
                put_f32s(out, &[*x, *y, *w, *h]);
                put_u32(out, *color);
                put_f32(out, *opacity);
                put_u32(out, if *tinted { 1 } else { 0 });
                out.extend_from_slice(&tex_w.to_le_bytes());
                out.extend_from_slice(&tex_h.to_le_bytes());
                put_u32(out, tex.len() as u32);
                out.extend_from_slice(tex);
            }
            Op::Tris { color, pts } => {
                out.push(TAG_TRIS);
                put_u32(out, *color);
                put_u32(out, (pts.len() / 3) as u32);
                for p in pts {
                    put_f32s(out, &p[0..2]);
                }
            }
        }
    }
    pub fn encoded_len(&self) -> usize {
        let mut v = Vec::new();
        self.encode(&mut v);
        v.len()
    }
}

// ---------------------------------------------------------------- 解码

struct Rd<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> Rd<'a> {
    fn new(b: &'a [u8]) -> Self {
        Rd { b, i: 0 }
    }
    fn u8(&mut self) -> Option<u8> {
        let v = *self.b.get(self.i)?;
        self.i += 1;
        Some(v)
    }
    fn u16(&mut self) -> Option<u16> {
        if self.i + 2 > self.b.len() {
            return None;
        }
        let v = u16::from_le_bytes([self.b[self.i], self.b[self.i + 1]]);
        self.i += 2;
        Some(v)
    }
    fn u32(&mut self) -> Option<u32> {
        if self.i + 4 > self.b.len() {
            return None;
        }
        let v = u32::from_le_bytes([
            self.b[self.i],
            self.b[self.i + 1],
            self.b[self.i + 2],
            self.b[self.i + 3],
        ]);
        self.i += 4;
        Some(v)
    }
    fn f32(&mut self) -> Option<f32> {
        Some(f32::from_bits(self.u32()?))
    }
    fn f32s<const N: usize>(&mut self) -> Option<[f32; N]> {
        let mut v = [0.0f32; N];
        for x in v.iter_mut() {
            *x = self.f32()?;
        }
        Some(v)
    }
    fn bytes(&mut self, n: usize) -> Option<&'a [u8]> {
        if self.i + n > self.b.len() {
            return None;
        }
        let s = &self.b[self.i..self.i + n];
        self.i += n;
        Some(s)
    }
    fn done(&self) -> bool {
        self.i >= self.b.len()
    }
}

/// 一条条解出来；遇到坏数据立即返回 `None`（整帧丢弃，不半画）。
pub fn decode(buf: &[u8]) -> Option<Vec<Op>> {
    let mut rd = Rd::new(buf);
    let mut out = Vec::new();
    while !rd.done() {
        let tag = rd.u8()?;
        let op = match tag {
            TAG_CLIP => {
                let [x, y, w, h] = rd.f32s::<4>()?;
                Op::Clip { x, y, w, h }
            }
            TAG_UNCLIP => Op::Unclip,
            TAG_QUAD | TAG_QUAD_GRAD => {
                let [x, y, w, h] = rd.f32s::<4>()?;
                let radii = rd.f32s::<4>()?;
                let (bg, grad) = if tag == TAG_QUAD {
                    let c = rd.u32()?;
                    (if (c >> 24) == 0 { None } else { Some(c) }, None)
                } else {
                    let angle = rd.f32()?;
                    let n = rd.u8()?;
                    let mut stops = [(0.0f32, 0u32); 4];
                    for s in stops.iter_mut() {
                        s.0 = rd.f32()?;
                        s.1 = rd.u32()?;
                    }
                    (None, Some(Grad { angle, stops, n: n.min(4) }))
                };
                let bw = rd.f32s::<4>()?;
                let bc = rd.u32()?;
                Op::Quad { x, y, w, h, radii, bg, grad, bw, bc }
            }
            TAG_SHADOW => {
                let [x, y, w, h] = rd.f32s::<4>()?;
                let radii = rd.f32s::<4>()?;
                let color = rd.u32()?;
                let blur = rd.f32()?;
                Op::Shadow { x, y, w, h, radii, color, blur }
            }
            TAG_SPRITE => {
                let key = rd.u32()?;
                let [x, y, w, h] = rd.f32s::<4>()?;
                let color = rd.u32()?;
                let opacity = rd.f32()?;
                let tint = rd.u32()? != 0;
                let tex_w = rd.u16()?;
                let tex_h = rd.u16()?;
                let len = rd.u32()? as usize;
                let tex = rd.bytes(len)?.to_vec();
                Op::Sprite { key, x, y, w, h, color, opacity, tint, tex_w, tex_h, tex }
            }
            TAG_TRIS => {
                let color = rd.u32()?;
                let n = rd.u32()? as usize;
                if n > 4096 {
                    return None;
                }
                let mut pts = Vec::with_capacity(n * 3);
                for _ in 0..n * 3 {
                    pts.push(rd.f32s::<2>()?);
                }
                Op::Tris { color, pts }
            }
            _ => return None,
        };
        out.push(op);
    }
    Some(out)
}

// ---------------------------------------------------------------- 光栅

pub struct Raster {
    pub pixmap: tiny_skia::Pixmap,
    clip_mask: Option<tiny_skia::Mask>,
    clip_key: Option<SkRect>,
    /// 贴图缓存（key -> premult RGBA pixmap）。字形/图标跨帧复用。
    tex: Vec<(u32, tiny_skia::Pixmap)>,
    /// key -> tex 下标（线性扫描 4000 个字形的开销不可接受）。
    tex_map: std::collections::HashMap<u32, usize>,
    /// 上色贴图缓存：(key<<32|color, 已上色 pixmap)，跨帧复用。
    tint_cache: Vec<(u64, tiny_skia::Pixmap)>,
    /// 诊断：成功贴图数 / 贴图缺失（纹理没带够像素、尺寸为 0）数。
    pub sprite_drawn: u32,
    pub sprite_skip: u32,
    /// 诊断：最近一次新建贴图的最大 alpha（0 = 纹理全透明，贴上去也看不见）。
    pub tex_alpha_max: u32,
    /// 诊断：带裁剪 / 不带裁剪的贴图数，以及首个贴图目标中心的最终像素。
    pub sprite_clipped: u32,
    pub sprite_free: u32,
    /// 走 1:1 手写拷贝的贴图数。
    pub sprite_fast: u32,
    /// 因落在本帧 damage 外而跳过的图元数。
    pub ops_skipped: u32,
    pub dbg_px: u32,
    /// 诊断：首个被裁剪的贴图的 clip 矩形 (x,y,w,h) 与 dst。
    pub dbg_clip: [f32; 4],
    pub dbg_dst: [f32; 4],
    /// 诊断：Clip / Unclip 出现次数与帧末裁剪栈深度（不平衡 = 后面全被裁掉）。
    pub clips: u32,
    pub unclips: u32,
    pub depth_end: i32,
    /// 诊断：最近一张贴图里 alpha 最大的像素位置（贴图内坐标）。
    pub tex_hot: (u32, u32),
    /// 本帧只画这块（窗口坐标）；None = 整块。
    frame: Option<(f32, f32, f32, f32)>,
    /// 阴影小图缓存：(key, pixmap, 屏幕偏移)。静态装饰，跨帧复用。
    shadow_cache: Vec<(u64, tiny_skia::Pixmap, i32, i32)>,
    dbg_center: Option<(u32, u32)>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct SkRect {
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
}

impl SkRect {
    pub fn from_xywh(x: f32, y: f32, w: f32, h: f32) -> Option<Self> {
        if w <= 0.0 || h <= 0.0 || !x.is_finite() || !y.is_finite() {
            return None;
        }
        Some(SkRect { x0: x, y0: y, x1: x + w, y1: y + h })
    }
    fn from_ltrb(l: f32, t: f32, r: f32, b: f32) -> Option<Self> {
        if r <= l || b <= t {
            return None;
        }
        Some(SkRect { x0: l, y0: t, x1: r, y1: b })
    }
    fn left(&self) -> f32 {
        self.x0
    }
    fn top(&self) -> f32 {
        self.y0
    }
    fn right(&self) -> f32 {
        self.x1
    }
    fn bottom(&self) -> f32 {
        self.y1
    }
    fn width(&self) -> f32 {
        self.x1 - self.x0
    }
    fn height(&self) -> f32 {
        self.y1 - self.y0
    }
    fn as_tiny(&self) -> tiny_skia::Rect {
        tiny_skia::Rect::from_ltrb(self.x0, self.y0, self.x1, self.y1).unwrap()
    }
}

fn intersect(a: Option<SkRect>, b: Option<SkRect>) -> Option<SkRect> {
    match (a, b) {
        (Some(a), Some(b)) => SkRect::from_ltrb(
            a.left().max(b.left()),
            a.top().max(b.top()),
            a.right().min(b.right()),
            a.bottom().min(b.bottom()),
        ),
        (Some(a), None) => Some(a),
        (None, b) => b,
    }
}

fn to_color(c: Color) -> tiny_skia::Color {
    let a = ((c >> 24) & 0xff) as u8;
    let r = ((c >> 16) & 0xff) as u8;
    let g = ((c >> 8) & 0xff) as u8;
    let b = (c & 0xff) as u8;
    tiny_skia::Color::from_rgba8(r, g, b, a)
}

fn rounded_path(rect: SkRect, radii: Radii) -> Option<tiny_skia::Path> {
    use tiny_skia::PathBuilder;
    if rect.width() <= 0.0 || rect.height() <= 0.0 {
        return None;
    }
    if radii.iter().all(|r| *r <= 0.5) {
        return Some(PathBuilder::from_rect(rect.as_tiny()));
    }
    let max_r = (rect.width().min(rect.height()) / 2.0).max(0.0);
    let tl = radii[0].min(max_r);
    let tr = radii[1].min(max_r);
    let br = radii[2].min(max_r);
    let bl = radii[3].min(max_r);
    let mut b = PathBuilder::new();
    b.move_to(rect.left() + tl, rect.top());
    b.line_to(rect.right() - tr, rect.top());
    if tr > 0.0 {
        b.cubic_to(
            rect.right() - tr / 2.0,
            rect.top(),
            rect.right(),
            rect.top() + tr / 2.0,
            rect.right(),
            rect.top() + tr,
        );
    }
    b.line_to(rect.right(), rect.bottom() - br);
    if br > 0.0 {
        b.cubic_to(
            rect.right(),
            rect.bottom() - br / 2.0,
            rect.right() - br / 2.0,
            rect.bottom(),
            rect.right() - br,
            rect.bottom(),
        );
    }
    b.line_to(rect.left() + bl, rect.bottom());
    if bl > 0.0 {
        b.cubic_to(
            rect.left() + bl / 2.0,
            rect.bottom(),
            rect.left(),
            rect.bottom() - bl / 2.0,
            rect.left(),
            rect.bottom() - bl,
        );
    }
    b.line_to(rect.left(), rect.top() + tl);
    if tl > 0.0 {
        b.cubic_to(
            rect.left(),
            rect.top() + tl / 2.0,
            rect.left() + tl / 2.0,
            rect.top(),
            rect.left() + tl,
            rect.top(),
        );
    }
    b.close();
    b.finish()
}

fn shadow_key(bounds: SkRect, radii: Radii, color: tiny_skia::Color, blur: f32) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut mix = |v: u64| {
        h ^= v;
        h = h.wrapping_mul(0x100_0000_01b3);
    };
    mix(bounds.left().to_bits() as u64);
    mix(bounds.top().to_bits() as u64);
    mix(bounds.width().to_bits() as u64);
    mix(bounds.height().to_bits() as u64);
    for r in radii.iter() {
        mix(r.to_bits() as u64);
    }
    mix(blur.to_bits() as u64);
    mix(color.red() as u64);
    mix(color.green() as u64);
    mix(color.blue() as u64);
    mix(color.alpha() as u64);    h
}

fn box_blur(pixmap: &mut tiny_skia::Pixmap, radius: usize) {
    if radius == 0 {
        return;
    }
    let (w, h) = (pixmap.width() as usize, pixmap.height() as usize);
    let data = pixmap.data_mut();
    let mut tmp = alloc::vec![0u8; w * h * 4];
    for _ in 0..3 {
        for y in 0..h {
            for x in 0..w {
                let mut acc = [0u32; 4];
                let mut n = 0u32;
                let lo = x.saturating_sub(radius);
                let hi = (x + radius).min(w.saturating_sub(1));
                for dx in lo..=hi {
                    let p = (y * w + dx) * 4;
                    for c in 0..4 {
                        acc[c] += data[p + c] as u32;
                    }
                    n += 1;
                }
                let p = (y * w + x) * 4;
                for c in 0..4 {
                    tmp[p + c] = (acc[c] / n.max(1)) as u8;
                }
            }
        }
        for y in 0..h {
            for x in 0..w {
                let mut acc = [0u32; 4];
                let mut n = 0u32;
                let lo = y.saturating_sub(radius);
                let hi = (y + radius).min(h.saturating_sub(1));
                for dy in lo..=hi {
                    let p = (dy * w + x) * 4;
                    for c in 0..4 {
                        acc[c] += tmp[p + c] as u32;
                    }
                    n += 1;
                }
                let p = (y * w + x) * 4;
                for c in 0..4 {
                    data[p + c] = (acc[c] / n.max(1)) as u8;
                }
            }
        }
    }
}

fn tint(src: &tiny_skia::Pixmap, color: tiny_skia::Color) -> tiny_skia::Pixmap {
    let mut out = tiny_skia::Pixmap::new(src.width(), src.height()).unwrap();
    let r = (color.red() * 255.0).round() as u32;
    let g = (color.green() * 255.0).round() as u32;
    let b = (color.blue() * 255.0).round() as u32;
    let ca = (color.alpha() * 255.0).round() as u32;
    let s = src.data();
    let d = out.data_mut();
    for i in (0..s.len()).step_by(4) {
        // 字形图集是覆盖率掩码：rgb 是白底，覆盖率在 alpha。
        // 之前把 src.rgb 也乘进去，白掩码 rgb=255 时算成 r/255≈0，字全是黑的看不见。
        let a = s[i + 3] as u32 * ca / 255;
        d[i] = (r * a / 255) as u8;
        d[i + 1] = (g * a / 255) as u8;
        d[i + 2] = (b * a / 255) as u8;
        d[i + 3] = a as u8;
    }
    out
}

impl Raster {
    pub fn new(width: u32, height: u32) -> Option<Self> {
        Some(Raster {
            pixmap: tiny_skia::Pixmap::new(width, height)?,
            clip_mask: None,
            clip_key: None,
            tex: Vec::new(),
            tex_map: std::collections::HashMap::new(),
            tint_cache: Vec::new(),
            sprite_drawn: 0,
            sprite_skip: 0,
            tex_alpha_max: 0,
            sprite_clipped: 0,
            sprite_free: 0,
            sprite_fast: 0,
            ops_skipped: 0,
            dbg_px: 0,
            dbg_clip: [0.0; 4],
            dbg_dst: [0.0; 4],
            clips: 0,
            unclips: 0,
            depth_end: 0,
            tex_hot: (0, 0),
            frame: None,
            shadow_cache: Vec::new(),
            dbg_center: None,
        })
    }

    /// 复用同一帧缓冲：清成透明、重置本帧统计，但**保留贴图缓存**。
    /// 每帧新建 Raster 等于每帧重新分配 w*h*4 的 Pixmap、并把每个字形
    /// 重新拷一遍——这是"文字要等好几秒才出现"的主要开销之一。
    ///
    /// `dmg` 给了就只清/只画那块（内容帧常见是几十行高的一条），
    /// 整窗 800×520 的清除+盒式模糊+回写才是真正的帧时大头。
    pub fn begin_frame(&mut self, dmg: Option<(f32, f32, f32, f32)>) {
        self.frame = dmg;
        // 直接按行 memset（清零 = 全透明）。走 tiny_skia 的 fill_rect 会进
        // 抗锯齿逐像素覆盖路径，在 TCG 上一整窗要几百毫秒。
        {
            let w = self.pixmap.width() as usize;
            let h = self.pixmap.height() as usize;
            let (rx, ry, rw, rh) = match dmg {
                Some((x, y, dw, dh)) => {
                    let rx = (x.max(0.0) as usize).min(w);
                    let ry = (y.max(0.0) as usize).min(h);
                    (
                        rx,
                        ry,
                        (dw.max(0.0) as usize).min(w - rx),
                        (dh.max(0.0) as usize).min(h - ry),
                    )
                }
                None => (0, 0, w, h),
            };
            let d = self.pixmap.data_mut();
            for y in ry..ry + rh {
                let s = (y * w + rx) * 4;
                d[s..s + rw * 4].fill(0);
            }
        }
        self.clip_mask = None;
        self.clip_key = None;
        self.sprite_drawn = 0;
        self.sprite_skip = 0;
        self.sprite_clipped = 0;
        self.sprite_free = 0;
        self.sprite_fast = 0;
        self.ops_skipped = 0;
        self.clips = 0;
        self.unclips = 0;
        self.depth_end = 0;
        self.dbg_center = None;
    }

    pub fn size(&self) -> (u32, u32) {
        (self.pixmap.width(), self.pixmap.height())
    }

    pub fn data(&self) -> &[u8] {
        self.pixmap.data()
    }

    fn tex_of(&mut self, key: u32, w: u16, h: u16, bytes: &[u8]) -> Option<usize> {
        // bytes 为空 = "复用 compd 侧已有贴图"（列表里只画一次纹理，之后只带 key）。
        // 终端的滚动缓冲一屏几千个字形，逐个带像素会把列表撑到几百 KB。
        if let Some(i) = self.tex_map.get(&key) {
            return Some(*i);
        }
        if bytes.is_empty() {
            return None;
        }
        let pm = tiny_skia::Pixmap::new(w as u32, h as u32)?;
        let mut pm = pm;
        let n = (w as usize * h as usize * 4).min(bytes.len());
        pm.data_mut()[..n].copy_from_slice(&bytes[..n]);
        let mut amax = 0u32;
        for i in (3..n).step_by(4) {
            if (bytes[i] as u32) > amax {
                amax = bytes[i] as u32;
                self.tex_hot = (((i / 4) as u32 % w as u32), ((i / 4) as u32 / w as u32));
            }
        }
        self.tex_alpha_max = amax;
        if self.tex.len() >= 4096 {
            self.tex.remove(0);
            self.tex_map.clear();
            for (i, (k, _)) in self.tex.iter().enumerate() {
                self.tex_map.insert(*k, i);
            }
        }
        self.tex_map.insert(key, self.tex.len());
        self.tex.push((key, pm));
        Some(self.tex.len() - 1)
    }

    /// 画一整帧。裁剪栈由列表自己维护（Clip/Unclip 成对出现）。
    pub fn draw(&mut self, ops: &[Op]) {
        let mut base: Option<SkRect> =
            SkRect::from_xywh(0.0, 0.0, self.pixmap.width() as f32, self.pixmap.height() as f32);
        if let Some((x, y, w, h)) = self.frame {
            if let Some(r) = SkRect::from_ltrb(x, y, x + w, y + h) {
                base = intersect(base, Some(r));
            }
        }
        let mut clip: Option<SkRect> = base;
        let mut stack: Vec<Option<SkRect>> = Vec::new();
        let frame = self.frame;
        for op in ops {
            // 只重画 damage 时，落在 damage 外的图元直接跳过：小改动帧
            // （悬停高亮、输入回显）原本也要把整窗 170 个原语跑一遍。
            //
            // **裁剪指令一律不跳**：Clip/Unclip 必须成对进出栈。以前把它们
            // 也按包围盒跳过，栈就错位了——后文的图元会套上一层"别的元素
            // 留下的"裁剪矩形，画到不该出现的位置（用户看到的"窗口里多出
            // 一块终端内容/残影"）。
            if let Some((fx, fy, fw, fh)) = frame {
                if !matches!(op, Op::Clip { .. } | Op::Unclip) {
                    if let Some(b) = op.bounds() {
                        if b[0] >= fx + fw || b[1] >= fy + fh || b[0] + b[2] <= fx || b[1] + b[3] <= fy {
                            self.ops_skipped += 1;
                            continue;
                        }
                    }
                }
            }
            match op {
                Op::Clip { x, y, w, h } => {
                    self.clips += 1;
                    stack.push(clip);
                    // 亚像素层：外扩 1px，别把最后一个字形/圆角边缘吃掉。
                    let b = SkRect::from_xywh(*x - 1.0, *y - 1.0, *w + 2.0, *h + 2.0);
                    clip = intersect(clip, b);
                }
                Op::Unclip => {
                    self.unclips += 1;
                    clip = match stack.pop() {
                        Some(c) => c,
                        // 栈空说明列表不平衡：宁可放开裁剪，也不要把后文裁没。
                        None => base,
                    };
                }                Op::Quad { x, y, w, h, radii, bg, grad, bw, bc } => {
                    let Some(bounds) = SkRect::from_xywh(*x, *y, *w, *h) else { continue };
                    if clip.is_some_and(|c| c.width() <= 0.0 || c.height() <= 0.0) {
                        continue;
                    }
                    let has_border = bw.iter().any(|v| *v > 0.0) && (*bc >> 24) > 0;
                    if has_border {
                        if radii.iter().all(|r| *r <= 0.5) {
                            let c = to_color(*bc);
                            let top = SkRect::from_ltrb(bounds.left(), bounds.top(), bounds.right(), bounds.top() + bw[0]);
                            if bw[0] > 0.0 {
                                if let Some(r) = top {
                                    self.fill_rect(r, c, clip);
                                }
                            }
                            if bw[2] > 0.0 {
                                if let Some(r) = SkRect::from_ltrb(bounds.left(), bounds.bottom() - bw[2], bounds.right(), bounds.bottom()) {
                                    self.fill_rect(r, c, clip);
                                }
                            }
                            if bw[3] > 0.0 {
                                if let Some(r) = SkRect::from_ltrb(bounds.left(), bounds.top() + bw[0], bounds.left() + bw[3], bounds.bottom() - bw[2]) {
                                    self.fill_rect(r, c, clip);
                                }
                            }
                            if bw[1] > 0.0 {
                                if let Some(r) = SkRect::from_ltrb(bounds.right() - bw[1], bounds.top() + bw[0], bounds.right(), bounds.bottom() - bw[2]) {
                                    self.fill_rect(r, c, clip);
                                }
                            }
                            if let Some(inner) = SkRect::from_ltrb(
                                bounds.left() + bw[3],
                                bounds.top() + bw[0],
                                bounds.right() - bw[1],
                                bounds.bottom() - bw[2],
                            ) {
                                self.fill_bg(inner, [0.0; 4], *bg, *grad, clip);
                            }
                            continue;
                        }
                        // 圆角 + 纯边框（无背景）：描边成环，不能实心填充（会把子元素盖掉）。
                        if bg.is_none() && (*bc >> 24) > 0 {
                            let wdt = bw[0].max(bw[1]).max(bw[2]).max(bw[3]);
                            if wdt > 0.0 {
                                if let Some(path) = rounded_path(bounds, *radii) {
                                    self.stroke_path(&path, to_color(*bc), wdt, clip);
                                }
                            }
                            continue;
                        }
                        if let Some(path) = rounded_path(bounds, *radii) {
                            self.fill_path(&path, to_color(*bc), clip, None);
                        }
                        if let Some(inner) = SkRect::from_ltrb(
                            bounds.left() + bw[3],
                            bounds.top() + bw[0],
                            bounds.right() - bw[1],
                            bounds.bottom() - bw[2],
                        ) {
                            let inner_r = [
                                (radii[0] - bw[0]).max(0.0),
                                (radii[1] - bw[1]).max(0.0),
                                (radii[2] - bw[2]).max(0.0),
                                (radii[3] - bw[3]).max(0.0),
                            ];
                            self.fill_bg(inner, inner_r, *bg, *grad, clip);
                        }
                        continue;
                    }
                    self.fill_bg(bounds, *radii, *bg, *grad, clip);
                }
                Op::Shadow { x, y, w, h, radii, color, blur } => {
                    let Some(bounds) = SkRect::from_xywh(*x, *y, *w, *h) else { continue };
                    self.fill_shadow(bounds, *radii, to_color(*color), *blur);
                }
                Op::Sprite { key, x, y, w, h, color, opacity, tint: tinted, tex_w, tex_h, tex } => {
                    let Some(dst) = SkRect::from_xywh(*x, *y, *w, *h) else { self.sprite_skip += 1; continue };
                    let Some(idx) = self.tex_of(*key, *tex_w, *tex_h, tex) else {
                        self.sprite_skip += 1;
                        continue;
                    };
                    self.sprite_drawn += 1;
                    if clip.is_some() { self.sprite_clipped += 1 } else { self.sprite_free += 1 }
                    if self.sprite_clipped == 1 && self.sprite_free == 0 {
                        if let Some(c) = clip {
                            self.dbg_clip = [c.left(), c.top(), c.width(), c.height()];
                            self.dbg_dst = [*x, *y, *w, *h];
                        }
                    }
                    if self.dbg_center.is_none() {
                        // 取"贴图里 alpha 最大"那个点映射到目标位，最不容易被
                        // 背景色骗过：字形有墨的像素应该带着文字颜色。
                        let (hx, hy) = self.tex_hot;
                        let tw = self.tex[idx].1.width().max(1) as f32;
                        let th = self.tex[idx].1.height().max(1) as f32;
                        let sx = *x + hx as f32 * (*w / tw);
                        let sy = *y + hy as f32 * (*h / th);
                        self.dbg_center = Some((sx.max(0.0) as u32, sy.max(0.0) as u32));
                    }
                    // 上色贴图按 (key,color) 缓存：每帧 82 张字形贴图都新建
                    // Pixmap + 逐像素上色，是文本帧的主要分配与 CPU 开销。
                    let mut cache = std::mem::take(&mut self.tint_cache);
                    let mut texv = std::mem::take(&mut self.tex);
                    let pm: &tiny_skia::Pixmap = if *tinted {
                        let ck = ((*key as u64) << 32) | (*color as u64);
                        let pi = match cache.iter().position(|(k, _)| *k == ck) {
                            Some(i) => i,
                            None => {
                                if cache.len() >= 192 {
                                    cache.remove(0);
                                }
                                cache.push((ck, tint(&texv[idx].1, to_color(*color))));
                                cache.len() - 1
                            }
                        };
                        &cache[pi].1
                    } else {
                        &texv[idx].1
                    };
                    self.blit(pm, dst, *opacity, clip);
                    self.tex = texv;
                    self.tint_cache = cache;
                }
                Op::Tris { color, pts } => {
                    use tiny_skia::PathBuilder;
                    let mut b = PathBuilder::new();
                    for t in pts.chunks_exact(3) {
                        for (i, p) in t.iter().enumerate() {
                            if i == 0 {
                                b.move_to(p[0], p[1]);
                            } else {
                                b.line_to(p[0], p[1]);
                            }
                        }
                        b.close();
                    }
                    if let Some(path) = b.finish() {
                        self.fill_path(&path, to_color(*color), clip, None);
                    }
                }
            }
        }
        // 诊断：首个贴图目标中心的最终像素（0 = 纯黑/未画上）。
        self.depth_end = stack.len() as i32;
        if let Some((cx, cy)) = self.dbg_center {
            let (w, h) = (self.pixmap.width(), self.pixmap.height());
            if cx < w && cy < h {
                let d = self.pixmap.data();
                let i = ((cy * w + cx) * 4) as usize;
                self.dbg_px = ((d[i + 3] as u32) << 24)
                    | ((d[i] as u32) << 16)
                    | ((d[i + 1] as u32) << 8)
                    | d[i + 2] as u32;
            }
        }
    }

    fn fill_rect(&mut self, rect: SkRect, color: tiny_skia::Color, clip: Option<SkRect>) {
        if self.fill_solid_fast(rect, color, clip) {
            return;
        }
        let Some(path) = rounded_path(rect, [0.0; 4]) else { return };
        self.fill_path(&path, color, clip, None);
    }

    /// 轴对齐纯色矩形直写：面板/卡片/底色这类大块填充占原语数的一大半，
    /// 走 tiny-skia 的路径抗锯齿填充在 TCG 上每块要几十毫秒。
    fn fill_solid_fast(&mut self, rect: SkRect, color: tiny_skia::Color, clip: Option<SkRect>) -> bool {
        let a = (color.alpha() * 255.0).round() as u32;
        if a == 0 {
            return true;
        }
        let (mut x0, mut y0, mut x1, mut y1) = (
            rect.left().round() as i32,
            rect.top().round() as i32,
            rect.right().round() as i32,
            rect.bottom().round() as i32,
        );
        // 只接受"整数对齐或亚像素误差极小"的矩形，斜边/旋转交给路径。
        if (rect.left() - x0 as f32).abs() > 0.02
            || (rect.top() - y0 as f32).abs() > 0.02
            || (rect.right() - x1 as f32).abs() > 0.02
            || (rect.bottom() - y1 as f32).abs() > 0.02
        {
            return false;
        }
        let w = self.pixmap.width() as i32;
        let h = self.pixmap.height() as i32;
        if let Some(c) = clip {
            x0 = x0.max(c.left().round() as i32);
            y0 = y0.max(c.top().round() as i32);
            x1 = x1.min(c.right().round() as i32);
            y1 = y1.min(c.bottom().round() as i32);
        }
        x0 = x0.max(0);
        y0 = y0.max(0);
        x1 = x1.min(w);
        y1 = y1.min(h);
        if x1 <= x0 || y1 <= y0 {
            return true;
        }
        let r = (color.red() * 255.0).round() as u32;
        let g = (color.green() * 255.0).round() as u32;
        let b = (color.blue() * 255.0).round() as u32;
        let data = self.pixmap.data_mut();
        let opaque = a == 255;
        let sr = ((a * r / 255) as u8, (a * g / 255) as u8, (a * b / 255) as u8);
        for y in y0..y1 {
            let base = (y as usize * w as usize) * 4;
            for x in x0..x1 {
                let i = base + x as usize * 4;
                if opaque {
                    data[i] = sr.0;
                    data[i + 1] = sr.1;
                    data[i + 2] = sr.2;
                    data[i + 3] = 255;
                } else {
                    // source-over（画布是预乘 RGBA）
                    let ia = 255 - a;
                    data[i] = (sr.0 as u32 + data[i] as u32 * ia / 255) as u8;
                    data[i + 1] = (sr.1 as u32 + data[i + 1] as u32 * ia / 255) as u8;
                    data[i + 2] = (sr.2 as u32 + data[i + 2] as u32 * ia / 255) as u8;
                    data[i + 3] = (a + data[i + 3] as u32 * ia / 255) as u8;
                }
            }
        }
        self.clip_mask = None;
        self.clip_key = None;
        true
    }

    fn fill_bg(&mut self, rect: SkRect, radii: Radii, bg: Option<Color>, grad: Option<Grad>, clip: Option<SkRect>) {
        if grad.is_none() && radii.iter().all(|r| *r <= 0.01) {
            if let Some(c) = bg {
                self.fill_rect(rect, to_color(c), clip);
                return;
            }
        }
        let Some(path) = rounded_path(rect, radii) else { return };
        if let Some(g) = grad {
            let mut colors: Vec<tiny_skia::GradientStop> = Vec::new();
            for i in 0..g.n as usize {
                colors.push(tiny_skia::GradientStop::new(g.stops[i].0, to_color(g.stops[i].1)));
            }
            if colors.len() >= 2 {
                let angle = g.angle.to_radians();
                let dx = angle.sin();
                let dy = -angle.cos();
                let cx = rect.left() + rect.width() / 2.0;
                let cy = rect.top() + rect.height() / 2.0;
                let half = (rect.width().abs() * dx.abs() + rect.height().abs() * dy.abs()) / 2.0;
                let p0 = tiny_skia::Point::from_xy(cx - dx * half, cy - dy * half);
                let p1 = tiny_skia::Point::from_xy(cx + dx * half, cy + dy * half);
                if let Some(sh) = tiny_skia::LinearGradient::new(
                    p0,
                    p1,
                    colors,
                    tiny_skia::SpreadMode::Pad,
                    tiny_skia::Transform::identity(),
                ) {
                    self.fill_path(&path, tiny_skia::Color::TRANSPARENT, clip, Some(sh));
                    return;
                }
            }
        }
        if let Some(c) = bg {
            self.fill_path(&path, to_color(c), clip, None);
        }
    }

    fn fill_path(
        &mut self,
        path: &tiny_skia::Path,
        color: tiny_skia::Color,
        clip: Option<SkRect>,
        shader: Option<tiny_skia::Shader>,
    ) {
        let mut paint = tiny_skia::Paint::default();
        paint.anti_alias = true;
        match shader {
            Some(s) => paint.shader = s,
            None => paint.set_color(color),
        }
        // 绝大多数图元本来就在层裁剪框内（实测量过：dst 完整落在 clip 里）。
        // 这种情况下完全不需要整窗 Mask——Mask::new(w,h)+fill_path 是每帧
        // 几十次的 800×520 抗锯齿填充，TCG 上就是主要帧时。
        let need_mask = match clip {
            Some(c) => match path.bounds() {
                b if b.left() >= c.left() && b.top() >= c.top() && b.right() <= c.right() && b.bottom() <= c.bottom() => false,
                _ => true,
            },
            None => false,
        };
        if need_mask {
            let c = clip.unwrap();
            if !self.ensure_clip_mask(c) {
                return;
            }
        } else {
            self.clip_mask = None;
            self.clip_key = None;
        }
        let mask = if need_mask { self.clip_mask.as_ref() } else { None };
        self.pixmap.fill_path(path, &paint, tiny_skia::FillRule::Winding, tiny_skia::Transform::identity(), mask);
    }

    fn stroke_path(&mut self, path: &tiny_skia::Path, color: tiny_skia::Color, width: f32, clip: Option<SkRect>) {
        let mut paint = tiny_skia::Paint::default();
        paint.anti_alias = true;
        paint.set_color(color);
        if let Some(c) = clip {
            if !self.ensure_clip_mask(c) {
                return;
            }
        } else {
            self.clip_mask = None;
            self.clip_key = None;
        }
        let mask = if clip.is_some() { self.clip_mask.as_ref() } else { None };
        let stroke = tiny_skia::Stroke { width, ..Default::default() };
        self.pixmap.stroke_path(path, &paint, &stroke, tiny_skia::Transform::identity(), mask);
    }

    fn ensure_clip_mask(&mut self, c: SkRect) -> bool {
        if self.clip_key == Some(c) && self.clip_mask.is_some() {
            return true;
        }
        let (w, h) = (self.pixmap.width(), self.pixmap.height());
        let Some(mut mask) = tiny_skia::Mask::new(w, h) else { return false };
        let Some(path) = rounded_path(c, [0.0; 4]) else { return false };
        mask.fill_path(&path, tiny_skia::FillRule::Winding, true, tiny_skia::Transform::identity());
        self.clip_mask = Some(mask);
        self.clip_key = Some(c);
        true
    }

    fn fill_shadow(&mut self, bounds: SkRect, radii: Radii, color: tiny_skia::Color, blur: f32) {
        let Some(path) = rounded_path(bounds, radii) else { return };
        if blur <= 0.5 {
            self.fill_path(&path, color, None, None);
            return;
        }
        // 阴影是元素级别的静态装饰：**按 尺寸/圆角/模糊/颜色 缓存成小 Pixmap**，
        // 每帧只做一次贴图。原先每帧新建整窗 Pixmap + 全图盒式模糊，
        // 800×520 的窗口一帧要几百毫秒（TCG 下文字要等好几秒才出来）。
        let key = shadow_key(bounds, radii, color, blur);
        if let Some(i) = self.shadow_cache.iter().position(|(k, _, _, _)| *k == key) {
            let (_, pm, ox, oy) = &self.shadow_cache[i];
            let paint = tiny_skia::PixmapPaint {
                opacity: 1.0,
                blend_mode: tiny_skia::BlendMode::SourceOver,
                quality: tiny_skia::FilterQuality::Nearest,
            };
            let _ = self
                .pixmap
                .draw_pixmap(*ox, *oy, pm.as_ref(), &paint, tiny_skia::Transform::identity(), None);
            return;
        }
        let pad = (blur as u32).clamp(1, 64) + 2;
        let w = bounds.width().ceil().max(1.0) as u32 + pad * 2;
        let h = bounds.height().ceil().max(1.0) as u32 + pad * 2;
        let Some(mut tmp) = tiny_skia::Pixmap::new(w, h) else { return };
        {
            let local = SkRect {
                x0: pad as f32,
                y0: pad as f32,
                x1: pad as f32 + bounds.width(),
                y1: pad as f32 + bounds.height(),
            };
            let Some(p) = rounded_path(local, radii) else { return };
            let mut paint = tiny_skia::Paint::default();
            paint.anti_alias = true;
            paint.set_color(color);
            tmp.fill_path(&p, &paint, tiny_skia::FillRule::Winding, tiny_skia::Transform::identity(), None);
        }
        box_blur(&mut tmp, (blur * 0.5) as usize);
        let ox = bounds.left() as i32 - pad as i32;
        let oy = bounds.top() as i32 - pad as i32;
        let paint = tiny_skia::PixmapPaint {
            opacity: 1.0,
            blend_mode: tiny_skia::BlendMode::SourceOver,
            quality: tiny_skia::FilterQuality::Nearest,
        };
        let _ = self
            .pixmap
            .draw_pixmap(ox, oy, tmp.as_ref(), &paint, tiny_skia::Transform::identity(), None);
        if self.shadow_cache.len() >= 32 {
            self.shadow_cache.remove(0);
        }
        self.shadow_cache.push((key, tmp, ox, oy));
    }

    fn blit(&mut self, src: &tiny_skia::Pixmap, dst: SkRect, opacity: f32, clip: Option<SkRect>) {
        let Some(rect) = SkRect::from_xywh(dst.left(), dst.top(), dst.width(), dst.height()) else { return };
        // 目标框完整落在裁剪框内就不必建整窗 Mask（字形几乎全是这种）。
        let need_mask = match clip {
            Some(c) => {
                !(dst.left() >= c.left()
                    && dst.top() >= c.top()
                    && dst.left() + dst.width() <= c.right()
                    && dst.top() + dst.height() <= c.bottom())
            }
            None => false,
        };
        if need_mask {
            let c = clip.unwrap();
            if !self.ensure_clip_mask(c) {
                return;
            }
        } else {
            self.clip_mask = None;
            self.clip_key = None;
        }
        let mask = if need_mask { self.clip_mask.as_ref() } else { None };
        // 手写 1:1 整数对齐拷贝：字形/图标占原语一半以上，走 tiny-skia
        // 的 draw_pixmap 每像素还要过一遍 blend 状态机。
        if !need_mask && opacity >= 0.999 && (dst.width() - src.width() as f32).abs() < 0.01 && (dst.height() - src.height() as f32).abs() < 0.01 {
            let x0 = dst.left().round() as i32;
            let y0 = dst.top().round() as i32;
            if (dst.left() - x0 as f32).abs() < 0.02 && (dst.top() - y0 as f32).abs() < 0.02 {
                let (pw, ph) = (self.pixmap.width() as i32, self.pixmap.height() as i32);
                let (sw, sh) = (src.width() as i32, src.height() as i32);
                let (mut cx0, mut cy0, mut cx1, mut cy1) = (x0, y0, x0 + sw, y0 + sh);
                if let Some(c) = clip {
                    cx0 = cx0.max(c.left().round() as i32);
                    cy0 = cy0.max(c.top().round() as i32);
                    cx1 = cx1.min(c.right().round() as i32);
                    cy1 = cy1.min(c.bottom().round() as i32);
                }
                cx0 = cx0.max(0);
                cy0 = cy0.max(0);
                cx1 = cx1.min(pw);
                cy1 = cy1.min(ph);
                if cx1 <= cx0 || cy1 <= cy0 {
                    return;
                }
                let s = src.data();
                let d = self.pixmap.data_mut();
                for y in cy0..cy1 {
                    let sy = (y - y0) as usize;
                    for x in cx0..cx1 {
                        let sx = (x - x0) as usize;
                        let si = (sy * sw as usize + sx) * 4;
                        let di = (y as usize * pw as usize + x as usize) * 4;
                        let a = s[si + 3] as u32;
                        if a == 255 {
                            d[di] = s[si];
                            d[di + 1] = s[si + 1];
                            d[di + 2] = s[si + 2];
                            d[di + 3] = 255;
                        } else if a != 0 {
                            let ia = 255 - a;
                            d[di] = (s[si] as u32 + d[di] as u32 * ia / 255) as u8;
                            d[di + 1] = (s[si + 1] as u32 + d[di + 1] as u32 * ia / 255) as u8;
                            d[di + 2] = (s[si + 2] as u32 + d[di + 2] as u32 * ia / 255) as u8;
                            d[di + 3] = (a + d[di + 3] as u32 * ia / 255) as u8;
                        }
                    }
                }
                self.sprite_fast += 1;
                return;
            }
        }
        // 字形/图标绝大多数是 1:1（dst 尺寸 == 纹理尺寸）：直接 draw_pixmap，
        // 不再走 Pattern（Pattern 每像素一次仿射 + 采样，是文本帧的大头）。
        let (dw, dh) = (dst.width(), dst.height());
        let (sw, sh) = (src.width() as f32, src.height() as f32);
        if (dw - sw).abs() < 0.51 && (dh - sh).abs() < 0.51 {
            let paint = tiny_skia::PixmapPaint {
                opacity,
                blend_mode: tiny_skia::BlendMode::SourceOver,
                quality: tiny_skia::FilterQuality::Nearest,
            };
            let _ = rect;
            let _ = self.pixmap.draw_pixmap(
                dst.left() as i32,
                dst.top() as i32,
                src.as_ref(),
                &paint,
                tiny_skia::Transform::identity(),
                mask,
            );
            return;
        }
        let t = tiny_skia::Transform::from_translate(dst.left(), dst.top())
            .pre_scale(dst.width() / src.width() as f32, dst.height() / src.height() as f32);
        let mut paint = tiny_skia::Paint::default();
        paint.anti_alias = true;
        paint.shader = tiny_skia::Pattern::new(
            src.as_ref(),
            tiny_skia::SpreadMode::Pad,
            tiny_skia::FilterQuality::Nearest,
            opacity,
            t,
        );
        self.pixmap.fill_rect(rect.as_tiny(), &paint, tiny_skia::Transform::identity(), mask);
    }
}
