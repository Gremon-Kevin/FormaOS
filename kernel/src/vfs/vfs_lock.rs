//! POSIX 记录锁（fcntl F_GETLK/F_SETLK/F_SETLKW，含 F_OFD_* 别名）。
//!
//! shadow-utils 的账号文件锁（rustix fcntl_lock → F_SETLK/F_WRLCK）落在
//! 这一层。锁是内核侧 advisory 状态，文件系统本身无需参与。
//!
//! 语义 = POSIX 进程关联锁（F_SETLK 族）：
//! - 同进程的重叠区间替换（升级/降级），不与自身冲突；
//! - 读写冲突仅发生在异进程且至少一方 F_WRLCK；
//! - close 该文件的任一 fd 释放本进程对该文件的全部锁；
//! - 进程退出释放其全部锁；fork 不继承（clone_fd_table 无锁动作即可）。
//!
//! F_SETLKW 在内核侧用 1-tick 定时器唤醒 + yield_current 轮询（与
//! service_fs rpc 等待同一原语），持锁尝试之间不持有 LOCKS 自旋锁。

use super::Errno;
use crate::sync::SpinLock;
use alloc::vec::Vec;

pub const F_UNLCK: i16 = 0;
pub const F_RDLCK: i16 = 1;
pub const F_WRLCK: i16 = 2;

/// 文件身份：RedoxFS 常规文件用 open 时缓存的 node id（避免路径改名后
/// 锁漂移）；其余后端（node_id 恒 0）按路径字节。
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FileKey {
    Node(u64),
    Path([u8; 64], usize),
}

pub fn file_key(node_id: u64, path: &[u8]) -> FileKey {
    if node_id != 0 {
        FileKey::Node(node_id)
    } else {
        let n = path.len().min(64);
        let mut buf = [0u8; 64];
        buf[..n].copy_from_slice(&path[..n]);
        FileKey::Path(buf, n)
    }
}

#[derive(Clone, Copy)]
struct RecordLock {
    pid: u32,
    key: FileKey,
    l_type: i16, // F_RDLCK | F_WRLCK
    start: u64,
    len: u64, // 0 = 到 EOF（含未来增长）；比较时按 u64::MAX 处理
}

static LOCKS: SpinLock<Vec<RecordLock>> = SpinLock::new(Vec::new());

#[inline]
fn end_of(start: u64, len: u64) -> u64 {
    if len == 0 {
        u64::MAX
    } else {
        start.saturating_add(len)
    }
}

fn overlaps(s1: u64, l1: u64, s2: u64, l2: u64) -> bool {
    s1 < end_of(s2, l2) && s2 < end_of(s1, l1)
}

fn conflicts(a: i16, b: i16) -> bool {
    a == F_WRLCK || b == F_WRLCK
}

/// 尝试设置/替换本进程在 [start, start+len) 上的锁。
/// wait=false 对应 F_SETLK（冲突返 EAGAIN）；wait=true 对应 F_SETLKW
///（1-tick 轮询直到可锁）。l_type 必须是 F_RDLCK/F_WRLCK。
pub fn set_record_lock(
    pid: u32,
    key: FileKey,
    l_type: i16,
    start: u64,
    len: u64,
    wait: bool,
) -> Result<(), Errno> {
    if l_type != F_RDLCK && l_type != F_WRLCK {
        return Err(Errno::EINVAL);
    }
    loop {
        {
            let mut locks = LOCKS.lock();
            let conflicted = locks.iter().any(|l| {
                l.pid != pid && l.key == key && overlaps(l.start, l.len, start, len)
                    && conflicts(l.l_type, l_type)
            });
            if !conflicted {
                // 同进程重叠区间整体替换（POSIX 允许升级/降级；不做跨条目
                // 合并——advisory 锁的可观察行为不受影响）。
                locks.retain(|l| {
                    !(l.pid == pid && l.key == key && overlaps(l.start, l.len, start, len))
                });
                locks.push(RecordLock { pid, key, l_type, start, len });
                return Ok(());
            }
        }
        if !wait {
            return Err(Errno::EAGAIN);
        }
        sleep_one_tick();
    }
}

/// 释放本进程在 [start, start+len) 上的锁（F_UNLCK）。按 POSIX 对重叠
/// 区间做切分：部分释放保留两侧剩余区间。
pub fn unlock_record_lock(pid: u32, key: FileKey, start: u64, len: u64) {
    let mut locks = LOCKS.lock();
    let rel_end = end_of(start, len);
    let mut owned = Vec::new();
    locks.retain(|l| {
        if l.pid == pid && l.key == key && overlaps(l.start, l.len, start, len) {
            owned.push(*l);
            false
        } else {
            true
        }
    });
    for l in owned {
        let l_end = end_of(l.start, l.len); // u64::MAX = 到 EOF
        // 左侧剩余 [l.start, min(l_end, start))
        if l.start < start {
            let e = l_end.min(start);
            locks.push(RecordLock { pid: l.pid, key: l.key, l_type: l.l_type, start: l.start, len: e - l.start });
        }
        // 右侧剩余 [max(l.start, rel_end), l_end)；仍到 EOF 的右段保持 len=0
        let r = rel_end.max(l.start);
        if r < l_end {
            let len_r = if l_end == u64::MAX { 0 } else { l_end - r };
            locks.push(RecordLock { pid: l.pid, key: l.key, l_type: l.l_type, start: r, len: len_r });
        }
    }
}

/// F_GETLK：返回与本进程（调用者）冲突的第一把锁
///（l_type, start, len, 持有者 pid）；无冲突则 None。
pub fn get_conflicting_lock(
    pid: u32,
    key: FileKey,
    start: u64,
    len: u64,
) -> Option<(i16, u64, u64, u32)> {
    let locks = LOCKS.lock();
    locks
        .iter()
        .find(|l| {
            l.pid != pid && l.key == key && overlaps(l.start, l.len, start, len)
                && conflicts(l.l_type, F_WRLCK)
        })
        .map(|l| (l.l_type, l.start, l.len, l.pid))
}

/// close 该文件的任一 fd 时：释放本进程对该文件的全部锁（POSIX 规则）。
pub fn release_file_locks(pid: u32, key: FileKey) {
    LOCKS.lock().retain(|l| !(l.pid == pid && l.key == key));
}

/// 进程退出：释放其全部记录锁（process teardown 经 free_fds 调用）。
pub fn release_pid_locks(pid: u32) {
    LOCKS.lock().retain(|l| l.pid != pid);
}

/// 睡 1 tick 并让出 CPU（service_fs svc_wait 同款原语）：注册 1-tick
/// 定时器唤醒后 yield，否则 Blocked 线程无人唤醒。
fn sleep_one_tick() {
    let pid = crate::sched::current_pid();
    let tid = crate::sched::current_tid();
    // tick→ns:定时器堆统一 ns 单位(pop_due(now_ns) 比较)
    let deadline = crate::time::deadline_ns_from_ticks(crate::time::ticks().saturating_add(1));
    {
        let mut procs = crate::process::table_locked();
        if let Some(p) = procs.iter_mut().find(|p| p.pid == pid) {
            if let Some(t) = p.threads.iter_mut().find(|t| t.tid == tid) {
                t.sleep_until = deadline;
                t.state = crate::process::ThreadState::Blocked;
                // 锁序与 service_fs 相同：先持进程表锁（level 2）注册
                // 定时器（level 3），避免唤醒丢失。
                crate::timer::add(deadline, pid, tid);
            }
        }
    }
    // tickless:重臂 one-shot 到死线,保证 1-tick 唤醒必然发生
    crate::sched::arm_timer_deadline_ns(deadline);
    crate::sched::yield_current();
}
