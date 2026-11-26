use super::{fd, Errno, Stat, O_APPEND, O_RDONLY, O_RDWR, O_WRONLY, SEEK_CUR, SEEK_END, SEEK_SET};

pub fn read(fdno: usize, buf: &mut [u8]) -> Result<usize, Errno> {
    // Snapshot under FDS lock, then call backend unlocked (service rpc yields).
    let mut snap = fd::snapshot_fd(fdno)?;
    let access = snap.flags & 0x03;
    if access != O_RDONLY && access != O_RDWR {
        return Err(Errno::EACCES);
    }
    // 写后缓冲：按路径落下（同路径其它 fd 的未下发数据也必须能被读到）。
    // 下发是一次写事务 → 节点 id 变了，快照要重取，否则按陈旧节点读。
    let flushed = {
        let name = core::str::from_utf8(&snap.path[..snap.pathlen as usize])
            .map_err(|_| Errno::EINVAL)?;
        match super::wbuf::flush_path(name) {
            Ok(v) => v,
            Err(e) => return Err(e),
        }
    };
    if flushed {
        snap = fd::snapshot_fd(fdno)?;
    }
    let name = core::str::from_utf8(&snap.path[..snap.pathlen as usize])
        .map_err(|_| Errno::EINVAL)?;
    let service = snap.backend.is_service();
    let off = if service {
        fd::offset(fdno)?
    } else {
        fd::reserve(fdno, buf.len() as u64)?
    };
    let n = if snap.node_id != 0 {
        match snap.backend.read_at_node_id(snap.node_id, off, buf) {
            Ok(n) => n,
            // A cached RedoxFS node id is only an optimization.  If the
            // backend cannot resolve it (for example after a metadata
            // transaction), retry through the canonical path lookup.
            Err(_) => match snap.backend.read_at(name, off, buf) {
                Ok(n) => n,
                Err(e) => {
                    let _ = fd::unreserve(fdno, buf.len() as u64);
                    return Err(e);
                }
            },
        }
    } else {
        match snap.backend.read_at(name, off, buf) {
            Ok(n) => n,
            Err(e) => {
                let _ = fd::unreserve(fdno, buf.len() as u64);
                return Err(e);
            }
        }
    };
    if n == 0 && !snap.backend.is_service() {
        // 断言:常规文件在 offset < size 时读返回 0 从不合法。0 = fd 缓存
        // 的 node_id 陈旧(指向更小节点)或偏移状态损坏——间歇错误数据
        // 风暴的关键观测点(飞行环 code38,串口节流)。
        // 注意:诊断 stat 仅限非 service 后端——service 后端的 stat 是一次
        // rpc,svc_wait 重放会放弃整个 read syscall 从头重跑,与本次 0 字节
        // 读构成 3↔2 活锁(read→EOF→stat 阻塞→重放→read→…),信息节点
        // 的 EOF 读被永久卡死(devfstest 实证)。
        // 诊断预算(8 次)用尽即整块跳过:此前每次 EOF 读(cat 文件尾/ELF
        // 末段)都无条件付一笔 stat 全价事务,即便早已不再打日志。
        static ZERO_READ_DIAG: core::sync::atomic::AtomicU64 =
            core::sync::atomic::AtomicU64::new(0);
        if ZERO_READ_DIAG.load(core::sync::atomic::Ordering::Relaxed) < 8 {
            if let Ok(st) = snap.backend.stat(name) {
                if off < st.size {
                    ZERO_READ_DIAG.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
                    crate::flight::trace(
                        38,
                        ((crate::sched::current_pid() as u64) << 32) | fdno as u64,
                    );
                }
            }
        }
    }
    if service {
        // 幂等：每次重放都以同一个 off 重新提交，成功后一次性 set。
        let _ = fd::set_offset(fdno, off + n as u64);
    } else if (n as u64) < buf.len() as u64 {
        let _ = fd::unreserve(fdno, buf.len() as u64 - n as u64);
    }
    Ok(n)
}

/// POSIX RLIMIT_FSIZE：`start` 处写 `len` 字节是否仍在软上限内。
/// 正好写到上限是允许的；跨越上限才失败。
fn fsize_allows(start: u64, len: u64, limit: u64) -> bool {
    if limit == abi::resource::RLIM_INFINITY {
        return true;
    }
    if len == 0 {
        return start <= limit;
    }
    start <= limit && len <= limit - start
}

/// 超限时投递 SIGXFSZ（POSIX），调用方返回 EFBIG。
fn fsize_denied() -> Errno {
    crate::process::raise_current_signal(crate::process::SIGXFSZ);
    Errno::EFBIG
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
    // 预留本笔写的区间（POSIX：同一 fd 上的并发写互不覆盖）。
    // O_APPEND 的目标由后端按 EOF 决定，不能预占偏移——走 append 分支时
    // 不预留，成功后再把偏移推进到末尾。
    let append = snap.flags & O_APPEND != 0;
    // POSIX open-file 身份：路径已 unlink 的 fd 只能经 node id 写。
    // 不再走路径写后缓冲（其下盘目标已不存在）。
    if snap.unlinked
        && !append
        && snap.node_id != 0
        && snap.backend == crate::fs_driver::FsBackend::Redox
    {
        let off = fd::reserve(fdno, buf.len() as u64)?;
        return match snap.backend.write_at_node_id(snap.node_id, off, buf) {
            Ok(n) => {
                if (n as u64) < buf.len() as u64 {
                    let _ = fd::unreserve(fdno, buf.len() as u64 - n as u64);
                }
                Ok(n)
            }
            Err(e) => {
                let _ = fd::unreserve(fdno, buf.len() as u64);
                Err(e)
            }
        };
    }
    // 服务后端同 read：写 RPC 也会重放整条 syscall，reserve() 会重复推进
    // fd 位置。改成"取快照 → 成功后 set"，重放幂等（0005 §12.78）。
    let service = snap.backend.is_service() && !append;
    let off = if append {
        snap.offset
    } else if service {
        fd::offset(fdno)?
    } else {
        fd::reserve(fdno, buf.len() as u64)?
    };
    // RLIMIT_FSIZE：只约束"扩展"普通文件。追加写的起点是后端 EOF，
    // 其余写以本 fd 的原子预留偏移为准（写已有区间内不增加大小）。
    if !service {
        let limit = crate::process::current_rlimit(abi::resource::RLIMIT_FSIZE);
        if limit != abi::resource::RLIM_INFINITY {
            let start = if append {
                snap.backend
                    .stat(name)
                    .map(|st| st.size.max(off))
                    .unwrap_or(off)
            } else {
                off
            };
            if !fsize_allows(start, buf.len() as u64, limit) {
                if !append {
                    let _ = fd::unreserve(fdno, buf.len() as u64);
                }
                return Err(fsize_denied());
            }
        }
    }
    // 写后缓冲：RedoxFS 普通文件的连续写先聚合，攒满 64 KiB 才下一次事务
    // （见 vfs_wbuf）。排除项：
    //   O_APPEND —— 追加要读文件大小，缓冲会让 size 滞后；
    //   数据卷   —— 节点号属于卷内 FS 编号空间，走路径慢路径最稳；
    //   单笔 ≥64 KiB —— 已经是一整块，没必要多搬一次内存。
    if snap.backend == crate::fs_driver::FsBackend::Redox
        && !append
        && buf.len() < super::wbuf::LIMIT
        && crate::volumes::route(name).is_none()
    {
        match super::wbuf::append(fdno, snap.backend, name, off, buf) {
            Ok(()) => {
                // 权限语义仍按"写入"时点算：非 root 写 setuid 文件立刻清位。
                super::clear_priv_bits_on_write(name);
                crate::elf::invalidate_shared_pages(name);
                return Ok(buf.len());
            }
            // 缓冲分配失败（内存紧张）：退回直接写，语义不变。
            Err(Errno::ENOSPC) => {}
            Err(e) => {
                if !append && !service {
                    let _ = fd::unreserve(fdno, buf.len() as u64);
                }
                return Err(e);
            }
        }
    }
    let node_id = if append {
        // O_APPEND 的「取 EOF → 写 → 推进偏移」必须**按 fd 保持一致**：
        // 后端事务已经保证 EOF 取值与写入原子（跨 fd 也保序），这里再把
        // fd 偏移设成写入后的真实大小。旧实现用 `reserve()`（fetch_add）
        // 累加，共享 fd / 多 fd 追加同一文件时偏移会漂离 EOF。
        // 不在这里跨 I/O 持有自旋锁：本仓库的约定是"元数据锁只保护取出
        // 数据，I/O 一律在锁外"（见 vfs_wbuf::flush_fd），后端的 tx 可能
        // 阻塞，持锁跨越会把整机卡在 IF=0 的自旋上。
        let (n, node, new_size) = match snap.backend.append_tracked(name, buf) {
            Ok(r) => r,
            Err(e) => return Err(e),
        };
        if new_size != 0 {
            // 真实 EOF（后端事务内取 size + 本笔写入）——用 store 而不是累加。
            let _ = fd::set_offset(fdno, new_size);
        } else {
            let _ = fd::reserve(fdno, n as u64);
        }
        node
    } else {
        match snap.backend.write_at_tracked(name, off, buf) {
            Ok((n, node)) => {
                if service {
                    let _ = fd::set_offset(fdno, off + n as u64);
                } else if (n as u64) < buf.len() as u64 {
                    let _ = fd::unreserve(fdno, buf.len() as u64 - n as u64);
                }
                node
            }
            Err(e) => {
                let _ = fd::unreserve(fdno, buf.len() as u64);
                return Err(e);
            }
        }
    };
    super::clear_priv_bits_on_write(name);
    crate::elf::invalidate_shared_pages(name);
    // 写事务已换新节点：刷新同路径 fd 的缓存 node id，防陈旧块号
    // 在后续 read 快路径上命中已复用块（撕裂读防线，见 vfs_fd）。
    // 写事务本身已经解析出节点，直接用它，不再开第二个只做 resolve 的事务。
    if node_id != 0 {
        fd::set_nodes_for_path(name, node_id);
    } else {
        fd::refresh_nodes_for_path(name);
    }
    Ok(buf.len())
}

pub fn lseek(fdno: usize, offset: i64, whence: u8) -> Result<u64, Errno> {
    // SEEK_END 要问后端文件大小：先落下本 fd 的写后缓冲，否则 size 滞后
    // （SEEK_SET/SEEK_CUR 纯偏移计算，不必付这笔钱）。
    if whence == SEEK_END {
        super::wbuf::flush_fd(fdno)?;
    }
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
    // size 是一次后端事务(redoxfs 全价树走查),只有 SEEK_END 需要。
    // libsystem 的 pread = lseek(SEEK_CUR)+lseek(SEEK_SET)+read+lseek
    // (恢复)——stat 无条件前移时每笔 pread 附送 3 笔纯浪费事务
    // (2026-10-20 发现;SEEK_SET/SEEK_CUR 分支不碰后端即可算出终值)。
    let new_pos = match whence {
        SEEK_SET => offset as i128,
        SEEK_CUR => snap.offset as i128 + offset as i128,
        SEEK_END => {
            let name = core::str::from_utf8(&snap.path[..snap.pathlen as usize])
                .map_err(|_| Errno::EINVAL)?;
            let size = snap.backend.stat(name).map(|s| s.size).unwrap_or(0);
            size as i128 + offset as i128
        }
        _ => return Err(Errno::EINVAL),
    };
    if new_pos < 0 || new_pos > u64::MAX as i128 {
        return Err(Errno::EINVAL);
    }
    fd::set_offset(fdno, new_pos as u64)?;
    Ok(new_pos as u64)
}

/// 显式偏移读（异步 I/O worker 用；不改 fd offset，不走 service RPC）。
pub fn pread(fdno: usize, offset: u64, buf: &mut [u8]) -> Result<usize, Errno> {
    // 写后缓冲与普通 read 同样处理：同路径未下发的写必须先落地，
    // 否则异步读会看到旧的页缓存内容（甚至 0 字节 EOF）。
    let mut snap = fd::snapshot_fd(fdno)?;
    let access = snap.flags & 0x03;
    if access != O_RDONLY && access != O_RDWR {
        return Err(Errno::EACCES);
    }
    if snap.backend.is_service() {
        return Err(Errno::EINVAL);
    }
    let flushed = {
        let name = core::str::from_utf8(&snap.path[..snap.pathlen as usize])
            .map_err(|_| Errno::EINVAL)?;
        super::wbuf::flush_path(name)?
    };
    if flushed {
        // 下发是一次写事务 → 节点 id 可能变了，快照必须重取。
        snap = fd::snapshot_fd(fdno)?;
    }
    let name = core::str::from_utf8(&snap.path[..snap.pathlen as usize])
        .map_err(|_| Errno::EINVAL)?;
    if snap.node_id != 0 {
        if let Ok(n) = snap.backend.read_at_node_id(snap.node_id, offset, buf) {
            return Ok(n);
        }
    }
    snap.backend.read_at(name, offset, buf)
}

/// 显式偏移写（异步 I/O worker 用；不改 fd offset）。
pub fn pwrite(fdno: usize, offset: u64, data: &[u8]) -> Result<usize, Errno> {
    let mut snap = fd::snapshot_fd(fdno)?;
    let access = snap.flags & 0x03;
    if access != O_WRONLY && access != O_RDWR {
        return Err(Errno::EACCES);
    }
    if snap.backend.is_service() {
        return Err(Errno::EINVAL);
    }
    // 先把同路径未下发的写落地：否则缓冲稍后 flush 会覆盖本次 pwrite，
    // 也让写顺序与 POSIX 调用的完成顺序一致。
    let flushed = {
        let name = core::str::from_utf8(&snap.path[..snap.pathlen as usize])
            .map_err(|_| Errno::EINVAL)?;
        super::wbuf::flush_path(name)?
    };
    if flushed {
        snap = fd::snapshot_fd(fdno)?;
    }
    let name = core::str::from_utf8(&snap.path[..snap.pathlen as usize])
        .map_err(|_| Errno::EINVAL)?;
    if snap.node_id != 0 {
        if let Ok(n) = snap.backend.write_at_node_id(snap.node_id, offset, data) {
            return Ok(n);
        }
    }
    snap.backend.write_at(name, offset, data)?;
    Ok(data.len())
}

pub fn truncate_fd(fdno: usize, len: u64) -> Result<(), Errno> {
    let snap = fd::snapshot_fd(fdno)?;
    let access = snap.flags & 0x03;
    if access != O_WRONLY && access != O_RDWR {
        return Err(Errno::EACCES);
    }
    // 截断前先落下本 fd 的写后缓冲：否则截断之后的缓冲会把数据写回去。
    super::wbuf::flush_fd(fdno)?;
    let name = core::str::from_utf8(&snap.path[..snap.pathlen as usize])
        .map_err(|_| Errno::EINVAL)?;
    super::ensure_mutable_path(name)?;
    // RLIMIT_FSIZE 同样约束 ftruncate 扩展到上限之外（缩小不受限）。
    if !snap.backend.is_service() {
        let limit = crate::process::current_rlimit(abi::resource::RLIMIT_FSIZE);
        if !fsize_allows(0, len, limit) {
            return Err(fsize_denied());
        }
    }
    // Service backends: skip the is_dir rpc (devmgr/sysmgr OP_READ
    // returns EISDIR for the root dir itself), keeping one rpc point.
    if !snap.backend.is_service() && snap.backend.is_dir(name) {
        return Err(Errno::EISDIR);
    }
    super::check_access(name, crate::security::Access::Write)?;
    snap.backend.truncate(name, len)?;
    super::clear_priv_bits_on_write(name);
    crate::elf::invalidate_shared_pages(name);
    // truncate 同样换新节点块：刷新缓存 node id（撕裂读防线）。
    fd::refresh_nodes_for_path(name);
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
    // 写后缓冲：stat 必须看到缓冲里的数据（size/mtime），先按路径落下。
    super::wbuf::flush_path(abs)?;
    match backend.stat(abs) {
        Ok(s) => Ok(s),
        Err(e) => {
            Err(e)
        }
    }
}

pub fn fstat(fdno: usize) -> Result<Stat, Errno> {
    // 本 fd 的写后缓冲先落下，否则 size 滞后于已成功的 write()。
    super::wbuf::flush_fd(fdno)?;
    let snap = fd::snapshot_fd(fdno)?;
    let name = core::str::from_utf8(&snap.path[..snap.pathlen as usize])
        .map_err(|_| Errno::EINVAL)?;
    // POSIX：unlink 后 fstat 仍必须有效。RedoxFS 的 node id 在 unlink 后
    // 仍指向延迟回收的节点，优先按 node id 取元数据；不支持的后端回退路径。
    match snap.backend.stat_node_id(name, snap.node_id) {
        Ok(st) => Ok(st),
        Err(_) => snap.backend.stat(name),
    }
}

/// lstat：不跟随最后一段符号链接。
pub fn lstat(path: &str) -> Result<Stat, Errno> {
    let mut abs_buf = [0u8; super::MAX_PATH];
    let len = super::lexical_resolve_into(path, &mut abs_buf)?;
    let abs = core::str::from_utf8(&abs_buf[..len]).map_err(|_| Errno::EINVAL)?;
    let backend = crate::fs_driver::FsBackend::for_path(abs);
    if !backend.is_service() {
        if let Err(e) = super::check_parent_search(path) {
            return Err(e);
        }
    }
    super::wbuf::flush_path(abs)?;
    backend.lstat(abs)
}
