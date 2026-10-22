//! OTA 文件级增量包（fpm-format.md「OTA 增量包与离线升级」）。
//!
//! 规范化 tar：根部 `delta.json` 定义按 UTF-8 字典序排序的 add/replace/delete 操作，
//! `payload/<sha256>` 保存 add/replace 的目标文件字节。增量包不能独立安装，必须绑定精确
//! `base_version`/`base_tree_hash`；应用后以目标完整 manifest 与文件树校验，失败即回退 full。

use crate::{archive, trust::{Revocations, TrustedKey}, valid_package_path, valid_sha256};
use ed25519_dalek::Signer;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs, io, path::Path};

const GENERATOR: &str = "fpm-delta/0.1.0";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeltaDocument {
    pub schema: u64,
    pub base_version: String,
    pub base_tree_hash: String,
    pub target_version: String,
    pub target_tree_hash: String,
    pub target_manifest_hash: String,
    pub package_type: String,
    pub arch: String,
    pub generator: String,
    pub key_id: String,
    pub epoch: u64,
    /// 目标完整 manifest.json 原文（含 integrity/signature）。
    pub target_manifest: String,
    pub operations: Vec<DeltaOp>,
    pub delta_hash: String,
    pub signature: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeltaOp {
    pub op: String,
    #[serde(default)] pub path: Option<String>,
    #[serde(default)] pub sha256: Option<String>,
    #[serde(default)] pub target: Option<String>,
}

#[derive(Debug, Clone)]
pub struct DeltaReport { pub base_version: String, pub target_version: String, pub operations: usize, pub target_manifest_hash: String }

fn package_extension(manifest: &crate::Manifest) -> &'static str { match manifest.bundle_type { crate::BundleType::App => "fap", crate::BundleType::Runtime => "frp" } }
fn package_type(manifest: &crate::Manifest) -> &'static str { match manifest.bundle_type { crate::BundleType::App => "app", crate::BundleType::Runtime => "runtime" } }

fn read_members(bytes: &[u8]) -> io::Result<BTreeMap<String, Vec<u8>>> {
    let mut archive = tar::Archive::new(io::Cursor::new(bytes));
    let mut members = BTreeMap::new();
    for entry in archive.entries()? {
        let mut entry = entry?;
        if !entry.header().entry_type().is_file() { return Err(io::Error::new(io::ErrorKind::InvalidData, "delta may contain regular files only")); }
        let path = entry.path()?.to_str().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "delta path is not UTF-8"))?.to_owned();
        if !valid_package_path(&path) || members.contains_key(&path) { return Err(io::Error::new(io::ErrorKind::InvalidData, "unsafe or duplicate delta member")); }
        let mut buffer = Vec::new();
        io::Read::read_to_end(&mut entry, &mut buffer)?;
        members.insert(path, buffer);
    }
    Ok(members)
}

fn document_value(document: &DeltaDocument) -> io::Result<serde_json::Value> { serde_json::to_value(document).map_err(io::Error::other) }

fn digest_without_signature(document: &DeltaDocument) -> io::Result<String> {
    let mut value = document_value(document)?;
    if let Some(map) = value.as_object_mut() { map.remove("delta_hash"); map.remove("signature"); }
    Ok(hex::encode(Sha256::digest(crate::canonical_json(&value))))
}

fn signature_message(document: &DeltaDocument) -> io::Result<Vec<u8>> {
    let mut value = document_value(document)?;
    if let Some(map) = value.as_object_mut() { map.insert("signature".into(), serde_json::Value::String(String::new())); }
    Ok(crate::canonical_json(&value))
}

fn parse_delta(bytes: &[u8]) -> io::Result<(DeltaDocument, BTreeMap<String, Vec<u8>>)> {
    let members = read_members(bytes)?;
    let document_bytes = members.get("delta.json").ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "delta missing delta.json"))?;
    let document: DeltaDocument = serde_json::from_slice(document_bytes).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let mut payload = BTreeMap::new();
    for (path, body) in &members {
        if let Some(hash) = path.strip_prefix("payload/") {
            if !valid_sha256(&format!("sha256-{hash}")) { return Err(io::Error::new(io::ErrorKind::InvalidData, "delta payload name must be a sha256")); }
            payload.insert(hash.to_string(), body.clone());
        }
    }
    Ok((document, payload))
}

fn validate_operations(document: &DeltaDocument) -> io::Result<()> {
    let mut previous: Option<&str> = None;
    for operation in &document.operations {
        let path = operation.path.as_deref().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "delta operation missing path"))?;
        if !valid_package_path(path) { return Err(io::Error::new(io::ErrorKind::InvalidData, "unsafe delta operation path")); }
        if let Some(previous) = previous { if path <= previous { return Err(io::Error::new(io::ErrorKind::InvalidData, "delta operations must be sorted and unique")); } }
        previous = Some(path);
        match operation.op.as_str() {
            "add" | "replace" => { if !operation.sha256.as_deref().is_some_and(valid_sha256) || operation.target.is_some() { return Err(io::Error::new(io::ErrorKind::InvalidData, "add/replace requires a sha256")); } }
            "delete" => { if operation.sha256.is_some() || operation.target.is_some() { return Err(io::Error::new(io::ErrorKind::InvalidData, "delete takes no payload")); } }
            "symlink" => { if operation.target.as_deref().is_none_or(|target| !valid_package_path(target)) || operation.sha256.is_some() { return Err(io::Error::new(io::ErrorKind::InvalidData, "symlink requires a relative target")); } }
            other => return Err(io::Error::new(io::ErrorKind::InvalidData, format!("unknown delta operation {other}"))),
        }
    }
    Ok(())
}

/// 在 base 与 target 两个已验证完整 package 之间生成并签名增量包。
pub fn build(base: &[u8], target: &[u8], key_id: &str, epoch: u64, signing_key: &ed25519_dalek::SigningKey) -> io::Result<Vec<u8>> {
    let (base_manifest_bytes, base_files) = archive::split_archive(base)?;
    let (target_manifest_bytes, target_files) = archive::split_archive(target)?;
    let base_manifest = crate::parse_manifest(std::str::from_utf8(&base_manifest_bytes).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "base manifest is not UTF-8"))?).map_err(|errors| io::Error::new(io::ErrorKind::InvalidData, errors.join("; ")))?;
    let target_manifest = crate::parse_manifest(std::str::from_utf8(&target_manifest_bytes).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "target manifest is not UTF-8"))?).map_err(|errors| io::Error::new(io::ErrorKind::InvalidData, errors.join("; ")))?;
    let extension = package_extension(&target_manifest);
    let base_report = archive::verify_package_bytes(&format!("base.{extension}"), base)?;
    let target_report = archive::verify_package_bytes(&format!("target.{extension}"), target)?;

    let base_map: BTreeMap<&str, &Vec<u8>> = base_files.iter().map(|(path, body)| (path.as_str(), body)).collect();
    let target_map: BTreeMap<&str, &Vec<u8>> = target_files.iter().map(|(path, body)| (path.as_str(), body)).collect();
    let mut paths: Vec<&str> = base_map.keys().chain(target_map.keys()).copied().collect();
    paths.sort_unstable();
    paths.dedup();
    let mut operations = Vec::new();
    let mut payload: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for path in paths {
        match (base_map.get(path), target_map.get(path)) {
            (None, Some(body)) => { let hash = hex::encode(Sha256::digest(body)); payload.entry(hash.clone()).or_insert_with(|| (*body).clone()); operations.push(DeltaOp { op: "add".into(), path: Some(path.into()), sha256: Some(format!("sha256-{hash}")), target: None }); }
            (Some(old), Some(new)) if old != new => { let hash = hex::encode(Sha256::digest(new)); payload.entry(hash.clone()).or_insert_with(|| (*new).clone()); operations.push(DeltaOp { op: "replace".into(), path: Some(path.into()), sha256: Some(format!("sha256-{hash}")), target: None }); }
            (Some(_), None) => operations.push(DeltaOp { op: "delete".into(), path: Some(path.into()), sha256: None, target: None }),
            _ => {}
        }
    }
    let mut document = DeltaDocument {
        schema: 1,
        base_version: base_manifest.version.clone(),
        base_tree_hash: base_report.tree_hash.clone(),
        target_version: target_manifest.version.clone(),
        target_tree_hash: target_report.tree_hash.clone(),
        target_manifest_hash: target_report.manifest_hash.clone(),
        package_type: package_type(&target_manifest).into(),
        arch: target_manifest.arch.clone(),
        generator: GENERATOR.into(),
        key_id: key_id.into(),
        epoch,
        target_manifest: String::from_utf8(target_manifest_bytes).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "manifest is not UTF-8"))?,
        operations,
        delta_hash: String::new(),
        signature: String::new(),
    };
    document.delta_hash = digest_without_signature(&document)?;
    let message = signature_message(&document)?;
    document.signature = hex::encode(signing_key.sign(&message).to_bytes());
    let encoded = crate::canonical_json(&document_value(&document)?);

    let mut out = Vec::new();
    let mut builder = tar::Builder::new(&mut out);
    append(&mut builder, "delta.json", &encoded)?;
    for (hash, body) in &payload { append(&mut builder, &format!("payload/{hash}"), body)?; }
    builder.finish()?;
    drop(builder);
    Ok(out)
}

/// 从 base 与增量包还原目标完整 package 字节。
pub fn materialize(base: &[u8], delta: &[u8]) -> io::Result<Vec<u8>> {
    let (document, payload) = parse_delta(delta)?;
    validate_operations(&document)?;
    let (_base_manifest_bytes, base_files) = archive::split_archive(base)?;
    let mut files: BTreeMap<String, Vec<u8>> = base_files.into_iter().collect();
    if archive::tree_hash(&files.iter().map(|(path, body)| (path.clone(), body.clone())).collect::<Vec<_>>()) != document.base_tree_hash {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "delta base tree hash mismatch"));
    }
    for operation in &document.operations {
        let path = operation.path.clone().unwrap_or_default();
        match operation.op.as_str() {
            "add" | "replace" => { let prefixed = operation.sha256.clone().unwrap_or_default(); let hash = prefixed.strip_prefix("sha256-").unwrap_or(&prefixed); let body = payload.get(hash).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "delta payload missing"))?.clone(); if operation.op == "replace" && !files.contains_key(&path) { return Err(io::Error::new(io::ErrorKind::InvalidData, "delta replace target absent in base")); } files.insert(path, body); }
            "delete" => { if files.remove(&path).is_none() { return Err(io::Error::new(io::ErrorKind::InvalidData, "delta delete target absent in base")); } }
            "symlink" => return Err(io::Error::new(io::ErrorKind::InvalidData, "archive deltas do not support symlink operations")),
            _ => return Err(io::Error::new(io::ErrorKind::InvalidData, "unknown delta operation")),
        }
    }
    let mut out = Vec::new();
    let mut builder = tar::Builder::new(&mut out);
    append(&mut builder, "manifest.json", document.target_manifest.as_bytes())?;
    for (path, body) in &files { append(&mut builder, path, body)?; }
    builder.finish()?;
    drop(builder);
    let manifest = crate::parse_manifest(document.target_manifest.as_str()).map_err(|errors| io::Error::new(io::ErrorKind::InvalidData, errors.join("; ")))?;
    let report = archive::verify_package_bytes(&format!("target.{}", package_extension(&manifest)), &out)?;
    if report.manifest_hash != document.target_manifest_hash || report.tree_hash != document.target_tree_hash {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "delta materialized package does not match target hashes"));
    }
    Ok(out)
}

/// 校验增量包（签名、delta 哈希、base 绑定）并还原目标 package。
pub fn verify(base: &[u8], delta: &[u8], key: &TrustedKey, revocations: &Revocations) -> io::Result<DeltaReport> {
    let (document, _payload) = parse_delta(delta)?;
    validate_operations(&document)?;
    if digest_without_signature(&document)? != document.delta_hash { return Err(io::Error::new(io::ErrorKind::InvalidData, "delta_hash mismatch")); }
    let signature = hex::decode(&document.signature).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid delta signature hex"))?;
    let signature: [u8; 64] = signature.try_into().map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "delta signature must be 64 bytes"))?;
    let message = signature_message(&document)?;
    if !crate::trust::verify_signed_payload(key, &message, &signature, document.epoch, revocations, &document.key_id, None) { return Err(io::Error::new(io::ErrorKind::InvalidData, "delta signature invalid")); }
    materialize(base, delta)?;
    Ok(DeltaReport { base_version: document.base_version, target_version: document.target_version, operations: document.operations.len(), target_manifest_hash: document.target_manifest_hash })
}

pub fn read_document(bytes: &[u8]) -> io::Result<DeltaDocument> { parse_delta(bytes).map(|(document, _)| document) }

pub fn build_files(base: &Path, target: &Path, key_id: &str, epoch: u64, signing_key: &ed25519_dalek::SigningKey) -> io::Result<Vec<u8>> {
    build(&read_package(base)?, &read_package(target)?, key_id, epoch, signing_key)
}

fn read_package(path: &Path) -> io::Result<Vec<u8>> {
    if path.is_dir() {
        let text = fs::read_to_string(path.join("manifest.json"))?;
        let manifest = crate::parse_manifest(&text).map_err(|errors| io::Error::new(io::ErrorKind::InvalidData, errors.join("; ")))?;
        let extension = match manifest.bundle_type { crate::BundleType::App => "fap", crate::BundleType::Runtime => "frp" };
        let temporary = std::env::temp_dir().join(format!("fpm-delta-pack-{}-{}.{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0), extension));
        archive::pack_directory(path, &temporary)?;
        let bytes = fs::read(&temporary)?;
        let _ = fs::remove_file(&temporary);
        Ok(bytes)
    } else {
        fs::read(path)
    }
}

fn append<W: io::Write>(builder: &mut tar::Builder<W>, name: &str, bytes: &[u8]) -> io::Result<()> {
    let mut header = tar::Header::new_gnu();
    header.set_size(bytes.len() as u64);
    header.set_mode(0o644);
    header.set_cksum();
    builder.append_data(&mut header, name, bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::SigningKey;

    fn key() -> SigningKey { SigningKey::from_bytes(&[31; 32]) }
    fn trusted(key: &SigningKey) -> TrustedKey { TrustedKey { key_id: "forma-release".into(), public_key: key.verifying_key().to_bytes(), epoch: 1 } }

    fn package(key: &SigningKey, version: &str, extra: &[(&str, &[u8])], changed: Option<&[u8]>) -> Vec<u8> {
        use sha2::{Digest, Sha256};
        let main: Vec<u8> = changed.map(|bytes| bytes.to_vec()).unwrap_or_else(|| b"main-v1\n".to_vec());
        let mut files: Vec<(String, Vec<u8>)> = vec![("bin/main".into(), main)];
        for (path, body) in extra { files.push(((*path).into(), body.to_vec())); }
        let mut checksums = serde_json::Map::new();
        for (path, body) in &files { checksums.insert(path.clone(), serde_json::Value::String(format!("sha256-{}", hex::encode(Sha256::digest(body))))); }
        let mut manifest = serde_json::json!({ "id": "org.forma.editor", "name": "Editor", "type": "app", "version": version, "arch": "x86_64", "min_kernel_abi": 1, "permission_schema": 1, "entry": "bin/main", "permissions": ["fs:read:/Users/$SELF"] });
        manifest["files"] = serde_json::Value::Array(files.iter().map(|(path, _)| serde_json::Value::String(path.clone())).collect());
        manifest["checksums"] = serde_json::Value::Object(checksums);
        let raw = serde_json::to_vec(&manifest).unwrap();
        let hash = archive::manifest_hash(&raw).unwrap();
        let message = archive::signature_payload(&hash, &files);
        let signature = key.sign(&message);
        manifest["integrity"] = serde_json::json!({ "manifest_hash": hash, "files": files.iter().map(|(path, _)| path.clone()).collect::<Vec<_>>() });
        manifest["signature"] = serde_json::json!({ "key_id": "forma-release", "epoch": 1, "sig": hex::encode(signature.to_bytes()) });
        let mut out = Vec::new();
        let mut builder = tar::Builder::new(&mut out);
        append(&mut builder, "manifest.json", &serde_json::to_vec(&manifest).unwrap()).unwrap();
        for (path, body) in &files { append(&mut builder, path, body).unwrap(); }
        builder.finish().unwrap();
        drop(builder);
        out
    }

    #[test]
    fn delta_roundtrip_reproduces_target_package() {
        let signing = key();
        let base = package(&signing, "1.0.0", &[], None);
        let target = package(&signing, "1.1.0", &[("res/new.txt", b"hello\n")], Some(b"main-v2\n"));
        let delta = build(&base, &target, "forma-release", 1, &signing).unwrap();
        let report = verify(&base, &delta, &trusted(&signing), &Revocations::default()).unwrap();
        assert_eq!(report.base_version, "1.0.0");
        assert_eq!(report.target_version, "1.1.0");
        let materialized = materialize(&base, &delta).unwrap();
        assert_eq!(materialized, target);
    }

    #[test]
    fn delta_rejects_wrong_base() {
        let signing = key();
        let base = package(&signing, "1.0.0", &[], None);
        let other = package(&signing, "1.0.0", &[("extra", b"x")], None);
        let target = package(&signing, "1.1.0", &[], Some(b"main-v2\n"));
        let delta = build(&base, &target, "forma-release", 1, &signing).unwrap();
        assert!(materialize(&other, &delta).is_err());
    }

    #[test]
    fn delta_rejects_tampered_signature() {
        let signing = key();
        let base = package(&signing, "1.0.0", &[], None);
        let target = package(&signing, "1.1.0", &[], Some(b"main-v2\n"));
        let delta = build(&base, &target, "forma-release", 1, &signing).unwrap();
        let other = TrustedKey { key_id: "forma-release".into(), public_key: SigningKey::from_bytes(&[9; 32]).verifying_key().to_bytes(), epoch: 1 };
        assert!(verify(&base, &delta, &other, &Revocations::default()).is_err());
    }
}
