//! POSIX 消息队列（mq_open/mq_send/mq_receive/mq_notify/mq_unlink）。
//!
//! 通用对象：固定大小记录 + 优先级（高优先先出，同优先级 FIFO）+ 容量上限。
//! 名字在核内小表，不经文件系统；unlink 只删名字，已打开的 fd 继续有效。
//! 阻塞接收复用 `Thread::ipc_wait_*` 与截止机制（与信号量同款）。

use crate::sync::SpinLock;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

pub const MQ_NAME_MAX: usize = 64;
pub const MQ_MAXMSG_LIMIT: u32 = 128;
pub const MQ_MSGSIZE_LIMIT: u32 = 4096;

pub struct MqMsg {
    pub prio: u32,
    pub data: Vec<u8>,
}

#[derive(Clone, Copy)]
pub struct MqNotify {
    pub pid: u32,
    pub signo: u32,
    pub value: u64,
}

pub struct Mq {
    pub id: u32,
    pub used: bool,
    pub refs: AtomicU32,
    pub maxmsg: u32,
    pub msgsize: u32,
    pub msgs: Vec<MqMsg>,
    pub notify: Option<MqNotify>,
}

impl Mq {
    const fn empty() -> Self {
        Mq {
            id: 0,
            used: false,
            refs: AtomicU32::new(0),
            maxmsg: 0,
            msgsize: 0,
            msgs: Vec::new(),
            notify: None,
        }
    }
}

const MQ_SHARDS: usize = 8;
static MQ_TABLES: [SpinLock<Vec<Mq>>; MQ_SHARDS] = [
    SpinLock::new(Vec::new()),
    SpinLock::new(Vec::new()),
    SpinLock::new(Vec::new()),
    SpinLock::new(Vec::new()),
    SpinLock::new(Vec::new()),
    SpinLock::new(Vec::new()),
    SpinLock::new(Vec::new()),
    SpinLock::new(Vec::new()),
];
static NEXT_MQ_ID: AtomicU32 = AtomicU32::new(1);

fn alloc_id() -> u32 {
    let id = NEXT_MQ_ID.fetch_add(1, Ordering::Relaxed);
    if id == 0 {
        NEXT_MQ_ID.fetch_add(1, Ordering::Relaxed)
    } else {
        id
    }
}

#[inline]
fn table(id: u32) -> &'static SpinLock<Vec<Mq>> {
    &MQ_TABLES[(id as usize) % MQ_SHARDS]
}

pub fn mq_create(maxmsg: u32, msgsize: u32) -> Option<u32> {
    if maxmsg == 0 || maxmsg > MQ_MAXMSG_LIMIT || msgsize == 0 || msgsize > MQ_MSGSIZE_LIMIT {
        return None;
    }
    let id = alloc_id();
    let mut g = table(id).lock();
    if let Some(q) = g.iter_mut().find(|q| !q.used) {
        q.id = id;
        q.used = true;
        q.refs.store(1, Ordering::Relaxed);
        q.maxmsg = maxmsg;
        q.msgsize = msgsize;
        q.msgs.clear();
        q.notify = None;
        return Some(id);
    }
    if g.try_reserve(1).is_err() {
        return None;
    }
    let mut q = Mq::empty();
    q.id = id;
    q.used = true;
    q.refs.store(1, Ordering::Relaxed);
    q.maxmsg = maxmsg;
    q.msgsize = msgsize;
    g.push(q);
    Some(id)
}

pub fn mq_addref(id: u32) {
    let g = table(id).lock();
    if let Some(q) = g.iter().find(|q| q.used && q.id == id) {
        q.refs.fetch_add(1, Ordering::Relaxed);
    }
}

pub fn mq_close(id: u32) {
    let mut g = table(id).lock();
    if let Some(q) = g.iter_mut().find(|q| q.used && q.id == id) {
        if q.refs.load(Ordering::Relaxed) > 0 {
            q.refs.fetch_sub(1, Ordering::Relaxed);
        }
        if q.refs.load(Ordering::Relaxed) == 0 {
            q.used = false;
            q.msgs.clear();
            q.notify = None;
        }
    }
}

/// 入队。满 → `EAGAIN`。返回是否已入队。
pub fn mq_send(id: u32, prio: u32, data: &[u8]) -> Result<(), i32> {
    let mut g = table(id).lock();
    let q = match g.iter_mut().find(|q| q.used && q.id == id) {
        Some(q) => q,
        None => return Err(-9), // EBADF
    };
    if data.len() > q.msgsize as usize || prio > 63 {
        return Err(-22); // EINVAL
    }
    if q.msgs.len() >= q.maxmsg as usize {
        return Err(-11); // EAGAIN
    }
    let mut msg = MqMsg { prio, data: Vec::new() };
    if msg.data.try_reserve(data.len()).is_err() {
        return Err(-12);
    }
    msg.data.extend_from_slice(data);
    // 高优先级在前；同优先级保持 FIFO（插在最后一个同优先级之后）。
    let pos = q
        .msgs
        .iter()
        .position(|m| m.prio < prio)
        .unwrap_or(q.msgs.len());
    q.msgs.insert(pos, msg);
    Ok(())
}

/// 出队（FIFO within priority）。空 → `EAGAIN`。
pub fn mq_recv(id: u32, out: &mut [u8]) -> Result<(usize, u32), i32> {
    let mut g = table(id).lock();
    let q = match g.iter_mut().find(|q| q.used && q.id == id) {
        Some(q) => q,
        None => return Err(-9),
    };
    if q.msgs.is_empty() {
        return Err(-11);
    }
    let msg = q.msgs.remove(0);
    let n = msg.data.len().min(out.len());
    out[..n].copy_from_slice(&msg.data[..n]);
    Ok((n, msg.prio))
}

pub fn mq_getattr(id: u32) -> Option<(u32, u32, u32)> {
    let g = table(id).lock();
    g.iter()
        .find(|q| q.used && q.id == id)
        .map(|q| (q.maxmsg, q.msgsize, q.msgs.len() as u32))
}

pub fn mq_set_notify(id: u32, notify: Option<MqNotify>) -> Result<(), i32> {
    let mut g = table(id).lock();
    let q = match g.iter_mut().find(|q| q.used && q.id == id) {
        Some(q) => q,
        None => return Err(-9),
    };
    // 已有注册 → EBUSY（POSIX 要求重新注册前先清）
    if notify.is_some() && q.notify.is_some() {
        return Err(-16);
    }
    q.notify = notify;
    Ok(())
}

/// 消息到达且队列由空转非空时取走通知（一次性）。
pub fn mq_take_notify(id: u32) -> Option<MqNotify> {
    let mut g = table(id).lock();
    g.iter_mut()
        .find(|q| q.used && q.id == id)
        .and_then(|q| q.notify.take())
}

// -----------------------------------------------------------------------
// 名字表（mq_open/mq_unlink）
// -----------------------------------------------------------------------
pub struct MqNameEntry {
    pub name: Vec<u8>,
    pub id: u32,
    pub mode: u16,
    pub uid: u32,
    pub gid: u32,
}

static MQ_NAMES: SpinLock<Vec<MqNameEntry>> = SpinLock::new(Vec::new());

fn name_ok(name: &[u8]) -> bool {
    name.len() >= 2 && name.len() <= MQ_NAME_MAX && name[0] == b'/' && !name[1..].contains(&b'/')
}

fn perm_ok(e: &MqNameEntry, uid: u32, gid: u32, want: u16) -> bool {
    if uid == 0 {
        return true;
    }
    let bits = if uid == e.uid {
        (e.mode >> 6) & 7
    } else if gid == e.gid {
        (e.mode >> 3) & 7
    } else {
        e.mode & 7
    };
    bits & want == want
}

pub fn mq_open_named(
    name: &[u8],
    flags: u32,
    mode: u16,
    uid: u32,
    gid: u32,
    maxmsg: u32,
    msgsize: u32,
) -> Result<u32, i32> {
    const O_CREAT: u32 = 0o100;
    const O_EXCL: u32 = 0o200;
    if !name_ok(name) {
        return Err(-22);
    }
    let create = flags & O_CREAT != 0;
    let excl = flags & O_EXCL != 0;
    {
        let names = MQ_NAMES.lock();
        if let Some(e) = names.iter().find(|e| e.name == name) {
            if create && excl {
                return Err(-17);
            }
            if !perm_ok(e, uid, gid, 6) {
                return Err(-13);
            }
            let id = e.id;
            drop(names);
            mq_addref(id);
            return Ok(id);
        }
        if !create {
            return Err(-2);
        }
    }
    let Some(id) = mq_create(maxmsg, msgsize) else {
        return Err(-22);
    };
    // 名字自己持有一份引用：unlink 只释放它，fd 仍持有各自的引用
    // （否则 unlink 会把还有用户在用的对象直接释放）。
    mq_addref(id);
    let mut names = MQ_NAMES.lock();
    if let Some(e) = names.iter().find(|e| e.name == name) {
        let existing = e.id;
        drop(names);
        mq_close(id);
        if create && excl {
            return Err(-17);
        }
        mq_addref(existing);
        return Ok(existing);
    }
    let mut owned = Vec::new();
    if owned.try_reserve(name.len()).is_err() || names.try_reserve(1).is_err() {
        drop(names);
        mq_close(id);
        return Err(-12);
    }
    owned.extend_from_slice(name);
    names.push(MqNameEntry {
        name: owned,
        id,
        mode: mode & 0o777,
        uid,
        gid,
    });
    Ok(id)
}

pub fn mq_unlink_named(name: &[u8], uid: u32, gid: u32) -> i32 {
    if !name_ok(name) {
        return -22;
    }
    let mut names = MQ_NAMES.lock();
    let Some(i) = names.iter().position(|e| e.name == name) else {
        return -2;
    };
    if !perm_ok(&names[i], uid, gid, 2) {
        return -13;
    }
    let e = names.remove(i);
    drop(names);
    mq_close(e.id);
    0
}

pub fn init() {}
