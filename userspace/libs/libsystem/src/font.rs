// font.rs — 用户态字体引擎(按需区间读 + ttf-parser 零拷贝懒解析 +
// 按需光栅化 + 字形 LRU)。
//
// 架构(macOS CoreText 式,2026-10-10 用户拍板):字体文件**不再整读**。
// 匿名 mmap 稀疏零页缓冲(内核 demand paging:未触碰页永不驻留)上,
// 启动只读 CFF 骨架(表目录 + cmap + hhea/hmtx + INDEX 头/偏移 + charset/
// FDSelect/FDArray/Private DICT/subr,NotoSansMonoCJKsc 实测 1,976,500B =
// 12.05%),Face::parse 只解析骨架;字形 charstring(14.68MB 数据区)在**首次
// 用到该码点**时 pread 补入缓冲(~213B/字形)并光栅化,产物为 alpha 位图进
// LRU,轮廓即弃。CoreText 加载 20MB+ PingFang 即时可用正是同一原理(mmap
// 按需触页);宿主 fonttest 已验证稀疏 vs 全量 65535 字形轮廓 + 1.1M cmap
// 码点 100% 全等(2026-10-10)。
//
// 弃用 fontdue 的原因(2026-10-09 实测):fontdue::Font::from_bytes 急切
// 解析全部 ~50k 字形轮廓——TCG 下 10~13 分钟、峰值内存 ~333MB,弱设备
// 不可接受。ttf-parser 恰是 fontdue 内部的解析器(fontdue 只是叠加了
// 急切层),直接使用即得懒语义;光栅化由本模块自带扫描线光栅器完成
// (无 hinting + 灰度 AA,与 macOS 对 CJK 的处理一致:PingFang 无 hint)。
// 宿主实测:cmap 单查 ~55ns,单字形光栅化 ~40µs(中)。
//
// 消费契约:字形键 = 码点(px 由 fbconsole 接管时按显示几何定死,
// 进程生命期不变)。位图携带基线锚点 top(位图顶到基线的像素行数,
// 墨迹全在基线下时为负,如 '_'/','),fbconsole 据此把字形钉在行基线
// 上;同时携带 xbearing(左侧承距)与 advance,消费方按
// `格内居中 advance + xbearing` 落笔——拉丁 0.5em、CJK 1em 都能保持
// 字体设计者给的字距,不会因 tight bbox 贴左缘而忽宽忽窄。
// w==0 为"字体无此字形"哨兵(负缓存)。
// 字体加载失败:进程生命期只尝试一次,此后一切字节回退内核 Terminus
// 维护 console(见 fbconsole),tty 高频路径零开销。
#![allow(static_mut_refs)]

use libc::{
    c_char, c_int, c_void, off_t, stat, MAP_ANONYMOUS, MAP_FAILED, MAP_PRIVATE, O_RDONLY,
    PROT_READ, PROT_WRITE,
};
use ttf_parser::{Face, GlyphId};

// 状态机 0=未初始化,1=初始化中,2=已定(成功或失败)。
// 首个调用者竞争成功的所有权;其余自旋等待。
static STACK_STATE: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);
/// 西文/默认字体（Maple Mono NF）：拉丁字母、数字和大部分符号。
static mut LATIN_FONT: Option<Face<'static>> = None;
static mut LATIN_SPARSE: Option<crate::font_sparse::DiskFont> = None;
/// CJK 字体（Noto Sans Mono CJK SC）：中文/日文/韩文与全角标点。
static mut CJK_FONT: Option<Face<'static>> = None;
static mut CJK_SPARSE: Option<crate::font_sparse::DiskFont> = None;
/// 回退图标字体（Nerd Font symbols）：西文与 CJK 都没有的图形。
static mut ICON_FONT: Option<Face<'static>> = None;
static mut ICON_SPARSE: Option<crate::font_sparse::DiskFont> = None;

extern "C" {
    // libsystem 自身导出的 POSIX 面(动态符号在本 crate 内)。
    #[link_name = "open"]
    fn sys_open(path: *const c_char, flag: c_int, ...) -> c_int;
    #[link_name = "fstat"]
    fn sys_fstat(fd: c_int, buf: *mut stat) -> c_int;
    #[link_name = "close"]
    fn sys_close(fd: c_int) -> c_int;
    #[link_name = "write"]
    fn sys_write(fd: c_int, buf: *const c_void, count: usize) -> isize;
    #[link_name = "clock_gettime"]
    fn sys_clock_gettime(clock_id: c_int, tp: *mut libc::timespec) -> c_int;
    #[link_name = "mmap"]
    fn sys_mmap(
        addr: *mut c_void,
        length: usize,
        prot: c_int,
        flags: c_int,
        fd: c_int,
        offset: off_t,
    ) -> *mut c_void;
}

/// ASCII 进度面包屑(经 fd1 镜像串口):长路径静默会被误判为挂死
/// (2026-10-09 cjkout 交互排查教训)。纯 ASCII 经 write(1) 走内核
/// Stdout,不递归进入本渲染器。
pub(crate) fn trace(msg: &[u8]) {
    unsafe {
        let _ = sys_write(1, msg.as_ptr() as *const c_void, msg.len());
    }
}

/// 墙内单调钟毫秒(CLOCK_MONOTONIC=1):启动归因遥测。
/// 2026-10-21 去重:font_sparse 复用本实现(此前两份手抄)。
pub(crate) fn now_ms() -> u64 {
    let mut ts = unsafe { core::mem::zeroed::<libc::timespec>() };
    unsafe {
        let _ = sys_clock_gettime(1, &mut ts);
    }
    (ts.tv_sec as u64) * 1000 + (ts.tv_nsec as u64) / 1_000_000
}

/// 打开磁盘字体并建立字体栈(懒解析:表目录级,毫秒以内)。
/// 失败返回 false(内核 Terminus 回退)。
pub fn ensure_loaded() -> bool {
    use core::sync::atomic::Ordering;
    loop {
        let state = STACK_STATE.load(Ordering::Acquire);
        match state {
            2 => return unsafe { LATIN_FONT.is_some() || CJK_FONT.is_some() },
            1 => {
                core::hint::spin_loop();
                continue;
            }
            _ => {
                if STACK_STATE
                    .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
                    .is_err()
                {
                    continue;
                }
                // load_font 内部已设置 LATIN/CJK/ICON 三套字体。
                let loaded = load_font();
                STACK_STATE.store(2, Ordering::Release);
                return loaded;
            }
        }
    }
}

/// 十进制 usize 面包屑(骨架读量/文件尺寸)。
pub(crate) fn trace_num(n: usize) {
    let mut buf = [0u8; 20];
    let mut i = buf.len();
    let mut v = n;
    loop {
        i -= 1;
        buf[i] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    trace(&buf[i..]);
}

fn load_font() -> bool {
    // 三层回退（0009）：西文默认字体 / CJK 字体 / 符号字体。
    // 西文缺失时退回 CJK 字体当主字体，再不行才算失败。
    let latin = load_one(b"/System/fonts/MapleMono-NF-Regular.ttf");
    let cjk = load_one(b"/System/fonts/NotoSansMonoCJKsc-Regular.otf");
    if latin.is_none() && cjk.is_none() {
        return false;
    }
    // hmtx 自检:拉丁 advance==0 说明稀疏装载漏了 hmtx,fbconsole 会退回
    // "按位图宽度居中",等宽网格字距立刻变得忽宽忽窄(字距回归的哨兵)。
    if let Some(latin) = &latin {
        if let Some(gi) = latin.0.glyph_index('M') {
            if latin.0.glyph_hor_advance(gi).unwrap_or(0) == 0 {
                trace(b"[font] hmtx missing: latin advance=0\n");
            }
        }
    }
    unsafe {
        if let Some((face, sparse)) = latin {
            LATIN_FONT = Some(face);
            LATIN_SPARSE = Some(sparse);
        }
        if let Some((face, sparse)) = cjk {
            CJK_FONT = Some(face);
            CJK_SPARSE = Some(sparse);
        }
        // 西文缺失时把 CJK 当默认字体。
        if LATIN_FONT.is_none() {
            LATIN_FONT = CJK_FONT.take();
            LATIN_SPARSE = CJK_SPARSE.take();
        }
    }
    if let Some(icon) = load_one(b"/System/fonts/SymbolsNerdFont-Regular.ttf") {
        unsafe {
            ICON_FONT = Some(icon.0);
            ICON_SPARSE = Some(icon.1);
        }
    }
    true
}

/// 加载单个字体文件:稀疏 mmap + 骨架解析,返回 (Face, DiskFont)。
fn load_one(path: &[u8]) -> Option<(Face<'static>, crate::font_sparse::DiskFont)> {
    let mut cpath: alloc::vec::Vec<u8> = path.iter().copied().collect();
    cpath.push(0);
    let fd = unsafe { sys_open(cpath.as_ptr() as *const c_char, O_RDONLY) };
    if fd < 0 {
        trace(b"[font] open failed\n");
        return None;
    }
    let mut st: stat = unsafe { core::mem::zeroed() };
    if unsafe { sys_fstat(fd, &mut st) } < 0 {
        let _ = unsafe { sys_close(fd) };
        return None;
    }
    let size = st.st_size as usize;
    if size == 0 || size > 32 * 1024 * 1024 {
        trace(b"[font] bad font size\n");
        let _ = unsafe { sys_close(fd) };
        return None;
    }
    let map = unsafe {
        sys_mmap(
            core::ptr::null_mut(),
            size,
            PROT_READ | PROT_WRITE,
            MAP_PRIVATE | MAP_ANONYMOUS,
            -1,
            0,
        )
    };
    if map == MAP_FAILED {
        trace(b"[font] mmap failed\n");
        let _ = unsafe { sys_close(fd) };
        return None;
    }
    let df = match crate::font_sparse::load(fd, map as *mut u8, size) {
        Some(df) => df,
        None => {
            trace(b"[font] skeleton load failed\n");
            let _ = unsafe { sys_close(fd) };
            return None;
        }
    };
    // mmap 生命期 = 进程(永不解除);fd 常开供字形 pread。
    let slice: &'static [u8] = unsafe { core::slice::from_raw_parts(map as *const u8, size) };
    let face = match Face::parse(slice, 0) {
        Ok(face) => face,
        Err(_) => {
            trace(b"[font] parse failed\n");
            let _ = unsafe { sys_close(fd) };
            return None;
        }
    };
    Some((face, df))
}

// ------------------------------------------------------------------
// 字形 LRU(用户态字形仓库;替代旧内核 glyph_store)
// ------------------------------------------------------------------

/// 单字形条目:alpha 8bpp 行优先,w×h。top = 基线锚点(位图顶到
/// 基线的像素行数;负 = 位图整段在基线之下)。w==0 为"字体无此字形"
/// 哨兵(负缓存,避免缺字码点反复查 cmap)。
/// `blank` 区分两种 w==0:false = 字体真的没有该码点(画占位框);
/// true = cmap 有映射但轮廓为空(各种 Unicode 空格/零宽/组合符),
/// 应整体留白——否则空格会画成空心方块。
#[derive(Clone)]
pub struct GlyphBitmap {
    pub w: u32,
    pub h: u32,
    pub top: i32,
    /// 水平承距(像素,可为负):位图左缘相对落笔原点的偏移。
    /// 消费方按 `cell 内居中 advance + xbearing` 落格,避免丢承距导致
    /// 每字母墨迹宽度差变成视觉字距差。
    pub xbearing: i16,
    /// 字体水平 advance(像素);0 = 未取到,消费方回退用位图宽度。
    pub advance: i16,
    pub alpha: alloc::vec::Vec<u8>,
    pub blank: bool,
}

impl GlyphBitmap {
    fn empty() -> Self {
        GlyphBitmap {
            w: 0,
            h: 0,
            top: 0,
            xbearing: 0,
            advance: 0,
            alpha: alloc::vec::Vec::new(),
            blank: false,
        }
    }
    fn blank() -> Self {
        GlyphBitmap {
            w: 0,
            h: 0,
            top: 0,
            xbearing: 0,
            advance: 0,
            alpha: alloc::vec::Vec::new(),
            blank: true,
        }
    }
}

const LRU_CAP: usize = 512; // 硬上限;超出丢最旧(touch 时热点已推尾部)

static mut LRU: alloc::vec::Vec<(u8, u32, GlyphBitmap)> = alloc::vec::Vec::new();
static mut LRU_PX: f32 = 16.0;

/// 当前光栅化像素高（framebuffer 模块做基线/行高换算用）。
pub fn px() -> f32 {
    unsafe { LRU_PX }
}

/// 缺字形时的回退推进宽度（半角近似）。
pub fn cell_advance_px() -> isize {
    let p = px();
    if p >= 14.0 { (p * 0.55) as isize } else { 8 }
}

/// 设置光栅化像素高(fbconsole 接管时按 fb_info 的 font_px 调用;
/// px 变化即整体失效)。此后进程生命期固定不变。
pub fn set_px(px: f32) {
    unsafe {
        if px != LRU_PX {
            LRU.clear();
            LRU_PX = px;
        }
    }
}

/// 取字形:按码点查 LRU,miss 则懒解析+光栅化单个字形并缓存。返回:
///   Some(位图) — w>0 可用;w==0 时看 `blank`:
///                 blank=true  → 字形存在但无轮廓(空格等),整体留白
///                 blank=false → 字体缺该码点(调用方画占位框)
///   None        — 字体栈未就绪(调用方整体回退,不缓存)
/// 命中即 touch(移到尾部);容量满丢最旧。
pub fn glyph(cp: u32) -> Option<GlyphBitmap> {
    unsafe {
        if let Some(idx) = LRU.iter().position(|e| e.1 == cp) {
            let entry = LRU.remove(idx);
            LRU.push(entry.clone());
            return Some(entry.2);
        }
    }
    // 非 Unicode 标量(代理区等)按替身码点处理
    let ch = char::from_u32(cp).unwrap_or('\u{FFFD}');
    // 三层回退（0009）：默认西文 → CJK → 符号；CJK 码点反过来先查 CJK，
    // 免得西文字体的 .notdef 或半角变体抢走中文。命中 .notdef 视为缺字。
    let mut entry = None;
    let mut font_id = 0;
    unsafe {
        if is_cjk(cp) {
            if let Some(face) = CJK_FONT.as_ref() {
                if has_glyph(face, ch) {
                    font_id = 3;
                    entry = rasterize_from(face, CJK_SPARSE.as_mut(), ch);
                }
            }
        }
        if entry.is_none() {
            if let Some(face) = LATIN_FONT.as_ref() {
                if has_glyph(face, ch) {
                    entry = rasterize_from(face, LATIN_SPARSE.as_mut(), ch);
                }
            }
        }
        if entry.is_none() {
            if let Some(face) = CJK_FONT.as_ref() {
                if has_glyph(face, ch) {
                    font_id = 3;
                    entry = rasterize_from(face, CJK_SPARSE.as_mut(), ch);
                }
            }
        }
        if entry.is_none() {
            if let Some(face) = ICON_FONT.as_ref() {
                if has_glyph(face, ch) {
                    font_id = 1;
                    entry = rasterize_from(face, ICON_SPARSE.as_mut(), ch);
                }
            }
        }
        if entry.is_none() {
            // 盲文点位:三套字体都没有 U+2800 段,终端又不该画占位框。
            // 用 2×4 点阵按码点位合成(半角 advance,与单元格同宽)。
            entry = synth_braille(cp, LRU_PX);
            if entry.is_some() {
                font_id = 2;
            }
        }
    }
    if let Some(g) = entry.take() {
        entry = Some(if box_has_vertical(cp) { fit_cell_height(g) } else { g });
    }
    let entry = entry.unwrap_or_else(GlyphBitmap::empty);
    unsafe {
        if LRU.len() >= LRU_CAP {
            LRU.remove(0);
        }
        LRU.push((font_id, cp, entry.clone()));
    }
    Some(entry)
}

/// 字体是否真的承载该字符。`glyph_index` 对缺字常常返回 `Some(GlyphId(0))`
/// (.notdef);把 gid 0 当成“有字形”会画出占位框,还会挡住回退字体。
fn has_glyph(face: &Face, ch: char) -> bool {
    face.glyph_index(ch).map(|id| id.0 != 0).unwrap_or(false)
}

/// CJK 码点范围(与 `char_is_wide` 的东亚宽字符判据一致)。
fn is_cjk(cp: u32) -> bool {
    (0x1100..=0x115F).contains(&cp)
        || (0x2E80..=0xA4CF).contains(&cp)
        || (0xAC00..=0xD7A3).contains(&cp)
        || (0xF900..=0xFAFF).contains(&cp)
        || (0xFE30..=0xFE4F).contains(&cp)
        || (0xFF00..=0xFF60).contains(&cp)
        || (0xFFE0..=0xFFE6).contains(&cp)
}

/// 从指定字体光栅化一个字符:查 cmap → 稀疏补页 → 光栅化。
/// None 表示该字体不承载或轮廓为空。
fn rasterize_from(
    face: &Face,
    sparse: Option<&mut crate::font_sparse::DiskFont>,
    ch: char,
) -> Option<GlyphBitmap> {
    let gi = face.glyph_index(ch)?;
    if gi.0 == 0 {
        return None;
    }
    let ready = unsafe {
        sparse
            .map(|df| crate::font_sparse::ensure_glyph(df, gi.0 as u32))
            .unwrap_or(false)
    };
    if !ready {
        return Some(GlyphBitmap::empty());
    }
    Some(match rasterize_glyph(face, gi, unsafe { LRU_PX }) {
        Some(bmp) => bmp,
        // cmap 命中但轮廓为空(空格/零宽/组合符):有效字形,留白。
        None => GlyphBitmap::blank(),
    })
}

// ------------------------------------------------------------------
// 扫描线光栅器(无 hinting,采样线灰度 AA,nonzero 绕数)
// ------------------------------------------------------------------

/// 每像素行的采样线数(垂直方向 AA 细分;水平方向由分数跨度解析覆盖)。
const SAMPLES: usize = 8;

struct PxSeg {
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
}

/// 轮廓收集器:ttf_parser::OutlineBuilder 回调 → 像素空间线段(y 向下)。
/// 曲线按固定步长展开(TrueType 二次 6 段/CFF 三次 10 段,16~32px 控制台
/// 字形下与自适应细分视觉不可分辨)。
struct Outliner {
    segs: alloc::vec::Vec<PxSeg>,
    scale: f32,
    start: (f32, f32),
    cur: (f32, f32),
    open: bool,
}

impl Outliner {
    fn new(scale: f32) -> Self {
        Outliner { segs: alloc::vec::Vec::new(), scale, start: (0.0, 0.0), cur: (0.0, 0.0), open: false }
    }
    fn close_contour(&mut self) {
        if self.open {
            self.segs.push(PxSeg { x0: self.cur.0, y0: self.cur.1, x1: self.start.0, y1: self.start.1 });
            self.open = false;
        }
    }
    fn finish(mut self) -> alloc::vec::Vec<PxSeg> {
        self.close_contour();
        self.segs
    }
}

impl ttf_parser::OutlineBuilder for Outliner {
    fn move_to(&mut self, x: f32, y: f32) {
        self.close_contour();
        let p = (x * self.scale, -y * self.scale);
        self.start = p;
        self.cur = p;
        self.open = true;
    }
    fn line_to(&mut self, x: f32, y: f32) {
        let p = (x * self.scale, -y * self.scale);
        if self.open {
            self.segs.push(PxSeg { x0: self.cur.0, y0: self.cur.1, x1: p.0, y1: p.1 });
        }
        self.cur = p;
    }
    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        if !self.open {
            return;
        }
        const N: usize = 6;
        let (cx, cy) = (cx * self.scale, -cy * self.scale);
        let ex = x * self.scale;
        let ey = -y * self.scale;
        for i in 1..=N {
            let t = i as f32 / N as f32;
            let u = 1.0 - t;
            let px = u * u * self.cur.0 + 2.0 * u * t * cx + t * t * ex;
            let py = u * u * self.cur.1 + 2.0 * u * t * cy + t * t * ey;
            self.segs.push(PxSeg { x0: self.cur.0, y0: self.cur.1, x1: px, y1: py });
            self.cur = (px, py);
        }
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        if !self.open {
            return;
        }
        const N: usize = 10;
        let (x1, y1) = (x1 * self.scale, -y1 * self.scale);
        let (x2, y2) = (x2 * self.scale, -y2 * self.scale);
        let ex = x * self.scale;
        let ey = -y * self.scale;
        for i in 1..=N {
            let t = i as f32 / N as f32;
            let u = 1.0 - t;
            let px = u * u * u * self.cur.0 + 3.0 * u * u * t * x1 + 3.0 * u * t * t * x2 + t * t * t * ex;
            let py = u * u * u * self.cur.1 + 3.0 * u * u * t * y1 + 3.0 * u * t * t * y2 + t * t * t * ey;
            self.segs.push(PxSeg { x0: self.cur.0, y0: self.cur.1, x1: px, y1: py });
            self.cur = (px, py);
        }
    }
    fn close(&mut self) {
        self.close_contour();
    }
}

/// 覆盖率累加:向一行 coverage 写入 [xa,xb) 区间的权重(水平分数覆盖)。
/// 注:本 toolchain 的 core 把 libm 后端方法(f32::floor/ceil 等)cfg 关闭
/// (ttf-parser 的 no-std-float 特性即为此存在),floor/ceil 用整数算术
/// 等价展开;xa/xb 进入本函数前已保证非负。
fn add_span(cov: &mut [f32], xa: f32, xb: f32, weight: f32) {
    if xb <= xa {
        return;
    }
    let w = cov.len() as f32;
    let xa = xa.max(0.0);
    let xb = xb.min(w);
    if xb <= xa {
        return;
    }
    // floor(xa)/ceil(xb),x>=0:截断即 floor,+1 进位即 ceil
    let i0 = xa as usize;
    let i1c = xb as usize + (xb > (xb as usize) as f32) as usize;
    let i1 = i1c.min(cov.len());
    for i in i0..i1 {
        let l = (i as f32).max(xa);
        let r = ((i + 1) as f32).min(xb);
        if r > l {
            cov[i] += weight * (r - l);
        }
    }
}

/// 最近整数(0.5 远离零);toolchain core 的部分 f32 方法被裁掉,整数展开。
fn round_px(v: f32) -> i16 {
    if v >= 0.0 {
        (v + 0.5) as i16
    } else {
        -(((-v) + 0.5) as i16)
    }
}

/// 盲文点位 fallback:U+2800..U+28FF 用 2×4 点阵合成(主字体/图标字体
/// 都没有该段)。位映射按 Unicode:1,2,3,7 左列;4,5,6,8 右列。
static CELL_W: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(8);
static CELL_H: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(16);
static CELL_BASE: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(12);

/// 含竖直笔画的线框字符：按格高拉伸字体字形，保证相邻行接缝连续。
fn box_has_vertical(cp: u32) -> bool {
    matches!(
        cp,
        0x2502 | 0x2503 | 0x2506 | 0x2507 | 0x250A | 0x250B
            | 0x250C | 0x250F | 0x2510 | 0x2513
            | 0x2514 | 0x2517 | 0x2518 | 0x251B
            | 0x251C | 0x2523 | 0x2524 | 0x252B
            | 0x252C | 0x2533 | 0x2534 | 0x253B
            | 0x253C | 0x254B
    )
}

/// 把字形位图纵向缩放到整格高，并把顶边对齐格子顶边。
/// 这不是自造字形：只是按格子几何缩放字体自带位图。
fn fit_cell_height(mut g: GlyphBitmap) -> GlyphBitmap {
    use core::sync::atomic::Ordering;
    let cell_h = CELL_H.load(Ordering::Relaxed);
    let base = CELL_BASE.load(Ordering::Relaxed);
    if cell_h == 0 {
        return g;
    }
    if g.h as usize != cell_h && g.h > 0 && g.w > 0 {
        let w = g.w as usize;
        let src_h = g.h as usize;
        let mut alpha = alloc::vec![0u8; w * cell_h];
        for y in 0..cell_h {
            let sy = (y * src_h / cell_h).min(src_h - 1);
            let src = sy * w;
            let dst = y * w;
            alpha[dst..dst + w].copy_from_slice(&g.alpha[src..src + w]);
        }
        g.alpha = alpha;
        g.h = cell_h as u32;
    }
    g.top = base as i32;
    g
}

fn synth_braille(cp: u32, px: f32) -> Option<GlyphBitmap> {
    if !(0x2800..=0x28FF).contains(&cp) {
        return None;
    }
    let bits = cp - 0x2800;
    if bits == 0 {
        return Some(GlyphBitmap::blank());
    }
    let px = if px > 0.0 { px } else { 16.0 };
    let w = ((px * 0.5) as usize).max(4);
    let h = ((px * 0.85) as usize).max(8);
    let mut alpha = alloc::vec![0u8; w * h];
    let r = (px / 10.0).max(1.0);
    let r2 = r * r;
    let halo = (r + 1.0) * (r + 1.0);
    let cols = [w as f32 * 0.3, w as f32 * 0.7];
    let rows = [
        h as f32 * 0.14,
        h as f32 * 0.38,
        h as f32 * 0.62,
        h as f32 * 0.86,
    ];
    // 位 0..7 对应 dot1..dot8;左列 dot1/2/3/7,右列 dot4/5/6/8。
    const LEFT: [u32; 4] = [0, 1, 2, 6];
    const RIGHT: [u32; 4] = [3, 4, 5, 7];
    for (ri, cy) in rows.iter().enumerate() {
        for (ci, cx) in cols.iter().enumerate() {
            let bit = if ci == 0 { 1u32 << LEFT[ri] } else { 1u32 << RIGHT[ri] };
            if bits & bit == 0 {
                continue;
            }
            let xs = (*cx - r).max(0.0) as usize;
            let xe = ((*cx + r) as usize + 1).min(w);
            let ys = (*cy - r).max(0.0) as usize;
            let ye = ((*cy + r) as usize + 1).min(h);
            for y in ys..ye {
                for x in xs..xe {
                    let dx = x as f32 + 0.5 - *cx;
                    let dy = y as f32 + 0.5 - *cy;
                    let d2 = dx * dx + dy * dy;
                    if d2 <= r2 {
                        alpha[y * w + x] = 255;
                    } else if d2 <= halo && alpha[y * w + x] == 0 {
                        alpha[y * w + x] = 96;
                    }
                }
            }
        }
    }
    // 位图底边略高于基线,让点阵落在 x-height 区域。
    let top = (h as i32 - (px * 0.12) as i32).max(1);
    Some(GlyphBitmap {
        w: w as u32,
        h: h as u32,
        top,
        xbearing: 0,
        advance: (px * 0.5) as i16,
        alpha,
        blank: false,
    })
}

/// 光栅化单个字形(懒路径核心):轮廓 → 平移 bbox 至原点 → 采样线
/// nonzero 绕数填充 → alpha。None = 无轮廓/形制异常(调用方按缺字处理)。
fn rasterize_glyph(face: &Face, gi: GlyphId, px: f32) -> Option<GlyphBitmap> {
    let upem = face.units_per_em() as f32;
    if !(upem > 0.0) || !(px > 0.0) {
        return None;
    }
    let mut b = Outliner::new(px / upem);
    face.outline_glyph(gi, &mut b)?;
    let segs = b.finish();
    if segs.is_empty() {
        return None;
    }
    let (mut xmin, mut ymin) = (f32::MAX, f32::MAX);
    let (mut xmax, mut ymax) = (f32::MIN, f32::MIN);
    for s in &segs {
        xmin = xmin.min(s.x0).min(s.x1);
        xmax = xmax.max(s.x0).max(s.x1);
        ymin = ymin.min(s.y0).min(s.y1);
        ymax = ymax.max(s.y0).max(s.y1);
    }
    // 左侧承距(像素):轮廓 bbox 左缘相对原点。位图仍紧凑存储,
    // 但消费方必须靠这个值把字形放回正确水平位置。
    let xbearing = round_px(xmin);
    // 水平 advance:等宽字体通常 0.5em;取不到时回退位图宽度。
    let advance = match face.glyph_hor_advance(gi) {
        Some(adv) => round_px(adv as f32 * px / upem).max(0),
        None => 0,
    };
    // ceil 保护(x>=0):截断 +1 进位;NaN 走 max(1.0) 兜底为 1
    let wf = xmax - xmin;
    let hf = ymax - ymin;
    let mut w = wf.max(1.0) as usize;
    if wf > w as f32 {
        w += 1;
    }
    let mut h = hf.max(1.0) as usize;
    if hf > h as f32 {
        h += 1;
    }
    // 防御上限:16~48px 控台字形远小于此,异常字体不致撑爆内存
    if w > 256 || h > 256 {
        return None;
    }
    // 基线锚点:像素空间基线在 y=0(y 向下,轮廓已翻转),bbox 顶在
    // ymin → 基线位于位图第 floor(-ymin) 行。f32::floor 在本工具链的
    // core 里被 cfg 关闭,整数展开:正数截断即 floor,负数 -(trunc(-v)
    // + 小数进位)。
    let bt = -ymin;
    let top = if bt >= 0.0 {
        bt as i32
    } else {
        -(((-bt) as i32) + (((-bt) > ((-bt) as i32) as f32) as i32))
    };
    // 平移到原点(消费方按基线锚点放格,见 GlyphBitmap.top)
    let segs: alloc::vec::Vec<PxSeg> = segs
        .into_iter()
        .map(|s| PxSeg { x0: s.x0 - xmin, y0: s.y0 - ymin, x1: s.x1 - xmin, y1: s.y1 - ymin })
        .collect();
    let mut cov = alloc::vec![0f32; w * h];
    for row in 0..h {
        let base = row * w;
        for si in 0..SAMPLES {
            let sy = row as f32 + (si as f32 + 0.5) / SAMPLES as f32;
            let mut xs: alloc::vec::Vec<(f32, i32)> = alloc::vec::Vec::new();
            for s in &segs {
                // 半开区间跨越判定:相接段在采样线上不重不漏
                if (s.y0 <= sy && s.y1 > sy) || (s.y1 <= sy && s.y0 > sy) {
                    let t = (sy - s.y0) / (s.y1 - s.y0);
                    let x = s.x0 + t * (s.x1 - s.x0);
                    let dir = if s.y1 > s.y0 { 1 } else { -1 };
                    xs.push((x, dir));
                }
            }
            if xs.is_empty() {
                continue;
            }
            xs.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
            let weight = 1.0 / SAMPLES as f32;
            let mut wind = 0i32;
            let mut span = 0f32;
            for &(x, d) in &xs {
                let prev = wind;
                wind += d;
                if prev == 0 && wind != 0 {
                    span = x;
                } else if prev != 0 && wind == 0 {
                    add_span(&mut cov[base..base + w], span, x, weight);
                }
            }
        }
    }
    let mut alpha = alloc::vec::Vec::with_capacity(w * h);
    for row in 0..h {
        for i in 0..w {
            let a = cov[row * w + i] * 255.0;
            alpha.push(a.clamp(0.0, 255.0) as u8);
        }
    }
    Some(GlyphBitmap {
        w: w as u32,
        h: h as u32,
        top,
        xbearing,
        advance,
        alpha,
        blank: false,
    })
}

/// Unicode 私用区:Powerline/Nerd Font 图标都在这里。字体缺该码点时
/// 按空白处理(不画占位框),避免图标字体缺失导致满屏"透明方块"。
pub fn is_private_use(cp: u32) -> bool {
    matches!(cp, 0xE000..=0xF8FF | 0xF0000..=0xFFFFD | 0x100000..=0x10FFFD)
}

/// 空白/零宽码点:Unicode 各类空格、零宽与格式符。这些码点没有可见
/// 墨迹,无论字体是否承载都必须留白——此前缺字路径会把它们画成空心
/// 方块(用户可见的"部分空格是方块")。宽字符判定仍走 is_wide。
pub fn is_blank(cp: u32) -> bool {
    matches!(
        cp,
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

/// 行基线(距格顶像素行数):按字体 hhea 上升/下降比例分配格高。
/// NotoSansMonoCJKsc 实测 ascender=1160/descender=-288(upem=1000,
/// 与旧 NotoSansCJKsc 完全一致,换字体不挪基线;USE_TYPO_METRICS
/// 未置位 → ttf-parser 走 hhea):cell_h=17 时基线
/// =14,CJK 墨迹[-0.12em,+0.88em] 铺满格,拉丁 x-height/上伸部
/// 按基线落位。字体未加载或度量异常时返回 cell_h*3/4 兜底。
pub fn baseline_px(cell_h: usize) -> usize {
    use core::sync::atomic::Ordering;
    CELL_H.store(cell_h, Ordering::Relaxed);
    // 以默认(西文)字体度量;它缺失时用 CJK 字体。
    let (asc, desc) = unsafe {
        let face = LATIN_FONT.as_ref().or(CJK_FONT.as_ref());
        match face {
            Some(f) => (f.ascender().max(0) as usize, (-f.descender()).max(0) as usize),
            None => return cell_h * 3 / 4,
        }
    };
    let total = asc + desc;
    if total == 0 {
        return cell_h * 3 / 4;
    }
    // 四舍五入整数算术(浮点 floor/round 同前述被 cfg 关闭)
    let baseline = ((cell_h * asc + total / 2) / total).max(1).min(cell_h.saturating_sub(1));
    CELL_BASE.store(baseline, Ordering::Relaxed);
    baseline
}

// ------------------------------------------------------------------
// 宽字符判定(唯一权威表;内核 font_ttf.rs 已删)
// ------------------------------------------------------------------

/// 东亚宽字符区间(East Asian Width W/F 类)。返回 true 表示终端上占
/// 两列。终端侧(fbconsole)据此放格——内核不再持有任何宽字符表。
pub fn char_is_wide(cp: u32) -> bool {
    #[rustfmt::skip]
    const WIDE_RANGES: [(u32, u32); 24] = [
        (0x1100, 0x115F),   // Hangul Jamo 初声
        (0x2E80, 0x303E),   // CJK 部首/笔画/符号
        (0x3041, 0x33FF),   // 假名/音标/CJK 兼容段
        (0x3400, 0x4DBF),   // CJK 扩展 A
        (0x4E00, 0x9FFF),   // CJK 基本区
        (0xA000, 0xA4CF),   // 彝文
        (0xA960, 0xA97F),   // 谚文 Jamo 扩展 A
        (0xAC00, 0xD7A3),   // 谚文音节
        (0xF900, 0xFAFF),   // CJK 兼容表意文字
        (0xFE10, 0xFE19),   // 竖排形式
        (0xFE30, 0xFE52),   // CJK 兼容形式
        (0xFE68, 0xFE6B),   // CJK 兼容(全角标点补充)
        (0xFF00, 0xFF60),   // 全角 ASCII + 半角片假名(F 类)
        (0xFFE0, 0xFFE6),   // 全角符号
        (0x1F004, 0x1F004), // 麻将(双宽特例)
        (0x1F300, 0x1F5FF), // Misc Symbols and Pictographs
        (0x1F600, 0x1F64F), // Emoticons
        (0x1F680, 0x1F6FF), // Transport
        (0x1F900, 0x1F9FF), // Supplemental Symbols
        (0x1FA70, 0x1FAFF), // Symbols and Pictographs Extended-A
        (0x20000, 0x2A6DF), // CJK 扩展 B
        (0x2A700, 0x2EBEF), // CJK 扩展 C..F
        (0x2F800, 0x2FA1F), // CJK 兼容增补
        (0x30000, 0x323AF), // CJK 扩展 G/H
    ];
    let mut i = 0;
    let n = WIDE_RANGES.len();
    while i < n {
        let (lo, hi) = WIDE_RANGES[i];
        if cp >= lo && cp <= hi {
            return true;
        }
        i += 1;
    }
    false
}

/// 终端列宽查询(唯一权威表)。供 sh 等用户态程序通过动态符号调用,
/// 避免各处手抄 C1 宽度表。返回 1 或 2。
#[no_mangle]
pub extern "C" fn is_wide(cp: u32) -> i32 {
    if char_is_wide(cp) { 2 } else { 1 }
}
