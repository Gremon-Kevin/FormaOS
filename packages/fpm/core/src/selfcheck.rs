//! 设备内自检：在 FormaOS 上进程内跑一遍 fpm 的完整功能链并输出 PASS/FAIL。
//!
//! 由 `fpm selfcheck` 调用。覆盖：manifest 校验、归档打包/验签、`.set`/`.fup` 容器、
//! OTA 增量包、本地安装/列表/详情/导出/回滚/GC/迁移、信任链、审计哈希链、
//! `ExecutionPlan` AST 执行、批量更新、离线更新（delta 成员）。

use crate::{archive, audit, container, delta, desc, lifecycle, plan, registry::flags, resolver, trust::{TrustKey, TrustStore, TrustedKey}, valid_sha256};
use ed25519_dalek::{Signer, SigningKey};
use semver::Version;
use sha2::{Digest, Sha256};
use std::{fs, io, path::Path};

pub struct SelfCheck { pub passed: Vec<String>, pub failed: Vec<String> }

impl SelfCheck {
    pub fn ok(&mut self, name: &str, result: io::Result<()>) {
        match result { Ok(()) => self.passed.push(name.into()), Err(error) => self.failed.push(format!("{name}: {error}")) }
    }
    pub fn is_success(&self) -> bool { self.failed.is_empty() }
}

fn invalid(message: impl Into<String>) -> io::Error { io::Error::new(io::ErrorKind::InvalidData, message.into()) }
fn signing_key() -> SigningKey { SigningKey::from_bytes(&[42; 32]) }
fn trusted(key: &SigningKey) -> TrustedKey { TrustedKey { key_id: "forma-release".into(), public_key: key.verifying_key().to_bytes(), epoch: 1 } }
fn options(key: &SigningKey) -> lifecycle::InstallOptions { lifecycle::InstallOptions { key: Some(trusted(key)), revocations: Some(TrustStore::default().revocations()), ..lifecycle::InstallOptions::default() } }

fn append<W: io::Write>(builder: &mut tar::Builder<W>, name: &str, bytes: &[u8]) -> io::Result<()> {
    let mut header = tar::Header::new_gnu();
    header.set_size(bytes.len() as u64);
    header.set_mode(0o644);
    header.set_cksum();
    builder.append_data(&mut header, name, bytes)
}

fn build_package(key: &SigningKey, id: &str, name: &str, version: &str, runtime: bool, entry: &str, content: &[u8], deps: &[(&str, &str)]) -> io::Result<Vec<u8>> {
    let mut checksums = serde_json::Map::new();
    checksums.insert(entry.to_string(), serde_json::Value::String(format!("sha256-{}", hex::encode(Sha256::digest(content)))));
    let mut manifest = serde_json::json!({ "id": id, "name": name, "version": version, "arch": "x86_64", "min_kernel_abi": 1, "entry": entry, "files": [entry] });
    manifest["type"] = serde_json::json!(if runtime { "runtime" } else { "app" });
    if runtime { manifest["exports"] = serde_json::json!({ "host": entry }); }
    else { manifest["permission_schema"] = serde_json::json!(1); manifest["permissions"] = serde_json::json!(["fs:read:/Home/$SELF"]); }
    if !deps.is_empty() {
        let runtimes: Vec<serde_json::Value> = deps.iter().map(|(id, range)| serde_json::json!({ "id": id, "version": range })).collect();
        manifest["dependencies"] = serde_json::json!({ "runtimes": runtimes });
    }
    manifest["checksums"] = serde_json::Value::Object(checksums);
    let raw = serde_json::to_vec(&manifest).map_err(io::Error::other)?;
    let hash = archive::manifest_hash(&raw)?;
    let message = archive::signature_payload(&hash, &[(entry.to_string(), content.to_vec())]);
    let signature = key.sign(&message);
    manifest["integrity"] = serde_json::json!({ "manifest_hash": hash, "files": [entry] });
    manifest["signature"] = serde_json::json!({ "key_id": "forma-release", "epoch": 1, "sig": hex::encode(signature.to_bytes()) });
    let mut out = Vec::new();
    let mut builder = tar::Builder::new(&mut out);
    append(&mut builder, "manifest.json", &serde_json::to_vec(&manifest).map_err(io::Error::other)?)?;
    append(&mut builder, entry, content)?;
    builder.finish()?;
    drop(builder);
    Ok(out)
}

fn app(key: &SigningKey, version: &str, content: &[u8]) -> io::Result<Vec<u8>> { build_package(key, "org.forma.editor", "Editor", version, false, "bin/editor", content, &[]) }
fn dep_app(key: &SigningKey, version: &str, runtime_id: &str, range: &str) -> io::Result<Vec<u8>> { build_package(key, "org.forma.gui", "Gui", version, false, "bin/gui", b"gui\n", &[(runtime_id, range)]) }
fn runtime_pkg(key: &SigningKey, version: &str) -> io::Result<Vec<u8>> { build_package(key, "org.forma.runtime", "Runtime", version, true, "bin/runtime", b"rt\n", &[]) }

/// 设备端自检：只触碰内核 registry 与 pkgcache，不依赖宿主本地后端。
#[cfg(target_os = "forma")]
fn run_device() -> SelfCheck {
    let mut check = SelfCheck { passed: Vec::new(), failed: Vec::new() };
    let entries = match crate::kernel::list() {
        Ok(entries) => entries,
        Err(error) => { check.failed.push(format!("registry/list: {error}")); return check; }
    };
    check.ok("registry/list", if entries.is_empty() { Err(invalid("empty registry")) } else { Ok(()) });
    for entry in &entries {
        check.ok(&format!("registry/verify/{}", entry.bundle_id), crate::kernel::verify(entry.id).and_then(|(valid, reason)| {
            if valid { Ok(()) } else { Err(invalid(reason)) }
        }));
    }

    // install_system 对非 init/无租约进程必须拒绝。
    check.ok(
        "security/install_system-denied",
        match crate::kernel::install_system(Path::new("/Config/manifests/__selftest_probe__.json")) {
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => Ok(()),
            Err(error) => Err(error),
            Ok(_) => Err(invalid("install_system unexpectedly authorized")),
        },
    );

    // 若 pkgcache 提供了 hello 且当前未安装，完整跑一遍 install/verify/remove。
    let already = entries.iter().any(|entry| entry.bundle_id == "org.forma.hello");
    if !already {
        let options = lifecycle::InstallOptions::default();
        let installed = lifecycle::install_by_name(Path::new("/"), "org.forma.hello", &options, false);
        check.ok("pkgcache/install-hello", installed.map(|_| ()));
        check.ok("pkgcache/verify-hello", lifecycle::verify_installed_status(Path::new("/"), "org.forma.hello").and_then(|(valid, reason, _)| {
            if valid { Ok(()) } else { Err(invalid(reason)) }
        }));
        check.ok("pkgcache/remove-hello", lifecycle::remove(Path::new("/"), "org.forma.hello", true).map(|_| ()));
    }
    check
}

/// 统一入口：设备端走内核 registry，自检不依赖宿主本地后端。
#[cfg(target_os = "forma")]
pub fn run(_root: &Path) -> SelfCheck {
    run_device()
}

/// 在 `root` 下跑完整自检（宿主）。
#[cfg(not(target_os = "forma"))]
pub fn run(root: &Path) -> SelfCheck {
    let key = signing_key();
    let opts = options(&key);
    let mut check = SelfCheck { passed: Vec::new(), failed: Vec::new() };
    let _ = fs::remove_dir_all(root);
    if let Err(error) = crate::ensure_dir(root) { check.failed.push(format!("prepare root: {error}")); return check; }

    // 0. 文件系统原语（隔离 Forma 与宿主的差异：create_dir_all / write / rename）
    check.ok("fs/roundtrip", (|| {
        let dir = root.join("fs/sub/deep");
        crate::ensure_dir(&dir).map_err(|error| invalid(format!("ensure_dir: {error}")))?;
        fs::write(dir.join("file.txt"), b"hello").map_err(|error| invalid(format!("write: {error}")))?;
        if fs::read_to_string(dir.join("file.txt")).map_err(|error| invalid(format!("read: {error}")))? != "hello" { return Err(invalid("readback")); }
        fs::rename(dir.join("file.txt"), dir.join("moved.txt")).map_err(|error| invalid(format!("rename: {error}")))?;
        if !dir.join("moved.txt").exists() { return Err(invalid("rename result")); }
        Ok(())
    })());

    // 1. manifest 校验（正/反）
    check.ok("manifest/valid", (|| {
        let text = r#"{"id":"org.forma.editor","name":"Editor","type":"app","version":"1.0.0","arch":"x86_64","min_kernel_abi":1,"permission_schema":1,"entry":"bin/editor","files":["bin/editor"],"checksums":{"bin/editor":"sha256-0000000000000000000000000000000000000000000000000000000000000000"},"permissions":["fs:read:/Home/$SELF"]}"#;
        crate::parse_manifest(text).map(|_| ()).map_err(|errors| invalid(errors.join("; ")))
    })());
    check.ok("manifest/reject-missing-id", if crate::parse_manifest(r#"{"name":"x","type":"app","version":"1.0.0","arch":"x86_64"}"#).is_err() { Ok(()) } else { Err(invalid("expected rejection")) });

    // 2. 归档验签（正/篡改）
    check.ok("archive/verify-signed", (|| {
        let package = app(&key, "1.0.0", b"v1\n")?;
        archive::verify_signed_package_bytes("editor.fap", &package, &trusted(&key), &TrustStore::default().revocations()).map(|_| ())
    })());
    check.ok("archive/reject-tampered", (|| {
        let mut package = app(&key, "1.0.0", b"v1\n")?;
        let position = package.windows(3).position(|w| w == b"v1\n").ok_or_else(|| invalid("marker missing"))?;
        package[position] = b'X';
        if archive::verify_package_bytes("editor.fap", &package).is_err() { Ok(()) } else { Err(invalid("expected rejection")) }
    })());

    // 2b. KI-4 诊断：构造 → 立即读回 循环；失败项原地重跑 5 次，区分"输入确定性"与"状态相关"
    check.ok("ki4/diagnose", (|| {
        let report = crate::probe::package_roundtrip(300);
        if report.is_clean() { return Ok(()); }
        let mut details = Vec::new();
        for (seed, error) in &report.failures {
            let mut reproducible = 0;
            for _ in 0..5 { if crate::probe::single(*seed).is_err() { reproducible += 1; } }
            details.push(format!("seed {seed}: {error} (immediate rerun reproducible {reproducible}/5)"));
        }
        Err(invalid(format!("{} mismatch(es): {}", report.failures.len(), details.join("; "))))
    })());

    // 3. `.set` 容器
    check.ok("container/set-verify", (|| {
        let package = app(&key, "1.0.0", b"v1\n")?;
        let path = root.join("suite.set");
        container::pack_container(&path, container::ContainerInput { kind: "package-set".into(), container_id: "com.example.suite".into(), arch: "x86_64".into(), os: "forma".into(), os_version: "1.0.0".into(), created_at: "2026-10-15T00:00:00Z".into(), packages: vec![container::ContainerPackageInput { path: "packages/editor.fap".into(), package_type: "app".into(), id: "org.forma.editor".into(), version: "1.0.0".into(), bytes: package, base_version: None }], update: None }, "forma-release", 1, &key)?;
        container::verify_container(&path, &trusted(&key), &TrustStore::default().revocations()).map(|_| ())
    })());

    // 4. OTA 增量包
    check.ok("delta/roundtrip", (|| {
        let base = app(&key, "1.0.0", b"v1\n")?;
        let target = app(&key, "1.1.0", b"v2\n")?;
        let bytes = delta::build(&base, &target, "forma-release", 1, &key)?;
        delta::verify(&base, &bytes, &trusted(&key), &TrustStore::default().revocations())?;
        if delta::materialize(&base, &bytes)? == target { Ok(()) } else { Err(invalid("materialized != target")) }
    })());

    // 5. 本地安装 / 列表 / 详情 / 校验
    check.ok("lifecycle/install-list-info", (|| {
        let package = app(&key, "1.0.0", b"v1\n")?;
        let outcome = lifecycle::install_bytes(root, "editor.fap", &package, &opts)?;
        if lifecycle::list(root)?.len() != 1 { return Err(invalid("list length")); }
        let (entry, manifest) = lifecycle::info(root, "Editor")?;
        if entry.bundle_id != "org.forma.editor" || manifest.entry.as_deref() != Some("bin/editor") { return Err(invalid("info mismatch")); }
        if !Path::new(&outcome.path).join("bin/editor").exists() { return Err(invalid("instance file missing")); }
        lifecycle::verify_installed(root, "Editor").map(|_| ())
    })());

    // 6. 依赖计数 + GC
    check.ok("lifecycle/dep-count-gc", (|| {
        let runtime = runtime_pkg(&key, "8.0.0")?;
        let runtime_outcome = lifecycle::install_bytes(root, "runtime.frp", &runtime, &opts)?;
        let gui = dep_app(&key, "1.0.0", "org.forma.runtime", ">=8.0")?;
        lifecycle::install_bytes(root, "gui.fap", &gui, &opts)?;
        if lifecycle::registry(root)?.by_id(runtime_outcome.id).map(|entry| entry.dep_count) != Some(1) { return Err(invalid("dep_count")); }
        let removed = lifecycle::remove(root, "Gui", true)?;
        if removed.orphans != vec!["Runtime".to_string()] { return Err(invalid("orphan list")); }
        if lifecycle::gc(root, false)?.len() != 1 { return Err(invalid("gc eligibility")); }
        Ok(())
    })());

    // 7. 导出并验回
    check.ok("lifecycle/export", (|| {
        let out = root.join("exported.fap");
        lifecycle::export(root, "Editor", &out)?;
        archive::verify_package(&out).map(|_| ())
    })());

    // 8. 回退
    check.ok("lifecycle/rollback", (|| {
        let package = app(&key, "1.2.0", b"v12\n")?;
        lifecycle::install_bytes(root, "editor.fap", &package, &opts)?;
        if lifecycle::info(root, "Editor")?.0.version != "1.2.0" { return Err(invalid("active after update")); }
        let rolled = lifecycle::rollback(root, "Editor")?;
        if rolled.version != "1.0.0" { return Err(invalid("rollback target")); }
        Ok(())
    })());

    // 9. migrate-runtimes（先装 gui 绑定 8.0.0，再装 8.1.0，再迁移）
    check.ok("lifecycle/migrate-runtimes", (|| {
        let runtime = runtime_pkg(&key, "8.0.0")?;
        lifecycle::install_bytes(root, "runtime.frp", &runtime, &opts)?;
        let gui = dep_app(&key, "1.1.0", "org.forma.runtime", ">=8.0")?;
        lifecycle::install_bytes(root, "gui.fap", &gui, &opts)?;
        let newer = runtime_pkg(&key, "8.1.0")?;
        lifecycle::install_bytes(root, "runtime.frp", &newer, &opts)?;
        let changes = lifecycle::migrate_runtimes(root, Some("Gui"))?;
        if changes.is_empty() { return Err(invalid("expected a rebinding to 8.1.0")); }
        Ok(())
    })());

    // 10. 批量更新
    check.ok("lifecycle/update-all", (|| {
        let mut index = crate::SourceIndex { repository_id: "local".into(), generation: 1, issued_at: "2026-10-15T00:00:00Z".into(), expires_at: "2030-01-01T00:00:00Z".into(), packages: Vec::new() };
        index.packages.push(crate::PackageRecord { bundle_id: "org.forma.editor".into(), bundle_type: crate::BundleType::App, version: "2.0.0".into(), arch: "x86_64".into(), sha256: "0".repeat(64), manifest_hash: None, channel: Some("stable".into()) });
        let from = root.join("packages");
        crate::ensure_dir(&from)?;
        let package = app(&key, "2.0.0", b"v20\n")?;
        fs::write(from.join("org.forma.editor-2.0.0.fap"), &package)?;
        let report = lifecycle::update_all(root, &index, &from, "x86_64", Some("stable"), None, false, &opts)?;
        if report.updated.is_empty() || !report.failed.is_empty() { return Err(invalid(format!("update report: {:?}", report))); }
        if lifecycle::info(root, "Editor")?.0.version != "2.0.0" { return Err(invalid("active after batch update")); }
        Ok(())
    })());

    // 11. 信任链
    check.ok("trust/store-roundtrip", (|| {
        let mut store = TrustStore::default();
        store.upsert(TrustKey { key_id: "forma-release".into(), public_key: "11".repeat(32), epoch: 1, role: "package".into() });
        store.revoke("forma-release", 2);
        store.rotate_root(TrustKey { key_id: "root".into(), public_key: "22".repeat(32), epoch: 1, role: "root".into() });
        store.save(root).map_err(|error| invalid(format!("save: {error}")))?;
        let loaded = TrustStore::load(root).map_err(|error| invalid(format!("load: {error}")))?;
        if loaded.keys.len() != 1 || loaded.revoked[0].revoked_epoch != 2 || loaded.root.is_none() { return Err(invalid("trust store reload")); }
        Ok(())
    })());

    // 12. 审计哈希链（含篡改检出）
    check.ok("audit/hash-chain", (|| {
        let before = audit::verify(root).map_err(|error| invalid(format!("verify0: {error}")))?.records;
        audit::append(root, "install", "Editor", "ok").map_err(|error| invalid(format!("append1: {error}")))?;
        audit::append(root, "remove", "Editor", "ok").map_err(|error| invalid(format!("append2: {error}")))?;
        if audit::verify(root).map_err(|error| invalid(format!("verify1: {error}")))?.records != before + 2 { return Err(invalid("audit records")); }
        let path = audit::log_path(root);
        let original = fs::read_to_string(&path)?;
        let mut lines: Vec<String> = original.lines().map(str::to_string).collect();
        lines[0] = lines[0].replace("\"ok\"", "\"tampered\"");
        fs::write(&path, lines.join("\n") + "\n")?;
        let detected = audit::verify(root).is_err();
        fs::write(&path, &original)?; // 还原，避免影响后续写入
        if !detected { return Err(invalid("tamper not detected")); }
        Ok(())
    })());

    // 13. ExecutionPlan AST：编译 + 执行（含 config merge 与 pending）
    check.ok("plan/compile-execute", (|| {
        let plan_root = root.join("plan");
        crate::ensure_dir(plan_root.join("packages/editor/bin"))?;
        let content = b"plan\n".to_vec();
        fs::write(plan_root.join("packages/editor/bin/editor"), &content)?;
        let mut manifest = serde_json::json!({ "id":"org.forma.editor","name":"Editor","type":"app","version":"9.9.0","arch":"x86_64","min_kernel_abi":1,"permission_schema":1,"entry":"bin/editor","files":["bin/editor"],"permissions":["fs:read:/Home/$SELF"] });
        manifest["checksums"] = serde_json::json!({ "bin/editor": format!("sha256-{}", hex::encode(Sha256::digest(&content))) });
        fs::write(plan_root.join("packages/editor/manifest.json"), serde_json::to_vec(&manifest).map_err(io::Error::other)?)?;
        let text = r#"{"update_id":"u1","from":"1.0.0","to":"1.1.0","resolved_lock":{"kernel_abi":1,"system_lib_versions":{},"packages":[{"id":"org.forma.editor","version":"9.9.0","sha256":"sha256-0000000000000000000000000000000000000000000000000000000000000000","dep_kernel_abi":1,"artifact":"full","reboot_required":false}]},"packages":[{"type":"app","path":"packages/editor.fap","reboot_required":false}],"config":[{"path":"/Config/system/shell.json","action":"merge","value":{"default_path":["/Apps/system/coreutils"]}}],"signature":"s"}"#;
        let update: desc::UpdateDesc = serde_json::from_str(text).map_err(|error| invalid(error.to_string()))?;
        let compiled = plan::compile(&update, "1.0.0")?;
        let outcome = plan::execute(&plan_root, &compiled, &plan_root, &lifecycle::InstallOptions::default()).map_err(|error| invalid(format!("execute: {error}")))?;
        if outcome.installed.len() != 1 || !outcome.pending_written { return Err(invalid("plan outcome")); }
        if !plan_root.join("Config/fpm/upgrade.state").exists() { return Err(invalid("upgrade.state")); }
        Ok(())
    })());

    // 14. 离线更新容器（delta 成员）
    check.ok("offline-update/delta-member", (|| {
        let fup_root = root.join("fup");
        crate::ensure_dir(&fup_root)?;
        let base = app(&key, "3.0.0", b"v30\n")?;
        let target = app(&key, "3.1.0", b"v31\n")?;
        lifecycle::install_bytes(&fup_root, "editor.fap", &base, &opts)?;
        let delta_bytes = delta::build(&base, &target, "forma-release", 1, &key)?;
        let desc = serde_json::json!({
            "update_id": "u-fup", "from": "1.0.0", "to": "1.1.0",
            "resolved_lock": { "kernel_abi": 1, "system_lib_versions": {}, "packages": [ { "id": "org.forma.editor", "version": "3.1.0", "sha256": format!("sha256-{}", hex::encode(Sha256::digest(&delta_bytes))), "dep_kernel_abi": 1, "artifact": "delta", "reboot_required": false, "base_version": "3.0.0", "base_tree_hash": "sha256-{}", "target_tree_hash": "sha256-{}", "fallback_sha256": "sha256-{}", "manifest_hash": "sha256-{}" } ] },
            "packages": [ { "type": "app", "path": "packages/editor.fap", "reboot_required": false } ], "config": [], "signature": "s"
        });
        // 填占位 hash（desc 校验只要求 sha256-<64hex> 形式）
        let zero = format!("sha256-{}", "0".repeat(64));
        let mut desc = desc;
        for key_name in ["base_tree_hash", "target_tree_hash", "fallback_sha256", "manifest_hash"] { desc["resolved_lock"]["packages"][0][key_name] = serde_json::json!(zero); }
        let fup = fup_root.join("update.fup");
        container::pack_container(&fup, container::ContainerInput {
            kind: "offline-update".into(), container_id: "com.example.suite".into(), arch: "x86_64".into(), os: "forma".into(), os_version: "1.1.0".into(), created_at: "2026-10-15T00:00:00Z".into(),
            packages: vec![container::ContainerPackageInput { path: "packages/editor.fap".into(), package_type: "app".into(), id: "org.forma.editor".into(), version: "3.1.0".into(), bytes: delta_bytes, base_version: Some("3.0.0".into()) }],
            update: Some(container::ContainerUpdate { update_id: "u-fup".into(), from: "1.0.0".into(), to: "1.1.0".into(), desc_path: "update.desc".into(), target_arch: "x86_64".into(), target_os_version: "1.1.0".into(), desc: serde_json::to_vec(&desc).map_err(io::Error::other)? }),
        }, "forma-release", 1, &key)?;
        let outcome = lifecycle::apply_offline_update(&fup_root, &fup, &opts)?;
        if outcome.len() != 1 || outcome[0].version != "3.1.0" { return Err(invalid("offline update outcome")); }
        Ok(())
    })());

    // 15. resolver（active 解析 + priority-first）与 flags
    check.ok("resolver/active-and-flags", (|| {
        let registry = lifecycle::registry(root)?;
        if resolver::resolve_active(&registry, "Editor").is_none() { return Err(invalid("active resolve")); }
        let _ = flags::ENABLED | flags::ORPHANED;
        if !valid_sha256(&format!("sha256-{}", "a".repeat(64))) { return Err(invalid("sha256 helper")); }
        if Version::parse("1.0.0").is_err() { return Err(invalid("semver")); }
        Ok(())
    })());

    // 16. 安全更新例外（resolver）
    check.ok("resolver/security-exception", (|| {
        let high = crate::SourceIndex { repository_id: "h".into(), generation: 1, issued_at: String::new(), expires_at: String::new(), packages: vec![record("org.x", "1.0.0", None)] };
        let low = crate::SourceIndex { repository_id: "l".into(), generation: 1, issued_at: String::new(), expires_at: String::new(), packages: vec![record("org.x", "1.1.0", Some("security"))] };
        let refs = vec![(10u32, &high), (20u32, &low)];
        let strict = resolver::select_source_package(&refs, "org.x", "x86_64", "*", false).ok_or_else(|| invalid("no strict pick"))?;
        if strict.package.version != "1.0.0" { return Err(invalid("strict should keep high priority")); }
        let relaxed = resolver::select_source_package(&refs, "org.x", "x86_64", "*", true).ok_or_else(|| invalid("no relaxed pick"))?;
        if relaxed.package.version != "1.1.0" || !relaxed.security { return Err(invalid("security exception not applied")); }
        Ok(())
    })());

    // 17. 源解析 + 按名安装（BundleResolver）
    check.ok("resolver/source-install", (|| {
        let src = root.join("src");
        let package_dir = src.join("packages/editor");
        crate::ensure_dir(package_dir.join("bin"))?;
        let content = b"src\n".to_vec();
        fs::write(package_dir.join("bin/editor"), &content)?;
        fs::write(package_dir.join("manifest.json"), signed_manifest(&key, "org.forma.editor", "Editor", "3.3.0", "bin/editor", &content)?)?;
        let index = serde_json::json!({ "repository_id": "local", "generation": 1, "issued_at": "2026-10-15T00:00:00Z", "expires_at": "2030-01-01T00:00:00Z",
            "packages": [ { "bundle_id": "org.forma.editor", "type": "app", "version": "3.3.0", "arch": "x86_64", "sha256": "0".repeat(64) } ] });
        fs::write(src.join("index.json"), serde_json::to_vec(&index).map_err(io::Error::other)?)?;
        let source_root = root.join("srcroot");
        crate::ensure_dir(source_root.join("Config/fpm"))?;
        let conf = crate::source::render_sources_conf(&[crate::source::SourceConfig { name: "local".into(), source_type: "local".into(), location: src.to_string_lossy().into_owned(), priority: 10, channel: "stable".into(), arch: "x86_64".into(), enabled: true }]);
        fs::write(source_root.join("Config/fpm/sources.conf"), conf)?;
        let outcome = lifecycle::install_by_name(&source_root, "org.forma.editor", &lifecycle::InstallOptions::default(), false)?;
        if outcome.version != "3.3.0" { return Err(invalid(format!("source install got {}", outcome.version))); }
        Ok(())
    })());

    // 18. 撤销快照管理
    check.ok("trust/revocation-snapshot", (|| {
        let mut revocations = crate::trust::load_revocations(root)?;
        revocations.packages.push(crate::trust::RevokedPackage {
            sha256: "ab".repeat(32),
            tree_hash: String::new(),
            manifest_hash: String::new(),
        });
        revocations.generation += 1;
        crate::trust::save_revocations(root, &revocations)?;
        let loaded = crate::trust::load_revocations(root)?;
        if loaded.generation != revocations.generation || loaded.packages.is_empty() { return Err(invalid("revocation snapshot roundtrip")); }
        Ok(())
    })());

    // 19. 审计链头锚定（检出尾部截断）
    check.ok("audit/anchor-truncation", (|| {
        let head = audit::anchor(root)?;
        if head.seq == 0 { return Err(invalid("expected a non-empty audit chain to anchor")); }
        let path = audit::log_path(root);
        let original = fs::read_to_string(&path)?;
        let mut lines: Vec<&str> = original.lines().filter(|line| !line.trim().is_empty()).collect();
        lines.pop();
        fs::write(&path, lines.join("\n") + "\n")?;
        let detected = audit::verify(root).is_err();
        fs::write(&path, &original)?;
        if !detected { return Err(invalid("truncation below anchor not detected")); }
        Ok(())
    })());

    // 20. `.desc` 走 delta artifact（resolved_lock.artifact=delta → 用已装 base 还原）
    check.ok("plan/delta-artifact", (|| {
        let plan_root = root.join("plandelta");
        crate::ensure_dir(&plan_root)?;
        let base = app(&key, "5.0.0", b"v50\n")?;
        let target = app(&key, "5.1.0", b"v51\n")?;
        lifecycle::install_bytes(&plan_root, "editor.fap", &base, &opts)?;
        let delta_bytes = delta::build(&base, &target, "forma-release", 1, &key)?;
        crate::ensure_dir(plan_root.join("packages"))?;
        fs::write(plan_root.join("packages/editor.fap"), &delta_bytes)?;
        let zero = format!("sha256-{}", "0".repeat(64));
        let desc_value = serde_json::json!({
            "update_id": "u-delta", "from": "1.0.0", "to": "1.1.0",
            "resolved_lock": { "kernel_abi": 1, "system_lib_versions": {}, "packages": [
                { "id": "org.forma.editor", "version": "5.1.0", "sha256": zero.clone(), "dep_kernel_abi": 1, "artifact": "delta", "reboot_required": false,
                  "base_version": "5.0.0", "base_tree_hash": zero.clone(), "target_tree_hash": zero.clone(), "fallback_sha256": zero.clone() } ] },
            "packages": [ { "type": "app", "path": "packages/editor.fap", "reboot_required": false } ],
            "config": [], "signature": "s" });
        let update: desc::UpdateDesc = serde_json::from_value(desc_value).map_err(|error| invalid(error.to_string()))?;
        let compiled = plan::compile(&update, "1.0.0")?;
        plan::execute(&plan_root, &compiled, &plan_root, &opts)?;
        if lifecycle::info(&plan_root, "Editor")?.0.version != "5.1.0" { return Err(invalid("delta plan did not install target")); }
        Ok(())
    })());

    check
}

/// 构造一份已签名的 manifest.json 字节（源目录/自检用）。
fn signed_manifest(key: &SigningKey, id: &str, name: &str, version: &str, entry: &str, content: &[u8]) -> io::Result<Vec<u8>> {
    let mut manifest = serde_json::json!({ "id": id, "name": name, "type": "app", "version": version, "arch": "x86_64", "min_kernel_abi": 1, "permission_schema": 1, "entry": entry, "files": [entry], "permissions": ["fs:read:/Home/$SELF"] });
    manifest["checksums"] = serde_json::json!({ entry: format!("sha256-{}", hex::encode(Sha256::digest(content))) });
    let raw = serde_json::to_vec(&manifest).map_err(io::Error::other)?;
    let hash = archive::manifest_hash(&raw)?;
    let message = archive::signature_payload(&hash, &[(entry.to_string(), content.to_vec())]);
    let signature = key.sign(&message);
    manifest["integrity"] = serde_json::json!({ "manifest_hash": hash, "files": [entry] });
    manifest["signature"] = serde_json::json!({ "key_id": "forma-release", "epoch": 1, "sig": hex::encode(signature.to_bytes()) });
    serde_json::to_vec(&manifest).map_err(io::Error::other)
}

fn record(bundle_id: &str, version: &str, channel: Option<&str>) -> crate::PackageRecord {
    crate::PackageRecord { bundle_id: bundle_id.into(), bundle_type: crate::BundleType::App, version: version.into(), arch: "x86_64".into(), sha256: "0".repeat(64), manifest_hash: None, channel: channel.map(str::to_string) }
}

#[cfg(test)]
mod tests {
    #[test]
    fn selfcheck_passes() {
        let root = std::env::temp_dir().join(format!("fpm-selfcheck-test-{}", std::process::id()));
        let report = super::run(&root);
        assert!(report.is_success(), "selfcheck failures: {:?}", report.failed);
        let _ = std::fs::remove_dir_all(&root);
    }
}
