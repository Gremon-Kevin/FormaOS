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
use std::collections::BTreeMap;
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
        "external" | "status" => cmd_external(&ui, json),
        "menu" => tui_main(&ui),
        "apply" => {
            println!("config 不维护待应用的变更；写入即落盘。");
            println!("用户/系统变量在下次登录生效，网络与服务声明在下次启动生效。");
            0
        }
        other => {
            let snapshot = Snapshot::load();
            let flags = WriteFlags { system, user, force, dry_run, reset };
            cmd_key(&ui, &snapshot, other, positional.get(1).map(String::as_str), json, session, flags)
        }
    }
}

fn print_version() {
    println!("config {VERSION}（Phase 5：变量、文件系统、网络、服务声明可写 + 外部只读视图）");
    println!("  schema   {SCHEMA}");
    println!("  bundle   com.forma.config（由 fpm 管理）");
    println!("  状态     配置助手；不参与启动、安装、升级门禁");
}

fn print_help() {
    println!(
        "FormaOS config {VERSION} — 系统配置助手（schema {SCHEMA}）\n\
         \n\
         用法\n\
         \x20 config                          进入全屏 TUI（需要 TTY）\n\
         \x20 config menu                     显式进入 TUI\n\
         \x20 config <键>                     查看一个键；键前缀查看一组\n\
         \x20 config <键> <值>                写入（root 默认系统变量）\n\
         \x20 config --user <键> <值>         写当前用户的用户变量\n\
         \x20 config --system <键> <值>       写系统变量（需要 root）\n\
         \x20 config --reset <键>             删除覆盖/恢复默认\n\
         \x20 config --dry-run <键> <值>      只显示计划，不写文件\n\
         \x20 config --force <键> <值>        覆盖外部修改；关键服务停用\n\
         \n\
         查询与视图\n\
         \x20 config list [前缀] [--json]     列出已知项、未识别项、外部文件\n\
         \x20 config check [--json]           校验已知键；未知文件只提示\n\
         \x20 config diff [--json]            与默认值比较\n\
         \x20 config components [--json]      按服务查看声明\n\
         \x20 config external [--json]        fpm/账号/升级只读摘要\n\
         \x20 config <键> --session           查看当前进程环境（只读）\n\
         \x20 config --version | -V           版本与 schema\n\
         \x20 config help | -h | --help       本帮助\n\
         \x20 config apply                    说明生效时机（不重载服务）\n\
         \n\
         选项\n\
         \x20 --json          机器可读输出（查询与写入）\n\
         \x20 --session       env.* 的当前进程值（只读）\n\
         \x20 --system        强制写系统变量/系统文件（需要 root）\n\
         \x20 --user          强制写当前用户的用户变量\n\
         \x20 --reset         删除该键（回落到系统/默认）\n\
         \x20 --dry-run       只打印将写入的内容（--no-apply 等价）\n\
         \x20 --force         覆盖外部修改；允许停用关键服务\n\
         \x20 --no-color      关闭颜色（等价 NO_COLOR=1）\n\
         \x20 --ascii         使用 ASCII 符号\n\
         \x20 -h, --help      本帮助\n\
         \n\
         键\n\
         \x20 env.<NAME>      系统/用户环境变量；用户文件覆盖系统文件\n\
         \x20 net.mode        static|off（dhcp 尚未实现）\n\
         \x20 net.address     IPv4/前缀，例如 10.0.2.15/24\n\
         \x20 net.gateway     必须与 address 同子网；空 = 无默认路由\n\
         \x20 net.dns         只读；当前构建没有 DNS 解析器\n\
         \x20 fs.case_sensitive  true|false（影响 shell 补全）\n\
         \x20 svc.<名>.<字段> path/restart/pipefrom/bindclass/args/\n\
         \x20                 uid/gid/after/enabled/order\n\
         \x20 未识别键、未识别服务字段和外部文件只读保留，config 不改写。\n\
         \n\
         配置文件\n\
         \x20 /Config/system/environment.conf       系统环境变量\n\
         \x20 /Home/<用户>/.config/environment.conf 用户环境变量（0600）\n\
         \x20 /Config/system/network.conf           网络声明（netstack 启动读取）\n\
         \x20 /Config/system/service.conf           服务声明（sysmgr 启动读取）\n\
         \x20 /Config/system/filesystem.conf        文件系统\n\
         \x20 /Config/fpm/*、/Config/accounts/*     只读外部视图\n\
         \n\
         生效时机\n\
         \x20 env.*                新登录生效（当前 shell 不受影响）\n\
         \x20 fs.case_sensitive    下次路径补全生效\n\
         \x20 net.* / svc.*        下次启动（netstack/sysmgr）生效\n\
         \n\
         TUI 键位\n\
         \x20 ↑/↓ 或 j/k     移动\n\
         \x20 Enter 或 →     进入详情\n\
         \x20 e               暂存当前项（不立即写盘）\n\
         \x20 s               保存全部暂存项\n\
         \x20 u               撤销全部暂存项\n\
         \x20 Esc / ← / 0     返回上一级；主菜单退出\n\
         \x20 q / Ctrl-C      退出（有暂存时二次确认）\n\
         \x20 数字 1-7        直选分类；0 退出\n\
         \x20 未保存项整行斜体并在项名后加 *；所属分类同样斜体、加 *，\n\
         \x20 状态列显示“N 项未保存”。列表与详情页都支持 e 编辑。\n\
         \n\
         退出码\n\
         \x20 0 成功\n\
         \x20 1 通用错误（IO/写入失败）\n\
         \x20 2 用法错误、未知键、未接线键\n\
         \x20 3 校验失败或权限不足\n\
         \n\
         示例\n\
         \x20 config env.EDITOR /System/bin/edit\n\
         \x20 config --user env.PAGER /System/bin/more\n\
         \x20 sudo config --system env.PATH /Apps/system:/System/bin\n\
         \x20 config net.address 10.0.2.16/24\n\
         \x20 config svc.usbdrv.enabled false\n\
         \x20 config --reset fs.case_sensitive\n\
         \x20 config external --json"
    );
}

#[derive(Clone, Copy)]
struct WriteFlags {
    system: bool,
    user: bool,
    force: bool,
    dry_run: bool,
    reset: bool,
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
    lines.push(format!("  配置文件 {}", source_file(&source)));
    lines.push(format!("  行号     {}", source_line(&source)));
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
            "  {} {} {} {}",
            pad(&view.key, 26),
            pad(&preview(&view.value), 30),
            pad(source_file(&view.source), 30),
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
    println!("  {:<16} {:<40} {:<18} {}", "服务", "路径", "配置文件", "开机启用");
    for service in &snapshot.services.entries {
        println!(
            "  {:<16} {:<40} {:<18} {}",
            service.name,
            preview_path(&service.path),
            source_tag(&format!("{}:{}", snapshot.services.path, service.line)),
            if service.enabled { ui.on() } else { ui.off() }
        );
    }
    if !snapshot.external.is_empty() {
        println!();
        println!("外部文件：{} 个（未校验，原样保留）", snapshot.external.len());
    }
    0
}

fn cmd_external(ui: &Ui, json: bool) -> i32 {
    let view = libconfig::external_view();
    if json {
        let sources: Vec<String> = view
            .sources
            .iter()
            .map(|source| {
                format!(
                    "{{\"name\":\"{}\",\"type\":\"{}\",\"location\":\"{}\",\"enabled\":{},\"priority\":{}}}",
                    escape(&source.name),
                    escape(&source.kind),
                    escape(&source.location),
                    source.enabled,
                    source
                        .priority
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "null".to_string())
                )
            })
            .collect();
        let accounts: Vec<String> = view
            .accounts
            .iter()
            .map(|(name, uid)| format!("{{\"name\":\"{}\",\"uid\":{}}}", escape(name), uid))
            .collect();
        println!(
            "{{\"sources\":[{}],\"active_slot\":\"{}\",\"pending_slot\":{},\"trust_keys\":{},\"revocations\":{},\"accounts\":[{}],\"history\":{},\"external_files\":{}}}",
            sources.join(","),
            escape(&view.active_slot),
            view.pending_slot
                .is_empty()
                .then(|| "null".to_string())
                .unwrap_or_else(|| format!("\"{}\"", escape(&view.pending_slot))),
            view.trust_keys,
            view.revocations
                .map(|value| value.to_string())
                .unwrap_or_else(|| "null".to_string()),
            accounts.join(","),
            view.history.len(),
            view.files.len()
        );
        return 0;
    }
    println!("{}", ui.bold("外部配置（只读，不由 config 管理）"));
    println!("  fpm 源       {} 个", view.sources.len());
    for source in &view.sources {
        println!(
            "    {:<20} {:<8} {:<36} {}",
            source.name,
            source.kind,
            preview_path(&source.location),
            if source.enabled { ui.on() } else { ui.off() }
        );
    }
    println!("  系统槽位     {}（pending: {}）", view.active_slot, if view.pending_slot.is_empty() { "-" } else { view.pending_slot.as_str() });
    println!(
        "  信任根       {} 个 key · revocation {}",
        view.trust_keys,
        view.revocations
            .map(|value| value.to_string())
            .unwrap_or_else(|| "-".to_string())
    );
    let accounts = view
        .accounts
        .iter()
        .map(|(name, uid)| format!("{name}({uid})"))
        .collect::<Vec<_>>()
        .join(", ");
    println!("  账号         {} 个用户：{}", view.accounts.len(), accounts);
    println!("  升级历史     {} 条", view.history.len());
    for file in &view.files {
        println!("  外部文件     {}  {}", file.path, human_size(file.size));
    }
    println!();
    println!("{}", ui.dim("以上文件只读展示；fpm/账号/升级请使用对应工具修改。"));
    0
}

struct Item {
    text: String,
}

struct Screen {
    lines: Vec<String>,
    selectable: Vec<usize>,
    /// 已修改但未保存的行（渲染为斜体）。
    italic: Vec<usize>,
    menu: String,
    status: String,
}

/// TUI 暂存的单键修改；`s` 时统一写入。
struct Staged {
    value: String,
    force: bool,
    scope: Scope,
}

enum Page {
    Main,
    Env(Scope),
    Network,
    Services,
    Fs,
    Check,
    External,
    Detail { key: String, scope: Scope },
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
    let mut pending: BTreeMap<String, Staged> = BTreeMap::new();
    loop {
        let snapshot = Snapshot::load();
        let mut screen = {
            let page = stack.last().unwrap();
            build_screen(ui, &snapshot, page, tui.cols(), &pending)
        };
        // 暂存项覆盖原值并渲染为斜体；保存后 snapshot 重载自然恢复。
        if matches!(
            stack.last(),
            Some(Page::Env(_)) | Some(Page::Network) | Some(Page::Services) | Some(Page::Fs)
        ) {
            let mut overlay = Vec::new();
            for (n, line_index) in screen.selectable.iter().enumerate() {
                if let Some(key) = selected_key(&screen, n) {
                    if let Some(staged) = pending.get(&key) {
                        let file = snapshot
                            .lookup(&key)
                            .map(|view| source_tag(&view.source).to_string())
                            .unwrap_or_else(|_| "-".to_string());
                        overlay.push((*line_index, key, staged.value.clone(), file));
                    }
                }
            }
            for (line_index, key, value, file) in overlay {
                // `*` 放在项名后，确保未保存标记属于具体项而不是状态栏。
                screen.lines[line_index] =
                    row3(ui, &format!("{key} *"), &value, &file, "未保存", tui.cols());
                screen.italic.push(line_index);
            }
            screen.italic.sort_unstable();
        }
        if let Some(text) = message.take() {
            screen.status = text;
        } else if !pending.is_empty() {
            screen.status = format!("{} 项未保存 · s 保存 · u 撤销", pending.len());
        }
        if !pending.is_empty() {
            screen.menu = "  ↑/↓ 移动   e 编辑   s 保存   u 撤销   Esc 返回   q 退出".to_string();
        }
        if selected >= screen.selectable.len() {
            selected = screen.selectable.len().saturating_sub(1);
        }
        let highlight = screen.selectable.get(selected).copied();
        tui.frame(&screen.lines, highlight, &screen.italic, &screen.menu, &screen.status);
        let kind_is_main = matches!(stack.last(), Some(Page::Main));
        let kind_is_detail = matches!(stack.last(), Some(Page::Detail { .. }));
        match tui.read_key() {
            Key::CtrlC | Key::Char('q') => {
                if pending.is_empty()
                    || tui.confirm(&format!("有 {} 项未保存，放弃并退出？", pending.len()))
                {
                    break;
                }
            }
            Key::Char('s') => {
                if pending.is_empty() {
                    message = Some("没有未保存的修改".to_string());
                    continue;
                }
                let mut saved = 0usize;
                let mut failure = None;
                for (key, staged) in &pending {
                    match tui_apply(key, &staged.value, staged.scope, staged.force) {
                        Ok(_) => saved += 1,
                        Err(error) => {
                            failure = Some(format!("{key}: {error}"));
                            break;
                        }
                    }
                }
                match failure {
                    Some(error) => message = Some(format!("保存失败（已写入 {saved} 项）: {error}")),
                    None => {
                        pending.clear();
                        message = Some(format!("已保存 {saved} 项"));
                    }
                }
            }
            Key::Char('u') => {
                if pending.is_empty() {
                    message = Some("没有未保存的修改".to_string());
                } else {
                    let count = pending.len();
                    pending.clear();
                    message = Some(format!("已撤销 {count} 项修改"));
                }
            }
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
                } else if pending.is_empty()
                    || tui.confirm(&format!("有 {} 项未保存，放弃并退出？", pending.len()))
                {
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
                        if pending.is_empty()
                            || tui.confirm(&format!("有 {} 项未保存，放弃并退出？", pending.len()))
                        {
                            break;
                        }
                        continue;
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
                } else if let Some(key) = selected_key(&screen, selected) {
                    let scope = match stack.last() {
                        Some(Page::Env(scope)) => *scope,
                        _ => Scope::System,
                    };
                    stack.push(Page::Detail { key, scope });
                    selected = 0;
                }
            }
            Key::Char('e') if !kind_is_main => {
                let (key, scope) = match stack.last() {
                    Some(Page::Env(scope)) => {
                        let Some(key) = selected_key(&screen, selected) else { continue; };
                        (key, *scope)
                    }
                    Some(Page::Detail { key, scope }) => (key.clone(), *scope),
                    Some(Page::Network) | Some(Page::Services) | Some(Page::Fs) => {
                        let Some(key) = selected_key(&screen, selected) else { continue; };
                        (key, Scope::System)
                    }
                    _ => continue,
                };
                let initial = pending
                    .get(&key)
                    .map(|staged| staged.value.clone())
                    .or_else(|| snapshot.lookup(&key).ok().map(|view| view.value))
                    .unwrap_or_default();
                if let Some(value) = tui.prompt(&key, &initial) {
                    if !tui.confirm(&format!("暂存 {} = {} ?", key, value)) {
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
                    match check_edit(&key, &value, scope, force) {
                        Ok(()) => {
                            pending.insert(key.clone(), Staged { value, force, scope });
                            message = Some(format!("已暂存 {key}（s 保存，u 撤销）"));
                        }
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
                            if pending.is_empty()
                                || tui.confirm(&format!("有 {} 项未保存，放弃并退出？", pending.len()))
                            {
                                break;
                            }
                            continue;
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

fn check_edit(key: &str, value: &str, scope: Scope, force: bool) -> Result<(), String> {
    if let Some(name) = key.strip_prefix("env.") {
        if !valid_env_name(name) {
            return Err("变量名不合法".to_string());
        }
        if value.as_bytes().contains(&0) || value.contains('\n') {
            return Err("值不能包含 NUL 或换行".to_string());
        }
        if scope == Scope::System && unsafe { libc::geteuid() } != 0 {
            return Err("修改系统变量需要 root".to_string());
        }
        Ok(())
    } else if key == "fs.case_sensitive" {
        if unsafe { libc::geteuid() } != 0 {
            return Err("修改文件系统配置需要 root".to_string());
        }
        if !matches!(value, "true" | "false") {
            return Err("只允许 true 或 false".to_string());
        }
        Ok(())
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
        Ok(())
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
        if field == "enabled" && value == "false" && !force {
            if libconfig::is_critical_service(name)
                || snapshot.services.entries.iter().any(|s| s.pipefrom == name)
            {
                return Err(format!("{name} 被登录或其它服务依赖；不能在此停用"));
            }
        }
        Ok(())
    } else {
        Err("该键当前不可编辑".to_string())
    }
}

fn tui_apply(key: &str, value: &str, scope: Scope, force: bool) -> Result<String, String> {
    check_edit(key, value, scope, force)?;
    if let Some(name) = key.strip_prefix("env.") {
        let system = scope == Scope::System;
        let path = if system { SYSTEM_ENV.to_string() } else { user_env_path() };
        libconfig::write_env(
            &path,
            &[Edit { key: name.to_string(), value: Some(value.to_string()) }],
            if system { 0o644 } else { 0o600 },
            false,
        )?;
        Ok(format!("已写入 {key} = {value}"))
    } else if key == "fs.case_sensitive" {
        libconfig::write_fs(
            FILESYSTEM_CONF,
            &[Edit { key: "case_sensitive".to_string(), value: Some(value.to_string()) }],
            0o644,
            false,
        )?;
        Ok(format!("已写入 fs.case_sensitive = {value}"))
    } else if let Some(name) = key.strip_prefix("net.") {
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
        libconfig::write_service(SERVICE_CONF, name, field, Some(value), false)?;
        Ok(format!("已写入 {key} = {value}（下次启动生效）"))
    } else {
        Err("该键当前不可编辑".to_string())
    }
}

fn build_screen(
    ui: &Ui,
    snapshot: &Snapshot,
    page: &Page,
    cols: usize,
    pending: &BTreeMap<String, Staged>,
) -> Screen {
    match page {
        Page::Main => main_screen(ui, snapshot, cols, pending),
        Page::Env(scope) => env_screen(ui, snapshot, *scope, cols),
        Page::Network => network_screen(ui, snapshot, cols),
        Page::Services => services_screen(ui, snapshot, cols),
        Page::Fs => fs_screen(ui, snapshot, cols),
        Page::Check => check_screen(ui, snapshot, cols),
        Page::External => external_screen(ui, snapshot, cols),
        Page::Detail { key, scope } => {
            detail_screen(ui, snapshot, key, *scope, pending, cols)
        }
    }
}

/// 主菜单分类：0 系统变量、1 用户变量、2 网络、3 服务、4 文件系统。
fn category_index(key: &str, scope: Scope) -> Option<usize> {
    if key.starts_with("env.") {
        Some(if scope == Scope::System { 0 } else { 1 })
    } else if key.starts_with("net.") {
        Some(2)
    } else if key.starts_with("svc.") {
        Some(3)
    } else if key == "fs.case_sensitive" {
        Some(4)
    } else {
        None
    }
}

fn pending_counts(pending: &BTreeMap<String, Staged>) -> [usize; 5] {
    let mut counts = [0usize; 5];
    for (key, staged) in pending {
        if let Some(index) = category_index(key, staged.scope) {
            counts[index] += 1;
        }
    }
    counts
}

fn source_file(source: &str) -> &str {
    if source == "default" || source.is_empty() {
        return "（默认值）";
    }
    source.rsplit_once(':').map(|(file, _)| file).unwrap_or(source)
}

fn source_line(source: &str) -> &str {
    if source == "default" || source.is_empty() {
        return "-";
    }
    source.rsplit_once(':').map(|(_, line)| line).unwrap_or("-")
}

/// 列表行只显示文件名，详情页显示完整路径。
fn source_tag(source: &str) -> &str {
    if source == "default" || source.is_empty() {
        return "默认";
    }
    let file = source.rsplit_once(':').map(|(file, _)| file).unwrap_or(source);
    file.rsplit('/').next().unwrap_or(file)
}

fn top_line(left: &str, right: &str, cols: usize) -> String {
    let used = width(left) + width(right);
    let pad = cols.saturating_sub(used + 2).max(1);
    format!("  {}{}{}", left, " ".repeat(pad), right)
}

fn main_screen(
    ui: &Ui,
    snapshot: &Snapshot,
    cols: usize,
    pending: &BTreeMap<String, Staged>,
) -> Screen {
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
    let label = |name: &str, index: usize| {
        if counts[index] > 0 {
            format!("{name} *")
        } else {
            name.to_string()
        }
    };
    let status = |text: &str, index: usize| {
        if counts[index] > 0 {
            format!("{} 项未保存", counts[index])
        } else {
            text.to_string()
        }
    };
    let items = vec![
        Item { text: row(ui, "1", &label("系统变量", 0), "PATH、TERM、TERMINFO…", "environment.conf", &status(&format!("{env_count} 项"), 0), cols) },
        Item { text: row(ui, "2", &label("用户变量", 1), &snapshot.user_path, "environment.conf", &status("—", 1), cols) },
        Item { text: row(ui, "3", &label("网络", 2), &net_desc, "network.conf", &status(net_state, 2), cols) },
        Item { text: row(ui, "4", &label("服务与功能", 3), &format!("{svc_count} 项声明"), "service.conf", &status("可写", 3), cols) },
        Item { text: row(ui, "5", &label("文件系统", 4), &format!("大小写敏感: {}", snapshot.fs_value().0), "filesystem.conf", &status("—", 4), cols) },
        Item { text: row(ui, "6", "检查与变化", "校验、未识别项、和默认值的差异", "—", "—", cols) },
        Item { text: row(ui, "7", "外部配置", "fpm / 账号 / 系统升级", "—", "只读", cols) },
        Item { text: row(ui, "0", "退出", "", "—", "", cols) },
    ];
    let mut screen = list_screen(
        ui,
        "FormaOS 配置   系统",
        "系统",
        "系统",
        items,
        "↑/↓ 移动   Enter 进入   数字直选   q/^C 退出",
        cols,
    );
    for index in 0..5 {
        if counts[index] > 0 {
            if let Some(line) = screen.selectable.get(index) {
                screen.italic.push(*line);
            }
        }
    }
    screen.italic.sort_unstable();
    screen
}

fn row(_ui: &Ui, number: &str, label: &str, value: &str, file: &str, status: &str, cols: usize) -> String {
    const LABEL_W: usize = 14;
    const FILE_W: usize = 18;
    const STATUS_W: usize = 12;
    let value_w = cols
        .saturating_sub(2 + 2 + 1 + LABEL_W + 1 + 1 + FILE_W + 1 + STATUS_W)
        .max(6);
    format!(
        "  {} {} {} {} {}",
        pad_left(number, 2),
        pad(label, LABEL_W),
        pad(&truncate(value, value_w), value_w),
        pad(&truncate(file, FILE_W), FILE_W),
        pad_left(&truncate(status, STATUS_W), STATUS_W)
    )
}

fn row3(_ui: &Ui, label: &str, value: &str, file: &str, status: &str, cols: usize) -> String {
    const LABEL_W: usize = 24;
    const FILE_W: usize = 18;
    const STATUS_W: usize = 12;
    let value_w = cols
        .saturating_sub(2 + LABEL_W + 1 + 1 + FILE_W + 1 + STATUS_W)
        .max(6);
    format!(
        "  {} {} {} {}",
        pad(label, LABEL_W),
        pad(&truncate(value, value_w), value_w),
        pad(&truncate(file, FILE_W), FILE_W),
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
            text: row3(ui, &view.key, &view.value, source_tag(&view.source), status, cols),
        });
    }
    let title = match scope { Scope::System => "系统变量", Scope::User => "用户变量" };
    list_screen(
        ui,
        title,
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
            text: row3(ui, &view.key, &view.value, source_tag(&view.source), status, cols),
        });
    }
    if items.is_empty() {
        items.push(Item { text: ui.dim("   （没有可展示的网络项）").to_string() });
    }
    list_screen(ui, "网络", "网络", "可写", items, "↑/↓ 移动   Enter 详情   e 编辑   Esc/←/0 返回   q/^C 退出", cols)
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
            text: row3(ui, &view.key, &view.value, source_tag(&view.source), status, cols),
        });
    }
    if items.is_empty() {
        items.push(Item { text: ui.dim("   （没有服务声明）").to_string() });
    }
    list_screen(ui, "服务与功能", "服务与功能", "可写", items, "↑/↓ 移动   Enter 详情   e 编辑   Esc/←/0 返回   q/^C 退出", cols)
}

fn fs_screen(ui: &Ui, snapshot: &Snapshot, cols: usize) -> Screen {
    let mut items = Vec::new();
    for view in snapshot.list("fs.") {
        items.push(Item {
            text: row3(ui, &view.key, &view.value, source_tag(&view.source), "可写", cols),
        });
    }
    list_screen(ui, "文件系统", "文件系统", "可写", items, "↑/↓ 移动   Enter 详情   e 编辑   Esc/←/0 返回   q/^C 退出", cols)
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
        });
    }
    let errors = issues.iter().filter(|i| i.level == Level::Error).count();
    if items.is_empty() {
        items.push(Item { text: ui.dim("   （没有发现问题）").to_string() });
    }
    items.push(Item { text: format!("   结果：{errors} 错误") });
    list_screen(ui, "检查与变化", "检查与变化", "只读", items, "↑/↓ 滚动   Esc/←/0 返回   q/^C 退出", cols)
}

fn external_screen(ui: &Ui, _snapshot: &Snapshot, cols: usize) -> Screen {
    let view = libconfig::external_view();
    let mut items = Vec::new();
    let row = |label: &str, value: &str, file: &str, status: &str| Item {
        text: row3(ui, label, value, file, status, cols),
    };
    items.push(row(
        "fpm 源",
        &format!("{} 个", view.sources.len()),
        "sources.conf",
        "只读",
    ));
    for source in &view.sources {
        let kind = if source.kind.is_empty() { "-" } else { source.kind.as_str() };
        let location = if source.location.is_empty() { "-" } else { source.location.as_str() };
        let priority = source
            .priority
            .map(|value| format!(" · p{value}"))
            .unwrap_or_default();
        items.push(row(
            &format!("  {}", source.name),
            &format!("{kind} {location}{priority}"),
            "sources.conf",
            if source.enabled { "启用" } else { "停用" },
        ));
    }
    let slot = if view.pending_slot.is_empty() {
        format!("{}（active）", view.active_slot)
    } else {
        format!("{}（active）→ {}", view.active_slot, view.pending_slot)
    };
    items.push(row("系统槽位", &slot, "boot.state", "只读"));
    items.push(row(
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
    ));
    let accounts = view
        .accounts
        .iter()
        .map(|(name, uid)| format!("{name}({uid})"))
        .collect::<Vec<_>>()
        .join(", ");
    items.push(row(
        "账号",
        &format!("{} 个用户{}", view.accounts.len(), if accounts.is_empty() { String::new() } else { format!("：{accounts}") }),
        "accounts/passwd",
        "只读",
    ));
    let history = match view.history.last() {
        Some(last) => format!("{} 条 · {}", view.history.len(), preview(last)),
        None => "无".to_string(),
    };
    items.push(row("升级历史", &history, "history.log", "只读"));
    if !view.files.is_empty() {
        items.push(row(
            "未识别文件",
            &format!("{} 个", view.files.len()),
            "/Config/system",
            "只读",
        ));
        for file in &view.files {
            items.push(row(&file.path, &human_size(file.size), "", "只读"));
        }
    }
    if items.is_empty() {
        items.push(Item { text: ui.dim("   （没有外部信息）").to_string() });
    }
    list_screen(ui, "外部配置（只读）", "外部配置", "只读", items, "↑/↓ 滚动   Esc/←/0 返回   q/^C 退出", cols)
}

fn detail_screen(
    ui: &Ui,
    snapshot: &Snapshot,
    key: &str,
    scope: Scope,
    pending: &BTreeMap<String, Staged>,
    cols: usize,
) -> Screen {
    let Some(view) = snapshot.lookup(key).ok() else {
        return list_screen(
            ui,
            "详情",
            "详情",
            "只读",
            vec![Item { text: format!("   未知配置项：{key}") }],
            "  Esc/←/0 返回   q/^C 退出",
            cols,
        );
    };
    let session = scope == Scope::User && key.starts_with("env.");
    let mut lines = key_detail_lines(ui, &view, session);
    let mut italic = Vec::new();
    if let Some(staged) = pending.get(key) {
        lines.push(format!("  未保存 *  {}", preview(&staged.value)));
        italic.push(2 + lines.len() - 1);
    }
    let writable = if view.wired && view.writable { "可写" } else { "只读" };
    let right = format!(
        "{}:{} · {writable}",
        source_file(&view.source),
        source_line(&view.source)
    );
    let mark = if pending.contains_key(key) { " *" } else { "" };
    let mut out = vec![
        top_line(&format!("详情 · {key}{mark}"), &right, cols),
        format!("  {}", ui.dim(&"─".repeat(cols.saturating_sub(4)))),
    ];
    out.extend(lines);
    Screen {
        lines: out,
        selectable: Vec::new(),
        italic,
        menu: "  e 编辑   s 保存   u 撤销   Esc/←/0 返回   q/^C 退出".to_string(),
        status: "详情".to_string(),
    }
}

fn list_screen(
    ui: &Ui,
    title: &str,
    context: &str,
    right: &str,
    items: Vec<Item>,
    menu: &str,
    cols: usize,
) -> Screen {
    let mut lines = vec![
        top_line(title, right, cols),
        format!("  {}", ui.dim(&"─".repeat(cols.saturating_sub(4)))),
    ];
    let mut selectable = Vec::new();
    for item in items {
        selectable.push(lines.len());
        lines.push(item.text);
    }
    Screen {
        lines,
        selectable,
        italic: Vec::new(),
        menu: format!("  {menu}"),
        status: context.to_string(),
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
