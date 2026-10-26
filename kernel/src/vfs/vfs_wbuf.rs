// vfs_wbuf.rs — 写后缓冲（write-behind），按 vfd 聚合连续写。
//
// 动机：redoxfs 的每一笔 write_at 都是一次完整事务（htree 走查 + 提交
// 屏障）。内核 sys_write 已把单笔大写切成 64 KiB（w1m：16 次事务），但
// 用户态自己按小块写（w4k、cp、日志追加）仍然是每块一次事务——1 MiB
// 按 4 KiB 写 = 256 次事务，实测 ~1.6 s。
//
// 做法：同一 vfd 的连续写先在内存聚合，攒满 LIMIT 才下发一次
// write_at_tracked。缓冲按 vfd 存：dup/fork 共享同一 vfd → 共享同一缓冲，
// 与 open-file description 语义一致（两个独立 open 各自一份缓冲，靠下面
// 的路径一致性规则协同）。
//
// 一致性铁律——任何"要看文件内容/大小"的动作之前必须先落下缓冲：
//   read             : 按路径落下（其它 fd 的未下发数据也要可见）
//   lseek(SEEK_END)  : 落下本 fd（size 否则滞后）
//   fstat / ftruncate: 落下本 fd
//   stat / open      : 按路径落下（open 还要靠它保证 O_TRUNC/O_APPEND 的
//                      size 与内容都是最新的）
//   unlink / rename  : 按路径落下（在名字变化之前）
//   fsync            : 落下本 fd；msync: 全量落下
//   进程退出         : free_fds → cap_close → vfs::close 落下本 fd
// 连续写被 lseek/换目标打断时 append 自己会先落下（不连续即没有合并价值）。
//
// 锁纪律：绝不持 WBUF 锁做 I/O。write_at 会走块层、可能等设备完成。
// buffer 里同时记了 backend/path：fd 被 close 后 vfd 号可能被复用，那时
// 缓冲仍按原路径下发——宁可晚落，不能落到别的文件上。

use super::{fd, Errno, MAX_PATH};
use crate::fs_driver::FsBackend;
use crate::sync::SpinLock;
use alloc::collections::BTreeMap;
use alloc::vec::Vec;

/// 单笔下发的事务大小（也是单 buf 上限）。
pub(super) const LIMIT: usize = 64 * 1024;

struct Wbuf {
    data: Vec<u8>,
    /// 缓冲首字节在文件中的偏移。
    off: u64,
    backend: FsBackend,
    path: [u8; MAX_PATH],
    pathlen: u16,
}

impl Wbuf {
    fn matches(&self, path: &str) -> bool {
        &self.path[..self.pathlen as usize] == path.as_bytes()
    }
}

static WBUF: SpinLock<BTreeMap<usize, Wbuf>> = SpinLock::new(BTreeMap::new());

/// 把 data 追加到 vfd 的写后缓冲（不落盘）。
///
/// `off` 必须是这一笔写的绝对文件偏移。返回 Err(ENOSPC) 表示内存不够——
/// 调用方退回直接写即可，数据不会丢。
pub(super) fn append(
    fdno: usize,
    backend: FsBackend,
    path: &str,
    off: u64,
    data: &[u8],
) -> Result<(), Errno> {
    if path.len() > MAX_PATH {
        return Err(Errno::ENAMETOOLONG);
    }
    // 1) 目标变了 / 偏移不连续 / 会撑破上限：先把旧缓冲落下再重新开段。
    let flush_first = {
        let m = WBUF.lock();
        match m.get(&fdno) {
            Some(w) => {
                w.off + w.data.len() as u64 != off
                    || w.backend != backend
                    || !w.matches(path)
                    || w.data.len() + data.len() > LIMIT
            }
            None => false,
        }
    };
    if flush_first {
        flush_fd(fdno)?;
    }
    // 2) 入缓冲。
    let mut m = WBUF.lock();
    if let Some(w) = m.get_mut(&fdno) {
        if w.data.try_reserve(data.len()).is_err() {
            return Err(Errno::ENOSPC);
        }
        w.data.extend_from_slice(data);
        return Ok(());
    }
    let mut w = Wbuf {
        data: Vec::new(),
        off,
        backend,
        path: [0u8; MAX_PATH],
        pathlen: path.len() as u16,
    };
    if w.data.try_reserve(data.len()).is_err() {
        return Err(Errno::ENOSPC);
    }
    w.path[..path.len()].copy_from_slice(path.as_bytes());
    w.data.extend_from_slice(data);
    m.insert(fdno, w);
    Ok(())
}

/// 下发一个 vfd 的缓冲。无缓冲 = 空操作。
pub fn flush_fd(fdno: usize) -> Result<(), Errno> {
    let w = match WBUF.lock().remove(&fdno) {
        Some(w) => w,
        None => return Ok(()),
    };
    if w.data.is_empty() {
        return Ok(());
    }
    let result = match core::str::from_utf8(&w.path[..w.pathlen as usize]) {
        Ok(name) => w
            .backend
            .write_at_tracked(name, w.off, &w.data)
            .map(|(_n, node)| node),
        Err(_) => Err(Errno::EINVAL),
    };
    match result {
        Ok(node_id) => {
            let name = core::str::from_utf8(&w.path[..w.pathlen as usize]).unwrap_or("");
            crate::elf::invalidate_shared_pages(name);
            // 写事务换了新节点：刷新同路径 fd 的缓存 node id，防陈旧块号
            // 在后续 read 快路径上命中已复用块（撕裂读防线，见 vfs_fd）。
            if node_id != 0 {
                fd::set_nodes_for_path(name, node_id);
            } else {
                fd::refresh_nodes_for_path(name);
            }
            Ok(())
        }
        Err(e) => {
            // 失败不丢数据：放回缓冲，下一个一致性点重试。
            WBUF.lock().insert(fdno, w);
            Err(e)
        }
    }
}

/// 按路径下发所有匹配缓冲。返回是否真的写过东西（调用方据此判断要不要
/// 重新取快照——写事务会换节点 id）。
pub(super) fn flush_path(path: &str) -> Result<bool, Errno> {
    let bytes = path.as_bytes();
    let mut flushed = false;
    loop {
        let next = {
            let m = WBUF.lock();
            m.iter()
                .find(|(_, w)| &w.path[..w.pathlen as usize] == bytes)
                .map(|(k, _)| *k)
        };
        match next {
            Some(k) => {
                flush_fd(k)?;
                flushed = true;
            }
            None => return Ok(flushed),
        }
    }
}

/// 全量下发（sync/msync：语义是"都落了"，不能漏掉写后缓冲）。
pub fn flush_all() {
    loop {
        let next = { WBUF.lock().keys().next().copied() };
        match next {
            // 失败就停：flush_fd 已把数据放回缓冲，下一次再试。
            Some(k) => {
                if flush_fd(k).is_err() {
                    return;
                }
            }
            None => return,
        }
    }
}
