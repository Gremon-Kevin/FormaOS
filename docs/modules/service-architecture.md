# 服务与设备管理架构（SSM / DSM / tty）

> 设计定稿：2026-09-11。本文是用户态服务模型、设备驱动模型与 tty 子系统的
> 唯一权威基线。改动服务管理、驱动架构、tty/pty 前先读本文。
>
> **v3 修订（2026-12-02）**：GUI 成为系统默认主交互。正常态主链改为
> `显示端口 → compd → sessiond（登录/会话）→ 桌面`；
> tty 退为维护控制台。图形栈细节见 `gui-design.md`，本文只保留服务模型层面的结论。
>
> **v3.2 补齐（2026-12-02）**：① 锁屏位下沉内核（`SYS_SESSION_LOCK`），compd 只读，
> compd 重启默认锁定；② 维护通道增第二入口——**恢复模式**（无串口设备），
> 内核最小显示 + 内置终端 + 本地认证；③ compd 重启后是**重连**不是恢复。
>
> **v4.2 修订（2026-12-03）**：桥的进程模型定为**每用户一个实例**（不是每客户端一个）；
> 兼容层加第三等公民 **X11**，用 **Xwayland 叠在 `wlbridge` 上**（不自研 X server）；
> 并立下「**原生第一**」原则——兼容侧的诉求不得反向修改 `wire` 语义。
> 详见 `gui-design.md v4.2` §1.5 / §3.4 / §11.6。
>
> **兼容层搁置（2026-12-06）**：`wlbridge` 与 `Xwayland` **不排期、不接入启动链**；
> 服务表里两行保留为「恢复项」，当前 GUI 会话只到 compd / sessiond / Workbench + 原生应用。
> 详见 `gui-design.md` §17。
>
> **v4.1 修订（2026-12-03）**：系统图形协议改为原生 port `wire`，`compd` **不再内建
> Wayland**；对外兼容由独立进程 `wlbridge` 承担（Wayland 程序经桥转译成 `wire`，
> 原生应用经 port 直连）。主链变为：
> `显示端口 → compd → sessiond → 登录 → 用户会话 →（拉起 wlbridge）→ 应用`。
> 桥崩只断 Wayland 侧，原生应用不受影响。详见 `gui-design.md v4.2` §1 / §3 / §6.1。

## 1. 决策基线

| 项 | 决策 |
|---|---|
| 设备发现与生命周期 | **DSM**（Device Service Manager，可执行名 `devmgr`）：枚举设备、管理设备生命周期 |
| 用户态服务管理 | **SSM**（System Service Manager，可执行名 sysmgr）：统一管理所有用户态服务的生命周期、依赖关系、故障恢复 |
| 驱动形态 | **纯驱动**：只做硬件寄存器操作与 DMA 管理，**不嵌入任何业务逻辑** |
| 业务逻辑 | 独立服务进程（合成/混音等），通过**共享内存零拷贝**与驱动交互 |
| 多机型适配 | **HAL 层**隔离硬件差异，上层服务与具体硬件完全解耦 |
| tty | **内核原语下沉 + 用户态行规程库**；不做多 tty 切换，仅需**多 pty** |
| 看门狗 | **不做独立服务**，在 **init（PID 1）引入看门狗** |
| POSIX | 实现可不同于 POSIX，但**必须提供 POSIX 兼容层** |
| 虚拟内存 | **引入动态虚拟内存**（运行时 VMA 管理）；物理回收采用**内核压缩池**（不活跃页压缩驻留内存，无磁盘 swap，回收/换入全在内存内完成） |
| GUI | **默认主交互（v4.2）**：`compd`（`wire` 图形服务：显示 / 合成 / 输入 / 窗口策略）+ `sessiond`（登录/锁屏/会话）+ **`Workbench`（桌面环境，`role=panel` 的原生 `wire` 客户端）** + 内核显示端口。**锁屏位在内核**，compd 重启默认锁定。tty 退为维护控制台，无串口设备走恢复模式。`wlbridge`（Wayland 兼容桥，每用户一个）与 `Xwayland`（X11 兼容，叠在桥上，W5）**自 2026-12-06 起搁置**，见 `gui-design.md` §17。细节见 `gui-design.md v4.2` |

## 2. 组件定义

### SSM（系统服务管理器）

- 由 init（PID 1）承担。统一管理所有用户态服务的：
  - 生命周期：启动、停止、重启、退出回收
  - 依赖关系：按依赖图拓扑排序启动
  - 故障恢复：服务异常退出时按策略重启
- 服务描述：名称、可执行路径、依赖列表、重启策略、优先级、内存策略。
- 启动顺序（当前范围）：
  1. 字符设备驱动服务（串口/键盘）
  2. tty 进程（依赖 1）
  3. 登录管理器 / 交互入口（login）
  - 正常态（GUI 主链）：显示端口 → compd → sessiond → 登录界面 / 桌面
  - 维护模式（仅 GUI 不可用，有串口）：devmgr → tty → login（串口）
  - 恢复模式（仅 GUI 不可用，无串口）：内核最小显示 + 内置终端（不拉起 tty/compd）

### DSM（设备服务管理器）

- 设备发现与生命周期：设备上线/下线、驱动绑定、设备重置。
- 关键语义：**驱动服务重启 = 设备重置**。驱动是纯寄存器/DMA 操作，
  进程崩溃后设备状态是脏的；SSM 拉起驱动服务时必须通知 DSM 重新枚举并重置设备。
- 当前内核态驱动（ahci/keyboard/time/virtio_gpu）逐步迁移为用户态驱动服务；
  迁移前 DSM 只管理用户态可枚举设备。

### 驱动服务

- 只做：硬件寄存器操作、DMA 管理、中断到事件的上报。
- 不做：合成、混音、行规程、业务策略。
- 与业务服务之间通过共享内存零拷贝（帧池 / 环形缓冲）交互。

### HAL

- 驱动服务内部适配层，隔离具体硬件差异（寄存器布局、DMA 描述符格式）。
- 上层服务只见统一接口，与具体机型/芯片解耦。

### tty 进程（全局唯一）

- **不允许多 tty 实例**；只提供多 pty（master/slave 池）。
- 内部组成：
  - **维护控制台**：维护模式的串口通道；正常态不占屏（显示归 compd）。
    无串口设备的维护由**恢复模式**承担（内核最小显示 + 内置终端，不经 tty 行规程）。
  - **pty 池**：终端模拟器按需申请（SSH session、tmux/screen）。
  - **行规程（内嵌）**：回显、信号字符、行缓冲、UTF-8。不需要外部库。
  - **环形缓冲区**：控制台读写缓冲 + pty 主从缓冲。
- 交互模型：
  - Terminal 应用 → IPC → tty 进程：申请 pty → 返回 `master_fd` + `slave_path=/dev/pts/N`
  - Terminal 应用 fork 子进程 → 子进程打开 slave 端 exec `/bin/sh` → 父进程从 master 端读写并渲染
- SSM 对 tty 的策略：
  - 崩溃恢复：立即重启
  - 优先级：中等（低于 compd，高于普通应用）
  - 内存：锁定工作集，不换出

### init 看门狗

- 不独立成服务，内嵌于 init（PID 1）。
- 监测**内核提供的调度统计/运行时间**（线程是否推进），不依赖服务端自报心跳
  （服务僵死时自报心跳不可信）。检测到无响应 → 交 SSM 按策略重启。

## 3. 架构分层

```text
应用层            原生应用（wire 直连，一等） │ （搁置）Wayland 应用经 wlbridge │ （搁置）X11 应用经 Xwayland→桥 │ sessiond（登录/会话）│ 音频混音服务*
                 （业务逻辑独立进程；兼容程序零改动运行；* 为后续阶段）
                      │ IPC/共享内存（零拷贝）
服务层            tty 进程（全局唯一：pty 池 + 行规程 + 环形缓冲；维护模式串口控制台）
                 （搁置）wlbridge（每用户一个）│ （搁置）Xwayland（按需，W5）
                      │
驱动服务层        字符设备驱动（UART/串口/键盘）│ 显示端口（内核）│ 音频驱动*
                 （纯寄存器/DMA；DSM 管理生命周期；HAL 隔离硬件）
                      │
微内核            IPC │ 调度 │ 动态虚拟内存 │ VFS │ tty 内核原语 │ POSIX 兼容层

横切机制          SSM（生命周期/依赖/恢复）│ DSM（设备发现）│ init 看门狗
```

## 4. 关键衔接点（落地前必须钉死）

1. **维护通道保底链**（v3）：正常态显示归 compd；compd 连续失败时 init 切维护通道——
   有串口则 reclaim 显示并恢复文本 console + 串口登录；**无串口则进恢复模式**
   （内核最小显示路径 + 内置终端 + 本地认证，`gui-design.md` §4.4）。内核始终保留一条
   不依赖任何服务、直接写 framebuffer 的 panic/boot 兜底路径。tty 只在维护模式出现，
   不是正常态控制台。
2. **驱动重启语义 = 设备重置**：见 DSM 节。SSM/DSM 接口需显式定义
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
5. **POSIX 兼容层位置**：用户态（userspace/libc），内核保持自定义 ABI
   （syscall 编号、ptrace 语义自定）；libc 负责翻译成 POSIX 表面。

## 5. 当前阶段范围（GUI 已开工，见 gui-design.md v3）

| 服务 | 状态 | 说明 |
|---|---|---|
| SSM（init） | 已定 | 服务表 / 依赖 / 重启策略；看门狗 |
| tty 进程 | 保留 | pty 池 + 行规程；维护模式串口控制台，不再是主入口 |
| 字符设备驱动 | 已定 | 串口 / 键盘（kbdout） |
| POSIX 兼容层、动态虚拟内存 | 已定 | |
| `wire` + `compd` | v4.1 新定 | 原生图形协议（port + cap）+ 显示 / 合成 / 输入 / 窗口策略 |
| `desktop`（Workbench） | M4 落地 | GUI 会话宿主：wire 上屏、seat 键盘行编辑、`run <app>` 走 pipe；**不经过 tty/pty**；仅 BootTarget GUI 启动 |
| `wlbridge` | v4.1 新定（v4.2 改）；**2026-12-06 搁置** | Wayland 兼容桥：唯一说 Wayland 的进程，逐客户端翻译成 `wire`；非 root、**每用户一个实例**；崩了只断 Wayland 侧。当前不排期、不进启动链 |
| `Xwayland` | v4.2 新定；**2026-12-06 搁置** | X11 兼容：作为 `wlbridge` 的 Wayland 客户端运行，X 程序连它的 X socket；懒启动、随桥回收；GLX 依赖 Zink，只保 2D/文本，属 W5。当前不启动 |
| `sessiond` | v3 新定 | 图形登录 / 锁屏 / 会话；**锁屏位写内核，自己不留状态** |
| 显示端口（内核） | v3 新定 | mode set / scanout / fence / vblank |
| 音频混音、媒体栈 | 后续 | 创作能力的依赖项 |

正常态主交互是 `compd + sessiond`（图形登录 / 桌面）。tty 只在维护模式（串口）出现，
但仍提供 pty 池供 `term` 等终端应用使用。无串口设备的维护走恢复模式（§4 第 1 条）。
compd 异常重启后为**重连**（客户端重建 surface、窗口重绘），不是状态恢复。

**组件语言边界**：第一方（内核、`compd`、`sessiond`、`wlbridge`、`tty`、`libwire`）一律 Rust；
上游 C/C++ 只作叶子依赖并经 `forma-ffi` 隔离。`wlbridge` 内的 Wayland 协议层用 `wayland-rs`
（Rust），不引入 `libwayland`（C）。完整裁决表与审计规则见 `docs/modules/language-policy.md`。

## 附：M1 上屏落地记录（2026-12-03）

**显示归属与抢占**（`SYS_FB_TAKEOVER` arg0）

`fb_takeover` 原本只做 CAS，唯一成功者独占画面；而 `tty` 的 `fbconsole` 是**懒接管**，
一开机就持有显示，导致后起的 `compd` 只能拿到 `-16 EBUSY`，第一块像素永远上不了屏。

现在的语义：

- `SYS_FB_TAKEOVER(0)`：原语义，不抢占，他人持有即 `-16`。
- `SYS_FB_TAKEOVER(1)`：**抢占**。先把旧属主从 `TAKEOVER_OWNER` 释放，再抢一次；
  失败（有人同时抢）如实返回 `-16`。会话合成器 `compd` 首次 `COMMIT` 走这条。
- `SYS_FB_BLIT` 增归属检查：属主非 0 且非调用者 → `-16`。被抢占的文本渲染器
  之后的 blit 全部被挡（只退化到串口输出），不会覆画合成器的像素。
- 被抢占方**不收到通知**（无 `SYS_PORT_PEER` 可投递）；这是 M1 的已知粗糙点。

**M1 验收**（`node build.js test wirepaint`，PASS）

客户端 `SYS_SHM_CREATE` → 填 `0x00FF00FF` → `BUFFER_CREATE_SHM(cap)` → `SURFACE_CREATE`
→ `ATTACH` → `COMMIT` → `compd` 抢占接管 + `fb_blit(600,500,64,64)` → `EV_FRAME_DONE`；
QEMU `screendump` 出 P6 PPM，校验 (616,516) 为洋红，实测 64×64=4096 像素全中。
`EV_FRAME_DONE` 载荷暂带 `{object, takeover_rc, blit_rc}` 作为 M1 期诊断字段。

### 三模式落地（同日补）

loader 早就有 GUI/TTY/VGA 三个启动目标（`config.toml [boot] default` 或 F12），
但 `BootTarget` 是 loader 私有枚举、**从不进 BootInfo**，内核与用户态都读不到，
于是"GUI 模式"下 tty 的 fbconsole 照样懒接管 framebuffer——这正是 compd 早前
拿到 `-16 EBUSY` 的由来。现在打通：

- loader 把目标写进 `BootInfo.loader_flags` bit4..5（`BOOT_TARGET_SHIFT=4`）。
- 内核 `vga::boot_target()` 在 `enable_framebuffer` 时记录，经 `SYS_FB_INFO`
  flags bit1..2 发布给用户态。
- 归属分工：GUI = compd（fbconsole 不接管）；TTY = fbconsole（compd 不碰 fb，
  `COMMIT` 回 `ENOTSUP`）；VGA = 内核 console（两者都不接管）。
  抢占（`SYS_FB_TAKEOVER(1)`）只作 GUI 模式的安全网，正常路径不再需要。
- 测试侧：`new Vm({ target: 'gui' | 'tty' | 'vga' })` 生成独立 ESP 副本 +
  `config.toml`；默认 `tty`（保持文本用例的 framebuffer 断言），wirepaint 用 `gui`。

### SYS_PORT_PEER（778）：多客户端按发送者路由（M2 前置）

`svc:ui` 是**共享端口**——所有客户端连同一个 port cap，服务端从自己那份端口
recv 到的消息不带客户端身份。M1 期 compd 只能把回复投给"最近 HELLO 的客户端"，
两个客户端同时说话就会串话。

落地方式：内核在 `sys_port_send`/`sys_port_send_ex` 入队时写入
`PortMessage.sender = current_pid()`（客户端伪造不了），`Port.last_sender` 在每条
出队路径（`port_dequeue` / `port_dequeue_with_caps` / `port_stream_read`）跟着更新；
`SYS_PORT_PEER(fd, out_ptr)` 需 `CapObject::PortRecv` + `CAP_READ`，读回这条消息的
发送者 pid（`0 成功`、`-ESRCH` 端口无消息、`-EBADF` 非 recv 端口）。

compd 侧：收到一条消息后立刻 `port_peer`，用它去 `clients` 里找 `events` 端口，
对象表分派、`GET_VERSION`、`SYNC`、未知 op 全部投给这条消息的发送者；`HELLO`
记录 `Client{id, pid, events}`，`GOODBYE` 按 pid 定位。

验收：`wirepair` 用例 fork 两个进程同时连 `svc:ui`、各跑 16 轮 `SYNC`（payload 是
自己的 tag），任何一条回显成对方 tag 记 mismatch。`node build.js test wirepair
wirecompd wirepaint` 三项全 PASS（12739 / 14323 / 13391 ms）。

已知边界：`port_peer` 返回 `ESRCH`（客户端还没 HELLO）时 compd 不回复该消息，
不做兜底广播；内核内部合成的消息 `sender: 0`（无发送者语义）。

### M2 第一段：真正的合成（z 序 + 矩形 damage，2026-12-03）

M1 的 COMMIT 是"把客户端 buffer 直接拷到 framebuffer"，这只能验证通路：
两个窗口一重叠就由**提交顺序**决定谁在上面，旧窗口重绘会直接糊到新窗口上。

现在 compd 里有一层最小的合成器：

- `Surface` 在 `SURFACE_CREATE` 时拿到递增 `z`，之后**不随 COMMIT 顺序变化**。
- 每次 COMMIT 的 damage 就是该 surface 矩形（裁剪到屏幕）；`present()`
  在这块矩形里先铺桌面底色 `0x202028`，再按 z 升序叠所有相交 surface，
  打包成连续内存后一次 `fb_blit`。合成代价 ∝ 窗口面积，不是整屏。
- 首次接管显示时把整屏按 64 行分带铺一遍桌面底色（一次铺满要 8MB 打包
  缓冲，用户态堆只有 16MB，所以分带；同时也是真机上"清掉开机画面残影"）。
- 屏幕尺寸**懒初始化**：compd 启动时 `SYS_FB_INFO` 可能还是 -1（内核
  `enable_framebuffer` 尚未执行），第一次真要合成时再读，读不到就退回 M1 的
  直拷 blit（`EV_FRAME_DONE` 的诊断位能看出来）。

排障记录（两处都是真 bug，不是配置问题）：

1. **damage 行偏移**：pack 的行是相对 damage 顶部，绘制时漏了 `(iy - y)`
   这一项，下层窗口的内容会整体上移、画到 damage 外面——表现为"z 序看着对、
   像素全错"（重叠区还是底层的颜色）。
2. **懒初始化**：`Objects::new()` 里一次性读 `fb_info` 会在启动早期拿到 -1，
   此后永远走直拷路径，z 序完全不生效。

验收（新增 `wirezorder`）：A（洋红 400,300,200×200）先上，B（绿 500,400,
200×200）后上，然后 **A 再提交一次**。抓屏逐点断言：A 独占区洋红、重叠区
100×100 仍是绿、B 独占区绿、桌面 (720,340) 是 (32,32,40)。
`node build.js test wirecompd wirepaint wirepair wirezorder` 四项全 PASS
（18422 / 16115 / 15328 / 14444 ms）。

对象表**按 owner（客户端 pid）分命名空间**：`svc:ui` 是共享端口，各客户端都
从 `object=1` 开始编号，`Buffer`/`Surface` 都带 owner、查找一律按 `(owner, id)`，
所以 `wirezorder` 现在让两个进程用**完全相同**的 id（buf 1 / surf 2）也不会
互相顶掉——这本身就是它的一条断言。

已知边界：没有 alpha 混合、scale/transform、阴影与窗口装饰；`SURFACE_DAMAGE`
仍不收（damage 取整块 surface）；`window::MOVE_REQUEST` 只登记不挪位；没有
指针与输入分发（M3）。

### M2 第二段：`SURFACE_DAMAGE` 子矩形（同日补）

`0x0103 SURFACE_DAMAGE` 载荷 = **相对 surface 左上**的 `x,y,w,h`，可在一帧内报多块，
compd 取并集；`COMMIT` 只重合成这一块（有 DAMAGE 用并集，没有就整块），交付后立即
清空，不跨帧粘连。

`EV_FRAME_DONE` 的诊断载荷顺带从 12 字节扩到 20：`{object, takeover_rc, blit_rc,
presented_w, presented_h}`。这样"这帧到底呈现了多大"能在串口里直接看到，否则
damage 生效与否只能靠抓屏猜。老客户端读前 12 字节仍然可用（wirepaint/wirezorder 未改）。

验收（新增 `wiredamage`）：200×200 窗口先整块提交；再把相对 (40,40)-(100,100) 的
60×60 子矩形改绿并报 DAMAGE，断言 `presented=60x60` 且屏幕上方 440..500 / 340..400
是绿、子矩形外仍是洋红；第 3 帧不报 DAMAGE，断言呈现尺寸回到整块（damage 不粘帧）。
`node build.js test wiredamage wirezorder wirepaint` 三项全 PASS（15216 / 13625 / 14394 ms）。

### M2 收官：`window::MOVE_REQUEST` 真的挪窗口

`0x0204 MOVE_REQUEST` 载荷 = 窗口**新原点** `x,y`（绝对屏幕坐标）。compd 做三件事：
把该 owner 名下所有 surface 的 `(x,y)` 平移同样的位移、把窗口记录的几何一起改、
然后整屏重合成（窗口移动必然跨多块，damage 合并没意义），最后回
`EV_CONFIGURE(x,y,w,h)`；没有窗口时回 `EV_ERROR(ENOENT)`。

验收（新增 `wiremove`）：surface(400,300,200×200) 洋红提交上屏 → `WINDOW_CREATE`
同几何 → `MOVE_REQUEST(800,500)`。抓屏断言新位置 (810,510)/(900,600) 是洋红、
旧位置 (450,350) 回到桌面 (32,32,40)，且客户端收到的 `EV_CONFIGURE` 原点是 (800,500)。
`node build.js test wiremove` PASS（14496 ms）。

### M3：输入面（seat / 焦点 / 软件指针）

**动因**：seat 和 tty 不能抢同一队列。侦察结论——

- `usbmouse`（内核 `platform/hidmouse.rs` 写的 8B 定长环：按钮位 / X LE16 /
  Y LE16 / 滚轮，X,Y ∈ 0..0x7FFF）是**指针**的唯一数据面，compd 直接
  `devmgr_lookup` + `devmgr_attach` 消费，屏幕映射 `x = ax*sw/0x7FFF`；
- `kbdout` 环是**已解码的 UTF-8 字节**（tty 行规程专用），丢掉了键位语义，
  seat 不能复用。因此在 `kbdout::feed()` 解码**之前**多写一条原始 Set-1
  scancode 小环（`SCAN_CAP=256`，无锁原子头尾，满则丢新留旧），
  暴露 `SYS_INPUT_SCAN_POP = 760`：返回 `scancode | pressed<<8`，空队列 `-EAGAIN`。
  两条队列**互不消费**，GUI 会话与文本控制台可以同时活着。

**单读者约束（踩到的坑）**：`console` 服务启动时也会 attach `usbmouse`，即使
`/State/mouse.disabled` 存在也会"排空丢弃"——排空就推进 head，报表全被吃掉。
修法是 console 先读 `SYS_FB_INFO` flags bit1..2（0=GUI/1=TTY/2=VGA）：
GUI 模式下**不 attach**，指针归 compd；TTY/VGA 模式保持原行为。
compd 自己也对 attach 做了懒重试（服务比 usbdrv 早启动时 `devmgr_lookup` 会失败）。

**协议**：`seat::GET_POINTER(0x0403)` / `GET_KEYBOARD(0x0402)` 带
`HAS_CAP` 把自己的 event port 交给 compd，**没有应答**（登记即生效）。
事件：`EV_POINTER_ENTER/LEAVE`（载荷局部 `x,y`）、`EV_POINTER_MOTION`（同上）、
`EV_POINTER_BUTTON`（`{button,pressed,lx,ly}`，bit0/1/2 → 1/2/3）、
`EV_KEYBOARD_KEY`（`{scancode,pressed,modifiers}`，modifiers bit0=shift /
bit1=ctrl / bit2=alt）。`libwire::Channel` 为此加了 `events_cap()` 访问器。

**主循环**：`SYS_PORT_RECV_TIMEOUT(775)` 4ms 超时——不空转、又保证跟手；
每轮无条件轮询鼠标环与 760（仅在 `objects.size()>0`，即已有 surface 上屏时）。

**焦点策略（M3 最小版）**：指针按下时把焦点给指针命中的**最上层 surface 的
owner**；键盘事件只投给焦点客户端，无焦点直接丢。`0xE0/0xE1` 扩展前缀
（方向键/右 Ctrl）暂跳过——M3 只认主键区。

**软件指针**：12×12 精灵（0 透明 / 1 黑 / 2 白），`cursor_move` 先把旧位置
12×12 重合成干净（摘掉指针）再画新位置，两次都只 blit 12×12，代价与窗口无关。

验收（新增 `wireinput`）：320×240 青窗口 @400,300 → 注册 pointer/keyboard →
QMP 移指针进窗口（`ENTER` 局部 (99,100)）→ 再移一次（`MOTION`）→ 左键按下/抬起
（`BUTTON b=1 pressed=1/0`，按下同时拿到焦点）→ HID `a`（`KEY sc=0x1e down=1`）→
打印 `WIRE INPUT: PASS`。用例再抓屏，在指针 16×16 邻域内找到黑/白像素
证明软件指针真的合成上屏。`wireinput` PASS（16744 ms）。

已知边界：没有 touch、没有 axis/滚轮投递、没有键盘重复与 IME；焦点是
"owner 粒度"而非窗口粒度（一个客户端一窗口）；不抢键盘时 tty 仍拿得到
UTF-8 环，但 scancode 环只有 compd 读，键盘**不与** tty 共享。

### M4：GUI 会话自立（`desktop` / Workbench）

**动因**：M1–M3 的 GUI 应用全部由 `console → tty → login(pts/0) → compd`
这条链里的 pty shell 敲命令拉起，stdout 也回 pty。也就是说图形会话**寄生在
文本控制台上**——这与"原生图形栈"的定位矛盾：GUI 目标下既不需要 pty，也不该
让一个行规程决定桌面能不能起来。

**会话分流（sysmgr，数据驱动，不认名字）**：`service.conf` 新增尾缀关键字
`target any|gui|tty`（写在既有 `- - -` 占位之后，与 `uid/gid/after/enabled/
order` 同一关键字区）。sysmgr 在 `load_services` 之后读 `SYS_FB_INFO` flags
bit1..2 得到 BootTarget（0=GUI / 1=TTY / 2=VGA），不匹配的服务
`enabled=false`，交给既有 `boot_order` 归入 disabled 并打印：
GUI 目标不起 `console`/`tty`/`login`，TTY 目标不起 `desktop`；VGA 目标只有内核
console，两者都不起。

**`desktop` 做什么**（`userspace/services/desktop`，不自称 shell）：

- **显示**：连 `svc:ui`，`BUFFER_CREATE_SHM(cap)` + `SURFACE_CREATE(448,220,
  1024×640)` + `WINDOW_CREATE`，自己维护帧内容，改动后整帧 `COMMIT`；不碰
  `fb_takeover/fb_blit`，显示归属仍是 compd。
- **输入**：`seat::GET_KEYBOARD` 把自己的 event port 交给 compd。为了让服务
  一启动就能收键（用例也没法先点窗口），compd 在 `GET_KEYBOARD` 登记且
  `seat.focus.is_none()` 时直接把焦点给该客户端。desktop 收原始 Set-1
  scancode，自带主键区 + shift 变体的字符表，做行编辑（Backspace、Esc 清行、
  Tab 唯一前缀补全）。
- **起应用**：`run <name> [args]` → `/Apps/system/tests/<name>` →
  `/Apps/system/<name>` → 绝对路径（`access(X_OK)`）→ `pipe()` + `fork()`，
  子进程 `dup2(fd,1/2)` 后 `execve`；父进程关写端，主循环 `poll(fd, POLLIN, 0)`
  读字节，`waitpid(-1, WNOHANG)` 回收并打印 `[name exited N]`。
- **输出双写**：子进程字节一边进本地行缓冲（桌面窗口文本区渲染），一边
  `console_write_kernel` 镜像到内核 console。GUI 目标没有 pty，这条镜像就是
  应用输出唯一的文本通路，也是测试断言的通路。
- **渲染**：全部走 libsystem 的 `fb` 模块（不是 `font8x16`，也不是第二套实现）：
  `fb_set_font_px(16)` + `fb_target_attach(surface 像素缓冲)` 把窗口变成进程级
  渲染目标，`fb_target_clear` 清底、`fb_fill_rect` 画标题栏/分隔线、`fb_text_draw`
  按基线出字、`fb_text_measure` 算标题右侧 tag 的 x。30 px 标题栏
  （`Workbench` + `wire · compd`）、正文行高 `font_px()+4`、`>` 提示符 + 2 px 光标。
  依赖方式是 `libsystem-sys`（`rlib` + `#[link]` extern，运行时由 dynlinker 解析
  `libsystem.so`）：libsystem 本体是 `cdylib`（自带 panic_handler/global_allocator），
  直接当 `rlib` 会重复 lang item，这正是不加第二套文本栈、又必须用 libsystem 的解法。

**测试通路的变化（重要）**：GUI 目标没有 tty/login 后 `waitPrompt` 失效。
`testlib` 新增两件东西：

- `vm.runInDesktop(cmd)`：先等串口 `WORKBENCH READY`，再临时切
  `inputMode='hid'` 逐字符 `send-key` + `ret`（命令走 QMP → usb-kbd →
  内核 760 → compd seat → desktop，全程不经过串口输入）；
- `waitText(vm, needle, {timeout})`：等串口里出现应用自己的 PASS 标记
  （desktop 镜像），取代 shell 提示符。

`Vm.start()` 在 `target==='gui'` 时也改成等 `WORKBENCH READY`——否则它会一直
等 `FormaOS login:`，60 s 后判"登录失败"。7 个既有用例只改了"怎么把命令送
进去 + 等什么标记"，wire 语义与断言的像素都没动；`wiretest`/`wirecompd`
留在 TTY 目标，作为分流另一侧的回归。

验收（新增 `workbench`）：GUI 目标启动 → 串口 `WORKBENCH READY`、无
`login:` → 抓屏断言标题栏 (27,27,34)、正文底 (16,16,20)、首行文字亮像素 ≥5 →
HID 打 `run wirepaint` → 串口出现 `WIRE PAINT: PASS`（pipe 输出被镜像）→
再抓屏断言 (616,516) 为洋红（应用 surface 叠在桌面之上）。
`node build.js test wiretest wirecompd wirepaint wirepair wirezorder wiredamage
wiremove wireinput workbench` 全部 PASS。

已知边界：desktop 只有一条会话、一个窗口、一个前台子进程组（并发 `run` 的
输出会交错）；没有滚动back、没有 SIGINT 转发（Ctrl-C 未映射）、没有作业控制；
每次按键整帧 2 600 KB `COMMIT`，TCG 下跟手程度尚未量化；`run` 不设超时，
挂死的应用要等它自己退出才会打印 `[exited]`。

