use serde::{Deserialize, Serialize};
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use semver::{Version, VersionReq};
use sha2::{Digest, Sha256};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use time::{format_description::well_known::Rfc3339, OffsetDateTime};

/// 逐级创建目录（不依赖 `fs::create_dir_all`，后者在 FormaOS 上对嵌套路径表现异常）。
pub fn ensure_dir(path: impl AsRef<Path>) -> io::Result<()> {
    use std::path::Component;
    let path = path.as_ref();
    let mut current = PathBuf::new();
    for component in path.components() {
        current.push(component);
        match component {
            Component::Prefix(_) | Component::RootDir => continue,
            _ => {}
        }
        match fs::create_dir(&current) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

pub mod archive;
pub mod source;
pub mod trust;
pub mod deps;
pub mod transaction;
pub mod desc;
pub mod container;
pub mod registry;
pub mod kernel;
pub mod lifecycle;
pub mod delta;
pub mod plan;
pub mod audit;
pub mod resolver;
pub mod selfcheck;
pub mod probe;

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq, Clone)]
#[serde(rename_all = "lowercase")]
pub enum BundleType {
    App,
    Runtime,
}

#[derive(Debug, Default, Deserialize, Serialize, Clone)]
pub struct Manifest {
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub bundle_type: BundleType,
    #[serde(default)] pub system: bool,
    pub version: String,
    pub arch: String,
    #[serde(default)] pub min_kernel_abi: Option<u16>,
    #[serde(default)] pub permission_schema: Option<u16>,
    #[serde(default)] pub author: Option<String>,
    #[serde(default)] pub description: Option<String>,
    #[serde(default)] pub icon: Option<String>,
    #[serde(default)] pub categories: Vec<String>,
    #[serde(default)] pub entry: Option<String>,
    #[serde(default)] pub cwd_mode: Option<String>,
    #[serde(default)] pub exports: Option<RuntimeExports>,
    #[serde(default)] pub install_root: Option<String>,
    #[serde(default)] pub commands: Option<std::collections::BTreeMap<String, SystemCommand>>,
    #[serde(default)] pub default_user: Option<String>,
    #[serde(default)] pub privileged: bool,
    #[serde(default)] pub spawnable: bool,
    #[serde(default)] pub spawn_from: Vec<String>,
    #[serde(default)] pub signal_from: Vec<String>,
    #[serde(default)] pub critical_service: bool,
    #[serde(default)] pub service: Option<ServiceBlock>,
    #[serde(default)] pub files: Vec<String>,
    #[serde(default)] pub symlinks: Vec<Symlink>,
    #[serde(default)] pub checksums: std::collections::BTreeMap<String, String>,
    #[serde(default)] pub dependencies: Dependencies,
    #[serde(default)] pub permissions: Vec<String>,
    #[serde(default)] pub integrity: Option<Integrity>,
    #[serde(default)] pub signature: Option<ManifestSignature>,
    #[serde(default)] pub source: Option<ManifestSource>,
}

impl Default for BundleType { fn default() -> Self { BundleType::App } }

#[derive(Debug, Default, Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct RuntimeExports { pub host: String, #[serde(default)] pub host_libs: Option<String>, #[serde(default)] pub abi: Option<RuntimeAbi> }

#[derive(Debug, Default, Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct RuntimeAbi { #[serde(default)] pub version: Option<String>, #[serde(default)] pub abi: Option<u32> }

#[derive(Debug, Default, Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct SystemCommand { pub entry: String, #[serde(default)] pub permissions: Vec<String>, #[serde(default)] pub spawnable: Option<bool>, #[serde(default)] pub spawn_from: Vec<String>, #[serde(default)] pub signal_from: Vec<String> }

#[derive(Debug, Default, Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Integrity { pub manifest_hash: String, #[serde(default)] pub files: Vec<String> }

#[derive(Debug, Default, Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct ManifestSignature { pub key_id: String, pub epoch: u64, pub sig: String }

#[derive(Debug, Default, Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Symlink { pub path: String, pub target: String }

#[derive(Debug, Default, Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct ServiceBlock {
    #[serde(rename = "type")] pub service_type: String,
    #[serde(default)] pub ready_timeout: Option<u16>,
    #[serde(default)] pub restart: Option<String>,
    #[serde(default)] pub restart_delay: Option<u16>,
    #[serde(default)] pub max_restarts: Option<u16>,
    #[serde(default)] pub restart_window: Option<u16>,
    #[serde(default)] pub notify_endpoint: Option<String>,
    #[serde(default)] pub dependencies: Vec<String>,
    #[serde(default)] pub environment: std::collections::BTreeMap<String, String>,
    #[serde(default)] pub cwd_mode: Option<String>,
    #[serde(default)] pub user: Option<String>,
    #[serde(default)] pub upgrade_strategy: Option<String>,
    #[serde(default)] pub autostart_install: Option<bool>,
    #[serde(default)] pub stop_timeout: Option<u16>,
}

#[derive(Debug, Default, Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Dependencies { #[serde(default)] pub system_libs: Vec<SystemLibDependency>, #[serde(default)] pub runtimes: Vec<RuntimeDependency> }

#[derive(Debug, Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct RuntimeDependency { pub id: String, pub version: String, #[serde(default)] pub optional: bool, #[serde(default)] pub features: Vec<String> }

#[derive(Debug, Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct SystemLibDependency { pub id: String, pub version: String }

#[derive(Debug, Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct ManifestSource { #[serde(rename = "type")] pub source_type: String, #[serde(default)] pub url: String }

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawManifest {
    id: Option<String>, name: Option<String>,
    #[serde(rename = "type")] bundle_type: Option<BundleType>,
    #[serde(default)] system: bool,
    version: Option<String>, arch: Option<String>,
    #[serde(default)] min_kernel_abi: Option<u16>,
    #[serde(default)] permission_schema: Option<u16>,
    #[serde(default)] author: Option<String>,
    #[serde(default)] description: Option<String>,
    #[serde(default)] icon: Option<String>,
    #[serde(default)] categories: Vec<String>,
    #[serde(default)] entry: Option<String>,
    #[serde(default)] cwd_mode: Option<String>,
    #[serde(default)] exports: Option<RuntimeExports>,
    #[serde(default)] install_root: Option<String>,
    #[serde(default)] commands: Option<std::collections::BTreeMap<String, SystemCommand>>,
    #[serde(default)] default_user: Option<String>,
    #[serde(default)] privileged: bool,
    #[serde(default)] spawnable: bool,
    #[serde(default)] spawn_from: Vec<String>,
    #[serde(default)] signal_from: Vec<String>,
    #[serde(default)] critical_service: bool,
    #[serde(default)] service: Option<ServiceBlock>,
    #[serde(default)] files: Vec<String>,
    #[serde(default)] symlinks: Vec<Symlink>,
    #[serde(default)] checksums: std::collections::BTreeMap<String, String>,
    #[serde(default)] dependencies: Dependencies,
    #[serde(default)] permissions: Vec<String>,
    #[serde(default)] integrity: Option<Integrity>,
    #[serde(default)] signature: Option<ManifestSignature>,
    #[serde(default)] source: Option<ManifestSource>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SourceIndex {
    pub repository_id: String,
    pub generation: u64,
    pub issued_at: String,
    pub expires_at: String,
    pub packages: Vec<PackageRecord>,
}

#[derive(Debug, Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct PackageRecord {
    pub bundle_id: String,
    #[serde(rename = "type")]
    pub bundle_type: BundleType,
    pub version: String,
    pub arch: String,
    pub sha256: String,
    #[serde(default)] pub manifest_hash: Option<String>,
    #[serde(default)] pub channel: Option<String>,
}

pub fn validate_manifest(manifest: &Manifest) -> Vec<String> {
    let mut errors = Vec::new();
    if !valid_id(&manifest.id) {
        errors.push("id must be 1-255 ASCII bytes matching [A-Za-z0-9][A-Za-z0-9.-]*".into());
    }
    if manifest.name.is_empty() || manifest.name.len() > 63 {
        errors.push("name must be 1-63 UTF-8 bytes".into());
    }
    if !valid_version(&manifest.version) {
        errors.push("version must be semantic major.minor.patch".into());
    }
    if !valid_arch(&manifest.arch) {
        errors.push("arch must be a normalized architecture name".into());
    }
    match manifest.bundle_type {
        BundleType::App => {
            if manifest.min_kernel_abi.is_none() { errors.push("app manifests require min_kernel_abi".into()); }
            if manifest.permission_schema.is_none() { errors.push("app manifests require permission_schema".into()); }
            if manifest.system {
                let root = manifest.install_root.as_deref().unwrap_or(&manifest.name);
                if !valid_install_root(root) { errors.push("install_root must be a single ASCII Apps/system directory name".into()); }
                match (&manifest.entry, &manifest.commands) {
                    (Some(_), Some(_)) => errors.push("system entry and commands are mutually exclusive".into()),
                    (Some(entry), None) if valid_system_entry(entry, root) => {},
                    (Some(_), None) => errors.push("system entry must be under /Apps/system/install_root".into()),
                    (None, Some(commands)) if !commands.is_empty() => for (name, command) in commands {
                        if !valid_command_name(name) || !valid_system_entry(&command.entry, root) { errors.push("system command name or entry is invalid".into()); }
                    },
                    _ => errors.push("system manifests require entry or commands".into()),
                }
            } else {
                validate_relative_required("entry", manifest.entry.as_deref(), &mut errors);
            }
        }
        BundleType::Runtime => {
            if manifest.min_kernel_abi.is_none() { errors.push("runtime manifests require min_kernel_abi".into()); }
            validate_relative_required("entry", manifest.entry.as_deref(), &mut errors);
            let Some(exports) = &manifest.exports else { errors.push("runtime manifests require exports.host".into()); return errors; };
            if !valid_package_path(&exports.host) { errors.push("exports.host is unsafe".into()); }
            if exports.host_libs.as_deref().is_some_and(|path| !valid_package_path(path)) { errors.push("exports.host_libs is unsafe".into()); }
            if manifest.system { errors.push("runtime cannot declare system: true".into()); }
        }
    }
    if matches!(manifest.bundle_type, BundleType::App) && manifest.permissions.is_empty() { errors.push("app and system manifests require permissions".into()); }
    let mut listed = std::collections::BTreeSet::new();
    for file in &manifest.files { if !valid_package_path(file) || file == "manifest.json" || !listed.insert(file) { errors.push("files contains an unsafe or duplicate path".into()); } }
    if manifest.files.is_empty() { errors.push("files is required and cannot be empty".into()); }
    if manifest.checksums.len() != listed.len() || !listed.iter().all(|path| manifest.checksums.get(path.as_str()).is_some_and(|hash| valid_sha256(hash))) { errors.push("checksums must exactly cover files with sha256-<hex> values".into()); }
    for permission in &manifest.permissions { if !valid_permission(permission) { errors.push("permission has invalid syntax or unsafe target".into()); } }
    if manifest.privileged && !manifest.system { errors.push("privileged is only allowed on system: true app manifests".into()); }
    if manifest.critical_service && !manifest.system { errors.push("critical_service is only allowed on system: true app manifests".into()); }
    if manifest.install_root.is_some() && !manifest.system { errors.push("install_root is only allowed on system: true app manifests".into()); }
    if let Some(cwd_mode) = &manifest.cwd_mode { if !matches!(cwd_mode.as_str(), "inherit" | "bundle" | "home") { errors.push("cwd_mode must be inherit, bundle, or home".into()); } }
    if let Some(commands) = &manifest.commands {
        for (name, command) in commands {
            for permission in &command.permissions { if !valid_permission(permission) { errors.push(format!("command {name} has an invalid permission")); } }
        }
    }
    for target in manifest.spawn_from.iter().chain(manifest.signal_from.iter()) { if !valid_id(target) { errors.push("spawn_from/signal_from must reference a valid bundle id".into()); } }
    if let Some(service) = &manifest.service {
        if !matches!(service.service_type.as_str(), "simple" | "forking" | "notify" | "oneshot") { errors.push("service.type must be simple, forking, notify, or oneshot".into()); }
        if service.service_type == "notify" && service.notify_endpoint.is_none() { errors.push("notify services require service.notify_endpoint".into()); }
        if let Some(endpoint) = &service.notify_endpoint { if endpoint != "bundle:com.forma.sysmgr" { errors.push("service.notify_endpoint must target bundle:com.forma.sysmgr".into()); } }
        if service.restart.as_deref().is_some_and(|value| !matches!(value, "never" | "on-failure" | "always")) { errors.push("service.restart must be never, on-failure, or always".into()); }
        if service.service_type == "oneshot" && service.restart.as_deref().is_some_and(|value| value != "never") { errors.push("oneshot services only allow restart=never".into()); }
        if service.service_type != "notify" && service.notify_endpoint.is_some() { errors.push("service.notify_endpoint is only valid for notify services".into()); }
        if service.upgrade_strategy.as_deref().is_some_and(|value| !matches!(value, "restart" | "roll")) { errors.push("service.upgrade_strategy must be restart or roll".into()); }
        if service.user.as_deref() == Some("root") { errors.push("service.user must not target root uid (0)".into()); }
        for dependency in &service.dependencies { if !valid_id(dependency) { errors.push("service.dependencies must reference valid bundle ids".into()); } }
    }
    for link in &manifest.symlinks {
        if !valid_package_path(&link.path) || !valid_package_path(&link.target) || !manifest.files.iter().any(|file| file == &link.path) { errors.push("symlink path must be a safe relative path listed in files".into()); }
    }
    if manifest.source.as_ref().is_some_and(|source| !matches!(source.source_type.as_str(), "local" | "remote" | "preinstalled")) { errors.push("source.type is invalid".into()); }
    for dependency in &manifest.dependencies.runtimes {
        if !valid_id(&dependency.id) || semver::VersionReq::parse(&dependency.version).is_err() { errors.push("runtime dependency requires a valid id and semver range".into()); }
        if dependency.features.iter().any(|feature| feature.is_empty() || !feature.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))) { errors.push("runtime dependency feature is invalid".into()); }
    }
    for dependency in &manifest.dependencies.system_libs {
        if !valid_id(&dependency.id) || semver::VersionReq::parse(&dependency.version).is_err() { errors.push("system library dependency requires a valid id and semver range".into()); }
    }
    errors
}

pub fn parse_manifest(json: &str) -> Result<Manifest, Vec<String>> {
    let raw: RawManifest = serde_json::from_str(json).map_err(|e| vec![format!("invalid manifest JSON: {e}")])?;
    let mut errors = Vec::new();
    if raw.id.is_none() { errors.push("id is required".into()); }
    if raw.name.is_none() { errors.push("name is required".into()); }
    if raw.bundle_type.is_none() { errors.push("type is required".into()); }
    if raw.version.is_none() { errors.push("version is required".into()); }
    if raw.arch.is_none() { errors.push("arch is required".into()); }
    let manifest = Manifest {
        id: raw.id.unwrap_or_default(),
        name: raw.name.unwrap_or_default(),
        bundle_type: raw.bundle_type.unwrap_or_default(),
        system: raw.system,
        version: raw.version.unwrap_or_default(),
        arch: raw.arch.unwrap_or_default(),
        min_kernel_abi: raw.min_kernel_abi,
        permission_schema: raw.permission_schema,
        author: raw.author,
        description: raw.description,
        icon: raw.icon,
        categories: raw.categories,
        entry: raw.entry,
        cwd_mode: raw.cwd_mode,
        exports: raw.exports,
        install_root: raw.install_root,
        commands: raw.commands,
        default_user: raw.default_user,
        privileged: raw.privileged,
        spawnable: raw.spawnable,
        spawn_from: raw.spawn_from,
        signal_from: raw.signal_from,
        critical_service: raw.critical_service,
        service: raw.service,
        files: raw.files,
        symlinks: raw.symlinks,
        checksums: raw.checksums,
        dependencies: raw.dependencies,
        permissions: raw.permissions,
        integrity: raw.integrity,
        signature: raw.signature,
        source: raw.source,
    };
    errors.extend(validate_manifest(&manifest));
    if errors.is_empty() { Ok(manifest) } else { Err(errors) }
}

pub fn canonical_json(value: &serde_json::Value) -> Vec<u8> {
    fn normalize(value: &serde_json::Value) -> serde_json::Value {
        match value { serde_json::Value::Object(map) => { let mut sorted = serde_json::Map::new(); for (key, value) in map { sorted.insert(key.clone(), normalize(value)); } serde_json::Value::Object(sorted) }, serde_json::Value::Array(values) => serde_json::Value::Array(values.iter().map(normalize).collect()), value => value.clone() }
    }
    serde_json::to_vec(&normalize(value)).expect("JSON value serialization cannot fail")
}

pub fn valid_package_path(path: &str) -> bool {
    !path.is_empty() && !path.starts_with('/') && !path.contains('\\') && path.split('/').all(|part| !part.is_empty() && part != "." && part != "..")
}

pub fn refresh_local_index(source_dir: &Path, cache_dir: &Path, previous_generation: u64) -> io::Result<SourceIndex> {
    let index: SourceIndex = serde_json::from_str(&fs::read_to_string(source_dir.join("index.json"))?)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    validate_source_index(&index)?;
    let cached_generation = fs::read_to_string(cache_dir.join("index.json")).ok().and_then(|text| serde_json::from_str::<SourceIndex>(&text).ok().map(|cached| cached.generation)).unwrap_or(0);
    if index.generation <= previous_generation.max(cached_generation) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "stale index generation"));
    }
    if !index_is_fresh(&index, OffsetDateTime::now_utc(), 30 * 24 * 60 * 60) { return Err(io::Error::new(io::ErrorKind::InvalidData, "expired or excessively stale index")); }
    crate::ensure_dir(cache_dir)?;
    let temporary = cache_dir.join(format!(".index.{}.tmp", std::process::id()));
    let target = cache_dir.join("index.json");
    let encoded = canonical_json(&serde_json::to_value(&index).map_err(io::Error::other)?);
    fs::write(&temporary, encoded)?;
    fs::rename(temporary, target)?;
    Ok(index)
}

pub fn validate_source_index(index: &SourceIndex) -> io::Result<()> {
    if index.repository_id.is_empty() || index.repository_id.len() > 255 || index.packages.iter().any(|package| !valid_id(&package.bundle_id) || !valid_version(&package.version) || !valid_arch(&package.arch) || package.sha256.len() != 64 || !package.sha256.bytes().all(|byte| byte.is_ascii_hexdigit()) || package.manifest_hash.as_deref().is_some_and(|hash| hash.len() != 64 || !hash.bytes().all(|byte| byte.is_ascii_hexdigit()))) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid source index package record"));
    }
    Ok(())
}

pub fn index_is_fresh(index: &SourceIndex, now: OffsetDateTime, max_stale_seconds: i64) -> bool {
    let issued = OffsetDateTime::parse(&index.issued_at, &Rfc3339).ok();
    let expires = OffsetDateTime::parse(&index.expires_at, &Rfc3339).ok();
    match (issued, expires) {
        (Some(issued), Some(expires)) => expires > now && now - issued <= time::Duration::seconds(max_stale_seconds),
        _ => false,
    }
}

/// 依赖范围匹配，按 fpm-versioning.md：未显式写出更高 MAJOR 上界的范围自动限制在同一 MAJOR 内。
/// `>=8.0` 只接受 8.x（不跨到 9.0）；`^1.0`、`1.0`、`~1.2` 同理；`>=1.0,<2.0` 为显式组合范围，原样解析。
pub fn version_satisfies(version: &str, requirement: &str) -> Result<bool, semver::Error> {
    let value = Version::parse(version)?;
    Ok(requirement_matches(&value, requirement))
}

pub fn requirement_matches(value: &Version, requirement: &str) -> bool {
    let requirement = requirement.trim();
    if let Some(exact) = requirement.strip_prefix('=') {
        return Version::parse(exact).is_ok_and(|wanted| wanted == *value);
    }
    let effective = if requirement.contains('<') || requirement.contains(',') {
        requirement.to_string()
    } else {
        match first_major(requirement) {
            Some(major) => format!("{requirement},<{}.0", major.saturating_add(1)),
            None => requirement.to_string(),
        }
    };
    VersionReq::parse(&effective).is_ok_and(|req| req.matches(value))
}

fn first_major(requirement: &str) -> Option<u64> {
    let start = requirement.find(|c: char| c.is_ascii_digit())?;
    requirement[start..].chars().take_while(|c| c.is_ascii_digit()).collect::<String>().parse().ok()
}

pub fn sha256_file(path: &Path) -> io::Result<[u8; 32]> {
    let bytes = fs::read(path)?;
    let digest = Sha256::digest(bytes);
    let mut result = [0; 32];
    result.copy_from_slice(&digest);
    Ok(result)
}

pub fn verify_ed25519(public_key: &[u8; 32], message: &[u8], signature: &[u8; 64]) -> bool {
    VerifyingKey::from_bytes(public_key)
        .ok()
        .map(|key| key.verify(message, &Signature::from_bytes(signature)).is_ok())
        .unwrap_or(false)
}

pub fn select_package<'a>(packages: &'a [PackageRecord], bundle_id: &str, arch: &str, requirement: &str) -> Option<&'a PackageRecord> {
    packages.iter()
        .filter(|package| package.bundle_id == bundle_id && package.arch == arch)
        .filter_map(|package| Version::parse(&package.version).ok().map(|version| (version, package)))
        .filter(|(version, _)| requirement_matches(version, requirement))
        .max_by(|(left, _), (right, _)| left.cmp(right))
        .map(|(_, package)| package)
}

pub fn valid_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 255
        && bytes[0].is_ascii_alphanumeric()
        && bytes.iter().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-'))
}

fn validate_relative_required(name: &str, value: Option<&str>, errors: &mut Vec<String>) { if !value.is_some_and(valid_package_path) { errors.push(format!("{name} must be a safe relative package path")); } }
fn valid_install_root(value: &str) -> bool { !value.is_empty() && value.len() <= 63 && value.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-')) }
fn valid_command_name(value: &str) -> bool { valid_install_root(value) }
fn valid_system_entry(entry: &str, root: &str) -> bool { entry.starts_with(&format!("/Apps/system/{root}/")) && valid_package_path(entry.trim_start_matches('/')) }
pub fn valid_sha256(value: &str) -> bool { value.strip_prefix("sha256-").is_some_and(|hash| hash.len() == 64 && hash.bytes().all(|byte| byte.is_ascii_hexdigit())) }
fn valid_permission(value: &str) -> bool {
    if value.contains('\\') || value.split(':').any(str::is_empty) { return false; }
    let fields: Vec<_> = value.split(':').collect();
    match fields.as_slice() {
        ["display"] => true,
        ["input", "keyboard" | "mouse"] => true,
        ["fs", "read" | "write", path] => path.starts_with('/') && !path.contains("/../") && !path.ends_with("/..") && !path.contains("//"),
        ["process", "spawn" | "signal", target] => *target == "self" || *target == "same-user" || valid_id(target),
        ["ipc", "connect" | "listen", target] => target.strip_prefix("bundle:").is_some_and(valid_id) || target.strip_prefix("user:").is_some_and(|uid| !uid.is_empty() && uid.bytes().all(|b| b.is_ascii_digit())),
        ["device", "read" | "write", path] => path.starts_with("/dev/") && valid_package_path(path.trim_start_matches('/')),
        ["network", "connect" | "listen", target] => target.starts_with("tcp://") || target.starts_with("udp://"),
        _ => false,
    }
}

fn valid_arch(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 32
        && value.bytes().all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'-'))
}

fn valid_version(value: &str) -> bool { Version::parse(value).is_ok() }

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};
    use std::time::{SystemTime, UNIX_EPOCH};

    fn app() -> Manifest {
        Manifest { id: "org.forma.editor".into(), name: "Forma Editor".into(), bundle_type: BundleType::App, system: false, version: "1.2.3".into(), arch: "x86_64".into(), min_kernel_abi: Some(1), permission_schema: Some(1), entry: Some("bin/editor".into()), files: vec!["bin/editor".into()], checksums: [("bin/editor".into(), "sha256-0000000000000000000000000000000000000000000000000000000000000000".into())].into_iter().collect(), dependencies: Dependencies::default(), permissions: vec!["fs:read:/Home/$SELF".into()], source: None, ..Manifest::default() }
    }

    #[test]
    fn validates_complete_manifest() { assert!(validate_manifest(&app()).is_empty()); }

    #[test]
    fn validates_system_true_app_with_install_root() {
        let mut value = app();
        value.system = true;
        value.install_root = Some("coreutils".into());
        value.entry = None;
        value.commands = Some([("ls".to_string(), SystemCommand { entry: "/Apps/system/coreutils/ls".into(), permissions: Vec::new(), spawnable: None, spawn_from: Vec::new(), signal_from: Vec::new() })].into_iter().collect());
        value.files = vec!["ls".into()];
        value.checksums = [("ls".into(), "sha256-0000000000000000000000000000000000000000000000000000000000000000".into())].into_iter().collect();
        value.permissions = vec!["fs:read:/".into()];
        assert!(validate_manifest(&value).is_empty(), "{:?}", validate_manifest(&value));
    }

    #[test]
    fn rejects_runtime_with_system_flag() {
        let mut value = app();
        value.bundle_type = BundleType::Runtime;
        value.system = true;
        value.exports = Some(RuntimeExports { host: "bin/rt".into(), host_libs: None, abi: None });
        assert!(validate_manifest(&value).iter().any(|e| e.contains("runtime cannot declare system")));
    }

    #[test]
    fn requires_min_kernel_abi_and_permission_schema() {
        let mut value = app();
        value.min_kernel_abi = None;
        assert!(validate_manifest(&value).iter().any(|e| e.contains("min_kernel_abi")));
        value.min_kernel_abi = Some(1);
        value.permission_schema = None;
        assert!(validate_manifest(&value).iter().any(|e| e.contains("permission_schema")));
    }

    #[test]
    fn rejects_privileged_on_non_system_app() {
        let mut value = app();
        value.privileged = true;
        assert!(validate_manifest(&value).iter().any(|e| e.contains("privileged is only allowed")));
    }

    #[test]
    fn validates_service_block_constraints() {
        let mut value = app();
        value.service = Some(ServiceBlock { service_type: "notify".into(), notify_endpoint: Some("bundle:com.forma.sysmgr".into()), ..ServiceBlock::default() });
        assert!(validate_manifest(&value).is_empty());
        value.service = Some(ServiceBlock { service_type: "notify".into(), notify_endpoint: None, ..ServiceBlock::default() });
        assert!(validate_manifest(&value).iter().any(|e| e.contains("notify_endpoint")));
        value.service = Some(ServiceBlock { service_type: "oneshot".into(), restart: Some("always".into()), ..ServiceBlock::default() });
        assert!(validate_manifest(&value).iter().any(|e| e.contains("oneshot")));
    }

    #[test]
    fn validates_symlink_path_membership() {
        let mut value = app();
        value.symlinks = vec![Symlink { path: "bin/editor".into(), target: "bin/editor.real".into() }];
        assert!(validate_manifest(&value).is_empty());
        value.symlinks = vec![Symlink { path: "outside".into(), target: "bin/editor".into() }];
        assert!(validate_manifest(&value).iter().any(|e| e.contains("symlink")));
    }

    #[test]
    fn rejects_missing_app_entry() { let mut value = app(); value.entry = None; assert!(!validate_manifest(&value).is_empty()); }

    #[test]
    fn refreshes_monotonic_index_atomically() {
        let root = std::env::temp_dir().join(format!("fpm-host-{}", SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        let source = root.join("source"); let cache = root.join("cache"); crate::ensure_dir(&source).unwrap();
        let now = OffsetDateTime::now_utc();
        let issued = (now - time::Duration::hours(1)).format(&Rfc3339).unwrap();
        let expires = (now + time::Duration::days(7)).format(&Rfc3339).unwrap();
        fs::write(source.join("index.json"), format!(r#"{{"repository_id":"local","generation":2,"issued_at":"{issued}","expires_at":"{expires}","packages":[]}}"#)).unwrap();
        refresh_local_index(&source, &cache, 1).unwrap();
        assert!(cache.join("index.json").exists());
        assert!(refresh_local_index(&source, &cache, 2).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn matches_caret_version_ranges() {
        assert!(version_satisfies("1.4.2", "^1.0").unwrap());
        assert!(!version_satisfies("2.0.0", "^1.0").unwrap());
    }

    #[test]
    fn caps_unbounded_ranges_at_same_major() {
        // fpm-versioning.md：`>=8.0` 只接受 8.x，不跨 MAJOR。
        assert!(version_satisfies("8.1.0", ">=8.0").unwrap());
        assert!(!version_satisfies("9.0.0", ">=8.0").unwrap());
        assert!(version_satisfies("1.5.0", "1.0").unwrap());
        assert!(!version_satisfies("2.0.0", "1.0").unwrap());
        // 显式组合范围不受自动上界影响。
        assert!(version_satisfies("3.0.0", ">=1.0,<4.0").unwrap());
        assert!(!version_satisfies("3.0.0", ">=1.0,<2.0").unwrap());
        // 精确版本。
        assert!(version_satisfies("3.12.0", "=3.12.0").unwrap());
        assert!(!version_satisfies("3.12.1", "=3.12.0").unwrap());
    }

    #[test]
    fn hashes_a_file() {
        let path = std::env::temp_dir().join("fpm-host-hash-test");
        fs::write(&path, b"forma").unwrap();
        assert_eq!(hex::encode(sha256_file(&path).unwrap()), "a2a78ada26ac2cbf1e86e768f348ef4c4d23697d6d44d652b81dba6c03cfed5a");
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn verifies_ed25519_signature() {
        let signing_key = SigningKey::from_bytes(&[7; 32]);
        let message = b"forma package";
        let signature = signing_key.sign(message);
        assert!(verify_ed25519(&signing_key.verifying_key().to_bytes(), message, &signature.to_bytes()));
        assert!(!verify_ed25519(&signing_key.verifying_key().to_bytes(), b"tampered", &signature.to_bytes()));
    }

    #[test]
    fn selects_highest_compatible_package() {
        let packages = vec![
            PackageRecord { bundle_id: "org.forma.editor".into(), bundle_type: BundleType::App, version: "1.1.0".into(), arch: "x86_64".into(), sha256: "a".into(), manifest_hash: None, channel: None },
            PackageRecord { bundle_id: "org.forma.editor".into(), bundle_type: BundleType::App, version: "1.4.0".into(), arch: "x86_64".into(), sha256: "b".into(), manifest_hash: None, channel: None },
            PackageRecord { bundle_id: "org.forma.editor".into(), bundle_type: BundleType::App, version: "2.0.0".into(), arch: "x86_64".into(), sha256: "c".into(), manifest_hash: None, channel: None },
        ];
        assert_eq!(select_package(&packages, "org.forma.editor", "x86_64", "^1.0").unwrap().version, "1.4.0");
        assert!(select_package(&packages, "org.forma.editor", "aarch64", "^1.0").is_none());
    }

    #[test]
    fn parses_sources_conf_stanzas() {
        let text = "[source \"official\"]\ntype = remote\nurl = https://packages.forma.org/v1/\npriority = 10\nchannel = stable\narch = x86_64\nenabled = true\n";
        let sources = source::parse_sources_conf(text).unwrap();
        assert_eq!(sources[0].name, "official");
        assert_eq!(sources[0].priority, 10);
        assert_eq!(sources[0].arch, "x86_64");
    }

    #[test]
    fn rejects_expired_or_stale_indexes() {
        let index = SourceIndex { repository_id: "local".into(), generation: 1, issued_at: "2026-01-01T00:00:00Z".into(), expires_at: "2026-01-08T00:00:00Z".into(), packages: vec![] };
        let now = OffsetDateTime::parse("2026-01-03T00:00:00Z", &Rfc3339).unwrap();
        assert!(index_is_fresh(&index, now, 7 * 24 * 3600));
        assert!(!index_is_fresh(&index, now, 24 * 3600));
        let expired = OffsetDateTime::parse("2026-01-09T00:00:00Z", &Rfc3339).unwrap();
        assert!(!index_is_fresh(&index, expired, 30 * 24 * 3600));
    }

    #[test]
    fn parses_manifest_with_diagnostic_missing_fields() {
        let errors = parse_manifest(r#"{"name":"Editor","type":"app","version":"1.0.0","entry":"bin/editor"}"#).unwrap_err();
        assert!(errors.iter().any(|error| error == "id is required"));
        assert!(errors.iter().any(|error| error == "arch is required"));
        assert!(valid_package_path("bin/editor"));
        assert!(!valid_package_path("../outside"));
        assert!(!valid_package_path("bin\\editor"));
    }

    #[test]
    fn accepts_absolute_fs_permissions_with_a_self_component() {
        assert!(valid_permission("fs:read:/Home/$SELF"));
        assert!(valid_permission("fs:write:/Home/$SELF/Documents"));
        assert!(!valid_permission("fs:read:/Home/$SELF/../admin"));
        assert!(!valid_permission("fs:read:/Home//Documents"));
    }

    #[test]
    fn validates_structured_dependency_ranges_and_features() {
        let mut manifest = app();
        manifest.dependencies.runtimes.push(RuntimeDependency { id: "org.forma.runtime".into(), version: ">=1.2.0,<2.0.0".into(), optional: false, features: vec!["gui".into()] });
        manifest.dependencies.system_libs.push(SystemLibDependency { id: "libstd".into(), version: ">=1.4.0,<2.0.0".into() });
        assert!(validate_manifest(&manifest).is_empty());
        manifest.dependencies.runtimes[0].version = "not-a-range".into();
        assert!(validate_manifest(&manifest).iter().any(|error| error.contains("runtime dependency")));
    }

    #[test]
    fn detects_dependency_cycles_and_system_lib_conflicts() {
        let nodes = vec![
            deps::DependencyNode { id: "a".into(), version: Version::parse("1.0.0").unwrap(), runtime_deps: vec!["b".into()], system_libs: vec![("libstd".into(), VersionReq::parse("^1.0").unwrap())] },
            deps::DependencyNode { id: "b".into(), version: Version::parse("1.0.0").unwrap(), runtime_deps: vec!["a".into()], system_libs: vec![] },
        ];
        let mut libs = std::collections::HashMap::new(); libs.insert("libstd".into(), Version::parse("2.0.0").unwrap());
        let plan = deps::resolve_dependencies(&nodes, "x86_64", &libs);
        assert!(plan.conflicts.iter().any(|item| item.contains("cycle")));
        assert!(plan.conflicts.iter().any(|item| item.contains("system_libs")));
    }

    #[test]
    fn commits_and_recovers_transaction_journal() {
        let root = std::env::temp_dir().join(format!("fpm-txn-{}-{}", std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        let staged = root.join("staged"); let target = root.join("target"); let journal = root.join("journal.json");
        crate::ensure_dir(&staged).unwrap(); fs::write(staged.join("payload"), b"ok").unwrap();
        let prepared = transaction::prepare(&staged, &target, &journal).unwrap();
        let committed = transaction::commit(prepared, &journal).unwrap();
        assert_eq!(committed.state, transaction::JournalState::Committed);
        assert_eq!(transaction::recover(&journal).unwrap().state, transaction::JournalState::Committed);
        assert!(target.join("payload").exists()); fs::remove_dir_all(root).unwrap();
    }
}
