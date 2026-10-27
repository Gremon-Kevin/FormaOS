# 设计提案 0002：统一「定时等待」原语

状态：**DRAFT — 等待批准，不进入实现。**
日期：2026-10-27。
前置：`0001-modern-infrastructure.md`（已批准方向）、`architecture-review-2026-10-26.md`（缺陷编号）、
`posix-infrastructure.md`（POSIX 缺口）。
范围：内核 futex 超时语义、libsystem 阻塞原语收敛、超时类 syscall 的统一实现骨架。
不包含：waitqueue/continuation 对象化、epoll/io_uring 式 ABI、VFS 重构。

---

## 0. 一句话

把所有「等到某个条件或到点」的阻塞点，收敛到**一个**内核原语：**带绝对截止点的可重放阻塞**。
本提案只做第一块——`FUTEX_WAIT` 的超时——但它定义的语义（截止点跨重放保持、唤醒不裁决、
重放统一返回）后续 `pselect/ppoll/aio_cancel/port_recv_timeout` 全部复用。

## 1. 依据（不重复问题描述）

| 文档条目 | 本提案对应章节 |
|---|---|
| 架构审阅 C6「阻塞 = 重放整个 syscall」 | §3.3 |
| 架构审阅 G3「tickless 但超时粒度仍是 tick」 | §3.2 |
| 架构审阅 I1「`SYS_BRK`… 等幽灵调用」中的等待类语义 | §4 |
| `posix-infrastructure.md` P1-4「pselect/ppoll 只补信号掩码语义」 | 见 §9 非目标 |
| `0001` §3.2「reactor 用 POSIX `poll`」/ §7 P1 验收 | §6 |

现状三个具体事实（用于对齐实现，不是新结论）：

1. `sys_futex` 的 `WAIT/WAIT_BITSET` 分支不使用 `timeout` 参数（`kernel/src/syscall/syscall.rs:1109`）。
2. 阻塞靠 `block_and_restart_syscall()` 回退 `rip-2` 重放（`syscall.rs:315`）。
3. 已有正确范式：`Thread::poll_deadline_ns`（`process_types.rs:254`）+
   `sleep_until_deadline_restart()`（`sys_time.rs:111`）——**截止点跨重放保持**。
   本提案把该范式从 `poll` 泛化到 futex，而不是发明第二套机制。

## 2. 目标 / 非目标

目标：

- `FUTEX_WAIT` / `FUTEX_WAIT_BITSET` 具备 POSIX/Linux 语义的超时返回（`ETIMEDOUT`）。
- libsystem 的 `pthread_cond_timedwait` / `pthread_join` 不再用 1ms 轮询。
- 超时精度由定时器堆（ns）决定，**不再**由 tick 或轮询步长决定。
- `timeout = NULL` 路径字节级不变（可单点回滚）。

非目标（本阶段明确不做）：

- 不做内核 `waitqueue` 对象/DMU（属于 C6 的完整解，需单独提案）。
- 不做 `pselect/ppoll` 原子信号掩码（P3 再做，复用本原语）。
- 不改 syscall 编号、不改用户 ABI 布局。
- 不做 futex 优先级继承（chain PI 已在 `pi_waiting_on` 有雏形，另行处理）。

## 3. 设计

### 3.1 数据模型

`Thread` 增一个字段，与 `poll_deadline_ns` 同构：

```rust
/// FUTEX_WAIT/WAIT_BITSET 的绝对截止（单调 ns，0 = 无在途超时）。
/// 跨 syscall 重放保持；由重放入口统一裁决并清零。
pub futex_deadline_ns: u64,
```

不新增内核对象、不新增全局锁。状态仍归属 `Process`/`Thread`（现有 `PROCS` 锁域内），
沿用锁序 2（进程表）→ 3（定时器堆）。

### 3.2 参数解析与时钟换算

| op | `timeout` 解释 | 基准 |
|---|---|---|
| `FUTEX_WAIT` | 相对 `timespec`（NULL = 永久） | 单调 |
| `FUTEX_WAIT_BITSET` | 绝对 `timespec` | 单调 |
| + `FUTEX_CLOCK_REALTIME` | 绝对 `timespec` | 实时（`realtime_now()` 换算到单调） |

规则：

- 负 `tv_sec` / 负或 `>= 1e9` 的 `tv_nsec` → `EINVAL`。
- 相对超时为 0 → 语义是「只探测一次」：仍执行一次值比较，`EAGAIN` 或立即 `ETIMEDOUT`，
  **不入睡**。
- 绝对截止已过期 → 不入睡，直接 `ETIMEDOUT`。
- 换算后统一为 `now_ns` 基准的绝对 ns，避免重放时因「相对 → 绝对」重复换算而把超时窗口推后
  （这与 `poll_deadline_ns` 修掉的是同一个 bug 类）。

### 3.3 重放模型下的状态机

阻塞入口（每次重放都会重新进入 `sys_futex`）：

```
解析 dl（0 表示无超时）
读用户字 → != expected ? → EAGAIN（并清 futex_deadline_ns）
若 dl != 0:
    if now_ns >= dl      → 清状态, return ETIMEDOUT
置 futex_addr / futex_bitset
若 dl != 0: futex_deadline_ns = dl; sleep_until = dl; timer::cancel_for + add; arm_timer_deadline_ns(dl)
block_and_restart_syscall()      // 不变
```

唤醒路径（`FUTEX_WAKE` / 定时器到期 / tick 自愈强制唤醒）**只做一件事**：
`Blocked → Runnable` + 入队 + (跨核 IPI)。**不判断也不清除** `futex_deadline_ns`。

因此三类唤醒（值变了、超时了、虚假唤醒）在重放入口被统一裁决，不存在
「检查截止 → 睡着 → 截止恰好到达」的丢失唤醒窗口。

关键约束（沿用 `0001` 与现有实现的既有结论）：

- 定时器条目注册与 `Blocked` 置位必须在**同一次**进程表锁内完成（无丢失唤醒）。
- 重放不得 `cancel + add` 定时器（`sys_time.rs:105` 注释记录过实测后果：tty 偶发不出 prompt）。
  只有首轮（`futex_deadline_ns` 由 0 → 非 0）才装定时器，后续重放只阻塞。

### 3.4 libsystem 侧收敛

| 函数 | 现状 | 改为 |
|---|---|---|
| `pthread_cond_timedwait` | 1ms `clock_nanosleep` 轮询 | 一次 `FUTEX_WAIT_BITSET`，`abstime` 直接传递 |
| `pthread_cond_wait` | futex 等 `u64` 序号却按 `i32` 等（字宽不一致） | 序号统一为 `i32`，`FUTEX_WAIT` |
| `pthread_condattr_setclock` | 无条件 `return 0`（假成功 → std 传 MONOTONIC 截止） | 真存 clock id（cond 边表，做法同 `pthread_attr_bind`）；不支持返回 `ENOTSUP` |
| `pthread_join` | 轮询 + 固定窗口 | 带截止的 futex 等待（`PTHREAD_EXIT_SEQ`） |

不变量：**库不再猜时钟**。`abstime` 的基准完全由 `pthread_condattr_setclock` 决定，与 POSIX 一致。

### 3.5 为什么不选另外两条路

- **继续用户态轮询**：每 waiter 每秒约 1000 次唤醒，代价随时钟分辨率线性上升；与 G3「tickless
  却按 tick」自相矛盾；且无法给出真实 `ETIMEDOUT`（现在的实现靠 `dl_ns < 1e18` 猜时钟）。
- **现在就上内核 waitqueue 对象**：会同时改 futex/port/pipe/socket 四类等待者，超出一次可验收的
  变更体量，且与 VFS 重构耦合。本提案给出的「截止点 + 重放裁决」是 waitqueue 的**子集**，
  将来替换时用户态 ABI 不变。

## 4. ABI 与兼容性

- syscall 编号、寄存器约定、`timespec` 布局均不变。
- `FUTEX_WAIT` 的「`timeout` 被忽略」是**实现缺陷而非契约**，故不涉及版本化。
- 唯一可观察变化：带 `timeout` 的 `FUTEX_WAIT` 由「永久阻塞」变为「到点返回 `ETIMEDOUT`」。
  现有调用方（libsystem 全部等待者）都是「循环重试」模型，`ETIMEDOUT` 只会让循环退出得更早，
  不会引入新错误路径。
- 不需要 libc/std/dynlinker 同步重编（无头文件/布局变更）。

## 5. 实施步骤（每步独立可回滚）

| 步 | 内容 | 验收 |
|---|---|---|
| S0 | 先提交当前未提交的安全模型 v1 工作树，跑一次基线并归档 | `build_debug.log` 同款复现记录（应为 `cv-timeout` 红灯） |
| S1 | `Thread::futex_deadline_ns` + 参数解析 + `ETIMEDOUT` 裁决（不改任何调用方） | `enosys` 现有断言（`pthread_cond_timedwait → ETIMEDOUT`）保持通过 |
| S2 | libsystem condvar 改 futex；保留旧轮询实现在一个分支后 | `asynctest` 的 `cv-timeout` 在 ~30ms 返回 `timed_out=true` |
| S3 | 删轮询 + `pthread_condattr_setclock` 真实现 + 序号字宽修正 | `stdthread` / `lockstress` / `schedstress` / `ptystress` |
| S4 | 重开 `tokio::time` feature | `asynctest: ALL GREEN`（`0001` §7 P1 门槛） |
| S5 | 回写 `0001` §7 与 `posix-infrastructure.md` §3 | 文档状态与实际一致 |

## 6. 测试矩阵

| 用例 | 断言 |
|---|---|
| `enosys` | `pthread_cond_timedwait` 到点返回 `ETIMEDOUT`；`EINVAL` 边界（负 ns） |
| `asynctest` | `cv-timeout timed_out=true`、`timer ok`、`ALL GREEN` |
| `stdtest` | std `Condvar::wait_timeout` 语义（超时/唤醒/虚假唤醒） |
| `stdthread` | `Thread::join` + `park_timeout` |
| `schedstress` / `lockstress` | 高频 futex 唤醒下无丢失唤醒、无重复入队 |
| `ptystress` | 阻塞 I/O + 超时并存时 tty 不挂死（历史回归点） |
| 新增 `futexprobe` | 四种组合：相对/绝对 × 单调/实时；超时 vs 唤醒竞争（各 1000 次） |

`futexprobe` 是**唯一新增**测试程序，其余全部复用现有用例。

## 7. 风险与回滚

| 风险 | 表现 | 缓解 |
|---|---|---|
| 重放时误清截止点 | 超时窗口被无限推后 | 截止点只由重放入口清零；`futexprobe` 竞争用例覆盖 |
| 定时器条目重复入堆 | 虚假唤醒 + 堆增长 | 仅首轮装定时器；`timer::cancel_for` 保 ≤1 活条目 |
| 唤醒与超时同时发生 | `ETIMEDOUT` 与 `EAGAIN` 二选一不确定 | POSIX 允许二者之一；调用方必须重查条件（现有代码已如此） |
| 改动波及 `pthread_join` | 线程回收卡死 | S3 拆分提交，`stdthread` 单独验收 |

回滚边界：`futex_deadline_ns == 0` 即走原路径，S1 可独立回退；S2/S3 在 libsystem 内部，
回退即恢复轮询。

## 8. 交付物

- `kernel/src/syscall/syscall.rs`：`sys_futex` 超时分支。
- `kernel/src/process/process_types.rs`：`futex_deadline_ns`。
- `userspace/libs/libsystem/src/impl_x86_64.rs`：condvar/join/condattr 收敛。
- `userspace/tests/futexprobe/`：新增探针。
- 文档回写：`0001` §7、`posix-infrastructure.md` §3。

## 9. 需批准的决策

1. 采用「截止点跨重放保持 + 唤醒方不裁决」作为**统一**定时等待模型（后续 `pselect/ppoll`
   复用），而不是只修 condvar？
2. `Thread::futex_deadline_ns` 放线程结构（而不是新增 per-CPU 槽或全局表）？
3. `pthread_condattr_setclock` 不支持时返回 `ENOTSUP`（让 std 退回 REALTIME），
   还是就地实现双时钟（两种都行，前者工作量小一半）？
4. S0 先把当前安全模型 v1 工作树单独提交，再开本提案的实现？
