use semver::{Version, VersionReq};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone)]
pub struct RuntimeCandidate { pub id: String, pub version: Version, pub arch: String }
#[derive(Debug, Clone)]
pub struct DependencyNode { pub id: String, pub version: Version, pub runtime_deps: Vec<String>, pub system_libs: Vec<(String, VersionReq)> }
#[derive(Debug, PartialEq, Eq)]
pub struct InstallPlan { pub runtime_instances: HashMap<String, String>, pub order: Vec<String>, pub conflicts: Vec<String> }

pub fn resolve_dependencies(nodes: &[DependencyNode], arch: &str, system_libs: &HashMap<String, Version>) -> InstallPlan {
    let by_id: HashMap<_, _> = nodes.iter().map(|node| (node.id.clone(), node)).collect();
    let mut conflicts = Vec::new();
    for node in nodes {
        if node.system_libs.iter().any(|(name, req)| !system_libs.get(name).is_some_and(|version| req.matches(version))) { conflicts.push(format!("{} has incompatible system_libs", node.id)); }
        if node.id.is_empty() || arch.is_empty() { conflicts.push("invalid architecture or bundle id".into()); }
    }
    let mut order = Vec::new(); let mut visiting = HashSet::new(); let mut visited = HashSet::new();
    for node in nodes { visit(&node.id, &by_id, &mut visiting, &mut visited, &mut order, &mut conflicts); }
    let runtime_instances = nodes.iter().map(|node| (node.id.clone(), format!("{}@{}:{}", node.id, node.version, arch))).collect();
    InstallPlan { runtime_instances, order, conflicts }
}

pub fn preflight_system_update(installed: &[DependencyNode], target_system_libs: &HashMap<String, Version>, arch: &str) -> InstallPlan {
    resolve_dependencies(installed, arch, target_system_libs)
}

fn visit(id: &str, by_id: &HashMap<String, &DependencyNode>, visiting: &mut HashSet<String>, visited: &mut HashSet<String>, order: &mut Vec<String>, conflicts: &mut Vec<String>) {
    if visiting.contains(id) { conflicts.push(format!("dependency cycle at {id}")); return; }
    if !visited.insert(id.into()) { return; }
    let Some(node) = by_id.get(id) else { conflicts.push(format!("missing dependency {id}")); return; };
    visiting.insert(id.into()); for dep in &node.runtime_deps { visit(dep, by_id, visiting, visited, order, conflicts); } visiting.remove(id); order.push(id.into());
}
