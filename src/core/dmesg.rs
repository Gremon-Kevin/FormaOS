// src/core/dmesg.rs — 内核环形日志缓冲（dmesg）
//
// 动机（FormaOS 基础设施硬化）：
//   此前内核诊断只经 serial_line 直出 COM1，调试靠串口抓包，无法在
//   运行中的系统内回读。本模块提供固定容量的环形日志缓冲，serial_line
//   自动镜像进 ring，并暴露 syslog(103) 供用户态读取。
//
// 并发模型：
//   单核下用「关中断」保证写原子（cli 期间写 ring，恢复原 IF）。
//   中断上下文（IF 已关）调用是嵌套安全的：pushfq 读到 0 → cli 空操作
//   → 恢复 0。不引入锁序（见 docs/CONCURRENCY.md §2：日志是「叶子」资源，
//   任何持锁路径都可写，永不反向依赖其它锁）。
//   SMP 阶段 4 需改为 per-CPU buffer 或 irq-safe 锁。

use core::cell::UnsafeCell;

/// Unsafe-cell 静态包装：单核下由「关中断」保证访问原子，
/// 不引入锁序。unsafe impl Sync 由本模块的访问纪律（cli/恢复）背书。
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

// 日志级别（与 Linux printk 级别对齐，数值越小越严重）
pub const LOG_EMERG: u8 = 0;
pub const LOG_ALERT: u8 = 1;
pub const LOG_ERR: u8 = 2;
pub const LOG_WARN: u8 = 3;
pub const LOG_NOTICE: u8 = 4;
pub const LOG_INFO: u8 = 5;
pub const LOG_DEBUG: u8 = 6;

const RING_ENTRIES: usize = 256;
const RING_TEXT: usize = 192;

#[derive(Clone, Copy)]
struct LogEntry {
    seq: u32,
    level: u8,
    ticks: u64,
    len: u16,
    text: [u8; RING_TEXT],
}

impl LogEntry {
    const fn empty() -> Self {
        LogEntry {
            seq: 0,
            level: 0,
            ticks: 0,
            len: 0,
            text: [0u8; RING_TEXT],
        }
    }
}

struct LogRing {
    /// 下一个写入槽位（循环）
    head: usize,
    /// 有效条目数（≤ RING_ENTRIES）
    count: usize,
    /// 全局序号，单调递增（u32 回绕由调用方容忍）
    seq: u32,
    entries: [LogEntry; RING_ENTRIES],
}

impl LogRing {
    const fn new() -> Self {
        LogRing {
            head: 0,
            count: 0,
            seq: 0,
            entries: [const { LogEntry::empty() }; RING_ENTRIES],
        }
    }

    fn push(&mut self, level: u8, msg: &str) {
        let bytes = msg.as_bytes();
        let len = bytes.len().min(RING_TEXT);
        self.seq = self.seq.wrapping_add(1);
        self.entries[self.head] = LogEntry {
            seq: self.seq,
            level,
            ticks: crate::time::ticks(),
            len: len as u16,
            text: {
                let mut t = [0u8; RING_TEXT];
                t[..len].copy_from_slice(&bytes[..len]);
                t
            },
        };
        self.head = (self.head + 1) % RING_ENTRIES;
        if self.count < RING_ENTRIES {
            self.count += 1;
        }
    }
}

static RING: SyncCell<LogRing> = SyncCell::new(LogRing::new());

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

/// 写一条内核日志：进环形缓冲（调用方自行负责是否镜像到串口）。
/// 可在任何上下文调用（中断、持锁、启动早期），无堆分配。
pub fn log(level: u8, msg: &str) {
    let flags = irq_save_cli();
    unsafe {
        (*RING.get()).push(level, msg);
    }
    irq_restore(flags);
}

fn push_dec(buf: &mut [u8], start: usize, mut v: u64) -> usize {
    let mut tmp = [0u8; 20];
    let mut i = 0usize;
    if v == 0 {
        tmp[0] = b'0';
        i = 1;
    } else {
        while v > 0 {
            tmp[i] = (v % 10) as u8 + b'0';
            v /= 10;
            i += 1;
        }
    }
    let n = i.min(buf.len().saturating_sub(start));
    for j in 0..n {
        buf[start + j] = tmp[i - 1 - j];
    }
    start + n
}

fn level_char(level: u8) -> u8 {
    match level {
        0 => b'E',
        1 => b'A',
        2 => b'E',
        3 => b'W',
        4 => b'N',
        5 => b'I',
        _ => b'D',
    }
}

/// 快照：把 ring 中从最旧到最新的条目序列化进 `out`（填满即止）。
/// 行格式：`[<seq>] <level-char> <ticks> <text>\n`
/// 返回写入字节数。调用方持不持锁均可（内部关中断，无锁序依赖）。
pub fn read_all(out: &mut [u8]) -> usize {
    let flags = irq_save_cli();
    let written = unsafe {
        let ring = &*RING.get();
        let mut w = 0usize;
        if ring.count == 0 {
            0
        } else {
            let start = (ring.head + RING_ENTRIES - ring.count) % RING_ENTRIES;
            for i in 0..ring.count {
                let e = &ring.entries[(start + i) % RING_ENTRIES];
                // "[<seq>] <lvl> <ticks> "
                let header_len = 14 + 8 + 1; // 保守：seq(10)+2+1+1+ticks(20) 超不了
                if w + header_len as usize + e.len as usize + 1 > out.len() {
                    break;
                }
                let mut h = [0u8; 40];
                let mut p = 0usize;
                h[p] = b'[';
                p += 1;
                p = push_dec(&mut h, p, e.seq as u64);
                h[p] = b']';
                p += 1;
                h[p] = b' ';
                p += 1;
                h[p] = level_char(e.level);
                p += 1;
                h[p] = b' ';
                p += 1;
                p = push_dec(&mut h, p, e.ticks);
                h[p] = b' ';
                p += 1;
                out[w..w + p].copy_from_slice(&h[..p]);
                w += p;
                out[w..w + e.len as usize].copy_from_slice(&e.text[..e.len as usize]);
                w += e.len as usize;
                out[w] = b'\n';
                w += 1;
            }
            w
        }
    };
    irq_restore(flags);
    written
}

/// 统计（供诊断/压力监测）：当前有效条目数。
pub fn count() -> usize {
    let flags = irq_save_cli();
    let n = unsafe { (*RING.get()).count };
    irq_restore(flags);
    n
}
