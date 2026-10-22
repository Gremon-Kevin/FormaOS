//! `.set` / `.fup` 容器校验与打包（fpm-containers.md）。
//!
//! 容器只定义外层索引、绑定与执行边界；嵌套 `.fap/.frp/.fsp/.img` 的格式与验签
//! 仍以 archive/manifest 为准。外层签名覆盖 `metadata_hash` + 成员路径 + 成员字节
//! SHA-256，嵌套包各自的签名独立校验，外层签名不能替代。

use crate::{archive, trust::{Revocations, TrustedKey}, valid_id, valid_package_path, valid_sha256};
use ed25519_dalek::Signer;
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs, io, path::Path};

const MAX_CONTAINER_BYTES: u64 = 1024 * 1024 * 1024;
const MAX_MEMBERS: usize = 4096;
const MAX_STRING: usize = 64 * 1024;

#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct ContainerMetadata {
    pub schema: u64,
    pub kind: String,
    pub container_id: String,
    pub created_at: String,
    pub arch: String,
    pub os: String,
    pub os_version: String,
    pub packages: Vec<ContainerPackage>,
    pub signature: ContainerSignature,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub update_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub to: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub desc_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub target_arch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub target_os_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub revocations_path: Option<String>,
}

#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct ContainerPackage {
    pub path: String,
    #[serde(rename = "type")] pub package_type: String,
    pub id: String,
    pub version: String,
    pub package_hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub manifest_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub tree_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub base_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub base_tree_hash: Option<String>,
}

#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct ContainerSignature { pub key_id: String, pub epoch: u64, pub sig: String }

#[derive(Debug, Clone)]
pub struct ContainerPackageReport { pub path: String, pub id: String, pub version: String, pub package_type: String, pub package_hash: String }

#[derive(Debug, Clone)]
pub struct ContainerReport { pub kind: String, pub container_id: String, pub metadata_hash: String, pub packages: Vec<ContainerPackageReport> }

/// 外层签名载荷：metadata_hash（hex 字节）+ 按路径字典序的成员路径 + 成员字节 SHA-256。
pub fn container_signature_payload(metadata_hash: &str, members: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut sorted = members.iter().collect::<Vec<_>>();
    sorted.sort_by(|left, right| left.0.cmp(&right.0));
    let mut message = metadata_hash.as_bytes().to_vec();
    for (path, bytes) in sorted { message.extend_from_slice(path.as_bytes()); message.push(0); message.extend_from_slice(&Sha256::digest(bytes)); }
    message
}

fn metadata_hash(metadata: &serde_json::Value) -> io::Result<String> {
    let mut value = metadata.clone();
    if let Some(map) = value.as_object_mut() { map.remove("signature"); }
    Ok(hex::encode(Sha256::digest(crate::canonical_json(&value))))
}

fn expected_kind(extension: &str) -> Option<&'static [&'static str]> {
    match extension { "set" => Some(&["package-set", "offline-install"]), "fup" => Some(&["offline-update"]), _ => None }
}

fn read_members(bytes: &[u8]) -> io::Result<BTreeMap<String, Vec<u8>>> {
    let mut archive = tar::Archive::new(io::Cursor::new(bytes));
    let mut members = BTreeMap::new();
    for entry in archive.entries()? {
        let mut entry = entry?;
        if !entry.header().entry_type().is_file() { return Err(io::Error::new(io::ErrorKind::InvalidData, "container may contain regular files only")); }
        let path = entry.path()?.to_str().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "container path is not UTF-8"))?.to_owned();
        if !valid_package_path(&path) || path.len() > MAX_STRING || members.contains_key(&path) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "unsafe or duplicate container member path"));
        }
        if members.len() >= MAX_MEMBERS { return Err(io::Error::new(io::ErrorKind::InvalidData, "container has too many members")); }
        let mut buffer = Vec::new();
        io::Read::read_to_end(&mut entry, &mut buffer)?;
        members.insert(path, buffer);
    }
    Ok(members)
}

pub fn validate_metadata(metadata: &ContainerMetadata, extension: &str) -> io::Result<()> {
    let invalid = |reason: &str| io::Error::new(io::ErrorKind::InvalidData, reason.to_string());
    if metadata.schema != 1 { return Err(invalid("container schema must be 1")); }
    let allowed = expected_kind(extension).ok_or_else(|| invalid("container extension must be .set/.fup"))?;
    if !allowed.contains(&metadata.kind.as_str()) { return Err(invalid("container kind does not match extension")); }
    if !valid_id(&metadata.container_id) || metadata.arch.is_empty() || metadata.os.is_empty() || metadata.os_version.is_empty() || metadata.created_at.is_empty() {
        return Err(invalid("container metadata is incomplete"));
    }
    if [metadata.container_id.len(), metadata.kind.len(), metadata.arch.len(), metadata.os.len(), metadata.os_version.len(), metadata.created_at.len()].iter().any(|len| *len > MAX_STRING) {
        return Err(invalid("container metadata string exceeds limit"));
    }
    if metadata.packages.is_empty() { return Err(invalid("container packages must not be empty")); }
    let mut paths = std::collections::BTreeSet::new();
    let mut ids = std::collections::BTreeSet::new();
    for package in &metadata.packages {
        if !valid_package_path(&package.path) || !package.path.starts_with("packages/") || !paths.insert(package.path.clone()) { return Err(invalid("unsafe or duplicate container package path")); }
        if !ids.insert(package.id.clone()) || !valid_id(&package.id) { return Err(invalid("duplicate or invalid container package id")); }
        if !matches!(package.package_type.as_str(), "app" | "runtime" | "system" | "kernel") { return Err(invalid("invalid container package type")); }
        let extension = package.path.rsplit('.').next().unwrap_or_default();
        let matched = matches!((package.package_type.as_str(), extension), ("app", "fap") | ("runtime", "frp") | ("system", "fsp") | ("kernel", "img"));
        if !matched { return Err(invalid("container package type does not match path extension")); }
        if !valid_sha256(&package.package_hash) { return Err(invalid("container package_hash is invalid")); }
        if matches!(package.package_type.as_str(), "app" | "runtime") {
            if !package.manifest_hash.as_deref().is_some_and(valid_sha256) || !package.tree_hash.as_deref().is_some_and(valid_sha256) { return Err(invalid("app/runtime members require manifest_hash and tree_hash")); }
        } else if package.manifest_hash.is_some() || package.tree_hash.is_some() {
            return Err(invalid("system/kernel members must not carry manifest_hash/tree_hash"));
        }
        if package.base_version.as_deref().is_some_and(|v| semver::Version::parse(v).is_err()) { return Err(invalid("container package base_version is invalid")); }
        if package.base_tree_hash.as_deref().is_some_and(|h| !valid_sha256(h)) { return Err(invalid("container package base_tree_hash is invalid")); }
        if package.base_version.is_some() != package.base_tree_hash.is_some() { return Err(invalid("delta member requires both base_version and base_tree_hash")); }
    }
    if metadata.kind == "offline-update" {
        for field in [metadata.update_id.as_deref(), metadata.from.as_deref(), metadata.to.as_deref(), metadata.desc_path.as_deref()] {
            if field.is_none() { return Err(invalid("offline-update requires update_id/from/to/desc_path")); }
        }
        for field in [metadata.target_arch.as_deref(), metadata.target_os_version.as_deref()] {
            if field.is_none() { return Err(invalid("offline-update requires target_arch/target_os_version")); }
        }
        if semver::Version::parse(metadata.from.as_deref().unwrap_or_default()).is_err() || semver::Version::parse(metadata.to.as_deref().unwrap_or_default()).is_err() {
            return Err(invalid("offline-update from/to must be semantic versions"));
        }
    } else if metadata.update_id.is_some() || metadata.desc_path.is_some() {
        return Err(invalid("package-set/offline-install must not carry update fields"));
    }
    Ok(())
}

/// 打开容器：返回 metadata 与全部成员字节（成员名 → 内容）。
pub fn open_container(bytes: &[u8]) -> io::Result<(ContainerMetadata, BTreeMap<String, Vec<u8>>)> {
    let members = read_members(bytes)?;
    let metadata_bytes = members.get("metadata.json").ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "container missing metadata.json"))?;
    let metadata: ContainerMetadata = serde_json::from_slice(metadata_bytes).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    Ok((metadata, members))
}

pub fn verify_container(path: &Path, key: &TrustedKey, revocations: &Revocations) -> io::Result<ContainerReport> {    if fs::metadata(path)?.len() > MAX_CONTAINER_BYTES { return Err(io::Error::new(io::ErrorKind::InvalidData, "container exceeds size limit")); }
    let extension = path.extension().and_then(|value| value.to_str()).unwrap_or_default().to_owned();
    let bytes = fs::read(path)?;
    verify_container_bytes(&extension, &bytes, key, revocations)
}

/// 校验容器字节（extension 决定 `.set`/`.fup` 语义）。
pub fn verify_container_bytes(extension: &str, bytes: &[u8], key: &TrustedKey, revocations: &Revocations) -> io::Result<ContainerReport> {
    if bytes.len() as u64 > MAX_CONTAINER_BYTES { return Err(io::Error::new(io::ErrorKind::InvalidData, "container exceeds size limit")); }
    if expected_kind(extension).is_none() { return Err(io::Error::new(io::ErrorKind::InvalidInput, "container extension must be .set/.fup")); }
    let members = read_members(bytes)?;
    let metadata_bytes = members.get("metadata.json").ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "container missing metadata.json"))?;
    let metadata_value: serde_json::Value = serde_json::from_slice(metadata_bytes).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let metadata: ContainerMetadata = serde_json::from_value(metadata_value.clone()).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    validate_metadata(&metadata, extension)?;

    let hash = metadata_hash(&metadata_value)?;
    let package_members = members.iter().filter(|(name, _)| name.starts_with("packages/")).map(|(name, body)| (name.clone(), body.clone())).collect::<Vec<_>>();
    let declared = metadata.packages.iter().map(|package| package.path.clone()).collect::<std::collections::BTreeSet<_>>();
    let present = package_members.iter().map(|(name, _)| name.clone()).collect::<std::collections::BTreeSet<_>>();
    if declared != present { return Err(io::Error::new(io::ErrorKind::InvalidData, "container members do not match metadata packages")); }

    let message = container_signature_payload(&hash, &package_members);
    let signature = hex::decode(&metadata.signature.sig).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid container signature hex"))?;
    let signature: [u8; 64] = signature.try_into().map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "container signature must be 64 bytes"))?;
    if !crate::trust::verify_signed_payload(key, &message, &signature, metadata.signature.epoch, revocations, &metadata.signature.key_id, None) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "container signature invalid"));
    }

    if let Some(signature_member) = members.get("signatures/container.sig") {
        let text = String::from_utf8_lossy(signature_member).trim().to_string();
        if !text.is_empty() && text != metadata.signature.sig { return Err(io::Error::new(io::ErrorKind::InvalidData, "signatures/container.sig does not match metadata.signature.sig")); }
    }
    if let Some(revocations_path) = &metadata.revocations_path {
        let body = members.get(revocations_path).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "container revocations member missing"))?;
        let snapshot: Revocations = serde_json::from_slice(body).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, format!("invalid container revocations: {error}")))?;
        if !crate::trust::revocations_is_fresh(&snapshot, time::OffsetDateTime::now_utc()) { return Err(io::Error::new(io::ErrorKind::InvalidData, "container revocations snapshot is stale")); }
        let normalized = |hash: &str| hash.trim_start_matches("sha256-").to_lowercase();
        for package in &metadata.packages {
            if snapshot.packages.iter().any(|revoked| normalized(&revoked.sha256) == normalized(&package.package_hash)) { return Err(io::Error::new(io::ErrorKind::InvalidData, "container package is revoked")); }
        }
    }

    let mut reports = Vec::new();
    for package in &metadata.packages {
        let body = members.get(&package.path).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "container package member missing"))?;
        let member_sha = format!("sha256-{}", hex::encode(Sha256::digest(body)));
        if member_sha != package.package_hash { return Err(io::Error::new(io::ErrorKind::InvalidData, "container member package hash mismatch")); }
        match package.package_type.as_str() {
            "app" | "runtime" if package.base_version.is_some() => {
                let document = crate::delta::read_document(body)?;
                if document.base_version != package.base_version.clone().unwrap_or_default() || format!("sha256-{}", document.base_tree_hash) != package.base_tree_hash.clone().unwrap_or_default() {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "container delta member base mismatch"));
                }
                if format!("sha256-{}", document.target_manifest_hash) != package.manifest_hash.clone().unwrap_or_default() || format!("sha256-{}", document.target_tree_hash) != package.tree_hash.clone().unwrap_or_default() {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "container delta member target hash mismatch"));
                }
            }
            "app" | "runtime" => {
                let report = archive::verify_signed_package_bytes(&package.path, body, key, revocations)?;
                if format!("sha256-{}", report.manifest_hash) != package.manifest_hash.clone().unwrap_or_default() || format!("sha256-{}", report.tree_hash) != package.tree_hash.clone().unwrap_or_default() {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "container member manifest/tree hash mismatch"));
                }
            }
            _ => {}
        }
        reports.push(ContainerPackageReport { path: package.path.clone(), id: package.id.clone(), version: package.version.clone(), package_type: package.package_type.clone(), package_hash: package.package_hash.clone() });
    }

    if metadata.kind == "offline-update" {
        let desc_path = metadata.desc_path.clone().unwrap_or_default();
        let desc_bytes = members.get(&desc_path).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "offline-update desc missing"))?;
        let desc: crate::desc::UpdateDesc = serde_json::from_slice(desc_bytes).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        crate::desc::validate_update_desc(&desc, metadata.from.as_deref().unwrap_or_default())?;
        if desc.update_id != metadata.update_id.clone().unwrap_or_default() || desc.from != metadata.from.clone().unwrap_or_default() || desc.to != metadata.to.clone().unwrap_or_default() {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "offline-update metadata and update.desc disagree"));
        }
        if desc.packages.len() != metadata.packages.len() || desc.resolved_lock.packages.len() != metadata.packages.len() {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "offline-update packages must be one-to-one with update.desc"));
        }
    }
    Ok(ContainerReport { kind: metadata.kind.clone(), container_id: metadata.container_id.clone(), metadata_hash: hash, packages: reports })
}

pub struct ContainerInput {
    pub kind: String,
    pub container_id: String,
    pub arch: String,
    pub os: String,
    pub os_version: String,
    pub created_at: String,
    pub packages: Vec<ContainerPackageInput>,
    pub update: Option<ContainerUpdate>,
}

pub struct ContainerUpdate { pub update_id: String, pub from: String, pub to: String, pub desc_path: String, pub target_arch: String, pub target_os_version: String, pub desc: Vec<u8> }

pub struct ContainerPackageInput { pub path: String, pub package_type: String, pub id: String, pub version: String, pub bytes: Vec<u8>, pub base_version: Option<String> }

/// 构建并签名一个容器归档（发布/测试用）。嵌套 `.fap/.frp` 必须已签名。
pub fn pack_container(output: &Path, input: ContainerInput, key_id: &str, epoch: u64, signing_key: &ed25519_dalek::SigningKey) -> io::Result<()> {
    let mut packages = Vec::new();
    let mut members: Vec<(String, Vec<u8>)> = Vec::new();
    for package in &input.packages {
        let (manifest_hash, tree_hash, base_version, base_tree_hash) = if matches!(package.package_type.as_str(), "app" | "runtime") {
            if package.base_version.is_some() {
                let document = crate::delta::read_document(&package.bytes)?;
                (Some(format!("sha256-{}", document.target_manifest_hash)), Some(format!("sha256-{}", document.target_tree_hash)), Some(document.base_version), Some(format!("sha256-{}", document.base_tree_hash)))
            } else {
                let report = archive::verify_package_bytes(&package.path, &package.bytes)?;
                (Some(format!("sha256-{}", report.manifest_hash)), Some(format!("sha256-{}", report.tree_hash)), None, None)
            }
        } else { (None, None, None, None) };
        packages.push(ContainerPackage {
            path: package.path.clone(), package_type: package.package_type.clone(), id: package.id.clone(), version: package.version.clone(),
            package_hash: format!("sha256-{}", hex::encode(Sha256::digest(&package.bytes))),
            manifest_hash, tree_hash, base_version, base_tree_hash,
        });
        members.push((package.path.clone(), package.bytes.clone()));
    }
    let mut metadata = ContainerMetadata {
        schema: 1, kind: input.kind.clone(), container_id: input.container_id.clone(), created_at: input.created_at.clone(),
        arch: input.arch.clone(), os: input.os.clone(), os_version: input.os_version.clone(),
        packages, signature: ContainerSignature { key_id: key_id.into(), epoch, sig: String::new() },
        update_id: None, from: None, to: None, desc_path: None, target_arch: None, target_os_version: None, revocations_path: None,
    };
    if let Some(update) = &input.update {
        metadata.update_id = Some(update.update_id.clone());
        metadata.from = Some(update.from.clone());
        metadata.to = Some(update.to.clone());
        metadata.desc_path = Some(update.desc_path.clone());
        metadata.target_arch = Some(update.target_arch.clone());
        metadata.target_os_version = Some(update.target_os_version.clone());
        members.push((update.desc_path.clone(), update.desc.clone()));
    }
    let value = serde_json::to_value(&metadata).map_err(io::Error::other)?;
    let hash = metadata_hash(&value)?;
    let package_members = members.iter().filter(|(name, _)| name.starts_with("packages/")).cloned().collect::<Vec<_>>();
    let signature = signing_key.sign(&container_signature_payload(&hash, &package_members));
    metadata.signature.sig = hex::encode(signature.to_bytes());
    let encoded = crate::canonical_json(&serde_json::to_value(&metadata).map_err(io::Error::other)?);

    let file = fs::File::create(output)?;
    let mut builder = tar::Builder::new(file);
    append_bytes(&mut builder, "metadata.json", &encoded)?;
    let mut sorted = members.clone();
    sorted.sort_by(|left, right| left.0.cmp(&right.0));
    for (path, body) in &sorted { append_bytes(&mut builder, path, body)?; }
    append_bytes(&mut builder, "signatures/container.sig", hex::encode(signature.to_bytes()).as_bytes())?;
    builder.finish()?;
    Ok(())
}

fn append_bytes<W: io::Write>(builder: &mut tar::Builder<W>, name: &str, bytes: &[u8]) -> io::Result<()> {
    let mut header = tar::Header::new_gnu();
    header.set_size(bytes.len() as u64);
    header.set_mode(0o644);
    header.set_cksum();
    builder.append_data(&mut header, name, bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};
    use std::time::{SystemTime, UNIX_EPOCH};

    fn key() -> SigningKey { SigningKey::from_bytes(&[11; 32]) }
    fn trusted(key: &SigningKey) -> TrustedKey { TrustedKey { key_id: "forma-release".into(), public_key: key.verifying_key().to_bytes(), epoch: 1 } }
    fn no_revocations() -> Revocations { Revocations { repository_id: "local".into(), generation: 0, expires_at: "2099-01-01T00:00:00Z".into(), keys: vec![], packages: vec![] } }
    fn temp(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("fpm-container-{}-{}", std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        crate::ensure_dir(&dir).unwrap();
        dir.join(name)
    }

    fn signed_app(key: &SigningKey, id: &str, version: &str) -> Vec<u8> {
        let file = "bin/editor";
        let content = b"#!/bin/sh\n".to_vec();
        let mut checksums = serde_json::Map::new();
        checksums.insert(file.to_string(), serde_json::Value::String(format!("sha256-{}", hex::encode(Sha256::digest(&content)))));
        let mut manifest = serde_json::json!({
            "id": id, "name": "Editor", "type": "app", "version": version, "arch": "x86_64",
            "min_kernel_abi": 1, "permission_schema": 1, "entry": file,
            "files": [file],
            "permissions": ["fs:read:/Users/$SELF"],
        });
        manifest["checksums"] = serde_json::Value::Object(checksums);
        let raw = serde_json::to_vec(&manifest).unwrap();
        let hash = archive::manifest_hash(&raw).unwrap();
        let message = archive::signature_payload(&hash, &[(file.to_string(), content.clone())]);
        let signature = key.sign(&message);
        manifest["integrity"] = serde_json::json!({ "manifest_hash": hash, "files": [file] });
        manifest["signature"] = serde_json::json!({ "key_id": "forma-release", "epoch": 1, "sig": hex::encode(signature.to_bytes()) });
        let mut bytes = Vec::new();
        let mut builder = tar::Builder::new(&mut bytes);
        append_bytes(&mut builder, "manifest.json", &serde_json::to_vec(&manifest).unwrap()).unwrap();
        append_bytes(&mut builder, file, &content).unwrap();
        builder.finish().unwrap();
        drop(builder);
        bytes
    }

    #[test]
    fn verifies_signed_set_container() {
        let signing = key();
        let app = signed_app(&signing, "org.forma.editor", "1.1.0");
        let output = temp("suite.set");
        pack_container(&output, ContainerInput {
            kind: "package-set".into(), container_id: "com.example.office".into(), arch: "x86_64".into(),
            os: "forma".into(), os_version: "1.1.0".into(), created_at: "2026-10-15T00:00:00Z".into(),
            packages: vec![ContainerPackageInput { path: "packages/editor.fap".into(), package_type: "app".into(), id: "org.forma.editor".into(), version: "1.1.0".into(), bytes: app.clone(), base_version: None }],
            update: None,
        }, "forma-release", 1, &signing).unwrap();
        let report = verify_container(&output, &trusted(&signing), &no_revocations()).unwrap();
        assert_eq!(report.kind, "package-set");
        assert_eq!(report.packages.len(), 1);
        fs::remove_dir_all(output.parent().unwrap()).unwrap();
    }

    #[test]
    fn rejects_tampered_container_member() {
        let signing = key();
        let app = signed_app(&signing, "org.forma.editor", "1.1.0");
        let clean = temp("clean.set");
        pack_container(&clean, ContainerInput {
            kind: "package-set".into(), container_id: "com.example.office".into(), arch: "x86_64".into(),
            os: "forma".into(), os_version: "1.1.0".into(), created_at: "2026-10-15T00:00:00Z".into(),
            packages: vec![ContainerPackageInput { path: "packages/editor.fap".into(), package_type: "app".into(), id: "org.forma.editor".into(), version: "1.1.0".into(), bytes: app, base_version: None }],
            update: None,
        }, "forma-release", 1, &signing).unwrap();
        // 篡改：把成员字节改写后再验签
        let mut bytes = fs::read(&clean).unwrap();
        let position = bytes.windows(4).position(|w| w == b"#!/b").unwrap();
        bytes[position + 3] = b'X';
        let tampered = temp("tampered.set");
        fs::write(&tampered, &bytes).unwrap();
        assert!(verify_container(&tampered, &trusted(&signing), &no_revocations()).is_err());
        fs::remove_dir_all(clean.parent().unwrap()).unwrap();
    }

    #[test]
    fn verifies_offline_update_container() {
        let signing = key();
        let app = signed_app(&signing, "org.forma.editor", "1.1.0");
        let package_hash = format!("sha256-{}", hex::encode(Sha256::digest(&app)));
        let desc = serde_json::json!({
            "update_id": "upd-1", "from": "1.0.0", "to": "1.1.0",
            "resolved_lock": { "kernel_abi": 1, "system_lib_versions": {}, "packages": [
                { "id": "org.forma.editor", "version": "1.1.0", "sha256": package_hash, "dep_kernel_abi": 1, "artifact": "full", "reboot_required": false } ] },
            "packages": [ { "type": "app", "path": "packages/editor.fap", "reboot_required": false } ],
            "config": [], "signature": "dev-fixture"
        });
        let output = temp("update.fup");
        pack_container(&output, ContainerInput {
            kind: "offline-update".into(), container_id: "com.example.office".into(), arch: "x86_64".into(),
            os: "forma".into(), os_version: "1.1.0".into(), created_at: "2026-10-15T00:00:00Z".into(),
            packages: vec![ContainerPackageInput { path: "packages/editor.fap".into(), package_type: "app".into(), id: "org.forma.editor".into(), version: "1.1.0".into(), bytes: app, base_version: None }],
            update: Some(ContainerUpdate { update_id: "upd-1".into(), from: "1.0.0".into(), to: "1.1.0".into(), desc_path: "update.desc".into(), target_arch: "x86_64".into(), target_os_version: "1.1.0".into(), desc: serde_json::to_vec(&desc).unwrap() }),
        }, "forma-release", 1, &signing).unwrap();
        let report = verify_container(&output, &trusted(&signing), &no_revocations()).unwrap();
        assert_eq!(report.kind, "offline-update");
        fs::remove_dir_all(output.parent().unwrap()).unwrap();
    }

    #[test]
    fn rejects_package_set_with_update_fields() {
        let metadata = ContainerMetadata {
            schema: 1, kind: "package-set".into(), container_id: "com.example.office".into(), created_at: "2026-10-15T00:00:00Z".into(),
            arch: "x86_64".into(), os: "forma".into(), os_version: "1.1.0".into(),
            packages: vec![ContainerPackage { path: "packages/editor.fap".into(), package_type: "app".into(), id: "org.forma.editor".into(), version: "1.1.0".into(), package_hash: format!("sha256-{}", "0".repeat(64)), manifest_hash: Some(format!("sha256-{}", "0".repeat(64))), tree_hash: Some(format!("sha256-{}", "0".repeat(64))), base_version: None, base_tree_hash: None }],
            signature: ContainerSignature { key_id: "k".into(), epoch: 1, sig: "00".into() },
            update_id: Some("upd-1".into()), from: None, to: None, desc_path: None, target_arch: None, target_os_version: None, revocations_path: None,
        };
        assert!(validate_metadata(&metadata, "set").is_err());
    }

    #[test]
    fn rejects_delta_lock_without_base() {
        let text = r#"{"update_id":"u","from":"1.0.0","to":"1.1.0","resolved_lock":{"kernel_abi":1,"system_lib_versions":{},"packages":[{"id":"a","version":"1.1.0","sha256":"sha256-0000000000000000000000000000000000000000000000000000000000000000","dep_kernel_abi":1,"artifact":"delta"}]},"packages":[{"type":"app","path":"packages/a.fap"}],"config":[],"signature":"s"}"#;
        let desc: crate::desc::UpdateDesc = serde_json::from_str(text).unwrap();
        assert!(crate::desc::validate_update_desc(&desc, "1.0.0").is_err());
    }
}
