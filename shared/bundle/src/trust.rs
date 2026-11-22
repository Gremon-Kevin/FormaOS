// shared/bundle/src/trust.rs — 信任快照的纯逻辑（解析 + Ed25519 验签）。
//
// 文件读取/缓存留在平台侧（内核 FsBackend、fpmd std::fs）；本模块只接受字节。
// 单一实现：内核 C2 与用户态 fpmd C3 共用同一份解析与验签规则。

use crate::json::Json;
use crate::manifest::decode_hex;
use alloc::string::String;
use alloc::vec::Vec;

#[derive(Clone)]
pub struct TrustKey {
    pub key_id: String,
    pub public_key: [u8; 32],
    pub epoch: u64,
    pub role: String,
}

#[derive(Clone)]
pub struct RevokedPackage {
    pub sha256: Option<String>,
    pub tree_hash: Option<String>,
    pub manifest_hash: Option<String>,
}

#[derive(Clone)]
pub struct TrustSnapshot {
    pub keys: Vec<TrustKey>,
    pub revoked: Vec<(String, u64)>,
    pub revoked_packages: Vec<RevokedPackage>,
}

impl TrustSnapshot {
    pub fn package_key(&self, key_id: &str) -> Option<&TrustKey> {
        self.keys
            .iter()
            .find(|key| key.key_id == key_id && key.role == "package")
    }

    pub fn revoked_epoch(&self, key_id: &str) -> Option<u64> {
        self.revoked
            .iter()
            .find(|(key, _)| key == key_id)
            .map(|(_, epoch)| *epoch)
    }

    /// 包级撤销：manifest_hash 或规范化文件树哈希命中即拒绝。
    /// 归档 sha256 内核不可得（只看到解包后的文件树），由用户态处理。
    pub fn package_revoked(&self, manifest_hash: &str, tree_hash: &str) -> bool {
        self.revoked_packages.iter().any(|package| {
            package
                .manifest_hash
                .as_deref()
                .is_some_and(|value| normalize_hex(value) == manifest_hash)
                || package
                    .tree_hash
                    .as_deref()
                    .is_some_and(|value| normalize_hex(value) == tree_hash)
        })
    }
}

fn normalize_hex(value: &str) -> &str {
    value.strip_prefix("sha256-").unwrap_or(value)
}

fn decode_hex_32(value: &str) -> Option<[u8; 32]> {
    if value.len() != 64 {
        return None;
    }
    let bytes = decode_hex(value)?;
    let mut out = [0u8; 32];
    out.copy_from_slice(&bytes);
    Some(out)
}

fn optional_string(item: &Json, name: &str) -> Option<String> {
    item.get(name).and_then(Json::as_str).map(String::from)
}

fn parse_revoked_packages(root: &Json) -> Vec<RevokedPackage> {
    let mut out = Vec::new();
    let Some(list) = root.get("packages").and_then(Json::as_array) else {
        return out;
    };
    for item in list {
        let sha256 = optional_string(item, "sha256");
        let tree_hash = optional_string(item, "tree_hash");
        let manifest_hash = optional_string(item, "manifest_hash");
        if sha256.is_some() || tree_hash.is_some() || manifest_hash.is_some() {
            out.push(RevokedPackage { sha256, tree_hash, manifest_hash });
        }
    }
    out
}

pub fn parse_snapshot(raw: &[u8]) -> Option<TrustSnapshot> {
    let root = Json::parse(raw).ok()?;
    let mut keys = Vec::new();
    if let Some(list) = root.get("keys").and_then(Json::as_array) {
        for item in list {
            let key_id = item.get("key_id").and_then(Json::as_str)?;
            let public_key = item.get("public_key").and_then(Json::as_str)?;
            let epoch = item.get("epoch").and_then(Json::as_u64)?;
            let role = item.get("role").and_then(Json::as_str).unwrap_or("package");
            let public_key = decode_hex_32(public_key)?;
            keys.push(TrustKey {
                key_id: String::from(key_id),
                public_key,
                epoch,
                role: String::from(role),
            });
        }
    }
    let mut revoked = Vec::new();
    if let Some(list) = root.get("revoked").and_then(Json::as_array) {
        for item in list {
            let key_id = item.get("key_id").and_then(Json::as_str)?;
            let epoch = item.get("revoked_epoch").and_then(Json::as_u64)?;
            revoked.push((String::from(key_id), epoch));
        }
    }
    Some(TrustSnapshot { keys, revoked, revoked_packages: parse_revoked_packages(&root) })
}

/// 合并独立撤销快照中的 key 撤销（取 epoch 最大值）。
pub fn merge_revocations(snapshot: &mut TrustSnapshot, revocation: &[u8]) {
    let Ok(json) = Json::parse(revocation) else { return };
    let Some(list) = json.get("keys").and_then(Json::as_array) else { return };
    for item in list {
        let Some(key_id) = item.get("key_id").and_then(Json::as_str) else { continue };
        let Some(epoch) = item.get("revoked_epoch").and_then(Json::as_u64) else { continue };
        if let Some(slot) = snapshot.revoked.iter_mut().find(|(key, _)| key == key_id) {
            slot.1 = slot.1.max(epoch);
        } else {
            snapshot.revoked.push((String::from(key_id), epoch));
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerifyError {
    NoKey,
    BadKey,
    BadSignature,
    Revoked,
    StaleEpoch,
    EpochRollback,
}

pub fn verify_package_signature(
    snapshot: &TrustSnapshot,
    message: &[u8],
    signature: &[u8],
    key_id: &str,
    signature_epoch: u64,
    accepted_epoch: Option<u64>,
) -> Result<(), VerifyError> {
    let Some(key) = snapshot.package_key(key_id) else {
        return Err(VerifyError::NoKey);
    };
    if signature_epoch < key.epoch {
        return Err(VerifyError::StaleEpoch);
    }
    if let Some(accepted) = accepted_epoch {
        if signature_epoch < accepted {
            return Err(VerifyError::EpochRollback);
        }
    }
    if let Some(revoked_epoch) = snapshot.revoked_epoch(key_id) {
        if signature_epoch <= revoked_epoch {
            return Err(VerifyError::Revoked);
        }
    }
    verify_with_key(&key.public_key, message, signature)
}

pub fn verify_with_key(
    pubkey: &[u8; 32],
    message: &[u8],
    signature: &[u8],
) -> Result<(), VerifyError> {
    use ed25519_dalek::{Verifier, VerifyingKey};
    if signature.len() != 64 {
        return Err(VerifyError::BadSignature);
    }
    let vk = VerifyingKey::from_bytes(pubkey).map_err(|_| VerifyError::BadKey)?;
    let sig = ed25519_dalek::Signature::from_slice(signature)
        .map_err(|_| VerifyError::BadSignature)?;
    vk.verify(message, &sig)
        .map_err(|_| VerifyError::BadSignature)
}
