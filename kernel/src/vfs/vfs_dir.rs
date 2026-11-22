use super::{fd, Errno, MAX_PATH};

pub fn unlink(path: &str) -> Result<(), Errno> {
    super::check_parent_access(path)?;
    let mut abs_buf = [0u8; MAX_PATH];
    let len = super::resolve_into(path, &mut abs_buf)?;
    let abs = core::str::from_utf8(&abs_buf[..len]).map_err(|_| Errno::EINVAL)?;
    super::check_sticky(super::parent_of(abs), abs)?;
    super::ensure_mutable_path(abs)?;
    // 挂载点标记保护:活挂载点(被卷表标记)不可删除
    if crate::volumes::is_mountpoint(abs) {
        return Err(Errno::EBUSY);
    }
    // 写后缓冲：名字消失之前先落地，别让 unlink 之后缓冲再去写旧路径。
    super::wbuf::flush_path(abs)?;
    crate::fs_driver::FsBackend::for_path(abs).unlink(abs)?;
    // 撕裂读防线：unlink 后旧节点块随时可被分配器复用——ELF 共享页缓存
    // 必须失效。**不要**刷新同路径 fd 的 node id：POSIX open-file 身份下
    // 该节点已被 open_node 登记、unlink 只是延迟回收，fd 必须继续可用；
    // 节点真正回收时 NODE_GEN 会推进，页缓存不会命中新节点。
    crate::elf::invalidate_shared_pages(abs);
    fd::mark_unlinked_for_path(abs);
    Ok(())
}

pub fn symlink(target: &str, link: &str) -> Result<(), Errno> {
    super::check_parent_access(link)?;
    let mut abs_buf = [0u8; MAX_PATH];
    let len = super::resolve_into(link, &mut abs_buf)?;
    let abs = core::str::from_utf8(&abs_buf[..len]).map_err(|_| Errno::EINVAL)?;
    super::ensure_mutable_path(abs)?;
    crate::fs_driver::FsBackend::for_path(abs).symlink(target, abs)
}

pub fn hardlink(old: &str, new: &str) -> Result<(), Errno> {
    super::check_parent_access(old)?;
    super::check_parent_access(new)?;
    let mut a = [0u8; MAX_PATH];
    let la = super::resolve_into(old, &mut a)?;
    let mut b = [0u8; MAX_PATH];
    let lb = super::resolve_into(new, &mut b)?;
    let sa = core::str::from_utf8(&a[..la]).map_err(|_| Errno::EINVAL)?;
    let sb = core::str::from_utf8(&b[..lb]).map_err(|_| Errno::EINVAL)?;
    super::ensure_mutable_path(sa)?;
    super::ensure_mutable_path(sb)?;
    let bk_a = crate::fs_driver::FsBackend::for_path(sa);
    let bk_b = crate::fs_driver::FsBackend::for_path(sb);
    if bk_a != bk_b {
        return Err(Errno::EXDEV);
    }
    bk_a.hardlink(sa, sb)
}

pub fn readlink(path: &str, out: &mut [u8]) -> Result<usize, Errno> {
    let mut abs_buf = [0u8; MAX_PATH];
    let len = super::lexical_resolve_into(path, &mut abs_buf)?;
    let abs = core::str::from_utf8(&abs_buf[..len]).map_err(|_| Errno::EINVAL)?;
    crate::fs_driver::FsBackend::for_path(abs).readlink(abs, out)
}

pub fn rename(old: &str, new: &str) -> Result<(), Errno> {
    super::check_parent_access(old)?;
    super::check_parent_access(new)?;
    let mut a = [0u8; MAX_PATH];
    let la = super::resolve_into(old, &mut a)?;
    let mut b = [0u8; MAX_PATH];
    let lb = super::resolve_into(new, &mut b)?;
    let sa = core::str::from_utf8(&a[..la]).map_err(|_| Errno::EINVAL)?;
    let sb = core::str::from_utf8(&b[..lb]).map_err(|_| Errno::EINVAL)?;
    super::check_sticky(super::parent_of(sa), sa)?;
    super::check_sticky(super::parent_of(sb), sb)?;
    super::ensure_mutable_path(sa)?;
    super::ensure_mutable_path(sb)?;
    let bk_a = crate::fs_driver::FsBackend::for_path(sa);
    let bk_b = crate::fs_driver::FsBackend::for_path(sb);
    if bk_a != bk_b {
        return Err(Errno::EINVAL);
    }
    // 写后缓冲：改名之前把新旧两个路径的数据都落下（旧路径马上就没了，
    // 新路径可能被覆盖）。不先落会出现"缓冲写着旧名字"的悬挂数据。
    super::wbuf::flush_path(sa)?;
    super::wbuf::flush_path(sb)?;
    bk_a.rename(sa, sb)?;

    // 撕裂读防线：ELF 共享页按新旧路径各失效一遍；fd 侧分两步——
    // ① refresh(新路径)：覆盖 rename 时,持新路径的旧目标 fd 刷到
    //    覆盖者节点（无 open-保活架构下防陈旧块号撞复用块）；
    // ② migrate(旧→新)：持旧路径的 fd 改写路径、保留 node_id
    //    （rename_node 不换内容节点,POSIX 要求 fd 跟随文件；此前
    //    对旧路径做 refresh 会把有效 node_id 刷成 0,fd 被杀死）。
    crate::elf::invalidate_shared_pages(sa);
    crate::elf::invalidate_shared_pages(sb);
    fd::refresh_nodes_for_path(sb);
    fd::migrate_paths_for_rename(sa, sb);

    // 挂载点改名:mv 的是被卷表标记的挂载点 → 卷表跟随新路径,并把
    // 新卷名持久化到卷自身(下次挂载保留原名)。
    crate::volumes::follow_mountpoint_rename(sa, sb);

    // cwd is stored as an absolute path. Rewrite all affected cwd values so a
    // process remains in the same directory after it or one of its parents is
    // renamed.
    let old_bytes = sa.as_bytes();
    let new_bytes = sb.as_bytes();
    let mut procs = crate::process::table_locked();
    for proc in procs.iter_mut() {
        if proc.state == crate::process::ProcState::Free {
            continue;
        }
        let cwd = proc.cwd.as_str().as_bytes();
        if cwd == old_bytes
            || (cwd.len() > old_bytes.len()
                && cwd.starts_with(old_bytes)
                && cwd[old_bytes.len()] == b'/')
        {
            let suffix = &cwd[old_bytes.len()..];
            let total = new_bytes.len() + suffix.len();
            if total <= crate::process::PROC_CWD_LEN {
                let mut updated = [0u8; crate::process::PROC_CWD_LEN];
                updated[..new_bytes.len()].copy_from_slice(new_bytes);
                updated[new_bytes.len()..total].copy_from_slice(suffix);
                proc.cwd.set(&updated[..total]);
            }
        }
    }
    Ok(())
}

pub fn mkdir(path: &str) -> Result<(), Errno> {
    super::check_parent_access(path)?;
    let mut abs_buf = [0u8; MAX_PATH];
    let len = super::resolve_into(path, &mut abs_buf)?;
    let abs = core::str::from_utf8(&abs_buf[..len]).map_err(|_| Errno::EINVAL)?;
    super::ensure_mutable_path(abs)?;
    crate::fs_driver::FsBackend::for_path(abs).mkdir(abs)
}

pub fn rmdir(path: &str) -> Result<(), Errno> {
    super::check_parent_access(path)?;
    let mut abs_buf = [0u8; MAX_PATH];
    let len = super::resolve_into(path, &mut abs_buf)?;
    let abs = core::str::from_utf8(&abs_buf[..len]).map_err(|_| Errno::EINVAL)?;
    super::check_sticky(super::parent_of(abs), abs)?;
    super::ensure_mutable_path(abs)?;
    // 挂载点标记保护:活挂载点(被卷表标记)不可删除——先卸载再删
    if crate::volumes::is_mountpoint(abs) {
        return Err(Errno::EBUSY);
    }
    if let Ok(st) = crate::fs_driver::FsBackend::for_path(abs).stat(abs) {
        let procs = crate::process::table_locked();
        if procs
            .iter()
            .any(|p| p.state != crate::process::ProcState::Free && p.cwd.inode == st.ino)
        {
            return Err(Errno::EBUSY);
        }
    }
    crate::fs_driver::FsBackend::for_path(abs).rmdir(abs)
}

pub fn readdir<F: FnMut(&str)>(path: &str, mut f: F) -> Result<(), Errno> {
    super::check_access(path, crate::security::Access::Read)?;
    super::check_access(path, crate::security::Access::Execute)?;
    let mut abs_buf = [0u8; MAX_PATH];
    let len = super::resolve_into(path, &mut abs_buf)?;
    let abs = core::str::from_utf8(&abs_buf[..len]).map_err(|_| Errno::EINVAL)?;
    let backend = crate::fs_driver::FsBackend::for_path(abs);
    if !backend.exists(abs) {
        return Err(Errno::ENOENT);
    }
    if !backend.is_dir(abs) {
        return Err(Errno::ENOTDIR);
    }
    let mut out = [0u8; 512];
    let mut start = 0usize;
    loop {
        let (written, emitted) = backend.readdir(abs, start, &mut out);
        if written == 0 {
            break;
        }
        let chunk = core::str::from_utf8(&out[..written]).unwrap_or("");
        for name in chunk.split('\n') {
            if !name.is_empty() {
                f(name);
            }
        }
        start += emitted;
        if emitted == 0 {
            break;
        }
    }
    Ok(())
}


pub fn readdir_fd_typed(fdno: usize, buf: &mut [u8]) -> Result<(usize, usize), Errno> {
    readdir_fd_impl(fdno, buf, true)
}

fn readdir_fd_impl(fdno: usize, buf: &mut [u8], typed: bool) -> Result<(usize, usize), Errno> {
    // Snapshot path/offset/backend then drop FDS lock before calling backend:
    // service backends (/dev /sys) rpc yields; holding the lock while yielding
    // deadlocks on re-entry to the FDS lock.
    let snap = fd::snapshot_fd(fdno)?;
    let name = core::str::from_utf8(&snap.path[..snap.pathlen as usize])
        .map_err(|_| Errno::EINVAL)?;
    let start = usize::try_from(snap.offset).map_err(|_| Errno::EFBIG)?;
    let (written, emitted) = if typed {
        snap.backend.readdir_typed(name, start, buf)
    } else {
        snap.backend.readdir(name, start, buf)
    };
    let new_off = snap.offset.checked_add(emitted as u64).ok_or(Errno::EFBIG)?;
    fd::set_offset(fdno, new_off)?;
    Ok((written, emitted))
}

pub fn rewind_readdir_fd(fdno: usize, entries: usize) -> Result<(), Errno> {
    let cur = fd::offset(fdno)?;
    fd::set_offset(fdno, cur.saturating_sub(entries as u64))
}

pub fn fd_is_dir(fdno: usize) -> bool {
    let Ok(snap) = fd::snapshot_fd(fdno) else { return false };
    let name = core::str::from_utf8(&snap.path[..snap.pathlen as usize]).unwrap_or("");
    snap.backend.is_dir(name)
}
