// files — 文件管理器（ObjectUI 版）。
//
// 界面样式**全部**写在 `src/files_view.oui`（ObjectUI DSL）：Rust 侧只提供
// 目录数据与动作，不手写任何 `div().bg(...)`。
//
// 能力：浏览目录、进入目录、打开文件、复制 / 剪切 / 粘贴、删除（两段确认）、
// 新建文件夹、列头排序（名称 / 大小 / 类型，升降）、右键上下文菜单、按类型
// 区分的行图标、状态栏显示选中项与剪贴板。
// 剪贴板是本进程内的「路径剪贴板」（传的是路径，不是文本）。
//
// 注意：这里刻意不用 `//!` 内层文档注释——本文件会被 `lib.rs` 用 `include!`
// 拼进库根，内层注释只能出现在 crate 根的最前面，拼进去就变成 E0753。

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};

use objectui_core as gpui;
use gpui::{
    div, px, AnyElement, App, AppContext, Application, Bounds, Context, Entity, FocusHandle,
    InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Render, Styled,
    Window, WindowBounds, WindowKind, WindowOptions,
};
use objectui_forma::FormaPlatform;
use objectui_kit::TextInputState;

const WIN_W: u32 = 900;
const WIN_H: u32 = 600;
const WIN_X: u32 = 260;
const WIN_Y: u32 = 140;

mod view {
    // 生成的 view 函数签名用 BridgeRef<FilesCtl>，模块作用域里要能解析名字。
    use super::FilesCtl;
    objectui_codegen::dsl!(include = "src/files_view.oui", component = FilesShell);
}

fn rgba_of(hex: u32) -> gpui::Rgba {
    gpui::Rgba {
        r: ((hex >> 16) & 0xff) as f32 / 255.0,
        g: ((hex >> 8) & 0xff) as f32 / 255.0,
        b: (hex & 0xff) as f32 / 255.0,
        a: 1.0,
    }
}

// ── 目录模型 ────────────────────────────────────────────────────────────

#[derive(Clone)]
struct Entry {
    name: String,
    dir: bool,
    size: u64,
    /// 修改时间（unix 秒；没有 RTC 信息时是 0）。
    mtime: i64,
}

/// 列头排序键（资源管理器那几列）。
#[derive(Clone, Copy, PartialEq, Eq)]
enum SortKey {
    Name,
    Date,
    Kind,
    Size,
}

/// 浏览视图：详细信息列表 / 图标网格。
#[derive(Clone, Copy, PartialEq, Eq)]
enum ViewMode {
    List,
    Grid,
}

/// 扩展名（小写，无点）。
fn ext_of(name: &str) -> String {
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => ext.to_ascii_lowercase(),
        _ => String::new(),
    }
}

/// 人类可读的类型名（列表第三列）。目录单独一档。
fn kind_label(name: &str, dir: bool) -> &'static str {
    if dir {
        return "目录";
    }
    match ext_of(name).as_str() {
        "md" | "txt" | "rst" | "log" | "oui" => "文本",
        "toml" | "json" | "ini" | "conf" | "cfg" | "yaml" | "yml" => "配置",
        "rs" | "c" | "h" | "sh" | "js" | "py" | "lua" => "代码",
        "png" | "jpg" | "jpeg" | "bmp" | "gif" | "ppm" | "svg" => "图片",
        "ttf" | "otf" | "fap" => "程序",
        "zip" | "tar" | "gz" | "xz" | "zst" => "归档",
        "" => "文件",
        _ => "文件",
    }
}

/// 行首图标（Material Icons 码位）：先按类型分，目录永远是文件夹。
fn glyph_of(name: &str, dir: bool) -> &'static str {
    if dir {
        return "\u{e2c7}"; // folder
    }
    match ext_of(name).as_str() {
        "md" | "txt" | "rst" | "log" | "oui" => "\u{e873}",  // description
        "png" | "jpg" | "jpeg" | "bmp" | "gif" | "ppm" | "svg" => "\u{e3f4}", // image
        "rs" | "c" | "h" | "sh" | "js" | "py" | "lua" => "\u{e86f}", // code
        "zip" | "tar" | "gz" | "xz" | "zst" => "\u{e149}",   // archive
        "fap" | "otf" | "ttf" => "\u{e8b9}",                 // settings_applications
        _ => "\u{e24d}",                                     // insert_drive_file
    }
}

/// 当前用户的主目录（和 terminal 读配置文件时同一个来源）。
fn home_dir() -> String {
    let user = std::env::var("USER").unwrap_or_else(|_| "root".to_string());
    let home = libconfig::account_or_default(&user).home;
    if home.is_empty() {
        "/Home".to_string()
    } else {
        home
    }
}

/// 左侧「位置栏」：(显示名, 路径)。
fn places() -> Vec<(String, String)> {
    vec![
        ("根目录".to_string(), "/".to_string()),
        ("主目录".to_string(), home_dir()),
        ("应用".to_string(), "/Apps".to_string()),
        ("配置".to_string(), "/Config".to_string()),
        ("状态".to_string(), "/State".to_string()),
    ]
}

/// 一次 `stat` 拿全：大小、类型、修改时间。
/// `std::fs::Metadata::modified()` 在这个 vfs 上不保证有值，直接走 libc 的
/// `stat`（`libc::stat` 在 forma 上带 `st_mtime`）。
fn stat_node(path: &str) -> Option<(bool, u64, i64)> {
    let c = std::ffi::CString::new(path).ok()?;
    let mut st: libc::stat = unsafe { core::mem::zeroed() };
    let rc = unsafe { libc::stat(c.as_ptr(), &mut st) };
    if rc != 0 {
        // 兜底：至少还能拿到类型/大小，日期留 0。
        let m = std::fs::metadata(path).ok()?;
        return Some((m.is_dir(), m.len(), 0));
    }
    let dir = (st.st_mode & libc::S_IFMT) == libc::S_IFDIR;
    Some((dir, st.st_size as u64, st.st_mtime as i64))
}

/// 把 unix 秒拆成 (年, 月, 日, 时, 分)。纯算术，不依赖 libc 的 localtime
/// （系统里没有时区数据，按 UTC 走）。
fn civil_from_secs(secs: i64) -> (i32, u32, u32, u32, u32) {
    let day = secs.div_euclid(86400);
    let sec_of_day = secs.rem_euclid(86400);
    let (y, m, d) = civil_from_days(day);
    (y, m, d, (sec_of_day / 3600) as u32, ((sec_of_day % 3600) / 60) as u32)
}

/// days-from-civil 的逆运算（Howard Hinnant 的算法），从 1970-01-01 起的天数。
fn civil_from_days(z: i64) -> (i32, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u32; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365; // [0, 399]
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = doy - (153 * mp + 2) / 5 + 1; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 }; // [1, 12]
    let y = if m <= 2 { y + 1 } else { y };
    (y as i32, m, d)
}

/// 列表里的日期列：「2026-12-08 16:25」。没有时间戳就显示「—」。
fn fmt_date(secs: i64) -> String {
    if secs <= 0 {
        return "—".to_string();
    }
    let (y, m, d, hh, mm) = civil_from_secs(secs);
    format!("{y:04}-{m:02}-{d:02} {hh:02}:{mm:02}")
}

/// 列目录：目录永远排在文件前面（资源管理器习惯），组内按 `key` 排序。
fn list_dir(path: &str, key: SortKey, asc: bool) -> Vec<Entry> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(path) else {
        return out;
    };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if name.is_empty() || name.starts_with('.') {
            continue;
        }
        let full = format!("{}/{}", path.trim_end_matches('/'), name);
        let (dir, size, mtime) = stat_node(&full).unwrap_or((false, 0, 0));
        out.push(Entry { name, dir, size, mtime });
    }
    out.sort_by(|a, b| {
        if a.dir != b.dir {
            // 目录在前，不受升降序影响。
            return if a.dir {
                core::cmp::Ordering::Less
            } else {
                core::cmp::Ordering::Greater
            };
        }
        let ord = match key {
            SortKey::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
            SortKey::Size => a.size.cmp(&b.size),
            SortKey::Date => a.mtime.cmp(&b.mtime),
            SortKey::Kind => ext_of(&a.name).cmp(&ext_of(&b.name)),
        };
        let ord = ord.then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        if asc {
            ord
        } else {
            ord.reverse()
        }
    });
    out
}

fn human_size(n: u64) -> String {
    if n < 1024 {
        format!("{} B", n)
    } else if n < 1024 * 1024 {
        format!("{:.1} K", n as f64 / 1024.0)
    } else {
        format!("{:.1} M", n as f64 / (1024.0 * 1024.0))
    }
}

/// 单文件复制：libc 的 open/read/write（`std::fs::copy` 在 forma 上不保证
/// 落到 vfs，实测返回失败）。返回是否成功。
fn copy_file(src: &str, dst: &str) -> bool {
    let (Some(cs), Some(cd)) = (
        std::ffi::CString::new(src).ok(),
        std::ffi::CString::new(dst).ok(),
    ) else {
        return false;
    };
    unsafe {
        let fdin = libc::open(cs.as_ptr(), libc::O_RDONLY);
        if fdin < 0 {
            eprintln!("[files] copy open src failed {}", src);
            return false;
        }
        let fdout = libc::open(
            cd.as_ptr(),
            libc::O_WRONLY | libc::O_CREAT | libc::O_TRUNC,
            0o644u32,
        );
        if fdout < 0 {
            libc::close(fdin);
            eprintln!("[files] copy open dst failed {}", dst);
            return false;
        }
        let mut buf = [0u8; 8192];
        let mut ok = true;
        loop {
            let n = libc::read(fdin, buf.as_mut_ptr() as *mut core::ffi::c_void, buf.len());
            if n < 0 {
                ok = false;
                break;
            }
            if n == 0 {
                break;
            }
            let mut off = 0usize;
            while off < n as usize {
                let w = libc::write(
                    fdout,
                    buf[off..].as_ptr() as *const core::ffi::c_void,
                    n as usize - off,
                );
                if w <= 0 {
                    ok = false;
                    break;
                }
                off += w as usize;
            }
            if !ok {
                break;
            }
        }
        libc::close(fdin);
        libc::close(fdout);
        if !ok {
            eprintln!("[files] copy io failed {} -> {}", src, dst);
        }
        ok
    }
}

/// 递归复制（目录也照做）。返回是否成功。
fn copy_path(src: &str, dst: &str, depth: u32) -> bool {
    if depth > 16 {
        return false;
    }
    if std::fs::metadata(src).map(|m| m.is_dir()).unwrap_or(false) {
        if std::fs::create_dir_all(dst).is_err() {
            return false;
        }
        let Ok(rd) = std::fs::read_dir(src) else {
            return false;
        };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            let s = format!("{}/{}", src.trim_end_matches('/'), name);
            let d = format!("{}/{}", dst.trim_end_matches('/'), name);
            if !copy_path(&s, &d, depth + 1) {
                return false;
            }
        }
        true
    } else {
        copy_file(src, dst)
    }
}

/// 粘贴落点：目标目录里已有同名条目时生成 `名字 (2).ext`，**绝不覆盖**。
/// （原来的 `copy_file` 用 `O_TRUNC` 打开目标，粘一份同名文件会静默把对方截断。）
fn unique_dst(dir: &str, name: &str) -> String {
    let dir = dir.trim_end_matches('/');
    let first = format!("{dir}/{name}");
    if std::fs::metadata(&first).is_err() {
        return first;
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() && !e.is_empty() => (s, format!(".{e}")),
        _ => (name, String::new()),
    };
    for n in 2..1000u32 {
        let cand = format!("{dir}/{stem} ({n}){ext}");
        if std::fs::metadata(&cand).is_err() {
            return cand;
        }
    }
    format!("{dir}/{stem}-copy{ext}")
}

/// fork + execve，带一个参数（文件管理器的「打开」把路径交给应用）。
fn spawn_with_arg(path: &str, arg: &str) -> Option<i32> {
    let cpath = std::ffi::CString::new(path).ok()?;
    let carg = std::ffi::CString::new(arg).ok()?;
    let argv = [cpath.as_ptr(), carg.as_ptr(), core::ptr::null()];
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

// ── 控制器（`.oui` 只读它）─────────────────────────────────────────────

#[objectui_codegen::bridge]
struct FilesCtl {
    app: gpui::WeakEntity<Files>,
    /// 当前目录（显示在工具栏）。
    crumb: String,
    /// 面包屑分段（可点）：显示名 + 下标。
    crumb_parts: Vec<String>,
    crumb_ids: Vec<u32>,
    /// 列表下标（`for` 的数据源）。
    ids: Vec<u32>,
    names: Vec<String>,
    metas: Vec<String>,
    kinds: Vec<String>,
    dates: Vec<String>,
    dirs: Vec<bool>,
    /// 选中项（-1 = 无）。多选时这里是「主项」（键盘光标 / 右键作用对象）。
    sel: i32,
    /// 除主项外还选中的行（Ctrl / Shift 多选）。递增排序。
    marks: Vec<i32>,
    /// 正在行内重命名的行（-1 = 没有）。
    rename_row: i32,
    /// 行内重命名的输入实体（应用自己持有 → 能主动给焦点、能收 Enter/Esc）。
    rename_input: gpui::Entity<objectui_kit::TextInputState>,
    status: String,
    /// 状态栏右半段（排序 + 视图），由 `Files::snap` 推进来。
    status_right: String,
    /// 位置栏的显示名（路径留在 Files 里，动作按下标回来）。
    places: Vec<String>,
    place_ids: Vec<u32>,
    /// 当前视图（true = 图标网格）。
    grid: bool,
    // ── 右键菜单（浮层，`.oui` 里是 CtxMenu 组件）──
    menu_open: bool,
    menu_x: f32,
    menu_y: f32,
    can_open: bool,
    can_clip: bool,
    can_paste: bool,
    /// 「删除」/「确认删除」两段式文案。
    delete_label: String,
    /// 右键菜单项下标（`for i in ctl.menu_ids` → `MenuItem { .. }`）。
    /// 菜单本身是 kit 的 `Menu`/`MenuItem`，这里只给数据。
    menu_ids: Vec<u32>,
    /// 有东西正被拖着悬在本窗上（compd 的 `EV_DRAG_OVER`）→ 提示带 + 底色变绿。
    drag_over: bool,
    // ── 列头排序指示 ──
    arrow_name: String,
    arrow_date: String,
    arrow_kind: String,
    arrow_size: String,
}

struct Snap {
    crumb: String,
    crumb_parts: Vec<String>,
    names: Vec<String>,
    metas: Vec<String>,
    kinds: Vec<String>,
    dates: Vec<String>,
    dirs: Vec<bool>,
    sel: i32,
    marks: Vec<i32>,
    rename_row: i32,
    status: String,
    status_right: String,
    places: Vec<String>,    grid: bool,
    menu_open: bool,
    menu_x: f32,
    menu_y: f32,
    can_open: bool,
    can_clip: bool,
    can_paste: bool,
    delete_label: String,
    drag_over: bool,
    arrows: [String; 4],
}

impl FilesCtl {
    fn new(
        app: gpui::WeakEntity<Files>,
        rename_input: gpui::Entity<objectui_kit::TextInputState>,
    ) -> Self {
        FilesCtl {
            app,
            crumb: "/".to_string(),
            crumb_parts: Vec::new(),
            crumb_ids: Vec::new(),
            ids: Vec::new(),
            names: Vec::new(),
            metas: Vec::new(),
            kinds: Vec::new(),
            dates: Vec::new(),
            dirs: Vec::new(),
            sel: -1,
            marks: Vec::new(),
            rename_row: -1,
            rename_input,
            status: "就绪".to_string(),
            status_right: String::new(),
            places: Vec::new(),
            place_ids: Vec::new(),
            grid: false,
            menu_open: false,
            menu_x: 0.0,
            menu_y: 0.0,
            can_open: false,
            can_clip: false,
            can_paste: false,
            delete_label: "删除".to_string(),
            menu_ids: (0..9u32).collect(),
            drag_over: false,
            arrow_name: String::new(),
            arrow_date: String::new(),
            arrow_kind: String::new(),
            arrow_size: String::new(),
        }
    }

    fn apply(&mut self, s: Snap, cx: &mut Context<Self>) {
        let same = self.crumb == s.crumb
            && self.crumb_parts == s.crumb_parts
            && self.names == s.names
            && self.metas == s.metas
            && self.kinds == s.kinds
            && self.dates == s.dates
            && self.dirs == s.dirs
            && self.sel == s.sel
            && self.marks == s.marks
            && self.rename_row == s.rename_row
            && self.status == s.status
            && self.status_right == s.status_right
            && self.places == s.places
            && self.grid == s.grid
            && self.menu_open == s.menu_open
            && self.menu_x == s.menu_x
            && self.menu_y == s.menu_y
            && self.can_open == s.can_open
            && self.can_clip == s.can_clip
            && self.can_paste == s.can_paste
            && self.delete_label == s.delete_label
            && self.drag_over == s.drag_over
            && [
                &self.arrow_name,
                &self.arrow_date,
                &self.arrow_kind,
                &self.arrow_size,
            ] == [&s.arrows[0], &s.arrows[1], &s.arrows[2], &s.arrows[3]];
        if same {
            return;
        }
        self.ids = (0..s.names.len() as u32).collect();
        self.place_ids = (0..s.places.len() as u32).collect();
        self.crumb = s.crumb;
        self.crumb_ids = (0..s.crumb_parts.len() as u32).collect();
        self.crumb_parts = s.crumb_parts;
        self.names = s.names;
        self.metas = s.metas;
        self.kinds = s.kinds;
        self.dates = s.dates;
        self.dirs = s.dirs;
        self.sel = s.sel;
        self.marks = s.marks;
        self.rename_row = s.rename_row;
        self.status = s.status.clone();
        eprintln!("[files] apply status={:?}", self.status);
        self.status_right = s.status_right;
        self.places = s.places;
        self.grid = s.grid;
        self.menu_open = s.menu_open;
        self.menu_x = s.menu_x;
        self.menu_y = s.menu_y;
        self.can_open = s.can_open;
        self.can_clip = s.can_clip;
        self.can_paste = s.can_paste;
        self.delete_label = s.delete_label;
        self.drag_over = s.drag_over;
        self.arrow_name = s.arrows[0].clone();
        self.arrow_date = s.arrows[1].clone();
        self.arrow_kind = s.arrows[2].clone();
        self.arrow_size = s.arrows[3].clone();
        cx.notify();
    }

    /// `if ctl.drag_over { ... }` 在 `.oui` 里生成的是方法调用。
    fn drag_over(&self) -> bool {
        self.drag_over
    }

    /// 提示带左侧那根松石绿竖条的宽度：收起时 0（0 宽画不出像素）。
    ///
    /// 提示带的"显隐"**不能靠 `if`**：v2 codegen 在组件根/子级位置上的 `if`
    /// 都不产出子树（实测写了也画不出来），而"高度 0"挡不住子元素溢出绘制
    /// （提示带会常驻在屏上）。所以显隐全部落到**尺寸与颜色**上：
    /// 宽 0、色 alpha 0 = 什么也不画。
    fn band_w(&self) -> f32 {
        if self.drag_over {
            3.0
        } else {
            0.0
        }
    }

    /// 提示带主文案：收起时是空串（空 `Text` 不画任何像素）。
    ///
    /// 文字色没法做成动态色（`color = ctl.xxx` 在 v2 codegen 里会被包成
    /// `Hsla::from(Fill)`，编不过），所以"显隐"落到**尺寸 + 文本内容**上。
    fn band_text(&self) -> String {
        if self.drag_over {
            "松开即放入当前目录".to_string()
        } else {
            String::new()
        }
    }

    /// 提示带右侧的路径文案：收起时空串。
    fn band_crumb(&self) -> String {
        if self.drag_over {
            self.crumb.clone()
        } else {
            String::new()
        }
    }

    /// 拖放提示带的高度：平时 0（收起，不占位），悬停时 26。
    fn band_h(&self) -> f32 {
        if self.drag_over {
            26.0
        } else {
            0.0
        }
    }

    /// 提示带的底色。
    fn band_bg(&self) -> gpui::Rgba {
        if self.drag_over {
            rgba_of(0x14_35_28)
        } else {
            rgba_of(0x0f_11_16)
        }
    }

    /// 外壳底色：平时近黑，指针正拖着东西悬在本窗上时整窗压一层深松石绿
    /// （落点提示的一部分，见 `.oui` 里 `ctl.shell_bg`）。
    fn shell_bg(&self) -> gpui::Rgba {
        if self.drag_over {
            rgba_of(0x12_2a_21)
        } else {
            rgba_of(0x0f_11_16)
        }
    }

    fn act(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Files, &mut Context<Files>)) {
        if let Some(a) = self.app.upgrade() {
            a.update(&mut *cx, |a, cx| {
                f(a, cx);
                cx.notify();
            });
        }
    }
}

#[objectui_codegen::bridge]
impl FilesCtl {
    #[property(get)]
    fn ids(&self) -> Vec<u32> {
        self.ids.clone()
    }

    #[property(get)]
    fn place_ids(&self) -> Vec<u32> {
        self.place_ids.clone()
    }

    #[property(get)]
    fn crumb(&self) -> String {
        self.crumb.clone()
    }

    #[property(get)]
    fn status(&self) -> String {
        self.status.clone()
    }

    // ── 右键菜单 / 列头（都是纯属性，`.oui` 直接读）──

    #[property(get)]
    fn menu_open(&self) -> bool {
        self.menu_open
    }

    #[property(get)]
    fn menu_x(&self) -> f32 {
        self.menu_x
    }

    #[property(get)]
    fn menu_y(&self) -> f32 {
        self.menu_y
    }

    #[property(get)]
    fn can_open(&self) -> bool {
        self.can_open
    }

    #[property(get)]
    fn can_clip(&self) -> bool {
        self.can_clip
    }

    #[property(get)]
    fn can_paste(&self) -> bool {
        self.can_paste
    }

    /// 「没有选中项」：kit `Button` 的 `disabled` 要的是正向 bool，
    /// DSL 侧没有 `!`，所以取反放在这里。
    #[property(get)]
    fn clip_disabled(&self) -> bool {
        !self.can_clip
    }

    /// 「剪贴板为空」：粘贴按钮的 disabled 条件。
    #[property(get)]
    fn paste_disabled(&self) -> bool {
        !self.can_paste
    }

    #[property(get)]
    fn delete_label(&self) -> String {
        self.delete_label.clone()
    }

    // ── 右键菜单的数据（菜单控件本身在 kit，`.oui` 只喂这些）──

    #[property(get)]
    fn menu_ids(&self) -> Vec<u32> {
        self.menu_ids.clone()
    }

    /// 第 `i` 项的文案。5 号是分隔线（空文案 + 1px 高）。
    fn menu_label(&self, i: u32) -> String {
        match i {
            0 => "打开".to_string(),
            1 => "重命名".to_string(),
            2 => "复制".to_string(),
            3 => "剪切".to_string(),
            4 => "粘贴".to_string(),
            5 => String::new(),
            6 => self.delete_label.clone(),
            7 => "新建文件夹".to_string(),
            8 => "刷新".to_string(),
            _ => String::new(),
        }
    }

    /// 第 `i` 项的图标码位（分隔线没有）。
    fn menu_glyph(&self, i: u32) -> String {
        match i {
            0 => self.icon_open(),
            1 => self.icon_rename(),
            2 => self.icon_copy(),
            3 => self.icon_cut(),
            4 => self.icon_paste(),
            6 => self.icon_delete(),
            7 => self.icon_new(),
            8 => self.icon_refresh(),
            _ => String::new(),
        }
    }

    /// 不可用的项：禁用态由 kit 的 `MenuItem` 画（字色压暗 + 不吃点击）。
    fn menu_disabled(&self, i: u32) -> bool {
        match i {
            0 | 1 | 2 | 3 | 6 => !self.can_open,
            4 => !self.can_paste,
            5 => true,
            _ => false,
        }
    }

    /// 项高：分隔线 1px，其余 28。
    fn menu_h(&self, i: u32) -> f32 {
        if i == 5 {
            1.0
        } else {
            28.0
        }
    }

    /// 项底色：普通 / 禁用 / 危险（删除）三档。
    fn menu_bg(&self, i: u32) -> gpui::Rgba {
        if i == 5 {
            // 分隔线：kit 的 `MenuItem` 把"空文案 + 无图标"画成 1px 细线，
            // 线色就取这里的皮肤底色。0x2B3040 在 #1B1F28 上几乎看不出来，
            // 提到 0x3A4152 才是一条能读出分组的线。
            rgba_of(0x3A_41_52)
        } else if i == 6 {
            rgba_of(0x2A_20_26)
        } else if self.menu_disabled(i) {
            rgba_of(0x1B_1F_28)
        } else {
            rgba_of(0x23_28_38)
        }
    }

    /// 项字色：普通 / 禁用 / 危险三档（危险项偏红）。
    fn menu_fg(&self, i: u32) -> gpui::Rgba {
        if i == 6 {
            rgba_of(0xE0_B6_B9)
        } else if self.menu_disabled(i) {
            rgba_of(0x5B_62_70)
        } else {
            rgba_of(0xDF_E6_F2)
        }
    }

    /// 项图标色。
    fn menu_glyph_color(&self, i: u32) -> gpui::Rgba {
        if i == 6 {
            rgba_of(0xD0_8A_92)
        } else if self.menu_disabled(i) {
            rgba_of(0x41_48_57)
        } else {
            rgba_of(0x9F_B0_D0)
        }
    }

    #[property(get)]
    fn arrow_name(&self) -> String {
        self.arrow_name.clone()
    }

    #[property(get)]
    fn arrow_date(&self) -> String {
        self.arrow_date.clone()
    }

    #[property(get)]
    fn arrow_size(&self) -> String {
        self.arrow_size.clone()
    }

    #[property(get)]
    fn arrow_kind(&self) -> String {
        self.arrow_kind.clone()
    }

    /// 当前是不是图标网格视图（`.oui` 用它切两套布局）。
    #[property(get)]
    fn grid(&self) -> bool {
        self.grid
    }

    fn date(&self, i: u32) -> String {
        self.dates.get(i as usize).cloned().unwrap_or_default()
    }

    /// 网格卡片第二行：类型 / 大小 · 日期（日期只到天，136px 卡片放得下不折行）。
    fn tile_info(&self, i: u32) -> String {
        let idx = i as usize;
        let day = self
            .dates
            .get(idx)
            .map(|d| d.split(' ').next().unwrap_or("").to_string())
            .unwrap_or_default();
        let meta = self.metas.get(idx).cloned().unwrap_or_default();
        let kind = self.kinds.get(idx).cloned().unwrap_or_default();
        if meta.is_empty() {
            format!("{} · {}", kind, day)
        } else {
            format!("{} · {}", meta, day)
        }
    }

    /// 视图切换按钮的图标：当前是列表就显示网格图标，反之显示列表图标
    /// （按钮表达「点一下变成什么」）。
    fn icon_view(&self) -> String {
        if self.grid {
            "\u{e8ef}".to_string() // view_list
        } else {
            "\u{e9b0}".to_string() // grid_view
        }
    }

    fn view_label(&self) -> String {
        if self.grid {
            "列表".to_string()
        } else {
            "图标".to_string()
        }
    }

    fn icon_open(&self) -> String {
        "\u{e89e}".to_string() // open_in_new
    }

    fn icon_delete(&self) -> String {
        "\u{e872}".to_string() // delete
    }

    fn icon_new(&self) -> String {
        "\u{e2cc}".to_string() // create_new_folder
    }

    fn icon_rename(&self) -> String {
        "\u{e8fe}".to_string() // drive_file_rename_outline
    }

    fn kind(&self, i: u32) -> String {
        self.kinds.get(i as usize).cloned().unwrap_or_default()
    }

    fn place(&self, i: u32) -> String {
        self.places.get(i as usize).cloned().unwrap_or_default()
    }

    /// 位置栏每项左边的图标（Material Icons 码位）。按显示名查表，
    /// 未知的名字退回「文件夹」。
    fn place_glyph(&self, i: u32) -> String {
        let name = self.places.get(i as usize).map(|s| s.as_str()).unwrap_or("");
        let g = match name {
            "根目录" => "\u{e1db}", // storage
            "主目录" => "\u{e88a}", // home
            "应用" => "\u{e5c3}",   // apps
            "配置" => "\u{e8b8}",   // settings
            "状态" => "\u{e896}",   // list
            _ => "\u{e2c8}",        // folder_open
        };
        g.to_string()
    }

    // 工具栏按钮图标（同上，码位来自 MaterialIcons-Regular.codepoints）。

    /// 当前目录落在哪个「位置」上（位置栏高亮用）。取最长匹配的前缀，
    /// 所以进到 `/Config/fpm` 仍然高亮「配置」；不在任何位置下 → -1。
    fn active_place(&self) -> i64 {
        let cur = self.crumb.trim_end_matches('/');
        let mut best: (usize, i64) = (0, -1);
        for (i, (_name, p)) in places().iter().enumerate() {
            let q = p.trim_end_matches('/');
            let hit = if q.is_empty() {
                true // 根目录
            } else {
                cur == q || cur.starts_with(q) && cur.as_bytes().get(q.len()) == Some(&b'/')
            };
            if hit && q.len() >= best.0 {
                best = (q.len(), i as i64);
            }
        }
        best.1
    }

    fn icon_up(&self) -> String {
        "\u{e5d8}".to_string() // arrow_upward
    }

    fn icon_copy(&self) -> String {
        "\u{e14d}".to_string() // content_copy
    }

    fn icon_cut(&self) -> String {
        "\u{e14e}".to_string() // content_cut
    }

    fn icon_paste(&self) -> String {
        "\u{e14f}".to_string() // content_paste
    }

    fn icon_refresh(&self) -> String {
        "\u{e5d5}".to_string() // refresh
    }

    fn icon_path(&self) -> String {
        "\u{e2c8}".to_string() // folder_open
    }

    fn icon_back(&self) -> String {
        "\u{e5c4}".to_string() // arrow_back
    }

    fn icon_forward(&self) -> String {
        "\u{e5c8}".to_string() // arrow_forward
    }

    fn name(&self, i: u32) -> String {
        self.names.get(i as usize).cloned().unwrap_or_default()
    }

    fn meta(&self, i: u32) -> String {
        self.metas.get(i as usize).cloned().unwrap_or_default()
    }

    /// 行首图标：按文件类型选（Material Icons 码位）。文本栈按字形覆盖选字体，
    /// 所以这里只给码位、不指定字体。
    fn glyph(&self, i: u32) -> String {
        let name = self.names.get(i as usize).map(|s| s.as_str()).unwrap_or("");
        let dir = self.dirs.get(i as usize).copied().unwrap_or(false);
        glyph_of(name, dir).to_string()
    }

    /// 行首图标颜色：按类型分色（目录琥珀、代码蓝、图片紫、归档橙、配置绿）。
    /// 单个字形只能一种色，但"一类一个色"已经足够让列表一眼有层次。
    fn glyph_color(&self, i: u32) -> gpui::Rgba {
        let name = self.names.get(i as usize).map(|s| s.as_str()).unwrap_or("");
        let dir = self.dirs.get(i as usize).copied().unwrap_or(false);
        rgba_of(if dir {
            0xE0_B2_5E
        } else {
            match ext_of(name).as_str() {
                "md" | "txt" | "rst" | "log" | "oui" => 0xA9_B4_C8,
                "png" | "jpg" | "jpeg" | "bmp" | "gif" | "ppm" | "svg" => 0xB5_8C_E0,
                "rs" | "c" | "h" | "sh" | "js" | "py" | "lua" => 0x7F_B2_E5,
                "zip" | "tar" | "gz" | "xz" | "zst" => 0xD9_8C_5F,
                "toml" | "json" | "ini" | "conf" | "cfg" | "yaml" | "yml" => 0x8F_D6_A8,
                "fap" | "otf" | "ttf" => 0xC7_B0_8A,
                _ => 0x8B_95_A8,
            }
        })
    }

    /// 状态栏右半段（排序 + 视图），由 `Files::snap` 算好推进来。
    #[property(get)]
    fn status_right(&self) -> String {
        self.status_right.clone()
    }


    fn is_sel(&self, i: u32) -> bool {
        let i = i as i32;
        self.sel == i || self.marks.contains(&i)
    }

    /// 这一行是不是正在重命名（`.oui` 用它决定画名字还是画输入框）。
    fn is_rename_row(&self, i: u32) -> bool {
        self.rename_row >= 0 && self.rename_row == i as i32
    }

    /// 面包屑分段名（`for i in ctl.crumb_ids` 用）。
    fn crumb_part(&self, i: u32) -> String {
        self.crumb_parts.get(i as usize).cloned().unwrap_or_default()
    }

    /// 分段之间的分隔符：第一段不画。
    fn crumb_sep(&self, i: u32) -> String {
        if i == 0 {
            String::new()
        } else {
            "/".to_string()
        }
    }

    /// 目录是不是空的（画空态文案用）。
    fn empty(&self) -> bool {
        self.names.is_empty()
    }

    /// 行内重命名的输入实体（应用持有；`.oui` 里 `Input { input = ctl.rename_input }`）。
    fn rename_input(&self) -> gpui::Entity<TextInputState> {
        self.rename_input.clone()
    }

    /// 行底色/字色不走「带参方法」（codegen 的颜色绑定只认属性），
    /// 行内的区分交给 `glyph(i)` + `if ctl.is_sel(i)` 的两套字面量。

    #[invokable]
    fn click(&mut self, i: u32, cx: &mut Context<Self>) {
        self.act(cx, move |a, _cx| a.click(i as usize));
    }

    #[property(get)]
    fn crumb_ids(&self) -> Vec<u32> {
        self.crumb_ids.clone()
    }

    #[invokable]
    fn up(&mut self, cx: &mut Context<Self>) {
        self.act(cx, |a, _cx| a.up());
    }

    #[invokable]
    fn nav(&mut self, i: u32, cx: &mut Context<Self>) {
        self.act(cx, move |a, _cx| a.nav_to(i as usize));
    }

    #[invokable]
    fn back(&mut self, cx: &mut Context<Self>) {
        self.act(cx, |a, _cx| a.go_back());
    }

    #[invokable]
    fn forward(&mut self, cx: &mut Context<Self>) {
        self.act(cx, |a, _cx| a.go_forward());
    }

    #[invokable]
    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.act(cx, |a, _cx| a.list());
    }

    #[invokable]
    fn copy(&mut self, cx: &mut Context<Self>) {
        self.act(cx, |a, _cx| a.mark(false));
    }

    #[invokable]
    fn cut(&mut self, cx: &mut Context<Self>) {
        self.act(cx, |a, _cx| a.mark(true));
    }

    #[invokable]
    fn paste(&mut self, cx: &mut Context<Self>) {
        self.act(cx, |a, _cx| a.paste());
    }

    #[invokable]
    fn locate(&mut self, i: u32, cx: &mut Context<Self>) {
        self.act(cx, move |a, _cx| a.locate(i as usize));
    }

    // ── 列头排序（再点一下翻方向）──

    #[invokable]
    fn sort_name(&mut self, cx: &mut Context<Self>) {
        self.act(cx, |a, _cx| a.toggle_sort(SortKey::Name));
    }

    #[invokable]
    fn sort_size(&mut self, cx: &mut Context<Self>) {
        self.act(cx, |a, _cx| a.toggle_sort(SortKey::Size));
    }

    #[invokable]
    fn sort_kind(&mut self, cx: &mut Context<Self>) {
        self.act(cx, |a, _cx| a.toggle_sort(SortKey::Kind));
    }

    #[invokable]
    fn sort_date(&mut self, cx: &mut Context<Self>) {
        self.act(cx, |a, _cx| a.toggle_sort(SortKey::Date));
    }

    /// 列表 ⇄ 图标网格。
    #[invokable]
    fn toggle_view(&mut self, cx: &mut Context<Self>) {
        self.act(cx, |a, _cx| a.toggle_view());
    }

    // ── 右键菜单 ──

    /// 右键落在第 `i` 行：选中它并弹出菜单（资源管理器的手感）。
    #[invokable]
    fn ctx(&mut self, i: u32, cx: &mut Context<Self>) {
        self.act(cx, move |a, _cx| a.open_menu(i as usize));
    }

    /// 菜单项被选中：`i` 是 `menu_ids` 里的下标（见 `menu_label`）。
    /// 菜单本体是 kit 的 `Menu`，只剩这一个入口——不再有 8 个 `m_xxx`。
    #[invokable]
    fn menu_pick(&mut self, i: u32, cx: &mut Context<Self>) {
        self.act(cx, move |a, cx| match i {
            0 => a.menu_open_sel(cx),
            1 => a.menu_rename(),
            2 => a.menu_mark(false),
            3 => a.menu_mark(true),
            4 => a.paste(),
            6 => a.delete_armed(),
            7 => a.new_folder(),
            8 => {
                a.menu = None;
                a.armed = false;
                a.list();
            }
            _ => {}
        });
    }

    // ── 工具栏 ──

    #[invokable]
    fn new_folder(&mut self, cx: &mut Context<Self>) {
        self.act(cx, |a, _cx| a.new_folder());
    }

    /// 工具栏「删除」：同样两段式（第一下变「确认删除」）。
    #[invokable]
    fn delete(&mut self, cx: &mut Context<Self>) {
        self.act(cx, |a, _cx| a.delete_armed());
    }
}

// ── 文件管理器本体 ─────────────────────────────────────────────────────

/// 行内重命名的现场：哪一行、输入缓冲（on_change 写这里）、输入实体。
struct Rename {
    row: usize,
    buf: Rc<RefCell<String>>,
    input: Entity<TextInputState>,
}

/// 视图偏好落盘（记上一次的排序键/方向/视图模式）。
/// 格式就三行 `key=value`，不做解析器：文件坏了就退回默认值。
const CONF: &str = "/Config/files.conf";

fn load_prefs() -> Option<(SortKey, bool, ViewMode)> {
    let text = std::fs::read_to_string(CONF).ok()?;
    let mut sort = SortKey::Name;
    let mut asc = true;
    let mut view = ViewMode::List;
    for line in text.lines() {
        let Some((k, v)) = line.split_once('=') else { continue };
        match (k.trim(), v.trim()) {
            ("sort", "name") => sort = SortKey::Name,
            ("sort", "date") => sort = SortKey::Date,
            ("sort", "kind") => sort = SortKey::Kind,
            ("sort", "size") => sort = SortKey::Size,
            ("asc", "0") => asc = false,
            ("asc", "1") => asc = true,
            ("view", "grid") => view = ViewMode::Grid,
            ("view", "list") => view = ViewMode::List,
            _ => {}
        }
    }
    Some((sort, asc, view))
}

fn save_prefs(sort: SortKey, asc: bool, view: ViewMode) {
    let key = match sort {
        SortKey::Name => "name",
        SortKey::Date => "date",
        SortKey::Kind => "kind",
        SortKey::Size => "size",
    };
    let body = format!(
        "sort={}\nasc={}\nview={}\n",
        key,
        if asc { 1 } else { 0 },
        if view == ViewMode::Grid { "grid" } else { "list" }
    );
    if let Err(e) = std::fs::write(CONF, body) {
        eprintln!("[files] prefs save failed: {e}");
    }
}

/// 路径拆成可点的面包屑分段：`("根", "/")`、`("Users", "/Users")`…
fn crumb_parts(cwd: &str) -> Vec<(String, String)> {
    let mut v = vec![("根".to_string(), "/".to_string())];
    let mut acc = String::new();
    for seg in cwd.split('/').filter(|s| !s.is_empty()) {
        acc.push('/');
        acc.push_str(seg);
        v.push((seg.to_string(), acc.clone()));
    }
    v
}

struct Files {
    cwd: String,
    entries: Vec<Entry>,
    /// 主选中项（键盘光标、右键作用对象）。
    sel: Option<usize>,
    /// 多选的其余行（Ctrl 点选 / Shift 连选）。
    marks: Vec<usize>,
    /// 键盘焦点：`.oui` 的根节点 track 它，键事件走 gpui 的真 dispatch 通路
    /// （不是进程级原始字节 sink）。
    focus: FocusHandle,
    /// 行内重命名现场。
    rename: Option<Rename>,
    /// 没在重命名时提供给 `.oui` 的占位输入实体（属性不能是 Option）。
    rename_dummy: Entity<TextInputState>,
    /// 请求开始重命名（F2 / 右键菜单）——真正的焦点夺取在 render 里做，
    /// 因为只有 render 手里有 `&mut Window`。
    want_rename: bool,
    /// 导航历史（后退栈 / 前进栈）。路径一变就压栈，和资源管理器一样。
    back: Vec<String>,
    fwd: Vec<String>,
    /// 路径剪贴板：哪些路径 + 是不是「剪切」（剪切 = 粘贴时 rename，即移动）。
    clip: Option<(Vec<String>, bool)>,
    status: String,
    /// 位置栏：(显示名, 路径)。
    places: Vec<(String, String)>,
    /// 排序键 + 方向（方向只影响同一组内部，目录永远在前）。
    sort: SortKey,
    asc: bool,
    /// 列表 / 图标网格。
    view: ViewMode,
    /// 右键菜单作用的行；`armed` = 「删除」已经按过一下，等确认。
    menu: Option<usize>,
    /// 菜单浮层落点（窗口内容坐标，`.oui` 里 absolute left/top）。
    menu_pos: (f32, f32),
    armed: bool,
    ctl: Entity<FilesCtl>,
}

impl Files {
    fn new(cx: &mut Context<Self>) -> Self {
        let weak = cx.weak_entity();
        // 占位输入实体：没有重命名时 `ctl.rename_input` 也必须是合法实体
        // （DSL 的属性不能是 Option）。真重命名时换成新建的那个。
        let dummy: Entity<TextInputState> = cx.new(|cx| TextInputState::new("", cx).bare());
        let ctl = cx.new(|_| FilesCtl::new(weak, dummy.clone()));
        let places = places();
        let home = places[1].1.clone();
        let (sort, asc, view) = load_prefs().unwrap_or((SortKey::Name, true, ViewMode::List));
        let mut f = Files {
            cwd: home,
            entries: Vec::new(),
            sel: None,
            marks: Vec::new(),
            focus: cx.focus_handle(),
            rename: None,
            rename_dummy: dummy,
            want_rename: false,
            back: Vec::new(),
            fwd: Vec::new(),
            clip: None,
            status: "就绪".to_string(),
            places,
            sort,
            asc,
            view,
            menu: None,
            menu_pos: (170.0, 82.0),
            armed: false,
            ctl,
        };
        f.list();
        // 空的主目录（新装的 root）看着像坏了：退回根目录，至少能看到条目。
        if f.entries.is_empty() && f.cwd != "/" {
            f.cwd = "/".to_string();
            f.list();
        }
        eprintln!("[files] start cwd={}", f.cwd);
        f
    }

    fn list(&mut self) {
        self.entries = list_dir(&self.cwd, self.sort, self.asc);
        if self.sel.map_or(false, |s| s >= self.entries.len()) {
            self.sel = None;
        }
        self.status = self.status_line();
        eprintln!("[files] list cwd={} n={} status={}", self.cwd, self.entries.len(), self.status);
    }

    /// 状态栏：视图 · 项数 · 选中项（大小/类型）· 剪贴板。
    /// 视图前缀放在这里而不是 `toggle_view` 里，否则任何一次 `list()`
    /// （进目录 / 刷新 / 排序）都会把「列表 视图 ·」抹掉。
    fn status_line(&self) -> String {
        let mut s = format!(
            "{} 视图 · {} 项",
            if self.view == ViewMode::Grid {
                "图标"
            } else {
                "列表"
            },
            self.entries.len()
        );
        let n_sel = self.selected_rows().len();
        if n_sel > 1 {
            s.push_str(&format!(" · 选中 {n_sel} 项"));
        } else if let Some(i) = self.sel {
            if let Some(e) = self.entries.get(i) {
                s.push_str(&format!(
                    " · 选中 {} · {}",
                    e.name,
                    if e.dir {
                        "目录".to_string()
                    } else {
                        human_size(e.size)
                    }
                ));
            }
        }
        if let Some((paths, cut)) = &self.clip {
            s.push_str(&format!(
                " · 剪贴板 {} 项（{}）",
                paths.len(),
                if *cut { "移动" } else { "复制" }
            ));
        }
        s
    }

    /// 状态栏右半段：当前排序键与方向 + 视图模式。
    fn status_right_now(&self) -> String {
        let key = match self.sort {
            SortKey::Name => "名称",
            SortKey::Date => "日期",
            SortKey::Kind => "类型",
            SortKey::Size => "大小",
        };
        format!(
            "{} {} · {}",
            key,
            // 与列头同一套指示符（▲/▼），别一个 ↑ 一个 ▲。
            if self.asc { "\u{25B2}" } else { "\u{25BC}" },
            if self.view == ViewMode::Grid { "图标" } else { "列表" }
        )
    }

    fn toggle_sort(&mut self, key: SortKey) {
        self.menu = None;
        self.armed = false;
        if self.sort == key {
            self.asc = !self.asc;
        } else {
            self.sort = key;
            self.asc = true;
        }
        self.list();
        save_prefs(self.sort, self.asc, self.view);
        eprintln!(
            "[files] sort {:?} asc={}",
            match self.sort {
                SortKey::Name => "name",
                SortKey::Size => "size",
                SortKey::Kind => "kind",
                SortKey::Date => "date",
            },
            self.asc
        );
    }

    /// 列表 ⇄ 图标网格：只换布局，选中与剪贴板都保留。
    fn toggle_view(&mut self) {
        self.menu = None;
        self.armed = false;
        self.view = match self.view {
            ViewMode::List => ViewMode::Grid,
            ViewMode::Grid => ViewMode::List,
        };
        self.status = self.status_line();
        // 换布局是整窗重排：旧帧的行/页残留不会落在新帧的间隙里。
        FormaPlatform::request_full_repaint();
        save_prefs(self.sort, self.asc, self.view);
        eprintln!(
            "[files] view={}",
            match self.view {
                ViewMode::List => "list",
                ViewMode::Grid => "grid",
            }
        );
    }

    fn full(&self, i: usize) -> Option<String> {
        let e = self.entries.get(i)?;
        Some(format!("{}/{}", self.cwd.trim_end_matches('/'), e.name))
    }

    /// 当前选中的全部行：主项在前，其余按行号升序。
    fn selected_rows(&self) -> Vec<usize> {
        let mut v = Vec::with_capacity(self.marks.len() + 1);
        if let Some(s) = self.sel {
            v.push(s);
        }
        for m in &self.marks {
            if Some(*m) != self.sel {
                v.push(*m);
            }
        }
        v
    }

    fn clear_marks(&mut self) {
        if !self.marks.is_empty() {
            self.marks.clear();
        }
    }

    fn toggle_mark(&mut self, i: usize) {
        if self.marks.contains(&i) {
            self.marks.retain(|m| *m != i);
        } else if self.sel != Some(i) {
            self.marks.push(i);
            self.marks.sort_unstable();
        } else if let Some(next) = self.marks.pop() {
            // 取消主项：把剩下的最后一项升为主项，保持"主项永远在选中集里"。
            self.sel = Some(next);
        } else {
            self.sel = None;
        }
        self.status = self.status_line();
    }

    /// Shift 连选：主项不动，把 `i` 到主项之间的行全部并入。
    fn extend_to(&mut self, i: usize) {
        let Some(anchor) = self.sel else {
            self.sel = Some(i);
            self.status = self.status_line();
            return;
        };
        let (lo, hi) = if anchor <= i { (anchor, i) } else { (i, anchor) };
        self.marks.clear();
        for r in lo..=hi {
            if r != anchor && r < self.entries.len() {
                self.marks.push(r);
            }
        }
        self.status = self.status_line();
    }

    /// 键盘上下移动（Shift = 扩选到新位置，Ctrl 不参与）。
    fn move_sel(&mut self, delta: isize, extend: bool) {
        if self.entries.is_empty() {
            return;
        }
        let n = self.entries.len();
        let cur = self.sel.unwrap_or(if delta > 0 { usize::MAX } else { 0 });
        let next = if delta > 0 {
            if cur == usize::MAX { 0 } else { (cur + 1).min(n - 1) }
        } else {
            cur.saturating_sub(1).min(n - 1)
        };
        if extend {
            if self.sel.is_none() {
                self.sel = Some(next);
            } else {
                self.extend_to(next);
            }
        } else {
            self.sel = Some(next);
            self.marks.clear();
        }
        self.status = self.status_line();
    }

    fn select_all(&mut self) {
        if self.entries.is_empty() {
            return;
        }
        self.sel = Some(0);
        self.marks = (1..self.entries.len()).collect();
        self.status = self.status_line();
    }

    // ── 行内重命名 ──────────────────────────────────────────────────

    fn start_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(i) = self.sel else {
            self.status = "先选中一项".to_string();
            return;
        };
        let Some(e) = self.entries.get(i) else { return };
        let name = e.name.clone();
        let buf = Rc::new(RefCell::new(name.clone()));
        let b = buf.clone();
        let input = cx.new(|cx| {
            let mut s = TextInputState::new(name, cx)
                .bare()
                .bare_fg(rgba_of(0xEE_F3_FB).into());
            s.cursor_to_end();
            s.on_change(move |t, _cx| {
                *b.borrow_mut() = t.to_string();
            });
            s
        });
        // 真焦点：击键经 gpui 的 focus 通路进 `EntityInputHandler` / on_key_down，
        // 不是原始字节。窗口级焦点换到输入框后，根节点的 key handler 仍在其
        // 祖先路径上，Enter/Esc 由根节点收尾。
        let handle = input.read(cx).focus_handle().clone();
        window.focus(&handle, cx);
        self.menu = None;
        self.armed = false;
        self.rename = Some(Rename {
            row: i,
            buf,
            input,
        });
        self.status = format!("重命名 {}：Enter 确认，Esc 取消", e.name);
        cx.notify();
    }

    fn commit_rename(&mut self, cx: &mut Context<Self>) {
        let Some(r) = self.rename.take() else { return };
        let name = r.buf.borrow().trim().to_string();
        let old = self.entries.get(r.row).map(|e| e.name.clone()).unwrap_or_default();
        if name.is_empty() || name == old || name.contains('/') {
            self.status = if name.is_empty() {
                "名字不能为空".to_string()
            } else {
                "未重命名".to_string()
            };
            cx.notify();
            return;
        }
        let dir = self.cwd.trim_end_matches('/').to_string();
        let src = format!("{dir}/{old}");
        let dst = format!("{dir}/{name}");
        let ok = std::fs::rename(&src, &dst).is_ok();
        eprintln!("[files] rename {} -> {} ok={}", old, name, ok);
        self.list();
        if ok {
            self.sel = self.entries.iter().position(|e| e.name == name);
            self.marks.clear();
            self.status = format!("已重命名为 {name}");
        } else {
            self.status = format!("重命名失败 {old}");
        }
        cx.notify();
    }

    fn cancel_rename(&mut self, cx: &mut Context<Self>) {
        if self.rename.take().is_some() {
            self.status = "已取消重命名".to_string();
            cx.notify();
        }
    }

    /// 根节点的键处理（`.oui` 根 track 焦点 + Rust 侧注册）。键来自 gpui 的
    /// `KeyDownEvent`，修饰键直接读 keystroke，不查全局快照。
    fn key(&mut self, evt: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let k = evt.keystroke.key.as_str();
        let m = evt.keystroke.modifiers;
        // 重命名中：只认 Enter/Esc（其余键归输入框，别再触发目录跳转）。
        if self.rename.is_some() {
            match k {
                "enter" => self.commit_rename(cx),
                "escape" => self.cancel_rename(cx),
                _ => {}
            }
            return;
        }
        let ctrl = m.control || m.platform;
        // Alt+← / Alt+→：历史前后退（浏览器的肌肉记忆）。
        if m.alt && !ctrl {
            match k {
                "left" => {
                    self.go_back();
                    cx.notify();
                    return;
                }
                "right" => {
                    self.go_forward();
                    cx.notify();
                    return;
                }
                _ => {}
            }
        }
        match (k, ctrl, m.shift) {
            ("c", true, _) => {
                self.mark(false);
                cx.notify();
            }
            ("x", true, _) => {
                self.mark(true);
                cx.notify();
            }
            ("v", true, _) => {
                self.paste();
                cx.notify();
            }
            ("a", true, _) => {
                self.select_all();
                cx.notify();
            }
            ("f2", _, _) => {
                self.want_rename = true;
                cx.notify();
            }
            ("delete", _, _) => {
                self.delete_armed();
                cx.notify();
            }
            ("enter", _, _) => {
                if let Some(i) = self.sel {
                    self.open(i);
                    cx.notify();
                }
            }
            ("backspace", _, _) | ("left", _, _) => {
                self.up();
                cx.notify();
            }
            ("down", _, _) => {
                self.move_sel(1, m.shift);
                cx.notify();
            }
            ("up", _, _) => {
                self.move_sel(-1, m.shift);
                cx.notify();
            }
            ("escape", _, _) => {
                if self.menu.is_some() {
                    self.close_menu();
                } else {
                    self.clear_marks();
                    self.status = self.status_line();
                }
                cx.notify();
            }
            _ => {}
        }
    }

    /// 换目录的唯一入口：压历史、清选择、重列。
    fn goto(&mut self, path: String) {
        if path == self.cwd {
            return;
        }
        self.back.push(self.cwd.clone());
        // 新的导航打断前进栈（同浏览器语义）。
        self.fwd.clear();
        self.cwd = path;
        self.sel = None;
        self.marks.clear();
        self.menu = None;
        self.armed = false;
        self.rename = None;
        self.list();
        eprintln!("[files] goto {}", self.cwd);
    }

    fn go_back(&mut self) {
        let Some(p) = self.back.pop() else {
            self.status = "没有可后退的历史".to_string();
            return;
        };
        self.fwd.push(self.cwd.clone());
        self.cwd = p;
        self.sel = None;
        self.marks.clear();
        self.list();
    }

    fn go_forward(&mut self) {
        let Some(p) = self.fwd.pop() else {
            self.status = "没有可前进的历史".to_string();
            return;
        };
        self.back.push(self.cwd.clone());
        self.cwd = p;
        self.sel = None;
        self.marks.clear();
        self.list();
    }

    fn parts(&self) -> Vec<(String, String)> {
        crumb_parts(&self.cwd)
    }

    fn nav_to(&mut self, i: usize) {
        if let Some((_, p)) = self.parts().get(i) {
            let p = p.clone();
            self.goto(p);
        }
    }

    /// 一次点击 = 选中；再点同一条 = 打开（不用等双击）。
    /// Ctrl 点 = 加选/减选，Shift 点 = 连选（修饰键从平台快照读，鼠标事件
    /// 本身不带 modifiers）。
    fn click(&mut self, i: usize) {
        eprintln!("[files] click i={i} sel={:?} menu={:?}", self.sel, self.menu);
        if i >= self.entries.len() {
            // 点在列表空白处：收菜单、清选择。
            self.close_menu();
            self.sel = None;
            self.marks.clear();
            self.status = self.status_line();
            return;
        }
        let mods = FormaPlatform::current_modifiers();
        if mods.control || mods.platform {
            if self.sel.is_none() {
                self.sel = Some(i);
                self.status = self.status_line();
            } else {
                self.toggle_mark(i);
            }
            self.armed = false;
            self.menu = None;
            return;
        }
        if mods.shift && self.sel.is_some() {
            self.extend_to(i);
            self.armed = false;
            self.menu = None;
            return;
        }
        self.marks.clear();
        if self.menu.is_some() {
            self.close_menu();
            self.sel = Some(i);
            self.status = self.status_line();
            return;
        }
        if self.sel == Some(i) {
            self.open(i);
        } else {
            self.sel = Some(i);
            self.armed = false;
            self.status = self.status_line();
        }
    }

    fn open(&mut self, i: usize) {
        self.menu = None;
        self.armed = false;
        let Some(e) = self.entries.get(i).cloned() else {
            return;
        };
        let full = self.full(i).unwrap_or_default();
        if e.dir {
            self.goto(full);
            eprintln!("[files] enter {}", self.cwd);
            return;
        }
        // 文件：交给编辑器（不是 GUI 程序，输出落控制台，不阻塞本进程）。
        eprintln!("[files] open {}", full);
        match spawn_with_arg("/Apps/system/editor/editor", &full) {
            Some(pid) => self.status = format!("已打开 {} (pid {})", e.name, pid),
            None => self.status = format!("打开失败 {}", e.name),
        }
    }

    fn up(&mut self) {
        let trimmed = self.cwd.trim_end_matches('/').to_string();
        let parent = if trimmed.is_empty() || trimmed == "/" {
            "/".to_string()
        } else if let Some(pos) = trimmed.rfind('/') {
            if pos == 0 {
                "/".to_string()
            } else {
                trimmed[..pos].to_string()
            }
        } else {
            "/".to_string()
        };
        self.goto(parent);
    }

    fn locate(&mut self, i: usize) {
        if let Some((_, p)) = self.places.get(i) {
            let p = p.clone();
            self.goto(p);
        }
    }

    // ── 右键菜单 ────────────────────────────────────────────────────

    /// 右键第 `i` 行：选中它、算好菜单落点（贴着该行下沿、与列表左沿对齐）。
    /// 列表首行上沿在客户区内 y≈76（工具栏 40 + 列头 24 + 外边距 8 + 内边距 8 再扣一点），
    /// 行高 26 + 间距 2 = 28 一行。
    fn open_menu(&mut self, i: usize) {
        if i >= self.entries.len() {
            self.close_menu();
            return;
        }
        self.sel = Some(i);
        self.menu = Some(i);
        self.armed = false;
        // 落点跟着**指针**走：菜单是绝对定位浮层，坐标系就是主 shell（占满窗口），
        // 所以窗口局部坐标可以直接用。比按行号硬算（76 + i*28）稳——滚动、
        // 网格视图、窗口缩放都不会飘。
        let (mut x, mut y): (f32, f32) = match objectui_forma::pointer_pos() {
            Some((mx, my)) => (mx + 2.0, my + 2.0),
            None => (170.0, 76.0 + (i as f32) * 28.0 + 30.0),
        };
        const MENU_W: f32 = 150.0;
        const MENU_H: f32 = 256.0; // 8 项 × 28 + 间距 + 上下 padding（多算一点，只用于夹取）
        x = x.min(WIN_W as f32 - MENU_W - 6.0).max(6.0);
        y = y.min(WIN_H as f32 - MENU_H - 6.0).max(6.0);
        self.status = self.status_line();
        self.menu_pos = (x, y);
        eprintln!("[files] ctx row {i} at {:?}", self.menu_pos);
    }

    fn close_menu(&mut self) {
        if self.menu.is_some() {
            self.menu = None;
            self.armed = false;
            self.status = self.status_line();
        }
    }

    fn menu_open_sel(&mut self, cx: &mut Context<Self>) {
        if let Some(i) = self.menu {
            self.open(i);
            cx.notify();
        }
    }

    fn menu_mark(&mut self, cut: bool) {
        self.mark(cut);
    }

    /// 右键菜单「重命名」：只是排队，真夺取焦点在下一帧 render（那里有 Window）。
    fn menu_rename(&mut self) {
        if self.menu.is_some() {
            self.sel = self.menu;
        }
        self.menu = None;
        self.armed = false;
        self.want_rename = true;
    }

    /// 两段式删除：第一下只把菜单文案换成「确认删除 …」，第二下真删。
    /// 多选时一次删掉选中集里的全部项。
    fn delete_armed(&mut self) {
        let mut rows = self.selected_rows();
        if rows.is_empty() {
            if let Some(i) = self.menu {
                rows.push(i);
            }
        }
        rows.retain(|i| *i < self.entries.len());
        if rows.is_empty() {
            self.status = "先选中一项".to_string();
            return;
        }
        if !self.armed {
            self.armed = true;
            self.menu = Some(rows[0]);
            self.status = if rows.len() == 1 {
                format!("删除 {}？再按一次确认", self.entries[rows[0]].name)
            } else {
                format!("删除选中的 {} 项？再按一次确认", rows.len())
            };
            return;
        }
        let mut ok_n = 0usize;
        let mut fail = 0usize;
        for i in rows.iter().rev().copied() {
            let e = self.entries[i].clone();
            let Some(full) = self.full(i) else { continue };
            let ok = if e.dir {
                std::fs::remove_dir_all(&full).is_ok()
            } else {
                std::fs::remove_file(&full).is_ok()
            };
            eprintln!("[files] delete {} ok={}", full, ok);
            if ok {
                ok_n += 1;
            } else {
                fail += 1;
            }
        }
        self.armed = false;
        self.menu = None;
        self.sel = None;
        self.marks.clear();
        self.list();
        self.status = if fail == 0 {
            format!("已删除 {ok_n} 项")
        } else {
            format!("已删除 {ok_n} 项，{fail} 项失败")
        };
    }

    /// 新建文件夹：`新建文件夹`、`新建文件夹 2`… 取第一个不撞的名字。
    fn new_folder(&mut self) {
        let base = "新建文件夹".to_string();
        let mut name = base.clone();
        let mut n = 2;
        while self.entries.iter().any(|e| e.name == name) {
            name = format!("{} {}", base, n);
            n += 1;
            if n > 200 {
                break;
            }
        }
        let path = format!("{}/{}", self.cwd.trim_end_matches('/'), name);
        let ok = std::fs::create_dir(&path).is_ok();
        eprintln!("[files] mkdir {} ok={}", path, ok);
        self.menu = None;
        self.armed = false;
        self.list();
        if ok {
            self.sel = self.entries.iter().position(|e| e.name == name);
            self.status = self.status_line();
        } else {
            self.status = format!("新建失败 {}", name);
        }
    }

    fn clip_len(&self) -> usize {
        self.clip.as_ref().map(|(p, _)| p.len()).unwrap_or(0)
    }

    /// 记下「要复制 / 要移动」的路径（多选时全部）。
    fn mark(&mut self, cut: bool) {
        self.menu = None;
        self.armed = false;
        let rows = self.selected_rows();
        if rows.is_empty() {
            self.status = "先选中一项".to_string();
            return;
        }
        let mut paths = Vec::with_capacity(rows.len());
        for i in rows {
            if let Some(p) = self.full(i) {
                paths.push(p);
            }
        }
        if paths.is_empty() {
            return;
        }
        let n = paths.len();
        let first = self
            .sel
            .and_then(|i| self.entries.get(i))
            .map(|e| e.name.clone())
            .unwrap_or_default();
        self.clip = Some((paths, cut));
        self.status = if n == 1 {
            format!("{}：{}", if cut { "待移动" } else { "待复制" }, first)
        } else {
            format!("{} {} 项", if cut { "待移动" } else { "待复制" }, n)
        };
        eprintln!("[files] clip {} items cut={}", n, cut);
    }

    fn paste(&mut self) {
        self.menu = None;
        self.armed = false;
        let Some((paths, cut)) = self.clip.clone() else {
            self.status = "剪贴板是空的".to_string();
            return;
        };
        let mut done = 0usize;
        for src in paths {
            let name = src.rsplit('/').next().unwrap_or("file").to_string();
            let dir = self.cwd.trim_end_matches('/').to_string();
            let naive = format!("{dir}/{name}");
            let dst = if cut {
                if naive == src {
                    // 同目录剪切 = 空操作。
                    continue;
                }
                naive
            } else {
                // 复制：不覆盖（`unique_dst` 撞名就 `名字 (2)`），同目录复制也
                // 真的会产出一份副本——原来这里 `continue`，什么都不会发生。
                unique_dst(&dir, &name)
            };
            let ok = if cut {
                std::fs::rename(&src, &dst).is_ok()
            } else {
                copy_path(&src, &dst, 0)
            };
            if ok {
                done += 1;
            } else {
                eprintln!("[files] paste failed {} -> {}", src, dst);
            }
        }
        if cut {
            self.clip = None;
        }
        self.list();
        self.status = format!("粘贴完成 {} 项", done);
        eprintln!("[files] paste {} items cut={}", done, cut);
    }

    /// 列头箭头：当前排序那一列显示 ↑/↓，其余列空。
    fn arrows(&self) -> [String; 4] {
        let mark = |k: SortKey| -> String {
            if self.sort == k {
                if self.asc {
                    "\u{25B2}".to_string() // ▲ 升序
                } else {
                    "\u{25BC}".to_string() // ▼ 降序
                }
            } else {
                String::new()
            }
        };
        [
            mark(SortKey::Name),
            mark(SortKey::Date),
            mark(SortKey::Kind),
            mark(SortKey::Size),
        ]
    }

    fn snap(&self) -> Snap {
        Snap {
            crumb: self.cwd.clone(),
            crumb_parts: self.parts().into_iter().map(|p| p.0).collect(),
            names: self.entries.iter().map(|e| e.name.clone()).collect(),
            metas: self
                .entries
                .iter()
                .map(|e| {
                    if e.dir {
                        // 目录没有大小，留空；「类型」列已经写着「目录」。
                        String::new()
                    } else {
                        human_size(e.size)
                    }
                })
                .collect(),
            kinds: self
                .entries
                .iter()
                .map(|e| kind_label(&e.name, e.dir).to_string())
                .collect(),
            dates: self
                .entries
                .iter()
                .map(|e| fmt_date(e.mtime))
                .collect(),
            dirs: self.entries.iter().map(|e| e.dir).collect(),
            sel: self.sel.map(|s| s as i32).unwrap_or(-1),
            marks: self.marks.iter().map(|m| *m as i32).collect(),
            rename_row: self.rename.as_ref().map(|r| r.row as i32).unwrap_or(-1),
            status: self.status.clone(),
            status_right: self.status_right_now(),
            places: self.places.iter().map(|p| p.0.clone()).collect(),
            grid: self.view == ViewMode::Grid,
            menu_open: self.menu.is_some(),
            menu_x: self.menu_pos.0,
            menu_y: self.menu_pos.1,
            can_open: self.sel.is_some(),
            can_clip: self.sel.is_some(),
            can_paste: self.clip_len() > 0,
            delete_label: if self.armed {
                format!(
                    "确认删除 {}",
                    self.sel
                        .and_then(|i| self.entries.get(i))
                        .map(|e| e.name.clone())
                        .unwrap_or_default()
                )
            } else if self.sel.is_some() {
                "删除".to_string()
            } else {
                "删除".to_string()
            },
            arrows: self.arrows(),
            drag_over: objectui_forma::drag_over(),
        }
    }
}

static FIRST_FRAME: AtomicBool = AtomicBool::new(true);
/// 右键菜单上一帧开没开：开/合一瞬间要整窗重画（逐图元 damage 算不出
/// "露出来的旧内容"，会留下残影——和 terminal 设置面板同一个坑）。
static LAST_MENU: AtomicBool = AtomicBool::new(false);
/// 上一帧指针是不是正拖着东西悬在本窗上（沿边缘翻一次要整窗重画）。
static LAST_OVER: AtomicBool = AtomicBool::new(false);

impl Render for Files {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if FIRST_FRAME.swap(false, Ordering::SeqCst) {
            window.set_window_title("文件");
            eprintln!("[files] ready");
            eprintln!("FILES READY");
        }
        // 视图只读控制器：快照推进 ctl，再把 ctl 交给生成的 view 函数
        // （视图读控制器，不能读正在渲染的 Files 自己）。
        if self.want_rename && self.rename.is_none() {
            self.want_rename = false;
            self.start_rename(window, cx);
        }
        let snap = self.snap();
        let ctl_entity = self.ctl.clone();
        let rename_input = self
            .rename
            .as_ref()
            .map(|r| r.input.clone())
            .unwrap_or_else(|| self.rename_dummy.clone());
        ctl_entity.update(&mut *cx, |c, cx| {
            // 输入实体不进快照（Entity 不比内容），直接推给控制器。
            c.rename_input = rename_input;
            c.apply(snap, cx)
        });
        let menu_open = self.menu.is_some();
        // 右键菜单：`.oui` 里的 CtxMenu 组件（自带绝对定位），slot 注入。
        let over_now = objectui_forma::drag_over();
        let mut overlay: Vec<AnyElement> = Vec::new();
        if menu_open {
            let mctl = objectui_bridge::BridgeRef::new(self.ctl.clone());
            overlay.push(view::CtxMenu(&mut *cx, mctl).into_any_element());
        }
        if LAST_OVER.swap(over_now, Ordering::SeqCst) != over_now {
            FormaPlatform::request_full_repaint();
        }
        if LAST_MENU.swap(menu_open, Ordering::SeqCst) != menu_open {
            FormaPlatform::request_full_repaint();
            eprintln!("[files] menu overlay {menu_open}");
        }
        let ctl = objectui_bridge::BridgeRef::new(ctl_entity);
        eprintln!(
            "[files] render status={:?} ctl={:?}",
            self.status,
            self.ctl.read(cx).status
        );
        let shell = view::FilesShell(&mut *cx, ctl, overlay);
        // 键盘：根节点 track 焦点 + 注册 on_key_down。这是 gpui 的真 dispatch
        // 通路（焦点节点 → 祖先路径，键进 KeyDownEvent），不是进程级原始字节
        // sink。重命名时焦点会被输入框抢走，根节点仍在祖先路径上，Enter/Esc
        // 由它收尾。
        let focus = self.focus.clone();
        let me = cx.entity();
        if !focus.is_focused(window) && self.rename.is_none() {
            window.focus(&focus, cx);
        }
        div()
            .size_full()
            .track_focus(&focus)
            .on_key_down(move |evt: &KeyDownEvent, win: &mut Window, cx: &mut App| {
                let _ = me.update(cx, |this, cx| this.key(evt, win, cx));
            })
            .child(shell)
    }
}

fn main() {
    std::panic::set_hook(Box::new(|info| {
        eprintln!("[files] panicked at {}", info);
    }));
    let mut platform = None;
    for attempt in 1..=200 {
        match FormaPlatform::new_sized(WIN_W, WIN_H) {
            Ok(p) => {
                platform = Some(p);
                break;
            }
            Err(e) => {
                eprintln!("[files] platform attempt {attempt} failed: {e:#}");
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
        }
    }
    let Some(platform) = platform else {
        eprintln!("[files] giving up: svc:ui unreachable");
        return;
    };
    eprintln!("[files] platform ok");

    let mut options = WindowOptions::default();
    options.kind = WindowKind::Normal;
    options.show = true;
    options.focus = true;
    options.window_bounds = Some(WindowBounds::Windowed(Bounds::new(
        gpui::point(px(WIN_X as f32), px(WIN_Y as f32)),
        gpui::size(px(WIN_W as f32), px(WIN_H as f32)),
    )));

    Application::with_platform(Rc::new(platform)).run(move |app: &mut App| {
        if let Err(e) = app.open_window(options, |_window, cx| cx.new(Files::new)) {
            eprintln!("[files] open_window failed: {e:#}");
        }
        // 拖放落点（§6.13）：别的窗口拖过来的文本先落到串口留痕。
        // 真正的"把路径当导航目标"要等目录模型的 API，这里先证明通道通了。
        objectui_forma::set_drop_sink(Some(Box::new(move |x: i32, y: i32, text: &str| {
            eprintln!(
                "[files] drop at ({x},{y}) bytes={} text={text:?}",
                text.len()
            );
        })));
        eprintln!("[files] window opened");
    });
}
