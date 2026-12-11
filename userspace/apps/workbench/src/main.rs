//! workbench — Workbench GUI shell (ObjectUI view tree + forma CPU raster).
//!
//! This is the graphical shell of FormaOS: no embedded text terminal. The
//! command line belongs to the standalone `terminal` program, which this shell
//! launches like any other app (fork + execve, window owned by the app itself).
//!
//! Window: 1024x640 at (448,220) on the 1920x1080 output.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use objectui_core as gpui;
use gpui::{
    decode_image_bytes, div, hsla, img, linear_color_stop, linear_gradient3, pattern_slash, point,
    px, rgb, size, App, AppContext, Application, Bounds, Context, InteractiveElement, IntoElement,
    ObjectFit, ParentElement, Render, RenderImage, Styled, StyledImage, SvgRenderer, Window,
    WindowKind, WindowOptions,
};
use objectui_forma::FormaPlatform;
/// 全局快捷键修饰位（与 `libwire::proto::system::HK_ALT` 同值，这里不引
/// libwire 是为了让桌面应用只依赖 ObjectUI 一层）。
const HK_ALT: u8 = 1;

const WIN_W: u32 = 800;
const WIN_H: u32 = 520;
const WIN_X: u32 = 560;
const WIN_Y: u32 = 260;

const C_PANEL: u32 = 0x14161c;
const C_CARD: u32 = 0x1a1c22;
const C_RULE: u32 = 0x24262e;
const C_TEXT: u32 = 0xd6dae2;
const C_DIM: u32 = 0x8a92a2;

struct AppItem {
    label: &'static str,
    cmd: &'static str,
    /// 应用图标：Papirus 图标主题里的**多色**应用图形（SVG，编进二进制）。
    /// 应用磁贴用它当「大图标」；应用内部的工具栏/列表才用单色小字形。
    icon_svg: &'static [u8],
    accent: u32,
}

// Papirus（GPL-3.0，见 assets/appicons/LICENSE-Papirus.txt）64×64 应用图标。
const ICON_TERMINAL: &[u8] = include_bytes!("../../../../assets/appicons/utilities-terminal.svg");
const ICON_FILES: &[u8] = include_bytes!("../../../../assets/appicons/system-file-manager.svg");
const ICON_EDITOR: &[u8] = include_bytes!("../../../../assets/appicons/accessories-text-editor.svg");
const ICON_SETTINGS: &[u8] =
    include_bytes!("../../../../assets/appicons/utilities-tweak-tool.svg");
const ICON_MONITOR: &[u8] =
    include_bytes!("../../../../assets/appicons/utilities-system-monitor.svg");

/// SVG → RenderImage 的进程级缓存（key = 图标字节串的首地址；同一份
/// `include_bytes!` 数据地址固定，5 个图标一共只光栅化 5 次）。
///
/// 光栅化按 2× 出图（128px），磁贴显示 56px 时是下采样，边缘更干净。
fn icon_image(svg: &'static [u8]) -> Arc<RenderImage> {
    static RENDERER: OnceLock<SvgRenderer> = OnceLock::new();
    static CACHE: OnceLock<Mutex<HashMap<usize, Arc<RenderImage>>>> = OnceLock::new();
    let key = svg.as_ptr() as usize;
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    {
        let hit = cache.lock().unwrap();
        if let Some(image) = hit.get(&key) {
            return image.clone();
        }
    }
    let renderer = RENDERER.get_or_init(|| SvgRenderer::without_system_fonts(Arc::new(())));
    let image = renderer
        .render_single_frame(svg, 2.0)
        .expect("rasterize app icon svg");
    cache.lock().unwrap().insert(key, image.clone());
    image
}

/// 壁纸：一张 **jpg / png** 图片，解码后当整屏底图铺满（`object_fit=cover`）。
///
/// 找图顺序：`FORMA_WALLPAPER` 环境变量 → `/System/wallpapers/wall.{jpg,png}` →
/// `/System/wallpapers/default.{jpg,png}`。一张都没有（或解不开）就返回 `None`，
/// 桌面退回原来那套渐变——壁纸是可选装饰，缺了不能影响桌面可用性。
///
/// 解码走 ObjectUI 的 `decode_image_bytes`：格式识别、RGBA→BGRA 都在库里，
/// 这里只负责读文件和铺满。
fn load_wallpaper() -> Option<Arc<RenderImage>> {
    let mut cands: Vec<String> = Vec::new();
    if let Ok(p) = std::env::var("FORMA_WALLPAPER") {
        cands.push(p);
    }
    for p in [
        "/System/wallpapers/wall.jpg",
        "/System/wallpapers/wall.png",
        "/System/wallpapers/default.jpg",
        "/System/wallpapers/default.png",
    ] {
        cands.push(p.to_string());
    }
    for path in cands {
        let bytes = match std::fs::read(&path) {
            Ok(b) => b,
            Err(_) => continue,
        };
        match decode_image_bytes(&bytes) {
            Some(pic) => {
                let s = pic.size(0);
                eprintln!(
                    "[workbench] wallpaper {path} {}x{}",
                    s.width.0, s.height.0
                );
                return Some(pic);
            }
            None => eprintln!("[workbench] wallpaper decode failed: {path}"),
        }
    }
    eprintln!("[workbench] wallpaper: none, using gradient");
    None
}

struct Workbench {
    apps: Vec<AppItem>,
    status: String,
    selected: usize,
    /// 壁纸位图：jpg/png 解码后的一帧。`None` 退回三段渐变。
    wallpaper: Option<Arc<RenderImage>>,
}

impl Workbench {
    fn new() -> Self {
        Self {
            apps: vec![
                AppItem { label: "终端", cmd: "terminal", icon_svg: ICON_TERMINAL, accent: 0x3a5a8a },
                AppItem { label: "文件", cmd: "files", icon_svg: ICON_FILES, accent: 0x3a6a72 },
                AppItem { label: "编辑器", cmd: "editor", icon_svg: ICON_EDITOR, accent: 0x4a7a58 },
                AppItem { label: "设置", cmd: "config", icon_svg: ICON_SETTINGS, accent: 0x7a5a86 },
                AppItem { label: "系统监视", cmd: "ps", icon_svg: ICON_MONITOR, accent: 0x8a6a3a },
            ],
            status: "就绪 · 命令行请用终端".to_string(),
            selected: usize::MAX,
            wallpaper: load_wallpaper(),
        }
    }

    fn launch(&mut self, index: usize) {
        eprintln!("[workbench] select {}", index);
        let app = &self.apps[index];
        let path = format!("/Apps/system/{0}/{0}", app.cmd);
        match spawn_path(&path) {
            Some(pid) => {
                self.status = format!("已启动 {} (pid {})", app.label, pid);
                eprintln!("[workbench] launch {} -> pid {}", app.cmd, pid);
            }
            None => {
                self.status = format!("启动失败 {}", app.label);
                eprintln!("[workbench] launch {} failed", app.cmd);
            }
        }
        self.selected = index;
    }
}

/// fork + execve，fd 继承（GUI 程序自会开窗；文本输出落到 console）。
fn spawn_path(path: &str) -> Option<i32> {
    let cpath = std::ffi::CString::new(path).ok()?;
    let argv = [cpath.as_ptr(), core::ptr::null()];
    let envp = [core::ptr::null()];
    let pid = unsafe { libc::fork() };
    if pid < 0 {
        return None;
    }
    if pid == 0 {
        unsafe {
            libc::execve(cpath.as_ptr(), argv.as_ptr(), envp.as_ptr());
            libc::_exit(127);
        }
    }
    Some(pid)
}

static FIRST_FRAME: AtomicBool = AtomicBool::new(true);
static PRELOAD_STARTED: AtomicBool = AtomicBool::new(false);

/// 桌面空闲时预热共享 UI 库：objectui 是按需 dlopen 的（不进 init 链），
/// 第一次点应用图标要现付一次装载成本（实测 9.7MB 的 libfiles.so 在 QEMU
/// 上 ~85ms，真机同量级）。桌面出首帧后隔一小会儿在后台把这个库过一遍
/// 再关掉句柄，页与重定位都留在缓存里，用户点图标时基本是热的。
/// 失败静默：功能可用性不依赖预热。
fn preload_ui_libraries() {
    if PRELOAD_STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(|| {
        std::thread::sleep(std::time::Duration::from_millis(900));
        // AppKit 形态下 UI 引擎是 /System/lib 的共享框架（Cocoa.framework 的
        // 对应物）：先 core 后 forma（forma 依赖 core），把这两块 33 MB 的
        // 映像读进页缓存，后面点图标起 app 时不必再从磁盘镜像里读。
        const LIBS: [&[u8]; 2] = [
            b"/System/lib/libobjectui_core.so\0",
            b"/System/lib/libobjectui_forma.so\0",
        ];
        for path in LIBS {
            let handle = unsafe { libc::dlopen(path.as_ptr() as *const libc::c_char, 0) };
            if handle.is_null() {
                continue;
            }
            unsafe { libc::dlclose(handle) };
        }
        eprintln!("[workbench] ui libraries preloaded");
    });
}

impl Render for Workbench {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if FIRST_FRAME.swap(false, Ordering::SeqCst) {
            // 任务栏按标题显示槽位：没有标题就只能看到"窗口 N"。
            window.set_window_title("工作台");
            eprintln!("[workbench] first frame");
            // 测试框架的 GUI 就绪门禁（沿用 desktop 的标记）。
            eprintln!("WORKBENCH READY");
            println!("[wb] build v28");
            preload_ui_libraries();
            // 全局快捷键（§11.7）：桌面常驻，注册 `Alt+T` = 起终端。注册在
            // 首帧是因为此时与 compd 的连接（平台初始化）已经建立；`object`
            // 只用来区分同一个进程的多条注册，单条时给 1 就行。
            FormaPlatform::hotkey_register(HK_ALT, b't', 1);
        }

        // 命中的全局快捷键：平台在 `EV_HOTKEY_FIRED` 到达时置了整窗重画，
        // 所以这里每帧取一次就够了，不用自己开轮询。
        while let Some((mods, code, _obj)) = FormaPlatform::hotkey_take() {
            if mods & HK_ALT != 0 && code == b't' {
                eprintln!("[workbench] hotkey alt+t -> terminal");
                if let Some(i) = self.apps.iter().position(|a| a.cmd == "terminal") {
                    self.launch(i);
                }
            }
        }

        let cards = self.apps.iter().enumerate().map(|(i, app)| {
            let selected = i == self.selected;
            div()
                .id(("app-card", i))
                .w(px(120.0))
                .h(px(112.0))
                .p(px(10.0))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(8.0))
                .rounded(px(10.0))
                .bg(rgb(if selected { 0x2a3245 } else { 0x181b22 }))
                .border_1()
                .border_color(rgb(if selected { 0x4a6a9a } else { 0x181b22 }))
                .child(
                    // 应用图标：图标主题里的**多色**大图标（Papirus 64×64 SVG，
                    // 运行时用 resvg 光栅化一次 → RenderImage → img 贴图）。
                    // 应用内部的工具栏/列表/标签栏才用单色小字形。
                    div()
                        .w(px(56.0))
                        .h(px(56.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            img(icon_image(app.icon_svg))
                                .w(px(56.0))
                                .h(px(56.0)),
                        ),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(rgb(C_TEXT))
                        .child(app.label),
                )
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(move |this, _ev: &gpui::MouseDownEvent, _w, cx| {
                        this.launch(i);
                        cx.notify();
                    }),
                )
        });

        // 桌面本体：没有自己的标题栏和状态栏——顶部是 dockd 的状态栏 panel，
        // 底部是 dock。这里只负责壁纸和图标网格。
        let wallpaper = self.wallpaper.clone();
        let mut root = div()
            .relative()
            .size_full()
            .flex()
            .flex_col();
        // 壁纸层：有 jpg/png 就铺那张图（`cover`：等比放大到裁切，不留边），
        // 没有就退回三段渐变。两层都是绝对定位铺满，图标网格在内边距里。
        root = match wallpaper {
            Some(pic) => root.child(
                div()
                    .absolute()
                    .size_full()
                    .child(img(pic).object_fit(ObjectFit::Cover).size_full()),
            ),
            None => root
                // 壁纸：三段线性渐变（深蓝 → 靛 → 紫，165° 斜向）+ 一层极淡斜纹。
                // 全部是 ObjectUI 的 `Background`（`linear_gradient3` /
                // `pattern_slash`），由 forma 的 CPU 光栅直接上色——不铺一张
                // 8MB 位图，桌面重画时也不多吃一次采样。
                .bg(linear_gradient3(
                    165.0,
                    linear_color_stop(rgb(0x0a0d14), 0.0),
                    linear_color_stop(rgb(0x1a2536), 0.5),
                    linear_color_stop(rgb(0x2b2239), 1.0),
                ))
                .child(
                    // 纹理层：1px 斜线、9px 间距、2.5% 白——只在近处看得出织感，
                    // 远看仍是干净的深色桌面。绝对定位铺满，不受内容内边距影响
                    // （铺在内边距里会在桌面上留一道明显的"边框"痕）。
                    div()
                        .absolute()
                        .size_full()
                        .bg(pattern_slash(hsla(0.0, 0.0, 1.0, 0.025), 1.0, 9.0)),
                ),
        };
        root
            // 内容容器：内边距在这里，壁纸与纹理都是整屏的。
            .child(
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .pt(px(32.0))
                    .pb(px(40.0))
                    .px(px(24.0))
                    .child(
                        div()
                            .pt(px(18.0))
                            .pb(px(10.0))
                            .child(div().text_sm().text_color(rgb(C_DIM)).child("应用程序")),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(10.0))
                            .children(cards),
                    ),
            )
    }
}

fn main() {
    let mut platform = None;
    for attempt in 1..=200 {
        match FormaPlatform::new_sized(1920, 1080) {
            Ok(p) => {
                eprintln!("[workbench] svc:ui connected");
                platform = Some(p);
                break;
            }
            Err(e) => {
                eprintln!("[workbench] platform init attempt {attempt} failed: {e:#}");
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
        }
    }
    let Some(platform) = platform else {
        eprintln!("[workbench] giving up: svc:ui unreachable");
        return;
    };

    let mut options = WindowOptions::default();
    // 桌面本体用 PopUp 角色：compd 对它只给 NONE 装饰（不画标题栏）、
    // 不进任务栏列表；几何显式铺满输出。
    options.kind = WindowKind::PopUp;
    options.show = true;
    options.focus = true;
    // Workbench 是桌面本身，不是一个应用窗口：铺满输出（1920×1080 的**逻辑**
    // 尺寸 = 物理 / scale，§4.1），不带标题栏、不进任务栏列表。
    let k = objectui_forma::output_scale();
    options.window_bounds = Some(gpui::WindowBounds::Windowed(Bounds::new(
        point(px(0.0), px(0.0)),
        size(px(1920.0 / k), px(1080.0 / k)),
    )));

    Application::with_platform(Rc::new(platform)).run(move |app: &mut App| {
        if let Err(e) = app.open_window(options, |_window, cx| cx.new(|_| Workbench::new())) {
            eprintln!("[workbench] open_window failed: {e:#}");
        }
    });
}
