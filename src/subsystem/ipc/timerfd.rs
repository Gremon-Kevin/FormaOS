// src/subsystem/ipc/timerfd.rs ??内 ??timerfd：定时器文件描述符（P2 事件循环基座） ?//
// 语义（Linux timerfd 兼容子集，POSIX 兼容层之上） ?//   - timerfd_create(clockid, flags)：仅支持 CLOCK_MONOTONIC；TFD_TIMER_ABSTIME ??//     settime ??flags 上解释。返回一??fd，read 返回已到期次数（u64） ??//   - timerfd_settime(fd, flags, new, old)：new = {it_interval, it_value}（纳秒）??//     it_value==0 ??disarm；flags ??0 = TFD_TIMER_ABSTIME（绝对单调截止点） ?//   - timerfd_gettime(fd, curr)：返 ?{interval, remaining}??//   - read(fd)：消费并返 ??expirations；未到期时阻塞（sleep_until 协议） ?//
// 到期驱动（关键设计，避免 IRQ 上下文锁嵌套）：
//   timerfd 不注册自己 ??IRQ 回调，也不让 tick_ap 触碰本表。read/poll 等待线程??//   未到期时走通 ??sleep_until 协议：置 sleep_until=next_deadline + Blocked ??//   timer::add(deadline, pid, tid)， ??tick_ap 的既有弹出逻辑唤醒（sleep_until!=0
//   才唤醒，天然精确）。唤醒后线程回 ??read 循环，调??timerfd_check_and_take 重 ??
//   判定——若已 ??next_deadline 则累 ?expirations 并（周期模式）重排下一??deadline??//   因此所有状态修改都发生在主线程（syscall 上下文），tick_ap 只负责唤醒线程，
//   ??timer ??tick_ap 零耦合，无 IRQ ??SpinLock 死锁风险??//
// 并发模型：本表 ??irq_save_cli 保护（与 timer.rs 相同）。单核下关中断即原子??// 多核 ?timerfd 状态只由持有者进程自身的线程修改，跨核无共享写（tick_ap 不碰本表） ?
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use crate::ipc_port;

pub const TFD_TIMER_ABSTIME: u32 = 0x0001;
/// 绝对单调截止点标志（settime flags ??0） ??

pub const TIMERFD_ERR_INVAL: i32 = -22;   // EINVAL
/// 内 ??errno 为负值约定（ ?syscall.rs errno 常量一致）??
pub const TIMERFD_ERR_BADF: i32 = -9;     // EBADF
pub const TIMERFD_ERR_NOMEM: i32 = -12;   // ENOMEM
pub const TIMERFD_ERR_OVERFLOW: i32 = -75; // EOVERFLOW

/// 每个 timerfd 的 evt_port 状态：到期后向该 port 发消息，唤醒 poll/read 等待者。
pub struct TimerFdEntry {
    /// 槽位占用（sleep_until 唤醒路径用）。
    pub used: bool,
    pub owner_pid: u32,
    pub clock: u32,          // 1 = CLOCK_MONOTONIC
    pub interval_ns: u64,    // 周期；0 = one-shot，否则 disarm 后按间隔重臂
    pub next_deadline: u64,  // 绝对截止；0 = 未 armed
    pub expirations: u64,    // 累计到期次数
    pub evt_port: u32,       // stream port：到期后向该端口发消息（唤醒 poll/read）
}
const EMPTY: TimerFdEntry = TimerFdEntry {
    used: false,
    owner_pid: 0,
    clock: 0,
    interval_ns: 0,
    next_deadline: 0,
    expirations: 0,
    evt_port: 0,
};

/// Unsafe-cell 包装：IRQ 关闭期间（irq_save_cli）可安全访问，等价 Linux timerfd 的锁语义。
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

static TIMERFDS: SyncCell<Vec<TimerFdEntry>> = SyncCell::new(Vec::new());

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

/// 返 ??used 槽位的裸指针；无效槽返 ??null。所有调用点都在 irq_save_cli
fn entry_ptr(idx: usize) -> *mut TimerFdEntry {
/// 临界区内，指针短暂使用后即失效于临界区外，无别名风险 ?
    unsafe {
        let v = &mut *TIMERFDS.get();
        match v.get_mut(idx) {
            Some(e) if e.used => e as *mut TimerFdEntry,
            _ => core::ptr::null_mut(),
        }
    }
}

pub fn timerfd_create(owner: u32, clock: u32, flags: u32) -> Result<usize, i32> {
/// 创 ??timerfd。clock 仅支 ?CLOCK_MONOTONIC(1)；返回表索引（ ??fd） ??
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
    let flags_save = irq_save_cli();
    let idx = unsafe {
        let v = &mut *TIMERFDS.get();
        if let Some(i) = v.iter().position(|e| !e.used) {
            v[i] = TimerFdEntry {
                used: true,
                owner_pid: owner,
                clock,
                interval_ns: 0,
                next_deadline: 0,
                expirations: 0,
                evt_port: port,
            };
            i
        } else {
            v.push(TimerFdEntry {
                used: true,
                owner_pid: owner,
                clock,
                interval_ns: 0,
                next_deadline: 0,
                expirations: 0,
                evt_port: port,
            });
            v.len() - 1
        }
    };
    irq_restore(flags_save);
    Ok(idx)
}

/// settime：arm/disarm。flags 含 TFD_TIMER_ABSTIME 时 value_ns 为绝对时间，否则相对 now。
/// 返回 {interval, remaining}；remaining 为剩余时间，未 armed 时为 0。
pub fn timerfd_arm(idx: usize, flags: u32, interval_ns: u64, value_ns: u64, now: u64)
    -> Result<(u64, u64), i32> {
    let f = irq_save_cli();
    let r = unsafe {
        let p = entry_ptr(idx);
        if p.is_null() {
            Err(TIMERFD_ERR_BADF)
        } else {
            let e = &mut *p;
            let old = (e.interval_ns, e.remaining_locked(now));
            if value_ns == 0 {
                // disarm：清周期与截止点；已累积 ?expirations 保留（Linux 语义 ?                // disarm ??read 仍返回历史到期次数，随后阻塞） ?
e.interval_ns = 0;
                e.next_deadline = 0;
            } else {
                let deadline = if flags & TFD_TIMER_ABSTIME != 0 {
                    value_ns
                } else {
                    now.saturating_add(value_ns)
                };
                e.interval_ns = interval_ns;
                e.next_deadline = deadline;
                }
                e.expirations = 0; // 重 ??arming 清空历史计数（Linux 行为 ?
            Ok(old)
        }
    };
    irq_restore(f);
    r
}

pub fn timerfd_get(idx: usize, now: u64) -> Result<(u64, u64), i32> {
/// gettime：返 ?{interval, remaining}。先做一次到期结算，保 ??remaining>=0??
    let f = irq_save_cli();
    let r = unsafe {
        let p = entry_ptr(idx);
        if p.is_null() {
            Err(TIMERFD_ERR_BADF)
        } else {
            let e = &mut *p;
            e.settle_locked(now);
            Ok((e.interval_ns, e.remaining_locked(now)))
        }
    };
    irq_restore(f);
    r
}

pub fn timerfd_check_and_take(idx: usize, now: u64) -> Result<u64, i32> {
/// 检查并消费到期次数（read 用）。若已 ??next_deadline 则累加一次并重 ??停止 ?/// 返回可消费 ??expirations（可 ?0，表示尚未到期）。调用方??0 时 ??sleep_until??
    let f = irq_save_cli();
    let r = unsafe {
        let p = entry_ptr(idx);
        if p.is_null() {
            Err(TIMERFD_ERR_BADF)
        } else {
            let e = &mut *p;
            e.settle_locked(now);
            let n = e.expirations;
            e.expirations = 0;
            Ok(n)
        }
    };
    irq_restore(f);
    r
}

pub fn timerfd_readable(idx: usize, now: u64) -> bool {
/// 仅检查是否可读（poll 用）：返??0/1，不消费??
    let f = irq_save_cli();
    let r = unsafe {
        let p = entry_ptr(idx);
        if p.is_null() {
            false
        } else {
            let e = &mut *p;
            e.settle_locked(now);
            e.expirations > 0
        }
    };
    irq_restore(f);
    r
}

pub fn timerfd_deadline(idx: usize) -> Result<u64, i32> {
/// 当 ??armed ??next_deadline（read 阻塞注册用） ? = ??armed??
    let f = irq_save_cli();
    let r = unsafe {
        let p = entry_ptr(idx);
        if p.is_null() {
            Err(TIMERFD_ERR_BADF)
        } else {
            Ok((&*p).next_deadline)
        }
    };
    irq_restore(f);
    r
}

pub fn timerfd_close(idx: usize) {
/// 关闭：释 ?port，槽位置空。等待中的线程由各自已注册 ??timer 条目到期唤醒 ?/// 唤醒 ?read 路径发现 fd 已关闭返??EBADF??
    let f = irq_save_cli();
    unsafe {
        let v = &mut *TIMERFDS.get();
        if let Some(e) = v.get_mut(idx) {
            if e.used {
                ipc_port::port_close_recv(e.evt_port);
                ipc_port::port_close_send(e.evt_port);
                *e = EMPTY;
            }
        }
    }
    irq_restore(f);
}

pub fn timerfd_valid(idx: usize) -> bool {
/// 槽位是否有效（fd 校验辅助） ??
    let f = irq_save_cli();
    let ok = unsafe { TIMERFDS.get().as_ref().unwrap().get(idx).map_or(false, |e| e.used) };
    irq_restore(f);
    ok
}

impl TimerFdEntry {
    fn settle_locked(&mut self, now: u64) {
    /// 到期结算： ??now >= next_deadline，累 ?expirations 并 ??interval 重排 ?disarm??    /// 仅主线程（syscall 上下文）调用，irq_save_cli 保护 ?
        if self.next_deadline == 0 || now < self.next_deadline {
            return;
        }
        self.expirations += 1;
        if self.interval_ns > 0 {
            let step = self.interval_ns;
            // 周期模式：按整数倍周期对齐 ??now 之后的下一个截止点，避免漂移 ??
            let base = self.next_deadline;
            let elapsed = now.saturating_sub(base);
            let periods = elapsed / step + 1;
            self.next_deadline = base.saturating_add(step.saturating_mul(periods));
        } else {
            self.next_deadline = 0;
            // one-shot：到期即停止 ?
        }
    }

    fn remaining_locked(&self, now: u64) -> u64 {
    /// 剩余纳秒（单调）； ??armed 返 ??0??
        if self.next_deadline == 0 {
            0
        } else {
            self.next_deadline.saturating_sub(now)
        }
    }
}
