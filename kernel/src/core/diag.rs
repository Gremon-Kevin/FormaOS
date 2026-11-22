//! 统一错误/事件中枢（0005 §12.17）。
//!
//! 现状问题（本会话反复踩到）：错误与诊断信息分散在十几个各司其职的通道里
//! —— `serial_line`/`serial_hex_line`、`err::warn`、`dmesg::log`、`klog`、
//! `[IRET]`/`[#PF]`/`[LOCK]`/`[XR]` 各自的 ad-hoc 打印，还有一堆只看一眼就
//! 丢掉的计数器。结果是同一个事实有多份来源、口径还不一致（"报表没到"到底
//! 该看 pushed、pops、inject 还是 tty 的 taken，我们为此误判过五次）。
//!
//! 这里给出**一个**入口：所有子系统都往同一棵树里报事件。
//!
//! 结构是树而不是表：
//!   root
//!   ├─ 子系统（1 字节 `Domain`：Sched/Mm/Vmm/Irq/Ipc/Vfs/Usb/Input/…）
//!   │   └─ 事件（2 字节 `code`：子系统内自定）
//!   │       └─ 三个 64 位参数（地址/计数/码值）
//!
//! 每个事件同时：
//!   1) 打一行**统一格式**的串口记录 `[EV] d=<domain> c=<code> a=… b=… c=…`；
//!   2) 存进无锁环形缓冲（崩溃后可直接倒出最近 N 条，回答"崩之前发生了什么"）。
//!
//! 纪律：本模块**不加锁、不分配、不做 I/O 之外的任何事**，因此可在 IRQ、
//! 临界区、panic 路径里安全调用（与 `serial_raw_hex_line` 同级）。
//!
//! ## 职责边界（AGENTS.md 单一职责）
//!
//! | 用途 | 唯一归属 |
//! |---|---|
//! | **结构化事件**（域/码/三参数，需要事后按时间线对齐） | 本模块 `diag` |
//! | **纯文本日志**（人读的一句话） | `dmesg::log`（`err::warn` 也走它） |
//! | **早期启动**（heap/dmesg 尚不可用） | `klog` |
//!
//! 三者不互相重复：新代码要"说发生了什么"时，先判断属于哪一类，只选一个。
//! 需要人读的详细现场可以由本模块的 `emit` 输出，但**不要**再在调用点另写
//! 一套 `serial_hex_line`。

use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

/// 子系统编号（树的第一层）。数值稳定，便于事后检索。
#[derive(Clone, Copy)]
#[repr(u8)]
pub enum Domain {
    Boot = 1,
    Sched = 2,
    Mm = 3,
    Vmm = 4,
    Irq = 5,
    Ipc = 6,
    Vfs = 7,
    Usb = 8,
    Input = 9,
    Tty = 10,
    Security = 11,
    Sync = 12,
    Power = 13,
    Diag = 14,
}

const RING: usize = 512;

struct Slot {
    domain: AtomicU32,
    code: AtomicU32,
    a: AtomicU64,
    b: AtomicU64,
    c: AtomicU64,
}

static SLOTS: [Slot; RING] = [const {
    Slot {
        domain: AtomicU32::new(0),
        code: AtomicU32::new(0),
        a: AtomicU64::new(0),
        b: AtomicU64::new(0),
        c: AtomicU64::new(0),
    }
}; RING];

static HEAD: AtomicU64 = AtomicU64::new(0);
/// 全局开关：位于热路径上的调用点可以据此零成本关闭（默认开）。
static ENABLED: AtomicU64 = AtomicU64::new(1);

#[inline]
pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed) != 0
}

#[inline]
pub fn set_enabled(on: bool) {
    ENABLED.store(on as u64, Ordering::Relaxed);
}

/// 记录一条事件（统一入口）。
pub fn emit(domain: Domain, code: u16, a: u64, b: u64, c: u64) {
    let idx = (HEAD.fetch_add(1, Ordering::Relaxed) as usize) % RING;
    let s = &SLOTS[idx];
    s.domain.store(domain as u32, Ordering::Relaxed);
    s.code.store(code as u32, Ordering::Relaxed);
    s.a.store(a, Ordering::Relaxed);
    s.b.store(b, Ordering::Relaxed);
    s.c.store(c, Ordering::Relaxed);
    if enabled() {
        // 无锁串口：panic / IRQ / 临界区里都可安全调用。
        crate::idt::serial_raw_hex_line("[EV] d|code=", ((domain as u64) << 32) | code as u64);
        crate::idt::serial_raw_hex_line("[EV] a=", a);
        crate::idt::serial_raw_hex_line("[EV] b=", b);
        crate::idt::serial_raw_hex_line("[EV] c=", c);
    }
}

/// 只入环、不打印（热路径用；崩溃时统一倒出）。
#[inline]
pub fn record(domain: Domain, code: u16, a: u64, b: u64, c: u64) {
    let idx = (HEAD.fetch_add(1, Ordering::Relaxed) as usize) % RING;
    let s = &SLOTS[idx];
    s.domain.store(domain as u32, Ordering::Relaxed);
    s.code.store(code as u32, Ordering::Relaxed);
    s.a.store(a, Ordering::Relaxed);
    s.b.store(b, Ordering::Relaxed);
    s.c.store(c, Ordering::Relaxed);
}

/// 文本日志的唯一入口（V5）：结构化事件走 `emit/record`，人读文本走这里。
/// dmesg 是存储 sink；klog 是异步串口 sink；`err` 是带错误码的封装。
#[inline]
pub fn text(level: u8, msg: &str) {
    crate::dmesg::sink(level, msg);
}

/// 把最近 `n` 条事件倒到串口（崩溃/panic 路径调用）。
pub fn dump_tail(n: usize) {
    let total = HEAD.load(Ordering::Relaxed);
    let cnt = core::cmp::min(n as u64, core::cmp::min(total, RING as u64)) as usize;
    crate::idt::serial_raw_hex_line("[EV] dump total=", total);
    for k in 0..cnt {
        let idx = ((total - 1 - k as u64) as usize) % RING;
        let s = &SLOTS[idx];
        let d = s.domain.load(Ordering::Relaxed);
        let c = s.code.load(Ordering::Relaxed);
        crate::idt::serial_raw_hex_line("[EV] tail d|code=", ((d as u64) << 32) | c as u64);
        crate::idt::serial_raw_hex_line("[EV] tail a=", s.a.load(Ordering::Relaxed));
        crate::idt::serial_raw_hex_line("[EV] tail b=", s.b.load(Ordering::Relaxed));
        crate::idt::serial_raw_hex_line("[EV] tail c=", s.c.load(Ordering::Relaxed));
    }
}
