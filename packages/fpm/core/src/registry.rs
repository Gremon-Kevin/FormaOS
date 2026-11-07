//! 本地模拟 BundleRegistry（设备端无内核 registry syscall 时的等价持久化）。
//!
//! 语义对齐 fpm-registry.md：实例 ID 单调不复用、entries 以 `bundle_id` 归属、
//! active 映射为提交时显式写入、`dep_count` 表示 runtime 引用数。真机落地时由
//! 内核 `sys_bundle_*` 取代本模块，用户态接口保持不变。

use semver::Version;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs, io, path::Path};

pub mod flags {
    pub const ENABLED: u32 = 1 << 0;
    pub const AUTOSTART: u32 = 1 << 1;
    pub const PENDING_UNINSTALL: u32 = 1 << 2;
    pub const SYSTEM: u32 = 1 << 3;
    pub const ORPHANED: u32 = 1 << 4;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub id: u32,
    pub bundle_type: String,
    pub name: String,
    pub bundle_id: String,
    pub version: String,
    pub path: String,
    pub flags: u32,
    pub dep_count: u32,
    #[serde(default)]
    pub process_refcount: u32,
    pub resolved_runtimes: Vec<u32>,
    pub source_type: String,
    pub manifest_hash: String,
    pub system: bool,
}

impl Entry {
    pub fn enabled(&self) -> bool { self.flags & flags::ENABLED != 0 }
    pub fn orphaned(&self) -> bool { self.flags & flags::ORPHANED != 0 }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Registry {
    pub next_id: u32,
    pub entries: Vec<Entry>,
    #[serde(default)]
    pub active: BTreeMap<String, u32>,
}

impl Default for Registry {
    fn default() -> Self { Self { next_id: 1, entries: Vec::new(), active: BTreeMap::new() } }
}

impl Registry {
    pub fn load(path: &Path) -> io::Result<Self> {
        match fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error),
        }
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() { crate::ensure_dir(parent)?; }
        let temporary = path.with_extension("tmp");
        fs::write(&temporary, serde_json::to_vec_pretty(self).map_err(io::Error::other)?)?;
        fs::rename(&temporary, path)?;
        Ok(())
    }

    pub fn by_id(&self, id: u32) -> Option<&Entry> { self.entries.iter().find(|entry| entry.id == id) }
    pub fn by_id_mut(&mut self, id: u32) -> Option<&mut Entry> { self.entries.iter_mut().find(|entry| entry.id == id) }
    pub fn by_name(&self, name: &str) -> Vec<&Entry> { self.entries.iter().filter(|entry| entry.name == name).collect() }
    pub fn by_bundle_id(&self, bundle_id: &str) -> Vec<&Entry> { self.entries.iter().filter(|entry| entry.bundle_id == bundle_id).collect() }

    /// active 名称解析：显式 active 映射优先，缺失时回退到版本最高者（fpm-versioning.md 问题 A）。
    pub fn resolve(&self, name: &str) -> Option<&Entry> {
        let mut candidates = self.by_name(name);
        // 短名未命中时回退到 bundle_id，使 `fpm remove/info/run org.forma.hello`
        // 与 `fpm install org.forma.hello` 用同一标识（name 优先，保持既有行为）。
        if candidates.is_empty() { candidates = self.by_bundle_id(name); }
        if candidates.is_empty() { return None; }
        for entry in &candidates { if self.active.get(&entry.bundle_id) == Some(&entry.id) { return Some(entry); } }
        candidates.into_iter().max_by_key(|entry| Version::parse(&entry.version).ok())
    }

    pub fn active_entry(&self, bundle_id: &str, version: &str) -> Option<&Entry> {
        self.by_bundle_id(bundle_id).into_iter().find(|entry| entry.version == version)
    }

    pub fn insert(&mut self, mut entry: Entry) -> u32 { let id = self.next_id; self.next_id = self.next_id.saturating_add(1); entry.id = id; self.entries.push(entry); id }

    pub fn remove(&mut self, id: u32) {
        self.entries.retain(|entry| entry.id != id);
        self.active.retain(|_, value| *value != id);
    }

    pub fn set_active(&mut self, bundle_id: &str, id: u32) { self.active.insert(bundle_id.into(), id); }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: u32, name: &str, bundle_id: &str) -> Entry {
        Entry {
            id,
            bundle_type: "app".into(),
            name: name.into(),
            bundle_id: bundle_id.into(),
            version: "1.0.0".into(),
            path: format!("/Apps/user/{bundle_id}/1.0.0"),
            flags: flags::ENABLED,
            dep_count: 0,
            process_refcount: 0,
            resolved_runtimes: Vec::new(),
            source_type: "local".into(),
            manifest_hash: "00".into(),
            system: false,
        }
    }

    #[test]
    fn resolve_by_name_then_bundle_id() {
        let mut registry = Registry::default();
        let id = registry.insert(entry(1, "Forma Hello", "org.forma.hello"));
        registry.set_active("org.forma.hello", id);
        // 短名优先
        assert_eq!(registry.resolve("Forma Hello").map(|e| e.id), Some(id));
        // 短名未命中时回退 bundle_id
        assert_eq!(registry.resolve("org.forma.hello").map(|e| e.id), Some(id));
        // 两者都不命中
        assert!(registry.resolve("org.nothing").is_none());
    }
}
