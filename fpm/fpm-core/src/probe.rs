//! KI-4 最小复现：在同一进程内"构造 tar package → 立即读回校验"，循环 N 次，
//! 收集首次/全部不一致。用于定位设备端非确定性（见 docs/known-issues.md KI-4）。

use crate::archive;
use sha2::{Digest, Sha256};
use std::io;

pub struct ProbeReport { pub iterations: usize, pub failures: Vec<(usize, String)> }

impl ProbeReport { pub fn is_clean(&self) -> bool { self.failures.is_empty() } }

fn append<W: io::Write>(builder: &mut tar::Builder<W>, name: &str, bytes: &[u8]) -> io::Result<()> {
    let mut header = tar::Header::new_gnu();
    header.set_size(bytes.len() as u64);
    header.set_mode(0o644);
    header.set_cksum();
    builder.append_data(&mut header, name, bytes)
}

/// 单次：构造一个未签名 app package 的内存字节，再用 `verify_package_bytes` 读回校验。
pub fn single(seed: usize) -> io::Result<()> {
    let content = format!("payload-{seed}\n").into_bytes();
    let entry = format!("bin/file{seed}");
    let mut checksums = serde_json::Map::new();
    checksums.insert(entry.clone(), serde_json::Value::String(format!("sha256-{}", hex::encode(Sha256::digest(&content)))));
    let mut manifest = serde_json::json!({ "id": "org.forma.probe", "name": "Probe", "type": "app", "version": "1.0.0", "arch": "x86_64", "min_kernel_abi": 1, "permission_schema": 1, "entry": entry, "files": [entry], "permissions": ["fs:read:/Users/$SELF"] });
    manifest["checksums"] = serde_json::Value::Object(checksums);
    let manifest_bytes = serde_json::to_vec(&manifest).map_err(io::Error::other)?;
    let mut bytes = Vec::new();
    let mut builder = tar::Builder::new(&mut bytes);
    append(&mut builder, "manifest.json", &manifest_bytes)?;
    append(&mut builder, &entry, &content)?;
    builder.finish()?;
    drop(builder);
    archive::verify_package_bytes("probe.fap", &bytes).map(|_| ())
}

fn once(seed: usize) -> io::Result<()> { single(seed) }

pub fn package_roundtrip(iterations: usize) -> ProbeReport {
    let mut failures = Vec::new();
    for seed in 0..iterations {
        if let Err(error) = once(seed) { failures.push((seed, error.to_string())); }
    }
    ProbeReport { iterations, failures }
}
