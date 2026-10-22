use crate::{valid_id, valid_package_path, valid_sha256};
use semver::Version;
use serde::Deserialize;
use std::{collections::BTreeSet, fs, io, path::Path};

const MAX_DESC_BYTES: u64 = 1024 * 1024;
const MAX_PACKAGES: usize = 256;
const MAX_CONFIG_CHANGES: usize = 256;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateDesc {
    pub update_id: String,
    pub from: String,
    pub to: String,
    pub resolved_lock: ResolvedLock,
    pub packages: Vec<PackageAction>,
    #[serde(default)] pub config: Vec<ConfigChange>,
    pub signature: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResolvedLock { pub kernel_abi: u64, pub system_lib_versions: std::collections::BTreeMap<String, String>, pub packages: Vec<LockedPackage> }

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LockedPackage {
    pub id: String,
    pub version: String,
    pub sha256: String,
    pub dep_kernel_abi: u64,
    #[serde(default = "full_artifact")] pub artifact: String,
    #[serde(default)] pub reboot_required: bool,
    /// 系统升级依赖锁定的完整字段（fpm-format.md「系统升级依赖锁定」）。
    /// 锁定"约束 + 精确版本/哈希"，**不锁定实例 ID**（实例 ID 由 commit 分配）。
    #[serde(default)] pub manifest_hash: Option<String>,
    #[serde(default)] pub system_libs: std::collections::BTreeMap<String, String>,
    #[serde(default)] pub runtimes: Vec<RuntimeLock>,
    #[serde(default)] pub base_version: Option<String>,
    #[serde(default)] pub base_tree_hash: Option<String>,
    #[serde(default)] pub target_tree_hash: Option<String>,
    #[serde(default)] pub fallback_sha256: Option<String>,
}
fn full_artifact() -> String { "full".into() }

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeLock { pub id: String, pub version: String }

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageAction { #[serde(rename = "type")] pub package_type: String, pub path: String, #[serde(default)] pub target: Option<String>, #[serde(default)] pub replace: Option<String>, #[serde(default)] pub reboot_required: bool }

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigChange { pub path: String, pub action: String, #[serde(default)] pub sha256: Option<String>, #[serde(default)] pub value: Option<serde_json::Value> }

#[derive(Debug)]
pub struct UpgradePlan { pub update_id: String, pub from: String, pub to: String, pub packages: Vec<String>, pub config_changes: Vec<String>, pub reboot_required: bool, pub kernel_abi: u64 }

pub fn read_update_desc(path: &Path, current_version: &str) -> io::Result<UpgradePlan> {
    if fs::metadata(path)?.len() > MAX_DESC_BYTES { return Err(io::Error::new(io::ErrorKind::InvalidData, "desc exceeds 1 MiB")); }
    let text = fs::read_to_string(path)?;
    let desc: UpdateDesc = serde_json::from_str(&text).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    validate_update_desc(&desc, current_version)?;
    let reboot_required = desc.packages.iter().any(|package| package.reboot_required);
    Ok(UpgradePlan { update_id: desc.update_id, from: desc.from, to: desc.to, packages: desc.packages.iter().map(|package| format!("{} ({})", package.path, package.package_type)).collect(), config_changes: desc.config.iter().map(|change| format!("{} {}", change.action, change.path)).collect(), reboot_required, kernel_abi: desc.resolved_lock.kernel_abi })
}

pub fn validate_update_desc(desc: &UpdateDesc, current_version: &str) -> io::Result<()> {
    if desc.update_id.is_empty() || desc.update_id.len() > 128 || desc.from != current_version || desc.signature.is_empty() { return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid update_id/from/signature")); }
    let from = Version::parse(&desc.from).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "from is not semantic version"))?;
    let to = Version::parse(&desc.to).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "to is not semantic version"))?;
    if to <= from { return Err(io::Error::new(io::ErrorKind::InvalidData, "system upgrade must not downgrade or replay")); }
    if desc.packages.is_empty() || desc.packages.len() > MAX_PACKAGES || desc.resolved_lock.packages.len() != desc.packages.len() { return Err(io::Error::new(io::ErrorKind::InvalidData, "packages and resolved_lock must be non-empty and one-to-one")); }
    let mut paths = BTreeSet::new(); let mut locked = BTreeSet::new();
    for package in &desc.packages {
        if !matches!(package.package_type.as_str(), "system" | "runtime" | "app" | "kernel") || !valid_package_path(&package.path) || !paths.insert(&package.path) { return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid or duplicate package action")); }
        let extension = package.path.rsplit('.').next().unwrap_or_default();
        if !matches!((package.package_type.as_str(), extension), ("system", "fsp") | ("runtime", "frp") | ("app", "fap") | ("kernel", "img")) { return Err(io::Error::new(io::ErrorKind::InvalidData, "package type does not match path extension")); }
        if package.target.as_deref().is_some_and(|target| target != "system" && !(target.starts_with("apps/system/") && valid_package_path(target))) { return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid system-upgrade package target")); }
        if package.target.as_deref() == Some("system") && package.package_type != "system" { return Err(io::Error::new(io::ErrorKind::InvalidData, "only .fsp payloads may target /System")); }
    }
    for lock in &desc.resolved_lock.packages {
        if lock.id.is_empty() || Version::parse(&lock.version).is_err() || !valid_sha256(&lock.sha256) || !matches!(lock.artifact.as_str(), "full" | "delta") || !locked.insert((&lock.id, &lock.version)) { return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid or duplicate resolved lock entry")); }
        if lock.manifest_hash.as_deref().is_some_and(|hash| !valid_sha256(hash)) { return Err(io::Error::new(io::ErrorKind::InvalidData, "resolved lock manifest_hash is invalid")); }
        for (name, range) in &lock.system_libs {
            if !valid_id(name) || semver::VersionReq::parse(range).is_err() { return Err(io::Error::new(io::ErrorKind::InvalidData, "resolved lock system_libs entry is invalid")); }
        }
        for runtime in &lock.runtimes {
            if !valid_id(&runtime.id) || Version::parse(&runtime.version).is_err() { return Err(io::Error::new(io::ErrorKind::InvalidData, "resolved lock runtime binding is invalid")); }
        }
        if lock.artifact == "delta" {
            if !lock.base_version.as_deref().is_some_and(|v| Version::parse(v).is_ok())
                || !lock.base_tree_hash.as_deref().is_some_and(valid_sha256)
                || !lock.target_tree_hash.as_deref().is_some_and(valid_sha256)
                || !lock.fallback_sha256.as_deref().is_some_and(valid_sha256) {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "delta lock requires base_version/base_tree_hash/target_tree_hash/fallback_sha256"));
            }
        }
    }
    if desc.config.len() > MAX_CONFIG_CHANGES { return Err(io::Error::new(io::ErrorKind::InvalidData, "too many config changes")); }
    for change in &desc.config {
        if !change.path.starts_with("/Config/") || change.path.contains("..") || change.path.contains('\\') || !matches!(change.action.as_str(), "replace" | "merge" | "delete") || change.sha256.as_deref().is_some_and(|hash| !valid_sha256(hash)) { return Err(io::Error::new(io::ErrorKind::InvalidData, "unsafe config change")); }
        if change.action == "merge" && change.value.is_none() { return Err(io::Error::new(io::ErrorKind::InvalidData, "merge config change requires value")); }
    }
    Ok(())
}

pub fn validate_desc(path: &Path) -> io::Result<()> {
    if fs::metadata(path)?.len() > MAX_DESC_BYTES { return Err(io::Error::new(io::ErrorKind::InvalidData, "desc exceeds 1 MiB")); }
    let desc: UpdateDesc = serde_json::from_slice(&fs::read(path)?).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    let current = desc.from.clone();
    validate_update_desc(&desc, &current)
}

pub fn reject_system_trigger(package_type: &str) -> io::Result<()> { if package_type == "system" { Err(io::Error::new(io::ErrorKind::PermissionDenied, "ordinary package command cannot trigger system upgrade")) } else { Ok(()) } }
