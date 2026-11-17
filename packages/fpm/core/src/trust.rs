use crate::verify_ed25519;
use serde::{Deserialize, Serialize};
use std::{fs, io, path::{Path, PathBuf}};
use time::{format_description::well_known::Rfc3339, OffsetDateTime};

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Revocations { pub repository_id: String, pub generation: u64, pub expires_at: String, pub keys: Vec<RevokedKey>, pub packages: Vec<RevokedPackage> }

impl Default for Revocations {
    fn default() -> Self { Self { repository_id: String::new(), generation: 0, expires_at: "9999-12-31T23:59:59Z".into(), keys: Vec::new(), packages: Vec::new() } }
}
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct RevokedKey { pub key_id: String, pub revoked_epoch: u64 }
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct RevokedPackage {
    #[serde(default)] pub sha256: String,
    #[serde(default)] pub tree_hash: String,
    #[serde(default)] pub manifest_hash: String,
}
#[derive(Debug, Clone)]
pub struct TrustedKey { pub key_id: String, pub public_key: [u8; 32], pub epoch: u64 }
#[derive(Debug, Deserialize)]
pub struct RecoveryAuthorization { pub device_id: String, pub old_root: String, pub new_root: String, pub nonce: String, pub expires_at: String, pub operation: String, pub signature: Vec<u8> }

pub fn revocations_is_fresh(snapshot: &Revocations, now: OffsetDateTime) -> bool {
    OffsetDateTime::parse(&snapshot.expires_at, &Rfc3339).is_ok_and(|expires| expires > now)
}

pub fn verify_signed_payload(key: &TrustedKey, payload: &[u8], signature: &[u8; 64], epoch: u64, revocations: &Revocations, key_id: &str, package_hash: Option<&str>) -> bool {
    key.key_id == key_id && epoch >= key.epoch && !revocations.keys.iter().any(|revoked| revoked.key_id == key_id && epoch <= revoked.revoked_epoch)
        && !package_hash.is_some_and(|hash| revocations.packages.iter().any(|package| package.sha256 == hash))
        && verify_ed25519(&key.public_key, payload, signature)
}

pub fn verify_recovery_authorization(auth: &RecoveryAuthorization, recovery_key: &TrustedKey, device_id: &str, operation: &str, payload: &[u8]) -> bool {
    let Ok(signature) = <&[u8; 64]>::try_from(auth.signature.as_slice()) else { return false; };
    auth.device_id == device_id && auth.operation == operation && auth.old_root.len() == 64 && auth.new_root.len() == 64 && !auth.nonce.is_empty()
        && OffsetDateTime::parse(&auth.expires_at, &Rfc3339).is_ok_and(|expires| expires > OffsetDateTime::now_utc())
        && verify_ed25519(&recovery_key.public_key, payload, signature)
}

// ===== 本地 trust 目录（/Config/fpm/trust/trust.json）=====
//
// 目标态下由内核 prepare 读取；当前设备端 `fpm` 用同一份文件做验签与轮换/撤销策略层。

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TrustKey { pub key_id: String, pub public_key: String, pub epoch: u64, pub role: String }

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct TrustStore { pub root: Option<TrustKey>, pub keys: Vec<TrustKey>, pub revoked: Vec<RevokedKey> }

pub fn trust_dir(root: &Path) -> PathBuf { root.join("Config/fpm/trust") }
pub fn trust_path(root: &Path) -> PathBuf { trust_dir(root).join("trust.json") }
pub fn revocations_path(root: &Path) -> PathBuf { root.join("Config/fpm/revocation.snapshot") }

fn far_future() -> String { "9999-12-31T23:59:59Z".into() }

pub fn load_revocations(root: &Path) -> io::Result<Revocations> {
    match fs::read(revocations_path(root)) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Revocations { repository_id: "local".into(), generation: 0, expires_at: far_future(), keys: Vec::new(), packages: Vec::new() }),
        Err(error) => Err(error),
    }
}

pub fn save_revocations(root: &Path, revocations: &Revocations) -> io::Result<()> {
    let path = revocations_path(root);
    if let Some(parent) = path.parent() { crate::ensure_dir(parent)?; }
    fs::write(&path, serde_json::to_vec_pretty(revocations).map_err(io::Error::other)?)
}

impl TrustStore {
    pub fn load(root: &Path) -> io::Result<Self> {
        match fs::read(trust_path(root)) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error),
        }
    }
    pub fn save(&self, root: &Path) -> io::Result<()> {
        let path = trust_path(root);
        if let Some(parent) = path.parent() { crate::ensure_dir(parent)?; }
        let temporary = path.with_extension("tmp");
        fs::write(&temporary, serde_json::to_vec_pretty(self).map_err(io::Error::other)?)?;
        fs::rename(&temporary, &path)?;
        Ok(())
    }
    pub fn key(&self, key_id: &str) -> Option<TrustedKey> { self.keys.iter().chain(self.root.iter()).find(|key| key.key_id == key_id).and_then(|key| key.to_trusted().ok()) }
    pub fn upsert(&mut self, key: TrustKey) { if let Some(existing) = self.keys.iter_mut().find(|existing| existing.key_id == key.key_id) { *existing = key; } else { self.keys.push(key); } }
    pub fn revoke(&mut self, key_id: &str, epoch: u64) {
        if let Some(entry) = self.revoked.iter_mut().find(|entry| entry.key_id == key_id) { entry.revoked_epoch = entry.revoked_epoch.max(epoch); } else { self.revoked.push(RevokedKey { key_id: key_id.into(), revoked_epoch: epoch }); }
    }
    pub fn rotate_root(&mut self, key: TrustKey) { self.root = Some(key); }
    /// 把撤销记录导出为 `Revocations`（供 verify 原语使用）。
    pub fn revocations(&self) -> Revocations {
        Revocations { repository_id: "local".into(), generation: 0, expires_at: "9999-12-31T23:59:59Z".into(), keys: self.revoked.clone(), packages: Vec::new() }
    }
}

impl TrustKey {
    pub fn to_trusted(&self) -> io::Result<TrustedKey> {
        let bytes = hex::decode(&self.public_key).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, format!("invalid public key hex: {error}")))?;
        let public_key: [u8; 32] = bytes.try_into().map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "public key must be 32 bytes"))?;
        Ok(TrustedKey { key_id: self.key_id.clone(), public_key, epoch: self.epoch })
    }
}

#[cfg(test)]
mod store_tests {
    use super::*;

    #[test]
    fn persists_and_reads_keys() {
        let root = std::env::temp_dir().join(format!("fpm-trust-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        crate::ensure_dir(&root).unwrap();
        let mut store = TrustStore::default();
        store.upsert(TrustKey { key_id: "forma-release".into(), public_key: "11".repeat(32), epoch: 1, role: "package".into() });
        store.revoke("forma-release", 3);
        store.save(&root).unwrap();
        let loaded = TrustStore::load(&root).unwrap();
        assert_eq!(loaded.keys.len(), 1);
        assert_eq!(loaded.revoked[0].revoked_epoch, 3);
        assert!(loaded.key("forma-release").is_some());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn enforces_epoch_floor_and_revocations() {
        use ed25519_dalek::{Signer, SigningKey};
        let signing = SigningKey::from_bytes(&[9; 32]);
        let key = TrustedKey {
            key_id: "forma-release".into(),
            public_key: signing.verifying_key().to_bytes(),
            epoch: 2,
        };
        let payload = b"manifest payload";
        let signature = signing.sign(payload).to_bytes();

        let mut revocations = Revocations::default();
        assert!(verify_signed_payload(&key, payload, &signature, 2, &revocations, "forma-release", None));
        // 低于 key epoch：拒绝。
        assert!(!verify_signed_payload(&key, payload, &signature, 1, &revocations, "forma-release", None));

        // key 撤销（revoked_epoch=2）：epoch<=2 的签名拒绝。
        revocations.keys.push(RevokedKey { key_id: "forma-release".into(), revoked_epoch: 2 });
        assert!(!verify_signed_payload(&key, payload, &signature, 2, &revocations, "forma-release", None));

        // 包撤销：命中 sha256 即拒绝，即便 key 未被撤销。
        let mut package_revoked = Revocations::default();
        package_revoked.packages.push(RevokedPackage { sha256: "ab".repeat(32), tree_hash: String::new(), manifest_hash: String::new() });
        assert!(!verify_signed_payload(&key, payload, &signature, 2, &package_revoked, "forma-release", Some(&"ab".repeat(32))));
        assert!(verify_signed_payload(&key, payload, &signature, 2, &package_revoked, "forma-release", Some(&"cd".repeat(32))));
    }
}
