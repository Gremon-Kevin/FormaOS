use super::{fd, Errno, Stat, O_APPEND, O_RDONLY, O_RDWR, O_WRONLY, SEEK_CUR, SEEK_END, SEEK_SET};

pub fn read(fdno: usize, buf: &mut [u8]) -> Result<usize, Errno> {
    // Snapshot under FDS lock, then call backend unlocked (service rpc yields).
    let snap = fd::snapshot_fd(fdno)?;
    let access = snap.flags & 0x03;
    if access != O_RDONLY && access != O_RDWR {
        return Err(Errno::EACCES);
    }
    let name = core::str::from_utf8(&snap.path[..snap.pathlen as usize])
        .map_err(|_| Errno::EINVAL)?;
    // Service backends: skip the is_dir rpc (devmgr/sysmgr OP_READ
    // returns EISDIR for the root dir itself), keeping one rpc point.
    if !snap.backend.is_service() && snap.backend.is_dir(name) {
        return Err(Errno::EISDIR);
    }
    let n = if snap.node_id != 0 {
        match snap.backend.read_at_node_id(snap.node_id, snap.offset, buf) {
            Ok(n) => n,
            // A cached RedoxFS node id is only an optimization.  If the
            // backend cannot resolve it (for example after a metadata
            // transaction), retry through the canonical path lookup.
            Err(_) => snap.backend.read_at(name, snap.offset, buf)?,
        }
    } else {
        snap.backend.read_at(name, snap.offset, buf)?
    };
    if n == 0 {
        // 断言:常规文件在 offset < size 时读返回 0 从不合法。0 = fd 缓存
        // 的 node_id 陈旧(指向更小节点)或偏移状态损坏——间歇错误数据
        // 风暴的关键观测点(飞行环 code38,串口节流)。
        static ZERO_READ_DIAG: core::sync::atomic::AtomicU64 =
            core::sync::atomic::AtomicU64::new(0);
        if let Ok(st) = snap.backend.stat(name) {
            if snap.offset < st.size
                && ZERO_READ_DIAG.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 8
            {
                crate::flight::trace(
                    38,
                    ((crate::sched::current_pid() as u64) << 32) | fdno as u64,
                );
                crate::idt::serial_line("[FSDIAG] zero read below EOF");
                crate::idt::serial_hex_line(
                    "[FSDIAG] pid=",
                    crate::sched::current_pid() as u64,
                );
                crate::idt::serial_hex_line("[FSDIAG] node=", snap.node_id);
                crate::idt::serial_hex_line("[FSDIAG] off=", snap.offset);
                crate::idt::serial_hex_line("[FSDIAG] size=", st.size);
            }
        }
    }
    let new_off = snap.offset.checked_add(n as u64).ok_or(Errno::EFBIG)?;
    fd::set_offset(fdno, new_off)?;
    Ok(n)
}

pub fn write(fdno: usize, buf: &[u8]) -> Result<usize, Errno> {
    let snap = fd::snapshot_fd(fdno)?;
    let access = snap.flags & 0x03;
    if access != O_WRONLY && access != O_RDWR {
        return Err(Errno::EACCES);
    }
    let name = core::str::from_utf8(&snap.path[..snap.pathlen as usize])
        .map_err(|_| Errno::EINVAL)?;
    super::ensure_mutable_path(name)?;
    if snap.flags & O_APPEND != 0 {
        snap.backend.append(name, buf)?;
    } else {
        snap.backend.write_at(name, snap.offset, buf)?;
    }
    super::clear_priv_bits_on_write(name);
    crate::elf::invalidate_shared_pages(name);
    let new_off = snap.offset.checked_add(buf.len() as u64).ok_or(Errno::EFBIG)?;
    fd::set_offset(fdno, new_off)?;
    Ok(buf.len())
}

pub fn lseek(fdno: usize, offset: i64, whence: u8) -> Result<u64, Errno> {
    let snap = match fd::snapshot_fd(fdno) {
        Ok(s) => s,
        Err(e) => {
            // 取证:exec 风暴中 "seek errno=-9" 的现场观测点(飞行环 code37)。
            crate::flight::trace(
                37,
                ((crate::sched::current_pid() as u64) << 32) | fdno as u64,
            );
            return Err(e);
        }
    };
    let name = core::str::from_utf8(&snap.path[..snap.pathlen as usize])
        .map_err(|_| Errno::EINVAL)?;
    let size = snap.backend.stat(name).map(|s| s.size).unwrap_or(0);
    let new_pos = match whence {
        SEEK_SET => offset as i128,
        SEEK_CUR => snap.offset as i128 + offset as i128,
        SEEK_END => size as i128 + offset as i128,
        _ => return Err(Errno::EINVAL),
    };
    if new_pos < 0 || new_pos > u64::MAX as i128 {
        return Err(Errno::EINVAL);
    }
    fd::set_offset(fdno, new_pos as u64)?;
    Ok(new_pos as u64)
}

pub fn truncate_fd(fdno: usize, len: u64) -> Result<(), Errno> {
    let snap = fd::snapshot_fd(fdno)?;
    let access = snap.flags & 0x03;
    if access != O_WRONLY && access != O_RDWR {
        return Err(Errno::EACCES);
    }
    let name = core::str::from_utf8(&snap.path[..snap.pathlen as usize])
        .map_err(|_| Errno::EINVAL)?;
    super::ensure_mutable_path(name)?;
    // Service backends: skip the is_dir rpc (devmgr/sysmgr OP_READ
    // returns EISDIR for the root dir itself), keeping one rpc point.
    if !snap.backend.is_service() && snap.backend.is_dir(name) {
        return Err(Errno::EISDIR);
    }
    super::check_access(name, crate::security::Access::Write)?;
    snap.backend.truncate(name, len)?;
    super::clear_priv_bits_on_write(name);
    crate::elf::invalidate_shared_pages(name);
    Ok(())
}

pub fn stat(path: &str) -> Result<Stat, Errno> {
    let mut abs_buf = [0u8; super::MAX_PATH];
    let len = match super::resolve_into(path, &mut abs_buf) {
        Ok(l) => l,
        Err(e) => {
            return Err(e);
        }
    };
    let abs = core::str::from_utf8(&abs_buf[..len]).map_err(|_| Errno::EINVAL)?;
    let backend = crate::fs_driver::FsBackend::for_path(abs);
    // Service backends: parent-search check issues stat rpcs that collide
    // with the stat rpc below on replay; skip it for them.
    if !backend.is_service() {
        if let Err(e) = super::check_parent_search(path) {
            return Err(e);
        }
    }
    match backend.stat(abs) {
        Ok(s) => Ok(s),
        Err(e) => {
            Err(e)
        }
    }
}

pub fn fstat(fdno: usize) -> Result<Stat, Errno> {
    let snap = fd::snapshot_fd(fdno)?;
    let name = core::str::from_utf8(&snap.path[..snap.pathlen as usize])
        .map_err(|_| Errno::EINVAL)?;
    snap.backend.stat(name)
}
