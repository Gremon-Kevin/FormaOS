// libvk::raster —— V3 软件光栅化：顶点变换、barycentric 插值、深度测试。
//
// 这不是"画个矩形冒充 3D"，而是完整走一遍 Vulkan 的几何阶段：
//   vertex buffer → MVP(clip) → 视口映射 → 三角形光栅化 → 逐像素深度测试 → 颜色插值。
// 后续接硬件 ICD 时，这一层被 GPU 取代，上层 API 形状不变。

use alloc::vec::Vec;

use crate::math::Mat4;
use crate::spirv::{Interp, ShaderModule, Stage};
use crate::{Image, VkError};

pub type Result<T> = core::result::Result<T, VkError>;

#[derive(Clone, Copy)]
pub struct Vertex {
    pub pos: [f32; 3],
    pub color: [f32; 4],
}

/// 图元拓扑。V3 只有三角形（Vulkan 的 TRIANGLE_LIST）。
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Topology {
    TriangleList,
}

pub struct Pipeline {
    pub topology: Topology,
    pub depth_test: bool,
    pub depth_write: bool,
    pub cull_back: bool,
}

impl Default for Pipeline {
    fn default() -> Self {
        Pipeline {
            topology: Topology::TriangleList,
            depth_test: true,
            depth_write: true,
            cull_back: true,
        }
    }
}

pub struct VertexBuffer {
    pub vertices: Vec<Vertex>,
}

impl VertexBuffer {
    pub fn from_vertices(v: &[Vertex]) -> Self {
        VertexBuffer {
            vertices: v.to_vec(),
        }
    }
}

/// 2D 合成用的顶点：屏幕像素坐标 + 纹理坐标（0..1）。
/// Vulkan 里就是带 sampler2D 的管线，这里保留同样的数据形状。
#[derive(Clone, Copy)]
pub struct TexVertex {
    pub x: f32,
    pub y: f32,
    pub u: f32,
    pub v: f32,
}

pub struct TexBuffer {
    pub vertices: Vec<TexVertex>,
}

impl TexBuffer {
    /// 一个轴对齐的贴图四边形（6 个顶点，TRIANGLE_LIST）。
    /// `(x, y, w, h)` 是屏幕像素矩形，`(u0, v0, u1, v1)` 是纹理坐标范围。
    pub fn quad(x: f32, y: f32, w: f32, h: f32, u0: f32, v0: f32, u1: f32, v1: f32) -> Self {
        let (x1, y1) = (x + w, y + h);
        let v = [
            TexVertex { x, y, u: u0, v: v0 },
            TexVertex { x: x1, y, u: u1, v: v0 },
            TexVertex { x: x1, y: y1, u: u1, v: v1 },
            TexVertex { x, y, u: u0, v: v0 },
            TexVertex { x: x1, y: y1, u: u1, v: v1 },
            TexVertex { x, y: y1, u: u0, v: v1 },
        ];
        TexBuffer { vertices: v.to_vec() }
    }
}

/// 2D 合成管线：源纹理覆盖式写入（或按 alpha 混合）。
///
/// `alpha_cut` 打开后，源像素 alpha < 0x80 的地方整块丢弃，等于用客户端
/// 自己画的 alpha 通道当形状（圆角/异形窗口的裁剪），服务器不去猜装饰。
pub struct TexPipeline {
    pub blend: bool,
    pub alpha_cut: bool,
    /// 源纹理是"纯黑 + alpha"的遮罩（窗口落影就是这种）。命中时混合退化成
    /// 逐通道压暗 `dst*(1-a)`，可以走打包整数路径，也不必再逐行扫描判断。
    pub black_src: bool,
}

impl crate::Device {
    /// vkCmdDraw（带 sampler2D）：把 `tex` 按 `vb` 的四边形画到 `image`。
    /// 顶点坐标直接是目标图像像素，内部只做视口映射，不做投影。
    pub fn cmd_draw_textured(
        &self,
        image: &mut Image,
        tex: &Image,
        pipeline: &TexPipeline,
        vb: &TexBuffer,
    ) -> Result<()> {
        self.cmd_draw_textured_clip(image, tex, pipeline, vb, None)
    }

    /// 带 scissor 的纹理四边形。
    ///
    /// 软件光栅器从来只遍历三角形的包围盒；如果调用方知道自己只需要
    /// `(x,y,w,h)` 这块（合成器的 damage 矩形就是这样），把 scissor 传进来
    /// 就只遍历矩形内的像素。少了这一层，一个 20px 高的内容行也会把整个
    /// 980×620 的四边形按像素重算一遍 —— 合成器每帧几十毫秒的根源。
    ///
    /// `clip = (x0, y0, x1, y1)`，右下开区间；`None` 表示画满。
    pub fn cmd_draw_textured_clip(
        &self,
        image: &mut Image,
        tex: &Image,
        pipeline: &TexPipeline,
        vb: &TexBuffer,
        clip: Option<(i32, i32, i32, i32)>,
    ) -> Result<()> {
        if vb.vertices.len() < 3 || vb.vertices.len() % 3 != 0 {
            return Err(VkError::FormatNotSupported);
        }
        let iw = image.width as i32;
        let ih = image.height as i32;
        let (cx0, cy0, cx1, cy1) = match clip {
            Some(c) => (c.0.max(0), c.1.max(0), c.2.min(iw), c.3.min(ih)),
            None => (0, 0, iw, ih),
        };
        if cx1 <= cx0 || cy1 <= cy0 {
            return Ok(());
        }
        // ---- 轴对齐矩形快速路径 ----
        // 合成本身画的永远是轴对齐的矩形（窗口内容/标题栏/阴影/指针底）。
        // 这些四边形用不着逐像素做重心插值：u 只随 x 线性变、v 只随 y 线性
        // 变，于是逐行取一次 v、行内按 du/dx 步进即可。TCG 下重心插值那一套
        // （每像素 3 个叉积 + 边界判定）是 GUI 打字延迟的主项。
        if vb.vertices.len() == 6 {
            let vs = &vb.vertices;
            let mut xmin = f32::INFINITY;
            let mut xmax = f32::NEG_INFINITY;
            let mut ymin = f32::INFINITY;
            let mut ymax = f32::NEG_INFINITY;
            for v in vs.iter() {
                xmin = xmin.min(v.x);
                xmax = xmax.max(v.x);
                ymin = ymin.min(v.y);
                ymax = ymax.max(v.y);
            }
            let mut ok = xmax - xmin >= 1.0 && ymax - ymin >= 1.0;
            let (mut ul, mut ur, mut vt, mut vb_) = (f32::NAN, f32::NAN, f32::NAN, f32::NAN);
            if ok {
                for v in vs.iter() {
                    let on_l = (v.x - xmin).abs() < 1e-3;
                    let on_r = (v.x - xmax).abs() < 1e-3;
                    let on_t = (v.y - ymin).abs() < 1e-3;
                    let on_b = (v.y - ymax).abs() < 1e-3;
                    if !(on_l || on_r) || !(on_t || on_b) {
                        ok = false;
                        break;
                    }
                    if on_l {
                        if ul.is_nan() { ul = v.u } else if (ul - v.u).abs() > 1e-3 { ok = false; break; }
                    }
                    if on_r {
                        if ur.is_nan() { ur = v.u } else if (ur - v.u).abs() > 1e-3 { ok = false; break; }
                    }
                    if on_t {
                        if vt.is_nan() { vt = v.v } else if (vt - v.v).abs() > 1e-3 { ok = false; break; }
                    }
                    if on_b {
                        if vb_.is_nan() { vb_ = v.v } else if (vb_ - v.v).abs() > 1e-3 { ok = false; break; }
                    }
                }
            }
            if ok {
                let du_dx = (ur - ul) / (xmax - xmin);
                let dv_dy = (vb_ - vt) / (ymax - ymin);
                let tw = tex.width as f32;
                let th = tex.height as f32;
                let iw_t = tex.width as i32;
                let ih_t = tex.height as i32;
                let rows0 = (ymin.floor() as i32).max(cy0);
                let rows1 = (ymax.ceil() as i32).min(cy1);
                let cols0 = (xmin.floor() as i32).max(cx0);
                let cols1 = (xmax.ceil() as i32).min(cx1);
                if rows1 > rows0 && cols1 > cols0 {
                    // ---- 纯色填充快速路径 ----
                    // 合成器画的绝大多数四边形都是 1×1 纹理（窗口底、标题栏、
                    // 阴影、分隔线）：这种情形根本不用逐像素采样，直接对目标
                    // 行区间做一次 fill（内存带宽上界），把「每像素一次纹理
                    // 采样 + 一次混合」降成 memset。
                    if tex.width == 1 && tex.height == 1 {
                        let c = tex.pixels()[0];
                        let a = (c >> 24) & 0xff;
                        if pipeline.alpha_cut && a < 0x80 {
                            // 半透明以下的纯色在 alpha_cut 管线下会被整块丢弃。
                            image.layout = crate::ImageLayout::ColorAttachmentOptimal;
                            return Ok(());
                        }
                        if !pipeline.blend || a == 0xff {
                            let stride = image.width as usize;
                            let dst = image.pixels_mut();
                            for y in rows0..rows1 {
                                let row = y as usize * stride;
                                dst[row + cols0 as usize..row + cols1 as usize].fill(c);
                            }
                            image.layout = crate::ImageLayout::ColorAttachmentOptimal;
                            return Ok(());
                        }
                    }
                    // ---- 1:1 不透明内容直拷快速路径（opaque blit）----
                    // 窗口内容几乎是 1 个纹素对 1 个像素、且不混合：这时逐像素
                    // 采样只是"把源矩形原样搬到目标矩形"。逐行整段 copy 在 TCG
                    // 下比逐像素采样快一个数量级（DWM/WindowServer 的 blit 就是
                    // 这么做的）。为防止缩放/半透明被误走，只在严格 1:1、
                    // tex_pipe（blend=false 且 alpha_cut=false）时启用，并且
                    // 每行都校验首/末列的整数坐标刚好连续，否则该行退回逐像素。
                    // ---- 1:1 不透明内容直拷快速路径（opaque blit）----
                    // 窗口内容基本是 1 纹素对 1 像素、且不混合（tex_pipe）：
                    // 这时逐像素采样只是"把源矩形原样搬到目标矩形"。逐行整段
                    // copy 在 TCG 下比逐像素采样快一个数量级——DWM 的 redirection
                    // surface blit、WindowServer 的 composite、Wayland 的
                    // damage blit 都是这么做的。缩放/半透明一律不走这里。
                    // 每行都按**逐像素路径同一式子**算 ty/tx0（浮点截断会让
                    // 个别行重复/跳过一个纹素行，直接"基准+偏移"就会差一行），
                    // 该行不规整就退回逐像素——绝不留空（留空=桌面底色透出来）。
                    if !pipeline.blend && !pipeline.alpha_cut && tex.width > 1 {
                        let sx = du_dx * tw;
                        let sy = dv_dy * th;
                        if (sx - 1.0).abs() < 1e-3 && (sy - 1.0).abs() < 1e-3 {
                            let stride = image.width as usize;
                            let src_stride = tex.width as usize;
                            let src_px = tex.pixels();
                            let dst = image.pixels_mut();
                            let n = cols1 - cols0;
                            for y in rows0..rows1 {
                                let v = vt + dv_dy * (y as f32 + 0.5 - ymin);
                                let ty = (v * th) as i32;
                                let u0 = ul + du_dx * (cols0 as f32 + 0.5 - xmin);
                                let tx0 = (u0 * tw) as i32;
                                let tx1 = (u0 + du_dx * (n - 1) as f32) * tw;
                                let ok = ty >= 0
                                    && ty < ih_t
                                    && tx0 >= 0
                                    && tx0 + n <= tex.width as i32
                                    && tx1 as i32 == tx0 + n - 1;
                                if ok {
                                    let s = ty as usize * src_stride + tx0 as usize;
                                    let d = y as usize * stride + cols0 as usize;
                                    dst[d..d + n as usize].copy_from_slice(&src_px[s..s + n as usize]);
                                    continue;
                                }
                                for x in cols0..cols1 {
                                    let u = ul + du_dx * (x as f32 + 0.5 - xmin);
                                    let tx = (u * tw) as i32;
                                    if tx < 0 || tx >= iw_t {
                                        continue;
                                    }
                                    dst[y as usize * stride + x as usize] =
                                        src_px[ty as usize * src_stride + tx as usize];
                                }
                            }
                            image.layout = crate::ImageLayout::ColorAttachmentOptimal;
                            return Ok(());
                        }
                    }
                    // ---- 1:1 轴对齐 + 需要混合的快速路径（阴影 / ARGB 内容）----
                    // 阴影四边形、圆角内容的四边形也是 1 纹素对 1 像素：u/v 只随
                    // x/y 走一步。通用逐像素循环里每像素两次浮点乘加 + 一次越界
                    // 判断，在 TCG 下就是阴影一帧几毫秒的主项（§6.20 实测阴影占
                    // 合成耗时的 89%）。这里把 ty / tx0 提到行外、行内整数 +1 步进，
                    // 混合仍走 `blend_over`（alpha 语义不变）。
                    if tex.width > 1 && tex.height > 1 {
                        let sx = du_dx * tw;
                        let sy = dv_dy * th;
                        if (sx - 1.0).abs() < 1e-3 && (sy - 1.0).abs() < 1e-3 {
                            let stride = image.width as usize;
                            let src_stride = tex.width as usize;
                            let src_px = tex.pixels();
                            let dst = image.pixels_mut();
                            let n = (cols1 - cols0) as usize;
                            for y in rows0..rows1 {
                                let v = vt + dv_dy * (y as f32 + 0.5 - ymin);
                                let ty = (v * th) as i32;
                                if ty < 0 || ty >= ih_t {
                                    continue;
                                }
                                let u0 = ul + du_dx * (cols0 as f32 + 0.5 - xmin);
                                let tx0 = (u0 * tw) as i32;
                                if tx0 < 0 || tx0 as usize + n > src_stride {
                                    // 这一行不在纹素网格上：退回逐像素（同一套式子）。
                                    for x in cols0..cols1 {
                                        let u = ul + du_dx * (x as f32 + 0.5 - xmin);
                                        let tx = (u * tw) as i32;
                                        if tx < 0 || tx >= iw_t {
                                            continue;
                                        }
                                        let src = src_px[ty as usize * src_stride + tx as usize];
                                        if pipeline.alpha_cut && ((src >> 24) & 0xff) < 0x80 {
                                            continue;
                                        }
                                        let idx = y as usize * stride + x as usize;
                                        dst[idx] = if pipeline.blend {
                                            blend_over(dst[idx], src)
                                        } else {
                                            src
                                        };
                                    }
                                    continue;
                                }
                                let s = ty as usize * src_stride + tx0 as usize;
                                let d = y as usize * stride + cols0 as usize;
                                let row_src = &src_px[s..s + n];
                                if !pipeline.blend {
                                    dst[d..d + n].copy_from_slice(row_src);
                                    continue;
                                }
                                // 落影管线：源是纯黑 alpha 遮罩，混合就是压暗。
                                // **无分支**——`a==0` 时 `darken` 最多把目标压暗
                                // 1 个 LSB（羽化区看不出来），`a==0xff` 正好得纯黑，
                                // 省掉每像素两次 alpha 判断（§6.20）。
                                if pipeline.black_src {
                                    for i in 0..n {
                                        let inv = 255 - (row_src[i] >> 24);
                                        dst[d + i] = darken(dst[d + i], inv);
                                    }
                                    continue;
                                }
                                // 通用 ARGB 源：先看整行是否全不透明，是就整段拷贝。
                                let all_opaque = row_src.iter().all(|p| p >> 24 == 0xff);
                                if all_opaque {
                                    dst[d..d + n].copy_from_slice(row_src);
                                    continue;
                                }
                                for i in 0..n {
                                    let src = row_src[i];
                                    let a = (src >> 24) & 0xff;
                                    if pipeline.alpha_cut && a < 0x80 {
                                        continue;
                                    }
                                    if a == 0 {
                                        continue;
                                    }
                                    dst[d + i] = if a == 0xff {
                                        src
                                    } else {
                                        blend_over(dst[d + i], src)
                                    };
                                }
                            }
                            image.layout = crate::ImageLayout::ColorAttachmentOptimal;
                            return Ok(());
                        }
                    }
                    let stride = image.width as usize;
                    let src_px = tex.pixels();
                    let dst = image.pixels_mut();
                    for y in rows0..rows1 {
                        let v = vt + dv_dy * (y as f32 + 0.5 - ymin);
                        let ty = (v * th) as i32;
                        if ty < 0 || ty >= ih_t {
                            continue;
                        }
                        for x in cols0..cols1 {
                            let u = ul + du_dx * (x as f32 + 0.5 - xmin);
                            let tx = (u * tw) as i32;
                            if tx < 0 || tx >= iw_t {
                                continue;
                            }
                            let src = src_px[ty as usize * tex.width as usize + tx as usize];
                            if pipeline.alpha_cut && ((src >> 24) & 0xff) < 0x80 {
                                continue;
                            }
                            let idx = y as usize * stride + x as usize;
                            let out = if pipeline.blend {
                                blend_over(dst[idx], src)
                            } else {
                                src
                            };
                            dst[idx] = out;
                        }
                    }
                    image.layout = crate::ImageLayout::ColorAttachmentOptimal;
                    return Ok(());
                }
            }
        }
        for tri in vb.vertices.chunks(3) {
            let sv = [
                [tri[0].x, tri[0].y, 0.0],
                [tri[1].x, tri[1].y, 0.0],
                [tri[2].x, tri[2].y, 0.0],
            ];
            let area = (sv[1][0] - sv[0][0]) * (sv[2][1] - sv[0][1])
                - (sv[2][0] - sv[0][0]) * (sv[1][1] - sv[0][1]);
            if area.abs() < 1e-6 {
                continue;
            }
            let minx = sv[0][0].min(sv[1][0]).min(sv[2][0]).floor() as i32;
            let min_y = sv[0][1].min(sv[1][1]).min(sv[2][1]).floor() as i32;
            let maxx = sv[0][0].max(sv[1][0]).max(sv[2][0]).ceil() as i32;
            let maxy = sv[0][1].max(sv[1][1]).max(sv[2][1]).ceil() as i32;
            for y in min_y.max(cy0)..=maxy.min(cy1 - 1) {
                for x in minx.max(cx0)..=maxx.min(cx1 - 1) {
                    let p = [x as f32 + 0.5, y as f32 + 0.5];
                    let (b0, b1, b2) = bary(sv, p);
                    if b0 < 0.0 || b1 < 0.0 || b2 < 0.0 {
                        continue;
                    }
                    let u = b0 * tri[0].u + b1 * tri[1].u + b2 * tri[2].u;
                    let v = b0 * tri[0].v + b1 * tri[1].v + b2 * tri[2].v;
                    let tx = (u * tex.width as f32) as i32;
                    let ty = (v * tex.height as f32) as i32;
                    if tx < 0 || ty < 0 || tx >= tex.width as i32 || ty >= tex.height as i32 {
                        continue;
                    }
                    let src = tex.pixels()[ty as usize * tex.width as usize + tx as usize];
                    if pipeline.alpha_cut && ((src >> 24) & 0xff) < 0x80 {
                        continue;
                    }
                    let idx = y as usize * image.width as usize + x as usize;
                    let dst = image.pixels()[idx];
                    let out = if pipeline.blend {
                        blend_over(dst, src)
                    } else {
                        src
                    };
                    image.pixels_mut()[idx] = out;
                }
            }
        }
        image.layout = crate::ImageLayout::ColorAttachmentOptimal;
        Ok(())
    }
}

/// 源覆盖到目标（ARGB 打包，alpha 在最高字节）。
///
/// `x/255` 换成 `((x+128)*257)>>16`：后者在 `x <= 255*255` 上与四舍五入的
/// 整数除法**完全等价**，但没有硬件除法。阴影环一帧几十万像素、每像素三次
/// `/255`，这条在 TCG 下的差别是实打实的（§6.20）。
#[inline]
fn div255(x: u32) -> u32 {
    ((x + 128) * 257) >> 16
}

/// 纯黑源（RGB=0，只有 alpha）压暗目标：`dst * (1 - a/255)`。
///
/// 三个通道两条打包乘法搞定（B/R 走一条、G 走一条），`/255` 用 `>>8`
/// 近似——落影是渐变的，差 1 个 LSB 看不出来，但省掉三次除法。
#[inline]
fn darken(dst: u32, inv: u32) -> u32 {
    let br = ((dst & 0x00ff_00ff) * inv) >> 8;
    let g = ((dst & 0x0000_ff00) * inv) >> 8;
    (0xff00_0000) | (br & 0x00ff_00ff) | (g & 0x0000_ff00)
}

#[inline]
fn blend_over(dst: u32, src: u32) -> u32 {
    let a = (src >> 24) & 0xff;
    if a == 0 {
        return dst;
    }
    if a == 0xff {
        return src;
    }
    let inv = 255 - a;
    #[inline]
    fn ch(src: u32, dst: u32, a: u32, inv: u32, shift: u32) -> u32 {
        let s = (src >> shift) & 0xff;
        let d = (dst >> shift) & 0xff;
        div255(s * a + d * inv)
    }
    let (r, g, b) = (
        ch(src, dst, a, inv, 16),
        ch(src, dst, a, inv, 8),
        ch(src, dst, a, inv, 0),
    );
    (0xff << 24) | (r << 16) | (g << 8) | b
}


/// 深度附件：1/z 使用 0..1 的 f32（Vulkan 的 D32_SFLOAT 语义）。
pub struct DepthBuffer {
    pub width: u32,
    pub height: u32,
    pub values: Vec<f32>,
}

impl DepthBuffer {
    pub fn new(width: u32, height: u32) -> Self {
        DepthBuffer {
            width,
            height,
            values: alloc::vec![1.0; width as usize * height as usize],
        }
    }
}

impl crate::Device {
    /// vkCmdBindPipeline + vkCmdDraw。深度缓冲由调用方持有，
    /// 便于跨帧复用（Vulkan 里对应 render pass 的 depth attachment）。
    pub fn cmd_draw(
        &self,
        image: &mut Image,
        depth: &mut DepthBuffer,
        pipeline: &Pipeline,
        mvp: &Mat4,
        vb: &VertexBuffer,
    ) -> Result<()> {
        if pipeline.topology != Topology::TriangleList {
            return Err(VkError::FormatNotSupported);
        }
        if depth.width != image.width || depth.height != image.height {
            return Err(VkError::FormatNotSupported);
        }
        if vb.vertices.len() < 3 || vb.vertices.len() % 3 != 0 {
            return Err(VkError::FormatNotSupported);
        }

        let w = image.width as f32;
        let h = image.height as f32;

        for tri in vb.vertices.chunks(3) {
            // 1) 顶点阶段：clip → NDC → 视口
            let mut sv = [[0.0f32; 3]; 3];
            let mut col = [[0.0f32; 4]; 3];
            for i in 0..3 {
                let clip = mvp.transform(tri[i].pos);
                if clip[3] <= 0.0 {
                    // 整块在近平面之前：Vulkan 里会被裁剪，这里直接丢弃该图元。
                    sv = [[f32::NAN; 3]; 3];
                    break;
                }
                let ndc = [clip[0] / clip[3], clip[1] / clip[3], clip[2] / clip[3]];
                sv[i] = [
                    (ndc[0] + 1.0) * 0.5 * w,
                    (ndc[1] + 1.0) * 0.5 * h,
                    ndc[2],
                ];
                col[i] = tri[i].color;
            }
            if sv[0][0].is_nan() {
                continue;
            }

            // 2) 背面剔除（屏幕空间有向面积；Vulkan 默认 front face = CCW）
            let area = (sv[1][0] - sv[0][0]) * (sv[2][1] - sv[0][1])
                - (sv[2][0] - sv[0][0]) * (sv[1][1] - sv[0][1]);
            if pipeline.cull_back && area < 0.0 {
                continue;
            }
            if area.abs() < 1e-6 {
                continue;
            }

            // 3) 光栅化：包围盒 + 重心坐标
            let minx = fmax(0.0, fmin3(sv[0][0], sv[1][0], sv[2][0]).floor()) as u32;
            let maxx = fmin(w - 1.0, fmax3(sv[0][0], sv[1][0], sv[2][0]).ceil()) as u32;
            let miny = fmax(0.0, fmin3(sv[0][1], sv[1][1], sv[2][1]).floor()) as u32;
            let maxy = fmin(h - 1.0, fmax3(sv[0][1], sv[1][1], sv[2][1]).ceil()) as u32;

            for y in miny..=maxy {
                for x in minx..=maxx {
                    let p = [x as f32 + 0.5, y as f32 + 0.5];
                    let (b0, b1, b2) = bary(sv, p);
                    if b0 < 0.0 || b1 < 0.0 || b2 < 0.0 {
                        continue;
                    }
                    let z = b0 * sv[0][2] + b1 * sv[1][2] + b2 * sv[2][2];
                    let idx = y as usize * image.width as usize + x as usize;
                    if pipeline.depth_test {
                        if z > depth.values[idx] || z < 0.0 {
                            continue;
                        }
                    }
                    if pipeline.depth_write {
                        depth.values[idx] = z;
                    }
                    let c = [
                        b0 * col[0][0] + b1 * col[1][0] + b2 * col[2][0],
                        b0 * col[0][1] + b1 * col[1][1] + b2 * col[2][1],
                        b0 * col[0][2] + b1 * col[1][2] + b2 * col[2][2],
                        b0 * col[0][3] + b1 * col[1][3] + b2 * col[2][3],
                    ];
                    image.pixels_mut()[idx] = crate::pack_color(c, image.format);
                }
            }
            image.layout = crate::ImageLayout::ColorAttachmentOptimal;
        }
        Ok(())
    }
}

/// 图形管线（V4b）：一对 SPIR-V 模块 + 固定的光栅化状态。
/// 对应 vkCreateGraphicsPipelines 里的 `VkPipelineShaderStageCreateInfo`。
pub struct ShaderPipeline {
    pub vs: ShaderModule,
    pub fs: ShaderModule,
    pub cull_back: bool,
    pub depth_test: bool,
    pub depth_write: bool,
    pub blend: bool,
}

impl ShaderPipeline {
    pub fn new(vs: ShaderModule, fs: ShaderModule) -> Result<Self> {
        if vs.stage != Stage::Vertex || fs.stage != Stage::Fragment {
            return Err(VkError::ShaderInvalid);
        }
        Ok(ShaderPipeline {
            vs,
            fs,
            cull_back: true,
            depth_test: true,
            depth_write: true,
            blend: false,
        })
    }
}

impl crate::Device {
    /// vkCmdBindPipeline + vkCmdDraw，但顶点/片元阶段跑的是 SPIR-V 模块：
    /// 顶点着色器产出 clip 坐标与 varying，片元着色器吃插值后的 varying 出颜色。
    /// 软件后端就是解释器；硬件 ICD 里同一份二进制交给 GPU 编译器。
    pub fn cmd_draw_shaders(
        &self,
        image: &mut Image,
        depth: &mut DepthBuffer,
        pipe: &ShaderPipeline,
        mvp: &Mat4,
        vb: &VertexBuffer,
    ) -> Result<()> {
        if depth.width != image.width || depth.height != image.height {
            return Err(VkError::FormatNotSupported);
        }
        if vb.vertices.len() < 3 || vb.vertices.len() % 3 != 0 {
            return Err(VkError::FormatNotSupported);
        }

        let w = image.width as f32;
        let h = image.height as f32;
        let mut vs_i = Interp::new(&pipe.vs);
        let mut fs_i = Interp::new(&pipe.fs);

        for tri in vb.vertices.chunks(3) {
            // 1) 顶点阶段：跑 SPIR-V 顶点着色器
            let mut clip = [[0.0f32; 4]; 3];
            let mut varying = [[0.0f32; 4]; 3];
            let mut behind = false;
            for i in 0..3 {
                let inputs = [
                    [tri[i].pos[0], tri[i].pos[1], tri[i].pos[2], 1.0],
                    tri[i].color,
                ];
                let out = vs_i.run(&inputs, Some(mvp))?;
                clip[i] = out.position;
                varying[i] = out.color;
                if clip[i][3] <= 0.0 {
                    behind = true;
                }
            }
            if behind {
                // 与 Vulkan 的近平面裁剪等价的最简处理：整块丢弃。
                continue;
            }

            // 2) 视口映射
            let mut sv = [[0.0f32; 3]; 3];
            let mut inv_w = [0.0f32; 3];
            for i in 0..3 {
                let iw = 1.0 / clip[i][3];
                inv_w[i] = iw;
                let ndc = [
                    clip[i][0] * iw,
                    clip[i][1] * iw,
                    clip[i][2] * iw,
                ];
                sv[i] = [
                    (ndc[0] + 1.0) * 0.5 * w,
                    (ndc[1] + 1.0) * 0.5 * h,
                    ndc[2],
                ];
            }

            // 3) 背面剔除
            let area = (sv[1][0] - sv[0][0]) * (sv[2][1] - sv[0][1])
                - (sv[2][0] - sv[0][0]) * (sv[1][1] - sv[0][1]);
            if pipe.cull_back && area < 0.0 {
                continue;
            }
            if area.abs() < 1e-6 {
                continue;
            }

            // 4) 光栅化：包围盒 + 重心坐标（varying 按 1/w 加权，透视正确）
            let minx = fmax(0.0, fmin3(sv[0][0], sv[1][0], sv[2][0]).floor()) as u32;
            let maxx = fmin(w - 1.0, fmax3(sv[0][0], sv[1][0], sv[2][0]).ceil()) as u32;
            let miny = fmax(0.0, fmin3(sv[0][1], sv[1][1], sv[2][1]).floor()) as u32;
            let maxy = fmin(h - 1.0, fmax3(sv[0][1], sv[1][1], sv[2][1]).ceil()) as u32;

            for y in miny..=maxy {
                for x in minx..=maxx {
                    let p = [x as f32 + 0.5, y as f32 + 0.5];
                    let (b0, b1, b2) = bary(sv, p);
                    if b0 < 0.0 || b1 < 0.0 || b2 < 0.0 {
                        continue;
                    }
                    let wsum = b0 * inv_w[0] + b1 * inv_w[1] + b2 * inv_w[2];
                    if wsum <= 0.0 {
                        continue;
                    }
                    let z = (b0 * inv_w[0] * sv[0][2]
                        + b1 * inv_w[1] * sv[1][2]
                        + b2 * inv_w[2] * sv[2][2])
                        / wsum;
                    let idx = y as usize * image.width as usize + x as usize;
                    if pipe.depth_test && (z > depth.values[idx] || z < 0.0) {
                        continue;
                    }
                    if pipe.depth_write {
                        depth.values[idx] = z;
                    }

                    // 5) 片元阶段：跑 SPIR-V 片元着色器
                    let mut frag = [0.0f32; 4];
                    for k in 0..4 {
                        frag[k] = (b0 * inv_w[0] * varying[0][k]
                            + b1 * inv_w[1] * varying[1][k]
                            + b2 * inv_w[2] * varying[2][k])
                            / wsum;
                    }
                    let fo = fs_i.run(&[frag], None)?;
                    let c = crate::pack_color(fo.color, image.format);
                    let out = if pipe.blend {
                        blend_over(image.pixels()[idx], c)
                    } else {
                        c
                    };
                    image.pixels_mut()[idx] = out;
                }
            }
            image.layout = crate::ImageLayout::ColorAttachmentOptimal;
        }
        Ok(())
    }
}

fn bary(sv: [[f32; 3]; 3], p: [f32; 2]) -> (f32, f32, f32) {
    let a = (sv[1][0] - sv[0][0]) * (sv[2][1] - sv[0][1])
        - (sv[2][0] - sv[0][0]) * (sv[1][1] - sv[0][1]);
    let b0 = ((sv[1][0] - p[0]) * (sv[2][1] - p[1]) - (sv[2][0] - p[0]) * (sv[1][1] - p[1])) / a;
    let b1 = ((sv[2][0] - p[0]) * (sv[0][1] - p[1]) - (sv[0][0] - p[0]) * (sv[2][1] - p[1])) / a;
    (b0, b1, 1.0 - b0 - b1)
}

fn fmin3(a: f32, b: f32, c: f32) -> f32 {
    let m = if a < b { a } else { b };
    if m < c { m } else { c }
}

fn fmax3(a: f32, b: f32, c: f32) -> f32 {
    let m = if a > b { a } else { b };
    if m > c { m } else { c }
}

fn fmin(a: f32, b: f32) -> f32 {
    if a < b { a } else { b }
}

#[allow(dead_code)]
fn fmax(a: f32, b: f32) -> f32 {
    if a > b { a } else { b }
}
