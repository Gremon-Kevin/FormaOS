// kernel/src/sync/lockdep.rs — lockdep-lite：递归 / IRQ 上下文 / 本核持锁栈
//
// 目标（先做能直接抓死锁的三条规则，锁序图等这里稳定后再上）：
//
//   1. **同核递归**：同一把 SpinLock 在本核再次获取。重入必然自旋到死，
//      必须在进入自旋之前报出来，并附带“本核此刻还持有哪些锁”。
//   2. **IRQ 上下文规则**：
//      * IRQ 在“本核仍持有进程上下文锁”时进入 —— 说明有人在临界区里
//        执行了 `sti`（V8 syscall 分发就是这么做的），下一次同核抢锁
//        就会死锁；
//      * IRQ 处理程序拿了锁、没放就返回（held 计数没有回到入口快照）；
//      * 调度切换时仍持锁（违反 CONCURRENCY.md 铁律 2）。
//   3. **持锁栈现场**：每核定长数组，记录 lock 地址 + 获取点 file:line +
//      获取上下文（进程 / IRQ）。只在出错路径打印，正常路径不刷串口。
//
// 开销纪律：
//   * 不取任何锁、不分配、不做全局扫描（只碰本核槽位）；
//   * `cpu` 由 SpinLock 已有的 `me` 传入；Guard 记住 cpu，解锁不再 rdmsr；
//   * 因此可在 IRQ / 临界区 / panic 路径安全调用。
//
// 本模块是“IRQ 上下文”的唯一口径：不要再另立 in_irq 计数器。

use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

/// 每核最多记录这么多把同时持有的锁（正常临界区远小于此）。
const HELD_MAX: usize = 8;
/// 允许的嵌套 IRQ 深度（超过后不再保存/恢复 held 计数，只递减深度）。
const IRQ_MAX: usize = 4;

const CTX_PROC: u64 = 0;
const CTX_IRQ: u64 = 1;

struct HeldEntry {
    /// lock 地址（0 = 空槽）。
    addr: AtomicU64,
    /// 锁序图节点：静态锁 = 地址；堆上动态锁 = hash(类型 + 获取点)，
    /// 避免地址回收后复用旧节点/旧边。
    class: AtomicU64,
    /// 获取点文件名指针（&'static str）。
    file: AtomicU64,
    /// [63:32] line | [15:8] file_len | [7:0] ctx。
    meta: AtomicU64,
}

static HELD: [[HeldEntry; HELD_MAX]; crate::gdt::MAX_CPUS] = [const {
    [const {
        HeldEntry {
            addr: AtomicU64::new(0),
            class: AtomicU64::new(0),
            file: AtomicU64::new(0),
            meta: AtomicU64::new(0),
        }
    }; HELD_MAX]
}; crate::gdt::MAX_CPUS];

static HELD_N: [AtomicU32; crate::gdt::MAX_CPUS] =
    [const { AtomicU32::new(0) }; crate::gdt::MAX_CPUS];

/// 每核 IRQ 深度（0 = 进程/内核普通上下文）。
static IRQ_DEPTH: [AtomicU32; crate::gdt::MAX_CPUS] =
    [const { AtomicU32::new(0) }; crate::gdt::MAX_CPUS];

/// IRQ 入口时的 held 计数快照（用于识别 handler 漏放锁）。
static IRQ_SAVE: [[AtomicU32; IRQ_MAX]; crate::gdt::MAX_CPUS] =
    [const { [const { AtomicU32::new(0) }; IRQ_MAX] }; crate::gdt::MAX_CPUS];

#[inline]
fn cpu_slot(cpu: u32) -> Option<usize> {
    let c = cpu as usize;
    if c < crate::gdt::MAX_CPUS {
        Some(c)
    } else {
        None
    }
}

/// 本核是否正在硬件 IRQ 处理程序中。
///
/// 只给“不能睡眠”的原语（Mutex/BlockGate）做规则检查用；热路径可先用
/// 已知的 `cpu` 索引，避免重复 rdmsr。
#[inline]
pub fn in_irq() -> bool {
    cpu_slot(crate::percpu::cpu_id())
        .map(|c| IRQ_DEPTH[c].load(Ordering::Relaxed) != 0)
        .unwrap_or(false)
}

#[inline]
fn ctx_of(c: usize) -> u64 {
    if IRQ_DEPTH[c].load(Ordering::Relaxed) != 0 {
        CTX_IRQ
    } else {
        CTX_PROC
    }
}

fn file_str(ptr: u64, len: usize) -> Option<&'static str> {
    if ptr == 0 || len == 0 || len > 255 {
        return None;
    }
    let bytes = unsafe { core::slice::from_raw_parts(ptr as *const u8, len) };
    core::str::from_utf8(bytes).ok()
}

fn dump_held(c: usize) {
    let n = (HELD_N[c].load(Ordering::Acquire) as usize).min(HELD_MAX);
    crate::idt::serial_raw_hex_line("[LOCK] held_n=", n as u64);
    for i in 0..n {
        let e = &HELD[c][i];
        let addr = e.addr.load(Ordering::Relaxed);
        if addr == 0 {
            continue;
        }
        let meta = e.meta.load(Ordering::Relaxed);
        let line = meta >> 32;
        let len = ((meta >> 8) & 0xFF) as usize;
        let ctx = meta & 0xFF;
        crate::idt::serial_raw_hex_line("[LOCK] held addr=", addr);
        crate::idt::serial_text("[LOCK] held at ");
        match file_str(e.file.load(Ordering::Relaxed), len) {
            Some(s) => crate::idt::serial_text(s),
            None => crate::idt::serial_text("?"),
        }
        crate::idt::serial_text(":");
        crate::idt::serial_hex_value(line);
        crate::idt::serial_text(if ctx == CTX_IRQ {
            " ctx=irq\r\n"
        } else {
            " ctx=proc\r\n"
        });
    }
}

/// 锁序图节点 key。堆上分配的对象（地址在 physmap 高端别名区）用
/// “类型 + 获取点”建类：同一 `Mutex<T>`/`SpinLock<T>` 的不同实例共享
/// 一个节点，地址回收不会留下跨实例旧边。静态锁仍按地址，保留实例身份。
#[inline]
pub fn class_of(addr: u64, ty: &'static str, loc: &core::panic::Location<'_>) -> u64 {
    if addr < crate::vmm::PHYS_MAP_BASE {
        return addr;
    }
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for b in ty.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    for b in loc.file().as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h ^= loc.line() as u64;
    h = h.wrapping_mul(0x0000_0100_0000_01b3);
    // 0 是图里的空节点；保证非零。
    h | 1
}

/// 通用跨线程等待边：`waiter` 正在等 `target`（例如服务 RPC 等
/// 服务进程的回复）。无锁开放寻址表，冲突可丢（诊断增强，不影响功能）。
static WAIT_FROM: [AtomicU64; 64] = [const { AtomicU64::new(0) }; 64];
static WAIT_TO: [AtomicU64; 64] = [const { AtomicU64::new(0) }; 64];

#[inline]
fn pack_tid(pid: u32, tid: u32) -> u64 {
    ((pid as u64) << 32) | tid as u64
}

fn wait_slot(key: u64) -> usize {
    (key.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 58) as usize & 63
}

pub fn note_wait(waiter: (u32, u32), target: (u32, u32)) {
    let from = pack_tid(waiter.0, waiter.1);
    let to = pack_tid(target.0, target.1);
    if from == 0 || to == 0 || from == to {
        return;
    }
    WAIT_FROM[wait_slot(from)].store(from, Ordering::Relaxed);
    WAIT_TO[wait_slot(from)].store(to, Ordering::Relaxed);
    // 从 target 上溯，回到 waiter 或重复节点即成环。
    let mut cur = to;
    let mut seen = [0u64; 8];
    for depth in 0..8u32 {
        if cur == from || seen[..depth as usize].contains(&cur) {
            report_wait_cycle(waiter, target, depth);
            return;
        }
        seen[depth as usize] = cur;
        let s = wait_slot(cur);
        if WAIT_FROM[s].load(Ordering::Relaxed) != cur {
            return;
        }
        cur = WAIT_TO[s].load(Ordering::Relaxed);
        if cur == 0 {
            return;
        }
    }
}

pub fn clear_wait(waiter: (u32, u32)) {
    let from = pack_tid(waiter.0, waiter.1);
    for i in 0..64 {
        if WAIT_FROM[i].load(Ordering::Relaxed) == from {
            WAIT_FROM[i].store(0, Ordering::Relaxed);
            WAIT_TO[i].store(0, Ordering::Relaxed);
        }
    }
}

/// Mutex park 的跨核等待环报告。`waiter` 正在等 `owner`，沿 owner 的
/// “正在等待的锁 → 该锁 owner”链上溯；若回到 waiter（或重复节点）即成环。
/// 与锁序图互补：锁序图看“持 A 取 B”，这里看“等 A 的线程被 B 的 owner 等”。
pub fn report_wait_cycle(waiter: (u32, u32), owner: (u32, u32), depth: u32) {
    static N: AtomicU32 = AtomicU32::new(0);
    if N.fetch_add(1, Ordering::Relaxed) >= 8 {
        return;
    }
    crate::diag::record(
        crate::diag::Domain::Sync,
        0x0020,
        ((waiter.0 as u64) << 32) | waiter.1 as u64,
        ((owner.0 as u64) << 32) | owner.1 as u64,
        depth as u64,
    );
    crate::idt::serial_raw_hex_line(
        "[LOCK] WAIT CYCLE waiter=",
        ((waiter.0 as u64) << 32) | waiter.1 as u64,
    );
    crate::idt::serial_raw_hex_line(
        "[LOCK] WAIT CYCLE owner=",
        ((owner.0 as u64) << 32) | owner.1 as u64,
    );
    crate::idt::serial_raw_hex_line("[LOCK] WAIT CYCLE depth=", depth as u64);
    crate::idt::serial_raw_hex_line(
        "[LOCK] WAIT CYCLE cpu=",
        crate::percpu::cpu_id() as u64,
    );
}

/// SpinLock 成功获取后登记（调用时 IF 已关）。
#[inline]
pub fn on_acquire(cpu: u32, addr: u64, class: u64, loc: &core::panic::Location<'_>) {
    let Some(c) = cpu_slot(cpu) else { return };
    let n = HELD_N[c].load(Ordering::Relaxed) as usize;
    if n >= HELD_MAX {
        static FULL: [AtomicU32; crate::gdt::MAX_CPUS] =
            [const { AtomicU32::new(0) }; crate::gdt::MAX_CPUS];
        if FULL[c].fetch_add(1, Ordering::Relaxed) < 2 {
            crate::diag::record(
                crate::diag::Domain::Sync,
                0x0009,
                c as u64,
                HELD_MAX as u64,
                0,
            );
            crate::idt::serial_raw_hex_line("[LOCK] held stack full cpu=", c as u64);
        }
        return;
    }
    // 锁序图的“前驱”= 本核此刻仍然持有的最后一把锁（直接嵌套关系）。
    let prev = if n > 0 {
        HELD[c][n - 1].class.load(Ordering::Relaxed)
    } else {
        0
    };
    let e = &HELD[c][n];
    let len = loc.file().len().min(0xFF) as u64;
    e.file.store(loc.file().as_ptr() as u64, Ordering::Relaxed);
    e.meta
        .store(((loc.line() as u64) << 32) | (len << 8) | ctx_of(c), Ordering::Relaxed);
    e.addr.store(addr, Ordering::Relaxed);
    e.class.store(class, Ordering::Relaxed);
    HELD_N[c].store((n + 1) as u32, Ordering::Release);

    if prev != 0 && prev != class {
        graph_on_acquire(c, prev, class);
    }
}

/// SpinLock 释放前注销（调用时 IF 仍关，`cpu` 来自 Guard，不再 rdmsr）。
#[inline]
pub fn on_release(cpu: u32, addr: u64) {
    let Some(c) = cpu_slot(cpu) else { return };
    let mut n = HELD_N[c].load(Ordering::Acquire) as usize;
    if n > HELD_MAX {
        n = HELD_MAX;
    }
    // 从栈顶向下找：绝大多数释放都是后进先出。
    for i in (0..n).rev() {
        if HELD[c][i].addr.load(Ordering::Relaxed) != addr {
            continue;
        }
        for j in i..n - 1 {
            let next = &HELD[c][j + 1];
            let cur = &HELD[c][j];
            cur.addr.store(next.addr.load(Ordering::Relaxed), Ordering::Relaxed);
            cur.class.store(next.class.load(Ordering::Relaxed), Ordering::Relaxed);
            cur.file.store(next.file.load(Ordering::Relaxed), Ordering::Relaxed);
            cur.meta.store(next.meta.load(Ordering::Relaxed), Ordering::Relaxed);
        }
        HELD[c][n - 1].addr.store(0, Ordering::Relaxed);
        HELD[c][n - 1].class.store(0, Ordering::Relaxed);
        HELD_N[c].store((n - 1) as u32, Ordering::Release);
        return;
    }
}

/// 强制放锁（fatal 路径）后清掉对应持锁登记。
pub fn forget(cpu: u32, addr: u64) {
    let Some(c) = cpu_slot(cpu) else { return };
    loop {
        let before = HELD_N[c].load(Ordering::Acquire) as usize;
        if before == 0 {
            return;
        }
        on_release(cpu, addr);
        if HELD_N[c].load(Ordering::Acquire) as usize == before {
            return;
        }
    }
}

/// 同核重入的统一报告点（保留原有 `[LOCK] REENTRY` 前缀）。
#[track_caller]
pub fn report_reentry(cpu: u32, addr: u64, loc: &core::panic::Location<'_>) {
    let c = match cpu_slot(cpu) {
        Some(c) => c,
        None => return,
    };
    static N: AtomicU32 = AtomicU32::new(0);
    if N.fetch_add(1, Ordering::Relaxed) >= 8 {
        return;
    }
    crate::idt::serial_raw_hex_line("[LOCK] REENTRY cpu=", c as u64);
    crate::diag::record(
        crate::diag::Domain::Sync,
        0x0002,
        addr,
        c as u64,
        ctx_of(c),
    );
    crate::idt::serial_raw_hex_line("[LOCK] REENTRY addr=", addr);
    crate::idt::serial_text("[LOCK] REENTRY at ");
    crate::idt::serial_text(loc.file());
    crate::idt::serial_text(":");
    crate::idt::serial_hex_value(loc.line() as u64);
    crate::idt::serial_text("\r\n");
    crate::idt::serial_raw_hex_line(
        "[LOCK] REENTRY rip=",
        crate::idt::LAST_TRAP_RIP[c].load(Ordering::Relaxed),
    );
    dump_held(c);
}

/// 硬件 IRQ 入口：保存 held 快照，并检查“临界区里开了中断”。
#[inline]
pub fn irq_enter() {
    let Some(c) = cpu_slot(crate::percpu::cpu_id()) else {
        return;
    };
    let d = IRQ_DEPTH[c].load(Ordering::Relaxed) as usize;
    if d < IRQ_MAX {
        IRQ_SAVE[c][d].store(HELD_N[c].load(Ordering::Acquire), Ordering::Relaxed);
    }
    IRQ_DEPTH[c].store((d + 1) as u32, Ordering::Release);

    let n = (HELD_N[c].load(Ordering::Acquire) as usize).min(HELD_MAX);
    if n == 0 {
        return;
    }
    // 只有“进程上下文持有”的锁才是规则违反；纯 IRQ 嵌套是合法的。
    let mut proc_held = 0usize;
    for i in 0..n {
        let meta = HELD[c][i].meta.load(Ordering::Relaxed);
        if (meta & 0xFF) == CTX_PROC {
            proc_held += 1;
        }
    }
    if proc_held == 0 {
        return;
    }
    static REPORTS: [AtomicU32; crate::gdt::MAX_CPUS] =
        [const { AtomicU32::new(0) }; crate::gdt::MAX_CPUS];
    if REPORTS[c].fetch_add(1, Ordering::Relaxed) >= 2 {
        return;
    }
    crate::diag::record(
        crate::diag::Domain::Sync,
        0x0005,
        c as u64,
        n as u64,
        proc_held as u64,
    );
    crate::idt::serial_raw_hex_line("[LOCK] IRQ while holding cpu=", c as u64);
    crate::idt::serial_raw_hex_line("[LOCK] IRQ proc_held=", proc_held as u64);
    dump_held(c);
}

/// 硬件 IRQ 出口：handler 自己拿的锁必须在本层全部放回。
#[inline]
pub fn irq_exit() {
    let Some(c) = cpu_slot(crate::percpu::cpu_id()) else {
        return;
    };
    let d = IRQ_DEPTH[c].load(Ordering::Relaxed) as usize;
    if d == 0 {
        // 调度切换已经复位过（activate_and_restore / pick_next）。
        return;
    }
    let n = (HELD_N[c].load(Ordering::Acquire) as usize).min(HELD_MAX);
    let saved = if d - 1 < IRQ_MAX {
        IRQ_SAVE[c][d - 1].load(Ordering::Relaxed) as usize
    } else {
        n // 超深嵌套：不裁剪，避免误伤
    };
    if n > saved {
        static N: AtomicU32 = AtomicU32::new(0);
        if N.fetch_add(1, Ordering::Relaxed) < 8 {
            crate::diag::record(
                crate::diag::Domain::Sync,
                0x0006,
                c as u64,
                saved as u64,
                n as u64,
            );
            crate::idt::serial_raw_hex_line("[LOCK] IRQ leaked locks cpu=", c as u64);
            crate::idt::serial_raw_hex_line("[LOCK] IRQ saved=", saved as u64);
            dump_held(c);
        }
        for i in saved..n {
            HELD[c][i].addr.store(0, Ordering::Relaxed);
        }
        HELD_N[c].store(saved as u32, Ordering::Release);
    }
    IRQ_DEPTH[c].store((d - 1) as u32, Ordering::Release);
}

/// 真正切到另一条线程之前调用：本核不能带着锁/IRQ 深度进入新线程。
/// 旧线程若确实持锁（违反调度铁律），在这里报出来并复位，避免把
/// 错误状态永久传给新线程。
pub fn on_context_switch() {
    let Some(c) = cpu_slot(crate::percpu::cpu_id()) else {
        return;
    };
    let n = (HELD_N[c].load(Ordering::Acquire) as usize).min(HELD_MAX);
    if n > 0 {
        static N: AtomicU32 = AtomicU32::new(0);
        if N.fetch_add(1, Ordering::Relaxed) < 8 {
            crate::diag::record(
                crate::diag::Domain::Sync,
                0x0007,
                c as u64,
                n as u64,
                IRQ_DEPTH[c].load(Ordering::Relaxed) as u64,
            );
            crate::idt::serial_raw_hex_line("[LOCK] switch with locks cpu=", c as u64);
            dump_held(c);
        }
    }
    for i in 0..HELD_MAX {
        HELD[c][i].addr.store(0, Ordering::Relaxed);
    }
    HELD_N[c].store(0, Ordering::Release);
    IRQ_DEPTH[c].store(0, Ordering::Release);
}

/// 可睡眠原语在 IRQ 上下文被调用的统一报告点。
pub fn report_blocking_in_irq(cpu: u32, addr: u64, what: &'static str) {
    let c = match cpu_slot(cpu) {
        Some(c) => c,
        None => return,
    };
    static N: AtomicU32 = AtomicU32::new(0);
    if N.fetch_add(1, Ordering::Relaxed) >= 8 {
        return;
    }
    crate::diag::record(
        crate::diag::Domain::Sync,
        0x0008,
        addr,
        c as u64,
        IRQ_DEPTH[c].load(Ordering::Relaxed) as u64,
    );
    crate::idt::serial_text("[LOCK] blocking primitive in IRQ: ");
    crate::idt::serial_text(what);
    crate::idt::serial_raw_hex_line(" addr=", addr);
    dump_held(c);
}

// -----------------------------------------------------------------------
// 锁序图（lockdep 顺序检查）
//
// 数据：有向图，节点 = 锁地址，边 = “持有 A 时获取 B”。
// 每条边的来源是**直接嵌套**（本核 held 栈的最后一把锁 → 新锁）；
// 传递顺序由图的路径表达，不需要为每个 held 锁都连边。
//
// 检测：加边 a→b 之前，先查 b 是否已能到达 a；能则说明这条边闭合了环。
// 报告会打印“新边 + 已存在的 b..a 路径”，并附带本核当前持锁栈。
//
// 开销：
//   * 每核 64 槽直接映射的已确认边缓存，命中时**不碰全局图**；
//   * 只有新的锁序对才拿一把 raw test-and-set（不是 SpinLock，避免
//     自己被 lockdep 跟踪），且在锁内只做定长数组/位图运算，不打印；
//   * 打印在放锁之后做；图满/抢锁超时都只是停止记录，绝不阻塞。
//
// 局限（lite）：节点按地址识别，没有锁销毁钩子；动态锁地址被复用时
// 可能留下旧边。内核里的关键锁（PROCS/PMM/REDOX/VFS/…) 都是静态的，
// 先覆盖这些；动态锁的“类”建模留到下一步。
// -----------------------------------------------------------------------
const GRAPH_N: usize = 256;
const GRAPH_WORDS: usize = GRAPH_N / 64; // 位图/邻接行字数
const GRAPH_PATH_MAX: usize = 12;
const EDGE_CACHE_N: usize = 64;
const GRAPH_SPINS: u32 = 200_000;

static GRAPH_ENABLED: AtomicU32 = AtomicU32::new(0);
static GRAPH_SKIP: AtomicU32 = AtomicU32::new(0);
static GRAPH_LOCK: AtomicU32 = AtomicU32::new(0);
/// 已登记的锁节点数（诊断用）。
static GRAPH_NODES: AtomicU32 = AtomicU32::new(0);

struct Graph {
    /// 地址 → 节点 id（0 = 空槽）。id 就是槽位下标，永不删除。
    addr: [u64; GRAPH_N],
    /// 邻接矩阵按位存：edges[from][b/64] bit (b%64)。
    edges: [[u64; GRAPH_WORDS]; GRAPH_N],
    used: usize,
}

impl Graph {
    const fn empty() -> Self {
        Graph {
            addr: [0; GRAPH_N],
            edges: [[0; GRAPH_WORDS]; GRAPH_N],
            used: 0,
        }
    }
}

struct GraphCell(UnsafeCell<Graph>);
unsafe impl Sync for GraphCell {}
static GRAPH: GraphCell = GraphCell(UnsafeCell::new(Graph::empty()));

struct EdgeCache {
    /// 直接映射：槽位 = hash(from,to) & (N-1)。空槽 = (0,0)。
    ent: [(u64, u64); EDGE_CACHE_N],
}

impl EdgeCache {
    const fn empty() -> Self {
        EdgeCache {
            ent: [(0, 0); EDGE_CACHE_N],
        }
    }
}

struct EdgeCell(UnsafeCell<EdgeCache>);
unsafe impl Sync for EdgeCell {}
static EDGE_CACHE: [EdgeCell; crate::gdt::MAX_CPUS] =
    [const { EdgeCell(UnsafeCell::new(EdgeCache::empty())) }; crate::gdt::MAX_CPUS];

/// 关闭/打开锁序图（默认**关**，由 `arm_order_graph` 在启动引导完成后打开）。
pub fn set_order_graph(on: bool) {
    GRAPH_ENABLED.store(on as u32, Ordering::Relaxed);
}

/// 启动引导完成后打开锁序图。
///
/// 为什么不在最早就开：`pmm::init` / `enable_high_memory` / `for_each_frame_range`
/// 在**单线程、无中断、PMM 尚未长大**的窗口里会持 PMM 锁分配堆内存
/// （PMM→heap），而运行时堆扩展是 heap→PMM。两者都是真实依赖，但在启动
/// 窗口里没有并发、也不会互相等待；把它们记进图里会让每次开机都报同一
/// 组“循环”。引导完成后此窗口不再出现，图只覆盖真正可能死锁的运行时。
///
/// 反过来，若未来运行时代码又在持 PMM 时分配堆内存，图仍会记录 PMM→heap
/// 并与既有的 heap→PMM 闭合成环，这正是要抓的。
pub fn arm_order_graph() {
    GRAPH_SKIP.store(0, Ordering::Relaxed);
    GRAPH_ENABLED.store(1, Ordering::Relaxed);
}

#[inline]
fn hash_addr(addr: u64) -> usize {
    let mut h = addr ^ (addr >> 33);
    h = h.wrapping_mul(0xff51_afd7_ed55_8ccd);
    h ^= h >> 33;
    (h as usize) & (GRAPH_N - 1)
}

#[inline]
fn edge_get(g: &Graph, a: usize, b: usize) -> bool {
    g.edges[a][b / 64] & (1u64 << (b % 64)) != 0
}

#[inline]
fn edge_set(g: &mut Graph, a: usize, b: usize) {
    g.edges[a][b / 64] |= 1u64 << (b % 64);
}

/// 找 addr 的节点；不存在则插入。满返回 None。
fn node_slot(g: &mut Graph, addr: u64) -> Option<usize> {
    let start = hash_addr(addr);
    for probe in 0..GRAPH_N {
        let s = (start + probe) & (GRAPH_N - 1);
        if g.addr[s] == addr {
            return Some(s);
        }
        if g.addr[s] == 0 {
            g.addr[s] = addr;
            g.used += 1;
            GRAPH_NODES.store(g.used as u32, Ordering::Relaxed);
            // 里程碑只入环（不打印）：节点表接近满时能看出是"图满了"。
            if g.used == 64 || g.used == 128 || g.used == 192 {
                crate::diag::record(
                    crate::diag::Domain::Sync,
                    0x000E,
                    g.used as u64,
                    GRAPH_N as u64,
                    0,
                );
            }
            return Some(s);
        }
    }
    None
}

struct GraphGuard;
impl Drop for GraphGuard {
    #[inline]
    fn drop(&mut self) {
        GRAPH_LOCK.store(0, Ordering::Release);
    }
}

/// 尝试拿锁序图锁；拿不到就放弃本次记录（绝不在这里死等）。
#[inline]
fn graph_lock() -> Option<GraphGuard> {
    for _ in 0..GRAPH_SPINS {
        if GRAPH_LOCK
            .compare_exchange_weak(0, 1, Ordering::Acquire, Ordering::Relaxed)
            .is_ok()
        {
            return Some(GraphGuard);
        }
        core::hint::spin_loop();
    }
    static TIMEOUTS: AtomicU32 = AtomicU32::new(0);
    if TIMEOUTS.fetch_add(1, Ordering::Relaxed) < 8 {
        crate::diag::record(crate::diag::Domain::Sync, 0x000C, 0, 0, 0);
    }
    None
}

/// 在已存在的图里找 from → to 的一条路径，按**正向**写入 out。
fn find_path(g: &Graph, from: usize, to: usize, out: &mut [u64; GRAPH_PATH_MAX]) -> Option<usize> {
    if from == to {
        return Some(0);
    }
    let mut parent = [u16::MAX; GRAPH_N];
    let mut queue = [0u16; GRAPH_N];
    let mut visited = [0u64; GRAPH_WORDS];
    let mut qh = 0usize;
    let mut qt = 0usize;
    parent[from] = from as u16;
    visited[from / 64] |= 1u64 << (from % 64);
    queue[qt] = from as u16;
    qt += 1;
    while qh < qt {
        let u = queue[qh] as usize;
        qh += 1;
        if u == to {
            break;
        }
        for w in 0..GRAPH_WORDS {
            let mut bits = g.edges[u][w];
            while bits != 0 {
                let bit = bits.trailing_zeros() as usize;
                bits &= bits - 1;
                let v = w * 64 + bit;
                if v >= GRAPH_N || visited[v / 64] & (1u64 << (v % 64)) != 0 {
                    continue;
                }
                visited[v / 64] |= 1u64 << (v % 64);
                parent[v] = u as u16;
                if v == to {
                    qh = qt; // 找到目标，尽快结束
                    break;
                }
                queue[qt] = v as u16;
                qt += 1;
            }
        }
    }
    if parent[to] == u16::MAX {
        return None;
    }
    // 从 to 回溯到 from，得到反向路径，再翻转。
    let mut tmp = [0u64; GRAPH_PATH_MAX];
    let mut len = 0usize;
    let mut cur = to;
    loop {
        if len < GRAPH_PATH_MAX {
            tmp[len] = g.addr[cur];
            len += 1;
        }
        if cur == from || len >= GRAPH_PATH_MAX {
            break;
        }
        cur = parent[cur] as usize;
    }
    for i in 0..len {
        out[i] = tmp[len - 1 - i];
    }
    Some(len)
}

struct GraphReport {
    a: u64,
    b: u64,
    path: [u64; GRAPH_PATH_MAX],
    len: usize,
}

enum GraphOutcome {
    /// 已记录 / 已存在该边 / 同节点（重入）。
    Handled { new: bool },
    /// 本次加边闭合了环。
    Cycle(GraphReport),
    /// 没抢到图锁，本次跳过（下次会重试）。
    Busy,
    /// 节点表满或图被禁用，后续不再尝试。
    Skipped,
}

fn graph_add(a: u64, b: u64) -> GraphOutcome {
    if GRAPH_ENABLED.load(Ordering::Relaxed) == 0 || GRAPH_SKIP.load(Ordering::Relaxed) != 0 {
        return GraphOutcome::Skipped;
    }
    let Some(_g) = graph_lock() else {
        return GraphOutcome::Busy;
    };
    let g = unsafe { &mut *GRAPH.0.get() };
    let sa = match node_slot(g, a) {
        Some(s) => s,
        None => {
            GRAPH_SKIP.store(1, Ordering::Relaxed);
            crate::diag::record(crate::diag::Domain::Sync, 0x000B, g.used as u64, 0, 0);
            return GraphOutcome::Skipped;
        }
    };
    let sb = match node_slot(g, b) {
        Some(s) => s,
        None => {
            GRAPH_SKIP.store(1, Ordering::Relaxed);
            crate::diag::record(crate::diag::Domain::Sync, 0x000B, g.used as u64, 1, 0);
            return GraphOutcome::Skipped;
        }
    };
    if sa == sb || edge_get(g, sa, sb) {
        return GraphOutcome::Handled { new: false };
    }
    // 先查“b 是否已能到达 a”：能则 a→b 闭合环。
    let mut report = GraphReport {
        a,
        b,
        path: [0; GRAPH_PATH_MAX],
        len: 0,
    };
    let cycle = match find_path(g, sb, sa, &mut report.path) {
        Some(len) => {
            report.len = len;
            true
        }
        None => false,
    };
    // 无论是否成环都把这条实际发生的依赖记下来：后续再来一次能直接命中缓存。
    edge_set(g, sa, sb);
    if cycle {
        GraphOutcome::Cycle(report)
    } else {
        GraphOutcome::Handled { new: true }
    }
}

fn report_order_cycle(cpu: usize, r: &GraphReport) {
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    if n < 32 {
        crate::diag::record(
            crate::diag::Domain::Sync,
            0x000A,
            r.a,
            r.b,
            r.len as u64,
        );
    }
    if n >= 8 {
        return;
    }
    crate::idt::serial_raw_hex_line("[LOCK] ORDER CYCLE new_edge=", r.a);
    crate::idt::serial_raw_hex_line("[LOCK] ORDER CYCLE to=", r.b);
    for i in 0..r.len {
        crate::idt::serial_raw_hex_line("[LOCK] ORDER existing_path=", r.path[i]);
    }
    dump_held(cpu);
}

#[inline]
fn cache_index(pair: (u64, u64)) -> usize {
    let mut h = pair.0 ^ pair.1.rotate_left(21);
    h = h.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    h ^= h >> 29;
    (h as usize) & (EDGE_CACHE_N - 1)
}

#[inline]
fn cache_hit(cpu: usize, pair: (u64, u64)) -> bool {
    let q = unsafe { &*EDGE_CACHE[cpu].0.get() };
    q.ent[cache_index(pair)] == pair
}

#[inline]
fn cache_insert(cpu: usize, pair: (u64, u64)) {
    let q = unsafe { &mut *EDGE_CACHE[cpu].0.get() };
    q.ent[cache_index(pair)] = pair;
}

/// 首次真正记录锁序边时打一条（证明锁序图在正常工作，而不是全程 Busy）。
fn note_graph_active() {
    static ONCE: AtomicU32 = AtomicU32::new(1);
    if ONCE.swap(0, Ordering::Relaxed) == 1 {
        crate::diag::emit(
            crate::diag::Domain::Sync,
            0x000D,
            GRAPH_NODES.load(Ordering::Relaxed) as u64,
            0,
            0,
        );
    }
}

/// 临时/长期可用的“新边来源”追踪（默认关；排障时打开）。
const EDGE_TRACE: bool = false;

/// on_acquire 的锁序检查（调用时 IF=0、新锁已经进入 held 栈）。
#[inline]
fn graph_on_acquire(cpu: usize, from: u64, to: u64) {
    if GRAPH_ENABLED.load(Ordering::Relaxed) == 0 || GRAPH_SKIP.load(Ordering::Relaxed) != 0 {
        return;
    }
    let pair = (from, to);
    if cache_hit(cpu, pair) {
        return;
    }
    match graph_add(from, to) {
        GraphOutcome::Handled { new } => {
            cache_insert(cpu, pair);
            note_graph_active();
            if new && EDGE_TRACE {
                static N: AtomicU32 = AtomicU32::new(0);
                if N.fetch_add(1, Ordering::Relaxed) < 64 {
                    crate::idt::serial_raw_hex_line("[LOCK] ORDER EDGE from=", from);
                    crate::idt::serial_raw_hex_line("[LOCK] ORDER EDGE to=", to);
                    dump_held(cpu);
                }
            }
        }
        GraphOutcome::Cycle(r) => {
            cache_insert(cpu, pair);
            note_graph_active();
            report_order_cycle(cpu, &r);
        }
        GraphOutcome::Busy | GraphOutcome::Skipped => {}
    }
}
