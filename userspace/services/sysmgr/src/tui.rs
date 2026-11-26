//! sysmgr 服务管理 TUI（textkit 实现）。

use std::collections::BTreeMap;

use textkit::style::{Theme, Tone};
use textkit::table::{Column, Row, Table};
use textkit::widgets::Hint;
use textkit::{App, Key, Line, Screen, UiEvent, ViewState};
use textkit::i18n;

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
        hint("Esc 返回", Key::Esc),
        hint("Ctrl-C 退出", Key::CtrlC),
    ]
}

struct View {
    screen: Screen,
}

fn make(
    title: String,
    right: String,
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
            tabs: None,
            subtitle,
            body,
            selectable,
            italic,
            hints,
            status,
        },
    }
}

fn list_view(
    views: &[ServiceView],
    pending: &BTreeMap<String, bool>,
    filter: &str,
    cols: usize,
    theme: &Theme,
    mode: textkit::RenderMode,
) -> View {
    let visible = visible_views(views, filter);
    let mut table = Table::new(vec![
        Column::fixed("名称", 14),
        Column::fixed("mode", 10),
        Column::fixed("state", 9),
        Column::right("pid", 6),
        Column::flex("path", 1),
        Column::right("restart", 8),
    ])
    .empty(t("（没有匹配的服务）"));
    for view in &visible {
        let enabled = effective_enabled(view, pending);
        let mark = if pending.contains_key(&view.name) { " *" } else { "" };
        let mode_text = if !enabled {
            "disabled"
        } else if view.ondemand {
            "ondemand"
        } else {
            "boot"
        };
        let state = if !enabled {
            "disabled"
        } else if view.pid != 0 {
            "running"
        } else {
            "stopped"
        };
        let row = Row::new(vec![
            format!("{}{}", view.name, mark),
            mode_text.to_string(),
            state.to_string(),
            view.pid.to_string(),
            view.path.clone(),
            if view.restart { "yes" } else { "no" }.to_string(),
        ]);
        table = table.row(if mark.is_empty() { row } else { row.italic() });
    }
    let render = table.render(cols, theme, mode.ascii);
    let mut body = render.lines;
    body.push(Line::new());
    body.push(Line::styled(
        format!("  {}", t("说明：修改在“保存”前不写入；开机顺序按本表顺序显示。")),
        theme.muted,
    ));
    make(
        t("系统管理器 · 服务"),
        if tui_is_root() { t("root") } else { t("只读") },
        if filter.is_empty() {
            None
        } else {
            Some(format!("{}: {filter}", t("查找")))
        },
        body,
        render.selectable,
        render.italic,
        list_hints(),
        String::new(),
    )
}

fn action_value(value: &str, allowed: bool) -> String {
    if allowed {
        value.to_string()
    } else {
        t("[—]")
    }
}

fn detail_view(
    view: &ServiceView,
    pending: &BTreeMap<String, bool>,
    focus: bool,
    cols: usize,
    theme: &Theme,
    mode: textkit::RenderMode,
) -> View {
    let enabled = effective_enabled(view, pending);
    let mark = if pending.contains_key(&view.name) { " *" } else { "" };
    let mut fields = Table::new(vec![
        Column::fixed("项目", 12),
        Column::flex("值", 3),
        Column::flex("说明", 2),
    ])
    .header(false)
    .rule(false);
    fields = fields
        .row(Row::plain(vec!["名称".into(), view.name.clone(), String::new()]))
        .row(Row::plain(vec!["路径".into(), view.path.clone(), String::new()]))
        .row(Row::plain(vec![
            "owner".into(),
            if view.owner == 0 {
                "root".into()
            } else if view.owner == 1000 {
                "user1".into()
            } else {
                view.owner.to_string()
            },
            "启停授权（owner）".into(),
        ]))
        .row(Row::plain(vec![
            "运行身份".into(),
            format!("{} / {}", view.uid, view.gid),
            "uid / gid".into(),
        ]))
        .row(Row::plain(vec![
            "enabled".into(),
            format!("{}{}", if enabled { "yes" } else { "no" }, mark),
            "保存后写 service.conf".into(),
        ]))
        .row(Row::plain(vec![
            "依赖".into(),
            if view.after.is_empty() { "-".into() } else { view.after.clone() },
            "启动门控".into(),
        ]))
        .row(Row::plain(vec![
            "state".into(),
            if !enabled {
                "disabled".into()
            } else if view.pid != 0 {
                "running".into()
            } else {
                "stopped".into()
            },
            "来自 /sys + pid".into(),
        ]))
        .row(Row::plain(vec!["pid".into(), view.pid.to_string(), String::new()]));
    let field_render = fields.render(cols, theme, mode.ascii);
    let mut body = field_render.lines;
    body.push(Line::new());
    body.push(Line::styled(format!("  {}", t("操作")), theme.accent));

    let root = tui_is_root();
    let control = tui_can_control(view);
    let mut ops: Vec<(&str, String, bool)> = vec![
        (
            "运行状态",
            format!("[{}]", if view.pid != 0 { "running" } else { "stopped" }),
            control,
        ),
        ("重启", "[执行]".to_string(), control),
        (
            "开机启动",
            format!("[{}]", if enabled { "on" } else { "off" }),
            root,
        ),
        ("日志", "[查看]".to_string(), true),
    ];
    if !pending.is_empty() {
        ops.push(("保存", "[执行]".to_string(), root));
        ops.push(("撤销", "[执行]".to_string(), root));
    }
    let mut op_table = Table::new(vec![
        Column::fixed("操作", 12),
        Column::fixed("值", 18),
        Column::flex("说明", 1),
    ])
    .header(false)
    .rule(false);
    for (label, value, allowed) in ops {
        let note = if !allowed {
            "只读"
        } else if label == "保存" {
            "写入 service.conf 并通知 sysmgr"
        } else if label == "撤销" {
            "丢弃暂存修改"
        } else {
            ""
        };
        let row = Row::new(vec![
            t(label),
            action_value(&value, allowed),
            t(note),
        ]);
        op_table = op_table.row(if !pending.is_empty() && label == "保存" {
            row.italic()
        } else {
            row
        });
    }
    let offset = body.len();
    let op_render = op_table.render(cols, theme, mode.ascii);
    body.extend(op_render.lines);
    let selectable = op_render.selectable.iter().map(|i| i + offset).collect();
    let italic = op_render.italic.iter().map(|i| i + offset).collect();
    make(
        format!("{} › {} › {}{}", t("系统管理器"), t("服务"), view.name, mark),
        if root { t("root") } else { t("只读") },
        None,
        body,
        selectable,
        italic,
        detail_hints(),
        if !pending.is_empty() {
            format!("{} 项未保存：选中“保存”后才会写入", pending.len())
        } else if focus {
            t("已进入操作项：←/→ 切换，Enter 执行，Esc 退出")
        } else {
            String::new()
        },
    )
}

fn logs_view(name: &str, cols: usize, theme: &Theme) -> View {
    let path = format!("/State/services/log/{name}");
    let mut body = Vec::new();
    match std::fs::read_to_string(&path) {
        Ok(text) => {
            let all: Vec<&str> = text.lines().collect();
            let start = all.len().saturating_sub(2000);
            for line in &all[start..] {
                body.push(Line::styled(format!("  {line}"), theme.text));
            }
            if all.is_empty() {
                body.push(Line::styled(format!("  {}", t("（日志为空）")), theme.muted));
            }
        }
        Err(_) => {
            body.push(Line::styled(
                format!("  {}：{path}", t("日志尚未采集")),
                theme.muted,
            ));
        }
    }
    let _ = cols;
    make(
        format!("{} › {} › {name} › {}", t("系统管理器"), t("服务"), t("日志")),
        t("只读"),
        None,
        body,
        Vec::new(),
        Vec::new(),
        read_hints(),
        String::new(),
    )
}

fn apply_op(
    app: &mut App,
    view: &ServiceView,
    op: usize,
    delta: i8,
    pending: &mut BTreeMap<String, bool>,
) -> Option<TuiPage> {
    let pending_save = !pending.is_empty();
    match op {
        0 => {
            if !tui_can_control(view) {
                app.notify(t("只读：不是该服务 owner"), Tone::Error);
                return None;
            }
            let should_run = if delta > 0 {
                true
            } else if delta < 0 {
                false
            } else {
                view.pid == 0
            };
            let action = if should_run { "start" } else { "stop" };
            match tui_ctl(action, &view.name) {
                Ok(()) => app.notify(format!("{action} {}", view.name), Tone::Ok),
                Err(error) => app.notify(error, Tone::Error),
            }
            None
        }
        1 => {
            if !tui_can_control(view) {
                app.notify(t("只读：不是该服务 owner"), Tone::Error);
                return None;
            }
            if delta != 0 {
                return None;
            }
            if let Err(error) = tui_ctl("stop", &view.name) {
                app.notify(error, Tone::Error);
                return None;
            }
            std::thread::sleep(std::time::Duration::from_millis(150));
            match tui_ctl("start", &view.name) {
                Ok(()) => app.notify(format!("restart {}", view.name), Tone::Ok),
                Err(error) => app.notify(error, Tone::Error),
            }
            None
        }
        2 => {
            if !tui_is_root() {
                app.notify(t("只读：该操作需要 root"), Tone::Error);
                return None;
            }
            let next = if delta > 0 {
                true
            } else if delta < 0 {
                false
            } else {
                !effective_enabled(view, pending)
            };
            pending.insert(view.name.clone(), next);
            app.notify(
                t(&format!(
                    "已暂存 {} enabled={}（保存后生效）",
                    view.name,
                    if next { "true" } else { "false" }
                )),
                Tone::Ok,
            );
            None
        }
        3 => {
            if delta == 0 {
                Some(TuiPage::Logs(view.name.clone()))
            } else {
                None
            }
        }
        4 if pending_save => {
            if !tui_is_root() {
                app.notify(t("只读：该操作需要 root"), Tone::Error);
                return None;
            }
            match save_pending(pending) {
                Ok(()) => app.notify(t("已保存 service.conf"), Tone::Ok),
                Err(error) => app.notify(error, Tone::Error),
            }
            None
        }
        5 if pending_save => {
            pending.clear();
            app.notify(t("已撤销未保存修改"), Tone::Ok);
            None
        }
        _ => None,
    }
}

fn help(app: &mut App) {
    app.help(
        &t("sysmgr 帮助"),
        &[
            (&t("↑/↓"), &t("移动")),
            (&t("Space/Enter"), &t("进入当前操作项")),
            (&t("←/→"), &t("切换开关/选择值")),
            (&t("→ / Enter"), &t("执行 action")),
            (&t("Esc"), &t("退出当前项/返回上一级")),
            (&t("/"), &t("查找服务")),
            (&t("?"), &t("本帮助")),
            (&t("Ctrl-C"), &t("退出程序")),
        ],
    );
}

pub fn run() -> Option<i32> {
    let args: Vec<String> = std::env::args().collect();
    let mut app = App::enter_with(&args)?;
    let (mut cols, mut rows) = (0u16, 0u16);
    if unsafe { libsystem::api::console_size(&mut cols, &mut rows) } == 1 {
        app.term.resize(cols as usize, rows as usize);
    }
    let mut page = TuiPage::List;
    let mut nav = ViewState::default();
    let mut pending: BTreeMap<String, bool> = BTreeMap::new();
    let mut filter = String::new();
    let mut focus = false;

    loop {
        let views = load_service_views();
        let theme = app.theme().clone();
        let mode = app.mode();
        let mut view = match &page {
            TuiPage::List => list_view(&views, &pending, &filter, app.cols(), &theme, mode),
            TuiPage::Detail(name) => match views.iter().find(|view| &view.name == name) {
                Some(service) => detail_view(service, &pending, focus, app.cols(), &theme, mode),
                None => {
                    page = TuiPage::List;
                    continue;
                }
            },
            TuiPage::Logs(name) => logs_view(name, app.cols(), &theme),
            TuiPage::Help => {
                page = TuiPage::List;
                continue;
            }
        };
        if !pending.is_empty() {
            view.screen.status = format!(
                "{} {} · {}",
                pending.len(),
                t("项未保存"),
                t("详情页选中“保存”后写入")
            );
        }
        app.draw(&view.screen, &mut nav);
        match app.event(&view.screen, &mut nav) {
            UiEvent::Key(Key::CtrlC) => {
                let quit = if pending.is_empty() {
                    true
                } else {
                    app.confirm(
                        &t("退出 sysmgr"),
                        &t("有未保存修改，退出并丢弃？"),
                        true,
                    )
                };
                if quit {
                    break;
                }
            }
            UiEvent::Key(Key::Esc) => {
                if focus && !matches!(page, TuiPage::List) {
                    focus = false;
                } else if !matches!(page, TuiPage::List) {
                    page = TuiPage::List;
                    nav.selected = 0;
                    nav.offset = 0;
                    focus = false;
                }
            }
            UiEvent::Key(Key::Left) => {
                if matches!(page, TuiPage::List) {
                    continue;
                }
                if focus {
                    if let TuiPage::Detail(name) = &page {
                        if let Some(service) = views.iter().find(|view| &view.name == name) {
                            if matches!(nav.selected, 0 | 2) {
                                let _ = apply_op(
                                    &mut app,
                                    service,
                                    nav.selected,
                                    -1,
                                    &mut pending,
                                );
                            } else {
                                focus = false;
                            }
                        }
                    }
                } else {
                    page = TuiPage::List;
                    nav.selected = 0;
                    nav.offset = 0;
                }
            }
            UiEvent::Key(Key::Up) | UiEvent::Key(Key::Char('k')) => {
                if matches!(page, TuiPage::Logs(_)) {
                    nav.offset = nav.offset.saturating_sub(1);
                } else {
                    nav.selected = nav.selected.saturating_sub(1);
                    focus = false;
                }
            }
            UiEvent::Key(Key::Down) | UiEvent::Key(Key::Char('j')) => {
                if matches!(page, TuiPage::Logs(_)) {
                    nav.offset = (nav.offset + 1)
                        .min(view.screen.body.len().saturating_sub(app.view_height()));
                } else {
                    nav.selected =
                        (nav.selected + 1).min(view.screen.selectable.len().saturating_sub(1));
                    focus = false;
                }
            }
            UiEvent::Key(Key::Home) => {
                if matches!(page, TuiPage::Logs(_)) {
                    nav.offset = 0;
                } else {
                    nav.selected = 0;
                }
            }
            UiEvent::Key(Key::End) => {
                if matches!(page, TuiPage::Logs(_)) {
                    nav.offset = view.screen.body.len().saturating_sub(app.view_height());
                } else {
                    nav.selected = view.screen.selectable.len().saturating_sub(1);
                }
            }
            UiEvent::Key(Key::PageUp) => {
                if matches!(page, TuiPage::Logs(_)) {
                    nav.offset = nav.offset.saturating_sub(app.view_height().max(3));
                } else {
                    nav.selected = nav.selected.saturating_sub(app.view_height().max(3));
                }
            }
            UiEvent::Key(Key::PageDown) => {
                if matches!(page, TuiPage::Logs(_)) {
                    nav.offset = (nav.offset + app.view_height().max(3))
                        .min(view.screen.body.len().saturating_sub(app.view_height()));
                } else {
                    nav.selected = (nav.selected + app.view_height().max(3))
                        .min(view.screen.selectable.len().saturating_sub(1));
                }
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
            UiEvent::Key(key @ (Key::Enter | Key::Char(' ') | Key::Right)) => match &page {
                TuiPage::List => {
                    if let Some(service) = visible_views(&views, &filter).get(nav.selected) {
                        page = TuiPage::Detail(service.name.clone());
                        nav.selected = 0;
                        focus = false;
                    }
                }
                TuiPage::Detail(name) => {
                    let Some(service) = views.iter().find(|view| &view.name == name) else {
                        page = TuiPage::List;
                        continue;
                    };
                    if !focus {
                        focus = true;
                    } else {
                        let toggle = matches!(nav.selected, 0 | 2);
                        let delta = if key == Key::Right && toggle { 1 } else { 0 };
                        if let Some(next) =
                            apply_op(&mut app, service, nav.selected, delta, &mut pending)
                        {
                            page = next;
                            nav.selected = 0;
                            focus = false;
                        }
                    }
                }
                TuiPage::Logs(_) => {}
                TuiPage::Help => {}
            },
            UiEvent::Row(index) => {
                nav.selected = index;
                if matches!(page, TuiPage::Detail(_)) {
                    focus = true;
                }
            }
            UiEvent::Open(index) => {
                nav.selected = index;
                if let TuiPage::List = page {
                    if let Some(service) = visible_views(&views, &filter).get(index) {
                        page = TuiPage::Detail(service.name.clone());
                        nav.selected = 0;
                        focus = false;
                    }
                } else if let TuiPage::Detail(name) = &page {
                    if let Some(service) = views.iter().find(|view| &view.name == name) {
                        if let Some(next) =
                            apply_op(&mut app, service, index, 0, &mut pending)
                        {
                            page = next;
                            nav.selected = 0;
                            focus = false;
                        }
                    }
                }
            }
            UiEvent::Key(_) | UiEvent::Scroll(_) | UiEvent::Resize | UiEvent::Tick | UiEvent::Ignored => {}
        }
    }
    Some(0)
}
