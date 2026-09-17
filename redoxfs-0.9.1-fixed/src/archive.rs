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

fn syscall_err(err: syscall::Error) -> io::Error {
    io::Error::from_raw_os_error(err.errno)
}

pub fn archive_at<D: Disk, P: AsRef<Path>>(
    tx: &mut Transaction<D>,
    parent_path: P,
    parent_ptr: TreePtr<Node>,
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

        let node_ptr;
        {
            let mode = mode_type | (meta_mode(&metadata) as u16 & Node::MODE_PERM);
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

            let uid = meta_uid(&metadata);
            let gid = meta_gid(&metadata);
            if node.data().uid() != uid || node.data().gid() != gid {
                node.data_mut().set_uid(uid);
                node.data_mut().set_gid(gid);
                tx.sync_tree(node).map_err(syscall_err)?;
            }
        }

        let path = entry.path();
        if file_type.is_dir() {
            archive_at(tx, path, node_ptr)?;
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
    }

    Ok(())
}

pub fn archive<D: Disk, P: AsRef<Path>>(fs: &mut FileSystem<D>, parent_path: P) -> io::Result<u64> {
    let end_block = fs
        .tx(|tx| {
            // Archive_at root node
            archive_at(tx, parent_path, TreePtr::root())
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
