//! terminal — ObjectUI 终端模拟器（标签页 + 滚动缓冲）。
//!
//! 与旧实现的区别在"谁画像素"：这里不再自己算像素，而是把一屏字符组织成
//! ObjectUI 元素树（每个色段一个 run div），由 `objectui-forma` 编码成显示
//! 列表交给 compd 统一光栅。pty 与 VT 解析仍是 `session.rs` / `vt.rs`
//! （它们只产出 Cell 网格，与渲染方式无关）。
//!
//! 键盘走 `objectui_forma::set_raw_key_sink`：pty 需要精确字节（大小写、
//! Ctrl 控制码、方向键序列），不能用 Keystroke 反推。
//!
//! 外观设置面板的结构与样式全部写在 `src/view.oui`（ObjectUI DSL），
//! Rust 只通过 `#[bridge]` 暴露数据与动作，不手写面板样式。

mod session;
mod vt;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// 进程启动时刻（单调 ms），冷启动打点用。
static T0_MS: AtomicU64 = AtomicU64::new(0);

use objectui_core as gpui;
use gpui::{
    div, point, px, rgb, size, AnyElement, App, AppContext, Application, Bounds, CellGrid, Context,
    Entity, InteractiveElement, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ParentElement, Render, Styled, TextGrid, Window, WindowKind, WindowOptions,
};
use objectui_forma::FormaPlatform;

use session::Session;
use vt::{Cell, COL_DEFAULT_BG, COL_DEFAULT_FG};

const WIN_W: u32 = 980;
const WIN_H: u32 = 620;
const WIN_X: u32 = 470;
const WIN_Y: u32 = 170;

const TAB_H: u32 = 34;
/// 任务栏图标（Papirus `utilities-terminal.svg`，与桌面磁贴同一份）。
const ICON_TERMINAL: &[u8] =
    include_bytes!("../../../../assets/appicons/utilities-terminal.svg");
const PAD: u32 = 8;
/// 字体度量按运行期设置算：`cell_w` 用实际字形步进、`cell_h` 用字号 × 行高比。
/// 13 px 时正好是 8×17 —— 旧硬编码的那一组。
const LINE_RATIO: f32 = 1.3077;

const C_BG: u32 = 0x0e1014;
const C_TABBAR: u32 = 0x14161c;
const C_TAB_ACTIVE: u32 = 0x1d2129;
const C_RULE: u32 = 0x24262e;
const C_TEXT: u32 = 0xd6dae2;
const C_DIM: u32 = 0x7c8494;
const C_ACCENT: u32 = 0x6f9ce8;
/// 选区底色/字色（与设置面板的选中项同一档蓝）。
const C_SEL_BG: u32 = 0x2b3a55;
const C_SEL_FG: u32 = 0xe8ecf4;

/// 可调外观。**只有这四项**进配置文件；格网（cols/rows/像素尺寸）全由它们派生。
#[derive(Clone)]
struct Settings {
    /// 字体家族名（必须是文本栈认识的，来自 `/System/fonts`）。
    family: String,
    size: f32,
    bg: u32,
    fg: u32,
}

const SIZES: &[f32] = &[11.0, 12.0, 13.0, 14.0, 16.0, 18.0, 20.0, 22.0];

/// (名字, 背景, 默认前景)
const BGS: &[(&str, u32, u32)] = &[
    ("墨黑", 0x0e1014, 0xd6dae2),
    ("深蓝", 0x0b1220, 0xc9d6ea),
    ("石墨", 0x1a1a1a, 0xdcdcdc),
    ("护眼", 0x10201a, 0xc8e6d0),
    ("纸白", 0xf4f5f7, 0x24262e),
];

fn parse_color(v: &str) -> Option<u32> {
    let v = v.trim();
    let hex = v
        .strip_prefix("0x")
        .or_else(|| v.strip_prefix("0X"))
        .or_else(|| v.strip_prefix('#'))
        .unwrap_or(v);
    u32::from_str_radix(hex, 16).ok().map(|c| c & 0x00ff_ffff)
}

impl Settings {
    fn defaults() -> Self {
        Settings {
            family: "Lilex".to_string(),
            size: 13.0,
            bg: C_BG,
            fg: C_TEXT,
        }
    }

    /// 配置文件：`$HOME/.config/terminal/settings.conf`（与系统 `/Config` 分开：
    /// 这是**用户**偏好）。手改也生效，坏行跳过。
    fn path() -> String {
        let user = std::env::var("USER").unwrap_or_else(|_| "root".to_string());
        let home = libconfig::account_or_default(&user).home;
        format!("{}/.config/terminal/settings.conf", home.trim_end_matches('/'))
    }

    fn load() -> Self {
        let mut s = Self::defaults();
        let path = Self::path();
        let Ok(text) = std::fs::read_to_string(&path) else {
            eprintln!("[terminal] settings default (no {path})");
            return s;
        };
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            match (k.trim(), v.trim()) {
                ("font", v) if !v.is_empty() => s.family = v.to_string(),
                ("size", v) => {
                    if let Ok(n) = v.parse::<f32>() {
                        s.size = n.clamp(8.0, 48.0);
                    }
                }
                ("bg" | "background", v) => {
                    if let Some(c) = parse_color(v) {
                        s.bg = c;
                    }
                }
                ("fg" | "foreground", v) => {
                    if let Some(c) = parse_color(v) {
                        s.fg = c;
                    }
                }
                _ => {}
            }
        }
        eprintln!(
            "[terminal] settings loaded path={path} font={} size={} bg=0x{:06x}",
            s.family, s.size, s.bg
        );
        s
    }

    fn save(&self) -> bool {
        let path = Self::path();
        if let Some(dir) = std::path::Path::new(&path).parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let body = format!(
            "# terminal 外观设置（设置面板写入，手工改也生效）\nfont = {}\nsize = {}\nbg = 0x{:06x}\nfg = 0x{:06x}\n",
            self.family, self.size, self.bg, self.fg
        );
        match std::fs::write(&path, body) {
            Ok(_) => {
                eprintln!(
                    "[terminal] settings saved path={path} font={} size={} bg=0x{:06x}",
                    self.family, self.size, self.bg
                );
                true
            }
            Err(e) => {
                eprintln!("[terminal] settings save failed path={path}: {e}");
                false
            }
        }
    }

    fn bg_name(&self) -> &'static str {
        BGS.iter()
            .find(|(_, bg, _)| *bg == self.bg)
            .map(|(n, _, _)| *n)
            .unwrap_or("自定义")
    }
}

struct Tab {
    title: String,
    sess: Session,
}

/// 外观设置面板：**样式全部在 `src/view.oui` 里声明**（ObjectUI DSL），
/// 这里只把 `.oui` 编译成 view 函数。Rust 侧不再手写面板的 div/bg/rounded。
mod view {
    // 生成的 view 函数签名是 `BridgeRef<PanelCtl>` / `BridgeRef<ShellCtl>`
    // / `BridgeRef<CtxCtl>`（控制器实体），模块作用域里要能解析这三个名字。
    use super::{CtxCtl, PanelCtl, ShellCtl};

    // `dsl!` 会生成文件里**所有** component 的 view 函数（component = 只做存在性校验），
    // 所以整个文件只调用一次。
    objectui_codegen::dsl!(include = "src/view.oui", component = TermSettings);
}

/// `0xrrggbb` → Rgba（`.oui` 里动态配色用；字面量颜色写不了运行期值）。
fn rgba_of(hex: u32) -> gpui::Rgba {
    gpui::Rgba {
        r: ((hex >> 16) & 0xff) as f32 / 255.0,
        g: ((hex >> 8) & 0xff) as f32 / 255.0,
        b: (hex & 0xff) as f32 / 255.0,
        a: 1.0,
    }
}

/// 窗口外壳（根背景 + 标签栏）的控制器。
///
/// 和 `PanelCtl` 同样的理由：`.oui` 视图不能读正在渲染的 `Term`。
/// 字符网格由 Rust 逐格定位（DSL 表达不了任意像素偏移），通过 slot 注入；
/// 设置面板也是注入的（它自己又是一个 `.oui` 组件）。
#[objectui_codegen::bridge]
struct ShellCtl {
    term: gpui::WeakEntity<Term>,
    titles: Vec<String>,
    active: u32,
    panel_open: bool,
    bg: u32,
    fg: u32,
}

/// render 前从 `Term` 拍下来的外壳数据。
struct ShellSnap {
    titles: Vec<String>,
    active: u32,
    panel_open: bool,
    bg: u32,
    fg: u32,
}

impl ShellCtl {
    fn new(term: gpui::WeakEntity<Term>) -> Self {
        ShellCtl {
            term,
            titles: Vec::new(),
            active: 0,
            panel_open: false,
            bg: C_BG,
            fg: C_TEXT,
        }
    }

    fn apply(&mut self, s: ShellSnap, cx: &mut Context<Self>) {
        let same = self.titles == s.titles
            && self.active == s.active
            && self.panel_open == s.panel_open
            && self.bg == s.bg
            && self.fg == s.fg;
        if same {
            return;
        }
        self.titles = s.titles;
        self.active = s.active;
        self.panel_open = s.panel_open;
        self.bg = s.bg;
        self.fg = s.fg;
        cx.notify();
    }

    fn act(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Term, &mut Context<Term>)) {
        if let Some(t) = self.term.upgrade() {
            t.update(&mut *cx, |t, cx| {
                f(t, cx);
                cx.notify();
            });
            kick_frames(2);
        }
    }
}

#[objectui_codegen::bridge]
impl ShellCtl {
    /// 标签下标（`for` 的数据源）。
    #[property(get)]
    fn tab_ids(&self) -> Vec<u32> {
        (0..self.titles.len() as u32).collect()
    }

    fn tab_title(&self, i: u32) -> String {
        self.titles
            .get(i as usize)
            .cloned()
            .unwrap_or_default()
    }

    /// 标签栏图标（Material Icons 码位）：标签用终端图标，右侧动作按钮用
    /// 「+ / 齿轮」，标签的关闭按钮用 ×。
    fn icon_term(&self) -> String {
        "\u{eb8e}".to_string() // terminal
    }

    fn icon_add(&self) -> String {
        "\u{e145}".to_string() // add
    }

    fn icon_settings(&self) -> String {
        "\u{e8b8}".to_string() // settings
    }

    fn icon_close(&self) -> String {
        "\u{e5cd}".to_string() // close
    }

    #[property(get)]
    fn active(&self) -> u32 {
        self.active
    }

    #[property(get)]
    fn panel_open(&self) -> bool {
        self.panel_open
    }

    /// 内容区背景（可配置，所以走动态色而非字面量）。
    fn bg_color(&self) -> gpui::Rgba {
        rgba_of(self.bg)
    }

    fn fg_color(&self) -> gpui::Rgba {
        rgba_of(self.fg)
    }

    #[invokable]
    fn select_tab(&mut self, i: u32, cx: &mut Context<Self>) {
        self.act(cx, move |t, _cx| {
            if (i as usize) < t.tabs.len() {
                t.active = i as usize;
                t.scroll = 0;
                eprintln!("[terminal] tab {}", i + 1);
            }
        });
    }

    #[invokable]
    fn close_tab(&mut self, i: u32, cx: &mut Context<Self>) {
        self.act(cx, move |t, _cx| t.close_tab(i as usize));
    }

    #[invokable]
    fn new_tab(&mut self, cx: &mut Context<Self>) {
        self.act(cx, |t, _cx| t.new_tab());
    }

    #[invokable]
    fn toggle_panel(&mut self, cx: &mut Context<Self>) {
        self.act(cx, |t, _cx| {
            t.panel = !t.panel;
            t.panel_kind = 0;
        });
    }
}

/// 右键菜单（复制 / 剪切 / 粘贴）的控制器。
///
/// 和面板同样的理由：`.oui` 视图不能读正在渲染的 `Term`，所以菜单的位置
/// 与「有没有选区可复制」推给这个小控制器，点击动作再转回 `Term`。
/// 复制走 `selection_text()` → 系统剪贴板，剪切 = 复制 + 清选区，
/// 粘贴复用 `paste_from_clipboard()`（回包在 `poll()` 里落进 pty）。
#[objectui_codegen::bridge]
struct CtxCtl {
    term: gpui::WeakEntity<Term>,
    open: bool,
    x: f32,
    y: f32,
    can_copy: bool,
}

struct CtxSnap {
    open: bool,
    x: f32,
    y: f32,
    can_copy: bool,
}

impl CtxCtl {
    fn new(term: gpui::WeakEntity<Term>) -> Self {
        CtxCtl {
            term,
            open: false,
            x: 0.0,
            y: 0.0,
            can_copy: false,
        }
    }

    fn apply(&mut self, s: CtxSnap, cx: &mut Context<Self>) {
        let same = self.open == s.open
            && self.x == s.x
            && self.y == s.y
            && self.can_copy == s.can_copy;
        if same {
            return;
        }
        self.open = s.open;
        self.x = s.x;
        self.y = s.y;
        self.can_copy = s.can_copy;
        cx.notify();
    }

    fn act(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Term, &mut Context<Term>)) {
        if let Some(t) = self.term.upgrade() {
            t.update(&mut *cx, |t, cx| {
                f(t, cx);
                t.menu = None;
                cx.notify();
            });
            kick_frames(2);
        }
    }
}

#[objectui_codegen::bridge]
impl CtxCtl {
    /// 菜单是否展开（`.oui` 里用 `if ctl.menu_open` 包住整个组件）。
    #[property(get)]
    fn menu_open(&self) -> bool {
        self.open
    }

    /// 菜单左上角（窗口坐标，render 前已按窗口大小夹紧）。
    #[property(get)]
    fn menu_x(&self) -> f32 {
        self.x
    }

    #[property(get)]
    fn menu_y(&self) -> f32 {
        self.y
    }

    /// 有选区时「复制 / 剪切」才是可用的深色，否则灰掉。
    #[property(get)]
    fn can_copy(&self) -> bool {
        self.can_copy
    }

    // 右键菜单条目图标（Material Icons 码位，与工具栏/标签栏同一套字体）。
    fn icon_copy(&self) -> String {
        "\u{e14d}".to_string() // content_copy
    }

    fn icon_cut(&self) -> String {
        "\u{e14e}".to_string() // content_cut
    }

    fn icon_paste(&self) -> String {
        "\u{e14f}".to_string() // content_paste
    }

    #[invokable]
    fn copy(&mut self, cx: &mut Context<Self>) {
        self.act(cx, |t, _cx| t.copy_selection());
    }

    #[invokable]
    fn cut(&mut self, cx: &mut Context<Self>) {
        self.act(cx, |t, _cx| {
            if let Some(text) = t.selection_text() {
                FormaPlatform::clipboard_set(&text);
                t.sel = None;
                eprintln!("[terminal] clip cut {} bytes", text.len());
            } else {
                eprintln!("[terminal] clip cut skipped (no selection)");
            }
        });
    }

    #[invokable]
    fn paste(&mut self, cx: &mut Context<Self>) {
        self.act(cx, |t, _cx| t.paste_from_clipboard());
    }

    /// 点菜单外面一下：只收起，不做动作（`act` 里的 `t.menu = None` 负责收）。
    #[invokable]
    fn close(&mut self, cx: &mut Context<Self>) {
        self.act(cx, |_t, _cx| {});
    }
}

struct Term {
    tabs: Vec<Tab>,
    active: usize,
    /// 向上滚动的历史行数（0 = 贴底）。
    scroll: usize,
    cols: usize,
    rows: usize,
    /// 派生自 `set`：格宽/格高（像素）。
    cell_w: f32,
    cell_h: f32,
    set: Settings,
    /// 文本栈能提供的家族名（来自 /System/fonts，启动时枚举）。
    fonts: Vec<String>,
    /// 设置面板是否展开。
    panel: bool,
    /// 面板里展开的下拉列表（0 无 / 1 字体 / 2 字号 / 3 背景）。
    panel_kind: u32,
    /// 上次切换下拉的时刻（去抖重复的 mouse-down 事件）。
    last_toggle_ms: u64,
    /// 上次保存后的提示（"已保存" 显示 ~2s）。
    saved_at: u64,
    /// 原始键盘字节队列（sink 写入，poll 取出）。
    keys: Rc<RefCell<Vec<u8>>>,
    /// 上次读 pty 的时刻：轮询按 ~12ms 节流，别每个 tick 都 syscall。
    last_poll: u64,
    /// 面板控制器实体：`.oui` 视图读它，不读 Term 本身。
    ctl: Entity<PanelCtl>,
    /// 外壳控制器实体（根背景 + 标签栏）。
    sctl: Entity<ShellCtl>,
    /// 右键菜单控制器实体（复制 / 剪切 / 粘贴）。
    mctl: Entity<CtxCtl>,
    /// 右键菜单的左上角（窗口坐标）；None = 菜单收起。
    menu: Option<(f32, f32)>,
    /// 鼠标文本选择（绝对行号 + 列，含 scrollback）。None = 没有选中。
    sel: Option<Sel>,
    /// 正在拖动扩展选区（按下后未松开）。
    sel_drag: bool,
    /// 已发出剪贴板读取请求、还没等到回包（回包后粘进 pty）。
    clip_waiting: bool,
    /// 上一帧看到的窗口内容尺寸（像素）。窗口 resize 后格网按它重算，
    /// 终端跟着窗口长（同 Windows 控制台 / macOS Terminal）。
    vp_w: f32,
    vp_h: f32,
}

/// 一段文本选区：按 (绝对行, 列) 归一化成"左上 → 右下"。
///
/// 行号是**绝对行**（`渲染行 + scroll`），这样滚动时选区跟着文字走，
/// 与 Windows 控制台、macOS Terminal 的行为一致。
#[derive(Clone, Copy, Debug)]
struct Sel {
    a_row: usize,
    a_col: usize,
    b_row: usize,
    b_col: usize,
}

impl Sel {
    /// 归一：返回 ((起行,起列),(止行,止列))，起 <= 止。
    fn norm(&self) -> ((usize, usize), (usize, usize)) {
        if (self.a_row, self.a_col) <= (self.b_row, self.b_col) {
            ((self.a_row, self.a_col), (self.b_row, self.b_col))
        } else {
            ((self.b_row, self.b_col), (self.a_row, self.a_col))
        }
    }

    /// 某个格子是否落在选区里：按在已有选区上按下 = 开始拖放（§6.13），
    /// 和浏览器/Windows 控制台"拖选中的文字"同一手感。
    fn contains(&self, row: usize, col: usize) -> bool {
        let ((r0, c0), (r1, c1)) = self.norm();
        if row < r0 || row > r1 {
            return false;
        }
        let x0 = if row == r0 { c0 } else { 0 };
        let x1 = if row == r1 { c1 } else { usize::MAX };
        col >= x0 && col <= x1
    }

    /// 第 `row` 行被选中的列区间 `[x0, x1)`（不含）为空则 None。
    fn cols_on(&self, row: usize, cols: usize) -> Option<(usize, usize)> {        let ((r0, c0), (r1, c1)) = self.norm();
        if row < r0 || row > r1 {
            return None;
        }
        let x0 = if row == r0 { c0 } else { 0 };
        let x1 = if row == r1 { c1 } else { cols };
        if x1 <= x0 {
            // 末行的结束列是"不含"，行尾点一下的 c1==cols 时整行仍算选中。
            if row < r1 {
                return Some((x0.min(cols), cols));
            }
            return None;
        }
        Some((x0.min(cols), x1.min(cols)))
    }
}

/// 外观设置面板的控制器（独立实体）。
///
/// 为什么不能直接把 `Term` 交给 `.oui` 视图：`render` 是在 Term 被独占
/// 借用的状态下跑的，视图里 `ctl.read(cx)` 再读一次同一个实体就是
/// double lease，gpui 会直接 panic（`cannot read … while it is already
/// being updated`）。所以 render 前把面板要显示的数据拍成快照推给这个
/// 控制器，视图只读它；动作再转回 Term。
#[objectui_codegen::bridge]
struct PanelCtl {
    term: gpui::WeakEntity<Term>,
    fonts: Vec<String>,
    font_sel: u32,
    /// 字号档下标（0..SIZES.len()），列表栏数据源。
    size_ids: Vec<u32>,
    size_sel: u32,
    size_label: String,
    /// 背景预设下标（0..BGS.len()）。
    bg_ids: Vec<u32>,
    bg_sel: u32,
    bg_label: String,
    save_text: String,
    /// 当前展开的下拉列表：0 无 / 1 字体 / 2 字号 / 3 背景。
    open: u32,
}

/// render 前从 `Term` 拍下来的面板数据。
struct PanelSnap {
    fonts: Vec<String>,
    font_sel: u32,
    size_sel: u32,
    size_label: String,
    bg_sel: u32,
    bg_label: String,
    save_text: String,
    open: u32,
}

impl PanelCtl {
    fn new(term: gpui::WeakEntity<Term>) -> Self {
        PanelCtl {
            term,
            fonts: Vec::new(),
            font_sel: 0,
            size_ids: (0..SIZES.len() as u32).collect(),
            size_sel: 0,
            size_label: String::new(),
            bg_ids: (0..BGS.len() as u32).collect(),
            bg_sel: 0,
            bg_label: String::new(),
            save_text: "保存".to_string(),
            open: 0,
        }
    }

    /// 快照推进来：有变化才 notify（否则每帧都白排一次渲染）。
    fn apply(&mut self, s: PanelSnap, cx: &mut Context<Self>) {
        let same = self.fonts == s.fonts
            && self.font_sel == s.font_sel
            && self.size_sel == s.size_sel
            && self.size_label == s.size_label
            && self.bg_sel == s.bg_sel
            && self.bg_label == s.bg_label
            && self.save_text == s.save_text
            && self.open == s.open;
        if same {
            return;
        }
        self.fonts = s.fonts;
        self.font_sel = s.font_sel;
        self.size_sel = s.size_sel;
        self.size_label = s.size_label;
        self.bg_sel = s.bg_sel;
        self.bg_label = s.bg_label;
        self.save_text = s.save_text;
        self.open = s.open;
        cx.notify();
    }

    /// 动作转发给真正的 `Term` 实体（面板关着也不影响：Term 一定还在）。
    fn act(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Term, &mut Context<Term>)) {
        if let Some(t) = self.term.upgrade() {
            t.update(&mut *cx, |t, cx| {
                f(t, cx);
                cx.notify();
            });
        }
    }

    /// 下拉开关：点已展开的那一项再点一次就收起。
    ///
    /// 去抖：HID 注入/合成器转发偶尔会把一次按下变成两条 mouse-down，
    /// 双击语义会把"开"立刻又"关"掉（表现为点了没反应）。同一目标 90ms
    /// 内的第二下直接丢弃——人手不可能比这更快，而重复事件必然更近。
    fn toggle(&mut self, cx: &mut Context<Self>, kind: u32) {
        self.act(cx, move |t, _cx| {
            let now = now_ms();
            let dt = now.saturating_sub(t.last_toggle_ms);
            if dt < 90 {
                return;
            }
            t.last_toggle_ms = now;
            t.panel_kind = if t.panel_kind == kind { 0 } else { kind };
        });
        kick_frames(2);
    }
}

fn now_ms() -> u64 {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    if ts.tv_sec < 0 {
        return 0;
    }
    ts.tv_sec as u64 * 1000 + (ts.tv_nsec as u64) / 1_000_000
}

impl Term {
    fn new(keys: Rc<RefCell<Vec<u8>>>, cx: &mut Context<Self>) -> Self {
        let mut set = Settings::load();
        // 文本栈在启动时已经把 /System/fonts 全装进 fontdb，这里只要名字。
        // `all_font_names()` 会把 gpui 的 fallback 栈（Arial/Helvetica/Ubuntu…）
        // 一起列出来，那些家族在 Forma 上根本不存在：一律解析成 FontId(0)。
        // 判据就用这个——解析结果不是 Lilex 的才留着（Lilex 本身特判保留）。
        let ts = cx.text_system();
        let base_id = ts.resolve_font(&gpui::font("Lilex"));
        let fonts: Vec<String> = ts
            .all_font_names()
            .into_iter()
            .filter(|n| {
                n == "Lilex" || (n != ".SystemUIFont" && ts.resolve_font(&gpui::font(n.clone())) != base_id)
            })
            .collect();
        if !fonts.iter().any(|f| *f == set.family) {
            if let Some(first) = fonts.first() {
                eprintln!(
                    "[terminal] configured font {:?} not available, fallback to {first:?}",
                    set.family
                );
                set.family = first.clone();
            }
        }
        let (cell_w, cell_h, cols, rows) = Self::metrics(cx, &set, WIN_W as f32, WIN_H as f32);
        let weak = cx.weak_entity();
        let ctl = cx.new(|_| PanelCtl::new(weak.clone()));
        let sctl = cx.new(|_| ShellCtl::new(weak.clone()));
        let mctl = cx.new(|_| CtxCtl::new(weak));
        let mut t = Term {
            tabs: Vec::new(),
            active: 0,
            scroll: 0,
            cols,
            rows,
            cell_w,
            cell_h,
            set,
            fonts,
            panel: false,
            panel_kind: 0,
            last_toggle_ms: 0,
            saved_at: 0,
            keys,
            last_poll: 0,
            ctl,
            sctl,
            mctl,
            menu: None,
            sel: None,
            sel_drag: false,
            clip_waiting: false,
            vp_w: WIN_W as f32,
            vp_h: WIN_H as f32,
        };
        // 串口是多个进程共用的行通道，长行偶尔会被别的进程的 eprintln
        // 插进中间（"字体表里没有 XX" 的假失败就是这么来的）。同一行连打三次、
        // 每次一行，至少一次能整行落地；用例侧只认格式完整的那些行。
        for _ in 0..3 {
            eprintln!(
                "[terminal] fonts={:?} grid={}x{} cell={:.1}x{:.1}",
                t.fonts, cols, rows, cell_w, cell_h
            );
        }
        t.new_tab();
        t
    }

    /// 字号/字体 → 格网。行高按字号比例、格宽按真实字形步进（`M` 的 advance），
    /// 换字体不会出现"字比格子窄/宽"的错位。
    fn metrics(cx: &Context<Self>, set: &Settings, vw: f32, vh: f32) -> (f32, f32, usize, usize) {
        let ts = cx.text_system();
        let fid = ts.resolve_font(&gpui::font(set.family.clone()));
        let adv = ts.layout_width(fid, px(set.size), 'M').as_f32();
        let cell_w = adv.round().max(4.0);
        let cell_h = (set.size * LINE_RATIO).round().max(8.0);
        let cols = ((vw - PAD as f32 * 2.0) / cell_w).floor().max(1.0) as usize;
        let rows = ((vh - (TAB_H + PAD * 2) as f32) / cell_h).floor().max(1.0) as usize;
        (cell_w, cell_h, cols, rows)
    }

    /// 设置变了：重算格网并让每个 pty 跟着改 winsize（不改的话 shell 按旧宽度换行）。
    fn apply(&mut self, cx: &mut Context<Self>) {
        let (cw, ch, cols, rows) = Self::metrics(cx, &self.set, self.vp_w, self.vp_h);
        self.cell_w = cw;
        self.cell_h = ch;
        self.cols = cols;
        self.rows = rows;
        for t in self.tabs.iter_mut() {
            t.sess.resize(cols, rows);
        }
        self.scroll = 0;
        // 换字体/字号会让**每一行**的格宽变，整窗布局都变了；换底色更是整窗
        // 像素都变。这些变化量远超"面板那块"的 damage 面积，而客户端缓冲里
        // 没报 damage 的像素还是旧布局——合成器按整窗采样，就会把旧像素原样
        // 上屏（用户看到的"新界面只在面板下面一小块出现，其他还是旧的"）。
        // 所以这里显式要求整窗重画。
        objectui_forma::FormaPlatform::request_full_repaint();
        kick_frames(2);
        cx.notify();
        eprintln!(
            "[terminal] settings font={} size={} bg=0x{:06x} cell={:.0}x{:.0} grid={}x{}",
            self.set.family, self.set.size, self.set.bg, cw, ch, cols, rows
        );
    }

    /// 窗口尺寸变了：格网重算 + 每个 pty 改 winsize（不重画就只是"框架动、
    /// 内容不动"，那正是用户报的毛病）。
    fn refit(&mut self, cx: &mut Context<Self>, vw: f32, vh: f32) {
        if (vw - self.vp_w).abs() < 0.5 && (vh - self.vp_h).abs() < 0.5 {
            return;
        }
        self.vp_w = vw;
        self.vp_h = vh;
        let (cw, ch, cols, rows) = Self::metrics(cx, &self.set, vw, vh);
        self.cell_w = cw;
        self.cell_h = ch;
        if cols != self.cols || rows != self.rows {
            self.cols = cols;
            self.rows = rows;
            for t in self.tabs.iter_mut() {
                t.sess.resize(cols, rows);
            }
        }
        // 尺寸变了：整块重排重画（选区/回滚保持）。窗口 resize 时平台层已经
        // 会因缓冲重建整窗重画；但"只变格数、缓冲不变"的情况（高度取整后
        // 仍在同一块缓冲里）需要显式整窗重画。
        objectui_forma::FormaPlatform::request_full_repaint();
        kick_frames(2);
        cx.notify();
    }

    fn bump_size(&mut self, cx: &mut Context<Self>, dir: i32) {
        let cur = self.set.size;
        let i = SIZES.iter().position(|s| (s - cur).abs() < 0.01).unwrap_or(2) as i32 + dir;
        let i = i.clamp(0, SIZES.len() as i32 - 1) as usize;
        if (SIZES[i] - cur).abs() < 0.01 {
            return;
        }
        self.set.size = SIZES[i];
        self.apply(cx);
    }

    fn bump_bg(&mut self, cx: &mut Context<Self>, dir: i32) {
        let n = BGS.len() as i32;
        let i = BGS.iter().position(|(_, bg, _)| *bg == self.set.bg).unwrap_or(0) as i32;
        let i = ((i + dir) % n + n) % n;
        self.select_bg(cx, i as usize);
    }

    /// 按字体下标换家族（列表栏点选 / `-`/`+` 循环共用）。
    fn select_font(&mut self, cx: &mut Context<Self>, i: usize) {
        let Some(f) = self.fonts.get(i).cloned() else {
            return;
        };
        if f == self.set.family {
            return;
        }
        self.set.family = f;
        self.apply(cx);
    }

    fn bump_font(&mut self, cx: &mut Context<Self>, dir: i32) {
        let n = self.fonts.len() as i32;
        if n == 0 {
            return;
        }
        let cur = self
            .fonts
            .iter()
            .position(|f| *f == self.set.family)
            .unwrap_or(0) as i32;
        let i = ((cur + dir) % n + n) % n;
        self.select_font(cx, i as usize);
    }

    /// 按字号档下标设置（列表栏点选 / `-`/`+` 共用）。
    fn select_size(&mut self, cx: &mut Context<Self>, i: usize) {
        let Some(s) = SIZES.get(i).copied() else {
            return;
        };
        if (s - self.set.size).abs() < 0.01 {
            return;
        }
        self.set.size = s;
        self.apply(cx);
    }

    /// 按背景预设下标设置（列表栏点选 / `-`/`+` 共用）。
    fn select_bg(&mut self, cx: &mut Context<Self>, i: usize) {
        let Some((_, bg, fg)) = BGS.get(i).copied() else {
            return;
        };
        if bg == self.set.bg {
            return;
        }
        self.set.bg = bg;
        self.set.fg = fg;
        // 配色不影响格网，但走同一条 apply：统一打日志、清滚动、重排。
        self.apply(cx);
    }

    fn save_settings(&mut self) {
        self.saved_at = now_ms();
        self.set.save();
    }

    fn new_tab(&mut self) {
        let n = self.tabs.len() + 1;
        match Session::spawn(self.cols, self.rows, &format!("pts{n}")) {
            Some(s) => {
                self.tabs.push(Tab {
                    title: format!("终端 {n}"),
                    sess: s,
                });
                self.active = self.tabs.len() - 1;
                self.scroll = 0;
                eprintln!("[terminal] tab open n={}", self.tabs.len());
                eprintln!("[terminal] spawn ok");
            }
            None => eprintln!("[terminal] session spawn failed"),
        }
    }

    fn close_tab(&mut self, i: usize) {
        if i >= self.tabs.len() || self.tabs.len() <= 1 {
            return;
        }
        self.tabs[i].sess.close();
        self.tabs.remove(i);
        if self.active >= self.tabs.len() {
            self.active = self.tabs.len() - 1;
        }
        self.scroll = 0;
    }

    fn poll(&mut self) -> bool {
        let pending = {
            let mut q = self.keys.borrow_mut();
            if q.is_empty() {
                None
            } else {
                Some(core::mem::take(&mut *q))
            }
        };
        if let Some(bytes) = pending {
            self.input(&bytes);
        }
        // Ctrl+Shift+V 是异步的：GET 的回复走事件通道，等到这里才落到 pty。
        if self.clip_waiting {
            if let Some(text) = FormaPlatform::clipboard_take() {
                self.clip_waiting = false;
                eprintln!("[terminal] clip paste got {} bytes", text.len());
                // 终端里换行必须是 CR：LF 在 cooked 模式下只换行不回行首，
                // 粘多行命令会错位（Windows 控制台同样转 CR）。按 String 走，
                // 中文按 UTF-8 原样进 pty。
                let mut s = String::with_capacity(text.len() + 2);
                for ch in text.chars() {
                    match ch {
                        '\n' => s.push('\r'),
                        '\r' => {}
                        c => s.push(c),
                    }
                }
                self.input(&s.into_bytes());
            }
        }
        let mut changed = false;
        for t in self.tabs.iter_mut() {
            if t.sess.pump() {
                changed = true;
            }
        }
        changed
    }

    /// 选区文本：逐行取格子字符，行尾空白裁掉（终端复制的老规矩：
    /// 命令行末尾的空格不该跟着走），行间用 `\n`。
    fn selection_text(&self) -> Option<String> {
        let sel = self.sel?;
        let tab = self.tabs.get(self.active)?;
        let ((r0, _), (r1, _)) = sel.norm();
        let mut out = String::new();
        for row in r0..=r1 {
            let Some((x0, x1)) = sel.cols_on(row, self.cols) else { continue };
            let mut line = String::new();
            for x in x0..x1 {
                let c = tab.sess.vt.cell_scrolled(x, row);
                if c.ch != '\0' {
                    line.push(c.ch);
                }
            }
            while line.ends_with(' ') {
                line.pop();
            }
            out.push_str(&line);
            if row != r1 {
                out.push('\n');
            }
        }
        if out.is_empty() {
            None
        } else {
            Some(out)
        }
    }

    /// Ctrl+Shift+C：把选区文本写进系统剪贴板。
    fn copy_selection(&mut self) {
        match self.selection_text() {
            Some(text) => {
                FormaPlatform::clipboard_set(&text);
                // 一次用户动作一行日志：验收要能从串口看到"复制到了几个字节"。
                eprintln!("[terminal] clip copy {} bytes", text.len());
            }
            None => eprintln!("[terminal] clip copy skipped (no selection)"),
        }
    }

    /// Ctrl+Shift+V：向服务端要剪贴板内容，回包在下一轮 poll 里落进 pty。
    fn paste_from_clipboard(&mut self) {
        FormaPlatform::clipboard_request();
        self.clip_waiting = true;
        eprintln!("[terminal] clip paste requested");
    }

    /// 右键：在鼠标位置弹出菜单。位置夹到窗口内（菜单 132×96，别出去）。
    fn open_menu(&mut self, x: f32, y: f32, cx: &mut Context<Self>) {
        let w = 132.0;
        let h = 96.0;
        let mx = x.min(self.vp_w - w - 4.0).max(4.0);
        let my = y.min(self.vp_h - h - 4.0).max(4.0);
        self.menu = Some((mx, my));
        // 右键不该把「正在拖的选区」留在半截状态。
        self.sel_drag = false;
        eprintln!("[terminal] ctx menu open at {:.0},{:.0}", mx, my);
        kick_frames(2);
        cx.notify();
    }

    /// 鼠标位置 → (绝对行, 列)。行号加当前回滚偏移，选中的始终是那段文字本身。
    fn pos_to_cell(&self, x: f32, y: f32) -> (usize, usize) {
        let cx = ((x - PAD as f32) / self.cell_w).floor();
        let cy = ((y - (TAB_H + PAD) as f32) / self.cell_h).floor();
        let col = cx.max(0.0) as usize;
        let row = cy.max(0.0) as usize + self.scroll;
        (row, col.min(self.cols.saturating_sub(1)))
    }

    fn input(&mut self, bytes: &[u8]) {
        let mut bytes: &[u8] = bytes;
        // Ctrl+Shift+C / Ctrl+Shift+V：控制台式复制粘贴。
        //
        // 内核键盘解码把 Ctrl+Shift+字母 编成 CSI-u（`ESC [ 067 ; 6 u`，
        // 6 = Ctrl+Shift），跟 Ctrl+C 的 0x03 是**不同**的字节序列——所以
        // 按序列认。不能只靠"0x03 + 查修饰键状态"：compd 并没有把修饰键
        // 状态投给客户端，那条路永远是 false。
        //
        // 同一批字节里可能混着别的键（快速的打字 + 快捷键），所以逐字节
        // 扫，命中就把这 8 字节摘掉，剩下的照常写给 pty。
        let mut rest = Vec::with_capacity(bytes.len());
        let mut acted = false;
        let mut i = 0usize;
        while i < bytes.len() {
            // 形态 `ESC [ <码点:3 位十进制> ; 6 u`。码点是 chars 的 ASCII 值，
            // 即 Ctrl+Shift+C -> 'c'(099)、Ctrl+Shift+V -> 'v'(118)；大写
            // （'C'=067 / 'V'=086）也认，键盘行状态不稳时两种都可能出现。
            if i + 8 <= bytes.len()
                && bytes[i] == 0x1b
                && bytes[i + 1] == b'['
                && bytes[i + 5] == b';'
                && bytes[i + 6] == b'6'
                && bytes[i + 7] == b'u'
            {
                let cp = bytes[i + 2..i + 5]
                    .iter()
                    .try_fold(0u32, |acc, &b| {
                        if b.is_ascii_digit() {
                            Some(acc * 10 + (b - b'0') as u32)
                        } else {
                            None
                        }
                    })
                    .unwrap_or(0);
                match cp {
                    99 | 67 => {
                        self.copy_selection();
                        i += 8;
                        acted = true;
                        continue;
                    }
                    118 | 86 => {
                        self.paste_from_clipboard();
                        i += 8;
                        acted = true;
                        continue;
                    }
                    // 剪切：终端内容只读，没有可删掉的正文，"剪切"落到"复制并
                    // 收起选区"（同 Windows Terminal 对 Ctrl+Shift+X 的处理）。
                    120 | 88 => {
                        self.copy_selection();
                        self.sel = None;
                        self.sel_drag = false;
                        i += 8;
                        acted = true;
                        continue;
                    }
                    _ => {}
                }
            }
            rest.push(bytes[i]);
            i += 1;
        }
        if acted {
            if rest.is_empty() {
                return;
            }
            bytes = &rest;
        }
        // 兜底：万一修饰键状态真的被投下来了，0x03/0x16 + Shift 也认。
        let mods = objectui_forma::FormaPlatform::current_modifiers();
        if mods.control && mods.shift {
            if bytes == b"\x03" {
                self.copy_selection();
                return;
            }
            if bytes == b"\x16" {
                self.paste_from_clipboard();
                return;
            }
        }
        // 滚动缓冲：Shift+PageUp / Shift+PageDown。
        if bytes == b"\x1b[5;2~" {
            let h = self
                .tabs
                .get(self.active)
                .map(|t| t.sess.vt.history_len())
                .unwrap_or(0);
            self.scroll = (self.scroll + self.rows).min(h);
            return;
        }
        if bytes == b"\x1b[6;2~" {
            self.scroll = self.scroll.saturating_sub(self.rows);
            return;
        }
        if self.scroll != 0 {
            self.scroll = 0;
        }
        if let Some(t) = self.tabs.get_mut(self.active) {
            for &b in bytes {
                t.sess.input_byte(b);
            }
        }
    }
}

/// 按选区把一行里的 run 切开：选中的那一段换成选中底色/字色。
///
/// 与 `split_for_cursor` 同一套"按格切 run"的办法（run 里一格一个字），
/// 唯一差别是光标是 1 格、选区是 [x0,x1) 一段。
fn split_for_selection(
    runs: Vec<(usize, String, u32, u32, usize, bool)>,
    cols: Option<(usize, usize)>,
    sel_bg: u32,
    sel_fg: u32,
) -> Vec<(usize, String, u32, u32, usize, bool)> {
    let Some((x0, x1)) = cols else {
        return runs;
    };
    let mut out: Vec<(usize, String, u32, u32, usize, bool)> = Vec::with_capacity(runs.len() + 2);
    for (col, s, fg, bg, cells, is_cursor) in runs {
        if is_cursor {
            // 光标格已经有自己的反白，别再叠一层选区色。
            out.push((col, s, fg, bg, cells, is_cursor));
            continue;
        }
        let start = col.max(x0);
        let end = (col + cells).min(x1);
        if end <= start {
            out.push((col, s, fg, bg, cells, is_cursor));
            continue;
        }
        if start > col {
            let head: String = s.chars().take(start - col).collect();
            out.push((col, head, fg, bg, start - col, false));
        }
        let mid_len = end - start;
        let mid: String = s.chars().skip(start - col).take(mid_len).collect();
        out.push((start, mid, sel_fg, sel_bg, mid_len, false));
        if end < col + cells {
            let tail: String = s.chars().skip(end - col).collect();
            out.push((end, tail, fg, bg, col + cells - end, false));
        }
    }
    out
}

fn cell_fg(c: &Cell, def: u32) -> u32 {
    if c.fg == COL_DEFAULT_FG {
        def
    } else {
        c.fg & 0x00ff_ffff
    }
}

fn cell_bg(c: &Cell, def: u32) -> u32 {
    if c.bg == COL_DEFAULT_BG {
        def
    } else {
        c.bg & 0x00ff_ffff
    }
}

/// 一行 → 若干色段 run：相邻同色同属性的格子合并成一个文本节点。
///
/// 每个 run 都带**起始列**和**占几个格**：渲染时按 `col * cell_w` 定位、
/// 按 `cells * cell_w` 给宽。终端是固定网格，不能让字形 advance 决定位置
/// ——那样中英混排会一路累积错位，最后一列还会被裁掉一截。
fn line_runs(
    tab: &Tab,
    y: usize,
    scroll: usize,
    cols: usize,
    fg_def: u32,
    bg_def: u32,
) -> Vec<(usize, String, u32, u32, usize)> {
    let vt = &tab.sess.vt;
    let total = vt.rows;
    let mut runs: Vec<(usize, String, u32, u32, usize)> = Vec::new();
    let mut cur = String::new();
    let mut cur_col = 0usize;
    let mut cur_cells = 0usize;
    let (mut cur_fg, mut cur_bg) = (0u32, 0u32);
    let mut x = 0usize;
    while x < cols {
        let idx = y + scroll;
        let c = if idx < total {
            vt.cell_scrolled(x, idx)
        } else {
            Cell::blank()
        };
        if c.ch == '\0' {
            // 双宽字的第二格占位，跳过（字宽已由前一个字吃满）。
            x += 1;
            continue;
        }
        let wide = x + 1 < cols && vt.cell_scrolled(x + 1, idx).ch == '\0';
        let cells = if wide { 2 } else { 1 };
        let fg = cell_fg(&c, fg_def);
        let bg = cell_bg(&c, bg_def);
        if cur.is_empty() {
            cur_col = x;
            cur_cells = 0;
            cur_fg = fg;
            cur_bg = bg;
        } else if fg != cur_fg || bg != cur_bg {
            runs.push((cur_col, core::mem::take(&mut cur), cur_fg, cur_bg, cur_cells));
            cur_col = x;
            cur_cells = 0;
            cur_fg = fg;
            cur_bg = bg;
        }
        cur.push(c.ch);
        cur_cells += cells;
        x += cells;
    }
    if !cur.is_empty() {
        runs.push((cur_col, cur, cur_fg, cur_bg, cur_cells));
    }
    runs
}

/// 把一行拆成「光标格前后三段」，让块状光标落在真实列上（原来是画在行尾）。
fn split_for_cursor(
    runs: Vec<(usize, String, u32, u32, usize)>,
    cx: usize,
) -> Vec<(usize, String, u32, u32, usize, bool)> {
    let mut out: Vec<(usize, String, u32, u32, usize, bool)> = Vec::new();
    let mut done = false;
    for (col, s, fg, bg, cells) in runs {
        if !done && cx >= col && cx < col + cells {
            let pre = cx - col;
            if pre > 0 {
                let head: String = s.chars().take(pre).collect();
                out.push((col, head, fg, bg, pre, false));
            }
            let ch = s.chars().nth(pre).unwrap_or(' ');
            out.push((cx, ch.to_string(), fg, bg, 1, true));
            let tail: String = s.chars().skip(pre + 1).collect();
            let tail_cells = cells - pre - 1;
            if tail_cells > 0 && !tail.is_empty() {
                out.push((cx + 1, tail, fg, bg, tail_cells, false));
            }
            done = true;
        } else {
            out.push((col, s, fg, bg, cells, false));
        }
    }
    if !done {
        // 光标落在行尾空白处：补一个纯色块。
        out.push((cx, String::new(), 0, 0, 1, true));
    }
    out
}

static FIRST_FRAME: AtomicBool = AtomicBool::new(true);
static ARMED: AtomicBool = AtomicBool::new(false);
/// 设置面板展开状态的上一次取值（只用于打一次诊断日志）。
static LAST_PANEL: AtomicBool = AtomicBool::new(false);
static DUMP_N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
/// 结构变更（面板/列表开合、换字体字号底色）之后补几帧。
///
/// 变结构的那一帧有极大概率排出一张"半新半旧"的布局：taffy 节点池按下标
/// 复用，节点数一变尾部就错位，于是这一帧会看到"面板底下又长出一份终端
/// 正文"这种画面（用户截图里那块重复内容）。下一帧重排就恢复正常，但终端
/// 在空闲时不产出帧，坏帧就一直挂在屏上，直到下一次点击。这里在动作后主动
/// 补两帧，把人眼可能捕捉到的那一帧立刻顶掉。
static EXTRA_FRAMES: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

fn kick_frames(n: u32) {
    EXTRA_FRAMES.fetch_max(n, Ordering::SeqCst);
}

impl Term {
    /// 自续帧钩子：每个 tick 看一眼 pty，有变化才 notify。
    ///
    /// 老写法是"每帧 poll + notify"，于是空闲时也在飞快地重建元素树、编码
    /// 显示列表、把 980×620 整窗重新光栅——终端开着就一直烧 CPU。现在没
    /// 变化就不 notify，gpui 不排渲染，整帧成本为零；自续钩子保证即使
    /// 不渲染也一直在读 pty 输出。
    ///
    /// 只 arm 一次（ARMED）：钩子会自我续接，若每次 render 都 arm 一遍，
    /// tick 会按 2^n 增长。
    fn arm_tick(this: &mut Self, window: &mut Window, cx: &mut Context<Self>) {
        cx.on_next_frame(window, |this, w, cx| {
            let now = now_ms();
            let changed = if now.saturating_sub(this.last_poll) >= 12 {
                this.last_poll = now;
                this.poll()
            } else {
                false
            };
            if changed {
                cx.notify();
            }
            Term::arm_tick(this, w, cx);
        });
    }

    fn arm_tick_once(this: &mut Self, window: &mut Window, cx: &mut Context<Self>) {
        if !ARMED.swap(true, Ordering::SeqCst) {
            Term::arm_tick(this, window, cx);
        }
    }
}

// ── bridge：给 `.oui` 视图喂数据 / 收动作 ──────────────────────────────
//
// 视图里写 `ctl.size_label` / `=> ctl.set_font(i)`；codegen 生成
// `ctl.read(cx).size_label()` 与 `ctl.update(cx, |c, cx| c.set_font(i, cx))`。
// 读的是独立控制器 `PanelCtl`（不是正在渲染的 Term），动作再转给 Term。
#[objectui_codegen::bridge]
impl PanelCtl {
    /// 列表栏的数据源：字体下标（下标是 Copy，`for` 里既能显示又能进回调）。
    #[property(get)]
    fn font_ids(&self) -> Vec<u32> {
        (0..self.fonts.len() as u32).collect()
    }

    /// 当前选中的字体下标（列表栏高亮用）。
    #[property(get)]
    fn font_sel(&self) -> u32 {
        self.font_sel
    }

    fn font_at(&self, i: u32) -> String {
        self.fonts
            .get(i as usize)
            .cloned()
            .unwrap_or_else(|| "?".to_string())
    }

    /// 面板标题前的图标（Material Icons `tune`）。
    fn icon_tune(&self) -> String {
        "\u{e429}".to_string()
    }

    /// 当前字体名（下拉框收起来时显示）。
    #[property(get)]
    fn font_label(&self) -> String {
        self.fonts
            .get(self.font_sel as usize)
            .cloned()
            .unwrap_or_default()
    }

    /// 字号列表栏的数据源（档位下标）。
    #[property(get)]
    fn size_ids(&self) -> Vec<u32> {
        self.size_ids.clone()
    }

    #[property(get)]
    fn size_sel(&self) -> u32 {
        self.size_sel
    }

    fn size_at(&self, i: u32) -> String {
        SIZES
            .get(i as usize)
            .map(|s| format!("{} px", s))
            .unwrap_or_else(|| "?".to_string())
    }

    #[property(get)]
    fn size_label(&self) -> String {
        self.size_label.clone()
    }

    /// 背景列表栏的数据源。
    #[property(get)]
    fn bg_ids(&self) -> Vec<u32> {
        self.bg_ids.clone()
    }

    #[property(get)]
    fn bg_sel(&self) -> u32 {
        self.bg_sel
    }

    fn bg_at(&self, i: u32) -> String {
        BGS.get(i as usize)
            .map(|(n, _, _)| *n)
            .unwrap_or("?")
            .to_string()
    }

    #[property(get)]
    fn bg_label(&self) -> String {
        self.bg_label.clone()
    }

    #[property(get)]
    fn save_text(&self) -> String {
        self.save_text.clone()
    }

    // ── 下拉开关（点当前值那一格）──────────────────────────────
    #[property(get)]
    fn font_open(&self) -> bool {
        self.open == 1
    }

    #[property(get)]
    fn size_open(&self) -> bool {
        self.open == 2
    }

    #[property(get)]
    fn bg_open(&self) -> bool {
        self.open == 3
    }

    #[invokable]
    fn toggle_font(&mut self, cx: &mut Context<Self>) {
        self.toggle(cx, 1);
    }

    #[invokable]
    fn toggle_size(&mut self, cx: &mut Context<Self>) {
        self.toggle(cx, 2);
    }

    #[invokable]
    fn toggle_bg(&mut self, cx: &mut Context<Self>) {
        self.toggle(cx, 3);
    }

    // ── 按钮：逐项循环 ────────────────────────────────────────
    #[invokable]
    fn font_prev(&mut self, cx: &mut Context<Self>) {
        self.act(cx, |t, cx| t.bump_font(cx, -1));
    }

    #[invokable]
    fn font_next(&mut self, cx: &mut Context<Self>) {
        self.act(cx, |t, cx| t.bump_font(cx, 1));
    }

    #[invokable]
    fn size_prev(&mut self, cx: &mut Context<Self>) {
        self.act(cx, |t, cx| t.bump_size(cx, -1));
    }

    #[invokable]
    fn size_next(&mut self, cx: &mut Context<Self>) {
        self.act(cx, |t, cx| t.bump_size(cx, 1));
    }

    #[invokable]
    fn bg_prev(&mut self, cx: &mut Context<Self>) {
        self.act(cx, |t, cx| t.bump_bg(cx, -1));
    }

    #[invokable]
    fn bg_next(&mut self, cx: &mut Context<Self>) {
        self.act(cx, |t, cx| t.bump_bg(cx, 1));
    }

    // ── 列表栏点选：选中后收起下拉 ────────────────────────────
    #[invokable]
    fn set_font(&mut self, i: u32, cx: &mut Context<Self>) {
        self.act(cx, move |t, cx| {
            t.select_font(cx, i as usize);
            t.panel_kind = 0;
        });
    }

    #[invokable]
    fn set_size(&mut self, i: u32, cx: &mut Context<Self>) {
        self.act(cx, move |t, cx| {
            t.select_size(cx, i as usize);
            t.panel_kind = 0;
        });
    }

    #[invokable]
    fn set_bg(&mut self, i: u32, cx: &mut Context<Self>) {
        self.act(cx, move |t, cx| {
            t.select_bg(cx, i as usize);
            t.panel_kind = 0;
        });
    }

    #[invokable]
    fn save(&mut self, cx: &mut Context<Self>) {
        self.act(cx, |t, _cx| t.save_settings());
    }
}

impl Term {
    /// 外壳（根背景 + 标签栏）要显示的数据快照。
    fn shell_snap(&self) -> ShellSnap {
        ShellSnap {
            titles: self.tabs.iter().map(|t| t.title.clone()).collect(),
            active: self.active as u32,
            panel_open: self.panel,
            bg: self.set.bg,
            fg: self.set.fg,
        }
    }

    /// 面板要显示的数据快照（render 里推给 `ctl`）。
    fn panel_snap(&self) -> PanelSnap {
        let size_sel = SIZES
            .iter()
            .position(|s| (s - self.set.size).abs() < 0.01)
            .unwrap_or(2) as u32;
        let bg_sel = BGS
            .iter()
            .position(|(_, bg, _)| *bg == self.set.bg)
            .unwrap_or(0) as u32;
        PanelSnap {
            fonts: self.fonts.clone(),
            font_sel: self.fonts.iter().position(|f| *f == self.set.family).unwrap_or(0) as u32,
            size_sel,
            size_label: format!("{} px", self.set.size),
            bg_sel,
            bg_label: self.set.bg_name().to_string(),
            save_text: if self.saved_at != 0 && now_ms().saturating_sub(self.saved_at) < 2000 {
                "已保存".to_string()
            } else {
                "保存".to_string()
            },
            open: self.panel_kind,
        }
    }
}

impl Render for Term {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if FIRST_FRAME.swap(false, Ordering::SeqCst) {
            window.set_window_title("终端");
            // 任务栏/程序坞那一格的图标（§11.8）：把自己编进来的那份 Papirus
            // 图标发给合成器，外壳就能画图形而不是只有文字。
            FormaPlatform::window_icon_set(ICON_TERMINAL);
            eprintln!(
                "[terminal] first frame t={}ms",
                now_ms().saturating_sub(T0_MS.load(Ordering::Relaxed))
            );
            eprintln!("[terminal] ready");
            eprintln!("TERMINAL READY");
        }
        self.poll();

        // 窗口被拖大/拖小：格网跟着窗口走（on_resize → bounds_changed 已经
        // 把 viewport 更新过，这里直接读）。
        let vp = window.viewport_size();
        self.refit(cx, vp.width.as_f32(), vp.height.as_f32());

        Term::arm_tick_once(self, window, cx);

        // 根背景 + 标签栏都在 src/view.oui 的 TermShell 里（样式一律 .oui）。
        // 这里只准备数据快照与两段注入内容：字符网格（逐格定位只能 Rust 算）
        // 与设置面板（它本身是另一个 .oui 组件）。

        // 外观参数一次性取出来：后面闭包要用，不能再借 self。
        let cell_w = self.cell_w;
        let cell_h = self.cell_h;
        let font_px = self.set.size;
        let family = self.set.family.clone();
        let fg_def = self.set.fg;
        let bg_def = self.set.bg;
        let panel_open = self.panel;
        let menu_open = self.menu.is_some();

        // 字符网格：一屏一块 `CellGrid`（每格字符 + 前景/底色），交给 `TextGrid`
        // 按行 shaping 后一次画完。老做法是每格一个 div：一屏 12000 多个节点，
        // 滚动、缩放、改字号都得整屏重排，这是"鼠标不跟手"的主要来源之一。
        let grid: Option<CellGrid> = self.tabs.get(self.active).map(|tab| {
            let vt = &tab.sess.vt;
            let (cursor_x, cursor_y, cursor_on) = (vt.cx, vt.cy, vt.cursor_visible);
            let mut g = CellGrid::new(
                self.cols as u32,
                self.rows as u32,
                rgb(fg_def),
                rgb(bg_def),
            );
            for y in 0..self.rows {
                for (col, s, fg, bg, _cells) in
                    line_runs(tab, y, self.scroll, self.cols, fg_def, bg_def)
                {
                    let mut c = col as u32;
                    for ch in s.chars() {
                        g.set(c, y as u32, ch, rgb(fg), rgb(bg));
                        c += 1;
                    }
                }
            }
            // 光标：贴底时画成反白块（回滚浏览时不画，表示"不在输入"）。
            if self.scroll == 0 && cursor_on {
                g.set_bg(cursor_x as u32, cursor_y as u32, rgb(C_ACCENT));
                g.set_fg(cursor_x as u32, cursor_y as u32, rgb(bg_def));
            }
            // 选区：整块换成选中底色（行号用绝对行，跟着滚动走）。
            if let Some(sel) = self.sel {
                for y in 0..self.rows {
                    if let Some((x0, x1)) = sel.cols_on(y + self.scroll, self.cols) {
                        for x in x0..x1 {
                            g.set_bg(x as u32, y as u32, rgb(C_SEL_BG));
                            g.set_fg(x as u32, y as u32, rgb(C_SEL_FG));
                        }
                    }
                }
            }
            g
        });

        // 文本选择：按下 → 起点并进入拖动，移动 → 扩展，松开 → 定住。
        // 位置换算走 `pos_to_cell`（窗口坐标 → 绝对行列）。
        let body: Vec<AnyElement> = match grid {
            Some(g) => {
                let body_el = div()
                    .relative()
                    .w_full()
                    .flex_grow(1.0)
                    // 正文是文本：悬停时换成 I 形光标（ObjectUI 的
                    // `cursor_text()` → `CursorStyle::IBeam` → 平台的
                    // `set_cursor_style` → compd 换指针纹理）。
                    .cursor_text()
                    .child(
                        TextGrid::new(std::sync::Arc::new(g))
                            .cell_size(px(cell_w), px(cell_h))
                            .font(family.clone(), px(font_px)),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|t: &mut Term, ev: &MouseDownEvent, _w, cx| {
                            // 右键菜单开着时，点正文任意处只负责收起菜单
                            // （Windows 控制台 / macOS Terminal 的同一套手感）。
                            if t.menu.is_some() {
                                t.menu = None;
                                t.sel_drag = false;
                                kick_frames(2);
                                cx.notify();
                                return;
                            }
                            let (r, c) = t.pos_to_cell(ev.position.x.as_f32(), ev.position.y.as_f32());
                            // 按在**已有选区**上：不是重新选，而是把这行文字
                            // 打成一次拖放（拖到别的窗口松手，那边收 `EV_DROP`）。
                            if let Some(s) = t.sel {
                                if s.contains(r, c) {
                                    if let Some(txt) = t.selection_text() {
                                        if !txt.is_empty() {
                                            FormaPlatform::start_drag(&txt);
                                            eprintln!("[terminal] drag start bytes={}", txt.len());
                                            cx.notify();
                                            return;
                                        }
                                    }
                                }
                            }
                            t.sel = Some(Sel { a_row: r, a_col: c, b_row: r, b_col: c });
                            t.sel_drag = true;
                            // 拖选区时把指针拿走并夹在正文区里（`seat::GRAB`）：
                            // 指针推到窗口外也继续拖，列号不会因为指针掉出去而
                            // 卡在边缘。同 Windows 控制台的选择行为。
                            FormaPlatform::pointer_grab(
                                0,
                                TAB_H,
                                t.vp_w.max(1.0) as u32,
                                t.vp_h.max(1.0) as u32,
                            );
                            cx.notify();
                        }),
                    )
                    .on_mouse_move(cx.listener(|t: &mut Term, ev: &MouseMoveEvent, _w, cx| {
                        if !t.sel_drag {
                            return;
                        }
                        let (r, c) = t.pos_to_cell(ev.position.x.as_f32(), ev.position.y.as_f32());
                        if let Some(s) = t.sel.as_mut() {
                            if s.b_row == r && s.b_col == c {
                                return;
                            }
                            s.b_row = r;
                            s.b_col = c;
                        }
                        cx.notify();
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|t: &mut Term, _ev: &MouseUpEvent, _w, cx| {
                            t.sel_drag = false;
                            // 还指针（compd 那边松键也会隐式结束，这里显式发一次
                            // 是为了"按下就被别处收走"之类的边角状态也不残留）。
                            FormaPlatform::pointer_release();
                            // 单击（没有拖动）不该留下一个格子的反白：
                            // 控制台/终端里的"点一下"只是定位，不产生选区。
                            if let Some(s) = t.sel {
                                if s.a_row == s.b_row && s.a_col == s.b_col {
                                    t.sel = None;
                                    cx.notify();
                                }
                            }
                        }),
                    )
                    // 右键：在鼠标位置弹出「复制 / 剪切 / 粘贴」菜单
                    // （Windows 控制台、macOS Terminal 的同一套习惯）。
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|t: &mut Term, ev: &MouseDownEvent, _w, cx| {
                            t.open_menu(ev.position.x.as_f32(), ev.position.y.as_f32(), cx);
                        }),
                    );
                vec![body_el.into_any_element()]
            }
            None => Vec::new(),
        };

        // 外观设置面板：结构与样式全部来自 src/view.oui（ObjectUI DSL）。
        // 先把面板数据推进控制器实体，再把控制器交给生成的 view 函数
        // （视图读控制器，不能读正在渲染的 Term 自己）。
        let panel_el: Option<AnyElement> = if panel_open {
            let snap = self.panel_snap();
            let ctl_entity = self.ctl.clone();
            ctl_entity.update(&mut *cx, |c, cx| c.apply(snap, cx));
            let ctl = objectui_bridge::BridgeRef::new(ctl_entity);
            Some(view::TermSettings(&mut *cx, ctl).into_any_element())
        } else {
            None
        };
        // 右键菜单：同样是 `.oui` 组件，位置走控制器的 `menu_x/menu_y`
        // （动态数值绑定，样式一律在 view.oui 里）。
        let menu_el: Option<AnyElement> = if let Some((mx, my)) = self.menu {
            let snap = CtxSnap {
                open: true,
                x: mx,
                y: my,
                can_copy: self.sel.is_some(),
            };
            let ctl_entity = self.mctl.clone();
            ctl_entity.update(&mut *cx, |c, cx| c.apply(snap, cx));
            let ctl = objectui_bridge::BridgeRef::new(ctl_entity);
            Some(view::CtxMenu(&mut *cx, ctl).into_any_element())
        } else {
            None
        };

        // 面板 / 下拉列表是**绝对定位的浮层**：开合一次就改变一大片区域的重叠
        // 关系（谁盖住谁、哪块露出正文），而逐图元 damage 差分只看"哪几个图元
        // 变了"，露出来的那块正文并没有新图元，于是缓冲里留的是旧像素——用户
        // 看到的就是"窗口里多出一块终端内容"。浮层打开期间一律整窗重画：
        // 设置面板与右键菜单都不是热路径，这点光栅成本可以忽略，换来画面一定对。
        {
            let any_overlay = panel_open || menu_open;
            let opened = LAST_PANEL.swap(any_overlay, Ordering::SeqCst);
            if opened != any_overlay || any_overlay {
                objectui_forma::FormaPlatform::request_full_repaint();
                // 排障：浮层开着的头几帧把显示列表占用图打出来。
                if (self.panel_kind != 0 || menu_open) && DUMP_N.load(Ordering::SeqCst) < 10 {
                    DUMP_N.fetch_add(1, Ordering::SeqCst);
                    objectui_forma::FormaPlatform::request_op_dump();
                }
            }
            if opened != any_overlay {
                eprintln!(
                    "[terminal] overlay open={any_overlay} panel={panel_open} menu={menu_open}"
                );
            }
        }

        // 外壳（根背景 + 标签栏）也来自 .oui；字符网格作为 slot 注入。
        let shell_snap = self.shell_snap();
        let sctl_entity = self.sctl.clone();
        sctl_entity.update(&mut *cx, |c, cx| c.apply(shell_snap, cx));
        let sctl = objectui_bridge::BridgeRef::new(sctl_entity);
        // 浮层顺序：面板在下、菜单在上（后画的盖住先画的）。
        let overlay: Vec<AnyElement> = panel_el.into_iter().chain(menu_el).collect();
        // 结构变更后的补帧泵：本帧先把"坏帧"画出去，立刻再排一帧把它顶掉。
        if EXTRA_FRAMES.load(Ordering::SeqCst) > 0 {
            EXTRA_FRAMES.fetch_sub(1, Ordering::SeqCst);
            cx.notify();
        }
        view::TermShell(&mut *cx, sctl, body, overlay)
    }
}

fn main() {
    // 冷启动打点：exec 进来 → 连上 svc:ui → 窗口上屏。用来把"点了卡片
    // 半天不出窗口"拆成"进程启动/平台初始化/首帧"三段。
    let t0 = std::time::Instant::now();
    T0_MS.store(now_ms(), Ordering::Relaxed);
    let mut platform = None;
    for attempt in 1..=200 {
        match FormaPlatform::new_sized(WIN_W, WIN_H) {
            Ok(p) => {
                eprintln!("[terminal] svc:ui connected t={}ms", t0.elapsed().as_millis());
                platform = Some(p);
                break;
            }
            Err(e) => {
                eprintln!("[terminal] platform init attempt {attempt} failed: {e:#}");
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
        }
    }
    let Some(platform) = platform else {
        eprintln!("[terminal] giving up: svc:ui unreachable");
        return;
    };

    let mut options = WindowOptions::default();
    options.kind = WindowKind::Normal;
    options.show = true;
    options.focus = true;
    options.window_bounds = Some(gpui::WindowBounds::Windowed(Bounds::new(
        point(px(WIN_X as f32), px(WIN_Y as f32)),
        size(px(WIN_W as f32), px(WIN_H as f32)),
    )));

    // 键盘原始字节：sink 只入队，由渲染循环在 poll 里取走写给 pty
    // （sink 回调拿不到 gpui 的 App/Context，不能直接改实体）。
    let keys: Rc<RefCell<Vec<u8>>> = Rc::new(RefCell::new(Vec::new()));
    let keys_for_sink = keys.clone();
    objectui_forma::set_raw_key_sink(Some(Box::new(move |bytes: &[u8]| {
        keys_for_sink.borrow_mut().extend_from_slice(bytes);
    })));

    // 拖放落点（§6.13）：别的窗口拖过来的文本直接当"键入"写进 pty——
    // 拖一段路径到终端，它就是命令行上的一段字。同队列，不另开线程。
    let drops = keys.clone();
    objectui_forma::set_drop_sink(Some(Box::new(move |x: i32, y: i32, text: &str| {
        eprintln!("[terminal] drop at ({x},{y}) bytes={}", text.len());
        drops.borrow_mut().extend_from_slice(text.as_bytes());
    })));

    Application::with_platform(Rc::new(platform)).run(move |app: &mut App| {
        let r = app.open_window(options, move |_window, cx| {
            cx.new(|cx| Term::new(keys.clone(), cx))
        });
        if let Err(e) = r {
            eprintln!("[terminal] open_window failed: {e:#}");
        }
    });
}
