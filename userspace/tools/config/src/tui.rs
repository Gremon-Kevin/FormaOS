//! config 的全屏 TUI：页面构建与交互全部走 textkit。

use std::collections::BTreeMap;

use textkit::style::{RenderMode, Theme, Tone};
use textkit::table::{Column, Row, Table};
use textkit::widgets::{Hint, Tab, Tabs};
use textkit::{truncate, App, Key, Line, Screen, UiEvent, ViewState};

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
        hint("←/Esc 返回", Key::Esc),
        hint("/ 查找", Key::Char('/')),
        hint("? 帮助", Key::Char('?')),
        hint("Ctrl-C 退出", Key::CtrlC),
    ]
}

fn detail_hints() -> Vec<Hint> {
    vec![
        hint("Enter/→ 编辑", Key::Enter),
        hint("Ctrl-S 保存", Key::Ctrl(b's')),
        hint("Ctrl-Z 撤销", Key::Ctrl(b'z')),
        hint("←/Esc 返回", Key::Esc),
        hint("? 帮助", Key::Char('?')),
        hint("Ctrl-C 退出", Key::CtrlC),
    ]
}

fn read_hints() -> Vec<Hint> {
    vec![
        hint("↑/↓ 滚动", Key::Other),
        hint("←/Esc 返回", Key::Esc),
        hint("? 帮助", Key::Char('?')),
        hint("Ctrl-C 退出", Key::CtrlC),
    ]
}

struct View {
    screen: Screen,
    keys: Vec<Option<String>>,
}

fn make_view(
    title: String,
    right: String,
    tabs: Option<Tabs>,
    subtitle: Option<String>,
    body: Vec<Line>,
    selectable: Vec<usize>,
    italic: Vec<usize>,
    hints: Vec<Hint>,
    status: String,
    keys: Vec<Option<String>>,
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
        keys,
    }
}

fn table_view(
    title: &str,
    right: &str,
    mut table: Table,
    keys: Vec<Option<String>>,
    status: &str,
    cols: usize,
    theme: &Theme,
    mode: RenderMode,
) -> View {
    table = table.header(false).rule(false);
    let render = table.render(cols, theme, mode.ascii);
    make_view(
        t(title),
        t(right),
        None,
        None,
        render.lines,
        render.selectable,
        render.italic,
        list_hints(),
        t(status),
        keys,
    )
}

fn page_from_index(index: usize) -> Page {
    match index {
        0 => Page::Env(Scope::System),
        1 => Page::Env(Scope::User),
        2 => Page::Network,
        3 => Page::Services,
        4 => Page::Fs,
        5 => Page::Check,
        _ => Page::External,
    }
}

fn page_index(page: &Page) -> usize {
    match page {
        Page::Env(Scope::System) => 0,
        Page::Env(Scope::User) => 1,
        Page::Network => 2,
        Page::Services => 3,
        Page::Fs => 4,
        Page::Check => 5,
        Page::External => 6,
        Page::Main | Page::Detail { .. } => 0,
    }
}

fn matches_filter(filter: &str, fields: &[&str]) -> bool {
    let needle = filter.to_lowercase();
    needle.is_empty() || fields.iter().any(|field| field.to_lowercase().contains(&needle))
}

fn main_view(
    snapshot: &Snapshot,
    pending: &BTreeMap<String, Staged>,
    filter: &str,
    selected: usize,
    cols: usize,
    theme: &Theme,
    mode: RenderMode,
) -> View {
    let counts = pending_counts(pending);
    let env_count = snapshot.list("env.").len();
    let svc_count = snapshot.services.entries.len();
    let net_state = if snapshot.net.exists { "可写" } else { "默认" };
    let net_desc = format!(
        "{} {} · 网关 {}",
        snapshot.net_value("mode").0,
        snapshot.net_value("address").0,
        snapshot.net_value("gateway").0
    );
    let labels = ["系统变量", "用户变量", "网络", "服务与功能", "文件系统", "检查与变化", "外部配置"];
    let descs = [
        "PATH、TERM、TERMINFO…".to_string(),
        snapshot.user_path.clone(),
        net_desc,
        format!("{svc_count} 项声明"),
        format!("大小写敏感: {}", snapshot.fs_value().0),
        "校验、未识别项、和默认值的差异".to_string(),
        "fpm / 账号 / 系统升级".to_string(),
    ];
    let files = [
        "environment.conf",
        "environment.conf",
        "network.conf",
        "service.conf",
        "filesystem.conf",
        "—",
        "—",
    ];
    let statuses = [
        format!("{env_count} 项"),
        "—".to_string(),
        net_state.to_string(),
        "可写".to_string(),
        "—".to_string(),
        "—".to_string(),
        "只读".to_string(),
    ];
    let mut table = Table::new(vec![
        Column::right("号", 2),
        Column::fixed("名称", 14),
        Column::flex("值", 1),
        Column::fixed("文件", 18),
        Column::right("状态", 12),
    ]);
    let mut keys = Vec::new();
    for index in 0..labels.len() {
        if !matches_filter(filter, &[labels[index], &descs[index], files[index]]) {
            continue;
        }
        let label = if counts.get(index).copied().unwrap_or(0) > 0 {
            format!("{} *", t(labels[index]))
        } else {
            t(labels[index])
        };
        let status = if counts.get(index).copied().unwrap_or(0) > 0 {
            format!("{} 项未保存", counts[index])
        } else {
            t(&statuses[index])
        };
        let row = Row::new(vec![
            (index + 1).to_string(),
            label,
            descs[index].clone(),
            files[index].to_string(),
            status,
        ]);
        table = table.row(if counts.get(index).copied().unwrap_or(0) > 0 {
            row.italic()
        } else {
            row
        });
        keys.push(Some(index.to_string()));
    }
    let render = table.render(cols, theme, mode.ascii);
    let tabs = Tabs::new(
        vec![
            Tab::new(t("系统")),
            Tab::new(t("用户")),
            Tab::new(t("网络")),
            Tab::new(t("服务")),
            Tab::new(t("文件系统")),
            Tab::new(t("检查")),
            Tab::new(t("外部")),
        ],
        selected.min(6),
    );
    make_view(
        t("FormaOS 配置   系统"),
        if unsafe { libc::geteuid() } == 0 { t("root") } else { t("只读") },
        Some(tabs),
        if filter.is_empty() { None } else { Some(format!("{}: {filter}", t("查找"))) },
        render.lines,
        render.selectable,
        render.italic,
        list_hints(),
        t("系统"),
        keys,
    )
}

fn env_view(
    snapshot: &Snapshot,
    scope: Scope,
    pending: &BTreeMap<String, Staged>,
    filter: &str,
    cols: usize,
    theme: &Theme,
    mode: RenderMode,
) -> View {
    let mut table = Table::new(vec![
        Column::fixed("名称", 24),
        Column::flex("值", 1),
        Column::fixed("来源", 18),
        Column::right("状态", 12),
    ]);
    let mut keys = Vec::new();
    for view in snapshot.list("env.") {
        if !matches_filter(filter, &[&view.key, &view.value, &view.source]) {
            continue;
        }
        let staged = pending.get(&view.key);
        let value = staged.map(|s| s.value.clone()).unwrap_or_else(|| view.value.clone());
        let label = if staged.is_some() {
            format!("{} *", view.key)
        } else {
            view.key.clone()
        };
        let status = if !view.wired {
            "只读"
        } else {
            match view.scope {
                Scope::User => "用户覆盖",
                Scope::System if view.source == "default" => "默认",
                Scope::System => "系统",
            }
        };
        let row = Row::new(vec![
            label,
            value,
            source_tag(&view.source).to_string(),
            t(status),
        ]);
        table = table.row(if staged.is_some() { row.italic() } else { row });
        keys.push(Some(view.key.clone()));
    }
    let title = match scope {
        Scope::System => "系统变量",
        Scope::User => "用户变量",
    };
    table_view(title, "可写", table, keys, "", cols, theme, mode)
}

fn network_view(
    snapshot: &Snapshot,
    pending: &BTreeMap<String, Staged>,
    filter: &str,
    cols: usize,
    theme: &Theme,
    mode: RenderMode,
) -> View {
    let mut table = Table::new(vec![
        Column::fixed("名称", 24),
        Column::flex("值", 1),
        Column::fixed("来源", 18),
        Column::right("状态", 12),
    ])
    .empty(t("（没有可展示的网络项）"));
    let mut keys = Vec::new();
    for view in snapshot.list("net.") {
        if !matches_filter(filter, &[&view.key, &view.value, &view.source]) {
            continue;
        }
        let staged = pending.get(&view.key);
        let value = staged.map(|s| s.value.clone()).unwrap_or_else(|| view.value.clone());
        let label = if staged.is_some() {
            format!("{} *", view.key)
        } else {
            view.key.clone()
        };
        let status = if !view.wired {
            "只读"
        } else if view.source == "default" {
            "默认"
        } else {
            "可写"
        };
        let row = Row::new(vec![
            label,
            value,
            source_tag(&view.source).to_string(),
            t(status),
        ]);
        table = table.row(if staged.is_some() { row.italic() } else { row });
        keys.push(Some(view.key.clone()));
    }
    table_view("网络", "可写", table, keys, "", cols, theme, mode)
}

fn services_view(
    snapshot: &Snapshot,
    pending: &BTreeMap<String, Staged>,
    filter: &str,
    cols: usize,
    theme: &Theme,
    mode: RenderMode,
) -> View {
    let mut table = Table::new(vec![
        Column::fixed("名称", 24),
        Column::flex("值", 1),
        Column::fixed("来源", 18),
        Column::right("状态", 12),
    ])
    .empty(t("（没有服务声明）"));
    let mut keys = Vec::new();
    for view in snapshot.list("feature.") {
        if !matches_filter(filter, &[&view.key, &view.value, &view.source]) {
            continue;
        }
        table = table.row(Row::new(vec![
            view.key.clone(),
            view.value.clone(),
            source_tag(&view.source).to_string(),
            t("派生"),
        ]));
        keys.push(Some(view.key.clone()));
    }
    for view in snapshot.list("svc.") {
        if !matches_filter(filter, &[&view.key, &view.value, &view.source]) {
            continue;
        }
        let staged = pending.get(&view.key);
        let value = staged.map(|s| s.value.clone()).unwrap_or_else(|| view.value.clone());
        let label = if staged.is_some() {
            format!("{} *", view.key)
        } else {
            view.key.clone()
        };
        let status = if !view.wired {
            "只读"
        } else if view.source == "default" {
            "默认"
        } else {
            "可写"
        };
        let row = Row::new(vec![
            label,
            value,
            source_tag(&view.source).to_string(),
            t(status),
        ]);
        table = table.row(if staged.is_some() { row.italic() } else { row });
        keys.push(Some(view.key.clone()));
    }
    table_view("服务与功能", "可写", table, keys, "", cols, theme, mode)
}

fn fs_view(
    snapshot: &Snapshot,
    pending: &BTreeMap<String, Staged>,
    filter: &str,
    cols: usize,
    theme: &Theme,
    mode: RenderMode,
) -> View {
    let mut table = Table::new(vec![
        Column::fixed("名称", 24),
        Column::flex("值", 1),
        Column::fixed("来源", 18),
        Column::right("状态", 12),
    ]);
    let mut keys = Vec::new();
    for view in snapshot.list("fs.") {
        if !matches_filter(filter, &[&view.key, &view.value, &view.source]) {
            continue;
        }
        let staged = pending.get(&view.key);
        let value = staged.map(|s| s.value.clone()).unwrap_or_else(|| view.value.clone());
        let label = if staged.is_some() {
            format!("{} *", view.key)
        } else {
            view.key.clone()
        };
        let row = Row::new(vec![
            label,
            value,
            source_tag(&view.source).to_string(),
            t("可写"),
        ]);
        table = table.row(if staged.is_some() { row.italic() } else { row });
        keys.push(Some(view.key.clone()));
    }
    table_view("文件系统", "可写", table, keys, "", cols, theme, mode)
}

fn check_view(snapshot: &Snapshot, cols: usize, theme: &Theme) -> View {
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
        let line = format!("   {} {}  {}", t(mark), location, issue.message);
        body.push(Line::styled(truncate(&line, cols), theme.text));
    }
    let errors = issues.iter().filter(|i| i.level == Level::Error).count();
    if body.is_empty() {
        body.push(Line::styled(format!("   {}", t("（没有发现问题）")), theme.muted));
    }
    body.push(Line::styled(
        format!("   {}：{errors}", t("结果")),
        theme.muted,
    ));
    make_view(
        t("检查与变化"),
        t("只读"),
        None,
        None,
        body,
        Vec::new(),
        Vec::new(),
        read_hints(),
        t("只读"),
        Vec::new(),
    )
}

fn external_view(_snapshot: &Snapshot, cols: usize, theme: &Theme) -> View {
    let view = libconfig::external_view();
    let mut body = Vec::new();
    let mut push = |label: &str, value: &str, file: &str, status: &str| {
        body.push(Line::styled(
            truncate(
                &format!(
                    "   {} {} {} {}",
                    pad(label, 22),
                    pad(value, 34),
                    pad(file, 18),
                    status
                ),
                cols,
            ),
            theme.text,
        ));
    };
    push("fpm 源", &format!("{} 个", view.sources.len()), "sources.conf", "只读");
    for source in &view.sources {
        let kind = if source.kind.is_empty() { "-" } else { source.kind.as_str() };
        let location = if source.location.is_empty() { "-" } else { source.location.as_str() };
        let priority = source
            .priority
            .map(|value| format!(" · p{value}"))
            .unwrap_or_default();
        push(
            &format!("  {}", source.name),
            &format!("{kind} {location}{priority}"),
            "sources.conf",
            if source.enabled { "启用" } else { "停用" },
        );
    }
    let slot = if view.pending_slot.is_empty() {
        format!("{}（active）", view.active_slot)
    } else {
        format!("{}（active）→ {}", view.active_slot, view.pending_slot)
    };
    push("系统槽位", &slot, "boot.state", "只读");
    push(
        "信任根",
        &format!(
            "{} 个 key · revocation {}",
            view.trust_keys,
            view.revocations
                .map(|value| value.to_string())
                .unwrap_or_else(|| "-".to_string())
        ),
        "trust.json",
        "只读",
    );
    let accounts = view
        .accounts
        .iter()
        .map(|(name, uid)| format!("{name}({uid})"))
        .collect::<Vec<_>>()
        .join(", ");
    push(
        "账号",
        &format!(
            "{} 个用户{}",
            view.accounts.len(),
            if accounts.is_empty() {
                String::new()
            } else {
                format!("：{accounts}")
            }
        ),
        "accounts/passwd",
        "只读",
    );
    let history = match view.history.last() {
        Some(last) => format!("{} 条 · {}", view.history.len(), preview(last)),
        None => "无".to_string(),
    };
    push("升级历史", &history, "history.log", "只读");
    if !view.files.is_empty() {
        push("未识别文件", &format!("{} 个", view.files.len()), "/Config/system", "只读");
        for file in &view.files {
            push(&file.path, &human_size(file.size), "", "只读");
        }
    }
    make_view(
        t("外部配置（只读）"),
        t("只读"),
        None,
        None,
        body,
        Vec::new(),
        Vec::new(),
        read_hints(),
        t("只读"),
        Vec::new(),
    )
}

fn detail_view(
    snapshot: &Snapshot,
    key: &str,
    scope: Scope,
    pending: &BTreeMap<String, Staged>,
    _cols: usize,
    theme: &Theme,
) -> View {
    let Some(view) = snapshot.lookup(key).ok() else {
        return make_view(
            t("详情"),
            t("只读"),
            None,
            None,
            vec![Line::styled(format!("   {}：{key}", t("未知配置项")), theme.error)],
            Vec::new(),
            Vec::new(),
            read_hints(),
            String::new(),
            Vec::new(),
        );
    };
    let session = scope == Scope::User && key.starts_with("env.");
    let plain_ui = Ui { color: false, ascii: true };
    let mut body: Vec<Line> = key_detail_lines(&plain_ui, &view, session)
        .into_iter()
        .map(Line::plain)
        .collect();
    if let Some(staged) = pending.get(key) {
        let line = format!("   {} *  {}", t("未保存"), preview(&staged.value));
        body.push(Line::styled(line, theme.warn).italic());
    }
    let writable = if view.wired && view.writable { "可写" } else { "只读" };
    let right = format!(
        "{}:{} · {}",
        source_file(&view.source),
        source_line(&view.source),
        t(writable)
    );
    let mark = if pending.contains_key(key) { " *" } else { "" };
    make_view(
        format!("{} · {key}{mark}", t("详情")),
        right,
        None,
        None,
        body,
        Vec::new(),
        Vec::new(),
        detail_hints(),
        if pending.is_empty() {
            t("详情")
        } else {
            format!("{} 项未保存", pending.len())
        },
        Vec::new(),
    )
}

fn scroll_page(page: &Page) -> bool {
    matches!(page, Page::Check | Page::External)
}

fn build(
    snapshot: &Snapshot,
    page: &Page,
    cols: usize,
    pending: &BTreeMap<String, Staged>,
    filter: &str,
    selected: usize,
    theme: &Theme,
    mode: RenderMode,
) -> View {
    match page {
        Page::Main => main_view(snapshot, pending, filter, selected, cols, theme, mode),
        Page::Env(scope) => env_view(snapshot, *scope, pending, filter, cols, theme, mode),
        Page::Network => network_view(snapshot, pending, filter, cols, theme, mode),
        Page::Services => services_view(snapshot, pending, filter, cols, theme, mode),
        Page::Fs => fs_view(snapshot, pending, filter, cols, theme, mode),
        Page::Check => check_view(snapshot, cols, theme),
        Page::External => external_view(snapshot, cols, theme),
        Page::Detail { key, scope } => detail_view(snapshot, key, *scope, pending, cols, theme),
    }
}

fn scope_for(page: &Page) -> Scope {
    match page {
        Page::Env(scope) => *scope,
        _ => Scope::System,
    }
}

fn edit_key(
    app: &mut App,
    snapshot: &Snapshot,
    key: &str,
    scope: Scope,
    pending: &mut BTreeMap<String, Staged>,
) {
    let initial = pending
        .get(key)
        .map(|staged| staged.value.clone())
        .or_else(|| snapshot.lookup(key).ok().map(|view| view.value))
        .unwrap_or_default();
    let Some(value) = app.prompt(&t(&format!("编辑 {key}")), &t("新值"), &initial) else {
        return;
    };
    if !app.confirm(
        &t("暂存修改"),
        &t(&format!("{key} = {value} ?")),
        false,
    ) {
        return;
    }
    let mut force = false;
    if key.ends_with(".enabled") && value == "false" {
        let name = key.trim_start_matches("svc.").trim_end_matches(".enabled");
        if libconfig::is_critical_service(name) {
            force = app.confirm(
                &t("关键服务"),
                &t(&format!("{name} 是关键服务，停用后可能无法登录。仍然停用？")),
                true,
            );
            if !force {
                return;
            }
        }
    }
    match check_edit(key, &value, scope, force) {
        Ok(()) => {
            pending.insert(key.to_string(), Staged { value, force, scope });
            app.notify(
                t(&format!("已暂存 {key}（Ctrl-S 保存，Ctrl-Z 撤销）")),
                Tone::Ok,
            );
        }
        Err(error) => app.notify(format!("{}: {error}", t("错误")), Tone::Error),
    }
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
            app.notify(t(&format!("已保存 {saved} 项")), Tone::Ok);
        }
    }
}

fn open_selected(
    view: &View,
    nav: &ViewState,
    stack: &mut Vec<Page>,
    app: &mut App,
    snapshot: &Snapshot,
) {
    let Some(page) = stack.last().cloned() else {
        return;
    };
    match &page {
        Page::Main => {
            if let Some(Some(index)) = view.keys.get(nav.selected) {
                if let Ok(index) = index.parse::<usize>() {
                    stack.push(page_from_index(index));
                }
            }
        }
        Page::Detail { .. } | Page::Check | Page::External => {}
        _ => {
            if let Some(Some(key)) = view.keys.get(nav.selected) {
                let scope = scope_for(&page);
                stack.push(Page::Detail { key: key.clone(), scope });
            }
        }
    }
    let _ = (app, snapshot);
}

fn edit_detail(
    app: &mut App,
    snapshot: &Snapshot,
    page: &Page,
    pending: &mut BTreeMap<String, Staged>,
) {
    if let Page::Detail { key, scope } = page {
        edit_key(app, snapshot, key, *scope, pending);
    }
}

fn help(app: &mut App) {
    app.help(
        &t("config 帮助"),
        &[
            (&t("↑/↓ j/k"), &t("移动")),
            (&t("PgUp/PgDn"), &t("翻页")),
            (&t("Home/End"), &t("首/尾")),
            (&t("Enter / →"), &t("进入详情；详情页编辑当前值")),
            (&t("← / Esc"), &t("返回上一层")),
            (&t("Tab / Shift-Tab"), &t("切换分类")),
            (&t("/"), &t("过滤")),
            (&t("?"), &t("本帮助")),
            (&t("Ctrl-S"), &t("保存暂存")),
            (&t("Ctrl-Z"), &t("撤销暂存")),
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
    let mut stack = vec![Page::Main];
    let mut nav = ViewState::default();
    let mut pending: BTreeMap<String, Staged> = BTreeMap::new();
    let mut filter = String::new();

    loop {
        let snapshot = Snapshot::load();
        let page = stack.last().cloned().unwrap_or(Page::Main);
        let theme = app.theme().clone();
        let mode = app.mode();
        let mut view = build(
            &snapshot,
            &page,
            app.cols(),
            &pending,
            &filter,
            nav.selected,
            &theme,
            mode,
        );
        if !pending.is_empty() {
            view.screen.status = format!(
                "{} {} · Ctrl-S {} · Ctrl-Z {}",
                pending.len(),
                t("项未保存"),
                t("保存"),
                t("撤销")
            );
        }
        app.draw(&view.screen, &mut nav);
        match app.event(&view.screen, &mut nav) {
            UiEvent::Key(Key::CtrlC) => {
                let quit = pending.is_empty()
                    || app.confirm(
                        &t("未保存的更改"),
                        &t(&format!("有 {} 项未保存，退出将丢失这些修改。", pending.len())),
                        true,
                    );
                if quit {
                    break;
                }
            }
            UiEvent::Key(Key::Ctrl(b's')) => save_all(&mut app, &mut pending),
            UiEvent::Key(Key::Ctrl(b'z')) => {
                if pending.is_empty() {
                    app.notify(t("没有未保存的修改"), Tone::Muted);
                } else {
                    let count = pending.len();
                    pending.clear();
                    app.notify(t(&format!("已撤销 {count} 项修改")), Tone::Ok);
                }
            }
            UiEvent::Key(Key::Up) | UiEvent::Key(Key::Char('k')) => {
                if scroll_page(&page) {
                    nav.offset = nav.offset.saturating_sub(1);
                } else {
                    nav.selected = nav.selected.saturating_sub(1);
                }
            }
            UiEvent::Key(Key::Down) | UiEvent::Key(Key::Char('j')) => {
                if scroll_page(&page) {
                    nav.offset = (nav.offset + 1)
                        .min(view.screen.body.len().saturating_sub(app.view_height()));
                } else {
                    nav.selected =
                        (nav.selected + 1).min(view.screen.selectable.len().saturating_sub(1));
                }
            }
            UiEvent::Key(Key::Home) => {
                if scroll_page(&page) {
                    nav.offset = 0;
                } else {
                    nav.selected = 0;
                }
            }
            UiEvent::Key(Key::End) => {
                if scroll_page(&page) {
                    nav.offset = view.screen.body.len().saturating_sub(app.view_height());
                } else {
                    nav.selected = view.screen.selectable.len().saturating_sub(1);
                }
            }
            UiEvent::Key(Key::PageUp) => {
                if scroll_page(&page) {
                    nav.offset = nav.offset.saturating_sub(app.view_height().max(3));
                } else {
                    nav.selected = nav.selected.saturating_sub(app.view_height().max(3));
                }
            }
            UiEvent::Key(Key::PageDown) => {
                if scroll_page(&page) {
                    nav.offset = (nav.offset + app.view_height().max(3))
                        .min(view.screen.body.len().saturating_sub(app.view_height()));
                } else {
                    nav.selected = (nav.selected + app.view_height().max(3))
                        .min(view.screen.selectable.len().saturating_sub(1));
                }
            }
            UiEvent::Key(Key::Esc) | UiEvent::Key(Key::Left) | UiEvent::Key(Key::Backspace) => {
                if stack.len() > 1 {
                    stack.pop();
                    nav.selected = 0;
                    nav.offset = 0;
                }
            }
            UiEvent::Key(Key::Enter) | UiEvent::Key(Key::Right) => {
                if matches!(page, Page::Detail { .. }) {
                    edit_detail(&mut app, &snapshot, &page, &mut pending);
                } else {
                    open_selected(&view, &nav, &mut stack, &mut app, &snapshot);
                    nav.selected = 0;
                    nav.offset = 0;
                }
            }
            UiEvent::Key(Key::Tab) => {
                if matches!(page, Page::Main) {
                    let len = view.screen.selectable.len().max(1) as isize;
                    nav.selected = (nav.selected as isize + 1).rem_euclid(len) as usize;
                } else if stack.len() > 1 && !matches!(page, Page::Detail { .. }) {
                    let next = (page_index(&page) as isize + 1).rem_euclid(7) as usize;
                    stack.pop();
                    stack.push(page_from_index(next));
                    nav.selected = 0;
                    nav.offset = 0;
                    filter.clear();
                }
            }
            UiEvent::Key(Key::BackTab) => {
                if matches!(page, Page::Main) {
                    let len = view.screen.selectable.len().max(1) as isize;
                    nav.selected = (nav.selected as isize - 1).rem_euclid(len) as usize;
                } else if stack.len() > 1 && !matches!(page, Page::Detail { .. }) {
                    let next = (page_index(&page) as isize - 1).rem_euclid(7) as usize;
                    stack.pop();
                    stack.push(page_from_index(next));
                    nav.selected = 0;
                    nav.offset = 0;
                    filter.clear();
                }
            }
            UiEvent::Key(Key::Char('/')) => {
                if let Some(text) = app.prompt(&t("查找"), &t("过滤"), &filter) {
                    filter = text;
                    nav.selected = 0;
                    nav.offset = 0;
                }
            }
            UiEvent::Key(Key::Char('?')) => help(&mut app),
            UiEvent::Key(Key::Char('0')) => {
                if stack.len() > 1 {
                    stack.pop();
                    nav.selected = 0;
                    nav.offset = 0;
                }
            }
            UiEvent::Key(Key::Char(ch)) => {
                if let Some(digit) = ch.to_digit(10) {
                    if digit > 0 {
                        if matches!(page, Page::Main) {
                            stack.push(page_from_index((digit - 1) as usize));
                            nav.selected = 0;
                            nav.offset = 0;
                        } else if digit as usize <= view.screen.selectable.len() {
                            nav.selected = digit as usize - 1;
                        }
                    }
                }
            }
            UiEvent::Row(index) | UiEvent::Open(index) => {
                nav.selected = index;
                if matches!(page, Page::Detail { .. }) {
                    edit_detail(&mut app, &snapshot, &page, &mut pending);
                } else {
                    open_selected(&view, &nav, &mut stack, &mut app, &snapshot);
                }
            }
            UiEvent::Key(_) | UiEvent::Scroll(_) | UiEvent::Resize | UiEvent::Tick | UiEvent::Ignored => {}
        }
    }
    0
}
