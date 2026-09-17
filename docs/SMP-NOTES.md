# FormaOS SMP 阶段 4 第一块：AP 进调度器 + 负载均衡

对应 P4（新一批 patch）。目标：让 AP 从「上线后空转」变成「真正的调度器
成员」。前置（P2/P3/P3.5）已备好：per-CPU runqueue、per-CPU need_resched /
trapframe / tick_slice、定时器堆。

## 本块内容

| 文件 | 改动 |
|---|---|
| `gdt.rs` | **per-CPU GDT+TSS**：`GDTS[64]`，每核一份（entries + TSS）。AP 中断进 ring0 用 AP 自己的 TSS.rsp0（单份 TSS 会让 AP 中断用 BSP 的内核栈，崩） |
| `apic.rs` | `register_cpu(cpu_id→apic_id)` 映射表（BSP=0 在 init_bsp 登记，AP 在 ap_main 登记）；`send_ipi(cpu_id)` 跨核唤醒 IPI（fixed delivery, vector 40） |
| `sched.rs` | `tick_ap()`（APIC timer 驱动本核时间片/重调度）；`idle_loop()`（AP 的调度空闲循环）；`steal_work()`（idle 时从最忙核偷最高优先级线程，Haiku 2008 思想最小版） |
| `idt_entry.rs` | `apic_timer_handler` → 调 `sched::tick_ap()`（不再只计数） |
| `smp.rs` | `ap_main`：登记 apic_id → 用 trampoline 传入的 stack_top 设本核 TSS.rsp0 → 进 `idle_loop()`，不再 `sti;hlt` 空转 |

## 语义与锁序

- 全局单调时钟仍由 BSP 的 PIT 推进（`time::tick` 只在 IRQ0）；AP 的
  APIC timer 只驱动本核调度，不推进全局时钟 → 所有核读同一 TICKS，一致。
- `steal_work` 在关中断下执行；`effective_priority_of` 取进程表锁（锁序
  1→2 合法：runqueue 是关中断保护的第 1 级，进程表是第 2 级）。
- 跨核唤醒：`send_ipi` 的目标核若在 `sti;hlt`，会被 vector 40 中断唤醒，
  其 handler 置 need_resched，trap 返回路径进调度器。

## P4.5 已完成（跨核原子队列 + 唤醒亲和 + balance-on-spawn）

| 项 | 实现 |
|---|---|
| 跨核原子 runqueue | `with_rq(cpu, f)`：本核关中断 + 目标核自旋锁，全部 rq 操作（enqueue/dequeue/remove/count/steal）走此通道。单锁不嵌套；持锁只做纯内存队列操作，不碰进程表锁 → 无死锁环 |
| 唤醒亲和 | `Thread.last_cpu`（pick_next 切换时更新）；sleep 到期 / wake_thread 入队 `last_cpu`，跨核补 `send_ipi` 唤醒 |
| balance on spawn | `rq_enqueue_balance`：spawn_thread / 进程主线程入队最闲核 + IPI |
| steal 升级 | band 迁移（`dequeue_highest_band`/`enqueue_band`），不再查进程表/优先级 → steal 纯队列操作，锁序风险归零 |

## 诚实边界（还没做，为什么）

| 项 | 状态 | 说明 |
|---|---|---|
| 周期 balance | 未做 | 目前只有 idle steal + spawn 平衡；长期运行单核过载靠唤醒亲和缓解 |
| 跨核唤醒的持锁 IPI | 未做优化 | wake 路径在进程表锁内直接 `send_ipi`（icr_wait 最坏数 µs）；如需极致持锁时间可改 deferred-IPI 批处理 |
| NMI watchdog | 未做 | 需本地 APIC NMI，与 tickless 同批 |
| 单核运行验证 | 受限 | 单核 QEMU 不启动 AP；P4/P4.5 仅完整构建验证（`build-no-uutils` EXIT=0）+ 逻辑审查，跨核路径需多核 QEMU `-smp N` 验证 |

## 路线图（剩余）

1. 周期负载均衡（非仅 idle steal）
2. deferred-IPI 批处理（缩短进程表锁持锁时间）
3. NMI watchdog + tickless（hrtimer 纳秒级，需 TSC 校准）
