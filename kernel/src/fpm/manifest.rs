// kernel/src/fpm/manifest.rs — manifest 解析与字段校验（无 I/O）
//
// 只负责把已验证的 manifest JSON 变成结构化输入，并执行 fpm-format.md 的
// 字段规则（id/name/version/arch/ABI/permission_schema/files/checksums/
// permissions/commands/symlinks/dependencies）。文件树与签名由 integrity /
// trust 模块负责。
use crate::fpm::entry::{SOURCE_LOCAL, SOURCE_PREINSTALLED, SOURCE_REMOTE, TYPE_APP, TYPE_RUNTIME};
use crate::fpm::json::Json;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use sha2::{Digest, Sha256};

pub const MAX_BUNDLE_ID: usize = 255;
pub const MAX_NAME: usize = 63;
pub const MAX_PATH: usize = 4096;
pub const MAX_INSTALL_ROOT: usize = 63;

#[derive(Clone)]
pub struct CommandSpec {
    pub name: String,
    pub entry: String,
    pub permissions: Vec<String>,
}

#[derive(Clone)]
pub struct RuntimeRequirement {
    pub id: String,
    pub version: Option<String>,
}

#[derive(Clone)]
pub struct Manifest {
    pub name: String,
    pub bundle_id: String,
    pub version: (u16, u16, u16),
    pub type_: u8,
    pub system: bool,
    pub arch: String,
    pub min_kernel_abi: u16,
    pub permission_schema: u16,
    pub entry: Option<String>,
    pub install_root: Option<String>,
    pub files: Vec<String>,
    pub checksums: Vec<(String, [u8; 32])>,
    pub permissions: Vec<String>,
    pub commands: Vec<CommandSpec>,
    pub symlinks: Vec<(String, String)>,
    pub runtimes: Vec<RuntimeRequirement>,
    pub source_type: u8,
}

impl Manifest {
    /// 签名载荷：`manifest_hash(hex 文本) || Σ(path || 0x00 || file_hash[32])`，
    /// 文件按路径字典序排序。与 fpm-core `archive::signature_payload` 逐字节一致。
    pub fn signature_payload(&self, manifest_hash_hex: &str) -> Vec<u8> {
        let mut sorted: Vec<&(String, [u8; 32])> = self.checksums.iter().collect();
        sorted.sort_by(|a, b| a.0.as_str().cmp(b.0.as_str()));
        let mut message = manifest_hash_hex.as_bytes().to_vec();
        for (path, hash) in sorted {
            message.extend_from_slice(path.as_bytes());
            message.push(0);
            message.extend_from_slice(hash);
        }
        message
    }

    pub fn version_text(&self) -> String {
        format!("{}.{}.{}", self.version.0, self.version.1, self.version.2)
    }
}

pub fn sha256(bytes: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

/// 规范化文件树哈希：按路径排序后 `sha256(path || 0x00 || file_hash)`。
/// 与 fpm-core `archive::normalized_tree_hash` 一致（用于撤销/基线绑定）。
pub fn tree_hash(checksums: &[(String, [u8; 32])]) -> String {
    let mut sorted: Vec<&(String, [u8; 32])> = checksums.iter().collect();
    sorted.sort_by(|a, b| a.0.as_str().cmp(b.0.as_str()));
    let mut hasher = Sha256::new();
    for (path, hash) in sorted {
        hasher.update(path.as_bytes());
        hasher.update([0u8]);
        hasher.update(hash);
    }
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    hex_encode(&out)
}

pub fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

pub fn decode_hex(value: &str) -> Option<Vec<u8>> {
    let b = value.as_bytes();
    if b.len() % 2 != 0 {
        return None;
    }
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let hi = hex_digit(b[i])?;
        let lo = hex_digit(b[i + 1])?;
        out.push((hi << 4) | lo);
        i += 2;
    }
    Some(out)
}

fn hex_digit(v: u8) -> Option<u8> {
    match v {
        b'0'..=b'9' => Some(v - b'0'),
        b'a'..=b'f' => Some(v - b'a' + 10),
        b'A'..=b'F' => Some(v - b'A' + 10),
        _ => None,
    }
}

/// `sha256-<hex>` 或裸 hex → 32 字节。
pub fn decode_checksum(value: &str) -> Option<[u8; 32]> {
    let hex_value = value.strip_prefix("sha256-").unwrap_or(value);
    if hex_value.len() != 64 {
        return None;
    }
    let bytes = decode_hex(hex_value)?;
    let mut out = [0u8; 32];
    out.copy_from_slice(&bytes);
    Some(out)
}

pub fn parse_version(value: &str) -> Option<(u16, u16, u16)> {
    let mut parts = value.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

/// 宽松版本解析：`1` / `1.2` / `1.2.3`，缺省段补 0。
fn parse_version_partial(value: &str) -> Option<(u16, u16, u16)> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    let mut parts = value.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next().map(|v| v.parse().ok()).unwrap_or(Some(0))?;
    let patch = parts.next().map(|v| v.parse().ok()).unwrap_or(Some(0))?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

fn cmp_version(a: (u16, u16, u16), b: (u16, u16, u16)) -> core::cmp::Ordering {
    a.cmp(&b)
}

/// fpm-versioning.md 的约束语义：未显式给上界的范围把上界限制在同一 MAJOR。
pub fn version_matches(version: (u16, u16, u16), requirement: &str) -> bool {
    let requirement = requirement.trim();
    if requirement.is_empty() {
        return false;
    }
    let has_explicit_upper = requirement.contains('<') || requirement.contains(',');
    let mut comparators: Vec<&str> = if requirement.contains(',') {
        requirement.split(',').map(str::trim).filter(|p| !p.is_empty()).collect()
    } else {
        alloc::vec![requirement]
    };
    if comparators.is_empty() {
        return false;
    }
    // 自动 MAJOR 上界：bare / = / ^ / ~ / >= / > 都限制在同一 MAJOR。
    let mut auto_upper = None;
    if !has_explicit_upper {
        let first = comparators[0];
        let base = first
            .trim_start_matches(">=")
            .trim_start_matches("<=")
            .trim_start_matches('>')
            .trim_start_matches('<')
            .trim_start_matches('=')
            .trim_start_matches('^')
            .trim_start_matches('~');
        if let Some(parsed) = parse_version_partial(base) {
            auto_upper = Some((parsed.0.saturating_add(1), 0, 0));
        }
    }
    for raw in comparators.drain(..) {
        let (op, rest) = if let Some(v) = raw.strip_prefix(">=") {
            (">=", v)
        } else if let Some(v) = raw.strip_prefix("<=") {
            ("<=", v)
        } else if let Some(v) = raw.strip_prefix('>') {
            (">", v)
        } else if let Some(v) = raw.strip_prefix('<') {
            ("<", v)
        } else if let Some(v) = raw.strip_prefix('=') {
            ("=", v)
        } else if let Some(v) = raw.strip_prefix('^') {
            (">=", v)
        } else if let Some(v) = raw.strip_prefix('~') {
            (">=", v)
        } else {
            (">=", raw)
        };
        let Some(want) = parse_version_partial(rest) else {
            return false;
        };
        let ok = match op {
            ">=" => cmp_version(version, want) != core::cmp::Ordering::Less,
            ">" => cmp_version(version, want) == core::cmp::Ordering::Greater,
            "<=" => cmp_version(version, want) != core::cmp::Ordering::Greater,
            "<" => cmp_version(version, want) == core::cmp::Ordering::Less,
            "=" => cmp_version(version, want) == core::cmp::Ordering::Equal,
            _ => false,
        };
        if !ok {
            return false;
        }
    }
    if let Some(upper) = auto_upper {
        if cmp_version(version, upper) != core::cmp::Ordering::Less {
            return false;
        }
    }
    true
}

fn safe_relative(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && !path.starts_with("./")
        && path != "."
        && !path.contains("//")
        && !path.split('/').any(|part| part == ".." || part.is_empty())
        && !path.contains('\\')
        && path.len() <= MAX_PATH
}

fn safe_absolute(path: &str) -> bool {
    path.starts_with('/')
        && !path.contains("//")
        && !path.split('/').any(|part| part == "..")
        && !path.contains('\\')
        && path.len() <= MAX_PATH
}

fn valid_bundle_id(value: &str) -> bool {
    if value.is_empty() || value.len() > MAX_BUNDLE_ID || !value.contains('.') {
        return false;
    }
    value
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn valid_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_NAME
        && !value.bytes().any(|b| b < 0x20 || b == b'/' || b == b'\\')
}

fn valid_install_root(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_INSTALL_ROOT
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// 权限规则语法校验；返回规范化后的原字符串。
fn valid_permission(rule: &str) -> bool {
    let rule = rule.trim();
    if rule.is_empty() || rule == "spawn:legacy" {
        return false;
    }
    let fields: Vec<&str> = rule.split(':').collect();
    match fields.as_slice() {
        ["fs", "read", path] | ["fs", "write", path] => {
            let path = path.replace("$SELF", "com.forma.self");
            safe_absolute(&path)
        }
        ["display", ..] | ["network", ..] | ["device", ..] | ["process", ..] | ["ipc", ..] => {
            fields.len() >= 2
        }
        _ => false,
    }
}

/// 命令级权限必须是 bundle 级权限的子集。
fn permission_subset(child: &str, parent: &str) -> bool {
    let child_fields: Vec<&str> = child.split(':').collect();
    let parent_fields: Vec<&str> = parent.split(':').collect();
    match (child_fields.as_slice(), parent_fields.as_slice()) {
        (["fs", action, child_path], ["fs", parent_action, parent_path]) => {
            action == parent_action
                && (*parent_path == "/"
                    || child_path == parent_path
                    || child_path
                        .strip_prefix(parent_path)
                        .is_some_and(|rest| rest.starts_with('/')))
        }
        (a, b) => a == b,
    }
}

fn require_str<'a>(value: &'a Json, field: &'static str) -> Result<&'a str, &'static str> {
    value.get(field).and_then(Json::as_str).ok_or(field)
}

fn parse_checksums(value: Option<&Json>) -> Result<Vec<(String, [u8; 32])>, &'static str> {
    let object = value.and_then(Json::as_object).ok_or("checksums")?;
    let mut out = Vec::new();
    for (path, raw) in object {
        let text = raw.as_str().ok_or("checksums value")?;
        let hash = decode_checksum(text).ok_or("checksum format")?;
        out.push((path.clone(), hash));
    }
    Ok(out)
}

fn parse_string_list(value: Option<&Json>, field: &'static str) -> Result<Vec<String>, &'static str> {
    let array = value.and_then(Json::as_array).ok_or(field)?;
    let mut out = Vec::new();
    for item in array {
        out.push(String::from(item.as_str().ok_or(field)?));
    }
    Ok(out)
}

/// 解析并校验 manifest。`system_install` 表示走 install_system 路径。
pub fn parse(root: &Json, system_install: bool) -> Result<Manifest, &'static str> {
    let name = String::from(require_str(root, "name")?);
    if !valid_name(&name) {
        return Err("name");
    }
    let bundle_id = String::from(require_str(root, "id")?);
    if !valid_bundle_id(&bundle_id) {
        return Err("id");
    }
    let version = parse_version(require_str(root, "version")?).ok_or("version")?;
    let type_text = require_str(root, "type")?;
    let type_ = match type_text {
        "app" => TYPE_APP,
        "runtime" => TYPE_RUNTIME,
        _ => return Err("type"),
    };
    let system = root.get("system").and_then(Json::as_bool).unwrap_or(false);
    if system && type_ != TYPE_APP {
        return Err("system on non-app");
    }
    if system_install && !system {
        return Err("install_system requires system:true");
    }
    let arch = String::from(require_str(root, "arch")?);
    if arch != crate::fpm::TARGET_ARCH {
        return Err("arch");
    }
    let min_kernel_abi_raw = root
        .get("min_kernel_abi")
        .and_then(Json::as_u64)
        .ok_or("min_kernel_abi")?;
    if min_kernel_abi_raw > u16::MAX as u64 {
        return Err("min_kernel_abi");
    }
    let min_kernel_abi = min_kernel_abi_raw as u16;
    if min_kernel_abi > crate::fpm::KERNEL_ABI_VERSION
        || min_kernel_abi < crate::fpm::KERNEL_ABI_MIN_COMPAT
    {
        return Err("min_kernel_abi window");
    }
    let permission_schema = match root.get("permission_schema").and_then(Json::as_u64) {
        Some(schema) => {
            if type_ == TYPE_RUNTIME {
                return Err("runtime must not declare permission_schema");
            }
            if schema > crate::fpm::KERNEL_PERMISSION_SCHEMA as u64 {
                return Err("permission_schema");
            }
            schema as u16
        }
        None => {
            if type_ == TYPE_APP {
                return Err("permission_schema");
            }
            0
        }
    };

    let files = parse_string_list(root.get("files"), "files")?;
    if files.is_empty() {
        return Err("files empty");
    }
    if files.len() > 4096 {
        return Err("files too many");
    }
    let checksums = parse_checksums(root.get("checksums"))?;
    if checksums.len() != files.len() {
        return Err("checksums/files mismatch");
    }
    for file in &files {
        if !checksums.iter().any(|(path, _)| path == file) {
            return Err("checksums/files mismatch");
        }
    }

    let permissions = match root.get("permissions") {
        Some(value) => parse_string_list(Some(value), "permissions")?,
        None => Vec::new(),
    };
    for rule in &permissions {
        if !valid_permission(rule) {
            return Err("permission rule");
        }
    }

    let mut commands = Vec::new();
    if let Some(object) = root.get("commands").and_then(Json::as_object) {
        for (command_name, value) in object {
            let entry = String::from(require_str(value, "entry")?);
            if system {
                if !safe_absolute(&entry) {
                    return Err("command entry");
                }
            } else if !safe_relative(&entry) {
                return Err("command entry");
            }
            let command_permissions = match value.get("permissions") {
                Some(list) => parse_string_list(Some(list), "command permissions")?,
                None => Vec::new(),
            };
            for rule in &command_permissions {
                if !valid_permission(rule) {
                    return Err("command permission rule");
                }
                if !permissions.iter().any(|parent| permission_subset(rule, parent)) {
                    return Err("command permission escalation");
                }
            }
            commands.push(CommandSpec {
                name: String::from(command_name.as_str()),
                entry,
                permissions: command_permissions,
            });
        }
    }

    let entry = match root.get("entry").and_then(Json::as_str) {
        Some(value) => {
            if system {
                if !safe_absolute(value) {
                    return Err("entry");
                }
            } else if !safe_relative(value) {
                return Err("entry");
            }
            Some(String::from(value))
        }
        None => None,
    };
    if entry.is_some() && !commands.is_empty() {
        return Err("entry and commands are exclusive");
    }
    if entry.is_none() && commands.is_empty() {
        return Err("missing entry");
    }

    // files 只允许相对路径；system bundle 额外允许 entry/commands 的绝对路径。
    for file in &files {
        if safe_relative(file) {
            continue;
        }
        if system
            && safe_absolute(file)
            && (entry.as_deref() == Some(file.as_str())
                || commands.iter().any(|c| c.entry == *file))
        {
            continue;
        }
        return Err("file path");
    }

    let mut symlinks = Vec::new();
    if let Some(array) = root.get("symlinks").and_then(Json::as_array) {
        for item in array {
            let path = String::from(require_str(item, "path")?);
            let target = String::from(require_str(item, "target")?);
            if !safe_relative(&path)
                || !safe_relative(&target)
                || !files.iter().any(|file| file == &path)
            {
                return Err("symlink");
            }
            symlinks.push((path, target));
        }
    }

    let mut runtimes = Vec::new();
    if let Some(deps) = root.get("dependencies") {
        if let Some(array) = deps.get("runtimes").and_then(Json::as_array) {
            for item in array {
                let id = String::from(require_str(item, "id")?);
                if !valid_bundle_id(&id) {
                    return Err("runtime id");
                }
                let version = item
                    .get("version")
                    .and_then(Json::as_str)
                    .map(String::from);
                runtimes.push(RuntimeRequirement { id, version });
            }
        }
    }

    let install_root = root
        .get("install_root")
        .and_then(Json::as_str)
        .map(String::from);
    if let Some(root_name) = &install_root {
        if !system || !valid_install_root(root_name) {
            return Err("install_root");
        }
    }
    if system {
        let effective_root = install_root.as_deref().unwrap_or(name.as_str());
        if !valid_install_root(effective_root) {
            return Err("install_root");
        }
    }

    let source_type = match root
        .get("source")
        .and_then(|source| source.get("type"))
        .and_then(Json::as_str)
    {
        Some("remote") => SOURCE_REMOTE,
        Some("local") => SOURCE_LOCAL,
        _ => SOURCE_PREINSTALLED,
    };

    Ok(Manifest {
        name,
        bundle_id,
        version,
        type_,
        system,
        arch,
        min_kernel_abi,
        permission_schema,
        entry,
        install_root,
        files,
        checksums,
        permissions,
        commands,
        symlinks,
        runtimes,
        source_type,
    })
}
