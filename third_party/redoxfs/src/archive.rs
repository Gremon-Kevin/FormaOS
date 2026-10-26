use std::collections::HashMap;
use std::fs;
use std::io;
#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use crate::{Disk, FileSystem, Node, Transaction, TreePtr, BLOCK_SIZE};

#[cfg(windows)]
fn meta_mode(md: &fs::Metadata) -> u32 {
    if md.is_dir() { 0o755 } else if md.is_symlink() { 0o777 } else { 0o644 }
}

#[cfg(windows)]
fn meta_uid(_md: &fs::Metadata) -> u32 { 0 }

#[cfg(windows)]
fn meta_gid(_md: &fs::Metadata) -> u32 { 0 }

#[cfg(windows)]
fn meta_time(md: &fs::Metadata) -> (u64, u32) {
    let t = md.modified().or_else(|_| md.created()).unwrap_or(std::time::UNIX_EPOCH);
    let d = t.duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    (d.as_secs(), d.subsec_nanos())
}

#[cfg(windows)]
fn os_str_bytes(s: &std::ffi::OsStr) -> Vec<u8> {
    s.to_string_lossy().as_bytes().to_vec()
}

/// FormaOS 权限清单(FORMA_PERMFIX_MANIFEST 环境变量指向的文件)。
/// Windows 宿主文件系统无法表达执行位与属主(meta_mode 固定 0644、
/// uid/gid 恒 0),打包器把 init 首启 fixup 的同一套 DAC 规则生成清单
/// 传入;archive 落盘时按清单覆盖 mode/uid/gid,镜像即携带正确元数据,
/// 首启 chmod/chown 同步写事务归零(2026-10-10 启动耗时治理)。
/// 每行:`<相对路径>\t<八进制mode>\t<uid>\t<gid>`,'#' 注释。
/// 未设置/读取失败 = 空清单,行为与旧版完全一致。
fn load_permfix() -> HashMap<String, (u16, u32, u32)> {
    let mut map = HashMap::new();
    let Ok(manifest_path) = std::env::var("FORMA_PERMFIX_MANIFEST") else {
        return map;
    };
    let Ok(text) = fs::read_to_string(&manifest_path) else {
        return map;
    };
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split('\t');
        if let (Some(p), Some(m), uid, gid) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        {
            if let Ok(mode) = u16::from_str_radix(m.trim(), 8) {
                let uid = uid.and_then(|v| v.trim().parse::<u32>().ok()).unwrap_or(0);
                let gid = gid.and_then(|v| v.trim().parse::<u32>().ok()).unwrap_or(0);
                map.insert(p.trim_start_matches('/').to_string(), (mode, uid, gid));
            }
        }
    }
    map
}

fn syscall_err(err: syscall::Error) -> io::Error {
    io::Error::from_raw_os_error(err.errno)
}

fn archive_at_rel<D: Disk, P: AsRef<Path>>(
    tx: &mut Transaction<D>,
    parent_path: P,
    parent_ptr: TreePtr<Node>,
    rel: &mut Vec<String>,
    permfix: &HashMap<String, (u16, u32, u32)>,
) -> io::Result<()> {
    for entry_res in fs::read_dir(parent_path)? {
        let entry = entry_res?;

        let metadata = entry.metadata()?;
        let file_type = metadata.file_type();

        let name = entry.file_name().into_string().map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidData, "filename is not valid UTF-8")
        })?;

        let mode_type = if file_type.is_dir() {
            Node::MODE_DIR
        } else if file_type.is_file() {
            Node::MODE_FILE
        } else if file_type.is_symlink() {
            Node::MODE_SYMLINK
        } else {
            return Err(io::Error::new(
                io::ErrorKind::Other,
                format!("Does not support parsing {:?}", file_type),
            ));
        };

        // 权限清单覆盖(键 = 镜像内相对路径);未命中走宿主元数据默认。
        rel.push(name.clone());
        let perm_override = permfix.get(&rel.join("/")).copied();
        let mode = match perm_override {
            Some((m, _, _)) => mode_type | (m & Node::MODE_PERM),
            None => mode_type | (meta_mode(&metadata) as u16 & Node::MODE_PERM),
        };
        let (uid, gid) = match perm_override {
            Some((_, u, g)) => (u, g),
            None => (meta_uid(&metadata), meta_gid(&metadata)),
        };

        let node_ptr;
        {
            let (ctime, ctime_nsec) = meta_time(&metadata);
            let mut node = tx
                .create_node(
                    parent_ptr,
                    &name,
                    mode,
                    ctime,
                    ctime_nsec,
                )
                .map_err(syscall_err)?;

            node_ptr = node.ptr();

            if node.data().uid() != uid || node.data().gid() != gid {
                node.data_mut().set_uid(uid);
                node.data_mut().set_gid(gid);
                tx.sync_tree(node).map_err(syscall_err)?;
            }
        }

        let path = entry.path();
        if file_type.is_dir() {
            archive_at_rel(tx, path, node_ptr, rel, permfix)?;
        } else if file_type.is_file() {
            let data = fs::read(path)?;
            let (mtime, mtime_nsec) = meta_time(&metadata);
            let count = tx
                .write_node(
                    node_ptr,
                    0,
                    &data,
                    mtime,
                    mtime_nsec,
                )
                .map_err(syscall_err)?;
            if count != data.len() {
                panic!("file write count {} != {}", count, data.len());
            }
        } else if file_type.is_symlink() {
            let destination = fs::read_link(path)?;
            let data = os_str_bytes(destination.as_os_str());
            let (mtime, mtime_nsec) = meta_time(&metadata);
            let count = tx
                .write_node(
                    node_ptr,
                    0,
                    &data,
                    mtime,
                    mtime_nsec,
                )
                .map_err(syscall_err)?;
            if count != data.len() {
                panic!("symlink write count {} != {}", count, data.len());
            }
        } else {
            return Err(io::Error::new(
                io::ErrorKind::Other,
                format!("Does not support creating {:?}", file_type),
            ));
        }

        rel.pop();
    }

    Ok(())
}

/// 兼容入口(lib.rs 再导出):无清单语义,宿主元数据决定 mode/属主。
pub fn archive_at<D: Disk, P: AsRef<Path>>(
    tx: &mut Transaction<D>,
    parent_path: P,
    parent_ptr: TreePtr<Node>,
) -> io::Result<()> {
    archive_at_rel(tx, parent_path, parent_ptr, &mut Vec::new(), &HashMap::new())
}

pub fn archive<D: Disk, P: AsRef<Path>>(fs: &mut FileSystem<D>, parent_path: P) -> io::Result<u64> {
    // 清单在整棵树归档前加载一次,递归逐节点覆盖 mode/uid/gid。
    let permfix = load_permfix();
    let end_block = fs
        .tx(|tx| {
            // Archive_at root node
            archive_at_rel(tx, parent_path, TreePtr::root(), &mut Vec::new(), &permfix)
                .map_err(|err| syscall::Error::new(err.raw_os_error().unwrap()))?;

            // Squash alloc log
            tx.sync(true)?;

            let end_block = tx.header.size() / BLOCK_SIZE;
            /* TODO: Cut off any free blocks at the end of the filesystem
            let mut end_changed = true;
            while end_changed {
                end_changed = false;

                let allocator = fs.allocator();
                let levels = allocator.levels();
                for level in 0..levels.len() {
                    let level_size = 1 << level;
                    for &block in levels[level].iter() {
                        if block < end_block && block + level_size >= end_block {
                            end_block = block;
                            end_changed = true;
                        }
                    }
                }
            }
            */

            // Update header
            tx.header.size = (end_block * BLOCK_SIZE).into();
            tx.header_changed = true;
            tx.sync(false)?;

            Ok(end_block)
        })
        .map_err(syscall_err)?;

    Ok((fs.block + end_block) * BLOCK_SIZE)
}
