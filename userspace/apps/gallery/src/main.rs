#![allow(unused_imports)]

//! ObjectUI 控件画廊（FormaOS 版）。
//!
//! 架构一句话讲清：
//!   - `gallery_view.oui` 声明"界面长什么样"（控件树 + 绑定）；
//!   - 本文件的 `GalleryController` 持有全部**状态**和**行为**；
//!   - `#[bridge]` 宏把 Rust 结构体暴露给 DSL：`#[property]` 字段/方法
//!     供 `.oui` 读写，`#[invokable]` 方法供 `.oui` 调用；
//!   - `InterpRoot` 只是"把 .oui 编译成控件树再塞进窗口"的管道。
//!
//! 与 Windows 版（`objectui-win32/examples/gallery_demo.rs`）是同一份控件树、
//! 同一个控制器，只把平台后端换成 `objectui-forma`（真实 `svc:ui` +
//! compd 合成），.oui 用 `include_str!` 编进镜像里的可执行文件。

use std::path::PathBuf;
use std::rc::Rc;

use objectui::bridge;
use objectui::dsl::Parser as DslParser;
use objectui_core as gpui;
use gpui::{
    div, px, App, AppContext, Application, Bounds, Context, Entity, IntoElement, ParentElement,
    Point, Render, Size, Styled, Window, WindowBounds, WindowOptions,
};
use objectui_forma::FormaPlatform;
use objectui_interp::{Interp, Reloader};
use objectui_theme::ThemeMode;

/// .oui 视图编进二进制：镜像里不需要额外的资源文件，启动也不必读盘。
///
/// 这里**直接用 ObjectUI 仓库里那份官方 gallery 视图**
/// （`objectui-win32/examples/gallery_view.oui`，覆盖全 kit 控件），
/// 不再维护一份本地副本——移植就看这一份，改上游也不需要两边同步。
const GALLERY_OUI: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../../objectui/crates/objectui-win32/examples/gallery_view.oui"
));

// ── 状态 + 行为（.oui 里所有绑定都指向这里）──

#[bridge]
pub struct GalleryController {
    /// 开关 1（Switch 绑定）
    pub on: bool,
    /// 勾选（Checkbox 绑定）
    pub done: bool,
    /// 滑杆值 0..1（Slider 双向绑定）
    pub volume: f32,
    /// 亮 / 暗主题
    pub dark_mode: bool,
    /// 下拉菜单是否展开（DropdownButton open + on-toggle）
    pub menu_open: bool,
    /// 进度条 0..1（ProgressBar 单向绑定）
    pub progress: f32,
    /// 对话框是否打开（Dialog open + on-close）
    pub dialog_open: bool,
    /// 抽屉是否打开（Drawer open + on-close）
    pub drawer_open: bool,
    /// 下拉选择框是否展开（ComboBox open + on-close）
    pub combo_open: bool,
    /// 悬浮按钮组是否展开（SpeedDial open + on-toggle）
    pub speed_open: bool,
    /// 分段选择当前索引（SegmentedControl on-change）
    pub seg: i64,
    /// 文本框内容（TextField value <=> 双向绑定）
    pub text: gpui::SharedString,
    /// 多行文本框内容（TextArea value <=> 双向绑定，支持 \n）
    pub text_area: gpui::SharedString,
    /// 交互变换：滚轮缩放系数（Div `scale = controller.card_scale`）。
    pub card_scale: f32,
    /// 交互变换：拖拽旋转角度（弧度，Div `rotate = controller.card_angle`）。
    pub card_angle: f32,
    /// 交互变换：平移位移 x（px，Div `translate = [controller.card_dx, controller.card_dy]`）。
    pub card_dx: f32,
    /// 交互变换：平移位移 y（px）。
    pub card_dy: f32,
    /// 拖拽：上一次指针 x（设备无关 px），用于算增量。
    pub last_drag_x: f64,
    /// 拖拽：上一次指针 y（设备无关 px）。
    pub last_drag_y: f64,
    /// 拖拽：是否**从沙盒上按下**开始的拖拽。缺这个标志时，只要按住
    /// 左键从别处（滚动条、其它按钮）划过沙盒，沙盒就会跟着转。
    pub dragging: bool,
    /// 拖拽模式：true = 平移（Shift 按下发起），false = 旋转（普通按下发起）。
    pub drag_is_translate: bool,
}

#[bridge]
impl GalleryController {
    pub fn new() -> Self {
        Self {
            on: true,
            done: false,
            volume: 0.5,
            dark_mode: false,
            menu_open: false,
            progress: 0.65,
            dialog_open: false,
            drawer_open: false,
            combo_open: false,
            speed_open: false,
            seg: 0,
            text: "可编辑文本".into(),
            text_area: "多行\n文本".into(),
            card_scale: 1.0,
            card_angle: 0.0,
            card_dx: 0.0,
            card_dy: 0.0,
            last_drag_x: 0.0,
            last_drag_y: 0.0,
            dragging: false,
            drag_is_translate: false,
        }
    }

    /// 只读 + 可写属性：`.oui` 里 `checked <=> controller.on` 双向绑定。
    #[property(get, set)]
    pub fn on(&self) -> bool {
        self.on
    }

    #[property(get, set)]
    pub fn done(&self) -> bool {
        self.done
    }

    #[property(get, set)]
    pub fn volume(&self) -> f32 {
        self.volume
    }

    #[property(get, set)]
    pub fn dark_mode(&self) -> bool {
        self.dark_mode
    }

    /// 下拉菜单展开状态：`DropdownButton` 的 `open = controller.menu_open`
    /// 单向读取；`on-toggle = => controller.toggle_menu()` 点击按钮翻转。
    #[property(get, set)]
    pub fn menu_open(&self) -> bool {
        self.menu_open
    }

    /// 进度 0..1（ProgressBar `value = controller.progress`）。
    #[property(get, set)]
    pub fn progress(&self) -> f32 {
        self.progress
    }

    #[property(get, set)]
    pub fn dialog_open(&self) -> bool {
        self.dialog_open
    }

    #[property(get, set)]
    pub fn drawer_open(&self) -> bool {
        self.drawer_open
    }

    #[property(get, set)]
    pub fn combo_open(&self) -> bool {
        self.combo_open
    }

    #[property(get, set)]
    pub fn speed_open(&self) -> bool {
        self.speed_open
    }

    /// 分段选择索引（SegmentedControl `on-change = => controller.set_seg(i)`）。
    #[property(get)]
    pub fn seg(&self) -> i64 {
        self.seg
    }

    /// 文本框内容（TextField `value <=> controller.text` 双向绑定）。
    #[property(get, set)]
    pub fn text(&self) -> gpui::SharedString {
        self.text.clone()
    }

    /// 多行文本框内容（TextArea `value <=> controller.text_area`）。
    #[property(get, set)]
    pub fn text_area(&self) -> gpui::SharedString {
        self.text_area.clone()
    }

    /// 计算属性（只读）：把主题布尔值转成可显示的文本。
    #[property(get)]
    pub fn mode_label(&self) -> gpui::SharedString {
        if self.dark_mode {
            gpui::SharedString::from("Dark mode")
        } else {
            gpui::SharedString::from("Light mode")
        }
    }

    /// 交互变换：当前缩放系数（Div `scale = controller.card_scale`）。
    #[property(get)]
    pub fn card_scale(&self) -> f32 {
        self.card_scale
    }

    /// 交互变换：当前旋转角度（弧度，Div `rotate = controller.card_angle`）。
    #[property(get)]
    pub fn card_angle(&self) -> f32 {
        self.card_angle
    }

    /// 交互变换：当前平移位移 x（px，Div `translate` 第一项）。
    #[property(get)]
    pub fn card_dx(&self) -> f32 {
        self.card_dx
    }

    /// 交互变换：当前平移位移 y（px，Div `translate` 第二项）。
    #[property(get)]
    pub fn card_dy(&self) -> f32 {
        self.card_dy
    }

    /// 计算属性（只读）：把交互变换状态拼成一行可读文本。
    #[property(get)]
    pub fn transform_label(&self) -> gpui::SharedString {
        let deg = self.card_angle * 180.0 / std::f32::consts::PI;
        gpui::SharedString::from(format!(
            "scale = {:.2}  angle = {:.1}°  offset = ({:.0}, {:.0})",
            self.card_scale, deg, self.card_dx, self.card_dy
        ))
    }

    /// 可调用方法：切换亮 / 暗主题，并通知 UI 重绘。
    /// `.oui` 里 `on-click = => controller.toggle()` 触发。
    #[invokable]
    pub fn toggle(&mut self, cx: &mut Context<Self>) {
        self.dark_mode = !self.dark_mode;
        cx.notify();
    }

    /// 可调用方法：展开/收起下拉菜单。
    /// `.oui` 里 `on-toggle = => controller.toggle_menu()` 触发。
    #[invokable]
    pub fn toggle_menu(&mut self, cx: &mut Context<Self>) {
        self.menu_open = !self.menu_open;
        cx.notify();
    }

    /// 打开/关闭对话框（Dialog `on-close = => controller.toggle_dialog()`）。
    #[invokable]
    pub fn toggle_dialog(&mut self, cx: &mut Context<Self>) {
        self.dialog_open = !self.dialog_open;
        cx.notify();
    }

    /// 打开/关闭抽屉（Drawer `on-close = => controller.toggle_drawer()`）。
    #[invokable]
    pub fn toggle_drawer(&mut self, cx: &mut Context<Self>) {
        self.drawer_open = !self.drawer_open;
        cx.notify();
    }

    /// 展开/收起下拉选择框（ComboBox `on-close = => controller.toggle_combo()`）。
    #[invokable]
    pub fn toggle_combo(&mut self, cx: &mut Context<Self>) {
        self.combo_open = !self.combo_open;
        cx.notify();
    }

    /// 展开/收起悬浮按钮组（SpeedDial `on-toggle = => controller.toggle_speed()`）。
    #[invokable]
    pub fn toggle_speed(&mut self, cx: &mut Context<Self>) {
        self.speed_open = !self.speed_open;
        cx.notify();
    }

    /// 分段选择回调（SegmentedControl 事件带选中索引参数）。
    #[invokable]
    pub fn set_seg(&mut self, i: i64, cx: &mut Context<Self>) {
        self.seg = i;
        cx.notify();
    }

    /// 交互变换：滚轮缩放。`delta_y` 为 `event.delta_y`（px，向上为负），
    /// `ctrl` 为 `event.ctrl`——**只有按住 Ctrl 才缩放**，否则普通滚轮就该滚
    /// 页面（不加这道门控时，鼠标掠过卡片滚页面就会误缩放，看起来像"它自己动"）。
    /// 向上滚放大、向下滚缩小；clamp 0.3..3.0 防止失真。`.oui`：
    /// `on-scroll = => controller.zoom(event.delta_y, event.ctrl)`。
    #[invokable]
    pub fn zoom(&mut self, delta_y: f64, ctrl: bool, cx: &mut Context<Self>) {
        if !ctrl {
            return;
        }
        let factor = (1.0 - delta_y / 400.0).clamp(0.5, 1.5);
        self.card_scale = (self.card_scale * factor as f32).clamp(0.3, 3.0);
        cx.notify();
    }

    /// 交互变换：按下时记录起点，并标记「拖拽由本沙盒发起」。
    /// `on-mouse-down` 受 hitbox 限制 → 只有真正按在沙盒上才会进来。
    /// `shift` 决定本次拖拽是「平移」还是「旋转」：按住 Shift 发起=平移，
    /// 普通按下=旋转。`.oui`：
    /// `on-mouse-down = => controller.start_drag(event.x, event.y, event.shift)`。
    #[invokable]
    pub fn start_drag(&mut self, x: f64, y: f64, shift: bool, cx: &mut Context<Self>) {
        self.last_drag_x = x;
        self.last_drag_y = y;
        self.dragging = true;
        self.drag_is_translate = shift;
        cx.notify();
    }

    /// 交互变换：拖拽进行中。`x` / `y` 为指针坐标（设备无关 px），
    /// `pressed` 为 `event.pressed`。
    /// - 平移模式（Shift 发起）：累加 `card_dx / card_dy`；
    /// - 旋转模式（普通按下）：累加 `card_angle`（弧度）。
    /// 松开左键即结束本次拖拽。每帧更新起点，避免下次按下时突跳。
    /// `.oui`：`on-mouse-move = => controller.drag(event.x, event.y, event.pressed)`。
    #[invokable]
    pub fn drag(&mut self, x: f64, y: f64, pressed: bool, cx: &mut Context<Self>) {
        if !pressed {
            // 松开左键 → 结束本次拖拽（下次必须重新在沙盒上按下）。
            self.dragging = false;
            self.last_drag_x = x;
            self.last_drag_y = y;
            return;
        }
        if self.dragging {
            let dx = (x - self.last_drag_x) as f32;
            let dy = (y - self.last_drag_y) as f32;
            if self.drag_is_translate {
                if dx != 0.0 || dy != 0.0 {
                    self.card_dx += dx;
                    self.card_dy += dy;
                    cx.notify();
                }
            } else if dx != 0.0 {
                self.card_angle += dx * 0.01;
                cx.notify();
            }
        }
        self.last_drag_x = x;
        self.last_drag_y = y;
    }

    /// 交互变换：重置缩放 / 旋转 / 平移到初始值。`.oui`：
    /// `on-click = => controller.reset_transform()`。
    #[invokable]
    pub fn reset_transform(&mut self, cx: &mut Context<Self>) {
        self.card_scale = 1.0;
        self.card_angle = 0.0;
        self.card_dx = 0.0;
        self.card_dy = 0.0;
        self.dragging = false;
        self.drag_is_translate = false;
        cx.notify();
    }
}

// ── 管道：把 .oui 编译成控件树，挂进窗口 ──

struct InterpRoot {
    interp: Interp,
    reloader: Reloader,
    controller: Entity<GalleryController>,
    theme_watched: bool,
    last_dark: bool,
}

impl Render for InterpRoot {
    fn render(
        &mut self,
        _window: &mut Window,
        cx: &mut gpui::Context<Self>,
    ) -> impl IntoElement {
        // 热重载：.oui 文件改了自动换文档（开发期友好）。
        if let Some(new_doc) = self.reloader.take_pending() {
            self.interp.swap_doc(new_doc);
            cx.notify();
        }
        // 主题模式跟随控制器状态。
        let dark = self.controller.read(cx).dark_mode();
        if dark != self.last_dark {
            self.last_dark = dark;
            // 切主题等于整窗换配色：客户端缓冲里没报 damage 的像素还是旧主题，
            // 而合成器按整窗采样缓冲，必须显式让缓冲整窗作废。
            objectui_forma::FormaPlatform::request_full_repaint();
        }
        self.interp.set_theme_mode(if dark { ThemeMode::Dark } else { ThemeMode::Light });
        if !self.theme_watched {
            let paths = self.interp.theme_paths().to_vec();
            if !paths.is_empty() {
                self.reloader.add_theme_watches(&paths);
            }
            self.theme_watched = true;
        }
        // 编译 .oui → 控件树（出错时给占位，不崩）。
        let root: gpui::AnyElement = self.interp.compile_root_or_placeholder(cx);
        div().size_full().child(root)
    }
}

fn main() {
    // 崩溃诊断：panic 打到串口（图形应用里没有终端可看，串口是唯一出口）。
    std::panic::set_hook(Box::new(|info| {
        eprintln!("[gallery] panicked at {}", info);
    }));
    // 严格解析：.oui 有任何语法错误都在这里报出来（而不是静默坏掉）。
    let (doc, errs) = DslParser::parse_strict(GALLERY_OUI);
    assert!(errs.is_empty(), "parse errors: {errs:?}");

    let platform = FormaPlatform::new().expect("init forma platform");
    eprintln!("[gallery] platform ok");
    Application::with_platform(Rc::new(platform)).run(move |app: &mut App| {
        let _ = objectui::register_bridges();
        eprintln!("[gallery] bridges registered");
        let controller: Entity<GalleryController> = app.new(|_| GalleryController::new());
        let mut interp = Interp::new(
            doc,
            "GalleryView",
            objectui::bridge_handle(controller.clone()),
        );
        // 视图编进二进制，没有外部 .oui 可读；base_dir 仍指向镜像里的应用目录，
        // 万一将来视图 import 了相对路径资源，也从这里找。
        let base = PathBuf::from("/Apps/system/gallery");
        interp.set_base_dir(base.clone());
        // FormaOS 上没有文件监听（notify 的 poll 后端只在宿主可跑），热重载
        // 保持结构但永不触发：拿一个不会改动的路径即可。
        let reloader = Reloader::new(base.join("gallery_view.oui"));

        // v2 §5.2：`.oui` 里 `window { title = ..; width = ..; height = .. }`
        // 声明窗口初始参数；没写就用 `WindowOptions::default()`。
        let mut window_options = WindowOptions::default();
        if let Some(w) = interp.window_decl() {
            if w.width.is_some() || w.height.is_some() {
                let size = Size::new(
                    px(w.width.unwrap_or(800.)),
                    px(w.height.unwrap_or(600.)),
                );
                window_options.window_bounds = Some(WindowBounds::Windowed(Bounds::new(
                    Point::new(px(100.), px(100.)),
                    size,
                )));
            }
        }

        app.open_window(window_options, |_window, cx| {
            cx.new(|_| InterpRoot {
                interp,
                reloader,
                controller,
                theme_watched: false,
                last_dark: true,
            })
        })
        .expect("open window");
        eprintln!("[gallery] window opened");
    });
}

fn _assert_bridge_traits<T: objectui::BridgeObject + objectui::BridgeDispatch>() {}
fn _assert_traits() {
    _assert_bridge_traits::<GalleryController>();
}
