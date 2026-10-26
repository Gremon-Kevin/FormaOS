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
    pub pid: u32,
    pub euid: u32,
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
}

static RING: SpinLock<Ring> = SpinLock::new(Ring {
    buf: [AuditEntry {
        pid: 0,
        euid: 0,
        op: [0; OP_MAX],
        obj: [0; OBJ_MAX],
        granted: false,
        errno: [0; ERRNO_MAX],
    }; AUDIT_CAP],
    head: 0,
    len: 0,
    total: 0,
    dropped: 0,
});

fn fill_tag(dst: &mut [u8], src: &[u8]) {
    let n = src.len().min(dst.len());
    dst[..n].copy_from_slice(&src[..n]);
    for slot in dst[n..].iter_mut() {
        *slot = 0;
    }
}

/// 记录一条审计事件。op/errno 用短标签（"access"/"exec"/"chmod"/"chown"/
/// "cred"/"sticky"；errno 如 "EACCES"/"EPERM"，批准事件传 ""）。
pub fn record(op: &str, obj: &str, granted: bool, errno: &str) {
    let mut r = RING.lock();
    let head = r.head;
    let slot = &mut r.buf[head];
    slot.pid = crate::sched::current_pid();
    slot.euid = crate::security::current().euid;
    fill_tag(&mut slot.op, op.as_bytes());
    fill_tag(&mut slot.obj, obj.as_bytes());
    fill_tag(&mut slot.errno, errno.as_bytes());
    slot.granted = granted;
    r.head = (head + 1) % AUDIT_CAP;
    if r.len < AUDIT_CAP {
        r.len += 1;
    }
    r.total += 1;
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
