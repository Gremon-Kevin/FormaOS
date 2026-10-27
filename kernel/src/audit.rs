//! DAC audit ring.
//!
//! 拒绝全记；批准只记低频事件（exec 权限判定、凭据切换、chmod/chown），
//! 文件 open 的批准不进环（热路径会淹没环）。环形固定 512 条，满后覆盖
//! 最旧记录；`/State/security/dac` 按最旧→最新顺序导出文本。

use crate::sync::SpinLock;

pub const AUDIT_CAP: usize = 512;
/// 对象路径最大长度（超出截断）。
pub const OBJ_MAX: usize = 48;
/// 操作标签长度（如 "access" / "exec" / "chmod" / "cred" / "sticky"）。
const OP_MAX: usize = 8;
/// errno 标签长度（如 "EACCES"）。
const ERRNO_MAX: usize = 8;

#[derive(Clone, Copy)]
pub struct AuditEntry {
    /// Absolute sequence number, starting at 1.
    pub seq: u64,
    pub pid: u32,
    pub euid: u32,
    /// AUDIT_* class bit.
    pub class: u32,
    pub op: [u8; OP_MAX],
    pub obj: [u8; OBJ_MAX],
    pub granted: bool,
    pub errno: [u8; ERRNO_MAX],
}

struct Ring {
    buf: [AuditEntry; AUDIT_CAP],
    /// 下一个写入槽位。
    head: usize,
    /// 已填充的条数（≤ AUDIT_CAP）。
    len: usize,
    /// 自启动以来累计记录数（含被覆盖的）。
    total: u64,
    /// 因锁内截断等原因丢弃的记录数。
    dropped: u64,
    /// AUDIT_* filter mask.  0 disables recording entirely.
    filter: u32,
}

static RING: SpinLock<Ring> = SpinLock::new(Ring {
    buf: [AuditEntry {
        seq: 0,
        pid: 0,
        euid: 0,
        class: 0,
        op: [0; OP_MAX],
        obj: [0; OBJ_MAX],
        granted: false,
        errno: [0; ERRNO_MAX],
    }; AUDIT_CAP],
    head: 0,
    len: 0,
    total: 0,
    dropped: 0,
    filter: abi::security::AUDIT_ALL,
});

fn fill_tag(dst: &mut [u8], src: &[u8]) {
    let n = src.len().min(dst.len());
    dst[..n].copy_from_slice(&src[..n]);
    for slot in dst[n..].iter_mut() {
        *slot = 0;
    }
}

/// 记录一条 DAC 审计事件。op/errno 用短标签（"access"/"exec"/"chmod"/
/// "chown"/"cred"/"sticky"；errno 如 "EACCES"/"EPERM"，批准事件传 ""）。
pub fn record(op: &str, obj: &str, granted: bool, errno: &str) {
    record_class(abi::security::AUDIT_DAC, op, obj, granted, errno);
}

/// 记录一条按 class 过滤的审计事件。安全子系统的所有新增事件都应走这里，
/// 避免 DAC 热路径的过滤策略影响凭据/能力/沙箱事件。
pub fn record_class(class: u32, op: &str, obj: &str, granted: bool, errno: &str) {
    // Take the process-table lock *before* the audit ring: audit_set_filter
    // takes PROCS -> RING, so the reverse order here would deadlock.
    let pid = crate::sched::current_pid();
    let euid = crate::security::current().euid;
    let mut r = RING.lock();
    if r.filter & class == 0 {
        return;
    }
    let head = r.head;
    let seq = r.total + 1;
    let slot = &mut r.buf[head];
    slot.seq = seq;
    slot.pid = pid;
    slot.euid = euid;
    slot.class = class;
    fill_tag(&mut slot.op, op.as_bytes());
    fill_tag(&mut slot.obj, obj.as_bytes());
    fill_tag(&mut slot.errno, errno.as_bytes());
    slot.granted = granted;
    r.head = (head + 1) % AUDIT_CAP;
    if r.len < AUDIT_CAP {
        r.len += 1;
    }
    r.total = seq;
}

/// Next absolute sequence number (used by audit_open).
pub fn next_seq() -> u64 {
    RING.lock().total + 1
}

pub fn set_filter(mask: u32) {
    RING.lock().filter = mask;
}

#[allow(dead_code)]
pub fn filter() -> u32 {
    RING.lock().filter
}

fn put_u32(out: &mut [u8], off: usize, v: u32) {
    out[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

fn put_u64(out: &mut [u8], off: usize, v: u64) {
    out[off..off + 8].copy_from_slice(&v.to_le_bytes());
}

/// Serialize up to `out.len() / AUDIT_RECORD_SIZE` entries newer than
/// `cursor` (absolute seq).  Returns (bytes_written, next_cursor).
pub fn read_since(cursor: u64, out: &mut [u8]) -> (usize, u64) {
    const REC: usize = abi::security::AUDIT_RECORD_SIZE;
    let max = out.len() / REC;
    if max == 0 {
        return (0, cursor);
    }
    let r = RING.lock();
    let start = (r.head + AUDIT_CAP - r.len) % AUDIT_CAP;
    let mut written = 0usize;
    let mut next = cursor;
    for i in 0..r.len {
        let e = &r.buf[(start + i) % AUDIT_CAP];
        if e.seq == 0 || e.seq < cursor {
            continue;
        }
        if written / REC >= max {
            break;
        }
        let rec = &mut out[written..written + REC];
        rec.fill(0);
        put_u64(rec, 0, e.seq);
        put_u32(rec, 8, e.pid);
        put_u32(rec, 12, e.euid);
        put_u32(rec, 16, e.class);
        put_u32(rec, 20, if e.granted { 1 } else { 0 });
        rec[24..24 + OP_MAX].copy_from_slice(&e.op);
        rec[32..32 + OBJ_MAX].copy_from_slice(&e.obj);
        rec[80..80 + ERRNO_MAX].copy_from_slice(&e.errno);
        written += REC;
        next = e.seq + 1;
    }
    (written, next)
}

/// 按最旧→最新顺序遍历快照（在锁内逐条回调；回调不得再拿 RING 锁）。
pub fn snapshot(mut f: impl FnMut(&AuditEntry)) {
    let r = RING.lock();
    let start = (r.head + AUDIT_CAP - r.len) % AUDIT_CAP;
    for i in 0..r.len {
        f(&r.buf[(start + i) % AUDIT_CAP]);
    }
}

/// 导出统计头信息（total/dropped）。
pub fn stats() -> (u64, u64) {
    let r = RING.lock();
    (r.total, r.dropped)
}
