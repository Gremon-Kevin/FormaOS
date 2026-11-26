# POSIX 基础设施路线（非媒体专用）

状态：2026-10-26；2026-11-25 复核：§3 的 P1 项已全部落地（见该节说明）。  
原则：**POSIX 是原生模型**；媒体创作、AI 编程是受益场景，不新开专用通道、专用设备栈或
专用 IPC。先把通用基础设施做对，应用层自然能用。

## 1. 判断标准

一个功能是否进入基础设施，看它是否满足：

1. 对普通 POSIX 程序也有意义（文件、进程、线程、内存、I/O、时间、调度、配额）。
2. 不需要应用声明“我是媒体/AI 程序”就能使用。
3. 能用 POSIX 对象表达：fd、`mmap`、`shm`、`poll`、`aio`、`mq`、`sem`、进程/线程、
   `sched_*`、`setrlimit`、`ioctl`。
4. 安全边界是通用的（DAC、fd 权限、配额、审计），不是某个业务的特判。

不满足的例子（不做）：`/dev/media0` 全局通道、`media_submit()` 专用 syscall、
`ai_job` 内核对象、专用“帧队列”内核路径。它们应该是用户态服务/库基于通用原语的组合。

## 2. 当前已具备

| 面 | 现状 |
|---|---|
| 进程/线程 | `fork/exec/wait`、clone 线程、futex、信号、ptrace |
| 文件 | POSIX 路径、open/read/write/stat/lstat/fstat/chmod/chown、`/proc`/`/dev`/`/sys` 视图；statx 稳定 inode/nlink/类型，`getdents` 保留 `d_type`，`O_DIRECTORY`/`O_NOFOLLOW` 生效 |
| 共享内存 | `SYS_SHM_*`（cap + mmap），支持 huge/NUMA/unswappable 属性 |
| I/O 多路复用 | `poll/select` |
| 时间 | `clock_gettime/nanosleep`、timerfd（Forma 扩展） |
| 调度 | `sched_setscheduler/getparam`，SCHED_OTHER/FIFO/RR |
| 安全 | DAC、fd 能力位、sandbox、审计、SMEP/SMAP/KPTI |
| 资源限制 | `getrlimit/setrlimit/prlimit64`；`RLIMIT_NOFILE/NPROC/DATA/STACK/CPU` 已强制（CPU soft→SIGXCPU、hard→SIGKILL），`RLIMIT_AS/MEMLOCK` 在映射/驻留点检查 |

### 2.1 libsystem 导出符号清单

`userspace/libs/libsystem/libsystem.symbols` 是 `libsystem.so` 已定义动态符号的
唯一权威清单：分 `# POSIX semantics` 与 `# FORMA semantics` 两块，各自按
ASCII 升序、无重复；任何符号都不得带 `forma_` / `__forma_` 前缀。

- 生成/更新：`node tools/libsystem_symbols.js --write`
- 校验：`node tools/libsystem_symbols.js`（`build.js` 在 `export_symbols`
  改名之后自动执行；清单与 `.dynsym` 漂移即构建失败）。
- POSIX 块 = libc 声明层里的名字（外加少量标准 C/POSIX 但未声明的名字）；
  FormaOS 私有扩展、编译器运行时 ABI（`__udivti3` 等）归 FORMA 块。
- 编译器 libcall 名（`memcpy`、`floor`、`__udivti3` …）会被 LTO 内部化，
  因此源码里用 `libsystem_*` 薄包装导出，再由 `post_build.export_symbols`
  在 `.dynsym` 中就地改名为 ABI 名；crate 内调用仍走原名，不存在双实现。

## 3. 缺口与优先级

### P0：POSIX 语义正确性

- `access()` 已使用 real id；`faccessat(AT_EACCESS)` 已使用 effective。
- `execve(envp)` 已生效。
- `fork()` 已改为 POSIX `-1 + errno`（此前直接返回负 errno）。
- `getrlimit/setrlimit/prlimit64` 已实现；`RLIMIT_NOFILE/NPROC/DATA/STACK/
  CPU/AS/MEMLOCK/FSIZE` 均有实际强制点（FSIZE 超限 `EFBIG` + `SIGXFSZ`）。
- 信号：`NSIG=64`，标准信号合并、实时信号（SIGRTMIN..SIGRTMAX）逐条排队；
  `siginfo/sigaltstack/sigqueue` 已实现。剩余：handler 入口 `sa_mask` 自动
  阻塞与完整 `SA_RESTART` 矩阵。
- 仍需：`utimensat/futimens` 的 owner/权限规则（UTIME_NOW vs 任意时间）。
- 仍需：`chmod/chown` 的 setuid/setgid 清除细节、sticky 目录细节复核。

### P1：POSIX 通用对象

> 2026-11-25 复核：下列 1–5 均已实现并有回归用例（`shmopenprobe`、
> `mlockprobe`、`aioprobe`、`pselectprobe`、`spawntest`），本节保留为设计记录，
> 不再算缺口。

1. **`shm_open/shm_unlink`**
   - 现在是 `SYS_SHM_*` 私有接口；补 POSIX 名字空间。
   - 名字→`ShmRegion` cap 的表放在内核还是 shm 服务：优先内核小表，`/dev/shm` 只做视图。
   - `open` 返回普通 fd，`mmap` 走现有文件映射/共享帧路径。
2. **`mlock/munlock/mlockall/munlockall`**
   - 现有 Shm 默认 unswappable；对匿名 mmap 增加 VMA pinned 标记与 `RLIMIT_MEMLOCK`
     记账。
   - 这是通用实时/低延迟内存语义，不是媒体专用。
3. **异步文件 I/O**
   - 内核提供显式 `SYS_AIO_SUBMIT/CANCEL/POLL`：显式 offset 的
     read/write，完成记录发 completion port；空闲 CPU / `aio_poll` 驱动，
     普通 POSIX read/write 不变。readiness 继续用 `poll/select`。
   - libsystem 的 POSIX `aio_*` 直接消费这套内核队列：提交即入内核队列，
     完成经每进程一条 pipe 的 PortRecv 返回，`aio_dispatch` 一次性线程
     负责收 CQE 并投递 `sigevent`。没有每请求线程，也没有第二套内核通道。
   - 请求执行前校验提交者仍是同一进程（pid + 页表根）；`reap/discard`
     在释放用户地址空间前丢弃该进程未执行的请求。
4. **`pselect` / `ppoll` 等价能力**
   - 现有 `poll/select` 补信号掩码语义；不引入 epoll。
5. **`posix_spawn` 文件动作**
   - 用于服务启动、重定向、CLOEXEC 卫生；不新开进程创建通道。

### P2：通用设备/I/O 面

- 字符设备 fd 的 `read/write/mmap/ioctl/poll` 语义统一；`ioctl` 只承载设备特定命令，
  不作为新的通用 ABI。
- `O_DIRECTORY/O_NOFOLLOW/O_PATH/O_CLOEXEC` 等 flags 补齐。
- `stat` 字段、`getdents` 稳定 inode、`PATH_MAX/ARG_MAX` 提升。
- `msync` 按范围、`fsync` 按文件、页缓存/demand mmap（这是 VFS 修复，不是媒体特化）。

### P3：实时与配额（通用）

- `sched_setscheduler` 的 `SCHED_FIFO/RR` 语义复核；`SCHED_SPORADIC` 等 POSIX 实时策略
  按需补。
- `mlockall` + `RLIMIT_MEMLOCK` 支撑低延迟；不是音频专用。
- `setrlimit(RLIMIT_AS/CPU/NPROC/NOFILE)` 全面强制；`prlimit64` 仅限 self/授权目标。
- `clock_nanosleep`/`timer_create` 的高精度路径。

## 4. 媒体/AI 如何受益（不特判）

- 大帧/张量：`shm_open` + `mmap` + `mlock`，零拷贝、可跨进程、可传 fd。
- 异步设备：设备 fd + `aio_*`/`poll`，完成通过 fd 可读/信号通知。
- 实时音频/视频：`sched_setscheduler` + `mlock` + `clock_nanosleep` + `poll`。
- 多用户/配额：`setrlimit` + 文件权限 + fd 能力位 + 审计。
- 模型/素材：普通文件 + `mmap` + 页缓存；内容寻址是用户态库/服务，不是内核通道。

## 5. 非目标

- 不做 `/dev/media` 全局复用通道、`/dev/ai` 专用设备、内核帧队列/推理队列。
- 不引入 Linux epoll/io_uring/seccomp/LSM/namespace 作为原生 ABI。
- 不为“媒体”或“AI”增加特权 syscall；需要的能力用 fd 权限/配额表达。

## 6. 实施顺序

1. 完成 rlimit 强制点（AS/DATA/STACK/MEMLOCK）与 POSIX 时间/权限细节。
2. `shm_open/shm_unlink` + `mlock` + `RLIMIT_MEMLOCK`。
3. POSIX AIO（内核 AIO 队列 + libsystem 完成分发）+ `pselect` 信号掩码。
4. flags/stat/dents/PATH_MAX 等兼容性收敛。
5. 实时调度与配额复核；保持通用。

每一步都必须带：**能力/配额/审计**，且不改变“普通 POSIX 程序无需感知”的前提。
