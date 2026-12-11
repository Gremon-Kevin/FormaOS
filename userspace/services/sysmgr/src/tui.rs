//! sysmgr 服务管理 TUI（textkit 实现，交互基线见 0009）。
//!
//! 没有两段式焦点：光标所在行就是 `Enter` 的目标。运行态动作立即执行（危险
//! 动作先确认，默认取消）；`enabled` / `order` 先暂存，`Ctrl-S` 统一写入。

use std::collections::BTreeMap;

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

fn list_hints() -> Vec<Hint> {
    vec![
        hint("↑/↓ 移动", Key::Other),
        hint("Enter/→ 详情", Key::Enter),
        hint("Tab 分组", Key::Tab),
        hint("/ 过滤", Key::Char('/')),
        hint("? 帮助", Key::Char('?')),
        hint("Ctrl-C 退出", Key::CtrlC),
    ]
}

fn detail_hints() -> Vec<Hint> {
    vec![
        hint("Enter 执行", Key::Enter),
        hint("← 返回", Key::Left),
        hint("Ctrl-S 保存", Key::Ctrl(b's')),
        hint("Ctrl-Z 撤销", Key::Ctrl(b'z')),
        hint("? 帮助", Key::Char('?')),
        hint("Ctrl-C 退出", Key::CtrlC),
    ]
}

fn logs_hints() -> Vec<Hint> {
    vec![
        hint("↑/↓ 滚动", Key::Other),
        hint("End 跟随", Key::End),
        hint("Ctrl-K 清空", Key::Ctrl(b'k')),
        hint("← 返回", Key::Left),
        hint("Ctrl-C 退出", Key::CtrlC),
    ]
}

fn identity() -> String {
    if tui_is_root() { t("root") } else { t("只读") }
}

fn group_label(group: ServiceGroup) -> String {
    t(match group {
        ServiceGroup::All => "全部",
        ServiceGroup::Boot => "开机",
        ServiceGroup::Ondemand => "按需",
        ServiceGroup::Disabled => "停用",
    })
}

fn tabs(active: ServiceGroup) -> Tabs {
    Tabs::new(
        ServiceGroup::ALL
            .iter()
            .map(|group| Tab::new(group_label(*group)))
            .collect(),
        active.index(),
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
    pending: usize,
) -> Screen {
    Screen {
        title,
        right,
        identity: identity(),
        pending,
        tabs,
        subtitle,
        body,
        selectable,
        italic,
        hints,
        message: None,
    }
}

fn group_matches(group: ServiceGroup, view: &ServiceView, enabled: bool) -> bool {
    let ondemand = view.ondemand;
    match group {
        ServiceGroup::All => true,
        ServiceGroup::Boot => enabled && !ondemand,
        ServiceGroup::Ondemand => enabled && ondemand,
        ServiceGroup::Disabled => !enabled,
    }
}

fn list_view(
    views: &[ServiceView],
    pending: &BTreeMap<String, bool>,
    pending_order: &BTreeMap<String, u32>,
    group: ServiceGroup,
    filter: &str,
    cols: usize,
    theme: &Theme,
    mode: textkit::RenderMode,
) -> ListView {
    let needle = filter.to_lowercase();
    let mut table = Table::new(vec![
        Column::fixed("名称", 14),
        Column::fixed("模式", 9),
        Column::fixed("状态", 8),
        Column::right("pid", 6),
        Column::right("重启", 6),
        Column::flex("路径", 1),
    ])
    .empty(t("（没有匹配的服务）"));
    let mut names = Vec::new();
    for view in views {
        let enabled = effective_enabled(view, pending);
        if !group_matches(group, view, enabled) {
            continue;
        }
        if !needle.is_empty()
            && !view.name.to_lowercase().contains(&needle)
            && !view.path.to_lowercase().contains(&needle)
        {
            continue;
        }
        let staged = pending.contains_key(&view.name) || pending_order.contains_key(&view.name);
        let mark = if staged { " *" } else { "" };
        let mode_text = if !enabled {
            "停用"
        } else if view.ondemand {
            "按需"
        } else {
            "开机"
        };
        let state = if !enabled {
            "停用"
        } else if view.pid != 0 {
            "运行"
        } else {
            "停止"
        };
        let row = Row::new(vec![
            format!("{}{}", view.name, mark),
            mode_text.to_string(),
            state.to_string(),
            if view.pid == 0 { "-".to_string() } else { view.pid.to_string() },
            if view.restart { t("是") } else { t("否") },
            view.path.clone(),
        ]);
        table = table.row(if staged { row.italic() } else { row });
        names.push(view.name.clone());
    }
    let render = table.render(cols, theme, mode.ascii);
    let subtitle = if filter.is_empty() {
        None
    } else {
        Some(format!(
            "{}: {filter}   匹配 {}/{}",
            t("过滤"),
            names.len(),
            views.len()
        ))
    };
    let screen = make_screen(
        t("系统管理器"),
        String::new(),
        Some(tabs(group)),
        subtitle,
        render.lines,
        render.selectable,
        render.italic,
        list_hints(),
        pending.len() + pending_order.len(),
    );
    ListView { screen, names }
}

fn info_row(label: &str, value: &str, note: &str) -> Row {
    Row::plain(vec![label.to_string(), value.to_string(), note.to_string()])
}

fn detail_view(
    view: &ServiceView,
    pending: &BTreeMap<String, bool>,
    pending_order: &BTreeMap<String, u32>,
    cols: usize,
    theme: &Theme,
    mode: textkit::RenderMode,
) -> DetailView {
    let enabled = effective_enabled(view, pending);
    let order = pending_order.get(&view.name).copied().or(view.order);
    let mark = if pending.contains_key(&view.name) || pending_order.contains_key(&view.name) {
        " *"
    } else {
        ""
    };
    let root = tui_is_root();
    let control = tui_can_control(view);

    let mut info = Table::new(vec![
        Column::fixed("项目", 12),
        Column::flex("值", 3),
        Column::flex("说明", 2),
    ])
    .header(false)
    .rule(false);
    let state_text = if !enabled {
        t("停用")
    } else if view.pid != 0 {
        format!("{}{}", t("运行中"), format!("（pid {}）", view.pid))
    } else {
        t("已停止")
    };
    info = info
        .row(info_row(&t("名称"), &view.name, ""))
        .row(info_row(&t("状态"), &state_text, &t("来自 /sys + pid")))
        .row(info_row(&t("路径"), &view.path, ""))
        .row(info_row(
            &t("owner"),
            &if view.owner == 0 {
                "root".to_string()
            } else if view.owner == 1000 {
                "user1".to_string()
            } else {
                view.owner.to_string()
            },
            &t("可启停的用户"),
        ))
        .row(info_row(
            &t("运行身份"),
            &format!("{} / {}", view.uid, view.gid),
            "uid / gid",
        ))
        .row(info_row(
            &t("依赖"),
            if view.after.is_empty() { "-" } else { &view.after },
            &t("启动门控"),
        ));
    let info_render = info.render(cols, theme, mode.ascii);
    let mut body = info_render.lines;
    body.push(Line::new());
    body.push(Line::styled(format!("  {}", t("操作")), theme.accent));

    let run = Field::action(t("运行")).danger().enabled(control).note(if view.pid != 0 {
        t("Enter 停止（需确认）")
    } else {
        t("Enter 启动")
    });
    let restart = Field::action(t("重启")).danger().enabled(control).note(t("Enter 重启（需确认）"));
    let mut enabled_field = Field::boolean(t("开机启动"), enabled).enabled(root);
    if pending.contains_key(&view.name) {
        enabled_field = enabled_field.staged(true);
    }
    let mut order_field = Field::int(
        t("启动顺序"),
        order.map(|value| value as i64).unwrap_or(0),
    )
    .enabled(root);
    if pending_order.contains_key(&view.name) {
        order_field = order_field.staged(true);
    }
    let logs = Field::action(t("日志")).note(t("Enter 打开"));

    let fields = FieldTable::new()
        .push(run)
        .push(restart)
        .push(enabled_field)
        .push(order_field)
        .push(logs);
    let field_render = fields.render(cols, theme, mode.ascii);
    let offset = body.len();
    body.extend(field_render.lines);
    let selectable: Vec<usize> = field_render.selectable.iter().map(|i| i + offset).collect();
    let mut italic = Vec::new();
    if pending.contains_key(&view.name) {
        italic.push(offset + 2);
    }
    if pending_order.contains_key(&view.name) {
        italic.push(offset + 3);
    }

    let mut screen = make_screen(
        t(&format!("系统管理器 > {}{}", view.name, mark)),
        String::new(),
        None,
        if root { None } else { Some(t("只读：需要 root 才能修改开机启动/启动顺序")) },
        body,
        selectable,
        italic,
        detail_hints(),
        pending.len() + pending_order.len(),
    );
    screen.message = if pending.len() + pending_order.len() > 0 {
        Some((
            format!(
                "{} {} {}",
                pending.len() + pending_order.len(),
                t("项未保存"),
                t("（Ctrl-S 保存）")
            ),
            Tone::Warn,
        ))
    } else {
        None
    };
    DetailView { screen, fields, offset }
}

fn logs_view(name: &str, follow: bool, theme: &Theme) -> Screen {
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
    let mut screen = make_screen(
        t(&format!("系统管理器 > {name} > 日志")),
        if follow {
            format!("{} on", t("跟随"))
        } else {
            format!("{} off", t("跟随"))
        },
        None,
        None,
        body,
        Vec::new(),
        Vec::new(),
        logs_hints(),
        0,
    );
    screen.identity = identity();
    screen
}

fn help(app: &mut App) {
    app.help(
        &t("sysmgr 帮助"),
        &[
            (&t("↑/↓ j/k"), &t("移动")),
            (&t("PgUp/PgDn"), &t("翻页")),
            (&t("Home/End"), &t("首/尾；日志页 End 恢复跟随")),
            (&t("Enter"), &t("进入详情；详情页执行当前项")),
            (&t("→"), &t("进入下一层")),
            (&t("← / Esc"), &t("返回上一层；列表页清除过滤")),
            (&t("Tab / Shift-Tab"), &t("切换分组；1-4 直选")),
            (&t("/"), &t("查找服务")),
            (&t("?"), &t("本帮助")),
            (&t("Ctrl-S"), &t("保存全部暂存")),
            (&t("Ctrl-Z"), &t("撤销全部暂存")),
            (&t("Ctrl-K"), &t("清空当前服务日志")),
            (&t("Ctrl-C"), &t("退出")),
        ],
    );
}

fn stage_enabled(
    app: &mut App,
    view: &ServiceView,
    next: bool,
    pending: &mut BTreeMap<String, bool>,
) {
    if !next {
        let critical = libconfig::is_critical_service(&view.name);
        if critical
            && !app.confirm_buttons(
                &t("停用关键服务"),
                &t(&format!(
                    "{} 是关键服务，停用后可能无法登录。仍然停用？",
                    view.name
                )),
                true,
                &t("停用"),
                &t("取消"),
                ConfirmDefault::Cancel,
            )
        {
            return;
        }
    }
    pending.insert(view.name.clone(), next);
    app.notify(
        format!(
            "{} {} enabled={}（{}）",
            t("已暂存"),
            view.name,
            if next { "true" } else { "false" },
            t("Ctrl-S 保存")
        ),
        Tone::Ok,
    );
}

fn stage_order(
    app: &mut App,
    view: &ServiceView,
    value: i64,
    pending_order: &mut BTreeMap<String, u32>,
) {
    let value = value.max(0) as u32;
    pending_order.insert(view.name.clone(), value);
    app.notify(
        format!(
            "{} {} order={}（{}）",
            t("已暂存"),
            view.name,
            value,
            t("Ctrl-S 保存")
        ),
        Tone::Ok,
    );
}

fn run_action(
    app: &mut App,
    screen: &Screen,
    nav: &mut ViewState,
    view: &ServiceView,
    index: usize,
    pending: &BTreeMap<String, bool>,
    pending_order: &mut BTreeMap<String, u32>,
) -> Option<TuiPage> {
    match index {
        0 => {
            if !tui_can_control(view) {
                app.notify(t("只读：不是该服务 owner"), Tone::Error);
                return None;
            }
            let running = view.pid != 0;
            if running {
                if !app.confirm_buttons(
                    &t("停止服务"),
                    &t(&format!("确定停止 {}？", view.name)),
                    true,
                    &t("停止"),
                    &t("取消"),
                    ConfirmDefault::Cancel,
                ) {
                    return None;
                }
                match tui_ctl("stop", &view.name) {
                    Ok(()) => app.notify(format!("stop {}", view.name), Tone::Ok),
                    Err(error) => app.notify(error, Tone::Error),
                }
            } else {
                match tui_ctl("start", &view.name) {
                    Ok(()) => app.notify(format!("start {}", view.name), Tone::Ok),
                    Err(error) => app.notify(error, Tone::Error),
                }
            }
            None
        }
        1 => {
            if !tui_can_control(view) {
                app.notify(t("只读：不是该服务 owner"), Tone::Error);
                return None;
            }
            if !app.confirm_buttons(
                &t("重启服务"),
                &t(&format!("确定重启 {}？", view.name)),
                true,
                &t("重启"),
                &t("取消"),
                ConfirmDefault::Cancel,
            ) {
                return None;
            }
            // 先显示进度再执行，避免界面在阻塞调用中无反馈。
            app.notify(format!("{} {}…", t("正在重启"), view.name), Tone::Normal);
            app.draw(screen, nav);
            match tui_ctl("stop", &view.name) {
                Ok(()) => match tui_ctl("start", &view.name) {
                    Ok(()) => app.notify(format!("restart {}", view.name), Tone::Ok),
                    Err(error) => app.notify(error, Tone::Error),
                },
                Err(error) => app.notify(error, Tone::Error),
            }
            None
        }
        2 => {
            // 布尔字段的切换由 SetBool 处理，这里只在被直接调用时兜底。
            let _ = pending;
            None
        }
        3 => {
            let _ = pending_order;
            None
        }
        4 => Some(TuiPage::Logs(view.name.clone())),
        _ => None,
    }
}

pub fn run() -> Option<i32> {
    let args: Vec<String> = std::env::args().collect();
    let mut app = App::enter_with(&args)?;
    let (mut cols, mut rows) = (0u16, 0u16);
    if unsafe { libsystem::api::console_size(&mut cols, &mut rows) } == 1 {
        app.term.resize(cols as usize, rows as usize);
    }
    app.set_title("FormaOS sysmgr");
    let mut page = TuiPage::List(ServiceGroup::All);
    let mut nav = ViewState::default();
    let mut pending: BTreeMap<String, bool> = BTreeMap::new();
    let mut pending_order: BTreeMap<String, u32> = BTreeMap::new();
    let mut filter = String::new();
    let mut follow_logs = false;
    let mut tabs_focus = false;

    loop {
        if !matches!(page, TuiPage::Logs(_)) {
            follow_logs = false;
        }
        let views = load_service_views();
        let theme = app.theme().clone();
        let mode = app.mode();
        let (mut screen, names, fields) = match &page {
            TuiPage::List(group) => {
                let view = list_view(
                    &views,
                    &pending,
                    &pending_order,
                    *group,
                    &filter,
                    app.cols(),
                    &theme,
                    mode,
                );
                (view.screen, view.names, None)
            }
            TuiPage::Detail(name) => match views.iter().find(|view| &view.name == name) {
                Some(service) => {
                    let view = detail_view(service, &pending, &pending_order, app.cols(), &theme, mode);
                    let offset = view.offset;
                    (view.screen, Vec::new(), Some((view.fields, offset)))
                }
                None => {
                    page = TuiPage::List(ServiceGroup::All);
                    continue;
                }
            },
            TuiPage::Logs(name) => (logs_view(name, follow_logs, &theme), Vec::new(), None),
        };
        if matches!(page, TuiPage::Logs(_)) && follow_logs {
            nav.offset = screen
                .body
                .len()
                .saturating_sub(app.rows().saturating_sub(3));
        }
        if tabs_focus && matches!(page, TuiPage::List(_)) {
            screen.subtitle = Some(t("分组栏：←/→ 切换，↓ 返回列表"));
        }
        app.draw(&screen, &mut nav);

        let is_list = matches!(page, TuiPage::List(_));
        let is_logs = matches!(page, TuiPage::Logs(_));
        match app.event(&screen, &mut nav) {
            UiEvent::Key(Key::CtrlC) => {
                let quit = if pending.is_empty() && pending_order.is_empty() {
                    true
                } else {
                    app.confirm_buttons(
                        &t("退出 sysmgr"),
                        &t("有未保存修改，退出并丢弃？"),
                        true,
                        &t("放弃并退出"),
                        &t("取消"),
                        ConfirmDefault::Cancel,
                    )
                };
                if quit {
                    break;
                }
            }
            UiEvent::Key(Key::Ctrl(b'k')) => {
                if let TuiPage::Logs(name) = &page {
                    if app.confirm_buttons(
                        &t("清空日志"),
                        &t(&format!("清空 {name} 的日志文件？")),
                        true,
                        &t("清空"),
                        &t("取消"),
                        ConfirmDefault::Cancel,
                    ) {
                        let path = format!("/State/services/log/{name}");
                        match std::fs::write(&path, b"") {
                            Ok(()) => app.notify(t("日志已清空"), Tone::Ok),
                            Err(error) => {
                                app.notify(format!("{}: {error}", t("清空失败")), Tone::Error)
                            }
                        }
                        nav.offset = 0;
                        follow_logs = true;
                    }
                }
            }
            UiEvent::Key(Key::Ctrl(b's')) => {
                if pending.is_empty() && pending_order.is_empty() {
                    app.notify(t("没有未保存的修改"), Tone::Muted);
                } else {
                    match save_pending(&mut pending, &mut pending_order) {
                        Ok(()) => app.notify(t("已保存 service.conf"), Tone::Ok),
                        Err(error) => app.notify(error, Tone::Error),
                    }
                }
            }
            UiEvent::Key(Key::Ctrl(b'z')) => {
                if pending.is_empty() && pending_order.is_empty() {
                    app.notify(t("没有未保存的修改"), Tone::Muted);
                } else if app.confirm_buttons(
                    &t("撤销全部未保存修改"),
                    &t(&format!(
                        "将丢弃 {} 项暂存。",
                        pending.len() + pending_order.len()
                    )),
                    true,
                    &t("丢弃"),
                    &t("取消"),
                    ConfirmDefault::Cancel,
                ) {
                    pending.clear();
                    pending_order.clear();
                    app.notify(t("已撤销未保存修改"), Tone::Ok);
                }
            }
            UiEvent::Key(Key::Esc) => {
                if tabs_focus {
                    tabs_focus = false;
                } else if matches!(page, TuiPage::Detail(_) | TuiPage::Logs(_)) {
                    page = TuiPage::List(ServiceGroup::All);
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
                    page = TuiPage::List(ServiceGroup::All);
                    nav.selected = 0;
                    nav.offset = 0;
                }
            }
            UiEvent::Key(Key::Up) | UiEvent::Key(Key::Char('k')) => {
                if tabs_focus {
                    continue;
                }
                if is_logs {
                    follow_logs = false;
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
                if is_logs {
                    follow_logs = false;
                    nav.offset =
                        (nav.offset + 1).min(screen.body.len().saturating_sub(app.view_height()));
                } else {
                    nav.selected =
                        (nav.selected + 1).min(screen.selectable.len().saturating_sub(1));
                }
            }
            UiEvent::Key(Key::Home) => {
                if is_logs {
                    follow_logs = false;
                    nav.offset = 0;
                } else {
                    nav.selected = 0;
                }
            }
            UiEvent::Key(Key::End) => {
                if is_logs {
                    follow_logs = true;
                    nav.offset = screen.body.len().saturating_sub(app.view_height());
                } else {
                    nav.selected = screen.selectable.len().saturating_sub(1);
                }
            }
            UiEvent::Key(Key::PageUp) => {
                if is_logs {
                    follow_logs = false;
                    nav.offset = nav.offset.saturating_sub(app.view_height().max(3));
                } else {
                    nav.selected = nav.selected.saturating_sub(app.view_height().max(3));
                }
            }
            UiEvent::Key(Key::PageDown) => {
                if is_logs {
                    follow_logs = false;
                    nav.offset = (nav.offset + app.view_height().max(3))
                        .min(screen.body.len().saturating_sub(app.view_height()));
                } else {
                    nav.selected = (nav.selected + app.view_height().max(3))
                        .min(screen.selectable.len().saturating_sub(1));
                }
            }
            UiEvent::Key(key @ (Key::Tab | Key::BackTab)) => {
                if let TuiPage::List(group) = page {
                    let next = if key == Key::BackTab {
                        (group.index() + 3) % 4
                    } else {
                        (group.index() + 1) % 4
                    };
                    page = TuiPage::List(ServiceGroup::from_index(next));
                    nav.selected = 0;
                    nav.offset = 0;
                }
            }
            UiEvent::Key(Key::F(5)) => app.notify(t("已刷新"), Tone::Ok),
            UiEvent::Key(Key::Char('/')) => {
                if is_list {
                    if let Some(text) = app.prompt(&t("查找"), &t("过滤"), &filter) {
                        filter = text;
                        nav.selected = 0;
                        nav.offset = 0;
                    }
                }
            }
            UiEvent::Key(Key::Char('?')) => help(&mut app),
            UiEvent::Key(Key::Char(ch)) => {
                if let Some(digit) = ch.to_digit(10) {
                    if (1..=4).contains(&digit) && is_list {
                        page = TuiPage::List(ServiceGroup::from_index(digit as usize - 1));
                        nav.selected = 0;
                        nav.offset = 0;
                    }
                }
            }
            UiEvent::Key(key @ (Key::Left | Key::Right)) if tabs_focus => {
                if let TuiPage::List(group) = page {
                    let next = if key == Key::Left {
                        (group.index() + 3) % 4
                    } else {
                        (group.index() + 1) % 4
                    };
                    page = TuiPage::List(ServiceGroup::from_index(next));
                    nav.selected = 0;
                    nav.offset = 0;
                }
            }
            UiEvent::Key(Key::Enter) | UiEvent::Key(Key::Right) => match &page {
                TuiPage::List(_) => {
                    if let Some(name) = names.get(nav.selected) {
                        page = TuiPage::Detail(name.clone());
                        nav.selected = 0;
                        nav.offset = 0;
                    }
                }
                TuiPage::Detail(name) => {
                    let Some(service) = views.iter().find(|view| &view.name == name) else {
                        page = TuiPage::List(ServiceGroup::All);
                        continue;
                    };
                    let Some((fields, offset)) = &fields else { continue };
                    let check = |_text: &str| PromptCheck::Ok;
                    let field = screen
                        .selectable
                        .get(nav.selected)
                        .copied()
                        .map(|line| line.saturating_sub(*offset))
                        .unwrap_or(0);
                    match fields.activate(field, &mut app, check) {
                        FieldAction::SetBool(next) => {
                            stage_enabled(&mut app, service, next, &mut pending)
                        }
                        FieldAction::SetInt(value) => {
                            stage_order(&mut app, service, value, &mut pending_order)
                        }
                        FieldAction::Run => {
                            if let Some(next) = run_action(
                                &mut app,
                                &screen,
                                &mut nav,
                                service,
                                field,
                                &pending,
                                &mut pending_order,
                            ) {
                                page = next;
                                if matches!(page, TuiPage::Logs(_)) {
                                    follow_logs = true;
                                }
                                nav.selected = 0;
                                nav.offset = 0;
                            }
                        }
                        FieldAction::Blocked(reason) => app.notify(reason, Tone::Warn),
                        _ => {}
                    }
                }
                TuiPage::Logs(_) => {}
            },
            UiEvent::Row(index) => {
                nav.selected = index;
            }
            UiEvent::Open(index) => {
                nav.selected = index;
                match &page {
                    TuiPage::List(_) => {
                        if let Some(name) = names.get(index) {
                            page = TuiPage::Detail(name.clone());
                            nav.selected = 0;
                            nav.offset = 0;
                        }
                    }
                    TuiPage::Detail(name) => {
                        let Some(service) = views.iter().find(|view| &view.name == name) else {
                            continue;
                        };
                        let Some((fields, offset)) = &fields else { continue };
                        let check = |_text: &str| PromptCheck::Ok;
                        let field = screen
                            .selectable
                            .get(index)
                            .copied()
                            .map(|line| line.saturating_sub(*offset))
                            .unwrap_or(0);
                        match fields.activate(field, &mut app, check) {
                            FieldAction::SetBool(next) => {
                                stage_enabled(&mut app, service, next, &mut pending)
                            }
                            FieldAction::SetInt(value) => {
                                stage_order(&mut app, service, value, &mut pending_order)
                            }
                            FieldAction::Run => {
                                if let Some(next) = run_action(
                                    &mut app,
                                    &screen,
                                    &mut nav,
                                    service,
                                    field,
                                    &pending,
                                    &mut pending_order,
                                ) {
                                    page = next;
                                    if matches!(page, TuiPage::Logs(_)) {
                                        follow_logs = true;
                                    }
                                    nav.selected = 0;
                                    nav.offset = 0;
                                }
                            }
                            FieldAction::Blocked(reason) => app.notify(reason, Tone::Warn),
                            _ => {}
                        }
                    }
                    TuiPage::Logs(_) => {}
                }
            }
            UiEvent::Scroll(_) => {
                if is_logs {
                    follow_logs = false;
                }
            }
            UiEvent::Tab(index) => {
                if matches!(page, TuiPage::List(_)) {
                    page = TuiPage::List(ServiceGroup::from_index(index.min(3)));
                    nav.selected = 0;
                    nav.offset = 0;
                    tabs_focus = false;
                }
            }
            UiEvent::Key(_) | UiEvent::Scroll(_) | UiEvent::Click(_, _) | UiEvent::Resize | UiEvent::Tick | UiEvent::Ignored => {}
        }
    }
    Some(0)
}
