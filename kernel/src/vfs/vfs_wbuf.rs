// vfs_wbuf.rs — 写后缓冲（write-behind），挂在每个打开文件（vfd）上。
//
// 动机：redoxfs 的每一笔 write_at 都是一次完整事务（htree 走查 + 提交
// 屏障）。内核 sys_write 已把单笔大写切成 64 KiB（w1m：16 次事务），但
// 用户态自己按小块写（w4k、cp、日志追加）仍然是每块一次事务——1 MiB
// 按 4 KiB 写 = 256 次事务，实测 ~1.6 s。
//
// 做法：同一 vfd 的连续写先在内存聚合，攒满 LIMIT 才下发一次
// write_at_tracked。dup/fork 共享同一 vfd → 共享同一缓冲，与 open-file
// description 语义一致（两个独立 open 各自一份缓冲，靠下面的路径一致性
// 规则协同）。
//
// 2026-10-28（L2）：缓冲从全局 `BTreeMap<vfd, Wbuf>` 搬到 `FdMeta.wbuf`。
// 旧结构下每次 write/read/close 都要抢同一把全局表锁，且 flush_path 要
// 全表扫描；现在只锁目标 fd 自己的元数据，扫描也用逐 fd 锁。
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
// 锁纪律：绝不持 fd 元数据锁做 I/O。write_at 会走块层、可能等设备完成。

use super::{fd, Errno, MAX_PATH};
use crate::fs_driver::FsBackend;
use alloc::boxed::Box;
use alloc::vec::Vec;

/// 单笔下发的事务大小（也是单 buf 上限）。
pub(super) const LIMIT: usize = 64 * 1024;

pub(super) struct Wbuf {
    pub data: Vec<u8>,
    /// 缓冲首字节在文件中的偏移。
    pub off: u64,
    pub backend: FsBackend,
    pub path: [u8; MAX_PATH],
    pub pathlen: u16,
}

impl Wbuf {
    fn matches(&self, path: &[u8]) -> bool {
        &self.path[..self.pathlen as usize] == path
    }
}

/// 把 data 追加到 fd 的写后缓冲（不落盘）。
///
/// `off` 必须是这一笔写的绝对文件偏移。返回 Err(ENOSPC) 表示内存不够——
/// 调用方退回直接写即可，数据不会丢。
///
/// 连续性检查与入缓冲必须在**同一次**元数据锁内完成。旧实现分两步
/// （先查 flush_first、再入缓冲），两个线程并发写同一个 fd 时会在两步之间
/// 换掉缓冲：后到的数据被直接 append 到与自身偏移不连续的缓冲里，落盘时
/// 就写到了别人的区间（fdraceprobe 抓到的「4 KiB 块内混有两种图案」）。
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
    let bytes = path.as_bytes();
    enum Act {
        Done,
        Flush,
        NoSpace,
    }
    // 最多重试若干次：每次冲突都会先把旧缓冲落下，正常情况下一次即成功。
    for _ in 0..8 {
        let act = fd::with_meta(fdno, |m| match m.wbuf.as_mut() {
            Some(w)
                if w.off + w.data.len() as u64 == off
                    && w.backend == backend
                    && w.matches(bytes) =>
            {
                if w.data.len() + data.len() > LIMIT {
                    return Act::Flush;
                }
                if w.data.try_reserve(data.len()).is_err() {
                    return Act::NoSpace;
                }
                w.data.extend_from_slice(data);
                Act::Done
            }
            Some(_) => Act::Flush,
            None => {
                let mut w = Box::new(Wbuf {
                    data: Vec::new(),
                    off,
                    backend,
                    path: [0u8; MAX_PATH],
                    pathlen: path.len() as u16,
                });
                if w.data.try_reserve(data.len()).is_err() {
                    return Act::NoSpace;
                }
                w.path[..path.len()].copy_from_slice(bytes);
                w.data.extend_from_slice(data);
                m.wbuf = Some(w);
                Act::Done
            }
        })
        .ok_or(Errno::EBADF)?;
        match act {
            Act::Done => return Ok(()),
            Act::NoSpace => return Err(Errno::ENOSPC),
            Act::Flush => {
                flush_fd(fdno)?;
            }
        }
    }
    Err(Errno::EAGAIN)
}

/// 下发一个 fd 的缓冲。无缓冲 = 空操作。
pub fn flush_fd(fdno: usize) -> Result<(), Errno> {
    // 取出缓冲（持锁只为搬走 Box），I/O 在锁外做。
    let Some(Some(w)) = fd::with_meta(fdno, |m| m.wbuf.take()) else {
        return Ok(());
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
            // 失败不丢数据：放回缓冲（若期间没有新的缓冲进来），下一个
            // 一致性点重试。
            let mut w = Some(w);
            let _ = fd::with_meta(fdno, |m| {
                if m.wbuf.is_none() {
                    m.wbuf = w.take();
                }
            });
            Err(e)
        }
    }
}

/// 按路径下发所有匹配缓冲。返回是否真的写过东西（调用方据此判断要不要
/// 重新取快照——写事务会换节点 id）。
pub(super) fn flush_path(path: &str) -> Result<bool, Errno> {
    let bytes = path.as_bytes();
    let mut targets = Vec::new();
    fd::for_each_open_fd(|i, m| {
        if let Some(w) = m.wbuf.as_ref() {
            if w.matches(bytes) {
                targets.push(i);
            }
        }
    });
    let mut flushed = false;
    for fdno in targets {
        flush_fd(fdno)?;
        flushed = true;
    }
    Ok(flushed)
}

/// 全量下发（sync/msync：语义是"都落了"，不能漏掉写后缓冲）。
pub fn flush_all() {
    let mut targets = Vec::new();
    fd::for_each_open_fd(|i, m| {
        if m.wbuf.is_some() {
            targets.push(i);
        }
    });
    for fdno in targets {
        // 失败就停：flush_fd 已把数据放回缓冲，下一次再试。
        if flush_fd(fdno).is_err() {
            return;
        }
    }
}
