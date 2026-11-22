//! 本地模拟安装生命周期（设备端无内核 bundle syscall 时的等价实现）。
//!
//! 对齐 fpm-lifecycle.md 的可见行为：验证 → 暂存 → journal → 原子 rename →
//! registry 提交 → dep_count 维护。真机落地时 prepare/commit 换成内核 syscall，
//! 本模块的目录布局与 registry 结构保持不变。

use crate::{archive, container, parse_manifest, registry::{flags, Entry, Registry}, transaction, trust::{Revocations, TrustedKey}};
#[cfg(not(target_os = "forma"))]
use semver::Version;
use std::{fs, io, path::{Path, PathBuf}};

pub fn registry_path(root: &Path) -> PathBuf { root.join("Config/fpm/registry.db") }
pub fn staged_dir(root: &Path) -> PathBuf { root.join("Apps/.staged") }
pub fn apps_user(root: &Path) -> PathBuf { root.join("Apps/user") }
pub fn apps_system(root: &Path) -> PathBuf { root.join("Apps/system") }
pub fn runtimes_dir(root: &Path) -> PathBuf { root.join("Runtimes") }

#[derive(Debug, Clone)]
pub struct InstallOptions {
    pub arch: String,
    pub kernel_abi: u16,
    pub permission_schema: u16,
    /// Some 时执行完整签名校验；None 为开发者模式的本地未签名安装。
    pub key: Option<TrustedKey>,
    pub revocations: Option<Revocations>,
}

impl Default for InstallOptions {
    fn default() -> Self { Self { arch: "x86_64".into(), kernel_abi: 1, permission_schema: 1, key: None, revocations: None } }
}

#[derive(Debug)]
pub struct InstallOutcome { pub id: u32, pub name: String, pub bundle_id: String, pub version: String, pub bundle_type: String, pub path: PathBuf, pub resolved_runtimes: Vec<u32> }

#[derive(Debug)]
pub struct RemoveOutcome { pub name: String, pub orphans: Vec<String>, pub pending: bool }

fn verification_error(message: impl Into<String>) -> io::Error { io::Error::new(io::ErrorKind::InvalidData, message.into()) }

fn verify<'a>(name: &str, bytes: &'a [u8], options: &InstallOptions) -> io::Result<archive::ArchiveReport> {
    if let Some(key) = &options.key {
        archive::verify_signed_package_bytes(name, bytes, key, options.revocations.as_ref().unwrap_or(&Revocations::default()))
    } else {
        archive::verify_package_bytes(name, bytes)
    }
}

pub fn install(root: &Path, package: &Path, options: &InstallOptions) -> io::Result<InstallOutcome> {
    if package.is_dir() {
        // 解包目录（无扩展名 bundle 树）：类型取自 manifest，规范化为临时归档后安装。
        let text = fs::read_to_string(package.join("manifest.json"))?;
        let manifest = parse_manifest(&text).map_err(|errors| verification_error(errors.join("; ")))?;
        let extension = match manifest.bundle_type { crate::BundleType::App => "fap", crate::BundleType::Runtime => "frp" };
        let temporary = std::env::temp_dir().join(format!("fpm-pack-{}-{}.{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0), extension));
        archive::pack_directory(package, &temporary)?;
        let bytes = fs::read(&temporary)?;
        let _ = fs::remove_file(&temporary);
        return install_bytes(root, &format!("{}.{}", manifest.id, extension), &bytes, options);
    }
    let name = package.to_str().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "package path is not UTF-8"))?;
    let bytes = fs::read(package)?;
    install_bytes(root, name, &bytes, options)
}

pub fn install_bytes(root: &Path, package_name: &str, bytes: &[u8], options: &InstallOptions) -> io::Result<InstallOutcome> {
    let report = verify(package_name, bytes, options)?;
    crate::ensure_dir(staged_dir(root))?;
    let transaction_id = format!("{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
    let staged = staged_dir(root).join(&transaction_id);
    let payload = staged.join("payload");
    crate::ensure_dir(&payload)?;
    archive::extract_archive(bytes, &payload)?;
    let result = commit_staged(root, &staged, &payload, report.manifest_hash, options);
    if result.is_err() { let _ = fs::remove_dir_all(&staged); }
    result
}

fn commit_staged(root: &Path, staged: &Path, payload: &Path, manifest_hash: String, options: &InstallOptions) -> io::Result<InstallOutcome> {
    let _ = &manifest_hash;
    let manifest_text = fs::read_to_string(payload.join("manifest.json"))?;
    let manifest = parse_manifest(&manifest_text).map_err(|errors| verification_error(errors.join("; ")))?;
    if manifest.arch != options.arch { return Err(verification_error(format!("architecture mismatch: bundle is {}, system is {}", manifest.arch, options.arch))); }
    if manifest.min_kernel_abi.is_some_and(|abi| abi > options.kernel_abi) { return Err(verification_error("bundle requires a newer kernel ABI")); }
    if manifest.permission_schema.is_some_and(|schema| schema > options.permission_schema) { return Err(verification_error("bundle requires a newer permission schema")); }

    let target = if manifest.system {
        apps_system(root).join(manifest.install_root.clone().unwrap_or_else(|| manifest.name.clone()))
    } else {
        match manifest.bundle_type {
            crate::BundleType::Runtime => runtimes_dir(root).join(&manifest.id).join(&manifest.version),
            crate::BundleType::App => apps_user(root).join(&manifest.id).join(&manifest.version),
        }
    };
    if target.exists() { return Err(io::Error::new(io::ErrorKind::AlreadyExists, format!("target already exists: {}", target.display()))); }
    if let Some(parent) = target.parent() { crate::ensure_dir(parent)?; }

    #[cfg(target_os = "forma")]
    {
        if root != Path::new("/") {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "kernel registry only supports the system root '/'",
            ));
        }
        if manifest.system {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "system bundles must be installed by init/system upgrade",
            ));
        }
        let journal = staged.join("journal.json");
        let prepared = transaction::prepare(payload, &target, &journal)?;
        let token = match crate::kernel::prepare(&payload.join("manifest.json")) {
            Ok(token) => token,
            Err(error) => {
                return Err(io::Error::new(
                    error.kind(),
                    format!("kernel prepare failed: {error}"),
                ));
            }
        };
        if let Err(error) = transaction::commit(prepared, &journal) {
            // 放弃 pending token（commit 会先取走 token 再校验路径）。
            let _ = crate::kernel::commit(token, Path::new("/nonexistent"));
            return Err(error);
        }
        // FormaOS 的归档解包不保证保留 tar 执行位：entry 显式补 0755。
        if let Some(entry) = &manifest.entry {
            use std::os::unix::fs::PermissionsExt;
            let path = target.join(entry);
            if let Ok(metadata) = fs::metadata(&path) {
                let mut permissions = metadata.permissions();
                permissions.set_mode(0o755);
                let _ = fs::set_permissions(&path, permissions);
            }
        }
        let id = match crate::kernel::commit(token, &target) {
            Ok(id) => id,
            Err(error) => {
                // 内核拒绝 commit：回滚最终目录，避免未登记 payload 残留。
                let _ = fs::remove_dir_all(&target);
                return Err(io::Error::new(
                    error.kind(),
                    format!("kernel commit failed: {error}"),
                ));
            }
        };
        let installed = crate::kernel::query(&manifest.id).ok();
        let _ = crate::audit::append(root, "install", &manifest.id, "ok");
        let _ = crate::audit::anchor(root);
        let bundle_type = match manifest.bundle_type {
            crate::BundleType::App => "app".to_string(),
            crate::BundleType::Runtime => "runtime".to_string(),
        };
        return Ok(InstallOutcome {
            id,
            name: manifest.name.clone(),
            bundle_id: manifest.id.clone(),
            version: manifest.version.clone(),
            bundle_type,
            path: target,
            resolved_runtimes: installed
                .map(|entry| entry.resolved_runtimes)
                .unwrap_or_default(),
        });
    }

    #[cfg(not(target_os = "forma"))]
    {
    let journal = staged.join("journal.json");
    let prepared = transaction::prepare(payload, &target, &journal)?;
    transaction::commit(prepared, &journal)?;

    let mut registry = Registry::load(&registry_path(root))?;
    let resolved = if manifest.system { Vec::new() } else { resolve_runtimes(&registry, &manifest)? };
    let entry = Entry {
        id: 0,
        bundle_type: match manifest.bundle_type { crate::BundleType::App => "app".into(), crate::BundleType::Runtime => "runtime".into() },
        name: manifest.name.clone(),
        bundle_id: manifest.id.clone(),
        version: manifest.version.clone(),
        path: target.to_string_lossy().into_owned(),
        flags: flags::ENABLED | if manifest.system { flags::SYSTEM } else { 0 },
        dep_count: 0,
        process_refcount: 0,
        resolved_runtimes: resolved.clone(),
        source_type: manifest.source.as_ref().map(|source| source.source_type.clone()).unwrap_or_else(|| "local".into()),
        manifest_hash,
        system: manifest.system,
    };
    let id = registry.insert(entry);
    if matches!(manifest.bundle_type, crate::BundleType::App) { registry.set_active(&manifest.id, id); }
    for runtime_id in &resolved {
        if let Some(runtime) = registry.by_id_mut(*runtime_id) { runtime.dep_count = runtime.dep_count.saturating_add(1); }
    }
    registry.save(&registry_path(root))?;
    let _ = crate::audit::append(root, "install", &manifest.id, "ok");
    let _ = crate::audit::anchor(root);
    let bundle_type = match manifest.bundle_type { crate::BundleType::App => "app".to_string(), crate::BundleType::Runtime => "runtime".to_string() };
    Ok(InstallOutcome { id, name: manifest.name.clone(), bundle_id: manifest.id.clone(), version: manifest.version.clone(), bundle_type, path: target, resolved_runtimes: resolved })
    }
}

#[cfg(not(target_os = "forma"))]
fn resolve_runtimes(registry: &Registry, manifest: &crate::Manifest) -> io::Result<Vec<u32>> {
    let mut resolved = Vec::new();
    for dependency in &manifest.dependencies.runtimes {
        let candidate = registry.by_bundle_id(&dependency.id).into_iter()
            .filter(|entry| entry.bundle_type == "runtime")
            .filter(|entry| crate::version_satisfies(&entry.version, &dependency.version).unwrap_or(false))
            .max_by_key(|entry| Version::parse(&entry.version).ok());
        match candidate {
            Some(entry) => resolved.push(entry.id),
            None if dependency.optional => {}
            None => return Err(io::Error::new(io::ErrorKind::Unsupported, format!("missing runtime dependency {} {}", dependency.id, dependency.version))),
        }
    }
    Ok(resolved)
}

#[cfg(target_os = "forma")]
pub fn list(_root: &Path) -> io::Result<Vec<Entry>> { crate::kernel::list() }

#[cfg(not(target_os = "forma"))]
pub fn list(root: &Path) -> io::Result<Vec<Entry>> { Ok(Registry::load(&registry_path(root))?.entries) }

#[cfg(target_os = "forma")]
pub fn info(_root: &Path, name: &str) -> io::Result<(Entry, crate::Manifest)> {
    let entry = crate::kernel::query(name)
        .map_err(|error| io::Error::new(error.kind(), format!("bundle not found: {name}: {error}")))?;
    let manifest_text = fs::read_to_string(Path::new(&entry.path).join("manifest.json"))?;
    let manifest = parse_manifest(&manifest_text).map_err(|errors| verification_error(errors.join("; ")))?;
    Ok((entry, manifest))
}

#[cfg(not(target_os = "forma"))]
pub fn info(root: &Path, name: &str) -> io::Result<(Entry, crate::Manifest)> {
    let registry = Registry::load(&registry_path(root))?;
    let entry = registry.resolve(name).cloned().ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("bundle not found: {name}")))?;
    let manifest_text = fs::read_to_string(Path::new(&entry.path).join("manifest.json"))?;
    let manifest = parse_manifest(&manifest_text).map_err(|errors| verification_error(errors.join("; ")))?;
    Ok((entry, manifest))
}

#[cfg(target_os = "forma")]
pub fn remove(root: &Path, name: &str, _purge: bool) -> io::Result<RemoveOutcome> {
    let entry = crate::kernel::query(name)
        .map_err(|e| io::Error::new(e.kind(), format!("query {name}: {e}")))?;
    if entry.system {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "system bundles cannot be removed"));
    }
    // 0 = 已移除；1 = 仍有进程，已置 PendingUninstall 并发送 SIGTERM。
    let (status, orphan_ids) = crate::kernel::uninstall(entry.id)
        .map_err(|e| io::Error::new(e.kind(), format!("uninstall {} (id {}): {e}", entry.bundle_id, entry.id)))?;
    let orphans = if orphan_ids.is_empty() {
        Vec::new()
    } else {
        let entries = crate::kernel::list().unwrap_or_default();
        orphan_ids
            .iter()
            .filter_map(|id| {
                entries
                    .iter()
                    .find(|entry| entry.id == *id)
                    .map(|entry| entry.name.clone())
            })
            .collect()
    };
    let _ = crate::audit::append(root, "remove", &entry.bundle_id, "ok");
    let _ = crate::audit::anchor(root);
    if status == 0 {
        if let Err(error) = fs::remove_dir_all(PathBuf::from(&entry.path)) {
            if error.kind() != io::ErrorKind::NotFound {
                // 条目已从注册表注销；残留目录由 gc 清理，不把删除失败当成卸载失败。
            }
        }
    }
    Ok(RemoveOutcome { name: entry.name, orphans, pending: status == 1 })
}

#[cfg(not(target_os = "forma"))]
pub fn remove(root: &Path, name: &str, purge: bool) -> io::Result<RemoveOutcome> {
    let mut registry = Registry::load(&registry_path(root))?;
    let entry = registry.resolve(name).cloned().ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("bundle not found: {name}")))?;
    if entry.system { return Err(io::Error::new(io::ErrorKind::PermissionDenied, "system bundles cannot be removed")); }
    let mut orphans = Vec::new();
    for runtime_id in &entry.resolved_runtimes {
        if let Some(runtime) = registry.by_id_mut(*runtime_id) {
            let was = runtime.dep_count;
            runtime.dep_count = runtime.dep_count.saturating_sub(1);
            if was > 0 && runtime.dep_count == 0 {
                runtime.flags |= flags::ORPHANED;
                orphans.push(runtime.name.clone());
            }
        }
    }
    registry.remove(entry.id);
    registry.save(&registry_path(root))?;
    let _ = crate::audit::append(root, "remove", &entry.bundle_id, "ok");
    let _ = crate::audit::anchor(root);
    let directory = PathBuf::from(&entry.path);
    if purge || !entry.system { let _ = fs::remove_dir_all(&directory); }
    Ok(RemoveOutcome { name: entry.name, orphans, pending: false })
}

/// 设备端 process_refcount 由内核在 fork/exec/exit 维护，这里只解析入口。
#[cfg(target_os = "forma")]
pub fn set_process_refcount(_root: &Path, name: &str, _count: u32) -> io::Result<u32> {
    Ok(crate::kernel::query(name)?.id)
}

/// 设置某实例的进程引用计数（宿主测试用；设备端由内核维护）。
#[cfg(not(target_os = "forma"))]
pub fn set_process_refcount(root: &Path, name: &str, count: u32) -> io::Result<u32> {
    let mut registry = Registry::load(&registry_path(root))?;
    let id = registry.resolve(name).map(|entry| entry.id).ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("bundle not found: {name}")))?;
    if let Some(entry) = registry.by_id_mut(id) { entry.process_refcount = count; }
    registry.save(&registry_path(root))?;
    Ok(id)
}

#[cfg(target_os = "forma")]
pub fn gc(_root: &Path, dry_run: bool) -> io::Result<Vec<Entry>> {
    let eligible: Vec<Entry> = crate::kernel::list()?
        .into_iter()
        .filter(|entry| {
            entry.bundle_type == "runtime"
                && entry.flags & flags::ORPHANED != 0
                && entry.dep_count == 0
                && entry.process_refcount == 0
        })
        .collect();
    if !dry_run {
        for entry in &eligible {
            let _ = crate::kernel::uninstall(entry.id);
            let _ = fs::remove_dir_all(PathBuf::from(&entry.path));
        }
    }
    Ok(eligible)
}

#[cfg(not(target_os = "forma"))]
pub fn gc(root: &Path, dry_run: bool) -> io::Result<Vec<Entry>> {
    let mut registry = Registry::load(&registry_path(root))?;
    // 回退保留：每个 app bundle_id 保留版本最高的一代非 active 实例（rollback_retention_satisfied）。
    let retained: std::collections::BTreeMap<String, u32> = {
        let mut per_bundle: std::collections::BTreeMap<String, Vec<&Entry>> = std::collections::BTreeMap::new();
        for entry in registry.entries.iter().filter(|entry| entry.bundle_type == "app") {
            if registry.active.get(&entry.bundle_id) == Some(&entry.id) { continue; }
            per_bundle.entry(entry.bundle_id.clone()).or_default().push(entry);
        }
        per_bundle.into_iter().filter_map(|(bundle_id, entries)| entries.into_iter().max_by_key(|entry| Version::parse(&entry.version).ok()).map(|best| (bundle_id, best.id))).collect()
    };
    // 六条件在同一临界区原子求值（本地近似）：
    //   ORPHANED ∧ dep_count==0 ∧ process_refcount==0 ∧ active≠id ∧ 回退保留期已过 ∧ 无 pending prepare token
    //   末条在本地同步安装下恒真（无 prepare token 概念）。
    let eligible: Vec<Entry> = registry.entries.iter()
        .filter(|entry| entry.orphaned()
            && entry.dep_count == 0
            && entry.process_refcount == 0
            && registry.active.get(&entry.bundle_id) != Some(&entry.id)
            && retained.get(&entry.bundle_id) != Some(&entry.id))
        .cloned()
        .collect();
    if !dry_run {
        for entry in &eligible { let _ = fs::remove_dir_all(PathBuf::from(&entry.path)); registry.remove(entry.id); }
        registry.save(&registry_path(root))?;
    }
    Ok(eligible)
}

/// `fpm doctor` 单项检查结果（只读，不写 registry）。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct DoctorCheck {
    pub bundle_id: String,
    pub name: String,
    pub healthy: bool,
    pub issues: Vec<String>,
}

/// `fpm doctor` 汇总报告。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct DoctorReport {
    pub total: usize,
    pub healthy: usize,
    pub checks: Vec<DoctorCheck>,
}

/// 只读健康检查：设备端直接调用内核 verify（manifest/文件树/依赖全量校验）。
#[cfg(target_os = "forma")]
pub fn doctor(_root: &Path) -> io::Result<DoctorReport> {
    let entries = crate::kernel::list()
        .map_err(|e| io::Error::new(e.kind(), format!("list bundles: {e}")))?;
    let mut checks = Vec::new();
    for entry in &entries {
        let (valid, reason) = crate::kernel::verify(entry.id)
            .map_err(|e| io::Error::new(e.kind(), format!("verify {}: {e}", entry.bundle_id)))?;
        let issues = if valid { Vec::new() } else { vec![reason] };
        checks.push(DoctorCheck {
            bundle_id: entry.bundle_id.clone(),
            name: entry.name.clone(),
            healthy: valid,
            issues,
        });
    }
    let healthy = checks.iter().filter(|check| check.healthy).count();
    Ok(DoctorReport { total: checks.len(), healthy, checks })
}

/// 只读健康检查：目录/manifest 是否存在、manifest_hash 是否一致、绝对入口文件是否存在。
#[cfg(not(target_os = "forma"))]
pub fn doctor(root: &Path) -> io::Result<DoctorReport> {
    let registry = Registry::load(&registry_path(root))?;
    let mut checks = Vec::new();
    for entry in &registry.entries {
        let mut issues = Vec::new();
        let dir = PathBuf::from(&entry.path);
        if !dir.is_dir() { issues.push("install directory missing".into()); }
        let manifest_file = dir.join("manifest.json");
        let mut manifest_entry: Option<String> = None;
        match fs::read(&manifest_file) {
            Ok(raw) => {
                match archive::manifest_hash(&raw) {
                    Ok(actual) if actual != entry.manifest_hash => issues.push("manifest hash mismatch".into()),
                    Ok(_) => {}
                    Err(error) => issues.push(format!("manifest unreadable: {error}")),
                }
                if let Ok(parsed) = parse_manifest(std::str::from_utf8(&raw).unwrap_or("")) {
                    manifest_entry = parsed.entry.clone();
                }
            }
            Err(_) => issues.push("manifest.json missing".into()),
        }
        if let Some(exec) = manifest_entry {
            if exec.starts_with('/') && !Path::new(&exec).exists() {
                issues.push(format!("entry executable missing: {exec}"));
            }
        }
        checks.push(DoctorCheck {
            bundle_id: entry.bundle_id.clone(),
            name: entry.name.clone(),
            healthy: issues.is_empty(),
            issues,
        });
    }
    let healthy = checks.iter().filter(|check| check.healthy).count();
    Ok(DoctorReport { total: checks.len(), healthy, checks })
}

pub fn set_enabled(root: &Path, name: &str, enabled: bool) -> io::Result<Entry> {
    set_flag(root, name, flags::ENABLED, enabled)
}

pub fn set_autostart(root: &Path, name: &str, on: bool) -> io::Result<Entry> {
    set_flag(root, name, flags::AUTOSTART, on)
}

#[cfg(target_os = "forma")]
fn set_flag(_root: &Path, name: &str, flag: u32, on: bool) -> io::Result<Entry> {
    let entry = crate::kernel::query(name)?;
    let value = if on { flag } else { 0 };
    crate::kernel::set_flags(entry.id, flag, value)?;
    crate::kernel::query(name)
}

#[cfg(not(target_os = "forma"))]
fn set_flag(root: &Path, name: &str, flag: u32, on: bool) -> io::Result<Entry> {
    let mut registry = Registry::load(&registry_path(root))?;
    let id = registry.resolve(name).map(|entry| entry.id).ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("bundle not found: {name}")))?;
    let entry = registry.by_id_mut(id).ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "bundle disappeared"))?;
    if on { entry.flags |= flag; } else { entry.flags &= !flag; }
    let snapshot = entry.clone();
    registry.save(&registry_path(root))?;
    Ok(snapshot)
}

/// 通过 init 的文件协议申请系统升级租约（设备端）。
///
/// 单一唤醒机制：init 每 100ms 轮询 `/State/fpm/lease.request`（nanosleep 本来
/// 就被内核切成 20ms 片），因此不再额外发 SIGUSR1——那条旁路既重复又会在
/// 信号处置被重置时把 init 直接杀掉（现场：init 变 Zombie、租约 25s 超时）。
#[cfg(target_os = "forma")]
pub fn request_system_lease(update_id: &str) -> io::Result<()> {
    let dir = Path::new("/State/fpm");
    crate::ensure_dir(dir)?;
    let pid = std::process::id();
    let request = dir.join("lease.request");
    let granted = dir.join("lease.granted");
    let _ = fs::remove_file(&granted);
    let temporary = dir.join("lease.request.tmp");
    let payload = format!("{pid}\n{update_id}\n");
    // 文件协议依赖跨进程可见性：写完 + rename 后由本进程回读一次。读回
    // 不一致说明写回/重命名在这台机器上没有立刻对其它进程生效，重试几次；
    // 仍失败则明确留痕（否则只表现为 init 侧 25s 超时）。
    let mut visible = false;
    for _ in 0..3 {
        fs::write(&temporary, &payload)?;
        fs::rename(&temporary, &request)?;
        if fs::read_to_string(&request).map(|text| text == payload).unwrap_or(false) {
            visible = true;
            break;
        }
    }
    if !visible {
        eprintln!("fpm[lease] request not visible after 3 attempts");
    }
    // 25s 窗口；init 每 100ms 轮询该文件，每 2s 重写一次只是防止极端情况下
    // 第一次写入恰好在 rename 窗口被读到（幂等，不依赖任何信号/唤醒）。
    for attempt in 0..500u32 {
        if let Ok(text) = fs::read_to_string(&granted) {
            let mut lines = text.lines();
            let granted_pid = lines.next().and_then(|value| value.trim().parse::<u32>().ok());
            let granted_update = lines.next().map(str::trim);
            if granted_pid == Some(pid) && granted_update == Some(update_id) {
                let _ = fs::remove_file(&granted);
                return Ok(());
            }
        }
        if attempt > 0 && attempt % 40 == 0 {
            let _ = fs::write(&temporary, &payload);
            let _ = fs::rename(&temporary, &request);
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let _ = fs::remove_file(&request);
    Err(io::Error::new(
        io::ErrorKind::TimedOut,
        "upgrade lease request timed out",
    ))
}

#[cfg(not(target_os = "forma"))]
pub fn request_system_lease(_update_id: &str) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "upgrade lease is only available on device",
    ))
}

#[cfg(target_os = "forma")]
pub fn rollback(root: &Path, name: &str) -> io::Result<Entry> {
    let entries = crate::kernel::list()?;
    let active = active_map(root)?;
    let mut candidates: Vec<Entry> = entries
        .into_iter()
        .filter(|entry| entry.bundle_type == "app" && (entry.name == name || entry.bundle_id == name))
        .collect();
    if candidates.is_empty() {
        return Err(io::Error::new(io::ErrorKind::NotFound, format!("bundle not found: {name}")));
    }
    candidates.sort_by(|left, right| {
        semver::Version::parse(&right.version)
            .ok()
            .cmp(&semver::Version::parse(&left.version).ok())
    });
    let active_id = active.get(&candidates[0].bundle_id).copied();
    let target = candidates
        .into_iter()
        .filter(|entry| Some(entry.id) != active_id)
        .next()
        .ok_or_else(|| io::Error::new(io::ErrorKind::Unsupported, "no previous instance to roll back to"))?;
    crate::kernel::set_active(target.id)?;
    Ok(target)
}

/// 回退普通 bundle 一代：active 切到次高版本实例（fpm update --rollback）。
#[cfg(not(target_os = "forma"))]
pub fn rollback(root: &Path, name: &str) -> io::Result<Entry> {
    let mut registry = Registry::load(&registry_path(root))?;
    let mut candidates: Vec<Entry> = registry.by_name(name).into_iter().cloned().collect();
    if candidates.is_empty() { return Err(io::Error::new(io::ErrorKind::NotFound, format!("bundle not found: {name}"))); }
    candidates.sort_by(|left, right| Version::parse(&right.version).ok().cmp(&Version::parse(&left.version).ok()));
    let target = candidates.into_iter().nth(1).ok_or_else(|| io::Error::new(io::ErrorKind::Unsupported, "no previous instance to roll back to"))?;
    registry.set_active(&target.bundle_id, target.id);
    registry.save(&registry_path(root))?;
    Ok(target)
}

/// 解析 active 实例与可执行入口（`fpm run`）。
pub fn resolve_run(root: &Path, name: &str) -> io::Result<(PathBuf, Entry, crate::Manifest)> {
    let (entry, manifest) = info(root, name)?;
    let executable = match &manifest.entry {
        Some(entry_path) if entry_path.starts_with('/') => PathBuf::from(entry_path),
        Some(entry_path) => PathBuf::from(&entry.path).join(entry_path),
        None => PathBuf::from(&entry.path),
    };
    Ok((executable, entry, manifest))
}

#[cfg(target_os = "forma")]
pub fn export(_root: &Path, name: &str, output: &Path) -> io::Result<()> {
    let entry = crate::kernel::query(name)?;
    archive::pack_instance(Path::new(&entry.path), output)
}

#[cfg(not(target_os = "forma"))]
pub fn export(root: &Path, name: &str, output: &Path) -> io::Result<()> {
    let registry = Registry::load(&registry_path(root))?;
    let entry = registry.resolve(name).ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("bundle not found: {name}")))?;
    archive::pack_instance(Path::new(&entry.path), output)
}

/// 校验已安装实例的所有文件仍与 manifest 一致。
pub fn verify_installed(root: &Path, name: &str) -> io::Result<archive::ArchiveReport> {
    let (entry, _) = info(root, name)?;
    archive::verify_instance(Path::new(&entry.path))
}

/// `fpm verify <name>` 的统一入口：设备端走内核全量校验。
#[cfg(target_os = "forma")]
pub fn verify_installed_status(_root: &Path, name: &str) -> io::Result<(bool, String, String)> {
    let entry = crate::kernel::query(name)?;
    let (valid, reason) = crate::kernel::verify(entry.id)?;
    Ok((valid, reason, entry.manifest_hash))
}

#[cfg(not(target_os = "forma"))]
pub fn verify_installed_status(root: &Path, name: &str) -> io::Result<(bool, String, String)> {
    let report = verify_installed(root, name)?;
    Ok((true, "ok".into(), report.manifest_hash))
}

/// 安装 `.set` 容器：先 runtime 后 app，整体失败即回滚已安装项。
pub fn install_set(root: &Path, set_path: &Path, options: &InstallOptions) -> io::Result<Vec<InstallOutcome>> {
    let bytes = fs::read(set_path)?;
    let (metadata, members) = container::open_container(&bytes)?;
    if metadata.kind == "offline-update" { return Err(io::Error::new(io::ErrorKind::InvalidInput, "offline-update must be applied with 'fpm system upgrade'")); }
    if let Some(key) = &options.key {
        container::verify_container(set_path, key, options.revocations.as_ref().unwrap_or(&Revocations::default()))?;
    }
    let mut order: Vec<&container::ContainerPackage> = metadata.packages.iter().collect();
    order.sort_by_key(|package| if package.package_type == "runtime" { 0 } else { 1 });
    let mut installed = Vec::new();
    for package in order {
        let body = members.get(&package.path).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "container member missing"))?;
        installed.push(install_bytes(root, &package.path, body, options)?);
    }
    Ok(installed)
}

/// 解析 `.set`/`.fup` 容器（用于 CLI 显示）。
pub fn container_summary(path: &Path) -> io::Result<container::ContainerReport> {
    let bytes = fs::read(path)?;
    let extension = path.extension().and_then(|value| value.to_str()).unwrap_or_default();
    let (metadata, _) = container::open_container(&bytes)?;
    let _ = extension;
    Ok(container::ContainerReport { kind: metadata.kind, container_id: metadata.container_id, metadata_hash: String::new(), packages: metadata.packages.into_iter().map(|package| container::ContainerPackageReport { path: package.path, id: package.id, version: package.version, package_type: package.package_type, package_hash: package.package_hash }).collect() })
}

pub fn registry(root: &Path) -> io::Result<Registry> { Registry::load(&registry_path(root)) }

/// 当前 active 映射（bundle_id → 实例 id）。设备端逐 bundle 查询内核解析结果。
#[cfg(target_os = "forma")]
pub fn active_map(_root: &Path) -> io::Result<std::collections::BTreeMap<String, u32>> {
    let mut map = std::collections::BTreeMap::new();
    for entry in crate::kernel::list()? {
        if entry.bundle_type != "app" || map.contains_key(&entry.bundle_id) {
            continue;
        }
        if let Ok(active) = crate::kernel::query(&entry.bundle_id) {
            map.insert(entry.bundle_id.clone(), active.id);
        }
    }
    Ok(map)
}

#[cfg(not(target_os = "forma"))]
pub fn active_map(root: &Path) -> io::Result<std::collections::BTreeMap<String, u32>> {
    Ok(Registry::load(&registry_path(root))?.active)
}

pub fn update_from_path(root: &Path, package: &Path, options: &InstallOptions) -> io::Result<InstallOutcome> { install(root, package, options) }

/// 应用增量包：用已安装的 base 实例还原目标 package 再安装（fpm-format.md「OTA 增量包」）。
pub fn install_delta(root: &Path, base_name: &str, delta_path: &Path, options: &InstallOptions) -> io::Result<InstallOutcome> {
    let base_directory = {
        let registry = Registry::load(&registry_path(root))?;
        let entry = registry.resolve(base_name).ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("base bundle not found: {base_name}")))?;
        PathBuf::from(&entry.path)
    };
    let delta_bytes = fs::read(delta_path)?;
    install_delta_from_dir(root, &base_directory, &delta_bytes, options)
}

/// 用指定 base 实例目录应用增量包并安装（`.fup` delta 成员/`fpm delta apply` 共用）。
pub fn install_delta_from_dir(root: &Path, base_directory: &Path, delta_bytes: &[u8], options: &InstallOptions) -> io::Result<InstallOutcome> {
    let base_bytes = {
        let text = fs::read_to_string(base_directory.join("manifest.json"))?;
        let manifest = parse_manifest(&text).map_err(|errors| verification_error(errors.join("; ")))?;
        let extension = match manifest.bundle_type { crate::BundleType::App => "fap", crate::BundleType::Runtime => "frp" };
        let temporary = std::env::temp_dir().join(format!("fpm-delta-base-{}-{}.{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0), extension));
        archive::pack_instance(base_directory, &temporary)?;
        let bytes = fs::read(&temporary)?;
        let _ = fs::remove_file(&temporary);
        bytes
    };
    if let Some(key) = &options.key {
        crate::delta::verify(&base_bytes, delta_bytes, key, options.revocations.as_ref().unwrap_or(&Revocations::default()))?;
    }
    let document = crate::delta::read_document(delta_bytes)?;
    let target = crate::delta::materialize(&base_bytes, delta_bytes)?;
    let extension = if document.package_type == "runtime" { "frp" } else { "fap" };
    install_bytes(root, &format!("{}.{}", document.target_version, extension), &target, options)
}

/// 依 `bundle_id` 找到匹配 `base_version` 的已安装实例，再应用增量包（`.fup` delta 成员路径）。
pub fn install_delta_for_bundle(root: &Path, bundle_id: &str, delta_bytes: &[u8], options: &InstallOptions) -> io::Result<InstallOutcome> {
    let document = crate::delta::read_document(delta_bytes)?;
    let base_directory = {
        let registry = Registry::load(&registry_path(root))?;
        registry.by_bundle_id(bundle_id).into_iter()
            .find(|entry| entry.version == document.base_version)
            .map(|entry| PathBuf::from(&entry.path))
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("base instance {} {} not installed for delta", bundle_id, document.base_version)))?
    };
    install_delta_from_dir(root, &base_directory, delta_bytes, options)
}
pub fn apply_offline_update(root: &Path, fup_path: &Path, options: &InstallOptions) -> io::Result<Vec<InstallOutcome>> {
    let bytes = fs::read(fup_path)?;
    let (metadata, members) = container::open_container(&bytes)?;
    if metadata.kind != "offline-update" { return Err(io::Error::new(io::ErrorKind::InvalidInput, "not an offline-update container")); }
    if let Some(key) = &options.key {
        container::verify_container(fup_path, key, options.revocations.as_ref().unwrap_or(&Revocations::default()))?;
    }
    let mut order: Vec<&container::ContainerPackage> = metadata.packages.iter().collect();
    order.sort_by_key(|package| if package.package_type == "runtime" { 0 } else { 1 });
    let mut installed = Vec::new();
    for package in order {
        let body = members.get(&package.path).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "container member missing"))?;
        if package.base_version.is_some() {
            installed.push(install_delta_for_bundle(root, &package.id, body, options)?);
        } else {
            installed.push(install_bytes(root, &package.path, body, options)?);
        }
    }
    Ok(installed)
}

#[derive(Debug, Clone)]
pub struct MigrateChange { pub app: String, pub bundle_id: String, pub runtime: String, pub from: Option<u32>, pub to: u32 }

/// `fpm migrate-runtimes`：把 app 的 receipt 重绑到满足约束的最高版本 runtime 实例。
#[cfg(target_os = "forma")]
pub fn migrate_runtimes(_root: &Path, target: Option<&str>) -> io::Result<Vec<MigrateChange>> {
    let entries = crate::kernel::list()?;
    let apps: Vec<Entry> = entries
        .iter()
        .filter(|entry| entry.bundle_type == "app" && !entry.system)
        .filter(|entry| target.is_none_or(|name| entry.name == name))
        .cloned()
        .collect();
    let mut changes = Vec::new();
    for app in apps {
        let text = fs::read_to_string(Path::new(&app.path).join("manifest.json"))?;
        let manifest = parse_manifest(&text).map_err(|errors| verification_error(errors.join("; ")))?;
        let mut resolved = Vec::new();
        for (index, dependency) in manifest.dependencies.runtimes.iter().enumerate() {
            let current = app.resolved_runtimes.get(index).copied();
            let best = entries
                .iter()
                .filter(|entry| entry.bundle_type == "runtime" && entry.bundle_id == dependency.id)
                .filter(|entry| crate::version_satisfies(&entry.version, &dependency.version).unwrap_or(false))
                .max_by(|left, right| {
                    semver::Version::parse(&left.version)
                        .ok()
                        .cmp(&semver::Version::parse(&right.version).ok())
                });
            match best {
                Some(runtime) => {
                    if current != Some(runtime.id) {
                        changes.push(MigrateChange {
                            app: app.name.clone(),
                            bundle_id: app.bundle_id.clone(),
                            runtime: dependency.id.clone(),
                            from: current,
                            to: runtime.id,
                        });
                    }
                    resolved.push(runtime.id);
                }
                None if dependency.optional => {
                    if let Some(id) = current {
                        resolved.push(id);
                    }
                }
                None => {
                    return Err(io::Error::new(
                        io::ErrorKind::Unsupported,
                        format!("missing runtime dependency {} {}", dependency.id, dependency.version),
                    ))
                }
            }
        }
        if resolved != app.resolved_runtimes {
            crate::kernel::set_runtime_binding(app.id, &resolved)?;
        }
    }
    Ok(changes)
}

#[cfg(not(target_os = "forma"))]
pub fn migrate_runtimes(root: &Path, target: Option<&str>) -> io::Result<Vec<MigrateChange>> {
    let mut registry = Registry::load(&registry_path(root))?;
    let app_ids: Vec<u32> = registry.entries.iter()
        .filter(|entry| entry.bundle_type == "app" && !entry.system)
        .filter(|entry| target.is_none_or(|name| entry.name == name))
        .map(|entry| entry.id)
        .collect();
    let mut changes = Vec::new();
    for app_id in app_ids {
        let (path, app_name, bundle_id, old) = { let entry = registry.by_id(app_id).unwrap(); (entry.path.clone(), entry.name.clone(), entry.bundle_id.clone(), entry.resolved_runtimes.clone()) };
        let text = fs::read_to_string(Path::new(&path).join("manifest.json"))?;
        let manifest = parse_manifest(&text).map_err(|errors| verification_error(errors.join("; ")))?;
        let mut resolved = Vec::new();
        for (index, dependency) in manifest.dependencies.runtimes.iter().enumerate() {
            let current = old.get(index).copied();
            match crate::resolver::best_installed(&registry, &dependency.id, &dependency.version, Some("runtime")) {
                Some(entry) => { if current != Some(entry.id) { changes.push(MigrateChange { app: app_name.clone(), bundle_id: bundle_id.clone(), runtime: dependency.id.clone(), from: current, to: entry.id }); } resolved.push(entry.id); }
                None if dependency.optional => { if let Some(id) = current { resolved.push(id); } }
                None => return Err(io::Error::new(io::ErrorKind::Unsupported, format!("missing runtime dependency {} {}", dependency.id, dependency.version))),
            }
        }
        for id in &old { if !resolved.contains(id) { if let Some(runtime) = registry.by_id_mut(*id) { runtime.dep_count = runtime.dep_count.saturating_sub(1); if runtime.dep_count == 0 { runtime.flags |= flags::ORPHANED; } } } }
        for id in &resolved { if !old.contains(id) { if let Some(runtime) = registry.by_id_mut(*id) { runtime.dep_count = runtime.dep_count.saturating_add(1); runtime.flags &= !flags::ORPHANED; } } }
        if let Some(entry) = registry.by_id_mut(app_id) { entry.resolved_runtimes = resolved; }
    }
    registry.save(&registry_path(root))?;
    Ok(changes)
}

#[derive(Debug, Default)]
pub struct UpdateReport { pub updated: Vec<String>, pub skipped: Vec<String>, pub failed: Vec<String> }

#[cfg(target_os = "forma")]
pub fn update_all(root: &Path, index: &crate::SourceIndex, from_dir: &Path, arch: &str, channel: Option<&str>, pin: Option<&str>, dry_run: bool, options: &InstallOptions) -> io::Result<UpdateReport> {
    let mut report = UpdateReport::default();
    let active = active_map(root)?;
    for entry in crate::kernel::list()? {
        if entry.system || entry.bundle_type != "app" { continue; }
        if active.get(&entry.bundle_id) != Some(&entry.id) { continue; }
        let candidate = index.packages.iter()
            .filter(|package| package.bundle_id == entry.bundle_id && package.arch == arch)
            .filter(|package| channel.is_none_or(|value| package.channel.as_deref() == Some(value)))
            .filter(|package| pin.is_none_or(|value| package.version == value))
            .max_by(|left, right| semver::Version::parse(&left.version).ok().cmp(&semver::Version::parse(&right.version).ok()));
        let Some(package) = candidate else { report.skipped.push(format!("{} (no candidate)", entry.name)); continue; };
        let newer = semver::Version::parse(&package.version).ok() > semver::Version::parse(&entry.version).ok();
        if !newer && pin.is_none() { report.skipped.push(format!("{} (up to date)", entry.name)); continue; }
        if dry_run { report.updated.push(format!("{} {} -> {}", entry.name, entry.version, package.version)); continue; }
        let Some(file) = find_package_file(from_dir, &package.bundle_id, &package.version) else { report.failed.push(format!("{} {} (file missing)", entry.name, package.version)); continue; };
        match install(root, &file, options) {
            Ok(_) => report.updated.push(format!("{} {} -> {}", entry.name, entry.version, package.version)),
            Err(error) => report.failed.push(format!("{}: {error}", entry.name)),
        }
    }
    Ok(report)
}

/// `fpm update`（无路径）：按已验证索引选择普通包并逐个独立更新。
#[cfg(not(target_os = "forma"))]
pub fn update_all(root: &Path, index: &crate::SourceIndex, from_dir: &Path, arch: &str, channel: Option<&str>, pin: Option<&str>, dry_run: bool, options: &InstallOptions) -> io::Result<UpdateReport> {
    let mut report = UpdateReport::default();
    let registry = Registry::load(&registry_path(root))?;
    let installed = registry.entries.clone();
    for entry in installed {
        if entry.system { continue; }
        // 只更新 active 实例（同一 bundle 的旧实例不重复更新）。
        if registry.active.get(&entry.bundle_id).is_some_and(|id| *id != entry.id) { continue; }
        let candidate = index.packages.iter()
            .filter(|package| package.bundle_id == entry.bundle_id && package.arch == arch)
            .filter(|package| channel.is_none_or(|value| package.channel.as_deref() == Some(value)))
            .filter(|package| pin.is_none_or(|value| package.version == value))
            .max_by(|left, right| semver::Version::parse(&left.version).ok().cmp(&semver::Version::parse(&right.version).ok()));
        let Some(package) = candidate else { report.skipped.push(format!("{} (no candidate)", entry.name)); continue; };
        let newer = semver::Version::parse(&package.version).ok() > semver::Version::parse(&entry.version).ok();
        if !newer && pin.is_none() { report.skipped.push(format!("{} (up to date)", entry.name)); continue; }
        if dry_run { report.updated.push(format!("{} {} -> {} (dry-run)", entry.name, entry.version, package.version)); continue; }
        let extension = match package.bundle_type { crate::BundleType::App => "fap", crate::BundleType::Runtime => "frp" };
        let file = [from_dir.join(format!("{}-{}.{}", package.bundle_id, package.version, extension)), from_dir.join(format!("{}-{}.{}", entry.name, package.version, extension))]
            .into_iter().find(|path| path.is_file());
        let Some(file) = file else { report.failed.push(format!("{} {} (package file not found in {})", entry.name, package.version, from_dir.display())); continue; };
        match install(root, &file, options) {
            Ok(_) => report.updated.push(format!("{} {} -> {}", entry.name, entry.version, package.version)),
            Err(error) => report.failed.push(format!("{}: {error}", entry.name)),
        }
    }
    Ok(report)
}

/// 关闭旧实例保留（`--no-keep-old`）：删除同 `bundle_id` 下无依赖、非 active 的旧实例。
pub fn prune_old(root: &Path, bundle_id: &str, keep_id: u32) -> io::Result<Vec<u32>> {
    let mut registry = Registry::load(&registry_path(root))?;
    let active = registry.active.get(bundle_id).copied();
    let removable: Vec<u32> = registry.entries.iter()
        .filter(|entry| entry.bundle_id == bundle_id && entry.id != keep_id && entry.dep_count == 0 && Some(entry.id) != active)
        .map(|entry| entry.id)
        .collect();
    for id in &removable { if let Some(entry) = registry.by_id(*id) { let _ = fs::remove_dir_all(PathBuf::from(&entry.path)); } registry.remove(*id); }
    registry.save(&registry_path(root))?;
    Ok(removable)
}

/// 对所有有 active 映射的 bundle 执行旧实例清理（`fpm update --no-keep-old` 全局分支）。
pub fn prune_all_old(root: &Path) -> io::Result<Vec<u32>> {
    let registry = Registry::load(&registry_path(root))?;
    let mut removed = Vec::new();
    for (bundle_id, keep) in &registry.active { removed.extend(prune_old(root, bundle_id, *keep)?); }
    Ok(removed)
}

pub fn sources_path(root: &Path) -> PathBuf { root.join("Config/fpm/sources.conf") }

pub struct SourceEntry { pub priority: u32, pub index: crate::SourceIndex, pub location: PathBuf }

/// 读取 `sources.conf` 中已启用的**本地**源，构建其索引（`index.json` 或扫描目录）。
/// 远程源（`type = remote`）需要网络，当前不实现（见 docs/known-issues.md）。
pub fn load_source_indexes(root: &Path) -> io::Result<Vec<SourceEntry>> {
    let text = match fs::read_to_string(sources_path(root)) { Ok(text) => text, Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()), Err(error) => return Err(error) };
    let mut out = Vec::new();
    for source in crate::source::parse_sources_conf(&text)? {
        if !source.enabled || source.source_type != "local" { continue; }
        let location = PathBuf::from(&source.location);
        let index = match fs::read_to_string(location.join("index.json")) {
            Ok(text) => serde_json::from_str(&text).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?,
            Err(_) => scan_source(&location)?,
        };
        out.push(SourceEntry { priority: source.priority, index, location });
    }
    out.sort_by_key(|entry| entry.priority);
    Ok(out)
}

fn package_candidate(path: &Path) -> bool { (path.is_dir() && path.join("manifest.json").is_file()) || matches!(path.extension().and_then(|value| value.to_str()), Some("fap") | Some("frp")) }

fn manifest_text(path: &Path) -> io::Result<String> {
    if path.is_dir() { fs::read_to_string(path.join("manifest.json")) }
    else { let (bytes, _) = archive::split_archive(&fs::read(path)?)?; Ok(String::from_utf8_lossy(&bytes).into_owned()) }
}

fn candidate_dirs(location: &Path) -> Vec<PathBuf> {
    let mut dirs = vec![location.to_path_buf()];
    let nested = location.join("packages");
    if nested.is_dir() { dirs.push(nested); }
    dirs
}

/// 扫描本地源目录，构造 `SourceIndex`（供未提供 `index.json` 的本地源）。
///
/// 读取/校验失败必须**上抛**（带路径），不能 `continue`：静默跳过会让一个
/// 瞬时 I/O 失败变成"源里没有这个包"，`fpm install` 的报错指向错误方向
/// （实测就是这样把一次目录读取失败误诊了很久）。可选的 `packages/`
/// 子目录不存在是正常情况，只有主目录读不出来才算配置错误。
pub fn scan_source(location: &Path) -> io::Result<crate::SourceIndex> {
    let mut packages = Vec::new();
    for dir in candidate_dirs(location) {
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) if dir != location && error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(io::Error::new(error.kind(), format!("{}: {error}", dir.display()))),
        };
        for entry in entries {
            let entry = entry?;
            let path = entry.path();
            if !package_candidate(&path) { continue; }
            let (report, text) = if path.is_dir() {
                let report = archive::verify_package(&path)
                    .map_err(|error| io::Error::new(error.kind(), format!("{}: {error}", path.display())))?;
                (report, manifest_text(&path)?)
            } else {
                let name = path.to_str().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, format!("{}: path is not UTF-8", path.display())))?;
                let bytes = fs::read(&path)
                    .map_err(|error| io::Error::new(error.kind(), format!("{}: {error}", path.display())))?;
                let report = archive::verify_package_bytes(name, &bytes)
                    .map_err(|error| io::Error::new(error.kind(), format!("{}: {error}", path.display())))?;
                // 用**同一份已验证字节**解析 manifest，避免第二次读盘拿到
                // 不同内容（否则索引里的 id/校验值可能与验证过的包不符）。
                let (manifest_bytes, _) = archive::split_archive(&bytes)
                    .map_err(|error| io::Error::new(error.kind(), format!("{}: {error}", path.display())))?;
                (report, String::from_utf8_lossy(&manifest_bytes).into_owned())
            };
            let manifest = parse_manifest(&text).map_err(|errors| {
                io::Error::new(io::ErrorKind::InvalidData, format!("{}: {}", path.display(), errors.join("; ")))
            })?;
            packages.push(crate::PackageRecord { bundle_id: manifest.id.clone(), bundle_type: manifest.bundle_type.clone(), version: manifest.version.clone(), arch: manifest.arch.clone(), sha256: report.package_hash.clone(), manifest_hash: Some(report.manifest_hash.clone()), channel: None });
        }
    }
    Ok(crate::SourceIndex { repository_id: "local".into(), generation: 1, issued_at: String::new(), expires_at: String::new(), packages })
}

fn find_package_file(location: &Path, bundle_id: &str, version: &str) -> Option<PathBuf> {
    for dir in candidate_dirs(location) {
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            if !package_candidate(&path) { continue; }
            let Ok(text) = manifest_text(&path) else { continue };
            if let Ok(manifest) = parse_manifest(&text) { if manifest.id == bundle_id && manifest.version == version { return Some(path); } }
        }
    }
    None
}

/// `fpm install <name>`：经 `BundleResolver`（priority-first + 可选安全例外）从本地源解析并安装。
pub fn install_by_name(root: &Path, name: &str, options: &InstallOptions, security_updates: bool) -> io::Result<InstallOutcome> {
    let sources = load_source_indexes(root)?;
    if sources.is_empty() { return Err(io::Error::new(io::ErrorKind::NotFound, "no enabled local sources configured")); }
    // 报错带上"源里实际看到了什么"，避免把"索引为空"（读目录失败/包没扫到）
    // 误报成"包不存在"。
    let available: Vec<String> = sources
        .iter()
        .flat_map(|entry| entry.index.packages.iter().map(|package| format!("{}@{}", package.bundle_id, package.version)))
        .collect();
    let refs: Vec<(u32, &crate::SourceIndex)> = sources.iter().map(|entry| (entry.priority, &entry.index)).collect();
    let selected = crate::resolver::select_source_package(&refs, name, &options.arch, "*", security_updates)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!(
            "no package '{name}' found in configured sources (arch {}; {} candidate(s): {})",
            options.arch,
            available.len(),
            if available.is_empty() { "<none>".to_string() } else { available.join(", ") },
        )))?;
    let source = &sources[selected.source];
    let file = find_package_file(&source.location, &selected.package.bundle_id, &selected.package.version)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("package {} {} not found under {}", selected.package.bundle_id, selected.package.version, source.location.display())))?;
    let outcome = install(root, &file, options)?;
    if selected.security { let _ = crate::audit::append(root, "security-update", &selected.package.bundle_id, "ok"); }
    Ok(outcome)
}

/// `fpm update`（无参数）：对每个 active 普通 bundle 从本地源解析并按需更新。
#[cfg(target_os = "forma")]
pub fn update_all_from_sources(root: &Path, channel: Option<&str>, pin: Option<&str>, security_updates: bool, dry_run: bool, options: &InstallOptions) -> io::Result<UpdateReport> {
    let mut report = UpdateReport::default();
    let sources = load_source_indexes(root)?;
    if sources.is_empty() { return Err(io::Error::new(io::ErrorKind::NotFound, "no enabled local sources configured")); }
    let refs: Vec<(u32, &crate::SourceIndex)> = sources.iter().map(|entry| (entry.priority, &entry.index)).collect();
    let active = active_map(root)?;
    for entry in crate::kernel::list()? {
        if entry.system || entry.bundle_type != "app" { continue; }
        if active.get(&entry.bundle_id) != Some(&entry.id) { continue; }
        let Some(selected) = crate::resolver::select_source_package(&refs, &entry.bundle_id, &options.arch, "*", security_updates) else { report.skipped.push(format!("{} (no candidate)", entry.name)); continue; };
        if channel.is_some() && selected.package.channel.as_deref() != channel { report.skipped.push(format!("{} (channel)", entry.name)); continue; }
        if let Some(pin) = pin { if selected.package.version != pin { report.skipped.push(format!("{} (pinned elsewhere)", entry.name)); continue; } }
        let newer = semver::Version::parse(&selected.package.version).ok() > semver::Version::parse(&entry.version).ok();
        if !newer && pin.is_none() { report.skipped.push(format!("{} (up to date)", entry.name)); continue; }
        if dry_run { report.updated.push(format!("{} {} -> {}", entry.name, entry.version, selected.package.version)); continue; }
        let source = &sources[selected.source];
        let Some(file) = find_package_file(&source.location, &selected.package.bundle_id, &selected.package.version) else { report.failed.push(format!("{} {} (file missing)", entry.name, selected.package.version)); continue; };
        match install(root, &file, options) {
            Ok(_) => { if selected.security { let _ = crate::audit::append(root, "security-update", &selected.package.bundle_id, "ok"); } report.updated.push(format!("{} {} -> {}", entry.name, entry.version, selected.package.version)); }
            Err(error) => report.failed.push(format!("{}: {error}", entry.name)),
        }
    }
    Ok(report)
}

#[cfg(not(target_os = "forma"))]
pub fn update_all_from_sources(root: &Path, channel: Option<&str>, pin: Option<&str>, security_updates: bool, dry_run: bool, options: &InstallOptions) -> io::Result<UpdateReport> {
    let mut report = UpdateReport::default();
    let sources = load_source_indexes(root)?;
    if sources.is_empty() { return Err(io::Error::new(io::ErrorKind::NotFound, "no enabled local sources configured")); }
    let refs: Vec<(u32, &crate::SourceIndex)> = sources.iter().map(|entry| (entry.priority, &entry.index)).collect();
    let registry = Registry::load(&registry_path(root))?;
    for entry in registry.entries.clone() {
        if entry.system { continue; }
        if registry.active.get(&entry.bundle_id).is_some_and(|id| *id != entry.id) { continue; }
        let Some(selected) = crate::resolver::select_source_package(&refs, &entry.bundle_id, &options.arch, "*", security_updates) else { report.skipped.push(format!("{} (no candidate)", entry.name)); continue; };
        if channel.is_some() && selected.package.channel.as_deref() != channel { report.skipped.push(format!("{} (channel)", entry.name)); continue; }
        if let Some(pin) = pin { if selected.package.version != pin { report.skipped.push(format!("{} (pinned elsewhere)", entry.name)); continue; } }
        let newer = semver::Version::parse(&selected.package.version).ok() > semver::Version::parse(&entry.version).ok();
        if !newer && pin.is_none() { report.skipped.push(format!("{} (up to date)", entry.name)); continue; }
        if dry_run { report.updated.push(format!("{} {} -> {}", entry.name, entry.version, selected.package.version)); continue; }
        let source = &sources[selected.source];
        let Some(file) = find_package_file(&source.location, &selected.package.bundle_id, &selected.package.version) else { report.failed.push(format!("{} {} (file missing)", entry.name, selected.package.version)); continue; };
        match install(root, &file, options) {
            Ok(_) => { if selected.security { let _ = crate::audit::append(root, "security-update", &selected.package.bundle_id, "ok"); } report.updated.push(format!("{} {} -> {}", entry.name, entry.version, selected.package.version)); }
            Err(error) => report.failed.push(format!("{}: {error}", entry.name)),
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trust::TrustedKey;
    use ed25519_dalek::{Signer, SigningKey};
    use sha2::{Digest, Sha256};
    use std::time::{SystemTime, UNIX_EPOCH};

    fn key() -> SigningKey { SigningKey::from_bytes(&[21; 32]) }
    fn trusted(key: &SigningKey) -> TrustedKey { TrustedKey { key_id: "forma-release".into(), public_key: key.verifying_key().to_bytes(), epoch: 1 } }
    fn options(key: &SigningKey) -> InstallOptions { InstallOptions { key: Some(trusted(key)), ..InstallOptions::default() } }
    fn root(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("fpm-life-{}-{}-{}", std::process::id(), name, SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        crate::ensure_dir(&dir).unwrap();
        dir
    }

    fn append<W: io::Write>(builder: &mut tar::Builder<W>, name: &str, bytes: &[u8]) -> io::Result<()> {
        let mut header = tar::Header::new_gnu();
        header.set_size(bytes.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        builder.append_data(&mut header, name, bytes)
    }

    fn signed_package(key: &SigningKey, id: &str, name: &str, version: &str, is_runtime: bool, entry: &str, deps: &[(&str, &str)]) -> Vec<u8> {
        let content = b"payload\n".to_vec();
        let mut checksums = serde_json::Map::new();
        checksums.insert(entry.to_string(), serde_json::Value::String(format!("sha256-{}", hex::encode(Sha256::digest(&content)))));
        let mut manifest = serde_json::json!({ "id": id, "name": name, "version": version, "arch": "x86_64", "min_kernel_abi": 1, "entry": entry, "files": [entry] });
        manifest["type"] = serde_json::json!(if is_runtime { "runtime" } else { "app" });
        if is_runtime {
            manifest["exports"] = serde_json::json!({ "host": entry });
        } else {
            manifest["permission_schema"] = serde_json::json!(1);
            manifest["permissions"] = serde_json::json!(["fs:read:/Home/$SELF"]);
        }
        if !deps.is_empty() {
            let runtimes: Vec<serde_json::Value> = deps.iter().map(|(id, range)| serde_json::json!({ "id": id, "version": range })).collect();
            manifest["dependencies"] = serde_json::json!({ "runtimes": runtimes });
        }
        manifest["checksums"] = serde_json::Value::Object(checksums);
        let raw = serde_json::to_vec(&manifest).unwrap();
        let hash = archive::manifest_hash(&raw).unwrap();
        let message = archive::signature_payload(&hash, &[(entry.to_string(), content.clone())]);
        let signature = key.sign(&message);
        manifest["integrity"] = serde_json::json!({ "manifest_hash": hash, "files": [entry] });
        manifest["signature"] = serde_json::json!({ "key_id": "forma-release", "epoch": 1, "sig": hex::encode(signature.to_bytes()) });
        let mut out = Vec::new();
        let mut builder = tar::Builder::new(&mut out);
        append(&mut builder, "manifest.json", &serde_json::to_vec(&manifest).unwrap()).unwrap();
        append(&mut builder, entry, &content).unwrap();
        builder.finish().unwrap();
        drop(builder);
        out
    }

    fn versioned_app(key: &SigningKey, version: &str, content: &[u8]) -> Vec<u8> {
        let entry = "bin/editor";
        let content = content.to_vec();
        let mut manifest = serde_json::json!({ "id": "org.forma.editor", "name": "Editor", "type": "app", "version": version, "arch": "x86_64", "min_kernel_abi": 1, "permission_schema": 1, "entry": entry, "files": [entry], "permissions": ["fs:read:/Home/$SELF"] });
        manifest["checksums"] = serde_json::json!({ entry: format!("sha256-{}", hex::encode(Sha256::digest(&content))) });
        let raw = serde_json::to_vec(&manifest).unwrap();
        let hash = archive::manifest_hash(&raw).unwrap();
        let message = archive::signature_payload(&hash, &[(entry.to_string(), content.clone())]);
        let signature = key.sign(&message);
        manifest["integrity"] = serde_json::json!({ "manifest_hash": hash, "files": [entry] });
        manifest["signature"] = serde_json::json!({ "key_id": "forma-release", "epoch": 1, "sig": hex::encode(signature.to_bytes()) });
        let mut out = Vec::new();
        let mut builder = tar::Builder::new(&mut out);
        append(&mut builder, "manifest.json", &serde_json::to_vec(&manifest).unwrap()).unwrap();
        append(&mut builder, entry, &content).unwrap();
        builder.finish().unwrap();
        drop(builder);
        out
    }

    #[test]
    fn applies_delta_for_installed_base() {
        let signing = key();
        let root = root("delta");
        let opts = options(&signing);
        let base = versioned_app(&signing, "1.0.0", b"v1\n");
        let target = versioned_app(&signing, "1.1.0", b"v2\n");
        install_bytes(&root, "editor.fap", &base, &opts).unwrap();
        let delta = crate::delta::build(&base, &target, "forma-release", 1, &signing).unwrap();
        let outcome = install_delta_for_bundle(&root, "org.forma.editor", &delta, &opts).unwrap();
        assert_eq!(outcome.version, "1.1.0");
        assert_eq!(info(&root, "Editor").unwrap().0.version, "1.1.0");
        // base 不在（版本不匹配）时拒绝
        let missing = install_delta_for_bundle(&root, "org.forma.runtime", &delta, &opts);
        assert!(missing.is_err());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn installs_lists_exports_and_removes_local_bundle() {
        let signing = key();
        let root = root("editor");
        let app = signed_package(&signing, "org.forma.editor", "Editor", "1.0.0", false, "bin/editor", &[]);
        let outcome = install_bytes(&root, "editor.fap", &app, &options(&signing)).unwrap();
        assert_eq!(outcome.version, "1.0.0");
        assert!(Path::new(&outcome.path).join("bin/editor").exists());
        assert_eq!(list(&root).unwrap().len(), 1);
        let (entry, manifest) = info(&root, "Editor").unwrap();
        assert_eq!(entry.bundle_id, "org.forma.editor");
        assert_eq!(manifest.entry.as_deref(), Some("bin/editor"));
        verify_installed(&root, "Editor").unwrap();
        let exported = root.join("editor-export.fap");
        export(&root, "Editor", &exported).unwrap();
        archive::verify_package(&exported).unwrap();
        let removed = remove(&root, "Editor", true).unwrap();
        assert_eq!(removed.name, "Editor");
        assert!(list(&root).unwrap().is_empty());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn tracks_runtime_dep_count_and_gc() {
        let signing = key();
        let root = root("deps");
        let opts = options(&signing);
        let runtime = signed_package(&signing, "org.dotnet.runtime", "dotnet", "8.0.0", true, "bin/dotnet", &[]);
        let runtime_outcome = install_bytes(&root, "dotnet.frp", &runtime, &opts).unwrap();
        let app = signed_package(&signing, "org.forma.editor", "Editor", "1.0.0", false, "bin/editor", &[("org.dotnet.runtime", ">=8.0")]);
        let app_outcome = install_bytes(&root, "editor.fap", &app, &opts).unwrap();
        let state = registry(&root).unwrap();
        assert_eq!(state.by_id(runtime_outcome.id).unwrap().dep_count, 1);
        assert_eq!(app_outcome.resolved_runtimes, vec![runtime_outcome.id]);
        let removed = remove(&root, "Editor", true).unwrap();
        assert_eq!(removed.orphans, vec!["dotnet".to_string()]);
        let eligible = gc(&root, false).unwrap();
        assert_eq!(eligible.len(), 1);
        assert_eq!(registry(&root).unwrap().entries.len(), 0);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn rejects_architecture_mismatch_and_missing_runtime() {
        let signing = key();
        let root = root("reject");
        let app = signed_package(&signing, "org.forma.editor", "Editor", "1.0.0", false, "bin/editor", &[]);
        let mismatched = InstallOptions { arch: "aarch64".into(), key: Some(trusted(&signing)), ..InstallOptions::default() };
        assert!(install_bytes(&root, "editor.fap", &app, &mismatched).is_err());
        let dependent = signed_package(&signing, "org.forma.editor", "Editor", "1.0.0", false, "bin/editor", &[("org.dotnet.runtime", ">=8.0")]);
        let error = install_bytes(&root, "editor.fap", &dependent, &options(&signing)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Unsupported);
        assert!(list(&root).unwrap().is_empty());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn rolls_back_to_previous_instance() {
        let signing = key();
        let root = root("rollback");
        let opts = options(&signing);
        install_bytes(&root, "editor.fap", &signed_package(&signing, "org.forma.editor", "Editor", "1.0.0", false, "bin/editor", &[]), &opts).unwrap();
        install_bytes(&root, "editor.fap", &signed_package(&signing, "org.forma.editor", "Editor", "1.1.0", false, "bin/editor", &[]), &opts).unwrap();
        assert_eq!(info(&root, "Editor").unwrap().0.version, "1.1.0");
        let rolled = rollback(&root, "Editor").unwrap();
        assert_eq!(rolled.version, "1.0.0");
        assert_eq!(info(&root, "Editor").unwrap().0.version, "1.0.0");
        fs::remove_dir_all(&root).unwrap();
    }
}
