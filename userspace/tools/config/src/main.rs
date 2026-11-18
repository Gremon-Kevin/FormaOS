#![feature(restricted_std)]

// config(1) — 可选的系统配置助手。
//
// 设计见 docs/design-proposals/0006-system-config.md。
// 支持用户/系统变量、文件系统、网络与服务声明的查询与写入；
// 不依赖 init/sysmgr，不改变系统启动行为。

mod tui;

use libconfig::{
    Edit, KeyView, Level, Scope, Snapshot, FILESYSTEM_CONF, NETWORK_CONF, SERVICE_CONF,
    SYSTEM_ENV, user_env_path,
};
use std::io::{self, Write};
use tui::{Key, Tui};

const VERSION: &str = "0.1.0";
const SCHEMA: u32 = 1;

struct Ui {
    color: bool,
    ascii: bool,
}

impl Ui {
    fn new(no_color: bool, ascii: bool) -> Self {
        let tty = unsafe { libc::isatty(1) } != 0;
        let env_no_color = std::env::var_os("NO_COLOR").is_some();
        Ui { color: tty && !no_color && !env_no_color, ascii }
    }
    fn paint(&self, code: &str, text: &str) -> String {
        if self.color { format!("\x1b[{code}m{text}\x1b[0m") } else { text.to_string() }
    }
    fn bold(&self, text: &str) -> String { self.paint("1", text) }
    fn dim(&self, text: &str) -> String { self.paint("2", text) }
    fn cyan(&self, text: &str) -> String { self.paint("36", text) }
    fn green(&self, text: &str) -> String { self.paint("32", text) }
    fn yellow(&self, text: &str) -> String { self.paint("33", text) }
    fn red(&self, text: &str) -> String { self.paint("31", text) }
    fn on(&self) -> String { if self.ascii { "[on]".to_string() } else { "●".to_string() } }
    fn off(&self) -> String { if self.ascii { "[off]".to_string() } else { "○".to_string() } }
    fn warn(&self) -> String { if self.ascii { "!".to_string() } else { "!".to_string() } }
    fn unknown(&self) -> String { if self.ascii { "?".to_string() } else { "?".to_string() } }
}

fn main() {
    let code = run();
    std::process::exit(code);
}

fn run() -> i32 {
    let mut json = false;
    let mut session = false;
    let mut no_color = false;
    let mut ascii = false;
    let mut version = false;
    let mut system = false;
    let mut user = false;
    let mut force = false;
    let mut dry_run = false;
    let mut reset = false;
    let mut yes = false;
    let mut positional: Vec<String> = Vec::new();

    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "--json" => json = true,
            "--session" => session = true,
            "--no-color" => no_color = true,
            "--ascii" => ascii = true,
            "--version" | "-V" => version = true,
            "--system" => system = true,
            "--user" => user = true,
            "--force" => force = true,
            "--dry-run" | "--no-apply" => dry_run = true,
            "--reset" => reset = true,
            "-y" | "--yes" => yes = true,
            "-h" | "--help" => positional.push("help".to_string()),
            other if other.starts_with('-') => {
                eprintln!("config: 未知选项 '{}'", other);
                eprintln!("运行 config help 查看用法。");
                return 2;
            }
            other => positional.push(other.to_string()),
        }
    }

    let ui = Ui::new(no_color, ascii);
    if version {
        print_version();
        return 0;
    }

    if positional.is_empty() {
        if unsafe { libc::isatty(0) } == 0 {
            eprintln!("config: 未检测到交互终端，菜单需要 TTY。");
            eprintln!("改用批处理：config <键> [值]，或 config list / config check。");
            return 2;
        }
        return tui_main(&ui);
    }

    match positional[0].as_str() {
        "help" => {
            print_help();
            0
        }
        "list" | "ls" => cmd_list(&ui, positional.get(1).map(String::as_str).unwrap_or(""), json),
        "check" => cmd_check(&ui, json),
        "diff" => cmd_diff(&ui, json),
        "components" => cmd_components(&ui, json),
        "menu" => tui_main(&ui),
        "apply" => {
            println!("config 不维护待应用的变更；写入即落盘。");
            println!("用户/系统变量在下次登录生效，网络与服务声明在下次启动生效。");
            0
        }
        other => {
            let snapshot = Snapshot::load();
            let flags = WriteFlags { system, user, force, dry_run, reset, yes };
            cmd_key(&ui, &snapshot, other, positional.get(1).map(String::as_str), json, session, flags)
        }
    }
}

fn print_version() {
    println!("config {VERSION}（Phase 4：变量、文件系统、网络、服务声明可写）");
    println!("  schema   {SCHEMA}");
    println!("  bundle   com.forma.config（由 fpm 管理）");
    println!("  状态     配置助手；不参与启动、安装、升级门禁");
}

fn print_help() {
    println!(
        "用法\n\
         \x20 config                          进入菜单（需要 TTY）\n\
         \x20 config <键>                     查看；键前缀可查看一组\n\
         \x20 config <键> <值>                写入（用户变量默认当前用户）\n\
         \x20 config --reset <键>             删除覆盖/恢复默认\n\
         \x20 config env.PATH --session       查看当前进程环境（只读）\n\
         \x20 config list [前缀] [--json]     列出已知项、未识别项、外部文件\n\
         \x20 config check [--json]           校验已知键；未识别项只提示\n\
         \x20 config diff [--json]            与默认值比较\n\
         \x20 config components [--json]      按组件查看服务声明\n\
         \x20 config menu                     显式进入菜单\n\
         \x20 config --version                版本与 schema\n\
         \x20 config help                     本帮助\n\
         \n\
         常用键\n\
         \x20 env.PATH  env.TERM  env.EDITOR  env.PAGER\n\
         \x20 fs.case_sensitive\n\
         \x20 net.mode  net.address  net.gateway（下次启动生效）\n\
         \x20 net.dns（仅声明；当前构建没有 DNS 解析器）\n\
         \x20 svc.<名>.path  svc.<名>.restart  svc.<名>.args\n\
         \n\
         选项\n\
         \x20 --system     写系统变量/文件系统（需要 root）\n\
         \x20 --user       写当前身份的用户变量\n\
         \x20 --reset      删除目标键（用户变量回落到系统/默认）\n\
         \x20 --dry-run    只显示计划，不写文件\n\
         \x20 --force      覆盖读取后发生的外部修改\n\
         \x20 --json       机器可读输出\n\
         \x20 --session    只读查看当前进程环境\n\
         \x20 --no-color   关闭颜色（等价 NO_COLOR=1）\n\
         \x20 --ascii      使用 ASCII 符号\n\
         \n\
         退出码: 0 成功 1 通用错误 2 用法/未知键/未接线 3 校验或权限"
    );
}

#[derive(Clone, Copy)]
struct WriteFlags {
    system: bool,
    user: bool,
    force: bool,
    dry_run: bool,
    reset: bool,
    yes: bool,
}

fn cmd_key(
    ui: &Ui,
    snapshot: &Snapshot,
    key: &str,
    value: Option<&str>,
    json: bool,
    session: bool,
    flags: WriteFlags,
) -> i32 {
    if flags.reset {
        return write_key(ui, snapshot, key, None, json, flags);
    }
    if let Some(new_value) = value {
        return write_key(ui, snapshot, key, Some(new_value), json, flags);
    }
    match snapshot.lookup(key) {
        Ok(view) => {
            print_key(ui, &view, json, session);
            0
        }
        Err(error) => {
            let group = snapshot.list(key);
            if !group.is_empty() && !group.iter().any(|v| v.key == key) {
                print_list(ui, &group, json);
                return 0;
            }
            eprintln!("错误  未知配置项 '{key}'");
            eprintln!("原因  {error}");
            let suggestions = libconfig::suggest(key);
            if !suggestions.is_empty() {
                eprintln!("提示  最接近的项：{}", suggestions.join(", "));
            }
            eprintln!("处理  config list 查看全部配置项。");
            2
        }
    }
}

fn write_key(
    _ui: &Ui,
    snapshot: &Snapshot,
    key: &str,
    value: Option<&str>,
    json: bool,
    flags: WriteFlags,
) -> i32 {
    let _ = flags.yes;
    let is_root = unsafe { libc::geteuid() } == 0;
    if flags.system && flags.user {
        eprintln!("错误  --system 与 --user 不能同时使用。");
        return 2;
    }

    if let Some(name) = key.strip_prefix("env.") {
        if !valid_env_name(name) {
            eprintln!("错误  变量名 '{name}' 不合法。");
            eprintln!("原因  允许字母、数字、下划线，且不能以数字开头。");
            return 3;
        }
        if let Some(value) = value {
            if value.as_bytes().contains(&0) || value.contains('\n') {
                eprintln!("错误  值不能包含 NUL 或换行。");
                return 3;
            }
        }
        let system_target = flags.system || (is_root && !flags.user);
        if system_target && !is_root {
            eprintln!("错误  修改系统变量需要 root。");
            eprintln!("处理  sudo config --system env.{name} <值>");
            return 3;
        }
        let path = if system_target {
            SYSTEM_ENV.to_string()
        } else {
            user_env_path()
        };
        let edit = Edit {
            key: name.to_string(),
            value: value.map(|value| value.to_string()),
        };
        if flags.dry_run {
            if json {
                println!(
                    "{{\"key\":\"{}\",\"file\":\"{}\",\"action\":\"{}\",\"dry_run\":true}}",
                    escape(key),
                    escape(&path),
                    if value.is_some() { "set" } else { "reset" }
                );
            } else {
                println!("将写入 {path}:");
                println!("  {} = {}", key, value.unwrap_or("（删除，回落到默认/继承）"));
            }
            return 0;
        }
        match libconfig::write_env(&path, &[edit], if system_target { 0o644 } else { 0o600 }, flags.force) {
            Ok(()) => {
                if json {
                    println!(
                        "{{\"key\":\"{}\",\"file\":\"{}\",\"action\":\"{}\",\"ok\":true}}",
                        escape(key),
                        escape(&path),
                        if value.is_some() { "set" } else { "reset" }
                    );
                } else if let Some(value) = value {
                    println!("已写入 {path}: {key} = {value}");
                    if !system_target {
                        println!("提示：对新的登录会话生效；当前 shell 不受影响。");
                    }
                } else {
                    println!("已从 {path} 删除 {key}");
                }
                0
            }
            Err(error) => {
                eprintln!("错误  写入失败");
                eprintln!("原因  {error}");
                eprintln!("处理  未修改文件；重新执行或检查权限。");
                1
            }
        }
    } else if let Some(field) = key.strip_prefix("net.") {
        if !libconfig::net_keys().contains(&field) {
            eprintln!("错误  未知网络键 'net.{field}'。");
            eprintln!("可用键  net.mode  net.address  net.gateway  net.dns");
            return 2;
        }
        if field == "dns" {
            eprintln!("错误  net.dns 当前不可写。");
            eprintln!("原因  当前构建没有 DNS 解析器；该键只保留声明。");
            return 2;
        }
        if !is_root {
            eprintln!("错误  修改网络配置需要 root。");
            eprintln!("处理  sudo config net.{field} <值>");
            return 3;
        }
        if let Some(value) = value {
            if let Err(error) = libconfig::validate_net_value(field, value) {
                eprintln!("错误  {error}");
                return 3;
            }
            let address = if field == "address" {
                value.to_string()
            } else {
                snapshot.net_value("address").0
            };
            let gateway = if field == "gateway" {
                value.to_string()
            } else {
                snapshot.net_value("gateway").0
            };
            if !libconfig::gateway_matches(&address, &gateway) {
                eprintln!("错误  网关 {gateway} 不在 {address} 的子网内。");
                return 3;
            }
        }
        let edit = Edit {
            key: field.to_string(),
            value: value.map(|value| value.to_string()),
        };
        if flags.dry_run {
            println!(
                "将写入 {NETWORK_CONF}: net.{field} = {}",
                value.unwrap_or("（删除，回落到默认值）")
            );
            return 0;
        }
        match libconfig::write_fs(NETWORK_CONF, &[edit], 0o644, flags.force) {
            Ok(()) => {
                if json {
                    println!(
                        "{{\"key\":\"{}\",\"file\":\"{}\",\"ok\":true}}",
                        escape(key),
                        escape(NETWORK_CONF)
                    );
                } else {
                    println!(
                        "已写入 {NETWORK_CONF}: net.{field} = {}",
                        value.unwrap_or("（默认值）")
                    );
                    println!("提示：netstack 下次启动时读取。");
                }
                0
            }
            Err(error) => {
                eprintln!("错误  写入失败");
                eprintln!("原因  {error}");
                1
            }
        }
    } else if let Some(rest) = key.strip_prefix("svc.") {
        let Some((name, field)) = rest.split_once('.') else {
            eprintln!("错误  服务键格式应为 svc.<name>.<field>。");
            return 2;
        };
        if snapshot.service(name).is_none() {
            eprintln!("错误  服务 '{name}' 不存在。");
            eprintln!("处理  config list svc. 查看服务声明。");
            return 2;
        }
        if !matches!(
            field,
            "path" | "restart" | "pipefrom" | "bindclass" | "args" | "uid" | "gid"
                | "after" | "enabled" | "order"
        ) {
            eprintln!("错误  服务 '{name}' 没有可写字段 '{field}'。");
            return 2;
        }
        if !is_root {
            eprintln!("错误  修改服务声明需要 root。");
            eprintln!("处理  sudo config svc.{name}.{field} <值>");
            return 3;
        }
        if let Some(value) = value {
            if let Err(error) = libconfig::validate_service_value(field, value) {
                eprintln!("错误  {error}");
                return 3;
            }
            if field == "enabled" && value == "false" {
                if libconfig::is_critical_service(name) && !flags.force {
                    eprintln!("错误  {name} 是关键服务，停用后可能无法登录或管理设备。");
                    eprintln!("处理  确认影响后加 --force。");
                    return 3;
                }
                if !flags.force
                    && snapshot.services.entries.iter().any(|s| s.pipefrom == name)
                {
                    eprintln!("错误  仍有服务把 {name} 当作 stdin 生产者。");
                    eprintln!("处理  先调整 pipefrom，或加 --force。");
                    return 3;
                }
            }
        } else if field == "path" {
            eprintln!("错误  path 不能删除。");
            return 3;
        }
        if flags.dry_run {
            println!(
                "将写入 {SERVICE_CONF}: svc.{name}.{field} = {}",
                value.unwrap_or("（删除声明，回落默认）")
            );
            return 0;
        }
        match libconfig::write_service(SERVICE_CONF, name, field, value, flags.force) {
            Ok(()) => {
                if json {
                    println!(
                        "{{\"key\":\"{}\",\"file\":\"{}\",\"ok\":true}}",
                        escape(key),
                        escape(SERVICE_CONF)
                    );
                } else {
                    println!(
                        "已写入 {SERVICE_CONF}: svc.{name}.{field} = {}",
                        value.unwrap_or("（默认）")
                    );
                    println!("提示：sysmgr 下次启动时读取。");
                }
                0
            }
            Err(error) => {
                eprintln!("错误  写入失败");
                eprintln!("原因  {error}");
                1
            }
        }
    } else if key == "fs.case_sensitive" {
        if !is_root {
            eprintln!("错误  修改文件系统配置需要 root。");
            eprintln!("处理  sudo config fs.case_sensitive <true|false>");
            return 3;
        }
        if let Some(value) = value {
            if !matches!(value, "true" | "false") {
                eprintln!("错误  fs.case_sensitive 只能是 true 或 false。");
                return 3;
            }
        }
        let edit = Edit {
            key: "case_sensitive".to_string(),
            value: value.map(|value| value.to_string()),
        };
        if flags.dry_run {
            println!("将写入 {FILESYSTEM_CONF}: case_sensitive = {}", value.unwrap_or("（删除，回落 false）"));
            return 0;
        }
        match libconfig::write_fs(FILESYSTEM_CONF, &[edit], 0o644, flags.force) {
            Ok(()) => {
                println!(
                    "已写入 {FILESYSTEM_CONF}: fs.case_sensitive = {}",
                    value.unwrap_or("false（默认）")
                );
                0
            }
            Err(error) => {
                eprintln!("错误  写入失败");
                eprintln!("原因  {error}");
                1
            }
        }
    } else {
        match snapshot.lookup(key) {
            Ok(view) if !view.wired => {
                eprintln!("错误  {key} 当前不可写。");
                eprintln!("原因  当前构建的消费者尚未读取该键。");
                if let Some(note) = &view.note {
                    eprintln!("说明  {note}");
                }
                2
            }
            Ok(_) => {
                eprintln!("错误  {key} 当前不可写。");
                eprintln!("原因  该键尚未接入写入路径。");
                2
            }
            Err(_) => {
                eprintln!("错误  未知配置项 '{key}'。");
                let suggestions = libconfig::suggest(key);
                if !suggestions.is_empty() {
                    eprintln!("最接近的项：{}", suggestions.join(", "));
                }
                2
            }
        }
    }
}

fn valid_env_name(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn print_key(ui: &Ui, view: &KeyView, json: bool, session: bool) {
    if json {
        println!("{}", key_json(view));
        return;
    }
    for line in key_detail_lines(ui, view, session) {
        println!("{line}");
    }
}

fn key_detail_lines(ui: &Ui, view: &KeyView, session: bool) -> Vec<String> {
    let mut lines = Vec::new();
    let (value, source, scope, default, note) = (
        preview(&view.value),
        view.source.clone(),
        match view.scope { Scope::System => "系统", Scope::User => "用户" },
        view.default.clone().unwrap_or_else(|| "（无）".to_string()),
        view.note.clone(),
    );
    lines.push(ui.bold(&view.key));
    if view.key.starts_with("env.") {
        let name = &view.key[4..];
        lines.push(format!("  作用域   {scope}"));
        lines.push(format!(
            "  用户值   {}",
            view.user_value.as_ref().map(|v| preview(v)).unwrap_or_else(|| ui.dim("（未设置）"))
        ));
        lines.push(format!(
            "  系统值   {}",
            view.system_value.as_ref().map(|v| preview(v)).unwrap_or_else(|| ui.dim("（未设置）"))
        ));
        lines.push(format!("  生效值   {}", preview(&view.value)));
        lines.push(format!("  默认值   {}", ui.dim(&default)));
        if session {
            let session_value = std::env::var(name).unwrap_or_else(|_| "（未设置）".to_string());
            lines.push(format!("  会话值   {}", preview(&session_value)));
            lines.push("  说明     当前进程环境；只读，不持久化".to_string());
        }
    } else {
        lines.push(format!("  = {}", preview(&value)));
        lines.push(format!("  默认值   {}", ui.dim(&default)));
        lines.push(format!("  来源     {source}"));
        if view.wired {
            lines.push(format!(
                "  状态     {}",
                if view.writable { ui.green("可写") } else { "只读".to_string() }
            ));
        } else {
            lines.push(format!("  状态     {}（当前构建未接线）", ui.yellow(&ui.warn())));
        }
    }
    if let Some(note) = note {
        lines.push(format!("  说明     {note}"));
    }
    lines
}

fn cmd_list(ui: &Ui, prefix: &str, json: bool) -> i32 {
    let snapshot = Snapshot::load();
    let views = snapshot.list(prefix);
    if json {
        println!("[{}]", views.iter().map(key_json).collect::<Vec<_>>().join(","));
        return 0;
    }
    if views.is_empty() {
        println!("没有匹配 '{}' 的配置项。", prefix);
    } else {
        print_list(ui, &views, false);
    }
    if !snapshot.external.is_empty() {
        println!();
        println!("{}", ui.dim("外部配置（只读，不由 config 管理）"));
        for file in &snapshot.external {
            println!("  {:<40} {}", file.path, human_size(file.size));
        }
    }
    0
}

fn print_list(ui: &Ui, views: &[KeyView], json: bool) {
    if json {
        println!("[{}]", views.iter().map(key_json).collect::<Vec<_>>().join(","));
        return;
    }
    let mut last_scope = None;
    for view in views {
        if last_scope != Some(view.scope) {
            if last_scope.is_some() {
                println!();
            }
            println!(
                "{}",
                ui.dim(match view.scope { Scope::System => "系统", Scope::User => "用户" })
            );
            last_scope = Some(view.scope);
        }
        let status = if !view.known {
            ui.dim(&ui.unknown())
        } else if !view.wired {
            ui.yellow("只读")
        } else {
            String::new()
        };
        println!(
            "  {} {} {}",
            pad(&view.key, 26),
            pad(&preview(&view.value), 36),
            status
        );
    }
}

fn cmd_check(ui: &Ui, json: bool) -> i32 {
    let snapshot = Snapshot::load();
    let issues = snapshot.check();
    let errors: Vec<_> = issues.iter().filter(|i| i.level == Level::Error).collect();
    let warnings: Vec<_> = issues.iter().filter(|i| i.level == Level::Warn).collect();
    let infos: Vec<_> = issues.iter().filter(|i| i.level == Level::Info).collect();

    if json {
        println!(
            "{{\"errors\":{},\"warnings\":{},\"infos\":{}}}",
            issues_json(&errors),
            issues_json(&warnings),
            issues_json(&infos)
        );
        return if errors.is_empty() { 0 } else { 3 };
    }

    println!("检查 4 个已知文件...");
    let state = |exists: bool| if exists { "OK" } else { "不存在" };
    println!("  {:<22} {}", snapshot.system_env.path, state(snapshot.system_env.exists));
    println!("  {:<22} {}", snapshot.services.path, state(snapshot.services.exists));
    println!("  {:<22} {}", snapshot.net.path, state(snapshot.net.exists));
    println!("  {:<22} {}", snapshot.fs.path, state(snapshot.fs.exists));
    if !snapshot.user_env.path.is_empty() {
        println!("  {:<22} {}", snapshot.user_env.path, if snapshot.user_env.exists { "OK" } else { "未设置（继承系统）" });
    }
    if !snapshot.external.is_empty() {
        println!("外部文件（未校验，不影响）");
        for file in &snapshot.external {
            println!("  {:<40} {}", file.path, human_size(file.size));
        }
    }
    print_issues(ui, "错误", &errors, Level::Error);
    print_issues(ui, "警告", &warnings, Level::Warn);
    print_issues(ui, "提示", &infos, Level::Info);
    println!();
    println!(
        "结果：{} 错误，{} 警告，{} 提示。",
        errors.len(), warnings.len(), infos.len()
    );
    if errors.is_empty() { 0 } else { 3 }
}

fn print_issues(ui: &Ui, label: &str, issues: &[&libconfig::Issue], _level: Level) {
    if issues.is_empty() {
        return;
    }
    println!();
    println!("{}", ui.bold(label));
    for issue in issues {
        let location = match issue.line {
            Some(line) => format!("{}:{}", issue.file, line),
            None => issue.file.clone(),
        };
        println!("  {}  {}", location, issue.message);
        if let Some(key) = &issue.key {
            println!("      {}", ui.dim(key));
        }
    }
}

fn cmd_diff(ui: &Ui, json: bool) -> i32 {
    let snapshot = Snapshot::load();
    let diff = snapshot.diff_defaults();
    if json {
        println!("[{}]", diff.iter().map(key_json).collect::<Vec<_>>().join(","));
        return 0;
    }
    if diff.is_empty() {
        println!("没有与默认值不同的已知键。");
        return 0;
    }
    println!("{}", ui.bold("与默认值不同"));
    for view in &diff {
        println!(
            "  {} {} {}",
            pad(&view.key, 26),
            pad(&preview(&view.value), 30),
            ui.dim(&format!("默认：{}", view.default.clone().unwrap_or_default()))
        );
    }
    println!();
    println!("{}", ui.dim("只比较默认值；不判断“是否已应用”。"));
    0
}

fn cmd_components(ui: &Ui, json: bool) -> i32 {
    let snapshot = Snapshot::load();
    if json {
        let services: Vec<String> = snapshot
            .services
            .entries
            .iter()
            .map(|s| {
                format!(
                    "{{\"name\":\"{}\",\"path\":\"{}\",\"enabled\":{},\"line\":{}}}",
                    escape(&s.name),
                    escape(&s.path),
                    s.enabled,
                    s.line
                )
            })
            .collect();
        println!("{{\"services\":[{}],\"external\":{}}}", services.join(","), snapshot.external.len());
        return 0;
    }
    println!("{}", ui.bold("组件 / 服务声明（只读）"));
    println!("  {:<16} {:<40} {}", "服务", "路径", "开机启用");
    for service in &snapshot.services.entries {
        println!(
            "  {:<16} {:<40} {}",
            service.name,
            preview_path(&service.path),
            if service.enabled { ui.on() } else { ui.off() }
        );
    }
    if !snapshot.external.is_empty() {
        println!();
        println!("外部文件：{} 个（未校验，原样保留）", snapshot.external.len());
    }
    0
}

struct Item {
    text: String,
    detail: Option<Vec<String>>,
}

struct Screen {
    lines: Vec<String>,
    selectable: Vec<usize>,
    details: Vec<Option<Vec<String>>>,
    menu: String,
    status: String,
}

enum Page {
    Main,
    Env(Scope),
    Network,
    Services,
    Fs,
    Check,
    External,
    Detail(Vec<String>),
}

fn tui_main(ui: &Ui) -> i32 {
    let Some(mut tui) = Tui::enter() else {
        eprintln!("config: 无法进入全屏 TUI（需要终端）。");
        eprintln!("改用批处理：config <键> [值]，或 config list / config check。");
        return 2;
    };
    let mut stack = vec![Page::Main];
    let mut selected = 0usize;
    let mut message: Option<String> = None;
    loop {
        let snapshot = Snapshot::load();
        let mut screen = {
            let page = stack.last().unwrap();
            build_screen(ui, &snapshot, page, tui.cols())
        };
        if let Some(text) = message.take() {
            screen.status = text;
        }
        if selected >= screen.selectable.len() {
            selected = screen.selectable.len().saturating_sub(1);
        }
        let highlight = screen.selectable.get(selected).copied();
        tui.frame(&screen.lines, highlight, &screen.menu, &screen.status);
        let kind_is_main = matches!(stack.last(), Some(Page::Main));
        let kind_is_detail = matches!(stack.last(), Some(Page::Detail(_)));
        match tui.read_key() {
            Key::CtrlC | Key::Char('q') => break,
            Key::Up | Key::Char('k') => {
                if selected > 0 {
                    selected -= 1;
                }
            }
            Key::Down | Key::Char('j') => {
                if selected + 1 < screen.selectable.len() {
                    selected += 1;
                }
            }
            Key::Esc | Key::Backspace => {
                if stack.len() > 1 {
                    stack.pop();
                    selected = 0;
                } else {
                    break;
                }
            }
            Key::Left => {
                // 主菜单上 ← 不退出程序；子页面上 ← 返回上一级。
                if stack.len() > 1 {
                    stack.pop();
                    selected = 0;
                }
            }
            Key::Enter | Key::Right => {
                if kind_is_detail {
                    if stack.len() > 1 {
                        stack.pop();
                        selected = 0;
                    }
                } else if kind_is_main {
                    if selected == 7 {
                        break;
                    }
                    stack.push(match selected {
                        0 => Page::Env(Scope::System),
                        1 => Page::Env(Scope::User),
                        2 => Page::Network,
                        3 => Page::Services,
                        4 => Page::Fs,
                        5 => Page::Check,
                        6 => Page::External,
                        _ => Page::Main,
                    });
                    selected = 0;
                } else if let Some(detail) = screen.details.get(selected).and_then(|d| d.clone()) {
                    stack.push(Page::Detail(detail));
                }
            }
            Key::Char('e') if !kind_is_main && !kind_is_detail => {
                let Some(key) = selected_key(&screen, selected) else { continue; };
                let scope = match stack.last() {
                    Some(Page::Env(scope)) => *scope,
                    _ => Scope::System,
                };
                let initial = snapshot.lookup(&key).map(|view| view.value).unwrap_or_default();
                if let Some(value) = tui.prompt(&key, &initial) {
                    if !tui.confirm(&format!("写入 {} = {} ?", key, value)) {
                        continue;
                    }
                    let mut force = false;
                    if key.ends_with(".enabled") && value == "false" {
                        let name = key.trim_start_matches("svc.").trim_end_matches(".enabled");
                        if libconfig::is_critical_service(name) {
                            force = tui.confirm(&format!(
                                "{} 是关键服务，停用后可能无法登录。仍然停用？",
                                name
                            ));
                            if !force {
                                continue;
                            }
                        }
                    }
                    match tui_apply(&key, &value, scope, force) {
                        Ok(text) => message = Some(text),
                        Err(error) => message = Some(format!("错误: {error}")),
                    }
                }
            }
            Key::Char(ch) => {
                if let Some(digit) = ch.to_digit(10) {
                    if !kind_is_main && digit == 0 {
                        if stack.len() > 1 {
                            stack.pop();
                            selected = 0;
                        }
                    } else if kind_is_main {
                        if digit == 0 {
                            break;
                        }
                        stack.push(match digit {
                            1 => Page::Env(Scope::System),
                            2 => Page::Env(Scope::User),
                            3 => Page::Network,
                            4 => Page::Services,
                            5 => Page::Fs,
                            6 => Page::Check,
                            7 => Page::External,
                            _ => Page::Main,
                        });
                        selected = 0;
                    } else if !kind_is_detail {
                        let index = digit as usize;
                        if index > 0 && index <= screen.selectable.len() {
                            selected = index - 1;
                        }
                    }
                }
            }
            Key::Other => {}
        }
    }
    tui.leave();
    0
}

fn selected_key(screen: &Screen, selected: usize) -> Option<String> {
    let line = screen.lines.get(*screen.selectable.get(selected)?)?;
    let text = line.strip_prefix('>').unwrap_or(line).trim();
    let key = text.split_whitespace().next()?;
    if key.starts_with("env.")
        || key.starts_with("net.")
        || key.starts_with("svc.")
        || key == "fs.case_sensitive"
    {
        Some(key.to_string())
    } else {
        None
    }
}

fn tui_apply(key: &str, value: &str, scope: Scope, force: bool) -> Result<String, String> {
    if let Some(name) = key.strip_prefix("env.") {
        if !valid_env_name(name) {
            return Err("变量名不合法".to_string());
        }
        if value.as_bytes().contains(&0) || value.contains('\n') {
            return Err("值不能包含 NUL 或换行".to_string());
        }
        let system = scope == Scope::System;
        if system && unsafe { libc::geteuid() } != 0 {
            return Err("修改系统变量需要 root".to_string());
        }
        let path = if system { SYSTEM_ENV.to_string() } else { user_env_path() };
        libconfig::write_env(
            &path,
            &[Edit { key: name.to_string(), value: Some(value.to_string()) }],
            if system { 0o644 } else { 0o600 },
            false,
        )?;
        Ok(format!("已写入 {key} = {value}"))
    } else if key == "fs.case_sensitive" {
        if unsafe { libc::geteuid() } != 0 {
            return Err("修改文件系统配置需要 root".to_string());
        }
        if !matches!(value, "true" | "false") {
            return Err("只允许 true 或 false".to_string());
        }
        libconfig::write_fs(
            FILESYSTEM_CONF,
            &[Edit { key: "case_sensitive".to_string(), value: Some(value.to_string()) }],
            0o644,
            false,
        )?;
        Ok(format!("已写入 fs.case_sensitive = {value}"))
    } else if let Some(name) = key.strip_prefix("net.") {
        if unsafe { libc::geteuid() } != 0 {
            return Err("修改网络配置需要 root".to_string());
        }
        if name == "dns" {
            return Err("当前构建没有 DNS 解析器；net.dns 只读".to_string());
        }
        libconfig::validate_net_value(name, value)?;
        let snapshot = Snapshot::load();
        let address = if name == "address" { value.to_string() } else { snapshot.net_value("address").0 };
        let gateway = if name == "gateway" { value.to_string() } else { snapshot.net_value("gateway").0 };
        if !libconfig::gateway_matches(&address, &gateway) {
            return Err(format!("网关 {gateway} 不在 {address} 的子网内"));
        }
        libconfig::write_fs(
            NETWORK_CONF,
            &[Edit { key: name.to_string(), value: Some(value.to_string()) }],
            0o644,
            false,
        )?;
        Ok(format!("已写入 {key} = {value}（下次启动生效）"))
    } else if let Some(rest) = key.strip_prefix("svc.") {
        let Some((name, field)) = rest.split_once('.') else {
            return Err("服务键格式应为 svc.<name>.<field>".to_string());
        };
        if unsafe { libc::geteuid() } != 0 {
            return Err("修改服务声明需要 root".to_string());
        }
        let snapshot = Snapshot::load();
        if snapshot.service(name).is_none() {
            return Err(format!("服务 '{name}' 不存在"));
        }
        libconfig::validate_service_value(field, value)?;
        if field == "enabled" && value == "false" {
            if libconfig::is_critical_service(name)
                || snapshot.services.entries.iter().any(|s| s.pipefrom == name)
            {
                if !force {
                    return Err(format!("{name} 被登录或其它服务依赖；不能在此停用"));
                }
            }
        }
        libconfig::write_service(SERVICE_CONF, name, field, Some(value), false)?;
        Ok(format!("已写入 {key} = {value}（下次启动生效）"))
    } else {
        Err("该键当前不可编辑".to_string())
    }
}

fn build_screen(ui: &Ui, snapshot: &Snapshot, page: &Page, cols: usize) -> Screen {
    match page {
        Page::Main => main_screen(ui, snapshot, cols),
        Page::Env(scope) => env_screen(ui, snapshot, *scope, cols),
        Page::Network => network_screen(ui, snapshot, cols),
        Page::Services => services_screen(ui, snapshot, cols),
        Page::Fs => fs_screen(ui, snapshot, cols),
        Page::Check => check_screen(ui, snapshot, cols),
        Page::External => external_screen(ui, snapshot, cols),
        Page::Detail(lines) => detail_screen(ui, lines, cols),
    }
}

fn top_line(left: &str, right: &str, cols: usize) -> String {
    let used = width(left) + width(right);
    let pad = cols.saturating_sub(used + 2).max(1);
    format!("  {}{}{}", left, " ".repeat(pad), right)
}

fn main_screen(ui: &Ui, snapshot: &Snapshot, cols: usize) -> Screen {
    let env_count = snapshot.list("env.").len();
    let svc_count = snapshot.services.entries.len();
    let net_state = if snapshot.net.exists { "可写" } else { "默认" };
    let net_desc = format!(
        "{} {} · 网关 {}",
        snapshot.net_value("mode").0,
        snapshot.net_value("address").0,
        snapshot.net_value("gateway").0
    );
    let items = vec![
        Item { text: row(ui, "1", "系统变量", "PATH、TERM、TERMINFO…", &format!("{env_count} 项"), cols), detail: None },
        Item { text: row(ui, "2", "用户变量", &snapshot.user_path, "—", cols), detail: None },
        Item { text: row(ui, "3", "网络", &net_desc, net_state, cols), detail: None },
        Item { text: row(ui, "4", "服务与功能", &format!("{svc_count} 项声明"), "可写", cols), detail: None },
        Item { text: row(ui, "5", "文件系统", &format!("大小写敏感: {}", snapshot.fs_value().0), "—", cols), detail: None },
        Item { text: row(ui, "6", "检查与变化", "校验、未识别项、和默认值的差异", "—", cols), detail: None },
        Item { text: row(ui, "7", "外部配置", "fpm / 账号 / 系统升级", "只读", cols), detail: None },
        Item { text: row(ui, "0", "退出", "", "", cols), detail: None },
    ];
    list_screen(
        ui,
        "FormaOS 配置   系统",
        "系统",
        items,
        "↑/↓ 移动   Enter 进入   数字直选   q/^C 退出",
        cols,
    )
}

fn row(_ui: &Ui, number: &str, label: &str, value: &str, status: &str, cols: usize) -> String {
    const LABEL_W: usize = 14;
    const STATUS_W: usize = 12;
    let value_w = cols
        .saturating_sub(2 + 2 + 1 + LABEL_W + 1 + 1 + STATUS_W)
        .max(6);
    format!(
        "  {} {} {} {}",
        pad_left(number, 2),
        pad(label, LABEL_W),
        pad(&truncate(value, value_w), value_w),
        pad_left(&truncate(status, STATUS_W), STATUS_W)
    )
}

fn row3(_ui: &Ui, label: &str, value: &str, status: &str, cols: usize) -> String {
    const LABEL_W: usize = 24;
    const STATUS_W: usize = 12;
    let value_w = cols
        .saturating_sub(2 + LABEL_W + 1 + STATUS_W + 1)
        .max(6);
    format!(
        "  {} {} {}",
        pad(label, LABEL_W),
        pad(&truncate(value, value_w), value_w),
        pad_left(&truncate(status, STATUS_W), STATUS_W)
    )
}

fn pad_left(text: &str, target: usize) -> String {
    let used = width(text);
    if used >= target {
        text.to_string()
    } else {
        format!("{}{}", " ".repeat(target - used), text)
    }
}

fn env_screen(ui: &Ui, snapshot: &Snapshot, scope: Scope, cols: usize) -> Screen {
    let mut items = Vec::new();
    for view in snapshot.list("env.") {
        let status = if !view.wired {
            "只读"
        } else {
            match view.scope {
                Scope::User => "用户覆盖",
                Scope::System if view.source == "default" => "默认",
                Scope::System => "系统",
            }
        };
        items.push(Item {
            text: row3(ui, &view.key, &view.value, status, cols),
            detail: Some(key_detail_lines(ui, &view, false)),
        });
    }
    let title = match scope { Scope::System => "系统变量", Scope::User => "用户变量" };
    list_screen(
        ui,
        title,
        title,
        items,
        "↑/↓ 移动   Enter 详情   e 编辑   Esc/←/0 返回   q/^C 退出",
        cols,
    )
}

fn network_screen(ui: &Ui, snapshot: &Snapshot, cols: usize) -> Screen {
    let mut items = Vec::new();
    for view in snapshot.list("net.") {
        let status = if !view.wired {
            "只读"
        } else if view.source == "default" {
            "默认"
        } else {
            "可写"
        };
        items.push(Item {
            text: row3(ui, &view.key, &view.value, status, cols),
            detail: Some(key_detail_lines(ui, &view, false)),
        });
    }
    if items.is_empty() {
        items.push(Item { text: ui.dim("   （没有可展示的网络项）").to_string(), detail: None });
    }
    list_screen(ui, "网络", "网络", items, "↑/↓ 移动   Enter 详情   e 编辑   Esc/←/0 返回   q/^C 退出", cols)
}

fn services_screen(ui: &Ui, snapshot: &Snapshot, cols: usize) -> Screen {
    let mut items = Vec::new();
    for view in snapshot.list("svc.") {
        let status = if !view.wired {
            "只读"
        } else if view.source == "default" {
            "默认"
        } else {
            "可写"
        };
        items.push(Item {
            text: row3(ui, &view.key, &view.value, status, cols),
            detail: Some(key_detail_lines(ui, &view, false)),
        });
    }
    if items.is_empty() {
        items.push(Item { text: ui.dim("   （没有服务声明）").to_string(), detail: None });
    }
    list_screen(ui, "服务与功能", "服务与功能", items, "↑/↓ 移动   Enter 详情   e 编辑   Esc/←/0 返回   q/^C 退出", cols)
}

fn fs_screen(ui: &Ui, snapshot: &Snapshot, cols: usize) -> Screen {
    let mut items = Vec::new();
    for view in snapshot.list("fs.") {
        items.push(Item {
            text: row3(ui, &view.key, &view.value, "", cols),
            detail: Some(key_detail_lines(ui, &view, false)),
        });
    }
    list_screen(ui, "文件系统", "文件系统", items, "↑/↓ 移动   Enter 详情   e 编辑   Esc/←/0 返回   q/^C 退出", cols)
}

fn check_screen(ui: &Ui, snapshot: &Snapshot, cols: usize) -> Screen {
    let issues = snapshot.check();
    let mut items = Vec::new();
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
        items.push(Item {
            text: truncate(&format!("   {mark} {location}  {}", issue.message), cols),
            detail: None,
        });
    }
    let errors = issues.iter().filter(|i| i.level == Level::Error).count();
    if items.is_empty() {
        items.push(Item { text: ui.dim("   （没有发现问题）").to_string(), detail: None });
    }
    items.push(Item { text: format!("   结果：{errors} 错误"), detail: None });
    list_screen(ui, "检查与变化", "检查与变化", items, "↑/↓ 滚动   Esc/←/0 返回   q/^C 退出", cols)
}

fn external_screen(ui: &Ui, snapshot: &Snapshot, cols: usize) -> Screen {
    let mut items = Vec::new();
    for file in &snapshot.external {
        items.push(Item {
            text: row3(ui, &file.path, &human_size(file.size), "", cols),
            detail: None,
        });
    }
    if items.is_empty() {
        items.push(Item { text: ui.dim("   （没有外部文件）").to_string(), detail: None });
    }
    list_screen(ui, "外部配置（只读）", "外部配置", items, "↑/↓ 滚动   Esc/←/0 返回   q/^C 退出", cols)
}

fn detail_screen(ui: &Ui, lines: &[String], cols: usize) -> Screen {
    let mut out = vec![
        top_line("详情", "只读", cols),
        format!("  {}", ui.dim(&"─".repeat(cols.saturating_sub(4)))),
    ];
    out.extend(lines.iter().cloned());
    Screen {
        lines: out,
        selectable: Vec::new(),
        details: Vec::new(),
        menu: "  Esc/←/0 返回   q/^C 退出".to_string(),
        status: "详情".to_string(),
    }
}

fn list_screen(
    ui: &Ui,
    title: &str,
    context: &str,
    items: Vec<Item>,
    menu: &str,
    cols: usize,
) -> Screen {
    let mut lines = vec![
        top_line(title, "只读", cols),
        format!("  {}", ui.dim(&"─".repeat(cols.saturating_sub(4)))),
    ];
    let mut selectable = Vec::new();
    let mut details = Vec::new();
    for item in items {
        selectable.push(lines.len());
        lines.push(item.text);
        details.push(item.detail);
    }
    Screen {
        lines,
        selectable,
        details,
        menu: format!("  {menu}"),
        status: context.to_string(),
    }
}

fn menu(ui: &Ui) -> i32 {
    loop {
        let snapshot = Snapshot::load();
        println!();
        println!(
            "  {}  {}",
            ui.bold("FormaOS 配置"),
            ui.dim(&format!("config {VERSION} · schema {SCHEMA} · 只读"))
        );
        println!("  {}", ui.dim("──────────────────────────────────────────────────────────────"));
        let env_count = snapshot.list("env.").len();
        let svc_count = snapshot.services.entries.len();
        let net_state = if snapshot.net.exists { "只读" } else { "硬编码" };
        println!("   {}  系统变量    PATH、TERM、TERMINFO…                 {} 项", ui.cyan("1"), env_count);
        println!("   {}  用户变量    {}（只读预览）", ui.cyan("2"), snapshot.user_path);
        println!("   {}  网络        静态 10.0.2.15/24 · 网关 10.0.2.2      {}", ui.cyan("3"), net_state);
        println!("   {}  服务与功能  {} 项声明                              只读", ui.cyan("4"), svc_count);
        println!("   {}  文件系统    大小写敏感: {}", ui.cyan("5"), snapshot.fs_value().0);
        println!("   {}  检查与变化  校验、未识别项、和默认值的差异", ui.cyan("6"));
        println!("   {}  外部配置    fpm / 账号 / 系统升级                    只读", ui.cyan("7"));
        println!("   {}  退出", ui.cyan("0"));
        println!("  {}", ui.dim("──────────────────────────────────────────────────────────────"));
        print!("  {} ", ui.dim("选择>"));
        let _ = io::stdout().flush();
        let Some(choice) = read_line() else { return 0; };
        match choice.trim() {
            "" | "0" | "q" | "quit" => return 0,
            "1" => page_env(ui, &snapshot, Scope::System),
            "2" => page_env(ui, &snapshot, Scope::User),
            "3" => page_network(ui, &snapshot),
            "4" => page_services(ui, &snapshot),
            "5" => page_fs(ui, &snapshot),
            "6" => page_check(ui, &snapshot),
            "7" => page_external(ui, &snapshot),
            "?" | "help" => print_help(),
            other => println!("  无效选择：{other}"),
        }
    }
}

fn page_env(ui: &Ui, snapshot: &Snapshot, scope: Scope) {
    println!();
    println!(
        "  {}  {}",
        ui.bold(match scope { Scope::System => "系统变量", Scope::User => "用户变量" }),
        ui.dim("只读预览")
    );
    println!("  {}", ui.dim("──────────────────────────────────────────────────────────────"));
    let views = snapshot.list("env.");
    for view in views.iter().filter(|v| v.key.starts_with("env.")) {
        let label = if scope == Scope::User && view.user_value.is_some() {
            "用户覆盖"
        } else if scope == Scope::System {
            "系统/默认"
        } else {
            "继承系统"
        };
        println!(
            "  {} {}  {}",
            pad(&view.key, 26),
            pad(&preview(&view.value), 34),
            ui.dim(label)
        );
    }
    println!("  {}", ui.dim("──────────────────────────────────────────────────────────────"));
    println!("  Enter 返回");
    let _ = read_line();
}

fn page_network(ui: &Ui, snapshot: &Snapshot) {
    println!();
    println!("  {}  {}", ui.bold("网络"), ui.dim("当前构建未接线"));
    println!("  {}", ui.dim("──────────────────────────────────────────────────────────────"));
    for view in snapshot.list("net.") {
        println!(
            "  {} {}  {}",
            pad(&view.key, 18),
            pad(&preview(&view.value), 28),
            ui.dim(if view.wired { "" } else { "只读" })
        );
    }
    println!("  {}", ui.dim("──────────────────────────────────────────────────────────────"));
    println!("  {}", ui.dim("当前 netstack 仍使用硬编码网络参数；接入后这些项会自动变为可编辑。"));
    println!("  Enter 返回");
    let _ = read_line();
}

fn page_services(ui: &Ui, snapshot: &Snapshot) {
    println!();
    println!("  {}  {}", ui.bold("服务与功能"), ui.dim("只读预览"));
    println!("  {}", ui.dim("──────────────────────────────────────────────────────────────"));
    for service in &snapshot.services.entries {
        println!(
            "  {} {}  {}",
            pad(&service.name, 12),
            pad(&preview_path(&service.path), 36),
            if service.enabled { ui.green(&ui.on()) } else { ui.dim(&ui.off()) }
        );
        if !service.pipefrom.is_empty() || !service.bindclass.is_empty() || !service.after.is_empty() {
            let mut extras = Vec::new();
            if !service.pipefrom.is_empty() { extras.push(format!("pipefrom {}", service.pipefrom)); }
            if !service.bindclass.is_empty() { extras.push(format!("bindclass {}", service.bindclass)); }
            if !service.after.is_empty() { extras.push(format!("after {}", service.after)); }
            println!("      {}", ui.dim(&extras.join(" · ")));
        }
    }
    println!("  {}", ui.dim("──────────────────────────────────────────────────────────────"));
    println!("  {}", ui.dim("运行时启停请使用 fpm service；声明式编辑将在后续阶段启用。"));
    println!("  Enter 返回");
    let _ = read_line();
}

fn page_fs(ui: &Ui, snapshot: &Snapshot) {
    println!();
    println!("  {}  {}", ui.bold("文件系统"), ui.dim("只读预览"));
    println!("  {}", ui.dim("──────────────────────────────────────────────────────────────"));
    for view in snapshot.list("fs.") {
        println!("  {} = {}", pad(&view.key, 22), preview(&view.value));
    }
    println!("  {}", ui.dim("──────────────────────────────────────────────────────────────"));
    println!("  Enter 返回");
    let _ = read_line();
}

fn page_check(ui: &Ui, snapshot: &Snapshot) {
    println!();
    println!("  {}  {}", ui.bold("检查与变化"), ui.dim("只读"));
    println!("  {}", ui.dim("──────────────────────────────────────────────────────────────"));
    let issues = snapshot.check();
    let errors = issues.iter().filter(|i| i.level == Level::Error).count();
    let warnings = issues.iter().filter(|i| i.level == Level::Warn).count();
    let infos = issues.iter().filter(|i| i.level == Level::Info).count();
    for issue in &issues {
        let location = match issue.line {
            Some(line) => format!("{}:{}", issue.file, line),
            None => issue.file.clone(),
        };
        let mark = match issue.level { Level::Error => ui.red("错误"), Level::Warn => ui.yellow("警告"), Level::Info => ui.dim("提示") };
        println!("  {} {}  {}", mark, location, issue.message);
    }
    println!("  {}", ui.dim("──────────────────────────────────────────────────────────────"));
    println!("  结果：{} 错误，{} 警告，{} 提示。", errors, warnings, infos);
    println!("  Enter 返回");
    let _ = read_line();
}

fn page_external(ui: &Ui, snapshot: &Snapshot) {
    println!();
    println!("  {}  {}", ui.bold("外部配置"), ui.dim("只读，不由 config 管理"));
    println!("  {}", ui.dim("──────────────────────────────────────────────────────────────"));
    if snapshot.external.is_empty() {
        println!("  {}", ui.dim("（无）"));
    } else {
        for file in &snapshot.external {
            println!("  {} {}", pad(&file.path, 42), human_size(file.size));
        }
    }
    println!("  {}", ui.dim("──────────────────────────────────────────────────────────────"));
    println!("  {}", ui.dim("fpm / 账号 / sudoers / 系统升级 请使用对应工具修改。"));
    println!("  Enter 返回");
    let _ = read_line();
}

fn read_line() -> Option<String> {
    let mut line = String::new();
    match io::stdin().read_line(&mut line) {
        Ok(0) => None,
        Ok(_) => Some(line),
        Err(_) => None,
    }
}

fn key_json(view: &KeyView) -> String {
    format!(
        "{{\"key\":\"{}\",\"value\":\"{}\",\"default\":{},\"source\":\"{}\",\"line\":{},\"writable\":{},\"wired\":{},\"known\":{},\"scope\":\"{}\"}}",
        escape(&view.key),
        escape(&view.value),
        view.default.as_ref().map(|v| format!("\"{}\"", escape(v))).unwrap_or_else(|| "null".to_string()),
        escape(&view.source),
        view.line.map(|v| v.to_string()).unwrap_or_else(|| "null".to_string()),
        view.writable,
        view.wired,
        view.known,
        match view.scope { Scope::System => "system", Scope::User => "user" }
    )
}

fn issues_json(issues: &[&libconfig::Issue]) -> String {
    let items: Vec<String> = issues
        .iter()
        .map(|issue| {
            format!(
                "{{\"level\":\"{}\",\"file\":\"{}\",\"line\":{},\"key\":{},\"message\":\"{}\"}}",
                match issue.level { Level::Error => "error", Level::Warn => "warn", Level::Info => "info" },
                escape(&issue.file),
                issue.line.map(|v| v.to_string()).unwrap_or_else(|| "null".to_string()),
                issue.key.as_ref().map(|k| format!("\"{}\"", escape(k))).unwrap_or_else(|| "null".to_string()),
                escape(&issue.message)
            )
        })
        .collect();
    format!("[{}]", items.join(","))
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn preview(text: &str) -> String {
    if text.is_empty() {
        "（未设置）".to_string()
    } else if width(text) > 34 {
        format!("{}…", take_width(text, 33))
    } else {
        text.to_string()
    }
}

fn preview_path(text: &str) -> String {
    if width(text) > 36 {
        format!("{}…", take_width(text, 35))
    } else {
        text.to_string()
    }
}

fn human_size(size: u64) -> String {
    if size < 1024 {
        format!("{size} B")
    } else if size < 1024 * 1024 {
        format!("{:.1} KiB", size as f64 / 1024.0)
    } else {
        format!("{:.1} MiB", size as f64 / (1024.0 * 1024.0))
    }
}

fn pad(text: &str, target: usize) -> String {
    let mut out = text.to_string();
    let current = width(text);
    if current < target {
        out.push_str(&" ".repeat(target - current));
    }
    out
}

/// ANSI 感知的截断：转义序列原样保留、不占宽度。
pub(crate) fn truncate(text: &str, target: usize) -> String {
    let mut out = String::new();
    let mut used = 0usize;
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            out.push(ch);
            if chars.peek() == Some(&'[') {
                out.push(chars.next().unwrap());
                while let Some(next) = chars.next() {
                    out.push(next);
                    if ('@'..='~').contains(&next) {
                        break;
                    }
                }
            }
            continue;
        }
        let w = char_width(ch);
        if used + w > target {
            break;
        }
        out.push(ch);
        used += w;
    }
    out
}

fn take_width(text: &str, target: usize) -> String {
    let mut out = String::new();
    let mut used = 0;
    for ch in text.chars() {
        let w = char_width(ch);
        if used + w > target {
            break;
        }
        out.push(ch);
        used += w;
    }
    out
}

fn width(text: &str) -> usize {
    text.chars().map(char_width).sum()
}

fn char_width(ch: char) -> usize {
    let c = ch as u32;
    if c == 0 {
        return 0;
    }
    if (0x0300..=0x036f).contains(&c) {
        return 0;
    }
    if (0x1100..=0x115f).contains(&c)
        || (0x2e80..=0xa4cf).contains(&c)
        || (0xac00..=0xd7a3).contains(&c)
        || (0xf900..=0xfaff).contains(&c)
        || (0xfe30..=0xfe4f).contains(&c)
        || (0xff00..=0xff60).contains(&c)
        || (0xffe0..=0xffe6).contains(&c)
        || (0x1f300..=0x1f64f).contains(&c)
        || (0x1f900..=0x1f9ff).contains(&c)
    {
        2
    } else {
        1
    }
}
