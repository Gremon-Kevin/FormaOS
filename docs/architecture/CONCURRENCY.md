# FormaOS 并发与锁设计规范（P1+P2+P3）
> 本文档是内核并发机制的唯一权威约定。改锁、改优先级、改调度前先读它。
> 设计立场：**撷百家之长，不翻版任何一家**——取 seL4/QNX 的消息传递与
> 零拷贝、NT 的上下文分层思想、FreeBSD/XNU 的自适应与锁交接、illumos 的
> 优先级继承、BeOS/Haiku 的 port 消息化与媒体确定性、RTOS 的 tickless 省电，
> 最终以 Rust 所有权/类型系统落地为 FormaOS 自己的模型。
> P2 起调度器不再扫进程表：per-CPU runqueue + turnstile + 链式 PI + halt idle。
## 1. 锁原语分层（P2 现状）
| 原语 | 语义 | 适用上下文 | 临界区 | 出处思想 |
|---|---|---|---|---|
| `IrqSpinLock`（`sync::spinlock::SpinLock`） | cli + 自旋，栈式中断恢复 | 中断/IRQ、调度器内部 | 必须 < 1µs | NT IRQL 的同构简化 |
| `Mutex`（`sync::Mutex`） | 可睡眠；adaptive 前缀自旋 → park；handoff；turnstile 按优先级排队；链式 PI；debug 超时 panic | 进程上下文（syscall/trap 边界） | 可长，但不得在 IRQ 用 | FreeBSD adaptive + XNU handoff/turnstile + illumos PI |
| `RwLock` | 读写锁 | 进程上下文 | 短 | 通用 |
| `Condvar`（`sync::Condvar`） | 条件等待，lost-wakeup 安全 | 与 Mutex 配套 | — | Pthread/C11 |
| `Once` | 一次性初始化 | 启动期 | — | 通用 |
| 原子/`Atomic*` + per-CPU | 无锁计数、per-CPU 状态、runqueue | 任意 | — | Linux/通用 |
**锁放置规则**：动态锁为主（锁是对象字段，随对象建/毁）；静态只允许
per-CPU 结构（CPU 数固定）与全局热表分片（port/namespace/PMM shard，锁粒度=桶）。
禁止"一把全局锁盖多个对象"（历史形态，逐 P 阶段拆除）。
**中断状态不变式**：任何 `cli`+自旋型的取锁/试锁，退出（含**失败**路径）
时只能**恢复进入时保存的 RFLAGS**，绝不裸 `sti`。裸 `sti` 会把中断状态
从"IRQ 上下文（IF=0）"改成"开中断"：电平触发的设备中断线仍有效时，
这次 IRQ 会在处理程序内部立刻重入，逐层嵌套直到内核栈耗尽（#DF）。
内核 `SpinLock::try_lock` 与 kmod 侧 `ksupport::SpinLock::try_lock`
都必须走 `pushfq/pop {flags}` 恢复（2026-11-29 修复：virtio-gpu 的
INTx 处理程序在 `try_lock` 失败时裸 `sti`，`SET_SCANOUT` 翻页期间
恰好撞上持锁的 present 路径 → 42 号向量无限嵌套 → 栈溢出）。
## 2. 全局锁序（禁止反序获取）
```
level 0  同步原语内部（SpinLock/Mutex inner/Condvar waiters/LOCK_OWNERS）
level 1  每 CPU 调度状态（runqueue，P2 落地；靠关中断保护，不取锁）
level 2  进程表（process::table）
level 3  内存管理（PMM/VMM，P3 落地）
level 4  文件系统（sb/inode，P4 落地）
level 5  IPC 表（port/namespace shard）
```
- 只能小号 → 大号获取；反序即 bug。
- 例外：`IrqSpinLock` 持有期间禁止再取任何 level ≥ 1 的锁
  （IRQ 上下文只许 level 0 和原子）。
- level 0 内部固定序：Mutex inner → LOCK_OWNERS；取进程表锁（level 2）
  必须在其后（propagate_boost 内部先取进程表锁、返回即释放，再取
  LOCK_OWNERS，两者不嵌套）。
- 动态锁只是"对象生命周期动态"，**层级关系静态定死**。
## 3. 线程优先级（P1 落地）
- 范围 `0..=255`，`u8` 存储；数值大 = 优先级高。
- 默认 `128`（交互带）。分带布局（对齐 BeOS 实时带 + macOS QoS 语义）：
| 带 | 范围 | 用途 |
|---|---|---|
| 实时/媒体 | 224..=255 | 音频/视频线程，确定性优先（P2 起与延迟预算挂钩） |
| 交互/前台 | 160..=223 | UI、编辑器、交互任务 |
| 默认 | 96..=159 | 普通任务（128 为默认值） |
| 后台 | 32..=95 | 编译、索引、批处理 |
| 空闲 | 0..=31 | idle 清理 |
- 调度选择：runqueue 按 **effective priority**（`priority + prio_boost`）
  选最高者；同优先级保持 round-robin（带内 FIFO）。
- API：`sched::set_thread_priority(pid, tid, prio)`（内核内部）；
  syscall 入口留 P2。
- 继承：fork/exec 默认继承父线程 priority（P1 暂为默认 128，P2 补）。
## 4. 调度器（P2 落地：per-CPU runqueue）
- **结构**：每 CPU 一个 `RunQueue` = 8 个优先级带（`prio >> 5`）× 带内
  FIFO `Vec<(pid, tid)>` + 64 位非空位图。选择 O(1)：
  最高非空带 → 带头。band 7 放实时/媒体，单次 64 位比较即优先。
- **状态机**：线程在队列中 ⇔ Runnable；被选出 = Running（出队）；
  block/exit 必须出队；唤醒/sleep 到期/spawn 必须入队。
  入队优先级 = 当时的 effective priority。
- **保护**：队列是 per-CPU 状态（level 1），靠**关中断**保证原子性，
  不取锁（单核精确；SMP 阶段只需跨核唤醒加 IPI，无需全局队列锁）。
- **入口**：`rq_enqueue`/`rq_dequeue_highest`/`rq_remove`（sched.rs）。
- **行为不变性**：P1 轮转语义（同优先级 FIFO）由"带内 FIFO + 每次
  从带头取"保持；单线程系统继续跑当前线程（队列空 + 当前可运行）。
## 5. 优先级继承（P2 链式）
- 线程字段：`priority`（基优先级）+ `prio_boost`（继承加成，默认 0）
  + `pi_waiting_on: Option<u64>`（当前停在的锁地址，None 表示未等待）。
- 等待队列 turnstile 化：`MutexInner.waiters` 按登记时 effective
  priority **降序**排列（同优先级保持 FIFO）；handoff 总是交给
  **队首 = 最高优先等待者**。注意：这是有意的公平性让位（XNU/
  illumos turnstile 同款），不是 bug。
- **链式传播**（`propagate_boost`）：等待者登记时把需求沿 owner 链
  上溯——owner 自身停在另一把锁上（`pi_waiting_on` + 全局登记表
  `LOCK_OWNERS` 反查该锁 owner）则递归提升；深度上限 8 层防环。
- **降级**：unlock 清 owner boost 后，若 owner 还在等别的锁，用其
  已降低的 effective priority 重传下游（`demote_propagate`），链上
  残留提升随各锁逐个释放自然消退。
- **效果（单核）**：高优等待者的需求穿透整条锁链，链上所有持锁者
  都被提到至少该优先级 → 尽早释放 → 高优者被唤醒。完整闭环。
- `lock_spin`（IRQ/bootstrap 路径）不设置 owner、不参与 PI——
  IRQ 上下文禁止取进程表锁（level 2）。
## 6. 省电 idle（P2 落地：halt-on-idle）
- 队列空且当前线程不可运行（Blocked/Exited）→ `sti;hlt` 睡到下一
  个中断；醒来重选。嵌套中断（内核帧上进入）被 pick_next 入口的
  `frame_returns_to_user` 挡回，只 iret 到 hlt 之后，不会递归切换。
- `wake_thread` 现在会置 need_resched，IRQ 上下文唤醒（如 AHCI 完成）
  立即对调度可见。
- 周期 PIT tick 仍保留（100Hz 唤醒检查）；APIC one-shot tickless
  （deadline 驱动、按 sleep_until 提前唤醒）留 P3。
## 7. 铁律（违反 = 死锁/竞态）
1. 中断上下文只碰 `IrqSpinLock` 与原子；永不取 Mutex。
2. 持任何锁期间禁止 sleep/调调度器切换（Mutex 的 park 路径除外，
   它由锁本身管理）。
3. 锁内禁止调用未知代码（回调、驱动入口）。
4. 持锁序小号锁时，绝不反向取大号锁。
5. 动态锁销毁前必须保证无持锁者、无等待者（引用计数）。
6. runqueue 操作必须在关中断上下文（或本 CPU 任意上下文——中断
   只会延迟不会破坏本 CPU 队列；跨 CPU 操作禁止，SMP 后走 IPI）。

## 7.1 可睡眠等待的唯一协议：park → 复检 → yield

内核里"主动让出直到条件成立"只有一套写法（Mutex/condvar 与内核等待点
共用）：

1. 在受保护结构里登记等待（Mutex waiter / 端口等待的
   `ipc_wait_kind`+`ipc_wait_id`）；
2. `park_current_prepare()`：**只有仍 Running 时**才降级为 Blocked 并清
   owner。返回 `false` = 唤醒已在窗口内到达（线程已被置 Runnable/入队），
   此时**绝不能让出**；撤销队列项后回到第 1 步重试；
3. park 成功后复检条件，已满足则自置 Running + `rq_remove_all` 后继续；
4. `yield_current()` 真正切走；唤醒方（端口入队扫描 / condvar broadcast）
   用 `enqueue_woken` 统一置 Runnable 并优先入本核队列。

禁止的旧写法：先手工 `t.state = Blocked`，再在循环里 `yield_current()`。
那样线程处于"Blocked 但仍在运行"，另一核的唤醒会把它同时排进队列，并在
原核尚未完成切换时执行同一份内核栈 —— 只在 SMP 下暴露，表现为
dynlinker/login 偶发读不到文件。

## 7.2 内核栈恢复原语（service RPC 无重放）

默认恢复点是**用户 TrapFrame**：`kstack_rsp` 指向 TrapFrame，激活路径校验
`rip/cs` 并 iretq 回用户态（`pick_next` 同理）。所以多数内核阻塞只能"回退
用户 RIP + 重放 syscall"。

service RPC 的"发送请求 → 解析响应"不能重来，因此补了**内核栈恢复**：

- park 时把内核 RSP 存进一个 **`cs=0x08`（ring0）的合成 TrapFrame**，
  占本线程内核栈顶的固定帧槽（`kernel_stack_top - sizeof(TrapFrame)`）；
- 唤醒仍走统一出口 `kti_return_frame`：它对 ring0 帧**只弹寄存器 +
  iretq**（不切 CR3）。帧的 `rip` 指向 `forma_kernel_resume_iret`，`rax`
  携带保存的内核 RSP；trampoline 恢复 rsp、弹出 callee-saved、`ret` 回到
  `park_kernel_switch()` 的调用点，内核继续执行。
- 帧写入顺序有约束：**先写 rsp/rax，最后写 rip**。任何"写了一半"的帧都会
  被 `code_ptr_valid(rip, cs)` 判为非法，激活方拒绝恢复（不会 iret 野址）。
- 合成帧覆盖栈顶的用户 TrapFrame：调用方在第一次切走前备份，每次恢复后
  立刻写回并 `set_current_trapframe()`。
- 切走前 `mark_transit_switch()` 标 `in_transit`，别的核在切换完成前不得
  用旧帧恢复本线程；本核下一个调度点（`pick_next`/`activate_*` 入口的
  `clear_in_transit`）清标记并把它放回队列。

限制：只用于 service RPC 这类必须原栈继续的等待。Mutex/condvar 仍用原有
park + 用户态重试语义；两种恢复模式不混用。

## 7.3 service RPC：私有回复端口 + 按线程在途记录

`/dev` `/sys` RPC 的每个请求都新建一条**私有回复端口**（请求帧的
`caps[0]` 携带其 PortSend 能力，服务只能回到请求者自己的端口）。在途请求
按 `(pid, tid, kernel_stack_top)` 记账（`Flight`），保存 corr、op/offset/
path、回复端口与起始 tick：

- 多进程/多线程可在同一通道并发 RPC，迟到响应只会落到一个已关闭的端口
  （EPIPE），不会串到别人的调用；
- 等待用 §7.2 的内核栈恢复，**不重放**；`Flight` 保证即使中途放弃也不会
  再把迟到响应当成自己的；
- 超时（`SVC_TIMEOUT_TICKS` / 调用方指定）删除记录并关闭端口；
- 诊断：`Sched 0x90`（进入等待/实际阻塞）、`0x93`（跨核唤醒）、
  `0x94`（等待超时）；`Vfs 0x55`（服务未发布）、`0x56`（open_check 失败，
  含 errno 码/路径长度/pid）。

## 8. 调试与检测
- `Mutex::lock_spin` 在 `debug_assertions` 下自旋超 `SPIN_TIMEOUT`
  次即打印 owner (pid/tid) 并 panic —— 死锁当场暴露。
- 每个 Mutex 记录 owner；`effective_priority_of`/`pi_waiting_on_of`
  可随时查询。
- **lockdep-lite**（`sync/lockdep.rs`，已落地）：
  - 每核定长持锁栈（lock 地址 + 获取点 file:line + proc/IRQ 上下文）；
  - 同核递归：`[LOCK] REENTRY` 附带整条持锁栈；
  - IRQ 规则：IRQ 在“本核仍持有进程上下文锁”时进入、IRQ 返回时
    held 计数未回到入口快照、真正切换线程时仍持锁，均报
    `Sync 0x0005/0x0006/0x0007` 并打印现场；
  - 可睡眠原语（`Mutex::lock`/`lock_or_park`/`BlockGate::acquire`）
    在 IRQ 上下文被调用时先报 `Sync 0x0008`；Mutex 退化为 `lock_spin`，
    绝不把中断处理程序 park 走。
- **锁序图**（lockdep-lite 的第二层）：
  - 节点 = `SpinLock` 地址（256 槽），边 = “持有 A 时获取 B”；
    边只取**直接嵌套**（held 栈最后一把锁 → 新锁），传递序由图路径表达；
  - 加边前先查 `B → … → A`，能到达即报告 `[LOCK] ORDER CYCLE` +
    `Sync 0x000A`（附新边、已有路径、本核持锁栈）；
  - 每核 64 槽直接映射的已确认边缓存（O(1) 命中），命中不碰全局图；新边用独立 raw
    test-and-set（不经过 lockdep 自身），锁内只做定长位图运算，打印在
    放锁之后；图满（`Sync 0x000B`）、抢锁超时（`0x000C`）只放弃记录，
    绝不阻塞；
  - `Sync 0x000D` 是“锁序图首次工作”的探针（a = 已登记节点数），
    `0x000E` 是节点数 64/128/192 的里程碑；
  - 局限：静态锁按地址识别节点；堆上动态锁按“类型 + 获取点”建类，避免
    地址回收留下旧边。Mutex park 与 service RPC 回复等待已纳入等待环检测
    （`Sync 0x20`）：namespace 记录服务 owner pid，RPC waiter→service 建边；
    纯 timer/port completion 没有稳定生产者身份，仍未建边。
  - **启动引导窗口不建图**：`pmm::init`/`enable_high_memory`/
    `for_each_frame_range` 在单线程、无中断的窗口里会持 PMM 锁分配堆
    内存（PMM→heap），而运行时堆扩展是 heap→PMM；两者都真实但启动期
    没有并发等待。`main` 在 `premap_high_map` 之后调用
    `lockdep::arm_order_graph()`，此后运行时的 PMM→heap 仍会闭合环并
    报告。
- **KASAN-lite**（不依赖编译器插桩）：
  - 堆：每个分配块尾部 16 B redzone；free 后先 poison 并进入每核
    quarantine 环（32 KiB/核），到期/淘汰时校验 poison，抓越界写与
    UAF 写（`Mm 0x20/0x21/0x22`）；
  - PMM：`free_frame` 先进入 256 帧退休环（200 ms，tick 驱动），到期
    才真正 `mark_free`；环满/分配失败强制排空，检疫期不会造成 OOM
    （`Mm 0x30/0x31`）。
- **编译器 KASAN 暂不启用**：nightly 1.101 接受
  `-Zsanitizer=kernel-address` 并生成 `__asan_*` 调用，但
  `x86_64-unknown-none` 没有随工具链提供的 kernel-address 运行时
  （无 shadow 映射、无 `__asan_load/store/report` 实现），`-Zbuild-std`
  还必须用同一 sanitizer 重建 `core`。自己补运行时属于另建一套
  KASAN，不是“编译器 KASAN”；在补齐前不做，避免伪 KASAN。
- 锁序图后续可加：动态锁按“类型 + 获取点”建类（现在按地址），以及
  跨 CPU 的“等待环”建模（需要把 Mutex park 也纳入）。
## 9. 各子系统锁 map（P3 状态 + 路线图）
| 子系统 | 现状 | 目标/后续 | 阶段 |
|---|---|---|---|
| 调度器 | per-CPU runqueue + turnstile + 链式 PI + halt idle ✅ | APIC one-shot tickless（deadline 驱动） | P3 推迟 |
| PMM | 去双锁，单 `PMM` 锁 ✅ | NUMA/SMP 后按 node 分片 | P3 完成 |
| VMM | 页表锁 64 分片（按 pid）✅ | 内核映射 `KMAP_LOCK` 独立分片 | P3 部分 |
| 堆 | per-CPU magazine（小对象/大对象尺寸类）+ 全局后备 ✅ | NUMA node 分片 | P3 完成 |
| FS | sb 锁（`REDOX`）+ 页缓存 16 分片 ✅ | per-inode 并行受制 redoxfs 0.9 `&mut` 事务模型（第三方），换自带 FS 后落地 | P4 部分 |
| IPC | port/namespace 已分片 ✅ | SPSC 无锁数据通道 + 所有权移动消息 | P4 |
| 时钟 | AtomicU64 ✅ | SeqLock 无必要（单值原子读不撕裂），不做 | 关闭 |
| QoS | `SYS_SCHED_SETPARAM`(201) + fork/clone 优先级继承 ✅ | 用户态调度策略接口（sched_setscheduler 类） | P4 |
| SMP | per-CPU runqueue + AP 唤醒 + 跨核唤醒/TLB IPI（0xF0/0xF1）+ `steal_work` 空闲窃取 ✅ | 更细的 NUMA/affinity 调优 | 已落地 |

**P3 阶段明确的推迟决策（不是遗漏，是工程取舍）**：
- **堆 per-CPU arena**：小对象/大对象 per-CPU magazine 已落地；NUMA node
  细粒度分片仍推迟到多节点硬件。
- **APIC one-shot tickless**：与 per-CPU 定时器/SMP 紧密耦合，单核做 APIC
  one-shot 会在 SMP 时重写；halt-idle 已拿到主要省电收益，deadline 驱动
  留阶段 4。
- **SMP 阶段 4**：无多核测试环境，per-CPU 结构已铺路（runqueue/分片锁），
  跨核 IPI 与负载均衡是独立大工程，单独推进。
- **时钟 SeqLock**：TICKS 是单值 AtomicU64，x86_64 上读不撕裂，SeqLock
  只对"多字段复合读"有意义——关闭。
- **redoxfs inode 并行**：redoxfs 0.9 的 `&mut FileSystem` 事务模型使所有
  操作天然串行于 sb 锁；这是第三方 crate 的 API 约束，不 fork 不改它，
  等自带 FS 或上游变化后再做 inode 级并行。
## 10. 术语与来源
- **adaptive**：先短暂自旋再睡眠（FreeBSD `adaptive mutex`）。
- **handoff**：unlock 直接把锁预留给队首，省唤醒→重抢（XNU `lck_mtx`）。
- **turnstile**：按优先级排序的睡眠队列 + 继承（illumos/XNU）。
- **runqueue（banded）**：优先级带 + 位图 + 带内 FIFO（Haiku 2008
  调度器 / Linux O(1) 同款思想，P2 采用）。
- **IRQL**：NT 的中断请求级别；本内核以 cli/栈式恢复简化实现。
- **port**：BeOS/Haiku 的内核消息端口，本内核 `port.rs` 的分片表即其形态。
