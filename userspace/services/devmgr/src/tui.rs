//! devmgr 设备管理 TUI（textkit 实现，交互基线见 0009）。
//!
//! 设备详情用「绑定到」选择器 + 解绑/重置动作；kmod 详情用装载/卸载动作。
//! 危险动作先确认，默认取消；没有两段式焦点。

use textkit::form::{Field, FieldAction, FieldTable};
use textkit::style::{Theme, Tone};
use textkit::table::{Column, Row, Table};
use textkit::widgets::{Hint, Tab, Tabs};
use textkit::{App, ConfirmDefault, Key, Line, PromptCheck, Screen, UiEvent, ViewState};
use textkit::i18n;

use super::*;

fn t(text: &str) -> String {
    i18n::tr_text(text)
}

fn hint(label: &str, key: Key) -> Hint {
    Hint::clickable(t(label), key)
}

fn list_hints(filterable: bool) -> Vec<Hint> {
    let mut hints = vec![
        hint("↑/↓ 移动", Key::Other),
        hint("Enter/→ 详情", Key::Enter),
        hint("Tab 分组", Key::Tab),
    ];
    if filterable {
        hints.push(hint("/ 过滤", Key::Char('/')));
    }
    hints.push(hint("F5 刷新", Key::F(5)));
    hints.push(hint("? 帮助", Key::Char('?')));
    hints.push(hint("Ctrl-C 退出", Key::CtrlC));
    hints
}

fn detail_hints() -> Vec<Hint> {
    vec![
        hint("Enter 执行", Key::Enter),
        hint("← 返回", Key::Left),
        hint("? 帮助", Key::Char('?')),
        hint("Ctrl-C 退出", Key::CtrlC),
    ]
}

fn read_hints() -> Vec<Hint> {
    vec![
        hint("↑/↓ 滚动", Key::Other),
        hint("Tab 分组", Key::Tab),
        hint("? 帮助", Key::Char('?')),
        hint("Ctrl-C 退出", Key::CtrlC),
    ]
}

fn is_root() -> bool {
    (unsafe { libc::geteuid() }) == 0
}

fn identity() -> String {
    if is_root() { t("root") } else { t("只读") }
}

fn state_text(state: u32) -> String {
    t(match dev_state_name(state) {
        "present" => "就绪",
        "bound" => "已绑定",
        "ready" => "就绪",
        "faulted" => "故障",
        other => other,
    })
}

fn state_tone(state: u32) -> Tone {
    match dev_state_name(state) {
        "faulted" => Tone::Error,
        "present" | "bound" | "ready" => Tone::Normal,
        _ => Tone::Muted,
    }
}

fn tabs(active: usize) -> Tabs {
    Tabs::new(
        vec![Tab::new(t("设备")), Tab::new(t("驱动")), Tab::new(t("命名空间"))],
        active,
    )
}

struct ListView {
    screen: Screen,
    names: Vec<String>,
}

struct DetailView {
    screen: Screen,
    fields: FieldTable,
    /// 字段区在 `body` 中的起始行。
    offset: usize,
}

fn make_screen(
    title: String,
    right: String,
    tabs: Option<Tabs>,
    subtitle: Option<String>,
    body: Vec<Line>,
    selectable: Vec<usize>,
    italic: Vec<usize>,
    hints: Vec<Hint>,
) -> Screen {
    Screen {
        title,
        right,
        identity: identity(),
        pending: 0,
        tabs,
        subtitle,
        body,
        selectable,
        italic,
        hints,
        message: None,
    }
}

fn devices_view(
    devices: &[DevView],
    filter: &str,
    cols: usize,
    theme: &Theme,
    mode: textkit::RenderMode,
) -> ListView {
    let needle = filter.to_lowercase();
    let mut table = Table::new(vec![
        Column::fixed("名称", 16),
        Column::fixed("class", 10),
        Column::fixed("状态", 8),
        Column::right("槽位", 5),
        Column::fixed("类型", 7),
        Column::flex("绑定", 1),
    ])
    .empty(t("（没有匹配的设备）"));
    let mut names = Vec::new();
    for dev in devices {
        if !needle.is_empty()
            && !dev.name.to_lowercase().contains(&needle)
            && !dev_class_name(dev.class).contains(&needle)
        {
            continue;
        }
        let bound = binding_for(&dev.name)
            .or_else(|| ondemand_for_class(dev.class))
            .unwrap_or_else(|| "-".to_string());
        table = table.row(
            Row::new(vec![
                dev.name.clone(),
                dev_class_name(dev.class).into(),
                state_text(dev.state),
                dev.slot.to_string(),
                if dev.kernel { t("内核") } else { t("用户态") },
                bound,
            ])
            .tone(state_tone(dev.state)),
        );
        names.push(dev.name.clone());
    }
    let render = table.render(cols, theme, mode.ascii);
    let subtitle = if filter.is_empty() {
        None
    } else {
        Some(format!("{}: {filter}   匹配 {}/{}", t("过滤"), names.len(), devices.len()))
    };
    ListView {
        screen: make_screen(
            t("设备管理器"),
            String::new(),
            Some(tabs(0)),
            subtitle,
            render.lines,
            render.selectable,
            render.italic,
            list_hints(true),
        ),
        names,
    }
}

fn kmods_view(
    kmods: &[KmodView],
    filter: &str,
    cols: usize,
    theme: &Theme,
    mode: textkit::RenderMode,
) -> ListView {
    let needle = filter.to_lowercase();
    let mut table = Table::new(vec![
        Column::fixed("名称", 14),
        Column::right("slot", 5),
        Column::fixed("版本", 8),
        Column::right("状态", 9),
        Column::flex("路径", 1),
    ])
    .empty(t("（没有 kmod 状态）"));
    let mut names = Vec::new();
    for kmod in kmods {
        if !needle.is_empty() && !kmod.name.to_lowercase().contains(&needle) {
            continue;
        }
        let tone = match kmod.state.as_str() {
            "loaded" => Tone::Normal,
            "failed" => Tone::Error,
            "disabled" => Tone::Muted,
            _ => Tone::Normal,
        };
        table = table.row(
            Row::new(vec![
                kmod.name.clone(),
                kmod.slot.to_string(),
                kmod.version.clone(),
                kmod.state.clone(),
                kmod.path.clone(),
            ])
            .tone(tone),
        );
        names.push(kmod.name.clone());
    }
    let render = table.render(cols, theme, mode.ascii);
    let subtitle = if filter.is_empty() {
        None
    } else {
        Some(format!("{}: {filter}   匹配 {}/{}", t("过滤"), names.len(), kmods.len()))
    };
    ListView {
        screen: make_screen(
            t("设备管理器"),
            String::new(),
            Some(tabs(1)),
            subtitle,
            render.lines,
            render.selectable,
            render.italic,
            list_hints(true),
        ),
        names,
    }
}

fn namespace_view(ns: &[NsView], cols: usize, theme: &Theme, mode: textkit::RenderMode) -> ListView {
    let mut table = Table::new(vec![
        Column::flex("名称", 2),
        Column::right("kind", 6),
        Column::right("port", 8),
    ])
    .empty(t("（没有 dev/ 命名空间条目）"));
    for entry in ns {
        table = table.row(Row::plain(vec![
            entry.name.clone(),
            entry.kind.to_string(),
            entry.port.to_string(),
        ]));
    }
    let render = table.render(cols, theme, mode.ascii);
    let mut screen = make_screen(
        t("设备管理器"),
        String::new(),
        Some(tabs(2)),
        Some(t("此页为只读滚动视图，不支持过滤")),
        render.lines,
        Vec::new(),
        Vec::new(),
        read_hints(),
    );
    screen.identity = t("只读");
    ListView { screen, names: Vec::new() }
}

fn info_row(label: &str, value: &str, note: &str) -> Row {
    Row::plain(vec![label.to_string(), value.to_string(), note.to_string()])
}

fn device_view(
    dev: &DevView,
    cols: usize,
    theme: &Theme,
    mode: textkit::RenderMode,
) -> DetailView {
    let root = is_root();
    let bound = binding_for(&dev.name);
    let driver = ondemand_for_class(dev.class);
    let mut info = Table::new(vec![
        Column::fixed("项目", 12),
        Column::flex("值", 3),
        Column::flex("说明", 2),
    ])
    .header(false)
    .rule(false);
    info = info
        .row(info_row(&t("名称"), &dev.name, ""))
        .row(info_row(&t("class"), dev_class_name(dev.class), &t("设备类别")))
        .row(info_row(&t("状态"), &state_text(dev.state), &t("驱动/绑定状态")))
        .row(info_row(
            &t("类型"),
            &if dev.kernel { t("内核") } else { t("用户态") },
            &t("驱动类型"),
        ))
        .row(info_row(&t("槽位"), &dev.slot.to_string(), &t("设备表槽位")))
        .row(info_row(
            &t("驱动"),
            bound.as_deref().unwrap_or("-"),
            &t("当前绑定"),
        ));
    let info_render = info.render(cols, theme, mode.ascii);
    let mut body = info_render.lines;
    body.push(Line::new());
    body.push(Line::styled(format!("  {}", t("操作")), theme.accent));

    let mut options = vec![t("（未绑定）")];
    let current;
    if dev.kernel {
        current = 0;
    } else if let Some(name) = &driver {
        options.push(name.clone());
        current = if bound.as_deref() == Some(name.as_str()) { 1 } else { 0 };
    } else {
        current = 0;
    }
    let bindable = root && !dev.kernel && driver.is_some();
    let bind_reason = if dev.kernel {
        t("内核设备由 kmod 绑定，不能用 bindclass 选择器")
    } else if !root {
        t("只读：绑定需要 root")
    } else {
        t("没有 bindclass 匹配的驱动服务")
    };
    let bind_field = if bindable {
        Field::choice(t("绑定到"), options, current).note(t("Enter 选择驱动"))
    } else {
        Field::readonly(t("绑定到"), "-", bind_reason)
    };
    let unbind = Field::action(t("解绑"))
        .danger()
        .enabled(bindable)
        .note(t("Enter 解绑（需确认）"));
    let reset = Field::action(t("重置"))
        .danger()
        .enabled(root && (dev.kernel || driver.is_some()))
        .note(t("Enter 重置（需确认）"));

    let fields = FieldTable::new().push(bind_field).push(unbind).push(reset);
    let field_render = fields.render(cols, theme, mode.ascii);
    let offset = body.len();
    body.extend(field_render.lines);
    let selectable: Vec<usize> = field_render.selectable.iter().map(|i| i + offset).collect();

    DetailView {
        screen: make_screen(
            t(&format!("设备管理器 > 设备 > {}", dev.name)),
            String::new(),
            None,
            if root { None } else { Some(t("只读：修改需要 root")) },
            body,
            selectable,
            Vec::new(),
            detail_hints(),
        ),
        fields,
        offset,
    }
}

fn kmod_view(kmod: &KmodView, cols: usize, theme: &Theme, mode: textkit::RenderMode) -> DetailView {
    let root = is_root();
    let mut info = Table::new(vec![
        Column::fixed("项目", 12),
        Column::flex("值", 3),
        Column::flex("说明", 2),
    ])
    .header(false)
    .rule(false);
    info = info
        .row(info_row(&t("名称"), &kmod.name, ""))
        .row(info_row(&t("槽位"), &kmod.slot.to_string(), &t("kmod 槽位")))
        .row(info_row(&t("状态"), &kmod.state, &t("装载状态")))
        .row(info_row(&t("版本"), &kmod.version, ""))
        .row(info_row(&t("路径"), &kmod.path, ""))
        .row(info_row(
            &t("错误"),
            if kmod.error.is_empty() { "-" } else { &kmod.error },
            "",
        ));
    let info_render = info.render(cols, theme, mode.ascii);
    let mut body = info_render.lines;
    body.push(Line::new());
    body.push(Line::styled(format!("  {}", t("操作")), theme.accent));

    let loaded = kmod.state == "loaded";
    let load = Field::action(t("装载"))
        .enabled(root && !loaded)
        .note(if loaded { t("当前已装载") } else { t("需要 root") });
    let unload = Field::action(t("卸载"))
        .danger()
        .enabled(root && loaded)
        .note(t("Enter 卸载（需确认；有设备在用时不可用）"));
    let fields = FieldTable::new().push(load).push(unload);
    let field_render = fields.render(cols, theme, mode.ascii);
    let offset = body.len();
    body.extend(field_render.lines);
    let selectable: Vec<usize> = field_render.selectable.iter().map(|i| i + offset).collect();

    DetailView {
        screen: make_screen(
            t(&format!("设备管理器 > 驱动 > {}", kmod.name)),
            String::new(),
            None,
            if root { None } else { Some(t("只读：修改需要 root")) },
            body,
            selectable,
            Vec::new(),
            detail_hints(),
        ),
        fields,
        offset,
    }
}

fn help(app: &mut App) {
    app.help(
        &t("devmgr 帮助"),
        &[
            (&t("↑/↓ j/k"), &t("移动")),
            (&t("Enter"), &t("进入详情；详情页执行当前项")),
            (&t("→"), &t("进入下一层")),
            (&t("← / Esc"), &t("返回上一层；列表页清除过滤")),
            (&t("Tab / Shift-Tab"), &t("设备 / 驱动 / 命名空间；1-3 直选")),
            (&t("/"), &t("过滤设备或驱动（命名空间页不支持）")),
            (&t("F5"), &t("立即刷新")),
            (&t("?"), &t("本帮助")),
            (&t("Ctrl-C"), &t("退出")),
        ],
    );
}

fn tone_for(result: &Result<String, String>) -> Tone {
    if result.is_ok() { Tone::Ok } else { Tone::Error }
}

pub fn run() -> Option<i32> {
    let args: Vec<String> = std::env::args().collect();
    let mut app = App::enter_with(&args)?;
    app.set_title("FormaOS devmgr");
    let mut page = DevPage::Devices;
    let mut nav = ViewState::default();
    let mut filter = String::new();
    let mut tabs_focus = false;

    loop {
        let devices = load_devices_tui();
        let kmods = load_kmods_tui();
        let ns = load_namespace_tui();
        let theme = app.theme().clone();
        let mode = app.mode();
        let (screen, names, fields) = match &page {
            DevPage::Devices => {
                let view = devices_view(&devices, &filter, app.cols(), &theme, mode);
                (view.screen, view.names, None)
            }
            DevPage::Kmods => {
                let view = kmods_view(&kmods, &filter, app.cols(), &theme, mode);
                (view.screen, view.names, None)
            }
            DevPage::Namespace => {
                let view = namespace_view(&ns, app.cols(), &theme, mode);
                (view.screen, view.names, None)
            }
            DevPage::Device(name) => match devices.iter().find(|dev| &dev.name == name) {
                Some(dev) => {
                    let view = device_view(dev, app.cols(), &theme, mode);
                    let offset = view.offset;
                    (view.screen, Vec::new(), Some((view.fields, offset)))
                }
                None => {
                    page = DevPage::Devices;
                    continue;
                }
            },
            DevPage::Kmod(name) => match kmods.iter().find(|kmod| &kmod.name == name) {
                Some(kmod) => {
                    let view = kmod_view(kmod, app.cols(), &theme, mode);
                    let offset = view.offset;
                    (view.screen, Vec::new(), Some((view.fields, offset)))
                }
                None => {
                    page = DevPage::Kmods;
                    continue;
                }
            },
        };
        let mut screen = screen;
        if !filter.is_empty() && matches!(page, DevPage::Devices | DevPage::Kmods) {
            screen.subtitle = Some(format!("{}: {filter}", t("过滤")));
        }
        if tabs_focus
            && matches!(
                page,
                DevPage::Devices | DevPage::Kmods | DevPage::Namespace
            )
        {
            screen.subtitle = Some(t("分组栏：←/→ 切换，↓ 返回列表"));
        }
        app.draw(&screen, &mut nav);

        let is_list = matches!(
            page,
            DevPage::Devices | DevPage::Kmods | DevPage::Namespace
        );
        match app.event(&screen, &mut nav) {
            UiEvent::Key(Key::CtrlC) => break,
            UiEvent::Key(Key::Esc) => {
                if tabs_focus {
                    tabs_focus = false;
                } else if !is_list {
                    page = DevPage::Devices;
                    nav.selected = 0;
                    nav.offset = 0;
                } else if !filter.is_empty() {
                    filter.clear();
                    nav.selected = 0;
                    nav.offset = 0;
                }
            }
            UiEvent::Key(Key::Left) => {
                if !is_list {
                    page = DevPage::Devices;
                    nav.selected = 0;
                    nav.offset = 0;
                }
            }
            UiEvent::Key(Key::Up) | UiEvent::Key(Key::Char('k')) => {
                if tabs_focus {
                    continue;
                }
                if matches!(page, DevPage::Namespace) {
                    nav.offset = nav.offset.saturating_sub(1);
                } else if is_list && nav.selected == 0 {
                    tabs_focus = true;
                } else {
                    nav.selected = nav.selected.saturating_sub(1);
                }
            }
            UiEvent::Key(Key::Down) | UiEvent::Key(Key::Char('j')) => {
                if tabs_focus {
                    tabs_focus = false;
                    continue;
                }
                if matches!(page, DevPage::Namespace) {
                    nav.offset = (nav.offset + 1)
                        .min(screen.body.len().saturating_sub(app.view_height()));
                } else {
                    nav.selected =
                        (nav.selected + 1).min(screen.selectable.len().saturating_sub(1));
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
                    nav.offset = screen.body.len().saturating_sub(app.view_height());
                } else {
                    nav.selected = screen.selectable.len().saturating_sub(1);
                }
            }
            UiEvent::Key(Key::PageUp) => {
                if matches!(page, DevPage::Namespace) {
                    nav.offset = nav.offset.saturating_sub(app.view_height().max(3));
                } else {
                    nav.selected = nav.selected.saturating_sub(app.view_height().max(3));
                }
            }
            UiEvent::Key(Key::PageDown) => {
                if matches!(page, DevPage::Namespace) {
                    nav.offset = (nav.offset + app.view_height().max(3))
                        .min(screen.body.len().saturating_sub(app.view_height()));
                } else {
                    nav.selected = (nav.selected + app.view_height().max(3))
                        .min(screen.selectable.len().saturating_sub(1));
                }
            }
            UiEvent::Key(key @ (Key::Tab | Key::BackTab)) => {
                page = match (&page, key) {
                    (DevPage::Devices, Key::BackTab) => DevPage::Namespace,
                    (DevPage::Kmods, Key::BackTab) => DevPage::Devices,
                    (DevPage::Namespace, Key::BackTab) => DevPage::Kmods,
                    (DevPage::Devices, _) => DevPage::Kmods,
                    (DevPage::Kmods, _) => DevPage::Namespace,
                    (DevPage::Namespace, _) => DevPage::Devices,
                    _ => DevPage::Devices,
                };
                nav.selected = 0;
                nav.offset = 0;
            }
            UiEvent::Key(Key::F(5)) => app.notify(t("已刷新"), Tone::Ok),
            UiEvent::Key(Key::Char('/')) => {
                if matches!(page, DevPage::Devices | DevPage::Kmods) {
                    if let Some(text) = app.prompt(&t("过滤"), &t("过滤"), &filter) {
                        filter = text;
                        nav.selected = 0;
                        nav.offset = 0;
                    }
                } else {
                    app.notify(t("此页不支持过滤"), Tone::Muted);
                }
            }
            UiEvent::Key(Key::Char('?')) => help(&mut app),
            UiEvent::Key(Key::Char(ch)) => {
                if let Some(digit) = ch.to_digit(10) {
                    page = match digit {
                        1 => DevPage::Devices,
                        2 => DevPage::Kmods,
                        3 => DevPage::Namespace,
                        _ => page.clone(),
                    };
                    nav.selected = 0;
                    nav.offset = 0;
                }
            }
            UiEvent::Key(key @ (Key::Left | Key::Right)) if tabs_focus => {
                page = match (&page, key) {
                    (DevPage::Devices, Key::Left) => DevPage::Namespace,
                    (DevPage::Kmods, Key::Left) => DevPage::Devices,
                    (DevPage::Namespace, Key::Left) => DevPage::Kmods,
                    (DevPage::Devices, _) => DevPage::Kmods,
                    (DevPage::Kmods, _) => DevPage::Namespace,
                    (DevPage::Namespace, _) => DevPage::Devices,
                    _ => DevPage::Devices,
                };
                nav.selected = 0;
                nav.offset = 0;
            }
            UiEvent::Key(Key::Enter) | UiEvent::Key(Key::Right) => match &page {
                DevPage::Devices | DevPage::Kmods => {
                    if let Some(name) = names.get(nav.selected) {
                        page = if matches!(page, DevPage::Devices) {
                            DevPage::Device(name.clone())
                        } else {
                            DevPage::Kmod(name.clone())
                        };
                        nav.selected = 0;
                        nav.offset = 0;
                    }
                }
                DevPage::Namespace => {}
                DevPage::Device(name) => {
                    let Some(dev) = devices.iter().find(|dev| &dev.name == name) else {
                        page = DevPage::Devices;
                        continue;
                    };
                    let Some((fields, offset)) = &fields else { continue };
                    let field = screen
                        .selectable
                        .get(nav.selected)
                        .copied()
                        .map(|line| line.saturating_sub(*offset))
                        .unwrap_or(0);
                    let activate = fields.activate(field, &mut app, |_| PromptCheck::Ok);
                    apply_field(&mut app, Some(dev), None, activate, field);
                    if !matches!(page, DevPage::Device(_)) {
                        nav.selected = 0;
                    }
                }
                DevPage::Kmod(name) => {
                    let Some(kmod) = kmods.iter().find(|kmod| &kmod.name == name) else {
                        page = DevPage::Kmods;
                        continue;
                    };
                    let Some((fields, offset)) = &fields else { continue };
                    let field = screen
                        .selectable
                        .get(nav.selected)
                        .copied()
                        .map(|line| line.saturating_sub(*offset))
                        .unwrap_or(0);
                    let activate = fields.activate(field, &mut app, |_| PromptCheck::Ok);
                    apply_field(&mut app, None, Some(kmod), activate, field);
                }
            },
            UiEvent::Row(index) => {
                nav.selected = index;
            }
            UiEvent::Open(index) => {
                nav.selected = index;
                match &page {
                    DevPage::Devices => {
                        if let Some(name) = names.get(index) {
                            page = DevPage::Device(name.clone());
                            nav.selected = 0;
                            nav.offset = 0;
                        }
                    }
                    DevPage::Kmods => {
                        if let Some(name) = names.get(index) {
                            page = DevPage::Kmod(name.clone());
                            nav.selected = 0;
                            nav.offset = 0;
                        }
                    }
                    DevPage::Device(name) => {
                        if let Some(dev) = devices.iter().find(|dev| &dev.name == name) {
                            if let Some((fields, offset)) = &fields {
                                let field = screen
                                    .selectable
                                    .get(index)
                                    .copied()
                                    .map(|line| line.saturating_sub(*offset))
                                    .unwrap_or(0);
                                let activate =
                                    fields.activate(field, &mut app, |_| PromptCheck::Ok);
                                apply_field(&mut app, Some(dev), None, activate, field);
                            }
                        }
                    }
                    DevPage::Kmod(name) => {
                        if let Some(kmod) = kmods.iter().find(|kmod| &kmod.name == name) {
                            if let Some((fields, offset)) = &fields {
                                let field = screen
                                    .selectable
                                    .get(index)
                                    .copied()
                                    .map(|line| line.saturating_sub(*offset))
                                    .unwrap_or(0);
                                let activate =
                                    fields.activate(field, &mut app, |_| PromptCheck::Ok);
                                apply_field(&mut app, None, Some(kmod), activate, field);
                            }
                        }
                    }
                    DevPage::Namespace => {}
                }
            }
            UiEvent::Tab(index) => {
                if is_list {
                    page = match index {
                        0 => DevPage::Devices,
                        1 => DevPage::Kmods,
                        2 => DevPage::Namespace,
                        _ => page.clone(),
                    };
                    nav.selected = 0;
                    nav.offset = 0;
                    tabs_focus = false;
                }
            }
            UiEvent::Key(_)
            | UiEvent::Scroll(_)
            | UiEvent::Click(_, _)
            | UiEvent::Resize
            | UiEvent::Tick
            | UiEvent::Ignored => {
            }
        }
    }
    Some(0)
}

/// 字段结果 → 业务动作。设备详情字段顺序：绑定到 / 解绑 / 重置；
/// kmod 详情：装载 / 卸载。
fn apply_field(
    app: &mut App,
    dev: Option<&DevView>,
    kmod: Option<&KmodView>,
    action: FieldAction,
    index: usize,
) {
    match action {
        FieldAction::Blocked(reason) => app.notify(reason, Tone::Warn),
        FieldAction::SetChoice(choice, _) => {
            let Some(dev) = dev else { return };
            let op = if choice == 0 { 1 } else { 0 };
            if op == 1
                && !app.confirm_buttons(
                    &t("解绑设备"),
                    &t(&format!("确定解绑 {}？", dev.name)),
                    true,
                    &t("解绑"),
                    &t("取消"),
                    ConfirmDefault::Cancel,
                )
            {
                return;
            }
            let result = apply_device_op(dev, op);
            let tone = tone_for(&result);
            app.notify(result.unwrap_or_else(|error| error), tone);
        }
        FieldAction::Run => {
            if let Some(dev) = dev {
                let op = if index == 2 { 2 } else { 1 };
                let title = if op == 2 { t("重置设备") } else { t("解绑设备") };
                let verb = if op == 2 { t("重置") } else { t("解绑") };
                if !app.confirm_buttons(
                    &title,
                    &t(&format!("确定{} {}？", verb, dev.name)),
                    true,
                    &verb,
                    &t("取消"),
                    ConfirmDefault::Cancel,
                ) {
                    return;
                }
                let result = apply_device_op(dev, op);
                let tone = tone_for(&result);
                app.notify(result.unwrap_or_else(|error| error), tone);
            } else if let Some(kmod) = kmod {
                let op = if index == 0 { 0 } else { 1 };
                if op == 1
                    && !app.confirm_buttons(
                        &t("卸载驱动"),
                        &t(&format!("确定卸载 {}？", kmod.name)),
                        true,
                        &t("卸载"),
                        &t("取消"),
                        ConfirmDefault::Cancel,
                    )
                {
                    return;
                }
                let result = apply_kmod_op(&kmod.name, op);
                let tone = tone_for(&result);
                app.notify(result.unwrap_or_else(|error| error), tone);
            }
        }
        _ => {}
    }
}
