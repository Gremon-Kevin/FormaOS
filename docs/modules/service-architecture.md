# 服务与设备管理架构（SSM / devmgr / tty）

> 设计定稿：2026-09-11。本文是用户态服务模型、设备驱动模型与 tty 子系统的
> 唯一权威基线。改动服务管理、驱动架构、tty/pty 前先读本文。
>
> 前台管理 TUI/CLI（sysmgr、devmgr、service 入口）见
> [`docs/design-proposals/0007-management-tui.md`](../design-proposals/0007-management-tui.md)。

## 1. 决策基线

| 项 | 决策 |
|---|---|
| 设备发现与生命周期 | **devmgr**（Device Manager，可执行名 `devmgr`）：枚举设备、管理设备生命周期 |
| 用户态服务管理 | **SSM**（System Service Manager，可执行名 sysmgr）：统一管理所有用户态服务的生命周期、依赖关系、故障恢复 |
| 驱动形态 | **纯驱动**：只做硬件寄存器操作与 DMA 管理，**不嵌入任何业务逻辑** |
| 业务逻辑 | 独立服务进程（合成/混音等），通过**共享内存零拷贝**与驱动交互 |
| 多机型适配 | **HAL 层**隔离硬件差异，上层服务与具体硬件完全解耦 |
| tty | **内核原语下沉 + 用户态行规程库**；不做多 tty 切换，仅需**多 pty** |
| 看门狗 | **不做独立服务**：init 只兜底重启 sysmgr；服务活性由 sysmgr 退避重启 + 内核 soft-lockup watchdog |
| POSIX | 实现可不同于 POSIX，但**必须提供 POSIX 兼容层** |
| 虚拟内存 | **引入动态虚拟内存**（运行时 VMA 管理）；物理回收采用**内核压缩池**（不活跃页压缩驻留内存，无磁盘 swap，回收/换入全在内存内完成） |
| GUI | **暂缓**：GUI 合成服务、登录管理器/桌面、GPU 驱动不在当前范围。GUI 是未来主入口，tty 是其崩溃后的应急后备通道 |

## 1.1 常驻服务命名与入口（2026-11-18）

- **纯 daemon**：保留既有名称，放在 `/State/services/`
  （`console`、`tty`、`login`、`netstack`、`usbdrv`、`fpmd`）。
  `d` 后缀不是 Unix 硬规则（`login`/`getty`/`cron`/`portmap` 都没有），
  这里用目录 + 不可 PATH 直达来区分，而不是强行改名。
  它们不在 `PATH`，直接运行会被 `libservice::require(name)` 拒绝。
- **守护进程 + 管理界面一体**：`sysmgr`、`devmgr` 保留在 `/System/bin`。
  sysmgr 由 init 以 `FORMA_SERVICE=sysmgr` 拉起时进入守护模式；shell
  直接输入只展示管理视图（服务表 / 设备表），不常驻。
- **声明式表**：仍为 `/Config/system/service.conf`；`enabled` 由
  `service enable/disable` 维护。
- **运行入口**：`service` 是 `fpm service` 的多调用别名
  （`/Apps/system/service` 硬链接到 fpm，argv[0] 派发）。
  `service enable <name>` 写 `enabled=true` 并立即通过 sysmgr 控制端口启动；
  `disable` 写 false 并停止。
- **运行期状态**：`/State/services/` 放 daemon 可执行文件；pid/状态通过
  `/sys/<name>` 查询，不写 `/System`。

## 2. 组件定义

### SSM（系统服务管理器）

- 由 **sysmgr** 承担（init 只负责拉起并监督 sysmgr）。统一管理所有用户态服务的：
  - 生命周期：启动、停止、重启、退出回收
  - 依赖关系：按依赖图拓扑排序启动
  - 故障恢复：服务异常退出时按策略重启
- 服务描述：名称、可执行路径、依赖列表、重启策略、优先级、内存策略。
- 启动顺序（当前范围）：
  1. 字符设备驱动服务（串口/键盘）
  2. tty 进程（依赖 1）
  3. 登录管理器 / 交互入口（login）
  - GUI 阶段追加：显示驱动 → GUI 合成服务 → 登录管理器/桌面。

### devmgr（设备管理器）

- 设备发现与生命周期：设备上线/下线、驱动绑定、设备重置。
- 关键语义：**驱动服务重启 = 设备重置**。驱动是纯寄存器/DMA 操作，
  进程崩溃后设备状态是脏的；SSM 拉起驱动服务时必须通知 devmgr 重新枚举并重置设备。
- 驱动按 §2.4 分层，不是全部迁用户态：AHCI/NVMe/virtio-blk/xHCI 主机控制器与
  根盘 FS 留内核 kmod（对齐 macOS kext / Windows miniport）；类驱动（netdrv、
  usbdrv/HID）在用户态，由 devmgr 匹配 + `SYS_UDRV_*` 授权。

### 驱动服务

- 只做：硬件寄存器操作、DMA 管理、中断到事件的上报。
- 身份：`service.conf` 指定专用 uid/gid（netdrv 21、usbdrv 22），sysmgr 在 exec
  前降权；硬件访问靠 devmgr 授予的设备/类能力 + 驱动 claim，不靠 root。
- 不做：合成、混音、行规程、业务策略。
- 与业务服务之间通过共享内存零拷贝（帧池 / 环形缓冲）交互。

### HAL

- 驱动服务内部适配层，隔离具体硬件差异（寄存器布局、DMA 描述符格式）。
- 上层服务只见统一接口，与具体机型/芯片解耦。

### tty 进程（全局唯一）

- **不允许多 tty 实例**；只提供多 pty（master/slave 池）。
- 内部组成：
  - **控制台**：内核日志输出、启动信息打印、应急后备通道（GUI 时代）。
  - **pty 池**：终端模拟器按需申请（SSH session、tmux/screen）。
  - **行规程（内嵌）**：回显、信号字符、行缓冲、UTF-8。不需要外部库。
  - **环形缓冲区**：控制台读写缓冲 + pty 主从缓冲。
- 交互模型：
  - Terminal 应用 → IPC → tty 进程：申请 pty → 返回 `master_fd` + `slave_path=/dev/pts/N`
  - Terminal 应用 fork 子进程 → 子进程打开 slave 端 exec `/bin/sh` → 父进程从 master 端读写并渲染
- SSM 对 tty 的策略：
  - 崩溃恢复：立即重启
  - 优先级：中等（低于 GUI 合成服务，高于普通应用）
  - 内存：锁定工作集，不换出

### init 的职责（已收敛）

- init 只做两件事：拉起 sysmgr；sysmgr 退出时重启（`waitpid` 兜底）。
- 原先的 init report-only 看门狗已删除：它对 sysmgr/tty 的 `last_sched` 轮询在
  tickless 下会误判轻负载服务。内核 soft-lockup watchdog 负责内核侧卡死，
  服务崩溃由 sysmgr 按策略退避重启。

## 3. 架构分层

```text
应用层            Terminal 应用 │ GUI 合成服务* │ 音频混音服务* │ 登录管理器/桌面*
                 （业务逻辑独立进程；* 为 GUI 阶段，当前不做）
                      │ IPC/共享内存（零拷贝）
服务层            tty 进程（全局唯一：控制台 + pty 池 + 行规程 + 环形缓冲）
                      │
驱动服务层        字符设备驱动（UART/串口/键盘）│ 显示驱动* │ 音频驱动*
                 （纯寄存器/DMA；devmgr 管理生命周期；HAL 隔离硬件）
                      │
混合内核          IPC │ 调度 │ 动态虚拟内存 │ VFS 加速器 │ pty 原语 │ 能力/审计
                  （FS 实现与主机控制器 kmod 在内核；类驱动/协议栈/TTY 在用户态）

横切机制          sysmgr（生命周期/依赖/恢复）│ devmgr（设备发现）│ init（监督 sysmgr）
```

## 4. 关键衔接点（落地前必须钉死）

1. **tty 应急通道保底链**：tty 渲染依赖显示驱动；若显示驱动同时崩溃，
   应急通道即失效。内核必须保留一条不依赖任何服务、直接写 framebuffer 的
   panic 兜底路径（现 `[BOOT]` 日志路径保留即可）。tty 只是正常态控制台。
2. **驱动重启语义 = 设备重置**：见 devmgr 节。SSM/devmgr 接口需显式定义
   "服务重启 → 设备重枚举" 联动协议。
3. **看门狗心跳源**：监测内核调度统计（线程运行时间推进），
   而非服务端自报心跳。
4. **动态虚拟内存范围**：在已有 demand paging + VMA（P1）之上补齐：
   VMA 分裂/合并、运行时 mmap/munmap/mprotect 区域管理、堆 brk 扩展、
   PROT_EXEC 动态切换（ptracestress 的 NX 时序坑即源于此）。
   **物理回收走内核压缩池**（zram 式）：不活跃页压缩驻留内存，
   不写磁盘 swap；回收/换入延迟远低于块设备 IO，是"无 swap 存储"
   前提下的性能最优路径。压缩池容量上限、压缩算法（LZ4 类）、
   页迁移路径与 OOM 压力等级（见 SYSTEM-HARDENING.md）联动。
5. **POSIX 位置**：内核 syscall 即原生 POSIX ABI（`MODULE-TREE.md` D4）；
   `libc` 只做声明与薄垫片，`libsystem` 是唯一实现。

## 5. 当前阶段范围（不含 GUI）

| 现在做 | 以后做 |
|---|---|
| sysmgr（服务表/依赖/重启策略） | GUI 合成服务 + 共享内存帧池 |
| tty 进程（控制台 + pty 池 + 行规程 + 环形缓冲） | 显示驱动 / GPU |
| 字符设备驱动服务（串口/键盘，控制台主交互） | 登录管理器 / 桌面 |
| init 只监督 sysmgr；内核 soft-lockup watchdog | 音频混音服务（如需） |
| POSIX 兼容层、动态虚拟内存 | |

tty 进程在现阶段就是主入口（串口登录 + pty 挂 shell）；"GUI 崩溃后应急后备"
是未来定位，不构成当前设计约束。
