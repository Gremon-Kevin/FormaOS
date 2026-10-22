//! FPM 发布工具（构建期，不属于设备 TCB）：打包 package、签名索引/描述文件、构建容器与增量包。

use ed25519_dalek::{Signer, SigningKey};
use serde::Deserialize;
use std::{env, path::Path, process::ExitCode};

fn usage() { eprintln!("usage: fpm-publisher <pack|index-sign|desc-sign|revocation-sign|generation-sign|delta|container-pack> ...\n\
    pack <package-dir> <out.fap|frp>\n\
    index-sign <index.json> <secret-hex>\n\
    desc-sign <system-update.desc> <secret-hex>\n\
    revocation-sign <revocations.json> <secret-hex>\n\
    generation-sign <generation.json> <secret-hex>\n\
    delta <base-package> <target-package> <out.delta> <secret-hex> [key-id] [epoch]\n\
    container-pack <spec.json> <out.set|fup> <secret-hex> [key-id] [epoch]"); }

fn secret(hex_value: &str) -> Result<SigningKey, String> {
    let bytes = hex::decode(hex_value).map_err(|error| error.to_string())?;
    let bytes: [u8; 32] = bytes.try_into().map_err(|_| "secret key must be 32 bytes".to_string())?;
    Ok(SigningKey::from_bytes(&bytes))
}

fn sign_canonical_without(value: &serde_json::Value, field: &str, key: &SigningKey) -> String {
    let mut value = value.clone();
    if let Some(map) = value.as_object_mut() { map.remove(field); }
    hex::encode(key.sign(&fpm_core::canonical_json(&value)).to_bytes())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Spec {
    kind: String,
    container_id: String,
    arch: String,
    os: String,
    os_version: String,
    created_at: String,
    packages: Vec<SpecPackage>,
    #[serde(default)] update: Option<SpecUpdate>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SpecPackage {
    path: String,
    #[serde(rename = "type")] package_type: String,
    id: String,
    version: String,
    file: String,
    #[serde(default)] base_version: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SpecUpdate {
    update_id: String,
    from: String,
    to: String,
    desc_path: String,
    desc_file: String,
    target_arch: String,
    target_os_version: String,
}

fn main() -> ExitCode {
    let mut args = env::args().skip(1);
    let result: Result<(), String> = match args.next().as_deref() {
        Some("pack") => match (args.next(), args.next()) {
            (Some(source), Some(output)) => fpm_core::archive::pack_directory(Path::new(&source), Path::new(&output)).map_err(|error| error.to_string()),
            _ => Err("pack requires <directory> <output>".into()),
        },
        Some("index-sign") => match (args.next(), args.next()) {
            (Some(path), Some(secret_hex)) => (|| {
                let value: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).map_err(|error| error.to_string())?).map_err(|error| error.to_string())?;
                let key = secret(&secret_hex)?;
                println!("{}", hex::encode(key.sign(&fpm_core::canonical_json(&value)).to_bytes()));
                Ok(())
            })(),
            _ => Err("index-sign requires <index.json> <secret-hex>".into()),
        },
        Some("desc-sign") => match (args.next(), args.next()) {
            (Some(path), Some(secret_hex)) => (|| {
                let value: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).map_err(|error| error.to_string())?).map_err(|error| error.to_string())?;
                let key = secret(&secret_hex)?;
                println!("{}", sign_canonical_without(&value, "signature", &key));
                Ok(())
            })(),
            _ => Err("desc-sign requires <desc> <secret-hex>".into()),
        },
        Some("revocation-sign") => match (args.next(), args.next()) {
            (Some(path), Some(secret_hex)) => (|| {
                // 撤销列表整体签名（外部签名，见 fpm-cli.md「源管理」）。
                let value: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).map_err(|error| error.to_string())?).map_err(|error| error.to_string())?;
                let key = secret(&secret_hex)?;
                println!("{}", hex::encode(key.sign(&fpm_core::canonical_json(&value)).to_bytes()));
                Ok(())
            })(),
            _ => Err("revocation-sign requires <revocations.json> <secret-hex>".into()),
        },
        Some("generation-sign") => match (args.next(), args.next()) {
            (Some(path), Some(secret_hex)) => (|| {
                // runtime signing key 签发 dynlinker generation/closure：签 body（去掉 signature）。
                let value: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).map_err(|error| error.to_string())?).map_err(|error| error.to_string())?;
                let key = secret(&secret_hex)?;
                println!("{}", sign_canonical_without(&value, "signature", &key));
                Ok(())
            })(),
            _ => Err("generation-sign requires <file> <secret-hex>".into()),
        },
        Some("delta") => match (args.next(), args.next(), args.next(), args.next()) {
            (Some(base), Some(target), Some(output), Some(secret_hex)) => (|| {
                let key = secret(&secret_hex)?;
                let key_id = args.next().unwrap_or_else(|| "local".into());
                let epoch: u64 = args.next().and_then(|value| value.parse().ok()).unwrap_or(1);
                let bytes = fpm_core::delta::build_files(Path::new(&base), Path::new(&target), &key_id, epoch, &key).map_err(|error| error.to_string())?;
                std::fs::write(&output, bytes).map_err(|error| error.to_string())?;
                println!("delta {base} -> {target} written to {output}");
                Ok(())
            })(),
            _ => Err("delta requires <base> <target> <out> <secret-hex> [key-id] [epoch]".into()),
        },
        Some("container-pack") => match (args.next(), args.next(), args.next()) {
            (Some(spec_path), Some(output), Some(secret_hex)) => (|| {
                let spec: Spec = serde_json::from_slice(&std::fs::read(&spec_path).map_err(|error| error.to_string())?).map_err(|error| error.to_string())?;
                let key = secret(&secret_hex)?;
                let key_id = args.next().unwrap_or_else(|| "local".into());
                let epoch: u64 = args.next().and_then(|value| value.parse().ok()).unwrap_or(1);
                let mut packages = Vec::new();
                for package in spec.packages {
                    let bytes = std::fs::read(&package.file).map_err(|error| format!("{}: {error}", package.file))?;
                    packages.push(fpm_core::container::ContainerPackageInput { path: package.path, package_type: package.package_type, id: package.id, version: package.version, bytes, base_version: package.base_version });
                }
                let update = match spec.update {
                    Some(update) => Some(fpm_core::container::ContainerUpdate {
                        update_id: update.update_id, from: update.from, to: update.to, desc_path: update.desc_path,
                        target_arch: update.target_arch, target_os_version: update.target_os_version,
                        desc: std::fs::read(&update.desc_file).map_err(|error| format!("{}: {error}", update.desc_file))?,
                    }),
                    None => None,
                };
                fpm_core::container::pack_container(Path::new(&output), fpm_core::container::ContainerInput {
                    kind: spec.kind, container_id: spec.container_id, arch: spec.arch, os: spec.os, os_version: spec.os_version, created_at: spec.created_at, packages, update,
                }, &key_id, epoch, &key).map_err(|error| error.to_string())?;
                println!("container packed to {output}");
                Ok(())
            })(),
            _ => Err("container-pack requires <spec.json> <out> <secret-hex> [key-id] [epoch]".into()),
        },
        _ => { usage(); Err("unknown publisher command".into()) }
    };
    match result { Ok(()) => ExitCode::SUCCESS, Err(error) => { eprintln!("fpm-publisher: {error}"); ExitCode::from(1) } }
}
