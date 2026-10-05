// src/core/sync/gate.rs — 阻塞门(全局串行化,等待者睡眠不烧 CPU)
//
// 与 SpinLock 区别:获取失败的线程阻塞让出而不是自旋。适用"临界区内
// 含阻塞等待"的串行化场景(MSC BOT 命令序列、blkcache 物理 I/O 门):
// 持有者睡眠等 I/O 时,等待者也睡眠,IRQ/tick 正常运行。
//
// **仅限进程上下文**:IRQ 处理器中不得获取(不能从中断阻塞);IRQ 中
// 需要读取被门保护的数据时,由门内数据自己的轻量锁(SpinLock)兜底。
//
// 唤醒语义:释放时唤醒全部登记的等待者(数量小,惊群无害),各等待者
// 重查门;登记后到标记 Blocked 之间的释放竞争由 5 tick 兜底定时器回收。

use crate::sync::spinlock::SpinLock;
use alloc::vec::Vec;

pub struct BlockGate {
    state: SpinLock<(bool, Vec<(u32, u32)>)>,
}

impl BlockGate {
    pub const fn new() -> Self {
        BlockGate { state: SpinLock::new((false, Vec::new())) }
    }

    /// 获取门(阻塞;重入自死锁——调用方不得嵌套获取同一把门)。
    pub fn acquire(&self) {
        let me = (crate::sched::current_pid(), crate::sched::current_tid());
        loop {
            {
                let mut s = self.state.lock();
                if !s.0 {
                    s.0 = true;
                    return;
                }
                if !s.1.contains(&me) {
                    s.1.push(me);
                }
            }
            crate::sched::block_current_ticks(crate::time::ticks().saturating_add(5));
        }
    }

    /// 释放门并唤醒全部等待者。
    pub fn release(&self) {
        let waiters = {
            let mut s = self.state.lock();
            s.0 = false;
            core::mem::take(&mut s.1)
        };
        for (pid, tid) in waiters {
            crate::timer::cancel_for(pid, tid);
            crate::sched::wake_thread(pid, tid);
        }
    }
}
