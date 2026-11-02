//! 每 CPU "当前持有的自旋锁" 登记表 —— 只用于死锁取证与自愈。
//!
//! 现场（0005 §12.11.8）：fork 完 login 后两个核都停在
//! `<SpinLock<Vec<Process>>>::lock` 的 `pause` 上 —— 都在*等*锁，却没有人
//! 在*放*锁。可能是自死锁（同核重入）、锁序反转，或者 `locked` 标志被
//! 停在 `hlt` 的核永久留下。
//!
//! 这里用无锁数组记录每核正在持有的锁地址（最多 4 把；内核里没有更深嵌套），
//! 让"等锁"的核能说出：谁拿着、它当时还睡着哪些锁、以及是否空闲在 hlt。

use core::sync::atomic::{AtomicU64, Ordering};

use crate::gdt::MAX_CPUS;

/// 每核 4 个槽；`MAX_CPUS` 个核。0 = 空。
pub static HELD: [AtomicU64; MAX_CPUS * 4] = [const { AtomicU64::new(0) }; MAX_CPUS * 4];

#[inline]
fn base(cpu: usize) -> usize {
    cpu * 4
}

/// 本核是否已经持有该锁（= 同核重入）。
#[inline]
pub fn has(cpu: usize, addr: u64) -> bool {
    if cpu >= MAX_CPUS {
        return false;
    }
    let b = base(cpu);
    (0..4).any(|i| HELD[b + i].load(Ordering::Relaxed) == addr)
}

/// 登记一把刚拿到的锁；槽满时静默丢弃（只影响取证精度）。
#[inline]
pub fn push(cpu: usize, addr: u64) {
    if cpu >= MAX_CPUS {
        return;
    }
    let b = base(cpu);
    for i in 0..4 {
        let slot = &HELD[b + i];
        if slot
            .compare_exchange(0, addr, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
        {
            return;
        }
        if slot.load(Ordering::Relaxed) == addr {
            return; // 重入时不要占两个槽
        }
    }
}

/// 释放时注销。
#[inline]
pub fn remove(cpu: usize, addr: u64) {
    if cpu >= MAX_CPUS {
        return;
    }
    let b = base(cpu);
    for i in 0..4 {
        let slot = &HELD[b + i];
        if slot.load(Ordering::Relaxed) == addr {
            slot.store(0, Ordering::Relaxed);
            return;
        }
    }
}

/// 打印某核持有的锁列表（无锁串口）。
pub fn dump(cpu: usize, tag: &str) {
    if cpu >= MAX_CPUS {
        return;
    }
    let b = base(cpu);
    for i in 0..4 {
        let v = HELD[b + i].load(Ordering::Relaxed);
        if v != 0 {
            crate::idt::serial_raw_hex_line(tag, v);
        }
    }
}
