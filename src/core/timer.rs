// src/core/timer.rs — 内核定时器堆（hrtimer：纳秒 deadline 的睡眠/超时基座）
//
// 动机（FormaOS 基础设施硬化）：
//   此前 sys_nanosleep 是「置 Blocked 后忙等 spin_loop」——睡眠线程占着
//   整核烧 CPU；且 tick() 唤醒靠全进程表 O(N) 扫描。本模块引入二叉最小
//   堆（按 deadline ns 升序），定时器到期只需 pop 到期项，唤醒 O(log n)。
//
// 精度说明（P6 起）：
//   deadline 单位为「单调纳秒」（time::now_ns()，TSC 校准后）。调度器在
//   APIC one-shot 到期时按 peek_next() 重臂，实现 tickless：没有定时器/时间片
//   事件时核进入空闲睡眠，不再有固定 100Hz 空转。早期（TSC 未校准）回退
//   PIT tick 估算，语义不变。
//
// 并发模型：
//   与 dmesg 相同：单核下「关中断」保护堆（到期处理在 IRQ0/APIC 上下文调用
//   pop_due，IF 已关，嵌套安全）。主线程在进程表锁（level 2）内调 add，
//   锁序 2→3（timer 属 level 3 内存/定时域）合法。

use core::cell::UnsafeCell;
use alloc::vec::Vec;

/// Unsafe-cell 静态包装：单核下由「关中断」保证堆操作原子（见文件头）。
struct SyncCell<T>(UnsafeCell<T>);
unsafe impl<T> Sync for SyncCell<T> {}
impl<T> SyncCell<T> {
    const fn new(value: T) -> Self {
        Self(UnsafeCell::new(value))
    }
    fn get(&self) -> *mut T {
        self.0.get()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct TimerEntry {
    pub deadline: u64, // 绝对单调纳秒（time::now_ns() 域）
    pub pid: u32,
    pub tid: u32,
}

struct TimerHeap {
    items: Vec<TimerEntry>,
}

impl TimerHeap {
    const fn new() -> Self {
        TimerHeap { items: Vec::new() }
    }

    fn push(&mut self, entry: TimerEntry) {
        self.items.push(entry);
        let mut i = self.items.len() - 1;
        while i > 0 {
            let parent = (i - 1) / 2;
            if self.items[parent].deadline <= self.items[i].deadline {
                break;
            }
            self.items.swap(i, parent);
            i = parent;
        }
    }

    fn peek_deadline(&self) -> Option<u64> {
        self.items.first().map(|e| e.deadline)
    }

    fn pop_min(&mut self) -> Option<TimerEntry> {
        if self.items.is_empty() {
            return None;
        }
        let last = self.items.len() - 1;
        self.items.swap(0, last);
        let min = self.items.pop();
        let mut i = 0usize;
        loop {
            let l = i * 2 + 1;
            let r = l + 1;
            let mut smallest = i;
            if l < self.items.len() && self.items[l].deadline < self.items[smallest].deadline {
                smallest = l;
            }
            if r < self.items.len() && self.items[r].deadline < self.items[smallest].deadline {
                smallest = r;
            }
            if smallest == i {
                break;
            }
            self.items.swap(i, smallest);
            i = smallest;
        }
        min
    }
}

static HEAP: SyncCell<TimerHeap> = SyncCell::new(TimerHeap::new());

#[inline]
fn irq_save_cli() -> u64 {
    let flags: u64;
    unsafe {
        core::arch::asm!("pushfq", "pop {0}", "cli", out(reg) flags);
    }
    flags
}

#[inline]
fn irq_restore(flags: u64) {
    unsafe {
        core::arch::asm!("push {0}", "popfq", in(reg) flags);
    }
}

/// 注册一个 tick 级 deadline 定时器。同一 (pid, tid) 允许多个条目，
/// 到期唤醒是幂等的（wake 只处理 Blocked 线程），重复 add 无害。
pub fn add(deadline: u64, pid: u32, tid: u32) {
    let flags = irq_save_cli();
    unsafe {
        (*HEAP.get()).push(TimerEntry { deadline, pid, tid });
    }
    irq_restore(flags);
}

/// 堆中最早 deadline（绝对单调纳秒）；空堆返回 None。
/// tickless 重臂用：调度器取它和本核时间片截止的较近者换算 APIC count。
pub fn peek_next() -> Option<u64> {
    let flags = irq_save_cli();
    let d = unsafe { (*HEAP.get()).peek_deadline() };
    irq_restore(flags);
    d
}
/// 弹出最早到期（deadline <= now）的条目；无则 None。
/// 每次调用 O(log n)，无堆分配；tick() 循环调用直到 None。
pub fn pop_due(now: u64) -> Option<TimerEntry> {
    let flags = irq_save_cli();
    let due = unsafe {
        let heap = &mut *HEAP.get();
        match heap.peek_deadline() {
            Some(d) if d <= now => heap.pop_min(),
            _ => None,
        }
    };
    irq_restore(flags);
    due
}

/// 当前待决条目数（诊断用）。
pub fn pending() -> usize {
    let flags = irq_save_cli();
    let n = unsafe { (*HEAP.get()).items.len() };
    irq_restore(flags);
    n
}
