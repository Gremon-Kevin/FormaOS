# 设计提案 0003：通用基础设施（POSIX 契约，P1–P3 合并交付）

状态：**APPROVED（2026-10-27）— 进入实现。**
范围：**P1 + P2 + P3 一次性交付**（截止唤醒/实时信号 → 异步与通知 → 内存对象与配额）。
不在本批：P4 `SCHED_SPORADIC`、P5 兼容性收敛（依赖本批，单独排期）。
上级文档：`posix-infrastructure.md`、`architecture-review-2026-10-26.md`、`0001`、`0002`。

## 0. 一句话

把 POSIX 的**实时档**（.1b/.1c）做完整：时间、信号、完成、队列、共享内存、配额。
媒体创意与 AI 只作为验收负载；内核 ABI 保持 Forma 自有编号。

## 1. 三条约束

1. **只有通用基础设施进 OS 表面。** 判断标准沿用 `posix-infrastructure.md` §1 四条：
   对普通 POSIX 程序有意义、无需声明自己是媒体/AI 程序、能用 POSIX 对象表达、安全边界通用。
2. **只符合 POSIX，不模仿 Linux**：新能力优先取自 POSIX 有而 Linux 缺失或模型不同的语义；
   新 syscall 用 Forma 自有号段；不复刻 epoll/io_uring/eventfd/`SCHED_DEADLINE`/cgroup/seccomp。
3. **（2026-10-27 批准修订）允许新增 OS 级对象**，但必须通过 §8 红线与 §1 四条；
   媒体/AI 专用对象仍然不做。

> 决策 5 由「不新增 OS 级媒体对象」改为「**可以新增，但必须是通用对象**」。
> 判据不变：环形缓冲/完成对象/时钟域如果对所有程序有意义就可以进 OS 表面；
> 「媒体流/镜头/素材」这类语义仍然只能留在用户态。

## 2. 现代环境基线（本批实现的验收前提）

不是功能，是**必须同时满足的形态要求**：

| # | 要求 | 本批如何体现 |
|---|---|---|
| 1 | **64 位时间、纳秒精度**，无 Y2038 | 所有新接口用 `timespec`(64/64) 或绝对 ns；内核只暴露 `now_ns`，不暴露 tick |
| 2 | **O(1) 控制面**，唤醒路径不扫全表 | 截止唤醒用定时器堆；对象等待用对象内等待队列，不扫 `PROCS` |
| 3 | **不在持锁/关中断期间做用户拷贝** | 新的 IPC/队列路径只拷元数据；大块数据走 `shm`+`mmap` |
| 4 | **能力默认拒绝** | 新对象（mq/sem/shm/timer/aio）创建时派生最小 rights，跨进程传递必须显式 |
| 5 | **异步是一等形态** | `sigevent` 统一完成投递；`pselect` 统一就绪；不发明第二套事件循环 |
| 6 | **可观测** | 每对象计数（入队/丢弃/超时/超配额），不是事后 `serial_hex_line` 取证 |
| 7 | **可复现构建、可离线** | `build.js` 支持 `CARGO_NET_OFFLINE=1`；镜像构建不依赖网络索引 |
| 8 | **多核可伸缩** | 对象锁按对象分片；截止唤醒跨核 IPI；不在新路径引入新的全局锁 |
| 9 | **失败可降级** | 超配额返回 `EAGAIN/ENOMEM`，不 panic、不静默丢数据 |

## 3. 为什么"照 POSIX 做"就不像 Linux

| POSIX 原语 | Linux 的实际形态 | 我们采用 POSIX 的理由 |
|---|---|---|
| `SCHED_SPORADIC`（period+budget+补充） | 未实现 | 周期预算的 POSIX 原生答案（P4） |
| `aio_*` + `sigevent` | 用户态线程池拼装，语义弱 | 完成通知统一模型 |
| `mq_*` / `sem_*` | 被 epoll/eventfd/io_uring 取代 | 队列/信号量是通用对象 |
| `pselect` 原子掩码 | 有 | 无冲突，直接做 |
| `timer_create` + `sigevent` | 常被 timerfd 取代 | 定时器应能投递信号/线程 |
| 就绪/完成 | epoll / io_uring 两套私有模型 | `poll` 就绪 + `sigevent`/AIO 完成 |

## 4. 依赖顺序与工作包（P1–P3 合并）

```text
WP0 构建/观测基线
WP1 截止唤醒 ──┬─→ WP4 timedwait/timedreceive
               ├─→ WP6 pselect 超时
               └─→ WP7 aio_suspend 超时
WP2 siginfo/sigqueue/sigevent ──┬─→ WP3 timer_create
                                ├─→ WP5 mq_notify
                                └─→ WP7 AIO 完成投递
WP8 shm_open + mmap ──→ WP9 mlock/RLIMIT
WP8 ──→ WP4 命名信号量（shm 支撑）
```

| WP | 内容 | 内核改动 | 验收 |
|---|---|---|---|
| **WP0** | 离线构建 + `jitterprobe` 基线 | 无 | `CARGO_NET_OFFLINE=1` 可构建；产出 p50/p99/max 抖动数字 |
| **WP1** | 截止唤醒：一次阻塞、绝对截止、到点返回 | 定时器堆唤醒 + 跨重放截止保持（FUTEX_WAIT 超时为首个客户端） | `pthread_cond_timedwait` 真 `ETIMEDOUT`（`timedwaitprobe`）；顺带清掉生产路径的调试打印 |
| **WP2** | `siginfo`/`sigqueue`/`sigaltstack`/`SA_SIGINFO`/`sigevent` | 信号队列带 `sigval`；`sigevent` → 信号/线程投递 | `sigqueue` 值可达；`sigaltstack` 生效 |
| **WP3** | `timer_create/settime/gettime/delete` | 复用定时器堆，投递走 `sigevent` | 周期/单次/绝对三种；精度 ≤ 2 tick |
| **WP4** | `sem_open/init/wait/timedwait/post/getvalue/close/unlink/destroy` | 无（futex + shm 组合） | 跨进程计数；`sem_timedwait` 到点 `ETIMEDOUT` |
| **WP5** | `mq_open/send/receive/timedreceive/notify/getattr/setattr/close/unlink` | 内核小对象表 + 每队列锁 | 跨进程收发；`mq_notify` 投递；满队列 `EAGAIN` |
| **WP6** | `pselect`（原子 sigmask） | 复用 poll 路径 | 等待与信号不丢；超时精度 |
| **WP7** | `aio_read/write/error/return/suspend/cancel` | 无（libsystem 线程池 + `sigevent`） | 信号/轮询两种完成；`aio_suspend` 超时 |
| **WP8** | `shm_open/shm_unlink/ftruncate/mmap(MAP_SHARED)` | `ShmRegion` 加名字/权限/引用计数 | unlink 后 fd 与映射仍有效 |
| **WP9** | `mlock/munlock/mlockall/munlockall` + `RLIMIT_MEMLOCK/AS/DATA/STACK` | VMA pinned 位 + 记账点 | 超限 `ENOMEM`；换出压力下 pinned 页不动 |

**顺序理由**（不是偏好）：

- `WP1` 是 `sem_timedwait`/`mq_timedreceive`/`aio_suspend`/`pselect` 的共同前置，先做。
- `WP2` 是 `timer_create`/`mq_notify`/AIO 完成的共同前置，和 `WP1` 并行开发、先合并。
- `WP4` 的**命名信号量**需要 `WP8` 的内存对象（否则只能用内核对象，违背最小化），所以 `WP8` 提到 `WP4` 前。
- `WP7` 依赖 `WP1`（超时）+ `WP2`（完成投递）+ `WP6`（`aio_suspend` 就绪），放最后。

## 5. 内核 / 用户态分工

内核只加四类**机制**，无媒体名词：

| 机制 | 形态 | 归属 WP |
|---|---|---|
| 截止唤醒 | 绝对单调截止 + 定时器堆 + 跨核唤醒 | WP1 |
| 完成投递 | `sigevent` → 信号 / 线程 | WP2 |
| 内存对象 | 名字表 + pin 计数 + IOMMU 域 + 记账 | WP8/WP9 |
| 队列对象 | 每队列锁 + 容量/优先级 + 通知 | WP5 |

用户态承载：环形缓冲、管线图、时钟域绑定。**允许**做成 OS 级对象（决策 5 修订），
但必须先在 `WP5`/`WP8` 之后用测量证明「`mq + shm + poll` 组合不够」，否则优先用组合。

## 6. 验收

**A. 一致性（主验收）**：每个 WP 对照 POSIX.1-2017 章节列函数清单，逐条用例，
命名与 §4 表格一一对应。不引入 Linux 测试套件。

**B. 场景负载（辅助验收，只证明基础设施够用）**：

| 负载 | 指标 |
|---|---|
| 周期任务 | `deadline_wait` 下唤醒抖动 p99 ≤ 2 tick |
| 大对象共享 | 跨进程 `shm` 零拷贝，内核拷贝次数 = 0 |
| 异步完成 | 64 个并发 AIO 完成，信号/轮询两种观察方式均无丢失 |

指标不达标时，修**通用机制**（配额/预算/唤醒路径），不新增专用接口。这是防止
「benchmark 倒逼专用通道」的闸门。

## 7. 红线清单（评审每个 WP 时逐条过）

1. 新增 Linux 私有对象/模型（epoll、io_uring、eventfd 语义、netlink、cgroup、seccomp、LSM hook）。
2. 新 syscall 占用 Linux 号段，或照抄 Linux 语义缺陷。
3. 引入「媒体/AI 专用」设备、通道、对象、调度类或特权 syscall。
4. 用内核策略（格式、编解码、路由、优先级决策）替代用户态决策。
5. 为某个 benchmark 在通用原语上开特判分支。
6. 在持全局锁/关中断期间做用户拷贝或大块内存操作。

## 8. 与既有文档的关系

- `posix-infrastructure.md`：本提案细化 §3/§6，顺序改为依赖驱动；§5 非目标继续有效，追加 §7 红线。
- `0001`：**Tokio 不在本批范围**，其集成单独排期；任何 WP 的验收都不得依赖 Tokio。
  其 §4.1/§4.2 并入 WP8/WP9。
- `0002`：技术实现保留，**动机改写**为 POSIX 超时语义（不是 Linux futex 兼容）。
- 架构审阅条目：C6/G3（重放与粒度）→ WP1；B3/B4（能力真执行）→ WP5/WP8；
  C1/C4（全局锁/IF=0）→ 现代环境基线 #3/#8，作为约束而非独立目标。

## 9. 批准记录（2026-10-27）

| # | 决策 | 结果 |
|---|---|---|
| 1 | 验收以 POSIX 章节为主、场景负载为辅 | **同意** |
| 2 | P1 先做截止唤醒 + siginfo/sigqueue/sigevent | **同意，且 P1/P2/P3 合并交付** |
| 3 | `SCHED_SPORADIC` 作为周期预算的 POSIX 答案，不引入 `SCHED_DEADLINE` | **同意**（P4 落地） |
| 4 | 新 syscall 用 Forma 自有号段，存量不动 | **同意** |
| 5 | 用户态不新增 OS 级媒体对象 | **修订为：可以新增，但必须是通用对象** |

## 10. 本批完成定义（DoD）

- WP1–WP9 各自的 POSIX 章节用例全绿，且无 Linux 私有形态（§7 逐条过）。
- 不再以 `asynctest`/Tokio 作为任何验收条件；WP1 用 `timedwaitprobe`（纯 POSIX）验证超时语义。
- `jitterprobe` 有可复现数字（p50/p99/max）。
- 新增/修改的 syscall 全部落在 Forma 号段，`shared/abi` 与 libc 声明同步，`docs` 回写。
- 生产路径无临时调试打印（`[CVM]`、`[PST]` 之类）；观测统一走计数/trace 接口。
- 过程中若发现需要偏离本提案，先改文档再改代码。

## 11. 实施进度（2026-10-27）

| WP | 状态 | 证据 |
|---|---|---|
| WP1 截止唤醒 | **已落地** | `timedwaitprobe` ALL GREEN（7 项）；`enosys` PASS |
| WP2 siginfo/sigqueue/sigevent | **已落地**（含 `sigaltstack`/`SA_ONSTACK`） | `sigqueueprobe`（9 项）、`sigaltprobe` |
| WP3 timer_create | **SIGEV_SIGNAL 已带值**（仍每定时器一线程；`SIGEV_THREAD` 未做） | `sigqueueprobe` 的 `si_code == SI_TIMER` + `si_value` |
| WP4 sem | **已落地**（`sem_timedwait/getvalue/open/close/unlink` 补齐；`pshared` 仍 ENOSYS） | `semprobe` ALL GREEN（14 项） |
| WP5 mq | **已落地** | `mqprobe` ALL GREEN（12 项：优先级/容量/超时/唤醒/notify/unlink） |
| WP6 pselect | **已落地**（内核原子掩码，删掉了旧的用户态非原子实现） | `pselectprobe` ALL GREEN（7 项） |
| WP7 AIO | **已落地**（纯用户态线程池 + `sigevent` 完成投递） | `aioprobe` ALL GREEN（11 项） |
| WP8 shm_open | **已落地** | `shmopenprobe` ALL GREEN（13 项：含 fork 后真共享、unlink-open） |
| WP9 mlock/RLIMIT | **已落地** | `mlockprobe` ALL GREEN（14 项：含限额 `ENOMEM` 强制） |

新增 syscall（Forma 私有段）：`SYS_SIGQUEUE=693`、`SYS_SIGEVENT=694`、
`SYS_SHM_OPEN=648`、`SYS_SHM_UNLINK=649`、`SYS_MLOCK=650`、`SYS_MUNLOCK=651`、
`SYS_MLOCKALL=652`、`SYS_MUNLOCKALL=653`、`SYS_SIGNAL_WAIT_TO=654`、
`SYS_SIGNAL_VALUE=655`、`SYS_MQ_OPEN=679`、`SYS_MQ_SEND=680`、`SYS_MQ_RECV=681`、
`SYS_MQ_NOTIFY=682`、`SYS_MQ_UNLINK=683`、`SYS_MQ_GETATTR=684`、
`SYS_SIGACTION_EX=685`、`SYS_SIGALTSTACK=686`、`SYS_SEM_OPEN=695`、
`SYS_SEM_UNLINK=696`、`SYS_PSELECT=697`。

> 教训（已修）：新号段先查 `abi` 全表——`656/657/658` 早已被
> `STAT_META/FSTAT_META/GETPROCS` 占用，撞号会让 dispatch 命中**先出现**的分支，
> 表现为"新 syscall 静默走错实现"（`sem_open` 首次失败即此因）。

WP8 要点：`mmap` 现在认 shm 能力 fd（`MAP_SHARED`、`offset==0`），并且
`munmap` 会按 VA 找到区域释放映射引用；`fstat`/`ftruncate` 也认 shm fd。
`clone_subtree` 对 `PTE_SHM` 页跳过 COW，所以 fork 后是**真共享**而不是拷贝。

实测发现（需在 WP1.1 修）：**超时唤醒仍是 10ms tick 量化**——1ms 超时实测 ~10ms，
30ms 超时实测 ~61ms，20ms 定时器实测 ~69ms。功能正确、精度未达标，`arm_timer_deadline_ns`
这条 one-shot 路径没有真正摆脱 tick 驱动。

### 11.1 本批验收汇总（全部 QEMU 实跑）

| 探针 | 断言数 | 结果 |
|---|---:|---|
| `timedwaitprobe` | 7 | ALL GREEN |
| `sigqueueprobe` | 9 | ALL GREEN |
| `semprobe` | 14 | ALL GREEN |
| `mqprobe` | 12 | ALL GREEN |
| `pselectprobe` | 7 | ALL GREEN |
| `aioprobe` | 11 | ALL GREEN |
| `shmopenprobe` | 13 | ALL GREEN |
| `mlockprobe` | 14 | ALL GREEN |
| `sigaltprobe` | 8 | ALL GREEN |

### 11.2 已知遗留（明确非目标，不是遗漏）

本批已收口的项（此前列为遗留，现已实现并验证）：
`SIGEV_THREAD`（`timer_create` 与 AIO 都支持）、`mq_send` 的阻塞语义
（默认阻塞、`O_NONBLOCK` 才 `EAGAIN`、`mq_timedsend` 带截止）。

仍未做：

- `sem_init(pshared=1)` 仍 `ENOSYS`（需要跨进程共享存储协议；命名信号量已可用）。
- `mq_notify` 只支持 `SIGEV_SIGNAL`（`SIGEV_THREAD` 需要内核回调用户函数，暂不做）。
- `mlock` 以 VMA 为粒度置位（非页粒度），记账对同一 VMA 的多次部分锁定是近似值。
- `pselect` 的超时走 `select` 的轮询路径（相对超时，精度 = tick）。
- `aio_*` 无线程池上限，也不支持 `lio_listio`。
- **唤醒延迟已修复**（2026-10-27，实测）：根因是 APIC 定时器校准在启动早期
  读不到有效递减，`wrapping_sub` 回绕成 4.29e9，再 /8 得到 5.4e8 counts/10ms
  （≈54GHz），于是每次 one-shot 都装成"几小时"，vector 40 从未触发、所有唤醒
  只能等 100Hz PIT。给校准加合理性区间（40k..100k，越界保留默认 62500）后，
  唤醒抖动 **p50 9.9ms → 0.42ms（min 69µs）**。`SCHED_SPORADIC` 也随即可用。

- 历史结论（已过时，保留作记录）：LAPIC one-shot 在本平台不投递
  在 `jitterprobe` 里同时统计两个中断源：`pit(32)=9 / apic(40)=0`（108ms 窗口），
  即 **vector 40 从未触发**，`arm_ap_timer()` 的所有 one-shot 全部落空；所有唤醒
  只能等 100Hz 的 PIT，因此任何超时都会多等最多一个 tick。
  已验证无效的修法：①重臂取「最早截止点」的最小值；②`INITIAL=0` 再装载 +
  重写 LVT；③把 PIT 提到 1kHz（整机 3 核满载、登录超时，已回退）。
  下一步只能从两处突破：**(a)** 让 LAPIC timer 真正投递（查 TPR/LVT/divide
  与 QEMU 的 LAPIC 模型，或改用 TSC-deadline 模式）；**(b)** 用 PIT mode 0 做
  一次性截止中断（需要处理与 100Hz 系统 tick 的复用）。**都不适合再盲改。**

- 历史数据（同一平台）：
  `clock_nanosleep(10ms)` 超调 p50 ≈ 9.1ms、max 42ms；`nanosleep(10ms)` p50 ≈ 9.4ms；
  `cond_timedwait(10ms)` p50 ≈ 8.4ms、min 0.5ms。三者一致 ⇒ **不是重放路径的问题**，
  而是「到期后要等下一次定时器中断」的 100Hz 量化（+ TCG 下的抖动）。
  要把 p50 压到亚毫秒级，必须让**截止点直接驱动 APIC one-shot**（现在 tick 仍按
  idle/切片周期重臂，把截止点盖掉了）。这是 P4 的前置条件。

- **`clock_nanosleep` 曾完全忽略 `clockid`/`flags`**（libsystem 里直接转调
  `nanosleep`）：于是 `clock_nanosleep(CLOCK_MONOTONIC, TIMER_ABSTIME, t)` 把
  「绝对时刻」当「相对时长」睡——10ms 的绝对睡眠实际睡到开机后的第 t 秒（表现为整机
  挂起）。这是帧节奏/周期任务的标准写法，已按 POSIX 实现（含 REALTIME→MONOTONIC 换算），
  `jitterprobe` A 段（绝对睡眠）现为 ALL GREEN。

### 11.2.1 P4 / P5 的尝试与回退（2026-10-27 晚）

**结论：本批尝试落地 P4 + P5，失败后整体回退到 `056218d`（最后一个全绿提交），
只保留本文件与 `jitterprobe`。**

1. **P4 `SCHED_SPORADIC`：实现后回退。** 内核侧（policy 4、24 字节参数、
   预算耗尽降 `low_priority` + 补充期恢复）写完并能编译，但 `jitterprobe`
   一跑整机挂起。根因指向「复用 `SCHED_DEADLINE` 的『预算归零 → Blocked →
   period 补充』路径」在 sporadic 语义下会把线程永久停住。
   `policy 4` 已改回 `EINVAL`。**P4 需要独立的最小复现与专门的记账，
   不能靠复用 deadline 路径凑。**
2. **P5 兼容性：本批的改动整体回退。** 曾一并改过 `PATH_MAX` 128→512、
   `mmap` 前的 `RLIMIT_AS` 强制、`pthread_create` 的 `RLIMIT_STACK` 收敛、
   `stat` 的路径哈希 inode。这批改动与 P4 混在同一次构建里，挂起后无法
   二分定位，因此**全部回退**；重新落地时必须逐项单独构建 + 开机验证。

这条记录本身是本轮最重要的产出：**内核改动必须一次只进一项，并且每次都要
能开机**——把多项未经单独验证的改动塞进同一次构建，出问题时只能整体丢弃。

### 11.3 未进入本批的设计范围

`0003` §4 的 **P4（`SCHED_SPORADIC` 周期预算）** 与 **P5（兼容性收敛：stat 字段、
getdents 稳定 inode、`O_DIRECTORY/O_NOFOLLOW/O_PATH/O_CLOEXEC`、`PATH_MAX/ARG_MAX`、
`utimensat` 权限规则、`chmod/chown` 的 setuid/setgid 清除、`posix_spawn` 文件动作）**
仍按原计划单独立项——它们各自需要独立的 ABI 决策与验证窗口，不属于 P1–P3。
