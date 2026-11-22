// kernel/src/fpm/transaction.rs — prepare/commit/install_system 事务
//
// prepare：读 manifest → 字段校验 → 规范化 manifest_hash → 内核 Ed25519 验签
//   → 全树哈希校验 → 解析 runtime 实例 → 冻结 pending，返回 token。
//   不写可见注册表、不改引用计数、不分配实例 ID。
// commit：凭 token 取 pending，校验 final_path 与 prepare 冻结结果完全一致，
//   在写锁内分配实例 ID、写 active 映射、递增 runtime dep_count，锁外持久化。
// install_system：仅 /Config/manifests + /Apps/system/<install_root>，构造
//   system=true 条目；调用方授权由 syscall 层校验。
// install_system_index：从 /Config/manifests/system.jsonl（每行一个签名 manifest）
//   批量执行同一套校验与登记，供 init 启动时一次性装入预置系统 bundle。
use crate::entry::*;
use crate::errno::*;
use crate::fs::Fs;
use crate::integrity;
use crate::json::Json;
use crate::manifest::{self, Manifest};
use crate::trust::{self, TrustSnapshot};
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

const MAX_MANIFEST_BYTES: usize = 1 << 20;
const MAX_PENDING: usize = 32;
const STAGED_ROOT: &str = "/Apps/.staged/";
const SYSTEM_MANIFEST_ROOT: &str = "/Config/manifests/";
const SYSTEM_PAYLOAD_ROOT: &str = "/Apps/system/";

struct Pending {
    token: u64,
    manifest: Manifest,
    manifest_hash: [u8; 32],
    entry: BundleEntry,
    key_id: String,
    epoch: u64,
}

pub struct TxState {
    pending: Vec<Pending>,
    next_token: u64,
}

impl TxState {
    pub const fn new() -> Self {
        Self { pending: Vec::new(), next_token: 1 }
    }
}

fn read_file(fs: &dyn Fs, path: &str) -> Result<Vec<u8>, i32> {
    let st = fs.stat(path).ok_or(crate::errno::ENOENT)?;
    if st.is_dir || st.size == 0 || st.size as usize > MAX_MANIFEST_BYTES {
        return Err(crate::errno::EIO);
    }
    let size = st.size as usize;
    let mut buf = Vec::new();
    buf.resize(size, 0u8);
    let mut off = 0;
    while off < size {
        match fs.read_at(path, off as u64, &mut buf[off..]) {
            Some(0) => break,
            Some(n) => off += n,
            None => return Err(crate::errno::EIO),
        }
    }
    buf.truncate(off);
    Ok(buf)
}

/// 去掉 signature 与 integrity 字段后做规范化序列化。
fn canonical_without_signature(value: &Json) -> Vec<u8> {
    let mut v = value.clone();
    if let Json::Object(entries) = &mut v {
        entries.retain(|(k, _)| k != "signature" && k != "integrity");
    }
    v.to_canonical()
}

fn fixed_name(name: &str) -> [u8; NAME_LEN] {
    let mut n = [0u8; NAME_LEN];
    let bytes = name.as_bytes();
    let take = bytes.len().min(NAME_LEN - 1);
    n[..take].copy_from_slice(&bytes[..take]);
    n
}

fn policy_from_rules(rules: &[String]) -> Arc<PermissionPolicy> {
    let mut raw_rules = Vec::new();
    for rule in rules {
        if !raw_rules.is_empty() {
            raw_rules.push(0u8);
        }
        raw_rules.extend_from_slice(rule.as_bytes());
    }
    Arc::new(PermissionPolicy {
        capabilities: 0,
        raw_rules,
        default_deny: true,
    })
}

fn join_entry_path(install_path: &str, entry: &str) -> String {
    if entry.starts_with('/') {
        String::from(entry)
    } else if install_path.ends_with('/') {
        alloc::format!("{}{}", install_path, entry)
    } else {
        alloc::format!("{}/{}", install_path, entry)
    }
}

/// 从 manifest 构造待提交条目（id 暂填 0，commit 时由 registry.insert 分配）。
fn build_entry(
    manifest: &Manifest,
    install_path: &str,
    system: bool,
) -> Result<BundleEntry, i32> {
    let mut commands = Vec::new();
    for spec in &manifest.commands {
        let command_policy = if spec.permissions.is_empty() {
            None
        } else {
            Some(policy_from_rules(&spec.permissions))
        };
        let entry_path = join_entry_path(install_path, &spec.entry);
        if entry_path.len() > manifest::MAX_PATH {
            return Err(crate::errno::ENAMETOOLONG);
        }
        commands.push(BundleCommand {
            name: fixed_name(&spec.name),
            entry_path,
            entry_object_id: None,
            entry_parent: None,
            policy: command_policy,
        });
    }

    let mut flags = FLAG_ENABLED;
    if system {
        flags |= FLAG_SYSTEM;
    }

    Ok(BundleEntry {
        id: 0,
        type_: manifest.type_,
        name: fixed_name(&manifest.name),
        bundle_id: manifest.bundle_id.clone(),
        version_major: manifest.version.0,
        version_minor: manifest.version.1,
        version_patch: manifest.version.2,
        path: String::from(install_path),
        commands,
        policy: policy_from_rules(&manifest.permissions),
        flags,
        resolved_runtime_ids: Vec::new(),
        dep_count: 0,
        process_refcount: 0,
        source_type: manifest.source_type,
        min_kernel_abi: manifest.min_kernel_abi,
        integrity: BundleIntegrity {
            manifest_hash: [0u8; 32],
            files: manifest.checksums.clone(),
        },
    })
}

/// 把 runtime 约束解析为精确实例 ID（读锁内完成，无 I/O）。
fn resolve_runtimes(reg: &BundleRegistry, manifest: &Manifest) -> Result<Vec<u32>, i32> {
    if manifest.runtimes.is_empty() {
        return Ok(Vec::new());
    }
    let mut resolved: Vec<u32> = Vec::new();
    for requirement in &manifest.runtimes {
        let candidate = reg
            .iter()
            .filter(|entry| entry.type_ == TYPE_RUNTIME && entry.bundle_id == requirement.id)
            .filter(|entry| BundleRegistry::abi_compatible(entry))
            .filter(|entry| {
                requirement
                    .version
                    .as_deref()
                    .is_none_or(|constraint| {
                        manifest::version_matches(entry.version_tuple(), constraint)
                    })
            })
            .min_by_key(|entry| (core::cmp::Reverse(entry.version_tuple()), entry.id));
        let Some(entry) = candidate else {
            return Err(crate::errno::ENOENT);
        };
        if resolved.contains(&entry.id) {
            return Err(crate::errno::EINVAL);
        }
        resolved.push(entry.id);
    }
    Ok(resolved)
}

struct SignedManifest {
    manifest: Manifest,
    manifest_hash: [u8; 32],
    key_id: String,
    epoch: u64,
}

fn parse_signed_manifest(
    reg: &BundleRegistry,
    trust: Option<&TrustSnapshot>,
    raw: &[u8],
    system_install: bool,
) -> Result<SignedManifest, i32> {
    let json = Json::parse(raw).map_err(|_| crate::errno::EINVAL)?;
    let canonical = canonical_without_signature(&json);
    let manifest_hash = manifest::sha256(&canonical);
    let hash_hex = manifest::hex_encode(&manifest_hash);

    // manifest.integrity.manifest_hash 若存在必须与重算值一致。
    if let Some(declared) = json
        .get("integrity")
        .and_then(|integrity| integrity.get("manifest_hash"))
        .and_then(Json::as_str)
    {
        if manifest::decode_checksum(declared) != Some(manifest_hash) {
            return Err(crate::errno::EINVAL);
        }
    }

    let manifest = manifest::parse(&json, system_install).map_err(|_| crate::errno::EINVAL)?;

    let signature = json
        .get("signature")
        .and_then(Json::as_object)
        .ok_or(crate::errno::EPERM)?;
    let field = |name: &str| {
        signature
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value)
    };
    let key_id = String::from(
        field("key_id")
            .and_then(Json::as_str)
            .ok_or(crate::errno::EPERM)?,
    );
    let epoch = field("epoch")
        .and_then(Json::as_u64)
        .ok_or(crate::errno::EPERM)?;
    let sig_text = field("sig")
        .and_then(Json::as_str)
        .ok_or(crate::errno::EPERM)?;
    let sig = manifest::decode_hex(sig_text).ok_or(crate::errno::EPERM)?;
    let message = manifest.signature_payload(&hash_hex);
    let accepted = reg.accepted_epoch(&key_id);
    let Some(snapshot) = trust else {
        return Err(crate::errno::EPERM);
    };
    trust::verify_package_signature(snapshot, &message, &sig, &key_id, epoch, accepted)
        .map_err(|_| crate::errno::EPERM)?;

    // 包级撤销：manifest_hash 或规范化文件树哈希命中即拒绝。
    let tree_hash = manifest::tree_hash(&manifest.checksums);
    if snapshot.package_revoked(&hash_hex, &tree_hash) {
        return Err(crate::errno::EPERM);
    }

    Ok(SignedManifest {
        manifest,
        manifest_hash,
        key_id,
        epoch,
    })
}

fn load_signed_manifest(
    fs: &dyn Fs,
    reg: &BundleRegistry,
    trust: Option<&TrustSnapshot>,
    path: &str,
    system_install: bool,
) -> Result<SignedManifest, i32> {
    let raw = read_file(fs, path)?;
    parse_signed_manifest(reg, trust, &raw, system_install)
}

/// prepare：校验并暂存，返回 token。
pub fn prepare(
    fs: &dyn Fs,
    reg: &BundleRegistry,
    trust: Option<&TrustSnapshot>,
    tx: &mut TxState,
    manifest_path: &str,
) -> Result<u64, i32> {
    if !manifest_path.starts_with(STAGED_ROOT) || manifest_path.ends_with('/') {
        return Err(crate::errno::EPERM);
    }
    let signed = load_signed_manifest(fs, reg, trust, manifest_path, false)?;
    if signed.manifest.system {
        return Err(crate::errno::EPERM);
    }
    let install_path = match manifest_path.rfind('/') {
        Some(at) => &manifest_path[..at],
        None => return Err(crate::errno::EINVAL),
    };
    integrity::verify_tree(fs, install_path, &signed.manifest, false)
        .map_err(|_| crate::errno::EIO)?;
    let runtime_ids = resolve_runtimes(reg, &signed.manifest)?;

    // 注册表条目记录最终安装路径（命令 entry 也按最终路径展开）。
    let final_path = expected_final_path(&signed.manifest);
    if final_path.len() > manifest::MAX_PATH {
        return Err(crate::errno::ENAMETOOLONG);
    }
    let mut entry = build_entry(&signed.manifest, &final_path, false)?;
    entry.integrity.manifest_hash = signed.manifest_hash;
    entry.resolved_runtime_ids = runtime_ids;

    if tx.pending.len() >= MAX_PENDING {
        return Err(crate::errno::EBUSY);
    }
    let token = tx.next_token;
    tx.next_token = token.wrapping_add(1);
    tx.pending.push(Pending {
        token,
        manifest: signed.manifest,
        manifest_hash: signed.manifest_hash,
        entry,
        key_id: signed.key_id,
        epoch: signed.epoch,
    });
    Ok(token)
}

fn expected_final_path(manifest: &Manifest) -> String {
    let version = manifest.version_text();
    match manifest.type_ {
        TYPE_RUNTIME => alloc::format!(
            "/Runtimes/{}/{}",
            manifest.bundle_id,
            version
        ),
        _ => alloc::format!(
            "/Apps/user/{}/{}",
            manifest.bundle_id,
            version
        ),
    }
}

/// commit：校验 final_path 与 prepare 冻结结果一致，写注册表并持久化。
pub fn commit(
    fs: &dyn Fs,
    reg: &mut BundleRegistry,
    tx: &mut TxState,
    token: u64,
    final_path: &str,
    persist: &mut dyn FnMut(&mut BundleRegistry) -> Result<(), i32>,
) -> Result<u32, i32> {
    let at = tx
        .pending
        .iter()
        .position(|p| p.token == token)
        .ok_or(crate::errno::ENOENT)?;
    let pending = tx.pending.remove(at);

    if final_path != expected_final_path(&pending.manifest) {
        return Err(crate::errno::EINVAL);
    }
    // 最终安装目录必须是真实目录，不允许指向别处的符号链接。
    {
        let mut probe = [0u8; 8];
        if fs.readlink(final_path, &mut probe).is_some() {
            return Err(crate::errno::EPERM);
        }
        match fs.stat(final_path) {
            Some(stat) if stat.is_dir => {}
            _ => return Err(crate::errno::ENOENT),
        }
    }
    let final_manifest_path = alloc::format!("{}/manifest.json", final_path);
    let raw = read_file(fs, &final_manifest_path)?;
    let json = Json::parse(&raw).map_err(|_| crate::errno::EINVAL)?;
    let final_hash = manifest::sha256(&canonical_without_signature(&json));
    if final_hash != pending.manifest_hash {
        return Err(crate::errno::EBUSY);
    }
    let final_manifest =
        manifest::parse(&json, false).map_err(|_| crate::errno::EINVAL)?;
    integrity::verify_tree(fs, final_path, &final_manifest, false)
        .map_err(|_| crate::errno::EIO)?;

    if let Some(accepted) = reg.accepted_epoch(&pending.key_id) {
        if pending.epoch < accepted {
            return Err(crate::errno::EPERM);
        }
    }
    for rid in &pending.entry.resolved_runtime_ids {
        let Some(runtime) = reg.by_id_mut(*rid) else {
            return Err(crate::errno::EBUSY);
        };
        runtime.dep_count = runtime.dep_count.saturating_add(1);
        runtime.flags &= !FLAG_ORPHANED;
    }
    reg.note_epoch(&pending.key_id, pending.epoch);
    let new_id = reg.insert(pending.entry);
    persist(reg)?;
    Ok(new_id)
}

/// install_system：仅系统路径，构造 system=true 条目并直接提交。
pub fn install_system(
    fs: &dyn Fs,
    reg: &mut BundleRegistry,
    trust: Option<&TrustSnapshot>,
    tx: &mut TxState,
    manifest_path: &str,
    persist: &mut dyn FnMut(&mut BundleRegistry) -> Result<(), i32>,
) -> Result<u32, i32> {
    if !manifest_path.starts_with(SYSTEM_MANIFEST_ROOT) || manifest_path.ends_with('/') {
        return Err(crate::errno::EPERM);
    }
    let signed = load_signed_manifest(fs, reg, trust, manifest_path, true)?;
    install_signed_system(fs, reg, trust, tx, signed, persist)
}

/// install_system_index：单文件索引（JSON Lines，每行一个已签名 manifest）。
/// 由 init 启动时一次性装入全部镜像预置 system bundle。
pub fn install_system_index(
    fs: &dyn Fs,
    reg: &mut BundleRegistry,
    trust: Option<&TrustSnapshot>,
    tx: &mut TxState,
    index_path: &str,
    persist: &mut dyn FnMut(&mut BundleRegistry) -> Result<(), i32>,
) -> Result<usize, i32> {
    if !index_path.starts_with(SYSTEM_MANIFEST_ROOT) || index_path.ends_with('/') {
        return Err(crate::errno::EPERM);
    }
    let raw = read_file(fs, index_path)?;
    let text = core::str::from_utf8(&raw).map_err(|_| crate::errno::EINVAL)?;
    let mut installed = 0usize;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if line.len() > MAX_MANIFEST_BYTES {
            return Err(crate::errno::EINVAL);
        }
        let signed = parse_signed_manifest(reg, trust, line.as_bytes(), true)?;
        install_signed_system(fs, reg, trust, tx, signed, persist)?;
        installed += 1;
    }
    Ok(installed)
}

fn install_signed_system(
    fs: &dyn Fs,
    reg: &mut BundleRegistry,
    trust: Option<&TrustSnapshot>,
    tx: &mut TxState,
    signed: SignedManifest,
    persist: &mut dyn FnMut(&mut BundleRegistry) -> Result<(), i32>,
) -> Result<u32, i32> {
    let _ = trust;
    let install_root = signed
        .manifest
        .install_root
        .clone()
        .unwrap_or_else(|| signed.manifest.name.clone());
    let install_path = alloc::format!("{}{}", SYSTEM_PAYLOAD_ROOT, install_root);
    integrity::verify_tree(fs, &install_path, &signed.manifest, true)
        .map_err(|_| crate::errno::EIO)?;
    let runtime_ids = resolve_runtimes(reg, &signed.manifest)?;

    let mut entry = build_entry(&signed.manifest, &install_path, true)?;
    entry.integrity.manifest_hash = signed.manifest_hash;
    entry.resolved_runtime_ids = runtime_ids;
    let target_bundle_id = entry.bundle_id.clone();

    if let Some(accepted) = reg.accepted_epoch(&signed.key_id) {
        if signed.epoch < accepted {
            return Err(crate::errno::EPERM);
        }
    }
    for rid in &entry.resolved_runtime_ids {
        let Some(runtime) = reg.by_id_mut(*rid) else {
            return Err(crate::errno::EBUSY);
        };
        runtime.dep_count = runtime.dep_count.saturating_add(1);
        runtime.flags &= !FLAG_ORPHANED;
    }
    reg.note_epoch(&signed.key_id, signed.epoch);
    // init 每次启动都会从 /Config/manifests/system.jsonl 重放；同 bundle_id 原地替换，
    // 保持实例 ID 稳定，避免重复注册。
    let existing = reg
        .iter()
        .find(|entry| entry.is_system() && entry.bundle_id == target_bundle_id)
        .map(|entry| entry.id);
    let new_id = match existing {
        Some(id) => {
            entry.id = id;
            let bundle_id = entry.bundle_id.clone();
            reg.entries[id as usize - 1] = Some(entry);
            reg.set_active(&bundle_id, id);
            id
        }
        None => reg.insert(entry),
    };
    persist(reg)?;
    Ok(new_id)
}

/// 读取已安装实例的 manifest 并做完整校验（供 verify_bundle 使用）。
pub fn verify_installed(
    fs: &dyn Fs,
    reg: &BundleRegistry,
    entry: &BundleEntry,
) -> Result<(), (&'static str, String)> {
    let manifest_path = alloc::format!("{}/manifest.json", entry.path);
    let raw = read_file(fs, &manifest_path)
        .map_err(|_| ("missing manifest", manifest_path.clone()))?;
    let json = Json::parse(&raw).map_err(|_| ("manifest parse failed", manifest_path.clone()))?;
    let hash = manifest::sha256(&canonical_without_signature(&json));
    if hash != entry.integrity.manifest_hash {
        return Err(("manifest hash mismatch", manifest_path));
    }
    let parsed = manifest::parse(&json, entry.is_system())
        .map_err(|reason| ("manifest invalid", String::from(reason)))?;
    if parsed.checksums.len() != entry.integrity.files.len()
        || parsed
            .checksums
            .iter()
            .any(|(path, _)| !entry.integrity.files.iter().any(|(frozen, _)| frozen == path))
    {
        return Err(("file list mismatch", manifest_path));
    }
    if let Some(runtime) = entry
        .resolved_runtime_ids
        .iter()
        .find(|id| reg.by_id(**id).is_none())
    {
        return Err(("missing runtime", alloc::format!("runtime {}", runtime)));
    }
    integrity::verify_tree(fs, &entry.path, &parsed, entry.is_system())
        .map_err(|error| (error.reason, error.path))
}
