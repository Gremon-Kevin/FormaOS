// kernel/src/fpm/integrity.rs — bundle 文件树完整性校验
//
// 规则（fpm-format.md「完整性封装规则」）：
//   * 安装目录中除 manifest.json 外，常规文件/符号链接必须在 files[] 中；
//   * checksums 的键集合与 files[] 完全相等；
//   * 常规文件哈希字节，声明的符号链接哈希其 target 字符串；
//   * system:true app 的 files[] 允许绝对路径，但必须等于 entry / commands.entry。
//
// 所有哈希流式读取，避免把大文件整体读入内核堆。
use crate::fs_driver::FsBackend;
use crate::fpm::entry::BundleEntry;
use crate::fpm::manifest::{sha256, Manifest};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use sha2::{Digest, Sha256};

const CHUNK: usize = 64 * 1024;
const MAX_DEPTH: usize = 32;
const DIRBUF: usize = 8192;

pub struct TreeError {
    pub reason: &'static str,
    pub path: String,
}

impl TreeError {
    fn new(reason: &'static str, path: impl Into<String>) -> Self {
        Self {
            reason,
            path: path.into(),
        }
    }
}

fn join(root: &str, name: &str) -> String {
    if root.ends_with('/') {
        format!("{}{}", root, name)
    } else {
        format!("{}/{}", root, name)
    }
}

pub fn sha256_file(path: &str) -> Result<[u8; 32], TreeError> {
    let backend = FsBackend::for_path(path);
    let stat = backend
        .stat(path)
        .map_err(|_| TreeError::new("missing file", path))?;
    if stat.is_dir {
        return Err(TreeError::new("expected regular file", path));
    }
    let mut hasher = Sha256::new();
    let mut buf = Vec::new();
    buf.resize(CHUNK, 0u8);
    let mut offset = 0u64;
    loop {
        let n = backend
            .read_at(path, offset, &mut buf)
            .map_err(|_| TreeError::new("read failed", path))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        offset += n as u64;
    }
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    Ok(out)
}

fn hash_symlink(path: &str) -> Result<[u8; 32], TreeError> {
    let backend = FsBackend::for_path(path);
    let mut buf = [0u8; 4096];
    let n = backend
        .readlink(path, &mut buf)
        .map_err(|_| TreeError::new("readlink failed", path))?;
    let target = core::str::from_utf8(&buf[..n])
        .map_err(|_| TreeError::new("symlink target not utf8", path))?;
    Ok(sha256(target.as_bytes()))
}

fn declared_symlink<'a>(symlinks: &'a [(String, String)], path: &str) -> Option<&'a str> {
    symlinks
        .iter()
        .find(|(declared, _)| declared == path)
        .map(|(_, target)| target.as_str())
}

/// 遍历安装目录，收集实际存在的相对条目（文件/符号链接）。
fn walk(
    root: &str,
    rel: &str,
    depth: usize,
    out: &mut Vec<(String, u8)>,
) -> Result<(), TreeError> {
    if depth > MAX_DEPTH {
        return Err(TreeError::new("tree too deep", root));
    }
    let dir = if rel.is_empty() {
        String::from(root)
    } else {
        join(root, rel)
    };
    let backend = FsBackend::for_path(&dir);
    let mut buf = [0u8; DIRBUF];
    let mut start = 0usize;
    loop {
        let (written, emitted) = backend.readdir_typed(&dir, start, &mut buf);
        if emitted == 0 || written == 0 {
            break;
        }
        for chunk in buf[..written].split(|b| *b == b'\n') {
            if chunk.is_empty() {
                continue;
            }
            let kind = chunk[0];
            let name = match core::str::from_utf8(&chunk[1..]) {
                Ok(name) => name,
                Err(_) => return Err(TreeError::new("non-utf8 directory entry", dir.as_str())),
            };
            if name == "." || name == ".." || name.is_empty() {
                continue;
            }
            let child_rel = if rel.is_empty() {
                String::from(name)
            } else {
                format!("{}/{}", rel, name)
            };
            if kind == 4 {
                walk(root, &child_rel, depth + 1, out)?;
            } else if kind == 8 || kind == 10 {
                out.push((child_rel, kind));
            } else {
                // bundle 只允许常规文件与声明的符号链接。
                return Err(TreeError::new("illegal entry type", child_rel));
            }
        }
        start += emitted;
    }
    Ok(())
}

/// 校验安装目录树。`allow_absolute` 只对 system:true app 打开。
pub fn verify_tree(
    root: &str,
    manifest: &Manifest,
    allow_absolute: bool,
) -> Result<(), TreeError> {
    let backend = FsBackend::for_path(root);
    let mut probe = [0u8; 8];
    if backend.readlink(root, &mut probe).is_ok() {
        return Err(TreeError::new("install root is symlink", root));
    }
    match backend.stat(root) {
        Ok(stat) if stat.is_dir => {}
        _ => return Err(TreeError::new("missing install root", root)),
    }
    let mut actual = Vec::new();
    walk(root, "", 0, &mut actual)?;
    if !actual.iter().any(|(path, _)| path == "manifest.json") {
        return Err(TreeError::new("missing manifest", root));
    }

    let mut relative_declared = Vec::new();
    for (path, expected) in &manifest.checksums {
        if path.starts_with('/') {
            if !allow_absolute {
                return Err(TreeError::new("absolute file not allowed", path.as_str()));
            }
            let hash = sha256_file(path)?;
            if hash != *expected {
                return Err(TreeError::new("absolute file checksum mismatch", path.as_str()));
            }
            continue;
        }
        if !manifest.files.iter().any(|file| file == path) {
            return Err(TreeError::new("checksum without file", path.as_str()));
        }
        relative_declared.push(path.as_str());
        let full = join(root, path);
        if let Some(target) = declared_symlink(&manifest.symlinks, path) {
            let backend = FsBackend::for_path(&full);
            let mut buf = [0u8; 4096];
            let n = backend
                .readlink(&full, &mut buf)
                .map_err(|_| TreeError::new("declared symlink missing", full.as_str()))?;
            let actual_target = core::str::from_utf8(&buf[..n])
                .map_err(|_| TreeError::new("symlink target not utf8", full.as_str()))?;
            if actual_target != target {
                return Err(TreeError::new("symlink target mismatch", full.as_str()));
            }
            if sha256(target.as_bytes()) != *expected {
                return Err(TreeError::new("symlink checksum mismatch", full.as_str()));
            }
        } else {
            let hash = sha256_file(&full)?;
            if hash != *expected {
                return Err(TreeError::new("file checksum mismatch", full.as_str()));
            }
        }
    }

    // 未声明条目检查：manifest.json 与声明的相对文件之外不允许出现其他条目。
    for (path, _kind) in &actual {
        if path == "manifest.json" {
            continue;
        }
        if !relative_declared.iter().any(|declared| declared == path) {
            return Err(TreeError::new("unlisted entry", path.as_str()));
        }
    }

    // 声明的相对文件必须实际存在（未在 walk 结果中出现即缺失）。
    for declared in &relative_declared {
        if !actual.iter().any(|(path, _)| path == declared) {
            return Err(TreeError::new("missing file", *declared));
        }
    }
    Ok(())
}

/// 用注册表 receipt（不重新读 manifest）做文件树校验。
/// 符号链接信息不在 receipt 中，因此该入口只用于无 symlinks 的快速校验。
pub fn verify_receipt(entry: &BundleEntry) -> Result<(), TreeError> {
    for (path, expected) in &entry.integrity.files {
        if path.starts_with('/') {
            if !entry.is_system() {
                return Err(TreeError::new("absolute file not allowed", path.as_str()));
            }
            let hash = sha256_file(path)?;
            if hash != *expected {
                return Err(TreeError::new("absolute file checksum mismatch", path.as_str()));
            }
            continue;
        }
        let full = join(entry.path.as_str(), path);
        // 符号链接在 receipt 里无法区分，按常规文件读取失败时再尝试 readlink。
        match sha256_file(&full) {
            Ok(hash) if hash == *expected => {}
            Ok(_) => return Err(TreeError::new("file checksum mismatch", full.as_str())),
            Err(_) => {
                let hash = hash_symlink(&full)?;
                if hash != *expected {
                    return Err(TreeError::new("symlink checksum mismatch", full.as_str()));
                }
            }
        }
    }
    Ok(())
}
