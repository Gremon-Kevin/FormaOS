# tty/pty 子系统・完善方案

> 基线：docs/modules/service-architecture.md（2026-09-11 锁定）。本文是 tty/pty 的完整设计，
> 覆盖 高性能 / 稳定 / 安全 / 可移植 / 开发便利 五项要求。改动本方案前先读基线。

## 0. 设计目标映射



| 要求   | 落点                                                                         |
| ---- | -------------------------------------------------------------------------- |
| 高性能  | 数据面环形缓冲 + 读快路径零锁 + termios 本地缓存免每键 ioctl + 写→立即唤醒 + 页级批量搬运                 |
| 稳定   | 引用计数生命周期状态机 + waitqueue 标准唤醒协议 + tty 崩溃与内核状态对齐 + 看门狗扩展 + 双 tty 防呆          |
| 安全   | master fd CLOEXEC 强制 + TIOCSPTLCK 默认上锁 + 槽位 / 路径严格校验 + 环索引越界防护 + kill 目标校验 |
| 可移植  | 内核 pty 原语与硬件无关；行规程纯 Rust 无外部库；HAL 层仅影响驱动侧（键盘）                              |
| 开发便利 | libtty 单库 + sysmgr 服务表声明式接入 + 调试查询接口（pty\_pool\_stats）                     |

## 1. 分层与职责（基线锁定）



```
应用层       login │ sh │（未来）Terminal 应用 / SSH / tmux

&#x20;            fd0/1/2 = pty slave；Terminal 应用 attach master fd

&#x20;               │ read/write/ioctl            │ tty\_alloc\_pty (IPC)

服务层       tty 进程（全局唯一：控制台 + pty 池 + 行规程 + 环形缓冲）

&#x20;               │ sys\_pty\_alloc / ioctl(TCGETS, TIOCGWINSZ)

驱动服务层    keybdmgr（PS/2 解码 → kbdout 共享环）│ devmgr（设备生命周期，terminal 类注册）

&#x20;               │

微内核        pty 原语（双端环形缓冲 + 唤醒 + EOF + termios 状态）│ syscall 372（libc 拦截 /dev/pts/N）

横切机制     sysmgr（服务生命周期/restart）│ init 看门狗（调度统计）│ 动态虚拟内存压缩池（swap.rs）
```

关键语义（基线钉死）：



* **不允许多 tty 实例**；只提供多 pty（master/slave 池）。

* **行规程执行在用户态**（tty 进程内嵌 libtty），内核只做原始字节通道 + termios 状态存储。

  理由：键盘输入源在用户态（keybdmgr kbdout 环），输入不经过内核；行规程放内核会倒挂。

* **tty 进程是管理者不是所有者**：内核 pty 对象独立于 tty 进程存活；tty 崩溃只丢管理面。

* 当前无 GUI，tty 即主入口；"GUI 崩溃后应急后备" 是未来定位。

## 2. 内核 pty 原语（新增 `kernel/src/vfs/pty.rs`）

### 2.1 对象模型



```
pub const MAX\_PTYS: usize = 16;   // 池容量（2^n）

pub struct Pty {

&#x20;   master\_rx: RingBuf,            // slave→master 方向（程序输出）

&#x20;   slave\_rx:  RingBuf,            // master→slave 方向（输入）

&#x20;   termios:   Termios,            // 存 slave 侧，ioctl 直读写

&#x20;   winsize:   (u16, u16),         // TIOCGWINSZ

&#x20;   owner:     Option\<u32>,        // 槽位 0 防双 tty（EBUSY 判定）

&#x20;   refcnt:    u32,                // master/slave fd 引用计数，0 才回收

&#x20;   gen:       u32,                // 槽位世代号，防 ABA

&#x20;   state:     PtyState,           // OPEN → CLOSING → RECLAIM

&#x20;   read\_waiters: WaitQueue,       // 读阻塞唤醒（woken 位协议）

}
```



* 环形缓冲：页对齐，容量 2 的幂，索引 = `pos & (cap-1)`，跨页边界分两段搬运。

* `master_rx` / `slave_rx` 均 SPSC：生产者只写 `producer_pos`（release），消费者只读（acquire）。

### 2.2 语义（POSIX 表面，实现自定）



| 操作                   | 语义                                                                                                        |
| -------------------- | --------------------------------------------------------------------------------------------------------- |
| `sys_pty_alloc()`    | 分配空闲槽位 → master fd（`FsBackend::Pty`，**强制 O\_CLOEXEC**），slave 路径 `/dev/pts/N`。槽位 0 带 owner 标记，重复分配返回 EBUSY |
| `open("/dev/pts/N")` | VFS 解析 → slave fd；`slave_open++`；TIOCSPTLCK 锁定时仅 tty 可解锁后 open                                            |
| `write(master, buf)` | 字节进 `slave_rx`，立即唤醒 slave 读等待者（置 Runnable + rq\_enqueue）                                                  |
| `read(slave)`        | 取**原始字节**（行规程在用户态）；无数据返回 0（非阻塞）或睡眠（阻塞）                                                                    |
| `write(slave, buf)`  | 字节进 `master_rx`，唤醒 master 读                                                                               |
| `read(master)`       | 取程序输出                                                                                                     |
| `close(master)`      | `master_open=false` → slave 读返回 EOF；`refcnt==0` → 槽位回收（`CLOSING→RECLAIM`，gen++）                           |
| `ioctl`              | TCGETS/TCSETS/TIOCGPTN/TIOCSPTLCK/TIOCGWINSZ                                                              |
| `sys_pty_query()`    | tty 重启后枚举现存槽位（对齐本地池表，不全量回收）                                                                               |
| `pty_pool_stats()`   | 调试：槽位占用 / 世代 / 缓冲水位                                                                                       |

### 2.3 生命周期状态机



```
&#x20;           alloc 成功              slave 最后 fd 关闭

Free ────▶ OPEN ────────────────▶ CLOSING ────▶ RECLAIM ────▶ Free

&#x20;            │  ▲                       │

&#x20;            │  │ tty 重启 query 对齐    │ master 仍持有：对象存活

&#x20;            ▼  │                       ▼

&#x20;         master close → slave EOF    refcnt==0 → 回收（gen++）
```



* master fd 持对象 ref；`close` 只递减，`refcnt==0` 才回收。

* 非法迁移拒绝：`RECLAIM→OPEN`、`Free 槽直接 open` 一律 ENOENT。

### 2.4 /dev 语义（P5：VFS 彻底无 /dev）

* 内核 VFS **不存在 /dev 概念**（`FsBackend::Dev` 已删除）；`/dev` 路径仅存在于 POSIX 兼容层。
* libc crate 的 `open()`/`openat()` 拦截 `/dev/pts/N`（`parse_pts_path`：纯十进制 + 越界拒绝），
  翻译为 **SYS_PTY_OPEN_SLAVE(372)** → 内核 `pty_slave_open`；其余 `/dev/*` 由兼容层转发 devmgr。
* 上锁（TIOCSPTLCK，unlockpt 前）→ 372 返回 EACCES（libc 映射 -1/errno）；越界/空槽 → ENOENT。
* 非 POSIX 原生程序直接调用 `forma_pty_alloc(370)`/`forma_pty_open_slave(372)` 等原语，不经 /dev。

## 3. 用户态行规程库 `libtty`（新增 userspace/libtty）



| 函数                                                | 职责                                          |
| ------------------------------------------------- | ------------------------------------------- |
| `tty_line_edit(ch, &mut LineState) -> Option<u8>` | canonical 行缓冲：回显、退格、行结束                     |
| `tty_sig_char(ch) -> Option<Signal>`              | 信号字符：^C→SIGINT、^\→SIGQUIT、^Z→SIGTSTP、^D→EOF |
| `tty_out_transform(buf)`                          | 输出：ONLCR（\n→\r\n）、UTF-8 校验                  |
| `tty_state_new()`                                 | per-pty 状态：termios 缓存、行缓冲、光标                |



* 纯 Rust，不引入外部库；供 tty 进程内嵌使用。

* **termios 缓存**：tty 进程对每 pty 维护本地缓存；`tcsetattr` 经 ioctl 写内核时同步更新本地。

  输入路径读本地缓存，**零 ioctl syscall**。v1 只有 tty 管理输入，冲突面为零。

## 4. tty 进程（新增 userspace/tty）

### 4.1 组成



```
tty 进程

├─ 控制台 pty（槽位 0，恒驻）：kbdout 环是唯一输入源

│    输入线程：读 kbdout → 本地 termios 缓存 → 行规程 → write(master\[0])

│    输出线程：read(master\[0]) → 输出变换（ONLCR）→ 写串口/帧缓冲渲染

├─ pty 池（槽位 1..N）：收 IPC \`tty\_alloc\_pty()\` → 返回 master\_fd + /dev/pts/N

├─ 前台会话跟踪：记录前台 pid（login→shell），信号字符 → kill(pid, sig)

│    kill 目标校验：仅允许会话表内 pid，拒绝越权目标

└─ 控制通道：sysmgr 管辖（复用现有 SVC\_CTL 风格通道或 port 消息）
```

### 4.2 键盘归属变更



* **kbdout 环从 login/sh 收回，tty 进程独占**。

* login/sh 不再 `mod kbd` / 直读 kbdout，改为标准 fd 读写（见 §5）。

* keybdmgr 不动：仍是纯驱动，只解码 scancode 推 kbdout 环。

* **脏环防护**：tty 读环前校验 magic/head/tail 合法性；非法状态跳过并重建，不让 keybdmgr 崩溃传染 tty。

### 4.3 崩溃恢复



* sysmgr 策略：`tty` 服务 `restart=yes`，立即重启。

* 已分配 pty 不随 tty 崩溃回收（内核对象独立存活，应用继续持有 master fd）。

* tty 重启 → `sys_pty_query` 对齐池表 → 重建槽位 0（若未占用）→ login 重新 spawn。

* 看门狗扩展：`tty` 加入 `WATCHDOG_SERVICES`（调度统计推进检测，与 sysmgr 同机制）；stall → kill → sysmgr restart。

## 5. login/sh 迁移



| 程序    | 现在                                 | 改后                                                                              |
| ----- | ---------------------------------- | ------------------------------------------------------------------------------- |
| login | read\_char () 读 kbdout、print! 直写串口 | 启动参数收 `/dev/pts/0` → open → dup2 到 0/1/2；read (0)/write (1) 标准 IO；exec sh 继承 fd |
| sh    | mod kbd + io::puts                 | 删 mod kbd，读 fd0 / 写 fd1；行编辑保留（raw 或依赖 tty canonical）                            |



* 控制台 pty 槽位 0 由 tty 进程创建；sysmgr 启动 login 时传 `argv[1]=/dev/pts/0`（不硬编码）。

* 迁移后 kbd 模块保留为调试后备，不进构建。

## 6. POSIX 兼容层（userspace/libc 增补）



| 项  | 内容                                                                          |
| -- | --------------------------------------------------------------------------- |
| 常量 | TIOCGPTN / TIOCSPTLCK / TCGETS / TCSETS / TIOCGWINSZ、ICANON / ECHO / ISIG 等 |
| 结构 | termios、winsize                                                             |
| 函数 | tcgetattr /tcsetattr、ioctl、openpty（可选）                                      |
| 信号 | SIGINT / SIGQUIT / SIGTSTP 常量（内核已有 kill，缺常量则补）                              |

## 7. sysmgr 集成



```
services.conf 追加：

&#x20; tty    /System/bin/tty    true      # restart=yes，立即重启

&#x20; login  /System/bin/login  true      # 依赖 tty（argv=/dev/pts/0）
```

启动顺序：devmgr → keybdmgr（按需，bindclass=keyboard）→ **tty**（依赖键盘）→ login。

看门狗：WATCHDOG\_SERVICES=\[sysmgr, tty]（tty 由调度统计监控，stall 即 kill 重启）。

## 8. 非功能加固（强制约束，非可选优化）

### 8.1 稳定



| 风险点           | 对策                                          |
| ------------- | ------------------------------------------- |
| pty 生命周期竞态    | 引用计数 + 状态机 OPEN→CLOSING→RECLAIM + 世代号防 ABA  |
| 写后唤醒丢失（经典死锁）  | waitqueue 标准协议：读等待者持锁登记 + woken 位；写者持同锁入队唤醒 |
| tty 崩溃后状态失配   | 内核对象独立存活；tty 重启 sys\_pty\_query 对齐，不全量回收    |
| tty 死循环 stall | 看门狗扩展：tty 加入 WATCHDOG\_SERVICES，调度统计推进检测    |
| 双 tty 防呆      | 槽位 0 owner 标记，重复 alloc 返回 EBUSY             |
| 丢输入           | 行缓冲在用户态可丢（应急语义）；termios 状态在内核不受 tty 崩溃影响    |

### 8.2 高性能



| 热点                  | 对策                                                 |
| ------------------- | -------------------------------------------------- |
| 每键一次 ioctl (TCGETS) | termios 本地缓存，输入路径零 syscall                         |
| 每次 read 抢锁          | 读快路径：原子 acquire 读 producer\_pos，无数据直接返回 / 睡眠，有数据才锁 |
| 唤醒延迟                | 写→立即唤醒（置 Runnable + rq\_enqueue），不走定时器轮询           |
| syscall 次数          | 页级缓冲（4KB+），批量 write/read                           |
| 拷贝开销                | 环页对齐，跨页分两段 memcpy，不做逐字节                            |

### 8.3 安全



| 面                        | 对策                                                               |
| ------------------------ | ---------------------------------------------------------------- |
| master fd 泄漏给 exec shell | O\_CLOEXEC 强制；shell 只能显式 open slave                              |
| slave 被任意进程抢占            | TIOCSPTLCK 默认上锁，仅 tty 解锁交付                                       |
| 路径穿越 / 越界                | /dev/pts/N 纯十进制 + N\<MAX\_PTYS + 拒绝多余段；pts 分支先于 service\_fs 独立校验 |
| 缓冲越界写（内核攻击面）             | 环索引 len 校验 + 取模 + 跨页两段搬运；termios/ioctl 参数长度与合法 flag 校验           |
| kbdout 脏环拖垮 tty          | 读前校验 magic/head/tail，非法重建                                        |
| kill 越权                  | 信号字符仅 kill 会话表内前台 pid                                            |
| 降权                       | v1 单用户可全 root；P2：tty 以专用 uid 运行，仅授 kbdout + pts 管理能力             |

## 9. 验证计划（串口直验，不用测试套件）

> **P0 / P1 已完成（2026-09-12 本地构建 + 串口直验）**：
> - P0：`run_p0.py`（等 shell prompt 后运行 ptystress）——**10/10 全 PASS**：alloc /dev/pts/1、locked slave EACCES、unlock、master→slave、slave→master、close master→EOF、fork 阻塞读唤醒、EOF2（slave 全关→master read==0）、16KB 压力、乱序关闭 100 轮、**双 tty 防呆（console 槽位 0 EBUSY）**。
> - P1：`run_p1_full.py`——**全 PASS**：login root/root → shell 可交互；**sendkey 注入 100 键 canonical 回显完整无丢键**；ps 多行输出完整无丢输出；pwd 正常；退格编辑（abcdef 退 3 格 + g → abcg）生效。
> - 实现落点：内核 `kernel/src/ipc/pty.rs` + syscall 370（三参：path/max_len/flags，flags&1=console）+ `kernel/src/syscall/sys_fs.rs`（sys_read 三分支 waiter 模式）；用户态 `userspace/tty`（控制台 pty + kbdout 收编 + libtty 行规程 + ONLCR）+ `userspace/libtty`（no_std 行规程库）+ `userspace/login`、`userspace/sh`（迁移 /dev/pts/0 标准 fd）；init 看门狗纳入 tty。
> - 待办（P3 起）：多 pty IPC、崩溃恢复、安全回归、降权；P4 看门狗长跑。
>
> **P2 已完成（2026-09-13 本地构建 + 串口直验，`_verify_p2.py`）**：
> - **termios ioctl 生效**：内核 `pty.rs` 增加 60B termios 状态（与 libc crate termios 同构，兼容层零映射）+ winsize + fg_pid；sys_ioctl 新增 TCGETS(0x5401)/TCSETS(0x5402)/TIOCSWINSZ(0x5414)/TIOCGPGRP(0x540F)，TIOCGWINSZ 改读槽位（默认 80x25）；TCSETS 非法 flag 位由内核 sanitize（§8.3 白名单）。
> - **信号字符杀前台 pid**：slave open 时内核记录 fg_pid（login exec sh 后 pid 不变）；tty 进程 Signal 事件 → TIOCGPGRP 取前台 pid → kill（^C→SIGINT、^\\→SIGQUIT；^Z 无作业控制仅回显，P3 引入 fg/bg）。**串口验证：^C 后前台 shell 以 code=130（128+SIGINT）退出，sysmgr 自动重启 login，系统可重新登录**。
> - **raw 模式**：libtty 控制字符可配（cc 来自内核 termios c_cc）；tty 进程每键处理前 TCGETS 同步 ECHO/ICANON/ISIG/cc——tcsetattr 改动立即生效（人类输入频率一次 ioctl 可忽略）。
> - **POSIX 兼容层**：libc crate 的 `tcgetattr`/`tcsetattr` 真实现（ioctl + 60B 同构结构）+ TCGETS/TCSETS/TCSETSW/TCSETSF/TIOCGPGRP/TIOCGWINSZ 常量。
> - 降权（tty 专用 uid）留 P3：v1 单用户全 root，涉及内核 kill 权限模型（会话内可 kill），随 P3 进程组一并做。

| 阶段            | 验证                                                                                 | 判据                                       |
| ------------- | ---------------------------------------------------------------------------------- | ---------------------------------------- |
| P0 内核原语       | ptystress：alloc → fork → 子 slave 读写 → 父 master 环回；压力：master 高速写 16KB 循环；乱序关闭 100 轮 | 字节往返一致、EOF 正确、无死锁、pool\_stats 槽位全回收、吞吐达标 |
| P1 控制台链       | sendkey 注入 100 键 + 长命令输出                                                           | 无丢键、无丢输出、login root/root 成功、shell 可交互    |
| P2 信号 /raw    | ^C /raw 模式 + termios 改参立即生效                                                        | 信号不误发、缓存一致                               |
| P3 多 pty + 恢复 | 2+ pty 并发；kill tty 后现存 pty 继续可用、控制台重建、login 重拉；恶意 open /dev/pts/../x 与越界 N         | 拒绝且不 panic                               |
| P4 稳定回归       | 看门狗含 tty 后 30 分钟长跑 + 全 pty 占满再释放                                                   | kill=0、槽位 0 泄漏                           |

## 10. 里程碑



| 阶段 | 内容                                                | 交付                    |
| -- | ------------------------------------------------- | --------------------- |
| P0 | 内核 pty 原语 + /dev/pts/N 解析 + ptystress（含压力与乱序关闭回归） | 串口 PASS（10/10，2026-09-12） ✅ |
| P1 | tty 进程（控制台 + 行规程 + kbdout 收编）+ login/sh 迁移        | 串口登录全链 PASS（100 键 / ps / 编辑，2026-09-12） ✅ |
| P2 | termios ioctl + 信号字符 + 前台会话 + 降权                  | ^C /raw 可用，非 root 运行  | ✅（2026-09-13：^C 杀前台 code=130 + sysmgr 重启；降权移至 P3） |
| P3 | pty 池 IPC + 多 pty + 崩溃恢复 + 安全回归 + 降权 + 作业控制   | 并发 + kill 自愈 + 恶意访问拒绝 + ^Z/fg/bg | ✅（2026-09-14：kill -9 tty 自愈 T+2.0s；ptytest 17/17） |
| P4 | 看门狗扩展 + 长跑稳定回归                                    | 30 分钟 0 kill 0 泄漏     | ✅（2026-09-14 验证通过） |
| P5 | tty 纳入 devmgr（terminal 类）+ VFS 去 /dev + pty 动态分配    | libc 拦截 /dev/pts/N→372；devmgr 注册 slot=5；Vec 动态扩容 | ✅（2026-09-14 串口直验：登录/崩溃恢复/ptystress PASS） |

## 11. 风险与待决



| # | 风险                                        | 对策                                        |
| - | ----------------------------------------- | ----------------------------------------- |
| 1 | VFS /dev/pts/ 与 service\_fs /dev 转发分支冲突   | vfs\_path 前缀匹配先行，pts 优先                   |
| 2 | tty 读 kbdout 与 login 直读并存期竞态              | 一次性迁移，不留双路径                               |
| 3 | 无进程组 / 会话概念，信号字符只能 kill 单 pid             | v1 kill 前台 pid；P2 引入进程组（kill 面扩 pid→pgid） |
| 4 | canonical 行缓冲在用户态，tty 崩溃丢未提交输入            | 可接受（应急通道语义）；termios 不受影响                  |
| 5 | write (master) 唤醒 slave 读等待者需内核 WaitQueue | 复用调度器 sleep/wake 原语                       |
| 6 | 无流控（master 写满返回阻塞 / 唤醒）                   | v1 阻塞写不丢数据；P2 视需要加终端流控                    |

## 12. 明确不做（当前范围外）



* 多 tty 切换 / 虚拟控制台（内核只认槽位池，无 tty0/tty1 概念）

* GUI 合成服务 / 显示驱动（基线锁定暂缓）

* 终端流控、作业控制完整语义（v1 最小集，P2 增强）

* 网络 pty（SSH 会话）—— 依赖 pty 池接口，未来 Terminal 应用接入

## 13. 运行时字号（OSC 50）

用户态 console（`libsystem::fbconsole`）支持 FormaOS 扩展序列：

```
ESC ] 50 ; scale=N BEL
```

`N=1..4` 时按比例重排字符网格（列/行、cell 尺寸、字体像素同步缩放，
重排后清屏重绘）；`N=0` 恢复 boot 时的初始缩放。该序列由 tty 输出流
解析，任何程序都能用；shell 内建 `fontsize 0|1..4` 只是它的便捷入口。

初始网格尺寸由内核 `fb_info` 按 **framebuffer 实际像素尺寸**和当前 cell
尺寸计算（不再固定 legacy 文本面的 80×24），保证全屏 TUI 能铺满窗口；
UCR 接管后按该网格排版。字号不属于内核职责：内核仍只负责原始字节通道
与帧缓冲，网格/字形全部在用户态 console 内完成。

## 14. 全屏 TUI 鼠标

鼠标上报属于 TUI 基础设施，不在每个程序里重复实现：

- 共用 `userspace/libs/textkit`：进入 alternate screen 时发送
  `?1003h`（含悬停移动）+ `?1006h`，退出时发送 `?1003l` + `?1006l`。
- console 在鼠标上报模式下把点击/拖动/移动编码为 SGR
  `ESC [ < b ; x ; y M|m` 写回 pty 输入侧；textkit 统一解析为
  `Key::Mouse` / `MouseKind::{Press,Release,Drag,Move}`（0 基单元格坐标）。
- `textkit::widgets::StatusBar` 给底栏按钮提供命中区域，`App::event`
  把点击映射为对应 `Key`；列表行点击由 `App` 映射为 `UiEvent::Row`
  或 `UiEvent::Open`（再次点击/双击）。
- 未开启上报时，鼠标仍归 console 的选区/复制使用。