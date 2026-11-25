//! 独立完成槽池（V8，Forma 原生）。
//!
//! 阻塞调用从**动态槽池**取一个 token `(generation << 32) | index`，线程
//! 只保存 token；事件源（timer/signal/port）在真正完成时只置 ready/result，
//! **不释放、不销毁**。线程结算时归还槽位；generation 防止旧唤醒作用到
//! 新一次等待。
//!
//! 池按需增长（32 槽一批），尾部连续空闲槽会被回收；槽位永不移动，token
//! 只含索引+世代，不暴露内核指针。
//!
//! 这是 Forma 的“完成快照”原语，不是 Linux waitqueue：没有等待链表，
//! 也没有内核栈续跑。

use alloc::vec::Vec;
use crate::sync::SpinLock;

pub const KIND_NONE: u8 = 0;
pub const KIND_CLOCK_SLEEP: u8 = 1;
pub const KIND_PORT_READ: u8 = 2;
pub const KIND_POLL: u8 = 3;
/// 限时端口等待：定时器到期由调度出口直接结算为 EAGAIN（**不重放**），
/// 消息到达则退回 RIP 重放一次去取消息。
pub const KIND_PORT_WAIT: u8 = 4;

const GROW: usize = 32;
const MIN_SLOTS: usize = 32;

#[derive(Clone, Copy)]
struct Slot {
    used: bool,
    gen: u32,
    kind: u8,
    pid: u32,
    tid: u32,
    ready: bool,
    result: i64,
    pd_phys: u64,
    user_ptr: u64,
    len: u32,
    obj: u32,
}

const EMPTY: Slot = Slot {
    used: false,
    gen: 0,
    kind: KIND_NONE,
    pid: 0,
    tid: 0,
    ready: false,
    result: 0,
    pd_phys: 0,
    user_ptr: 0,
    len: 0,
    obj: 0,
};

static POOL: SpinLock<Vec<Slot>> = SpinLock::new(Vec::new());

fn decode(token: u64) -> Option<(usize, u32)> {
    if token == 0 {
        return None;
    }
    let idx = (token & 0xffff_ffff) as usize;
    let gen = (token >> 32) as u32;
    if gen == 0 {
        None
    } else {
        Some((idx, gen))
    }
}

/// 分配一个槽位，池满时按批增长。返回 token；内存不足返回 None。
pub fn alloc(kind: u8, pid: u32, tid: u32) -> Option<u64> {
    let mut pool = POOL.lock();
    let idx = match pool.iter().position(|slot| !slot.used) {
        Some(idx) => idx,
        None => {
            let base = pool.len();
            if pool.try_reserve(GROW).is_err() {
                return None;
            }
            for _ in 0..GROW {
                pool.push(EMPTY);
            }
            base
        }
    };
    let slot = &mut pool[idx];
    let gen = slot.gen.wrapping_add(1).max(1);
    *slot = Slot {
        used: true,
        gen,
        kind,
        pid,
        tid,
        ready: false,
        result: 0,
        pd_phys: 0,
        user_ptr: 0,
        len: 0,
        obj: 0,
    };
    Some(((gen as u64) << 32) | idx as u64)
}

pub fn alloc_read(
    kind: u8,
    pid: u32,
    tid: u32,
    pd_phys: u64,
    user_ptr: u64,
    len: u32,
    obj: u32,
) -> Option<u64> {
    let token = alloc(kind, pid, tid)?;
    let (idx, gen) = decode(token)?;
    let mut pool = POOL.lock();
    if let Some(slot) = pool.get_mut(idx) {
        if slot.used && slot.gen == gen {
            slot.pd_phys = pd_phys;
            slot.user_ptr = user_ptr;
            slot.len = len;
            slot.obj = obj;
        }
    }
    Some(token)
}

pub fn read_args(token: u64) -> Option<(u64, u64, u32, u32)> {
    let (idx, gen) = decode(token)?;
    let pool = POOL.lock();
    let slot = pool.get(idx)?;
    if slot.used && slot.gen == gen {
        Some((slot.pd_phys, slot.user_ptr, slot.len, slot.obj))
    } else {
        None
    }
}

/// 事件源发布结果。重复调用只保留第一次；generation 不匹配则忽略。
pub fn complete(token: u64, result: i64) -> bool {
    let Some((idx, gen)) = decode(token) else {
        return false;
    };
    let mut pool = POOL.lock();
    let Some(slot) = pool.get_mut(idx) else {
        return false;
    };
    if !slot.used || slot.gen != gen || slot.ready {
        return false;
    }
    slot.ready = true;
    slot.result = result;
    true
}

pub fn try_take(token: u64) -> Option<i64> {
    let (idx, gen) = decode(token)?;
    let pool = POOL.lock();
    let slot = pool.get(idx)?;
    if slot.used && slot.gen == gen && slot.ready {
        Some(slot.result)
    } else {
        None
    }
}

pub fn kind(token: u64) -> u8 {
    let Some((idx, gen)) = decode(token) else {
        return KIND_NONE;
    };
    let pool = POOL.lock();
    match pool.get(idx) {
        Some(slot) if slot.used && slot.gen == gen => slot.kind,
        _ => KIND_NONE,
    }
}

pub fn owner(token: u64) -> Option<(u32, u32)> {
    let (idx, gen) = decode(token)?;
    let pool = POOL.lock();
    let slot = pool.get(idx)?;
    if slot.used && slot.gen == gen {
        Some((slot.pid, slot.tid))
    } else {
        None
    }
}

/// 线程结算后归还槽位（只由持有者调用一次）。尾部连续空闲槽会被回收。
pub fn free(token: u64) {
    let Some((idx, gen)) = decode(token) else {
        return;
    };
    let mut pool = POOL.lock();
    let Some(slot) = pool.get_mut(idx) else {
        return;
    };
    if !slot.used || slot.gen != gen {
        return;
    }
    slot.used = false;
    slot.ready = false;
    slot.result = 0;
    while pool.len() > MIN_SLOTS && !pool.last().map(|s| s.used).unwrap_or(false) {
        pool.pop();
    }
}
