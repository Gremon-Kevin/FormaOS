//! BundleResolver 的共享实现（fpm-versioning.md）：
//! 问题 A —— 已安装实例的 active 回退解析；问题 B —— 跨源 package 的 priority-first 选择。
//! `fpm install/update/run`、runtime 绑定、`migrate-runtimes`、`init` 恢复共用本模块。

use crate::{registry::{Entry, Registry}, version_satisfies, PackageRecord, SourceIndex};
use semver::Version;

/// 问题 A：active 名称解析（显式 active 映射 > ABI/版本最高；MAJOR 由 `version_satisfies` 约束）。
pub fn resolve_active<'a>(registry: &'a Registry, name: &str) -> Option<&'a Entry> { registry.resolve(name) }

/// 已安装实例中满足约束的最高版本（runtime 绑定 / migrate-runtimes 共用）。
pub fn best_installed<'a>(registry: &'a Registry, bundle_id: &str, requirement: &str, kind: Option<&str>) -> Option<&'a Entry> {
    registry.by_bundle_id(bundle_id).into_iter()
        .filter(|entry| kind.is_none_or(|expected| entry.bundle_type == expected))
        .filter(|entry| version_satisfies(&entry.version, requirement).unwrap_or(false))
        .max_by_key(|entry| Version::parse(&entry.version).ok())
}

/// 命中的源（下标）+ package。
#[derive(Debug, Clone, Copy)]
pub struct Selected<'a> { pub source: usize, pub package: &'a PackageRecord, pub security: bool }

/// 问题 B：跨源 package 选择——按源 priority 升序逐源扫描，在首个含满足约束候选的源内取版本最高者。
///
/// `security_updates=true` 时启用"安全更新例外"（fpm-versioning.md 问题 B 第 5 条）：
/// 若某源签名标记了更高版本的 `channel: "security"` 候选（满足约束），且它严格新于 priority-first
/// 选中者，则改选该安全候选，并置 `Selected.security = true`（调用方须写 audit/history）。
pub fn select_source_package<'a>(sources: &[(u32, &'a SourceIndex)], bundle_id: &str, arch: &str, requirement: &str, security_updates: bool) -> Option<Selected<'a>> {
    let mut ordered: Vec<usize> = (0..sources.len()).collect();
    ordered.sort_by_key(|&index| sources[index].0);
    let mut chosen: Option<Selected<'a>> = None;
    for index in ordered {
        if let Some(package) = crate::select_package(&sources[index].1.packages, bundle_id, arch, requirement) {
            chosen = Some(Selected { source: index, package, security: false });
            break;
        }
    }
    if security_updates {
        let mut best: Option<Selected<'a>> = None;
        for (index, (_, source_index)) in sources.iter().enumerate() {
            for package in &source_index.packages {
                if package.bundle_id != bundle_id || package.arch != arch || package.channel.as_deref() != Some("security") { continue; }
                let Ok(version) = Version::parse(&package.version) else { continue };
                if !crate::requirement_matches(&version, requirement) { continue }
                let better = best.map_or(true, |current| Version::parse(&current.package.version).map(|value| version > value).unwrap_or(true));
                if better { best = Some(Selected { source: index, package, security: true }); }
            }
        }
        if let Some(candidate) = best {
            let newer = chosen.map_or(true, |current| Version::parse(&candidate.package.version).map(|value| Version::parse(&current.package.version).map(|existing| value > existing).unwrap_or(true)).unwrap_or(true));
            if newer { chosen = Some(candidate); }
        }
    }
    chosen
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_priority_first_not_global_max() {
        let high = SourceIndex { repository_id: "a".into(), generation: 1, issued_at: String::new(), expires_at: String::new(), packages: vec![record("org.x", "1.5.0", "high", None)] };
        let low = SourceIndex { repository_id: "b".into(), generation: 1, issued_at: String::new(), expires_at: String::new(), packages: vec![record("org.x", "2.0.0", "low", None)] };
        // priority 10 (high) 优先于 20 (low)：取 high 源的 1.5.0，而不是跨源取 2.0.0。
        let sources = vec![(20u32, &low), (10u32, &high)];
        let selected = select_source_package(&sources, "org.x", "x86_64", ">=1.0", false).unwrap();
        assert_eq!(selected.package.version, "1.5.0");
        assert!(!selected.security);
    }

    #[test]
    fn security_exception_overrides_priority_when_enabled() {
        let high = SourceIndex { repository_id: "a".into(), generation: 1, issued_at: String::new(), expires_at: String::new(), packages: vec![record("org.x", "1.5.0", "high", None)] };
        let low = SourceIndex { repository_id: "b".into(), generation: 1, issued_at: String::new(), expires_at: String::new(), packages: vec![record("org.x", "1.6.0", "low", Some("security"))] };
        let sources = vec![(10u32, &high), (20u32, &low)];
        // 默认严格 priority-first
        let strict = select_source_package(&sources, "org.x", "x86_64", ">=1.0", false).unwrap();
        assert_eq!(strict.package.version, "1.5.0");
        // 显式开启后选入低优先源的安全修复
        let relaxed = select_source_package(&sources, "org.x", "x86_64", ">=1.0", true).unwrap();
        assert_eq!(relaxed.package.version, "1.6.0");
        assert!(relaxed.security);
    }

    fn record(id: &str, version: &str, sha: &str, channel: Option<&str>) -> PackageRecord {
        PackageRecord { bundle_id: id.into(), bundle_type: crate::BundleType::App, version: version.into(), arch: "x86_64".into(), sha256: sha.into(), manifest_hash: None, channel: channel.map(str::to_string) }
    }
}
