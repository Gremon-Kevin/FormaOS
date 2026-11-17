// kernel/src/fpm/reaper.rs — PendingUninstall 收尾
//
// 卸载时若 bundle 仍有进程，注册表条目保留并置 PENDING_UNINSTALL；进程
// refcount 归零时由本模块完成真正的 registry 删除与 runtime 引用递减。
// boot 时没有进程，因此启动对账可直接收尾所有 pending 条目。
use crate::fpm::entry::*;
use crate::fpm::BUNDLE_REGISTRY;
use alloc::vec::Vec;

/// 在同一写锁临界区内完成卸载：递减 runtime 引用并删除条目。
/// runtime 仍被依赖（dep_count != 0）时拒绝收尾并返回 None。
/// 成功时返回 dep_count 由 >0 降到 0 的 runtime 实例 ID（孤儿提示）。
pub fn finalize(reg: &mut BundleRegistry, id: u32) -> Option<Vec<u32>> {
    let (type_, runtime_ids, dep_count) = match reg.by_id(id) {
        Some(entry) => (
            entry.type_,
            entry.resolved_runtime_ids.clone(),
            entry.dep_count,
        ),
        None => return None,
    };
    if type_ == TYPE_RUNTIME && dep_count != 0 {
        return None;
    }
    let mut orphans = Vec::new();
    if type_ == TYPE_APP {
        for rid in runtime_ids {
            if let Some(rt) = reg.by_id_mut(rid) {
                let was = rt.dep_count;
                rt.dep_count = rt.dep_count.saturating_sub(1);
                if was > 0 && rt.dep_count == 0 {
                    rt.flags |= FLAG_ORPHANED;
                    orphans.push(rid);
                }
            }
        }
    }
    if reg.remove(id) {
        Some(orphans)
    } else {
        None
    }
}

const MAX_TREE_DEPTH: usize = 32;

fn collect_tree(
    root: &str,
    rel: &str,
    depth: usize,
    files: &mut Vec<alloc::string::String>,
    dirs: &mut Vec<alloc::string::String>,
) -> Result<(), ()> {
    if depth > MAX_TREE_DEPTH {
        return Err(());
    }
    let dir = if rel.is_empty() {
        alloc::string::String::from(root)
    } else {
        alloc::format!("{}/{}", root, rel)
    };
    let backend = crate::fs_driver::FsBackend::for_path(&dir);
    let mut buf = [0u8; 8192];
    let mut start = 0usize;
    loop {
        let (written, emitted) = backend.readdir_typed(&dir, start, &mut buf);
        if written == 0 || emitted == 0 {
            break;
        }
        for chunk in buf[..written].split(|b| *b == b'\n') {
            if chunk.is_empty() {
                continue;
            }
            let kind = chunk[0];
            let Ok(name) = core::str::from_utf8(&chunk[1..]) else {
                return Err(());
            };
            if name == "." || name == ".." || name.is_empty() {
                continue;
            }
            let child_rel = if rel.is_empty() {
                alloc::string::String::from(name)
            } else {
                alloc::format!("{}/{}", rel, name)
            };
            let full = alloc::format!("{}/{}", root, child_rel);
            if kind == 4 {
                dirs.push(full);
                collect_tree(root, &child_rel, depth + 1, files, dirs)?;
            } else {
                files.push(full);
            }
        }
        start += emitted;
    }
    Ok(())
}

/// 递归删除 bundle 实例目录（只允许 /Apps/user 与 /Runtimes，防路径逃逸）。
fn remove_tree(root: &str) -> bool {
    if !(root.starts_with("/Apps/user/") || root.starts_with("/Runtimes/")) {
        return false;
    }
    let mut files = Vec::new();
    let mut dirs = Vec::new();
    if collect_tree(root, "", 0, &mut files, &mut dirs).is_err() {
        return false;
    }
    let backend = crate::fs_driver::FsBackend::for_path(root);
    for file in &files {
        let _ = backend.unlink(file);
    }
    for dir in dirs.iter().rev() {
        let _ = backend.rmdir(dir);
    }
    backend.rmdir(root).is_ok()
}

/// 进程退出后调用（不持进程表锁）：引用归零且待卸载时完成收尾、持久化并删目录。
pub fn run(instance: u32) {
    let (removed, path) = {
        let mut reg = BUNDLE_REGISTRY.write();
        match reg.by_id(instance) {
            Some(entry)
                if entry.is_pending_uninstall() && entry.process_refcount == 0 =>
            {
                let path = entry.path.clone();
                (finalize(&mut reg, instance).is_some(), Some(path))
            }
            _ => (false, None),
        }
    };
    if removed {
        let _ = crate::fpm::persist_current();
        if let Some(path) = path {
            let _ = remove_tree(&path);
        }
    }
}

/// boot 对账：启动时尚无进程，所有非 SYSTEM 的 pending 条目都可直接收尾。
pub fn reconcile_boot(reg: &mut BundleRegistry) -> usize {
    let ids: Vec<u32> = reg
        .iter()
        .filter(|entry| entry.is_pending_uninstall() && !entry.is_system())
        .map(|entry| entry.id)
        .collect();
    let mut done = 0;
    for id in ids {
        if finalize(reg, id).is_some() {
            done += 1;
        }
    }
    done
}
