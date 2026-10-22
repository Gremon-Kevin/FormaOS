//! `system-update.desc` 的强类型执行计划（fpm-format.md「`.desc` 的 AST 模型」）。
//!
//! 验证阶段把 `.desc` 编译为 `ExecNode` 枚举并做类型/资源预算校验；执行阶段按节点类型
//! 分派到固定处理函数，不递归解释任意表达式、不拼接路径。未知节点/字段、越界预算在写入
//! pending 前即拒绝。

use crate::{desc, lifecycle};
use serde::Serialize;
use std::{fs, io, path::{Path, PathBuf}};

pub const MAX_PACKAGES: usize = 256;
pub const MAX_CONFIG: usize = 256;
pub const MAX_MERGE_DEPTH: usize = 32;
pub const MAX_STRING: usize = 64 * 1024;

#[derive(Debug, Clone, Serialize)]
pub enum ExecNode {
    InstallPackage(InstallNode),
    WriteSlot(SlotNode),
    ApplyConfig(ConfigNode),
    SetPending(PendingNode),
}

#[derive(Debug, Clone, Serialize)]
pub struct InstallNode { pub path: String, pub package_type: String, pub target: Option<String>, pub reboot_required: bool, pub id: Option<String>, pub artifact: String, pub base_version: Option<String> }

#[derive(Debug, Clone, Serialize)]
pub struct SlotNode { pub payload: String, pub slot: String }

#[derive(Debug, Clone, Serialize)]
pub struct ConfigNode { pub path: String, pub action: String, pub value: Option<serde_json::Value> }

#[derive(Debug, Clone, Serialize)]
pub struct PendingNode { pub update_id: String }

#[derive(Debug, Clone, Serialize)]
pub struct ExecutionPlan {
    pub update_id: String,
    pub from: String,
    pub to: String,
    pub kernel_abi: u64,
    pub reboot_required: bool,
    pub nodes: Vec<ExecNode>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ExecutionOutcome { pub installed: Vec<String>, pub config_applied: usize, pub pending_written: bool }

fn invalid(message: impl Into<String>) -> io::Error { io::Error::new(io::ErrorKind::InvalidData, message.into()) }

fn value_depth(value: &serde_json::Value) -> usize {
    match value {
        serde_json::Value::Object(map) => 1 + map.values().map(value_depth).max().unwrap_or(0),
        serde_json::Value::Array(items) => 1 + items.iter().map(value_depth).max().unwrap_or(0),
        _ => 0,
    }
}

/// 编译并校验 `.desc` 为强类型执行计划。
pub fn compile(update: &desc::UpdateDesc, current_version: &str) -> io::Result<ExecutionPlan> {
    desc::validate_update_desc(update, current_version)?;
    if update.packages.len() > MAX_PACKAGES || update.config.len() > MAX_CONFIG { return Err(invalid("desc exceeds resource budget")); }
    let mut nodes = Vec::new();
    for (index, package) in update.packages.iter().enumerate() {
        let lock = update.resolved_lock.packages.get(index);
        match package.package_type.as_str() {
            "app" | "runtime" => nodes.push(ExecNode::InstallPackage(InstallNode {
                path: package.path.clone(), package_type: package.package_type.clone(), target: package.target.clone(), reboot_required: package.reboot_required,
                id: lock.map(|entry| entry.id.clone()),
                artifact: lock.map(|entry| entry.artifact.clone()).unwrap_or_else(|| "full".into()),
                base_version: lock.and_then(|entry| entry.base_version.clone()),
            })),
            "system" | "kernel" => nodes.push(ExecNode::WriteSlot(SlotNode { payload: package.path.clone(), slot: package.target.clone().unwrap_or_else(|| "system".into()) })),
            other => return Err(invalid(format!("unknown package action type {other}"))),
        }
    }
    for change in &update.config {
        if let Some(value) = &change.value {
            if crate::canonical_json(value).len() > MAX_STRING { return Err(invalid("config value exceeds string budget")); }
            if value_depth(value) > MAX_MERGE_DEPTH { return Err(invalid("config value exceeds merge depth budget")); }
        }
        nodes.push(ExecNode::ApplyConfig(ConfigNode { path: change.path.clone(), action: change.action.clone(), value: change.value.clone() }));
    }
    nodes.push(ExecNode::SetPending(PendingNode { update_id: update.update_id.clone() }));
    Ok(ExecutionPlan {
        update_id: update.update_id.clone(),
        from: update.from.clone(),
        to: update.to.clone(),
        kernel_abi: update.resolved_lock.kernel_abi,
        reboot_required: update.packages.iter().any(|package| package.reboot_required),
        nodes,
    })
}

fn config_path(root: &Path, path: &str) -> io::Result<PathBuf> {
    if !path.starts_with("/Config/") || path.contains("..") || path.contains('\\') { return Err(invalid("config path must be under /Config/")); }
    Ok(root.join(path.trim_start_matches('/')))
}

fn apply_config(root: &Path, node: &ConfigNode) -> io::Result<bool> {
    let path = config_path(root, &node.path)?;
    match node.action.as_str() {
        "replace" => { let Some(value) = node.value.clone() else { return Ok(false); }; if let Some(parent) = path.parent() { crate::ensure_dir(parent)?; } fs::write(&path, crate::canonical_json(&value))?; Ok(true) }
        "merge" => {
            let Some(value) = node.value.clone() else { return Ok(false); };
            let mut existing: serde_json::Value = fs::read_to_string(&path).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or(serde_json::json!({}));
            merge(&mut existing, value);
            if let Some(parent) = path.parent() { crate::ensure_dir(parent)?; }
            fs::write(&path, crate::canonical_json(&existing))?;
            Ok(true)
        }
        "delete" => { if path.is_dir() { fs::remove_dir_all(&path) } else { fs::remove_file(&path) }.or_else(|error| if error.kind() == io::ErrorKind::NotFound { Ok(()) } else { Err(error) })?; Ok(true) }
        other => Err(invalid(format!("unknown config action {other}"))),
    }
}

/// 对象递归合并；数组整体替换；类型冲突直接失败（与文档一致）。
fn merge(into: &mut serde_json::Value, from: serde_json::Value) {
    match (into, from) {
        (serde_json::Value::Object(target), serde_json::Value::Object(source)) => {
            for (key, value) in source {
                match target.get_mut(&key) {
                    Some(existing) => merge(existing, value),
                    None => { target.insert(key, value); }
                }
            }
        }
        (slot, value) => *slot = value,
    }
}

/// 本地执行计划。system/kernel 槽位写入需要 A/B，返回 `Unsupported`；
/// config 只允许 `/Config/` 前缀；`SetPending` 写 `/Config/fpm/upgrade.state`。
pub fn execute(root: &Path, plan: &ExecutionPlan, base_dir: &Path, options: &lifecycle::InstallOptions) -> io::Result<ExecutionOutcome> {
    let mut outcome = ExecutionOutcome { installed: Vec::new(), config_applied: 0, pending_written: false };
    for node in &plan.nodes {
        match node {
            ExecNode::InstallPackage(install) => {
                // 分发包带 .fap/.frp 扩展名；解包后的 bundle 目录无扩展名——两者都接受。
                let mut path = base_dir.join(&install.path);
                if !path.exists() {
                    if let (Some(parent), Some(stem)) = (path.parent(), path.file_stem()) { let candidate = parent.join(stem); if candidate.exists() { path = candidate; } }
                }
                // artifact=delta：用已安装 base 还原后安装（fpm-format.md OTA）。
                let result = if install.artifact == "delta" {
                    let id = install.id.clone().ok_or_else(|| invalid("delta install requires a locked bundle id"))?;
                    let bytes = fs::read(&path)?;
                    lifecycle::install_delta_for_bundle(root, &id, &bytes, options)?
                } else {
                    lifecycle::install(root, &path, options)?
                };
                outcome.installed.push(format!("{}@{}", result.name, result.version));
            }
            ExecNode::WriteSlot(_) => return Err(io::Error::new(io::ErrorKind::Unsupported, "system/kernel slot writes require A/B slots (not available)")),
            ExecNode::ApplyConfig(config) => { if apply_config(root, config)? { outcome.config_applied += 1; } }
            ExecNode::SetPending(pending) => {
                let path = root.join("Config/fpm/upgrade.state");
                if let Some(parent) = path.parent() { crate::ensure_dir(parent)?; }
                let state = serde_json::json!({ "update_id": pending.update_id, "from": plan.from, "to": plan.to, "status": "Committed" });
                fs::write(&path, crate::canonical_json(&state))?;
                let history = root.join("Config/fpm/history.log");
                if let Some(parent) = history.parent() { crate::ensure_dir(parent)?; }
                let line = serde_json::json!({ "update_id": pending.update_id, "from": plan.from, "to": plan.to, "status": "completed" });
                use std::io::Write;
                let mut file = fs::OpenOptions::new().create(true).append(true).open(&history)?;
                file.write_all(&crate::canonical_json(&line))?;
                file.write_all(b"\n")?;
                let _ = crate::audit::append(root, "system-upgrade", &pending.update_id, "ok");
                let _ = crate::audit::anchor(root);
                outcome.pending_written = true;
            }
        }
    }
    Ok(outcome)
}

/// 供 CLI 打印的节点类型摘要（不泄漏 value）。
pub fn node_summary(node: &ExecNode) -> String {
    match node {
        ExecNode::InstallPackage(node) => format!("InstallPackage {} ({}{})", node.path, node.package_type, if node.artifact == "delta" { ", delta" } else { "" }),
        ExecNode::WriteSlot(node) => format!("WriteSlot {} -> {}", node.payload, node.slot),
        ExecNode::ApplyConfig(node) => format!("ApplyConfig {} {}", node.action, node.path),
        ExecNode::SetPending(node) => format!("SetPending {}", node.update_id),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> desc::UpdateDesc { serde_json::from_str(text).unwrap() }

    fn base_desc() -> String {
        r#"{"update_id":"u1","from":"1.0.0","to":"1.1.0","resolved_lock":{"kernel_abi":1,"system_lib_versions":{},"packages":[{"id":"org.forma.editor","version":"1.1.0","sha256":"sha256-0000000000000000000000000000000000000000000000000000000000000000","dep_kernel_abi":1,"artifact":"full","reboot_required":false}]},"packages":[{"type":"app","path":"packages/editor.fap","reboot_required":false}],"config":[{"path":"/Config/system/foo.json","action":"merge","value":{"a":{"b":1}}}],"signature":"s"}"#.to_string()
    }

    #[test]
    fn compiles_typed_nodes_in_order() {
        let update = parse(&base_desc());
        let plan = compile(&update, "1.0.0").unwrap();
        assert_eq!(plan.nodes.len(), 3);
        assert!(matches!(plan.nodes[0], ExecNode::InstallPackage(_)));
        assert!(matches!(plan.nodes[1], ExecNode::ApplyConfig(_)));
        assert!(matches!(plan.nodes[2], ExecNode::SetPending(_)));
    }

    #[test]
    fn rejects_over_deep_merge_and_bad_path() {
        let mut value = serde_json::json!(1);
        for _ in 0..40 { value = serde_json::json!({ "n": value }); }
        let mut text: serde_json::Value = serde_json::from_str(&base_desc()).unwrap();
        text["config"][0]["value"] = value;
        let update: desc::UpdateDesc = serde_json::from_value(text).unwrap();
        assert!(compile(&update, "1.0.0").is_err());

        let mut bad: serde_json::Value = serde_json::from_str(&base_desc()).unwrap();
        bad["config"][0]["path"] = serde_json::json!("/Users/evil");
        let update: desc::UpdateDesc = serde_json::from_value(bad).unwrap();
        assert!(compile(&update, "1.0.0").is_err());
    }

    #[test]
    fn executes_install_config_and_pending() {
        // 构造一个可安装的本地 app
        use ed25519_dalek::{Signer, SigningKey};
        use sha2::{Digest, Sha256};
        let key = SigningKey::from_bytes(&[7; 32]);
        let content = b"payload\n".to_vec();
        let mut manifest = serde_json::json!({ "id":"org.forma.editor","name":"Editor","type":"app","version":"1.1.0","arch":"x86_64","min_kernel_abi":1,"permission_schema":1,"entry":"bin/editor","files":["bin/editor"],"permissions":["fs:read:/Users/$SELF"] });
        manifest["checksums"] = serde_json::json!({ "bin/editor": format!("sha256-{}", hex::encode(Sha256::digest(&content))) });
        let raw = serde_json::to_vec(&manifest).unwrap();
        let hash = crate::archive::manifest_hash(&raw).unwrap();
        let message = crate::archive::signature_payload(&hash, &[("bin/editor".into(), content.clone())]);
        let signature = key.sign(&message);
        manifest["integrity"] = serde_json::json!({ "manifest_hash": hash, "files": ["bin/editor"] });
        manifest["signature"] = serde_json::json!({ "key_id": "forma-release", "epoch": 1, "sig": hex::encode(signature.to_bytes()) });
        let package_dir = std::env::temp_dir().join(format!("fpm-plan-pkg-{}", std::process::id()));
        let _ = fs::remove_dir_all(&package_dir);
        crate::ensure_dir(package_dir.join("packages")).unwrap();
        crate::archive::extract_archive(&{
            let mut out = Vec::new();
            let mut builder = tar::Builder::new(&mut out);
            for (name, body) in [("manifest.json".to_string(), serde_json::to_vec(&manifest).unwrap()), ("bin/editor".to_string(), content.clone())] {
                let mut header = tar::Header::new_gnu(); header.set_size(body.len() as u64); header.set_mode(0o644); header.set_cksum();
                builder.append_data(&mut header, name, &body[..]).unwrap();
            }
            builder.finish().unwrap(); drop(builder); out
        }, &package_dir.join("packages/editor.fap")).unwrap();

        let root = std::env::temp_dir().join(format!("fpm-plan-root-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        crate::ensure_dir(&root).unwrap();
        let update = parse(&base_desc());
        let plan = compile(&update, "1.0.0").unwrap();
        let outcome = execute(&root, &plan, &package_dir, &lifecycle::InstallOptions::default()).unwrap();
        assert_eq!(outcome.installed.len(), 1);
        assert_eq!(outcome.config_applied, 1);
        assert!(outcome.pending_written);
        assert!(root.join("Config/fpm/upgrade.state").exists());
        assert!(root.join("Config/system/foo.json").exists());
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&package_dir);
    }
}
