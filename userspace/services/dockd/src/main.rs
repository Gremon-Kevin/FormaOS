//! dockd — Workbench 任务栏/程序坞，由 ObjectUI 渲染。
//!
//! 槽位的来源是 compd 的窗口列表（`EV_WINDOW_LIST`）：**每一个正在跑的应用窗口
//! 一个槽**，点一下就把那个窗口抬到最上并给它键盘焦点（`window::ACTIVATE`）。
//! 之前槽位是写死的五个名字、只改自己的高亮——窗口一重叠（终端整块盖住工作台）
//! 就再也切不回去了，用户看到的现象是"terminal 窗口换不掉"。
//!
//! 一个窗口都没有时退回默认入口名（工作台/文件/终端/设置/关于），
//! 这样空桌面下任务栏也有东西可看（也是 `dockdemo` 用例的画面基准）。

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use objectui_core as gpui;
use gpui::{
    point, size, App, AppContext, Application, Bounds, Context, InteractiveElement, IntoElement,
    ParentElement, Render, RenderImage, Styled, SvgRenderer, Window, WindowBounds, WindowKind,
    WindowOptions, div, img, px, rgb,
};
use objectui_forma::{FormaPlatform, GreetOp, WinInfo};

const C_DOCK_BG: u32 = 0x14161c;
const C_SLOT: u32 = 0x1a1c22;
const C_SLOT_FOCUS: u32 = 0x3a5a8a;

thread_local! {
    /// 平台句柄：视图里要读窗口列表、发 ACTIVATE，而 `Application::run` 拿走了
    /// 唯一那份 Rc，所以在开窗之前先存一份到线程局部。
    static PLAT: RefCell<Option<Rc<FormaPlatform>>> = const { RefCell::new(None) };
    /// 窗口图标的光栅化缓存（§11.8）：键是 `(owner, id, 字节数)`——图标不发
    /// 就不重渲，哪个窗口换了图标（长度变了）才重渲一次。
    static ICON_CACHE: RefCell<HashMap<(u32, u32, usize), Option<Arc<RenderImage>>>> =
        RefCell::new(HashMap::new());
    static ICON_RENDERER: RefCell<Option<SvgRenderer>> = const { RefCell::new(None) };
}

/// 把窗口列表里那份图标字节渲染成贴图。SVG 走 `SvgRenderer`（和桌面磁贴
/// 同一套），失败返回 `None`，槽位退回只画文字。
fn icon_image(w: &WinInfo) -> Option<Arc<RenderImage>> {
    if w.icon.is_empty() {
        return None;
    }
    let key = (w.owner, w.id, w.icon.len());
    if let Some(hit) = ICON_CACHE.with(|c| c.borrow().get(&key).cloned()) {
        return hit;
    }
    let image = ICON_RENDERER.with(|r| {
        let mut slot = r.borrow_mut();
        let renderer = slot.get_or_insert_with(|| SvgRenderer::without_system_fonts(Arc::new(())));
        renderer.render_single_frame(&w.icon, 2.0).ok()
    });
    ICON_CACHE.with(|c| {
        let mut c = c.borrow_mut();
        // 缓存只为省重复光栅化，不做淘汰：槽位数就是窗口数，量级很小。
        c.insert(key, image.clone());
    });
    image
}

fn platform() -> Option<Rc<FormaPlatform>> {
    PLAT.with(|p| p.borrow().clone())
}

struct DockView {
    /// 没窗口时的默认入口：(名字, /Apps/system 下的程序名)。点一下就起。
    fallback: Vec<(&'static str, &'static str)>,
    /// 默认入口被点中的槽（只作视觉反馈；窗口槽的高亮另算）。
    picked: Option<usize>,
}

impl DockView {
    fn new() -> Self {
        Self {
            fallback: vec![
                ("文件", "files"),
                ("终端", "terminal"),
                ("编辑器", "editor"),
                ("设置", "config"),
                ("监视", "ps"),
            ],
            picked: None,
        }
    }

    /// 槽位 (标签, 目标窗口, 要启动的程序名)。
    fn slots(&self) -> Vec<(String, Option<WinInfo>, &'static str)> {
        let wins = platform().map(|p| p.window_list()).unwrap_or_default();
        // 面板自己是 POPUP，平台侧已经滤掉；剩下的是用户可切换的 toplevel。
        if wins.is_empty() {
            return self
                .fallback
                .iter()
                .map(|(label, cmd)| (label.to_string(), None, *cmd))
                .collect();
        }
        // 列表按 z 升序：最后一个是最上面的窗口，用它当"当前"高亮。
        wins.into_iter()
            .map(|w| (w.title.clone(), Some(w), ""))
            .collect()
    }
}

static FIRST_FRAME: AtomicBool = AtomicBool::new(true);

impl Render for DockView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if FIRST_FRAME.swap(false, Ordering::SeqCst) {
            eprintln!("[dockd] first frame");
        }
        let slots = self.slots();
        let top = slots.len().saturating_sub(1);
        let has_wins = slots.iter().any(|(_, t, _)| t.is_some());
        let picked = self.picked;
        div()
            .flex()
            .flex_row()
            .size_full()
            .bg(rgb(C_DOCK_BG))
            .border_t_1()
            .border_color(rgb(0x1e1e24))
            .px(px(12.0))
            .py(px(6.0))
            .gap(px(8.0))
            .children(slots.into_iter().enumerate().map(|(i, (label, target, cmd))| {
                let focused = if has_wins { i == top } else { picked == Some(i) };
                // 图标（§11.8）：窗口发过 `SET_ICON` 就画图形，没有就只画文字。
                let icon = target.as_ref().and_then(icon_image);
                div()
                    .id(("dock-slot", i))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_center()
                    .gap(px(6.0))
                    .h_full()
                    .w(px(120.0))
                    .rounded(px(6.0))
                    .bg(rgb(if focused { C_SLOT_FOCUS } else { C_SLOT }))
                    .text_color(rgb(if focused { 0xffffff } else { 0xb0b0bc }))
                    .text_sm()
                    .children(icon.map(|ic| img(ic).w(px(20.0)).h(px(20.0))))
                    .child(label)
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(move |this, _ev: &gpui::MouseDownEvent, _window, cx| {
                            if let Some(w) = target.as_ref() {
                                if let Some(p) = platform() {
                                    p.shell_activate(w.owner, w.id);
                                    eprintln!("[dockd] activate owner={} id={}", w.owner, w.id);
                                }
                            } else if !cmd.is_empty() {
                                // 没有窗口时 dock 是启动器：直接 fork+exec 应用。
                                let path = format!("/Apps/system/{cmd}/{cmd}");
                                match spawn_path(&path) {
                                    Some(pid) => eprintln!("[dockd] launch {cmd} pid={pid}"),
                                    None => eprintln!("[dockd] launch {cmd} failed"),
                                }
                                this.picked = Some(i);
                            }
                            cx.notify();
                        }),
                    )
            }))
    }
}

fn main() {
    // compd/svc:ui 可能还没起来。
    let mut platform = None;
    for attempt in 1..=200 {
        match FormaPlatform::new() {
            Ok(p) => {
                eprintln!("[dockd] svc:ui connected");
                platform = Some(p);
                break;
            }
            Err(e) => {
                eprintln!("[dockd] platform init attempt {attempt} failed: {e:#}");
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
        }
    }
    let Some(platform) = platform else {
        eprintln!("[dockd] giving up: svc:ui unreachable");
        return;
    };

    let mut options = WindowOptions::default();
    options.kind = WindowKind::PopUp;
    options.show = true;
    options.focus = false;
    // 贴底 dock：显式几何（平台默认的 PopUp 尺寸是 80% 屏，不能拿来当 dock）。
    options.window_bounds = Some(gpui::WindowBounds::Windowed(Bounds::new(
        point(px(0.0), px(1040.0)),
        size(px(1920.0), px(40.0)),
    )));

    let plat = Rc::new(platform);
    PLAT.with(|p| *p.borrow_mut() = Some(plat.clone()));

    // 顶部状态栏的时钟要每秒刷新一次：开 1 Hz 秒脉冲（终端/应用不受影响）。
    FormaPlatform::enable_second_ticks();

    Application::with_platform(plat).run(move |app: &mut App| {
        if let Err(e) = app.open_window(options, |_window, cx| cx.new(|_| DockView::new())) {
            eprintln!("[dockd] open_window failed: {e:#}");
        }
        // 顶部 panel：贴顶 32px 状态栏，居中时间、右侧控制中心按钮。
        // 它是 POPUP 角色（compd 不画标题栏、不进任务栏列表），显式 bounds
        // 让平台把它放在屏幕顶端而不是默认的贴底 dock 位置。
        let mut bar = WindowOptions::default();
        bar.kind = WindowKind::PopUp;
        bar.show = true;
        bar.focus = false;
        bar.window_bounds = Some(gpui::WindowBounds::Windowed(Bounds::new(
            point(px(0.0), px(0.0)),
            size(px(1920.0), px(32.0)),
        )));
        match app.open_window(bar, |_window, cx| cx.new(|_| PanelView::new())) {
            Ok(_) => eprintln!("[dockd] top panel created 1920x32"),
            Err(e) => eprintln!("[dockd] top panel open_window failed: {e:#}"),
        }
    });
}

/// 顶部状态栏视图：中间时间、右侧控制中心入口。
struct PanelView {
    ctrl_open: bool,
}

impl PanelView {
    fn new() -> Self {
        Self { ctrl_open: false }
    }
}

/// 系统时区偏移（秒），从 `/Config/system/timezone` 读一次并缓存。
///
/// `CLOCK_REALTIME` 是 UTC，dock 上的钟要显示本地时间（与 greetd 登录页
/// 同一口径）。以前这里直接打印 UTC，中国时区看起来就慢 8 小时、跨零点
/// 还显示成前一天。规则与 `greetd::ui::local_offset_secs` 保持一致。
fn local_offset_secs() -> i64 {
    use std::sync::OnceLock;
    static CACHE: OnceLock<i64> = OnceLock::new();
    *CACHE.get_or_init(|| {
        let raw = std::fs::read_to_string("/Config/system/timezone").unwrap_or_default();
        let tz = raw.trim();
        let tz = tz.strip_prefix("TZ=").unwrap_or(tz);
        match tz {
            "" | "UTC" | "Etc/UTC" | "GMT" | "Etc/GMT" => 0,
            "Asia/Shanghai" | "Asia/Chongqing" | "Asia/Harbin" | "Asia/Urumqi" | "PRC"
            | "Asia/Singapore" | "Asia/Hong_Kong" | "Asia/Taipei" | "Asia/Macau" => 8 * 3600,
            "Asia/Tokyo" | "Asia/Seoul" => 9 * 3600,
            "Europe/London" => 0,
            "Europe/Paris" | "Europe/Berlin" => 3600,
            "America/New_York" => -5 * 3600,
            "America/Los_Angeles" => -8 * 3600,
            other => {
                let rest = other
                    .strip_prefix("UTC")
                    .or_else(|| other.strip_prefix("GMT"));
                match rest {
                    Some(r) if r.starts_with('+') || r.starts_with('-') => {
                        let sign = if r.starts_with('-') { -1 } else { 1 };
                        let body = &r[1..];
                        let (h, m) = match body.split_once(':') {
                            Some((h, m)) => (h, m),
                            None => (body, "0"),
                        };
                        let h: i64 = h.trim().parse().unwrap_or(0);
                        let m: i64 = m.trim().parse().unwrap_or(0);
                        sign * (h * 3600 + m * 60)
                    }
                    _ => 0,
                }
            }
        }
    })
}

/// 本地时间的 HH:MM；时钟按分钟刷新即可，秒不显示。
fn clock_hhmm() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0) as i64
        + local_offset_secs();
    let mins = ((secs.rem_euclid(86_400)) / 60) as u64;
    format!("{:02}:{:02}", mins / 60, mins % 60)
}

impl Render for PanelView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // 高亮跟着**真实**的开关状态走：控制中心自己按 Esc 关掉时不会回来改
        // `ctrl_open`，只认这个原子量才不会出现"已经关了按钮还亮着"。
        let ctrl_open = self.ctrl_open && CC_OPEN.load(Ordering::Relaxed);
        div()
            .flex()
            .flex_row()
            .items_center()
            .size_full()
            .bg(rgb(0x14161c))
            .border_b_1()
            .border_color(rgb(0x1e1e24))
            .px(px(12.0))
            .child(div().w(px(120.0)).h_full())
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_sm()
                    .text_color(rgb(0xd0d0d8))
                    .child(clock_hhmm()),
            )
            .child({
                // 桌面指示（macOS 的 Spaces 圆点）：4 个点，亮的是当前桌面。
                // 点一下切过去——外壳发 `window::SET_WORKSPACE`，compositor 改完
                // 再回 `EV_WORKSPACE` 把高亮点亮（热键切换走同一条路径）。
                let cur = platform().map(|p| p.workspace()).unwrap_or(0);
                let mut row = div().flex().items_center().h_full().mr(px(10.0));
                for i in 0..4usize {
                    let on = i as u32 == cur;
                    row = row.child(
                        div()
                            .id(("ws-dot", i))
                            .flex()
                            .items_center()
                            .justify_center()
                            .w(px(24.0))
                            .h_full()
                            .child(
                                div()
                                    .w(px(8.0))
                                    .h(px(8.0))
                                    .rounded(px(4.0))
                                    .bg(rgb(if on { 0xffffff } else { 0x3a3d47 })),
                            )
                            .on_mouse_down(
                                gpui::MouseButton::Left,
                                cx.listener(move |this, _ev: &gpui::MouseDownEvent, _window, cx| {
                                    if let Some(p) = platform() {
                                        p.shell_set_workspace(i as u32);
                                        eprintln!("[dockd] workspace -> {}", i + 1);
                                    }
                                    this.ctrl_open = this.ctrl_open && CC_OPEN.load(Ordering::Relaxed);
                                    cx.notify();
                                }),
                            ),
                    );
                }
                row
            })
            .child(
                div()
                    .id("cc-btn")
                    .flex()
                    .items_center()
                    .justify_center()
                    .h_full()
                    .w(px(88.0))
                    .rounded(px(6.0))
                    .bg(rgb(if ctrl_open { C_SLOT_FOCUS } else { C_SLOT }))
                    .text_color(rgb(if ctrl_open { 0xffffff } else { 0xb0b0bc }))
                    .text_sm()
                    .child("控制中心")
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(move |this, _ev: &gpui::MouseDownEvent, _window, cx| {
                            // 控制中心是独立窗口（AppKit 的 NSPanel）：贴在
                            // 状态栏下方右侧。已经开着就不再开第二个。
                            if CC_OPEN.load(Ordering::Relaxed) {
                                this.ctrl_open = true;
                                cx.notify();
                                return;
                            }
                            let mut opts = WindowOptions::default();
                            opts.kind = WindowKind::PopUp;
                            opts.show = true;
                            opts.focus = true;
                            opts.window_bounds = Some(WindowBounds::Windowed(Bounds::new(
                                point(px(1920.0 - CC_W - 12.0), px(36.0)),
                                size(px(CC_W), px(CC_H)),
                            )));
                            match cx
                                .open_window(opts, |_w, cx| cx.new(|cx| ControlCenterView::new(cx)))
                            {
                                Ok(_) => {
                                    CC_OPEN.store(true, Ordering::Relaxed);
                                    this.ctrl_open = true;
                                    eprintln!("[dockd] control center opened");
                                }
                                Err(e) => {
                                    eprintln!("[dockd] control center open failed: {e:#}");
                                }
                            }
                            cx.notify();
                        }),
                    ),
            )
    }
}

const CC_W: f32 = 340.0;
const CC_H: f32 = 424.0;
const C_CC_BG: u32 = 0x161820;
const C_CC_CARD: u32 = 0x1e2029;
const C_CC_LINE: u32 = 0x2a2c36;
const C_CC_TEXT: u32 = 0xe6e6ee;
const C_CC_DIM: u32 = 0x8c8c9a;
const C_CC_DANGER: u32 = 0xa14a4a;

/// 控制中心是否已经开着（窗口只有一个实例）。
static CC_OPEN: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, PartialEq)]
enum PowerAction {
    Restart,
    Shutdown,
}

/// 控制中心：电源、用户、系统状态。只发请求，不改任何内核状态；
/// 重启/关机走 libsystem 的 power 调用，锁定屏幕拉起 sessiond。
struct ControlCenterView {
    /// 待确认的电源动作：第一次点只进入"再点一次确认"。
    pending: Option<PowerAction>,
    /// 键盘焦点：控制中心是弹出面板，Esc 要能关掉它。
    focus: gpui::FocusHandle,
}

/// 控制中心还没发过键盘 grab（`new` 时窗口还没登记到平台，改在第一次
/// `render` 里补发——那时 `GRAB_WIN` 已经指向这个弹窗）。
static CC_GRAB_ASK: AtomicBool = AtomicBool::new(true);

impl ControlCenterView {
    fn new(cx: &mut gpui::Context<Self>) -> Self {
        Self {
            pending: None,
            focus: cx.focus_handle(),
        }
    }
}

fn section_title(text: &'static str) -> impl IntoElement {
    div()
        .text_xs()
        .text_color(rgb(C_CC_DIM))
        .child(text)
}

/// 一行动作按钮（宽卡、左对齐标签）。`enabled=false` 时灰显且点不动。
fn action_row(
    id: &'static str,
    label: &'static str,
    hint: &'static str,
    enabled: bool,
    accent: bool,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .flex_col()
        .justify_center()
        .h(px(40.0))
        .w_full()
        .px(px(10.0))
        .rounded(px(7.0))
        .bg(rgb(if accent { C_CC_DANGER } else { C_CC_CARD }))
        .child(
            div()
                .text_sm()
                .text_color(rgb(if enabled { C_CC_TEXT } else { 0x5c5c68 }))
                .child(label),
        )
        .child(
            div()
                .text_xs()
                .text_color(rgb(if enabled { C_CC_DIM } else { 0x4c4c56 }))
                .child(hint),
        )
}

/// fork + execve：GUI 程序自己开窗，父进程只留 pid。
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

/// 当前会话的账户名与是否管理员：`/Config/accounts/passwd` 里 uid == euid 那行。
///
/// 不引 libconfig 只为拿一个名字：这里要的是"我是谁"这个展示值，
/// passwd 的五个字段就够（libconfig 的 `account_of` 还要解析 home/shell）。
/// 结果缓存：euid 在进程生命周期里不变，不必每帧读一次文件。
fn current_account() -> (String, bool) {
    thread_local! {
        static CUR_USER: RefCell<Option<(String, bool)>> = const { RefCell::new(None) };
    }
    if let Some(v) = CUR_USER.with(|c| c.borrow().clone()) {
        return v;
    }
    let uid = unsafe { libc::geteuid() };
    let mut found: Option<String> = None;
    let text = std::fs::read_to_string("/Config/accounts/passwd").unwrap_or_default();
    for line in text.lines() {
        let mut it = line.trim().split(':');
        let (Some(name), Some(_pw), Some(u)) = (it.next(), it.next(), it.next()) else {
            continue;
        };
        if u.parse::<u32>().ok() == Some(uid) {
            found = Some(name.to_string());
            break;
        }
    }
    let v = (found.unwrap_or_else(|| format!("uid{uid}")), uid == 0);
    CUR_USER.with(|c| *c.borrow_mut() = Some(v.clone()));
    v
}

impl Render for ControlCenterView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pending = self.pending;
        if CC_GRAB_ASK.swap(false, Ordering::Relaxed) {
            // 第一次绘制时窗口已经登记进平台（`GRAB_WIN` 指向它），这时发
            // `seat::KEY_GRAB` 才落到这个弹窗上；顺手把 gpui 焦点收过来，
            // 否则 `on_key_down` 收不到（track_focus 只登记、不主动取焦）。
            self.focus.focus(window, cx);
            FormaPlatform::key_grab(false);
            eprintln!("[dockd] control center key grab");
        }
        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(rgb(C_CC_BG))
            .border_1()
            .border_color(rgb(C_CC_LINE))
            .rounded(px(12.0))
            .p(px(14.0))
            .gap(px(10.0))
            // 弹出面板：拿到键盘焦点，并给整块面板挂一把键盘 grab——点一下桌面
            // 焦点就飘走的场景下，Esc 仍然回到这里（Win32 的 modal caption /
            // macOS 的 key window 是同一语义）。
            .track_focus(&self.focus)
            .on_key_down(cx.listener(move |_this, ev: &gpui::KeyDownEvent, window, _cx| {
                if ev.keystroke.key.as_str() == "escape" {
                    CC_OPEN.store(false, Ordering::Relaxed);
                    FormaPlatform::key_ungrab();
                    FormaPlatform::window_destroy();
                    window.remove_window();
                }
            }))
            // 头：标题 + 关闭
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .h(px(24.0))
                    .w_full()
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(C_CC_TEXT))
                            .child("控制中心"),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .id("cc-close")
                            .flex()
                            .items_center()
                            .justify_center()
                            .w(px(24.0))
                            .h(px(24.0))
                            .rounded(px(6.0))
                            .bg(rgb(C_CC_CARD))
                            .text_color(rgb(C_CC_DIM))
                            .text_sm()
                            .child("×")
                            .on_mouse_down(
                                gpui::MouseButton::Left,
                                cx.listener(move |_this, _ev: &gpui::MouseDownEvent, window, _cx| {
                                    CC_OPEN.store(false, Ordering::Relaxed);
                                    FormaPlatform::key_ungrab();
                                    FormaPlatform::window_destroy();
                                    window.remove_window();
                                }),
                            ),
                    ),
            )
            // 当前用户（真实账户，不写死 root）
            .child({
                let (user, admin) = current_account();
                let initial = user
                    .chars()
                    .next()
                    .map(|c| c.to_uppercase().to_string())
                    .unwrap_or_else(|| "?".to_string());
                let sub = if admin { "当前会话 · 管理员" } else { "当前会话 · 标准用户" };
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.0))
                    .w_full()
                    .p(px(10.0))
                    .rounded(px(9.0))
                    .bg(rgb(C_CC_CARD))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .w(px(34.0))
                            .h(px(34.0))
                            .rounded(px(17.0))
                            .bg(rgb(C_SLOT_FOCUS))
                            .text_color(rgb(0xffffff))
                            .text_sm()
                            .child(initial),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(rgb(C_CC_TEXT))
                                    .child(user),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(C_CC_DIM))
                                    .child(sub),
                            ),
                    )
            })
            // 电源
            .child(section_title("电源"))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(8.0))
                    .w_full()
                    .child(
                        action_row("pw-lock", "锁定屏幕", "Alt+L", true, false)
                            .flex_1()
                            .on_mouse_down(
                                gpui::MouseButton::Left,
                                cx.listener(move |_this, _ev: &gpui::MouseDownEvent, window, _cx| {
                                    // 只发请求：锁位与锁窗都在 greetd（0013 §5.6）。
                                    let ok = FormaPlatform::greet_request(GreetOp::Lock);
                                    eprintln!("[dockd] lock request -> {ok}");
                                    CC_OPEN.store(false, Ordering::Relaxed);
                                    FormaPlatform::key_ungrab();
                                    FormaPlatform::window_destroy();
                                    window.remove_window();
                                }),
                            ),
                    )
                    .child(
                        action_row("pw-sleep", "睡眠", "无 S3", false, false).flex_1(),
                    )
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(8.0))
                    .w_full()
                    .child(
                        action_row(
                            "pw-reboot",
                            "重新启动",
                            if pending == Some(PowerAction::Restart) { "再点确认" } else { "" },
                            true,
                            false,
                        )
                        .flex_1()
                        .on_mouse_down(
                            gpui::MouseButton::Left,
                            cx.listener(move |this, _ev: &gpui::MouseDownEvent, _window, cx| {
                                if this.pending == Some(PowerAction::Restart) {
                                    eprintln!("[dockd] reboot confirmed");
                                    unsafe { libsystem::api::system_reboot() };
                                }
                                this.pending = Some(PowerAction::Restart);
                                cx.notify();
                            }),
                        ),
                    )
                    .child(
                        action_row(
                            "pw-off",
                            "关机",
                            if pending == Some(PowerAction::Shutdown) { "再点确认" } else { "" },
                            true,
                            false,
                        )
                        .flex_1()
                        .on_mouse_down(
                            gpui::MouseButton::Left,
                            cx.listener(move |this, _ev: &gpui::MouseDownEvent, _window, cx| {
                                if this.pending == Some(PowerAction::Shutdown) {
                                    eprintln!("[dockd] poweroff confirmed");
                                    unsafe { libsystem::api::poweroff() };
                                }
                                this.pending = Some(PowerAction::Shutdown);
                                cx.notify();
                            }),
                        ),
                    )
            )
            // 用户
            .child(section_title("用户"))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .w_full()
                    // 两个动作都只发 `svc:greet` 的请求：注销 = 结束会话回账户页，
                    // 切换用户 = 先锁屏、在锁屏页上确认后再换账户（0013 §3.4 / §6.7）。
                    .child(
                        action_row("us-switch", "切换用户", "锁定后选择账户", true, false)
                            .on_mouse_down(
                                gpui::MouseButton::Left,
                                cx.listener(move |_this, _ev: &gpui::MouseDownEvent, window, _cx| {
                                    let ok = FormaPlatform::greet_request(GreetOp::Lock);
                                    eprintln!("[dockd] switch-user -> lock {ok}");
                                    CC_OPEN.store(false, Ordering::Relaxed);
                                    FormaPlatform::key_ungrab();
                                    FormaPlatform::window_destroy();
                                    window.remove_window();
                                }),
                            ),
                    )
                    .child(
                        action_row("us-logout", "注销", "结束当前会话", true, false)
                            .on_mouse_down(
                                gpui::MouseButton::Left,
                                cx.listener(move |_this, _ev: &gpui::MouseDownEvent, window, _cx| {
                                    let ok = FormaPlatform::greet_request(GreetOp::Logout);
                                    eprintln!("[dockd] logout request -> {ok}");
                                    CC_OPEN.store(false, Ordering::Relaxed);
                                    FormaPlatform::key_ungrab();
                                    FormaPlatform::window_destroy();
                                    window.remove_window();
                                }),
                            ),
                    )
            )
            .child(div().flex_1())
            // 底：时间
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .w_full()
                    .pt(px(6.0))
                    .border_t_1()
                    .border_color(rgb(C_CC_LINE))
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(C_CC_DIM))
                            .child(clock_hhmm()),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(C_CC_DIM))
                            .child("FormaOS · wire"),
                    ),
            )
    }
}
