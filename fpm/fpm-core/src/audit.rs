//! 追加式安全审计哈希链（fpm-upgrade.md「审计、符号链接与 epoch」）。
//!
//! `/Config/fpm/audit.log`（JSONL）每行一条记录，`prev_hash` 指向上一条的 `hash`，首条锚定到
//! `/Config/fpm/audit.genesis`。仅记录追加，不重写；`verify` 校验链连续性与条目哈希。

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{fs, io, path::{Path, PathBuf}};

const GENESIS: &str = "0000000000000000000000000000000000000000000000000000000000000000";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuditRecord {
    pub seq: u64,
    pub time: u64,
    pub uid: u32,
    pub operation: String,
    pub target: String,
    pub result: String,
    pub prev_hash: String,
    pub hash: String,
}

#[derive(Debug, Clone)]
pub struct AuditReport { pub records: usize, pub head: String }

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuditAnchor { pub seq: u64, pub hash: String }

pub fn log_path(root: &Path) -> PathBuf { root.join("Config/fpm/audit.log") }
pub fn genesis_path(root: &Path) -> PathBuf { root.join("Config/fpm/audit.genesis") }
pub fn anchor_path(root: &Path) -> PathBuf { root.join("Config/fpm/audit.anchor") }

/// 记录当前审计链头作为锚点（事务提交后调用），使"尾部截断后重算链"可被检出。
pub fn anchor(root: &Path) -> io::Result<AuditAnchor> {
    let head = match last_record(root)? { Some(record) => AuditAnchor { seq: record.seq, hash: record.hash }, None => AuditAnchor { seq: 0, hash: genesis_hash(root) } };
    let path = anchor_path(root);
    if let Some(parent) = path.parent() { crate::ensure_dir(parent)?; }
    fs::write(&path, serde_json::to_vec(&head).map_err(io::Error::other)?)?;
    Ok(head)
}

fn genesis_hash(root: &Path) -> String {
    fs::read_to_string(genesis_path(root)).ok().map(|text| text.trim().to_string()).filter(|text| !text.is_empty()).unwrap_or_else(|| GENESIS.to_string())
}

fn record_hash(record: &AuditRecord) -> io::Result<String> {
    let mut value = serde_json::to_value(record).map_err(io::Error::other)?;
    if let Some(map) = value.as_object_mut() { map.remove("hash"); }
    let mut hasher = Sha256::new();
    hasher.update(record.prev_hash.as_bytes());
    hasher.update(crate::canonical_json(&value));
    Ok(hex::encode(hasher.finalize()))
}

fn last_record(root: &Path) -> io::Result<Option<AuditRecord>> {
    let text = match fs::read_to_string(log_path(root)) { Ok(text) => text, Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None), Err(error) => return Err(error) };
    let line = text.lines().filter(|line| !line.trim().is_empty()).last();
    match line { Some(line) => serde_json::from_str(line).map(Some).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error)), None => Ok(None) }
}

/// 追加一条审计记录（best-effort 调用方；哈希链断裂在 `verify` 中检出）。
pub fn append(root: &Path, operation: &str, target: &str, result: &str) -> io::Result<()> {
    let previous = last_record(root)?;
    let (seq, prev_hash) = match &previous { Some(record) => (record.seq + 1, record.hash.clone()), None => (1, genesis_hash(root)) };
    let time = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let mut record = AuditRecord { seq, time, uid: 0, operation: operation.into(), target: target.into(), result: result.into(), prev_hash, hash: String::new() };
    record.hash = record_hash(&record)?;
    let path = log_path(root);
    if let Some(parent) = path.parent() { crate::ensure_dir(parent)?; }
    let mut file = fs::OpenOptions::new().create(true).append(true).open(&path)?;
    use std::io::Write;
    writeln!(file, "{}", serde_json::to_string(&record).map_err(io::Error::other)?)?;
    Ok(())
}

/// 校验审计哈希链；任一条目哈希或 `prev_hash` 不连续即报错。
pub fn verify(root: &Path) -> io::Result<AuditReport> {
    let text = match fs::read_to_string(log_path(root)) { Ok(text) => text, Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(AuditReport { records: 0, head: genesis_hash(root) }), Err(error) => return Err(error) };
    let mut previous = genesis_hash(root);
    let mut hashes: Vec<String> = Vec::new();
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        let record: AuditRecord = serde_json::from_str(line).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        if record.seq as usize != hashes.len() + 1 || record.prev_hash != previous { return Err(io::Error::new(io::ErrorKind::InvalidData, format!("audit chain broken at seq {}", record.seq))); }
        if record_hash(&record)? != record.hash { return Err(io::Error::new(io::ErrorKind::InvalidData, format!("audit record hash mismatch at seq {}", record.seq))); }
        previous = record.hash.clone();
        hashes.push(record.hash);
    }
    // 与锚点比对：检出"尾部截断后重算链"（内部连续性无法发现）。
    if let Ok(bytes) = fs::read(anchor_path(root)) {
        let anchor: AuditAnchor = serde_json::from_slice(&bytes).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        if anchor.seq > hashes.len() as u64 { return Err(io::Error::new(io::ErrorKind::InvalidData, "audit log truncated below anchored head")); }
        if anchor.seq > 0 && hashes[(anchor.seq - 1) as usize] != anchor.hash { return Err(io::Error::new(io::ErrorKind::InvalidData, "audit head does not match anchor")); }
    }
    Ok(AuditReport { records: hashes.len(), head: previous })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appends_and_verifies_chain() {
        let root = std::env::temp_dir().join(format!("fpm-audit-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        crate::ensure_dir(&root).unwrap();
        append(&root, "install", "Editor", "ok").unwrap();
        append(&root, "remove", "Editor", "ok").unwrap();
        let report = verify(&root).unwrap();
        assert_eq!(report.records, 2);
        // 篡改第二条
        let path = log_path(&root);
        let text = fs::read_to_string(&path).unwrap();
        let mut lines: Vec<String> = text.lines().map(|line| line.to_string()).collect();
        lines[1] = lines[1].replace("\"ok\"", "\"tampered\"");
        fs::write(&path, lines.join("\n") + "\n").unwrap();
        assert!(verify(&root).is_err());
        let _ = fs::remove_dir_all(&root);
    }
}
