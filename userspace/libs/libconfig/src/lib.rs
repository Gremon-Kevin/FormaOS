//! libconfig — `config(1)` 的解析与行级写入层。
//!
//! 设计原则（见 docs/design-proposals/0006-system-config.md）：
//! - 容错：坏行跳过并记录 Issue，绝不 panic；
//! - 行级写入：只改目标行，保留注释、未知项与换行风格；
//! - 契约识别：已知文件 + 已知语法 + 静态注册表/开放命名空间；
//! - 未知项原样保留并标记，不猜语义。
//!
//! 覆盖系统/用户环境变量、service.conf、network.conf、filesystem.conf
//! 的读取、列表、查询、校验、默认值对比与写入。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

pub const SYSTEM_ENV: &str = "/Config/system/environment.conf";
pub const SERVICE_CONF: &str = "/Config/system/service.conf";
pub const NETWORK_CONF: &str = "/Config/system/network.conf";
pub const FILESYSTEM_CONF: &str = "/Config/system/filesystem.conf";
pub const FPM_SOURCES: &str = "/Config/fpm/sources.conf";
pub const FPM_TRUST: &str = "/Config/fpm/trust/trust.json";
pub const FPM_REVOCATION: &str = "/Config/fpm/revocation.snapshot";
pub const FPM_BOOT: &str = "/Config/fpm/boot.state";
pub const FPM_HISTORY: &str = "/Config/fpm/history.log";
pub const ACCOUNTS_PASSWD: &str = "/Config/accounts/passwd";

/// config 自身的 UI 偏好键（用户域，不写系统配置）。
pub const UI_KEYS: &[&str] = &["language", "color", "ascii"];

pub fn ui_settings_path() -> String {
    let home = home_dir().unwrap_or_else(|| "/Home/user1".to_string());
    format!("{}/.config/config/settings.conf", home.trim_end_matches('/'))
}

/// config 启动时用 `getpwuid(geteuid())` 覆盖 `$HOME`（sudo -u 时 HOME
/// 可能仍是调用者的目录）。
pub fn set_home_override(home: Option<String>) {
    if let Ok(mut slot) = HOME_OVERRIDE.write() {
        *slot = home;
    }
}

fn home_dir() -> Option<String> {
    if let Ok(slot) = HOME_OVERRIDE.read() {
        if let Some(home) = slot.as_ref() {
            return Some(home.clone());
        }
    }
    std::env::var("HOME").ok()
}

static HOME_OVERRIDE: std::sync::RwLock<Option<String>> = std::sync::RwLock::new(None);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Info,
    Warn,
    Error,
}

#[derive(Clone, Debug)]
pub struct Issue {
    pub level: Level,
    pub file: String,
    pub line: Option<usize>,
    pub key: Option<String>,
    pub message: String,
}

#[derive(Clone, Debug)]
pub struct Doc<T> {
    pub path: String,
    pub exists: bool,
    pub entries: Vec<T>,
    pub issues: Vec<Issue>,
}

#[derive(Clone, Debug)]
pub struct EnvEntry {
    pub name: String,
    pub value: String,
    pub line: usize,
}

#[derive(Clone, Debug)]
pub struct ServiceEntry {
    pub name: String,
    pub path: String,
    pub restart: bool,
    pub pipefrom: String,
    pub bindclass: String,
    pub args: String,
    pub uid: Option<u32>,
    pub gid: Option<u32>,
    pub after: String,
    pub enabled: bool,
    pub order: Option<u32>,
    pub extra: Vec<String>,
    pub line: usize,
}

#[derive(Clone, Debug)]
pub struct KvEntry {
    pub key: String,
    pub value: String,
    pub line: usize,
}

#[derive(Clone, Debug)]
pub struct ExternalFile {
    pub path: String,
    pub size: u64,
}

/// fpm 源声明（来源：`sources.conf`）。
#[derive(Clone, Debug, Default)]
pub struct FpmSource {
    pub name: String,
    pub kind: String,
    pub location: String,
    pub enabled: bool,
    pub priority: Option<u32>,
}

/// fpm / 账号 / 升级状态只读摘要；config 不写这些文件。
#[derive(Clone, Debug, Default)]
pub struct ExternalView {
    pub sources: Vec<FpmSource>,
    pub active_slot: String,
    pub pending_slot: String,
    pub trust_keys: usize,
    pub trust_has_root: bool,
    pub revocations: Option<u32>,
    pub accounts: Vec<(String, u32)>,
    pub history: Vec<String>,
    pub files: Vec<ExternalFile>,
}

pub fn external_view() -> ExternalView {
    ExternalView {
        sources: load_fpm_sources(),
        active_slot: json_text(&read_text(FPM_BOOT), "active").unwrap_or_else(|| "A".to_string()),
        pending_slot: json_text(&read_text(FPM_BOOT), "pending").unwrap_or_default(),
        trust_keys: read_text(FPM_TRUST).matches("\"key_id\"").count(),
        trust_has_root: {
            let text = read_text(FPM_TRUST);
            !text.is_empty() && !text.contains("\"root\": null")
        },
        revocations: json_number(&read_text(FPM_REVOCATION), "generation"),
        accounts: load_accounts(),
        history: read_text(FPM_HISTORY)
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| line.trim().to_string())
            .collect(),
        files: scan_external(),
    }
}

fn read_text(path: &str) -> String {
    fs::read_to_string(path).unwrap_or_default()
}

fn load_fpm_sources() -> Vec<FpmSource> {
    parse_fpm_sources(&read_text(FPM_SOURCES))
}

fn parse_fpm_sources(text: &str) -> Vec<FpmSource> {
    let mut sources = Vec::new();
    let mut current: Option<FpmSource> = None;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            if let Some(source) = current.take() {
                sources.push(source);
            }
            continue;
        }
        if line.starts_with('[') {
            if let Some(source) = current.take() {
                sources.push(source);
            }
            let name = line
                .split('"')
                .nth(1)
                .unwrap_or("")
                .to_string();
            current = Some(FpmSource { name, enabled: true, ..FpmSource::default() });
            continue;
        }
        if let Some(source) = current.as_mut() {
            let Some((key, value)) = line.split_once('=') else { continue; };
            let value = value.trim();
            match key.trim() {
                "type" => source.kind = value.to_string(),
                "path" | "url" => source.location = value.to_string(),
                "enabled" => source.enabled = value == "true",
                "priority" => source.priority = value.parse().ok(),
                _ => {}
            }
        }
    }
    if let Some(source) = current {
        sources.push(source);
    }
    sources
}

fn load_accounts() -> Vec<(String, u32)> {
    let mut accounts = Vec::new();
    for line in read_text(ACCOUNTS_PASSWD).lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut fields = line.split(':');
        let Some(name) = fields.next() else { continue; };
        let _password = fields.next();
        let uid = fields.next().and_then(|value| value.parse().ok()).unwrap_or(0);
        if !name.is_empty() {
            accounts.push((name.to_string(), uid));
        }
    }
    accounts
}

fn json_text(text: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let rest = &text[text.find(&needle)? + needle.len()..];
    let rest = rest.trim_start().strip_prefix(':')?.trim_start();
    if rest.starts_with("null") {
        return None;
    }
    let rest = rest.strip_prefix('"')?;
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

fn json_number(text: &str, key: &str) -> Option<u32> {
    let needle = format!("\"{key}\"");
    let rest = &text[text.find(&needle)? + needle.len()..];
    let rest = rest.trim_start().strip_prefix(':')?.trim_start();
    let end = rest.find(|ch: char| !ch.is_ascii_digit()).unwrap_or(rest.len());
    rest[..end].parse().ok()
}

#[derive(Clone, Debug)]
pub struct Edit {
    pub key: String,
    /// `None` = 删除该键（回落到默认/继承）。
    pub value: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    System,
    User,
}

#[derive(Clone, Debug)]
pub struct KeyView {
    pub key: String,
    pub value: String,
    pub default: Option<String>,
    pub source: String,
    pub line: Option<usize>,
    pub writable: bool,
    pub wired: bool,
    pub known: bool,
    pub scope: Scope,
    pub note: Option<String>,
    pub system_value: Option<String>,
    pub user_value: Option<String>,
}

pub struct Snapshot {
    pub system_env: Doc<EnvEntry>,
    pub user_env: Doc<EnvEntry>,
    pub services: Doc<ServiceEntry>,
    pub net: Doc<KvEntry>,
    pub fs: Doc<KvEntry>,
    pub ui: Doc<KvEntry>,
    pub issues: Vec<Issue>,
    pub external: Vec<ExternalFile>,
    pub user_path: String,
}

const DEFAULT_ENV: &[(&str, &str)] = &[
    ("COLORTERM", "truecolor"),
    (
        "LS_COLORS",
        "di=1;34:ln=1;36:so=1;35:pi=33:ex=1;32:bd=1;33:cd=1;33:su=37;41:sg=30;43:tw=30;42:ow=34;42:st=37;44",
    ),
    ("PATH", "/Apps/system/tests:/Apps/system/coreutils:/Apps/system/shadow:/Apps/system/tools:/Apps/system/config:/Apps/system/service:/System/bin"),
    ("RUST_BACKTRACE", "1"),
    ("TERM", "xterm-256color"),
    ("TERMINFO", "/System/share/terminfo"),
];

const DEFAULT_NET: &[(&str, &str)] = &[
    ("mode", "static"),
    ("address", "10.0.2.15/24"),
    ("gateway", "10.0.2.2"),
    ("dns", ""),
    // 设备 DMA 地址策略：auto = 跟随设备是否提供 VIRTIO_F_ACCESS_PLATFORM；
    // identity = 永远按物理地址 DMA（旧行为）；iova = 强制独立 IOVA（设备
    // 未提供 ACCESS_PLATFORM 时驱动拒绝绑定，绝不静默回落）。
    ("iommu", "auto"),
];

const SERVICE_FIELDS: &[&str] = &[
    "path", "restart", "pipefrom", "bindclass", "args", "uid", "gid", "after",
    "enabled", "order",
];

pub fn default_env(name: &str) -> Option<&'static str> {
    DEFAULT_ENV.iter().find(|(k, _)| *k == name).map(|(_, v)| *v)
}

pub fn default_net(key: &str) -> Option<&'static str> {
    DEFAULT_NET.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
}

pub fn env_names() -> BTreeSet<String> {
    DEFAULT_ENV.iter().map(|(k, _)| (*k).to_string()).collect()
}

pub fn net_keys() -> &'static [&'static str] {
    &["mode", "address", "gateway", "dns"]
}

/// 虚拟功能视图：feature.<名> 由对应服务的 enabled 声明派生。
pub const FEATURES: &[(&str, &str)] = &[
    ("network", "netstack"),
    ("usb", "usbdrv"),
    ("login", "login"),
    ("tty", "tty"),
];

/// 消费者（netstack）使用的有效网络声明：文件缺失或键缺失时回落默认值。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetworkConfig {
    pub mode: String,
    pub address: String,
    pub gateway: String,
    pub dns: String,
}

pub fn read_network_config() -> NetworkConfig {
    network_from(&load_kv(NETWORK_CONF, false).entries)
}

fn network_from(entries: &[KvEntry]) -> NetworkConfig {
    let get = |key: &str| {
        last_kv(entries, key)
            .map(|entry| entry.value.clone())
            .or_else(|| default_net(key).map(str::to_string))
            .unwrap_or_default()
    };
    NetworkConfig {
        mode: get("mode"),
        address: get("address"),
        gateway: get("gateway"),
        dns: get("dns"),
    }
}

pub fn user_env_path() -> String {
    let home = home_dir().unwrap_or_else(|| "/Home/user1".to_string());
    format!("{}/.config/environment.conf", home.trim_end_matches('/'))
}

pub fn load() -> Snapshot {
    let user_path = user_env_path();
    let system_env = load_env(SYSTEM_ENV, true);
    let user_env = load_env(&user_path, false);
    let services = load_services(SERVICE_CONF);
    let net = load_kv(NETWORK_CONF, false);
    let fs = load_kv(FILESYSTEM_CONF, true);
    let ui = load_kv(&ui_settings_path(), false);
    let mut issues = Vec::new();
    for doc in [
        &system_env.issues,
        &user_env.issues,
        &services.issues,
        &net.issues,
        &fs.issues,
        &ui.issues,
    ] {
        issues.extend(doc.iter().cloned());
    }
    if !system_env.exists {
        issues.push(issue(Level::Error, SYSTEM_ENV, None, None, "必需文件不存在"));
    }
    if !services.exists {
        issues.push(issue(Level::Error, SERVICE_CONF, None, None, "必需文件不存在"));
    }
    if !fs.exists {
        issues.push(issue(Level::Error, FILESYSTEM_CONF, None, None, "必需文件不存在"));
    }
    if !net.exists {
        issues.push(issue(
            Level::Info,
            NETWORK_CONF,
            None,
            None,
            "文件不存在；当前构建的 netstack 仍使用硬编码网络参数",
        ));
    }
    let external = scan_external();
    Snapshot {
        system_env,
        user_env,
        services,
        net,
        fs,
        ui,
        issues,
        external,
        user_path,
    }
}

fn issue(level: Level, file: &str, line: Option<usize>, key: Option<String>, message: &str) -> Issue {
    Issue {
        level,
        file: file.to_string(),
        line,
        key,
        message: message.to_string(),
    }
}

fn read_doc<T>(
    path: &str,
    required: bool,
    parser: impl Fn(&str, &str) -> (Vec<T>, Vec<Issue>),
) -> Doc<T> {
    match fs::read_to_string(path) {
        Ok(text) => {
            let (entries, issues) = parser(path, &text);
            Doc { path: path.to_string(), exists: true, entries, issues }
        }
        Err(error) => {
            let mut issues = Vec::new();
            if required && error.kind() != std::io::ErrorKind::NotFound {
                issues.push(issue(Level::Error, path, None, None, &format!("读取失败：{error}")));
            }
            Doc { path: path.to_string(), exists: false, entries: Vec::new(), issues }
        }
    }
}

fn load_env(path: &str, required: bool) -> Doc<EnvEntry> {
    read_doc(path, required, parse_env)
}

fn load_services(path: &str) -> Doc<ServiceEntry> {
    read_doc(path, true, parse_services)
}

fn load_kv(path: &str, required: bool) -> Doc<KvEntry> {
    read_doc(path, required, parse_kv)
}

fn parse_env(path: &str, text: &str) -> (Vec<EnvEntry>, Vec<Issue>) {
    let mut entries = Vec::new();
    let mut issues = Vec::new();
    for (index, raw) in text.lines().enumerate() {
        let line = index + 1;
        let line_text = raw.strip_suffix('\r').unwrap_or(raw);
        let trimmed = line_text.trim_start();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some(eq) = line_text.find('=') else {
            issues.push(issue(Level::Error, path, Some(line), None, "缺少 '='，已跳过该行"));
            continue;
        };
        let name = line_text[..eq].trim();
        let value = &line_text[eq + 1..];
        if !valid_env_name(name) {
            issues.push(issue(
                Level::Error,
                path,
                Some(line),
                Some(name.to_string()),
                "变量名不合法（允许字母、数字、下划线，且不以数字开头）",
            ));
            continue;
        }
        if value.as_bytes().contains(&0) || value.contains('\n') {
            issues.push(issue(Level::Error, path, Some(line), Some(name.to_string()), "值包含 NUL 或换行"));
            continue;
        }
        if value.chars().count() > 255 {
            issues.push(issue(Level::Warn, path, Some(line), Some(name.to_string()), "值超过 255 字符，消费者可能截断"));
        }
        entries.push(EnvEntry { name: name.to_string(), value: value.to_string(), line });
    }
    (entries, issues)
}

fn parse_kv(path: &str, text: &str) -> (Vec<KvEntry>, Vec<Issue>) {
    let mut entries = Vec::new();
    let mut issues = Vec::new();
    for (index, raw) in text.lines().enumerate() {
        let line = index + 1;
        let line_text = raw.strip_suffix('\r').unwrap_or(raw);
        let trimmed = line_text.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some(eq) = line_text.find('=') else {
            issues.push(issue(Level::Error, path, Some(line), None, "缺少 '='，已跳过该行"));
            continue;
        };
        let key = line_text[..eq].trim();
        let value = line_text[eq + 1..].trim();
        if key.is_empty() {
            issues.push(issue(Level::Error, path, Some(line), None, "键为空"));
            continue;
        }
        entries.push(KvEntry { key: key.to_string(), value: value.to_string(), line });
    }
    (entries, issues)
}

fn parse_services(path: &str, text: &str) -> (Vec<ServiceEntry>, Vec<Issue>) {
    let mut entries: Vec<ServiceEntry> = Vec::new();
    let mut issues = Vec::new();
    for (index, raw) in text.lines().enumerate() {
        let line = index + 1;
        let line_text = raw.strip_suffix('\r').unwrap_or(raw);
        let body = match line_text.find('#') {
            Some(pos) => &line_text[..pos],
            None => line_text,
        };
        let fields: Vec<&str> = body.split_whitespace().collect();
        if fields.is_empty() {
            continue;
        }
        if fields.len() < 3 {
            issues.push(issue(Level::Error, path, Some(line), fields.first().map(|s| s.to_string()), "字段不足：需要 name、path、restart"));
            continue;
        }
        let name = fields[0].to_string();
        if name.len() > 31 {
            issues.push(issue(Level::Warn, path, Some(line), Some(name.clone()), "服务名超过 31 字符"));
        }
        if entries.iter().any(|s| s.name == name) {
            issues.push(issue(Level::Error, path, Some(line), Some(name.clone()), "服务名重复"));
            continue;
        }
        let restart = match fields[2] {
            "true" | "yes" | "1" => true,
            "false" | "no" | "0" => false,
            other => {
                issues.push(issue(Level::Error, path, Some(line), Some(name.clone()), &format!("restart 值不合法：{other}")));
                false
            }
        };
        let mut service = ServiceEntry {
            name,
            path: fields[1].to_string(),
            restart,
            pipefrom: String::new(),
            bindclass: String::new(),
            args: String::new(),
            uid: None,
            gid: None,
            after: String::new(),
            enabled: true,
            order: None,
            extra: Vec::new(),
            line,
        };
        if fields.len() > 3 && fields[3] != "-" {
            service.pipefrom = fields[3].to_string();
        }
        if fields.len() > 4 && fields[4] != "-" {
            service.bindclass = fields[4].to_string();
        }
        if fields.len() > 5 && fields[5] != "-" {
            service.args = fields[5].to_string();
        }
        let mut i = 6;
        while i < fields.len() {
            let token = fields[i];
            match token {
                "uid" | "gid" | "after" | "enabled" | "order" => {
                    let Some(value) = fields.get(i + 1) else {
                        issues.push(issue(Level::Error, path, Some(line), Some(service.name.clone()), &format!("{token} 缺少值")));
                        i += 1;
                        continue;
                    };
                    match token {
                        "uid" => match value.parse::<u32>() {
                            Ok(v) => service.uid = Some(v),
                            Err(_) => issues.push(issue(Level::Error, path, Some(line), Some(service.name.clone()), "uid 不是数字")),
                        },
                        "gid" => match value.parse::<u32>() {
                            Ok(v) => service.gid = Some(v),
                            Err(_) => issues.push(issue(Level::Error, path, Some(line), Some(service.name.clone()), "gid 不是数字")),
                        },
                        "after" => service.after = value.to_string(),
                        "enabled" => match *value {
                            "true" | "yes" | "1" => service.enabled = true,
                            "false" | "no" | "0" => service.enabled = false,
                            _ => issues.push(issue(Level::Error, path, Some(line), Some(service.name.clone()), "enabled 值不合法")),
                        },
                        "order" => match value.parse::<u32>() {
                            Ok(v) => service.order = Some(v),
                            Err(_) => issues.push(issue(Level::Error, path, Some(line), Some(service.name.clone()), "order 不是数字")),
                        },
                        _ => {}
                    }
                    i += 2;
                }
                other => {
                    service.extra.push(other.to_string());
                    issues.push(issue(Level::Info, path, Some(line), Some(service.name.clone()), &format!("未识别字段：{other}")));
                    i += 1;
                }
            }
        }
        if service.path.len() > 127 {
            issues.push(issue(Level::Warn, path, Some(line), Some(service.name.clone()), "path 超过 127 字符"));
        }
        if service.args.len() > 63 {
            issues.push(issue(Level::Warn, path, Some(line), Some(service.name.clone()), "args 超过 63 字符"));
        }
        if service.after.len() > 63 {
            issues.push(issue(Level::Warn, path, Some(line), Some(service.name.clone()), "after 超过 63 字符"));
        }
        entries.push(service);
    }
    if entries.len() > 16 {
        issues.push(issue(Level::Warn, path, None, None, "服务数超过 sysmgr 的 16 项上限"));
    }
    (entries, issues)
}

fn valid_env_name(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn scan_external() -> Vec<ExternalFile> {
    const KNOWN: &[&str] = &["environment.conf", "service.conf", "network.conf", "filesystem.conf"];
    let mut out = Vec::new();
    if let Ok(entries) = fs::read_dir("/Config/system") {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if KNOWN.contains(&name.as_str()) {
                continue;
            }
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
            out.push(ExternalFile { path: format!("/Config/system/{name}"), size });
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

impl Snapshot {
    pub fn load() -> Self { load() }

    pub fn env_effective(&self, name: &str) -> (Option<&EnvEntry>, Option<&EnvEntry>) {
        (last_env(&self.user_env.entries, name), last_env(&self.system_env.entries, name))
    }

    pub fn service(&self, name: &str) -> Option<&ServiceEntry> {
        self.services.entries.iter().find(|s| s.name == name)
    }

    pub fn net_value(&self, key: &str) -> (String, Option<usize>) {
        if let Some(entry) = last_kv(&self.net.entries, key) {
            return (entry.value.clone(), Some(entry.line));
        }
        (default_net(key).unwrap_or("").to_string(), None)
    }

    pub fn fs_value(&self) -> (String, Option<usize>) {
        if let Some(entry) = last_kv(&self.fs.entries, "case_sensitive") {
            return (entry.value.clone(), Some(entry.line));
        }
        ("false".to_string(), None)
    }

    pub fn env_names_all(&self) -> BTreeSet<String> {
        let mut names = env_names();
        for entry in &self.system_env.entries {
            names.insert(entry.name.clone());
        }
        for entry in &self.user_env.entries {
            names.insert(entry.name.clone());
        }
        names
    }

    pub fn list(&self, prefix: &str) -> Vec<KeyView> {
        let mut out = Vec::new();
        for name in self.env_names_all() {
            let key = format!("env.{name}");
            if !matches_prefix(&key, prefix) {
                continue;
            }
            let (user, system) = self.env_effective(&name);
            let default = default_env(&name).map(|s| s.to_string());
            let (value, source, line, scope, note) = if let Some(entry) = user {
                (
                    entry.value.clone(),
                    format!("{}:{}", self.user_env.path, entry.line),
                    Some(entry.line),
                    Scope::User,
                    if system.is_some() { Some("覆盖系统".to_string()) } else { None },
                )
            } else if let Some(entry) = system {
                (
                    entry.value.clone(),
                    format!("{}:{}", self.system_env.path, entry.line),
                    Some(entry.line),
                    Scope::System,
                    None,
                )
            } else {
                (
                    default.clone().unwrap_or_default(),
                    "default".to_string(),
                    None,
                    Scope::System,
                    None,
                )
            };
            out.push(KeyView {
                key,
                value,
                default,
                source,
                line,
                writable: true,
                wired: true,
                known: true,
                scope,
                note,
                system_value: system.map(|e| e.value.clone()),
                user_value: user.map(|e| e.value.clone()),
            });
        }
        for key in net_keys() {
            let full = format!("net.{key}");
            if !matches_prefix(&full, prefix) {
                continue;
            }
            let (value, line) = self.net_value(key);
            // dns 只有声明，当前构建没有 DNS 解析器；其余键由 netstack 读取。
            let wired = *key != "dns";
            out.push(KeyView {
                key: full,
                value,
                default: default_net(key).map(|s| s.to_string()),
                source: if self.net.exists { format!("{}:{}", self.net.path, line.unwrap_or(0)) } else { "default".to_string() },
                line,
                writable: wired,
                wired,
                known: true,
                scope: Scope::System,
                note: if wired {
                    Some("写入后下次启动生效".to_string())
                } else {
                    Some("当前构建没有 DNS 解析器；只保留声明".to_string())
                },
                system_value: None,
                user_value: None,
            });
        }
        for (feature, service_name) in FEATURES {
            let full = format!("feature.{feature}");
            if !matches_prefix(&full, prefix) {
                continue;
            }
            let (value, source, line, note) = match self.service(service_name) {
                Some(service) => (
                    bool_text(service.enabled),
                    format!("{}:{}", self.services.path, service.line),
                    Some(service.line),
                    format!("由 svc.{service_name}.enabled 派生；只读"),
                ),
                None => (
                    "false".to_string(),
                    "default".to_string(),
                    None,
                    format!("对应服务 {service_name} 未声明"),
                ),
            };
            out.push(KeyView {
                key: full,
                value,
                default: Some("true".to_string()),
                source,
                line,
                writable: false,
                wired: true,
                known: true,
                scope: Scope::System,
                note: Some(note),
                system_value: None,
                user_value: None,
            });
        }
        for key in UI_KEYS {
            let full = format!("ui.{key}");
            if !matches_prefix(&full, prefix) {
                continue;
            }
            let (value, line) = match last_kv(&self.ui.entries, key) {
                Some(entry) => (entry.value.clone(), Some(entry.line)),
                None => (
                    match *key {
                        "ascii" => "false",
                        _ => "auto",
                    }
                    .to_string(),
                    None,
                ),
            };
            out.push(KeyView {
                key: full,
                value,
                default: Some(
                    match *key { "ascii" => "false", _ => "auto" }.to_string(),
                ),
                source: if self.ui.exists {
                    format!("{}:{}", self.ui.path, line.unwrap_or(0))
                } else {
                    "default".to_string()
                },
                line,
                writable: true,
                wired: true,
                known: true,
                scope: Scope::User,
                note: Some("用户 UI 偏好；不进系统域".to_string()),
                system_value: None,
                user_value: None,
            });
        }
        if matches_prefix("fs.case_sensitive", prefix) {
            let (value, line) = self.fs_value();
            out.push(KeyView {
                key: "fs.case_sensitive".to_string(),
                value,
                default: Some("false".to_string()),
                source: if self.fs.exists { format!("{}:{}", self.fs.path, line.unwrap_or(0)) } else { "default".to_string() },
                line,
                writable: true,
                wired: true,
                known: true,
                scope: Scope::System,
                note: Some("影响 shell 路径补全；不影响内核 VFS".to_string()),
                system_value: None,
                user_value: None,
            });
        }
        for service in &self.services.entries {
            for field in SERVICE_FIELDS {
                let key = format!("svc.{}.{}", service.name, field);
                if !matches_prefix(&key, prefix) {
                    continue;
                }
                let (value, writable, wired) = match *field {
                    "path" => (service.path.clone(), true, true),
                    "restart" => (bool_text(service.restart), true, true),
                    "pipefrom" => (service.pipefrom.clone(), true, true),
                    "bindclass" => (service.bindclass.clone(), true, true),
                    "args" => (service.args.clone(), true, true),
                    "uid" => (service.uid.map(|v| v.to_string()).unwrap_or_default(), true, true),
                    "gid" => (service.gid.map(|v| v.to_string()).unwrap_or_default(), true, true),
                    "after" => (service.after.clone(), true, true),
                    "enabled" => (bool_text(service.enabled), true, true),
                    "order" => (service.order.map(|v| v.to_string()).unwrap_or_default(), true, true),
                    _ => (String::new(), false, false),
                };
                out.push(KeyView {
                    key,
                    value,
                    default: None,
                    source: format!("{}:{}", self.services.path, service.line),
                    line: Some(service.line),
                    writable,
                    wired,
                    known: true,
                    scope: Scope::System,
                    note: if !wired { Some("当前 sysmgr 尚未读取该字段".to_string()) } else { None },
                    system_value: None,
                    user_value: None,
                });
            }
            for extra in &service.extra {
                let key = format!("svc.{}.{}", service.name, extra);
                if !matches_prefix(&key, prefix) {
                    continue;
                }
                out.push(KeyView {
                    key,
                    value: String::new(),
                    default: None,
                    source: format!("{}:{}", self.services.path, service.line),
                    line: Some(service.line),
                    writable: false,
                    wired: false,
                    known: false,
                    scope: Scope::System,
                    note: Some("未识别字段；原样保留".to_string()),
                    system_value: None,
                    user_value: None,
                });
            }
        }
        for key in unknown_keys(self) {
            if matches_prefix(&key.key, prefix) {
                out.push(key);
            }
        }
        out.sort_by(|a, b| a.key.cmp(&b.key));
        out
    }

    pub fn lookup(&self, key: &str) -> Result<KeyView, String> {
        if key.starts_with("env.") {
            let name = &key[4..];
            if !valid_env_name(name) {
                return Err("变量名不合法".to_string());
            }
            if let Some(view) = self.list(key).into_iter().find(|v| v.key == key) {
                return Ok(view);
            }
        }
        if key.starts_with("net.")
            || key == "fs.case_sensitive"
            || key.starts_with("feature.")
            || key.starts_with("ui.")
        {
            if let Some(view) = self.list(key).into_iter().find(|v| v.key == key) {
                return Ok(view);
            }
        }
        if let Some(rest) = key.strip_prefix("svc.") {
            let Some((name, field)) = rest.split_once('.') else {
                return Err("服务键格式应为 svc.<name>.<field>".to_string());
            };
            if let Some(service) = self.service(name) {
                if SERVICE_FIELDS.contains(&field) {
                    if let Some(view) = self.list(key).into_iter().find(|v| v.key == key) {
                        return Ok(view);
                    }
                } else if service.extra.iter().any(|e| e == field) {
                    if let Some(view) = self.list(key).into_iter().find(|v| v.key == key) {
                        return Ok(view);
                    }
                }
                return Err(format!("服务 '{}' 没有字段 '{}'", name, field));
            }
            return Err(format!("服务 '{}' 不存在", name));
        }
        Err("未知配置项".to_string())
    }

    pub fn check(&self) -> Vec<Issue> {
        let mut issues = self.issues.clone();
        // 环境变量重复
        duplicate_issues(&self.system_env, "环境变量", &mut issues);
        duplicate_issues(&self.user_env, "用户变量", &mut issues);
        // PATH 目录存在性
        for (doc, label) in [(&self.system_env, "系统"), (&self.user_env, "用户")] {
            if let Some(entry) = last_env(&doc.entries, "PATH") {
                for part in entry.value.split(':').filter(|p| !p.is_empty()) {
                    if !Path::new(part).exists() {
                        issues.push(issue(Level::Warn, &doc.path, Some(entry.line), Some("env.PATH".to_string()), &format!("{label} PATH 目录不存在：{part}")));
                    }
                }
            }
        }
        // 服务引用/路径
        for service in &self.services.entries {
            if !service.path.is_empty() && !Path::new(&service.path).exists() {
                issues.push(issue(Level::Warn, &self.services.path, Some(service.line), Some(format!("svc.{}.path", service.name)), &format!("路径不存在：{}", service.path)));
            }
            if !service.pipefrom.is_empty() && self.service(&service.pipefrom).is_none() {
                issues.push(issue(Level::Error, &self.services.path, Some(service.line), Some(format!("svc.{}.pipefrom", service.name)), &format!("引用的服务不存在：{}", service.pipefrom)));
            }
        }
        detect_cycles(&self.services, &mut issues);
        // net
        if self.net.exists {
            let (address, _) = self.net_value("address");
            let (gateway, _) = self.net_value("gateway");
            let (mode, mode_line) = self.net_value("mode");
            if mode == "dhcp" {
                issues.push(issue(Level::Warn, &self.net.path, mode_line, Some("net.mode".to_string()), "当前 netstack 未实现 DHCP；启动时回落静态配置"));
            } else if !matches!(mode.as_str(), "static" | "off") {
                issues.push(issue(Level::Error, &self.net.path, mode_line, Some("net.mode".to_string()), "mode 必须是 static 或 off"));
            }
            if let Some((addr, prefix)) = parse_cidr(&address) {
                if let Some(gw) = parse_ipv4(&gateway) {
                    if !same_subnet(addr, gw, prefix) {
                        issues.push(issue(Level::Error, &self.net.path, None, Some("net.gateway".to_string()), "网关不在 net.address 的子网内"));
                    }
                } else if !gateway.is_empty() {
                    issues.push(issue(Level::Error, &self.net.path, None, Some("net.gateway".to_string()), "网关不是合法 IPv4"));
                }
            } else {
                issues.push(issue(Level::Error, &self.net.path, None, Some("net.address".to_string()), "net.address 必须是 IPv4/前缀"));
            }
            let (dns, _) = self.net_value("dns");
            for part in dns.split(',').filter(|p| !p.trim().is_empty()) {
                if parse_ipv4(part.trim()).is_none() {
                    issues.push(issue(Level::Warn, &self.net.path, None, Some("net.dns".to_string()), &format!("DNS 不是合法 IPv4：{part}")));
                }
            }
        }
        // fs
        let (fs, line) = self.fs_value();
        if !matches!(fs.as_str(), "true" | "false") {
            issues.push(issue(Level::Error, &self.fs.path, line, Some("fs.case_sensitive".to_string()), "值必须是 true/false"));
        }
        // ui（用户偏好；坏值只警告，不阻塞系统）
        if self.ui.exists {
            for (key, allowed) in [
                ("language", &["auto", "zh", "en"][..]),
                ("color", &["auto", "true", "false"][..]),
                ("ascii", &["true", "false"][..]),
            ] {
                if let Some(entry) = last_kv(&self.ui.entries, key) {
                    if !allowed.contains(&entry.value.as_str()) {
                        issues.push(issue(
                            Level::Warn,
                            &self.ui.path,
                            Some(entry.line),
                            Some(format!("ui.{key}")),
                            &format!("值必须是 {}", allowed.join("/")),
                        ));
                    }
                }
            }
        }
        // 未识别项/外部文件只提示
        for key in unknown_keys(self) {
            issues.push(issue(Level::Info, &key.source, key.line, Some(key.key), "未识别项；只读保留"));
        }
        for file in &self.external {
            issues.push(issue(Level::Info, &file.path, None, None, "外部文件；未校验，原样保留"));
        }
        issues.sort_by(|a, b| {
            a.level.cmp(&b.level)
                .then(a.file.cmp(&b.file))
                .then(a.line.cmp(&b.line))
        });
        issues
    }

    pub fn diff_defaults(&self) -> Vec<KeyView> {
        self.list("")
            .into_iter()
            .filter(|view| view.known)
            .filter(|view| match &view.default {
                Some(default) => &view.value != default,
                None => false,
            })
            .collect()
    }
}

fn duplicate_issues<T>(doc: &Doc<T>, label: &str, issues: &mut Vec<Issue>)
where
    T: HasName,
{
    let mut seen: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for entry in &doc.entries {
        seen.entry(entry.name()).or_default().push(entry.line_no());
    }
    for (name, lines) in seen {
        if lines.len() > 1 {
            issues.push(issue(Level::Warn, &doc.path, lines.last().copied(), Some(name.to_string()), &format!("{label}重复定义（{} 行），最后一条生效", lines.len())));
        }
    }
}

trait HasName {
    fn name(&self) -> &str;
    fn line_no(&self) -> usize;
}

impl HasName for EnvEntry {
    fn name(&self) -> &str { &self.name }
    fn line_no(&self) -> usize { self.line }
}

impl HasName for KvEntry {
    fn name(&self) -> &str { &self.key }
    fn line_no(&self) -> usize { self.line }
}

fn detect_cycles(doc: &Doc<ServiceEntry>, issues: &mut Vec<Issue>) {
    for start in &doc.entries {
        let mut seen = BTreeSet::new();
        let mut current = start.name.clone();
        loop {
            if !seen.insert(current.clone()) {
                issues.push(issue(Level::Error, &doc.path, Some(start.line), Some(format!("svc.{}.pipefrom", start.name)), &format!("pipefrom 形成循环：{}", start.name)));
                break;
            }
            let Some(service) = doc.entries.iter().find(|s| s.name == current) else { break; };
            if service.pipefrom.is_empty() {
                break;
            }
            current = service.pipefrom.clone();
        }
    }
}

fn last_env<'a>(entries: &'a [EnvEntry], name: &str) -> Option<&'a EnvEntry> {
    entries.iter().rev().find(|e| e.name == name)
}

fn last_kv<'a>(entries: &'a [KvEntry], key: &str) -> Option<&'a KvEntry> {
    entries.iter().rev().find(|e| e.key == key)
}

fn matches_prefix(key: &str, prefix: &str) -> bool {
    if prefix.is_empty() || prefix == key {
        return true;
    }
    if !key.starts_with(prefix) {
        return false;
    }
    // `list("env.")` / `list("net.")` 这种已经带分隔符的前缀直接匹配；
    // `list("net")` 则要求下一个字符是 '.'，避免 netfoo 误命中。
    prefix.ends_with('.') || key.as_bytes().get(prefix.len()) == Some(&b'.')
}

fn bool_text(value: bool) -> String {
    if value { "true".to_string() } else { "false".to_string() }
}

fn unknown_keys(snapshot: &Snapshot) -> Vec<KeyView> {
    let mut out = Vec::new();
    let known_net: BTreeSet<&str> = net_keys().iter().copied().collect();
    for entry in &snapshot.net.entries {
        if !known_net.contains(entry.key.as_str()) {
            out.push(KeyView {
                key: format!("net.{}", entry.key),
                value: entry.value.clone(),
                default: None,
                source: format!("{}:{}", snapshot.net.path, entry.line),
                line: Some(entry.line),
                writable: false,
                wired: false,
                known: false,
                scope: Scope::System,
                note: Some("未识别项；只读保留".to_string()),
                system_value: None,
                user_value: None,
            });
        }
    }
    let known_ui: BTreeSet<&str> = UI_KEYS.iter().copied().collect();
    for entry in &snapshot.ui.entries {
        if !known_ui.contains(entry.key.as_str()) {
            out.push(KeyView {
                key: format!("ui.{}", entry.key),
                value: entry.value.clone(),
                default: None,
                source: format!("{}:{}", snapshot.ui.path, entry.line),
                line: Some(entry.line),
                writable: false,
                wired: false,
                known: false,
                scope: Scope::User,
                note: Some("未识别项；只读保留".to_string()),
                system_value: None,
                user_value: None,
            });
        }
    }
    for entry in &snapshot.fs.entries {
        if entry.key != "case_sensitive" {
            out.push(KeyView {
                key: format!("fs.{}", entry.key),
                value: entry.value.clone(),
                default: None,
                source: format!("{}:{}", snapshot.fs.path, entry.line),
                line: Some(entry.line),
                writable: false,
                wired: false,
                known: false,
                scope: Scope::System,
                note: Some("未识别项；只读保留".to_string()),
                system_value: None,
                user_value: None,
            });
        }
    }
    out
}

/// 行级写入环境变量文件；保留注释、空行、未知项和原换行风格。
/// `mode`: 用户文件 0600，系统文件 0644。
pub fn write_env(path: &str, edits: &[Edit], mode: u32, force: bool) -> Result<(), String> {
    write_kv(path, edits, "=", mode, force)
}

/// 行级写入 `key = value` 文件（network/filesystem）。
pub fn write_fs(path: &str, edits: &[Edit], mode: u32, force: bool) -> Result<(), String> {
    write_kv(path, edits, " = ", mode, force)
}

/// 行级写入 service.conf 中某服务的字段。
///
/// 位置字段（path/restart/pipefrom/bindclass/args）就地替换；
/// 关键字字段（uid/gid/after/enabled/order）更新或追加到该行尾部。
/// 其它行、注释、未知字段与换行风格保持不变。
pub fn write_service(
    path: &str,
    service: &str,
    field: &str,
    value: Option<&str>,
    force: bool,
) -> Result<(), String> {
    let original = fs::read(path).unwrap_or_default();
    let before = hash_bytes(&original);
    let text = String::from_utf8(original.clone()).map_err(|_| "文件不是 UTF-8".to_string())?;
    let updated = edit_service_text(&text, service, field, value)?;
    if updated.as_bytes() == original.as_slice() {
        return Ok(());
    }
    if !force {
        let current = fs::read(path).unwrap_or_default();
        if hash_bytes(&current) != before {
            return Err("文件在读取后被其他进程修改；确认覆盖请加 --force".to_string());
        }
    }
    write_atomic(path, &updated, 0o644)
}

/// 校验 net.* 的单个值（不做跨键子网检查）。
pub fn validate_net_value(key: &str, value: &str) -> Result<(), String> {
    match key {
        "mode" => match value {
            "static" | "off" => Ok(()),
            "dhcp" => Err("当前构建的 netstack 未实现 DHCP；请用 static 或 off".to_string()),
            _ => Err("mode 只能是 static/dhcp/off".to_string()),
        },
        "address" => match parse_cidr(value) {
            Some(_) => Ok(()),
            None => Err("address 必须是 IPv4/前缀（例如 10.0.2.15/24）".to_string()),
        },
        "iommu" => match value {
            "auto" | "identity" | "iova" => Ok(()),
            _ => Err("iommu 只能是 auto/identity/iova".to_string()),
        },
        "gateway" => {
            if value.is_empty() || parse_ipv4(value).is_some() {
                Ok(())
            } else {
                Err("gateway 必须是合法 IPv4".to_string())
            }
        }
        "dns" => {
            for part in value.split(',').filter(|part| !part.trim().is_empty()) {
                if parse_ipv4(part.trim()).is_none() {
                    return Err(format!("DNS 不是合法 IPv4：{part}"));
                }
            }
            Ok(())
        }
        _ => Err(format!("未知网络键 '{key}'")),
    }
}

pub fn validate_ui_value(key: &str, value: &str) -> Result<(), String> {
    match key {
        "language" if matches!(value, "auto" | "zh" | "en") => Ok(()),
        "color" if matches!(value, "auto" | "true" | "false") => Ok(()),
        "ascii" if matches!(value, "true" | "false") => Ok(()),
        "language" => Err("language 只能是 auto/zh/en".to_string()),
        "color" => Err("color 只能是 auto/true/false".to_string()),
        "ascii" => Err("ascii 只能是 true/false".to_string()),
        _ => Err(format!("未知 UI 偏好 '{key}'")),
    }
}

/// 网关是否落在 address/prefix 的同一子网。任一侧无法解析时返回 true，
/// 由各自的单项校验负责报错。
pub fn gateway_matches(address: &str, gateway: &str) -> bool {
    match (parse_cidr(address), parse_ipv4(gateway)) {
        (Some((addr, prefix)), Some(gw)) => same_subnet(addr, gw, prefix),
        _ => true,
    }
}

/// 校验 svc.<name>.<field> 的值。
pub fn validate_service_value(field: &str, value: &str) -> Result<(), String> {
    match field {
        "path" => {
            if value.is_empty() {
                Err("path 不能为空".to_string())
            } else if value.len() > 127 {
                Err("path 超过 127 字符".to_string())
            } else {
                Ok(())
            }
        }
        "restart" | "enabled" => match value {
            "true" | "false" => Ok(()),
            _ => Err(format!("{field} 只能是 true 或 false")),
        },
        "pipefrom" | "bindclass" => {
            if value.len() > 31 {
                Err(format!("{field} 超过 31 字符"))
            } else {
                Ok(())
            }
        }
        "args" | "after" => {
            if value.len() > 63 {
                Err(format!("{field} 超过 63 字符"))
            } else {
                Ok(())
            }
        }
        "uid" => value.parse::<u32>().map(|_| ()).map_err(|_| "uid 不是数字".to_string()),
        "gid" => match value.parse::<u32>() {
            Ok(v) if v <= u16::MAX as u32 => Ok(()),
            _ => Err("gid 必须是 0..65535 的数字".to_string()),
        },
        "order" => value.parse::<u32>().map(|_| ()).map_err(|_| "order 不是数字".to_string()),
        _ => Err(format!("未知服务字段 '{field}'")),
    }
}

/// 停用后会影响登录/控制台的关键服务。
pub fn is_critical_service(name: &str) -> bool {
    matches!(name, "devmgr" | "console" | "tty" | "login")
}

fn edit_service_text(
    text: &str,
    service: &str,
    field: &str,
    value: Option<&str>,
) -> Result<String, String> {
    let mut lines: Vec<String> = text.split_inclusive('\n').map(str::to_string).collect();
    if lines.is_empty() {
        lines.push(String::new());
    }
    let index = lines
        .iter()
        .position(|line| {
            let body = line.trim_end_matches(['\r', '\n']);
            let code = body.split('#').next().unwrap_or("");
            code.split_whitespace().next() == Some(service)
        })
        .ok_or_else(|| format!("服务 '{service}' 不存在"))?;
    lines[index] = edit_service_line(&lines[index], field, value)?;
    Ok(lines.concat())
}

fn edit_service_line(line: &str, field: &str, value: Option<&str>) -> Result<String, String> {
    let (body, ending) = if let Some(stem) = line.strip_suffix("\r\n") {
        (stem, "\r\n")
    } else if let Some(stem) = line.strip_suffix('\n') {
        (stem, "\n")
    } else {
        (line, "")
    };
    let (code, comment) = match body.find('#') {
        Some(pos) => (&body[..pos], &body[pos..]),
        None => (body, ""),
    };
    let leading = &code[..code.len() - code.trim_start().len()];
    let mut tokens: Vec<String> = code.split_whitespace().map(str::to_string).collect();
    if tokens.is_empty() {
        return Err("服务行为空".to_string());
    }

    let positional = match field {
        "path" => Some(1),
        "restart" => Some(2),
        "pipefrom" => Some(3),
        "bindclass" => Some(4),
        "args" => Some(5),
        _ => None,
    };
    let before = tokens.clone();
    if let Some(index) = positional {
        while tokens.len() <= index {
            tokens.push("-".to_string());
        }
        match (field, value) {
            ("path", Some(v)) if !v.is_empty() => tokens[index] = v.to_string(),
            ("path", _) => return Err("path 不能删除".to_string()),
            ("restart", Some(v)) if matches!(v, "true" | "false") => tokens[index] = v.to_string(),
            ("restart", Some(_)) => return Err("restart 只能是 true 或 false".to_string()),
            ("restart", None) => tokens[index] = "false".to_string(),
            (_, Some(v)) => tokens[index] = if v.is_empty() { "-".to_string() } else { v.to_string() },
            (_, None) => tokens[index] = "-".to_string(),
        }
    } else {
        let mut found = false;
        let mut i = 6;
        while i < tokens.len() {
            if tokens[i] == field {
                found = true;
                match value {
                    Some(v) => {
                        if i + 1 < tokens.len() {
                            tokens[i + 1] = v.to_string();
                        } else {
                            tokens.push(v.to_string());
                        }
                    }
                    None => {
                        tokens.remove(i);
                        if i < tokens.len() {
                            tokens.remove(i);
                        }
                    }
                }
                break;
            }
            if matches!(tokens[i].as_str(), "uid" | "gid" | "after" | "enabled" | "order") {
                i += 2;
            } else {
                i += 1;
            }
        }
        if !found {
            if let Some(v) = value {
                // 关键字字段从第 7 列开始；短行必须先用 `-` 补齐
                // pipefrom/bindclass/args，否则 sysmgr 会把关键字当成位置字段。
                while tokens.len() < 6 {
                    tokens.push("-".to_string());
                }
                tokens.push(field.to_string());
                tokens.push(v.to_string());
            }
        }
    }

    if tokens == before {
        return Ok(line.to_string());
    }
    let rebuilt = format!("{}{}", leading, tokens.join(" "));
    let comment = if comment.is_empty() {
        String::new()
    } else {
        format!(" {comment}")
    };
    Ok(format!("{rebuilt}{comment}{ending}"))
}

fn write_kv(path: &str, edits: &[Edit], separator: &str, mode: u32, force: bool) -> Result<(), String> {
    let original = fs::read(path).unwrap_or_default();
    let before = hash_bytes(&original);
    let text = String::from_utf8(original.clone()).map_err(|_| "文件不是 UTF-8".to_string())?;
    let updated = edit_lines(&text, edits, separator);
    if updated.as_bytes() == original.as_slice() {
        return Ok(());
    }
    if !force {
        let current = fs::read(path).unwrap_or_default();
        if hash_bytes(&current) != before {
            return Err("文件在读取后被其他进程修改；确认覆盖请加 --force".to_string());
        }
    }
    write_atomic(path, &updated, mode)
}

fn edit_lines(text: &str, edits: &[Edit], separator: &str) -> String {
    let mut lines: Vec<String> = text.split_inclusive('\n').map(str::to_string).collect();
    if lines.is_empty() {
        lines.push(String::new());
    }
    let mut applied = BTreeSet::new();
    for edit in edits {
        let last = lines
            .iter()
            .enumerate()
            .filter_map(|(index, line)| {
                let body = line.trim_end_matches(['\r', '\n']);
                let trimmed = body.trim_start();
                if trimmed.is_empty() || trimmed.starts_with('#') {
                    return None;
                }
                let key = body.split('=').next().unwrap_or("").trim();
                if key == edit.key { Some(index) } else { None }
            })
            .last();
        if let Some(index) = last {
            let ending = if lines[index].ends_with("\r\n") {
                "\r\n"
            } else if lines[index].ends_with('\n') {
                "\n"
            } else {
                ""
            };
            match &edit.value {
                Some(value) => {
                    lines[index] = format!("{}{}{}{}", edit.key, separator, value, ending);
                }
                None => {
                    lines.remove(index);
                }
            }
            applied.insert(edit.key.clone());
        }
    }
    for edit in edits {
        if applied.contains(&edit.key) {
            continue;
        }
        let Some(value) = &edit.value else { continue; };
        if let Some(last) = lines.last_mut() {
            if !last.is_empty() && !last.ends_with('\n') {
                last.push('\n');
            }
        }
        lines.push(format!("{}{}{}\n", edit.key, separator, value));
    }
    lines.concat()
}

fn hash_bytes(bytes: &[u8]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish()
}

fn write_atomic(path: &str, text: &str, mode: u32) -> Result<(), String> {
    let target = Path::new(path);
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).map_err(|error| format!("创建目录失败：{error}"))?;
        #[cfg(unix)]
        if path.contains("/.config/") {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }
    }
    let tmp = format!("{path}.tmp");
    fs::write(&tmp, text).map_err(|error| format!("写临时文件失败：{error}"))?;
    if let Ok(file) = fs::File::open(&tmp) {
        let _ = file.sync_all();
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(mode));
    }
    if target.exists() {
        let _ = fs::copy(target, format!("{path}.bak"));
    }
    #[cfg(windows)]
    {
        let _ = fs::remove_file(target);
    }
    fs::rename(&tmp, target).map_err(|error| format!("原子替换失败：{error}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(target, fs::Permissions::from_mode(mode));
    }
    Ok(())
}

pub fn parse_ipv4(text: &str) -> Option<[u8; 4]> {
    let mut parts = text.split('.');
    let mut out = [0u8; 4];
    for slot in &mut out {
        let part = parts.next()?;
        if part.is_empty() || part.len() > 3 || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        *slot = part.parse::<u8>().ok()?;
    }
    if parts.next().is_some() { return None; }
    Some(out)
}

pub fn parse_cidr(text: &str) -> Option<([u8; 4], u8)> {
    let (addr, prefix) = text.split_once('/')?;
    let addr = parse_ipv4(addr)?;
    let prefix = prefix.parse::<u8>().ok()?;
    if prefix > 32 { return None; }
    Some((addr, prefix))
}

pub fn same_subnet(a: [u8; 4], b: [u8; 4], prefix: u8) -> bool {
    if prefix == 0 { return true; }
    let mask = if prefix >= 32 { u32::MAX } else { !((1u32 << (32 - prefix)) - 1) };
    let a = u32::from_be_bytes(a) & mask;
    let b = u32::from_be_bytes(b) & mask;
    a == b
}

pub fn suggest(key: &str) -> Vec<String> {
    let snapshot = load();
    let mut best: Vec<(usize, String)> = snapshot
        .list("")
        .into_iter()
        .map(|view| (distance(key, &view.key), view.key))
        .filter(|(distance, _)| *distance <= key.len().max(6) / 2 + 1)
        .collect();
    best.sort();
    best.into_iter().take(5).map(|(_, key)| key).collect()
}

fn distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut cur = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            let cost = if ca == cb { 0 } else { 1 };
            let value = (prev[j + 1] + 1).min(cur[j] + 1).min(prev[j] + cost);
            cur.push(value);
        }
        prev = cur;
    }
    prev[b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_parser_is_tolerant_and_keeps_comments() {
        let (entries, issues) = parse_env("x.conf", "# c\nA=1\nBAD LINE\nB = two words\n");
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].name, "A");
        assert_eq!(entries[1].value, " two words");
        assert_eq!(issues.len(), 1);
    }

    #[test]
    fn service_parser_reads_optional_fields() {
        let (entries, issues) = parse_services(
            "service.conf",
            "devmgr /System/bin/devmgr true - - - enabled true order 10\n",
        );
        assert!(issues.is_empty());
        assert_eq!(entries[0].name, "devmgr");
        assert!(entries[0].enabled);
        assert_eq!(entries[0].order, Some(10));
    }

    #[test]
    fn subnet_checks_prefix() {
        assert!(same_subnet([10, 0, 2, 15], [10, 0, 2, 2], 24));
        assert!(!same_subnet([10, 0, 2, 15], [10, 0, 3, 2], 24));
    }

    #[test]
    fn line_edit_preserves_comments_and_unknown_lines() {
        let text = "# c\nA=1\nKEEP=2\n";
        let out = edit_lines(
            text,
            &[Edit { key: "A".into(), value: Some("9".into()) }],
            "=",
        );
        assert_eq!(out, "# c\nA=9\nKEEP=2\n");
    }

    #[test]
    fn line_edit_appends_to_empty_file_without_blank_line() {
        let out = edit_lines(
            "",
            &[Edit { key: "A".into(), value: Some("1".into()) }],
            "=",
        );
        assert_eq!(out, "A=1\n");
    }

    #[test]
    fn line_edit_appends_and_deletes() {
        let out = edit_lines(
            "A=1\n",
            &[
                Edit { key: "B".into(), value: Some("2".into()) },
                Edit { key: "A".into(), value: None },
            ],
            "=",
        );
        assert_eq!(out, "B=2\n");
    }

    #[test]
    fn write_env_is_atomic_and_keeps_backup() {
        let dir = std::env::temp_dir().join(format!("libconfig-write-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("environment.conf");
        let path_s = path.to_string_lossy().to_string();
        fs::write(&path, "A=1\n").unwrap();
        write_env(
            &path_s,
            &[Edit { key: "A".into(), value: Some("2".into()) }],
            0o600,
            false,
        )
        .unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "A=2\n");
        assert!(dir.join("environment.conf.bak").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn service_edit_updates_keyword_and_keeps_comment() {
        let text = "# head\nlogin /System/bin/login true - - /dev/pts/0  # keep\n";
        let out = edit_service_text(text, "login", "enabled", Some("false")).unwrap();
        assert_eq!(
            out,
            "# head\nlogin /System/bin/login true - - /dev/pts/0 enabled false # keep\n"
        );
        let out = edit_service_text(&out, "login", "enabled", None).unwrap();
        assert_eq!(out, "# head\nlogin /System/bin/login true - - /dev/pts/0 # keep\n");
    }

    #[test]
    fn service_edit_updates_positional_field() {
        let out = edit_service_text("tty /System/bin/tty true\n", "tty", "pipefrom", Some("console")).unwrap();
        assert_eq!(out, "tty /System/bin/tty true console\n");
        let out = edit_service_text(&out, "tty", "pipefrom", None).unwrap();
        assert_eq!(out, "tty /System/bin/tty true -\n");
    }

    #[test]
    fn service_edit_pads_short_line_before_keyword() {
        let out = edit_service_text(
            "usbdrv /System/drivers/user/usbdrv true\n",
            "usbdrv",
            "enabled",
            Some("false"),
        )
        .unwrap();
        assert_eq!(out, "usbdrv /System/drivers/user/usbdrv true - - - enabled false\n");
        let (entries, issues) = parse_services("service.conf", &out);
        assert!(issues.is_empty());
        assert!(!entries[0].enabled);
        assert!(entries[0].bindclass.is_empty());
    }

    #[test]
    fn service_edit_rejects_unknown_service() {
        assert!(edit_service_text("a b c\n", "missing", "enabled", Some("false")).is_err());
    }

    #[test]
    fn net_value_validation_is_single_source() {
        assert!(validate_net_value("address", "10.0.2.15/24").is_ok());
        assert!(validate_net_value("address", "10.0.2.15").is_err());
        assert!(validate_net_value("mode", "static").is_ok());
        assert!(validate_net_value("mode", "dhcp").is_err());
        assert!(validate_net_value("dns", "1.1.1.1,8.8.8.8").is_ok());
        assert!(validate_net_value("dns", "nope").is_err());
    }

    #[test]
    fn network_config_uses_file_then_defaults() {
        let (entries, _) = parse_kv("network.conf", "# c\nmode=off\naddress=192.168.1.2/16\ngateway=\n");
        let config = network_from(&entries);
        assert_eq!(config.mode, "off");
        assert_eq!(config.address, "192.168.1.2/16");
        assert_eq!(config.gateway, "");
        assert_eq!(config.dns, "");

        let config = network_from(&[]);
        assert_eq!(config.mode, "static");
        assert_eq!(config.address, "10.0.2.15/24");
        assert_eq!(config.gateway, "10.0.2.2");
    }

    #[test]
    fn fpm_sources_parser_reads_stanzas() {
        let text = "[source \"local-packages\"]\ntype = local\npath = /Config/fpm/pkgcache\npriority = 100\nenabled = true\n\n[source \"remote\"]\ntype = https\nurl = https://example.invalid/index\nenabled = false\n";
        let sources = parse_fpm_sources(text);
        assert_eq!(sources.len(), 2);
        assert_eq!(sources[0].name, "local-packages");
        assert_eq!(sources[0].location, "/Config/fpm/pkgcache");
        assert!(sources[0].enabled);
        assert_eq!(sources[1].name, "remote");
        assert!(!sources[1].enabled);
    }

    #[test]
    fn json_helpers_tolerate_missing_keys() {
        assert_eq!(json_text("{\"active\": \"A\", \"pending\": null}", "active"), Some("A".to_string()));
        assert_eq!(json_text("{\"pending\": null}", "pending"), None);
        assert_eq!(json_text("", "active"), None);
        assert_eq!(json_number("{\"generation\": 12}", "generation"), Some(12));
        assert_eq!(json_number("{}", "generation"), None);
    }

    #[test]
    fn ui_values_validate() {
        assert!(validate_ui_value("language", "en").is_ok());
        assert!(validate_ui_value("language", "fr").is_err());
        assert!(validate_ui_value("color", "auto").is_ok());
        assert!(validate_ui_value("color", "yes").is_err());
        assert!(validate_ui_value("ascii", "true").is_ok());
    }

    #[test]
    fn prefix_matching_handles_trailing_dot() {
        assert!(matches_prefix("env.PATH", "env."));
        assert!(matches_prefix("env.PATH", "env"));
        assert!(matches_prefix("net.gateway", "net."));
        assert!(!matches_prefix("netfoo.bar", "net"));
    }

    #[test]
    fn cidr_parser_rejects_bad_input() {
        assert!(parse_cidr("10.0.2.15/24").is_some());
        assert!(parse_cidr("10.0.2.300/24").is_none());
        assert!(parse_cidr("10.0.2.15/33").is_none());
    }
}
