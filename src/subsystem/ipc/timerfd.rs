// src/subsystem/ipc/timerfd.rs：timerfd 定时器文件描述符（P2 事件循环基础）。
// 语义（Linux timerfd 兼容子集，POSIX 兼容层之上）：
//   - timerfd_create(clockid, flags)：仅支持 CLOCK_MONOTONIC；TFD_TIMER_ABSTIME 在
//     settime 的 flags 上解释。返回一个 fd，read 返回已到期次数（u64）。
//   - timerfd_settime(fd, flags, new, old)：new = {it_interval, it_value}（纳秒）；
//     it_value==0 即 disarm；flags 非 0 = TFD_TIMER_ABSTIME（绝对单调截止点）。
//   - timerfd_gettime(fd, curr)：返回 {interval, remaining}。
//   - read(fd)：消费并返回 expirations；未到期时阻塞（sleep_until 协议）。
//
// 到期驱动（关键设计，避免 IRQ 上下文锁嵌套）：
//   timerfd 不注册自己的 IRQ 回调，也不让 tick_ap 触碰本表。read/poll 等待线程
//   未到期时走通用 sleep_until 协议：置 sleep_until=next_deadline + Blocked +
//   timer::add(deadline, pid, tid)，由 tick_ap 的既有弹出逻辑唤醒（sleep_until!=0
//   才唤醒，天然精确）。唤醒后线程回到 read 循环，调用 timerfd_check_and_take 重新
//   判定——若已过 next_deadline 则累计 expirations 并（周期模式）重排下一轮 deadline。
//   因此所有状态修改都发生在主线程（syscall 上下文），tick_ap 只负责唤醒线程，
//   与 timer/tick_ap 零耦合，无 IRQ 内 SpinLock 死锁风险。
//
// 并发模型（存量修复）：
//   本表由 SpinLock 保护。此前仅靠 irq_save_cli（关中断）——那是单核假设：
//   TIMERFDS 是全局表，任意核上的 timerfd_create 都会 push 触发 Vec realloc，
//   与另一核持裸指针访问的条目并发 → UAF。锁内只做表/条目操作；port close
//   在锁内调用（锁序 timerfd → port，port 侧从不反向取 timerfd 锁，无反转）。
//
// 引用计数（存量修复）：
//   槽位带 refs 计数。此前 cap_dup 对 TimerFd 不计数而 cap_close 直接销毁
//   槽位——fork 的子进程退出会把父进程的 timer 一并销毁（slot ABA：之后
//   timerfd_create 复用槽位，父进程的 cap 指向陌生人的 timer）。
use alloc::vec::Vec;
use crate::ipc_port;
use crate::sync::SpinLock;

pub const TFD_TIMER_ABSTIME: u32 = 0x0001;
/// 绝对单调截止点标志（settime flags 非 0）。

pub const TIMERFD_ERR_INVAL: i32 = -22;   // EINVAL
/// 内核 errno 为负值约定（与 syscall.rs errno 常量一致）。
pub const TIMERFD_ERR_BADF: i32 = -9;     // EBADF
pub const TIMERFD_ERR_NOMEM: i32 = -12;   // ENOMEM
pub const TIMERFD_ERR_OVERFLOW: i32 = -75; // EOVERFLOW

/// 每个 timerfd 的 evt_port 状态：到期后向该 port 发消息，唤醒 poll/read 等待者。
pub struct TimerFdEntry {
    /// 槽位占用（sleep_until 唤醒路径用）。
    pub used: bool,
    /// 引用计数：每个持有该 timerfd 的 cap 计 1（create 计 1，cap_dup addref）。
    pub refs: u32,
    pub owner_pid: u32,
    pub clock: u32,          // 1 = CLOCK_MONOTONIC
    pub interval_ns: u64,    // 周期；0 = one-shot，否则 disarm 后按间隔重臂
    pub next_deadline: u64,  // 绝对截止；0 = 未 armed
    pub expirations: u64,    // 累计到期次数
    pub evt_port: u32,       // stream port：到期后向该端口发消息（唤醒 poll/read）
}
const EMPTY: TimerFdEntry = TimerFdEntry {
    used: false,
    refs: 0,
    owner_pid: 0,
    clock: 0,
    interval_ns: 0,
    next_deadline: 0,
    expirations: 0,
    evt_port: 0,
};

static TIMERFDS: SpinLock<Vec<TimerFdEntry>> = SpinLock::new(Vec::new());

pub fn timerfd_create(owner: u32, clock: u32, flags: u32) -> Result<usize, i32> {
    /// 创建 timerfd。clock 仅支持 CLOCK_MONOTONIC(1)；返回表索引（即 fd）。
    if clock != 1 {
        return Err(TIMERFD_ERR_INVAL);
    }
    if flags & !TFD_TIMER_ABSTIME != 0 {
        return Err(TIMERFD_ERR_INVAL);
    }
    let port = ipc_port::port_create_with_class(ipc_port::RtClass::Control)
        .ok_or(TIMERFD_ERR_NOMEM)?;
    if ipc_port::port_setopt(port, ipc_port::PORT_OPT_STREAM).is_err() {
        ipc_port::port_close_recv(port);
        ipc_port::port_close_send(port);
        return Err(TIMERFD_ERR_INVAL);
    }
    let mut v = TIMERFDS.lock();
    let entry = TimerFdEntry {
        used: true,
        refs: 1,
        owner_pid: owner,
        clock,
        interval_ns: 0,
        next_deadline: 0,
        expirations: 0,
        evt_port: port,
    };
    let idx = if let Some(i) = v.iter().position(|e| !e.used) {
        v[i] = entry;
        i
    } else {
        v.push(entry);
        v.len() - 1
    };
    Ok(idx)
}

/// cap_dup 路径：引用计数 +1。
pub fn timerfd_addref(idx: usize) {
    let mut v = TIMERFDS.lock();
    if let Some(e) = v.get_mut(idx) {
        if e.used {
            e.refs = e.refs.saturating_add(1);
        }
    }
}

/// settime：arm/disarm。flags 含 TFD_TIMER_ABSTIME 时 value_ns 为绝对时间，否则相对 now。
/// 返回 {interval, remaining}；remaining 为剩余时间，未 armed 时为 0。
///
/// H-60：截止点提前（或 disarm）时，已在 read 中阻塞的线程注册的 sleep_until
/// 仍是旧截止点，必须主动唤醒让它们重新判定/按新截止点重睡。唤醒在
/// TIMERFDS 表锁之外进行（表锁 -> 进程表 属于反序锁）。
pub fn timerfd_arm(idx: usize, flags: u32, interval_ns: u64, value_ns: u64, now: u64)
    -> Result<(u64, u64), i32> {
    let (old, wake_deadline) = {
        let mut v = TIMERFDS.lock();
        let e = match v.get_mut(idx) {
            Some(e) if e.used => e,
            _ => return Err(TIMERFD_ERR_BADF),
        };
        let old = (e.interval_ns, e.remaining_locked(now));
        let old_deadline = e.next_deadline;
        let mut wake = 0u64;
        if value_ns == 0 {
            // disarm：清周期与截止点；已累积的 expirations 保留（Linux 语义：
            // disarm 后 read 仍返回历史到期次数，随后阻塞）。
            e.interval_ns = 0;
            e.next_deadline = 0;
            // 阻塞读者需要醒来观察 disarm（否则要等旧截止点才返回）。
            wake = old_deadline;
        } else {
            let deadline = if flags & TFD_TIMER_ABSTIME != 0 {
                value_ns
            } else {
                now.saturating_add(value_ns)
            };
            e.interval_ns = interval_ns;
            e.next_deadline = deadline;
            // 只有更早的截止点才需要提前唤醒；更晚时旧睡眠到点会自行重睡。
            if old_deadline != 0 && deadline < old_deadline {
                wake = old_deadline;
            }
            // H-59：非 disarm 的重臂才清历史计数（与上面的 disarm 注释一致）。
            e.expirations = 0;
        }
        (old, wake)
    };
    if wake_deadline != 0 {
        timerfd_wake_sleepers(wake_deadline);
    }
    Ok(old)
}

/// 唤醒 sleep_until == `deadline` 的阻塞线程（timerfd read 的等待者）。
/// 这些线程被提前唤醒后会重新检查 timerfd 状态并按新截止点重睡。
/// 公开给 syscall 层备用：sys_time 若自行缓存旧 deadline 可直接调用。
pub fn timerfd_wake_sleepers(deadline: u64) {
    if deadline == 0 {
        return;
    }
    let mut targets = alloc::vec::Vec::new();
    {
        let procs = crate::process::table_locked();
        for p in procs.iter() {
            for t in p.threads.iter() {
                if t.state == crate::process::ThreadState::Blocked && t.sleep_until == deadline {
                    targets.push((p.pid, t.tid));
                }
            }
        }
    }
    for (pid, tid) in targets {
        // 先撤定时器堆里的旧条目：否则旧截止点会把线程从下一次睡眠中
        // 提前叫醒（陈旧的 (pid,tid) 条目无法区分代际）。
        crate::timer::cancel_for(pid, tid);
        crate::sched::wake_thread(pid, tid);
    }
}

pub fn timerfd_get(idx: usize, now: u64) -> Result<(u64, u64), i32> {
    /// gettime：返回 {interval, remaining}。先做一次到期结算，保证 remaining>=0。
    let mut v = TIMERFDS.lock();
    let e = match v.get_mut(idx) {
        Some(e) if e.used => e,
        _ => return Err(TIMERFD_ERR_BADF),
    };
    e.settle_locked(now);
    Ok((e.interval_ns, e.remaining_locked(now)))
}

pub fn timerfd_check_and_take(idx: usize, now: u64) -> Result<u64, i32> {
    /// 检查并消费到期次数（read 用）。若已过 next_deadline 则累加一次并重排。
    /// 返回可消费的 expirations（可为 0，表示尚未到期）。调用方为 0 时挂 sleep_until。
    let mut v = TIMERFDS.lock();
    let e = match v.get_mut(idx) {
        Some(e) if e.used => e,
        _ => return Err(TIMERFD_ERR_BADF),
    };
    e.settle_locked(now);
    let n = e.expirations;
    e.expirations = 0;
    Ok(n)
}

pub fn timerfd_readable(idx: usize, now: u64) -> bool {
    /// 仅检查是否可读（poll 用）：返回 0/1，不消费。
    let mut v = TIMERFDS.lock();
    match v.get_mut(idx) {
        Some(e) if e.used => {
            e.settle_locked(now);
            e.expirations > 0
        }
        _ => false,
    }
}

pub fn timerfd_deadline(idx: usize) -> Result<u64, i32> {
    /// 当前 armed 的 next_deadline（read 阻塞注册用）。0 = 未 armed。
    /// 注意：sys_read 侧对 0（disarm）目前直接返回 0（EOF 语义），Linux 则
    /// 应阻塞到重新 arm；该行为由 syscall 层决定，timerfd 侧只暴露此状态。
    let v = TIMERFDS.lock();
    match v.get(idx) {
        Some(e) if e.used => Ok(e.next_deadline),
        _ => Err(TIMERFD_ERR_BADF),
    }
}

pub fn timerfd_close(idx: usize) {
    /// 关闭：引用计数 -1，归零时释放 port、槽位置空。等待中的线程由各自
    /// 已注册的 timer 条目到期唤醒；唤醒后 read 路径发现 fd 已关闭返回 EBADF。
    let port = {
        let mut v = TIMERFDS.lock();
        match v.get_mut(idx) {
            Some(e) if e.used => {
                if e.refs > 1 {
                    e.refs -= 1;
                    None
                } else {
                    let p = e.evt_port;
                    *e = EMPTY;
                    Some(p)
                }
            }
            _ => None,
        }
    };
    // port close 在表锁外做（持 timerfd 锁调 port 锁仅在有槽位释放时发生，
    // 锁序 timerfd → port 无反转；放锁外进一步缩小临界区）。
    if let Some(p) = port {
        ipc_port::port_close_recv(p);
        ipc_port::port_close_send(p);
    }
}

pub fn timerfd_valid(idx: usize) -> bool {
    /// 槽位是否有效（fd 校验辅助）。
    let v = TIMERFDS.lock();
    v.get(idx).map_or(false, |e| e.used)
}

impl TimerFdEntry {
    fn settle_locked(&mut self, now: u64) {
        /// 到期结算：若 now >= next_deadline，累加 expirations 并按 interval 重排（或 disarm）。
        /// H-58：周期模式必须累加**错过的完整周期数**（periods），只 +1 会
        /// 丢掉两次 read 之间错过的到期（Linux read 返回自上次读取以来的次数）。
        if self.next_deadline == 0 || now < self.next_deadline {
            return;
        }
        if self.interval_ns > 0 {
            let step = self.interval_ns;
            // 周期模式：按整数倍周期对齐到 now 之后的下一个截止点，避免漂移。
            let base = self.next_deadline;
            let elapsed = now.saturating_sub(base);
            let periods = elapsed / step + 1;
            self.expirations = self.expirations.saturating_add(periods);
            self.next_deadline = base.saturating_add(step.saturating_mul(periods));
        } else {
            self.expirations = self.expirations.saturating_add(1);
            self.next_deadline = 0;
            // one-shot：到期即停止。
        }
    }

    fn remaining_locked(&self, now: u64) -> u64 {
        /// 剩余纳秒（单调）；未 armed 返回 0。
        if self.next_deadline == 0 {
            0
        } else {
            self.next_deadline.saturating_sub(now)
        }
    }
}
