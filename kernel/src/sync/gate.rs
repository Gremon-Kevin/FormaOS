// kernel/src/sync/gate.rs — 阻塞门(全局串行化,等待者睡眠不烧 CPU)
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
    /// 当前持有者（pid<<32 | tid），0 = 无。仅用于卡死取证。
    owner: core::sync::atomic::AtomicU64,
}

impl BlockGate {
    pub const fn new() -> Self {
        BlockGate {
            state: SpinLock::new((false, Vec::new())),
            owner: core::sync::atomic::AtomicU64::new(0),
        }
    }

    /// 取证：当前持有者（pid<<32 | tid），0 = 空闲。
    pub fn owner(&self) -> u64 {
        self.owner.load(core::sync::atomic::Ordering::Relaxed)
    }

    /// 获取门(阻塞;重入自死锁——调用方不得嵌套获取同一把门)。
    pub fn acquire(&self) {
        if crate::sync::lockdep::in_irq() {
            crate::sync::lockdep::report_blocking_in_irq(
                crate::percpu::cpu_id(),
                self as *const Self as u64,
                "BlockGate::acquire",
            );
        }
        let me = (crate::sched::current_pid(), crate::sched::current_tid());
        let mut spins = 0u32;
        loop {
            {
                let mut s = self.state.lock();
                if !s.0 {
                    s.0 = true;
                    self.owner.store(
                        ((me.0 as u64) << 32) | me.1 as u64,
                        core::sync::atomic::Ordering::Relaxed,
                    );
                    return;
                }
                if !s.1.contains(&me) {
                    s.1.push(me);
                }
            }
            spins += 1;
            if spins == 100 {
                // 等门约 1s：定点取证（前 3 次，无周期性输出）。
                crate::prof::stuck_gate_report(self.owner());
            }
            if spins < 2000 {
                // 前 2000 轮现场让出：yield_current 会真正切到下一个就绪线程
                // （队列空则 hlt 等中断），持有者因此能推进并释放。
                //
                // 这里**不能**用 block_current_ticks：它只置 need_resched +
                // 设 sleep_until，真正的线程切换要等 trap 出口，而本循环在
                // ring 0 里不返回 → 原地空转、每轮重臂定时器。现场取证：
                // shell 卡在 exec 的块层 I/O 门上时 st=Blocked、kind=2、
                // sleep_until 恒为个位数毫秒、之后 300s 零系统调用——命令
                // 已回显但永不执行、提示符不回。
                crate::sched::yield_current();
            } else {
                // 兜底：门被长期占用（持有者已崩/被换出）时退回定时睡眠，
                // 让 tick 兜底把我们捞回来，而不是永久自旋。
                crate::sched::block_current_ticks(crate::time::ticks().saturating_add(5));
                spins = 0;
            }
        }
    }

    /// 释放门并唤醒全部等待者。
    pub fn release(&self) {
        let waiters = {
            let mut s = self.state.lock();
            s.0 = false;
            self.owner.store(0, core::sync::atomic::Ordering::Relaxed);
            core::mem::take(&mut s.1)
        };
        for (pid, tid) in waiters {
            crate::timer::cancel_for(pid, tid);
            crate::sched::wake_thread(pid, tid);
        }
    }
}
