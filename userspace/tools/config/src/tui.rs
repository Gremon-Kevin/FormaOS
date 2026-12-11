//! config 的全屏 TUI：分组页签 + 列表 + 字段详情（0009）。
//!
//! 交互基线：`Enter` 进入/编辑/执行，`←` 返回，`Tab` 切分组，`Esc` 清过滤
//! 或返回，修改先暂存、`Ctrl-S` 统一写入。

use std::collections::BTreeMap;

use textkit::form::{Field, FieldAction, FieldTable};
use textkit::style::{RenderMode, Theme, Tone};
use textkit::table::{Align, ColWidth, Column, Row, Table};
use textkit::widgets::{Hint, Tab, Tabs};
use textkit::{pad, truncate, App, Key, Line, PromptCheck, Screen, UiEvent, ViewState};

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

fn read_hints() -> Vec<Hint> {
    vec![
        hint("↑/↓ 滚动", Key::Other),
        hint("Tab 分组", Key::Tab),
        hint("? 帮助", Key::Char('?')),
        hint("Ctrl-C 退出", Key::CtrlC),
    ]
}

fn group_label(group: Group) -> String {
    t(match group {
        Group::SystemEnv => "系统",
        Group::UserEnv => "用户",
        Group::Network => "网络",
        Group::Services => "服务",
        Group::Fs => "文件系统",
        Group::Check => "检查",
        Group::Fpm => "fpm",
        Group::Accounts => "账号",
        Group::Sudo => "sudo",
        Group::Trust => "信任",
        Group::Bindings => "设备",
    })
}

fn effect_text(key: &str) -> &'static str {
    if key.starts_with("env.") {
        "新的登录会话（当前 shell 不变）"
    } else if key == "fs.case_sensitive" {
        "下次路径补全"
    } else if key.starts_with("net.") {
        "netstack 下次启动"
    } else if key.starts_with("svc.") {
        "sysmgr 下次启动"
    } else if key.starts_with("ui.") {
        "下次运行 config"
    } else {
        "—"
    }
}

fn identity() -> String {
    if unsafe { libc::geteuid() } == 0 {
        t("root")
    } else {
        t("只读")
    }
}

fn tabs(active: Group, counts: &[usize; 11]) -> Tabs {
    let tabs = Group::ALL
        .iter()
        .map(|group| {
            let badge = counts[group.index()];
            if badge > 0 {
                Tab::new(group_label(*group)).badge(format!("*{badge}"))
            } else {
                Tab::new(group_label(*group))
            }
        })
        .collect();
    Tabs::new(tabs, active.index())
}

fn matches_filter(filter: &str, fields: &[&str]) -> bool {
    let needle = filter.to_lowercase();
    needle.is_empty() || fields.iter().any(|field| field.to_lowercase().contains(&needle))
}

struct ListView {
    screen: Screen,
    keys: Vec<String>,
}

struct DetailView {
    screen: Screen,
    fields: FieldTable,
    /// 字段区在 `body` 中的起始行；`Enter` 时用于把选中位置换算成字段下标。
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

fn key_row(view: &libconfig::KeyView, staged: Option<&Staged>) -> Row {
    let value = staged
        .map(|item| item.value.clone())
        .unwrap_or_else(|| view.value.clone());
    let label = if staged.is_some() {
        format!("{} *", view.key)
    } else {
        view.key.clone()
    };
    let status = if staged.is_some() {
        t("已暂存")
    } else if !view.known {
        t("未识别")
    } else if !view.wired || !view.writable {
        t("只读")
    } else if view.source == "default" {
        t("默认")
    } else {
        t("可写")
    };
    let row = Row::new(vec![
        label,
        preview(&value),
        source_tag(&view.source).to_string(),
        status,
    ]);
    if staged.is_some() {
        row.italic()
    } else {
        row
    }
}

fn key_table(
    snapshot: &Snapshot,
    pending: &BTreeMap<String, Staged>,
    prefixes: &[&str],
    scope: Option<Scope>,
    filter: &str,
) -> (Table, Vec<String>) {
    let mut table = Table::new(vec![
        Column::fixed("名称", 24),
        Column::flex("值", 1),
        Column::fixed("来源", 16),
        Column::right("状态", 8),
    ])
    .empty(t("（没有匹配的配置项）"));
    let mut keys = Vec::new();
    for prefix in prefixes {
        for view in snapshot.list(prefix) {
            if let Some(scope) = scope {
                if view.scope != scope {
                    continue;
                }
            }
            if !matches_filter(filter, &[&view.key, &view.value, &view.source]) {
                continue;
            }
            let staged = pending.get(&view.key);
            table = table.row(key_row(&view, staged));
            keys.push(view.key.clone());
        }
    }
    (table, keys)
}

/// 工具配置的文件分组：按 schema 显示记录，Enter 进入字段表。
fn tool_group_view(
    group: Group,
    staged: &BTreeMap<(String, usize, String), String>,
    cols: usize,
    theme: &Theme,
    mode: RenderMode,
    pending_total: usize,
    counts: &[usize; 11],
) -> ListView {
    let id = group.tool_id().unwrap_or("");
    let tool = libconfig::tool_file(id);
    let schema = libconfig::tool_schema_or_kv(id);
    let entries = libconfig::tool_entries(id).unwrap_or_default();
    let field_count = schema.as_ref().map(|s| s.fields.len()).unwrap_or(0);
    let labels: Vec<&'static str> = schema
        .as_ref()
        .map(|schema| schema.fields.iter().map(|field| field.label).collect())
        .unwrap_or_default();
    let mut columns: Vec<Column> = Vec::new();
    for (index, label) in labels.iter().enumerate() {
        if index == 0 {
            columns.push(Column::fixed(label, 18));
        } else {
            columns.push(Column::new(label, ColWidth::Flex(1), Align::Left));
        }
    }
    if columns.is_empty() {
        columns.push(Column::flex("值", 1));
    }
    let mut table = Table::new(columns)
        .empty(t("（文件不存在或没有可解析记录）"));
    let writable = tool.map(|tool| tool.writable).unwrap_or(true);
    let owner = tool.map(|tool| tool.owner.to_string()).unwrap_or_default();
    let mut keys = Vec::new();
    for entry in entries.iter() {
        let mut fields = entry.fields.clone();
        fields.resize(labels.len().max(1), String::new());
        let staged_any = schema
            .as_ref()
            .map(|schema| {
                schema.fields.iter().any(|field| {
                    staged.contains_key(&(id.to_string(), entry.line, field.key.to_string()))
                })
            })
            .unwrap_or(false);
        let mut cells: Vec<String> = fields.clone();
        if let Some(schema) = &schema {
            for (index, field) in schema.fields.iter().enumerate() {
                if let Some(value) =
                    staged.get(&(id.to_string(), entry.line, field.key.to_string()))
                {
                    if index < cells.len() {
                        cells[index] = value.clone();
                    }
                }
            }
        }
        if let Some(first) = cells.first_mut() {
            if staged_any {
                *first = format!("{first} *");
            }
        }
        table = table.row(if staged_any {
            Row::new(cells).italic()
        } else {
            Row::new(cells)
        });
        keys.push(entry.line.to_string());
    }
    let render = table.render(cols, theme, mode.ascii);
    let path = tool.map(|tool| tool.path.to_string()).unwrap_or_default();
    let screen = make_screen(
        t("配置"),
        path,
        Some(tabs(group, counts)),
        Some(format!(
            "{}: {}   {}",
            t("归属"),
            owner,
            if tool.map(|tool| tool.writable).unwrap_or(true) {
                t("Enter 编辑字段   Ctrl-S 写回")
            } else {
                t("只读：由归属工具管理")
            }
        )),
        render.lines,
        render.selectable,
        render.italic,
        vec![
            hint("↑/↓ 移动", Key::Other),
            hint("Enter 编辑", Key::Enter),
            hint("Ctrl-S 写回", Key::Ctrl(b's')),
            hint("Ctrl-Z 撤销", Key::Ctrl(b'z')),
            hint("Tab 分组", Key::Tab),
            hint("Ctrl-C 退出", Key::CtrlC),
        ],
        pending_total,
    );
    ListView { screen, keys }
}

/// 一条工具记录的字段表（字段级编辑）。
fn tool_entry_view(
    id: &str,
    line: usize,
    staged: &BTreeMap<(String, usize, String), String>,
    cols: usize,
    theme: &Theme,
    mode: RenderMode,
    pending_total: usize,
) -> DetailView {
    let schema = libconfig::tool_schema_or_kv(id);
    let entries = libconfig::tool_entries(id).unwrap_or_default();
    let entry = entries.iter().find(|entry| entry.line == line);
    let mut fields = FieldTable::new();
    let writable = libconfig::tool_file(id).map(|tool| tool.writable).unwrap_or(false);
    if let Some(schema) = &schema {
        for (index, field) in schema.fields.iter().enumerate() {
            let value = staged
                .get(&(id.to_string(), line, field.key.to_string()))
                .cloned()
                .or_else(|| entry.and_then(|entry| entry.fields.get(index).cloned()))
                .unwrap_or_default();
            let staged_this = staged.contains_key(&(id.to_string(), line, field.key.to_string()));
            let mut item = if writable {
                Field::text(t(field.label), value)
            } else {
                Field::readonly(
                    t(field.label),
                    value,
                    t("只读：信任根由 fpm system trust 管理"),
                )
            };
            if staged_this {
                item = item.staged(true);
            }
            fields = fields.push(item);
        }
    }
    let render = fields.render(cols, theme, mode.ascii);
    let body = render.lines;
    let selectable: Vec<usize> = render.selectable.clone();
    let mut screen = make_screen(
        format!("{} > {}", t("配置"), libconfig::tool_file(id).map(|tool| tool.name).unwrap_or(id)),
        format!("{} {}", t("第"), line + 1),
        None,
        Some(t("Enter 编辑字段，Ctrl-S 写回该行")),
        body,
        selectable,
        Vec::new(),
        vec![
            hint("↑/↓ 选择", Key::Other),
            hint("Enter 编辑", Key::Enter),
            hint("Ctrl-S 写回", Key::Ctrl(b's')),
            hint("Esc 返回", Key::Left),
            hint("Ctrl-C 退出", Key::CtrlC),
        ],
        pending_total,
    );
    screen.identity = identity();
    DetailView { screen, fields, offset: 0 }
}

fn list_view(
    snapshot: &Snapshot,
    pending: &BTreeMap<String, Staged>,
    group: Group,
    filter: &str,
    cols: usize,
    theme: &Theme,
    mode: RenderMode,
) -> ListView {
    let counts = pending_counts(pending);
    let pending_total = pending.len();
    let mut subtitle = if filter.is_empty() {
        None
    } else {
        Some(format!("{}: {filter}   Esc {}", t("过滤"), t("清除")))
    };

    let (body, selectable, italic, keys, hints) = match group {
        Group::Check => {
            let issues = snapshot.check();
            let mut body = Vec::new();
            for issue in &issues {
                let location = match issue.line {
                    Some(line) => format!("{}:{}", issue.file, line),
                    None => issue.file.clone(),
                };
                let mark = match issue.level {
                    Level::Error => "错误",
                    Level::Warn => "警告",
                    Level::Info => "提示",
                };
                body.push(Line::styled(
                    truncate(&format!("   {} {}  {}", t(mark), location, issue.message), cols),
                    theme.text,
                ));
            }
            if body.is_empty() {
                body.push(Line::styled(
                    format!("   {}", t("（没有发现问题）")),
                    theme.muted,
                ));
            }
            let errors = issues.iter().filter(|i| i.level == Level::Error).count();
            body.push(Line::styled(
                format!("   {}: {errors}", t("错误数")),
                theme.muted,
            ));
            (body, Vec::new(), Vec::new(), Vec::new(), read_hints())
        }
        _ => {
            let (prefixes, scope): (&[&str], Option<Scope>) = match group {
                Group::SystemEnv => (&["env."], Some(Scope::System)),
                Group::UserEnv => (&["env."], Some(Scope::User)),
                Group::Network => (&["net."], None),
                Group::Services => (&["feature.", "svc."], None),
                Group::Fs => (&["fs."], None),
                _ => (&[], None),
            };
            let (table, keys) = key_table(snapshot, pending, prefixes, scope, filter);
            let render = table.render(cols, theme, mode.ascii);
            if filter.is_empty() {
                subtitle = None;
            }
            (
                render.lines,
                render.selectable,
                render.italic,
                keys,
                list_hints(),
            )
        }
    };

    let screen = make_screen(
        t("配置"),
        String::new(),
        Some(tabs(group, &counts)),
        subtitle,
        body,
        selectable,
        italic,
        hints,
        pending_total,
    );
    ListView { screen, keys }
}

fn info_row(label: &str, value: &str, note: &str) -> Row {
    Row::plain(vec![label.to_string(), value.to_string(), note.to_string()])
}

fn detail_view(
    snapshot: &Snapshot,
    pending: &BTreeMap<String, Staged>,
    key: &str,
    scope: Scope,
    cols: usize,
    theme: &Theme,
    mode: RenderMode,
) -> DetailView {
    let Ok(view) = snapshot.lookup(key) else {
        let screen = make_screen(
            format!("{} > {}", t("配置"), t("详情")),
            key.to_string(),
            None,
            None,
            vec![Line::styled(
                format!("   {}：{key}", t("未知配置项")),
                theme.error,
            )],
            Vec::new(),
            Vec::new(),
            read_hints(),
            pending.len(),
        );
        return DetailView { screen, fields: FieldTable::new(), offset: 0 };
    };
    let staged = pending.get(key);
    let current = staged.map(|item| item.value.clone()).unwrap_or_else(|| view.value.clone());
    let mark = if staged.is_some() { " *" } else { "" };
    let session = scope == Scope::User && key.starts_with("env.");

    let mut info = Table::new(vec![
        Column::fixed("项目", 12),
        Column::flex("值", 3),
        Column::flex("说明", 2),
    ])
    .header(false)
    .rule(false);
    info = info
        .row(info_row(&t("名称"), key, ""))
        .row(info_row(&t("已保存值"), &preview(&view.value), ""))
        .row(info_row(
            &t("来源文件"),
            &format!("{}:{}", source_file(&view.source), source_line(&view.source)),
            "",
        ))
        .row(info_row(&t("生效时机"), &t(effect_text(key)), ""));
    if staged.is_some() {
        info = info.row(info_row(&t("暂存值"), &preview(&current), &t("未保存")));
    }
    if key.starts_with("env.") {
        info = info
            .row(info_row(
                &t("用户值"),
                view.user_value
                    .as_ref()
                    .map(|value| preview(value))
                    .unwrap_or_else(|| t("（未设置）"))
                    .as_str(),
                "",
            ))
            .row(info_row(
                &t("系统值"),
                view.system_value
                    .as_ref()
                    .map(|value| preview(value))
                    .unwrap_or_else(|| t("（未设置）"))
                    .as_str(),
                "",
            ));
        if session {
            let name = &key[4..];
            let value = std::env::var(name).unwrap_or_else(|_| t("（未设置）"));
            info = info.row(info_row(&t("会话值"), &preview(&value), &t("只读")));
        }
    }
    if let Some(default) = &view.default {
        info = info.row(info_row(&t("默认值"), &preview(default), ""));
    }
    if let Some(note) = &view.note {
        info = info.row(info_row(&t("说明"), note, ""));
    }
    let info_render = info.render(cols, theme, mode.ascii);
    let mut body = info_render.lines;
    body.push(Line::new());
    body.push(Line::styled(format!("  {}", t("操作")), theme.accent));

    let writable = view.wired && view.writable;
    let deny_reason = if !view.known {
        t("未识别项：原样保留，不在这里修改")
    } else if !view.wired {
        t("当前构建未接线，写了也不生效")
    } else {
        t("只读：该键不允许在此修改")
    };
    let mut edit = if writable {
        Field::text(t("编辑值"), current.clone())
    } else {
        Field::readonly(t("编辑值"), current.clone(), deny_reason.clone())
    };
    if staged.is_some() {
        edit = edit.staged(true);
    }
    let mut restore = Field::action(t("恢复已保存值"));
    if staged.is_none() {
        restore = restore.enabled(false);
    }
    let fields = FieldTable::new().push(edit).push(restore);
    let field_render = fields.render(cols, theme, mode.ascii);
    let offset = body.len();
    body.extend(field_render.lines);
    let mut selectable = field_render.selectable.iter().map(|i| i + offset).collect::<Vec<_>>();
    let mut italic = Vec::new();
    if staged.is_some() {
        italic.push(offset);
    }
    selectable.sort_unstable();

    let mut screen = make_screen(
        format!("{} > {key}{mark}", t("配置")),
        format!("{}:{}", source_file(&view.source), source_line(&view.source)),
        None,
        None,
        body,
        selectable,
        italic,
        detail_hints(),
        pending.len(),
    );
    if !writable {
        screen.subtitle = Some(deny_reason);
    }
    DetailView { screen, fields, offset }
}

fn filter_check(key: &str, scope: Scope) -> impl Fn(&str) -> PromptCheck + '_ {
    move |text: &str| match check_edit(key, text, scope, true) {
        Ok(()) => PromptCheck::Ok,
        Err(error) => PromptCheck::Error(i18n::tr_text(&error)),
    }
}

fn saved_value(snapshot: &Snapshot, key: &str) -> Option<String> {
    snapshot.lookup(key).ok().map(|view| view.value)
}

fn stage_edit(
    app: &mut App,
    snapshot: &Snapshot,
    key: &str,
    scope: Scope,
    value: String,
    pending: &mut BTreeMap<String, Staged>,
) {
    let saved = saved_value(snapshot, key);
    if saved.as_deref() == Some(value.as_str()) {
        pending.remove(key);
        app.notify(i18n::tr_text("与已保存值相同，已取消暂存"), Tone::Muted);
        return;
    }
    if let Err(error) = check_edit(key, &value, scope, true) {
        app.notify(format!("{}: {error}", t("错误")), Tone::Error);
        return;
    }
    let mut force = false;
    if key.ends_with(".enabled") && value == "false" {
        let name = key
            .trim_start_matches("svc.")
            .trim_end_matches(".enabled");
        let critical = libconfig::is_critical_service(name)
            || snapshot
                .services
                .entries
                .iter()
                .any(|service| service.pipefrom == name);
        if critical {
            if !app.confirm_buttons(
                &t("停用关键服务"),
                &t(&format!(
                    "{name} 被登录或其它服务依赖，停用后可能无法登录。仍然停用？"
                )),
                true,
                &t("停用"),
                &t("取消"),
                textkit::ConfirmDefault::Cancel,
            ) {
                return;
            }
            force = true;
        }
    }
    pending.insert(
        key.to_string(),
        Staged { value: value.clone(), force, scope },
    );
    app.notify(
        format!(
            "{} {key}（Ctrl-S {}）",
            t("已暂存"),
            t("保存")
        ),
        Tone::Ok,
    );
}

fn save_all(app: &mut App, pending: &mut BTreeMap<String, Staged>) {
    if pending.is_empty() {
        app.notify(t("没有未保存的修改"), Tone::Muted);
        return;
    }
    let mut saved = 0usize;
    let mut failure = None;
    for (key, staged) in pending.iter() {
        match tui_apply(key, &staged.value, staged.scope, staged.force) {
            Ok(_) => saved += 1,
            Err(error) => {
                failure = Some(format!("{key}: {error}"));
                break;
            }
        }
    }
    match failure {
        Some(error) => app.notify(
            format!("{}（{} {saved}）: {error}", t("保存失败"), t("已写入")),
            Tone::Error,
        ),
        None => {
            pending.clear();
            app.notify(format!("{} {saved} {}", t("已保存"), t("项")), Tone::Ok);
        }
    }
}

/// 工具记录字段表的 Enter 处理：打开输入框、校验、暂存。
fn activate_tool_field(
    app: &mut App,
    screen: &Screen,
    selected: usize,
    fields: &Option<(FieldTable, usize)>,
    id: &str,
    line: usize,
    staged: &mut BTreeMap<(String, usize, String), String>,
) {
    let Some((table, offset)) = fields else { return };
    let Some(schema) = libconfig::tool_schema_or_kv(id) else { return };
    let index = screen
        .selectable
        .get(selected)
        .copied()
        .map(|line| line.saturating_sub(*offset))
        .unwrap_or(0);
    let Some(field) = schema.fields.get(index) else { return };
    let key = field.key.to_string();
    let check = |value: &str| match libconfig::tool_validate_field(id, &key, value) {
        Ok(()) => PromptCheck::Ok,
        Err(error) => PromptCheck::Error(error),
    };
    match table.activate(index, app, check) {
        FieldAction::SetText(value) => {
            staged.insert((id.to_string(), line, key), value);
            app.notify(format!("{} {}", t("已暂存"), field.label), Tone::Ok);
        }
        FieldAction::Blocked(reason) => app.notify(reason, Tone::Warn),
        _ => {}
    }
}

fn save_tool_fields(app: &mut App, edits: &mut BTreeMap<(String, usize, String), String>) {
    if edits.is_empty() {
        return;
    }
    let mut written = 0usize;
    for ((id, line, field), value) in edits.iter() {
        match libconfig::tool_set_field(id, *line, field, value) {
            Ok(()) => written += 1,
            Err(error) => {
                app.notify(format!("{}: {error}", t("写回失败")), Tone::Error);
                return;
            }
        }
    }
    edits.clear();
    app.notify(format!("{} {written} {}", t("已写回"), t("字段")), Tone::Ok);
}

fn help(app: &mut App) {
    app.help(
        &t("config 帮助"),
        &[
            (&t("↑/↓ j/k"), &t("移动")),
            (&t("PgUp/PgDn"), &t("翻页")),
            (&t("Home/End"), &t("首/尾")),
            (&t("Enter"), &t("进入详情；详情页编辑/执行当前字段")),
            (&t("→"), &t("进入下一层")),
            (&t("← / Esc"), &t("返回上一层；列表页清除过滤")),
            (&t("Tab / Shift-Tab"), &t("切换分组；1-7 直选")),
            (&t("/"), &t("过滤")),
            (&t("?"), &t("本帮助")),
            (&t("Ctrl-S"), &t("保存全部暂存")),
            (&t("Ctrl-Z"), &t("撤销全部暂存")),
            (&t("F5"), &t("立即刷新")),
            (&t("Ctrl-C"), &t("退出")),
        ],
    );
}

pub fn run(ui: &Ui) -> i32 {
    let mode = RenderMode { color: ui.color, ascii: ui.ascii };
    let Some(mut app) = App::enter(mode) else {
        eprintln!("{}", i18n::tr_output("config: 无法进入全屏 TUI（需要终端）。"));
        eprintln!("{}", i18n::tr_output("改用批处理：config <键> [值]，或 config list / config check。"));
        return 2;
    };
    app.set_title("FormaOS config");
    let mut stack: Vec<Page> = vec![Page::List(Group::SystemEnv)];
    let mut nav = ViewState::default();
    let mut pending: BTreeMap<String, Staged> = BTreeMap::new();
    /// 工具配置的字段级暂存：(工具 id, 行号, 字段) → 新值。
    let mut tool_fields: BTreeMap<(String, usize, String), String> = BTreeMap::new();
    let mut filter = String::new();
    let mut message: Option<(String, Tone)> = None;
    /// 焦点在顶部页签栏（从列表首行再按 ↑ 进入）。
    let mut tabs_focus = false;

    loop {
        let snapshot = Snapshot::load();
        let page = stack.last().cloned().unwrap_or(Page::List(Group::SystemEnv));
        let theme = app.theme().clone();
        let mode = app.mode();
        let mut counts = pending_counts(&pending);
        for ((id, _, _), _) in tool_fields.iter() {
            let index = Group::ALL
                .iter()
                .position(|group| group.tool_id() == Some(id.as_str()));
            if let Some(index) = index {
                if let Some(slot) = counts.get_mut(index) {
                    *slot += 1;
                }
            }
        }
        let pending_total = pending.len() + tool_fields.len();
        let (mut screen, keys, fields) = match &page {
            Page::List(group) => {
                if group.tool_id().is_some() {
                    let view = tool_group_view(
                        *group,
                        &tool_fields,
                        app.cols(),
                        &theme,
                        mode,
                        pending_total,
                        &counts,
                    );
                    (view.screen, view.keys, None)
                } else {
                    let view = list_view(
                        &snapshot,
                        &pending,
                        *group,
                        &filter,
                        app.cols(),
                        &theme,
                        mode,
                    );
                    (view.screen, view.keys, None)
                }
            }
            Page::ToolEntry { id, line } => {
                let view = tool_entry_view(
                    id,
                    *line,
                    &tool_fields,
                    app.cols(),
                    &theme,
                    mode,
                    pending_total,
                );
                (view.screen, Vec::new(), Some((view.fields, view.offset)))
            }
            Page::Detail { key, scope } => {
                let view = detail_view(
                    &snapshot,
                    &pending,
                    key,
                    *scope,
                    app.cols(),
                    &theme,
                    mode,
                );
                let offset = view.offset;
                (view.screen, Vec::new(), Some((view.fields, offset)))
            }
        };
        if let Page::List(_) = &page {
            if pending_total > 0 {
                screen.message = Some((
                    format!(
                        "{} {} | Ctrl-S {} | Ctrl-Z {}",
                        pending_total,
                        t("项未保存"),
                        t("保存"),
                        t("撤销")
                    ),
                    Tone::Warn,
                ));
            }
            if tabs_focus {
                screen.subtitle = Some(t("分组栏：←/→ 切换，↓ 返回列表"));
            }
        }
        if let Page::Detail { .. } = page {
            if screen.subtitle.is_none() && !pending.is_empty() {
                screen.message = Some((format!("{} {}", pending.len(), t("项未保存")), Tone::Warn));
            }
        }
        app.draw(&screen, &mut nav);

        let is_list = matches!(page, Page::List(_));
        match app.event(&screen, &mut nav) {
            UiEvent::Key(Key::CtrlC) => {
                let quit = pending.is_empty() && tool_fields.is_empty()
                    || app.confirm_buttons(
                        &t("未保存的更改"),
                        &t(&format!("有 {pending_total} 项未保存，退出将丢失这些修改。")),
                        true,
                        &t("放弃并退出"),
                        &t("取消"),
                        textkit::ConfirmDefault::Cancel,
                    );
                if quit {
                    break;
                }
            }
            UiEvent::Key(Key::Ctrl(b's')) => {
                save_all(&mut app, &mut pending);
                save_tool_fields(&mut app, &mut tool_fields);
                message = None;
            }
            UiEvent::Key(Key::Ctrl(b'z')) => {
                let total = pending.len() + tool_fields.len();
                if total == 0 {
                    app.notify(t("没有未保存的修改"), Tone::Muted);
                } else if app.confirm_buttons(
                    &t("撤销全部未保存修改"),
                    &t(&format!("将丢弃 {total} 项暂存。")),
                    true,
                    &t("丢弃"),
                    &t("取消"),
                    textkit::ConfirmDefault::Cancel,
                ) {
                    pending.clear();
                    tool_fields.clear();
                    app.notify(format!("{} {total} {}", t("已撤销"), t("项")), Tone::Ok);
                }
            }
            UiEvent::Key(Key::Up) | UiEvent::Key(Key::Char('k')) => {
                if tabs_focus {
                    continue;
                }
                if is_list && !matches!(page, Page::List(Group::Check)) {
                    if nav.selected == 0 {
                        // 已在首行：再按 ↑ 进入分组栏。
                        tabs_focus = true;
                    } else {
                        nav.selected -= 1;
                    }
                } else {
                    nav.offset = nav.offset.saturating_sub(1);
                }
            }
            UiEvent::Key(Key::Down) | UiEvent::Key(Key::Char('j')) => {
                if tabs_focus {
                    tabs_focus = false;
                    continue;
                }
                if is_list && !matches!(page, Page::List(Group::Check)) {
                    nav.selected =
                        (nav.selected + 1).min(screen.selectable.len().saturating_sub(1));
                } else {
                    nav.offset = (nav.offset + 1)
                        .min(screen.body.len().saturating_sub(app.view_height()));
                }
            }
            UiEvent::Key(Key::Home) => {
                if is_list && !matches!(page, Page::List(Group::Check)) {
                    nav.selected = 0;
                } else {
                    nav.offset = 0;
                }
            }
            UiEvent::Key(Key::End) => {
                if is_list && !matches!(page, Page::List(Group::Check)) {
                    nav.selected = screen.selectable.len().saturating_sub(1);
                } else {
                    nav.offset = screen.body.len().saturating_sub(app.view_height());
                }
            }
            UiEvent::Key(Key::PageUp) => {
                if is_list && !matches!(page, Page::List(Group::Check)) {
                    nav.selected = nav.selected.saturating_sub(app.view_height().max(3));
                } else {
                    nav.offset = nav.offset.saturating_sub(app.view_height().max(3));
                }
            }
            UiEvent::Key(Key::PageDown) => {
                if is_list && !matches!(page, Page::List(Group::Check)) {
                    nav.selected = (nav.selected + app.view_height().max(3))
                        .min(screen.selectable.len().saturating_sub(1));
                } else {
                    nav.offset = (nav.offset + app.view_height().max(3))
                        .min(screen.body.len().saturating_sub(app.view_height()));
                }
            }
            UiEvent::Key(Key::Left) | UiEvent::Key(Key::Backspace) => {
                if tabs_focus {
                    if let Page::List(group) = page {
                        let next = (group.index() + Group::ALL.len() - 1) % Group::ALL.len();
                        stack.pop();
                        stack.push(Page::List(Group::from_index(next)));
                        nav.selected = 0;
                        nav.offset = 0;
                    }
                } else if stack.len() > 1 {
                    stack.pop();
                    nav.selected = 0;
                    nav.offset = 0;
                }
            }
            UiEvent::Key(Key::Esc) => {
                if tabs_focus {
                    tabs_focus = false;
                } else if stack.len() > 1 {
                    stack.pop();
                    nav.selected = 0;
                    nav.offset = 0;
                } else if !filter.is_empty() {
                    filter.clear();
                    nav.selected = 0;
                    nav.offset = 0;
                }
            }
            UiEvent::Key(Key::Right) if tabs_focus => {
                if let Page::List(group) = page {
                    let next = (group.index() + 1) % Group::ALL.len();
                    stack.pop();
                    stack.push(Page::List(Group::from_index(next)));
                    nav.selected = 0;
                    nav.offset = 0;
                }
            }
            UiEvent::Key(key @ (Key::Tab | Key::BackTab)) => {
                if let Page::List(group) = page {
                    let next = if key == Key::BackTab {
                        (group.index() + Group::ALL.len() - 1) % Group::ALL.len()
                    } else {
                        (group.index() + 1) % Group::ALL.len()
                    };
                    stack.pop();
                    stack.push(Page::List(Group::from_index(next)));
                    nav.selected = 0;
                    nav.offset = 0;
                }
            }
            UiEvent::Key(Key::F(5)) => app.notify(t("已刷新"), Tone::Ok),
            UiEvent::Key(Key::Char('/')) => {
                if let Page::List(_) = page {
                    if let Some(text) = app.prompt(&t("过滤"), &t("过滤"), &filter) {
                        filter = text;
                        nav.selected = 0;
                        nav.offset = 0;
                    }
                }
            }
            UiEvent::Key(Key::Char('?')) => help(&mut app),
            UiEvent::Key(Key::Char(ch)) => {
                if let Some(digit) = ch.to_digit(10) {
                    if (1..=9).contains(&digit) && is_list {
                        stack.pop();
                        stack.push(Page::List(Group::from_index(digit as usize - 1)));
                        nav.selected = 0;
                        nav.offset = 0;
                        tabs_focus = false;
                    }
                }
            }
            UiEvent::Key(Key::Enter) | UiEvent::Key(Key::Right) => match &page {
                Page::List(group) => {
                    if let Some(id) = group.tool_id() {
                        if let Some(line) = keys.get(nav.selected).and_then(|key| key.parse().ok()) {
                            stack.push(Page::ToolEntry { id: id.to_string(), line });
                            nav.selected = 0;
                            nav.offset = 0;
                        }
                    } else if let Some(key) = keys.get(nav.selected) {
                        let scope = snapshot
                            .lookup(key)
                            .map(|view| view.scope)
                            .unwrap_or(Scope::System);
                        stack.push(Page::Detail { key: key.clone(), scope });
                        nav.selected = 0;
                        nav.offset = 0;
                    }
                }
                Page::ToolEntry { id, line } => {
                    activate_tool_field(
                        &mut app,
                        &screen,
                        nav.selected,
                        &fields,
                        id,
                        *line,
                        &mut tool_fields,
                    );
                }
                Page::Detail { key, scope } => {
                    if let Some((fields, offset)) = &fields {
                        let check = filter_check(key, *scope);
                        let field = screen
                            .selectable
                            .get(nav.selected)
                            .copied()
                            .map(|line| line.saturating_sub(*offset))
                            .unwrap_or(0);
                        match fields.activate(field, &mut app, check) {
                            FieldAction::SetText(value) => {
                                stage_edit(&mut app, &snapshot, key, *scope, value, &mut pending)
                            }
                            FieldAction::Run => {
                                if pending.remove(key).is_some() {
                                    app.notify(t("已恢复为已保存值"), Tone::Ok);
                                } else {
                                    app.notify(t("没有需要恢复的修改"), Tone::Muted);
                                }
                            }
                            FieldAction::Blocked(reason) => app.notify(reason, Tone::Warn),
                            _ => {}
                        }
                    }
                }
            },
            UiEvent::Row(index) => {
                nav.selected = index;
            }
            UiEvent::Open(index) => {
                nav.selected = index;
                match &page {
                    Page::List(group) => {
                        if let Some(id) = group.tool_id() {
                            if let Some(line) = keys.get(index).and_then(|key| key.parse().ok()) {
                                stack.push(Page::ToolEntry { id: id.to_string(), line });
                                nav.selected = 0;
                                nav.offset = 0;
                            }
                        } else if let Some(key) = keys.get(index) {
                            let scope = snapshot
                                .lookup(key)
                                .map(|view| view.scope)
                                .unwrap_or(Scope::System);
                            stack.push(Page::Detail { key: key.clone(), scope });
                            nav.selected = 0;
                            nav.offset = 0;
                        }
                    }
                    Page::ToolEntry { id, line } => {
                        activate_tool_field(
                            &mut app,
                            &screen,
                            index,
                            &fields,
                            id,
                            *line,
                            &mut tool_fields,
                        );
                    }
                    Page::Detail { key, scope } => {
                        if let Some((fields, offset)) = &fields {
                            let key = key.clone();
                            let scope = *scope;
                            let check = filter_check(&key, scope);
                            let field = screen
                                .selectable
                                .get(index)
                                .copied()
                                .map(|line| line.saturating_sub(*offset))
                                .unwrap_or(0);
                            match fields.activate(field, &mut app, check) {
                                FieldAction::SetText(value) => {
                                    stage_edit(&mut app, &snapshot, &key, scope, value, &mut pending)
                                }
                                FieldAction::Run => {
                                    pending.remove(&key);
                                }
                                FieldAction::Blocked(reason) => app.notify(reason, Tone::Warn),
                                _ => {}
                            }
                        }
                    }
                }
            }
            UiEvent::Tab(index) => {
                if is_list {
                    let index = index.min(Group::ALL.len() - 1);
                    stack.pop();
                    stack.push(Page::List(Group::from_index(index)));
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
    0
}
