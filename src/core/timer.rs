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
// 并发模型（存量修复）：
//   堆由自旋锁保护（此前仅靠「关中断」——那是单核假设：add 在任意核的
//   用户线程调用（nanosleep/svc_wait），pop_due 在 BSP tick 上下文调用，
//   SMP 下并发操作同一 Vec 会损坏堆结构）。锁内只做堆操作，唤醒回调在
//   锁外。进程表锁（level 2）内调 add 合法（锁序 2→3，timer 属 level 3）。

use alloc::vec::Vec;
use crate::sync::SpinLock;

/// 定时器堆静态包装（SpinLock 保护，SMP 安全）。
static HEAP: SpinLock<TimerHeap> = SpinLock::new(TimerHeap::new());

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

/// 注册一个 tick 级 deadline 定时器。同一 (pid, tid) 允许多个条目，
/// 到期唤醒是幂等的（wake 只处理 Blocked 线程），重复 add 无害。
pub fn add(deadline: u64, pid: u32, tid: u32) {
    HEAP.lock().push(TimerEntry { deadline, pid, tid });
}

/// 弹出最早到期（deadline <= now）的条目；无则 None。
/// 每次调用 O(log n)，无堆分配；tick() 循环调用直到 None。
pub fn pop_due(now: u64) -> Option<TimerEntry> {
    let mut heap = HEAP.lock();
    match heap.peek_deadline() {
        Some(d) if d <= now => heap.pop_min(),
        _ => None,
    }
}

/// 撤销某线程的全部未到期定时器（svc_wait 在锁外二次检查发现请求已完成
/// 时调用：撤销定时器、避免 1-tick 后误唤醒/双入队）。
pub fn cancel_for(pid: u32, tid: u32) {
    HEAP.lock().items.retain(|e| !(e.pid == pid && e.tid == tid));
}
