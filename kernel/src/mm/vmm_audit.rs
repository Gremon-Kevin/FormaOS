//! 周期性页表完整性审计(IRQ0 上下文运行,取证专用)。
//!
//! 背景:活体腐败(垃圾 PDE 写进活页表 / 活帧被静默偷走再转手)对
//! PMM 探针完全不可见——dec 1→0、free(refs==0)、重新 handout 三步
//! 都不触发任何告警;等崩溃 dump 看到的树早已是二阶腐败。本审计每秒
//! 对全部活进程的用户页表树做一次只读扫描,把第一现场压缩到 1 秒
//! 时间窗内,带时间戳/pid/名字上报:
//!   kind 0  GARBAGE —— present 表项的帧值不被 PMM 管理(≥4GB 用户
//!                        虚指被当物理帧 / PCI 洞 / 非静态低位值)。
//!   kind 1  FREED   —— 帧仍被 PTE 引用但分配位已清空:偷帧现场
//!                        (dec+free 已发生,重新 handout 即将发生)。
//!   kind 2  TBLREFS —— 用户半区表页 PMM 引用 ≠ 1(表页租约被破坏)。
//!
//! IRQ 上下文约束:零锁(进程表 try_lock 快照 + PMM 无锁快照读)、
//! 零分配(输出全走 serial_hex_line,不经 dmesg/堆)、不换 CR3(表页
//! 经高端别名直读——premap 覆盖全部管理 RAM;只有通过"帧值必须被
//! PMM 管理"校验的表页才会被解引用,垃圾帧绝不触碰别名)。

use super::*;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

/// 每 100 tick(1 秒)审计一轮。
const AUDIT_PERIOD: u64 = 100;
/// 每 3000 tick(30 秒)心跳一行,证明审计仍在运转。
const HEARTBEAT_PERIOD: u64 = 3000;
/// 命中上报上限(防腐败扩散后刷屏;继续审计但不打印)。
const HIT_CAP: u32 = 8;
/// 快照槽位数(活进程数上限)。
const MAX_PROCS: usize = 32;
/// 每轮(所有进程共享)的表项访问预算。审计跑在 IRQ0 里、不能让出
/// CPU——无界 4 级走查(腐败树最坏 256×512×512×512)会把整机楔死
/// 在 tick 里(cjk8 冻结根因)。正常进程的用户树只有几百~几千个
/// present 表项,25k 是 10×+ 余量;腐败树一旦超过预算立即截断并
/// 上报——「树异常巨大」本身就是腐败信号。
const AUDIT_BUDGET_VISITS: u64 = 25_000;
/// 垃圾叶判定阈值:用户叶帧 ≥4GB 一律垃圾(与崩溃树扫描一致)。
const LIM: u64 = 0x1_0000_0000;

static AUDIT_TICKS: AtomicU64 = AtomicU64::new(0);
static HITS: AtomicU32 = AtomicU32::new(0);

fn report(kind: u32, p: &crate::process::AuditProc, lvl: u32, va: u64, entry: u64, table: u64) {
    let hits = HITS.fetch_add(1, Ordering::Relaxed) + 1;
    if hits > HIT_CAP {
        return;
    }
    if hits == HIT_CAP {
        crate::idt::serial_hex_line("[AUDIT] muted (more hits follow) kind=", kind as u64);
        return;
    }
    let mut name8 = 0u64;
    for k in 0..8 {
        name8 |= (p.name[k] as u64) << (8 * k);
    }
    crate::idt::serial_hex_line("[AUDIT] HIT kind=", kind as u64);
    crate::idt::serial_hex_line("[AUDIT]  t_ms=", crate::time::millis());
    crate::idt::serial_hex_line("[AUDIT]  pid=", p.pid as u64);
    crate::idt::serial_hex_line("[AUDIT]  name8=", name8);
    crate::idt::serial_hex_line("[AUDIT]  lvl=", lvl as u64);
    crate::idt::serial_hex_line("[AUDIT]  va=", va);
    crate::idt::serial_hex_line("[AUDIT]  entry=", entry);
    crate::idt::serial_hex_line("[AUDIT]  table=", table);
}

fn audit_tree(p: &crate::process::AuditProc, budget: &mut u64, exhausted: &mut bool) {
    let p4 = p.pd_phys;
    if p4 & 0xFFF != 0 || !crate::pmm::frame_is_managed_relaxed(p4) {
        report(0, p, 4, 0, p4, 0);
        return;
    }
    if !crate::pmm::frame_in_use_relaxed(p4) {
        report(1, p, 4, 0, p4, 0);
        return;
    }
    if crate::pmm::get_refcount_relaxed(p4) != 1 {
        report(2, p, 4, 0, p4, 0);
    }
    let t4 = (PHYS_MAP_BASE + p4) as *const u64;
    unsafe {
        for i4 in 0..256u64 {
            let e4 = *t4.add(i4 as usize);
            if e4 & PTE_PRESENT == 0 || e4 & PTE_KSHARED != 0 {
                continue; // 内核嫁接共享结构(identity / MMIO 表)。
            }
            if *budget == 0 {
                *exhausted = true;
                return;
            }
            *budget -= 1;
            let f4 = e4 & ADDR_MASK;
            let va4 = i4 << 39;
            if e4 & PTE_HUGE != 0 {
                // 1GiB 叶:正常形态只可能是 KSHARED identity(已跳过)。
                if e4 & PTE_USER != 0 && !crate::pmm::frame_is_managed_relaxed(f4) {
                    report(0, p, 4, va4, e4, p4);
                }
                continue;
            }
            if !crate::pmm::frame_is_managed_relaxed(f4) {
                report(0, p, 4, va4, e4, p4);
                continue;
            }
            if !crate::pmm::frame_in_use_relaxed(f4) {
                report(1, p, 4, va4, e4, p4);
                continue;
            }
            if crate::pmm::get_refcount_relaxed(f4) != 1 {
                report(2, p, 4, va4, e4, f4);
            }
            let t3 = (PHYS_MAP_BASE + f4) as *const u64;
            for i3 in 0..512u64 {
                let e3 = *t3.add(i3 as usize);
                if e3 & PTE_PRESENT == 0 || e3 & PTE_KSHARED != 0 {
                    continue;
                }
                if *budget == 0 {
                    *exhausted = true;
                    return;
                }
                *budget -= 1;
                let f3 = e3 & ADDR_MASK;
                let va3 = va4 | (i3 << 30);
                if e3 & PTE_HUGE != 0 {
                    if e3 & PTE_USER != 0 && !crate::pmm::frame_is_managed_relaxed(f3) {
                        report(0, p, 3, va3, e3, f4);
                    }
                    continue;
                }
                if !crate::pmm::frame_is_managed_relaxed(f3) {
                    report(0, p, 3, va3, e3, f4);
                    continue;
                }
                if !crate::pmm::frame_in_use_relaxed(f3) {
                    report(1, p, 3, va3, e3, f4);
                    continue;
                }
                if crate::pmm::get_refcount_relaxed(f3) != 1 {
                    report(2, p, 3, va3, e3, f3);
                }
                let t2 = (PHYS_MAP_BASE + f3) as *const u64;
                for i2 in 0..512u64 {
                    let e2 = *t2.add(i2 as usize);
                    if e2 & PTE_PRESENT == 0 || e2 & PTE_KSHARED != 0 {
                        continue;
                    }
                    if *budget == 0 {
                        *exhausted = true;
                        return;
                    }
                    *budget -= 1;
                    let f2 = e2 & ADDR_MASK;
                    let va2 = va3 | (i2 << 21);
                    if e2 & PTE_HUGE != 0 {
                        // 2MiB 叶:窗口/控制台缓冲(huge-SHM)。首尾组成帧
                        // 必须仍在分配中——被偷的窗口帧在这里第一时间现形。
                        if e2 & PTE_USER != 0 && e2 & PTE_SHM != 0 {
                            if !crate::pmm::frame_is_managed_relaxed(f2) {
                                report(0, p, 2, va2, e2, f3);
                            } else if !crate::pmm::frame_in_use_relaxed(f2)
                                || !crate::pmm::frame_in_use_relaxed(f2 + 511 * 4096)
                            {
                                report(1, p, 2, va2, e2, f3);
                            }
                        }
                        continue;
                    }
                    if !crate::pmm::frame_is_managed_relaxed(f2) {
                        report(0, p, 2, va2, e2, f3);
                        continue;
                    }
                    if !crate::pmm::frame_in_use_relaxed(f2) {
                        report(1, p, 2, va2, e2, f3);
                        continue;
                    }
                    if crate::pmm::get_refcount_relaxed(f2) != 1 {
                        report(2, p, 2, va2, e2, f2);
                    }
                    let t1 = (PHYS_MAP_BASE + f2) as *const u64;
                    for i1 in 0..512u64 {
                        let e1 = *t1.add(i1 as usize);
                        if e1 & PTE_PRESENT == 0 || e1 & PTE_KSHARED != 0 {
                            continue;
                        }
                        if *budget == 0 {
                            *exhausted = true;
                            return;
                        }
                        *budget -= 1;
                        // 设备 MMIO 页(UC 映射)不适用 PMM 规则。
                        if e1 & PTE_PCD != 0 {
                            continue;
                        }
                        let fr = e1 & ADDR_MASK;
                        if !crate::pmm::frame_is_managed_relaxed(fr) {
                            if fr >= LIM {
                                report(0, p, 1, va2 | (i1 << 12), e1, f2);
                            }
                            continue;
                        }
                        // 普通用户叶(含 COW/SHM):帧必须仍在分配中。
                        // 已归还 = 偷帧现场(映射未摘除帧已进空闲池)。
                        if !crate::pmm::frame_in_use_relaxed(fr) {
                            report(1, p, 1, va2 | (i1 << 12), e1, f2);
                        }
                    }
                }
            }
        }
    }
}

/// 由 PIT tick 驱动(每 10 ms 一次);内部计数,每秒审计一轮。
pub fn timer_tick_audit() {
    let n = AUDIT_TICKS.fetch_add(1, Ordering::Relaxed) + 1;
    if n % AUDIT_PERIOD != 0 {
        return;
    }
    let mut procs = [crate::process::AuditProc {
        pid: 0,
        name: [0; crate::process::PROC_NAME_LEN],
        pd_phys: 0,
    }; MAX_PROCS];
    let count = match crate::process::snapshot_for_audit(&mut procs) {
        Some(count) => count,
        // 进程表被(被打断的上下文)持有:本轮跳过,不冒死锁风险。
        None => return,
    };
    if n == AUDIT_PERIOD {
        crate::idt::serial_hex_line("[AUDIT] armed procs=", count as u64);
    }
    {
        let c = crate::percpu::cpu_id() as usize;
        crate::diag::emit(
            crate::diag::Domain::Boot,
            0xD1,
            ((crate::sched::current_pid() as u64) << 32) | crate::sched::current_tid() as u64,
            crate::idt::LAST_TRAP_RIP[c].load(Ordering::Relaxed),
            (crate::idt::LAST_TRAP_INT[c].load(Ordering::Relaxed) & 0xFFFF)
                | (crate::idt::EPI_STAGE[c].load(Ordering::Relaxed) << 32),
        );
    }
    // 每轮共享一份预算;任一进程的树把它耗尽即截断本轮走查。
    let mut budget = AUDIT_BUDGET_VISITS;
    let mut exhausted = false;
    for p in procs.iter().take(count) {
        audit_tree(p, &mut budget, &mut exhausted);
    }
    if exhausted {
        // 一秒最多一行:树大到 25k 表项还没走完,本身就是腐败证据
        // (正常用户树几百~几千项),截断保住 tick 时限,不刷屏。
        crate::idt::serial_hex_line("[AUDIT] budget exhausted procs=", count as u64);
    }
}
