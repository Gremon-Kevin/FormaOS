//! 统一驱动框架：设备发现与生命周期登记 ?//!
//! 这 ??devmgr（设备管理器）的内核侧数据源。内核驱动在初始化时??//! [`driver_register`] 登记到全局设备表；用户态驱动服务（M4 迁移） ??
//! `SYS_DEVMGR_DRIVER_REGISTER` 注册到同一设备表（`kernel=false`）。devmgr 服 ??
//! ??`sys_devmgr_devlist` 枚举设备表，并轮询事件队列（M3）感知热插拔与状??//! 变化；心跳由内核记录，devmgr 轮询超时判定僵死??//!
//! 设备发现统一在内核（硬件枚举需特权：PCI 配置空间 / ACPI / 设备树）??//! 内核以设备表形式暴露枚举结果 ?? 起用户态驱动可在运行时注 ??注销 ?//! 设备表由 [`SpinLock`] 保护（boot 早 ??BSP 顺序注册与运行时并发注册并存） ?
use alloc::vec::Vec;
use crate::sync::spinlock::SpinLock;

pub mod hidmouse;
pub mod kbdout;
pub mod uartchan;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u32)]
/// 设备类别（内核 ABI：sys_devmgr_devlist 记录中的 u32 值）。
pub enum DeviceClass {
    /// 串口 console（boot / panic 日志，内核态极简路径）。
    Console = 0,
    /// PS/2 键盘。
    Keyboard = 1,
    /// 块设备（AHCI 根盘）。
    Block = 2,
    /// 显示（virtio_gpu）。
    Display = 3,
    /// 时钟源（PIT / RTC）。
    Timer = 4,
    /// 网络（预留）。
    Network = 5,
    /// 音频（预留）。
    Audio = 6,
    /// 终端（tty/pty，P5 管理）。
    Terminal = 7,
    /// USB HID 鼠标/定位设备（软件光标数据面，P5b）。
    Mouse = 8,
}

/// 驱动/设备生命周期状态（内核 ABI：记录中的 u32 值）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u32)]
pub enum DriverState {
    /// 已枚举（硬件发现，等待绑定）。
    Present = 0,
    /// 已绑定驱动。
    Bound = 1,
    /// 就绪（驱动完成初始化，可服务）。
    Ready = 2,
    /// 故障（心跳超时 / 异常）。
    Faulted = 3,
}

#[derive(Clone, Copy)]
/// 设备表记录（固定布局，与用户态 ABI 一致）。
/// `#[repr(C)]`：内核与 devmgr 用户态按 name/class/state/kernel/active/slot 的声明顺序
/// 手工序列化，禁止 Rust 字段重排。
#[repr(C)]
pub struct DriverEntry {
    pub name: [u8; 24],
    /// NUL 结尾名称（≤23 字 ??+ 1 ??NUL） ??
    pub class: DeviceClass,
    pub state: DriverState,
    pub kernel: bool,
    /// true = 内核态驱动；false = 用户态驱动服务（M4 迁移后出现）??
    pub active: bool,
    /// 槽位有效（已登记）。devlist 输出全部槽位，消费者以此跳过空槽 ?
    pub slot: u32,
}

impl DriverEntry {
    pub const fn empty() -> Self {
        DriverEntry { name: [0; 24], class: DeviceClass::Console, state: DriverState::Present, kernel: true, active: false, slot: 0 }
    }
}

#[derive(Clone, Copy)]
/// 设备事件（内 ?ABI：`sys_devmgr_events` 记录，固??24 字节） ?
#[repr(C)]
pub struct DevEvent {
    pub kind: u32,
    /// 0=Added(新增) 1=Removed(移除) 2=StateChanged 3=Faulted 事件。
    pub slot: u32,
    /// 设备表槽位 ?
    pub pid: u32,
    /// 关联进程 pid（内核态驱动为 0） ??
    pub ts: u64,
}

impl DevEvent {
    pub const fn empty() -> Self {
        DevEvent { kind: 0, slot: 0, pid: 0, ts: 0 }
    }
}

pub const EV_CAP: usize = 64;
/// 驱动事件回调。

#[derive(Clone, Copy)]
/// 设备表槽位内部状态（含心跳等运行态字段，不直接暴露给用户态）??
struct Slot {
    pub entry: DriverEntry,
    pub active: bool,
    /// 槽位有效（已登记） ??
    pub pid: u32,
    /// 注册进程 pid（用户态驱动；内核态为 0） ??
    pub hb_tick: u64,
    /// 该槽位由哪个 kmod slot 注册（0xFF = 用户态驱动）。
    pub owner_kmod: u8,
}

impl Slot {
    const fn empty() -> Self {
        Slot { entry: DriverEntry::empty(), active: false, pid: 0, hb_tick: 0, owner_kmod: 0xFF }
    }
}

static TABLE: SpinLock<TableInner> = SpinLock::new(TableInner {
/// 全局设备??+ 事件队列。boot 早 ??BSP 顺序注册即持锁（无竞争）??/// 运行时用户态驱动注??心 ??注销并发进入，由锁串行化 ?
    slots: Vec::new(),
    count: 0,
    ev_head: 0,
    ev_tail: 0,
    events: [DevEvent::empty(); EV_CAP],
});

struct TableInner {
    slots: Vec<Slot>,
    /// 动态设备表：按需扩容。槽位号稳定不复用——压缩会使持有 ??slot 漂移??
    count: usize,
    ev_head: usize,
    ev_tail: usize,
    events: [DevEvent; EV_CAP],
}

fn boot_ticks() -> u64 {
    crate::time::ticks_since_boot_start()
}

fn enqueue_locked(t: &mut TableInner, kind: u32, slot: u32, pid: u32) {
/// 向事件队列追加一条事件（锁内调用） ?
    let next = (t.ev_tail + 1) % EV_CAP;
    if next == t.ev_head {
        t.ev_head = (t.ev_head + 1) % EV_CAP;
        // 队列满：丢弃最旧一条 ??
    }
    t.events[t.ev_tail] = DevEvent { kind, slot, pid, ts: boot_ticks() };
    t.ev_tail = next;
}

/// 内核路径直接推一条设备事件（热插拔:卷登记/摘除等）。kind 语义同
/// DevEvent:0=Added 1=Removed 2=StateChanged 3=Faulted;slot=盘号/槽位。
/// 进程上下文调用(卷对账路径本就在 devmgr 的 SYS_VOL_SCAN 上下文)。
pub fn driver_push_event(kind: u32, slot: u32) {
    let mut t = TABLE.lock();
    enqueue_locked(&mut t, kind, slot, 0);
}

/// 登记一个内核态驱动。`name` 会被截断??23 字节。返回槽位（失败返 ??
pub fn driver_register(name: &[u8], class: DeviceClass) -> usize {
/// `usize::MAX`）。通常 ?boot 早期初始化路径调用，也可在运行时调用 ?/// 槽 ??= 第一个空闲槽（活跃槽不压缩、不移动，保持槽位号稳定） ?
    let mut t = TABLE.lock();
    let slot = match (0..t.slots.len()).find(|&i| !t.slots[i].active) {
        Some(i) => i,
        None => {
            t.slots.push(Slot::empty());
            t.slots.len() - 1
        }
    };
    let s = &mut t.slots[slot];
    let n = name.len().min(23);
    s.entry.name[..n].copy_from_slice(&name[..n]);
    s.entry.class = class;
    s.entry.state = DriverState::Present;
    s.entry.kernel = true;
    s.entry.active = true;
    s.entry.slot = slot as u32;
    s.active = true;
    s.pid = 0;
    s.owner_kmod = crate::kmod::current_loading_slot();
    s.hb_tick = boot_ticks();
    t.count += 1;
    enqueue_locked(&mut t, 0, slot as u32, 0);
    slot
}

pub fn driver_register_user(name: &[u8], class: u32) -> i32 {
    // 名称被设备策略占用时，只有该服务本体（进程名 + exe basename）可以
    // 登记，防止别处同名进程冒充；其余槽位只影响 devmgr 展示/心跳，
    // 不授予任何硬件能力（硬件走 DEVICE_CLAIM）。
    let pid = crate::sched::current_pid();
    let end = name.iter().position(|&c| c == 0).unwrap_or(name.len());
    if crate::device_owner::granted_to(&name[..end])
        && !crate::device_owner::identity_granted(pid)
    {
        return crate::syscall::EPERM;
    }
/// 用户态驱动注册（syscall 352）。`name` 截断 ?23 字节，`class` 直接透传??/// 返回槽位（i32，失败返回 ??errno）。槽??= 第一个空闲槽，稳定不复用漂移??
    let class = match class {
        0 => DeviceClass::Console,
        1 => DeviceClass::Keyboard,
        2 => DeviceClass::Block,
        3 => DeviceClass::Display,
        4 => DeviceClass::Timer,
        5 => DeviceClass::Network,
        6 => DeviceClass::Audio,
        7 => DeviceClass::Terminal,
        8 => DeviceClass::Mouse, // usbdrv 用户态定位设备(P5b 软件光标数据面)
        _ => return crate::syscall::EINVAL,
    };
    let pid = crate::sched::current_pid();
    let mut t = TABLE.lock();
    let slot = match (0..t.slots.len()).find(|&i| !t.slots[i].active) {
        Some(i) => i,
        None => {
            t.slots.push(Slot::empty());
            t.slots.len() - 1
        }
    };
    let s = &mut t.slots[slot];
    let n = name.len().min(23);
    s.entry.name[..n].copy_from_slice(&name[..n]);
    s.entry.class = class;
    s.entry.state = DriverState::Present;
    s.entry.kernel = false;
    s.entry.active = true;
    s.entry.slot = slot as u32;
    s.active = true;
    s.pid = pid;
    s.owner_kmod = 0xFF;
    s.hb_tick = boot_ticks();
    t.count += 1;
    enqueue_locked(&mut t, 0, slot as u32, pid);
    drop(t);
    // Phase C：驱动注册广播到 namespace watch（ns_id=0，what 区分来源）。
    crate::ipc_namespace::ns_notify_driver(
        abi::ipc::NS_EV_REGISTER, class as u32, &name[..name.len().min(23)],
    );
    slot as i32
}

// ---------------------------------------------------------------------------
// 用户态驱动 IRQ（向量 69；thread-wake 模式）
// ---------------------------------------------------------------------------

/// 内核只保留"机制"：把设备 IRQ 变成对驱动线程的唤醒。协议/寄存器语义
/// 属于 netdrv。单一向量避免与 AHCI/xHCI MSI 竞争 IDT 槽位。
static UIRQ_ARMED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
static UIRQ_OWNER: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static UIRQ_PENDING: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static UIRQ_WPID: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static UIRQ_WTID: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
/// 端口事件模式：本向量的事件投递到该端口（0 = 只做 thread-wake）。
static UIRQ_PORT: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

/// 认领向量。旧持有者进程已退出时自动回收（驱动被 kill 后重启仍能拿回 IRQ）。
pub fn user_irq_arm(pid: u32) -> bool {
    if UIRQ_ARMED.load(core::sync::atomic::Ordering::Acquire) {
        let owner = UIRQ_OWNER.load(core::sync::atomic::Ordering::Acquire);
        let alive = crate::process::table_locked().iter().any(|p| p.pid == owner);
        if owner != pid && !alive {
            user_irq_disarm();
        }
    }
    if UIRQ_ARMED
        .compare_exchange(false, true, core::sync::atomic::Ordering::AcqRel, core::sync::atomic::Ordering::Acquire)
        .is_err()
    {
        return UIRQ_OWNER.load(core::sync::atomic::Ordering::Acquire) == pid;
    }
    UIRQ_OWNER.store(pid, core::sync::atomic::Ordering::Release);
    UIRQ_PENDING.store(0, core::sync::atomic::Ordering::Release);
    true
}

/// 端口事件模式开关（唯一模式）。`port_id` 是驱动自建的接收端口。
pub fn user_irq_set_port(port_id: u32) {
    UIRQ_PORT.store(port_id, core::sync::atomic::Ordering::Release);
}

/// 当前认领者（0 = 无）与端口事件模式下的端口匹配；只在 `port_id` 匹配时
/// 唤醒端口等待者，避免别的端口的读等待被设备中断虚假唤醒。
pub fn user_irq_waits_on(port_id: u32, pid: u32) -> bool {
    UIRQ_OWNER.load(core::sync::atomic::Ordering::Acquire) == pid
        && UIRQ_PORT.load(core::sync::atomic::Ordering::Acquire) == port_id
}

/// 取走该端口的设备事件计数（0 = 无事件）。
/// 只在 `port_id` 匹配时消费，避免别的端口的读等待把事件吞掉。
pub fn user_irq_port_take(port_id: u32) -> u32 {
    if UIRQ_PORT.load(core::sync::atomic::Ordering::Acquire) != port_id {
        return 0;
    }
    UIRQ_PENDING.swap(0, core::sync::atomic::Ordering::AcqRel)
}

pub fn user_irq_disarm() {
    UIRQ_ARMED.store(false, core::sync::atomic::Ordering::Release);
    UIRQ_PORT.store(0, core::sync::atomic::Ordering::Release);
    UIRQ_OWNER.store(0, core::sync::atomic::Ordering::Release);
    UIRQ_WPID.store(0, core::sync::atomic::Ordering::Release);
    UIRQ_WTID.store(0, core::sync::atomic::Ordering::Release);
}

/// IRQ 上下文：只做原子记账 + irq-safe 唤醒，不取任何锁。
pub fn user_irq_dispatch() {
    UIRQ_PENDING.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    let pid = UIRQ_WPID.load(core::sync::atomic::Ordering::Acquire);
    if pid != 0 {
        let tid = UIRQ_WTID.load(core::sync::atomic::Ordering::Acquire);
        if tid != 0 {
            crate::sched::wake_thread_irq_safe(pid, tid);
        }
    }
}

pub fn user_irq_set_waiter(pid: u32, tid: u32) {
    UIRQ_WPID.store(pid, core::sync::atomic::Ordering::Release);
    UIRQ_WTID.store(tid, core::sync::atomic::Ordering::Release);
}

pub fn user_irq_clear_waiter() {
    UIRQ_WTID.store(0, core::sync::atomic::Ordering::Release);
    UIRQ_WPID.store(0, core::sync::atomic::Ordering::Release);
}

pub fn driver_unregister(slot: usize) -> i32 {
/// 用户态驱动注销（syscall 356）。仅允许注册者自身注销 ?/// 置空槽位但不压缩数组——压缩会使其余驱动持有 ??slot 号漂移 ?
    let pid = crate::sched::current_pid();
    let gone;
    let mut t = TABLE.lock();
    if slot >= t.slots.len() || !t.slots[slot].active {
        return crate::syscall::ENOENT;
    }
    if t.slots[slot].pid != pid {
        return crate::syscall::EPERM;
    }
    let pid = t.slots[slot].pid;
    gone = (t.slots[slot].entry.name, t.slots[slot].entry.class as u32);
    t.slots[slot] = Slot::empty();
    t.count = t.count.saturating_sub(1);
    enqueue_locked(&mut t, 1, slot as u32, pid);
    drop(t);
    let (name, class) = gone;
    crate::ipc_namespace::ns_notify_driver(abi::ipc::NS_EV_UNREGISTER, class, &name);
    0
}

/// 该槽位是否属于 `pid`（用户态驱动只能改自己的槽位）。
pub fn driver_owned_by(slot: usize, pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    let t = TABLE.lock();
    slot < t.slots.len() && t.slots[slot].active && t.slots[slot].pid == pid
}

pub fn driver_set_state(slot: usize, state: DriverState) {
/// 更新驱动状态（ ?init 完成后置 Ready、失败置 Faulted） ??
    let mut t = TABLE.lock();
    if slot < t.slots.len() && t.slots[slot].active {
        let old = t.slots[slot].entry.state;
        t.slots[slot].entry.state = state;
        if old != state {
            let pid = t.slots[slot].pid;
            let name = t.slots[slot].entry.name;
            let class = t.slots[slot].entry.class as u32;
            enqueue_locked(&mut t, 2, slot as u32, pid);
            drop(t);
            crate::ipc_namespace::ns_notify_driver(abi::ipc::NS_EV_SET_INFO, (state as u32) << 8 | class, &name);
            return;
        }
    }
}

pub fn driver_heartbeat(slot: usize) -> i32 {
/// 心 ??touch（syscall 353）。仅注册者自身 ?
    let pid = crate::sched::current_pid();
    let mut t = TABLE.lock();
    // Slot numbers are stable and never compacted, but `count` shrinks when
    // other drivers unregister. Check against the table length, not `count`.
    if slot >= t.slots.len() || !t.slots[slot].active {
        return crate::syscall::ENOENT;
    }
    if t.slots[slot].pid != pid {
        return crate::syscall::EPERM;
    }
    t.slots[slot].hb_tick = boot_ticks();
    0
}

pub fn driver_cleanup_pid(pid: u32) {
/// 进程退出时的兜底清理：注销??pid 注册的全部用户态驱动槽位 ?/// 驱动进程崩溃（未??unregister）由内核在此回收，防槽位泄漏 ?/// 置空槽位但不压缩数组（槽位号稳定） ?
    if pid == 0 {
        return;
    }
    let mut t = TABLE.lock();
    let mut i = 0;
    while i < t.slots.len() {
        if t.slots[i].active && !t.slots[i].entry.kernel && t.slots[i].pid == pid {
            let slot = i;
            let e_pid = t.slots[i].pid;
            t.slots[i] = Slot::empty();
            t.count = t.count.saturating_sub(1);
            enqueue_locked(&mut t, 1, slot as u32, e_pid);
        }
        i += 1;
    }
}

pub fn driver_hb_age(slot: usize) -> i64 {
/// 查询驱动心跳年龄（boot ticks，syscall 355）。无此槽返回??errno??
    let t = TABLE.lock();
    if slot >= t.slots.len() || !t.slots[slot].active {
        return crate::syscall::ENOENT as i64;
    }
    let pid = t.slots[slot].pid;
    // 用户态驱动进程存活（含系统大任务期间被饿死、尚未轮到调度）→
    // 不判 stale。进程真正退出时 driver_cleanup_pid 已清 slot
    // （active=false），此处只兜底 pid 无效的残留槽。
    if pid != 0 && crate::process::alive(pid) {
        return 0;
    }
    boot_ticks() as i64 - t.slots[slot].hb_tick as i64
}

pub fn driver_count() -> usize {
/// 已登记驱动数（活跃槽数） ?
    TABLE.lock().count
}

pub fn driver_capacity() -> usize {
/// 当前设备表容量（槽位数，含空槽）??
    TABLE.lock().slots.len()
}

pub fn driver_snapshot_all() -> Vec<DriverEntry> {
/// 快照设备表全部槽位（含空槽，??`active` 标记）到新分配的 `Vec`??/// 输出槽位序 ??= 记 ??`slot` 字段，消费者 ??slot 索引（不做压缩映射） ?
    let t = TABLE.lock();
    let mut out = Vec::with_capacity(t.slots.len());
    for (i, s) in t.slots.iter().enumerate() {
        let mut e = s.entry;
        e.active = s.active;
        e.slot = i as u32;
        out.push(e);
    }
    out
}

/// 某个 kmod slot 是否仍拥有活跃驱动登记（卸载前置条件）。
pub fn driver_kmod_active(owner: u8) -> bool {
    let t = TABLE.lock();
    t.slots
        .iter()
        .any(|s| s.active && s.owner_kmod == owner)
}

/// 按设备名查它所属的 kmod slot（无固定映射表；以驱动登记时的 owner 为准）。
pub fn driver_kmod_slot_for_name(name: &str) -> Option<u8> {
    let t = TABLE.lock();
    t.slots.iter().find_map(|s| {
        if !s.active || s.owner_kmod == 0xFF {
            return None;
        }
        let entry = &s.entry;
        let end = entry.name.iter().position(|&b| b == 0).unwrap_or(entry.name.len());
        if core::str::from_utf8(&entry.name[..end]).ok() == Some(name) {
            Some(s.owner_kmod)
        } else {
            None
        }
    })
}

/// 卸载后清除某个 kmod slot 遗留的驱动登记（仅 Faulted 空壳）。
pub fn driver_clear_kmod(owner: u8) {
    let mut t = TABLE.lock();
    for s in t.slots.iter_mut() {
        if s.active && s.owner_kmod == owner {
            s.active = false;
            s.entry.active = false;
        }
    }
}

pub fn driver_events(out: &mut [DevEvent]) -> usize {
/// 取事件队列（syscall 354）：拷贝最??`max` 条到 `out`，清空队列。返回条数 ??
    let mut t = TABLE.lock();
    let n = if t.ev_head <= t.ev_tail {
        t.ev_tail - t.ev_head
    } else {
        EV_CAP - t.ev_head + t.ev_tail
    };
    let n = n.min(out.len());
    for i in 0..n {
        let idx = (t.ev_head + i) % EV_CAP;
        out[i] = t.events[idx];
    }
    t.ev_head = (t.ev_head + n) % EV_CAP;
    n
}
