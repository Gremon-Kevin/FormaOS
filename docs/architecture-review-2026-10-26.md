# FormaOS 架构审阅报告（2026-10-26）

> 基线：`489a88d`。方法：静态代码/接口审阅 + 规模与 ABI 统计。
> 性质：快照报告；后续修复状态见文末“附录 B”。  
> 说明：跨系统比较的是**架构与 ABI 形态**，不是代码同源度。FormaOS 的代码血缘主要
> 来自 RedoxOS/Rust 生态（RedoxFS、`redox_syscall`、Rust libc/std），没有
> Linux/BSD/macOS/QNX 的内核代码。

---

## 一、规模与形态基线

| 项目 | 实测 |
|---|---:|
| 内核 Rust | **41,567 行**（含 2,684 行生成字体；有效约 38.9k） |
| 其中 syscall | 10,305 行（占内核 24.8%） |
| fs / mm / graphics / vfs / ipc | 3,848 / 3,829 / 3,740 / 3,052 / 3,020 |
| 内核模块 `.kmod` | 6 个，约 8,600 行 |
| 用户态驱动 | 仅 `usbdrv`，266 行 |
| 用户态 Rust | 322,822 行（含 280,034 行 `largesymbols` 测试夹具；有效约 42.8k） |
| libc / libsystem / dynlinker | 10,251 / 10,347 / 9,192 行 |
| 系统调用 ABI | **253 个常量，219 个 dispatch 分支，31 个声明未实现** |
| QEMU 回归用例 | 48 个 |
| 内核栈 / 用户主栈 / pthread 栈 | **128 KiB / 256 KiB / 64 KiB** |
| 路径 / cwd / 环境块 / 进程名 | **128 / 128 / 256 / 16 字节** |
| fd 上限 | 4096 |
| 地址布局 | 用户 4 GiB–128 TiB；内核高端 direct map 0xFFFF8000_00000000 |

结论先行：**这是一个“Linux/POSIX 主干 + QNX 风格 Port IPC + macOS 风格目录/文件描述符能力
+ BSD socket API”的混合体；它最像 Linux（约 56%），其次 BSD（约 51%）、macOS（约 40%）、
QNX（约 37%）。文档自称的“微内核”在实现上并不成立。**

---

## 二、相似度量化

### 2.1 评分方法

按 10 个架构维度打分（0–100），权重按“对系统身份的决定性”分配。分数依据是可核验的
接口与代码，不是 LOC。

| 维度 | 权重 | 判断依据 |
|---|---:|---|
| 系统调用 ABI/编号 | 15 | 寄存器约定、编号来源、返回约定、ABI 完整性 |
| 进程/线程/信号 | 12 | fork/exec/wait/clone/futex/ptrace/signal |
| 调度器 | 8 | 调度类、优先级、时间片、PI、负载均衡 |
| 内存管理 | 10 | COW、VMA、mmap、ASLR、回收 |
| VFS/文件系统 | 15 | 路径语义、挂载、inode/dentry、页缓存 |
| IPC/能力模型 | 15 | 消息、端口、能力、等待原语 |
| 内核结构/驱动模型 | 10 | 宏内核/微内核、驱动隔离、模块 |
| 安全与隔离 | 8 | DAC/MAC、cap、SMEP/SMAP、KPTI、审计 |
| 启动/平台 | 4 | BIOS/UEFI、ACPI、设备树、恢复 |
| 用户态/POSIX 运行时 | 3 | libc、std、ABI 稳定性 |

### 2.2 四系统得分

| 维度 | Linux | BSD | macOS/XNU | QNX |
|---|---:|---:|---:|---:|
| 系统调用 ABI | 60 | 55 | 25 | 12 |
| 进程/信号 | 85 | 85 | 65 | 45 |
| 调度器 | 75 | 45 | 30 | 40 |
| 内存管理 | 75 | 70 | 65 | 55 |
| VFS/FS | 55 | 55 | 50 | 35 |
| IPC/能力 | 20 | 18 | 30 | 60 |
| 内核/驱动结构 | 50 | 42 | 20 | 22 |
| 安全隔离 | 45 | 45 | 35 | 30 |
| 启动/平台 | 40 | 30 | 25 | 25 |
| 用户态运行时 | 75 | 55 | 45 | 35 |
| **加权总分** | **56.4** | **50.7** | **39.6** | **36.8** |

> 误差约 ±5 分；权重/评分可复算。排序稳定：**Linux > BSD > macOS > QNX**。

### 2.3 结论解读

- **对 Linux 相似度最高（56%）**：低号段大量沿用 Linux i386 编号
  （`exit=1, fork=2, read=3, write=4, open=5, close=6, chdir=12, chmod=15, brk=17,
  getpid=20, setuid=23, ptrace=26, access=33, kill=37, getgid=47, execve=59`），
  `syscall` 寄存器 ABI 与 Linux x86_64 相同（`rax, rdi, rsi, rdx, r10, r8, r9`），
  `int 0x80` 则沿用 i386 的 `rbx/rcx/rdx/rsi/rdi/rbp` 顺序；进程模型、信号、ptrace、
  futex、CFS 词汇、COW/VMA、procfs、`.kmod` ELF 驱动都明显是 Linux 式。
- **对 BSD 次高（51%）**：socket 族直接采用 BSD 编号
  （`socket=97, connect=98, bind=104...`），POSIX 进程/文件语义接近；但调度器、VM、
  驱动模型不是 BSD 的 ULE/vnode/GEOM 体系。
- **对 macOS 约 40%**：目录布局是 macOS 式的 `/System`、`/Volumes`、`/Apps`、`/Home`
  （外加 `/State`、`/Config`、`/Runtimes`）；fd 即“端口权能”近似 macOS fileport；
  压缩内存/zram 思路接近 macOS compressed memory；但没有 Mach port 权能语义、IOKit、
  代码签名、SIP。
- **对 QNX 只有 37%**：Port IPC、优先级继承、消息+能力确实是 QNX 式；但 QNX 的核心是
  **微内核 + 用户态 resmgr/path manager + 用户态驱动**，Forma 的 VFS、三个文件系统、
  socket、PTY、console 全在内核，6 个驱动是 ring-0 `.kmod`，只有 1 个用户态驱动。
  **IPC 像 QNX，结构不像 QNX。**

### 2.4 粗略“血统占比”

| 来源 | 占比 | 具体 |
|---|---:|---|
| Linux/POSIX 主干 | ~50% | 进程、信号、fd、VFS 路径、CFS、futex、kmod、procfs |
| QNX 式 IPC | ~18% | Port、能力、优先级继承 |
| macOS 式外观 | ~16% | `/System` `/Volumes` `/Apps`、fd-as-port、压缩内存 |
| BSD 式接口 | ~10% | socket API、部分 POSIX 语义 |
| 原创/私有 | ~6% | `/State` `/Config`、SSM、fpm、RTLD syscalls、Forma ABI 640+ 段 |

---

## 三、架构设计缺陷

### 3.1 最严重的 12 项（摘要）

| # | 级别 | 缺陷 | 关键证据 |
|---|---|---|---|
| 1 | P0 | **“微内核”叙事与单体实现冲突**：VFS/FS/socket/PTY/console/驱动全在内核 | `main.rs:53-194`，`kernel/src/fs/*`，`socket/mod.rs`，`drivers/kernel/*` |
| 2 | P0 | **SMP TLB shootdown / PCID 回绕**（2026-11-21 已修：`mm/tlb.rs` epoch + 0xF1 IPI；PCID 模式清 PCIDE 全冲刷；回绕前 `switch_pd` 同步；页帧 50 ms 宽限） | `mm/tlb.rs`，`mm/vmm.rs:alloc_pcid`，`mm/vmm_kernel.rs:switch_pd` |
| 3 | P0 | **全局进程表锁贯穿用户拷贝**（2026-11-21：拷贝已逐页短临界区；`PROCS` 拆表仍待做） | `process_table.rs:11`，`syscall.rs:569-619`，`idt_setup.rs:171` |
| 4 | P0 | **SMEP/SMAP/KPTI 缺失；用户拷贝无异常表保护** | `vmm.rs:254-271,314-335`，`idt_entry.rs:236-249`，`syscall.rs:592-598` |
| 5 | P0 | **能力权限不执行；只有 Unix DAC；sandbox/audit 是空壳** | `sys_fs.rs:1316-1319,560`，`security.rs:291-294`，ABI 中 `SYS_SANDBOX_*`/`SYS_AUDIT_*` 无 dispatch |
| 6 | P0 | **`getrandom()` 退化为 LCG** | `libsystem/src/impl_x86_64.rs:1756-1789` |
| 7 | P0 | **`execve` 忽略 `envp`** | `syscall.rs:728-730` 只传 `a,b`；`sys_exec(path, argv)` |
| 8 | P0 | **文件“路径即身份”：unlink 后打开 fd 失效，cwd 无 inode 引用** | `vfs_dir.rs:3-23`，`vfs_fd.rs` `refresh_nodes_for_path` |
| 9 | P1 | **无 mount(2)/挂载表/命名空间；VFS 是编译期 enum** | `fs_driver.rs:38-102`，`volumes.rs:144` |
| 10 | P1 | **无统一页缓存；文件 `MAP_PRIVATE` 在 mmap 时全量预读** | `sys_mm.rs:589-620`，`syscall.rs:974-978` |
| 11 | P1 | **阻塞通过“重放整个系统调用”实现**（poll 上限 2000 次） | `syscall.rs:315-333`，`sys_poll.rs:578`，`service_fs.rs:271` |
| 12 | P1 | **内核栈无 guard，128 KiB 固定；RedoxFS 递归曾溢出 64 KiB** | `process_types.rs:44`，`main.rs:26-32` |

### 3.2 A. 结构定位：不是微内核，而是“带 IPC 的宏内核”

**A1. 文档与实现相反。**  
`docs/modules/service-architecture.md:88` 把内核层写成“IPC │ 调度 │ 动态虚拟内存 │ VFS │
tty 内核原语 │ POSIX 兼容层”，暗示微内核；但 `kernel/src/main.rs:112-174` 同时引入
`filesystem`、`fs_driver`、`service_fs`、`redoxfs_fs`、`fat32_fs`、`exfat_fs`、`datafs`、
`procfs`、`socket`、`pty`、`fifo`、`shm`、`signal`、`timerfd`、`vga`。这不是“内核原语”，
而是完整的文件系统栈、网络栈、TTY 栈和图形控制台。

**A2. 驱动模型与微内核相反。**  
6 个硬件驱动是 ring-0 `.kmod`（`drivers/kernel/ahci|xhci|nvme|virtio_*`，约 8.6k 行），
通过 `kmod::load_elf` 映射进内核地址空间（`core/kmod.rs:3-11,535`）。用户态只有
`usbdrv`（214 行）消费内核传输原语。文档中的“纯驱动/用户态驱动服务/HAL”没有落地。

**A3. 结果是“两头的成本都付了”。**  
`/dev`、`/sys` 不走内核设备模型，而是 VFS 同步 RPC 到 devmgr/sysmgr
（`service_fs.rs:89,236-271`）；这既有宏内核的“驱动无隔离”，又有微内核的
“每次 stat/open 都跨地址空间”的延迟，还引入启动顺序与重入依赖。

**A4. “POSIX 兼容层在用户态”也不成立。**  
文档说内核保持自定义 ABI、libc 翻译 POSIX；实际上内核 syscall 已经是
`open/read/write/stat/fork/exec/wait/sigaction` 的 POSIX 形态，fd 表、路径解析、
权限、信号、凭据都在内核。`libc` 只是声明层（`libc/src/x86_64.rs:1-2`），实现全在
`libsystem.so`。POSIX 语义被劈成两半，任何 ABI 修改都要内核 + libc + libsystem +
dynlinker + std 同步重编译。

### 3.3 B. 安全模型

**B1. SMEP/SMAP/KPTI。**  
原报告时 `vmm.rs:254-271` 明确禁用 SMEP，`detect_smap` 只检测。后续已启用 SMEP，
SMAP/KPTI 仍未启用（见附录 B）。

**B2. 用户拷贝没有异常表。**  
`copy_from_user` 先走页表得到物理地址，然后 `core::ptr::copy_nonoverlapping`
（`syscall.rs:592-598`）；`copy_user_str` 逐字节走页表。没有 `extable` 修复，
不能安全处理并发 unmap、写时复制失败、换出失败。

**B3. 能力权限是“装饰品”。**  
原报告时 `open` 无条件授予 `CAP_READ|CAP_WRITE|CAP_DUP`，`sys_read` 不检查 `rights`。
后续已按访问模式派生并在 read/write/send/recv/mmap/ftruncate/dup 路径强制。

**B4. 只有 DAC，且 root 绕过一切。**  
`security.rs:291-294` 的 `allows()` 在 `is_root()` 时直接返回 true；`/System` 的
不可变性靠 `Credentials.system_write` 布尔位。`SYS_CAP_CREATE/RESTRICT/GRANT/REVOKE`、
`SYS_SANDBOX_*`、`SYS_AUDIT_*` 原报告时全部 `ENOSYS`；后续已实现主要部分。

**B5. `getrandom` 是可预测 LCG。**  
原报告时 `libsystem/src/impl_x86_64.rs:1756-1789` 用 clock + 函数地址播种的 LCG。
后续已改为内核 ChaCha20。

**B6. 内核 panic 不停止其他 CPU。**  
`main.rs:577-596` 只 `cli` 当前核并 `hlt`；AP 继续运行。未修。

### 3.4 C. 并发与可扩展性

**C1. 全局进程表锁是系统总线。**  
`static PROCS: SpinLock<Vec<Process>>`（`process_table.rs:11`）。每次
`current_proc_slot`、`fd_entry`、`alloc_fd`、`copy_from_user/to_user`、信号、调度记账
都要拿它；`Vec` 按 pid 线性查找。`copy_from_user` 在整个拷贝期间持有该锁，最大 8 MB
的 `sys_fb_blit` 也走这条路径。未修。

**C2. 全局 fd 表与写后缓冲。**  
`static FDS: SpinLock<Vec<Fd>>`（`vfs_fd.rs:47`）保存所有打开文件的 offset/path/node_id；
`WBUF: SpinLock<BTreeMap<...>>` 保存写缓冲。offset 的读-改-写不是原子的。未修。

**C3. 全局内核堆。**  
`LockedHeap(SpinLock<KernHeap>)`（`heap.rs:239-254`），`SpinLock::lock` 先 `cli`。
每次分配关中断并串行化；first-fit + bump，带 double-free/corrupt-header 防御。未修。

**C4. 系统调用全程不可抢占。**（2026-11-21 已修）  
旧：`syscall` 入口 `FMASK=0x40700` 清 IF，`trap_handler` 不重新 `sti`。
现：`0x80/0x81` 分发期间 `sti`，长 FS 事务/RPC 等待不再屏蔽中断；内核态
中断帧由 `pick_next` 延后切换、且不改写 per-CPU 当前用户帧。
`FMASK` 仍清 IF，保证入口汇编与栈切换原子。未修：`PROCS` 全局锁。

**C5. 219 路线性 dispatch。**  
`syscall.rs:719-1032` 是 `n if n == abi::SYS_*` 链，不是表驱动。未修。

**C6. 阻塞 = 重放整个 syscall。**（2026-11-21 大部分已修）  
`clock_nanosleep`/READ/有界 poll 改为完成槽：事件源只 `complete`，调度出口
把结果写回用户帧；RPC 等待改为回复端口事件驱动，结果解析仍重放一次。
`nanosleep` 仍保留 rip-2 重放（login/tty 语义）。

### 3.5 D. 内存管理

**D1. 内核栈无 guard page。**  
`KSTACK_FRAMES=32`，128 KiB 连续物理帧，无 guard；bootstrap 栈 512 KiB。未修。

**D2. 用户栈过小。**  
主栈 256 KiB，pthread 默认 64 KiB。未修。

**D3. 路径/环境/名字上限过小。**  
`MAX_PATH=128`、cwd 128、环境 256（后续提升到 4096）、进程名 16。路径/cwd/名字未修。

**D4. 文件 mmap 是全量预读。**  
`sys_mm.rs:589-620` 对 `MAP_PRIVATE` 文件映射逐页分配 + 读取；`msync` 忽略范围。
未修。

**D5. fork 成本是 O(地址空间页表页)。**  
已修（2026-11-26）：fork 不再逐级复制用户页表。`clone_subtree` 只分配根
PML4，把用户子树整棵共享并打 `PTE_TABLE_SHARED`；叶 PTE 原地置 COW +
叶帧引用（O(实际映射页)）。任一进程第一次改该子树（COW 缺页/mmap/mprotect/
unmap/swap 提交）时，`ensure_table` 只按路径浅拷贝每层一张表（写时克隆，
不复制整棵子树）；teardown
按共享顶层引用计数，最后一个属主统一退休整棵旧表。`forktest`/`pagestress`
覆盖。

**D6. 回收在进程表锁内同步执行。**  
已修（2026-11-25）：`swap_out_pass` 拆成「收集候选页（持写门）→ 压缩（不持
进程表锁）→ 提交（重持写门逐页重验）」三段，压缩/换出 I/O 不再占着写门。
已补（2026-11-26）：PMM 空闲帧低/高水线（1/32、1/16，保底 2 MiB）；
调度器 idle 路径调用 `vmm::reclaim_if_low()`，低于低水位才执行一轮 pass，
速率限制 200 ms（危急 50 ms），单 pass 互斥；`/proc/meminfo` 暴露
`SwapUsed/SwapMax/ReclaimPasses/ReclaimPages`。仍由空闲 CPU 承担，不新增
内核回收线程。

### 3.6 E. VFS/文件系统

**E1. 没有 mount(2)/挂载表/命名空间。**  
`FsBackend` 是封闭 enum，`for_path()` 按前缀硬编码。未修。

**E2. 文件系统接口是“路径字符串 + node-id 逃生口”。**  
`read_at(path, offset)` + `read_at_node_id`。未修。

**E3. 打开文件没有独立身份。**  
根卷已修（2026-11-25）：`Fd` 缓存 node_id，unlink 后 `fstat/read/write` 走
node id。数据卷已修（2026-11-26）：卷内 node id 编码盘号（高位标签 +
bit62..32 盘号 + 低 32 位卷内 id），`stat_node_id`/`read|write_at_node_id`/
`open_node` 都按卷解码；`getdents` 的 `readdir_typed` 直接带稳定 ino（RedoxFS
带卷标签，FAT/服务目录给 0 由 VFS 回退路径哈希），不再逐项 lookup。
cwd 仍是路径字符串。

**E4. 写后缓冲是“为一个 FS 打的 VFS 补丁”。**  
VFS 硬编码 `FsBackend::Redox`，一致性矩阵复杂。未修。

**E5. `/dev` `/sys` 是内核 VFS 对用户服务的同步 RPC。**  
已优化（2026-11-26/27）：stat/exists/is_dir/open_check 的 50 tick
短 TTL 缓存；等待仍是"回复端口事件 + 有上限重放"。2026-11-27 试过
不重放（park 当前线程、回复入队唤醒后在原内核栈继续解析），并行跑通了
`hello/forktest/sysfuzz`，但 `ps` 读 `/State/proc/process` 稳定异常：
先偶发 `EIO`，随后一次读拿到上一条请求的零长度回复（correlation 命中
旧槽），`ps` 只剩表头。根因是 rpc 层 `INFLIGHT` 为**每通道单槽**且所有
进程共用回复端口，正确性依赖"重启 syscall 重新取快照"。因此已回退到
有界重放，并保留诊断：`Sched 0x90`（等待/阻塞）、`0x93`（跨核唤醒）、
`0x94`（等待超时）。要真正去掉重放，必须先把 INFLIGHT 改成按请求排队
+ 显式取消。

**E6. 目录项与 stat 是假的 POSIX。**  
已修（2026-11-25/26）：新增 `SYS_STATX/FSTATX/FSTATATX`（稳定 ino、nlink、
类型、dev/blocks、uid/gid、三种时间）；`readdir_typed` wire 为
`[dtype][ino u64][name]\n`，getdents 不再逐项 lookup；目录缓冲仍按 1 KiB
分片返回，由调用方循环取完。

**E7. open flags 只有 8 位。**  
位宽未变；`O_DIRECTORY`/`O_NOFOLLOW` 已实现（2026-11-25）。`O_PATH/O_TMPFILE`
明确不在 Forma ABI 范围；CLOEXEC/NONBLOCK 继续走 rights 位。

### 3.7 F. IPC 与进程

**F1. Port 过度合并。**  
消息、流、pipe、pty、socketpair、监听/accept、8 band、抢占、老化、backlog、cap 全在一个
`Port`。未修。

**F2. “零拷贝”不成立。**  
Port 消息发送时复制进 `Vec`，每条消息堆分配。未修。

**F3. 网络栈分裂。**  
socket 本体是记录队列端口；loopback 在核内，其余经 `net0-req` 环交 netstack。
`RECVMSG/SENDMSG/SOCKETPAIR` 未实现。未修。

**F4. 信号能力有限。**  
已修（2026-11-26）：`NSIG=64`（1..31 标准、32..63 SIGRTMIN..SIGRTMAX）；
实时信号逐条入队（每进程上限 128，溢出 `sigqueue` 返回 EAGAIN；kill 满队
允许丢弃），标准信号仍合并；`sigprocmask` 位图扩到 64 位并与 libsystem
`sigset_t.__val[0]` 对齐；`siginfo/sigaltstack/sigqueue` 保留。
剩余：`sa_mask` 在 handler 入口的自动阻塞、`SA_RESTART` 的完整矩阵仍按
现有单信号模型处理。

**F5. 内核知道动态链接器。**  
10 个 `SYS_RTLD_*` 让内核参与库页映射、TLS、epoch、fini。未修。

**F6. 命名空间与隔离不完整。**  
只有 IPC namespace，没有 PID/FS/网络/用户命名空间。未修。

### 3.8 G. 调度与实时

**G1. “CFS + 8 bands”是混合体。**  
`SCHED_DEADLINE` 把 deadline 塞进 vruntime；FIFO 用带粒度近似；PI 只有单级
`prio_boost`。未修。

**G2. 调度记账依赖全局进程表锁。**  
IRQ 上下文 `try_with_table` 拿不到锁就跳过。未修。

**G3. tickless 但超时粒度仍是 tick。**  
`poll` 按 tick 切片重放。未修。

**G4. 实时承诺与实现矛盾。**  
`RtClass::Audio` 声称不阻塞，但 IF=0、全局锁、同步 FS 事务都在。未修。

### 3.9 H. 驱动、启动与平台

**H1. `.kmod` 是 ring-0、固定地址、无签名、无版本校验。**  
`core/kmod.rs:3-11,535`。未修。

**H2. 驱动分层未落地。**  
6 个 kmod + 1 个用户驱动。未修。

**H3. 启动流程是硬编码顺序脚本。**  
已部分修（2026-11-26）：root mount 失败重试 3 次后进入串口 recovery
控制台（retry/continue/reboot/poweroff）。快照式 A/B 已落地（见附录 F）：
`boot_update_begin` 给当前良好状态打快照，`boot_update_commit` 给新状态
打快照并标 pending，启动自检 `boot_confirm`；连续两次未确认自动回退上一
快照。默认 GPT 布局不变；独立 initramfs 镜像
`boot/image/initramfs.cpio` 已编入内核，rootfs 不可用时执行其 `/init`
脚本（recovery/retry/reboot/poweroff）。bootloader 也内嵌了独立 recovery
控制台（F8/串口 `R`），内核加载失败时自动进入，不依赖内核。

**H4. 平台支持仍是 QEMU 优先。**  
已部分修（2026-11-26）：x2APIC 检测/启用（MSR 寄存器路径）；MSI-X 已有
内核用户驱动表项配置（`SYS_UDRV_IRQ_SUBSCRIBE`）与 xHCI MSI 路径。
保留 8259 EOI、硬编码 IRQ；电源管理仍是最小集。

### 3.10 I. ABI、用户态与工程

**I1. ABI 有 31 个“幽灵调用”。**  
已清零（2026-11-26）：
- 补实现并接 dispatch：`BRK`（64 位 program break）、`SYSCONF`、`SET_TID_ADDRESS`、
  `SENDMSG`、`RECVMSG`、`SOCKETPAIR`（真 AF_UNIX 双端本地流：send 直投对端
  rx 端口，close 唤醒 EOF）、`IF_NAMETOINDEX`（`lo` → 1，其余 ENODEV）；
- 删除 Forma 不采用的声明并保留号段注释：`CAP_CREATE`（848）、
  `CRED_SET/GROUP_GET/GROUP_SET/SECUREBITS`（866–869，分别由 SETRESUID/
  SETRESGID + SETGROUPS/GETGROUPS 覆盖）、`GETIFADDRS`（666，接口表属于
  用户态 netstack）。
`enosys` 增加 socketpair / brk / sysconf / set_tid_address / if_nametoindex
回归；不再有“声明着但永远 ENOSYS”的常量。

**I2. 编号自称“不沿用外部内核”，实际 63% 是私有号段。**  
`abi/src/lib.rs:16-18` 声称按 Forma 子系统分块，但 93 个低号调用明显是 Linux i386 编号；
160 个落在 640+ 私有段。二进制不兼容 Linux，也不像 QNX 的统一消息 ABI。

**I3. 构建/运行时强耦合。**  
`libc` 通过 `#[path]` 直接包含 `shared/abi/src/lib.rs`；`libc` 是声明层，实现全在
`libsystem.so`；`std`、`libc`、`libsystem`、`dynlinker`、内核 ABI 必须同步重建。

**I4. 测试与可观测性。**  
48 个 QEMU 用例；没有内核单元测试/fuzzing/lockdep/KASAN/CI。生产路径里有取证代码
（`sys_poll.rs` 的 `dump_pty_holders`、大量 `serial_hex_line`、`flight::trace`）。

**I5. 文档与代码漂移。**  
README BIOS→UEFI、tty 372→736、sysmgr `schedstat=349`→752、init/sysmgr 看门狗矛盾、
`vfs/mount.rs` 幽灵文件、注释乱码。未全部修。

---

## 四、根因归纳

1. **定位漂移**：以“微内核/QNX”叙事起步，但每个功能都以“先能跑”为理由落进内核。
2. **没有稳定的内部契约**：VFS 是 enum + 前缀，fd 是 cap + 全局表，驱动是符号表，
   ABI 是常量表。
3. **全局锁优先**：正确性靠“关中断 + 一把大锁”，不是靠所有权/生命周期。
4. **同步 + 重放**：没有 waitqueue/continuation，阻塞靠重放 syscall。
5. **路径即身份**：没有 inode 引用/打开文件对象。
6. **安全是后加项**：DAC + 布尔标志 + 关闭 SMEP/SMAP，能力位不强制，getrandom 用 LCG。
7. **文档先行、代码不校验**：没有 CI 检查文档中的 syscall 号/路径/服务名。

---

## 五、修复优先级（原始建议）

### P0

1. SMP TLB shootdown / PCID 回收冲刷。
2. panic 停核（NMI/IPI）。
3. 用户拷贝改异常表 + 释放 PROCS 锁；之后启用 SMAP/SMEP。
4. 修 `getrandom`。
5. 修 `execve envp`。
6. 能力/权限统一。
7. 打开文件身份（inode/OpenFile）。
8. 内核栈 guard + 递归上限。

### P1

9. 拆全局锁；per-process fd 表 + 每打开文件锁；per-CPU slab。
10. waitqueue 替代 syscall 重放。
11. 真正的 VFS（mount 表/inode-dentry/page cache/demand mmap）。
12. FS 接口重做（句柄 + 写批处理）。
13. IPC 分层（消息/流/资源对象）。
14. 调度器（真 deadline 或删除；runqueue 堆/树；链式 PI；timer wheel）。
15. 驱动模型定型（微内核用户驱动 + IOMMU，或宏内核明确边界）。

### P2

16. ABI 收敛（31 个幽灵调用补实现或删除；版本化）。
17. POSIX 细节（MAX_PATH、栈、stat 字段、dents inode、O_* flags）。
18. 单元测试/fuzzing/lockdep/KASAN/CI。
19. 文档纠偏 + UTF-8。

---

## 附录 A：架构定位判断

- **最像 Linux 的地方**：syscall 形态、进程/信号/ptrace、CFS 词汇、COW/VMA、procfs、
  ring-0 kmod。
- **最像 QNX 的地方**：Port + 能力 + 优先级继承。
- **最像 macOS 的地方**：`/System` `/Volumes` `/Apps` 目录、fd-as-port、压缩内存。
- **最像 BSD 的地方**：socket API。
- **最不像任何一家之处**：自称微内核但没有微内核结构；VFS 是 enum+前缀；阻塞靠重放。

## 附录 B：后续修复状态（2026-10-26，安全模型 v1）

已落地：

- 能力权限按打开模式派生并在 read/write/send/recv/mmap/ftruncate/dup 路径强制；
- `cap_query/restrict/grant/revoke`、`sandbox_*`、`audit_*`、`cred_get`、
  `privilege_drop` 实现；
- 沙箱策略（READONLY_FS/NO_EXEC/NO_NET/NO_DEV/NO_RAWIO/PRIVILEGE_LOCKED/max_fds）；
- 审计环按 class 过滤，`audit_open/read/set_filter`；
- `getrandom` 改内核 ChaCha20；
- `execve` 使用 `envp`（`ENV_BYTES=4096`）；
- SMEP 启用（已通过 `isolation` 回归）；
- POSIX `access()` 使用 real id，`faccessat(AT_EACCESS)` 使用 effective；
- POSIX `getrlimit/setrlimit/prlimit64` 与 `RLIMIT_NOFILE/NPROC` 强制；
- Linux 术语 `no_new_privs` 改为 Forma 原生 `privilege_locked`。

仍未完成（按本报告仍是有效缺陷）：

- SMP TLB shootdown、PCID 回收冲刷；
- SMAP、KPTI、panic 停核；
- 全局锁/用户拷贝持锁/IF=0；
- VFS 身份/mount/page cache/demand mmap；
- syscall 重放、内核栈 guard、kmod 签名；
- 大部分 P1/P2。

> 设计方向（2026-10-26 确认）：**POSIX 是原生模型，只做通用基础设施；媒体/AI 是受益
> 场景，不新开专用通道。** 后续基础设施路线见 `docs/modules/posix-infrastructure.md`。

## 附录 C：2026-11-09 修复状态（P0 批次）

已落地：

- **内核栈 guard（D1 / #12）**：`KSTACK_FRAMES=128` + 额外一帧 guard；
  `KSTACK_TOTAL_FRAMES` 统一分配/释放/栈顶计算；guard 帧从高端直接映射
  摘除（`vmm::direct_unmap`），栈向下越界触发硬件 #PF；同时保留栈底
  哨兵（`KSTACK_GUARD_MAGIC`）在 trap 入口校验。
- **panic 停核**：`PANIC_STOP` + `apic::send_nmi_all_but_self()`；AP 的
  NMI handler 在 panic 后 `cli; hlt`，不再继续跑。
- **SMP TLB shootdown（#2）**：`TLB_EPOCH`/`TLB_SEEN`；用户 PTE 变更后
  本地 `invlpg` + 递增 epoch，限频（≤1 次/2ms）向在线 AP 发定时器 IPI；
  对端 `on_apic_timer` 入口 `tlb_sync()` 发现 epoch 落后就整刷 CR3。
  最佳努力，无严格 ack。
- **幽灵 syscall（I1 高频项）**：`SYS_BRK`、`SYS_SYSCONF`、
  `SYS_SET_TID_ADDRESS`、`SYS_SENDMSG`、`SYS_RECVMSG`、`SYS_IF_NAMETOINDEX`、
  `SYS_BLK_FLUSH` 补实现；`SYS_SOCKETPAIR`/`SYS_GETIFADDRS` 在无本地
  AF_UNIX/无 libc 消费者时明确返回 `ENOSYS`（不再落到默认分支）。
- **服务文件读取截断修复**：`vfs_io::read` 对 service 后端改为“读成功
  后再推进 fd 偏移”，避免 `svc_wait` ERESTART 重放时重复 `reserve`
  导致偏移暴涨；`ps`/`cat /proc/process` 不再只输出前 80 字节。
- **用户串口输出可靠性**：`sys_write` 的 Stdout/Stderr 路径在控制台锁
  有界获取失败时直接写串口，避免用户数据被静默丢弃。
- **B1 切片**：`copy_user_str` 不再跨整个字符串持有 `PROCS`，改为逐字节
  `with_user_space`（每次只锁一次地址解析）。

验证（SMP=1，稳定）：`hello`、`shell`、`shfeat`、`enosys`、`forktest`、
`pagestress` 全部 PASS。

仍未完成：

- **B1 完整拆分**：全局 `PROCS`/`FDS` 表仍是单一 SpinLock；per-process
  fd 表、每打开文件锁、per-CPU slab 尚未落地。
- **SMP≥2 偶发停摆（2026-11-21 已修）**：`idle_loop` 先置 `IN_IDLE` 再检查
  本地队列，唤醒 IPI 不再落入“检查之后、置位之前”的丢唤醒窗口；停摆现场
  可用 `diag::Domain::Sched` code 40–43 取证。曾尝试每核 idle 栈，未稳定已回退。
- PCID 回绕冲刷、SMAP/KPTI、VFS 身份/mount/page cache 等 P1 项（PCID 已修）。

## 附录 D：2026-11-20 修复状态（P0/P1 批次）

已落地：

- **V1 传输**：`shared/ioq` 是记录环/字节环唯一实现；Port 是唯一消息传输，
  pipe/FIFO 是 stream 视图，SHM 是大对象映射。
- **V3 VFS 依赖倒置**：`/dev` `/sys` 由服务向下注册进 `vfs_mount`；VFS 只
  查表，缺席返回 ENODEV，不再直接引用 devmgr/sysmgr。
- **V4 自启动**：`service.conf` 唯一管理服务；bundle 标志只管 app。
- **V5 诊断**：`diag::emit/record` + `diag::text` 双入口；其余为 sink。
- **V7 文件/内存**：读写与 mmap 共用页缓存；文件 mmap demand 回填；
  unlink 后 fd 仍可读写；`mount(2)`/`umount(2)` 动态挂载表。
- **V9 部分**：能力位优先于 root（CAP_DAC_*）；BSP/AP 启用 CR4.SMAP；
  kmod 清单 Ed25519 签名（公钥编译期嵌入，构建期用 dev 密钥签名）。

仍未完成：

- **V8 部分（2026-11-21）**：`clock_nanosleep`/READ/有界 poll 已用完成槽
  去掉重放；服务 RPC 改为回复端口事件驱动（超时仍由定时器兜底）；syscall
  分发期间 IF=1（内核态嵌套帧延后切换）；exec 清空跨镜像等待残留；
  `PROCS` 已拆为固定进程槽数组 + pid 索引（热路径单槽锁，跨进程遍历走
  写门）；PendingUninstall 归零时向 fpmd 发单向收尾事件。
  仍未完成：VFS RPC 结果解析仍重放一次；`nanosleep` 保留重放（login/tty
  语义）。
- **V9 剩余**：内核 kmod 仍 ring-0；无 KPTI。

---

## 附录 D：2026-11-25 收尾（V2 / V4 / 三个正确性缺陷）

已落地：

- **V2 稳定文件身份 + stat/dents/flags**：
  - 新增 `SYS_STATX` / `SYS_FSTATX` / `SYS_FSTATATX`（942–944）与
    `abi::Statx`（ino/size/blocks/dev/rdev/nlink/mode/kind/blksize/uid/gid/
    三种时间）。旧 40 字节 `SYS_STAT_META/FSTAT_META` 保留兼容。
  - `stat` 的 ino 来自后端 inode（RedoxFS `node.id()`），`fstat` 在 unlink
    后仍按 open-file node id 取元数据；`lstat`/`AT_SYMLINK_NOFOLLOW` 走
    具体的 no-follow lookup，不再被 trait 默认方法内联成 follow。
  - `getdents` 保留 `d_type`（目录/普通/符号链接）并用后端 inode 作为
    `d_ino`；小缓冲的部分目录项会 rewind 未编码后缀。
  - 内核 open 实现 `O_DIRECTORY`（非目录 → ENOTDIR）与 `O_NOFOLLOW`
    （末段链接 → ELOOP）；`O_PATH/O_TMPFILE` 是 Linux 专有项，不在 Forma
    ABI 范围。
  - 新增 `userspace/tests/statprobe` + `boot/test/cases/statprobe.js`：
    stat/fstat 一致、nlink、lstat/stat、O_DIRECTORY/O_NOFOLLOW、d_type、
    unlink 后 fstat、`msync` 范围写回。
- **V4 页缓存收尾**：
  - `msync(addr,len)` 只写回区间覆盖的文件 `MAP_SHARED` 页（仍映射的页也
    写回，只在 refcount≤1 时释放缓存条目）；`MS_SYNC` 再落块层。
  - `fsync(fd)` 先落本 fd 写后缓冲，再写回该 node 的共享页，最后块层回写。
    块层没有文件→块映射，全局块回写保留（语义正确，后续可按 inode 记账）。
- **RLIMIT_DATA/STACK/CPU（2026-11-25）**：
  - 匿名私有 `mmap` 检查 `RLIMIT_DATA`（超限 ENOMEM）；`exec` 按
    `RLIMIT_STACK` 决定栈页数（默认 8 MiB），fork 继承 rlimits；
  - 调度 tick 每秒检查一次 `RLIMIT_CPU`：soft 到点置 `SIGXCPU`，hard 到点
    置 `SIGKILL`（`rlimprobe` 覆盖 DATA/STACK/CPU）。
- **fork 稀疏页表**：`clone_subtree` 先探测子树是否有 present 项，空子树
  直接返回 0，不再为空洞分配页表页；根层仍复制内核高半区。
- **V17 设备侧独立 IOVA（2026-11-26）**：QEMU trace 事件名是 `vtd_*`；
  定位到 context entry 编码错误——DID 应在 bits 23:8、AW 应在 bits 2:0
  （1=39-bit/3-level）。修正后 `netdrv` 默认 `iommu_platform=on` 端到端
  通过，identity 域同步修正为 `(1<<8)|1`。
- **三个正确性缺陷**：
  - `SYS_BLK_FLUSH` 补 dispatch（`vfs::flush_all` + `blkcache::flush`），
    与 libsystem `blk_flush()`/`fsmod` 的消费者对齐。
  - panic 广播 NMI 停核：`apic::panic_stop_others()` 置 `PANIC_STOP` 并写
    ICR（NMI + all-excluding-self）；AP 的 `exc_nmi` 见到标记后 `cli;hlt`。
  - `copy_*_user` 在进程读锁内钉住物理帧（`pmm::try_inc_refcount`），锁外
    拷贝后再 `dec`（归零则 `free_frame`）；PMM refcount 改为原子 CAS，
    避免每页抢全局 PMM 锁拖慢服务启动。

验证（2026-11-25）：`hello / shell / shscript / fputest / fsmod / stdtest /
asynctest / statprobe` 8/8 PASS；`node build.js check` 通过。

仍开放（非本批）：

- 内核 kmod 仍 ring-0（按主机控制器定案）；无 KASAN。
- 完整 continuation/用户态 resmgr 式异步 VFS 仍未做；service RPC 已去掉
  syscall 重放，但普通调用仍阻塞线程。
- 物理 GPT A/B 双分区未做；已用块层快照实现回滚 + 同时可见只读视图。

工程化（2026-11-26）：

- `tools/ci.js`：`build.js check` + 快速 QEMU 回归（默认
  `hello/statprobe/rlimprobe/shell`）。
- `userspace/tests/sysfuzz`：随机 fd/路径/长度/空指针参数探测；子进程
  可被信号杀死，内核必须存活。

---

## 附录 F：2026-11-26 P1 收尾 + P2 信号

### P1：功能与语义缺口

1. **fork 页表级 COW（D5）**：`vmm_cow::clone_subtree` 只建根表，用户子树
   整棵共享（`PTE_TABLE_SHARED`），叶 PTE 原地 COW + 叶帧引用；首次结构
   写入由 `ensure_table` 按路径浅拷贝每层一张表。所有叶 PTE 写路径（COW 缺页、mmap、
   mprotect、munmap、swap 提交/换入）都经 `private_leaf_pte`/`ensure_table`
   私有化；teardown 用共享顶层引用计数，最后属主退休整棵旧表。fork 成本从
   O(页表页) 降到 O(实际映射页) + O(1) 页表页。
2. **swap 水线 + 后台回收（D6）**：低水位 = 总帧/32（≥2 MiB），高水位 =
   总帧/16；调度器 idle 路径 `reclaim_if_low()`，低水位才跑一轮三段式
   pass，200 ms 限速（危急 50 ms），单 pass 互斥。`/proc/meminfo` 增加
   `SwapUsed/SwapMax/ReclaimPasses/ReclaimPages`。
3. **RLIMIT_FSIZE**：`vfs_io::write/ftruncate` 在建文件大小前检查软上限，
   超限返回 `EFBIG` 并投递 `SIGXFSZ`；`sys_write` 不再把所有 VFS 错误折叠
   成 EIO（保留 EFBIG/ENOSPC…）。`rlimprobe` 覆盖 write/ftruncate + handler。
4. **数据卷稳定 inode**：卷内 TreePtr id 编码盘号（bit63 标签 + bit62..32
   盘号 + 低 32 位 node），`stat_node_id`/`read|write_at_node_id`/`open|close_node`
   按卷解码；`readdir_typed` 直接带 ino（`[dtype][ino u64][name]\n`），
   getdents 不再逐项 lookup。unlink 后数据卷 fstat 可用。
5. **ABI 幽灵调用清零**：`BRK/SYSCONF/SET_TID_ADDRESS/SENDMSG/RECVMSG/
   SOCKETPAIR/IF_NAMETOINDEX` 补实现并 dispatch；`CAP_CREATE`、
   `CRED_SET/GROUP_GET/GROUP_SET/SECUREBITS`、`GETIFADDRS` 删除声明并
   保留号段注释。socketpair 是内核 AF_UNIX 双端本地流，不再是 mock fd。

### P2：架构/性能

6. **实时信号**：`NSIG=64`、`SIGRTMIN/MAX=32/63`；实时信号每进程队列
   （上限 128，溢出 EAGAIN），标准信号仍合并；`sigprocmask` 掩码扩到
   64 位。`enosys` 覆盖“阻塞中排两条 RT → 解除后两条都送达”。
7. **SMP 负载均衡 / per-CPU slab**：已在位（`sched::steal_work` 空闲窃取、
   `mm::heap` per-CPU magazine + 大对象尺寸类），本轮未改。
8. **clock_nanosleep 语义**：libsystem 按 POSIX 返回错误号本身（EINTR=4，
   不设 errno/-1）；修复 std `thread::sleep` 在信号打断时 panic。
9. **lockdep 下一层**：堆上动态锁按“类型 + 获取点”建类（静态锁仍按地址）；
   Mutex park 增加等待环检测（waiter→owner→pi_waiting_on→owner 链，回到
   waiter/重复节点即报 `Sync 0x20`）。完成槽等待仍未建生产者边。
10. **x2APIC + 启动恢复**：CPUID 检测 x2APIC 后切 IA32_APIC_BASE.EXTD，
   LAPIC 寄存器统一走 MSR（SVR/EOI/ICR/LVT/timer/ISR），AP 初始化时置
   本核 EXTD；root mount 失败重试 3 次后进入串口 recovery 控制台
   （retry/continue/reboot/poweroff），等价于内置 initramfs 恢复路径。
11. **快照式 A/B + 同时可见视图 + initramfs**：
    - 块层超级块尾部保存 `boot_active/boot_prev/boot_pending/boot_tries`；
    - `SYS_BOOT_UPDATE_BEGIN` 给当前已知良好状态打快照；
    - `SYS_BOOT_UPDATE_COMMIT` 给更新后状态打快照并置 pending；
    - 启动自检通过后 `SYS_BOOT_CONFIRM` 清 pending；
    - `redoxfs_fs::mount` 在打开 FS 前调用 `boot_preflight`：pending 槽
      连续两次启动未确认，自动 `snap_restore(prev)` 并回退。
    - 仍是“回滚式快照”用于 A/B 启动确认；另有**只读可见视图**：
      `SYS_SNAP_VIEW_OPEN/READ/CLOSE` 同时保留当前根 FS 读写，block 层
      按视图返回快照时点的旧块（写路径把 CoW 旧内容同步进视图），
      RedoxFS 为视图开独立只读实例；路径视图
      `/State/snapshots/<id>/...` 可直接读写工具访问（写 → EROFS）。
      最多 4 个快照视图并行，连同当前根 FS 同时可见 5 个时点。
    - **initramfs / recovery**：`boot/image/initramfs.cpio` 是独立 newc
      cpio 镜像，kernel 内置解析器在 rootfs 失败时执行 `/init` 脚本
      （`echo/recovery/retry/reboot/poweroff`）。另有一套 **bootloader 内嵌
      recovery 控制台**（F8 或串口 `R`，命令：boot/menu/reboot/shutdown/
      cat/clear），在内核加载失败时自动进入；它不依赖内核/rootfs。
    - **service RPC**：回复端口事件 + 有上限重放；新增元数据短 TTL 缓存。
      2026-11-27 的不重放实验（park + 原栈继续）在 SMP 下会让 `ps` 读
      `/State/proc/process` 拿到 EIO/零长度旧回复，已回退；原因记录在
      `docs/architecture/CONCURRENCY.md` §7.2。诊断事件
      `Sched 0x90/0x93/0x94`（等待/阻塞、跨核唤醒、超时）保留。
    - **异步文件 I/O**：`SYS_AIO_SUBMIT/CANCEL/POLL`，显式 offset 的
      read/write；提交时写数据拷入内核，完成记录
      `[id][result][op]` 发到 completion port。空闲 CPU 和 `aio_poll`
      都会驱动队列；普通 POSIX read/write 不变。readiness 仍用 poll/select。
      POSIX `aio_read/aio_write/aio_error/aio_return/aio_suspend/aio_cancel`
      已直接消费这套队列：完成端口 + 一个 `aio_dispatch` 后台线程，没有
      每请求线程；执行前校验提交者进程仍在（pid + 页表根），
      `reap/discard` 会在释放地址空间前丢弃该进程未执行的请求。
    - **/dev /sys 元数据缓存**：stat/exists/is_dir/open_check 50 tick
      （500ms）短 TTL 缓存，直接消掉重复跨地址空间 RPC；热插拔靠 TTL
      失效。

**仍未做**：磁盘布局内的物理 A/B 双分区（需要 bootloader/GPT 契约变更）；
完整 continuation/用户态 resmgr 式异步 VFS（当前已有显式 AIO + service
元数据缓存，但普通 POSIX 调用仍阻塞线程、service 等待仍有重放）。

验证（2026-11-26）：`hello / forktest / pagestress / statprobe / rlimprobe /
enosys / sigqueueprobe / sigintrprobe / devmgr_tui` 全部 PASS；
`node build.js check` 通过。
