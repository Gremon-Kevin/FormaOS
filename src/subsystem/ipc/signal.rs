// ipc/signal.rs 鈥?杞婚噺璺ㄨ繘绋嬮€氱煡鍘熻
//
// Signal 鏄竴涓唴鏍歌鏁板櫒锛坰emaphore 璇箟锛夛細
//   sig_create()   鈫?鍒嗛厤 Signal锛岃繑鍥?id
//   sig_post(id)   鈫?count++锛屽敜閱掓墍鏈夊湪绛夊緟鐨勭嚎绋?
//   sig_wait(id)   鈫?鑻?count==0 鍒欓樆濉烇紱鍚﹀垯 count-- 杩斿洖
//   sig_trywait(id)鈫?闈為樆濉炵増鏈紝count==0 杩斿洖 EAGAIN
//
// 鐢ㄤ簬闊抽鏁版嵁闈?"鍧楀氨缁? 閫氱煡锛圖AW 鈫?闊抽鏈嶅姟鍣ㄨ法杩涚▼锛夈€?
//
// ע ⣺count ??SIGNALS            ж д       ڣ          ??u32     ԭ  ??
// post 浣跨敤 saturating_add 闃叉婧㈠嚭鍥炵粫鍒?0銆?

use crate::{sync::SpinLock, syscall::{EAGAIN, EBADF}};
use core::sync::atomic::{AtomicU32, Ordering};
use alloc::vec::Vec;

pub struct Signal {
    pub id: u32,
    /// Semaphore count  SIGNALS         ??
    pub count: u32,
    /// Reference count (number of open CapEntry::Signal(id) descriptors).
    pub refs: AtomicU32,
    pub used: bool,
}

impl Signal {
    const fn empty() -> Self {
        Signal {
            id: 0,
            count: 0,
            refs: AtomicU32::new(0),
            used: false,
        }
    }
}

const SIGNAL_SHARDS: usize = 8;
static SIGNAL_TABLES: [SpinLock<Vec<Signal>>; SIGNAL_SHARDS] = [
    SpinLock::new(Vec::new()), SpinLock::new(Vec::new()),
    SpinLock::new(Vec::new()), SpinLock::new(Vec::new()),
    SpinLock::new(Vec::new()), SpinLock::new(Vec::new()),
    SpinLock::new(Vec::new()), SpinLock::new(Vec::new()),
];
// 鍗曡皟閫掑 signal id锛歴lot 澶嶇敤浣?id 涓嶅鐢紝閬垮厤鑳藉姏 ABA銆?
static NEXT_SIGNAL_ID: AtomicU32 = AtomicU32::new(1);

fn alloc_signal_id() -> u32 {
    let id = NEXT_SIGNAL_ID.fetch_add(1, Ordering::Relaxed);
    if id == 0 { NEXT_SIGNAL_ID.fetch_add(1, Ordering::Relaxed) } else { id }
}

#[inline]
fn signal_table(id: u32) -> &'static SpinLock<Vec<Signal>> {
    &SIGNAL_TABLES[(id as usize) % SIGNAL_SHARDS]
}

/// Create a new Signal. Returns the kernel id on success.
pub fn signal_create() -> Option<u32> {
    signal_create_with_count(0)
}

/// Create a new Signal with an initial semaphore count.
pub fn signal_create_with_count(init_count: u32) -> Option<u32> {
    let id = alloc_signal_id();
    let mut g = signal_table(id).lock();
    if let Some(s) = g.iter_mut().find(|s| !s.used) {
        s.id = id;
        s.used = true;
        s.count = init_count;
        s.refs.store(1, Ordering::Relaxed);
        return Some(id);
    }
    g.try_reserve(1).ok()?;
    let mut s = Signal::empty();
    s.id = id;
    s.used = true;
    s.count = init_count;
    s.refs.store(1, Ordering::Relaxed);
    g.push(s);
    Some(id)
}

/// Increment reference count (dup/fork).
pub fn signal_addref(id: u32) {
    let g = signal_table(id).lock();
    if let Some(s) = g.iter().find(|s| s.used && s.id == id) {
        s.refs.fetch_add(1, Ordering::Relaxed);
    }
}

/// Decrement reference count; free when it reaches zero.
/// 閲婃斁鏃朵細鍞ら啋浠嶉樆濉炲湪璇?signal 涓婄殑绾跨▼锛岃瀹冧滑閲嶆柊鍒ゅ畾骞跺緱鍒?EBADF銆?
pub fn signal_close(id: u32) {
    let freed = {
        let mut g = signal_table(id).lock();
        match g.iter_mut().find(|s| s.used && s.id == id) {
            Some(s) => {
                if s.refs.fetch_sub(1, Ordering::Relaxed) == 1 {
                    s.used = false;
                    true
                } else {
                    false
                }
            }
            None => false,
        }
    };
    if freed {
        wake_signal_waiters(id);
    }
}

/// Post (increment) the signal count and wake waiting threads.
/// Returns false if id is invalid.
pub fn signal_post(id: u32) -> bool {
    {
        let mut g = signal_table(id).lock();
        match g.iter_mut().find(|s| s.used && s.id == id) {
            Some(s) => s.count = s.count.saturating_add(1),
            None => return false,
        };
    }
    // Wake any threads blocked on this signal.
    wake_signal_waiters(id);
    true
}

/// Try to consume one count. Returns true on success, false if count==0.
pub fn signal_trywait(id: u32) -> Result<(), i32> {
    let mut g = signal_table(id).lock();
    let s = match g.iter_mut().find(|s| s.used && s.id == id) {
        Some(s) => s,
        None => return Err(EBADF),
    };
    if s.count == 0 {
        return Err(EAGAIN);
    }
    s.count -= 1;
    Ok(())
}

/// Return current count (for poll integration).
pub fn signal_count(id: u32) -> u32 {
    let g = signal_table(id).lock();
    g.iter()
        .find(|s| s.used && s.id == id)
        .map(|s| s.count)
        .unwrap_or(0)
}

/// A semaphore post provides one token, so wake at most one waiter.  Waking
/// every thread causes a thundering herd: all but one immediately re-block.
fn wake_signal_waiters(id: u32) {
    use crate::process::{ProcState, ThreadState};
    let mut procs = crate::process::table_locked();
    for p in procs.iter_mut() {
        if matches!(p.state, ProcState::Free | ProcState::Exiting | ProcState::Zombie) {
            continue;
        }
        for t in p.threads.iter_mut() {
            if t.state != ThreadState::Blocked { continue; }
            let wake = (t.ipc_wait_kind == 1 && t.ipc_wait_id == id)
                || t.ipc_wait_kind == 3; // generic poll 鈥?re-evaluate fds
            if wake {
                t.ipc_wait_kind = 0;
                t.ipc_wait_id = 0;
                t.state = ThreadState::Runnable;
                // 鍞ら啋蹇呴』鍏ラ槦鐩爣鏍?+ 璺ㄦ牳 IPI锛堝悓 wake_port_waiters锛夈€?
                let prio = t.priority.saturating_add(t.prio_boost);
                let target_cpu = t.last_cpu as u32;
                crate::sched::rq_enqueue_on(target_cpu, p.pid, t.tid, prio, t.vruntime);
                if target_cpu != crate::percpu::cpu_id() {
                    crate::apic::send_ipi(target_cpu as u8);
                }
                return;
            }
        }
    }
}

pub fn init() {
    for table in &SIGNAL_TABLES { table.lock().clear(); }
}

// -----------------------------------------------------------------------
// 鍗曞厓鍥炲綊娴嬭瘯 (cargo test 鈥?hosted environment only)
// -----------------------------------------------------------------------
#[cfg(test)]
mod tests {
    use super::*;

    fn reset() { for table in &SIGNAL_TABLES { table.lock().clear(); } }

    #[test]
    fn signal_create_unique_ids() {
        reset();
        let a = signal_create().unwrap();
        let b = signal_create().unwrap();
        assert_ne!(a, b);
    }

    #[test]
    fn signal_post_increments_count() {
        reset();
        let id = signal_create().unwrap();
        assert_eq!(signal_count(id), 0);
        assert!(signal_post(id));
        assert_eq!(signal_count(id), 1);
        assert!(signal_post(id));
        assert_eq!(signal_count(id), 2);
    }

    #[test]
    fn signal_trywait_decrements() {
        reset();
        let id = signal_create().unwrap();
        signal_post(id);
        signal_post(id);
        assert!(signal_trywait(id).is_ok());
        assert_eq!(signal_count(id), 1);
        assert!(signal_trywait(id).is_ok());
        assert_eq!(signal_count(id), 0);
    }

    #[test]
    fn signal_trywait_eagain_on_zero() {
        reset();
        let id = signal_create().unwrap();
        assert_eq!(signal_trywait(id), Err(-11i32)); // EAGAIN
    }

    #[test]
    fn signal_addref_keeps_alive_after_close() {
        reset();
        let id = signal_create().unwrap();
        signal_addref(id);      // refs = 2
        signal_close(id);       // refs = 1 鈥?should not free
        assert_eq!(signal_count(id), 0); // still exists
        signal_close(id);       // refs = 0 鈥?now freed
        // Posting to freed id should be silent no-op.
        assert!(!signal_post(id));
    }

    #[test]
    fn signal_slot_reuse_after_close() {
        reset();
        let id1 = signal_create().unwrap();
        signal_close(id1);
        let id2 = signal_create().unwrap();
        // Slot recycled 鈥?id may match or differ; either is valid.
        // Key property: new signal starts at count 0.
        assert_eq!(signal_count(id2), 0);
    }

    #[test]
    fn signal_create_with_init_count() {
        reset();
        let id = signal_create_with_count(5).unwrap();
        assert_eq!(signal_count(id), 5);
        assert!(signal_trywait(id).is_ok());
        assert_eq!(signal_count(id), 4);
    }
}
