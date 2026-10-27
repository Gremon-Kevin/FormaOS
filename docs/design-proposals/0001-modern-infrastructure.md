# 设计提案 0001：现代通用基础设施与 Tokio 异步

状态：**DRAFT — 等待批准，不进入实现。**  
日期：2026-10-26。  
范围：内核 ABI、VFS/内存/调度基础设施、用户态运行时、Tokio 集成。  
不包含：媒体专用通道、AI 专用设备栈、Linux ABI 兼容层。

---

## 0. 一句话

FormaOS 应该是 **POSIX 原生、能力安全、可配额、以“就绪（readiness）+ 完成（completion）”为
统一异步模型** 的现代通用 OS；Tokio 是这套模型在 Rust 用户态的表达，不是另开一条
“异步/媒体/AI 通道”。BeOS/NeXT 只借“基础设施为创作服务”的理念，不复制它们的对象模型、
媒体服务器或分布式对象。

---

## 0.1 内核最小化原则

默认**不扩充内核**。Tokio 的 A/B 阶段不新增任何 syscall、不新增内核对象；只为通用
POSIX 语义或可测量的性能缺口动内核，并且每项都要单独审批：

| 需求 | 是否动内核 | 理由/替代 |
|---|---|---|
| Tokio rt/time/sync/fs | 否 | 用户态 runtime + 现有线程/时钟/poll |
| Tokio net（后续） | 可能 | 需要非阻塞 socket/`recvmsg/sendmsg/socketpair`；先看现有 socket 能否满足 |
| POSIX AIO | 否 | libsystem 线程池 |
| `pselect` | 可选 | 先 libsystem 包装（非原子）还是新增原子 syscall，按正确性/性能决定 |
| `shm_open` | 小扩展 | 复用现有 `ShmRegion` 加名字/权限/引用；避免文件模拟的 unlink-open 错误 |
| `mlock` | 小扩展 | VMA pinned + `RLIMIT_MEMLOCK`；否则无法阻止换出 |
| rlimit AS/DATA/MEMLOCK | 小扩展 | 记账点；不新增对象 |
| `PATH_MAX`/stat/dents | 否（ABI 层） | 只改内核结构/用户库，不新增内核子系统 |

原则：**能用户态做就用户态做；能用现有对象扩展就不新增对象；新增 syscall 必须对应
POSIX 语义或可量化性能收益（附基准）。**

## 1. 设计原则

1. **POSIX 是原生接口**，不是兼容层。普通程序只看见 fd、`mmap`、`poll`、`aio`、`sched_*`、
   `setrlimit`、`ioctl`。
2. **一个资源模型**：所有资源都是带权限的句柄；POSIX fd 是它的用户视图。没有第二套
   “媒体句柄/通道”。
3. **一个异步模型**：就绪用 `poll/select/pselect`，完成用可轮询的完成对象/POSIX AIO；
   Tokio 在用户态把二者包装成 `Future`。内核不跑 async executor。
4. **能力默认拒绝**：打开/继承/传递都显式；设备、内存、队列、模型都不是 ambient authority。
5. **配额是一等公民**：fd、内存、pinned 内存、进程数、CPU 时间、设备队列都按进程/会话记账；
   POSIX `rlimit` 是它的兼容视图。
6. **零拷贝是默认路径**：大对象走共享内存对象 + 句柄，控制面只传元数据。
7. **可观测、可复现**：每个对象有计数/追踪；构建、模型、素材可内容寻址。
8. **现代而非复古**：Rust-first、async/await、结构化并发、可取消、带背压；不引入
   BeOS BMediaKit、NeXT Distributed Objects、Linux epoll/io_uring 的具体形态。

---

## 2. 总体分层

```text
应用/服务（Rust async 或普通 POSIX）
  ├─ Tokio runtime（用户态，可选）
  ├─ libc/libsystem（POSIX 表面）
  └─ 普通 C/POSIX 程序
        │  fd / mmap / poll / aio / sched / rlimit
        ▼
内核通用机制
  ├─ 句柄/权限（fd 能力位）
  ├─ VFS + 命名内存对象（shm）+ 页缓存
  ├─ 调度（POSIX 实时策略 + 配额）
  ├─ 审计/配额/资源记账
  └─ 设备 fd（read/write/mmap/ioctl/poll）
        ▼
用户态服务（devmgr/sysmgr/tty/netstack/...）
  通过 fd 能力 + 共享内存组合，不占内核专用通道
```

关键点：**Tokio 不进内核**；内核只提供“可轮询的 fd + 超时 + 线程原语”。Tokio 的 reactor
用 POSIX `poll(2)`，不是 epoll/io_uring。

---

## 3. Tokio 集成设计

### 3.1 为什么不能直接 `cargo add tokio`

Forma target 是 `target_os = "forma"`, `target_family = "unix"`。Tokio 的 I/O reactor 依赖
`mio`；`mio` 只对 linux/macos/bsd/windows 等有后端，没有 `forma`。直接引入会在
`mio::sys` 选择处编译失败。

### 3.2 方案：线上 crate + 最小 patch，不 fork

原则：**不维护 mio/tokio fork**。优先利用上游已有的“非官方平台”开关；只有平台门控
挡住 Forma 时，才打一个只改 backend 选择的最小 patch。

1. **首选：零 patch**
   - `mio` 上游支持 `mio_unsupported_force_poll_poll` / `mio_unsupported_force_waker_pipe`
     两个 cfg，可强制使用 `poll(2)` selector 和 `pipe(2)` waker。
   - 构建时只加：
     ```text
     --cfg mio_unsupported_force_poll_poll
     --cfg mio_unsupported_force_waker_pipe
     ```
   - 若该版本在 `sys/unix/mod.rs` 的平台门控里仍拒绝 `target_os = "forma"`，进入第 2 步。

2. **最小 patch（只改 backend 门控）**
   - `patches/mio/0001-forma-poll-gate.patch`：只把 `target_os = "forma"` 加入已有的
     `poll` selector 分支（或把 `mio_unsupported_force_poll_poll` 分支提前），不改
     mio 的公共 API、不改事件语义、不复制文件。
   - 构建脚本从 crates.io 下载固定版本、校验 sha256、解开、打 patch，再用
     `[patch.crates-io]` 指向这个**构建期目录**；仓库中不保留 mio 源码树。
   - patch 只允许涉及 `src/sys/**` 的 cfg/门控和必要的 `libc` 常量映射；任何功能改动
     都视为设计变更，需重新审批。

3. **Tokio 本体**
   - 固定版本 + `Cargo.lock`；不 fork、不 vendor。
   - 若 Tokio 对 `target_os` 有硬编码（例如 net/process），只在使用对应 feature 时处理；
     A/B 阶段不启用这些 feature。

4. **后端语义**
   - `poll(2)` 做 readiness；
   - `pipe(2)` 做 `Waker`（写 1 字节；读端注册进 poll）；
   - `fcntl(F_GETFL/F_SETFL)` 设置非阻塞；
   - 超时用 `poll` 的毫秒 timeout；后续可换 `ppoll`/高精度，但不引入 epoll。
   - 不做 epoll/io_uring/kqueue 仿制；Forma 的“现代”来自统一 poll 模型 + Rust async，
     不是复制 Linux 的 event loop。

### 3.3 Tokio 功能分期

| 阶段 | features | 依赖的 OS 能力 |
|---|---|---|
| A | `rt`, `rt-multi-thread`, `time`, `sync`, `macros`, `io-util` | `poll`（timer park 可先不用 I/O）、线程、`clock_gettime`/`nanosleep` |
| B | `fs` | `std::fs` + `spawn_blocking`（现有 VFS） |
| C | `net`, `process`, `signal` | 非阻塞 socket、`recvmsg/sendmsg/socketpair`、fork/exec、信号 |

先 A/B，C 依赖前面列出的 POSIX 缺口补齐后再开。**不把 `tokio::net` 作为第一优先级**，
避免为了 Tokio 引入 Linux socket 语义。

### 3.4 运行时策略

- 服务默认 `current_thread` runtime：可预测延迟、少线程、便于配额；CPU 密集/并行任务显式
  `multi_thread`。
- `spawn_blocking` 用于 VFS/磁盘；不把阻塞文件 I/O 伪装成 async。
- 取消/背压：Tokio `CancellationToken` + bounded channel；内核不感知。
- 时间：Tokio timer 在 A 阶段用 `park_timeout`；后续接 `timerfd`/`clock_nanosleep` 高精度。
- 观测：`tracing`/`tokio-console` 作为用户态可选；内核 trace 只记录通用事件。

### 3.5 交付物

- `patches/mio/0001-forma-poll-gate.patch`（仅 backend 门控；构建期应用，不入库 mio 源码）。
- `userspace/libs/libasync`（可选薄封装：runtime 配置、fd→Tokio 适配、取消/配额约定）。
- 示例与测试：
  - `async-timer`：sleep/interval；
  - `async-pipe`：pipe + poll + waker；
  - `async-echo`（阶段 C）：socket；
  - 取消、背压、panic 隔离、runtime 退出。

---

## 4. 通用 POSIX 基础设施（与 Tokio 并行）

### 4.1 命名内存对象 / `shm_open`

**推荐：复用现有 `ShmRegion` 做命名 MemoryObject（小扩展，不是新子系统），而不是
`/State/shm` 文件模拟。** 若审批要求“零内核新增”，则退化为 VFS-backed `/State/shm`，
但必须接受 unlink-open 语义需要额外处理（rename/延迟删除），且性能/一致性较差。

- 在现有 `ShmRegion` 上加：`name`、`uid/gid/mode`、`name_live`、配额记账。
- 新 syscall（通用，不是媒体专用）：
  - `shm_open(name, flags, mode)` → fd（cap）；
  - `shm_unlink(name)`；
  - 现有 `shm_create_ex/map/resize` 保留为底层。
- 语义：
  - `shm_open` 创建 0 长度对象；`ftruncate`/`resize` 分配；
  - `shm_unlink` 只删名字，fd/映射继续有效（正确 POSIX unlink-open 语义）；
  - 引用：名字 1 个 + 每个 fd 1 个 + 每个映射若干；
  - 权限：owner/group/other + umask；root 绕过 DAC（与文件一致）。
- `mmap`：`sys_mmap` 识别 ShmRegion fd，支持 `PROT_READ/WRITE`、`MAP_SHARED`、offset=0；
  `munmap` 释放映射引用。`ftruncate` 识别 ShmRegion。
- 配额：按进程/会话记 `shm_bytes`；受 `RLIMIT_AS`/`RLIMIT_DATA` 约束。

**为什么不用文件模拟**：文件 unlink-open 语义当前不成立（fd 会失效），用 rename 绕过会泄漏
且不现代；命名内存对象是通用内核对象，媒体/AI 只是受益者。

### 4.2 `mlock/munlock/mlockall/munlockall`

- VMA 增加 `VMA_PINNED` 位；`swap_out_pass` 跳过 pinned VMA。
- `mlock` 标记覆盖区间、预缺页、按 `RLIMIT_MEMLOCK` 记账；`mlockall(MCL_CURRENT|MCL_FUTURE)`
  设置进程 `mlock_future`，新 VMA 自动 pinned。
- 这是通用低延迟内存语义，不是音频/媒体专用。

### 4.3 rlimit 完整强制

- 已完成：`getrlimit/setrlimit/prlimit64`、`RLIMIT_NOFILE`、`RLIMIT_NPROC`。
- 待做：
  - `RLIMIT_AS`：mmap/brk/shm 映射前检查 VMA 总字节；
  - `RLIMIT_DATA`：匿名映射/堆；
  - `RLIMIT_MEMLOCK`：mlock 记账；
  - `RLIMIT_STACK`：初始栈/线程栈创建检查（或明确不支持并返回 EINVAL）；
  - `RLIMIT_CPU`：调度 tick 记账（后续）。
- `prlimit64` 跨进程：v1 仅 self；后续按 ptrace 权限开放。

### 4.4 POSIX AIO 与 `pselect`

- **POSIX AIO**：优先在 libsystem 用 pthread 线程池实现 `aio_read/aio_write/aio_error/
  aio_return/aio_suspend/aio_cancel`；不引入内核 io_uring。
  - 这是给 C/POSIX 程序的通用异步面；Tokio 是 Rust async 面，两者都落在“fd + 完成/就绪”。
- **`pselect`**：POSIX 要求 sigmask 与等待原子。方案：
  - 优先新增通用 `SYS_PSELECT`：内核在扫描 fd 前安装临时 sigmask，返回前恢复；
  - 若成本过高，libsystem 先做 `sigprocmask + select + restore`，明确标注非原子，不伪装。
  - 不引入 `ppoll`（非 POSIX）作为原生 ABI。

### 4.5 兼容性收敛

- `MAX_PATH`/`ARG_MAX`/`ENV_BYTES`、用户栈大小；
- `Stat` 增加 `st_dev/st_nlink/st_blocks/st_blksize/st_rdev`（ABI 兼容扩展）；
- `getdents64` 稳定 inode/offset；
- `O_DIRECTORY/O_NOFOLLOW/O_PATH/O_CLOEXEC/O_NONBLOCK` 等 flags；
- 这些是普通 POSIX 程序的基础，不是媒体特化。

### 4.6 调度与配额

- 保留 POSIX `SCHED_FIFO/SCHED_RR`；复核优先级/继承/时间片。
- 新增调度能力时优先 **POSIX 定义的策略/参数**，不引入 Linux `SCHED_DEADLINE`。
- 通用配额：CPU 时间、内存、pinned、fd、进程、设备队列；`rlimit` 是兼容视图。
- 媒体/AI 只是使用 `SCHED_FIFO/RR + mlock + poll/aio`，不获得专用调度类。

---

## 5. 安全模型（已落地部分的边界）

- POSIX DAC 是原生；fd 能力位是内部强制点；sandbox/audit 是 Forma 扩展，不是 POSIX 必需。
- 一用户一会话的配额/审计；设备/内存/队列能力默认拒绝。
- 不引入 Linux LSM/seccomp/namespace 作为原生 ABI。
- `SMEP` 已启用；`SMAP/KPTI` 待审（属内存安全，不是 Tokio 依赖）。

---

## 6. 与 BeOS/NeXT/macOS/Linux 的差异

| 参考 | 借理念 | 明确不复制 |
|---|---|---|
| BeOS | 基础设施为创作服务、线程/消息自然 | BMediaKit/BMediaServer、专用媒体节点图 |
| NeXT | 框架化、对象化、开发体验 | Objective-C 分布式对象、Display PostScript |
| macOS | 用户态服务、统一内存、设备能力 | Mach port/IOKit/XPC 的具体 ABI |
| Linux | 异步/零拷贝/配额的经验 | epoll/io_uring/seccomp/Linux capabilities/syscall ABI |

Forma 的原创点：

1. **readiness + completion 双面统一**：POSIX `poll` 是唯一就绪机制，Tokio/AIO 是两种
   用户态表达；
2. **句柄即权限**：fd 能力位贯穿文件、内存、设备、IPC；
3. **配额先于调度**：所有资源先记账，再谈优先级；
4. **零拷贝内存对象**：命名 `MemoryObject` + `mlock` + 大页/NUMA，通用而非媒体专用；
5. **内容寻址/可复现**：构建、模型、素材统一内容身份（复用 fpm trust/transaction）；
6. **Rust 异步一等公民**：Tokio 在用户态，内核保持同步/可轮询。

---

## 7. 分阶段计划与验收

### P0：批准与可行性（不改产品代码）

- 批准本提案的关键决策（见 §8）。
- 做一个 `tokio` + 线上 `mio`（先 `mio_unsupported_force_poll_poll`/pipe cfg，必要时最小
  patch）的**编译探针**：A 阶段 features 在 Forma target 编译通过；`poll` waker 能唤醒
  一个 `sleep` 任务。
- 验收：探针程序在 QEMU 打印 `async timer OK`，不改变镜像默认内容。

### P1：Tokio A/B 阶段

- 线上 `mio` 的 Forma backend 门控（poll + pipe waker + nonblocking），仅 cfg/patch，不 fork。
- Tokio `rt/time/sync/macros/io-util/fs`。
- 测试：timer、channel、spawn_blocking、取消、panic 隔离。
- 验收：`node build.js test asynctest` 通过。

> 2026-10-27 实测：`rt/rt-multi-thread/sync/spawn_blocking/fs` 已通过；
> `tokio::time::sleep` 在 Forma 上仍挂起（TLS、Condvar、monotonic clock 均已单独验证）。
> 当前 asynctest 不启用 `time` feature，timer 作为独立阻塞项继续修。

### P2：命名内存对象 + mlock + rlimit

- `shm_open/shm_unlink/ftruncate/mmap`；`mlock/munlock/mlockall`；`RLIMIT_AS/MEMLOCK`。
- 测试：跨进程 shm、unlink-open、mmap 写回、mlock 拒绝超限。
- 验收：`shmtest`、`mlocktest` 通过。

### P3：POSIX AIO + pselect + net/Tokio net

- 线程池 AIO、原子 `pselect`、socket 补 `recvmsg/sendmsg/socketpair`。
- Tokio `net` 在非阻塞 socket 上跑 echo。
- 验收：`aiotest`、`pselecttest`、`async-echo`。

### P4：兼容性与调度

- PATH_MAX/stat/dents/flags；RT 调度复核；配额/审计接入。
- 验收：POSIX 兼容测试子集 + 压力测试。

---

## 8. 需要你批准的关键决策

请逐项确认（可改）：

1. **Tokio 只做用户态**，内核不引入 async executor；I/O reactor 用 POSIX `poll`，不实现
   epoll/io_uring。是否同意？
2. **不 fork `mio`/Tokio**：线上 crate + `Cargo.lock` 固定版本；优先用
   `mio_unsupported_force_poll_poll` / `mio_unsupported_force_waker_pipe` cfg；只有平台门控
   仍拒绝 `forma` 时，才用 `patches/mio/0001-forma-poll-gate.patch` 做**仅 backend 门控**的
   最小 patch（构建期应用，不入库源码）。是否同意？
3. **Tokio 首期 features**：`rt, rt-multi-thread, time, sync, macros, io-util`，`fs` 第二阶段；
   `net/process/signal` 放到 socket/fork 缺口补齐后。是否同意？
4. **`shm_open` 复用现有 `ShmRegion` 做命名 MemoryObject**（小扩展），不用 `/State/shm`
   文件模拟；若坚持零内核新增，则改用 VFS-backed 并接受 unlink-open 妥协。是否同意前者？
5. **`pselect` 优先内核原子实现**（新增通用 syscall），libsystem 包装作为 fallback。是否同意？
6. **POSIX AIO 用用户态线程池**，不引入内核 AIO/io_uring。是否同意？
7. **调度不引入 Linux `SCHED_DEADLINE`**；只做 POSIX `SCHED_FIFO/RR`（及必要的
   `SCHED_SPORADIC`），配额作为通用层。是否同意？
8. **本阶段不做**：媒体专用通道、AI 专用设备栈、Linux namespace/LSM/seccomp 原生 ABI、
   BeOS/NeXT 对象模型复制。是否同意？
9. **ABI 兼容窗口**：`Stat` 扩展、`MAX_PATH` 提升、`shm_open` 新 syscall 会带来一次
   “同步重建 libc/libsystem/std” 的窗口。是否接受？
10. **验收门槛**：P1 必须在 QEMU 通过 asynctest；P2 必须通过跨进程 shm + unlink-open；
    P3 必须通过 async echo + AIO。是否同意？
11. **内核最小化**：Tokio A/B 阶段零内核新增；`pselect/shm/mlock/rlimit` 等逐项审批，
    新增 syscall 必须对应 POSIX 语义或附可量化性能基准。是否同意？

---

## 9. 风险与备选

| 风险 | 影响 | 缓解 |
|---|---|---|
| `mio` 平台门控/patch 维护成本 | 中 | 线上固定版本 + 仅 backend 门控 patch；CI 编译探针；后端只依赖 poll/pipe |
| Tokio 依赖 std 的线程 park/clock | 中 | 已有 std 运行时；先 current_thread + park_timeout |
| 无 epoll，poll O(n) | 高并发下线性 | 服务默认 current_thread；大量 fd 时再评估 poll 优化，不引入 epoll ABI |
| `shm_open` 内核对象实现量大 | 中 | 复用 ShmRegion；先 0 长度 + resize；分阶段 |
| ABI 变更 | 高 | 一次窗口、版本化、回归测试 |
| 媒体/AI 需求被“通用”拖慢 | 中 | 通用原语先行；应用层库/服务组合，不加内核特权通道 |

备选（不推荐）：

- 直接实现 epoll/io_uring：违背 POSIX 原生与“不复制 Linux”。
- 自研 async runtime：生态/维护成本高，Tokio 已满足。
- 文件模拟 shm：unlink-open 语义不对，且不现代。

---

## 10. 当前工作树状态

- 已落地但**未提交/未审批**：安全模型 v1（cap/sandbox/audit/getrandom/SMEP）、POSIX
  `access` real/effective、`fork` errno、rlimit 基础（NOFILE/NPROC）、POSIX 文档。
- 本提案批准前**不再新增实现**；批准后按 P0 → P4 执行，每阶段单独验收。
