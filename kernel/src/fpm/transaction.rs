// kernel/src/fpm/transaction.rs — prepare/commit/install_system 事务
//
// prepare：读 manifest → 解析 → 计算规范化 manifest_hash（排除 signature/integrity）
//   → 内核 Ed25519 验签 → 解析 runtime 实例 → 构造待提交条目，存入 pending 表，
//   返回 token；不写可见注册表、不改引用计数。
// commit：凭 token 取 pending，校验 final_path 就位，写注册表并持久化，同一写锁
//   内递增所绑 runtime 的 dep_count。
// install_system：仅系统路径调用，复用同一校验，构造 system=true 条目。
use crate::fpm::entry::*;
use crate::fpm::json::Json;
use crate::fpm::{persist_current, BUNDLE_REGISTRY};
use crate::fs_driver::FsBackend;
use crate::sync::SpinLock;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use sha2::{Digest, Sha256};

const MAX_MANIFEST_BYTES: usize = 1 << 20;
const MAX_PENDING: usize = 32;

struct Pending {
    token: u64,
    entry: BundleEntry,
    manifest_path: String,
}

static PENDING: SpinLock<Vec<Pending>> = SpinLock::new(Vec::new());
static NEXT_TOKEN: SpinLock<u64> = SpinLock::new(1);

fn read_file(path: &str) -> Result<Vec<u8>, i32> {
    let backend = FsBackend::for_path(path);
    let st = backend.stat(path).map_err(|_| crate::syscall::ENOENT)?;
    if st.is_dir || st.size == 0 || st.size as usize > MAX_MANIFEST_BYTES {
        return Err(crate::syscall::EIO);
    }
    let size = st.size as usize;
    let mut buf = Vec::new();
    buf.resize(size, 0u8);
    let mut off = 0;
    while off < size {
        match backend.read_at(path, off as u64, &mut buf[off..]) {
            Ok(0) => break,
            Ok(n) => off += n,
            Err(_) => return Err(crate::syscall::EIO),
        }
    }
    buf.truncate(off);
    Ok(buf)
}

fn decode_hex(value: &str) -> Option<Vec<u8>> {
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

fn sha256(bytes: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(bytes);
    let d = h.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&d);
    out
}

/// 去掉 signature 与 integrity 字段后做规范化序列化。
fn canonical_without_signature(value: &Json) -> Vec<u8> {
    let mut v = value.clone();
    if let Json::Object(entries) = &mut v {
        entries.retain(|(k, _)| k != "signature" && k != "integrity");
    }
    v.to_canonical()
}

fn parse_version(v: &str) -> Option<(u16, u16, u16)> {
    let parts: Vec<&str> = v.split('.').collect();
    if parts.len() != 3 {
        return None;
    }
    Some((
        parts[0].parse().ok()?,
        parts[1].parse().ok()?,
        parts[2].parse().ok()?,
    ))
}

fn fixed_name(name: &str) -> [u8; NAME_LEN] {
    let mut n = [0u8; NAME_LEN];
    let bytes = name.as_bytes();
    let take = bytes.len().min(NAME_LEN - 1);
    n[..take].copy_from_slice(&bytes[..take]);
    n
}

/// 从 manifest 构造待提交条目（id 暂填 0，commit 时由 registry.insert 分配）。
fn build_entry(manifest: &Json, install_path: &str, system: bool) -> Result<BundleEntry, i32> {
    let name = manifest.get("name").and_then(Json::as_str).ok_or(crate::syscall::EIO)?;
    let id = manifest.get("id").and_then(Json::as_str).ok_or(crate::syscall::EIO)?;
    let version = manifest.get("version").and_then(Json::as_str).ok_or(crate::syscall::EIO)?;
    let (maj, min, pat) = parse_version(version).ok_or(crate::syscall::EIO)?;
    let type_str = manifest.get("type").and_then(Json::as_str).unwrap_or("app");
    let type_ = if type_str == "runtime" { TYPE_RUNTIME } else { TYPE_APP };
    let min_abi = manifest
        .get("min_kernel_abi")
        .and_then(|v| match v {
            Json::Number(n) => n.parse().ok(),
            _ => None,
        })
        .unwrap_or(0);

    // files/checksums → integrity.files。
    let mut files = Vec::new();
    if let Some(Json::Array(list)) = manifest.get("files") {
        for f in list {
            if let Some(path) = f.as_str() {
                let hash = manifest
                    .get("checksums")
                    .and_then(|c| c.get(path))
                    .and_then(Json::as_str)
                    .and_then(|h| decode_hex(h))
                    .filter(|h| h.len() == 32);
                if let Some(h) = hash {
                    let mut a = [0u8; 32];
                    a.copy_from_slice(&h);
                    files.push((String::from(path), a));
                }
            }
        }
    }

    // runtime 依赖解析为实例 id。
    let mut resolved = Vec::new();
    if let Some(Json::Object(deps)) = manifest.get("dependencies") {
        if let Some(Json::Array(rts)) = deps.iter().find(|(k, _)| k == "runtimes").map(|(_, v)| v) {
            let reg = BUNDLE_REGISTRY.read();
            for rt in rts {
                if let Some(rid) = rt.get("id").and_then(Json::as_str) {
                    let inst = reg.resolve(rid).ok_or(crate::syscall::ENOENT)?;
                    resolved.push(inst.id);
                }
            }
        }
    }

    let source = manifest
        .get("source")
        .and_then(|s| s.get("type"))
        .and_then(Json::as_str);
    let source_type = match source {
        Some("remote") => SOURCE_REMOTE,
        Some("local") => SOURCE_LOCAL,
        _ => SOURCE_PREINSTALLED,
    };

    // 收集 manifest 声明的权限规则，按 NUL 分隔编码进 raw_rules 字节帧
    // （K4 授权时切分解析，$SELF 运行期替换）。
    let mut raw_rules = Vec::new();
    if let Some(Json::Array(list)) = manifest.get("permissions") {
        for p in list {
            if let Some(rule) = p.as_str() {
                if !raw_rules.is_empty() {
                    raw_rules.push(0u8);
                }
                raw_rules.extend_from_slice(rule.as_bytes());
            }
        }
    }
    let policy = Arc::new(PermissionPolicy { capabilities: 0, raw_rules });
    let mut flags = FLAG_ENABLED;
    if system {
        flags |= FLAG_SYSTEM;
    }

    Ok(BundleEntry {
        id: 0,
        type_,
        name: fixed_name(name),
        bundle_id: String::from(id),
        version_major: maj,
        version_minor: min,
        version_patch: pat,
        path: String::from(install_path),
        commands: Vec::new(),
        policy,
        flags,
        resolved_runtime_ids: resolved,
        dep_count: 0,
        source_type,
        min_kernel_abi: min_abi,
        integrity: BundleIntegrity { manifest_hash: [0u8; 32], files },
    })
}

/// prepare：校验并暂存，返回 token。
pub fn prepare(manifest_path: &str) -> Result<u64, i32> {
    let raw = read_file(manifest_path)?;
    let manifest = Json::parse(&raw).map_err(|_| crate::syscall::EIO)?;

    // 规范化（排除 signature/integrity）→ manifest_hash。
    let canonical = canonical_without_signature(&manifest);
    let manifest_hash = sha256(&canonical);

    // 内核 Ed25519 验签。
    let sig_hex = manifest
        .get("signature")
        .and_then(|s| s.get("sig"))
        .and_then(Json::as_str)
        .ok_or(crate::syscall::EPERM)?;
    let sig = decode_hex(sig_hex).ok_or(crate::syscall::EPERM)?;
    crate::fpm::trust::verify_package_signature(&canonical, &sig)
        .map_err(|_| crate::syscall::EPERM)?;

    // 安装目录 = manifest 所在目录。
    let install_path = match manifest_path.rfind('/') {
        Some(at) => &manifest_path[..at],
        None => return Err(crate::syscall::EIO),
    };
    let system = manifest.get("system").and_then(Json::as_bool).unwrap_or(false);
    let mut entry = build_entry(&manifest, install_path, system)?;
    entry.integrity.manifest_hash = manifest_hash;

    let mut pending = PENDING.lock();
    if pending.len() >= MAX_PENDING {
        return Err(crate::syscall::EBUSY);
    }
    let token = {
        let mut t = NEXT_TOKEN.lock();
        let v = *t;
        *t = t.wrapping_add(1);
        v
    };
    pending.push(Pending { token, entry, manifest_path: String::from(manifest_path) });
    Ok(token)
}

/// commit：校验 final_path 就位，写注册表并持久化。
pub fn commit(token: u64, final_path: &str) -> Result<u32, i32> {
    let pending_entry = {
        let mut pending = PENDING.lock();
        let at = pending.iter().position(|p| p.token == token).ok_or(crate::syscall::ENOENT)?;
        pending.remove(at)
    };
    // 校验 final manifest 存在且与 prepare 一致（同 manifest_hash）。
    let final_manifest = alloc::format!("{}/manifest.json", final_path);
    let raw = read_file(&final_manifest)?;
    let manifest = Json::parse(&raw).map_err(|_| crate::syscall::EIO)?;
    let final_hash = sha256(&canonical_without_signature(&manifest));
    if final_hash != pending_entry.entry.integrity.manifest_hash {
        return Err(crate::syscall::EBUSY);
    }

    let new_id = {
        let mut reg = BUNDLE_REGISTRY.write();
        // 同一写锁内递增所绑 runtime 的 dep_count。
        let rts = pending_entry.entry.resolved_runtime_ids.clone();
        for rid in rts {
            if let Some(rt) = reg.by_id_mut(rid) {
                rt.dep_count = rt.dep_count.saturating_add(1);
            }
        }
        reg.insert(pending_entry.entry)
    };
    persist_current()?;
    Ok(new_id)
}

/// install_system：系统路径专用，校验后直接落 system 条目，返回实例 id。
pub fn install_system(manifest_path: &str) -> Result<u32, i32> {
    let raw = read_file(manifest_path)?;
    let manifest = Json::parse(&raw).map_err(|_| crate::syscall::EIO)?;
    let canonical = canonical_without_signature(&manifest);
    let manifest_hash = sha256(&canonical);
    let sig_hex = manifest
        .get("signature")
        .and_then(|s| s.get("sig"))
        .and_then(Json::as_str)
        .ok_or(crate::syscall::EPERM)?;
    let sig = decode_hex(sig_hex).ok_or(crate::syscall::EPERM)?;
    crate::fpm::trust::verify_package_signature(&canonical, &sig)
        .map_err(|_| crate::syscall::EPERM)?;

    let install_path = match manifest_path.rfind('/') {
        Some(at) => &manifest_path[..at],
        None => return Err(crate::syscall::EIO),
    };
    let mut entry = build_entry(&manifest, install_path, true)?;
    entry.integrity.manifest_hash = manifest_hash;

    let new_id = {
        let mut reg = BUNDLE_REGISTRY.write();
        let rts = entry.resolved_runtime_ids.clone();
        for rid in rts {
            if let Some(rt) = reg.by_id_mut(rid) {
                rt.dep_count = rt.dep_count.saturating_add(1);
            }
        }
        reg.insert(entry)
    };
    persist_current()?;
    Ok(new_id)
}
