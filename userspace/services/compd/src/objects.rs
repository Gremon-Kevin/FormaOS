// services/compd/src/objects.rs - wire 协议 / buffer / surface / window 对象表
//
// M1: BUFFER_CREATE_SHM -> SURFACE_CREATE/ATTACH/COMMIT -> fb_blit�?
// M2: 真正的合成（z �?+ 矩形 damage + 打包缓冲），再整�?fb_blit 上屏�?
// M3: software cursor�?
// V4: 合成改走 Vulkan（有纹理的四边形 + 2D 管线 + z 序），扫描输出仍是一�?2D 传输�?

use libsystem::api;
use libwire::proto::{buffer, clip, display, err, seat, surface, window, WireHdr};

use libvk::{Device, Image, Instance, TexBuffer, TexPipeline, API_VERSION_1_0,
            FORMAT_B8G8R8A8_UNORM};

/// 引导目标(0=GUI/1=TTY/2=VGA)，来�?fb_info flags bit1..2�?
/// 读不到按 GUI 处理（没�?framebuffer 时提交本来也会失败）�?
fn boot_target() -> u32 {
    let mut info = [0u8; 48];
    if unsafe { api::fb_info(info.as_mut_ptr(), 48) } != 0 {
        return 0;
    }
    (u32::from_le_bytes([info[36], info[37], info[38], info[39]]) >> 1) & 3
}

/// 桌面底色。刻意用各通道相同的中性灰，framebuffer  BGR 还是 RGB 都不
/// 影响它——M2 这一段还没有颜色通道断言
const DESKTOP: u32 = 0x0020_2028;

/// 窗口"稳定"（几何与焦点都没变）时，按客户端报的 SURFACE_DAMAGE 只呈�?
/// 那几个子矩形，而不是每次提交都把整窗（内容 + 标题�?+ 边框 + 阴影�?
/// 重合成一遍�?
///
/// �?`false` 回到旧行为（一次提�?= 一次整窗合成）。改动只影响窗口挂载�?
/// surface；没挂窗口的�?surface 一直按 damage 呈现�?
const DAMAGE_WINDOW_PRESENT: bool = true;

struct Buffer {
    /// 归属于哪个客户端（pid）。`svc:ui` 是共享端口，两个客户端都可能�?
    /// `object=1`，完全正常，对象表必须按 owner 分命名空间，不能全局 id�?
    owner: u32,
    id: u32,
    ptr: *mut u32,
    w: u32,
    h: u32,
    /// 客户端是否声明了 alpha 语义（`format == 2` = ARGB8888）�?
    /// 只有这种 buffer 才按客户�?alpha 裁形/混合；`format == 1`（XRGB�?
    /// 的历史客户端像素�?alpha 位是 0，绝不能当透明处理�?
    argb: bool,
    /// 这块缓冲的 shm cap（`CREATE_SHM` 带过来的那个 fd）。§6.23 的
    /// "客户端缓冲直挂 scanout"要走 `SYS_SCANOUT_BIND(cap)`，所以必须留着；
    /// 以前只映射一次就丢了。
    cap: u32,
    /// §6.28 这块缓冲在 GPU 侧的独立纹理资源 id（`SYS_GBUF` 的 ATTACH）。
    /// 0 = 纯内存缓冲（客户端用 CREATE_SHM，或宿主建不出纹理时的降级）。
    gpu_rid: u32,
}

struct Surface {
    owner: u32,
    id: u32,
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    buffer: Option<u32>,
    /// 合成顺序，CREATE 时递增分配，大者在�?
    z: u32,
    /// `SURFACE_DAMAGE` 累积的待呈现矩形（相�?surface 左上）。None = 整块�?
    /// COMMIT 后清空；客户端可以在一帧里报多块，这里取并集�?
    dmg: Option<(u32, u32, u32, u32)>,
    /// 一帧里客户端报�?*多块**脏矩形（相对 surface 左上，最�?4 块）�?
    /// 只有并集一处是必现的浪费：标签�?+ 内容行两块相距几百行，并集会�?
    /// 中间整片空白也算�?present/blit。Wayland(damage 区域列表)、DWM
    /// (redirection surface �?dirty region) 都是按矩形列表逐块 blit 的�?
    dmg_rects: Vec<(u32, u32, u32, u32)>,
    /// 这个 surface 的客户端报过 DAMAGE�?增量呈现"协议）。只有这类客户端
    /// 的空 COMMIT 才允许整帧跳过；老客户端（画完直�?COMMIT）仍按整块呈现�?
    dmg_capable: bool,
}

/// 两块矩形求交（结果为"落在两者公共部�?的矩形，空则宽高�?0）�?
fn clip_rect(
    a: (u32, u32, u32, u32),
    b: (u32, u32, u32, u32),
) -> (u32, u32, u32, u32) {
    let x0 = a.0.max(b.0);
    let y0 = a.1.max(b.1);
    let x1 = (a.0 + a.2).min(b.0 + b.2);
    let y1 = (a.1 + a.3).min(b.1 + b.3);
    if x1 <= x0 || y1 <= y0 {
        return (x0, y0, 0, 0);
    }
    (x0, y0, x1 - x0, y1 - y0)
}

/// 两块矩形求并
fn union_rect(
    a: Option<(u32, u32, u32, u32)>,
    b: (u32, u32, u32, u32),
) -> Option<(u32, u32, u32, u32)> {
    Some(match a {
        None => b,
        Some((ax, ay, aw, ah)) => {
            let x0 = ax.min(b.0);
            let y0 = ay.min(b.1);
            let x1 = (ax + aw).max(b.0 + b.2);
            let y1 = (ay + ah).max(b.1 + b.3);
            (x0, y0, x1 - x0, y1 - y0)
        }
    })
}

/// 窗口是一个整体，不是一�?surface 加一条单独画的标题栏�?
///
/// 给一�?surface 找到它所属窗口，返回 **(整窗矩形, 内容区矩�?**�?
/// 整窗矩形是重合成单位：标题栏/按钮/边框 + 内容永远在同一帧里一起画�?
/// 内容区矩形是内容的裁剪框（SSD 时去掉标题栏高度），内容不许盖到
/// 标题栏上——这正是"内容是建立在窗口之上"的几何含义�?
/// 1:1 不透明内容直拷：把客户端后备缓冲里�?(sxx,syy,w,h) 逐行搬进目标�?
/// �?(dxx,dyy)。内容像素是应用自己画进备份存储的，1 纹素�?1 像素、不需�?
/// 混合——这里退化成 memcpy（DWM �?redirection surface blit 就是这么干的），
/// 既比逐像素纹理采样快，也不会�?uv 插�?快路径判定带偏�?
///
/// 越界一律返�?`false`（调用方退回纹理采样路径），绝不留空�?
#[allow(clippy::too_many_arguments)]
fn blit_opaque(
    img: &mut Image,
    ptr: *const u32,
    src_stride: usize,
    src_h: usize,
    sxx: usize,
    syy: usize,
    dxx: usize,
    dyy: usize,
    w: usize,
    h: usize,
) -> bool {
    if w == 0 || h == 0 || ptr.is_null() || src_stride == 0 {
        return false;
    }
    let dst_w = img.width as usize;
    let dst_h = img.height as usize;
    if dxx + w > dst_w || dyy + h > dst_h || sxx + w > src_stride || syy + h > src_h {
        return false;
    }
    let src = unsafe { core::slice::from_raw_parts(ptr, src_stride * src_h) };
    let dst = img.pixels_mut();
    for row in 0..h {
        let s = (syy + row) * src_stride + sxx;
        let d = (dyy + row) * dst_w + dxx;
        dst[d..d + w].copy_from_slice(&src[s..s + w]);
    }
    true
}

fn window_rects(
    windows: &[Window],
    owner: u32,
    surf: u32,
) -> Option<((u32, u32, u32, u32), (u32, u32, u32, u32))> {
    let win = windows.iter().find(|w| w.owner == owner && w.surfaces.contains(&surf))?;
    let (x, y, w, h) = (win.x, win.y, win.w, win.h);
    let content = if win.deco == window::deco::SSD {
        let bar = sc(TITLEBAR_H).min(h);
        (x, y + bar, w, h.saturating_sub(bar))
    } else {
        (x, y, w, h)
    };
    Some(((x, y, w, h), content))
}

/// 屏幕尺寸 + 按需增长的上屏打包缓冲（容量 = 最大的一�?damage）�?
struct Scene {
    w: u32,
    h: u32,
    stride: u32,
    pack: Vec<u32>,
}

impl Scene {
    fn ensure(&mut self, len: usize) -> bool {
        if self.pack.len() >= len {
            return true;
        }
        if len > (1 << 23) {
            return false;
        }
        let grow = len - self.pack.len();
        if self.pack.try_reserve_exact(grow).is_err() {
            return false;
        }
        self.pack.resize(len, 0);
        true
    }
}

/// Vulkan 合成状态（V4）。合成不再手写像素循环：每个 surface 一�?
/// 带纹理的四边形，�?libvk �?2D 管线画进离屏 image，最后一�?
/// 拷到打包缓冲�?fb_blit（扫描输出仍然只有一�?2D 传输）�?
struct Vk {
    dev: Device,
    target: Image,
    /// 每个 surface 一 draw；顶点缓冲复用，避免每帧分配
    /// 指针图集：一张 `CURSOR_W × (CURSOR_H*CURSOR_FRAMES)` 的竖排图，帧号
    /// 就是形态（0 箭头、1 I 形）。**不是两套光标**——同一张图、同一套热点
    /// 约定，只是切不同的一帧。
    cursor_sheet: Option<Image>,
    /// XRGB 客户端内容：逐像素覆盖（alpha 位无意义）�?
    tex_pipe: TexPipeline,
    /// ARGB 客户端内容：�?alpha 裁形 + 混合（圆�?半透明窗口）�?
    argb_pipe: TexPipeline,
    plain_pipe: TexPipeline,
    /// 落影像素缓冲（最多 `SHADOW_KEEP` 张，按窗口尺寸就地 resize + 重填）。
    /// 以前是"按尺寸缓存 8 张"，内存 8×3MB 且每换尺寸都要新分配一张。
    shadows: Vec<(u32, u32, Image)>,
    /// 阴影�?alpha 混合管线（源是带 alpha 的黑色渐变）�?
    shadow_pipe: TexPipeline,
    /// 纯色 1×1 纹理缓存（SSD 标题�?分隔�?关闭按钮用），键 = 颜色�?
    solids: Vec<(u32, Image)>,
}

pub static STAT_FILL: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
pub static STAT_DRAW: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
/// 细分计时（ms）：阴影 / 内容 / 装饰（标题栏+外框）。`STAT_DRAW` 是这三者
/// 加上排序等杂项的合计，用来判断优化该往哪儿下手。
pub static STAT_SHD: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
/// 落影纹理**生成**耗时（ms）：缩放时窗口每变一个宽度就重算一张 SDF 图，
/// 这部分算在 `SHD` 里但和"混合上屏"是两回事，单独计一列才看得出该优化哪边。
pub static STAT_SHGEN: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
pub static STAT_CNT: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
pub static STAT_CURSOR: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
pub static STAT_PACK: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
pub static STAT_BLIT: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
/// 拖动整块搬移：命中次数 / 真正生效次数（诊断用，验证搬移有没有真的走到）。
pub static STAT_SHIFT: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
pub static STAT_SHIFT_OK: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
/// 累计收到的 Wire 消息条数（诊断：拖放期间掉到 0 就是客户端根本没提交）。
pub static STAT_RECV: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
/// 累计 `fb_vblank` 询问次数（诊断：卡在显示时钟上时它会冻结）。
pub static STAT_VBASK: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
/// 帧节流：被攒起来的合成次数（诊断"合帧到底有没有生效"）。
pub static STAT_PACE: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
/// 内核显示时钟最近一次的周期序号（诊断：`vb=` 单调递增就说明时钟在走）。
pub static STAT_VB_SEQ: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
/// 累计发出的 `buffer::EV_RELEASE` 条数（buffer 释放闭环的诊断计数）。
pub static STAT_RELEASE: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
/// 硬件光标平面搬位置的次数（诊断：平面上每次移动应当≈0，不进合成记账）。
pub static STAT_PLANE: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
/// 被"更高 z 的不透明窗口完整盖住"而整块跳过的 surface 数（遮挡剔除生效数）。
pub static STAT_OCCL: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
/// 最近一帧里画了几个 surface 四边形（诊断：合成成本 = 窗口数 × 一个 quad）。
pub static STAT_QUADS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
/// 最近一帧呈现矩形的 w/h（诊断：区分"整窗重合�?�?单行 damage"）�?
pub static STAT_LASTW: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
pub static STAT_LASTH: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
/// 指针平面：累计上屏次数与耗时（诊断：移动指针的实际成本，应与窗口数无关）�?
pub static STAT_CP: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
pub static STAT_CP_MS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
/// 拖动缩放期间客户端换缓冲的次数（§6.19 诊断）。
pub static STAT_LIVEBUF: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// 吸附落位过渡：尺寸已经切到目标，位置从 `from` 缓动到 `to`。
#[derive(Clone, Copy)]
struct SnapAnim {
    idx: usize,
    from: (u32, u32),
    to: (u32, u32),
    start: u64,
    dur: u64,
}

/// 合成层（§6.18）：整屏快照 + 逐帧 CPU 交叉淡入。
///
/// 这就是"图层"最小可用形态：一块和扫描输出同尺寸的离屏缓冲，能独立
/// 缓存一整帧画面，再按不透明度叠到当前画面上。有了它，切桌面才能做
/// "旧桌面淡出、新桌面淡入"，而不是只能让窗口滑进去。
///
/// 只存快照、不存"每扇窗一层"：多层缓存要处理失效、内存与合成顺序，
/// 收益是 per-window opacity 和整窗 transform——现在没有需求推着做。
struct Layer {
    /// 整屏像素，行主序，`0x00RRGGBB`（与扫描输出打包格式一致）。
    px: Vec<u32>,
    w: u32,
    h: u32,
    /// 起始时刻与时长（ns）。
    start: u64,
    dur: u64,
    /// 已经叠过多少帧（诊断用）。
    frames: u32,
}

/// 最小化过渡（§6.25）：窗口最后一帧的**局部**快照，按缓动从原矩形缩到
/// 程序坞槽位，alpha 同步从 255 递减到 0。
///
/// 为什么只做"收起来"这一半：收起方向能抓到"窗口还在屏上"的那一帧；还原
/// 方向要抓的是"按下之前窗口的样子"，而那一刻客户端内容还没合成进扫描输出，
/// 拿不到可信快照。没有快照的还原动画只能凭空画一块，比硬切更难看。
///
/// 为什么带一份**底图**：动画帧不能走"整屏重合成"（1G 机型上一帧 120ms，
/// 30fps 根本没戏）。改成：擦掉窗口时抓一张干净底图（只是包围盒那么大），
/// 之后每帧"从底图恢复上一帧那块 + 叠新缩略图"，成本只与缩略图面积相关。
struct ZoomAnim {
    /// 快照像素（`w*h`，行主序，`0x00RRGGBB`）。
    px: Vec<u32>,
    w: u32,
    h: u32,
    /// 起点矩形（窗口原矩形）与终点矩形（程序坞槽），`(x, y, w, h)`。
    from: (i64, i64, u32, u32),
    to: (i64, i64, u32, u32),
    start: u64,
    dur: u64,
    /// 已经叠过多少帧（诊断：`[compd] zoom frame` 打 dw/dh/alpha，证明
    /// 目标矩形真的在缩，而不是"一次画完然后消失"）。
    frames: u32,
    /// 上一帧画过的矩形：这一帧要先把这块从底图恢复，否则缩略图会拖出残影。
    prev: Option<(i64, i64, u32, u32)>,
    /// 干净底图（窗口已经擦掉、缩略图还没叠上去的那一屏），覆盖 `bg_box`。
    bg: Vec<u32>,
    bg_box: (u32, u32, u32, u32),
    /// 上一帧的绘制时刻（ns）：按 33ms 节流，目标 30fps。
    last_ns: u64,
}

pub struct Objects {
    buffers: Vec<Buffer>,
    surfaces: Vec<Surface>,
    windows: Vec<Window>,
    /// 当前工作区（虚拟桌面）下标。窗口带 `ws`，只有等于当前下标的才上屏。
    /// 切换由外壳/compositor 热键发起（`switch_workspace`）。
    ws: u32,
    /// 帧节流（软件 vblank）。`frame_ms = 0` 表示不节流（旧行为）。
    /// 现在没有内核 vblank 时基，这里是**按时间**的合帧：距上一帧不足
    /// `frame_ms` 的 damage 先攒进 `pending`，到点一次性合成。
    /// 帧节流（软件 vblank）。`frame_ns = 0` 表示不节流（旧行为）。
    /// 帧点优先用内核显示时钟（`fb_vblank`）的周期边界：相位由内核锚点
    /// 决定，不会把每帧的合成耗时叠进间隔；内核不提供时钟（旧内核/TTY
    /// 模式）时退化成 `now + frame_ns`。
    frame_ns: u64,
    next_frame_ns: u64,
    /// 内核显示时钟可用（第一次 `fb_vblank` 成功就置位）。
    vblank_ok: bool,
    pending: Option<(u32, u32, u32, u32)>,
    fb_owned: bool,
    /// 引导目标(0=GUI/1=TTY/2=VGA)，来�?fb_info flags bit1..2�?
    /// 只有 GUI 模式由合成器持有显示；TTY/VGA 模式下显示归文本渲染
    /// （内�?console），合成器只登记对象，绝不碰 framebuffer�?
    /// 内核 console,合成器只登记对象,绝不 framebuffer
    boot_target: u32,
    scene: Option<Scene>,
    next_z: u32,
    /// 软件指针位置（屏幕坐标）。None = 还没有鼠标报表，不画
    cursor: Option<(u32, u32)>,
    cursor_prev: Option<(u32, u32)>,
    /// 一次输入排空期间指针的**起始**位置：一轮里可能收到十几条报表，
    /// 只在排空后呈现一次（老位置与新位置并成一个矩形）。以前每来一�?
    /// 报表�?present 一次，鼠标一快就变成"报表�?× 4ms"，指针明显拖尾�?
    cursor_trail: Option<(u32, u32)>,
    /// 本轮有新位置待呈现�?
    cursor_dirty: bool,
    /// 本次呈现不画指针（大跨度位移时先把老位置那块单独擦干净）�?
    hide_cursor: bool,
    /// 指针平面：屏上那 26×26 一块的**底图**（桌�?窗口内容，不含指针）�?
    /// Windows 的硬件光标平面、macOS �?WindowServer 光标层都是这个语义：
    /// 移动指针 = 贴回旧底�?+ 存新底图 + 画指针，只做两次 26×26 拷贝�?
    /// 不重合成任何窗口内容，代价与屏幕内容无关�?
    cursor_bg: Vec<u32>,
    /// 底图对应的屏幕左上角；None = 屏上没有指针�?
    cursor_bg_at: Option<(u32, u32, u32, u32)>,
    /// 底图是否仍然有效：有窗口内容盖过指针那一块就作废（退回重合成）�?
    cursor_bg_valid: bool,
    /// 逐进程的指针形态（owner pid → `proto::seat::cursor` 里的 ARROW/TEXT）。
    /// 客户端用 `seat::SET_CURSOR` 声明；命中窗口的 owner 决定表针长什么样。
    /// 用 Vec 而不是 HashMap：同时活着的 GUI 进程个位数，线性查比哈希便宜。
    cursor_shapes: Vec<(u32, u32)>,
    /// 硬件光标平面状态：0 = 还没试过，1 = 已接管（指针像素由显示控制器画，
    /// 合成器**完全不碰**），2 = 本机没有平面（退回软件 sprite）。
    ///
    /// 这条是跟 Win32/macOS 对齐的分工：应用只声明形态（`seat::SET_CURSOR`），
    /// 系统平面负责把位图画到屏幕上。软件 sprite 是等价兜底——它要存底图、
    /// 贴回、再合成，每次移动两次 26×26 拷贝；平面只是一条 MOVE_CURSOR。
    cursor_plane: u8,
    /// 平面上当前装的是哪种形态（换形态时才重传位图）。
    plane_shape: u32,
    /// 拖动几何变了但还没呈现（等一轮排空结束统一画一次）�?
    drag_dirty: bool,
    /// `FORMA_NO_VK=1`：present 一律走 CPU 兜底（§4.4 的 A/B 开关）。
    force_sw: bool,
    /// 直扫（§4.3）已经打过一行日志：只在进入/离开时各打一次。
    direct_logged: bool,
    /// §6.23：scanout 0 现在指着**客户端缓冲**（真零拷贝）而不是 framebuffer。
    direct_bound: bool,
    /// 绑定的是哪块缓冲（shm cap）。客户端换缓冲（resize）后要重绑。
    direct_cap: u32,
    /// V4：合成走 Vulkan（懒初始化，没屏幕时保持 None）�?
    vk: Option<Vk>,
    /// 当前键盘/焦点窗口 (owner, id)。None = 没有窗口拿焦点�?
    focus: Option<(u32, u32)>,
    /// W-a：进行中的拖动（标题栏移�?/ 边框缩放）�?
    drag: Option<Drag>,
    /// 吸附预览框：拖动窗口时指针贴边/贴角给出的**目标矩形**，画成 2px
    /// 描边（Windows 的半透明填充那版要 alpha 填充，先用描边）。
    /// None = 当前拖动不落在任何吸附区。
    snap_preview: Option<(u32, u32, u32, u32)>,
    /// 拖放落点框：拖动中指针所在的**别的**窗口矩形。和目标窗口自己的
    /// 高亮无关——这是合成器画的"松手就落这里"的提示。
    drag_hover: Option<(u32, u32, u32, u32)>,
    /// 拖放结束后**补一次**重合成：`(矩形, 到点时刻)`。
    ///
    /// 松手那一瞬，落点应用刚收到 `EV_DRAG_OVER(on=0)`，它把提示带撤掉、
    /// 重新光栅、提交；而合成器这边"hover off"的重合成往往在应用新帧之前
    /// 就跑完了，于是屏上留下最后一帧的提示带。这里在松手后 30ms 再补一次，
    /// 采到的就是撤掉提示带之后的那份缓冲。
    repaint_at: Option<((u32, u32, u32, u32), u64)>,
    /// `pending` 里这块 damage 最早是什么时候攒下的（ns，0 = 没有）。
    /// 帧点（`fb_vblank` 给的时间）不可靠时靠它兜底，见 `frame_tick`。
    pending_at: u64,
    /// 吸附落位 / 切桌面滑入的过渡队列（§6.16/§6.17）：尺寸已经切到目标，
    /// **只插值位置**。
    ///
    /// 为什么不插值尺寸：客户端没有"按中间尺寸重排"的能力，每帧改宽高都要
    /// 它重新布局 + 重新提交，一帧一次 CONFIGURE 会把应用打爆；而只动 x/y
    /// 的话它的缓冲一直合法，合成器直接按新位置 blit 就是"滑过去"。
    anims: Vec<SnapAnim>,
    /// 合成层（§6.18）：切桌面期间叠在屏上的旧桌面快照。
    fade: Option<Layer>,
    /// 最小化过渡（§6.25）：收窗口时那块快照往程序坞缩的过程。
    zoom: Option<ZoomAnim>,
    /// 累计叠画帧数（心跳里打 `wf=`，判断淡入到底跑了几帧）。
    fade_frames_total: u32,
    /// 每帧合成用的临时表池（§6.17）：`present_vk` 里 `take` 出去、尾部还回来，
    /// 容量一直留着，稳态下每帧零分配。
    v_surfs: Vec<(u32, u32, u32, u32, *mut u32, u32, bool, u32, (u32, u32, u32, u32), bool, (u32, u32, u32, u32))>,
    v_bars: Vec<(u32, u32, u32, u32, u32, bool)>,
    v_frames: Vec<(u32, u32, u32, u32, u32, u32)>,
    v_clips: Vec<(i32, i32, i32, i32)>,
    v_draw: Vec<(u32, u8, usize)>,
    v_order: Vec<usize>,
    /// W-a 双击判定�?owner, id, 上一次按下时�?ms)�?
    last_press: Option<(u32, u32, u64)>,
    /// 拖动缩放期间要立刻补发给客户端的 `EV_CONFIGURE`（§6.19）：主循环
    /// 每轮输入排空后取一次投递。以前只有松手那一条，拖动期间客户端不知道
    /// 新尺寸，内容要等很久才跟上窗口外框。
    live_conf: Option<(u32, Vec<u8>)>,
    /// 上一次发 `live_conf` 的时刻（ms），用来按 33ms 节流。
    live_conf_ms: u64,
    /// 上一次发出去的尺寸（w,h），尺寸没变就不重复发。
    live_conf_size: (u32, u32),
    /// 正在拖边框改尺寸。为真时不重算落影 SDF，直接拉伸上一张——一张
    /// (w+52)×(h+52) 的图要 ~16ms，逐帧重算就是把缩放手势拖成幻灯片。
    resizing: bool,
    /// 上一帧呈现时每个窗口�?(整窗矩形, 是否聚焦)。几何或焦点变了就整�?
    /// 重合成一次（标题�?边框跟着走）；没变就只呈现内容那块的 damage�?
    /// 内容帧不必每次都把整窗重画一遍（打字的延迟主要就是这块）�?
    presented: Vec<((u32, u32), (u32, u32, u32, u32), bool)>,
    /// 合成统计：次数与累计毫秒（心跳里打出来，用来判断"�?是合成还是输入）�?
    present_n: u32,
    present_ms: u64,
    /// `svc:session` 票：当前票主 pid 与票本体�?KiB ShmRegion cap，只�?
    /// 身份标记）。锁屏窗口必须带这张票且来自票主，见 `lock_ticket_ok`�?
    ticket_pid: Option<u32>,
    ticket_cap: i64,
    /// 系统剪贴板（文本）。跨应用共享，同 Win32 �?`CF_TEXT` / macOS �?
    /// `NSPasteboard`：只有一个槽，谁写谁覆盖�?
    clip: Vec<u8>,
    /// 帧缓冲直写（`SYS_FB_MAP`）：拿到映射后合成目标就是扫描输出本身，
    /// 不再�?pack 缓冲 + fb_blit �?copy_from_user。`fb_direct=false` �?
    /// 退�?离屏 image + 打包 + fb_blit"的老路径（没有映射时的唯一退路）�?
    fb_direct: bool,
    /// 待上屏矩形的并集（屏幕上像素已改、还�?TRANSFER �?GPU 的部分）�?
    flush_pending: Option<(u32, u32, u32, u32)>,
    /// 批处理深度：>0 表示"这一轮会连续改多�?，收尾只付一�?flush 命令�?
    /// 一�?COMMIT 的多�?damage、一次指针移动的"擦旧 + 画新"都靠它合并�?
    batch: u32,
    /// 拖动中的"整块搬移"（damage 搬移）：窗口像素已经在扫描输出里，位移时
    /// 只需在目标缓冲内 `memmove` 一块矩�?+ 重合成腾空的那几条边，不必把
    /// 整窗重新合成一遍。只在下一�?present 生效一次，�?`present_vk`�?
    shift: Option<Shift>,
}

/// 一�?整块搬移"的几何：�?`(ox,oy,w,h)` 这块已合成好的像素搬�?`(nx,ny)`�?
#[derive(Clone, Copy)]
struct Shift {
    owner: u32,
    id: u32,
    ox: u32,
    oy: u32,
    nx: u32,
    ny: u32,
    w: u32,
    h: u32,
}

/// `window::CREATE` 登记的一个窗口（B4 全量）�?
///
/// 窗口是策略对象：几何 / 角色 / 装饰归属 / 状�?/ 分组 / 输出 / z 都在这里�?
/// surface 只是�?`ATTACH_SURFACE` 挂上来的内容。窗口平移带动自己的 surface�?
/// 不再�?M2 那样"平移�?owner 名下全部 surface"（多窗口会串）�?
struct Window {
    owner: u32,
    id: u32,
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    /// §2.5 角色：toplevel/popup/panel/lock/menu/tooltip/notification�?
    role: u32,
    /// popup/menu/tooltip 的父窗口 id�? = 无）�?
    parent: u32,
    /// 任务�?分组相关位（`window::wflags`）�?
    flags: u32,
    /// 实际生效的装饰归属（`window::deco`），可能�?compositor 降级�?
    deco: u32,
    /// 状态位（`window::state`）：FOCUSED 是动态位，其余是持久状态�?
    state: u32,
    /// 分组成员 id�? = 独立窗口）�?
    group: u32,
    /// 输出 id（单输出系统恒为 0）�?
    output: u32,
    /// 浮动几何：最大化/平铺前的位置，`SET_STATE(0)` 用来还原�?
    float_rect: (u32, u32, u32, u32),
    /// 吸附侧别：0 = 未吸附，1 = 左半屏，2 = 右半屏（顶沿吸附记 `MAXIMIZED`）。
    /// 只服务"从贴边状态拖走"：还原尺寸取 `float_rect`，侧别只用于日志与
    /// 以后要加的吸附预览。
    snap: u8,
    /// 所在工作区（虚拟桌面）：窗口只在自己的工作区上屏。新窗口落在创建时的
    /// 当前工作区，切换工作区不动它的归属。
    ws: u32,
    z: u32,
    /// 挂在这个窗口上的 surface id 列表�?
    surfaces: Vec<u32>,
    /// 窗口标题（`SET_TITLE` 原样存的 utf8，只给外壳画任务栏标签）�?
    title: Vec<u8>,
    /// 窗口图标（`SET_ICON` 原样存的图像字节：SVG/PNG）。合成器不解码，
    /// 只是把它跟着窗口列表转给外壳（§11.8）。
    icon: Vec<u8>,
}

/// SSD 标题栏高度（窗口矩形顶部这一段由 compd 画，客户端内容从下面开始）�?
/// 这是**逻辑**高度：屏上画的是 `sc(TITLEBAR_H)`（§4.1 的 scale）。
const TITLEBAR_H: u32 = 28;
/// 边框缩进的命中宽度（像素，从窗口矩形内侧算）�?
const RESIZE_BORDER: u32 = 6;
const MIN_WIN_W: u32 = 160;
const MIN_WIN_H: u32 = 120;

/// 输出缩放（千分数，§4.1）。`FORMA_SCALE=1.5` 就是 1500。
///
/// 分工：**客户端**按 `output::INFO` 读到的同一个值排版、并按 `w*scale`
/// 分配像素缓冲（它自己决定像素，合成器不替它放大）；**合成器**只负责把
/// 自己画的那一层——标题栏、边框、圆角、落影、指针——按 scale 放大。
/// 桌面坐标系仍是物理像素（同 Windows 的"缩放后逻辑分辨率"模式：1920×1080
/// 的屏在 150% 下是 1280×720 的桌面，窗口物理变大）。
static SCALE_MILLI: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(1000);

fn scale_milli() -> u32 {
    SCALE_MILLI.load(core::sync::atomic::Ordering::Relaxed).max(250)
}

/// 逻辑长度 → 屏上像素（四舍五入）。
fn sc(v: u32) -> u32 {
    ((v as u64 * scale_milli() as u64 + 500) / 1000) as u32
}

/// 逻辑长度 → 屏上像素（浮点版，给 SDF/圆角这类连续量用）。
fn sxf(v: f32) -> f32 {
    v * scale_milli() as f32 / 1000.0
}

/// 当前缩放系数（1.0 / 1.25 / 1.5 …）。
fn scf() -> f32 {
    scale_milli() as f32 / 1000.0
}

/// 指针按下落在窗口的哪个拖动区�?
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum DragZone {
    None,
    /// 右上角关闭按钮
    Close,
    /// 关闭按钮左边那颗最小化按钮（收进程序坞）
    Minimize,
    Title,
    /// bit0 左 / bit1 右 / bit2 上 / bit3 下
    Resize(u32),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DragKind {
    Move,
    Resize(u32),
}

/// 一次进行中的拖动（按下时建立，松手结束）�?
#[derive(Clone, Copy)]
struct Drag {
    owner: u32,
    id: u32,
    kind: DragKind,
    /// 按下时的指针位置（屏幕坐标）�?
    grab: (u32, u32),
    /// 按下时的窗口矩形（几何换算的基准，拖动期间**不能**改，否则
    /// `nx = sx + (指针 - grab)` 会逐帧累加，窗口会飘到屏幕外）。
    rect: (u32, u32, u32, u32),
    /// 屏上那块窗口像素**现在**在哪（= 上一帧搬移/合成后的位置）。
    /// 只给 damage 搬移当"源矩形"用；和上面的 `rect` 是两件事。
    pos: (u32, u32, u32, u32),
    moved: bool,
}

/// 指针按下的结果：主循环据此投递焦点变迁 / 关闭请求 / 最小化。
pub enum PressOutcome {
    Focus {
        new: Option<(u32, Vec<u8>)>,
        old: Option<(u32, Vec<u8>)>,
    },
    Close {
        owner: u32,
    },
    /// 点的是标题栏的最小化按钮：窗口收进程序坞，几何留在 `float_rect`。
    Minimize {
        owner: u32,
        id: u32,
    },
}
/// SSD 标题栏配色（focus 用亮一档，�?Workbench �?CSD 标题栏区分开）�?
const BAR_FOCUS: u32 = 0x0038_3842;
const BAR_IDLE: u32 = 0x002C_2C34;
const BAR_RULE: u32 = 0x004A_4A56;
const BAR_CLOSE: u32 = 0x00FF_5F57;
/// 吸附预览框的描边色（比 BAR_RULE 亮一档，压在深色壁纸上要看得见）。
const SNAP_ACCENT: u32 = 0x005C_8FD6;
/// 拖放落点框：绿松石（和吸附的蓝区分开——前者是"窗要变形"，后者是
/// "内容要落到这扇窗里"）。
const DND_ACCENT: u32 = 0x0022_C08A;
/// 最小化按钮：关闭按钮左边那颗，暗黄（`#E0A83C` 风格）
const BAR_MIN: u32 = 0x00E0_A83C;

/// 指针�?*矢量图形**，不是字符点阵：热点�?(0,0) 的箭头多边形，启动时
/// 用有符号距离场（SDF）做解析抗锯齿光栅化成纹理：黑填充�?px 近白描边
/// �?F1F3F6，不是纯白）、右�?4.5px 羽化落影。换指针只需要换这条路径�?
/// 不用重画一张点阵图�?
const CURSOR_W: u32 = 26;
const CURSOR_H: u32 = 26;
/// 指针图集的帧数：一帧一个形态，帧号 = `proto::seat::cursor` 的常量。
///
/// 这里曾经写死 2（"0 箭头、1 I 形"），而 `CURSOR_SVG` 已经扩到
/// `CURSOR_COUNT`（17）个形态：图集只上传了前两帧，贴图时又把形态号
/// `min(FRAMES-1)` 夹到 1 —— 于是**任何非箭头形态都画成 I 形光标**
/// （文件列表行声明了手形，屏幕上却是一根竖线）。帧数必须跟形态表一致。
const CURSOR_FRAMES: u32 = CURSOR_COUNT;
/// 白边宽度�?px 级别。旧值是 1.4px，在小字号下显得糊成一圈粗线�?
const CURSOR_STROKE: f32 = 1.05;
/// 落影偏移：右下，稍微拉开，让阴影从箭身下面透出来�?
/// 上一�?(2.6,3.2) �?26px 的指针上显得"影子离身太远、太夸张"，收�?1px 级；
/// 再收到亚像素级：26px 指针上肉眼只该看到一圈极薄的分离，不该像"墨团"�?
const CURSOR_SHADOW_OFF: (f32, f32) = (0.7, 0.9);
/// 落影羽化半径（像素）：贴着身走一圈的软过渡，不要摊出去一大片�?
const CURSOR_SHADOW_R: f32 = 1.5;
/// 落影不透明度：纯黑 0.13，只在暗色桌面上做一点点分离，不�?墨团"�?
const CURSOR_SHADOW_A: f32 = 0.13;
/// 白边不是纯白�?FFFFFF 在纯黑上过曝、在浅色上又消失）：偏冷一点的 #F1F3F6�?
const CURSOR_EDGE: u32 = 0x00F1_F3F6;
const CURSOR_PATH: [(f32, f32); 7] = [
    (0.0, 0.0),
    (0.0, 14.0),
    (3.6, 10.9),
    (5.6, 15.4),
    (8.2, 14.2),
    (6.3, 9.9),
    (10.4, 9.6),
];

/// 点到线段距离�?
fn seg_dist(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let (dx, dy) = (bx - ax, by - ay);
    let len2 = dx * dx + dy * dy;
    let t = if len2 <= f32::EPSILON {
        0.0
    } else {
        (((px - ax) * dx + (py - ay) * dy) / len2).clamp(0.0, 1.0)
    };
    let (cx, cy) = (ax + t * dx, ay + t * dy);
    let (ex, ey) = (px - cx, py - cy);
    (ex * ex + ey * ey).sqrt()
}

/// 奇偶规则点在多边形内�?
fn in_poly(px: f32, py: f32, path: &[(f32, f32)]) -> bool {
    let mut inside = false;
    let n = path.len();
    let mut j = n - 1;
    for i in 0..n {
        let (xi, yi) = path[i];
        let (xj, yj) = path[j];
        if (yi > py) != (yj > py) {
            let x = (xj - xi) * (py - yi) / (yj - yi) + xi;
            if px < x {
                inside = !inside;
            }
        }
        j = i;
    }
    inside
}

/// 到多边形边界的最短距离�?
fn poly_edge_dist(px: f32, py: f32, path: &[(f32, f32)]) -> f32 {
    let mut best = f32::MAX;
    let n = path.len();
    let mut j = n - 1;
    for i in 0..n {
        let d = seg_dist(px, py, path[j].0, path[j].1, path[i].0, path[i].1);
        if d < best {
            best = d;
        }
        j = i;
    }
    best
}

/// 有符号距离：多边形内为负，外为正。光标只�?7 个顶点，直接 SDF 求值即可�?
fn poly_sdf(px: f32, py: f32, path: &[(f32, f32)]) -> f32 {
    let d = poly_edge_dist(px, py, path);
    if in_poly(px, py, path) { -d } else { d }
}

/// 一�?texel 的最�?ARGB：用**有符号距离场**做解析抗锯齿，不再靠 4×4 点采�?
/// 投票（旧做法�?1px 白边上只�?16 级灰度，放大看就是台阶）�?
///
/// 分层（从下到上）：柔和落�?�?黑色填充 �?1px 近白描边�?
/// 落影用距离场羽化（半�?4.5px、alpha 0.38），不是把剪影硬�?2px�?
fn cursor_texel(x: u32, y: u32) -> u32 {
    // 物理 texel → 逻辑坐标（SDF 是在 26×26 的逻辑画布上定义的），
    // 距离再乘回 scale：抗锯齿带宽就还是 1 物理像素（§4.1）。
    let k = scf();
    let px = (x as f32 + 0.5) / k;
    let py = (y as f32 + 0.5) / k;
    let stroke = CURSOR_STROKE * k;
    let shadow_r = CURSOR_SHADOW_R * k;
    let d = poly_sdf(px, py, &CURSOR_PATH) * k;

    // 填充覆盖率：SDF �?1px 内线性过渡�?
    let fill_cov = (0.5 - d).clamp(0.0, 1.0);
    // 描边带：�?d = -STROKE/2 为中心、半�?STROKE/2 + 0.35（外沿略微出界）�?
    let band = (d + stroke * 0.5).abs();
    let stroke_cov = (stroke * 0.5 + 0.35 - band).clamp(0.0, 1.0);
    // 描边覆盖的那部分从填充里扣掉，避免两层叠�?更白一�?�?
    let fill_only = (fill_cov - stroke_cov).max(0.0);

    // 落影：偏移后的剪�?+ 向外二次衰减（视觉上接近高斯）�?
    let s = poly_sdf(px - CURSOR_SHADOW_OFF.0, py - CURSOR_SHADOW_OFF.1, &CURSOR_PATH) * k;
    let shadow_cov = if s <= 0.0 {
        1.0
    } else {
        let t = (1.0 - s / shadow_r).max(0.0);
        t * t
    } * CURSOR_SHADOW_A;

    // 基点覆盖 = 填充 �?描边（二者在边界处有 1px 交叠）�?
    let base_a = (fill_only + stroke_cov).clamp(0.0, 1.0);
    // 底下透出来的那部分才显示落影�?
    let shadow_vis = shadow_cov * (1.0 - base_a);
    let total_a = (base_a + shadow_vis).clamp(0.0, 1.0);
    if total_a <= 0.004 {
        return 0;
    }
    // 非预�?ARGB：黑填充/近白描边 + 黑色落影�?
    let edge_mix = if base_a > 0.0 { stroke_cov / base_a } else { 0.0 };
    let er = ((CURSOR_EDGE >> 16) & 0xFF) as f32;
    let eg = ((CURSOR_EDGE >> 8) & 0xFF) as f32;
    let eb = (CURSOR_EDGE & 0xFF) as f32;
    let r = (er * edge_mix * base_a) / total_a;
    let g = (eg * edge_mix * base_a) / total_a;
    let b = (eb * edge_mix * base_a) / total_a;
    let a = (255.0 * total_a).round().clamp(0.0, 255.0) as u32;
    let ri = r.round().clamp(0.0, 255.0) as u32;
    let gi = g.round().clamp(0.0, 255.0) as u32;
    let bi = b.round().clamp(0.0, 255.0) as u32;
    (a << 24) | (ri << 16) | (gi << 8) | bi
}

/// 矩形有符号距离（正=在矩形外，负=在内）。`c*` 是中心，`h*` 是半宽半高。
fn rect_sdf(px: f32, py: f32, cx: f32, cy: f32, hx: f32, hy: f32) -> f32 {
    let dx = (px - cx).abs() - hx;
    let dy = (py - cy).abs() - hy;
    let ax = dx.max(0.0);
    let ay = dy.max(0.0);
    (ax * ax + ay * ay).sqrt() + dx.max(dy).min(0.0)
}

/// 文本指针（I-beam）的距离场：中间竖线 + 上下两条横杠，三者并集（取 min）。
/// 26×26 画布上居中：竖线 x∈[12.0,14.0]、y∈[5.0,21.0]；横杠 x∈[8.0,18.0]、
/// 高 2px，分别贴 y=5 与 y=21（让竖线两端各探出 1px，像真 I-beam 的衬线）。
fn ibeam_sdf(px: f32, py: f32) -> f32 {
    rect_sdf(px, py, 13.0, 13.0, 1.0, 8.0)
        .min(rect_sdf(px, py, 13.0, 5.0, 5.0, 1.0))
        .min(rect_sdf(px, py, 13.0, 21.0, 5.0, 1.0))
}

/// I-beam 的 texel：与 `cursor_texel` 同一套"黑填充 + 近白细边 + 极薄落影"
/// 配方（这里的混合数学是那份实现的复制——指针是冻结的美术，不共享
/// 中间状态比共享一段半透明混合更不容易互相带坏）。
fn ibeam_texel(x: u32, y: u32) -> u32 {
    let k = scf();
    let px = (x as f32 + 0.5) / k;
    let py = (y as f32 + 0.5) / k;
    let stroke = CURSOR_STROKE * k;
    let shadow_r = CURSOR_SHADOW_R * k;
    let d = ibeam_sdf(px, py) * k;
    let fill_cov = (0.5 - d).clamp(0.0, 1.0);
    let band = (d + stroke * 0.5).abs();
    let stroke_cov = (stroke * 0.5 + 0.35 - band).clamp(0.0, 1.0);
    let fill_only = (fill_cov - stroke_cov).max(0.0);
    let s = ibeam_sdf(px - CURSOR_SHADOW_OFF.0, py - CURSOR_SHADOW_OFF.1) * k;
    let shadow_cov = if s <= 0.0 {
        1.0
    } else {
        let t = (1.0 - s / shadow_r).max(0.0);
        t * t
    } * CURSOR_SHADOW_A;
    let base_a = (fill_only + stroke_cov).clamp(0.0, 1.0);
    let shadow_vis = shadow_cov * (1.0 - base_a);
    let total_a = (base_a + shadow_vis).clamp(0.0, 1.0);
    if total_a <= 0.004 {
        return 0;
    }
    let edge_mix = if base_a > 0.0 { stroke_cov / base_a } else { 0.0 };
    let er = ((CURSOR_EDGE >> 16) & 0xFF) as f32;
    let eg = ((CURSOR_EDGE >> 8) & 0xFF) as f32;
    let eb = (CURSOR_EDGE & 0xFF) as f32;
    let r = (er * edge_mix * base_a) / total_a;
    let g = (eg * edge_mix * base_a) / total_a;
    let b = (eb * edge_mix * base_a) / total_a;
    let a = (255.0 * total_a).round().clamp(0.0, 255.0) as u32;
    let ri = r.round().clamp(0.0, 255.0) as u32;
    let gi = g.round().clamp(0.0, 255.0) as u32;
    let bi = b.round().clamp(0.0, 255.0) as u32;
    (a << 24) | (ri << 16) | (gi << 8) | bi
}

/// 形态常量直接用协议值（`proto::seat::cursor`）。这里保留旧的短名是因为
/// 下面几十处引用都是"箭头/I 形"，改成长名只会让 diff 变噪声。
const CURSOR_ARROW: u32 = seat::cursor::ARROW;
const CURSOR_TEXT: u32 = seat::cursor::TEXT;
const CURSOR_CROSSHAIR: u32 = seat::cursor::CROSSHAIR;
const CURSOR_POINTING_HAND: u32 = seat::cursor::POINTING_HAND;
const CURSOR_OPEN_HAND: u32 = seat::cursor::OPEN_HAND;
const CURSOR_GRABBING_HAND: u32 = seat::cursor::GRABBING_HAND;
const CURSOR_NOT_ALLOWED: u32 = seat::cursor::NOT_ALLOWED;
const CURSOR_RESIZE_H: u32 = seat::cursor::RESIZE_H;
const CURSOR_RESIZE_V: u32 = seat::cursor::RESIZE_V;
const CURSOR_RESIZE_NWSE: u32 = seat::cursor::RESIZE_NWSE;
const CURSOR_RESIZE_NESW: u32 = seat::cursor::RESIZE_NESW;
const CURSOR_MOVE: u32 = seat::cursor::MOVE;
const CURSOR_WAIT: u32 = seat::cursor::WAIT;
const CURSOR_HELP: u32 = seat::cursor::HELP;
const CURSOR_COPY: u32 = seat::cursor::COPY;
const CURSOR_CONTEXT_MENU: u32 = seat::cursor::CONTEXT_MENU;
const CURSOR_VERTICAL_TEXT: u32 = seat::cursor::VERTICAL_TEXT;
const CURSOR_COUNT: u32 = seat::cursor::COUNT;

// 指针美术是**素材**（SVG，与图标同一套管线）：每种形态一张，启动时用 resvg
// 一次性光栅化成 26×26 的 0xAARRGGBB。缺素材或解析失败只影响那一张，退回
// 下面那套 SDF 现算（SDF 只有箭头/I 形两种，其余形态退成箭头）。
//
// 表的下标**就是协议值**，所以 `set_cursor_shape` 收什么都直接查表，不用 map。
const CURSOR_SVG: [&[u8]; CURSOR_COUNT as usize] = [
    include_bytes!("../assets/cursor/arrow.svg"),
    include_bytes!("../assets/cursor/ibeam.svg"),
    include_bytes!("../assets/cursor/crosshair.svg"),
    include_bytes!("../assets/cursor/pointing_hand.svg"),
    include_bytes!("../assets/cursor/open_hand.svg"),
    include_bytes!("../assets/cursor/grabbing_hand.svg"),
    include_bytes!("../assets/cursor/not_allowed.svg"),
    include_bytes!("../assets/cursor/resize_h.svg"),
    include_bytes!("../assets/cursor/resize_v.svg"),
    include_bytes!("../assets/cursor/resize_nwse.svg"),
    include_bytes!("../assets/cursor/resize_nesw.svg"),
    include_bytes!("../assets/cursor/move.svg"),
    include_bytes!("../assets/cursor/wait.svg"),
    include_bytes!("../assets/cursor/help.svg"),
    include_bytes!("../assets/cursor/copy.svg"),
    include_bytes!("../assets/cursor/context_menu.svg"),
    include_bytes!("../assets/cursor/vertical_text.svg"),
];

/// 每种形态的热点（**逻辑** 26×26 坐标，`cursor_hot` 再按 scale 放大）。
///
/// 与 Win32 `IDC_*` 的约定一致：箭头类贴左上角、I 形/十字/缩放类贴正中心、
/// 手形贴指尖。热点决定"指针坐标指向纹理的哪一点"，也决定软件路径要把
/// 整块往哪挪（见 `cursor_box`）。
const CURSOR_HOT: [(f32, f32); CURSOR_COUNT as usize] = [
    (0.0, 0.0),   // ARROW
    (13.0, 13.0), // TEXT
    (13.0, 13.0), // CROSSHAIR
    (8.4, 2.6),   // POINTING_HAND（指尖）
    (13.0, 7.0),  // OPEN_HAND（掌心上沿）
    (13.0, 7.0),  // GRABBING_HAND
    (13.0, 13.0), // NOT_ALLOWED
    (13.0, 13.0), // RESIZE_H
    (13.0, 13.0), // RESIZE_V
    (13.0, 13.0), // RESIZE_NWSE
    (13.0, 13.0), // RESIZE_NESW
    (13.0, 13.0), // MOVE
    (13.0, 13.0), // WAIT
    (0.0, 0.0),   // HELP（指尖与箭头同一处）
    (0.0, 0.0),   // COPY
    (0.0, 0.0),   // CONTEXT_MENU
    (13.0, 13.0), // VERTICAL_TEXT
];

static CURSOR_ART: std::sync::OnceLock<Vec<Option<Vec<u32>>>> = std::sync::OnceLock::new();

/// SVG → 26×26 `0xAARRGGBB`（合成器的 `bgr=true` 字节序，即 B,G,R,A）。
///
/// tiny-skia 的 `Pixmap` 是**预乘 RGBA**，这里逐像素反预乘后打包成
/// `0xAARRGGBB`。整帧只有 676 个像素，启动时算一次，不值得再优化。
fn rasterize_cursor(svg: &[u8], w: u32, h: u32) -> Option<Vec<u32>> {
    let opt = usvg::Options::default();
    let tree = usvg::Tree::from_data(svg, &opt).ok()?;
    let mut pixmap = tiny_skia::Pixmap::new(w, h)?;
    let size = tree.size();
    let ts = tiny_skia::Transform::from_scale(
        w as f32 / size.width().max(1.0),
        h as f32 / size.height().max(1.0),
    );
    resvg::render(&tree, ts, &mut pixmap.as_mut());
    let mut out = vec![0u32; (w * h) as usize];
    for (i, px) in pixmap.data().chunks_exact(4).enumerate() {
        let (r, g, b, a) = (px[0] as u32, px[1] as u32, px[2] as u32, px[3] as u32);
        if a == 0 {
            continue;
        }
        // 反预乘：素材边缘的抗锯齿 alpha 要在合成时按覆盖率重新混。
        let un = |c: u32| ((c * 255 + a / 2) / a).min(255);
        out[i] = (a << 24) | (un(r) << 16) | (un(g) << 8) | un(b);
    }
    Some(out)
}

/// 指针画布尺寸（物理像素）：逻辑 26×26 按 scale 放大。素材是 SVG，
/// 直接按物理尺寸光栅化，放大后仍是矢量清晰度（§4.1）。
fn cw() -> u32 {
    sc(CURSOR_W).max(1)
}
fn ch() -> u32 {
    sc(CURSOR_H).max(1)
}

fn cursor_art() -> &'static [Option<Vec<u32>>] {
    CURSOR_ART.get_or_init(|| {
        let (w, h) = (cw(), ch());
        let mut out: Vec<Option<Vec<u32>>> = Vec::with_capacity(CURSOR_COUNT as usize);
        for svg in CURSOR_SVG.iter() {
            out.push(rasterize_cursor(svg, w, h));
        }
        // 缺素材的形态退到 SDF 能画的两种（箭头/I 形），其余形态再退箭头。
        let arrow_ok = out[CURSOR_ARROW as usize].is_some();
        let mut extra = 0usize;
        eprintln!(
            "[compd] cursor art {}/{} svg ({w}x{h}) fallback=arrow:{},",
            out.iter().filter(|a| a.is_some()).count(),
            CURSOR_COUNT,
            if arrow_ok { "svg" } else { "sdf" }
        );
        for i in 0..CURSOR_COUNT as usize {
            if out[i].is_some() {
                continue;
            }
            let filled = match i as u32 {
                CURSOR_TEXT | CURSOR_VERTICAL_TEXT => {
                    let mut px = vec![0u32; (w * h) as usize];
                    for y in 0..h {
                        for x in 0..w {
                            px[(y * w + x) as usize] = ibeam_texel(x, y);
                        }
                    }
                    px
                }
                CURSOR_ARROW => {
                    let mut px = vec![0u32; (w * h) as usize];
                    for y in 0..h {
                        for x in 0..w {
                            px[(y * w + x) as usize] = cursor_texel(x, y);
                        }
                    }
                    px
                }
                _ => continue,
            };
            out[i] = Some(filled);
            extra += 1;
        }
        if extra != 0 {
            eprintln!("[compd] cursor art {extra} shape(s) fell back to sdf");
        }
        out
    })
}

/// 某种形态的热点（物理像素）。
fn cursor_hot(shape: u32) -> (u32, u32) {
    let (lx, ly) = CURSOR_HOT[(shape as usize).min(CURSOR_HOT.len() - 1)];
    ((lx * scf()).round() as u32, (ly * scf()).round() as u32)
}

/// 未知形态一律当箭头：老客户端只会发 0/1，新客户端发到 COUNT 以内的都认。
fn cursor_norm(shape: u32) -> u32 {
    if shape < CURSOR_COUNT {
        shape
    } else {
        CURSOR_ARROW
    }
}

/// resize 带的位掩码（1 左 / 2 右 / 4 上 / 8 下，与 `drag_zone` 同一套）→ 形态。
///
/// 对角要按"哪两个方向同时命中"判：左+上 与 右+下 是 `\`（NWSE），
/// 右+上 与 左+下 是 `/`（NESW）。只剩一个方向时退成对应的单向双箭头。
fn resize_cursor(edges: u32) -> u32 {
    const L: u32 = 1;
    const R: u32 = 2;
    const T: u32 = 4;
    const B: u32 = 8;
    if edges == (L | T) || edges == (R | B) {
        CURSOR_RESIZE_NWSE
    } else if edges == (R | T) || edges == (L | B) {
        CURSOR_RESIZE_NESW
    } else if edges & (L | R) != 0 {
        CURSOR_RESIZE_H
    } else if edges & (T | B) != 0 {
        CURSOR_RESIZE_V
    } else {
        CURSOR_ARROW
    }
}

/// 某种形态的 texel（CPU 指针平面与纹理生成共用同一份源）。
///
/// 先取素材像素；没有素材（或素材在这一点全透明以外还有大洞说明解析失败）
/// 就退回 SDF 现算——指针是"必须有"的东西，不能因为少一张图就消失。
fn cursor_texel_of(shape: u32, x: u32, y: u32) -> u32 {
    let shape = cursor_norm(shape);
    let (w, h) = (cw(), ch());
    if x < w && y < h {
        if let Some(art) = cursor_art().get(shape as usize).and_then(|a| a.as_ref()) {
            return art[(y * w + x) as usize];
        }
    }
    if shape == CURSOR_TEXT || shape == CURSOR_VERTICAL_TEXT {
        ibeam_texel(x, y)
    } else {
        cursor_texel(x, y)
    }
}

// ===== 窗口阴影（V5 合成语义�?====//
// 阴影不画装饰、不读客户端像素：形状只来自窗口矩形 + 固定圆角，服务器
// 只做一�?alpha 贴图（黑�?+ 高斯样模糊）在窗口下面混一次。窗口平移时
// 阴影贴图跟着 quad 走，只有尺寸变了才重算（缓存�?w,h 键）�?
//
// 为什么不做“从 surface alpha 生成阴影”：那是客户端内容自己的 alpha�?
// 半透明窗口的阴影会变成内容轮廓的复制品；Aqua 的窗口阴影也是窗口形状，
// 不是内容形状。圆角同理：内容 alpha �?alpha_cut 负责裁形，阴影用窗口
// 圆角，两者独立�?
const SHADOW_PAD: u32 = 26;
const SHADOW_DROP: i32 = 7;
const SHADOW_ALPHA: u32 = 0xA0;
/// 羽化宽度（像素）：从窗口边缘往外衰减到 0 的距离。直接用 SDF 做衰减，
/// 不做盒式模糊——半径可预期、成�?O(像素)，不会因为模糊核变大而变慢�?
const SHADOW_FEATHER: f32 = 18.0;
const SHADOW_RADIUS: f32 = 10.0;
/// 落影缓冲最多留几张。命中就零成本复用；没命中就地 resize 重填（~0.5ms），
/// 所以不必像以前那样按尺寸留 8 张。
const SHADOW_KEEP: usize = 4;

/// 一维 alpha 查表：sdf 以 1/4 像素量化到 `[0, feather]`。
///
/// `t^2.5` 里的 `sqrt` 在 TCG 下很贵，一张 `(w+52)×(h+52)` 的落影是百万像素，
/// 逐像素算就是十几毫秒。量化到 1/4 像素后误差不超过两三级 alpha，羽化区
/// 完全看不出来。
///
/// 表长按**最大缩放**（200%）预留：`feather` 是运行时按 scale 放大的（§4.1），
/// 表本身每帧重填一次也就几百次乘方，可以忽略。
const SHADOW_LUT_MAX: usize = (SHADOW_FEATHER as usize) * 2 * 4 + 1;

fn shadow_lut(feather: f32) -> [u32; SHADOW_LUT_MAX] {
    let mut t = [0u32; SHADOW_LUT_MAX];
    for (i, slot) in t.iter_mut().enumerate() {
        let sdf = i as f32 * 0.25;
        let k = (1.0 - sdf / feather).max(0.0);
        *slot = (SHADOW_ALPHA as f32 * k * k * k.sqrt()) as u32;
    }
    t
}

#[inline]
fn shadow_alpha(lut: &[u32; SHADOW_LUT_MAX], sdf: f32, feather: f32) -> u32 {
    if sdf <= 0.0 {
        return SHADOW_ALPHA;
    }
    if sdf >= feather {
        return 0;
    }
    lut[(sdf * 4.0) as usize]
}

/// 按 `bw x bh` 的窗口把落影 SDF 填进 `img`（img 尺寸 = 窗口 + 四周 PAD）。
///
/// 生成按**可分离性**写：圆角矩形的 SDF 在窗口竖直中段退化成 `qx - r`
/// （只跟 x 有关），在水平中段退化成 `qy - r`（只跟 y 有关），只有四个角上
/// 才真的要开方。于是每行要么整段 memcpy 一条预先算好的列 profile，要么
/// 中段整段 fill、只在两端十几列上逐像素开方——`sqrt` 从百万次降到几千次，
/// `t^2.5` 也换成 1/4 像素量化的查表。实测填一张 1032×700 从 16ms 降到 0~1ms。
fn fill_shadow(img: &mut Image, bw: u32, bh: u32) {
    let sw = img.width;
    let sh = img.height;
    // 装饰层按 scale 放大（§4.1）：圆角、羽化、PAD 都是**物理**像素了。
    let pad = sc(SHADOW_PAD);
    let r = sxf(SHADOW_RADIUS);
    let feather = sxf(SHADOW_FEATHER);
    // 圆角矩形 SDF（以窗口中心为原点），sdf <= 0 在窗口内。
    let hw = bw as f32 * 0.5;
    let hh = bh as f32 * 0.5;
    let cx = sw as f32 * 0.5;
    let cy = sh as f32 * 0.5;
    let core_w = hw - r;
    let core_h = hh - r;
    let lut = shadow_lut(feather);
    // qx <= 0（列落在窗口水平中段）的列区间，只有这些列能用行常数填。
    let mid0 = (pad + r as u32).min(sw) as usize;
    let mid1 = (pad + bw).saturating_sub(r as u32).min(sw) as usize;
    {
        // 列 profile：竖直中段每一行都是同一条
        let mut line: Vec<u32> = Vec::with_capacity(sw as usize);
        line.resize(sw as usize, 0u32);
        for (col, slot) in line.iter_mut().enumerate() {
            let pxx = col as f32 + 0.5 - cx;
            let qx = pxx.abs() - core_w;
            *slot = shadow_alpha(&lut, qx - r, feather) << 24;
        }
        let px = img.pixels_mut();
        for row in 0..sh as usize {
            let base = row * sw as usize;
            let py = row as f32 + 0.5 - cy;
            let qy = py.abs() - core_h;
            // 竖直中段：sdf 与 y 无关，整行就是那条 profile
            if qy <= 0.0 {
                px[base..base + sw as usize].copy_from_slice(&line);
                continue;
            }
            let fill = shadow_alpha(&lut, qy - r, feather) << 24;
            if mid1 > mid0 {
                px[base + mid0..base + mid1].fill(fill);
            }
            // 两端（含四个圆角）：qx 可能已经进到窗口里（|qx| < r 的圆角带），
            // 所以这里不能用 sqrt(qx²+qy²)，要按原式：只有两侧都 > 0 才是真圆角，
            // 否则距离退化成"垂直/水平的一条边"。行数只有 PAD，开方次数可忽略。
            for col in 0..mid0 {
                let pxx = col as f32 + 0.5 - cx;
                let qx = pxx.abs() - core_w;
                let mx = qx.max(0.0);
                let my = qy.max(0.0);
                let sdf = (mx * mx + my * my).sqrt() + qx.max(qy).min(0.0) - r;
                px[base + col] = shadow_alpha(&lut, sdf, feather) << 24;
            }
            for col in mid1..sw as usize {
                let pxx = col as f32 + 0.5 - cx;
                let qx = pxx.abs() - core_w;
                let mx = qx.max(0.0);
                let my = qy.max(0.0);
                let sdf = (mx * mx + my * my).sqrt() + qx.max(qy).min(0.0) - r;
                px[base + col] = shadow_alpha(&lut, sdf, feather) << 24;
            }
        }
    }
}

/// 保证缓冲区里有 `(bw, bh)` 这一张落影，返回它。
///
/// **最多留 `SHADOW_KEEP` 张**（面板 / dock / 各窗口）。命中直接复用；没命中就把
/// 最旧那张**就地改尺寸再重填**——`resize_uninit` 不清零，且新缓冲一次性把容量
/// 顶到"整屏 + PAD"，之后任何窗口尺寸都只是改 `width/height`：既不重新分配，
/// 也不再为零页付一遍十几毫秒（§6.20.5）。
fn ensure_shadow<'a>(
    dev: &Device,
    cache: &'a mut Vec<(u32, u32, Image)>,
    bw: u32,
    bh: u32,
    screen: (u32, u32),
) -> Option<&'a Image> {
    if let Some(i) = cache.iter().position(|t| t.0 == bw && t.1 == bh) {
        let e = cache.remove(i);
        cache.push(e); // 挪到末尾 = 最近使用
        return cache.last().map(|t| &t.2);
    }
    let sw = bw.checked_add(sc(SHADOW_PAD) * 2)?;
    let sh = bh.checked_add(sc(SHADOW_PAD) * 2)?;
    if sw == 0 || sh == 0 || sw > 4096 || sh > 4096 {
        return None;
    }
    let t0 = crate::now_ms();
    let mut reused = false;
    let mut img = if cache.len() >= SHADOW_KEEP {
        let (_, _, mut old) = cache.remove(0);
        reused = old.resize_uninit(sw, sh);
        if reused {
            old
        } else {
            alloc_shadow(dev, sw, sh, screen)?
        }
    } else {
        alloc_shadow(dev, sw, sh, screen)?
    };
    fill_shadow(&mut img, bw, bh);
    cache.push((bw, bh, img));
    println!(
        "[compd] shadow texture {bw}x{bh} -> {sw}x{sh} in {}ms (reuse={reused})",
        crate::now_ms().saturating_sub(t0)
    );
    cache.last().map(|t| &t.2)
}

/// 新开一张落影缓冲：容量一次顶到"整屏 + 两侧 PAD"，**不清零**，
/// 只有真正写到的那块区域才会落页。
fn shadow_buffer(dev: &Device, sw: u32, sh: u32, screen: (u32, u32)) -> Option<Image> {
    let mut img = dev.create_image(1, 1, FORMAT_B8G8R8A8_UNORM).ok()?;
    let cw = screen.0.saturating_add(sc(SHADOW_PAD) * 2).max(sw);
    let ch = screen.1.saturating_add(sc(SHADOW_PAD) * 2).max(sh);
    if !img.resize_uninit(cw, ch) {
        return None;
    }
    if !img.resize_uninit(sw, sh) {
        return None;
    }
    Some(img)
}

/// 给某张落影取缓冲：容量一次顶到"整屏 + PAD"（之后任何窗口尺寸都只是改
/// `width/height`），**不清零**——填的那一遍会把每个像素都写掉。
fn alloc_shadow(dev: &Device, sw: u32, sh: u32, screen: (u32, u32)) -> Option<Image> {
    let mut img = dev.create_image(1, 1, FORMAT_B8G8R8A8_UNORM).ok()?;
    let cw = screen.0.saturating_add(sc(SHADOW_PAD) * 2).max(sw);
    let ch = screen.1.saturating_add(sc(SHADOW_PAD) * 2).max(sh);
    if !img.resize_uninit(cw, ch) {
        return None;
    }
    if !img.resize_uninit(sw, sh) {
        return None;
    }
    Some(img)
}

/// 矩形 `a` �?`b` 的交集，空则 None�?
/// 取（必要时生成）一�?1×1 纯色纹理（SSD 标题栏用）�?
fn solid_for<'a>(dev: &Device, cache: &'a mut Vec<(u32, Image)>, color: u32) -> Option<&'a Image> {
    if let Some(i) = cache.iter().position(|t| t.0 == color) {
        return Some(&cache[i].1);
    }
    let mut img = dev.create_image(1, 1, FORMAT_B8G8R8A8_UNORM).ok()?;
    img.pixels_mut()[0] = color | 0xFF00_0000;
    cache.push((color, img));
    cache.last().map(|t| &t.1)
}

impl Objects {
    pub fn new(ticket_cap: i64) -> Self {
        // §4.1 输出缩放：`FORMA_SCALE=1.5` 或 `150` 都读。整机会在
        // `output::INFO` 里把同一个值告诉客户端，装饰与指针也按它放大。
        let sm = std::env::var("FORMA_SCALE")
            .ok()
            .and_then(|v| {
                let v = v.trim_end_matches('%');
                v.parse::<f32>().ok().map(|f| {
                    // 带小数点的当倍数（1.5），整数当百分数（150）。
                    if v.contains('.') {
                        (f * 1000.0) as u32
                    } else if f <= 4.0 {
                        (f * 1000.0) as u32
                    } else {
                        f as u32
                    }
                })
            })
            .filter(|v| (500..=3000).contains(v))
            .unwrap_or(1000);
        SCALE_MILLI.store(sm, core::sync::atomic::Ordering::Relaxed);
        Objects {
            buffers: Vec::new(),
            surfaces: Vec::new(),
            windows: Vec::new(),
            ws: 0,
            // 合帧间隔：`FORMA_FRAME_MS=0` 关掉（回到"commit 当帧就合"），
            // 默认 16ms ≈ 60Hz。有内核显示时钟时，这个值只用来算
            // "最迟什么时候该合"的兜底，真正帧点按 vblank 边界对齐。
            frame_ns: std::env::var("FORMA_FRAME_MS")
                .ok()
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(16)
                .saturating_mul(1_000_000),
            next_frame_ns: 0,
            vblank_ok: false,
            pending: None,
            fb_owned: false,
            boot_target: boot_target(),
            scene: None,
            next_z: 1,
            cursor: None,
            cursor_prev: None,
            cursor_trail: None,
            cursor_dirty: false,
            hide_cursor: false,
            cursor_bg: Vec::new(),
            cursor_bg_at: None,
            cursor_bg_valid: false,
            cursor_shapes: Vec::new(),
            // `FORMA_CURSOR_SW=1` 强制走软件 sprite（本机/虚拟机平面不可用时
            // 的开关，也用来做两套路径的对照）。
            cursor_plane: if std::env::var("FORMA_CURSOR_SW").map(|v| v == "1").unwrap_or(false) {
                2
            } else {
                0
            },
            plane_shape: u32::MAX,
            drag_dirty: false,
            // `FORMA_NO_VK=1`：强制走 CPU 兜底（§4.4 的 A/B 开关）。用来单独
            // 验收 `present_sw()`——Vulkan 起不来时的行为必须是"画面一样，
            // 只是慢"，而不是"少一层"或"影子没了"。默认 0 = 有 VK 就用 VK。
            force_sw: std::env::var("FORMA_NO_VK").map(|v| v == "1").unwrap_or(false),
            direct_logged: false,
            direct_bound: false,
            direct_cap: 0,
            vk: None,
            focus: None,
            drag: None,
            snap_preview: None,
            drag_hover: None,
            repaint_at: None,
            pending_at: 0,
            anims: Vec::new(),
            fade: None,
            zoom: None,
            fade_frames_total: 0,
            v_surfs: Vec::new(),
            v_bars: Vec::new(),
            v_frames: Vec::new(),
            v_clips: Vec::with_capacity(4),
            v_draw: Vec::new(),
            v_order: Vec::new(),
            last_press: None,
            live_conf: None,
            live_conf_ms: 0,
            live_conf_size: (0, 0),
            resizing: false,
            presented: Vec::new(),
            present_n: 0,
            present_ms: 0,
            ticket_pid: None,
            ticket_cap,
            clip: Vec::new(),
            fb_direct: false,
            flush_pending: None,
            batch: 0,
            shift: None,
        }
    }

    /// 票本�?cap fd（发给票主用）�?
    pub fn ticket_cap(&self) -> i64 {
        self.ticket_cap
    }

    /// `session::ACQUIRE`：把票记�?`pid`。已有票主且不是�?�?`None`（EBUSY）�?
    /// 同一 pid 重复申请按幂等处理（重连/重试不报错）�?
    pub fn grant_ticket(&mut self, pid: u32) -> bool {
        match self.ticket_pid {
            Some(p) if p != pid => false,
            _ => {
                self.ticket_pid = Some(pid);
                true
            }
        }
    }

    /// `session::RELEASE` 或持票客户端 `GOODBYE`：清票主�?
    pub fn revoke_ticket(&mut self, pid: u32) {
        if self.ticket_pid == Some(pid) {
            self.ticket_pid = None;
            println!("[compd] session ticket revoked pid={pid}");
        }
    }

    pub fn ticket_pid(&self) -> Option<u32> {
        self.ticket_pid
    }

    /// 客户端整个走人（`GOODBYE` / 端口断开）：把它名下的窗口、surface�?
    /// buffer 全部摘掉，并把腾出来的地方重合成桌面底色�?
    ///
    /// 以前 `GOODBYE` 只摘客户端登记，窗口留在屏上，用户看到的就是
    /// "终端关了，画面还挂着"�?关不�?�?
    pub fn drop_owner(&mut self, pid: u32) {
        let mut min_x = u32::MAX;
        let mut min_y = u32::MAX;
        let mut max_x = 0u32;
        let mut max_y = 0u32;
        let mut any = false;
        for w in self.windows.iter().filter(|w| w.owner == pid) {
            min_x = min_x.min(w.x);
            min_y = min_y.min(w.y);
            max_x = max_x.max(w.x + w.w);
            max_y = max_y.max(w.y + w.h);
            any = true;
        }
        if !any {
            for s in self.surfaces.iter().filter(|s| s.owner == pid) {
                min_x = min_x.min(s.x);
                min_y = min_y.min(s.y);
                max_x = max_x.max(s.x + s.w);
                max_y = max_y.max(s.y + s.h);
                any = true;
            }
        }
        self.windows.retain(|w| w.owner != pid);
        self.surfaces.retain(|s| s.owner != pid);
        // §6.28：客户端走人时把它名下缓冲的 GPU 纹理一并还掉，否则资源 id
        // 会一直占着（内核侧 256 个槽，泄漏几轮就耗尽）。
        for b in self.buffers.iter() {
            if b.owner == pid && b.gpu_rid != 0 {
                unsafe { api::gbuf(2, b.gpu_rid as u64, 0, 0) };
            }
        }
        self.buffers.retain(|b| b.owner != pid);
        if let Some((o, _)) = self.focus {
            if o == pid {
                self.focus = None;
            }
        }
        if let Some(d) = &self.drag {
            if d.owner == pid {
                self.drag = None;
            }
        }
        self.presented.retain(|e| e.0.0 != pid);
        if any {
            let _ = self.present_expanded(min_x, min_y, max_x.saturating_sub(min_x), max_y.saturating_sub(min_y));
            println!("[compd] drop owner={pid} rect={}x{}", max_x - min_x, max_y - min_y);
        }
    }

    /// 锁屏窗口的票判据：票主是本连�?owner，且消息里真的随附了那张
    /// ShmRegion 票（`capcnt�?`、类�?`CAP_TYPE_SHM`）。内核不暴露 cap �?
    /// 对象 id，所�?是不是同一张票"�?pid 绑定保证——票只发过一次，
    /// 只有票主手里有�?
    fn lock_ticket_ok(&self, owner: u32, caps: &[u32]) -> bool {
        if self.ticket_pid != Some(owner) {
            return false;
        }
        let Some(&cap) = caps.first() else {
            return false;
        };
        if cap == 0 {
            return false;
        }
        let ty = unsafe { api::cap_get_type(cap as i64) };
        ty == abi::security::CAP_TYPE_SHM as i64
    }

    /// 建立 Vulkan 设备与离屏目标。失败返�?None，调用方退回旧的软件循�?
    /// （只在完全没�?Vulkan 设备的宿主上才会发生）�?
    fn ensure_vk(&mut self, w: u32, h: u32) -> bool {
        if self.vk.is_some() {
            let vk = self.vk.as_mut().unwrap();
            return vk.target.resize(w, h);
        }
        let inst = match Instance::create(API_VERSION_1_0) {
            Ok(i) => i,
            Err(_) => return false,
        };
        let dev = match inst.enumerate_physical_devices().first() {
            Some(pd) => match pd.create_device() {
                Ok(d) => d,
                Err(_) => return false,
            },
            None => return false,
        };
        // 直写帧缓冲（SYS_FB_MAP）：合成目标直接借用扫描输出内存，Vulkan �?
        // 2D 光栅写进去就是屏上像素，后续不再打包/搬运�?
        //
        // 2026-12-09 曾关掉：那时写进映射的像素不出现在屏上（screendump 是旧帧）�?
        // 2026-12-10 重开再验：现在扫描输出是�?virtio-gpu �?*客机 RAM**
        // resource（`fb_dma` 返回的就�?`TRANSFER_TO_HOST_2D` 读的那块物理页）�?
        // 直写 + `SYS_FB_FLUSH` 应当�?`fb_blit` 完全等价。实测拖动里
        // `pack`+`blit` 占了 present �?78%�?58/457ms），这条一旦成立就�?
        // 最大的一笔。失败特征很明显：桌面变黑或整屏不动，置 false 即回退�?
        const SCANOUT_DIRECT: bool = true;
        let (fbw, fbh, fbstride) = match self.scene.as_ref() {
            Some(s) => (s.w, s.h, s.stride),
            None => (0, 0, 0),
        };
        let fbptr = if SCANOUT_DIRECT {
            (unsafe { api::fb_map() }) as *mut u32
        } else {
            core::ptr::null_mut::<u32>()
        };
        let direct = SCANOUT_DIRECT && !fbptr.is_null() && fbstride == fbw && fbw == w && fbh == h;
        println!(
            "[compd] scanout-map ptr={:x} stride={} geom={}x{} want={}x{}",
            fbptr as usize, fbstride, fbw, fbh, w, h
        );
        let target = if direct {
            unsafe { Image::from_ptr(fbptr, w, h, FORMAT_B8G8R8A8_UNORM) }
        } else {
            match dev.create_image(w.max(1), h.max(1), FORMAT_B8G8R8A8_UNORM) {
                Ok(i) => i,
                Err(_) => return false,
            }
        };
        self.fb_direct = direct;
        // 指针是**一张图、每形态一帧**：`CURSOR_W × (CURSOR_H*CURSOR_FRAMES)`
        // 的竖排图集，第 n 帧就是第 n 个形态（0 箭头、1 I 形、3 手形…）。
        // 形态只切帧，不换纹理（换纹理要么多建一张 image、要么每帧重建
        // descriptor，都不划算）。
        let (cwp, chp) = (cw(), ch());
        let mut cursor_sheet =
            dev.create_image(cwp, chp * CURSOR_FRAMES, FORMAT_B8G8R8A8_UNORM).ok();
        if let Some(tex) = cursor_sheet.as_mut() {
            let px = tex.pixels_mut();
            for frame in 0..CURSOR_FRAMES {
                for y in 0..chp as usize {
                    for x in 0..cwp as usize {
                        let i = (frame as usize * chp as usize + y) * cwp as usize + x;
                        px[i] = cursor_texel_of(frame, x as u32, y as u32);
                    }
                }
            }
        }
        self.vk = Some(Vk {
            dev,
            target,
            cursor_sheet,
            // 窗口内容按客户端 alpha 裁剪（shape/圆角），不平滑混合：
            // 不透明窗口保持逐像素覆盖语义，半透明区域靠 blend 走。
            tex_pipe: TexPipeline { blend: false, alpha_cut: false, black_src: false },
            argb_pipe: TexPipeline { blend: true, alpha_cut: true, black_src: false },
            plain_pipe: TexPipeline { blend: true, alpha_cut: false, black_src: false }, // 指针边缘靠 alpha 覆盖率，不能硬裁
            shadows: Vec::new(),
            shadow_pipe: TexPipeline { blend: true, alpha_cut: false, black_src: true },
            solids: Vec::new(),
        });
        println!(
            "[compd] compositor backend=vulkan target={w}x{h} scanout={}",
            if direct { "direct-fb" } else { "pack+blit" }
        );
        true
    }

    /// 懒初始化：compd 启动�?framebuffer 可能还没建好
    /// （`SYS_FB_INFO` 返回 -1），所以不能在 `new()` 里一次性认�?
    /// “没有屏幕”。第一次真正要合成时再读一次，之后缓存屏幕尺寸�?
fn ensure_scene(&mut self) {
        if self.scene.is_some() {
            return;
        }
        let mut info = [0u8; 48];
        if unsafe { api::fb_info(info.as_mut_ptr(), 48) } != 0 {
            return;
        }
        let w = u32::from_le_bytes([info[0], info[1], info[2], info[3]]);
        let h = u32::from_le_bytes([info[4], info[5], info[6], info[7]]);
        let stride = u32::from_le_bytes([info[8], info[9], info[10], info[11]]);
        if w == 0 || h == 0 {
            return;
        }
        self.scene = Some(Scene { w, h, stride, pack: Vec::new() });
    }

    /// 处理对象 op；返�?true 表示已处理（调用方继续收下一条）�?
    /// `reply(op, object, seq, payload)` 由调用方提供，负责投给客户端
pub fn handle<F>(
        &mut self,
        owner: u32,
        hdr: &WireHdr,
        payload: &[u8],
        caps: &[u32],
        mut reply: F,
    ) -> bool
    where
        F: FnMut(u16, u32, u32, &[u8]),
    {
        let owner = owner;
        STAT_RECV.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        match hdr.op {
            buffer::CREATE_SHM => {
                if payload.len() < 16 || hdr.capcnt == 0 || caps[0] == 0 {
                    return true;
                }
                let w = u32::from_le_bytes(payload[0..4].try_into().unwrap());
                let h = u32::from_le_bytes(payload[4..8].try_into().unwrap());
                let stride = u32::from_le_bytes(payload[8..12].try_into().unwrap());
                let format = u32::from_le_bytes(payload[12..16].try_into().unwrap());
                if w == 0 || h == 0 || stride != w || w as u64 * h as u64 > (1 << 23) {
                    self.err_reply(&mut reply, hdr, err::EINVAL);
                    return true;
                }
                let mapped = unsafe { api::ipc_shm_map(caps[0] as i64) };
                if mapped <= 0 {
                    println!("[compd] buffer map failed owner={owner} {w}x{h} rc={mapped}");
                    self.err_reply(&mut reply, hdr, err::ENOMEM);
                    return true;
                }
                self.buffers.push(Buffer {
                    owner,
                    id: hdr.object,
                    ptr: mapped as *mut u32,
                    w,
                    h,
                    argb: format == 2,
                    cap: caps[0],
                    gpu_rid: 0,
                });
                // 诊断（§6.19）：拖动缩放期间客户端又建了一块新尺寸的缓冲，
                // 说明它真的按新尺寸重排重交了（不是等松手才动）。只打前 8 条。
                if let Some(d) = self.drag {
                    if d.owner == owner && matches!(d.kind, DragKind::Resize(_)) {
                        let n = STAT_LIVEBUF.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
                        if n < 8 {
                            println!("[compd] live-resize buffer={w}x{h}");
                        }
                    }
                }
                true
            }

            // §6.28 CREATE_GBUF：入参与 CREATE_SHM 完全一致（w/h/stride/format +
            // shm cap），区别只在**额外把这块 shm 挂成一张独立纹理资源**：之后
            // 合成器对这块窗口做 `TRANSFER_TO_HOST_2D` 只需推变化矩形，而不是
            // 每帧从客机内存 memcpy 进 framebuffer。宿主建不出纹理时静默降级为
            // gpu_rid=0（纯内存缓冲，行为与 CREATE_SHM 完全相同），客户端无感。
            buffer::CREATE_GBUF => {
                if payload.len() < 16 || hdr.capcnt == 0 || caps[0] == 0 {
                    return true;
                }
                let w = u32::from_le_bytes(payload[0..4].try_into().unwrap());
                let h = u32::from_le_bytes(payload[4..8].try_into().unwrap());
                let stride = u32::from_le_bytes(payload[8..12].try_into().unwrap());
                let format = u32::from_le_bytes(payload[12..16].try_into().unwrap());
                if w == 0 || h == 0 || stride != w || w as u64 * h as u64 > (1 << 23) {
                    self.err_reply(&mut reply, hdr, err::EINVAL);
                    return true;
                }
                let mapped = unsafe { api::ipc_shm_map(caps[0] as i64) };
                if mapped <= 0 {
                    println!("[compd] gbuf map failed owner={owner} {w}x{h} rc={mapped}");
                    self.err_reply(&mut reply, hdr, err::ENOMEM);
                    return true;
                }
                let wh = (w as u64) | ((h as u64) << 32);
                let desc = (stride as u64) | ((format as u64) << 32);
                let rid = unsafe { api::gbuf(0, caps[0] as u64, wh, desc) };
                if rid <= 0 {
                    // -95 = 宿主没有可用的纹理后端（本机 virgl 就是这样）。
                    // 降级到纯内存缓冲，不拒绝客户端。
                    static NDEG: core::sync::atomic::AtomicU32 =
                        core::sync::atomic::AtomicU32::new(0);
                    if NDEG.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 4 {
                        println!("[compd] gbuf degraded rc={rid} owner={owner} {w}x{h}");
                    }
                }
                self.buffers.push(Buffer {
                    owner,
                    id: hdr.object,
                    ptr: mapped as *mut u32,
                    w,
                    h,
                    argb: format == 2,
                    cap: caps[0],
                    gpu_rid: if rid > 0 { rid as u32 } else { 0 },
                });
                if rid > 0 {
                    static NG: core::sync::atomic::AtomicU32 =
                        core::sync::atomic::AtomicU32::new(0);
                    if NG.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 8 {
                        println!("[compd] gbuf attach rid={rid} owner={owner} {w}x{h}");
                    }
                }
                true
            }

            buffer::DESTROY => {
                // §6.28：先把这块缓冲的 GPU 纹理还掉，再从表里摘。
                for b in self.buffers.iter() {
                    if b.owner == owner && b.id == hdr.object && b.gpu_rid != 0 {
                        unsafe { api::gbuf(2, b.gpu_rid as u64, 0, 0) };
                    }
                }
                self.buffers.retain(|b| !(b.owner == owner && b.id == hdr.object));
                // 客户端把还挂在 surface 上的缓冲销毁了：surface 不能继续指向
                // 一块已经不存在的内存（否则下一帧会从野指针采样）。这里把它
                // 摘成"没有内容"，窗口先空着，等客户端 ATTACH 新的。
                for s in self.surfaces.iter_mut() {
                    if s.owner == owner && s.buffer == Some(hdr.object) {
                        s.buffer = None;
                    }
                }
                true
            }

            surface::CREATE => {
                if payload.len() < 16 {
                    return true;
                }
                let x = u32::from_le_bytes(payload[0..4].try_into().unwrap());
                let y = u32::from_le_bytes(payload[4..8].try_into().unwrap());
                let w = u32::from_le_bytes(payload[8..12].try_into().unwrap());
                let h = u32::from_le_bytes(payload[12..16].try_into().unwrap());
                let z = self.next_z;
                self.next_z = self.next_z.wrapping_add(1);
                self.surfaces.push(Surface {
                    owner,
                    id: hdr.object,
                    x,
                    y,
                    w,
                    h,
                    buffer: None,
                    z,
                    dmg: None,
                    dmg_rects: Vec::new(),
                    dmg_capable: false,
                });
                true
            }

            // 系统剪贴板：一个文本槽，跨应用共享�?
            clip::SET => {
                self.clip.clear();
                self.clip.extend_from_slice(payload);
                true
            }
            clip::GET => {
                let mut body = Vec::with_capacity(4 + self.clip.len());
                body.extend_from_slice(&(self.clip.len() as u32).to_le_bytes());
                body.extend_from_slice(&self.clip);
                reply(clip::EV_DATA, hdr.object, hdr.seq, &body);
                true
            }

            surface::DAMAGE => {
                // 载荷 **相对 surface 左上** (x,y,w,h)。累积成一帧的并集�?
                // COMMIT 只呈现这块，而不是整�?surface�?
                if payload.len() < 16 {
                    return true;
                }
                let dx = u32::from_le_bytes(payload[0..4].try_into().unwrap());
                let dy = u32::from_le_bytes(payload[4..8].try_into().unwrap());
                let dw = u32::from_le_bytes(payload[8..12].try_into().unwrap());
                let dh = u32::from_le_bytes(payload[12..16].try_into().unwrap());
                if let Some(s) = self.surfaces.iter_mut().find(|s| s.owner == owner && s.id == hdr.object) {
                    s.dmg_capable = true;
                    if dw > 0 && dh > 0 && dx < s.w && dy < s.h {
                        let cw = dw.min(s.w - dx);
                        let ch = dh.min(s.h - dy);
                        s.dmg = union_rect(s.dmg, (dx, dy, cw, ch));
                        // 多矩形列表：同一帧里客户端可以报多块（标签栏 + 内容行）�?
                        // 超过 4 块就退化成并集，省得逐块 present 的开销反超收益�?
                        s.dmg_rects.push((dx, dy, cw, ch));
                        if s.dmg_rects.len() > 4 {
                            let mut u = None;
                            for r in s.dmg_rects.iter() {
                                u = union_rect(u, *r);
                            }
                            s.dmg_rects.clear();
                            if let Some(r) = u {
                                s.dmg_rects.push(r);
                            }
                        }
                    }
                }
                true
            }

            surface::ATTACH => {
                if payload.len() < 4 {
                    return true;
                }
                let buffer_id = u32::from_le_bytes(payload[0..4].try_into().unwrap());
                if let Some(s) = self.surfaces.iter_mut().find(|s| s.owner == owner && s.id == hdr.object) {
                    s.buffer = Some(buffer_id);
                }
                true
            }

            surface::DESTROY => {
                // 删掉一 surface 会露出它下面的内容，整屏重合成一�?
                if self.surfaces.iter().any(|s| s.owner == owner && s.id == hdr.object) {
                    self.surfaces.retain(|s| !(s.owner == owner && s.id == hdr.object));
                    if self.fb_owned {
                        let (w, h) = self.screen_size();
                        let _ = self.present(0, 0, w, h);
                    }
                }
                true
            }

            surface::COMMIT => {
                // 像素已经在客户端的后备缓冲里（Windows �?redirection
                // surface / macOS �?backing store）：这里**不画任何东西**�?
                // 只按 DAMAGE 那块把缓冲当纹理采样一次上屏。以前这里收的是
                // 一份显示列表、由合成器逐原语光栅，于是合成器每帧成本等�?
                // 窗口面积——它一忙，指针就跟着卡�?
                let (pre_dmg, pre_rects, pre_capable) = self
                    .surfaces
                    .iter()
                    .find(|s| s.owner == owner && s.id == hdr.object)
                    .map(|s| (s.dmg, s.dmg_rects.clone(), s.dmg_capable))
                    .unwrap_or((None, Vec::new(), false));
                // 这一帧要呈现的矩形： SURFACE_DAMAGE 就用它（相对 surface
                // 左上，累加成并集），否则整块 surface�?
                let committed = self
                    .surfaces
                    .iter()
                    .find(|s| s.owner == owner && s.id == hdr.object)
                    .and_then(|s| {
                        let b = self.buffers.iter().find(|b| b.owner == s.owner && Some(b.id) == s.buffer)?;
                        let bw = b.w.min(s.w);
                        let bh = b.h.min(s.h);
                        let had_dmg = pre_dmg.is_some();
                        let (dx, dy, dw, dh) = match pre_dmg {
                            Some((dx, dy, dw, dh)) => (
                                dx.min(bw.saturating_sub(1)),
                                dy.min(bh.saturating_sub(1)),
                                dw.min(bw - dx.min(bw.saturating_sub(1))),
                                dh.min(bh - dy.min(bh.saturating_sub(1))),
                            ),
                            None => (0, 0, bw, bh),
                        };
                        // 多矩�?damage：按块裁进缓冲再换算到屏幕坐标�?
                        let rects: Vec<(u32, u32, u32, u32)> = if pre_rects.is_empty() {
                            vec![(s.x + dx, s.y + dy, dw, dh)]
                        } else {
                            let mut v = Vec::new();
                            for r in pre_rects.iter() {
                                let rx = r.0.min(bw.saturating_sub(1));
                                let ry = r.1.min(bh.saturating_sub(1));
                                let rw = r.2.min(bw - rx);
                                let rh = r.3.min(bh - ry);
                                if rw > 0 && rh > 0 {
                                    v.push((s.x + rx, s.y + ry, rw, rh));
                                }
                            }
                            if v.is_empty() {
                                vec![(s.x + dx, s.y + dy, dw, dh)]
                            } else {
                                v
                            }
                        };
                        Some((s.x + dx, s.y + dy, dw, dh, had_dmg, pre_capable, rects))
                    });

                let Some((x, y, w, h, had_dmg, dmg_capable, mut rects)) = committed else {
                    self.err_reply(&mut reply, hdr, err::ENOENT);
                    return true;
                };
                // 一次提�?= 一次整窗合成�?
                //
                // 这是 Windows DWM / macOS WindowServer 的分工：应用的备份存�?
                // （redirection surface�?*始终整窗有效**，合成器每次都把整窗
                // 合成一遍（内容一块纹�?+ 标题�?+ 边框 + 阴影），而不是照着
                // 客户端报�?damage 子矩形去采样。按子矩形采样看起来省一点，
                // 但它要求"合成器与客户端对同一帧的脏区理解完全一�?，任�?
                // 一处偏差就是屏上留下错位的旧内容——用户看到的"改动只出现在
                // 一小块、其余还是旧界面"正是这条路。按整窗合成的成本是
                // 窗口�?× 一�?quad（内容走 1:1 直拷），与窗口里画了多少东西
                // 无关，可靠性却回到�?Windows 一致�?
                let mut whole = false;
                let mut key_win = None;
                if let Some((win_key, win_rect)) = self
                    .windows
                    .iter()
                    .find(|w| w.owner == owner && w.surfaces.contains(&hdr.object))
                    .map(|w| ((w.owner, w.id), (w.x, w.y, w.w, w.h)))
                {
                    let focused = self.focus == Some(win_key);
                    // 整窗合成只在"几何或焦点变�?时才是必需的：那时标题栏�?
                    // 边框、阴影、圆角都要跟着变。其余提交里客户端报�?damage
                    // 就是这帧像素变化的全集——装饰本来就在屏上，只呈现那几块�?
                    let stable = self
                        .presented
                        .iter()
                        .find(|p| p.0 == win_key)
                        .map(|p| p.1 == win_rect && p.2 == focused)
                        .unwrap_or(false);
                    whole = !(DAMAGE_WINDOW_PRESENT && dmg_capable && had_dmg && stable && !rects.is_empty());
                    key_win = Some((win_key, win_rect, focused));
                }
                let (x, y, w, h) = if whole {
                    let r = match key_win {
                        Some((_k, rect, _f)) => rect,
                        None => (x, y, w, h),
                    };
                    // 整窗帧：一次铺整窗，不必逐块�?
                    rects.clear();
                    rects.push(r);
                    r
                } else {
                    // 没挂窗口的历史客户端（无装饰的裸 surface）：仍按它报�?
                    // damage 矩形呈现�?
                    (x, y, w, h)
                };
                // 逐块 present 的开销只有�?块数少且面积远小于并�?时才划算�?
                // 否则合并回并集（例如两块相邻，逐块反而多铺一遍桌面底色）�?
                if rects.len() > 1 {
                    let mut union_area = 0u64;
                    let mut sum = 0u64;
                    let mut u: Option<(u32, u32, u32, u32)> = None;
                    for r in rects.iter() {
                        sum += r.2 as u64 * r.3 as u64;
                        u = union_rect(u, *r);
                    }
                    if let Some(u) = u {
                        union_area = u.2 as u64 * u.3 as u64;
                        if sum * 2 >= union_area * 3 {
                            rects.clear();
                            rects.push(u);
                        }
                    }
                }
                if rects.is_empty() {
                    rects.push((x, y, w, h));
                }

                // 没有 DAMAGE、几�?焦点也没变：这一帧没有任何像素要动�?
                // 以前这里会按 `s.dmg == None �?整块 surface` 兜底，于是每�?
                // "只是确认一�?�?COMMIT 都要重合成整窗（980×620 �?TCG �?
                // 就是几百毫秒）。空帧必须直接回 FRAME_DONE，不上屏�?
                if !whole && !had_dmg && dmg_capable {
                    let mut body = Vec::new();
                    body.extend_from_slice(&hdr.object.to_le_bytes());
                    body.extend_from_slice(&0u32.to_le_bytes());
                    body.extend_from_slice(&0u32.to_le_bytes());
                    body.extend_from_slice(&0u32.to_le_bytes());
                    body.extend_from_slice(&0u32.to_le_bytes());
                    reply(surface::EV_FRAME_DONE, hdr.object, hdr.seq, &body);
                    // 空帧也放开 buffer：这一帧什么都没采，客户端随时可以再画。
                    self.release_buffer(owner, hdr.object, hdr.seq, &mut reply);
                    return true;
                }

                if self.boot_target != 0 {
                    // GUI 模式:显示归合成器。TTY = fbconsole 文本渲染�?
                    // VGA = 内核 console。如实报 ENOTSUP,不抢占�?
                    self.err_reply(&mut reply, hdr, err::ENOTSUP);
                    return true;
                }

                let mut take_rc = 0i32;
                let mut took_over = false;
                if !self.fb_owned {
                    // 会话合成器是显示所有�?首次提交抢占接管(tty �?fbconsole 文本渲染�?
                    // 懒接管后会一直占着显示,不抢占就只能等它退�?。被抢占方的 fb_blit 之后 -16�?
                    take_rc = unsafe { api::fb_takeover_ex(1) };
                    if take_rc == 0 {
                        self.fb_owned = true;
                        took_over = true;
                    }
                }

                let mut blit_rc = -1i32;
                if self.fb_owned {
                    self.ensure_scene();
                    if self.scene.is_some() {
                        // 一�?= 一条上屏命令：直写模式下接管铺底的多条带�?
                        // 多块 damage 全部并进 flush_pending，收尾只 flush 一次�?
                        self.batch += 1;
                        if took_over {
                            // 接管时把整屏铺一遍桌面底色：客户端还没铺到的地方
                            // 不该是上一轮遗留的杂色（真机上就是开机画面残影）�?
                            // 分带做，避免一次性申�?8MB 打包缓冲（用户态堆只有 16MB）�?
                            let (fw, fh) = self.screen_size();
                            // 屏幕尺寸 0  present 会自行裁剪，这里直接跳过
                            let mut band = 0u32;
                            while band < fh {
                                let rows = (fh - band).min(64);
                                blit_rc = self.present(0, band, fw, rows);
                                band += rows;
                            }
                        } else {
                            // 逐块 present（Wayland/DWM �?damage 区域列表做法）：
                            // 标签�?36 �?+ 内容若干行，两块相距几百行，用并�?
                            // 会把中间整片空白一起合�?+ blit�?MB 级）�?
                            for r in rects.iter() {
                                let rc = self.present_expanded(r.0, r.1, r.2, r.3);
                                if blit_rc < 0 {
                                    blit_rc = rc;
                                }
                            }
                        }
                        self.batch = self.batch.saturating_sub(1);
                        self.flush_now();
                    } else if let Some(ptr) = self.surface_ptr(owner, hdr.object) {
                        // 读不�?fb_info（没�?scene）时退�?M1 的直�?blit�?
                        for r in rects.iter() {
                            blit_rc = unsafe { api::fb_blit(r.0, r.1, r.2, r.3, ptr) };
                        }
                    }
                }

                // 记下这一�?窗口长什么样、有没有焦点"：下一帧据此决定是
                // 只呈现内�?damage，还是把整窗（标题栏/边框）一起重合成�?
                if let Some((k, rect, focused)) = key_win {
                    match self.presented.iter_mut().find(|p| p.0 == k) {
                        Some(p) => {
                            p.1 = rect;
                            p.2 = focused;
                        }
                        None => self.presented.push((k, rect, focused)),
                    }
                }

                // 一帧交付完就把 damage 清掉：下一�?COMMIT 不报 DAMAGE
                // 时必须整块呈现，不能沿用上一帧的残值�?
                if let Some(s) = self.surfaces.iter_mut().find(|s| s.owner == owner && s.id == hdr.object) {
                    s.dmg = None;
                    s.dmg_rects.clear();
                }

                let (rep_w, rep_h) = if took_over { self.screen_size() } else { (w, h) };
                let mut body = Vec::new();
                body.extend_from_slice(&hdr.object.to_le_bytes());
                // 诊断载荷:takeover/blit 的返回码 + 本帧实际呈现的矩 w,h,
                // 否则"上屏了没""呈现了多�?在串口里都无从判断�?
                body.extend_from_slice(&(take_rc as u32).to_le_bytes());
                body.extend_from_slice(&(blit_rc as u32).to_le_bytes());
                body.extend_from_slice(&rep_w.to_le_bytes());
                body.extend_from_slice(&rep_h.to_le_bytes());
                reply(surface::EV_FRAME_DONE, hdr.object, hdr.seq, &body);
                // 像素已经进了扫描输出（或没有可上屏的东西）：闭环，告诉客户端
                // 这块 buffer 可以复用/换掉。没有这条，`EV_RELEASE` 就只是个
                // 定义着的常量，客户端只能猜"我什么时候能再画"。
                self.release_buffer(owner, hdr.object, hdr.seq, &mut reply);
                true
            }

            // 窗口：登记几�?+ 角色/装饰/状态；�?EV_CONFIGURE（追�?state 字）�?
            window::CREATE => {
                if payload.len() < 16 {
                    return true;
                }
                let mut x = u32::from_le_bytes(payload[0..4].try_into().unwrap());
                let mut y = u32::from_le_bytes(payload[4..8].try_into().unwrap());
                let mut w = u32::from_le_bytes(payload[8..12].try_into().unwrap());
                let mut h = u32::from_le_bytes(payload[12..16].try_into().unwrap());
                // 段尾追加：role@16 / parent@20 / flags@24 / deco@28（共 32 字节）�?
                // 老客户端只发 16 字节，默�?role=toplevel、deco=CSD（它自己�?
                // 标题栏，不能双画）�?
                let mut role = window::role::TOPLEVEL;
                let mut parent = 0u32;
                let mut wflags = 0u32;
                let mut req_deco = window::deco::CSD;
                if payload.len() >= 28 {
                    role = u32::from_le_bytes(payload[16..20].try_into().unwrap());
                    parent = u32::from_le_bytes(payload[20..24].try_into().unwrap());
                    wflags = u32::from_le_bytes(payload[24..28].try_into().unwrap());
                }
                if payload.len() >= 32 {
                    req_deco = u32::from_le_bytes(payload[28..32].try_into().unwrap());
                }
                // W-c：`role=lock` 有两个判据—�?1) 内核会话锁位�?1（sessiond 置位），
                // (2) 本连�?owner �?`svc:session` 票主、且消息真的随附了那张票�?
                // 锁位�?0 或票不符，一�?EPERM——不�?先到先锁"�?
                if role == window::role::LOCK {
                    let lk = unsafe { api::session_lock(0) };
                    let ticket_ok = self.lock_ticket_ok(owner, caps);
                    println!(
                        "[compd] lock-create owner={owner} locked={lk} ticket={ticket_ok} caps={}",
                        hdr.capcnt
                    );
                    if lk != 1 || !ticket_ok {
                        self.err_reply(&mut reply, hdr, err::EPERM);
                        return true;
                    }
                    // 锁屏强制全屏、无装饰、独占焦点�?
                    self.ensure_scene();
                    let (sw, sh) = self.screen_size();
                    if sw != 0 && sh != 0 {
                        x = 0;
                        y = 0;
                        w = sw;
                        h = sh;
                    }
                    req_deco = window::deco::NONE;
                }
                // 装饰裁决：popup/menu/tooltip/notification 一�?NONE（不受理 SSD）�?
                let deco = match role {
                    window::role::POPUP
                    | window::role::MENU
                    | window::role::TOOLTIP
                    | window::role::NOTIFICATION => window::deco::NONE,
                    _ => req_deco,
                };
                // 铺满输出�?POPUP/PANEL 是桌面背景（Workbench）：压到 z 序最底，
                // �?dock / 顶部 panel / 应用窗口永远盖在它上面。判据用"�?(0,0)
                // 且不小于输出尺寸"——输出是 1920×1080，桌面请求的正是整屏�?
                // 注意 role �?`window::role`�? 基）：客户端发的�?PANEL(2)�?
                let desktop = (role == window::role::POPUP || role == window::role::PANEL)
                    && x == 0
                    && y == 0
                    && w >= 1920
                    && h >= 1080;
                // 浮层（menu/tooltip/notification，以及不铺满输出的 popup）：
                // 挂在父窗上，点了不改前台焦点、也不进任务栏（跟 macOS/Windows
                // 的菜单与提示一致）。真正的父子位置跟随在 `move_window_to`。
                let overlay = matches!(
                    role,
                    window::role::MENU | window::role::TOOLTIP | window::role::NOTIFICATION
                ) || (role == window::role::POPUP && !desktop);
                let wflags = if overlay {
                    wflags | window::wflags::SKIP_TASKBAR | window::wflags::NO_FOCUS
                } else {
                    wflags
                };
                let z = if desktop { 0 } else { self.next_z.max(1) };
                if !desktop {
                    self.next_z = self.next_z.wrapping_add(1);
                }
                self.windows.retain(|win| !(win.owner == owner && win.id == hdr.object));
                if self.focus.map(|f| (f.0, f.1)) == Some((owner, hdr.object)) {
                    self.focus = None;
                }
                self.windows.push(Window {
                    owner,
                    id: hdr.object,
                    x,
                    y,
                    w,
                    h,
                    role,
                    parent,
                    flags: wflags,
                    deco,
                    state: window::state::FLOATING,
                    snap: 0,
                    ws: self.ws,
                    group: 0,
                    output: 0,
                    float_rect: (x, y, w, h),
                    z,
                    surfaces: Vec::new(),
                    title: Vec::new(),
                    icon: Vec::new(),
                });
                // 锁屏窗口直接拿焦点：sessiond �?Enter 必须能到它手里�?
                if role == window::role::LOCK {
                    self.focus = Some((owner, hdr.object));
                }
                println!(
                    "[compd] create owner={owner} id={} role=0x{:x} rect=({x},{y},{w},{h}) z={z}",
                    hdr.object, role
                );
                let body = self.conf_body(owner, hdr.object);
                reply(window::EV_CONFIGURE, hdr.object, hdr.seq, &body);
                true
            }

            window::ATTACH_SURFACE => {
                if payload.len() < 4 {
                    return true;
                }
                let surf_id = u32::from_le_bytes(payload[0..4].try_into().unwrap());
                let Some(win) = self.windows.iter_mut().find(|w| w.owner == owner && w.id == hdr.object) else {
                    self.err_reply(&mut reply, hdr, err::ENOENT);
                    return true;
                };
                if !win.surfaces.contains(&surf_id) {
                    win.surfaces.push(surf_id);
                }
                let win_z = win.z;
                if let Some(s) = self.surfaces.iter_mut().find(|s| s.owner == owner && s.id == surf_id) {
                    s.z = win_z;
                }
                true
            }

            window::SET_STATE => {
                if payload.len() < 4 {
                    return true;
                }
                let req = u32::from_le_bytes(payload[0..4].try_into().unwrap());
                let (sw, sh) = self.screen_size();
                let Some(idx) = self.windows.iter().position(|w| w.owner == owner && w.id == hdr.object) else {
                    self.err_reply(&mut reply, hdr, err::ENOENT);
                    return true;
                };
                let (old_x, old_y, old_w, old_h) = {
                    let w = &self.windows[idx];
                    (w.x, w.y, w.w, w.h)
                };
                // 最小化：几何不动，只是收起来（原位置记进 `float_rect`）
                if req & window::state::MINIMIZED != 0 {
                    if let Some((_o, body)) = self.minimize_window(owner, hdr.object) {
                        reply(window::EV_CONFIGURE, hdr.object, hdr.seq, &body);
                    }
                    return true;
                }
                // 对一个还收着的窗口发任意 SET_STATE：先还原（否则下面的
                // move_window_to 会搬一个看不见的窗口，而用户以为它回来了）
                if self.windows[idx].state & window::state::MINIMIZED != 0 {
                    let _ = self.restore_window(owner, hdr.object);
                    let body = self.conf_body(owner, hdr.object);
                    reply(window::EV_CONFIGURE, hdr.object, hdr.seq, &body);
                    return true;
                }
                // 目标矩形：最大化/全屏 = 整个输出；平�?= 左半屏；0 = 还原浮动几何�?
                let (nx, ny, nw, nh, new_state) = if req & window::state::FULLSCREEN != 0 {
                    (0, 0, sw, sh, window::state::FULLSCREEN)
                } else if req & window::state::MAXIMIZED != 0 {
                    let (ax, ay, aw, ah) = self.work_area();
                    (ax, ay, aw, ah, window::state::MAXIMIZED)
                } else if req & window::state::TILED != 0 {
                    let (ax, ay, aw, ah) = self.work_area();
                    (ax, ay, aw / 2, ah, window::state::TILED)
                } else {
                    let f = self.windows[idx].float_rect;
                    (f.0, f.1, f.2, f.3, window::state::FLOATING)
                };
                {
                    let win = &mut self.windows[idx];
                    // 只在"从浮�?平铺切到最大化"时记浮动几何，避免把最大化后的
                    // 几何当成还原目标（切两次就丢原始位置）�?
                    if !matches!(win.state, s if s == window::state::MAXIMIZED
                        || s == window::state::FULLSCREEN
                        || s == window::state::TILED)
                    {
                        win.float_rect = (win.x, win.y, win.w, win.h);
                    }
                    win.snap = if new_state == window::state::TILED { 1 } else { 0 };
                    win.state = new_state;
                }
                self.move_window_to(idx, nx, ny, nw, nh);
                self.repaint_rects(old_x, old_y, old_w, old_h, nx, ny, nw, nh);
                let body = self.conf_body(owner, hdr.object);
                reply(window::EV_CONFIGURE, hdr.object, hdr.seq, &body);
                true
            }

            window::SET_DECORATION => {
                if payload.len() < 4 {
                    return true;
                }
                let req = u32::from_le_bytes(payload[0..4].try_into().unwrap());
                let Some(idx) = self.windows.iter().position(|w| w.owner == owner && w.id == hdr.object) else {
                    self.err_reply(&mut reply, hdr, err::ENOENT);
                    return true;
                };
                let granted = match self.windows[idx].role {
                    window::role::POPUP
                    | window::role::MENU
                    | window::role::TOOLTIP
                    | window::role::NOTIFICATION => window::deco::NONE,
                    _ => req,
                };
                self.windows[idx].deco = granted;
                // 裁决结果如实回给客户端（沉默拒绝�?§16.7 双画的根）�?
                let mut body = Vec::new();
                body.extend_from_slice(&granted.to_le_bytes());
                reply(window::EV_DECORATION, hdr.object, hdr.seq, &body);
                let (wx, wy, ww, wh) = {
                    let w = &self.windows[idx];
                    (w.x, w.y, w.w, w.h)
                };
                let _ = self.repaint_rects(wx, wy, ww, wh, wx, wy, ww, wh);
                true
            }

            window::RAISE => {
                let Some(idx) = self.windows.iter().position(|w| w.owner == owner && w.id == hdr.object) else {
                    self.err_reply(&mut reply, hdr, err::ENOENT);
                    return true;
                };
                let group = self.windows[idx].group;
                let group_raise = self.windows[idx].flags & window::wflags::GROUP_RAISE != 0;
                let z = self.next_z;
                self.next_z = self.next_z.wrapping_add(1);
                {
                    let win = &mut self.windows[idx];
                    win.z = z;
                }
                let ids: Vec<(u32, u32)> = if group != 0 && group_raise {
                    self.windows
                        .iter()
                        .filter(|w| w.group == group)
                        .map(|w| (w.owner, w.id))
                        .collect()
                } else {
                    vec![(owner, hdr.object)]
                };
                for (o, id) in ids {
                    let zz = self.next_z;
                    self.next_z = self.next_z.wrapping_add(1);
                    if let Some(w) = self.windows.iter_mut().find(|w| w.owner == o && w.id == id) {
                        w.z = zz;
                        // 窗口抬升带动它挂�?surface�?
                        for sid in &w.surfaces {
                            if let Some(s) = self.surfaces.iter_mut().find(|s| s.owner == o && s.id == *sid) {
                                s.z = zz;
                            }
                        }
                    }
                }
                let (wx, wy, ww, wh) = {
                    let w = &self.windows[idx];
                    (w.x, w.y, w.w, w.h)
                };
                let _ = self.repaint_rects(wx, wy, ww, wh, wx, wy, ww, wh);
                let body = self.conf_body(owner, hdr.object);
                reply(window::EV_CONFIGURE, hdr.object, hdr.seq, &body);
                true
            }

            window::FOCUS => {
                let Some(idx) = self.windows.iter().position(|w| w.owner == owner && w.id == hdr.object) else {
                    self.err_reply(&mut reply, hdr, err::ENOENT);
                    return true;
                };
                self.focus = Some((owner, hdr.object));
                let (wx, wy, ww, wh) = {
                    let w = &self.windows[idx];
                    (w.x, w.y, w.w, w.h)
                };
                let _ = self.repaint_rects(wx, wy, ww, wh, wx, wy, ww, wh);
                let body = self.conf_body(owner, hdr.object);
                reply(window::EV_CONFIGURE, hdr.object, hdr.seq, &body);
                true
            }

            window::SET_GROUP => {
                if payload.len() < 4 {
                    return true;
                }
                let group = u32::from_le_bytes(payload[0..4].try_into().unwrap());
                if let Some(w) = self.windows.iter_mut().find(|w| w.owner == owner && w.id == hdr.object) {
                    w.group = group;
                } else {
                    self.err_reply(&mut reply, hdr, err::ENOENT);
                }
                true
            }

            window::SET_OUTPUT => {
                // 单输出系统：只登记字段，不改变几何。多输出�?display 分配 id�?
                if payload.len() >= 4 {
                    if let Some(w) = self.windows.iter_mut().find(|w| w.owner == owner && w.id == hdr.object) {
                        w.output = u32::from_le_bytes(payload[0..4].try_into().unwrap());
                    }
                }
                true
            }

            window::SET_TITLE => {
                // 标题只用于外壳（dock）画任务栏标签；截到 120 字节防脏客户端刷爆列表�?
                if let Some(w) = self.windows.iter_mut().find(|w| w.owner == owner && w.id == hdr.object) {
                    let n = payload.len().min(120);
                    w.title.clear();
                    w.title.extend_from_slice(&payload[..n]);
                }
                true
            }

            window::SET_ICON => {
                // 图标是外壳画的任务栏那一格（§11.8）。这里不解码、不校验
                // 格式（合成器不做通用图像），只按上限截断存下来。
                if let Some(w) = self.windows.iter_mut().find(|w| w.owner == owner && w.id == hdr.object) {
                    let n = payload.len().min(window::ICON_MAX);
                    w.icon.clear();
                    w.icon.extend_from_slice(&payload[..n]);
                    println!(
                        "[compd] set icon owner={owner} id={} bytes={n}",
                        hdr.object
                    );
                }
                true
            }

            window::MOVE_REQUEST => {
                if payload.len() < 8 {
                    return true;
                }
                let nx = u32::from_le_bytes(payload[0..4].try_into().unwrap());
                let ny = u32::from_le_bytes(payload[4..8].try_into().unwrap());
                let Some(idx) = self.windows.iter().position(|w| w.owner == owner && w.id == hdr.object) else {
                    self.err_reply(&mut reply, hdr, err::ENOENT);
                    return true;
                };
                let (old_x, old_y, win_w, win_h, nx, ny) = {
                    let w = &self.windows[idx];
                    (w.x, w.y, w.w, w.h, nx, ny)
                };
                if !matches!(self.windows[idx].state, s if s == window::state::MAXIMIZED || s == window::state::FULLSCREEN) {
                    self.windows[idx].float_rect = (nx, ny, win_w, win_h);
                }
                self.move_window_to(idx, nx, ny, win_w, win_h);
                self.repaint_rects(old_x, old_y, win_w, win_h, nx, ny, win_w, win_h);
                let body = self.conf_body(owner, hdr.object);
                reply(window::EV_CONFIGURE, hdr.object, hdr.seq, &body);
                true
            }

            window::QUERY => {
                let body = self.list_body();
                println!(
                    "[compd] query owner={owner} windows={} body={}",
                    self.windows.len(),
                    body.len()
                );
                reply(window::EV_WINDOW_LIST, hdr.object, hdr.seq, &body);
                true
            }

            window::DESTROY => {
                let had = self.windows.iter().any(|w| w.owner == owner && w.id == hdr.object);
                if had {
                    // 窗口销毁要连带它挂着�?surface 一起下线：只摘窗口的话
                    // 内容 surface 还会自己继续上屏，屏幕上留下"没有标题栏的
                    // 一块残留画�?，用户看到的就是窗口关不掉�?
                    let mut min_x = u32::MAX;
                    let mut min_y = u32::MAX;
                    let mut max_x = 0u32;
                    let mut max_y = 0u32;
                    if let Some(w) = self.windows.iter().find(|w| w.owner == owner && w.id == hdr.object) {
                        min_x = min_x.min(w.x);
                        min_y = min_y.min(w.y);
                        max_x = max_x.max(w.x + w.w);
                        max_y = max_y.max(w.y + w.h);
                    }
                    let sids: Vec<u32> = self
                        .windows
                        .iter()
                        .find(|w| w.owner == owner && w.id == hdr.object)
                        .map(|w| w.surfaces.clone())
                        .unwrap_or_default();
                    for sid in &sids {
                        if let Some(s) = self.surfaces.iter().find(|s| s.owner == owner && s.id == *sid) {
                            min_x = min_x.min(s.x);
                            min_y = min_y.min(s.y);
                            max_x = max_x.max(s.x + s.w);
                            max_y = max_y.max(s.y + s.h);
                        }
                    }
                    self.windows.retain(|w| !(w.owner == owner && w.id == hdr.object));
                    self.surfaces.retain(|s| !(s.owner == owner && sids.contains(&s.id)));
                    if self.focus == Some((owner, hdr.object)) {
                        self.focus = None;
                    }
                    if self.fb_owned && max_x > min_x && max_y > min_y {
                        let _ = self.present_expanded(
                            min_x,
                            min_y,
                            max_x.saturating_sub(min_x),
                            max_y.saturating_sub(min_y),
                        );
                    }
                }
                true
            }

            _ => false,
        }
    }

    /// `EV_CONFIGURE` 载荷：x,y,w,h + state（第 5 个字�?B4 追加的，
    /// 老客户端只读�?16 字节，天然兼容）�?
    fn conf_body(&self, owner: u32, id: u32) -> Vec<u8> {
        let mut body = Vec::new();
        if let Some(w) = self.windows.iter().find(|w| w.owner == owner && w.id == id) {
            body.extend_from_slice(&w.x.to_le_bytes());
            body.extend_from_slice(&w.y.to_le_bytes());
            body.extend_from_slice(&w.w.to_le_bytes());
            body.extend_from_slice(&w.h.to_le_bytes());
            let focused = self.focus == Some((w.owner, w.id));
            let mut st = w.state;
            if focused {
                st |= window::state::FOCUSED;
            } else {
                st &= !window::state::FOCUSED;
            }
            body.extend_from_slice(&st.to_le_bytes());
        }
        body
    }

    /// 把窗口几何改�?`(nx,ny,nw,nh)`，并平移它挂�?surface�?
    ///
    /// �?`ATTACH_SURFACE` 的窗口只动自己的 surface；一�?attach 都没有的
    /// 老客户端（例�?Workbench 自己）仍�?owner 平移全部 surface——这�?
    /// M2 的兼容退路，不能因为 B4 把老客户端弄坏�?
    fn move_window_to(&mut self, idx: usize, nx: u32, ny: u32, nw: u32, nh: u32) {
        let (ox, oy) = (self.windows[idx].x, self.windows[idx].y);
        let owner = self.windows[idx].owner;
        let surf_ids = self.windows[idx].surfaces.clone();
        let owner_has_attach = self.windows.iter().any(|w| w.owner == owner && !w.surfaces.is_empty());
        let dx = nx as i64 - ox as i64;
        let dy = ny as i64 - oy as i64;
        {
            let w = &mut self.windows[idx];
            w.x = nx;
            w.y = ny;
            w.w = nw;
            w.h = nh;
        }
        let targets: Vec<u32> = if !surf_ids.is_empty() {
            surf_ids.clone()
        } else if !owner_has_attach {
            self.surfaces.iter().filter(|s| s.owner == owner).map(|s| s.id).collect()
        } else {
            Vec::new()
        };
        let attached = !surf_ids.is_empty();
        let win_z = self.windows[idx].z;
        for sid in targets {
            if let Some(s) = self.surfaces.iter_mut().find(|s| s.owner == owner && s.id == sid) {
                s.x = (s.x as i64 + dx).max(0) as u32;
                s.y = (s.y as i64 + dy).max(0) as u32;
                if attached {
                    s.z = win_z;
                }
            }
        }
        // 父子锚定（§1.3）：父窗平移时，挂在它下面的浮层一起走——菜单、输入法
        // 候选窗、tooltip 不该留在原地。`parent` 是 CREATE 时记下的父窗 id。
        if dx != 0 || dy != 0 {
            let (wid, wowner) = (self.windows[idx].id, self.windows[idx].owner);
            let kids: Vec<usize> = self
                .windows
                .iter()
                .enumerate()
                .filter(|(i, w)| {
                    *i != idx
                        && w.owner == wowner
                        && w.parent == wid
                        && matches!(
                            w.role,
                            window::role::POPUP | window::role::MENU | window::role::TOOLTIP
                        )
                })
                .map(|(i, _)| i)
                .collect();
            for k in kids {
                let (kx, ky, kw, kh) = {
                    let w = &self.windows[k];
                    (
                        (w.x as i64 + dx).max(0) as u32,
                        (w.y as i64 + dy).max(0) as u32,
                        w.w,
                        w.h,
                    )
                };
                self.move_window_to(k, kx, ky, kw, kh);
            }
        }
    }

    /// 只重合成"旧矩�?�?新矩�?（外扩阴影边距）这一块；屏幕上其余部�?
    /// 没有像素变化，不做整屏刷新�?
    pub fn repaint_rects(
        &mut self,
        ox: u32,
        oy: u32,
        ow: u32,
        oh: u32,
        nx: u32,
        ny: u32,
        nw: u32,
        nh: u32,
    ) {
        // 面板（任务栏/程序坞）永远压在 toplevel 之上：任何几�?焦点变化�?
        // 先把 panel �?z 重新盖一遍，否则点一下窗口就能把任务栏压下去�?
        self.panel_restack();
        if !self.fb_owned {
            return;
        }
        let (sw, sh) = self.screen_size();
        if sw == 0 || sh == 0 {
            return;
        }
        let pad = sc(SHADOW_PAD) as i64;
        let expand = |x: u32, y: u32, w: u32, h: u32| -> (i64, i64, i64, i64) {
            (
                x as i64 - pad,
                y as i64 - pad,
                x as i64 + w as i64 + pad,
                y as i64 + h as i64 + pad + sc(SHADOW_DROP as u32) as i64,
            )
        };
        let a = expand(ox, oy, ow, oh);
        let b = expand(nx, ny, nw, nh);
        let x0 = a.0.min(b.0).max(0);
        let y0 = a.1.min(b.1).max(0);
        let x1 = a.2.max(b.2).min(sw as i64);
        let y1 = a.3.max(b.3).min(sh as i64);
        if x1 > x0 && y1 > y0 {
            let _ = self.present(x0 as u32, y0 as u32, (x1 - x0) as u32, (y1 - y0) as u32);
        }
    }

    /// 命中点上"可以夺焦�?的窗�?owner：带 `wflags::NO_FOCUS` 的窗�?
    /// （坞�?任务栏）永远不参与，点它只把指针事件送给它，键盘焦点留在原窗�?
    /// —�?macOS Dock / Windows 任务栏都是这个语义，否则点一下任务栏就把
    /// 前台应用的焦点抢走，dock 高亮还会立刻回落�?
    pub fn focus_owner_at(&self, x: u32, y: u32) -> Option<u32> {
        self.windows
            .iter()
            .filter(|w| x >= w.x && y >= w.y && x < w.x + w.w && y < w.y + w.h)
            .filter(|w| w.flags & window::wflags::NO_FOCUS == 0)
            .max_by_key(|w| w.z)
            .map(|w| w.owner)
    }

    /// 指针按下：把命中的最上层窗口抬升并聚焦�?
    ///
    /// 返回 `(新焦�?owner, 新焦�?body, 旧焦�?owner + body)`：焦点变化要
    /// 主动通知两个客户端（`EV_CONFIGURE` 里的 FOCUSED 位翻转），不能等
    /// 它们下次自己来问�?
    pub fn press_focus(
        &mut self,
        x: u32,
        y: u32,
    ) -> Option<(u32, Vec<u8>, Option<(u32, Vec<u8>)>)> {
        let idx = self
            .windows
            .iter()
            .enumerate()
            .filter(|(_, w)| x >= w.x && y >= w.y && x < w.x + w.w && y < w.y + w.h)
            .filter(|(_, w)| w.flags & window::wflags::NO_FOCUS == 0)
            .filter(|(_, w)| w.state & window::state::MINIMIZED == 0)
            .max_by_key(|(_, w)| w.z)
            .map(|(i, _)| i)?;
        let owner = self.windows[idx].owner;
        let id = self.windows[idx].id;
        let old = self.focus;
        let z = self.next_z;
        self.next_z = self.next_z.wrapping_add(1);
        self.windows[idx].z = z;
        let surf_ids = self.windows[idx].surfaces.clone();
        for sid in surf_ids {
            if let Some(s) = self.surfaces.iter_mut().find(|s| s.owner == owner && s.id == sid) {
                s.z = z;
            }
        }
        self.focus = Some((owner, id));
        let old_body = match old {
            Some((o, oid)) if (o, oid) != (owner, id) => Some((o, self.conf_body(o, oid))),
            _ => None,
        };
        let (wx, wy, ww, wh) = {
            let w = &self.windows[idx];
            (w.x, w.y, w.w, w.h)
        };
        let (oxr, oyr, owr, ohr) = match old {
            Some((o, oid)) => {
                let ow = self.windows.iter().find(|w| w.owner == o && w.id == oid);
                ow.map(|w| (w.x, w.y, w.w, w.h)).unwrap_or((wx, wy, 0, 0))
            }
            None => (wx, wy, 0, 0),
        };
        let _ = self.repaint_rects(oxr, oyr, owr, ohr, wx, wy, ww, wh);
        let body = self.conf_body(owner, id);
        Some((owner, body, old_body))
    }

    // ==== 交互�?WM（W-a）：标题栏拖�?/ 边框 resize / 关闭按钮 / 双击最大化 ====
    //
    // 之前 B4 只做"策略"：客户端自己�?MOVE_REQUEST，用户拖不动窗口，标题栏上的
    // 关闭按钮是画上去的装饰。这里补的是指针的那一半：按下时判定落在标题栏�?
    // 边框还是关闭按钮，拖动期间由 compd 本地改几何并重合成（跟手），松手才把
    // 最终几何通过 EV_CONFIGURE 告诉客户端——客户端不需要重画每一帧�?

    /// 命中可装饰窗口的哪些拖动区�?
    fn drag_zone(&self, idx: usize, x: u32, y: u32) -> DragZone {
        let w = &self.windows[idx];
        let ssd = w.deco == window::deco::SSD
            && matches!(
                w.role,
                window::role::TOPLEVEL | window::role::PANEL | window::role::LOCK
            );
        if !ssd {
            return DragZone::None;
        }
        // 关闭按钮（右端 10×10，和 present_vk 里画的那块同一套几何）。
        let (dot, gap) = (sc(10), sc(16));
        let inset_y = sc(9);
        let (cx, cy) = (w.x + w.w.saturating_sub(gap), w.y + inset_y);
        if x >= cx && x < cx + dot && y >= cy && y < cy + dot {
            return DragZone::Close;
        }
        // 最小化按钮：关闭按钮往左 16px 的同一行（`BAR_MIN` 那颗）
        let (mx, my) = (w.x + w.w.saturating_sub(sc(32)), w.y + inset_y);
        if x >= mx && x < mx + dot && y >= my && y < my + dot {
            return DragZone::Minimize;
        }
        // 边框缩放�?[[RESIZE_BORDER]]；上边框让位给标题栏（拖动优先）�?
        let b = sc(RESIZE_BORDER);
        let left = x < w.x + b;
        let right = x + 1 > w.x + w.w.saturating_sub(b);
        let bottom = y + 1 > w.y + w.h.saturating_sub(b);
        let top = y < w.y + b && y < w.y + sc(TITLEBAR_H) / 3;
        let mut edges = 0u32;
        if left {
            edges |= 1;
        }
        if right {
            edges |= 2;
        }
        if top {
            edges |= 4;
        }
        if bottom {
            edges |= 8;
        }
        if edges != 0 {
            return DragZone::Resize(edges);
        }
        if y < w.y + sc(TITLEBAR_H) {
            return DragZone::Title;
        }
        DragZone::None
    }

    /// 指针按下：返回需要主循环去投递的动作�?
    ///
    /// 焦点/抬升�?B4 �?`press_focus` 同一条路径（窗口策略只有一处）�?
    /// 区别只是"按下之后要不要开始拖"�?
    pub fn pointer_press(&mut self, x: u32, y: u32, now_ms: u64) -> PressOutcome {
        let Some(idx) = self.windows.iter().enumerate()
            .filter(|(_, w)| x >= w.x && y >= w.y && x < w.x + w.w && y < w.y + w.h)
            .filter(|(_, w)| w.flags & window::wflags::NO_FOCUS == 0)
            .filter(|(_, w)| w.state & window::state::MINIMIZED == 0)
            .max_by_key(|(_, w)| w.z)
            .map(|(i, _)| i)
        else {
            self.last_press = None;
            return PressOutcome::Focus { new: None, old: None };
        };
        let (owner, id) = (self.windows[idx].owner, self.windows[idx].id);
        // 锁屏期间只有锁屏窗口能接指针：点别的窗口一律吞掉（不抬升、不聚焦）�?
        if let Some(li) = self.lock_idx() {
            if idx != li {
                return PressOutcome::Focus { new: None, old: None };
            }
        }
        let zone = self.drag_zone(idx, x, y);
        let focused = self.press_focus(x, y);
        let (new_body, old_body) = match focused {
            Some((o, b, old)) => (Some((o, b)), old.map(|(oo, ob)| (oo, ob))),
            None => (None, None),
        };
        match zone {
            DragZone::Close => PressOutcome::Close { owner },
            DragZone::Minimize => PressOutcome::Minimize { owner, id },
            DragZone::Title => {
                // 双击标题�?= 最大化/还原（两次按�?400ms 内、同一窗口）�?
                let dbl = matches!(self.last_press, Some((lo, lid, t))
                    if lo == owner && lid == id && now_ms.saturating_sub(t) <= 400);
                self.last_press = Some((owner, id, now_ms));
                if dbl {
                    self.toggle_state(idx);
                    self.last_press = None;
                    return PressOutcome::Focus { new: new_body, old: old_body };
                }
                self.drag = Some(Drag {
                    owner,
                    id,
                    kind: DragKind::Move,
                    grab: (x, y),
                    rect: (self.windows[idx].x, self.windows[idx].y, self.windows[idx].w, self.windows[idx].h),
                    pos: (self.windows[idx].x, self.windows[idx].y, self.windows[idx].w, self.windows[idx].h),
                    moved: false,
                });
                PressOutcome::Focus { new: new_body, old: old_body }
            }
            DragZone::Resize(edges) => {
                self.drag = Some(Drag {
                    owner,
                    id,
                    kind: DragKind::Resize(edges),
                    grab: (x, y),
                    rect: (self.windows[idx].x, self.windows[idx].y, self.windows[idx].w, self.windows[idx].h),
                    pos: (self.windows[idx].x, self.windows[idx].y, self.windows[idx].w, self.windows[idx].h),
                    moved: false,
                });
                self.last_press = None;
                PressOutcome::Focus { new: new_body, old: old_body }
            }
            DragZone::None => {
                self.last_press = None;
                PressOutcome::Focus { new: new_body, old: old_body }
            }
        }
    }

    /// 拖动中：按指针位移改几何并重合成旧∪新矩形。返回是否有变化�?
    pub fn pointer_motion(&mut self, x: u32, y: u32) -> bool {
        let Some(drag) = self.drag else { return false };
        let Some(idx) = self.windows.iter().position(|w| w.owner == drag.owner && w.id == drag.id) else {
            self.drag = None;
            return false;
        };
        let (sw, sh) = self.screen_size();
        // 工作区上下沿：窗口**不得越过 panel**（顶栏 32px、底栏 40px）。吸附和
        // 最大化本来就按 `work_area()` 算，这里把自由拖动与缩放也钉住，否则
        // 拖起来窗口能盖住状态栏。
        let (_wl, wtop, _ww, whgt) = self.work_area();
        let min_y = wtop as i64;
        let max_y = ((wtop + whgt) as i64 - sc(TITLEBAR_H) as i64).max(min_y);
        let (sx, sy, sw0, sh0) = drag.rect;
        let dx = x as i64 - drag.grab.0 as i64;
        let dy = y as i64 - drag.grab.1 as i64;
        let mut rect = (sx, sy, sw0, sh0);
        match drag.kind {
            DragKind::Move => {
                // 贴边/最大化状态下拖标题栏：先按 `float_rect` 还原尺寸，指针按
                // 抓取点占窗口宽度的比例落在还原后的标题栏同一位置（Windows
                // 同款手感：从半屏状态拖走，窗口不会保持半屏宽度跟手）。
                let st = self.windows[idx].state;
                if st == window::state::TILED || st == window::state::MAXIMIZED {
                    let f = self.windows[idx].float_rect;
                    let grab_dx = drag.grab.0.saturating_sub(sx);
                    let ratio = if sw0 == 0 {
                        0.5
                    } else {
                        (grab_dx as f32 / sw0 as f32).clamp(0.0, 1.0)
                    };
                    let rx_guess = x as i64 - (ratio * f.2 as f32) as i64;
                    let ry_guess = y as i64 - drag.grab.1.saturating_sub(sy) as i64;
                    let rx = rx_guess.clamp(-(f.2 as i64 - 80), sw as i64 - 80).max(0) as u32;
                    let ry = ry_guess.clamp(min_y, max_y) as u32;
                    self.windows[idx].state = window::state::FLOATING;
                    self.windows[idx].snap = 0;
                    // 拖动基准换成还原后的矩形 + 当前指针，后续帧从这里跟手
                    if let Some(d) = self.drag.as_mut() {
                        d.rect = (rx, ry, f.2, f.3);
                        d.grab = (x, y);
                    }
                    rect = (rx, ry, f.2, f.3);
                    println!(
                        "[compd] unsnap owner={} id={} rect=({rx},{ry},{},{})",
                        drag.owner, drag.id, f.2, f.3
                    );
                } else {
                    let nx = (sx as i64 + dx).clamp(-(sw0 as i64 - 80), sw as i64 - 80);
                    let ny = (sy as i64 + dy).clamp(min_y, max_y);
                    rect = (nx.max(0) as u32, ny.max(0) as u32, sw0, sh0);
                }
            }
            DragKind::Resize(edges) => {
                let mut nx = sx as i64;
                let mut ny = sy as i64;
                let mut nw = sw0 as i64;
                let mut nh = sh0 as i64;
                if edges & 1 != 0 {
                    let n = (sx as i64 + dx).clamp(0, sx as i64 + sw0 as i64 - sc(MIN_WIN_W) as i64);
                    nw += nx - n;
                    nx = n;
                }
                if edges & 2 != 0 {
                    nw = (sw0 as i64 + dx).clamp(sc(MIN_WIN_W) as i64, sw as i64 - sx as i64);
                }
                if edges & 4 != 0 {
                    let n = (sy as i64 + dy).clamp(min_y, sy as i64 + sh0 as i64 - sc(MIN_WIN_H) as i64);
                    nh += ny - n;
                    ny = n;
                }
                if edges & 8 != 0 {
                    nh = (sh0 as i64 + dy).clamp(sc(MIN_WIN_H) as i64, (wtop + whgt) as i64 - ny);
                }
                rect = (nx as u32, ny as u32, nw as u32, nh as u32);
            }
        }
        let (nx, ny, nw, nh) = rect;
        // 吸附预览要跟着指针走：窗口本身可能还在原地（指针已经推到边了），
        // 所以这段放在"几何没变就返回"之前。
        self.update_snap_preview(idx, x, y);
        if (nx, ny, nw, nh) == (sx, sy, sw0, sh0) {
            return false;
        }
        // 拖动期间窗口一直是"浮动"的；最大化后拖动会先由双击还原处理�?
        if self.windows[idx].state == window::state::MAXIMIZED
            || self.windows[idx].state == window::state::FULLSCREEN
        {
            self.windows[idx].state = window::state::FLOATING;
        }
        self.windows[idx].float_rect = (nx, ny, nw, nh);
        self.move_window_to(idx, nx, ny, nw, nh);
        // 缩放中**当场**把新尺寸告诉客户端（§6.19）。
        //
        // 以前只在松手时发一条 `EV_CONFIGURE`，于是整个拖动过程里只有 SSD
        // 外框（compositor 自己画的）在变，客户端内容一直按旧尺寸的缓冲贴，
        // 松手之后才重排重交——观感就是"窗先变大，内容过很久才跟上"。
        //
        // 节流 33ms（≈30fps）而不是每条 motion 都发：客户端一次重排 + 重交
        // 要几毫秒，逐条发会把它的帧队列灌满，反而更慢；33ms 既跟得上手，
        // 也不会让它排队。尺寸没变（只挪 x/y）时不发，客户端不需要重排。
        if matches!(drag.kind, DragKind::Resize(_)) {
            // 缩放期间不再逐帧重算 SDF 落影（一张 (w+52)×(h+52) 的图要
            // ~16ms，整个手势下来是几百毫秒的卡顿）：先拉伸上一张顶着，
            // 松手后按最终尺寸精确生成一次（§6.20）。
            self.resizing = true;
        }
        if matches!(drag.kind, DragKind::Resize(_)) && (nw, nh) != self.live_conf_size {
            let now = crate::now_ms();
            if now.saturating_sub(self.live_conf_ms) >= 33 {
                self.live_conf_ms = now;
                self.live_conf_size = (nw, nh);
                self.live_conf = Some((drag.owner, self.conf_body(drag.owner, drag.id)));
            }
        }
        // 只改几何，不立刻呈现：一轮输入排空里往往有十几条报表，每条都�?
        // "旧∪�?重合成一次就是十几×整窗面积，拖窗口会糊成幻灯片�?
        // 起止位置记住，`drag_flush()` 一次画完�?
        self.drag_dirty = true;
        if let Some(d) = self.drag.as_mut() {
            d.moved = true;
            // **不要**在这里改 `pos`：`pos` 表示"屏上那块像素现在在哪"，
            // 只有真的 present 过（`drag_flush` 末尾）才推进。在这里改会让
            // flush 看到 `旧 == 新` 而直接return，整段拖动一个 present 都不做。
        }
        true
    }

    /// 取走拖动缩放期间攒下的那条 `EV_CONFIGURE`（§6.19），主循环负责投递。
    pub fn take_live_conf(&mut self) -> Option<(u32, Vec<u8>)> {
        self.live_conf.take()
    }

    /// 拖动期间把一次排空的位移统一呈现一次（旧位�?�?当前位置）�?
    pub fn drag_flush(&mut self) {
        if !self.drag_dirty {
            return;
        }
        self.drag_dirty = false;
        let Some(drag) = self.drag else { return };
        let Some(idx) = self.windows.iter().position(|w| w.owner == drag.owner && w.id == drag.id) else {
            return;
        };
        // 搬移的源是**屏上现在**这块像素的位置（`drag.pos`），不是按下时的
        // 基准矩形（`drag.rect` 只用于几何换算）。
        let (ox, oy, ow, oh) = drag.pos;
        let (nx, ny, nw, nh) = {
            let w = &self.windows[idx];
            (w.x, w.y, w.w, w.h)
        };
        if (nx, ny, nw, nh) == (ox, oy, ow, oh) {
            return;
        }
        // damage 搬移：单缓冲上"先搬块、再补边"的次序是硬约束——
        //   ① 先在目标缓冲里 `memmove`(旧→新)，此时源块还完整；
        //   ② 再只对"旧矩形 − 新矩形"那几条边带做常规合成：`present_vk` 的
        //      `clips` 就是这几条边，新矩形那块像素绝不许再被任何 quad 画到。
        // 失败的教训（0011 §16）：把 memmove 放在合成之后，源块已被底色盖掉，
        // 整窗变成一串竖直条纹拖影。
        const DRAG_SHIFT: bool = true;
        // 搬移只在"旧块和新块都完整落在屏内"时成立：`present_vk` 的 memmove
        // 有边界检查，越界就整块不搬；而搬移帧的合成又会把这块窗口
        // （`skip_content`）跳过不画。两者一叠加，窗口有一半在屏外时就
        // 既没搬、也没画——屏上表现为窗口整块消失、留下一片旧内容。
        // 窗口贴边拖动（x 可到 `sw-80`）随时会踩到，所以这里先判死。
        let (scr_w, scr_h) = self.screen_size();
        let fits = |x: u32, y: u32, w: u32, h: u32| {
            x as u64 + w as u64 <= scr_w as u64 && y as u64 + h as u64 <= scr_h as u64
        };
        let topmost = self
            .windows
            .iter()
            .filter(|w| w.role == window::role::TOPLEVEL)
            .filter(|w| w.id != drag.id || w.owner != drag.owner)
            .all(|w| w.z < self.windows[idx].z);
        let mut shifted = false;
        if matches!(drag.kind, DragKind::Move)
            && topmost
            && (nw, nh) == (ow, oh)
            && fits(ox, oy, ow, oh)
            && fits(nx, ny, nw, nh)
            && DRAG_SHIFT
        {
            self.shift = Some(Shift {
                owner: drag.owner,
                id: drag.id,
                ox,
                oy,
                nx,
                ny,
                w: ow,
                h: oh,
            });
            shifted = true;
            if STAT_SHIFT.fetch_add(1, core::sync::atomic::Ordering::Relaxed) == 0 {
                println!("[compd] drag shift armed ({}x{} {} {} -> {} {})", ow, oh, ox, oy, nx, ny);
            }
        }
        let _ = self.repaint_rects(ox, oy, ow, oh, nx, ny, nw, nh);
        // 搬移块里带着上一帧画在窗口内的指针像素：整块平移后它在
        // `旧指针位置 + 位移` 处留下一个残影，而这一帧又在新位置画了新的指针，
        // 于是一个屏幕上两只箭头。这里对那个残影小矩形做一次常规合成
        // （窗口内容会按 texture 重画一遍，指针/标题栏也会补上），代价 20×20。
        if shifted {
            let (dx, dy) = (nx as i32 - ox as i32, ny as i32 - oy as i32);
            if let Some((cx, cy)) = self.cursor {
                let (gx, gy) = (cx as i32 - dx, cy as i32 - dy);
                if gx >= ox as i32
                    && gy >= oy as i32
                    && gx + cw() as i32 <= (ox + ow) as i32
                    && gy + ch() as i32 <= (oy + oh) as i32
                {
                    let gx0 = (gx - 2).max(0) as u32;
                    let gy0 = (gy - 2).max(0) as u32;
                    let _ = self.present(gx0, gy0, cw() + 4, ch() + 4);
                }
            }
        }
        self.shift = None;
        // 屏上像素现在到新位置了：下一帧搬移的源要跟着更新，否则会从
        // 一个已经被擦掉的位置搬（源变黑 + 每帧贴一份旧块 = 一串残影）。
        if let Some(d) = self.drag.as_mut() {
            d.pos = (nx, ny, nw, nh);
        }
    }

    /// 松手：把最终几何发给客户端（一�?`EV_CONFIGURE`），并结束拖动�?
    /// 工作区：屏幕减去停靠的 panel（程序坞 / 任务栏）。
    ///
    /// 外壳的 dock 是 `role=panel` 且贴边的一个窗口，compositor 不参与它的
    /// 布局，所以只能从几何反推：横跨整屏宽度、贴下沿的 panel 就是底栏，
    /// 竖跨整屏高度、贴左右沿的是侧栏。一个都没有就退回整屏。
    fn work_area(&self) -> (u32, u32, u32, u32) {
        let (sw, sh) = self.screen_size();
        if sw == 0 || sh == 0 {
            return (0, 0, sw, sh);
        }
        let mut left = 0u32;
        let mut top = 0u32;
        let mut right = sw;
        let mut bottom = sh;
        for w in &self.windows {
            if w.role != window::role::PANEL || self.is_desktop_panel(w) {
                continue;
            }
            if w.state & window::state::MINIMIZED != 0 {
                continue;
            }
            if w.x == 0 && w.w >= sw {
                if w.y + w.h >= sh {
                    bottom = bottom.min(w.y);
                }
                if w.y == 0 {
                    top = top.max(w.y + w.h);
                }
            }
            if w.y == 0 && w.h >= sh {
                if w.x + w.w >= sw {
                    right = right.min(w.x);
                }
                if w.x == 0 {
                    left = left.max(w.x + w.w);
                }
            }
        }
        (
            left,
            top,
            right.saturating_sub(left),
            bottom.saturating_sub(top),
        )
    }

    /// 松手时的吸附（Aero Snap 等价）：指针贴左/右沿 → 半屏平铺，贴顶沿 →
    /// 最大化。目标矩形按 `work_area()` 扣掉程序坞，平铺窗口不会压在底栏下。
    ///
    /// 判定用指针而不是窗口边：窗口允许一半在屏幕外，但"推到墙"的是指针。
    /// 只在松手那一刻判（拖动途中不做预览/吸附动画），所以是硬跳。
    fn snap_on_release(&mut self, idx: usize, px: u32, py: u32) -> bool {
        {
            let w = &self.windows[idx];
            if w.role != window::role::TOPLEVEL
                || w.deco != window::deco::SSD
                || w.state != window::state::FLOATING
            {
                return false;
            }
        }
        let (sw, _sh) = self.screen_size();
        if sw == 0 {
            return false;
        }
        let (ax, ay, aw, ah) = self.work_area();
        let Some((rect, side, new_state)) = self.snap_target_at(px, py, 2, sw) else {
            return false;
        };
        let (nx, ny, nw, nh) = rect;
        if nw < sc(MIN_WIN_W) || nh < sc(MIN_WIN_H) {
            return false;
        }
        let old = {
            let w = &self.windows[idx];
            (w.x, w.y, w.w, w.h)
        };
        if (nx, ny, nw, nh) == old {
            return false;
        }
        {
            let win = &mut self.windows[idx];
            win.float_rect = old;
            win.state = new_state;
            win.snap = side;
        }
        self.move_window_to(idx, old.0, old.1, nw, nh);
        let _ = self.repaint_rects(old.0, old.1, old.2, old.3, old.0, old.1, nw, nh);
        // 位置交给动画滑过去（尺寸已经落位，客户端这一帧就该按新尺寸重排）。
        // 140ms / ease-out：够看出"飞过去"，又不至于让人等。
        self.anims.push(SnapAnim {
            idx,
            from: (old.0, old.1),
            to: (nx, ny),
            start: crate::now_ns(),
            dur: 140_000_000,
        });
        println!(
            "[compd] snap owner={} id={} side={side} rect=({nx},{ny},{nw},{nh}) work=({ax},{ay},{aw},{ah})",
            self.windows[idx].owner, self.windows[idx].id
        );
        true
    }

    /// 指针贴到哪块吸附区：返回 (目标矩形, 侧别, 状态位)。`thr` 是判定阈值——
    /// 松手用 2px（"真的推到墙"），拖动预览用 8px（有迟滞，框不会在边上闪）。
    ///
    /// 侧别：0 = 顶沿最大化，1/2 = 左/右半屏，3/4 = 左上/右上四分之一屏。
    fn snap_target_at(&self, px: u32, py: u32, thr: u32, sw: u32) -> Option<((u32, u32, u32, u32), u8, u32)> {
        let (ax, ay, aw, ah) = self.work_area();
        let left = px <= thr;
        // 右/下沿要留一点余量：usb-tablet 的量程换回像素是 1917 而不是 1919，
        // 严格用 `px + thr >= sw` 会让"真的推到底"判不出来。
        let right = px + thr + 1 >= sw;
        let top = py <= thr;
        // 角优先：贴顶又贴边时给四分之一屏（Windows 11 的同一套），
        // 只做上方两角——下方被程序坞占着，没有"左上角"可用。
        if top && left {
            Some(((ax, ay, aw / 2, ah / 2), 3u8, window::state::TILED))
        } else if top && right {
            Some((
                (ax + aw / 2, ay, aw - aw / 2, ah / 2),
                4u8,
                window::state::TILED,
            ))
        } else if left {
            Some(((ax, ay, aw / 2, ah), 1u8, window::state::TILED))
        } else if right {
            Some((
                (ax + aw / 2, ay, aw - aw / 2, ah),
                2u8,
                window::state::TILED,
            ))
        } else if top {
            Some(((ax, ay, aw, ah), 0u8, window::state::MAXIMIZED))
        } else {
            None
        }
    }

    /// 切换工作区（虚拟桌面）。只改"哪些窗口上屏"与焦点，不动任何窗口的
    /// 几何/状态——切回来还是原样，代价是一次整屏重合成。
    ///
    /// 焦点跟到新桌面上 z 最高的 toplevel（没有就交空）；panel（顶栏/程序坞）
    /// 跨桌面常驻，不参与焦点。
    /// 当前工作区下标（热键处理要判断"点了同一个"时不重合成）。
    pub fn workspace(&self) -> u32 {
        self.ws
    }

    pub fn switch_workspace(
        &mut self,
        ws: u32,
    ) -> Option<(u32, Vec<u8>, Option<(u32, Vec<u8>)>)> {
        if ws == self.ws {
            return None;
        }
        self.ws = ws;
        self.clear_snap_preview();
        let (sw, sh) = self.screen_size();
        // 合成层（§6.18）：在把新桌面画上去**之前**，把屏上这一帧整块抓下来，
        // 作为淡出的旧桌面。必须是"画之前"，之后屏上就是新桌面了。
        if sw > 0 && sh > 0 {
            if let Some(px) = self.capture_scanout() {
                self.fade = Some(Layer {
                    px,
                    w: sw,
                    h: sh,
                    start: crate::now_ns(),
                    dur: 220_000_000,
                    frames: 0,
                });
            }
        }
        if self.fb_owned && sw > 0 && sh > 0 {
            let _ = self.repaint_rects(0, 0, sw, sh, 0, 0, 0, 0);
            // 桌面整体换内容，下一帧再整屏合一次，把拖动/吸附留下的边角收干净
            self.pending = Some((0, 0, sw, sh));
        }
        // 切桌面过渡（§6.17）：新桌面上每扇顶层窗从右侧 160px 处滑回原位。
        // 和合成层的交叉淡入（§6.18）叠在一起用：旧桌面在淡出，新桌面的窗口
        // 同时滑进来，观感上"桌面换了、内容跟着落到位"。
        let start = crate::now_ns();
        for i in 0..self.windows.len() {
            let role = self.windows[i].role;
            if self.windows[i].ws != ws || role != window::role::TOPLEVEL {
                continue;
            }
            if self.windows[i].state & window::state::MINIMIZED != 0 {
                continue;
            }
            let (x, y) = (self.windows[i].x, self.windows[i].y);
            self.anims.push(SnapAnim {
                idx: i,
                from: (x.saturating_add(160), y),
                to: (x, y),
                start,
                dur: 160_000_000,
            });
        }
        let old = self.focus;
        let pick = self
            .windows
            .iter()
            .filter(|w| w.ws == ws)
            .filter(|w| w.role == window::role::TOPLEVEL)
            .filter(|w| w.state & window::state::MINIMIZED == 0)
            .max_by_key(|w| w.z)
            .map(|w| (w.owner, w.id));
        self.focus = pick;
        println!(
            "[compd] workspace -> {ws} focus={} windows={}",
            match pick {
                Some((o, i)) => format!("{o}:{i}"),
                None => "none".into(),
            },
            self.windows.iter().filter(|w| w.ws == ws).count()
        );
        let (owner, body) = pick.map(|(o, i)| (o, self.conf_body(o, i)))?;
        let old_body = match old {
            Some((o, i)) if Some((o, i)) != pick => Some((o, self.conf_body(o, i))),
            _ => None,
        };
        Some((owner, body, old_body))
    }

    /// 拖放落点框：拖动中每帧按指针命中算一次，只在"命中窗口变了"时才
    /// 重合成（旧框擦掉、新框画上）。
    /// 当前的落点矩形（`set_drag_hover` 记的）。拖放收尾时外面拿它排补帧。
    pub fn drag_hover(&self) -> Option<(u32, u32, u32, u32)> {
        self.drag_hover
    }

    /// 排一次"延迟重合成"：`delay_ns` 之后把这块再合成一次（`frame_tick` 里执行）。
    pub fn schedule_repaint_after(&mut self, r: (u32, u32, u32, u32), delay_ns: u64) {
        self.repaint_at = Some((r, crate::now_ns().saturating_add(delay_ns)));
    }

    pub fn set_drag_hover(&mut self, want: Option<(u32, u32, u32, u32)>) {
        if want == self.drag_hover {
            return;
        }
        let old = self.drag_hover.take();
        self.drag_hover = want;
        if let Some(r) = want {
            println!(
                "[compd] dnd hover rect=({},{},{},{})",
                r.0, r.1, r.2, r.3
            );
        } else {
            println!("[compd] dnd hover off");
        }
        // 落点框不再借吸附预览的槽：直接作为一条 `frames`（整窗外框）条目
        // 参与合成，z 取最大值，所以画在所有窗口之上、不受带切分裁剪。
        if let Some(r) = old {
            let _ = self.repaint_rects(r.0, r.1, r.2, r.3, 0, 0, 0, 0);
        }
        if let Some(r) = want {
            let _ = self.repaint_rects(r.0, r.1, r.2, r.3, 0, 0, 0, 0);
        }
    }

    fn clear_snap_preview(&mut self) {
        if let Some(r) = self.snap_preview.take() {
            let _ = self.repaint_rects(r.0, r.1, r.2, r.3, 0, 0, 0, 0);
            println!("[compd] snap preview off");
        }
    }

    /// 拖动中的吸附预览：指针进/出吸附区时改 `snap_preview` 并把框所在的
    /// 区域重合成一次（旧框擦掉、新框画上）。
    fn update_snap_preview(&mut self, idx: usize, px: u32, py: u32) {
        let (sw, _sh) = self.screen_size();
        if sw == 0 {
            return;
        }
        let w = &self.windows[idx];
        let show = w.role == window::role::TOPLEVEL
            && w.deco == window::deco::SSD
            && w.state == window::state::FLOATING;
        let want = if show {
            self.snap_target_at(px, py, 8, sw).map(|t| t.0)
        } else {
            None
        };
        if want == self.snap_preview {
            return;
        }
        let old = self.snap_preview.take();
        self.snap_preview = want;
        let zero = (0u32, 0u32, 0u32, 0u32);
        let a = old.unwrap_or(zero);
        let b = want.unwrap_or(zero);
        let _ = self.repaint_rects(a.0, a.1, a.2, a.3, b.0, b.1, b.2, b.3);
        match want {
            Some(r) => println!(
                "[compd] snap preview rect=({},{},{},{})",
                r.0, r.1, r.2, r.3
            ),
            None => println!("[compd] snap preview off"),
        }
    }

    /// 松手：先按指针位置做一次吸附，再把最终几何发给客户端（一条
    /// `EV_CONFIGURE`），并结束拖动。
    pub fn pointer_release(&mut self, px: u32, py: u32) -> Option<(u32, Vec<u8>, DragKind, (u32, u32, u32, u32))> {
        self.clear_snap_preview();
        // 缩放结束：下一帧起按最终尺寸精确生成落影（拖动期间是拉伸顶着的）。
        self.resizing = false;
        let drag = self.drag.take()?;
        if !drag.moved {
            return None;
        }
        let idx = self.windows.iter().position(|w| w.owner == drag.owner && w.id == drag.id)?;
        let last = drag.pos;
        if matches!(drag.kind, DragKind::Move) {
            self.snap_on_release(idx, px, py);
        }
        let (x, y, w, h) = {
            let win = &self.windows[idx];
            (win.x, win.y, win.w, win.h)
        };
        // 松手后的收尾：拖动途中窗口是"整块搬"画的（`drag.pos` 才是屏上真实
        // 位置，还可能有一轮没 flush 的位移），任何按窗口几何算的局部重绘都会
        // 漏掉边角，实测贴角吸附后会留一块 980×648 的旧内容。这里直接整屏重
        // 合成一帧（每次拖动只发生一次，代价一帧的量），一定不留残影。
        if last != (x, y, w, h) {
            let (sw, sh) = self.screen_size();
            if sw > 0 && sh > 0 {
                let _ = self.repaint_rects(0, 0, sw, sh, 0, 0, 0, 0);
                // 拖动的最后一步是在"整块搬"里画的：某些边（1px 的旧框线、
                // 旧位置外沿）会在这一帧的重合成之后才落到屏上。留一个整屏
                // pending，下一帧再合一次，一定收干净——一次拖动多一帧而已。
                self.pending = Some((0, 0, sw, sh));
            }
        }
        let body = self.conf_body(drag.owner, drag.id);
        Some((drag.owner, body, drag.kind, (x, y, w, h)))
    }

    pub fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    /// 最小化：把窗口收进程序坞。几何留在 `float_rect`，`state` 记 `MINIMIZED`，
    /// 合成 / 命中 / 焦点轮转全部跳过它（见 `present_vk` 里的 `hidden` 与 `hit`）。
    /// 返回的 body 由主循环作为 `EV_CONFIGURE` 回给客户端（它要知道自己被收了）。
    pub fn minimize_window(&mut self, owner: u32, id: u32) -> Option<(u32, Vec<u8>)> {
        let idx = self.windows.iter().position(|w| w.owner == owner && w.id == id)?;
        if self.windows[idx].state & window::state::MINIMIZED != 0 {
            return None;
        }
        let (x, y, w, h) = {
            let w0 = &self.windows[idx];
            (w0.x, w0.y, w0.w, w0.h)
        };
        // 过渡快照（§6.25）：必须赶在下面 `repaint_rects` 把窗口擦掉**之前**抓，
        // 否则抓到的已经是"这里没有窗口"的壁纸。
        let snap = self.capture_rect(x, y, w, h);
        let slot = self.dock_slot_rect(owner, id);
        {
            let win = &mut self.windows[idx];
            win.float_rect = (x, y, w, h);
            win.state = window::state::MINIMIZED;
        }
        if self.focus == Some((owner, id)) {
            self.focus = None;
        }
        if matches!(self.drag, Some(d) if d.owner == owner && d.id == id) {
            self.drag = None;
            self.clear_snap_preview();
        }
        // 把原位置重合成"这里没有窗口"的样子（union 里带上旧矩形即可）
        let _ = self.repaint_rects(x, y, w, h, 0, 0, 0, 0);
        // 收起动画（§6.25）：快照从原矩形缩到程序坞槽位、alpha 同步递减。
        // 先确认"擦干净"这一帧真的上了屏，再抓干净底图——动画帧靠它恢复上一帧。
        self.present_pending_now();
        let (sc_w, sc_h) = self.screen_size();
        if let Some(px) = snap {
            let bx0 = (x as i64).min(slot.0).max(0);
            let by0 = (y as i64).min(slot.1).max(0);
            let bx1 = ((x + w) as i64)
                .max(slot.0 + slot.2 as i64)
                .min(sc_w as i64);
            let by1 = ((y + h) as i64)
                .max(slot.1 + slot.3 as i64)
                .min(sc_h as i64);
            if bx1 > bx0 && by1 > by0 {
                let bg_box = (bx0 as u32, by0 as u32, (bx1 - bx0) as u32, (by1 - by0) as u32);
                if let Some(bg) = self.capture_rect(bg_box.0, bg_box.1, bg_box.2, bg_box.3) {
                    self.zoom = Some(ZoomAnim {
                        px,
                        w,
                        h,
                        from: (x as i64, y as i64, w, h),
                        to: slot,
                        start: crate::now_ns(),
                        dur: 190_000_000,
                        frames: 0,
                        prev: None,
                        bg,
                        bg_box,
                        last_ns: 0,
                    });
                    println!(
                        "[compd] zoom start box=({},{},{},{}) dur=190ms",
                        bg_box.0, bg_box.1, bg_box.2, bg_box.3
                    );
                }
            }
        }
        println!("[compd] minimize owner={owner} id={id} rect=({x},{y},{w},{h})");
        Some((owner, self.conf_body(owner, id)))
    }

    /// 还原：程序坞点回来时走这里（`ACTIVATE` 命中最小化窗口由合成器自动还原）。
    pub fn restore_window(&mut self, owner: u32, id: u32) -> Option<(u32, Vec<u8>)> {
        let idx = self.windows.iter().position(|w| w.owner == owner && w.id == id)?;
        if self.windows[idx].state & window::state::MINIMIZED == 0 {
            return None;
        }
        let f = self.windows[idx].float_rect;
        self.windows[idx].state = window::state::FLOATING;
        self.windows[idx].snap = 0;
        // 还原是硬切（§6.25）：收起动画没跑完就点回来了，先把残留的缩略图撤掉。
        self.zoom = None;
        self.move_window_to(idx, f.0, f.1, f.2, f.3);
        let _ = self.repaint_rects(0, 0, 0, 0, f.0, f.1, f.2, f.3);
        println!(
            "[compd] restore owner={owner} id={id} rect=({},{},{},{})",
            f.0, f.1, f.2, f.3
        );
        Some((owner, self.conf_body(owner, id)))
    }

    /// 把一扇窗口挪到另一个虚拟桌面（§6.26）。几何、状态、z 全不动，只改归属：
    /// 移出当前桌面就重合成"这里没有窗口"，移进当前桌面就重合成画上。
    ///
    /// 为什么不是"销毁再重建"：窗口背后的客户端还活着，surface、焦点链、
    /// 最小化记录都得留着；换桌面只是"上不上屏"这一个布尔的变化。
    /// 焦点：挪走的是焦点窗口时交给当前桌面剩下 z 最高的那扇，否则不动。
    /// 返回旧桌面下标（调用方拿它决定要不要广播 `EV_WORKSPACE`）。
    pub fn move_to_workspace(&mut self, owner: u32, id: u32, ws: u32) -> Option<u32> {
        let idx = self
            .windows
            .iter()
            .position(|w| w.owner == owner && w.id == id)?;
        let old_ws = self.windows[idx].ws;
        if old_ws == ws {
            return None;
        }
        let (x, y, w, h) = {
            let w0 = &self.windows[idx];
            (w0.x, w0.y, w0.w, w0.h)
        };
        self.windows[idx].ws = ws;
        let before = old_ws == self.ws;
        let after = ws == self.ws;
        if before != after {
            if after {
                let _ = self.repaint_rects(0, 0, 0, 0, x, y, w, h);
            } else {
                let _ = self.repaint_rects(x, y, w, h, 0, 0, 0, 0);
            }
        }
        if self.focus == Some((owner, id)) && !after {
            self.focus = self
                .windows
                .iter()
                .filter(|w| w.ws == self.ws)
                .filter(|w| w.role == window::role::TOPLEVEL)
                .filter(|w| w.state & window::state::MINIMIZED == 0)
                .max_by_key(|w| w.z)
                .map(|w| (w.owner, w.id));
        } else if after && self.focus.is_none() {
            self.focus = Some((owner, id));
        }
        println!("[compd] move ws owner={owner} id={id} from={old_ws} to={ws}");
        Some(old_ws)
    }

    /// 当前焦点窗口（`Alt+M` 这类"对焦点窗口做事"的系统动作要它）。
    pub fn focused_window(&self) -> Option<(u32, u32)> {
        self.focus
    }

    /// 按窗口 id 反查属主（跨客户端请求判权限用；窗口 id 是合成器分配的，
    /// 全局唯一，但日常查找仍然走 `owner && id` 双键，这里只用于"这扇窗是谁的"）。
    pub fn owner_of_window(&self, id: u32) -> Option<u32> {
        self.windows.iter().find(|w| w.id == id).map(|w| w.owner)
    }

    /// 某客户端在**当前桌面**上 z 最高的可见顶层窗（系统动作用：`Alt+M` 要先
    /// 知道"键盘在谁那儿、那扇窗是哪扇"，而 `focus` 与 `seat.focus` 在
    /// "刚建窗还没点过"的时序里可能一个有一个没有）。
    pub fn top_window_of(&self, owner: u32) -> Option<(u32, u32)> {
        self.windows
            .iter()
            .filter(|w| w.owner == owner && w.ws == self.ws)
            .filter(|w| w.role == window::role::TOPLEVEL)
            .filter(|w| w.state & window::state::MINIMIZED == 0)
            .max_by_key(|w| w.z)
            .map(|w| (w.owner, w.id))
    }

    /// 最大化 �?还原（双击标题栏用；�?`SET_STATE` 同一�?float_rect 记账）�?
    fn toggle_state(&mut self, idx: usize) {
        let (ax, ay, aw, ah) = self.work_area();
        let maxed = self.windows[idx].state == window::state::MAXIMIZED;
        let (old_x, old_y, old_w, old_h) = {
            let w = &self.windows[idx];
            (w.x, w.y, w.w, w.h)
        };
        let (nx, ny, nw, nh) = if maxed {
            self.windows[idx].state = window::state::FLOATING;
            self.windows[idx].snap = 0;
            self.windows[idx].float_rect
        } else {
            self.windows[idx].float_rect = (old_x, old_y, old_w, old_h);
            self.windows[idx].state = window::state::MAXIMIZED;
            self.windows[idx].snap = 0;
            (ax, ay, aw, ah)
        };
        self.move_window_to(idx, nx, ny, nw, nh);
        let _ = self.repaint_rects(old_x, old_y, old_w, old_h, nx, ny, nw, nh);
    }

    /// Alt-Tab：按 z 序把焦点移到下一�?toplevel/panel（不经过客户端请求）�?
    /// 返回 (�?owner+body, �?owner+body) 供主循环主动推送�?
    /// `EV_WINDOW_LIST` �?payload：count + 每窗 8 个字 (owner,id,x,y,w,h,state,role)�?
    /// 只列用户可切换的窗口（toplevel/panel），�?z 升序；popup/tooltip 依附父窗不进列表�?
    /// state 里合入动�?FOCUSED 位（窗口结构里的 state 只存几何状态）�?
    pub fn list_body(&self) -> Vec<u8> {
        // 行里多带一份图标引用（§11.8）：标题块之后还有图标块，老外壳读完
        // 标题就停，多出来的尾巴不影响它。
        let mut rows: Vec<(u32, u32, u32, u32, u32, u32, u32, u32, u32, &[u8], &[u8])> = Vec::new();
        for w in &self.windows {
            if !matches!(w.role, window::role::TOPLEVEL | window::role::PANEL) {
                continue;
            }
            let st = if self.focus == Some((w.owner, w.id)) {
                w.state | window::state::FOCUSED
            } else {
                w.state & !window::state::FOCUSED
            };
            rows.push((w.owner, w.id, w.x, w.y, w.w, w.h, st, w.role, w.z, &w.title, &w.icon));
        }
        rows.sort_by_key(|r| r.8);
        let mut body = Vec::with_capacity(4 + rows.len() * 32 + rows.len() * 8);
        body.extend_from_slice(&(rows.len() as u32).to_le_bytes());
        // 固定段：每窗 8 个字（老客户端只读这一段，后面的标题块会被当成多余字节）�?
        for r in &rows {
            for v in [r.0, r.1, r.2, r.3, r.4, r.5, r.6, r.7] {
                body.extend_from_slice(&v.to_le_bytes());
            }
        }
        // 标题块：每窗 `u32 len + utf8`（外壳据此画任务栏标签）�?
        for r in &rows {
            body.extend_from_slice(&(r.9.len() as u32).to_le_bytes());
            body.extend_from_slice(r.9);
        }
        // 图标块（§11.8）：每窗 `u32 len + 图像字节`，与标题块**逐窗对齐**
        // （同一个 rows 顺序），`len = 0` 表示这个窗口没设图标（外壳退到文字）。
        for r in &rows {
            body.extend_from_slice(&(r.10.len() as u32).to_le_bytes());
            body.extend_from_slice(r.10);
        }
        body
    }

    /// 会话是否处于锁定状态（�?`role=lock` 窗口）�?
    pub fn locked(&self) -> bool {
        self.lock_idx().is_some()
    }

    /// 当前焦点窗口的 owner（键盘路由用：seat 需要知道键给谁）。
    pub fn focus_owner(&self) -> Option<u32> {
        self.focus.map(|(owner, _)| owner)
    }

    /// 最上层 toplevel 的 (owner, object)：解锁后把焦点交还给它。
    ///
    /// 锁屏期间 `focus` 指向锁窗；锁窗销毁后这个指针就悬空了——不显式
    /// 交还的话，解锁后按键会投给一个已经不存在的 owner（表现为"鼠标能点、
    /// 键盘没反应"）。选 z 最大的 toplevel 是唯一不需要额外状态的就近答案
    /// （和"关掉一扇窗后焦点回最上层"同一套语义）。
    pub fn top_toplevel_focus(&self) -> Option<(u32, u32)> {
        self.windows
            .iter()
            .filter(|w| w.role == window::role::TOPLEVEL)
            .max_by_key(|w| w.z)
            .map(|w| (w.owner, w.id))
    }

    /// 把焦点设给某扇窗（owner, object）。主循环解锁时用（见上）。
    pub fn set_focus(&mut self, owner: u32, object: u32) {
        self.focus = Some((owner, object));
    }

    /// 该客户端是否拥有指定角色的窗口（外壳权限判据：必须拥�?panel）�?
    pub fn has_role(&self, owner: u32, role: u32) -> bool {
        self.windows.iter().any(|w| w.owner == owner && w.role == role)
    }

    pub fn focus_next(&mut self) -> Option<(u32, Vec<u8>, Option<(u32, Vec<u8>)>)> {
        // 锁屏期间 Alt-Tab 不能绕过锁�?
        if self.lock_idx().is_some() {
            return None;
        }
        let mut order: Vec<usize> = self.windows.iter().enumerate()
            .filter(|(_, w)| matches!(w.role, window::role::TOPLEVEL | window::role::PANEL))
            // 最小化的窗口不参与 Alt+Tab / 快捷键轮转（否则转到看不见的窗口）
            .filter(|(_, w)| w.state & window::state::MINIMIZED == 0)
            .map(|(i, _)| i)
            .collect();
        if order.len() < 2 {
            return None;
        }
        order.sort_by_key(|&i| self.windows[i].z);
        let cur = self.focus.and_then(|f| {
            self.windows.iter().position(|w| w.owner == f.0 && w.id == f.1)
        });
        // 找当前窗口在 z 序里的前一个（循环），没有焦点就给最上面那个�?
        let next = match cur {
            Some(c) => {
                let pos = order.iter().position(|&i| i == c).unwrap_or(order.len() - 1);
                order[(pos + order.len() - 1) % order.len()]
            }
            None => *order.last().unwrap(),
        };
        let old = self.focus;
        let (owner, id) = (self.windows[next].owner, self.windows[next].id);
        let z = self.next_z;
        self.next_z = self.next_z.wrapping_add(1);
        self.windows[next].z = z;
        for sid in self.windows[next].surfaces.clone() {
            if let Some(s) = self.surfaces.iter_mut().find(|s| s.owner == owner && s.id == sid) {
                s.z = z;
            }
        }
        self.focus = Some((owner, id));
        let (wx, wy, ww, wh) = {
            let w = &self.windows[next];
            (w.x, w.y, w.w, w.h)
        };
        let _ = self.repaint_rects(wx, wy, ww, wh, wx, wy, ww, wh);
        let old_body = match old {
            Some((o, oid)) if (o, oid) != (owner, id) => Some((o, self.conf_body(o, oid))),
            _ => None,
        };
        Some((owner, self.conf_body(owner, id), old_body))
    }

    /// 铺满输出�?POPUP/PANEL �?桌面背景"窗口（Workbench 的壁纸面、应用自
    /// 己的 wallpaper 面）：它永远贴在 z 序最底。`panel_restack` 必须把它排除
    /// 在外——按 role 无差别抬升会让壁纸面跑到所有应用窗口上面，整屏只剩桌面�?
    /// 现象就是"新窗口打开几秒后突然消�?�?026-12-09 定位：只要有窗口
    /// 走一�?`repaint_rects`，桌面就拿到 next_z 压过 toplevel）�?
    fn is_desktop_panel(&self, w: &Window) -> bool {
        if w.role != window::role::POPUP && w.role != window::role::PANEL {
            return false;
        }
        let (sw, sh) = self.screen_size();
        let (sw, sh) = if sw == 0 || sh == 0 { (1920, 1080) } else { (sw, sh) };
        w.x == 0 && w.y == 0 && w.w >= sw && w.h >= sh
    }

    /// 面板重新压到最上层（保�?panel 之间的相对顺序）�?
    /// 锁屏时反过来：面板让位，`role=lock` 独占最上层�?
    fn panel_restack(&mut self) {
        let lock = self.lock_idx();
        if lock.is_none() {
            let mut panels: Vec<usize> = self
                .windows
                .iter()
                .enumerate()
                .filter(|(_, w)| w.role == window::role::PANEL && !self.is_desktop_panel(w))
                .map(|(i, _)| i)
                .collect();
            panels.sort_by_key(|&i| self.windows[i].z);
            for i in panels {
                let z = self.next_z;
                self.next_z = self.next_z.wrapping_add(1);
                let (owner, surf_ids) = (self.windows[i].owner, self.windows[i].surfaces.clone());
                self.windows[i].z = z;
                for sid in surf_ids {
                    if let Some(s) = self.surfaces.iter_mut().find(|s| s.owner == owner && s.id == sid) {
                        s.z = z;
                    }
                }
            }
        }
        if let Some(i) = lock {
            let z = self.next_z;
            self.next_z = self.next_z.wrapping_add(1);
            let (owner, surf_ids) = (self.windows[i].owner, self.windows[i].surfaces.clone());
            self.windows[i].z = z;
            for sid in surf_ids {
                if let Some(s) = self.surfaces.iter_mut().find(|s| s.owner == owner && s.id == sid) {
                    s.z = z;
                }
            }
        }
    }

    fn lock_idx(&self) -> Option<usize> {
        self.windows.iter().position(|w| w.role == window::role::LOCK)
    }

    /// 外壳（拥�?`role=panel` 窗口的客户端）请求激活别人的窗口�?
    /// 返回 (目标 owner, 目标 EV_CONFIGURE body)，由主循环投给目标客户端�?
    /// 权限不足返回 None（调用方�?EPERM）�?
    /// 这个 pid 是不是外壳（名下有一扇 panel 窗口）。`SET_WORKSPACE` 用它做权限。
    pub fn shell_owns_panel(&self, pid: u32) -> bool {
        self.windows
            .iter()
            .any(|w| w.owner == pid && w.role == window::role::PANEL)
    }

    /// 名下带 panel 的所有 pid（工作区广播的收件人）。
    pub fn panel_owners(&self) -> Vec<u32> {
        let mut v: Vec<u32> = self
            .windows
            .iter()
            .filter(|w| w.role == window::role::PANEL)
            .map(|w| w.owner)
            .collect();
        v.dedup();
        v
    }

    pub fn shell_activate(&mut self, sender: u32, target: (u32, u32)) -> Option<(u32, Vec<u8>)> {
        let is_shell = self.windows.iter().any(|w| w.owner == sender && w.role == window::role::PANEL);
        if !is_shell {
            return None;
        }
        let idx = self.windows.iter().position(|w| (w.owner, w.id) == target)?;
        // 程序坞点的是一个被收起的窗口：先还原再抬升（外壳只需发 ACTIVATE）
        if self.windows[idx].state & window::state::MINIMIZED != 0 {
            let _ = self.restore_window(target.0, target.1);
            let idx = self.windows.iter().position(|w| (w.owner, w.id) == target)?;
            return Some((target.0, self.conf_body(self.windows[idx].owner, self.windows[idx].id)));
        }
        let z = self.next_z;
        self.next_z = self.next_z.wrapping_add(1);
        self.windows[idx].z = z;
        for sid in self.windows[idx].surfaces.clone() {
            if let Some(s) = self.surfaces.iter_mut().find(|s| s.owner == target.0 && s.id == sid) {
                s.z = z;
            }
        }
        self.focus = Some(target);
        let (wx, wy, ww, wh) = {
            let w = &self.windows[idx];
            (w.x, w.y, w.w, w.h)
        };
        let _ = self.repaint_rects(wx, wy, ww, wh, wx, wy, ww, wh);
        let body = self.conf_body(target.0, target.1);
        Some((target.0, body))
    }

    /// 外壳自己不动焦点时，也要能看到窗口列表（仅测�?诊断用）�?
    pub fn window_count(&self) -> usize {
        self.windows.iter().filter(|w| matches!(w.role, window::role::TOPLEVEL | window::role::PANEL)).count()
    }

    fn err_reply<F: FnMut(u16, u32, u32, &[u8])>(&self, reply: &mut F, hdr: &WireHdr, code: u32) {
        let mut body = Vec::new();
        body.extend_from_slice(&code.to_le_bytes());
        body.extend_from_slice(&hdr.op.to_le_bytes());
        reply(display::EV_ERROR, hdr.object, hdr.seq, &body);
    }

    pub fn screen_size(&self) -> (u32, u32) {
        self.scene.as_ref().map(|s| (s.w, s.h)).unwrap_or((0, 0))
    }

    fn surface_ptr(&self, owner: u32, id: u32) -> Option<*mut u32> {
        let s = self.surfaces.iter().find(|s| s.owner == owner && s.id == id)?;
        let b = self.buffers.iter().find(|b| b.owner == s.owner && Some(b.id) == s.buffer)?;
        Some(b.ptr)
    }

    /// 合成 (x,y,w,h) 这块矩形并上屏。返�?fb_blit 的返回码�?
    ///
    /// 合成顺序：桌面底�?�?z 序叠所有相�?surface（各自裁剪到矩形）→ 指针�?
    /// 每个 surface 只是**一次带纹理的四边形采样**：像素由应用自己画进它的
    /// 后备缓冲，合成器不参与绘制（DWM / WindowServer 的分工）�?

    /// 下一个帧点（单调 ns）。
    ///
    /// 优先问内核的显示时钟（`SYS_FB_VBLANK`）：它给的是"锚点 + k*周期"
    /// 的**周期边界**，所以每帧的合成耗时不会叠加到间隔里（`now + 16ms`
    /// 的写法会，节奏会随负载飘）。内核不提供（旧内核/TTY 模式/没有
    /// framebuffer）就退化成 `now + frame_ns`。
    fn next_frame_point(&mut self) -> u64 {
        // `ask` = 帧间隔：让内核按显示时钟告诉"下一帧点在哪"。
        let ask = if self.frame_ns >= 1_000 { self.frame_ns } else { 0 };
        let mut buf = [0u8; 24];
        STAT_VBASK.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        if unsafe { api::fb_vblank(buf.as_mut_ptr(), 24, ask) } == 0 {
            self.vblank_ok = true;
            let seq = u64::from_le_bytes(buf[0..8].try_into().unwrap());
            STAT_VB_SEQ.store(seq, core::sync::atomic::Ordering::Relaxed);
            return u64::from_le_bytes(buf[16..24].try_into().unwrap());
        }
        self.vblank_ok = false;
        crate::now_ns().saturating_add(self.frame_ns)
    }

    fn present(&mut self, x: u32, y: u32, w: u32, h: u32) -> i32 {
        // ==== 帧节流（显示时钟对齐）====
        // 没到帧点：把这次 damage 并进 `pending` 立刻返回（一个像素都不画）。
        // 到帧点：把**攒下的并集**和这次合成一块，一帧只合成一次。
        //
        // 早前的写法在"到点直接合成"时不消费 `pending`，于是同一块 damage
        // 会被 `frame_tick` 再画一遍——每帧白画一次、`pr/pms` 翻倍（实测打字
        // 32 次 present / 109ms，改完是 14 次 / 6ms 那个量级）。
        // `FORMA_FRAME_MS=0` 关掉，回到"commit 当帧就合"。
        if self.frame_ns == 0 {
            return self.present_frame((x, y, x + w, y + h));
        }
        let now = crate::now_ns();
        // 兜底（见 `frame_tick`）：`pending` 已经躺了 20ms 以上就不等帧点了。
        // 拖放期间显示时钟可能整段停住，只靠 `next_frame_ns` 会把这次 damage
        // 一直压着不上屏。
        let overdue = self.pending_at != 0 && now.saturating_sub(self.pending_at) > 20_000_000;
        if now < self.next_frame_ns && !overdue {
            let r = self
                .pending
                .map(|p| (p.0.min(x), p.1.min(y), p.2.max(x + w), p.3.max(y + h)))
                .unwrap_or((x, y, x + w, y + h));
            if self.pending.is_none() {
                self.pending_at = now;
            }
            self.pending = Some(r);
            STAT_PACE.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
            return 0;
        }
        let mut r = (x, y, x + w, y + h);
        if let Some(p) = self.pending.take() {
            r = (p.0.min(r.0), p.1.min(r.1), p.2.max(r.2), p.3.max(r.3));
        }
        self.pending_at = 0;
        self.next_frame_ns = self.next_frame_point();
        self.present_frame(r)
    }

    /// 真正合成一块（x0,y0,x1,y1）并记账/上屏。
    /// 抓一整屏当前像素当合成层（§6.18）。
    ///
    /// 只在直写扫描输出时可用：那种模式屏上一整帧就是客机内存里那块
    /// 映射进来的 framebuffer，`fb_map()` 拿指针直接拷，不需要任何读回命令。
    /// 非直写模式（Vulkan 离屏 target / 软件回退）要读回得先 TRANSFER_FROM_HOST，
    /// 这一版不做——那两条路上切桌面就没有交叉淡入，退回纯窗口滑入。
    fn capture_scanout(&self) -> Option<Vec<u32>> {
        if !self.fb_direct {
            return None;
        }
        let scene = self.scene.as_ref()?;
        let (w, h, stride) = (scene.w, scene.h, scene.stride);
        if w == 0 || h == 0 || stride != w {
            return None;
        }
        let p = (unsafe { api::fb_map() }) as *const u32;
        if p.is_null() {
            return None;
        }
        let n = w as usize * h as usize;
        let mut out = Vec::with_capacity(n);
        unsafe { out.extend_from_slice(core::slice::from_raw_parts(p, n)) };
        Some(out)
    }

    /// 抓扫描输出上一块**局部**矩形（§6.25 的最小化快照）。
    ///
    /// 与 `capture_scanout` 的区别：那个抓整屏（切桌面用），这个只抓一扇窗，
    /// 免得为一次最小化付 8 MB 的拷贝。越界的部分自动裁掉。
    fn capture_rect(&self, x: u32, y: u32, w: u32, h: u32) -> Option<Vec<u32>> {
        if !self.fb_direct || w == 0 || h == 0 {
            return None;
        }
        let (sw, sh) = self.screen_size();
        if x >= sw || y >= sh {
            return None;
        }
        let w = w.min(sw - x);
        let h = h.min(sh - y);
        let p = (unsafe { api::fb_map() }) as *const u32;
        if p.is_null() {
            return None;
        }
        let mut out = Vec::with_capacity(w as usize * h as usize);
        for row in 0..h {
            let base = ((y + row) as usize) * sw as usize + x as usize;
            unsafe { out.extend_from_slice(core::slice::from_raw_parts(p.add(base), w as usize)) };
        }
        Some(out)
    }

    /// 程序坞上这扇窗的槽位矩形（§6.25 动画的终点）。
    ///
    /// 布局按 dockd 的实际排法算：dock 是 `(0, h-40, w, 40)`，左 padding 12、
    /// 槽宽 120、间隔 8、上下 padding 6。槽顺序 = `EV_WINDOW_LIST` 里 toplevel
    /// 按 z 升序，所以这里排序规则必须与 `list_body` 一致，否则动画会飞错格。
    fn dock_slot_rect(&self, owner: u32, id: u32) -> (i64, i64, u32, u32) {
        let mut rows: Vec<(u32, u32, u32)> = self
            .windows
            .iter()
            .filter(|w| matches!(w.role, window::role::TOPLEVEL))
            .map(|w| (w.owner, w.id, w.z))
            .collect();
        rows.sort_by_key(|r| r.2);
        let i = rows.iter().position(|r| r.0 == owner && r.1 == id).unwrap_or(0);
        let (_, sh) = self.screen_size();
        let slot_w = sc(120);
        let gap = sc(8);
        let pad = sc(12);
        let x = pad as i64 + i as i64 * (slot_w as i64 + gap as i64);
        let y = sh as i64 - sc(40) as i64 + sc(6) as i64;
        (x, y, slot_w, sc(28))
    }

    /// 推进收起动画一帧（§6.25）：**这一帧的活自己干**。
    ///
    /// 恢复上一帧那块 → 叠新缩略图 → 只 flush 这一小块。不走 `present_inner`：
    /// 整屏重合成在 1G 机型上约 120ms/帧，30fps 根本没戏；这里的成本只与
    /// 缩略图面积成正比（首帧最大 = 窗口面积，之后迅速缩小）。33ms 节流
    /// ⇒ 目标 30fps。返回 true 表示还有后续帧。
    fn zoom_tick(&mut self) -> bool {
        if !self.fb_direct {
            // 没有 fb 映射（离屏 + blit 路径）就没有"只改一小块"的能力，硬切。
            self.zoom = None;
            return false;
        }
        let Some(a) = self.zoom.as_ref() else { return false };
        let now = crate::now_ns();
        // 30fps 节流：首帧必须画（frames == 0），之后每 33ms 推进一次。
        if a.frames > 0 && now.saturating_sub(a.last_ns) < 33_000_000 {
            return true;
        }
        let t = if a.dur == 0 {
            1.0
        } else {
            ((now.saturating_sub(a.start)) as f32 / a.dur as f32).clamp(0.0, 1.0)
        };
        let e = 1.0 - (1.0 - t) * (1.0 - t) * (1.0 - t);
        let alpha = ((1.0 - e) * 255.0).round() as u32;
        let lerp = |a0: i64, a1: i64| (a0 as f32 + (a1 as f32 - a0 as f32) * e).round() as i64;
        let (fx, fy, fw, fh) = a.from;
        let (tx, ty, tw, th) = a.to;
        let cur = if t >= 1.0 {
            None
        } else {
            Some((
                lerp(fx, tx),
                lerp(fy, ty),
                lerp(fw as i64, tw as i64).max(1) as u32,
                lerp(fh as i64, th as i64).max(1) as u32,
            ))
        };
        let prev = a.prev;
        let (src_w, src_h) = (a.w as usize, a.h as usize);
        let bgg = a.bg_box;
        let px = &a.px;
        let bg = &a.bg;
        let (sw, sh) = self.screen_size();
        let fb = (unsafe { api::fb_map() }) as *mut u32;
        if fb.is_null() {
            self.zoom = None;
            return false;
        }
        let (bwx, bwy, bww, bwh) = bgg;
        // 1) 恢复：上一帧那块从干净底图**整行**拷回去（逐像素恢复在首帧
        //    63 万像素上要几十毫秒，整行 memcpy 只多一次地址计算）。
        if let Some((px0, py0, pw, ph)) = prev {
            for row in 0..ph as i64 {
                let dy = py0 + row;
                if dy < bwy as i64 || dy >= (bwy + bwh) as i64 {
                    continue;
                }
                let dx0 = px0.max(bwx as i64);
                let dx1 = (px0 + pw as i64).min((bwx + bww) as i64);
                if dx1 <= dx0 {
                    continue;
                }
                let sb = (dy - bwy as i64) as usize * bww as usize + (dx0 - bwx as i64) as usize;
                let db = dy as usize * sw as usize + dx0 as usize;
                let n = (dx1 - dx0) as usize;
                unsafe {
                    core::ptr::copy_nonoverlapping(bg.as_ptr().add(sb), fb.add(db), n);
                }
            }
        }
        // 2) 叠新缩略图：最近邻反采样 + alpha 混合（缩小 8 倍时双线性看不出
        //    差别，却要 4 倍算力）。
        if let Some((dx0, dy0, dw, dh)) = cur {
            if alpha > 0 {
                let ia = 255 - alpha;
                for row in 0..dh {
                    let dy = dy0 + row as i64;
                    if dy < 0 || dy >= sh as i64 {
                        continue;
                    }
                    let sy = (row as u64 * src_h as u64 / dh as u64) as usize;
                    let srow = sy.min(src_h.saturating_sub(1)) * src_w;
                    for col in 0..dw {
                        let dx = dx0 + col as i64;
                        if dx < 0 || dx >= sw as i64 {
                            continue;
                        }
                        let sx = (col as u64 * src_w as u64 / dw as u64) as usize;
                        let s = px[srow + sx.min(src_w.saturating_sub(1))];
                        let i = dy as usize * sw as usize + dx as usize;
                        let d = unsafe { *fb.add(i) };
                        let dr = (d >> 16) & 0xff;
                        let dg = (d >> 8) & 0xff;
                        let db = d & 0xff;
                        let sr = (s >> 16) & 0xff;
                        let sg = (s >> 8) & 0xff;
                        let sb = s & 0xff;
                        let r = (sr * alpha + dr * ia) / 255;
                        let g = (sg * alpha + dg * ia) / 255;
                        let b = (sb * alpha + db * ia) / 255;
                        unsafe { *fb.add(i) = (r << 16) | (g << 8) | b };
                    }
                }
            }
        }
        // 3) 只 flush"上一帧 ∪ 这一帧"这块：局部 transfer 才有 30fps，
        //    整屏 flush 光搬运就 8 MB。
        let mut dirty: Option<(u32, u32, u32, u32)> = None;
        for (rx, ry, rw, rh) in [prev, cur].into_iter().flatten() {
            let x0 = rx.max(0) as u32;
            let y0 = ry.max(0) as u32;
            let x1 = ((rx + rw as i64).max(0) as u32).min(sw);
            let y1 = ((ry + rh as i64).max(0) as u32).min(sh);
            if x1 > x0 && y1 > y0 {
                dirty = union_rect(dirty, (x0, y0, x1 - x0, y1 - y0));
            }
        }
        if let Some(d) = dirty {
            self.flush_pending = union_rect(self.flush_pending, d);
            self.flush_now();
        }
        // 4) 记账；t 到 1 就撤（此时 cur 是 None，只恢复了 prev，屏上干净）。
        let done = t >= 1.0;
        let mut n = 0u32;
        if let Some(a) = self.zoom.as_mut() {
            a.frames = a.frames.wrapping_add(1);
            a.prev = cur;
            a.last_ns = now;
            n = a.frames;
        }
        if n <= 4 || n % 8 == 0 {
            println!("[compd] zoom frame n={n} t={t:.2} dst={cur:?} a={alpha}");
        }
        if done {
            let total = self
                .zoom
                .as_ref()
                .map(|a| now.saturating_sub(a.start))
                .unwrap_or(0);
            self.zoom = None;
            println!("[compd] zoom done frames={n} total={}ms", total / 1_000_000);
        }
        !done
    }

    /// 把合成层按当前不透明度叠到屏上这块矩形里（§6.18）。
    ///
    /// 逐像素 lerp：`dst = dst*(1-a) + layer*a`。必须在"新桌面已经合进扫描
    /// 输出、但还没 `fb_flush`"这个窗口里做——所以调用点在 `present_frame`
    /// 里、`flush_now` 之前。混合完成后那块矩形一起 flush，屏上才是
    /// "新旧掺在一起"的一帧。
    fn fade_apply(&mut self, x: u32, y: u32, w: u32, h: u32) {
        if !self.fb_direct {
            return;
        }
        let Some(f) = self.fade.as_mut() else { return };
        let now = crate::now_ns();
        let t = if f.dur == 0 {
            1.0
        } else {
            ((now.saturating_sub(f.start)) as f32 / f.dur as f32).clamp(0.0, 1.0)
        };
        let a = ((1.0 - t) * 255.0).round() as u32;
        if a == 0 {
            return;
        }
        let (lw, lh) = (f.w as usize, f.h as usize);
        let dst = (unsafe { api::fb_map() }) as *mut u32;
        if dst.is_null() {
            return;
        }
        let x0 = x as usize;
        let y0 = y as usize;
        let x1 = (x + w) as usize;
        let y1 = (y + h) as usize;
        let ia = 255 - a;
        for row in y0..y1.min(lh) {
            let base = row * lw;
            let src_row = base;
            for col in x0..x1.min(lw) {
                let i = base + col;
                let d = unsafe { *dst.add(i) };
                let s = f.px[src_row + col];
                let dr = (d >> 16) & 0xff;
                let dg = (d >> 8) & 0xff;
                let db = d & 0xff;
                let sr = (s >> 16) & 0xff;
                let sg = (s >> 8) & 0xff;
                let sb = s & 0xff;
                let r = (sr * a + dr * ia) / 255;
                let g = (sg * a + dg * ia) / 255;
                let b = (sb * a + db * ia) / 255;
                unsafe { *dst.add(i) = (r << 16) | (g << 8) | b };
            }
        }
        f.frames = f.frames.wrapping_add(1);
    }

    fn present_frame(&mut self, rect: (u32, u32, u32, u32)) -> i32 {
        let (x, y, x1, y1) = rect;
        let w = x1.saturating_sub(x);
        let h = y1.saturating_sub(y);
        if w == 0 || h == 0 {
            return 0;
        }
        // 合成耗时记账（心跳里 ⇒ pr/pms）。QEMU 里"打字慢"要先分清是
        // 合成在烧 CPU，还是输入根本没到�?
        let t0 = crate::now_ms();
        let r = self.present_inner(x, y, w, h);
        // 这一次重合成覆盖了屏上指针那一块：底图已经不代表现在的画面�?
        // 下次移动指针不能直接把它贴回去（否则旧内容会被翻出来）�?
        if let Some((bx, by, bw, bh)) = self.cursor_bg_at {
            if x < bx + bw && bx < x + w && y < by + bh && by < y + h {
                self.cursor_bg_valid = false;
            }
        }
        self.present_n = self.present_n.wrapping_add(1);
        self.present_ms = self.present_ms.wrapping_add(crate::now_ms().saturating_sub(t0));
        // 合成层叠画（§6.18）：新桌面已经写进扫描输出，这里把旧桌面快照
        // 按剩余不透明度掺回去，然后才 flush——否则屏上先闪一帧纯新桌面。
        if self.fb_direct && self.fade.is_some() {
            self.fade_apply(x, y, w, h);
        }
        // 直写帧缓冲时，present 本身不再上屏：像素已经落在扫描输出里，只�?
        // 矩形并进 flush_pending。批量深度为 0 才立刻推（一�?COMMIT 的多�?
        // damage / 一次指针移动的两块都在批次里合成一条命令）�?
        if self.fb_direct && self.batch == 0 {
            self.flush_now();
        }
        0
    }

    /// 把攒着的 damage 立刻合掉并 flush（不等帧点）。
    ///
    /// 只有一个用途：抓"干净底图"之前必须确认屏上真的已经是那张干净画面。
    /// 帧节流（`pending`）会把擦除动作压到下一个帧点，直接抓就会抓到带窗口
    /// 残影的像素，后面每帧恢复都把残影翻出来。
    fn present_pending_now(&mut self) {
        if let Some(p) = self.pending.take() {
            self.pending_at = 0;
            let _ = self.present_frame(p);
        }
        self.flush_now();
    }

    /// `flush_pending` 的并集推给 GPU：一次 `TRANSFER_TO_HOST_2D` +
    /// `RESOURCE_FLUSH`，然后清账。直写模式下这是**唯一**的上屏点。
    fn flush_now(&mut self) {
        let Some((x, y, w, h)) = self.flush_pending.take() else { return };
        let t0 = crate::now_ms();
        unsafe { api::fb_flush(x, y, w, h) };
        STAT_BLIT.fetch_add(crate::now_ms().saturating_sub(t0), core::sync::atomic::Ordering::Relaxed);
    }

    /// 一帧上屏完成后放开它采样的那块 buffer（`buffer::EV_RELEASE`）。
    ///
    /// buffer 的归属只有客户端知道（shm 是它开的），所以这里只发事件：
    /// "你这一帧的内容已经进了屏幕，这块 shm 可以再画，或者直接 DESTROY
    /// 换一块新的"。没有 surface 挂 buffer（纯装饰/空 surface）就什么都不发。
    fn release_buffer<F>(&self, owner: u32, surface_id: u32, seq: u32, reply: &mut F)
    where
        F: FnMut(u16, u32, u32, &[u8]),
    {
        let bid = self
            .surfaces
            .iter()
            .find(|s| s.owner == owner && s.id == surface_id)
            .and_then(|s| s.buffer);
        if let Some(bid) = bid {
            // 同一块 buffer 还挂在别的 surface 上时不放开：那块还没采过。
            if self
                .surfaces
                .iter()
                .any(|s| s.owner == owner && s.buffer == Some(bid) && s.id != surface_id)
            {
                return;
            }
            reply(buffer::EV_RELEASE, bid, seq, &[]);
            STAT_RELEASE.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        }
    }

    pub fn present_stats(&self) -> (u32, u64) {
        (self.present_n, self.present_ms)
    }

    /// 累计合成层叠画帧数（心跳 `wf=`）。
    pub fn fade_frames(&self) -> u32 {
        self.fade_frames_total
    }

    /// 有攒着没合的 damage（主循环据此把 recv 超时压到 1ms，别错过站点）。
    pub fn has_pending(&self) -> bool {
        self.pending.is_some()
    }

    /// 到点就把攒下来的那块**一次性**合成掉（软件 vblank 的"帧点"）。
    /// 主循环每轮调一次；`frame_ms = 0` 时是空操作。
    pub fn frame_tick(&mut self) {
        // 拖放收尾的补帧（见 `repaint_at` 的注释）：到点就把落点窗口的整块
        // 再合成一次，屏上才不会留着"松手前一瞬"的提示。
        if let Some((r, t)) = self.repaint_at {
            if crate::now_ns() >= t {
                self.repaint_at = None;
                let _ = self.repaint_rects(r.0, r.1, r.2, r.3, 0, 0, 0, 0);
            }
        }
        // 合成层推进（§6.18）：切桌面期间每轮都要"整屏重合成 + 叠旧桌面"，
        // 所以这里把 pending 定成整屏、并把帧点清 0 强制当轮就合——过渡只有
        // 220ms，等帧点会把帧数压到两三帧，看不出淡入。
        let fade_step = self.fade.as_ref().map(|f| {
            let t = if f.dur == 0 {
                1.0
            } else {
                ((crate::now_ns().saturating_sub(f.start)) as f32 / f.dur as f32).clamp(0.0, 1.0)
            };
            (f.w, f.h, t, f.frames)
        });
        if let Some((lw, lh, t, n)) = fade_step {
            if t >= 1.0 {
                // 收尾：先把合成层撤掉，再整屏合一次干净帧（否则最后一帧
                // 还带着 a≈1/255 的旧像素）。
                self.fade = None;
                self.fade_frames_total = self.fade_frames_total.wrapping_add(n);
                println!("[compd] ws-fade done frames={n}");
            }
            self.pending = Some((0, 0, lw, lh));
            self.next_frame_ns = 0;
        }
        // 收起动画（§6.25）：自己推进一帧（恢复上一帧 + 叠缩略图 + 局部 flush），
        // **不碰 pending**——整屏重合成在 1G 机型上 120ms/帧，只有 4 帧，30fps
        // 必须走"只改缩略图那块"这条便宜路。
        if self.zoom.is_some() {
            self.zoom_tick();
        }
        // 过渡队列（§6.16 吸附落位 / §6.17 切桌面滑入）：每轮推进一次位置，
        // 伤害由搬移自己记账；跑完的从队列里摘掉。
        if !self.anims.is_empty() {
            let now = crate::now_ns();
            let mut keep: Vec<SnapAnim> = Vec::with_capacity(self.anims.len());
            for a in core::mem::take(&mut self.anims) {
                if a.idx >= self.windows.len() {
                    continue;
                }
                let t = if a.dur == 0 {
                    1.0
                } else {
                    ((now.saturating_sub(a.start)) as f32 / a.dur as f32).clamp(0.0, 1.0)
                };
                // ease-out cubic：起步快、收尾慢，落位有"吸附"的手感。
                let e = 1.0 - (1.0 - t) * (1.0 - t) * (1.0 - t);
                let (w, h, ox, oy) = {
                    let win = &self.windows[a.idx];
                    (win.w, win.h, win.x, win.y)
                };
                let nx = (a.from.0 as f32 + (a.to.0 as f32 - a.from.0 as f32) * e).round() as u32;
                let ny = (a.from.1 as f32 + (a.to.1 as f32 - a.from.1 as f32) * e).round() as u32;
                if (nx, ny) != (ox, oy) {
                    self.move_window_to(a.idx, nx, ny, w, h);
                    let _ = self.repaint_rects(ox, oy, w, h, nx, ny, w, h);
                }
                if t < 1.0 {
                    keep.push(a);
                }
            }
            self.anims = keep;
        }
        if self.frame_ns == 0 {
            return;
        }
        let Some(p) = self.pending.take() else { return };
        let now = crate::now_ns();
        // 兜底：`pending` 攒着但是帧点一直不到（拖放期间 `fb_vblank` 的
        // 显示时钟可能整段停住——实测 DND 按住不动 6 秒 `pr` 一次不涨，
        // 屏上连顶栏时钟都不走了），**超时 20ms 就必须自己合成一次**，
        // 否则那段 damage 会一直躺到下一次真有帧点为止。
        let overdue = self.pending_at != 0 && now.saturating_sub(self.pending_at) > 20_000_000;
        if now < self.next_frame_ns && !overdue {
            self.pending = Some(p);
            return;
        }
        self.next_frame_ns = self.next_frame_point();
        self.pending_at = 0;
        if p.2 > p.0 && p.3 > p.1 {
            let _ = self.present_frame(p);
        }
    }

    /// Alt+F：把焦点窗口切成/切回全屏（与 `SET_STATE{FULLSCREEN}` 同一条
    /// 路径：记浮动几何 → 铺满输出 → 通知客户端）。返回 (owner, body)。
    pub fn toggle_fullscreen(&mut self) -> Option<(u32, Vec<u8>)> {
        // 目标窗口：优先焦点窗口；`self.focus` 只记"被点过的最上层顶层窗"，
        // 桌面外壳（panel 角色）或纯键盘焦点（seat.focus 有、objects 没有）
        // 时它是 None——这时退到 z 序最上面的普通顶层窗，跟 Alt+Tab 一致。
        // 否则 Alt+F 会静默什么也不做（实测就是这么卡住的）。
        let idx = match self.focus.and_then(|(o, i)| {
            self.windows
                .iter()
                .position(|w| w.owner == o && w.id == i)
        }) {
            Some(i) => i,
            None => {
                let mut best: Option<usize> = None;
                for (i, w) in self.windows.iter().enumerate() {
                    if !matches!(w.role, window::role::TOPLEVEL) {
                        continue;
                    }
                    if w.state & window::state::MINIMIZED != 0 {
                        continue;
                    }
                    if best.map(|b| self.windows[b].z < w.z).unwrap_or(true) {
                        best = Some(i);
                    }
                }
                let Some(b) = best else {
                    println!("[compd] fullscreen: no target window");
                    return None;
                };
                b
            }
        };
        let (owner, id) = (self.windows[idx].owner, self.windows[idx].id);
        let (sw, sh) = self.screen_size();
        let full = self.windows[idx].state & window::state::FULLSCREEN != 0;
        let (nx, ny, nw, nh, new_state) = if full {
            let f = self.windows[idx].float_rect;
            (f.0, f.1, f.2, f.3, window::state::FLOATING)
        } else {
            (0, 0, sw, sh, window::state::FULLSCREEN)
        };
        let (ox, oy, ow, oh) = {
            let w = &self.windows[idx];
            (w.x, w.y, w.w, w.h)
        };
        {
            let win = &mut self.windows[idx];
            if !full {
                win.float_rect = (ox, oy, ow, oh);
            }
            win.state = new_state;
            win.snap = 0;
        }
        self.move_window_to(idx, nx, ny, nw, nh);
        self.repaint_rects(ox, oy, ow, oh, nx, ny, nw, nh);
        let body = self.conf_body(owner, id);
        Some((owner, body))
    }

    /// §4.3 直扫判定：整屏只有一扇**全屏**窗口、没有浮层/预览，就把这扇窗的
    /// 单张 surface 缓冲直接写进扫描输出（不画装饰、不算落影、不做混合）。
    /// 返回 `(buf_x, buf_y, buf_w, buf_h, ptr, stride)`。
    ///
    /// 为什么这不是"合成器整屏直写"：那条路（`SCANOUT_DIRECT`）说的是**目标**
    /// 是 fb；这里要求**源**也是客户端缓冲本身，中间没有第二块像素。真正的
    /// 零拷贝（scanout resource 直接指向客户端页）要 virtio_gpu 把客户端页
    /// attach 成 resource，属下一步（§6.22 记录了接口面）。
    fn direct_client(&self) -> Option<(u32, u32, u32, u32, *mut u32, u32)> {
        let mut why: &'static str = "";
        let r = self.direct_client_probe(&mut why);
        // 只在"失败原因变了"时打一行：验收靠串口，不靠反复猜。
        static LAST: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
        let code = match (r.is_some(), why) {
            (true, _) => 0u32,
            (false, "no-fb") => 1,
            (false, "overlay") => 2,
            (false, "multi") => 3,
            (false, "no-window") => 4,
            (false, "not-full") => 5,
            (false, "rect") => 6,
            (false, "buf") => 7,
            _ => 8,
        };
        let prev = LAST.load(core::sync::atomic::Ordering::Relaxed);
        if prev != code {
            LAST.store(code, core::sync::atomic::Ordering::Relaxed);
            if code != 0 {
                println!("[compd] scanout: composite ({why})");
            }
        }
        r
    }

    fn direct_client_probe(&self, why: &mut &'static str) -> Option<(u32, u32, u32, u32, *mut u32, u32)> {
        if !self.fb_direct || !self.fb_owned {
            *why = "no-fb";
            return None;
        }
        if self.snap_preview.is_some() || self.drag_hover.is_some() {
            *why = "overlay";
            return None;
        }
        let (sw, sh) = self.screen_size();
        // 候选：当前桌面上唯一一扇可见的普通顶层窗。**panel 完全不参与判定**
        // ——全屏独占时桌面外壳的顶栏/程序坞本来就不该出现（macOS 全屏、Win32
        // 全屏独占同义）；要它出现就说明这扇窗根本不该走直扫。
        let mut only: Option<&Window> = None;
        for w in self.windows.iter() {
            if w.state & window::state::MINIMIZED != 0 {
                continue;
            }
            if w.role != window::role::TOPLEVEL {
                continue;
            }
            if w.ws != self.ws {
                continue;
            }
            if only.is_some() {
                *why = "multi";
                return None;
            }
            only = Some(w);
        }
        let Some(w) = only else {
            *why = "no-window";
            return None;
        };
        if w.state & window::state::FULLSCREEN == 0 {
            *why = "not-full";
            return None;
        }
        if (w.x, w.y, w.w, w.h) != (0, 0, sw, sh) {
            *why = "rect";
            return None;
        }
        let sid = *w.surfaces.first()?;
        let s = self
            .surfaces
            .iter()
            .find(|s| s.owner == w.owner && s.id == sid)?;
        let b = self
            .buffers
            .iter()
            .find(|b| b.owner == s.owner && Some(b.id) == s.buffer)?;
        // 判定用**缓冲尺寸**，不用 surface 尺寸：surface 的 w/h 是它 CREATE
        // 时那一份（compd 至今没有 surface 改尺寸的请求，客户端 resize 只换
        // buffer 不改 surface），拿 `min(s.w, b.w)` 判断永远停在窗口出生时
        // 的尺寸——全屏后 buffer 长到整屏了也进不去。
        let bw = b.w;
        let bh = b.h;
        // 客户端还没按全屏尺寸重排完（缓冲小于屏幕）就不能直扫：直扫没有
        // 第二块像素，缓冲没盖满的地方会留下上一帧的残像。**注意是"盖满"
        // 不是"相等"**：客户端按 64 对齐分配（1920x1080 的窗拿到的是
        // 1920x1088 的缓冲），等值判断会让全屏永远进不了快速路径。
        if bw < sw || bh < sh {
            *why = "buf";
            static DBG: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
            static LW: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
            static LH: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
            if w.state & window::state::FULLSCREEN != 0
                && (!DBG.swap(true, core::sync::atomic::Ordering::Relaxed)
                    || LW.load(core::sync::atomic::Ordering::Relaxed) != bw
                    || LH.load(core::sync::atomic::Ordering::Relaxed) != bh)
            {
                LW.store(bw, core::sync::atomic::Ordering::Relaxed);
                LH.store(bh, core::sync::atomic::Ordering::Relaxed);
                println!(
                    "[compd] scanout: buf {}x{} str={} surf={}x{} screen={}x{}",
                    bw, bh, b.w, s.w, s.h, sw, sh
                );
            }
            return None;
        }
        // 起源固定按缓冲 (0,0) 算：全屏窗没有装饰，客户区左上就是窗口左上，
        // 也就是屏幕左上。surface 的 x/y 是它在 CREATE 时记录的（含当时的
        // 标题栏偏移），全屏后它停在 y=28 这种"历史值"上，不能拿来当起源。
        Some((0, 0, bw, bh, b.ptr, b.w))
    }

    /// 直扫一帧（§4.3 / §6.23）。
    ///
    /// 优先走**真零拷贝**：把这块客户端 shm 直接 `SYS_SCANOUT_BIND` 成 scanout 0
    /// 的源，之后每帧只发 `SYS_SCANOUT_FLUSH(damage)`——宿主按矩形从客机缓冲
    /// 直接取像素，客机侧**一次 memcpy 都没有**。
    ///
    /// 退回路线（shm 是散页、或没有 GPU 后端）：老的"逐行 memcpy 进 fb"。
    fn present_direct(&mut self, x: u32, y: u32, w: u32, h: u32) -> Option<i32> {
        let (bx, by, bw, bh, ptr, stride) = self.direct_client()?;
        let cap = self.direct_cap_of()?;
        if !self.direct_bound || self.direct_cap != cap {
            if self.direct_bound {
                unsafe { api::scanout_unbind() };
                self.direct_bound = false;
                self.direct_cap = 0;
            }
            let rc = unsafe { api::scanout_bind(cap as i64, stride) };
            if rc == 0 {
                self.direct_bound = true;
                self.direct_cap = cap;
                // 绑定那一刻屏幕上是上一次合成的画面（桌面 + 小窗），
                // scanout 已经换成客户端缓冲，必须有**一整块**把它盖掉。
                let (sw, sh) = self.screen_size();
                let _ = unsafe {
                    api::scanout_flush(0, 0, bw.min(sw), bh.min(sh))
                };
                if !self.direct_logged {
                    self.direct_logged = true;
                    println!(
                        "[compd] scanout=zero-copy {bw}x{bh} stride={stride} cap={cap}"
                    );
                }
                return Some(0);
            }
            if !self.direct_logged {
                self.direct_logged = true;
                println!("[compd] scanout: bind rc={rc} -> memcpy path");
            }
        }
        if self.direct_bound {
            // 已经绑着：只刷 damage。没有 memcpy，也没有 fb。
            let x = x.min(bw);
            let y = y.min(bh);
            let w = w.min(bw - x);
            let h = h.min(bh - y);
            if w == 0 || h == 0 {
                return Some(0);
            }
            let rc = unsafe { api::scanout_flush(x, y, w, h) };
            return Some(if rc == 0 { 0 } else { -5 });
        }
        // ── 兜底：逐行 memcpy 进 fb（vk.target 就是映射进来的帧缓冲）──
        let vk = self.vk.as_mut()?;
        let tw = vk.target.width as usize;
        let th = vk.target.height as usize;
        // 进快速路径的第一帧必须整屏刷一遍：fb 里现在还是"上一次合成"的
        // 内容（可能是桌面 + 小窗），只按增量直扫会留下那层残像。
        let (x, y, w, h) = if self.direct_logged {
            (x, y, w, h)
        } else {
            (0, 0, (bw as usize).min(tw) as u32, (bh as usize).min(th) as u32)
        };
        let x = x.min(bw);
        let y = y.min(bh);
        let w = w.min(bw - x);
        let h = h.min(bh - y);
        if w == 0 || h == 0 {
            return Some(0);
        }
        let dst = vk.target.pixels_mut();
        for row in 0..h as usize {
            let sy = (by + y) as usize + row;
            let dx = (bx + x) as usize;
            let dy = sy;
            if sy >= bh as usize || dy >= th || dx + w as usize > tw {
                break;
            }
            let src = (ptr as usize) + (sy * stride as usize + dx) * 4;
            unsafe {
                let s = core::slice::from_raw_parts(src as *const u32, w as usize);
                let d0 = dy * tw + dx;
                dst[d0..d0 + w as usize].copy_from_slice(s);
            }
        }
        self.flush_pending = union_rect(self.flush_pending, (x, y, w, h));
        if !self.direct_logged {
            self.direct_logged = true;
            println!("[compd] scanout=direct-client {w}x{h} surf={}", w * h);
        }
        Some(0)
    }

    /// 直扫候选窗口当前那张缓冲的 shm cap（`SYS_SCANOUT_BIND` 要它）。
    fn direct_cap_of(&self) -> Option<u32> {
        let (sw, sh) = self.screen_size();
        let w = self
            .windows
            .iter()
            .find(|w| {
                w.role == window::role::TOPLEVEL
                    && w.state & window::state::MINIMIZED == 0
                    && w.ws == self.ws
                    && w.state & window::state::FULLSCREEN != 0
                    && (w.x, w.y, w.w, w.h) == (0, 0, sw, sh)
            })?;
        let sid = *w.surfaces.first()?;
        let s = self
            .surfaces
            .iter()
            .find(|s| s.owner == w.owner && s.id == sid)?;
        let b = self
            .buffers
            .iter()
            .find(|b| b.owner == s.owner && Some(b.id) == s.buffer)?;
        Some(b.cap)
    }

    /// 当前输出缩放（千分数），供 `output::INFO` 上报（§4.1）。
    pub fn output_scale(&self) -> u32 {
        scale_milli()
    }

    /// 改输出缩放并整屏重画（Alt+0 循环 100/125/150%，用来现场验收 §4.1）。
    /// 装饰（标题栏/按钮/圆角/落影/指针）按新值重画；客户端会收到一条
    /// `output::EV_CHANGED`，自己重排一遍。
    pub fn set_scale_milli(&mut self, v: u32) -> u32 {
        let v = v.clamp(500, 3000);
        SCALE_MILLI.store(v, core::sync::atomic::Ordering::Relaxed);
        // 落影是按尺寸缓存的：换了 scale，PAD/羽化都变了，旧缓冲必须作废。
        if let Some(vk) = self.vk.as_mut() {
            vk.shadows.clear();
        }
        let (sw, sh) = self.screen_size();
        if sw > 0 && sh > 0 {
            let _ = self.present(0, 0, sw, sh);
        }
        v
    }

    /// A/B 开关（§4.4）：在"有 VK 走 VK"和"强制 CPU 兜底"之间切换，并把整屏
    /// 重合成一次，好让两条路径在同一台机器、同一次开机里直接被对比。
    /// 返回切换后的状态（true = 现在走 CPU）。
    pub fn toggle_present(&mut self) -> bool {
        self.force_sw = !self.force_sw;
        let (sw, sh) = self.screen_size();
        if sw > 0 && sh > 0 {
            let _ = self.present(0, 0, sw, sh);
        }
        self.force_sw
    }

    fn present_inner(&mut self, x: u32, y: u32, w: u32, h: u32) -> i32 {
        let Some(scene) = self.scene.as_ref() else { return -1 };
        let (sw, sh) = (scene.w, scene.h);
        let x = x.min(sw);
        let y = y.min(sh);
        let w = w.min(sw - x);
        let h = h.min(sh - y);
        if w == 0 || h == 0 {
            return 0;
        }
        let len = w as usize * h as usize;
        {
            let Some(scene) = self.scene.as_mut() else { return -1 };
            if !scene.ensure(len) {
                return -12;
            }
        }
        // §4.3：全屏独占 + 扫描输出直写 → 不合成、不画装饰，一块直扫。
        if let Some(r) = self.present_direct(x, y, w, h) {
            return r;
        }
        // 退出直扫（窗口还原/多窗/浮层）：如果 scanout 还指着客户端缓冲，
        // 必须解绑回 framebuffer，并**整屏重画一次**——直扫期间没人写 fb。
        if self.direct_bound {
            unsafe { api::scanout_unbind() };
            self.direct_bound = false;
            self.direct_cap = 0;
            self.direct_logged = false;
            if sw > 0 && sh > 0 {
                let _ = self.present(0, 0, sw, sh);
            }
            return 0;
        }
        self.direct_logged = false;
        if !self.force_sw && self.ensure_vk(sw, sh) {
            self.present_vk(x, y, w, h)
        } else {
            self.present_sw(x, y, w, h)
        }
    }

    /// 呈现一块窗�?damage，但把矩形外扩到阴影覆盖范围�?
    ///
    /// 只按 surface 自身矩形重合成会把阴影留在屏外（第一�?commit 时阴影整�?
    /// 被裁掉，表现�?根本没有阴影"）；外扩 PAD�? 落影偏移）后，阴影与
    /// 窗口边缘背景都在同一块里重画�?
    fn present_expanded(&mut self, x: u32, y: u32, w: u32, h: u32) -> i32 {
        let (sw, sh) = self.screen_size();
        if sw == 0 || sh == 0 {
            return 0;
        }
        let pad = sc(SHADOW_PAD) as i64;
        let drop = sc(SHADOW_DROP as u32) as i64;
        let x0 = (x as i64 - pad).max(0);
        let y0 = (y as i64 - pad).max(0);
        let x1 = ((x + w) as i64 + pad).min(sw as i64);
        let y1 = ((y + h) as i64 + pad + drop).min(sh as i64);
        if x1 <= x0 || y1 <= y0 {
            return 0;
        }
        self.present(x0 as u32, y0 as u32, (x1 - x0) as u32, (y1 - y0) as u32)
    }

    fn present_vk(&mut self, x: u32, y: u32, w: u32, h: u32) -> i32 {
        // 临时表池化（§6.17）：进主体前把池子 `take` 出来，出来再还回去。
        // 包一层是因为主体里有三处提前返回（direct、scene 缺失、成功），
        // 逐处手动还容易漏；容量只在第一帧长起来，之后每帧零分配。
        let surfs = core::mem::take(&mut self.v_surfs);
        let bars = core::mem::take(&mut self.v_bars);
        let frames = core::mem::take(&mut self.v_frames);
        let clips = core::mem::take(&mut self.v_clips);
        let draw = core::mem::take(&mut self.v_draw);
        let order = core::mem::take(&mut self.v_order);
        let r = self.present_vk_body(x, y, w, h, surfs, bars, frames, clips, draw, order);
        r
    }

    #[allow(clippy::too_many_arguments)]
    fn present_vk_body(
        &mut self,
        x: u32,
        y: u32,
        w: u32,
        h: u32,
        mut surfs: Vec<(u32, u32, u32, u32, *mut u32, u32, bool, u32, (u32, u32, u32, u32), bool, (u32, u32, u32, u32))>,
        mut bars: Vec<(u32, u32, u32, u32, u32, bool)>,
        mut frames: Vec<(u32, u32, u32, u32, u32, u32)>,
        mut clips: Vec<(i32, i32, i32, i32)>,
        mut draw: Vec<(u32, u8, usize)>,
        mut order: Vec<usize>,
    ) -> i32 {
        STAT_LASTW.store(w as u64, core::sync::atomic::Ordering::Relaxed);
        STAT_LASTH.store(h as u64, core::sync::atomic::Ordering::Relaxed);
        // damage 搬移（�?5.5）：拖动一帧只�?整块位移 + 补边"�?
        // 前提是本�?present 的矩形同时罩住旧位置与新位置——拖动一定是
        // 旧∪新的外扩矩形，成立；万一不成立就整帧退回常规定路，不会画错�?
        let shift_opt = match self.shift {
            Some(s) => {
                let x0 = s.ox.min(s.nx) as i64;
                let y0 = s.oy.min(s.ny) as i64;
                let x1 = s.ox.max(s.nx) as i64 + s.w as i64;
                let y1 = s.oy.max(s.ny) as i64 + s.h as i64;
                if s.w > 0
                    && s.h > 0
                    && (x as i64) <= x0
                    && (y as i64) <= y0
                    && (x + w) as i64 >= x1
                    && (y + h) as i64 >= y1
                {
                    Some(s)
                } else {
                    None
                }
            }
            None => None,
        };
        if shift_opt.is_some()
            && STAT_SHIFT_OK.fetch_add(1, core::sync::atomic::Ordering::Relaxed) == 0
        {
            println!("[compd] drag shift applied");
        }
        // 可绘制快照。挂到窗口上�?surface 用窗口的 z（窗口抬升时内容跟着走）�?
        // 没挂窗口的历史客户端仍用自己�?z�?
        // 元组末尾两个字段：`skip_content`（这块像素由整块搬移提供，不要再贴）
        // �?`hole`（阴影要挖掉的矩形，搬移时是整窗，平时是内容区）�?
        // 每帧用的临时表复用（§6.17）：进来时已从池子里 `take` 出来，这里只清长度。
        surfs.clear();
        bars.clear();
        // 整窗 1px 外框：把内容框在窗口里，视觉上"内容建立在窗口之上"，
        // 而不是浮在桌面上一块贴片。与标题栏同一 z、同一帧。
        frames.clear();
        order.clear();
        order.extend(0..self.surfaces.len());
        {
            order.sort_by_key(|&i| self.surfaces[i].z);
            for &i in order.iter() {
                let s = &self.surfaces[i];
                let Some(b) = self.buffers.iter().find(|b| b.owner == s.owner && Some(b.id) == s.buffer) else { continue };
                // buffer 尺寸就是**内容尺寸**：应用在窗口 resize 时会换一�?
                // 新的后备缓冲（Windows �?redirection surface 同理），
                // surface 自己记录的旧尺寸只当历史，不再拿它卡内容�?
                let bw = b.w;
                let bh = b.h;
                if bw == 0 || bh == 0 {
                    continue;
                }
                let mut z = s.z;
                let mut clip = (s.x, s.y, bw, bh);
                let mut hidden = false;
                let mut skip_content = false;
                let mut hole = clip;
                for win in &self.windows {
                    if win.owner == s.owner && win.surfaces.contains(&s.id) {
                        z = win.z;
                        // 最小化的窗口整体不上屏（几何还留在 float_rect 里）
                        hidden = win.state & window::state::MINIMIZED != 0
                            // 别的虚拟桌面上的窗口整体不上屏（几何/缓冲照旧保留，
                            // 切回来只是重新合成）。panel（顶栏/程序坞）跨桌面常驻。
                            || (win.ws != self.ws && win.role != window::role::PANEL);
                        // 内容裁到窗口内容区：内容不许盖到标题�?边框上�?
                        if let Some((_whole, content)) = window_rects(&self.windows, s.owner, s.id) {
                            clip = content;
                        }
                        // 阴影的尺寸/挖洞**只认窗口矩形**，不认 surface 与后备缓冲：
                        // 吸附/最大化之后客户端还没提交新尺寸缓冲的那一秒里，如果
                        // 拿 buffer 尺寸当阴影，就会在窗口下方留一块按旧尺寸画的
                        // 深色带（实测 980×648 的那块，5 秒后客户端换缓冲才自愈）。
                        hole = (win.x, win.y, win.w, win.h);
                        // 正在搬移的窗口：内容已经在屏上（整块移过去）�?
                        // 这一帧不要再贴一次；阴影照旧要画，挖洞按**整窗**�?
                        if let Some(shift) = shift_opt {
                            if shift.owner == s.owner && shift.id == win.id {
                                skip_content = true;
                                hole = (win.x, win.y, win.w, win.h);
                            }
                        }
                        break;
                    }
                }
                if hidden {
                    continue;
                }
                surfs.push((s.x, s.y, bw, bh, b.ptr, b.w, b.argb, z, clip, skip_content, hole));
            }
            // SSD 窗口的标题栏�?compd 画：客户端只交内容区，不再自己画标题�?
            // （�?6.7 的双画就靠这条消掉）�?
            for win in &self.windows {
                if win.deco != window::deco::SSD {
                    continue;
                }
                // 最小化/隐藏的窗口连标题栏一起收起来（别的桌面同理）
                if win.state & window::state::MINIMIZED != 0
                    || (win.ws != self.ws && win.role != window::role::PANEL)
                {
                    continue;
                }
                // 全屏窗口不画装饰：标题栏会盖住客户端内容（§4.3 的直扫前提
                // 就是"整屏都是客户端的东西"）。
                if win.state & window::state::FULLSCREEN != 0 {
                    continue;
                }
                let bar_h = sc(TITLEBAR_H).min(win.h);
                if bar_h == 0 || win.w == 0 {
                    continue;
                }
                // 搬移中的窗口：标题栏与外框随整块一起移过去，不重画�?
                if let Some(shift) = shift_opt {
                    if shift.owner == win.owner && shift.id == win.id {
                        continue;
                    }
                }
                let focused = self.focus == Some((win.owner, win.id));
                bars.push((win.x, win.y, win.w, bar_h, win.z, focused));
                frames.push((win.x, win.y, win.w, win.h, win.z, BAR_RULE));
            }
        }
        // 拖放落点框：和吸附预览走**完全同一条**路径（frames + z = MAX-1）。
        // 之前用 z = u32::MAX 时像素进了打包缓冲、flush 也覆盖，真机上却恒不可见
        // （§6.13）；而 z = MAX-1 的吸附蓝框是可见的，所以这里对齐成 MAX-1。
        // 画在吸附预览之前 → 同时出现时吸附框压在上面。
        if let Some(r) = self.drag_hover {
            frames.push((r.0, r.1, r.2, r.3, u32::MAX - 1, DND_ACCENT));
        }
        // 吸附预览：同样走 frames（蓝色 2px 框），z 比落点框低一档。
        if let Some(r) = self.snap_preview {
            frames.push((r.0, r.1, r.2, r.3, u32::MAX - 1, SNAP_ACCENT));
        }
        let cursor = if self.hide_cursor { None } else { self.cursor };
        // 形态要在借 `vk` 之前定：命中窗口的 owner 声明（SET_CURSOR）决定
        // 这一帧画箭头还是文本 I 形，`hit` 借的是 `self` 的不可变视图。
        let cursor_shape = if let Some(c) = cursor {
            self.cursor_shape_at(c)
        } else {
            CURSOR_ARROW
        };
        // 本帧要贴几张窗口纹理。合成器的每帧成本就是这个数 × 一个四边形�?
        // 与窗口里画了什么、图元多少完全无关（像素是应用自己画的）�?
        STAT_QUADS.store(surfs.len() as u64, core::sync::atomic::Ordering::Relaxed);
        let fmt = FORMAT_B8G8R8A8_UNORM;
        // 光栅器按 scissor 只遍历这块矩形：合成一帧的 CPU 成本正比�?
        // damage 面积，而不是窗口面积（内容�?20px 高时�?30 倍）�?
        let scissor = (x as i32, y as i32, (x + w) as i32, (y + h) as i32);
        // 本帧的**合成区域**（可能多块）。
        // 常规帧只有一块 = 整个 damage；拖动搬移帧是"旧矩形 − 新矩形"的四条边带，
        // 新矩形那块像素由 memmove 提供，任何 quad 都不许再画上去。
        clips.clear();
        match shift_opt {
            None => clips.push((x as i32, y as i32, (x + w) as i32, (y + h) as i32)),
            Some(s) => {
                let (nx, ny) = (s.nx as i32, s.ny as i32);
                let (bw, bh) = (s.w as i32, s.h as i32);
                let (ux1, uy1) = ((x + w) as i32, (y + h) as i32);
                // 上 / 下 / 左 / 右：整块 damage 矩形里、**新矩形之外**的部分。
                // 用 union 而不是旧矩形来切，是为了把新窗口的阴影外沿（窗口外面
                // 那一圈）也覆盖进来——只切旧矩形的话外沿会留下一帧的旧阴影。
                let cands = [
                    (x as i32, y as i32, ux1, ny),
                    (x as i32, ny + bh, ux1, uy1),
                    (x as i32, ny, nx, ny + bh),
                    (nx + bw, ny, ux1, ny + bh),
                ];
                for (a, b, c2, d) in cands {
                    let r = (a.max(x as i32), b.max(y as i32), c2.min(ux1), d.min(uy1));
                    if r.2 > r.0 && r.3 > r.1 {
                        clips.push(r);
                    }
                }
            }
        }
        let lowest_z = surfs.iter().map(|s| s.7).min().unwrap_or(0);
        // ==== 全遮挡剔除 ====
        // 一块 surface 若被**更高 z 的不透明** surface 完整盖住，它这一帧的
        // 像素结果一定看不见：内容不必贴（阴影仍照旧画——它探出在窗口外面，
        // 可能露在遮挡者之外）。这里只判定"矩形完整包含"这种一眼能定的情形，
        // 部分遮挡仍走原路径（按带切分排在下一步）。
        let mut occl_hidden: Vec<bool> = vec![false; surfs.len()];
        for i in 0..surfs.len() {
            let si = surfs[i];
            if si.6 || si.9 {
                continue; // 半透明内容 / 正在搬移的窗口不参与剔除
            }
            let a0x = si.0.max(x).max(si.8 .0);
            let a0y = si.1.max(y).max(si.8 .1);
            let a1x = (si.0 + si.2).min(x + w).min(si.8 .0.saturating_add(si.8 .2));
            let a1y = (si.1 + si.3).min(y + h).min(si.8 .1.saturating_add(si.8 .3));
            if a1x <= a0x || a1y <= a0y {
                continue;
            }
            for j in 0..surfs.len() {
                if i == j {
                    continue;
                }
                let sj = surfs[j];
                if sj.7 <= si.7 || sj.6 {
                    continue;
                }
                let b0x = sj.0.max(x).max(sj.8 .0);
                let b0y = sj.1.max(y).max(sj.8 .1);
                let b1x = (sj.0 + sj.2).min(x + w).min(sj.8 .0.saturating_add(sj.8 .2));
                let b1y = (sj.1 + sj.3).min(y + h).min(sj.8 .1.saturating_add(sj.8 .3));
                if b1x <= b0x || b1y <= b0y {
                    continue;
                }
                if b0x <= a0x && b0y <= a0y && b1x >= a1x && b1y >= a1y {
                    occl_hidden[i] = true;
                    STAT_OCCL.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
                    break;
                }
            }
        }

        let vk = match self.vk.as_mut() {
            Some(v) => v,
            None => return -1,
        };
        let (sw, sh) = (vk.target.width, vk.target.height);
        let img = &mut vk.target;
        // ==== damage 搬移第一步：整块位移 ====
        // **必须发生在任何合成之前**：后面的底色填充与 quad 只覆盖边带，但源块
        // 一旦先被底色盖住，搬过去的就是底色（SI9 的竖直条纹拖影）。
        // `ptr::copy` 是 memmove 语义（目标在源右边/下边时自动倒序），一次到位。
        if let Some(s) = shift_opt {
            let stride = img.width as usize;
            let ct = img.height as usize;
            let px = img.pixels_mut();
            if s.nx as usize + s.w as usize <= stride
                && s.ny as usize + s.h as usize <= ct
                && s.ox as usize + s.w as usize <= stride
                && s.oy as usize + s.h as usize <= ct
            {
                let base = px.as_mut_ptr();
                // 行序必须反过来：向下移（ny > oy）时先搬最下面一行。
                // 逐行 `ptr::copy` 只保证**单行内**的 memmove 语义，跨行的重叠
                // 得靠搬行顺序——正序搬会把还没读的源行先覆盖掉，屏上表现为
                // 一串斜向条纹拖影（这就是 S12 那一版）。
                let downs = s.ny > s.oy;
                for k in 0..s.h as usize {
                    let row = if downs { s.h as usize - 1 - k } else { k };
                    let so = (s.oy as usize + row) * stride + s.ox as usize;
                    let dof = (s.ny as usize + row) * stride + s.nx as usize;
                    unsafe {
                        core::ptr::copy(base.add(so), base.add(dof), s.w as usize);
                    }
                }
            }
        }
        let tfill0 = crate::now_ms();
        // 只把**本次要上屏的那块矩形**铺成桌面底色。以前这里是
        // `img.pixels_mut().fill(...)`：每帧把整屏�?280×800 = 4MB�?
        // memset 一遍，然后才画一块几百像素高的矩形。TTY 不经过合成器�?
        // 所以只�?GUI 受影响：每敲一个键、每来一行输出都要白�?4MB �?
        // 内存带宽（在 QEMU TCG 下就是几十毫秒）——GUI 打字慢、程序开�?
        // 慢、打印慢，都是这一笔�?
        {
            let stride = img.width as usize;
            // 不透明窗口内容�?1:1 覆盖它下面那一块（`blit_opaque` / 不透明纹理
            // 采样都不混合）。所以铺底色时把这些列跳过去——整�?980×620 �?
            // damage 里有九成以上会被内容全覆盖，白填一遍等于每帧多�?2MB�?
            // 阴影只画在内容矩�?*�?*，不受影响�?
            let mut occl: Vec<(u32, u32, u32, u32)> = Vec::new();
            for s in surfs.iter() {
                let (c2, c3, c4, c5) = s.8;
                if s.6 || s.9 {
                    // s.6 = argb（半透明，底色还得先铺）；s.9 = 搬移中的窗口
                    // （这一帧不往上贴，腾空区域必须铺底色，否则留窗影）。
                    continue;
                }
                let ix = s.0.max(x).max(c2);
                let iy = s.1.max(y).max(c3);
                let ix2 = (s.0 + s.2).min(x + w).min(c2.saturating_add(c4));
                let iy2 = (s.1 + s.3).min(y + h).min(c3.saturating_add(c5));
                if ix2 > ix && iy2 > iy {
                    occl.push((ix, iy, ix2, iy2));
                }
            }
            // 搬移帧：新位置整块会�?memmove 盖住，底色也不必铺�?
            if let Some(shift) = shift_opt {
                occl.push((
                    shift.nx,
                    shift.ny,
                    shift.nx + shift.w,
                    shift.ny + shift.h,
                ));
            }
            let mut segs: Vec<(u32, u32)> = Vec::with_capacity(occl.len());
            let px = img.pixels_mut();
            for row in y..(y + h) {
                let base = row as usize * stride;
                segs.clear();
                for &(ox0, oy0, ox1, oy1) in occl.iter() {
                    if row >= oy0 && row < oy1 {
                        segs.push((ox0.max(x), ox1.min(x + w)));
                    }
                }
                segs.sort_unstable();
                let mut cur = x;
                for (sx, ex) in segs.iter().copied() {
                    if sx > cur {
                        px[base + cur as usize..base + sx as usize].fill(DESKTOP | 0xFF00_0000);
                    }
                    cur = cur.max(ex);
                }
                if cur < x + w {
                    px[base + cur as usize..base + (x + w) as usize].fill(DESKTOP | 0xFF00_0000);
                }
            }
        }

        STAT_FILL.fetch_add(crate::now_ms().saturating_sub(tfill0), core::sync::atomic::Ordering::Relaxed);
        let tdraw0 = crate::now_ms();
        draw.clear();
        for i in 0..surfs.len() {
            draw.push((surfs[i].7, 0, i));
        }
        for i in 0..bars.len() {
            draw.push((bars[i].4, 1, i));
        }
        for i in 0..frames.len() {
            draw.push((frames[i].4, 2, i));
        }
        draw.sort_by_key(|&(z, phase, idx)| (z, phase, idx));

        for &(c0, c1, c2, c3) in clips.iter() {
            // 每块边带一套矩形：下面所有裁剪（`x/y/w/h` 与 `scissor`）都按这块算，
            // 于是同一份绘制代码天然把内容限制在边带里，不会画到新矩形上。
            let (x, y, w, h) = (c0 as u32, c1 as u32, (c2 - c0) as u32, (c3 - c1) as u32);
            let scissor = (c0, c1, c2, c3);
            for &(z, phase, idx) in draw.iter() {
            if phase == 0 {
                let (sx, sy, bw, bh, ptr, bstride, argb, _z, clip, skip_content, hole) = surfs[idx];
                // 先把可见矩形（damage �?内容框）算出来：这块为空就连阴影
                // 都不该铺——单�?damage 时整窗阴影的模糊四边形纯属白工�?
                let ix = sx.max(x).max(clip.0);
                let iy = sy.max(y).max(clip.1);
                let ix2 = (sx + bw).min(x + w).min(clip.0.saturating_add(clip.2));
                let iy2 = (sy + bh).min(y + h).min(clip.1.saturating_add(clip.3));
                // 搬移帧里内容整块移过去，可见矩形为空也要把阴影补上�?
                if !skip_content && (ix2 <= ix || iy2 <= iy) {
                    continue;
                }
                // 窗口阴影**跟着窗口矩形�?*，不跟着应用的后备缓冲走�?
                //
                // 以前这里�?buffer �?w/h 当阴影尺寸�?�?也按 buffer 矩形挖�?
                // buffer 尺寸（及 64px 取整后的余量）与窗口内容区一旦不一致，
                // 阴影�?�?就会比窗口小一圈——那圈阴影落�?*窗口内部**�?
                // 表现为窗口底�?侧边一条黑带，也就�?阴影残影"�?
                // DWM / macOS 的窗口阴影属于窗口（服务端装饰），尺寸只看窗口�?
                let (shx, shy, shw, shh) = hole;
                let t_shd0 = crate::now_ms();
                if z != lowest_z && !(shw >= sw && shh >= sh) {
                    let t_gen0 = crate::now_ms();
                    // 缩放拖动中：不生成新 SDF，直接拿缓存里**最近一张**拉伸
                    // 铺到当前矩形上（软阴影被轻微拉伸看不出来），松手后再精确
                    // 生成。实测一次缩放手势里 SDF 生成占合成耗时的 94%（§6.20）。
                    // 缩放拖动中：不重填 SDF，直接把现有那张拉伸铺到当前矩形上
                    // （软阴影被轻微拉伸看不出来），松手后再按最终尺寸填一次。
                    // 实测一次缩放手势里 SDF 生成原占合成耗时的 94%（§6.20）。
                    let stretched = self.resizing && !vk.shadows.is_empty();
                    let sh_opt = if stretched {
                        vk.shadows.last().map(|t| &t.2)
                    } else {
                        ensure_shadow(&vk.dev, &mut vk.shadows, shw, shh, (sw, sh))
                    };
                    STAT_SHGEN.fetch_add(
                        crate::now_ms().saturating_sub(t_gen0),
                        core::sync::atomic::Ordering::Relaxed,
                    );
                    if let Some(shadow) = sh_opt {
                        // 投影矩形 = 当前窗口 + PAD（UV 一律按它归一化：
                        // 精确纹理时它就等于纹理尺寸，拉伸时纹理被铺满）。
                        let sc_pad = sc(SHADOW_PAD) as i32;
                        let pw = shw as i32 + sc_pad * 2;
                        let ph = shh as i32 + sc_pad * 2;
                        let fx = shx as i32 - sc_pad;
                        let fy = shy as i32 - sc_pad + sc(SHADOW_DROP as u32) as i32;
                        // 阴影 alpha 只在 `sdf < feather` 处非零，外圈
                        // `PAD - feather` 恒为 0。按内缩后的矩形画，
                        // 环面积少一半（114k → 60k px），视觉零差别。拉伸时
                        // 零区位置随缩放走，不内缩。
                        let inset = if stretched {
                            0
                        } else {
                            (sc(SHADOW_PAD) as f32 - sxf(SHADOW_FEATHER)).max(0.0) as i32
                        };
                        let _ = &shadow;
                        let qx = fx + inset;
                        let qy = fy + inset;
                        let rx0 = qx.max(x as i32);
                        let ry0 = qy.max(y as i32);
                        let rx1 = (fx + pw - inset).min((x + w) as i32);
                        let ry1 = (fy + ph - inset).min((y + h) as i32);
                        // 窗口内容矩形（阴影的"洞"）
                        let wx0 = shx as i32;
                        let wy0 = shy as i32;
                        let wx1 = (shx + shw) as i32;
                        let wy1 = (shy + shh) as i32;
                        if rx1 > rx0 && ry1 > ry0 {
                            let bands: [(i32, i32, i32, i32); 4] = [
                                (rx0, ry0, rx1, wy0.max(ry0)),                    // 上
                                (rx0, wy1.min(ry1), rx1, ry1),                    // 下
                                (rx0, wy0.max(ry0), wx0.max(rx0), wy1.min(ry1)), // 左
                                (wx1.min(rx1), wy0.max(ry0), rx1, wy1.min(ry1)),  // 右
                            ];
                            for (bx0, by0, bx1, by1) in bands {
                                if bx1 <= bx0 || by1 <= by0 {
                                    continue;
                                }
                                let u0 = (bx0 - fx) as f32 / pw as f32;
                                let v0 = (by0 - fy) as f32 / ph as f32;
                                let u1 = (bx1 - fx) as f32 / pw as f32;
                                let v1 = (by1 - fy) as f32 / ph as f32;
                                let quad = TexBuffer::quad(
                                    bx0 as f32,
                                    by0 as f32,
                                    (bx1 - bx0) as f32,
                                    (by1 - by0) as f32,
                                    u0,
                                    v0,
                                    u1,
                                    v1,
                                );
                                let _ = vk.dev.cmd_draw_textured_clip(
                                    img,
                                    shadow,
                                    &vk.shadow_pipe,
                                    &quad,
                                    Some(scissor),
                                );
                            }
                        }
                    }
                }
                STAT_SHD.fetch_add(
                    crate::now_ms().saturating_sub(t_shd0),
                    core::sync::atomic::Ordering::Relaxed,
                );

                if skip_content || occl_hidden[idx] {
                    continue; // 像素由紧随其后的整块搬移 / 上层的遮挡者提供
                }
                // ==== 部分遮挡按带切分 ====
                // 全遮挡剔除只处理"矩形完整包含"。这里补上部分遮挡：把这层
                // 上面**真的会画内容**的不透明 surface 当"减数"，把可见矩形
                // 按它们的 y 边界切成横带，每带内再把 x 区间挖掉。被遮住的
                // 像素一个都不采样、不 memcpy——两个窗口半重叠时，下层只画
                // 露出来的那条 L 形，而不是整窗画一遍再被盖掉（§3.3 后半）。
                //
                // 只减一层的理由：若 j 又被 k 盖住，i 被 j∩k 盖住的那部分也
                // 必然在 k 里，于是"j 整块 + k 整块"一起减仍然不多减。
                // j 若自己整块不可见（`occl_hidden`）则这一帧什么都没画，
                // 拿它当遮挡者会漏像素，所以跳过。
                let mut occ: Vec<(u32, u32, u32, u32)> = Vec::new();
                for j in 0..surfs.len() {
                    if j == idx {
                        continue;
                    }
                    let sj = surfs[j];
                    if sj.7 <= z || sj.6 || sj.9 || occl_hidden[j] {
                        continue;
                    }
                    let b0x = sj.0.max(ix).max(sj.8 .0);
                    let b0y = sj.1.max(iy).max(sj.8 .1);
                    let b1x = (sj.0 + sj.2).min(ix2).min(sj.8 .0.saturating_add(sj.8 .2));
                    let b1y = (sj.1 + sj.3).min(iy2).min(sj.8 .1.saturating_add(sj.8 .3));
                    if b1x > b0x && b1y > b0y {
                        occ.push((b0x, b0y, b1x, b1y));
                    }
                }
                let mut rects: Vec<(u32, u32, u32, u32)> = Vec::new();
                if occ.is_empty() {
                    rects.push((ix, iy, ix2, iy2));
                } else {
                    let mut rows: Vec<u32> = Vec::with_capacity(2 * occ.len() + 2);
                    rows.push(iy);
                    rows.push(iy2);
                    for &(_, oy0, _, oy1) in occ.iter() {
                        rows.push(oy0);
                        rows.push(oy1);
                    }
                    rows.sort_unstable();
                    rows.dedup();
                    for rr in rows.windows(2) {
                        let (ry0, ry1) = (rr[0], rr[1]);
                        if ry1 <= ry0 {
                            continue;
                        }
                        let mut segs: Vec<(u32, u32)> = Vec::new();
                        for &(ox0, oy0, ox1, oy1) in occ.iter() {
                            if oy0 <= ry0 && oy1 >= ry1 {
                                segs.push((ox0, ox1));
                            }
                        }
                        if segs.is_empty() {
                            rects.push((ix, ry0, ix2, ry1));
                            continue;
                        }
                        segs.sort_unstable();
                        let mut cur = ix;
                        for (s0, s1) in segs.iter().copied() {
                            if s0 > cur {
                                rects.push((cur, ry0, s0, ry1));
                            }
                            cur = cur.max(s1);
                        }
                        if cur < ix2 {
                            rects.push((cur, ry0, ix2, ry1));
                        }
                    }
                }
                let t_cnt0 = crate::now_ms();
                for (rx0, ry0, rx1, ry1) in rects.iter().copied() {
                    if rx1 <= rx0 || ry1 <= ry0 {
                        continue;
                    }
                    let iw = (rx1 - rx0) as f32;
                    let ih = (ry1 - ry0) as f32;
                    let u0 = (rx0 - sx) as f32 / bw as f32;
                    let v0 = (ry0 - sy) as f32 / bh as f32;
                    let u1 = u0 + iw / bw as f32;
                    let v1 = v0 + ih / bh as f32;
                    let tex = unsafe { Image::from_ptr(ptr, bstride.max(1), bh, fmt) };
                    let scratch = TexBuffer::quad(rx0 as f32, ry0 as f32, iw, ih, u0, v0, u1, v1);
                    let pipe = if argb { &vk.argb_pipe } else { &vk.tex_pipe };
                    // 不透明内容做 1:1 直拷（同 DWM 的 redirection surface blit）：
                    // 窗口内容与备份存储是 1 纹素对 1 像素、且不需要混合，逐行
                    // memcpy 比走纹理采样更快，也不受 uv 浮点插值影响。
                    let blitted = if !argb {
                        blit_opaque(
                            img,
                            ptr,
                            bstride as usize,
                            bh as usize,
                            (rx0 - sx) as usize,
                            (ry0 - sy) as usize,
                            rx0 as usize,
                            ry0 as usize,
                            (rx1 - rx0) as usize,
                            (ry1 - ry0) as usize,
                        )
                    } else {
                        false
                    };
                    if !blitted {
                        let _ = vk.dev.cmd_draw_textured_clip(img, &tex, pipe, &scratch, Some(scissor));
                    }
                }
                // 单条 quad 的旧路径已由上面的"按带切分"取代：
                // `ix/iy` 现在只用来算遮挡者交集，不再直接上屏。
                STAT_CNT.fetch_add(
                    crate::now_ms().saturating_sub(t_cnt0),
                    core::sync::atomic::Ordering::Relaxed,
                );
            } else if phase == 1 {
                let (bx, by, bw, bh, _z, focused) = bars[idx];
                let rx0 = bx.max(x);
                let ry0 = by.max(y);
                let rx1 = (bx + bw).min(x + w);
                let ry1 = (by + bh).min(y + h);
                if rx1 <= rx0 || ry1 <= ry0 {
                    continue;
                }
                let bar_color = if focused { BAR_FOCUS } else { BAR_IDLE };
                let (dot, gap, gap2, inset_y) = (sc(10), sc(16), sc(32), sc(9));
                let parts: [(u32, u32, u32, u32, u32); 4] = [
                    // 标题栏底�?
                    (rx0, ry0, rx1 - rx0, ry1 - ry0, bar_color),
                    // 底部分隔线（1px；按 scale 起码 1px，高 DPI 下才看得见）
                    (rx0, (ry0).max(by + bh - sc(1).max(1)), rx1 - rx0, sc(1).max(1), BAR_RULE),
                    // 关闭按钮（右上角 10×10）。y �?*整窗**�?by 算，
                    // 不用裁剪过的 ry0：damage 只有半截标题栏时按钮会跟着往下漂�?
                    ((bx + bw).saturating_sub(gap).max(rx0), (by + inset_y).max(ry0), dot, dot, BAR_CLOSE),
                    // 最小化按钮（关闭按钮左 16px，同一行）
                    ((bx + bw).saturating_sub(gap2).max(rx0), (by + inset_y).max(ry0), dot, dot, BAR_MIN),
                ];
                for (px, py, pw, ph, color) in parts {
                    let cx0 = px.max(rx0);
                    let cy0 = py.max(ry0);
                    let cx1 = (px + pw).min(rx1);
                    let cy1 = (py + ph).min(ry1);
                    if cx1 <= cx0 || cy1 <= cy0 {
                        continue;
                    }
                    if let Some(tex) = solid_for(&vk.dev, &mut vk.solids, color) {
                        let quad = TexBuffer::quad(
                            cx0 as f32,
                            cy0 as f32,
                            (cx1 - cx0) as f32,
                            (cy1 - cy0) as f32,
                            0.0,
                            0.0,
                            1.0,
                            1.0,
                        );
                        let _ = vk.dev.cmd_draw_textured_clip(img, tex, &vk.tex_pipe, &quad, Some(scissor));
                    }
                }
            } else {
                // 整窗外框：上/�?�?右各 1px，把内容与标题栏圈成同一个物件�?
                let (fx, fy, fw, fh, _z, fcolor) = frames[idx];
                let th = if fcolor == BAR_RULE { 1 } else { 2 };
                let edges: [(u32, u32, u32, u32); 4] = [
                    (fx, fy, fw, th),
                    (fx, fy + fh.saturating_sub(th), fw, th),
                    (fx, fy, th, fh),
                    (fx + fw.saturating_sub(th), fy, th, fh),
                ];
                for (px, py, pw, ph) in edges {
                    let cx0 = px.max(x);
                    let cy0 = py.max(y);
                    let cx1 = (px + pw).min(x + w);
                    let cy1 = (py + ph).min(y + h);
                    if cx1 <= cx0 || cy1 <= cy0 {
                        continue;
                    }
                    if let Some(tex) = solid_for(&vk.dev, &mut vk.solids, fcolor) {
                        let quad = TexBuffer::quad(
                            cx0 as f32,
                            cy0 as f32,
                            (cx1 - cx0) as f32,
                            (cy1 - cy0) as f32,
                            0.0,
                            0.0,
                            1.0,
                            1.0,
                        );
                        let _ = vk.dev.cmd_draw_textured_clip(img, tex, &vk.tex_pipe, &quad, Some(scissor));
                    }
                }
            }
        }

        // 描边框：吸附预览与拖放落点（§6.13 共用 `snap_preview` 这个槽和这套
        // 画法——拖放时不会有吸附预览，两者不会同时出现）。2px 描边，画在
        // 窗口之上、指针之下：拖动标题栏时先看到"松手会变成哪块"，拖着选区
        // 跨窗口时先看到"松手会落到哪扇窗"。
        // （吸附预览框与拖放落点框都改走 `frames` 了：老的两处 2px 描边画在
        // 这个带切分循环里，被更高 z 的窗口覆盖、又被 damage 裁剪，实测上不了屏。）

        // ==== damage 搬移的第二步：整块位�?====
        // 上面的合成只画了"除了被拖窗口以外"的一切（背景、下层窗口、阴影）�?
        // 所以现在把旧位置那一整块窗口像素原样搬到新位置，它自然压在最上层
        // （被拖窗口是 z 序最上层，`drag_flush` 已判定）。重叠用 `ptr::copy`
        // �?memmove 语义，一次位移不必拷贝两遍�?
        }

        // （旧的一步式搬移已废弃：搬移必须早于合成，见本函数开头。这里留作对照。）
        if let Some(shift) = None::<Shift> {
            let stride = img.width as usize;
            let ct = img.height as usize;
            let px = img.pixels_mut();
            if shift.nx as usize + shift.w as usize <= stride
                && shift.ny as usize + shift.h as usize <= ct
                && shift.ox as usize + shift.w as usize <= stride
                && shift.oy as usize + shift.h as usize <= ct
            {
                let base = px.as_mut_ptr();
                for row in 0..shift.h as usize {
                    let so = (shift.oy as usize + row) * stride + shift.ox as usize;
                    let dof = (shift.ny as usize + row) * stride + shift.nx as usize;
                    unsafe {
                        core::ptr::copy(base.add(so), base.add(dof), shift.w as usize);
                    }
                }
            }
        }

        STAT_DRAW.fetch_add(crate::now_ms().saturating_sub(tdraw0), core::sync::atomic::Ordering::Relaxed);
        let tcur0 = crate::now_ms();
        // 指针盖在最上面：alpha 混合的四边形（精�?0 = 透明）�?
        if let Some((cx, cy)) = cursor {
            let tex = vk.cursor_sheet.as_ref();
            let (tw, th) = (img.width, img.height);
            if let (Some(tex), Some(b)) = (tex, Self::cursor_box((cx, cy), cursor_shape, tw, th)) {
                let ix = b.0.max(x);
                let iy = b.1.max(y);
                let ix2 = (b.0 + b.2).min(x + w);
                let iy2 = (b.1 + b.3).min(y + h);
                if ix2 > ix && iy2 > iy {
                    // 图集是竖排的：v 从 `shape * ch` 起算，u 从 0 起。
                    let (cwp, chp) = (cw(), ch());
                    let frame_y = cursor_norm(cursor_shape).min(CURSOR_FRAMES - 1) * chp;
                    let sheet_h = (chp * CURSOR_FRAMES) as f32;
                    let u0 = (b.4 + (ix - b.0)) as f32 / cwp as f32;
                    let v0 = (frame_y + b.5 + (iy - b.1)) as f32 / sheet_h;
                    let u1 = u0 + (ix2 - ix) as f32 / cwp as f32;
                    let v1 = v0 + (iy2 - iy) as f32 / sheet_h;
                    let scratch = TexBuffer::quad(
                        ix as f32,
                        iy as f32,
                        (ix2 - ix) as f32,
                        (iy2 - iy) as f32,
                        u0,
                        v0,
                        u1,
                        v1,
                    );
                    let _ = vk
                        .dev
                        .cmd_draw_textured_clip(img, tex, &vk.plain_pipe, &scratch, Some(scissor));
                }
            }
        }

        STAT_CURSOR.fetch_add(crate::now_ms().saturating_sub(tcur0), core::sync::atomic::Ordering::Relaxed);
        let tpack0 = crate::now_ms();
        if self.fb_direct {
            // 合成目标**就是**扫描输出（SYS_FB_MAP 映射进来的帧缓冲）：
            // 像素已经在屏上，这里只记账，flush 在批次收尾一次做完�?
            self.flush_pending = union_rect(self.flush_pending, (x, y, w, h));
            STAT_PACK.fetch_add(crate::now_ms().saturating_sub(tpack0), core::sync::atomic::Ordering::Relaxed);
            self.v_surfs = surfs;
            self.v_bars = bars;
            self.v_frames = frames;
            self.v_clips = clips;
            self.v_draw = draw;
            self.v_order = order;
            return 0;
        }
        // 扫描输出：从整屏离屏 image 里裁�?(x,y,w,h) 打包，再 fb_blit 上屏�?
        // fb_blit 仍然是唯一�?2D 传输路径（Vulkan 负责合成，扫描输出走内核）�?
        let img_w = img.width as usize;
        let src = img.pixels();
        if let Some(scene) = self.scene.as_mut() {
            for row in 0..h as usize {
                let s = (y as usize + row) * img_w + x as usize;
                let d = row * w as usize;
                scene.pack[d..d + w as usize].copy_from_slice(&src[s..s + w as usize]);
            }
            let ptr = scene.pack.as_ptr();
            STAT_PACK.fetch_add(crate::now_ms().saturating_sub(tpack0), core::sync::atomic::Ordering::Relaxed);
            let tb0 = crate::now_ms();
            let r = unsafe { api::fb_blit(x, y, w, h, ptr) };
            STAT_BLIT.fetch_add(crate::now_ms().saturating_sub(tb0), core::sync::atomic::Ordering::Relaxed);
            self.v_surfs = surfs;
            self.v_bars = bars;
            self.v_frames = frames;
            self.v_clips = clips;
            self.v_draw = draw;
            self.v_order = order;
            return r;
        }
        self.v_surfs = surfs;
        self.v_bars = bars;
        self.v_frames = frames;
        self.v_clips = clips;
        self.v_draw = draw;
        self.v_order = order;
        -1
    }

    /// 没有 Vulkan 设备时的退路：原来的逐像素合�?
fn present_sw(&mut self, x: u32, y: u32, w: u32, h: u32) -> i32 {
        // 指针形态要在借 `scene` 之前定下来：`hit` / `screen_size` 都要借
        // `self`，而下面整段是拿着 `scene` 的可变借用干活的。
        let cursor_info = if self.hide_cursor { None } else { self.cursor }.and_then(|(cx, cy)| {
            let shape = self.cursor_shape_at((cx, cy));
            let (sw2, sh2) = self.screen_size();
            Self::cursor_box((cx, cy), shape, sw2, sh2).map(|b| (b, shape))
        });
        let Some(scene) = self.scene.as_mut() else { return -1 };
        let (sw, sh) = (scene.w, scene.h);
        let x = x.min(sw);
        let y = y.min(sh);
        let w = w.min(sw - x);
        let h = h.min(sh - y);
        if w == 0 || h == 0 {
            return 0;
        }
        let len = w as usize * h as usize;
        if !scene.ensure(len) {
            return -12;
        }

        // 1) 桌面底色
        for row in 0..h as usize {
            let dst = row * w as usize;
            scene.pack[dst..dst + w as usize].fill(DESKTOP);
        }

        // 2)  z 序叠 surface + 合成器的装饰层。先做一份快照，避开
        //     surfaces/buffers/scene 三方同时可变借用。
        //
        // §4.4：CPU 兜底必须与 VK 路径**画面一样**，只是慢——之前这里只贴
        // surface，标题栏/圆点/焦点框/落影全没有，一 A/B 就能看出来"少了
        // 一层"。所以这里按同一套 z 序重走一遍：每扇窗先落影，再贴内容，
        // 最后统一画标题栏与焦点框。
        let mut wins: Vec<(u32, usize)> = self
            .windows
            .iter()
            .enumerate()
            .filter(|(_, win)| {
                win.state & window::state::MINIMIZED == 0
                    && (win.ws == self.ws || win.role == window::role::PANEL)
            })
            .map(|(i, win)| (win.z, i))
            .collect();
        wins.sort_by_key(|t| t.0);
        // 每扇窗挂的 surface：像素指针 + stride，在借 scene 之前取。
        let mut win_surfs: Vec<Vec<(u32, u32, u32, u32, *mut u32, u32)>> = Vec::new();
        for &(_, wi) in wins.iter() {
            let win = &self.windows[wi];
            let mut v = Vec::new();
            for s in self
                .surfaces
                .iter()
                .filter(|s| s.owner == win.owner && win.surfaces.contains(&s.id))
            {
                let b = self
                    .buffers
                    .iter()
                    .find(|b| b.owner == s.owner && Some(b.id) == s.buffer);
                if let Some(b) = b {
                    let bw = b.w.min(s.w);
                    let bh = b.h.min(s.h);
                    if bw != 0 && bh != 0 {
                        v.push((s.x, s.y, bw, bh, b.ptr, b.w));
                    }
                }
            }
            win_surfs.push(v);
        }
        let lut = shadow_lut(sxf(SHADOW_FEATHER));
        let pad_i = sc(SHADOW_PAD) as i32;
        let drop_i = sc(SHADOW_DROP as u32) as i32;
        let rad = sxf(SHADOW_RADIUS);
        let feather = sxf(SHADOW_FEATHER);

        let mut blend = |off: usize, color: u32, a: u32, pack: &mut Vec<u32>| {
            if a == 0 {
                return;
            }
            let dst = pack[off];
            let ia = 255 - a;
            let r = (((color >> 16) & 0xff) * a + ((dst >> 16) & 0xff) * ia) / 255;
            let g = (((color >> 8) & 0xff) * a + ((dst >> 8) & 0xff) * ia) / 255;
            let b = ((color & 0xff) * a + (dst & 0xff) * ia) / 255;
            pack[off] = (r << 16) | (g << 8) | b;
        };
        // 纯色矩形（裁剪到 damage）
        let mut solid = |pack: &mut Vec<u32>, rx: i32, ry: i32, rw: i32, rh: i32, color: u32| {
            let x0 = rx.max(x as i32);
            let y0 = ry.max(y as i32);
            let x1 = (rx + rw).min((x + w) as i32);
            let y1 = (ry + rh).min((y + h) as i32);
            if x1 <= x0 || y1 <= y0 {
                return;
            }
            for row in y0..y1 {
                let base = (row - y as i32) as usize * w as usize;
                let s = base + (x0 - x as i32) as usize;
                let e = base + (x1 - x as i32) as usize;
                pack[s..e].fill(color);
            }
        };

        for (k, &(_, wi)) in wins.iter().enumerate() {
            let win = &self.windows[wi];
            let (wx, wy, ww, wh) = (win.x, win.y, win.w, win.h);
            // 2a) 落影：窗口外那圈（含四角圆角），SDF 与 VK 路径同一套公式。
            let cx = wx as f32 + ww as f32 * 0.5;
            let cy = wy as f32 + wh as f32 * 0.5;
            let core_w = ww as f32 * 0.5 - rad;
            let core_h = wh as f32 * 0.5 - rad;
            let x0 = ((wx as i32 - pad_i).max(x as i32)).max(0);
            let y0 = ((wy as i32 - pad_i).max(y as i32)).max(0);
            let x1 = ((wx as i32 + ww as i32 + pad_i).min((x + w) as i32)).min(sw as i32);
            let y1 = ((wy as i32 + wh as i32 + pad_i + drop_i).min((y + h) as i32)).min(sh as i32);
            for py in y0..y1 {
                for pxx in x0..x1 {
                    let fx = pxx as f32 + 0.5 - cx;
                    let fy = py as f32 + 0.5 - cy - drop_i as f32;
                    let qx = fx.abs() - core_w;
                    let qy = fy.abs() - core_h;
                    let mx = qx.max(0.0);
                    let my = qy.max(0.0);
                    let sdf = (mx * mx + my * my).sqrt() + qx.max(qy).min(0.0) - rad;
                    let a = shadow_alpha(&lut, sdf, feather) >> 24;
                    if a == 0 {
                        continue;
                    }
                    let off = (py - y as i32) as usize * w as usize + (pxx - x as i32) as usize;
                    blend(off, 0, a, &mut scene.pack);
                }
            }
            // 2b) 这扇窗的内容
            for &(sx, sy, bw, bh, ptr, bstride) in win_surfs[k].iter() {
                let ix = sx.max(x);
                let iy = sy.max(y);
                let ix2 = (sx + bw).min(x + w);
                let iy2 = (sy + bh).min(y + h);
                if ix2 <= ix || iy2 <= iy {
                    continue;
                }
                let iw = (ix2 - ix) as usize;
                let ih = iy2 - iy;
                let src_x = (ix - sx) as usize;
                let src_y = (iy - sy) as usize;
                let dst_row0 = (iy - y) as usize;
                for row in 0..ih as usize {
                    let src =
                        (ptr as usize) + ((src_y + row) * bstride as usize + src_x) * 4;
                    let dst = (dst_row0 + row) * w as usize + (ix - x) as usize;
                    unsafe {
                        let s = core::slice::from_raw_parts(src as *const u32, iw);
                        scene.pack[dst..dst + iw].copy_from_slice(s);
                    }
                }
            }
        }
        // 2c) 装饰层：焦点框 + SSD 标题栏 + 两颗圆点（与 VK 路径同一套几何）
        for &(_, wi) in wins.iter() {
            let win = &self.windows[wi];
            if win.deco != window::deco::SSD {
                continue;
            }
            let (bx, by, bw, bh) = (win.x, win.y, win.w, win.h);
            let bar_h = sc(TITLEBAR_H).min(bh);
            if bar_h == 0 || bw == 0 {
                continue;
            }
            let focused = self.focus == Some((win.owner, win.id));
            let rule = sc(1).max(1);
            solid(&mut scene.pack, bx as i32, by as i32, bw as i32, bar_h as i32,
                  if focused { BAR_FOCUS } else { BAR_IDLE });
            solid(&mut scene.pack, bx as i32, (by + bar_h - rule) as i32, bw as i32, rule as i32, BAR_RULE);
            let (dot, gap, gap2, inset_y) = (sc(10) as i32, sc(16) as i32, sc(32) as i32, sc(9) as i32);
            solid(&mut scene.pack, bx as i32 + bw as i32 - gap, by as i32 + inset_y, dot, dot, BAR_CLOSE);
            solid(&mut scene.pack, bx as i32 + bw as i32 - gap2, by as i32 + inset_y, dot, dot, BAR_MIN);
            // 外框 1px（VK 路径的 frames 就是这条）
            solid(&mut scene.pack, bx as i32, by as i32, bw as i32, rule as i32, BAR_RULE);
            solid(&mut scene.pack, bx as i32, (by + bh - rule) as i32, bw as i32, rule as i32, BAR_RULE);
            solid(&mut scene.pack, bx as i32, by as i32, rule as i32, bh as i32, BAR_RULE);
            solid(&mut scene.pack, (bx + bw - rule) as i32, by as i32, rule as i32, bh as i32, BAR_RULE);
        }
        // 2d) 吸附预览 / 拖放落点：同样是 frames 里的 2px 彩色框
        for (r, color) in [
            (self.snap_preview, SNAP_ACCENT),
            (self.drag_hover, DND_ACCENT),
        ] {
            if let Some(r) = r {
                let t = sc(2).max(1) as i32;
                solid(&mut scene.pack, r.0 as i32, r.1 as i32, r.2 as i32, t, color);
                solid(&mut scene.pack, r.0 as i32, (r.1 + r.3) as i32 - t, r.2 as i32, t, color);
                solid(&mut scene.pack, r.0 as i32, r.1 as i32, t, r.3 as i32, color);
                solid(&mut scene.pack, (r.0 + r.2) as i32 - t, r.1 as i32, t, r.3 as i32, color);
            }
        }

        // 3) 软件指针盖在最上面。指针位置是屏幕坐标，damage 裁剪后再取交�?
        let cb = cursor_info;
        if let Some((b, shape, ix, iy, ix2, iy2)) = cb.map(|(b, shape)| {
            let ix = b.0.max(x);
            let iy = b.1.max(y);
            let ix2 = (b.0 + b.2).min(x + w);
            let iy2 = (b.1 + b.3).min(y + h);
            (b, shape, ix, iy, ix2, iy2)
        }) {
            if ix2 > ix && iy2 > iy {
                for row in (iy - b.1)..(iy2 - b.1) {
                    for col in (ix - b.0)..(ix2 - b.0) {
                        let argb = cursor_texel_of(shape, b.4 + col as u32, b.5 + row as u32);
                        let alpha = (argb >> 24) & 0xff;
                        if alpha == 0 {
                            continue;
                        }
                        // 软件退路按 alpha 混合（半透明落影不能直接铺成黑色）�?
                        let off = ((iy - y) as usize + row as usize) * w as usize
                            + (ix - x) as usize + col as usize;
                        let dst = scene.pack[off];
                        let sr = (argb >> 16) & 0xff;
                        let sg = (argb >> 8) & 0xff;
                        let sb = argb & 0xff;
                        let ia = 255 - alpha;
                        let dr = (dst >> 16) & 0xff;
                        let dg = (dst >> 8) & 0xff;
                        let db = dst & 0xff;
                        let r = (sr * alpha + dr * ia) / 255;
                        let g = (sg * alpha + dg * ia) / 255;
                        let b = (sb * alpha + db * ia) / 255;
                        scene.pack[off] = (r << 16) | (g << 8) | b;
                    }
                }
            }
        }

        let ptr = scene.pack.as_ptr();
        unsafe { api::fb_blit(x, y, w, h, ptr) }
    }

    /// 屏幕尺寸（ensure_scene 之后才有意义）。
pub fn size(&self) -> (u32, u32) {
        self.screen_size()
    }

    /// 软件指针移动 (x,y)：先 * *位置那块重合成干净（指针先摘掉），
    /// 再把新位置连同新指针画上去。两次都只动 12×12，代价与窗口无关
    /// 软件指针移动�?(x,y)：只改位置，**�?*呈现�?
    ///
    /// 一轮输入排空里会收到很多条报表，每条都呈现一次的话，指针的推进速率
    /// 就被"一�?present �?ms"锁死（报�?10 �?�?40ms 才走一步，肉眼就是
    /// 拖尾不跟手）。主循环排空环形队列后调�?`cursor_flush()` 统一呈现�?
    /// 客户端声明自己的指针形态（`seat::SET_CURSOR`，载荷 `{shape:u32}`）。
    /// 未知值一律按箭头处理：老客户端不发这条，行为与以前完全一致。
    pub fn set_cursor_shape(&mut self, owner: u32, shape: u32) {
        let shape = cursor_norm(shape);
        match self.cursor_shapes.iter_mut().find(|(o, _)| *o == owner) {
            Some(slot) => {
                if slot.1 == shape {
                    return;
                }
                slot.1 = shape;
            }
            None => self.cursor_shapes.push((owner, shape)),
        }
        // 屏上那颗指针要立刻换成新形态（同一位置、新纹理）。
        if self.cursor.is_some() {
            self.cursor_dirty = true;
        }
    }

    /// 指针在 `at` 处该用的形态，三条来源按优先级：
    ///
    /// 1. **窗口边框**：SSD 窗口的 resize 带由合成器自己判（客户端并不知道
    ///    自己的装饰边框有多宽），所以贴边一律出对应的双向箭头——这是
    ///    macOS/Win32 的行为，也是"指针跟着光标形状变"最容易被看到的地方；
    /// 2. **窗口所属进程的声明**：`seat::SET_CURSOR`（文本区 I 形、链接手形…）；
    /// 3. 默认箭头。
    fn cursor_shape_at(&self, at: (u32, u32)) -> u32 {
        if let Some(idx) = self.top_window_at(at.0, at.1) {
            if let DragZone::Resize(edges) = self.drag_zone(idx, at.0, at.1) {
                return resize_cursor(edges);
            }
        }
        if let Some((owner, _, _, _)) = self.hit(at.0, at.1) {
            if let Some((_, s)) = self.cursor_shapes.iter().find(|(o, _)| *o == owner) {
                return cursor_norm(*s);
            }
        }
        CURSOR_ARROW
    }

    /// 指针下的最上层窗口（与 `pointer_press` 选窗规则一致：跳过最小化）。
    fn top_window_at(&self, x: u32, y: u32) -> Option<usize> {
        self.windows
            .iter()
            .enumerate()
            .filter(|(_, w)| x >= w.x && y >= w.y && x < w.x + w.w && y < w.y + w.h)
            .filter(|(_, w)| w.state & window::state::MINIMIZED == 0)
            .max_by_key(|(_, w)| w.z)
            .map(|(i, _)| i)
    }

    pub fn cursor_set(&mut self, x: u32, y: u32) {
        if let Some((cx, cy)) = self.cursor {
            if cx == x && cy == y {
                return;
            }
            // 记录本轮**起点**：呈现的矩形要从这里并到当前位置�?
            if self.cursor_trail.is_none() {
                self.cursor_trail = Some((cx, cy));
            }
        } else if self.cursor_trail.is_none() {
            self.cursor_trail = Some((x, y));
        }
        self.cursor = Some((x, y));
        self.cursor_dirty = true;
    }

    /// 把本轮指针位移一次性呈现�?
    ///
    /// �?Vulkan 合成目标时走**指针平面**：只�?26×26 的贴�?存底/画指针，
    /// 从不重新合成窗口内容（Windows 硬件光标平面、macOS 光标层）�?
    /// 没有目标（还没合成过整屏）时退回原来的整块重合成�?
    pub fn cursor_flush(&mut self) {
        if !self.cursor_dirty {
            return;
        }
        // 一次移�?= "擦掉旧指�?+ 画新指针"两块：直写模式下把它们并成一�?
        // flush（旧实现每块一�?scanout = 一条同�?virtio 命令）�?
        self.batch += 1;
        self.cursor_flush_inner();
        self.batch = self.batch.saturating_sub(1);
        if self.batch == 0 {
            self.flush_now();
        }
    }

    fn cursor_flush_inner(&mut self) {
        self.cursor_dirty = false;
        let from = self.cursor_trail.take();
        let Some(to) = self.cursor else { return };
        self.cursor_prev = from;
        let shape = self.cursor_shape_at(to);
        // ==== 硬件光标平面（Win32 SetCursor / macOS NSCursor 的同一分工）====
        // 有平面就**不画像素**：换形态才上传一次位图，移动只发一条 MOVE。
        // 第一次挑路径放在这里而不是初始化：要靠 `cursor_shape_at` 决定首张
        // 位图是哪一种，而且平面失败要能立刻退回软件路径。
        if self.cursor_plane == 0 {
            self.cursor_plane = if self.plane_upload(shape) { 1 } else { 2 };
        }
        if self.cursor_plane == 1 {
            if shape != self.plane_shape && !self.plane_upload(shape) {
                // 平面这一下没吃进去（宿主/后端不支持换图）：整体退回软件路径。
                self.cursor_plane = 2;
                let _ = unsafe { api::fb_cursor_move(0, 0, 0) };
            } else {
                unsafe { api::fb_cursor_move(to.0, to.1, 1) };
                self.cursor_bg_at = None;
                self.cursor_bg_valid = false;
                STAT_PLANE.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
                return;
            }
        }
        let (sw, sh) = self.screen_size();
        if sw == 0 || sh == 0 {
            return;
        }
        if self.vk.is_none() {
            let ob = from.and_then(|(ox, oy)| {
                let oshape = self.cursor_shape_at((ox, oy));
                Self::cursor_box((ox, oy), oshape, sw, sh)
            });
            if let Some(b) = ob {
                self.hide_cursor = true;
                let _ = self.present(b.0, b.1, b.2, b.3);
                self.hide_cursor = false;
            }
            if let Some(b) = Self::cursor_box(to, shape, sw, sh) {
                let _ = self.present(b.0, b.1, b.2, b.3);
            }
            return;
        }
        // 1) 擦掉屏上的旧指针�?
        let Some(new_box) = Self::cursor_box(to, shape, sw, sh) else { return };
        let new_rect = (new_box.0, new_box.1, new_box.2, new_box.3);
        if let Some(old) = self.cursor_bg_at {
            if old != new_rect {
                let rect = Some(old);
                if self.cursor_bg_valid {
                    // 底图有效：直接贴回去，等价硬件平面的 restore�?
                    self.cursor_restore_bg();
                    if let Some(r) = rect {
                        let _ = self.scanout(r.0, r.1, r.2, r.3);
                    }
                } else if let Some(r) = rect {
                    // 底图被窗口内容盖过：那一块只能重新合成一次（不画指针）�?
                    self.hide_cursor = true;
                    let _ = self.present(r.0, r.1, r.2, r.3);
                    self.hide_cursor = false;
                }
                self.cursor_bg_at = None;
                self.cursor_bg_valid = false;
            }
        }
        // 2) 新位置：存底�?�?画指�?�?只上屏这一小块�?
        let r = new_rect;
        let t0 = crate::now_ms();
        self.cursor_save_bg(r);
        self.cursor_paint(new_box, shape);
        let _ = self.scanout(r.0, r.1, r.2, r.3);
        STAT_CP.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        STAT_CP_MS.fetch_add(crate::now_ms().saturating_sub(t0), core::sync::atomic::Ordering::Relaxed);
    }

    /// 指针块（屏幕坐标，已裁到屏幕内）�?
    /// 把某种形态装到硬件光标平面（64×64、`0xAARRGGBB`）。
    ///
    /// 位图把 26×26 的美术摆在左上角，热点区分形态：箭头 `(0,0)`、
    /// I 形 `(13,13)`（竖线中部）——和软件路径 `cursor_box` 的热点约定
    /// 完全一致，所以平面坐标直接就是指针坐标，不用再挪半格。
    fn plane_upload(&mut self, shape: u32) -> bool {
        const N: usize = 64;
        let (cwp, chp) = (cw(), ch());
        // 平面位图是固定 64×64 的方阵：放大后指针超过它就只能走软件 sprite。
        if cwp as usize > N || chp as usize > N {
            return false;
        }
        let mut bmp = vec![0u32; N * N];
        for y in 0..chp {
            for x in 0..cwp {
                bmp[(y as usize) * N + x as usize] = cursor_texel_of(shape, x, y);
            }
        }
        // 热点按形态取（箭头贴左上、I 形/缩放类贴中心、手形贴指尖），与软件
        // 路径 `cursor_box` 用同一张表，所以平面坐标直接就是指针坐标。
        let hot = cursor_hot(shape);
        let rc =
            unsafe { api::fb_cursor_img(bmp.as_ptr() as *const u8, N * N * 4, hot.0, hot.1) };
        if rc == 0 {
            self.plane_shape = shape;
            println!("[compd] cursor plane on shape={}", shape);
            true
        } else {
            false
        }
    }

    fn cursor_box(
        at: (u32, u32),
        shape: u32,
        sw: u32,
        sh: u32,
    ) -> Option<(u32, u32, u32, u32, u32, u32)> {
        // 热点在纹理里的位置由形态决定（见 `CURSOR_HOT`）：整块纹理要往左上
        // 挪出"热点之前的那一段"，让 `at` 正好落在热点上。
        let (cwp, chp) = (cw() as i32, ch() as i32);
        let (hx, hy) = cursor_hot(cursor_norm(shape));
        let (ox, oy) = (at.0 as i32 - hx as i32, at.1 as i32 - hy as i32);
        let x0 = ox.max(0);
        let y0 = oy.max(0);
        let x1 = (ox + cwp).min(sw as i32);
        let y1 = (oy + chp).min(sh as i32);
        if x1 <= x0 || y1 <= y0 {
            return None;
        }
        Some((
            x0 as u32,
            y0 as u32,
            (x1 - x0) as u32,
            (y1 - y0) as u32,
            (x0 - ox) as u32,
            (y0 - oy) as u32,
        ))
    }

    /// 把合成目标里这块存进底图（画指针之前调用）�?
    fn cursor_save_bg(&mut self, r: (u32, u32, u32, u32)) {
        let Some(vk) = self.vk.as_ref() else { return };
        let stride = vk.target.width as usize;
        let px = vk.target.pixels();
        let need = (cw() * ch()) as usize;
        if self.cursor_bg.len() < need {
            self.cursor_bg.resize(need, 0);
        }
        let cwp = cw() as usize;
        for row in 0..r.3 as usize {
            let s = (r.1 as usize + row) * stride + r.0 as usize;
            let d = row * cwp;
            self.cursor_bg[d..d + r.2 as usize].copy_from_slice(&px[s..s + r.2 as usize]);
        }
        self.cursor_bg_at = Some((r.0, r.1, r.2, r.3));
        self.cursor_bg_valid = true;
    }

    /// 把底图贴回合成目标（擦掉指针）�?
    fn cursor_restore_bg(&mut self) {
        let Some(r) = self.cursor_bg_at else { return };
        let Some(vk) = self.vk.as_mut() else { return };
        let stride = vk.target.width as usize;
        let px = vk.target.pixels_mut();
        for row in 0..r.3 as usize {
            let s = row * cw() as usize;
            let d = (r.1 as usize + row) * stride + r.0 as usize;
            px[d..d + r.2 as usize].copy_from_slice(&self.cursor_bg[s..s + r.2 as usize]);
        }
    }

    /// 把指针纹�?alpha 混合进合成目标这块�?
    fn cursor_paint(&mut self, b: (u32, u32, u32, u32, u32, u32), shape: u32) {
        let Some(vk) = self.vk.as_mut() else { return };
        let stride = vk.target.width as usize;
        let px = vk.target.pixels_mut();
        for row in 0..b.3 as usize {
            for col in 0..b.2 as usize {
                let argb = cursor_texel_of(shape, b.4 + col as u32, b.5 + row as u32);
                let a = (argb >> 24) & 0xff;
                if a == 0 {
                    continue;
                }
                let off = (b.1 as usize + row) * stride + b.0 as usize + col;
                let dst = px[off];
                let ia = 255 - a;
                let sr = (argb >> 16) & 0xff;
                let sg = (argb >> 8) & 0xff;
                let sb = argb & 0xff;
                let dr = (dst >> 16) & 0xff;
                let dg = (dst >> 8) & 0xff;
                let db = dst & 0xff;
                let nr = (sr * a + dr * ia) / 255;
                let ng = (sg * a + dg * ia) / 255;
                let nb = (sb * a + db * ia) / 255;
                px[off] = (nr << 16) | (ng << 8) | nb;
            }
        }
    }

    /// 把合成目标里的一块上屏（唯一的扫描输出路径）�?
    ///
    /// 直写模式（`SYS_FB_MAP` 成功）：指针平面画的就是帧缓冲本身，这里�?
    /// 记账 + 必要时一�?flush�?
    fn scanout(&mut self, x: u32, y: u32, w: u32, h: u32) -> i32 {
        if self.fb_direct {
            self.flush_pending = union_rect(self.flush_pending, (x, y, w, h));
            if self.batch == 0 {
                self.flush_now();
            }
            return 0;
        }
        let Some(vk) = self.vk.as_ref() else { return -1 };
        let img_w = vk.target.width as usize;
        let src = vk.target.pixels();
        let Some(scene) = self.scene.as_mut() else { return -1 };
        if !scene.ensure(w as usize * h as usize) {
            return -12;
        }
        for row in 0..h as usize {
            let s = (y as usize + row) * img_w + x as usize;
            let d = row * w as usize;
            scene.pack[d..d + w as usize].copy_from_slice(&src[s..s + w as usize]);
        }
        let ptr = scene.pack.as_ptr();
        unsafe { api::fb_blit(x, y, w, h, ptr) }
    }

    /// 兼容旧调用点：设位置并立即呈现�?
    pub fn cursor_move(&mut self, x: u32, y: u32) {
        self.cursor_set(x, y);
        self.cursor_flush();
    }

    /// 命中测试：指�?(x,y) 落在哪个客户端的最上层 surface 上�?
    /// 返回 (owner, surface_id, surface 局部坐�?x, y)�?
    /// surface 的屏幕矩形（grab 用它算局部坐标：指针可以跑到窗口外，
    /// `hit` 那时已经命中不到任何东西了）。
    pub fn surface_rect(&self, owner: u32, id: u32) -> Option<(u32, u32, u32, u32)> {
        self.surfaces
            .iter()
            .find(|s| s.owner == owner && s.id == id)
            .map(|s| (s.x, s.y, s.w, s.h))
    }

    /// 该进程名下 z 最高的 surface（`GRAB{surface:0}` 时用它当坐标原点）。
    pub fn top_surface_of(&self, owner: u32) -> Option<(u32, (u32, u32, u32, u32))> {
        self.surfaces
            .iter()
            .filter(|s| s.owner == owner)
            .max_by_key(|s| s.z)
            .map(|s| (s.id, (s.x, s.y, s.w, s.h)))
    }

pub fn hit(&self, x: u32, y: u32) -> Option<(u32, u32, u32, u32)> {
        let mut best: Option<(u32, u32, u32, u32, u32)> = None;
        for s in self.surfaces.iter() {
            // 最小化窗口的 surface 不参与命中（否则点空白处会命中看不见的窗口）
            if let Some(w) = self.windows.iter().find(|w| w.owner == s.owner && w.surfaces.contains(&s.id)) {
                if w.state & window::state::MINIMIZED != 0 {
                    continue;
                }
            }
            let b = match self.buffers.iter().find(|b| b.owner == s.owner && Some(b.id) == s.buffer) {
                Some(b) => b,
                None => continue,
            };
            let bw = b.w.min(s.w);
            let bh = b.h.min(s.h);
            if x < s.x || y < s.y || x >= s.x + bw || y >= s.y + bh {
                continue;
            }
            match best {
                Some((_, _, _, _, z)) if z > s.z => {}
                _ => best = Some((s.owner, s.id, x - s.x, y - s.y, s.z)),
            }
        }
        best.map(|(o, id, lx, ly, _)| (o, id, lx, ly))
    }

    /// 某个 surface 在屏幕上的矩形（拖放落点框用；命中 `hit` 给的是局部坐标）。
    pub fn surface_box(&self, owner: u32, sid: u32) -> Option<(u32, u32, u32, u32)> {
        self.surfaces
            .iter()
            .find(|s| s.owner == owner && s.id == sid)
            .map(|s| (s.x, s.y, s.w, s.h))
    }
}
