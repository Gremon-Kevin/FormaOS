//! devmgr 设备管理 TUI（textkit 实现）。

use textkit::i18n;
use textkit::style::{Theme, Tone};
use textkit::table::{Column, Row, Table};
use textkit::widgets::{Hint, Tab, Tabs};
use textkit::{App, Key, Line, Screen, UiEvent, ViewState};

use super::*;

fn t(text: &str) -> String {
    i18n::tr_text(text)
}

fn hint(label: &str, key: Key) -> Hint {
    Hint::clickable(t(label), key)
}

fn list_hints() -> Vec<Hint> {
    vec![
        hint("↑/↓ 移动", Key::Other),
        hint("Enter/→ 详情", Key::Enter),
        hint("Tab 切换", Key::Tab),
        hint("F5 刷新", Key::F(5)),
        hint("/ 查找", Key::Char('/')),
        hint("? 帮助", Key::Char('?')),
        hint("Ctrl-C 退出", Key::CtrlC),
    ]
}

fn detail_hints() -> Vec<Hint> {
    vec![
        hint("↑/↓ 选择", Key::Other),
        hint("Space/Enter 进入", Key::Enter),
        hint("←/→ 切换", Key::Right),
        hint("Esc 返回", Key::Esc),
        hint("Ctrl-C 退出", Key::CtrlC),
    ]
}

fn read_hints() -> Vec<Hint> {
    vec![
        hint("↑/↓ 滚动", Key::Other),
        hint("Tab 切换", Key::Tab),
        hint("Esc 返回", Key::Esc),
        hint("? 帮助", Key::Char('?')),
        hint("Ctrl-C 退出", Key::CtrlC),
    ]
}

fn tabs(active: usize) -> Tabs {
    Tabs::new(
        vec![
            Tab::new(t("设备")),
            Tab::new(t("驱动")),
            Tab::new(t("/dev")),
        ],
        active,
    )
}

struct View {
    screen: Screen,
}

fn make(
    title: String,
    right: String,
    tabs: Option<Tabs>,
    subtitle: Option<String>,
    body: Vec<Line>,
    selectable: Vec<usize>,
    italic: Vec<usize>,
    hints: Vec<Hint>,
    status: String,
) -> View {
    View {
        screen: Screen {
            title,
            right,
            tabs,
            subtitle,
            body,
            selectable,
            italic,
            hints,
            status,
        },
    }
}

fn header_right(root: bool) -> String {
    if root { t("root") } else { t("只读") }
}

fn devices_view(
    devices: &[DevView],
    filter: &str,
    cols: usize,
    theme: &Theme,
    mode: textkit::RenderMode,
) -> View {
    let needle = filter.to_lowercase();
    let mut table = Table::new(vec![
        Column::fixed("名称", 16),
        Column::fixed("class", 10),
        Column::fixed("state", 9),
        Column::right("slot", 6),
        Column::fixed("kind", 8),
        Column::flex("说明", 1),
        Column::right("active", 8),
    ])
    .empty(t("（没有匹配的设备）"));
    for dev in devices {
        if !needle.is_empty()
            && !dev.name.to_lowercase().contains(&needle)
            && !dev_class_name(dev.class).contains(&needle)
        {
            continue;
        }
        table = table.row(Row::new(vec![
            dev.name.clone(),
            dev_class_name(dev.class).into(),
            dev_state_name(dev.state).into(),
            dev.slot.to_string(),
            (if dev.kernel { "kernel" } else { "user" }).into(),
            (if dev.kernel { "内核驱动" } else { "用户态驱动" }).into(),
            (if dev.active { "yes" } else { "no" }).into(),
        ]));
    }
    let render = table.render(cols, theme, mode.ascii);
    make(
        t("设备管理器 · 设备"),
        header_right(unsafe { libc::geteuid() } == 0),
        Some(tabs(0)),
        if filter.is_empty() {
            None
        } else {
            Some(format!("{}: {filter}", t("查找")))
        },
        render.lines,
        render.selectable,
        render.italic,
        list_hints(),
        String::new(),
    )
}

fn kmods_view(
    kmods: &[KmodView],
    filter: &str,
    cols: usize,
    theme: &Theme,
    mode: textkit::RenderMode,
) -> View {
    let needle = filter.to_lowercase();
    let mut table = Table::new(vec![
        Column::fixed("名称", 14),
        Column::right("slot", 6),
        Column::fixed("version", 10),
        Column::flex("path", 1),
        Column::right("state", 10),
    ])
    .empty(t("（没有 kmod 状态）"));
    for kmod in kmods {
        if !needle.is_empty() && !kmod.name.to_lowercase().contains(&needle) {
            continue;
        }
        table = table.row(Row::new(vec![
            kmod.name.clone(),
            kmod.slot.to_string(),
            kmod.version.clone(),
            kmod.path.clone(),
            kmod.state.clone(),
        ]));
    }
    let render = table.render(cols, theme, mode.ascii);
    make(
        t("设备管理器 › 驱动 / kmod"),
        header_right(unsafe { libc::geteuid() } == 0),
        Some(tabs(1)),
        if filter.is_empty() {
            None
        } else {
            Some(format!("{}: {filter}", t("查找")))
        },
        render.lines,
        render.selectable,
        render.italic,
        list_hints(),
        String::new(),
    )
}

fn namespace_view(
    ns: &[NsView],
    cols: usize,
    theme: &Theme,
    mode: textkit::RenderMode,
) -> View {
    let mut table = Table::new(vec![
        Column::flex("name", 2),
        Column::fixed("kind", 8),
        Column::right("port", 8),
    ])
    .empty(t("（没有 dev/ 命名空间条目）"));
    for entry in ns {
        table = table.row(Row::new(vec![
            entry.name.clone(),
            entry.kind.to_string(),
            entry.port.to_string(),
        ]));
    }
    let render = table.render(cols, theme, mode.ascii);
    make(
        t("设备管理器 › /dev 命名空间"),
        t("只读"),
        Some(tabs(2)),
        None,
        render.lines,
        Vec::new(),
        Vec::new(),
        read_hints(),
        String::new(),
    )
}

fn device_view(
    dev: &DevView,
    focus: bool,
    cols: usize,
    theme: &Theme,
    mode: textkit::RenderMode,
) -> View {
    let mut fields = Table::new(vec![
        Column::fixed("项目", 12),
        Column::flex("值", 3),
        Column::flex("说明", 2),
    ])
    .header(false)
    .rule(false);
    fields = fields
        .row(Row::plain(vec!["名称".into(), dev.name.clone(), String::new()]))
        .row(Row::plain(vec!["class".into(), dev_class_name(dev.class).into(), "设备类别".into()]))
        .row(Row::plain(vec!["state".into(), dev_state_name(dev.state).into(), "驱动/绑定状态".into()]))
        .row(Row::plain(vec![
            "kind".into(),
            (if dev.kernel { "kernel" } else { "user" }).into(),
            "驱动类型".into(),
        ]))
        .row(Row::plain(vec!["slot".into(), dev.slot.to_string(), "设备表槽位".into()]))
        .row(Row::plain(vec![
            "active".into(),
            (if dev.active { "yes" } else { "no" }).into(),
            String::new(),
        ]));
    let render = fields.render(cols, theme, mode.ascii);
    let mut body = render.lines;
    body.push(Line::new());
    body.push(Line::styled(format!("  {}", t("操作")), theme.accent));
    let root = unsafe { libc::geteuid() } == 0;
    let allowed = root && !dev.kernel && ondemand_for_class(dev.class).is_some();
    let mut ops = Table::new(vec![
        Column::fixed("操作", 12),
        Column::fixed("值", 18),
        Column::flex("说明", 1),
    ])
    .header(false)
    .rule(false);
    for (label, note) in [
        ("绑定驱动", "启动 bindclass 对应的用户态驱动服务"),
        ("解绑驱动", "停止该用户态驱动服务"),
        ("重置设备", "stop + start 驱动服务"),
    ] {
        ops = ops.row(Row::new(vec![
            t(label),
            if allowed { t("[执行]") } else { t("[—]") },
            if dev.kernel {
                t("内核驱动不支持")
            } else if !root {
                t("需要 root")
            } else if !allowed {
                t("没有 bindclass 驱动")
            } else {
                t(note)
            },
        ]));
    }
    let offset = body.len();
    let op_render = ops.render(cols, theme, mode.ascii);
    body.extend(op_render.lines);
    let selectable = op_render.selectable.iter().map(|i| i + offset).collect();
    let italic = op_render.italic.iter().map(|i| i + offset).collect();
    make(
        format!("{} › {} › {}", t("设备管理器"), t("设备"), dev.name),
        header_right(root),
        None,
        None,
        body,
        selectable,
        italic,
        detail_hints(),
        if focus {
            t("已进入操作项：←/→ 切换，Enter 执行，Esc 退出")
        } else {
            String::new()
        },
    )
}

fn kmod_view(
    kmod: &KmodView,
    focus: bool,
    cols: usize,
    theme: &Theme,
    mode: textkit::RenderMode,
) -> View {
    let mut fields = Table::new(vec![
        Column::fixed("项目", 12),
        Column::flex("值", 3),
        Column::flex("说明", 2),
    ])
    .header(false)
    .rule(false);
    fields = fields
        .row(Row::plain(vec!["名称".into(), kmod.name.clone(), String::new()]))
        .row(Row::plain(vec!["slot".into(), kmod.slot.to_string(), "kmod 槽位".into()]))
        .row(Row::plain(vec!["state".into(), kmod.state.clone(), "装载状态".into()]))
        .row(Row::plain(vec!["version".into(), kmod.version.clone(), String::new()]))
        .row(Row::plain(vec!["path".into(), kmod.path.clone(), String::new()]))
        .row(Row::plain(vec![
            "error".into(),
            if kmod.error.is_empty() { "-".into() } else { kmod.error.clone() },
            String::new(),
        ]));
    let render = fields.render(cols, theme, mode.ascii);
    let mut body = render.lines;
    body.push(Line::new());
    body.push(Line::styled(format!("  {}", t("操作")), theme.accent));
    let root = unsafe { libc::geteuid() } == 0;
    let mut ops = Table::new(vec![
        Column::fixed("操作", 12),
        Column::fixed("值", 18),
        Column::flex("说明", 1),
    ])
    .header(false)
    .rule(false);
    ops = ops
        .row(Row::new(vec![
            t("装载"),
            if root { t("[执行]") } else { t("[—]") },
            "kmod-load".into(),
        ]))
        .row(Row::new(vec![
            t("卸载"),
            if root { t("[执行]") } else { t("[—]") },
            "kmod-unload".into(),
        ]));
    let offset = body.len();
    let op_render = ops.render(cols, theme, mode.ascii);
    body.extend(op_render.lines);
    let selectable = op_render.selectable.iter().map(|i| i + offset).collect();
    let italic = op_render.italic.iter().map(|i| i + offset).collect();
    make(
        format!("{} › {} › {}", t("设备管理器"), t("驱动"), kmod.name),
        header_right(root),
        None,
        None,
        body,
        selectable,
        italic,
        detail_hints(),
        if focus {
            t("已进入操作项：←/→ 切换，Enter 执行，Esc 退出")
        } else {
            String::new()
        },
    )
}

fn help(app: &mut App) {
    app.help(
        &t("devmgr 帮助"),
        &[
            (&t("Tab / Shift-Tab"), &t("设备 / 驱动 / /dev")),
            (&t("↑/↓"), &t("移动")),
            (&t("Enter/→"), &t("进入详情")),
            (&t("Space/Enter"), &t("进入操作项")),
            (&t("←/→"), &t("切换/执行")),
            (&t("Esc"), &t("返回上一级")),
            (&t("F5"), &t("刷新")),
            (&t("/"), &t("查找")),
            (&t("Ctrl-C"), &t("退出")),
        ],
    );
}

fn apply_op(
    app: &mut App,
    dev: Option<&DevView>,
    op: usize,
    kmod: Option<&KmodView>,
) {
    let mut message = String::new();
    if let Some(kmod) = kmod {
        apply_kmod_op(&kmod.name, op, &mut message);
    } else if let Some(dev) = dev {
        apply_device_op(dev, op, &mut message);
    } else {
        return;
    }
    let tone = if message.contains("ok")
        || message.starts_with("bind ")
        || message.starts_with("unbind ")
        || message.starts_with("reset ")
    {
        Tone::Ok
    } else {
        Tone::Error
    };
    if !message.is_empty() {
        app.notify(message, tone);
    }
}

pub fn run() -> Option<i32> {
    let args: Vec<String> = std::env::args().collect();
    let mut app = App::enter_with(&args)?;
    let mut page = DevPage::Devices;
    let mut nav = ViewState::default();
    let mut filter = String::new();
    let mut focus = false;

    loop {
        let devices = load_devices_tui();
        let kmods = load_kmods_tui();
        let ns = load_namespace_tui();
        let theme = app.theme().clone();
        let mode = app.mode();
        let mut view = match &page {
            DevPage::Devices => devices_view(&devices, &filter, app.cols(), &theme, mode),
            DevPage::Kmods => kmods_view(&kmods, &filter, app.cols(), &theme, mode),
            DevPage::Namespace => namespace_view(&ns, app.cols(), &theme, mode),
            DevPage::Device(name) => match devices.iter().find(|dev| &dev.name == name) {
                Some(dev) => device_view(dev, focus, app.cols(), &theme, mode),
                None => {
                    page = DevPage::Devices;
                    continue;
                }
            },
            DevPage::Kmod(name) => match kmods.iter().find(|kmod| &kmod.name == name) {
                Some(kmod) => kmod_view(kmod, focus, app.cols(), &theme, mode),
                None => {
                    page = DevPage::Kmods;
                    continue;
                }
            },
            DevPage::Help => {
                page = DevPage::Devices;
                continue;
            }
        };
        if !filter.is_empty() && matches!(page, DevPage::Devices | DevPage::Kmods) {
            view.screen.status = format!("{}: {filter}", t("查找"));
        }
        app.draw(&view.screen, &mut nav);
        match app.event(&view.screen, &mut nav) {
            UiEvent::Key(Key::CtrlC) => break,
            UiEvent::Key(Key::Esc) => {
                if focus && matches!(page, DevPage::Device(_) | DevPage::Kmod(_)) {
                    focus = false;
                } else if !matches!(page, DevPage::Devices) {
                    page = DevPage::Devices;
                    nav.selected = 0;
                    nav.offset = 0;
                    focus = false;
                    filter.clear();
                }
            }
            UiEvent::Key(Key::Left) => {
                if focus {
                    if matches!(page, DevPage::Device(_) | DevPage::Kmod(_)) {
                        focus = false;
                    }
                } else if !matches!(page, DevPage::Devices) {
                    page = DevPage::Devices;
                    nav.selected = 0;
                    nav.offset = 0;
                    filter.clear();
                }
            }
            UiEvent::Key(Key::Up) | UiEvent::Key(Key::Char('k')) => {
                if matches!(page, DevPage::Namespace) {
                    nav.offset = nav.offset.saturating_sub(1);
                } else {
                    nav.selected = nav.selected.saturating_sub(1);
                    focus = false;
                }
            }
            UiEvent::Key(Key::Down) | UiEvent::Key(Key::Char('j')) => {
                if matches!(page, DevPage::Namespace) {
                    nav.offset = (nav.offset + 1)
                        .min(view.screen.body.len().saturating_sub(app.view_height()));
                } else {
                    nav.selected =
                        (nav.selected + 1).min(view.screen.selectable.len().saturating_sub(1));
                    focus = false;
                }
            }
            UiEvent::Key(Key::Home) => {
                if matches!(page, DevPage::Namespace) {
                    nav.offset = 0;
                } else {
                    nav.selected = 0;
                }
            }
            UiEvent::Key(Key::End) => {
                if matches!(page, DevPage::Namespace) {
                    nav.offset = view.screen.body.len().saturating_sub(app.view_height());
                } else {
                    nav.selected = view.screen.selectable.len().saturating_sub(1);
                }
            }
            UiEvent::Key(Key::PageUp) => {
                nav.selected = nav.selected.saturating_sub(app.view_height().max(3));
                nav.offset = nav.offset.saturating_sub(app.view_height().max(3));
            }
            UiEvent::Key(Key::PageDown) => {
                nav.selected = (nav.selected + app.view_height().max(3))
                    .min(view.screen.selectable.len().saturating_sub(1));
                nav.offset = (nav.offset + app.view_height().max(3))
                    .min(view.screen.body.len().saturating_sub(app.view_height()));
            }
            UiEvent::Key(Key::Tab) | UiEvent::Key(Key::Ctrl(b'i')) => {
                page = match page {
                    DevPage::Devices => DevPage::Kmods,
                    DevPage::Kmods => DevPage::Namespace,
                    DevPage::Namespace => DevPage::Devices,
                    DevPage::Device(_) | DevPage::Kmod(_) | DevPage::Help => DevPage::Devices,
                };
                nav.selected = 0;
                nav.offset = 0;
                focus = false;
                filter.clear();
            }
            UiEvent::Key(Key::BackTab) => {
                page = match page {
                    DevPage::Devices => DevPage::Namespace,
                    DevPage::Kmods => DevPage::Devices,
                    DevPage::Namespace => DevPage::Kmods,
                    DevPage::Device(_) | DevPage::Kmod(_) | DevPage::Help => DevPage::Devices,
                };
                nav.selected = 0;
                nav.offset = 0;
                focus = false;
                filter.clear();
            }
            UiEvent::Key(Key::F(5)) => app.notify(t("已刷新"), Tone::Ok),
            UiEvent::Key(Key::Char('1')) => {
                page = DevPage::Devices;
                nav.selected = 0;
                nav.offset = 0;
                focus = false;
                filter.clear();
            }
            UiEvent::Key(Key::Char('2')) => {
                page = DevPage::Kmods;
                nav.selected = 0;
                nav.offset = 0;
                focus = false;
                filter.clear();
            }
            UiEvent::Key(Key::Char('3')) => {
                page = DevPage::Namespace;
                nav.selected = 0;
                nav.offset = 0;
                focus = false;
                filter.clear();
            }
            UiEvent::Key(Key::Char('/')) => {
                if let Some(text) = app.prompt(&t("查找"), &t("过滤"), &filter) {
                    filter = text;
                    nav.selected = 0;
                    nav.offset = 0;
                    focus = false;
                }
            }
            UiEvent::Key(Key::Char('?')) => help(&mut app),
            UiEvent::Key(Key::Enter) | UiEvent::Key(Key::Char(' ')) | UiEvent::Key(Key::Right) => {
                match &page {
                    DevPage::Devices => {
                        let needle = filter.to_lowercase();
                        let visible: Vec<&DevView> = devices
                            .iter()
                            .filter(|dev| {
                                needle.is_empty()
                                    || dev.name.to_lowercase().contains(&needle)
                                    || dev_class_name(dev.class).contains(&needle)
                            })
                            .collect();
                        if let Some(dev) = visible.get(nav.selected) {
                            page = DevPage::Device(dev.name.clone());
                            nav.selected = 0;
                            focus = false;
                        }
                    }
                    DevPage::Kmods => {
                        let needle = filter.to_lowercase();
                        let visible: Vec<&KmodView> = kmods
                            .iter()
                            .filter(|kmod| {
                                needle.is_empty() || kmod.name.to_lowercase().contains(&needle)
                            })
                            .collect();
                        if let Some(kmod) = visible.get(nav.selected) {
                            page = DevPage::Kmod(kmod.name.clone());
                            nav.selected = 0;
                            focus = false;
                        }
                    }
                    DevPage::Device(name) => {
                        let Some(dev) = devices.iter().find(|dev| &dev.name == name) else {
                            page = DevPage::Devices;
                            continue;
                        };
                        if !focus {
                            focus = true;
                        } else {
                            apply_op(&mut app, Some(dev), nav.selected.min(2), None);
                        }
                    }
                    DevPage::Kmod(name) => {
                        let Some(kmod) = kmods.iter().find(|kmod| &kmod.name == name) else {
                            page = DevPage::Kmods;
                            continue;
                        };
                        if !focus {
                            focus = true;
                        } else {
                            apply_op(&mut app, None, nav.selected.min(1), Some(kmod));
                        }
                    }
                    DevPage::Namespace | DevPage::Help => {}
                }
            }
            UiEvent::Row(index) => {
                nav.selected = index;
                if matches!(page, DevPage::Device(_) | DevPage::Kmod(_)) {
                    focus = true;
                }
            }
            UiEvent::Open(index) => {
                nav.selected = index;
                match &page {
                    DevPage::Devices => {
                        let needle = filter.to_lowercase();
                        let visible: Vec<&DevView> = devices
                            .iter()
                            .filter(|dev| {
                                needle.is_empty()
                                    || dev.name.to_lowercase().contains(&needle)
                                    || dev_class_name(dev.class).contains(&needle)
                            })
                            .collect();
                        if let Some(dev) = visible.get(index) {
                            page = DevPage::Device(dev.name.clone());
                            nav.selected = 0;
                            focus = false;
                        }
                    }
                    DevPage::Kmods => {
                        let needle = filter.to_lowercase();
                        let visible: Vec<&KmodView> = kmods
                            .iter()
                            .filter(|kmod| {
                                needle.is_empty() || kmod.name.to_lowercase().contains(&needle)
                            })
                            .collect();
                        if let Some(kmod) = visible.get(index) {
                            page = DevPage::Kmod(kmod.name.clone());
                            nav.selected = 0;
                            focus = false;
                        }
                    }
                    DevPage::Device(name) => {
                        if let Some(dev) = devices.iter().find(|dev| &dev.name == name) {
                            apply_op(&mut app, Some(dev), index.min(2), None);
                        }
                    }
                    DevPage::Kmod(name) => {
                        if let Some(kmod) = kmods.iter().find(|kmod| &kmod.name == name) {
                            apply_op(&mut app, None, index.min(1), Some(kmod));
                        }
                    }
                    DevPage::Namespace | DevPage::Help => {}
                }
            }
            UiEvent::Key(_) | UiEvent::Scroll(_) | UiEvent::Resize | UiEvent::Tick | UiEvent::Ignored => {}
        }
    }
    Some(0)
}
