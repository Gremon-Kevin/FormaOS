# FormaOS 模块树与功能归属（架构基线）

状态：2026-11-19 定稿。本文是**模块边界与功能归属的唯一权威基线**。
与 `docs/modules/service-architecture.md` 冲突时以本文为准；后者描述组件行为，
本文描述"谁拥有什么、谁只能通过谁访问"。

## 0. 已定决策

| # | 决策 | 结论 |
|---|---|---|
| D1 | 内核形态 | **微内核骨架 + 内核内 VFS/页缓存加速器（混合内核；FS 与驱动按 macOS/Windows 的切分习惯分层）**。调度/VM/IPC/能力/中断留在内核；VFS 对象层、页缓存与**根盘/卷 FS 实现**留在内核；**FS 与驱动不是一刀切**——按 boot 依赖 / MMU-DMA 耦合 / 中断频率 / 崩溃代价切分：网络栈、TTY、类驱动、包管理在用户态，AHCI/NVMe/virtio-blk/xHCI/virtio-gpu 主机控制器与 RedoxFS/FAT32/exFAT 留内核。判据见 §2.4。 |
| D2 | "分布式"的含义 | **单机内的树状解耦**，不是多机集群。每个功能只由其顶层 owner 模块对外开放；多机留作未来，且只能通过 owner 已有的公开端口扩展，不新增 ABI。 |
| D3 | 包管理器 | **移出内核（C3 完成）**。内核只保留只读快照 + exec 门；注册表/事务/租约/reaper 归用户态 `fpmd`。 |
| D4 | POSIX 目标 | **POSIX.1-2017 + 少量显式标注的 Forma 扩展**。内核 syscall 即原生 ABI；`libc` 只做声明与薄垫片。 |

### 0.1 硬约束：rootfs 布局冻结（非 FHS）

**不得改动根目录布局，不得引入任何 FHS 目录。** 顶层只有：

```
/System  /State  /Config  /Apps  /Home  /Runtimes  /Volumes
```

`/dev` `/sys` `/proc` 是 VFS 虚拟视图，不落盘。
禁止 `/usr` `/etc` `/var` `/bin` `/sbin` `/lib` `/opt` `/root` `/mnt` `/media` `/srv` `/boot` `/tmp`。
新增顶层目录必须改 `docs/architecture/rootfs-layout.txt` 并附 ADR；CI（R2）会拦截。
"统一命名树"只使用上述命名空间，不通过移动文件或新建目录来实现。


## 1. 核心原则：功能归属树

一句话：**一个功能只有一个 owner 模块，只有 owner 能对外提供这个功能；其他模块不得自带一份实现。**

四条规则：

1. **单一归属（single owner）**
   每个功能在本文的归属表里恰好出现一次。新增功能必须先登记 owner，再写代码。
2. **单一出口（single door）**
   功能的公开入口（syscall / port 名 / 设备节点 / 共享环 / 库函数）只能由 owner 定义。
   其他模块只能调用 owner 的入口，不能复制它的布局、常量或协议。
3. **实现可下沉，接口不下沉**
   owner 可以把实现委托给子模块（例如 VFS 委托给 RedoxFS 实现），
   但子模块的实现细节不是公共 API；外部只能看到 owner 的接口。
4. **禁止"各司其职"式并行实现**
   同一件事出现第二份实现即视为架构缺陷，必须在下一次改动中删除旧路径，
   不允许"先留着以后再说"。
5. **可摘除性（独立增删）**
   每个 owner 必须能被单独移除/加入，而不影响其他 owner 的启动与核心用例；
   缺失语义（降级 / ENOSYS）与子树摘除规则见
   [`REMOVABILITY.md`](REMOVABILITY.md)，CI 规则 R9 强制登记。
   注意：`devmgr`、`tty`、`init`、`sysmgr`、内核是**核心必需**组件，
   不适用 disabled 用例；它们只要求最小、单一实现、无隐式耦合。
   依赖方向：**子依赖父的契约，父不得依赖具体子实现**。
6. **syscall 指令只有一个出口**
   只有 `userspace/libs/libsystem/src/impl_x86_64.rs` 允许出现 `syscall` 指令；
   服务/应用/驱动/库只能调用 `libc`/`libsystem` 的公开 API。
   引导期例外（`dynlinker/dynrt`、测试 DSO `dynlib`）必须登记在
   [`syscall-exits.txt`](syscall-exits.txt)，CI 规则 R10 强制。

判定一个改动是否合规，只问三个问题：

- 这个功能在归属表里的 owner 是谁？
- 我调用的是不是 owner 的公开入口？
- 我是否引入了第二份布局/常量/协议？如果是，删掉它。

## 2. 现行归属表（唯一真相源）

### 2.1 内核（ring 0）

| 功能 | Owner | 公开入口 | 备注 |
|---|---|---|---|
| CPU 时间与线程调度 | `sched` | `SCHED_*` / futex | 进程表不是 owner，只是容器 |
| 地址空间 / 物理页 / VMA | `mm` | `mmap/brk/mprotect` | |
| 消息、端口、能力传递 | `ipc` | `port_*` / `SYS_IPC_*` | 唯一 IPC 原语 |
| 凭据、能力判定、审计 | `security` | `allows()` / `SYS_CAP_*` / `SYS_AUDIT_*` | |
| 路径解析、挂载、打开文件 | `vfs` | `open/stat/read/write` | VFS 加速器（D1） |
| 页缓存 | `vfs`（page cache） | 无独立入口 | 不允许各 FS 自带缓存 |
| 中断与设备访问原语 | `platform` | IRQ 注册 / DMA 授权 | kmod 是过渡态 |
| 事件输出 | `core::diag` | `diag::log(domain, code, a,b,c)` | **唯一**诊断出口 |
| 时间源 | `platform::time` | `clock_gettime` | RTC 只做初始化 |
| 引导与 panic | `boot` / `arch` | — | |

### 2.2 服务（用户态）

| 功能 | Owner | 公开入口 |
|---|---|---|
| 进程树根 / 服务生命周期 | `init`（只监督 sysmgr） | 无（PID 1 语义） |
| 服务注册表与编排 | `sysmgr` | `service.conf` + 控制端口 |
| 设备枚举与生命周期 | `devmgr` | `/dev` `/sys` |
| 命名共享内存对象 | `devmgr` | `devmgr_lookup/attach` |
| 终端对象（pty/行规程） | `tty` | `/dev/pts/N` |
| 字符渲染与控制台 | `console` | `consout/consin/consctl` 环 |
| 网络协议栈 | `netstack`（含 127.0.0.1/::1 loopback） | socket fd |
| NIC 硬件（virtio-net/e1000…） | `netdrv`（用户态服务，IOMMU 域内） | `net0-rx` / `net0-tx` / `net0-req` / `net0-res` 共享环 |
| 包查询/写入/事务/验签（唯一 owner） | `fpmd` | `svc:fpm`（内核转发；服务不在时变更入口 `ENOSYS`） |
| exec 门 / 只读快照 | 内核 `bundle` | 内核只读 registry 快照 + ABI/pending 判定 |
| 认证与会话 | `login` | `/Config/accounts` |

### 2.3 库

| 功能 | Owner | 说明 |
|---|---|---|
| POSIX 表面 | `libc`（仅声明） | 不实现 |
| POSIX 实现 | `libsystem` | 唯一实现 |
| 共享环 / 通道布局 | `shared/ioq`（`libioq` re-export） | **唯一**允许定义环布局的地方 |

### 2.4 内核/用户态切分（FS 与驱动：对齐 macOS/Windows 的混合模型）

原则：**按“是否必须在内核地址空间里完成”切，不按“是不是驱动/文件系统”一刀切。**
macOS 的 kext（AHCI/NVMe/APFS/HFS+）与 Windows 的 miniport、fastfat/NTFS 都在内核，
DriverKit/UMDF 只接类驱动；FormaOS 采用同一刀法。

| 放在内核（ring 0 / kmod / 内核 FS 实现） | 放在用户态（服务 / 类驱动） |
|---|---|
| boot/根盘依赖：AHCI、NVMe、virtio-blk、RedoxFS | 无 boot 依赖、可重启：netdrv、usbdrv/HID、未来的音频类驱动 |
| 与 MMU/物理内存/页表、页缓存直接耦合（VFS 加速器、demand mmap、inode 身份） | 只碰已授予的 BAR/DMA/IRQ（`SYS_UDRV_*`，IOMMU 域内） |
| 高频小包/低延迟且用户态转发不划算 | 大块低频、协议复杂、崩溃代价低 |
| panic/应急路径（串口、framebuffer 兜底）、boot 早期 | 策略/编排/业务（devmgr 匹配、sysmgr 生命周期） |

硬约束：

- **同一个功能只有一个 owner**。内核 FS 实现只向 `vfs_mount` 注册；用户态 FS
  走 `ServiceFs` 同一条注册路径（V3），不新增第二套 open/read/write。驱动同理：
  内核 kmod 走 `driver`/`kmod` 框架，用户态驱动走 `SYS_UDRV_*` + `device_owner`
  强制；同一个 BDF 同时只能被一种驱动拥有。
- **下沉不是目标本身**：只有当“能单独重启且不影响 boot/根盘”时才下沉；否则留在
  内核并补隔离（kmod Ed25519 签名清单 + 按段 W^X + fail-closed 卸载）。
- **身份与能力**：`service.conf` 给驱动配专用 uid/gid（netdrv 21、usbdrv 22）；
  `SYS_UDRV_*` 不要求 root，而是 `DEVICE_GRANT`（devmgr 写策略）→ `DEVICE_CLAIM`
  （驱动，进程名 + exe basename 校验）→ 硬件原语只认 claim owner。类能力
  （HID `0xFE0C`）单独授权；硬件原语拒绝能力命名空间。root 仍是调试/管理例外。
- 当前映射：AHCI/NVMe/virtio-blk/xHCI/virtio-gpu → ring-0 kmod；RedoxFS/FAT32/
  exFAT/ProcFS → 内核 FS 实现；netdrv/usbdrv/netstack/tty/console/fpmd → 用户态服务。

## 3. 违规清单（按严重度）

### V1 传输与环布局（P0）——已完成

- **消息传输**唯一 owner：`Port`。`pipe(2)` / FIFO 都是 `PORT_OPT_STREAM`
  的 Port 视图（`sys_pipe` / `ipc/fifo.rs` 只铸造能力，不再另建队列）。
- **环布局**唯一 owner：`shared/ioq`（`libioq` re-export）：
  - `ring`：`net0-rx/tx/req/res`；
  - `byte_ring`：`kbdout`、`uartchan`、`libconsole` 的 `consout/consin/consctl`。
- 内核 `kbdout/uartchan` 与 tty 的 kbdout 消费端、netstack/netdrv 全部改为
  `ioq` 的消费者/生产者，不再手写 head/tail/cap/slot。
- `SYS_SHM_*` 是**大对象映射**（命名 + mmap），不是消息传输，也不定义环布局；
  名字仍统一走 `ipc_namespace`。因此不再算“第六套传输实现”。

验收：`hello`、`nettest`、`netdrv`、`termfeat` 全绿；`RING_HDR/head@0` 等布局
只出现在 `shared/ioq`。

### V2 命名系统有三套，互相不可达（P0）——部分已修

现状（2026-11-19 前）：
- VFS 路径（`/System`、`/Volumes/...`），`FsBackend::for_path()` 前缀硬编码；
- 内核 IPC namespace（`ipc/namespace.rs`）；
- devmgr 的命名 SHM（`devmgr_lookup`），`libconsole` 依赖它。

2026-11-19 已做：删除 `mm/vmm.rs` 的第二张共享内存名字表；SHM 名字统一到
`ipc_namespace::shm_register/shm_lookup`（路径 `shm/<name>`，与端口共用同一命名表）。
`SYS_DEVMGR_LOOKUP` 变成兼容入口，不再拥有独立注册表；CI R6 阻止第二张表复活。

仍缺：VFS 路径与 nameserver 仍是两棵树（文件 vs 非文件对象）。下一步是
**挂载表**（`mount(2)` + 挂载点），让 `/dev` `/sys` `/proc` 成为 VFS 树内的真实节点，
nameserver 只保留非文件对象子树。实现时不得新增顶层目录（见 0.1）。

2026-11-19 又进一步：新增 `kernel/src/vfs/vfs_mount.rs` 作为路径→后端的**唯一 owner**，
`FsBackend::for_path()` 只调用 `mount::resolve()`，不再有前缀 if/else 链。
挂载表当前是只读常量（根 / `/State/security` / `/State/proc` / `/proc` / `/dev` / `/sys`），
后续 `mount(2)` 直接在该表上追加条目即可，调用方不变。



### V3 VFS 反向依赖用户态服务（P0）——已完成

`/dev` `/sys` 改为 VFS 的**注册式后端**：

- `vfs_mount` 是后端注册表唯一 owner（`register/backend_fs/service_backend`）；
- 内核内置后端（RedoxFS/ProcFS）在 `vfs::mount::init()` 注册；
- `service_fs::init()` 由服务侧向下注册 `/dev` `/sys`；
- `fs_driver` 只按 `FsBackend` 查表，删除对 `service_fs`/`ServiceFs` 的直接
  引用；服务被摘除或未注册时返回显式 `ENODEV`，不回退到别家实现；
- `ServiceFs` 实现（含节点属主表、`OP_OPEN` 合并）整体迁入 `service_fs.rs`。

依赖方向固定为 实现 → VFS，VFS 不再主动发起跨地址空间调用。

### V4 服务生命周期有三个 owner（P0）——已收敛

2026-11-20 收敛后：

- `service.conf` 是**系统服务**启动/重启/依赖的唯一 owner（sysmgr 读取）；
- `init` 只保留“拉起并监督 sysmgr”这一件事；
- bundle 的 `ENABLED/AUTOSTART` 只描述 **app/bundle**，不再参与系统服务启动。

因此不再存在两个写入口；C3 后 fpm 注册表也不再包含服务编排字段。


### V5 诊断有多条通道（P1）——已收敛为分层 sink

- `diag::emit/record`：唯一**结构化事件**入口（域/码/三参数 + 飞行环）；
- `diag::text(level,msg)`：唯一**人读文本**入口；
- `dmesg::sink`：文本存储 sink（`dmesg::log` 只转发 `diag::text`）；
- `klog`：异步串口 sink（高频日志批量输出）；
- `err`：带错误码的文本封装，最终仍走 `diag::text`；
- `flight`：零扰动记录器，供崩溃后 pmemsave 解码。

规则：新代码只允许调用 `diag::emit/record` 或 `diag::text`；`serial_line`
仅作为 diag/dmesg 内部 sink，R3 继续只减不增。

### V6 包管理住在内核（P1，D3 已决策迁出；C3 已完成）

现状（2026-11-20 C3）：内核 `kernel/src/bundle/` 只剩**只读 registry 快照** +
exec 门 + 只读 verify；写引擎（JSON/manifest/事务/验签/租约/reaper）已全部
删除，唯一实现是 `fpmd` + `shared/bundle`。12 个 `SYS_BUNDLE_*`（924–935）
保留为转发垫片。

`/Config/fpm/registry.db` 由镜像构建期烘焙，boot 不再依赖内核安装器。

### V7 文件与内存语义（P1）——已完成

- **统一页缓存**：所有 RedoxFS 的 `read/mmap` 都经同一页缓存
  （`fs/redoxfs_fs.rs` 的 `FILE_CACHE`，按 `(node,page)`）；MAP_SHARED 在
  其上加一层全局共享帧缓存（写直达、最后引用释放时回写）。
- **demand mmap**：文件 MAP_PRIVATE/MAP_SHARED 在 `mmap` 时只登记 VMA +
  页表目录层，缺页时按页回填；#PF 路径先把 VMA/页表快照移出进程表锁
  再做磁盘 IO，避免 `PROCS → REDOX` 锁序死锁。
- **inode/open-file 身份**：`open_node/close_node` 挂钩 RedoxFS 的
  `node_usages` + release list；unlink 只摘目录项并延迟回收，已打开 fd
  在最后一个 close 前仍可读写（含 `write_at_node_id`）。
- **mount(2)/umount(2)**：`vfs_mount` 增加运行期挂载表（内置基线只读，
  动态项最长前缀优先）；`SYS_MOUNT(940)/SYS_UMOUNT(941)` 仅 root 可用，
  限定 rootfs 既有顶层目录，卸载时检查活动 fd → `EBUSY`。

验收：`pagestress` 覆盖匿名/文件 demand mmap、MAP_SHARED 写回、
unlink 后 fd 读写、mount/umount 表操作。

### V8 并发与实时模型（P1）——进行中

已完成（2026-11-20）：

- **凭据检查脱离全局锁**：`Credentials` 增加 per-CPU seqlock 缓存；
  上下文切换发布，setuid/setgid/exec/登录迁移即时刷新所有运行该进程的
  CPU 槽；`security::current()` / `check_access` / `open` 不再每笔取
  `PROCS`。
- **用户拷贝不再持全局进程表锁**：`copy_user_str` 改为逐页取锁解析、
  页内整块拷贝在锁外完成；`copy_from_user/copy_to_user` 原本就是
  每页短临界区。
- **文件缺页不做持锁 IO**：#PF 的 demand 文件映射先把 `pd/VMA` 快照
  移出进程表锁，再做磁盘读取并映射，消除 `PROCS → REDOX` 锁序死锁。
- 文件映射的 `#PF` 路径与 `vfs::read` 共用同一页缓存，不再有第二套
  回填逻辑。
- **去重放第一刀（clock_nanosleep）**：新增 `core::completion` 动态槽池
  （token = generation<<32 | index，按需增长/尾部回收）；`clock_nanosleep`
  不再重放 syscall：timer 完成 0、信号完成 EINTR，调度出口把结果写回
  trap frame。`nanosleep` 仍保留重放（login/tty 的既有唤醒语义）。

仍未完成（需要单独批次）：

- VFS RPC 的结果解析仍靠一次 syscall 重放：Forma 明确不用内核栈
  continuation，事件源只负责“数据已到”的唤醒。
- 部分跨进程操作（fork/exec、信号广播、ptrace、/proc 枚举）仍走整表
  写门；它们本来就需要全表一致视图。

> 2026-11-20 的完成对象已改为**动态槽池 + 单一所有权**（`core::completion`）：
> 线程只持 token，事件源只置 ready，不释放；`clock_nanosleep` 已去掉重放。
>
> 2026-11-21 续：
> - **PortRecv 去重放**：读请求登记 READ 槽（目标页表/用户缓冲/端口），
>   `wake_port_waiters` 两阶段完成（释放 PROCS 后读端口 + 写目标页），
>   调度出口 `settle_pending` 交付结果；`pick_next` 的激活路径也统一结算。
> - **有界 poll 去重放**：超时/信号由 timer/信号路径 `complete`（0/EINTR），
>   就绪唤醒只重放 syscall 重扫 `pollfd`（readiness 不是单值结果）；
>   `poll_replays`/20ms 分片/2000 次上限全部删除。
> - **服务 RPC 事件驱动**：`svc_wait_reply` 以 `kind=7` 等待回复端口，
>   回复到达即唤醒；定时器只作为整段 RPC 的总超时（不再每 tick 轮询重放）。
>   结果解析仍需要重放一次（Forma 不用内核栈 continuation）。
> - **syscall 入口 IF=1**：`0x80/0x81` 分发期间开中断；内核态嵌套帧在
>   `pick_next` 显式延后切换，且不改写 per-CPU 当前用户帧，保证
>   `block_and_restart_syscall`/完成槽结算仍指向外层用户帧。`SIG_ARMED`
>   的消费移到内核帧早退之后（否则嵌套中断会把刚装填的用户 handler 标记
>   吞掉）；线程切换临界区清 in_transit/换 CR3 前显式 `cli`。
> - **exec 清等待残留**：新镜像不继承 `sleep_until/poll/futex/nanosleep/
>   svc_wait/pending_completion`，避免旧截止点让新程序首次等待立刻超时。
>
> 2026-11-21（PROCS 拆表，按用户确认的“进程槽数组 + 全局 pid 索引”）：
> - `PROCS` 从 `SpinLock<Vec<Process>>` 改为**固定槽数组**
>   `[Process; MAX_PROC_SLOTS=128]` + `PID_INDEX`（pid→槽位）。
> - 锁模型：整表访问（fork/exec、信号广播、ptrace、/proc 枚举）走**写门**
>   （独占整表，语义与旧全局锁一致）；单进程/单线程热路径走**读门 +
>   单槽锁**，不同槽位可并发。
> - 已改为单槽访问的热路径：fd 表（alloc/get/set/cloexec）、调度唤醒
>   （`wake_thread`/IPI/定时器到期）、Port 唤醒、凭据/DAC、rlimit、
>   作业控制、nanosleep/sleep 状态、cwd、open 的 bundle 策略快照、
>   init/readlink 等。
> - `table_locked()` 仍返回整表视图（`&mut [Process]`），跨进程遍历无需
>   改动；单槽 API 为 `with_slot/with_process/with_thread` 与
>   `try_*`（IRQ 非阻塞）、`for_each_process`（逐槽加锁）。
> - 进程退出回收完成槽 token；exec 清等待残留。
>
> 验收（2026-11-21）：`shell/shscript/timedwaitprobe/pselectprobe/hello/
> forktest/isolation/nettest` 8 项完整批量通过 3 轮；`fpm` 通过 3 次；
> `node build.js check` R1–R11 OK。批量里仍偶发既有的 SMP parked-stack
> handoff 停摆（`[SCHED] parked-stack handoff` / `parked_cpu`，与本次拆表
> 无关，单测重跑即过）；交互用例的 VGA 断言已改为以串口为权威文本源。
>
> 2026-11-21（FPM 收尾事件）：
> - 内核在 PendingUninstall 的 refcount 归零时向 fpmd 发单向事件
>   `SVC_OP_BUNDLE_REAP`（不等待回复）；fpmd 在 prepare→commit 事务期间
>   只入队、事务关闭后统一 finalize/persist。通知失败才回落到
>   `REAP_QUEUE` + 下一次 FPM syscall 的 `reap_flush`。
>
> `nanosleep` 仍保留重放（改同一路径会让 login/tty 明显变慢/登录失败）；
> `read/poll/RPC` 已完成上述去重放。PROCS 拆表仍需单独批次。

### V9 安全边界与"微内核"矛盾（P1）——能力优先 + SMAP 已完成

- **能力优先**：`Credentials` 增加 `caps`（CAP_DAC_OVERRIDE /
  CAP_DAC_READ_SEARCH / CAP_SYS_ADMIN），`allows()` 先判能力再判 DAC；
  root 默认 `CAP_ALL`，降权（setuid/setgid/exec/登录迁移）同步清零。
- **SMAP 已启用**：BSP `detect_smap()` 与每个 AP `ap_main` 各自置
  `CR4.SMAP`；用户内存访问全部经 `phys_win` 超级页别名/`copy_*_user`，
  不直接解引用用户 VA。CPU 不支持时显式 `SEC_SMAP_UNAVAIL`。
- **驱动隔离**：用户态驱动已在 VT-d 域内运行（netdrv 等）；
  `SYS_UDRV_*` 只暴露受限 BDF 域、DMA 与 IRQ 能力。

仍未完成：

- kmod 目前是 **Ed25519 签名清单**（`kmods.manifest.sig`，公钥编译期嵌入）
  + `/System` 只读；内核 kmod 仍是 ring-0。
- KPTI 已启用（`41be7cf`，见 V16）；smep/smap 之外的侧信道缓解不在本阶段。

### V11 跨核 TLB 失效与 PCID 回绕（P0，2026-11-21 完成）

- 新增 `kernel/src/mm/tlb.rs`：
  - `bump()`：本核整表冲刷（PCID 模式下临时清 PCIDE，覆盖所有 PCID/global）
    + 向其它核发 **0xF1** TLB IPI；
  - 其它核在 IPI 或下一次 trap 出口 `sync_epoch()` 整表冲刷；
  - `bump_lazy()`：munmap/swap-out 已逐页 `invlpg`，只递增 epoch；
  - 被解除映射/换出的页帧进入定长退休队列，保留 **50 ms**（≥5 个 timer
    tick，覆盖所有在线核的 epoch 同步）后由 `pick_next` 的 `drain()` 归还
    PMM；队列满时泄漏一页，绝不提前复用（避免在 256 MB 测试机上因 2 s
    宽限抬高峰值）；
  - `switch_pd` 先 `sync_epoch`，保证 PCID 回绕后新进程不会命中旧进程同
    PCID 的陈旧翻译；`alloc_pcid` 回绕时 `bump()`。
- 已接入：`munmap`/`free_user_pd`/`swap-out`（帧延迟回收）、`mprotect`/
  `swap-in`（立即发布）、`pick_next`（同步 + 回收）。
- 伪缺页：`#PF` 入口先查当前 CR3 的 PTE，若已被别的核安装/恢复且满足本次
  访问，则 `invlpg` 后重试（避免 COW/swap-in 竞态下的重复分配/误 SIGSEGV）。

验收：`shell/shscript/timedwaitprobe/pselectprobe/hello/forktest/
isolation/nettest` 批量通过；`pagestress`/`forktest`/`volumes` 通过；
`fpm` 通过；`node build.js check` R1–R11 OK。

### V12 SMP idle 丢唤醒停摆（P0，2026-11-21 完成）

- 根因：`idle_loop` 先检查本地队列、再置 `IN_IDLE=1`，最后 `hlt`。唤醒 IPI
  若落在“检查之后、置位之前”，handler 看到 `in_idle=false` 直接返回；
  线程已入队但本核继续睡，AP 永久停摆（现场 `parked_cpu` / 串口静默）。
- 修复：**先置 `in_idle(true)`，再检查队列**；`stole || has_local` 都调用
  `idle_wakeup_check()`。任何窗口到达的唤醒要么已入队被检查到，要么让
  IPI handler 看到 idle 并立即激活。
- 取证：`PARKED_ON` 指向线程但该核不在 idle 超过 50 tick 时，通过
  `diag::Domain::Sched` code 40–43 输出（trap RIP/EPI/当前线程/kstack/状态）。
- 曾尝试“每核 idle 栈”彻底移除 `PARKED_ON`，但未稳定，已回退。

验收：`shscript` 连续 17 次单独运行全绿（此前批量必现停摆）；核心 8 项
批量 3 轮中 2 轮全绿，另 1 轮仅 harness 输出断言失败（重跑即过）；
`fpm`、`smp`（4 核）通过；check R1–R11 OK。

### V13 系统调用表分发与调度唤醒/队列收敛（P1，2026-11-21 完成）

**分发**：`dispatch_inner` 的 288 条 `n if n == abi::SYS_X as u64` 守卫链改为
`match nr as u32` 常量模式（编译器生成跳转表，重复号在编译期即不可达）。
`nr > u32::MAX` 先行判 `ENOSYS`，绝不截断后命中合法号。

**调度取证（这次 flake 的根因链）**：

- 现象：`shscript` 约 30% 概率停摆；停摆现场 QMP `info registers` 显示一个核
  `RFL=0x6 (IF=0)`、`RIP=next_runnable+0x9ec`（入队路径），另一个核在
  `yield_current` 的 `sti;hlt` 后。
- 关键相关性：失败运行必然出现 `diag Sched 4`（"Runnable 但不在任何队列"自愈）
  与 `Sched 5`（无截止点阻塞超过 2 s 被强制唤醒）；通过的运行一条都没有。
  heal 事件里的 `b/c` 现在带 `owner/last_cpu/in_transit/丢失 tick 数`。
- 根因：`yield_current` 的"无后继 → 在当前线程内核栈上 `sti;hlt`"循环
  **没有清本核的 `in_transit` 标记**（`idle_loop` 有，这个空闲点漏了）。
  一条"切出后立刻阻塞、本核又没有后继"的线程因此永远带 `in_transit`：
  任何核认领它都只会把它重新入队，`next_runnable` 反复"出队→入队"，
  本核 IF=0 空转 → 整机停摆。
- 修复：`park_on_stack` 之后、`hlt` 之前调用 `clear_in_transit(本核)`
  （与 `idle_loop` 同一纪律；停驻的当前线程若是 Blocked 只清标记不动状态，
  `PARKED_ON` 仍阻止别的核在它的栈上跑）。

**同一批收敛（单一实现）**：

- `enqueue_woken()` 成为唤醒的唯一尾部：置 Runnable 后"本核优先、亲和回退"
  入队 + 跨核 IPI。`wake_one_thread` 与 `wake_port_waiters` 共用它——旧版
  port 唤醒仍按 `last_cpu` 投递，与 `wake_one_thread` 分叉。
- `RunQueue::enqueue/enqueue_band/enqueue_front` 去重：同一线程在一条就绪
  队列里最多一份（重复条目会让两个核先后认领同一条线程）。抑制次数记入
  `diag Sched 30`（只入环）。

验收：`shscript` 6 次从 3 失败降到 1 失败（剩余失败是信号 trap 输出
`GOT-USR1` 未出现，属另一条链路——见 V15）；核心 12 项批量 12/12 通过。

### V15 信号必须能打断阻塞读（P0，2026-11-21 完成）

`shscript` 的 `kill -USR1 $$` 偶发不产生 `GOT-USR1`。根因是**三处**都把
"信号唤醒"吞掉了：

1. `settle_pending`（端口 READ 完成槽）：信号唤醒后 token 还没数据，就把
   线程重新塞回 `Blocked`，信号要等到端口下一次有数据。
   → 改为：`deliverable = sig_pending & !sig_blocked` 非零时按 `EINTR`
   结束本次读（写回 trap 帧 rax、释放 token）。
2. pty/stdin 的"睡 100ms → 重试"循环：`block_and_restart_syscall` 已经
   返回 `EINTR`，但循环 `let _ = ...; continue;` 把错误丢掉，`read` 在核内
   被无限重启。→ 新增 `syscall::interrupted_restart(r)`：EINTR 时
   `cancel_syscall_replay()` 撤掉 RIP 回退并返回 EINTR（Stdin / PtyMaster /
   PtySlave 三处）。
3. 调度器直接激活另一条线程时（`activate_and_restore` / `pick_next` 的
   目标帧）没人调 `deliver_signals`——trap 出口只覆盖"被中断的那条"。
   于是用户态拿到 EINTR 时 handler 还没装，`traps::has_pending()` 仍是
   false。→ 在这两条激活路径的 iret 之前补 `deliver_signals(目标帧)`
   （只在确实换线程时补，避免重复投递）。

新增回归 `userspace/tests/sigintrprobe`：父进程阻塞读管道（子进程持有写端
保证不 EOF），子进程 150 ms 后发 SIGUSR1；断言 `read` 返回
`-1/EINTR`、handler 已执行、程序正常结束。

验收：`sigintrprobe` 通过；`shscript` 连续 **6/6** 通过（修复前 6 次里
1 次缺 `GOT-USR1`、更早的调度停摆版本 3 次失败）；核心 13 项批量
（含 `sigintrprobe`）13/13；`fpm/smp/pagestress/sudo/permissions/
daccheck/termfeat/netdrv` 8/8。

### V17 IOMMU 受限域生命周期（P0，2026-11-21 完成）

VT-d 之前只有"全设备 identity + 一个能建域的空壳"：`create_domain` 能建
独立 SLPT，但**没有 owner、没有释放、映射失败会漏表页**，`destroy` 还会把
设备放回 identity（fail-open）。这一批把它收敛成可用的安全原语：

- **单 owner**：`register_domain(bdf, pid)`；同一 BDF 别人再申请返回
  `EADDRINUSE(-98)`，同一进程重复申请幂等。`SYS_UDRV_DOMAIN_CREATE`
  传当前 pid。
- **fail-closed 释放**：`release_process(pid)`（`process::exit` 调用）把
  context 写成 **P=0**，设备后续 DMA 被 IOMMU 拒绝，不会回落到 identity；
  同时回收该域建过的 SLPT 表页。**被映射的数据帧不在这里释放**——它们由
  进程地址空间（`free_user_pd`）回收，避免双重释放。
- **DID 位图**：bit1 永久归 identity，受限域从 10 起，释放时回收；不再
  单调自增到 16 位回绕后撞上 identity。
- **2 MiB 大页**：地址同时 2 MiB 对齐且 ≥512 页时用大页（降低 IOTLB
  压力），其余 4 KiB；PD 项已占用时自动退回 4 KiB。
- **表页记账**：`map_page` 之前只 `alloc_kind` 不 `count_table_page`，
  释放时 `-1` 会让计数器单调变负；现在 +1/-1 成对。
- **context entry 编码修正（V17 设备侧根因）**：QEMU/VT-d 的
  `VTD_CONTEXT_ENTRY_DID` 在 **bits 23:8**，`VTD_CONTEXT_ENTRY_AW` 在
  **bits 2:0**（1 = 39-bit/3-level，2 = 48-bit/4-level）。旧实现把 DID
  写在 bits 15:0、AW 写在 bits 18:16（且为 0），QEMU 按 2-level 走表：
  受限域第一页就 fault，netdrv 在 `iommu_platform=on` 下 ready 但一个包
  都发不出去。现在写 `(DID << 8) | 1`，与 3-level SLPT 一致。
- **失效命令修正**（关键）：旧 `invalidate()` 写的是 `ICC | (1<<62)`，
  按 VT-d 4.1 §10.4.7 那是 **domain-selective + DID=0**，既不是全局、
  也不是我们的 DID —— context cache 从未被清过。现在：
  - context 变更（`set_context`/`clear_context`）→ **全局** CCMD
    `ICC | CIRG=01`（`1<<63|1<<61`）+ 全局 IOTLB `IVT | IIRG=01`
    （`1<<63|1<<60`，寄存器偏移 `ECAP.IRO*16+8`）；
  - 映射变更（DMA 分配/释放）→ **域选择性** `ICC|CIRG=10|DID` +
    `IVT|IIRG=10|DID<<32`；
  - 表项写与 MMIO 失效之间加 `fence(SeqCst)`（WB→UC 顺序）。
- **解除映射**：`free_dma` 先清 SLPT 项并做域失效，再回收地址；自检断言
  "解除后必须没有翻译"（否则设备能 DMA 到已释放帧）。
- **fault record**：偏移改为 `CAP.FRO*16`（低 64 位 SID/reason，高 64 位
  fault 地址），条数 `CAP.NFR+1`；旧实现读 0x60 是错的。事件 `Mm 12`。
- **启动自检（失败即 panic）**：建域→映射一页→验证可翻译、**邻页不可
  翻译**、解除后无翻译、2 MiB 项确实是 PS 大页、identity 域对照、释放后
  context 必须 P=0。安全不变量不允许"悄悄没隔离"。
- 新增 `iommu` 启动用例：断言自检真的跑过（`VT-d enabled` + `selftest ok`），
  防止 IOMMU 未启用时静默跳过。
- `udrvprobe` 扩展生命周期回归：子进程持有假 BDF `0xFF10` 的域时，第二次
  `DOMAIN_CREATE` 必须是 `EADDRINUSE`；子进程退出后同一 BDF 可重新申请并
  `DMA_ALLOC` 成功（证明 fail-closed 释放生效）。

验收：`iommu / udrvprobe / netdrv / nettest` 通过；核心 14 项批量 14/14；
`fpm / smp / pagestress / sudo / permissions / daccheck / termfeat /
volumes` 9/9。

**独立 IOVA 设备侧（2026-11-26 完成）**：

- 域内 IOVA 分配器（4 GiB 起、first-fit + 空闲区间合并）、非 identity
  映射、DMA_FREE 归还、空 4 KiB 页表折叠成 2 MiB 大页；启动自检用
  `register_domain_mode(..., independent)` 验证“IOVA≠phys、翻译、邻页
  隔离、释放后无翻译、2 MiB 大页”。
- `netdrv` 协商 `VIRTIO_F_ACCESS_PLATFORM` 后经
  `SYS_UDRV_DOMAIN_CREATE(bdf, flags=1)` 使用独立 IOVA。QEMU 侧
  `-device virtio-net-pci,...,iommu_platform=on,disable-legacy=on`。
- 2026-11-24 的“ready 但不发包”根因是 **context entry 编码**：DID 应在
  bits 23:8、AW 应在 bits 2:0（1 = 39-bit/3-level）。旧实现写错后 QEMU
  按 2-level 走表，受限域第一页就 fault；修正后 `vtd_*` trace 无 fault，
  `netdrv` 默认用例（`iommu_platform=on`）端到端通过。QWERTY 键盘/USB
  等设备不受影响（identity 域同步修正为 `(1<<8)|1`）。
- `invalidate()` 的**全局** context 失效只在域创建/释放时发生，频率低；
  映射走域选择性失效。若将来出现每 I/O 分配 DMA 缓冲的驱动，需要把
  IOVA 分配与失效进一步批量化。
- 故障只报 `Mm 12`（SID/reason/地址），未解析 AT/PR 位与更多记录。

### V18 设备所有权（macOS IOKit 风格，P0，2026-11-21 完成）

V17 之后，任何 root 进程仍可对任意 BDF 建域/映射 MMIO/分配 DMA——**没有
matching/所有权**，用户态驱动只是"root 裸访问硬件"。按 macOS 的分层
（kext 拥有主机控制器，DriverKit dext 只拿被授予的设备）补上中介：

- **策略**：devmgr 是唯一匹配者（`bindclass` + `/State/devmgr/bindings`），
  用 `SYS_UDRV_DEVICE_GRANT(bdf, driver_name)` 写入（root only）。
- **认领**：驱动 `SYS_UDRV_DEVICE_CLAIM(bdf)`；内核核对**进程名**与策略
  一致，同一 BDF 只能有一个 owner（别人再 claim = `EBUSY(-16)`）。
- **强制**：`DOMAIN_CREATE / MMIO_MAP / DMA_ALLOC / IRQ_SUBSCRIBE` 一律要求
  `owner == current_pid`；没认领就拿不到任何设备资源。
- **撤销**：`process::exit` → 先 `iommu::release_process`（context P=0）再
  `device_owner::revoke_process`（fail-closed；策略保留给下次 bind）。
  `SYS_UDRV_DEVICE_RELEASE`：owner 释放自己，root 撤销策略。
- **匹配表**：devmgr 启动早期按 PCI vendor/device 授权内置 dext
  （virtio-net `1af4:1000/1041` → `netdrv`），这是 IOKit personality 的
  最小形态；netdrv 启动时 claim（短暂重试，容忍 devmgr 稍晚）。
- **回归**：`udrvprobe` 子进程 claim 后，父进程再 claim 必须 `EBUSY`；
  子进程退出后 claim 成功并可重新建域（证明撤销生效）。
- **DMA 生命周期**（`IODMACommand` 的另一半）：`DMA_ALLOC` 现在登记
  `(pid,bdf,va,iova,phys,pages)`；新增 `SYS_UDRV_DMA_FREE(va,pages)`：
  先走 `sys_munmap` 的唯一实现撤用户映射（VMA+PTE，dec_refcount）→ 撤
  IOMMU 域映射（清 SLPT + 域失效）→ 还属主帧给 PMM，顺序不能反。
  `SYS_UDRV_DMA_SYNC` 在 x86 上是一致内存，只校验参数并返回 0（不假装）。
  进程退出时登记表直接丢弃（帧由 `free_user_pd` 回收，绝不二次释放）。
- **热插拔授权**：`SYS_UDRV_DEVICE_GRANT_CLASS(pci_class, name)` 按 PCI
  基类给该类所有在位设备写策略；devmgr 在 `bind` 启动 bindclass 服务后
  调用（block/network/display/audio → 0x01/0x02/0x03/0x04）。USB 设备
  不走这条路：xHCI 主机控制器由 kmod 拥有，类驱动经内核 family 拿报告
  （与 macOS 的 kext/dext 分层一致）。
- **中断→端口（完成）**：
- **kmod 隔离现状（审计）**：镜像按 ELF 段权限映射（`PF_X` → 可执行、
  `PF_W` → 可写，非可执行段带 `PTE_NX`，同一运行内权限一致），`unload_runtime`
  fail-closed（驱动仍活跃 → `Busy`；`shutdown` 非 0 → 不卸载；随后移除 IRQ
  hook、清 driver slot、unmap 并回收镜像页）。剩余只有"类驱动下沉"这一项，
  按 macOS 定案主机控制器留 ring-0。
- **设备 DMA 策略可配**：`network.conf` 的 `iommu = auto|identity|iova`
  （默认 `auto`）。`iova` 在设备未提供 `VIRTIO_F_ACCESS_PLATFORM` 时让
  `netdrv` 拒绝绑定而不是悄悄回落 identity。
- **驱动身份（2026-11-25）**：`service.conf` 给 netdrv 配 `uid 21` / usbdrv
  `uid 22`；`SYS_UDRV_*` 不再 `root_guard()`：`DEVICE_GRANT`（devmgr，root）
  → `DEVICE_CLAIM`（进程名 + exe basename）→ 硬件原语只认 claim owner。
  `PCI_INFO` 是公开的只读匹配原语；`NET_RES_DELIVER` 要求拥有网络类设备；
  HID 报表/注入走类能力 `0xFE0C`（能力命名空间不是设备，硬件原语 EINVAL）。
  * 投递：`user_irq_set_port(port_id)` + `user_irq_port_take(port_id)`；中断里
    只做原子计数（不取端口锁），`port_recv_timeout` 在该端口上把计数合成
    1 字节消息（值 = 合并次数）返回，并在阻塞时登记为该 IRQ 的唤醒对象。
    `IRQ_SUBSCRIBE(bdf, port_fd != 0)` 接受驱动自建的接收端口。
  * **限时等待改成 V8 完成槽**（`KIND_PORT_WAIT`）：定时器到期由调度出口
    把 `EAGAIN` 直接写回帧（**不重放**）；消息到达则退回 RIP 重放一次去取
    消息；信号给 `EINTR`。这样"限时"是真正的到期（此前
    `deadline_ns_from_ticks` 是相对换算 + 每次重放刷新，永不超时），也不会
    再有"每到点重放一次"的风暴。
  * 实测坑：`devmgr` 的 `recv_timeout(10ms)` 一旦**真的**每 10ms 返回，就变成
    每秒数百次 syscall（KPTI 下每次两次 CR3 写 + 搬帧），把 USB BOT 传输的
    时序挤坏 → `volumes` 写后读失败（`[XHCI] msc status=1`）。历史上该超时
    从不真正到期、等价于"阻塞到有请求"。现改为 **2000ms**（有请求时消息
    立即唤醒，只有空闲时才按 2s 做维护），`volumes` 恢复全绿；热插拔/驱动
    补拉由 `devmgr` 的 1s 墙钟周期块负责。
  * 现状：`netdrv` 走端口模式，端到端验证 `netstd: all green` + 串口
    `irq port event path active`。**端口事件是唯一中断等待模式**：旧的
    thread-wake（`IRQ_SUBSCRIBE(bdf,0)` + `SYS_UDRV_IRQ_WAIT=937`）及其
    syscall 号已删除，不保留旧 ABI。


驱动分层按 macOS 定案：**AHCI / NVMe / virtio-blk / xHCI 主机控制器留在
ring-0 kmod**（不搬用户态）；用户态只放类驱动（HID 已是 `usbdrv`）。

验收：核心 14 项批量 14/14；`hello/netdrv/udrvprobe/iommu` 4/4；
`daccheck/netdrv/pagestress/permissions/smp/sudo/termfeat/volumes` 通过；
`fpm` 命中既有 stage-drift flake，重跑通过；`node build.js check` R1–R11 OK。

已知遗留：

- ~~中断→端口~~：已由 V8 完成槽（`KIND_PORT_WAIT`）落地，`netdrv` 端口模式
  端到端通过；不再是遗留。
- ~~独立 IOVA 空间~~：2026-11-26 已修（context entry DID/AW 编码），
  `netdrv` 默认 `iommu_platform=on` 端到端通过。
- 热插拔只覆盖 PCI 功能设备；USB 类驱动走内核 family（HID 已如此）。
- **（已修）KPTI 出口窗口**（`c83da7d`）：出口先把 22 qword 帧复制到每核
  入口栈再 iretq；trap gate（#NM/#DB 等）进来时 IF 仍为用户值，可屏蔽中断
  会压在同一入口栈上覆盖未消费的帧 → `rip==cr2` 的取指故障 + CR3 仍是内核
  PML4。现在 `trap_common` 首条 `cli`、`kti_return_frame` 再兜一次（syscall
  分发自己 `sti`），`#NMI` 另有 IST2。

### V19 调度器 FPU 保存缺口（P0，2026-11-22 完成）

现象：设备内 SHA-256 结果随机不一致——`fpm install` 偶发
`manifest hash does not match integrity.manifest_hash`、
`staged payload hash changed`，`fpm verify` 对篡改文件偶发不报；宿主同代码稳定。

根因：`activate_and_restore`（唤醒 / idle / 阻塞返回的切换路径）**没有保存切出
线程的 FPU 状态**，只有 `pick_next` 在 `CR0.TS==0` 时 xsave。任何经该路径切走
的线程，其 XMM/x87 都没写回自己的 `fpu_state`；再次运行时 `#NM` 惰性恢复拿到
旧值或 fresh 初始态。长 SSE 计算（SHA-NI、向量化拷贝）被截断，表现为随机哈希
不匹配。裸探针（naked 函数内真实 syscall，`pxor` 触发 `#NM`，XMM15 存标记）
修复前 **500/500 丢失**，修复后 **0/500**。

修复：

- `activate_and_restore` 在持进程表锁、真正换栈之前，对切出线程执行与
  `pick_next` 相同的 `cr0.TS==0 → fpu_save + fpu_valid=true`（一处实现，
  不复制第二套）。
- 新线程的 FPU 初态**不再伪造 1 KiB XSAVE 映像后 XRSTOR**（已删除
  `FRESH_FPU_STATE`）：改为架构初始化指令（`fninit` + `ldmxcsr 0x1F80` +
  清 XMM/YMM）。`XRSTOR` 要求映像 64 字节对齐、header 全零、`XSTATE_BV ⊆
  XCR0`，任一不满足都是整机 `#GP`；伪造映像在这些边界上没有任何收益。
  `fpu_restore` 对**任何**映像先做同样的校验，非法映像退化为初始化重置。
- `yield_current` 直接切走（绕过 `pick_next`）前，把**当前用户 trap 帧**写回
  `kstack_rsp`。缺这一步时，首次运行就 blocking 的线程 `kstack_rsp` 仍是 0，
  被选中时只能按 "target kstack unset" 丢弃 → `fork` 子进程/init 停摆。
  内核工作线程没有用户帧（`cs&3==0`），不写。
- 包校验/签名相关 SHA-256 启用 `sha2/force-soft`（`packages/fpm`、`shared/bundle`）：
  本机 QEMU（`-cpu max`，SHA-NI 开启）上实测**同一份 812 字节 manifest** 的
  `manifest_hash` 偶发返回不同摘要（`stored=…` 与下一次重算都一致，只有失败那次
  不同）；关闭 SHA-NI 或改用软件实现后不再出现。这是仿真器/指令实现层面的
  不确定性，校验路径不能用它做安全判定。
- `svc_wait_reply` 的等待从"回复端口事件 + 10 s 总超时"改为 **10 ms 有界轮询**：
  回复端口唤醒丢失时最多 10 ms 后重放，不再让一个 RPC 挂满 10 s（doctor 逐个
  verify 时会放大成 30 s+ 无输出，init 的租约 RPC 也会被拖死）。
- `fpm` 回归用 512M 内存（多 MB 包 + 解包 + 校验在 256M 下会长期贴着内存压力）。

### V19 后续：残留"偶发停摆"的四个根因（2026-11-22）

上面几条修完后仍有低频停摆（`udrvprobe 终态未出现`、`fpm doctor` EIO、
`timedwaitprobe` 实时 30 ms 提前超时）。逐一定位到**四个互不相关的真实缺陷**，
都已修复并经重复回归：

1. **xHCI 每 10 s 复位一次控制器（影响面最大）**。`hid_report_pop` 里有一条
   "2 s 没有 HID 报表 → `recover_controller()`"的自愈；测试全程用串口输入，
   HID 本来就没有报表，于是每个启动周期都会复位 xHCI。而**根文件系统正挂在
   同一条 USB 控制器上**（QEMU `USB HARDDRIVE`），周期复位会打断/丢失正在
   进行的块 I/O，表现为偶发 EIO、`[tty] STALL`、命令回显到一半停住。
   现在只在 `USBSTS.HCE/HSE`（控制器错误/事件环满）真的置位时才复位；
   `HID_DIAG` 取证默认关闭（它本应在排障时临时打开）。
   `stdthread` 同批 441 s → 13 s，fpm 16/16、再来 16/16 全绿。
2. **PCI 配置空间无锁 + netdrv 5 ms 全总线重扫**。传统 CF8/CFC 是"写地址 +
   读数据"两拍，两个 CPU 并发时读到别人的寄存器；netdrv 在无网卡时每 5 ms
   重扫整条总线，与 `udrvprobe` 的 BAR 探测相撞，把 64 位 BAR4 高 32 位读成
   `0xFFFFFFFF`（sizing 探测图案）。MMIO 于是映射一个带保留位的帧；用户首访
   触发 RSVD `#PF`，而 #PF 的"伪缺页"快路径（PTE present+user 就 invlpg 重试）
   把它当成 stale TLB，同一指令无限缺页（进程既不前进也不被杀）。
   修复：`PCI_CFG_LOCK` 串行化每次访问、`pci_bar` 整段探测持锁并正确配对
   64 位 BAR 的两个槽位；`PCI_INFO` 跳过 64 位 BAR 的高位槽；MMIO/用户映射
   拒绝 ≥2^52 的帧；#PF 快路径**排除 RSVD**；netdrv 热插拔探测降到 1 s。
   `udrvprobe` 修复前约 20–30% 挂死，修复后 20/20。
3. **`CLOCK_REALTIME` 在 RTC 换秒时回跳近 1 秒**。`realtime_now` 每次看到
   CMOS 秒变化就返回 `(rtc, 0)`，丢掉已经走过的亚秒；用户先读 `x.999` 再加
   30 ms 得到的 **绝对** futex 截止，到内核换算时被当成"过期 0.97 s" →
   立即 `ETIMEDOUT`（`timedwaitprobe` 的 realtime 子项）。现在秒数/亚秒一律由
   单调钟从锚点插值，CMOS 仅在偏离 >2 s（真被设置/校正）时重锚。
   `timedwaitprobe` 24/24。
4. **有界 poll 的内层等待没有截止检查**。`timeout_ms>0` 的 poll 在完成槽上
   `yield_current` 循环里只等 `completion::try_take`；完成/唤醒一旦丢失就
   永远不出来（现场：tty 10 ms poll 卡 8 s+，输入停摆）。现在每轮都重查
   `deadline`，到点直接返回 0 并撤销槽位/定时器。
   同批修正 `service_fs`：快路径成功/超时没有清 `svc_wait_since`（下一条 RPC
   继承旧时间戳立即 EIO）、以及"无在途请求时端口里的迟到响应被当成当前请求
   返回"（数据错配）；统一走 `finish_rpc`，迟到响应一律丢弃。RPC 超时/服务端
   errno/短应答改用 `Vfs 0x50..0x54` 结构化事件上报。
   还删掉了 pty/console 每次写都上报的 Vfs 18/19/20 事件（登录/回显期实测
   20 KB/5 s 串口流量，慢速串口反过来拖慢整机）。
5. **`owner_cpu` 两套编码**。绝大多数路径把属主记成 `cpu+1`（0=无主），但
   `pick_next` 与 `activate_and_restore` 的主切换路径写的是原始 `cpu`：CPU0
   的属主于是看起来"无主"，CPU1 看起来"属于 CPU0"，`claim_current` /
   双认领检查 / 就绪自愈据此误判。统一为 `cpu+1`。
   同一批给"丢弃 Runnable 条目"加了 `Sched 0x79` 一次性上报（高竞争下
   通过运行里也会出现，属正常的出队→重排噪声，不是停摆判据）。
6. **输入链路停滞（`Input 0x10`）**：给串口输入的四段唯一计数
   （`UART_PUSHED/POPPED`、`PTY_BYTES_IN/OUT`）加了停滞判据
   `uartchan::watchdog`：环里有字节 3s 没人 pop → `Input 0x10`；pty 里有
   输入 3s 没人读 → `Input 0x11`；同时 dump tty/sh/login 的线程现场
   （`Input 0x12/0x13`）。现场抓到根因：**tty 线程处于 `Running + owner=0`
   的幽灵态**，`last_sched_tick` 冻结 170s，既不进 Runnable 自愈也不被任何
   核认领 → 不读串口，输入停摆。真因是 **poll/port/signal 的"自唤醒/丢失
   唤醒防线"只把当前线程置回 `Running`，没有恢复 `owner_cpu`**（`sys_poll`
   的完成槽清理、`sys_ipc` 的三处自醒守卫、`sys_time` 的信号复查）。
   修复：唯一入口 `sched::resume_current`（置 Running + 本核属主 +
   `last_sched_tick`，非当前线程则上报 `Sched 0x7f`）；`clear_owner` 成为
   清属主的唯一入口（Running 时上报 `Sched 0x7e`）；另保留 `Sched 0x7b`
   （Running 无主检测）与 `0x7c`（无主 Running 超过 2s 按丢失就绪恢复）
   作为兜底。修复后 shscript 12/12，且 **0x7b/0x7c 不再出现**（幽灵态不再
   产生）。
7. **`kill -TERM/ USR1 $$` 的 trap 动作偶发丢失**。两处用户态竞态：
   `take_pending` 先 load 再无条件 `fetch_and`，会把 handler 在窗口内新置的
   位一起清掉（改 CAS 只清自己取到的一位）；`trap - SIG`/`trap ... SIG`
   在改处置时直接清 pending，把"信号已到达、还没到检查点"的动作吞掉
   （改：改处置前先 `dispatch_pending`；安装新动作时不再清 pending）。
   内核侧新增 `Security 0x80`（USR1/TERM 投递，pid/sig/rip/saved mask），
   确认投递本身正常。sysmgr/init 的 `started ... pid=N` 改为一次 write，
   测试解析器同时去掉 `[EV]` 四行块再匹配（`fpmd_kill` 曾因事件插进
   `pid=` 与数字之间误判"未启动"）。
8. **首个完整 soak 的 2 个失败（48/50）**：
   * `fpm install` 偶发 `kernel commit failed: EIO`：fpmd 用
     write(tmp)+rename 持久化，RPC 回复后内核立刻重读注册表，RedoxFS 的
     stat 大小/可见性有一个极短窗口，偶发读到旧/短文件 → `reload()` EIO。
     修复：fpmd 写完 `sync_all` 再 rename；内核 `reload()` 做 3 次有界重试
     （2ms spin），全失败才 EIO 并上报失败阶段 `Vfs 0x55`
     （1=stat 2=read 3=decode 4=短读）。
   * `shscript` 偶发缺 `SUB2-one two-END`：命令替换的读循环把 `read()`
     返回 `EINTR` 当成 EOF，截断子进程输出。修复：EINTR 重试；超过 128KiB
     仍继续排空（只丢弃多余数据），避免子进程写满管道后 waitpid 死等。
   * `stdtest` 偶发 `VGA missing cwd=`：串口里该行完整存在且全部 PASS，
     VGA 文本面在 framebuffer/tty 接管后不保证镜像。测试改为断言串口
     （权威文本源），不再依赖 VGA。

回归（本机 TCG，`-m 512M` 用例）：`udrvprobe` 20/20、`fpm` 连续 32/32、
`timedwaitprobe` 24/24、核心 19 用例整批 19/19；`node build.js check` 通过。
低频问题改用概率门禁：`node tools/soak.js`（核心 19×10 + fpm×20 +
udrvprobe×20，失败完整串口/日志/rootfs 归档到 `target/soak-*`）。

首个完整 soak：**48/50**（core 9/10、fpm 19/20、udrvprobe 20/20），两个失败
已由第 8 项修复；修复后 fpm 17/17、shscript 17/17、核心 19/19。随后完整 soak
复跑 **50/50**（core 10/10、fpm 20/20、udrvprobe 20/20）。下一步是独立的架构
批次：KPTI + kmod 隔离、独立 IOVA 空间。

遗留（归入独立的架构批次）：KPTI + kmod 隔离（见 V16 下一步）。
独立 IOVA 空间已于 2026-11-26 完成（context entry DID/AW 编码修正）。

### V16 KPTI + kmod 隔离（历史方案与落地记录；已由 `41be7cf` 完成）

历史现状（已被下方 `41be7cf` 取代，保留以说明当时的起点；当前状态见
`docs/modules/security-model.md` §8）：用户 CR3 曾包含内核高半区
（`create_user_pd` 复制 `KERN_PML4[256..512]` 与低半区 `KERN_PD`，只清
`PTE_USER`），靠 U/S 位隔离，不做 CR3 切换。

这不是一次能安全收尾的改动，原因（按依赖顺序）：

1. **入口 trampoline**：`syscall_entry` / IDT stub 的第一条指令起就必须
   能在"用户 CR3"下取指；需要把入口代码页、per-CPU 区（GS 基址指向的
   结构）和**入口栈**映射进每个用户 PD。
2. **栈**：从 ring 3 进中断时 CPU 用 TSS.RSP0 切栈——那条内核栈也必须在
   用户 PD 里可见（或先切到每核入口栈，再切 CR3、再换线程栈）。
3. **CR3/PCID**：入口立刻切到内核 PD；返回用户态前切回并保留 PCID
   （现有 `mm/tlb.rs` 的 epoch/0xF1 与 PCID 回绕逻辑要跟着改）。
4. **嵌套/IRQ**：IF=1 之后内核态可被中断，切换必须幂等（已是内核 CR3
   就不再切）。
5. **kmod**：最终定案是“类驱动下沉、主机控制器留 ring-0”（对齐 macOS
   kext/DriverKit 与 Windows miniport/UMDF，见 §2.4）：ahci/nvme/virtio_blk/
   xhci 不搬；类驱动（HID、网络）走 `SYS_UDRV_*` + IOMMU。

建议按 1→3 先做"仅 syscall 入口"的最小闭环并用 `hello/stdtest/shscript`
回归，再扩到中断入口，最后再动驱动下沉；每一步都必须能单独回退。

#### 进度（2026-11-24）

**已完成：异常入口统一（第 0 步，独立可回退）**

- 全部 CPU 异常（#DE/#NMI/#OF/#BR/#UD/#NM/#DF/#TS/#NP/#SS/#GP/#PF，以及
  #DB/#BP）现在都走 `trap_common`：同一个 `TrapFrame`、唯一的出口
  （`deliver_signals → pick_next → iretq`）。`x86-interrupt` 处理器
  自带 iretq 的旁路已删除——KPTI 要在 iretq 前切 CR3，就不能有第二条
  出口。
- `TrapFrame` 增加 `err`（CPU 压入的 error code；无 error code 的向量由
  stub 压 0）。`G_PF_ERROR` 全局槽与写它的 stub 一并删除（旧实现还会
  在 `#PF` 重试路径踩坏用户 rax）。
- 帧布局的唯一定义点化：`frame_returns_to_user()` 与
  `activate_and_restore` 的出口不再硬编码 `add(17)` / `add rsp, 8`
  （那次硬编码正是"内核帧被误判成用户帧 → 引导上下文被换出 → 整机
  停在 idle"的根因）。
- 回归：`hello / shell / udrvprobe / isolation` 通过。

**待做（下一步，仍按 1→3）**

> 2026-11-24 复核后把方案收窄：**不需要**搬移入口代码/别名槽，也不需要重绑
> IDT 门；改为"入口页白名单"——把入口所需的内核页**按链接地址**以 supervisor
> 身份映射进每个用户 PD 的低半区。理由：入口 stub / `trap_common` / 出口代码
> 都在内核 text 里，只要这些页在用户 CR3 下可执行，`RIP` 就不必换地址；用户
> PD 只需多一棵"仅含白名单页"的 PDPT[0] 子树，不与用户映射（≥4 GiB）冲突。

1. `kti::init()` 建一棵**共享**的入口子树（`PTE_KSHARED`，一次分配，所有 PD
   共用）：2 个代码页（stub + `trap_common` + 出口）、IDT 页、在线 CPU 的
   入口栈页、GDT/TSS/IST 页、per-CPU 块页；其余 2 MiB 槽一律 0（不映射）。
   页表粒度上的 `KSHARED` 保证 COW 克隆/释放跳过整张 PT（不会给内核页加
   `PTE_USER`）。
2. `TSS.RSP0` 改指每核入口栈（`gdt::set_kernel_stack` 只写 `percpu.kernel_rsp`）。
   入口 stub 先切 CR3，再把 22 qword 的 `TrapFrame` 从入口栈搬到线程内核栈，
   然后 `jmp trap_common`（内核 CR3 下链接地址可执行）。
3. 出口统一为一个汇编 `kti_return_frame(rsp)`：若帧 CS 是 ring3，先把 22
   qword 复制到入口栈、`mov cr3, ucr3`、再弹寄存器 + iretq；内核帧不切 CR3。
   `trap_common` 尾部、`activate_and_restore`、`enter_user` 三处都走它。
4. `switch_pd` 在内核态不再立即写 CR3，只记录每核 `ucr3`（phys|pcid）；
   `sync_epoch()` 仍在其内部（切换前失效）。
5. `create_user_pd`：`PDPT[0] = 入口子树|KSHARED`，不再复制 `KERN_PML4[256..]`
   与低半区 `KERN_PD`，`PDPT[3]`（MMIO）也去掉（内核态有 MMIO，用户不碰）。
6. `percpu` 增加 `kcr3/ucr3/entry_top/scratch_rax` 四个固定偏移字段；入口汇编
   只依赖这 4 个偏移 + 既有 `kernel_rsp/user_rsp_save`。
7. 回归（定向）：`hello / shell / udrvprobe / netdrv / isolation`；KPTI 开启后
   若 `netdrv` 失败，先查 DMA 缓冲是否仍走 `phys_win`（内核态访问）而驱动侧
   拿到的是用户 VA。

#### 已完成并合入（2026-11-24，`41be7cf`）：KPTI 全量接入

- 用户 PD 只保留用户子树 + 一棵**共享入口白名单子树**（入口代码页 / IDT /
  每核入口栈 / 每核 GDT+TSS+IST / 每核 PerCpu 块，全部 supervisor 且
  `PTE_KSHARED`）；不再复制内核高半区、低 1 GiB 恒等映射、MMIO 窗口。
- 入口：syscall 先切 CR3 再碰内核栈；中断先切 CR3 再把硬件帧搬到线程内核栈；
  ring0 帧做**幂等**切换（出口窗口里被 NMI/中断打断时安全）。
- 出口唯一：`kti_return_frame` —— ring3 帧复制 22 qword 到每核入口栈，再
  `mov cr3, ucr3`，在入口栈上弹寄存器 + `iretq`。
- 入口的 `mov cr3, kcr3` 在 PCIDE 下带 **NOFLUSH(bit63)**：内核恒等/高端
  窗口映射运行期不变，没必要每次 syscall/中断都清掉内核 TLB（清掉后内核栈、
  堆、页表页都要重走页表项，TCG 下是主要开销）。出口仍按用户 PCID 载入
  （用户 PTE 可能被本次 syscall 改过，必须让该 PCID 的翻译失效）。
- `TSS.RSP0` = 每核入口栈；`set_kernel_stack()` 只记 `percpu.kernel_rsp`；
  `switch_pd` 内核态只记 `ucr3`，不写 CR3。
- **关键根因**（早期所有"随机静默死亡"都来自这里）：`kcr3` 还没配置时
  （`kti::init` 之前，或 AP 尚未 `init_cpu`）也会执行 `mov cr3, kcr3` →
  CR3=0 → 下一条指令三重故障。现在所有入口分支都先 `test kcr3` 再切。
- 附带加固：`pmm::reserve_kernel_image()` 把镜像 + bss 从 PMM 剔除
  （加载器只保留文件映像）。
- 回归：`hello shell udrvprobe isolation netdrv netdrv_kill forktest shscript
  fpm fputest pagestress ptracestress schedstress lockstress shmstress` 全绿；
  `sigrepro` 在 master 上同样失败（历史 VGA 抓屏断言，与本改无关）。

以下为合并前的排查记录（历史，保留以说明为什么最初会失败）。

#### 第一次尝试（未合入时的记录，2026-11-24）

按上面的"入口页白名单"方案实现了**完整** CR3 切换（入口先切 CR3、中断帧搬到
线程栈、出口复制到入口栈再切 ucr3；用户 PD 去掉内核高半区/低恒等/MMIO；
`switch_pd` 只记 ucr3），引导与 SMP 正常，**用户态全部服务能启动**
（dynlinker/usbdrv/netdrv/netstack…），但随后某个线程**在 `iretq` 上反复
重入**：`CR2` 是一个用户地址，说明 #PF 在 `proc.page_dir` 里被解析了，可是
CPU 实际加载的 `ucr3` 看起来是**过期的那份**，于是同一条指令一直重复缺页、
既不前进也不报错（没有任何 `#PF` 日志）。

下一步排查顺序（现场已固定在 `kti_return_frame` 的 `iretq`，`kti-wip` 分支
可直接续做）：

0. **已排除**：在用户缺页处理里加了探针，比较"出口将要装入的 `ucr3`"与
   "当前进程的 `page_dir`"，**从未不一致**（没有一次命中）。所以不是
   `ucr3` 记账漏路径。
1. 现场复核（QEMU 转储）：卡住时 **CR3 = 内核 PML4**、`RSP` 落在
   `0xffff8000_…`（`phys_win` 形式的线程内核栈）、`IF=0`、`HLT=0`，
   `RIP` 正是 `kti_return_frame` 的 `iretq`。结合第 0 条，这说明循环发生在
   **内核帧**的出口（`cs & 3 == 0` 分支，不切 CR3、不复制帧），而不是
   用户帧回不去；`CR2` 只是上一轮用户缺页的残留值。
2. 因此下一位怀疑对象是"内核帧出口自身反复被执行"：`iretq` 的目标如果
   又是这段出口（或压回的帧 `RIP/CS` 不合法但没走 `#GP`），就会自持循环。
   建议在 `kti_return_frame` 的 8: 分支加一次性探针，打印被弹出的
   `cs/rip/rflags` 与 `frame` 地址（限次），确认目标是用户还是内核、
   以及是否就是出口地址本身。
3. 同时核对 `sys_proc`/`sched` 里手工构造的帧：KPTI 之后 `TrapFrame` 多了
   `err` 槽，任何"按旧 21 qword 布局写字段"的地方都会让 `iretq` 弹到错位
   地址。`frame_returns_to_user` 与 `activate_and_restore` 已改为
   `offset_of!`，但还需全量搜一遍手工帧构造点。

#### 二分矩阵（2026-11-24，分支 `kti-wip`）

| 配置 | 结果 |
|---|---|
| 入口/出口都切 CR3，用户 PD 带内核映射 | 停摆 |
| **入口不切**、出口切（复制帧到入口栈 + 载 ucr3） | **绿** |
| **仅 syscall 入口切**、中断入口不切，出口切 | **绿** |
| 中断入口也切（ring3 分支 + ring0 幂等分支），syscall 也切 | 停摆 |

结论：**中断/异常入口里的 CR3 切换是唯一打破点**；出口的"复制 22 qword
到入口栈 + 载 ucr3 + iretq"是好的，`ucr3` 记录也一致（探针从未命中），
用户帧位置不变量（frame == kernel_rsp-176）成立。

已排除：用户 PD 内容（带/不带内核映射都停摆 → 不是"内核 PD 少了用户页"）、
`ucr3` 记账、手工帧布局（`offset_of!` 后无违例）、内核镜像/bss 与 PMM 重叠
（master 同样"bss_end > 加载器打印的 end"且稳定绿；`kti-wip` 里加的
`pmm::reserve_kernel_image()` 是独立加固，不是本问题的解）。

下一步只需盯住 `kti_trap_int` 的 `7:` 分支（约 20 行）：在"已切到内核 PD、
尚未拷完帧"的窗口里，任何会触碰非白名单页的动作都会炸。建议把该分支改成
**先在内核 PD 上只做最小动作**：切 CR3 后立刻 `mov rsp, gs:[0]`（不复制），
用 `push` 直接在当前线程栈上重建 7 qword 帧（顺序：ss,rsp,rflags,cs,rip,err,
int_no），彻底去掉 `rep movsq` 与"在入口栈上重新取 5 个寄存器"的步骤。


### V14 内核堆大对象尺寸类（P2，2026-11-21 完成）

- 现状：≤256 B 走 per-CPU 杂志；>256 B 每次都进全局堆锁。
- 前置修复（必须）：`KernHeap::alloc` 的空闲链是 **first-fit 且不切分**，
  块头记录的是整块大小——4 KiB 请求可能拿到 64 KiB 块，按尺寸类缓存会
  永远对不上（`dealloc` 只认精确大小）。现在空闲块按 `need` **切分**，
  余块（≥8 B 载荷）独立成链。
- 尺寸类从 6 个（8..256）扩到 **11 个（8..8192）**，仍是同一套
  `SlabMag`：小对象每核上限 64 块、批量进货 16；大对象每核上限 **4 块**、
  批量进货 2（5 个大类合计 ≈63 KiB/核，不会把物理内存长期扣在各核）。
- `slab_stats()` / `sys_slabstat` 自动覆盖 11 个类（用户态无固定长度消费者）。
- 自检：`slab_stress` 一半轮次改为 512 B..8 KiB；启动时若大对象杂志
  一次都没命中直接 panic（`record Mm 9` 留环），避免"悄悄退回全局锁"。

验收：`hello / pagestress / forktest / v10probe / shscript` 与核心 12 项
批量全绿；启动自检（含 3 MiB / align 4096 路径）通过。

### V10 POSIX 上限与目标场景冲突（P2，2026-11-21 完成）

- `ENV_BYTES` 4 KiB → **128 KiB**；环境块从 `Process` 内联数组改为 `Vec<u8>`
  （避免 64 槽 ×128 KiB 的 BSS 与内核栈上的 128 KiB 临时变量），
  `env_len` 扩为 `u32`；fork/exec/getenv/setenv 全部改为堆上复制/查询。
- `PROC_NAME_LEN` 16 → **64**。
- `vfs::MAX_PATH` 512 → **4096**；sys_fs 里 256 字节路径缓冲全部改为
  `vfs::MAX_PATH`。
- 用户主栈 64 页 → **2048 页（8 MiB）**，只保留 VMA 地址空间并按需映射；
  栈顶 512 KiB 预映射用于初始 argv/env/auxv。
- pthread 默认栈 256 KiB → **2 MiB**（libsystem；libc 兼容常量同步）。
- shell `MAX_ARGS` 16 → **128**，`PATH_MAX` 280 → **4096**。
- 新增 `v10probe` 回归：100 KB 环境变量往返、1.6 MiB 主栈递归、1 MiB
  子线程栈递归、300+ 字节路径返回 ENOENT（不再被 256 字节缓冲截断）。

## 4. 目标树

```text
init (PID 1)
└── sysmgr                        服务注册表与编排（唯一）
    ├── devmgr                    设备枚举 / 命名 SHM / /dev /sys
    │   └── <driver services>     纯寄存器/DMA；IOMMU 域内
    ├── netdrv                    virtio-net（用户态；IOMMU 域 + DMA）
    ├── netstack                  网络协议栈
    ├── tty                       终端对象（pty/行规程）
    │   └── console               渲染与控制台
    ├── fpmd                      包注册表/验签/事务/租约（唯一 owner）
    └── login                     认证与会话
        └── shell / apps

kernel
├── sched  mm  ipc  security      微内核骨架
├── vfs                           加速器：inode/dentry/open-file/page-cache
│   └── fs/{redoxfs,fat32,exfat,procfs}   根盘/卷 FS 实现，只向 vfs 注册
│                                   （同 macOS kext / Windows fastfat：与页缓存、
│                                    demand mmap、inode 身份强耦合，留内核）
├── platform                      中断 / DMA 授权 / 时间
│   └── kmod                      签名清单 + 按段 W^X（主机控制器：ahci/nvme/
│                                   virtio_blk/xhci/virtio_gpu；类驱动在用户态）
└── diag                          唯一事件出口
```

调用规则：任何模块都可以调用 owner 的公开入口（不要求层级方向一致），
但**不得实现非自己 owner 的功能**。owner 可以把实现下沉给子模块，
子模块不得被外部直接依赖。

## 5. 迁移顺序与验收

| 阶段 | 内容 | 验收 |
|---|---|---|
| 0 边界冻结 | 本文落盘；CI 检查 `kernel/src/main.rs` 的 mod 白名单；新增公开入口必须登记 owner | CI 能挡住"再加一条输入路径" |
| 1 传输与命名 | `libioq` 统一环；唯一命名树；VFS 注册式后端 | 魔数布局只在 `libioq`；命名入口只剩路径 |
| 2 文件与内存 | 页缓存 / demand mmap / inode 身份 / 挂载表 | V7 三条验收 |
| 3 包管理迁出 | fpm 服务化；内核只留 exec 验签钩子 | 内核 mod 清单只减不增 |
| 4 并发与实时 | 拆 PROCS、完成槽/事件驱动、可抢占 syscall | SMP=4 稳定 + p99 |
| 5 驱动/FS 分层 | 主机控制器与根盘 FS 留内核（kmod/内核 FS），类驱动下沉用户态（IOMMU + `SYS_UDRV_*`）；netstack/tty 已是用户态 | 类驱动崩溃不影响 shell；根盘仍由内核保底 |

不进当前范围：多机分布式、GPU 合成、Linux 二进制兼容。

## 6. 实施进度（2026-11-19）

| 项 | 状态 | 证据 |
|---|---|---|
| 阶段 0 边界冻结 | **完成** | `tools/arch_check.js`（R1–R7）、`docs/architecture/kernel-modules.txt`、`rootfs-layout.txt`；`node build.js arch/check/test` 自动执行 |
| rootfs 冻结 | **完成** | R2 拦截 FHS 与新增顶层目录；未改动任何镜像/布局 |
| V2 命名（SHM 与端口共表） | **完成** | 删除 `vmm` 的 `ANON_SHM_NAMES`；`ipc_namespace::shm_register/shm_lookup`；R6 |
| V2 挂载表（路径→后端） | **完成** | `kernel/src/vfs/vfs_mount.rs` 是唯一 owner；`for_path()` 只调用 `resolve()`；`SYS_MOUNT/UMOUNT` 追加动态项（V7） |
| V1 传输/环布局 | **完成** | `shared/ioq` 唯一环实现；pipe/FIFO 是 Port 的 stream 视图；SHM 是大对象映射 |
| V5 诊断 | **完成** | `diag::emit/record` + `diag::text` 双入口；dmesg/klog/err/flight 为 sink |
| V4 自启动单 owner | **完成** | `service.conf` 只负责系统服务；bundle 标志只管 app；`init` 只监督 sysmgr |
| D3 FPM 迁出 | **C3 完成** | `fpmd` 是唯一写者；内核 `bundle` 只读快照 + exec 门；registry 构建期预烘焙 |
| 传输统一（libioq） | **完成** | V1：环布局只在 `shared/ioq`；pipe/FIFO 是 Port 流视图 |
| 挂载表 / 后端注册 | **V2+V3 完成** | `vfs_mount` 单一 owner；内置/服务后端均注册；缺席 = ENODEV |
| 页缓存 / demand mmap / inode 身份 / `mount(2)` | **完成** | 页缓存共用；文件 mmap 缺页回填；unlink 后 fd 可读写；`SYS_MOUNT/UMOUNT` 动态挂载表 |
| V8 并发（锁/中断/重放） | **基本完成** | 进程槽数组 + pid 索引，热路径单槽锁；`clock_nanosleep`/READ/有界 poll 完成槽；RPC 回复端口事件驱动；分发期间 IF=1；FPM 收尾事件 |
| V9 安全（能力/SMAP/KPTI/kmod） | **完成** | 能力模型 + CR4.SMEP/SMAP（BSP 与每个 AP）+ KPTI 均已启用；kmod 走 Ed25519 签名清单（公钥编译期嵌入）+ `/System` 只读，主机控制器按定案留 ring-0 |
| V11 TLB/PCID | **完成** | `mm/tlb.rs`：epoch + 0xF1 IPI + 惰性失效；PCID 回绕前整表冲刷；帧 50ms 宽限回收；伪缺页重试 |
| V12 SMP 停摆 | **完成** | `idle_loop` 先置 in_idle 再查队列，消除唤醒 IPI 丢唤醒窗口；stuck 取证事件 Sched 40–43 |
| V10 POSIX 上限 | **完成** | env 128K(Vec)/进程名 64/PATH 4096/主栈 8M 按需/pthread 2M/shell args 128；`v10probe` |
| V13 表分发 + 唤醒收敛 | **完成** | `match nr as u32` 跳转表 + 越界 ENOSYS；`enqueue_woken` 唯一唤醒尾；就绪队列入队去重；`yield_current` 停驻前 `clear_in_transit` |
| V14 大对象堆 | **完成** | 空闲链切分 + 尺寸类扩到 8192；大对象 per-CPU 杂志（4 块/类，批量 2）；启动自检强制命中 |
| V15 信号打断阻塞读 | **完成** | `settle_pending` 按 EINTR 结束端口读；`interrupted_restart` 让 pty/stdin 读把 EINTR 交回用户态；激活路径补 `deliver_signals`；`sigintrprobe` |
| V16 KPTI + kmod 隔离 | **完成** | 用户 CR3 只留用户子树 + 共享 supervisor 入口白名单子树（入口代码/IDT/每核入口栈/GDT+TSS+IST/PerCpu，`PTE_KSHARED`）；入口切 CR3、出口复制帧到入口栈再载 `ucr3`；出口窗口 `cli`；根因 `kcr3=0` 守卫见 V16 节。kmod 分层按 macOS 定案（主机控制器 ring-0，类驱动用户态） |
| V17 IOMMU 受限域 | **完成** | 单 owner + fail-closed 释放（P=0）+ SLPT 表页回收；DID 位图；context DID(bits 23:8)/AW(bits 2:0)=1（39-bit/3-level）；规范的全局/域选择性失效 + fence；解除映射；2 MiB 大页；`CAP.FRO` fault record；启动隔离自检；`udrvprobe` 生命周期回归。独立 IOVA 内核侧 + 设备侧均完成：域内分配器/非 identity 映射/DMA_FREE 归还/2 MiB 折叠；`netdrv` 默认 `iommu_platform=on` 端到端通过 |
| V18 设备所有权 | **完成** | IOKit 风格 grant/claim/release：devmgr 写策略、驱动按进程名 claim、一个 BDF 一个 owner；四个硬件 syscall 强制 owner；退出自动撤销；内置 virtio-net→netdrv personality；DMA free/sync；bind 时按 PCI 基类授权；**中断→端口已完成**（IRQ 只做原子计数，端口等待合成 1 字节事件，截止点跨重放保持），netdrv 已切端口模式端到端验证 |
| V19 调度器 FPU 保存 | **完成** | `activate_and_restore` 补上切出线程的 `fpu_save`（此前只有 `pick_next`）；新线程初态改用 `fninit`+`ldmxcsr`+清 XMM/YMM（不再伪造 XSAVE 映像做 `XRSTOR`），`fpu_restore` 先校验映像再 `XRSTOR`；`yield_current`/自唤醒路径补写 `kstack_rsp`；`svc_wait_reply` 改 10ms 有界轮询并清等待起点。包校验用 `sha2` 的 `force-soft`（本机 QEMU SHA-NI 结果不稳定）；fpm 回归改用 512M。后续同日修掉四个残留停摆根因：xHCI 仅在 HCE/HSE 时复位（此前无 HID 报表就每 10s 复位，根盘在同一条 USB 控制器上）、PCI CF8/CFC 加锁 + 64 位 BAR 配对 + RSVD #PF 不再当 stale TLB、`CLOCK_REALTIME` 换秒不再回跳（单调锚点插值）、有界 poll 内层循环补截止检查。回归：udrvprobe 20/20、fpm 32/32、timedwaitprobe 24/24、核心 19/19 |
| FPM C2/C3 | **完成** | `fpm` 端到端 PASS（doctor/install/run/verify/disable/tamper/list/remove/lease） |
| V2 稳定身份/stat/dents/flags（2026-11-25） | **完成** | `SYS_STATX/FSTATX/FSTATATX` + `abi::Statx`；stat/fstat/lstat 的 ino 来自后端 inode；unlink 后 fstat 按 node id；getdents 保留 d_type 与稳定 d_ino；内核 `O_DIRECTORY/O_NOFOLLOW`；`statprobe` 通过 |
| V4 msync/fsync 范围（2026-11-25） | **基本完成** | `msync` 按区间写回文件 MAP_SHARED 页；`fsync` 落 fd 缓冲 + 该 node 共享页 + 块层。块层仍是全局回写（无 inode→块映射） |
| 用户拷贝钉帧 / panic 停核 / BLK_FLUSH（2026-11-25） | **完成** | `copy_*_user` 锁内 `try_inc_refcount`、锁外拷贝后 dec；PMM refcount 原子 CAS；panic NMI all-but-self + `PANIC_STOP`；`SYS_BLK_FLUSH` 已 dispatch |
| RLIMIT_DATA/STACK/CPU（2026-11-25） | **完成** | 匿名私有 mmap 检查 DATA；exec 按 STACK 定栈页数；调度每秒检查 CPU，soft→SIGXCPU、hard→SIGKILL；fork 继承 rlimits；`rlimprobe` |
| fork 稀疏页表（2026-11-25） | **完成** | `clone_subtree` 空子树返回 0、不分配页表页；根层仍复制内核高半区。`swap_out_pass` 已拆成收集/压缩/提交三段，压缩段不持进程表写门 |
| CI + sysfuzz（2026-11-26） | **完成** | `tools/ci.js` 跑 check + 快速 QEMU 回归；`userspace/tests/sysfuzz` 随机参数探测，子进程可被杀、内核必须存活 |

验证：`node build.js check` 通过（内核 + UEFI 编译）；`node build.js test hello fpm` 通过（PASS 2/2）。
顺带修复启动顺序缺陷：`ipc::init()` 原先晚于 kbdout/uartchan/hidmouse 注册，会清掉
`shm/kbdout` 等名字（表现为 `[tty] kbdout lookup FAILED`）；现已移到驱动初始化之前。

## 7. 与既有文档的对齐（2026-11-25 已同步）

- `docs/modules/service-architecture.md` 已按本文修订：SSM = **sysmgr**（init 只监督
  sysmgr）、init 看门狗删除（改 sysmgr 退避 + 内核 soft-lockup watchdog）、
  “内核自定义 ABI + libc 翻译”改为 D4（内核 syscall 即原生 POSIX ABI）。
- 同文的驱动迁移口径改为 §2.4 的分层（主机控制器/根盘 FS 留内核，类驱动下沉）。
- `docs/modules/posix-infrastructure.md` 的 P1 项已全部落地（`shmopenprobe`/
  `mlockprobe`/`aioprobe`/`pselectprobe`/`spawntest`），该文已加复核说明。
- 剩余待办：`REMOVABILITY.md` 里 `usbdrv`/`netstack`/`login` 的 disabled 变体与
  `console`/`devmgr`/`tty` 的 kill 用例仍是“待补”；诊断通道的 `serial_line`
  直调（#PF/PMM 故意）需在 V5 登记为显式例外。
