use crate::{canonical_json, parse_manifest, valid_package_path};
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, fs::{self, File}, io, path::Path};

#[derive(Debug, PartialEq, Eq)]
pub struct ArchiveReport {
    pub manifest_hash: String,
    pub tree_hash: String,
    pub package_hash: String,
    pub entries: usize,
}

pub fn verify_package(path: &Path) -> io::Result<ArchiveReport> {
    if path.is_dir() { return verify_directory(path); }
    let bytes = fs::read(path)?;
    let name = path.to_str().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "package path is not UTF-8"))?;
    verify_package_bytes(name, &bytes)
}

/// 从内存字节验证一个 `.fap`/`.frp` 归档（容器成员使用，避免落盘）。
pub fn verify_package_bytes(name: &str, bytes: &[u8]) -> io::Result<ArchiveReport> {
    let name_path = Path::new(name);
    if !matches!(name_path.extension().and_then(|v| v.to_str()), Some("fap") | Some("frp")) { return Err(io::Error::new(io::ErrorKind::InvalidInput, "package extension must be .fap/.frp")); }
    let mut archive = tar::Archive::new(io::Cursor::new(bytes));
    let mut names = BTreeSet::new();
    let mut manifest = None; let mut files = Vec::new();
    for entry in archive.entries()? {
        let mut entry = entry?;
        if !entry.header().entry_type().is_file() { return Err(io::Error::new(io::ErrorKind::InvalidData, "package may contain regular files only")); }
        let raw = entry.path()?.to_str().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "package path is not UTF-8"))?.to_owned();
        if !valid_package_path(&raw) || !names.insert(raw.clone()) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "unsafe or duplicate package path"));
        }
        let mut bytes = Vec::new();
        io::Read::read_to_end(&mut entry, &mut bytes)?;
        if raw == "manifest.json" { manifest = Some(bytes); }
        else { files.push((raw, bytes)); }
    }
    let manifest = manifest.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "package missing manifest.json"))?;
    let parsed = parse_manifest(std::str::from_utf8(&manifest).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "manifest is not UTF-8"))?)
        .map_err(|errors| io::Error::new(io::ErrorKind::InvalidData, errors.join("; ")))?;
    validate_integrity(&manifest, &parsed)?;
    verify_content(&parsed, &files)?;
    ensure_extension(name_path, &parsed)?;
    let tree_hash = normalized_tree_hash(&files);
    Ok(ArchiveReport { manifest_hash: manifest_hash(&manifest)?, tree_hash, package_hash: hex::encode(Sha256::digest(bytes)), entries: files.len() + 1 })
}

pub fn pack_directory(source: &Path, output: &Path) -> io::Result<()> { pack_directory_inner(source, output) }
/// 从已安装实例目录（无扩展名）重建规范化归档（`fpm export`）。
pub fn pack_instance(source: &Path, output: &Path) -> io::Result<()> { pack_directory_inner(source, output) }
fn pack_directory_inner(source: &Path, output: &Path) -> io::Result<()> {
    let report = verify_directory(source)?;
    let file = File::create(output)?;
    let mut builder = tar::Builder::new(file);
    let mut paths = Vec::new(); collect_paths(source, source, &mut paths)?; paths.sort();
    for relative in paths { builder.append_path_with_name(source.join(&relative), Path::new(&relative))?; }
    builder.finish()?;
    let output_report = verify_package(output)?;
    if report.manifest_hash != output_report.manifest_hash || report.tree_hash != output_report.tree_hash { return Err(io::Error::new(io::ErrorKind::InvalidData, "packed archive does not preserve normalized contents")); }
    Ok(())
}

/// 将归档字节解包到目录（路径安全校验；仅允许常规文件）。
pub fn extract_archive(bytes: &[u8], destination: &Path) -> io::Result<()> {
    let mut archive = tar::Archive::new(io::Cursor::new(bytes));
    for entry in archive.entries()? {
        let mut entry = entry?;
        if !entry.header().entry_type().is_file() { return Err(io::Error::new(io::ErrorKind::InvalidData, "package may contain regular files only")); }
        let raw = entry.path()?.to_str().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "package path is not UTF-8"))?.to_owned();
        if !valid_package_path(&raw) { return Err(io::Error::new(io::ErrorKind::InvalidData, "unsafe package path")); }
        let mut body = Vec::new();
        io::Read::read_to_end(&mut entry, &mut body)?;
        let out = destination.join(&raw);
        if let Some(parent) = out.parent() { crate::ensure_dir(parent)?; }
        fs::write(&out, &body)?;
    }
    Ok(())
}

fn collect_paths(root: &Path, current: &Path, output: &mut Vec<String>) -> io::Result<()> {
    for item in fs::read_dir(current)? { let item = item?; let path = item.path(); let kind = item.file_type()?; if kind.is_symlink() { return Err(io::Error::new(io::ErrorKind::InvalidData, "symbolic links are forbidden in packages")); } if kind.is_dir() { collect_paths(root, &path, output)?; } else if kind.is_file() { let relative = path.strip_prefix(root).map_err(io::Error::other)?; let raw = relative.to_str().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "package path is not UTF-8"))?.replace('\\', "/"); output.push(raw); } else { return Err(io::Error::new(io::ErrorKind::InvalidData, "special package file is forbidden")); } }
    Ok(())
}

fn verify_directory(path: &Path) -> io::Result<ArchiveReport> { verify_directory_inner(path) }
/// 校验已安装实例目录（与 `verify_directory` 等价；两者都允许无扩展名的 bundle 目录）。
pub fn verify_instance(path: &Path) -> io::Result<ArchiveReport> { verify_directory_inner(path) }
fn verify_directory_inner(path: &Path) -> io::Result<ArchiveReport> {
    // 解包/安装后的 bundle 目录不带扩展名，类型由 manifest 的 type 决定；
    // 仅当目录名恰好带 .fap/.frp 时才校验扩展名与 manifest 类型一致。
    let manifest_path = path.join("manifest.json"); let manifest = fs::read(&manifest_path)?;
    let parsed = crate::parse_manifest(std::str::from_utf8(&manifest).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "manifest is not UTF-8"))?)
        .map_err(|errors| io::Error::new(io::ErrorKind::InvalidData, errors.join("; ")))?;
    validate_integrity(&manifest, &parsed)?;
    if matches!(path.extension().and_then(|v| v.to_str()), Some("fap") | Some("frp")) { ensure_extension(path, &parsed)?; }
    let mut paths = Vec::new(); collect_paths(path, path, &mut paths)?; paths.sort(); let mut files = Vec::new();
    for relative in paths { if !valid_package_path(&relative) { return Err(io::Error::new(io::ErrorKind::InvalidData, "unsafe package path")); } if relative != "manifest.json" { let bytes = fs::read(path.join(&relative))?; files.push((relative, bytes)); } }
    verify_content(&parsed, &files)?;
    let tree_hash = normalized_tree_hash(&files);
    Ok(ArchiveReport { manifest_hash: manifest_hash(&manifest)?, tree_hash: tree_hash.clone(), package_hash: tree_hash, entries: files.len() + 1 })
}

fn ensure_extension(path: &Path, manifest: &crate::Manifest) -> io::Result<()> { let extension = path.extension().and_then(|value| value.to_str()).unwrap_or_default(); let expected = match manifest.bundle_type { crate::BundleType::App => "fap", crate::BundleType::Runtime => "frp" }; if extension != expected { Err(io::Error::new(io::ErrorKind::InvalidData, "package extension does not match manifest type")) } else { Ok(()) } }
fn validate_integrity(raw: &[u8], parsed: &crate::Manifest) -> io::Result<()> { if let Some(integrity) = &parsed.integrity { let actual = manifest_hash(raw)?; if actual != integrity.manifest_hash { return Err(io::Error::new(io::ErrorKind::InvalidData, "manifest hash does not match integrity.manifest_hash")); } if !integrity.files.is_empty() { let declared: BTreeSet<_> = parsed.files.iter().map(String::as_str).collect(); let frozen: BTreeSet<_> = integrity.files.iter().map(String::as_str).collect(); if declared != frozen { return Err(io::Error::new(io::ErrorKind::InvalidData, "integrity.files does not match manifest files")); } } } Ok(()) }
fn verify_content(manifest: &crate::Manifest, files: &[(String, Vec<u8>)]) -> io::Result<()> { let actual: BTreeSet<_> = files.iter().map(|(path, _)| path.as_str()).collect(); let declared: BTreeSet<_> = manifest.files.iter().map(String::as_str).collect(); if actual != declared { return Err(io::Error::new(io::ErrorKind::InvalidData, "manifest files does not exactly match package contents")); } for (path, bytes) in files { let expected = manifest.checksums.get(path).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "file is missing checksum"))?; if expected.strip_prefix("sha256-") != Some(&hex::encode(Sha256::digest(bytes))) { return Err(io::Error::new(io::ErrorKind::InvalidData, "file checksum mismatch")); } } Ok(()) }
fn normalized_tree_hash(files: &[(String, Vec<u8>)]) -> String { let mut sorted = files.iter().collect::<Vec<_>>(); sorted.sort_by(|left, right| left.0.cmp(&right.0)); let mut hash = Sha256::new(); for (path, bytes) in sorted { hash.update(path.as_bytes()); hash.update([0]); hash.update(Sha256::digest(bytes)); } hex::encode(hash.finalize()) }
/// 规范化文件树哈希（delta 基线校验用）。
pub fn tree_hash(files: &[(String, Vec<u8>)]) -> String { normalized_tree_hash(files) }
pub fn manifest_hash(raw: &[u8]) -> io::Result<String> { let mut value: serde_json::Value = serde_json::from_slice(raw).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?; if let Some(map) = value.as_object_mut() { map.remove("integrity"); map.remove("signature"); } Ok(hex::encode(Sha256::digest(canonical_json(&value)))) }
/// 签名覆盖载荷：规范化 manifest 哈希 + 按路径字典序排序的文件哈希表。
pub fn signature_payload(manifest_hash: &str, files: &[(String, Vec<u8>)]) -> Vec<u8> { let mut sorted = files.iter().collect::<Vec<_>>(); sorted.sort_by(|left, right| left.0.cmp(&right.0)); let mut message = manifest_hash.as_bytes().to_vec(); for (path, bytes) in sorted { message.extend_from_slice(path.as_bytes()); message.push(0); message.extend_from_slice(&Sha256::digest(bytes)); } message }
/// 完整验证签名 package：文件哈希 + integrity.manifest_hash + Ed25519 签名。
pub fn verify_signed_package(path: &Path, key: &crate::trust::TrustedKey, revocations: &crate::trust::Revocations) -> io::Result<ArchiveReport> {
    let report = verify_package(path)?;
    let parsed = read_manifest(path)?;
    let signature = parsed.signature.as_ref().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "package has no signature"))?;
    let message = signature_payload(&report.manifest_hash, &read_files(path)?);
    let sig = decode_signature(&signature.sig)?;
    if !crate::trust::verify_signed_payload(key, &message, &sig, signature.epoch, revocations, &signature.key_id, Some(&report.package_hash)) { return Err(io::Error::new(io::ErrorKind::InvalidData, "Ed25519 package signature invalid")); }
    Ok(report)
}
fn decode_signature(hex_value: &str) -> io::Result<[u8; 64]> { let bytes = hex::decode(hex_value).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid signature hex"))?; bytes.try_into().map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "signature must be 64 bytes")) }

struct ArchiveParts { manifest: Vec<u8>, files: Vec<(String, Vec<u8>)> }

/// 拆分归档为 manifest 字节与文件表（delta/export 使用）。
pub fn split_archive(bytes: &[u8]) -> io::Result<(Vec<u8>, Vec<(String, Vec<u8>)>)> { let parts = archive_parts(bytes)?; Ok((parts.manifest, parts.files)) }

fn archive_parts(bytes: &[u8]) -> io::Result<ArchiveParts> {
    let mut archive = tar::Archive::new(io::Cursor::new(bytes));
    let mut manifest = None;
    let mut files = Vec::new();
    for entry in archive.entries()? {
        let mut entry = entry?;
        if !entry.header().entry_type().is_file() { continue; }
        let raw = entry.path()?.to_str().map(|value| value.to_owned()).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "non UTF-8 path"))?;
        let mut buf = Vec::new();
        io::Read::read_to_end(&mut entry, &mut buf)?;
        if raw == "manifest.json" { manifest = Some(buf); } else { files.push((raw, buf)); }
    }
    Ok(ArchiveParts { manifest: manifest.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "package missing manifest.json"))?, files })
}

/// 从内存字节验证签名 package（容器成员使用）。
pub fn verify_signed_package_bytes(name: &str, bytes: &[u8], key: &crate::trust::TrustedKey, revocations: &crate::trust::Revocations) -> io::Result<ArchiveReport> {
    let report = verify_package_bytes(name, bytes)?;
    let parts = archive_parts(bytes)?;
    let parsed = crate::parse_manifest(std::str::from_utf8(&parts.manifest).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "manifest is not UTF-8"))?).map_err(|errors| io::Error::new(io::ErrorKind::InvalidData, errors.join("; ")))?;
    let signature = parsed.signature.as_ref().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "package has no signature"))?;
    let message = signature_payload(&report.manifest_hash, &parts.files);
    let sig = decode_signature(&signature.sig)?;
    if !crate::trust::verify_signed_payload(key, &message, &sig, signature.epoch, revocations, &signature.key_id, Some(&report.package_hash)) { return Err(io::Error::new(io::ErrorKind::InvalidData, "Ed25519 package signature invalid")); }
    Ok(report)
}
fn read_manifest(path: &Path) -> io::Result<crate::Manifest> { let bytes = fs::read(path.join("manifest.json")).or_else(|_| read_manifest_from_archive(path))?; crate::parse_manifest(std::str::from_utf8(&bytes).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "manifest is not UTF-8"))?).map_err(|errors| io::Error::new(io::ErrorKind::InvalidData, errors.join("; "))) }
fn read_manifest_from_archive(path: &Path) -> io::Result<Vec<u8>> { let file = File::open(path)?; let mut archive = tar::Archive::new(file); for entry in archive.entries()? { let mut entry = entry?; if entry.path()?.to_str() == Some("manifest.json") { let mut bytes = Vec::new(); io::Read::read_to_end(&mut entry, &mut bytes)?; return Ok(bytes); } } Err(io::Error::new(io::ErrorKind::NotFound, "manifest.json not found in package")) }
fn read_files(path: &Path) -> io::Result<Vec<(String, Vec<u8>)>> { if path.is_dir() { let mut files = Vec::new(); for (raw, bytes) in read_files_from_dir(path)? { if raw != "manifest.json" { files.push((raw, bytes)); } } return Ok(files); } let file = File::open(path)?; let mut archive = tar::Archive::new(file); let mut files = Vec::new(); for entry in archive.entries()? { let mut entry = entry?; let raw = entry.path()?.to_str().map(|value| value.to_owned()).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "non UTF-8 path"))?; if raw == "manifest.json" { continue; } let mut bytes = Vec::new(); io::Read::read_to_end(&mut entry, &mut bytes)?; files.push((raw, bytes)); } Ok(files) }
fn read_files_from_dir(path: &Path) -> io::Result<Vec<(String, Vec<u8>)>> { let mut paths = Vec::new(); collect_paths(path, path, &mut paths)?; let mut files = Vec::new(); for relative in paths { files.push((relative.clone(), fs::read(path.join(&relative))?)); } Ok(files) }

pub fn verify_package_hashes(path: &Path, expected_manifest_hash: &str, expected_package_hash: &str) -> io::Result<ArchiveReport> {
    let report = verify_package(path)?;
    if report.manifest_hash != expected_manifest_hash || report.package_hash != expected_package_hash {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "package hash or manifest hash mismatch"));
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BundleType, Dependencies, Integrity, Manifest, ManifestSignature};
    use crate::trust::{Revocations, TrustedKey};
    use ed25519_dalek::{Signer, SigningKey};
    use std::time::{SystemTime, UNIX_EPOCH};

    fn empty_revocations() -> Revocations {
        Revocations { repository_id: "local".into(), generation: 0, expires_at: "2099-01-01T00:00:00Z".into(), keys: vec![], packages: vec![] }
    }

    #[test]
    fn manifest_hash_strips_integrity_and_signature() {
        let raw = br#"{"id":"org.x.a","type":"app","version":"1.0.0","arch":"x86_64","integrity":{"manifest_hash":"deadbeef","files":[]},"signature":{"key_id":"k","epoch":1,"sig":"ab"},"files":[],"checksums":{}}"#;
        let stripped = manifest_hash(raw).unwrap();
        // 移除 integrity/signature 后 hash 与无这两字段的相同
        let clean = br#"{"id":"org.x.a","type":"app","version":"1.0.0","arch":"x86_64","files":[],"checksums":{}}"#;
        assert_eq!(manifest_hash(clean).unwrap(), stripped);
    }

    #[test]
    fn verifies_signed_package_end_to_end_and_rejects_tampering() {
        let root = std::env::temp_dir().join(format!("fpm-sig-{}", SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        let dir = root.join("editor.fap");
        crate::ensure_dir(dir.join("bin")).unwrap();
        fs::write(dir.join("bin/editor"), b"#!/bin/sh\n").unwrap();
        let signing = SigningKey::from_bytes(&[9; 32]);
        let mut manifest = Manifest {
            id: "org.forma.editor".into(), name: "Editor".into(), bundle_type: BundleType::App, system: false,
            version: "1.0.0".into(), arch: "x86_64".into(), min_kernel_abi: Some(1), permission_schema: Some(1),
            entry: Some("bin/editor".into()), files: vec!["bin/editor".into()],
            checksums: [("bin/editor".into(), format!("sha256-{}", hex::encode(Sha256::digest(b"#!/bin/sh\n"))))].into_iter().collect(),
            dependencies: Dependencies::default(), permissions: vec!["fs:read:/Users/$SELF".into()], ..Manifest::default()
        };
        let first = serde_json::to_vec(&manifest).unwrap();
        let mhash = manifest_hash(&first).unwrap();
        let message = signature_payload(&mhash, &[("bin/editor".into(), b"#!/bin/sh\n".to_vec())]);
        let sig = signing.sign(&message);
        manifest.integrity = Some(Integrity { manifest_hash: mhash.clone(), files: vec!["bin/editor".into()] });
        manifest.signature = Some(ManifestSignature { key_id: "forma-release".into(), epoch: 1, sig: hex::encode(sig.to_bytes()) });
        fs::write(dir.join("manifest.json"), serde_json::to_vec(&manifest).unwrap()).unwrap();
        let key = TrustedKey { key_id: "forma-release".into(), public_key: signing.verifying_key().to_bytes(), epoch: 1 };
        verify_signed_package(&dir, &key, &empty_revocations()).unwrap();
        // 篡改 payload：bin/editor 内容变化 → 文件哈希不匹配
        fs::write(dir.join("bin/editor"), b"#!/bin/sh\ntampered\n").unwrap();
        assert!(verify_signed_package(&dir, &key, &empty_revocations()).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn rejects_signature_from_untrusted_key() {
        let root = std::env::temp_dir().join(format!("fpm-sig2-{}", SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        let dir = root.join("editor.fap");
        crate::ensure_dir(dir.join("bin")).unwrap();
        fs::write(dir.join("bin/editor"), b"#!/bin/sh\n").unwrap();
        let signing = SigningKey::from_bytes(&[9; 32]);
        let mut manifest = Manifest {
            id: "org.forma.editor".into(), name: "Editor".into(), bundle_type: BundleType::App, system: false,
            version: "1.0.0".into(), arch: "x86_64".into(), min_kernel_abi: Some(1), permission_schema: Some(1),
            entry: Some("bin/editor".into()), files: vec!["bin/editor".into()],
            checksums: [("bin/editor".into(), format!("sha256-{}", hex::encode(Sha256::digest(b"#!/bin/sh\n"))))].into_iter().collect(),
            dependencies: Dependencies::default(), permissions: vec!["fs:read:/Users/$SELF".into()], ..Manifest::default()
        };
        let mhash = manifest_hash(&serde_json::to_vec(&manifest).unwrap()).unwrap();
        let message = signature_payload(&mhash, &[("bin/editor".into(), b"#!/bin/sh\n".to_vec())]);
        let sig = signing.sign(&message);
        manifest.integrity = Some(Integrity { manifest_hash: mhash.clone(), files: vec!["bin/editor".into()] });
        manifest.signature = Some(ManifestSignature { key_id: "forma-release".into(), epoch: 1, sig: hex::encode(sig.to_bytes()) });
        fs::write(dir.join("manifest.json"), serde_json::to_vec(&manifest).unwrap()).unwrap();
        // 信任根持有不同 key_id → 拒绝
        let other_key = TrustedKey { key_id: "other".into(), public_key: SigningKey::from_bytes(&[3; 32]).verifying_key().to_bytes(), epoch: 1 };
        assert!(verify_signed_package(&dir, &other_key, &empty_revocations()).is_err());
        fs::remove_dir_all(root).unwrap();
    }
}
