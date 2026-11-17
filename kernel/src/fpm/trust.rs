// kernel/src/fpm/trust.rs — 内核信任根读取与 Ed25519 验签原语（只读）
//
// trust.json 结构（/Config/fpm/trust/trust.json）：
//   { "root": {...}|null,
//     "keys": [{ "key_id", "public_key": "<64 hex>", "epoch", "role" }],
//     "revoked": [{ "key_id", "revoked_epoch" }] }
//
// 内核只消费 role="package" 的 key。快照按 (mtime,size) 缓存，prepare 只读内存；
// 文件被用户态受控接口更新后，下一次 prepare 自动重载。
use crate::fs_driver::FsBackend;
use crate::fpm::json::Json;
use crate::sync::SpinLock;
use alloc::string::String;
use alloc::vec::Vec;

const TRUST_PATH: &str = "/Config/fpm/trust/trust.json";
const REVOCATION_PATH: &str = "/Config/fpm/revocation.snapshot";
const MAX_TRUST_BYTES: usize = 64 * 1024;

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

struct Cached {
    mtime: u64,
    size: u64,
    revocation_mtime: u64,
    revocation_size: u64,
    snapshot: TrustSnapshot,
}

static CACHE: SpinLock<Option<Cached>> = SpinLock::new(None);

fn read_full(path: &str) -> Option<Vec<u8>> {
    let backend = FsBackend::for_path(path);
    let st = backend.stat(path).ok()?;
    if st.is_dir || st.size == 0 || st.size as usize > MAX_TRUST_BYTES {
        return None;
    }
    let size = st.size as usize;
    let mut buf = Vec::new();
    buf.resize(size, 0u8);
    let mut off = 0usize;
    while off < size {
        match backend.read_at(path, off as u64, &mut buf[off..]) {
            Ok(0) => break,
            Ok(n) => off += n,
            Err(_) => return None,
        }
    }
    buf.truncate(off);
    Some(buf)
}

fn decode_hex_32(value: &str) -> Option<[u8; 32]> {
    if value.len() != 64 {
        return None;
    }
    let bytes = crate::fpm::manifest::decode_hex(value)?;
    let mut out = [0u8; 32];
    out.copy_from_slice(&bytes);
    Some(out)
}

fn parse_snapshot(raw: &[u8]) -> Option<TrustSnapshot> {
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
    Some(TrustSnapshot {
        keys,
        revoked,
        revoked_packages: parse_revoked_packages(&root),
    })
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
            out.push(RevokedPackage {
                sha256,
                tree_hash,
                manifest_hash,
            });
        }
    }
    out
}

/// 当前信任快照。文件不可读时返回 None（prepare 随后拒绝）。
pub fn snapshot() -> Option<TrustSnapshot> {
    let backend = FsBackend::for_path(TRUST_PATH);
    let st = backend.stat(TRUST_PATH).ok()?;
    if st.is_dir || st.size == 0 {
        return None;
    }
    let revocation_stat = FsBackend::for_path(REVOCATION_PATH)
        .stat(REVOCATION_PATH)
        .ok()
        .filter(|stat| !stat.is_dir);
    {
        let cache = CACHE.lock();
        if let Some(cached) = cache.as_ref() {
            let revocation_unchanged = match revocation_stat {
                Some(stat) => {
                    cached.revocation_mtime == stat.mtime
                        && cached.revocation_size == stat.size
                }
                None => cached.revocation_mtime == 0,
            };
            if cached.mtime == st.mtime && cached.size == st.size && revocation_unchanged {
                return Some(cached.snapshot.clone());
            }
        }
    }
    let raw = read_full(TRUST_PATH)?;
    let mut snapshot = parse_snapshot(&raw)?;
    // 可选：独立的撤销快照与 trust.json 的 revoked 合并（key 撤销取并集）。
    if let Some(revocation) = read_full(REVOCATION_PATH) {
        if let Ok(json) = Json::parse(&revocation) {
            if let Some(list) = json.get("keys").and_then(Json::as_array) {
                for item in list {
                    let Some(key_id) = item.get("key_id").and_then(Json::as_str) else {
                        continue;
                    };
                    let Some(epoch) = item.get("revoked_epoch").and_then(Json::as_u64) else {
                        continue;
                    };
                    if let Some(slot) = snapshot
                        .revoked
                        .iter_mut()
                        .find(|(key, _)| key == key_id)
                    {
                        slot.1 = slot.1.max(epoch);
                    } else {
                        snapshot.revoked.push((String::from(key_id), epoch));
                    }
                }
            }
        }
    }
    *CACHE.lock() = Some(Cached {
        mtime: st.mtime,
        size: st.size,
        revocation_mtime: revocation_stat.map(|stat| stat.mtime).unwrap_or(0),
        revocation_size: revocation_stat.map(|stat| stat.size).unwrap_or(0),
        snapshot: snapshot.clone(),
    });
    Some(snapshot)
}

/// 密码学/输入错误（统一精简，不向调用方暴露内部细节）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerifyError {
    NoKey,
    BadKey,
    BadSignature,
    Revoked,
    StaleEpoch,
    EpochRollback,
}

/// 错误 → Security 域诊断码（不输出公钥/签名材料）。
fn diag_failure(error: VerifyError, key_id: &str, epoch: u64, accepted: Option<u64>) {
    let code = match error {
        VerifyError::NoKey => 100,
        VerifyError::BadKey => 101,
        VerifyError::BadSignature => 102,
        VerifyError::Revoked => 103,
        VerifyError::StaleEpoch => 104,
        VerifyError::EpochRollback => 105,
    };
    // key_id 只以稳定哈希出现在诊断参数里，避免把标识符+epoch 组合泄进日志。
    let key_hash = key_id
        .bytes()
        .fold(0xcbf29ce484222325u64, |hash, byte| {
            (hash ^ byte as u64).wrapping_mul(0x100000001b3)
        });
    crate::diag::emit(
        crate::diag::Domain::Security,
        code,
        key_hash,
        epoch,
        accepted.unwrap_or(0),
    );
}

/// boot 阶段预热信任快照（文档要求内存快照，prepare 只读内存）。
/// 返回 package key 数量；文件缺失/损坏返回 0 并记诊断。
pub fn prime() -> usize {
    match snapshot() {
        Some(snapshot) => {
            let package_keys = snapshot
                .keys
                .iter()
                .filter(|key| key.role == "package")
                .count();
            crate::diag::emit(
                crate::diag::Domain::Security,
                110,
                snapshot.keys.len() as u64,
                package_keys as u64,
                snapshot.revoked.len() as u64,
            );
            package_keys
        }
        None => {
            crate::diag::emit(crate::diag::Domain::Security, 111, 0, 0, 0);
            0
        }
    }
}

/// 包级撤销查询（trust + revocation.snapshot 合并后的快照）。
pub fn package_revoked(manifest_hash: &str, tree_hash: &str) -> bool {
    snapshot()
        .is_some_and(|snapshot| snapshot.package_revoked(manifest_hash, tree_hash))
}

/// 用 package 信任根公钥验签。
/// 校验：key 存在且 role=package；signature epoch ≥ key epoch；未被撤销；
/// 且不低于注册表里该 key 已接受的最大 epoch（防重放/降级）。
pub fn verify_package_signature(
    message: &[u8],
    signature: &[u8],
    key_id: &str,
    signature_epoch: u64,
    accepted_epoch: Option<u64>,
) -> Result<(), VerifyError> {
    let Some(snapshot) = snapshot() else {
        diag_failure(VerifyError::NoKey, key_id, signature_epoch, accepted_epoch);
        return Err(VerifyError::NoKey);
    };
    let Some(key) = snapshot.package_key(key_id) else {
        diag_failure(VerifyError::NoKey, key_id, signature_epoch, accepted_epoch);
        return Err(VerifyError::NoKey);
    };
    if signature_epoch < key.epoch {
        diag_failure(VerifyError::StaleEpoch, key_id, signature_epoch, accepted_epoch);
        return Err(VerifyError::StaleEpoch);
    }
    if let Some(accepted) = accepted_epoch {
        if signature_epoch < accepted {
            diag_failure(VerifyError::EpochRollback, key_id, signature_epoch, accepted_epoch);
            return Err(VerifyError::EpochRollback);
        }
    }
    if let Some(revoked_epoch) = snapshot.revoked_epoch(key_id) {
        if signature_epoch <= revoked_epoch {
            diag_failure(VerifyError::Revoked, key_id, signature_epoch, accepted_epoch);
            return Err(VerifyError::Revoked);
        }
    }
    verify_with_key(&key.public_key, message, signature).inspect_err(|error| {
        diag_failure(*error, key_id, signature_epoch, accepted_epoch);
    })
}

/// 用指定公钥验签（便于测试与 install_system 复用）。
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
    let sig =
        ed25519_dalek::Signature::from_slice(signature).map_err(|_| VerifyError::BadSignature)?;
    vk.verify(message, &sig)
        .map_err(|_| VerifyError::BadSignature)
}
