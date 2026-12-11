# GUI 架构设计 v4.2：原生 `wire` 优先 / Wayland 与 X11 兼容在外围

> 版本：2026-12-03（v4.2）；2026-12-06 追加「兼容层搁置」拍板（§17），版本号不变。
> 取代 v4.1、v4.0、v3.2，以及更早的 v1/v2/v3/v3.1。
> 本文是 FormaOS 图形栈的唯一权威基线。前置：`service-architecture.md`、`dsm-design.md`、
> `text-ui-design.md`、`tty-design.md`。
>
> **三条拍板（2026-12-03，用户）**
> 0. **桌面环境命名为 `Workbench`**：启动链里 `role=panel` 的桌面 shell 就是它（§6.1）。
> 1. **系统内部协议只用原生 port `wire`（Forma Wire）**，不把 Wayland 当系统协议。
>    *命名注*：协议叫 **Wire**，代码/ABI 里的 token 写作 `wire`；它**不叫** `fui`——`ObjectUI`
>    已占用 GUI 库的命名空间（Qt 式控件库，与本协议无关）。Wire 是「合成器 ↔ 客户端」的总线，
>    `libwire` 是它的 Rust 客户端绑定；为免混淆，文中 Wayland/X11 的传输一律称 socket，
>    「wire」只指本协议。
> 2. **必须兼容 Wayland 与 X11 程序**——不做「只跑自研应用」的封闭栈。
>    （**2026-12-06 起改为「恢复项」，见下方追加拍板与 §17**；原话保留以便追溯）
> 3. **原生程序第一，兼容第二**：兼容层是保底能力，不是产品上限（§1.5 五条硬规则）。
>
> **2026-12-06 追加拍板：兼容层暂时搁置**
> Wayland（`wlbridge`，W 线 W0–W4）与 X11（Xwayland，W5）**自今日起搁置**：不排期、不占人力、
> 不接入启动链。**设计留档不删**，影响面与恢复条件见 **§17**。连带：B2.5 生态门禁随 W 线冻结
> （B4 已完成，不再受它阻塞）、V 线 WSI 不再假设桥、内核兼容面 ABI（765–767）缓上、
> **A0 的硬前置收缩为「port IPC + 778」**。
> 拍板 #2「必须兼容」由此降为「**恢复项**」——恢复前系统是原生单栈。
>
> 三层结构（**搁置期只保留第一层**，后两层留档待恢复）：
> ```text
> 原生应用   ──wire(port+cap)──────────────────────────▶ compd ──▶ 显示端口
> Wayland 程序 ──Wayland socket(unix+fd)──▶ wlbridge ──wire(port+cap)──▶ compd
> X11 程序   ──X11 socket(unix+fd)──▶ Xwayland ──Wayland socket──▶ wlbridge ──wire──▶ compd
> ```
> **规范借给内核，协议兼容留给外来者**：compd 不认识 Wayland，也不认识 X11。
>
> **v4.2 相对 v4.1 的三处改动**
> 1. **桥的进程模型定案**：**每用户一个实例**（不再作为未决项）。
> 2. **写入「原生第一」的五条硬规则**：特性、性能、调度、人力、失败隔离全部以原生为准（§1.5）。
> 3. **X11 兼容**：不新写 X server，走 **Xwayland 叠在 `wlbridge` 上**；
>    X11 是第三等公民，性能与适用范围有明确上限（§11.6）。

---

## 0. v4.2 结论（兼容层自 2026-12-06 搁置，见 §17）

| 项 | 决策 |
|---|---|
| 优先级 | **原生第一，兼容第二**；兼容层不得反向修改 `wire` 语义（§1.5）。**搁置期：只做原生** |
| 系统协议 | **`wire`**（port + cap），唯一内部协议，compd 只认它 |
| Wayland 兼容 | **`wlbridge`**：Wayland server 一侧的协议实现，逐客户端翻译成 `wire`。**2026-12-06 起搁置（§17）** |
| 桥进程模型 | **每用户一个实例**（2026-12-03 定案）；同用户多客户端共享一个桥。搁置期不实施，恢复时沿用 |
| X11 兼容 | **Xwayland 叠在 `wlbridge` 上**（不新写 X server）；第三等公民。**2026-12-06 起搁置（W5 不启动）** |
| 兼容程序 | **首版不承诺**：交付面只有原生 `wire` 程序；Wayland/X11 是恢复项（§17） |
| 传输 | 内部：`SYS_PORT_*`（消息 ≤4096B、≤8 cap）；兼容侧 AF_UNIX + SCM_RIGHTS **随桥搁置** |
| fd | 只存在于桥/Xwayland 与客户端之间；**类型白名单**（shm/memfd），其余拒绝。搁置期系统内无 fd 收口点，原生路径仍全程无 fd |
| 缓冲区 | 原生：`ShmRegion`/`gbuf` cap；兼容半边（fd → 内核映射成同一批 cap）随桥搁置 |
| 窗口语义 | `wire/window`（toplevel/popup/panel/lock/menu/tooltip/notification）；xdg-shell 状态机随桥搁置 |
| 会话 | `sessiond` 独立进程、`svc:session`；锁屏位在内核 763（`ext-session-lock` 转译随桥搁置） |
| 失败隔离 | **原生程序不受影响**（搁置期即全部）；桥/Xwayland 的隔离规则恢复时生效 |
| WSI | **待重定**：桥搁置后 `VK_KHR_wayland_surface` 无对端；V 线恢复时改走 `VK_KHR_forma_surface` 或离屏 + `FB_BLIT`（§17.3） |
| 硬前置 | port IPC（已有）+ `SYS_PORT_PEER`(778)；AF_UNIX / SCM_RIGHTS 白名单归 W 线，**不再阻塞 A0** |

**一句话**：系统只说一种语言（`wire`），门口有两个翻译（`wlbridge` 与 `Xwayland`）——
翻译器是外来程序的唯一入口，也是 fd 与权限的唯一收口点；**翻译得再好也不如原生**。

> **2026-12-06 起**：门口的两个翻译暂时关停，系统只对原生 `wire` 程序开门。
> 恢复兼容时，这一句与下面四条边界**仍是评审依据**（搁置期不生效）。

**四句边界（恢复兼容时必须逐条满足；搁置期不生效）**
1. **`wlbridge` 不是第二个 compositor**：没有窗口策略、没有 scanout、不持有 buffer 所有权；
   摆放与合成权仍在 compd。
2. **fd 只活在桥的边界**：内核白名单只放 shm/memfd；`File` 等按进程私有的 fd 一律 `EPERM`，
   不做裸透传。桥崩了，Wayland 程序全断，**原生程序不受影响**。
3. **X11 是三层翻译**（X11 → Wayland → wire → 显示），性能与功能上限最低；
   创作软件不承诺 X11 路径（§11.6）。
4. **重连不是恢复**：compd 重启后原生客户端 `EPIPE` 重连；Wayland 客户端看到的是
   「socket 断开」，重新连桥（与「compositor 崩了」同一种体验）。

---

## 1. 为什么这样分层

### 1.1 三个约束，一个解

> 2026-12-06：第三个约束「外来程序必须能跑」**降为恢复项**（§17）。下表保留为恢复兼容时的论证；
> 搁置期实际只解前两个约束——协议主权与 fd 收口（原生路径本来就无 fd）。

| 约束 | 若只用 Wayland | 若彻底去 Wayland | 本文的做法（v4.2） |
|---|---|---|---|
| 我们要自己掌控协议与窗口语义 | 被 `xdg-shell` 锁死 | 可以，但外来程序全死 | 内部 `wire` 自研，桥负责翻译 |
| 外来程序必须能跑 | 天然满足 | 不满足 | 桥实现 Wayland server 侧 |
| fd 是权限逃逸面 | 全系统都是 fd | 没有 fd，但也没有兼容 | fd 收口在桥，类型白名单 |

结论：**「协议主权」和「兼容」不冲突，冲突的是「让别人的协议当我们的主干」**。
把 Wayland 降级为一个可测试、可替换、可崩溃的**边界组件**，两件事同时成立。
（2026-12-06 起：这个「边界组件」暂不实现，结论本身作为恢复时的设计依据保留。）

### 1.2 借用 Wayland 的设计规范（只有这七条）

| # | 借用 | 为什么 | 不借的部分 |
|---|---|---|---|
| 1 | 间接渲染：客户端自己画进 buffer | 分工正确，绘图命令不进 IPC | 不用 fd 交 buffer（原生侧） |
| 2 | 双缓冲 + commit 原子生效 | 无撕裂、无半更新 | 不用 `wl_surface` 对象名/opcode |
| 3 | 对象/接口/版本协商 | 冻结后可演进 | 不用 `wl_registry` 字符串广播（用 atom 快照） |
| 4 | 异步请求 + 事件，合成线程不阻塞客户端 | 卡死客户端不能拖垮桌面 | 不用 socket 读写就绪模型（用 port 队列+背压） |
| 5 | damage + frame callback + presentation feedback | 局部重绘、帧节流、音画同步最小集 | 两者合为一个 `FRAME_DONE` |
| 6 | seat / 焦点 / 能力位 | 输入分发必须有明确焦点 | keymap 从 fd 换成 shm cap（原生侧） |
| 7 | 客户端不得直接碰显示 | 安全底线 | —— |

**明确不借**：unix socket 当系统主干、`xdg-shell` 当系统窗口语义、`wl_display` 的
「协议错误即断开」（我们改成非致命 `ERROR`）、第三方 compositor 互操作承诺。

### 1.3 兼容层的代价（必须承认；搁置期不承担）

| 代价 | 后果 | 缓解 |
|---|---|---|
| 多一跳 | Wayland 程序输入/提交延迟比原生多一次消息转发 | 桥只做翻译不做排队；目标 <0.3ms/帧，B2 实测 |
| 桥是单点 | 桥崩 = 所有 Wayland 程序断 | 独立进程；sessiond 重启；原生程序不受影响 |
| 桥是权限收口 | 桥被攻破等于拿到所有客户端 buffer | 白名单 fd、每用户一个桥、不以 root 跑 |
| 协议面巨大 | 要实现的 Wayland 接口很多 | 分 P0/P1/P2 三档，P0 只够 Qt raster（§11.2） |
| 双栈测试 | wire 与 wl 两套一致性测试 | `wire-conformance` + 直接用现成 Wayland 客户端当测试（这是桥的好处） |

### 1.4 被否决的替代方案

> 2026-12-06：搁置实际上就是**暂时**采用第二行的「只做 wire，不做桥」。理由变了——不是认为
> 「兼容不重要」，而是把兼容排到原生之后（§17）。恢复时这一行重新变为否决项。

| 方案 | 否决理由 |
|---|---|
| 只做 Wayland，port 仅内部用 | 系统主干仍是别人的协议；窗口语义改不动（v3.2 的老问题） |
| 只做 wire，不做桥 | 原否决理由：外来程序全死，与「必须兼容」冲突。**现改为「暂时只做 wire」**：兼容降为恢复项（§17），不是推翻，是推迟 |
| 桥做成用户态「像素翻译」（截屏式） | 丢输入焦点、无 buffer 零拷贝、延迟不可接受 |
| 三家工具包各写插件（QPA/GDK/GHOST）当首版 | 20–34 人周只覆盖三类程序；桥一次覆盖所有 Wayland 程序 |

### 1.5 「原生第一」的五条硬规则（v4.2 新增；搁置期仍作恢复判据）

> 这条不是口号，是评审依据。兼容需求与原生需求冲突时，按下面五条判，不按「谁的声音大」判。

| # | 规则 | 具体判法 |
|---|---|---|
| 1 | **特性先上 `wire`** | 新能力先做成 `wire` op；桥只能翻译**已冻结**的能力。禁止「为让某个 Wayland 程序能跑」给 `wire` 加语义 |
| 2 | **性能以原生为准** | 帧率/延迟/内存的验收数字只对原生路径负责；桥的额外一跳单独设上限（§3.6），不写进产品指标 |
| 3 | **资源让路方向固定** | 前台原生窗口优先拿帧预算；桥在最小化/后台时降频；桥的内存单独核算（每用户上限），超限先降兼容侧，不动 compd |
| 4 | **人力与缺陷排序** | A/B 线的阻塞缺陷优先于桥的兼容边角；兼容边角可记为「已知限制」，不得为它推迟原生里程碑 |
| 5 | **失败隔离单向** | 桥/Xwayland 崩只断兼容侧，不重启 compd、不清原生窗口；compd 崩时两边一起重连，原生先恢复 |

**判定的三条推论**（写进评审 checklist）：

1. 一个需求若**只能**通过修改 `wire` 满足 → 先问「原生是否也受益」。否则拒绝，记入桥的已知限制。
2. 兼容侧的性能问题，**不得**用「让合成器给桥让路」解决；只能优化桥或降级兼容侧。
3. 桥不得拥有原生没有的能力（例如桥能给客户端更低延迟的输入路径）——否则兼容侧反而变成「更好的路径」，
   原生第一就名存实亡。

---

## 2. 系统协议：`wire`（port 上）

### 2.1 记录格式

每条消息 = 一个 port 消息（Message 纪律），头 24B + 载荷 ≤4072B，cap 走 `SYS_PORT_SEND`
的 caps 数组（≤8 个）。

```rust
#[repr(C)]
pub struct FuiHdr {
    pub op: u16,        // 请求；事件 = 0x8000 | 请求号
    pub flags: u16,     // bit0 带 cap；bit1 需 ACK；bit2 帧边界
    pub object: u32,    // 客户端对象 id；0 = display
    pub seq: u32,       // 单调序号，用于错误归属/丢帧检测
    pub len: u32,
    pub capcnt: u8,     // 与 caps 数组等长，内核与两端都校验
    pub rsv: [u8; 3],
    pub epoch: u32,     // 服务端纪元；重连后旧 epoch 一律丢弃
}
```

硬约束：

1. 消息不超 4096B。`COMMIT` 的 damage 上限 32 矩形，溢出即整窗脏；不拆消息（拆了就丢原子性）。
2. `capcnt` 与 `caps` 数组必须等长，防错位解析。
3. 队列满 `EAGAIN`（退避重试）；对端不存在 `EPIPE`（= 客户端感知 compd 死亡的唯一信号）。
4. 单客户端双端口：请求发 `svc:ui`（多发送者），事件回客户端自建 event port；
   服务端永不阻塞在客户端 event port 上。

### 2.2 握手与身份

```text
client                                  compd (svc:ui)
  port_create(Control) → ev_cap
  NS_LOOKUP("svc:ui") → ui_cap
  HELLO{abi_ver, ev_cap, features}   ─────────────▶
                                     ◀────────────  WELCOME{client_id, epoch, globals[]}
```

**身份不信客户端自称**。port 没有对端凭证，这是 v4.x 暴露的真实缺口：

| 需求 | 方案 |
|---|---|
| 谁在发消息 | 内核 `port_enqueue` 记录发送者 `(pid, uid)` |
| 读取 | 新增 `SYS_PORT_PEER`（**778**）→ 最近一条消息的 `(pid, uid)` |
| 用途 | 会话隔离、lock 角色授权、按用户限流 |

> 桥的客户端身份读法不同：客户端 pid 由 `SO_PEERCRED` 等价物（AF_UNIX 已具备）拿，
> 桥再把 `(pid, uid)` 透传给 compd 作为 `wire` 的 `HELLO` 声明——compd 只信桥的 cap 身份。

### 2.3 对象、枚举、版本

- 对象 id **客户端分配**，服务端持每客户端对象表 `id → (interface, version, state)`；
  重复 → `ERROR(EEXIST)`，未知 → `ERROR(ENOENT)`。`display` 固定 id 0。
- 全局枚举用 `GET_GLOBALS` 快照（≤64 项 `{atom, interface, version}`），首次在 `WELCOME` 带一次；
  名字用 u32 atom，不做字符串广播。
- `BIND(obj, atom, version)`；请求版本高于服务端则取服务端版本并如实回报。
- 未知 op → `ERROR{op, EPROTONOSUPPORT, seq}`，**不断开**（老客户端遇新服务端不被打死）。

### 2.4 接口与 opcode 分区

| 段 | 接口 | 主要 op |
|---|---|---|
| `0x0_` | `display` | `GET_GLOBALS` `SYNC` `GET_VERSION` |
| `0x1_` | `surface` | `CREATE` `ATTACH` `DAMAGE` `COMMIT` `SET_SCALE` `SET_TRANSFORM` `SET_COLOR` `FRAME` |
| `0x2_` | `window` | `CREATE(role,parent,flags,deco)` `SET_TITLE` `SET_STATE` `MOVE_REQUEST` `SET_DECORATION` `DESTROY` `RAISE` `FOCUS` `ATTACH_SURFACE` `SET_GROUP` `SET_OUTPUT` `QUERY` `ACTIVATE` |
| `0x3_` | `buffer` | `CREATE_SHM(cap)` `CREATE_GBUF(cap)` `DESTROY` |
| `0x4_` | `seat` | `GET_CAPS` `GET_KEYBOARD` `GET_POINTER` `GET_TOUCH` |
| `0x5_` | `data` | `OFFER` `ACCEPT` `RELEASE` |
| `0x6_` | `ime` | `ENABLE(port_cap)` `SET_CURSOR` `DELETE_SURROUNDING` |
| `0x7_` | `output` | `INFO`（首版只读） |
| `0x8_` | `system` | `HOTKEY_REGISTER` `CAPTURE_REQUEST` `PERF_DECLARE` |
| `0x9_` | `session` | `ACQUIRE` `RELEASE`（锁屏票；`EV_TICKET`/`EV_TICKET_DENIED`） |

### 2.5 窗口语义（`wire` 自己的）

| role | 语义 | 谁能创建 |
|---|---|---|
| `toplevel` | 普通窗口 | 任何客户端 |
| `popup` | 相对父窗口的临时窗 | 有父窗口者 |
| `panel` | 常驻面板/系统 UI | 系统 UI 角色 |
| `lock` | 登录/锁屏，独占、置顶、不可覆盖 | **仅持 `svc:session` cap 的 sessiond** |
| `menu`/`tooltip`/`notification` | 辅助窗，摆放由策略定 | 普通客户端（受策略约束） |

- **服务端装饰（SSD）默认**；`SET_DECORATION{ssd|csd|none}` 只是请求。裁决权在 compd：
  - `toplevel`/`panel`/`lock`：`ssd`/`csd`/`none` 请求原样授予；
  - `popup`/`menu`/`tooltip`/`notification`：一律降级为 `none`（它们依附父窗，不做标题栏）；
  - 结果用 `EV_DECORATION{granted}` 明确回传，**不允许沉默**（否则客户端只能猜，双画）。
  - 选 `ssd` 时客户端只交内容区，标题栏/关闭按钮由 compd 按 z 序绘制（B4 已落地，见 §16.7）。
- 状态 `{maximized, fullscreen, tiled, floating, focused}` 由 `CONFIGURE` 下发，客户端接受服务端尺寸。
  `focused` 是 compd 的动态位（点击/`FOCUS` 请求时合入），客户端不自己推导。
- 多输出、分组、任务栏归属是 `window` 字段，不是第二个协议（v3.2 的 `forma_shell` 白名单作废）。
  `SET_OUTPUT` 目前只记录归属，多屏摆放按用户决定**暂时不做**。
- 指针是 compd 的矢量资源（`CURSOR_PATH` 多边形 + 4×4 超采样光栅化：黑填充、1.4px 白边、
  右下落影 2px），不是字符点阵，也不是客户端送来的位图。
- **形态由客户端声明，纹理由 compd 现算**：`seat::SET_CURSOR{shape:u32}`
  （`seat::cursor::{ARROW, TEXT}`），作用域是发送进程——命中该 pid 的窗口时换纹理，
  离开它的窗口就回落到箭头，不需要再补一条消息。两种形态同一套 SDF 配方
  （`cursor_texel` / `ibeam_texel`，26×26），差别只在热点：箭头在左上角，
  I 形在正中心（`cursor_box` 按形态挪半格并给出纹理内偏移）。
  应用侧从 ObjectUI 的 `CursorStyle`（`.cursor_text()`）经
  `Platform::set_cursor_style` 过来，去重后一条 wire 消息。

### 2.6 输入、IME、剪贴板

- keymap：`ShmRegion` cap 装 XKB 文本，客户端编译；语义同 `wl_keyboard.keymap`，传输换 cap。
- 键值：evdev keycode + 单调时间戳；文本归 IME/客户端。
- IME：`imed` 独立进程；`ENABLE(port_cap)` 后焦点客户端把按键**只转发给 imed**，
  拿回 preedit/commit。客户端永不读别人的按键。
- 剪贴板/拖放：`data` 接口，MIME 列表 + `OFFER`，内容用 `ShmRegion` cap；
  首版 `text/plain;charset=utf-8` 与 `image/png`。

### 2.7 版本冻结与测试

- 每接口 `version`；A2 结束 `wire` v1 冻结，之后只允许段尾追加 op/事件，禁止改载荷布局。
- `wire-conformance`（A2）：编解码、对象生命周期、错误码、背压、断连、fuzz。
- `wire-trace`：把 port 消息解成文本（含 cap 类型），替代抓 socket。

---

## 3. 兼容层：`wlbridge`

> 这是 v4.1 的工作重心。它对外是 Wayland compositor，对内只是一个 `wire` 客户端。

### 3.1 职责与不做的部分

| 做 | 不做 |
|---|---|
| AF_UNIX socket（`$XDG_RUNTIME_DIR/wayland-N`）、`wl_display` 协议、对象表、fd 收发 | 合成、scanout、色彩管线 |
| `wl_surface`/`wl_buffer`/`wl_shm` → `wire/surface`、`wire/buffer` 一一映射 | 窗口摆放、Z 序、焦点决策（归 compd） |
| `xdg-shell` 状态机（configure/ack/maximized 等） | 会话、锁屏状态（归 sessiond + 内核） |
| `wl_seat` 事件转发（把 wire 事件重编码） | 输入设备读取（归内核输入层 + compd） |
| 客户端生命周期（对象回收、协议错误断开） | 跨会话的权限判断（判据是 cap） |

**一句话**：桥只做「语义翻译 + 对象记账」，任何「决定了什么」的事都上交给 compd。

### 3.2 数据路径（零拷贝怎么保）

```text
客户端 ── wl_shm_pool(memfd fd) ──SCM_RIGHTS──▶ 桥
   桥：fd → SYS_FD_TO_SHM(cap)（内核校验：只接受 memfd/ShmRegion 视图）
   桥 ── wire BUFFER_CREATE_SHM(shm cap) ──▶ compd（同一块物理页，无拷贝）
   compd 合成 → BUFFER_RELEASE（wire 事件）→ 桥 → wl_buffer.release
```

- **没有第二条渲染路径**：桥不读像素、不 copy，只搬 handle。
- `wl_shm` 的 `format`/`stride`/`offset` 原样进 `wire` 的 buffer 描述；格式不支持 → `wl_shm.format` 不宣告。
- dmabuf（P2）：客户端 fd 是 gbuf 视图 → `SYS_FD_TO_GBUF` → `wire BUFFER_CREATE_GBUF(cap)`。

### 3.3 fd 白名单（安全关键）

内核 `SYS_SENDMSG` 处理 `SCM_RIGHTS` 时**只接受白名单对象类型**：

| fd 指向 | 允许 | 说明 |
|---|---|---|
| `ShmRegion`（含 memfd 视图） | ✅ | Wayland shm pool、keymap、剪贴板内容 |
| `Gbuf` | ✅（P2） | dmabuf 导入/导出 |
| `File` / `Dir` / `Pty` / 任意 fd | ❌ `EPERM` | 按进程私有，跨进程传即权限逃逸 |
| 数量 | ≤8/条 | 与 port 的 `PORT_CAP_MAX` 对齐，桥不需要更多 |

并且：收到的 fd 只绑定导出时的对象与范围（不能 `open` 别的路径、不能改写别人的 buffer），
`CAP_READ`/`CAP_MAP` 最小化——客户端给桥的是**只读视图**，桥给 compd 的也是只读视图。

### 3.4 客户端隔离与「混淆代理」防护

桥持有所有 Wayland 客户端的 buffer 与输入，天然是高风险组件。硬规则：

1. **每用户一个桥实例（2026-12-03 定案）**，以该用户 uid 运行，不 root；同用户的所有 Wayland
   客户端共享它，不同用户的 socket 目录隔离。好处是 fd/内存集中、便于限流；代价是单点
   （桥崩则该用户所有 Wayland 程序断）——因此桥必须是**可快速重启**的短生命周期进程，
   且**不得**持有任何不可重建的状态（窗口内容一律来自客户端 buffer）。
2. 桥不实现「跨客户端读」的接口；剪贴板/拖放由 compd 的 `data` 接口中转，桥只搬内容。
3. 捕获（截屏/取色）必须经 compd 的 `CAPTURE_REQUEST` + 用户授权，桥无权直接读别家 buffer。
4. `ext-session-lock` 只接受 sessiond 的连接；其他客户端拿到的是 `EPERM`，且由 compd 复检 cap。
5. 协议解析按「不信任输入」处理：对象 id、数组长度、fd 数量全部校验；越界即断该客户端，不影响他人。

### 3.5 崩溃与重启

| 事件 | Wayland 客户端看到 | 原生客户端 | 处置 |
|---|---|---|---|
| 桥崩 | socket 断开（= compositor 崩） | 无影响 | sessiond 重启桥；客户端自行重连重绘 |
| compd 崩 | 桥收到 `EPIPE`，转成 socket 断开 | `EPIPE` | SSM 重启 compd；桥与客户端都重连；内核保持锁定 |
| 客户端崩 | 桥回收其对象与 fd | 无影响 | 释放 buffer，不泄漏 |
| sessiond 崩 | 锁屏窗口消失但锁位在内核 | 同上 | 重启 sessiond，强制回登录 |

**这是 v4.1 相对 v3.2 的真实收益**：把「所有客户端都押在 compd 上」拆成两级——
Wayland 侧崩了只影响 Wayland 侧，原生应用还能活。v4.2 补一句：**每用户一个桥**意味着
「一个用户的兼容侧全断」不会波及另一个用户，也不会波及本用户的原生应用。

### 3.6 性能预算（必须实测，不许口头保证）

| 指标 | 目标 | 怎么测 |
|---|---|---|
| 输入到客户端事件 | ≤0.3ms（桥转发一跳） | 时间戳打点，`wire-trace` |
| commit → 上屏 | 与原生差 ≤1 帧 | `FRAME_DONE` 对比 |
| 1080p 全屏重绘 | 桥 CPU 占用 ≤5% | 压测 + `perf` |
| 大量窗口（32 个） | 对象表操作 O(1)，无 O(n²) 扫描 | 压力用例 |

不达标就优化桥（批量转发、事件合并），**不允许**为了指标把桥塞进 compd。

---

## 4. 缓冲与同步

### 4.1 Buffer 来源

| 类型 | 创建 | 谁映射 | 首版 |
|---|---|---|---|
| `Shm` | 原生：`shm_create` → cap；兼容：memfd fd → `SYS_FD_TO_SHM` | 客户端写，compd 只读 | A1 / W0 |
| `Gpu` | `gbuf` cap（756-758）；兼容：dmabuf fd → `SYS_FD_TO_GBUF` | compd 作纹理 | B5 / W3 |

`Buffer` 记录 `{kind, w, h, stride, format, modifier, color_space, busy}`。
原生链路没有 fd；兼容链路的 fd 在桥边界即被转成 cap，**compd 永远只看到 cap**。

### 4.2 生命周期

```text
BUFFER_CREATE → ATTACH → DAMAGE → COMMIT → 合成 → present(fence,target_time) → vblank
   → BUFFER_RELEASE → 客户端才能重写
```

- 双缓冲由客户端轮转两块 buffer；`BUFFER_RELEASE` 是唯一「可重写」信号；
  busy 时 `ATTACH` → `ERROR(EBUSY)`，不静默丢帧。
- `FRAME(callback)` 回 `FRAME_DONE{显示时间, refresh, flags}`（合并 frame callback 与 presentation）。
- damage 合并上限 32，服务端可扩大不可缩小。

### 4.3 同步

- `SYS_FENCE_*`（759）用 **port 消息型**：fence 是 cap，可随消息传；无 fd 型。
- 同一 surface 连续 commit 保序；跨 surface 不保证。
- GPU 路径：gbuf 的 acquire/release fence 由 compd 持有，客户端只等 `BUFFER_RELEASE`。

---

## 5. 合成、直扫与显示

1. GPU 合成主线（Vulkan 管线：缩放/色彩/alpha/圆角阴影）；软件后端是同一语义的 CPU 实现。
2. 直扫：全屏不透明 surface，条件为「覆盖全屏 + 格式/色彩匹配 + 无遮挡」。
3. 软件 blit：无 GPU 时保证进桌面，不承诺帧率。

**已落地（V5，compd 内）**：

- 窗口阴影：按窗口矩形 + 固定圆角生成一张 alpha 贴图（模糊后染色），**按 z 序与
  窗口内容交替绘制**（轮到某窗口时先铺它的阴影再画它自己），缓存以 `(w,h)` 为键；
  平移只挪 quad，尺寸变化才重算。阴影不读客户端像素——内容 alpha 的轮廓属于
  shape，不属于阴影。
- 形状裁剪：客户端把 buffer 声明成 `format = 2`（ARGB8888）时，compd 用客户端
  alpha 裁形（alpha < 0x80 的像素整块丢弃）并按 alpha 混合；`format = 1`（XRGB）
  历史客户端保持逐像素覆盖，alpha 位不参与任何判断。
- 脏区：一次 commit 只重合成 `DAMAGE` 并集；窗口平移只重合成「旧矩形 ∪ 新矩形」
  （各外扩阴影边距），不再按 64 行扫全屏。**未做的下一步**：拖动时这两个矩形的并集
  近似整窗，真正的省法是"整块 scroll + 只重画露出的边条"（设计提案 0011 §12 第 2 项）。

```text
vblank → 内核时间戳 → compd 时钟
commit → damage → 合成 → present(target_time, fence) → vblank → FRAME_DONE → BUFFER_RELEASE
```

**未落地**（§16.11 记录偏离）：vblank 时钟/`present(target_time, fence)` 节流、
`BUFFER_RELEASE` 生命周期、直接扫出（direct scanout）需要内核侧 vblank/时间戳与
buffer 生命周期配合。

> **现态（2026-12-09 更新）**：上屏已不再是「一次 `fb_blit`」。当时序仍未落地，但传输通道变了：
> 合成目标在客机 RAM 的 virtio 2D resource 上，每帧 = `pack` → `SYS_FB_BLIT`（内核并集 damage）→
> `SYS_FB_FLUSH`（**同步** `TRANSFER_TO_HOST_2D` + **异步** `RESOURCE_FLUSH`，4 槽轮转）；
> 默认纯 `virtio-gpu-pci`、无 VGA 兼容层。因此上面那句"commit 即合成一次"仍成立的是**节奏**
> （没有 vblank 节流），不成立的是**通道成本**。两边分工：节奏归本节 §16.11，往返归设计提案
> 0011 的双缓冲 + 异步 `TRANSFER`。**两项要一起设计**，否则会出现"有节流但每帧仍等 TRANSFER"
> 的伪优化。详见 `docs/design-proposals/0011-gui-channel-performance.md` §11.6、§11.8、§12。

`CompositorBackend` 抽象不变：`outputs/create_texture/composite/present/direct_scanout`。

---

## 6. 启动链与会话

### 6.1 启动链

```text
内核 boot
  → 显示端口初始化（virtio-gpu / GOP），串口 display: ready
  → init（SSM）
    → compd（SYS_FB_CLAIM；注册 svc:ui；console 静默）
      → sessiond（NS_LOOKUP("svc:ui") → HELLO；开 svc:session）
        → 登录界面（role=lock）
          → 认证通过 → 解锁
            → 拉起用户会话
              → wlbridge（每用户一个；建 $XDG_RUNTIME_DIR/wayland-0）
              → 桌面环境 `Workbench`（role=panel：dock + 顶栏 + 启动器）+ 启动项
                → 原生应用（wire 直连）
                ——以下三步随兼容层搁置，暂不插回；恢复时按 §17.4 接在这里——
                （wlbridge（每用户一个；建 $XDG_RUNTIME_DIR/wayland-0））
                （Wayland 应用经桥 / X11 应用经 Xwayland→桥）
```

> **登录管理器（0013，落地中，取代上图中「sessiond → 登录界面」一段）**：常驻 `greetd`（root）
> 持有 `svc:session` 票与内核锁位，用 ObjectUI 画账户选择页 / 密码页 / 锁屏；认证通过后才 fork 出
> `sessiond <user> <uid> <gid>` 去起 `dockd` + `workbench`——两者**不再由 sysmgr 开机自启**。
> 文本控制台入口不是 `Ctrl+Alt+F`（内核没有 VT 层），而是登录页输入 `/textmode`：`gui` 与 `tty`
> 是**互斥两组服务**（`gui` 目标下 `console`/`tty`/`login` 被 sysmgr 置 `enabled=false`，不启动），
> 切换由 `forma-target tty|gui` 完成——停旧组、起新组，任何时刻只有一个 fb owner，不存在
> 「tty 先起、compd 再抢」的链路。

> **显示端口现状（2026-12-09，以设计提案 0011 §11/§12 为准）**：默认是纯 `virtio-gpu-pci`
> （`-vga none`，**不挂 VGA 兼容层**）。此时 OVMF 只给 `PixelFormat::BltOnly` 的 GOP
> （`framebuffer_base=0x0`），`loader` 判定 `headless`、只往串口输出，**屏幕要等 virtio_gpu kmod
> 接管后才亮**；随后 `compd` 的合成目标才落在客机 RAM 的 virtio 2D resource 上。
> 用 `-vga std` / `virtio-vga` 换"开机就能看见"是倒退，只作为 A/B 调试形态保留（`FORMA_QEMU_VGA`）。

- `WAYLAND_DISPLAY` / `DISPLAY` 由 sessiond 注入用户会话环境；原生应用不读它们。
  **搁置期不注入**，恢复时再加。
- **`Workbench` 是普通原生客户端**：它是 `role=panel` 的 `wire` 客户端，用与其他应用相同的
  `SHELL`/`WINDOW` 接口；特权只有「可建 `role=panel`」，不因是桌面而绕开窗口策略。
- **桥在登录之后才起**（搁置期不适用）：锁屏阶段没有 Wayland socket，外来程序无法在登录界面画东西。
- **Xwayland 懒启动**（搁置期不做）：首个 X11 连接（X socket 出现）才拉起，长期空闲可退出；它随桥一起被回收。

### 6.2 锁屏

- 唯一真相是内核锁位 `SYS_SESSION_LOCK`（763），compd 只读，重启默认锁定。
- `role=lock` 只能由持 `svc:session` cap 的进程创建（0013 起这个进程是 `greetd`，不再是 `sessiond`）；其他客户端（含经桥的 `ext-session-lock`，搁置期无此路径）
  → `EPERM`。`ext-session-lock` 的「只有持锁客户端能画锁屏」语义，判据变成内核 cap。
- compd claim 后必须读一次锁位：锁定则第一帧必须是锁屏。

**已落地（W-c，第一版判据）**：`sessiond` 先连 `svc:ui`（连不上就不置锁，避免锁位留在 1 无人能解），
再 `session_lock(1)`；`window::CREATE{role=lock}` 时 compd 读锁位，非 1 一律 `EPERM`，为 1 则强制
全屏/`deco=none`/置焦点。锁定期内：其它窗口的指针按下被吞（不抬升不聚焦）、Alt-Tab 失效、
`panel`（dock）主动让位——`role=lock` 的窗口与其 surface 独占最上层。键盘由 `seat.focus` 同步到锁屏，
Enter（扫描码 `0x1c`）→ `session_lock(2)` → 销毁 window/surface/buffer 退出。

**已落地（S0-mini+cap，2026-12-07）**：`svc:session` 票机制补上了 §6.2 的"持 cap 才可建"。
compd 启动时在同一总线端口上用 `ns_register_named(SVC_NS_SESSION)` 挂第二个名字，并创建一张
4KiB `ShmRegion` 票（不映射、不写，只作不可伪造的身份对象）。`sessiond` 连 `svc:session` →
`session::ACQUIRE(0x0901)` → 收 `EV_TICKET`（随附票 cap）；compd 把票主记成该 pid，已有票主
且不是它则 `EV_TICKET_DENIED(EBUSY)`。`role=lock` 的判据因此变成 **内核锁位=1 且票主==本连接 owner 且
消息随附一张 `CAP_TYPE_SHM` cap**，缺一 `EPERM`。同 pid 可能同时有 `svc:ui`/`svc:session` 两条连接，
而 `SYS_PORT_PEER` 只给 pid，所以票投给该 pid 的全部连接（多一份 clone 无害）；
`session::RELEASE` 或持票连接 `GOODBYE` 时清票主。
限制（如实记录）：内核 `cap_query` 只暴露 type/rights、不暴露对象 id，所以"是不是同一张票"靠
pid 绑定 + 内核认证的 `peer_pid` 保证，而不是按票的对象 id 比对；票的发放仍只按 pid 而非 uid/会话表。
`winshell` PASS 覆盖：`[sessiond] session ticket acquired` → `[compd] session ticket -> pid=..` →
`[compd] lock-create ... ticket=true` → 空口令被拒 → 口令解锁。

### 6.3 不做 VT

同前：VT 要维护多套 console、抢 scanout；GUI 主交互下终端是 `term` 窗口。维护走串口，
无串口走恢复模式（§7）。

---

## 7. 恢复模式

| 项 | 定义 |
|---|---|
| 触发 | 看门狗记录 compd 连续失败 ≥3，或开机长按组合键 |
| 显示 | 内核最小显示路径：boot 帧缓冲直写 + 内置终端（不经 compd、不经 tty 行规程） |
| 交互 | 全屏单终端：读日志、改配置、重装 compd、重启 |
| 认证 | 必须本地认证（root 口令或恢复密钥） |
| 退出 | `continue` 回正常链 / `reboot` |

组合键、认证实现、最小命令集待定（§15.6），与安全评审一起过。

---

## 8. 故障与重连

| 崩溃点 | 影响 | 处置 |
|---|---|---|
| `wlbridge` | 该用户所有 Wayland 程序断开；X11 随之中断；**原生不受影响** | sessiond 重启桥；Xwayland 一起重启；客户端重连重绘 |
| `Xwayland` | 该用户所有 X11 程序断开；Wayland 与原生不受影响 | 懒启动机制重新拉起；不重启桥 |
| compd B1/B2 | 全部会话中断，屏幕停最后一帧 | SSM 重启；内核保持锁定 → 强制回登录；客户端 `EPIPE` 重连 |
| compd 连续 3 次失败 | 无法建立会话 | `SYS_FB_RELEASE` → reclaim → 维护/恢复模式 |
| 窗口策略模块 | 布局失序，窗口还在 | 重启策略，按窗口表重排 |
| `sessiond` | 登录/锁屏消失，锁屏位在内核 | 重启；锁屏不被绕过 |
| 单个客户端 | 该窗口消失 | 自行重连/重启 |
| 显示端口 | 黑屏/花屏 | 驱动重置（DSM 语义：驱动重启 = 设备重置） |

**重连的准确定义**：原生客户端 `EPIPE` → 销毁对象表 → 重新 `HELLO`（新 epoch）→ 重建 buffer/窗口 →
重绘。Wayland 客户端：socket 断开 → 重连桥 → 重建对象 → 重绘。
**不是恢复**：窗口闪断，未保存状态可能丢。

---

## 9. 输入

| 设备 | 事件 |
|---|---|
| pointer | enter/leave/motion/button/axis/frame |
| keyboard | keymap(cap)/enter/leave/key/modifiers |
| touch | down/up/motion/frame |
| tablet | proximity/axis(pressure/tilt/distance)/button |

- 事件带单调时间戳，compd 直达焦点客户端；桥只做重编码，不排队。
- 物理键同时进 `kbdout`（维护）与 `gui-kbd`（compd）；GUI 会话激活时 `SYS_INPUT_GRAB` 防抢键。
- 焦点：显式 `FOCUS_IN/OUT`；`lock` 激活时其余窗口收不到输入（内核锁位 + 策略双保险）。
- 桥的 `wl_seat` 只向客户端宣告 compd 实际具备的能力位，不许「先宣告后失败」。

---

## 10. 色彩与多媒体

- 客户端声明 buffer 色彩空间 + surface color state；compd 按 output 能力转换。
- 首版 sRGB 直通 + 输出声明，对象模型预留 color state；HDR 为 PQ/HLG + BT.2020 + mastering 元数据。
- 视频解码归媒体栈；GUI 接收 NV12/P010、直扫或 GPU 转换、按 `FRAME_DONE` 对齐音频时钟。
- 合成线程可用实时类；1080p60 软件合成不达标，**GPU 合成是硬要求**。

---

## 11. 生态接入【整节自 2026-12-06 起搁置，§17】

> 本章保留的是**恢复兼容时的方案与成本估算**，不是当前排期。搁置期不做桥、不做 Xwayland、
> 不做 B2.5 门禁；首版生态即「原生 `wire` 程序」。恢复判据见 §17.4。

### 11.1 首版路线：桥 + stock 程序（搁置）

| 目标 | 怎么跑 | 前置 |
|---|---|---|
| Qt Widgets（raster，Linux `wayland` 平台插件） | 原样，经桥 | W0–W1（wl_shm + xdg-shell） |
| Qt Quick（GL/EGL） | 原样，经桥；GL 由 Zink 或软件路径 | W2（dmabuf/EGL）+ Zink |
| GTK3/GTK4 | 原样，经桥 | W1（xdg-shell + seat + data） |
| Blender（Vulkan） | 原样，经桥；`VK_KHR_wayland_surface` | V2 + W3 |
| mpv / 终端类 | 原样（wl_shm 或 Vulkan 输出） | W0/W3 |
| SDL2/3（wayland driver） | 原样，经桥 | W1 |
| X11（Qt/GTK 的 xcb 后端、老工具） | 原样，经 **Xwayland → 桥** | W5（P2，§11.6） |

**优先级顺序**：原生（`wire`）> Wayland（桥）> X11（Xwayland）。后两者都是保底能力，
不得因为「要兼容某个老程序」而推迟原生里程碑（§1.5 规则 4）。

**成本对比**（诚实）：三家工具包各写插件 = 20–34 人周，只覆盖三类程序；
桥的 P0+P1 = 14–22 人周，覆盖**所有**说 Wayland 的程序；X11 再加 10–16 人周（复用 Xwayland）。
所以首版选桥，X11 排在 W5。

### 11.2 协议覆盖分档（冻结后按档验收）

| 档 | 接口 | 用在哪 | 估工 |
|---|---|---|---|
| **P0** | `wl_display` `wl_registry` `wl_compositor` `wl_surface` `wl_region` `wl_shm` `wl_buffer` `wl_callback` `wl_output` `wl_seat` `wl_pointer` `wl_keyboard` `xdg_wm_base`/`xdg_surface`/`xdg_toplevel` | Qt raster 起窗口、键鼠、中文 | 8–12 人周 |
| **P1** | `wl_data_device`(+manager) `text-input-v3` `fractional-scale` `viewporter` `presentation-time` `xdg-decoration` `layer-shell` `ext-session-lock` `relative-pointer` `pointer-constraints` | 剪贴板/拖放/输入法/面板/锁屏 | 6–10 人周 |
| **P2** | `linux-dmabuf` `drm-syncobj` `tablet-v2` `color-management` `commit-timing` `content-type` `tearing-control` | 零拷贝、压感笔、HDR、低延迟 | 6–10 人周 |

### 11.3 原生插件（P2，可选，不再是首版必需）

QPA / GDK / GHOST / SDL 原生插件只在「要更低延迟、不想要桥这一跳」时才做；
首版不做。桥一旦稳定，它们的收益主要是性能而不是可用性，因此排期让位于 V 线与 H 线。

### 11.4 Vulkan WSI（桥搁置后须重定）

- **`VK_KHR_wayland_surface`（对桥）已失效**：桥不在，没有对端。V 线恢复前必须在三条路里选一条：
  `VK_KHR_forma_surface` 自研、离屏渲染 + `SYS_FB_BLIT` 回拷、venus headless surface（§17.3）。
- 原来的判断保留：venus ICD 的 `wsi_common_wayland` 直接对桥说话、Mesa 现成——这是**保留桥**的
  最大附带收益；桥一旦恢复，这条仍是最省事的路径。
- swapchain image 走 dmabuf（`VK_EXT_external_memory_dma_buf`），桥转 `gbuf` cap 给 compd——恢复后有效。

### 11.6 X11 兼容：Xwayland 叠在桥上（v4.2 新增；**2026-12-06 起搁置**）

**做法**：不新写 X server。X11 程序 → **Xwayland**（Xorg 的 Wayland 客户端）→ `wlbridge` → `wire` → compd。

**为什么不自研 X server**：X11 core 加扩展（MIT-SHM、Render、XKB、Xi、GLX、DRI3）是一套
独立协议栈，自研至少几十人月，且永远追不上 Xorg 的兼容性。Xwayland 已经把 X11 映射到
Wayland，桥已经把 Wayland 映射到 `wire`；复用现成实现比自己写省一个数量级。

| 项 | 内容 |
|---|---|
| 依赖的系统能力 | AF_UNIX（X socket）、`SCM_RIGHTS`（MIT-SHM/DRI3）、`waitpid/SIGCHLD`（Xwayland 管子进程）、poll、shm |
| 依赖的桥能力 | `wl_seat`、`xdg-shell`、`wl_shm`（W1）、`linux-dmabuf`（W3）、`presentation-time`（W2） |
| GL 路径 | GLX → Zink → Vulkan（V2 之后）；Vulkan-only 阶段 X11 GL 应用**不可用** |
| 进程模型 | **每用户一个 Xwayland**，不 root；首个 X11 连接时懒启动，随桥回收；display 号（`:0` 固定还是动态）待定（§15.14） |
| 估工 | Xwayland 移植 8–12 人周（含 syscall 缺口）+ 集成测试 2–4 人周 |
| 阶段 | **W5，P2**（W1–W3 稳定之后） |

**必须写进产品说明的上限**（不许含糊）：

1. X11 是**三层翻译**（X11 → Wayland → `wire` → 显示），输入延迟与帧率是三条路径里最差的；
2. X11 的 GL 依赖 Zink，Zink 之前 GLX 程序跑不了；
3. 剪贴板/拖放跨 X11↔Wayland 只保证文本，图片/URI 列表不承诺；
4. **不承诺 X11 下的 3D 创作软件**（Blender/Krita 请走 Wayland 或原生路径）；
5. Xwayland 崩溃只断 X11 侧，Wayland 与原生都不受影响。

### 11.7 生态验收顺序（搁置期冻结，仅作恢复时的顺序）

```text
E0  Qt Widgets(raster) 经桥起窗口/键鼠/中文  ← 与 B2.5 合并为同一门禁
E1  GTK3 多窗口/剪贴板/拖放；Qt Quick（软/GL）冒烟
E2  mpv / SDL 程序；1.5 缩放与多输出
E3  Blender（V2 之后，经桥 + gbuf）
E4  X11：xterm / xeyes / 一个 Qt xcb 程序（经 Xwayland），仅文本与 2D
```

> E4 是**保底验收**，不是承诺：通过即代表「老程序能开」，不代表 X11 可用于创作。

---

## 12. 里程碑

### 12.1 A 线：`wire` 协议与客户端库（系统主干，可独立验收）

| 步 | 内容 | 验收 |
|---|---|---|
| **A0** | port Channel + `WireHdr` 编解码 + 对象表 + `SYS_PORT_PEER`(778) + `forma-info` 骨架 | 裸 port 双向传 **ShmRegion cap**（服务端映射读回内容）；`forma-info` 列 globals |
| A1 | surface/buffer(shm)/ATTACH/DAMAGE/COMMIT/FRAME | 记录型 handler 收到正确 damage 与 buffer |
| A2 | 版本协商 + 错误语义 + 断连回收 + 背压 + `wire-conformance` + `wire-trace` | fuzz 不崩；未知 op 不致命；**v1 冻结** |
| A3 | seat/keymap(cap)/pointer + `data`（剪贴板文本） | 键鼠焦点正确；剪贴板跨客户端 |

**A0 落地（2026-12-06）**：`display::GET_GLOBALS`（`0x00E5` 应答）已实现，
`EV_WELCOME` 尾巴带一次性快照（老客户端只读前 12B 不受影响）；`compd` 全局表为
display/surface/window/buffer/seat 五项；`libwire::Channel` 增加 `globals` 与
`get_globals()`；新增 `forma-info`（`userspace/tests/formainfo`，随镜像装到
`/Apps/system/tests`）；`system::CAP_ECHO` 仅用于自检。验收：
`wiretest` PASS（裸 port 双向传 ShmRegion cap：服务端映射读回 magic，再回传新 cap；
`WELCOME` globals 可解析），`formainfo` PASS（列出 5 个 global，与 WELCOME 一致）。

### 12.2 W 线：`wlbridge`（兼容层，与 A/B 并行）——**2026-12-06 起全线搁置**

> 表内步骤只作**恢复时的排期底稿**，当前不排、不做、不验收。W 线的前置（AF_UNIX、`SENDMSG/
> RECVMSG`、`SCM_RIGHTS` 白名单）因此也不阻塞 A 线。恢复入口见 §17.4。

| 步 | 内容 | 验收 |
|---|---|---|
| **W0** | AF_UNIX + `SYS_SENDMSG/RECVMSG`（fd 白名单）+ `wl_display`/`wl_registry` + `wl_compositor`/`wl_surface`/`wl_shm`/`wl_buffer` → `wire` | `weston-simple-shm` 经桥出图；fd 只收 shm 型 |
| W1 | `xdg-shell`（toplevel/popup）+ `wl_seat`/pointer/keyboard + keymap fd | Qt Widgets 起窗口、键鼠、中文；**B2.5 放行** |
| W2 | `wl_data_device`（剪贴板/拖放）+ `text-input-v3` + `fractional-scale`/`viewporter` | 三应用互拷文本/图片；输入法可用 |
| W3 | `linux-dmabuf` + `presentation-time` + `xdg-decoration` + `layer-shell` | 零拷贝路径；面板/装饰正确 |
| W4 | `ext-session-lock` + `relative-pointer`/`pointer-constraints` + `tablet-v2` | 锁屏经桥；3D/笔刷锁定 |
| **W5** | **Xwayland 移植 + X11 socket**（§11.6） | `xterm`/`xeyes` 经 Xwayland 出窗口；X11 输入正确 |

> W0 的 fd 白名单是**内核改动**：`SCM_RIGHTS` 只接受 `ShmRegion`/`Gbuf` 类型，
> 其余 `EPERM`。这条必须和 §3.3 一起评审，宁严不宽。
>
> W5 不是「再写一层」：Xwayland 是上游 Xorg 的现成客户端，我们只补它要的 syscall
> 缺口（`SCM_RIGHTS` 的 MIT-SHM/DRI3、`waitpid`）与启动/生命周期，**不复刻 X server**。

### 12.3 B 线：compd

| 步 | 内容 | 验收 |
|---|---|---|
| B0 | 显示端口 + buffer + fence + vblank | `fb_test` + screendump 采样 |
| B1 | 合成（软件起步）+ 窗口表 + 命中测试 + damage | 单窗口 + 指针 + 点击 |
| B2 | seat + xkbcommon + 输入环 + keymap cap | 键鼠/焦点正确（「桥转发延迟实测」随 W 线搁置） |
| **B2-touch（已落地）** | `seat::GET_TOUCH` + `EV_TOUCH_DOWN/MOTION/UP/FRAME`；无真触摸设备时由指针合成单指流（slot 0，窗口局部坐标），未注册的客户端零流量 | `wireinput` PASS：按下→拖动→抬起，客户端按序收到 DOWN→MOTION→UP，每条后跟 FRAME（tframe≥3） |
| **B3-mini** | `window` 最小面：`CREATE(toplevel,panel,lock)`/`CONFIGURE`/`DESTROY` | 能出窗口（W1 与 B2.5 的前置） |
| **B2.5** | **生态门禁**：Qt Widgets(raster) 经桥起窗 + 中文字形 + 输入法前置 | **2026-12-06 起随 W 线搁置**，不再阻塞 B4（B4 已按原生路径完成）；恢复兼容时补跑一次（`b2.5-acceptance.md` = `SHELVED`） |
| **B4** | window 全量：popup/menu/tooltip/notification、SSD、多输出、分组 | `winroles` PASS：角色/装饰裁决/状态机/焦点 + SSD 像素断言 |
| **B4a** | 交互式 WM：标题栏拖动、8 边框 resize、关闭按钮命中 → `EV_CLOSE_REQUEST`、双击标题栏最大/还原 | `winshell` PASS：`[compd] drag kind=Move/Resize` + 客户端收到 `EV_CONFIGURE` |
| **B4b** | 外壳：`QUERY`/`EV_WINDOW_LIST`/`ACTIVATE` + panel 任务栏（dock）+ Alt-Tab | `winshell` PASS：dock 两槽、点击槽 → `[dock] activate`/`[compd] activate`、Alt-Tab 切焦 |
| **B4c** | 会话锁：`SYS_SESSION_LOCK` + `sessiond` + `role=lock` 权限/独占 | `winshell` PASS：`[sessiond] locked` → 锁屏全屏盖住 dock → Enter `[sessiond] unlocked` |
| B5-pre | gbuf/venus spike（≤1 周，可失败） | gbuf cap 导入导出、fence 各通一次 |
| B5 | GPU 后端 + gbuf + syncobj | 零拷贝上屏、无撕裂 |
| B6 | presentation/color-management | 音画同步可测、HDR 可声明 |
| **B7（已落地）** | 重连与维护切换：`desktop` 断链后进程不退出，重新 `HELLO`（新 epoch）/重建 buffer+surface+window（状态清零，非恢复）；`system::PING` 保活（无应答，只看 `EPIPE`）；连续 3 次连不上进**维护模式**（1s 探测 `svc:ui`，恢复后回重连） | `wireconn` PASS：`svc:ctl` 真实停/起 compd → `[desktop] compd lost; reconnecting` → 第二条 `WORKBENCH READY` 且 pid 与首条相同；`wiremaint` PASS：`disable+stop` → `[desktop] maintenance: compd unavailable` → `enable+start` → `[desktop] maintenance: svc:ui reachable, resuming` → 第二条 READY 同 pid |

### 12.4 S 线：`sessiond`

| 步 | 内容 | 验收 |
|---|---|---|
| S0 | 连 `svc:ui`、开 `svc:session` | `sessiond: ready`；LOCK/UNLOCK 生效 |
| **S0-mini（已落地+cap）** | 连 `svc:ui` + `session_lock(1/2)` + 全屏 `role=lock` 窗口；`svc:session` 票（ACQUIRE→EV_TICKET） | `winshell` PASS（锁屏/口令解锁）；`lock-create ticket=true` |
| S1 | 登录界面（role=lock）+ 认证 + 用户会话 | 从图形登录进桌面 |
| S2 | 锁屏 + 重连编排（**拉起桥**随 W 线搁置） | kill sessiond 不绕过；kill compd 不绕过；重启强制回登录 |
| S3 | ~~桥生命周期（起停、崩溃重启、socket 目录清理）~~——**随 W 线搁置** | 恢复后：桥崩不影响原生应用；重启后 Wayland 程序可重连 |

### 12.5 V 线 / G 线

| 步 | 内容 | 验收 |
|---|---|---|
| V0 | 环境盘点（QEMU venus、宿主 Mesa、blob 特性） | venus context 可建、blob 可用 |
| V1 | 内核 3D 通道（Rust） | 空 command buffer 提交成功 |
| V2 | venus ICD + WSI（**待重定**，见 §17.3）+ 薄 loader | `vkcube` 在 compd 上出画面（不经桥；`forma_surface` 或离屏回拷） |
| V3 | Vulkan 离屏合成 → 导出 → scanout | 1080p60；零拷贝或拷贝回退（V0 定） |

G 线（真机 GPU）暂缓，三条重启条件不变。

### 12.6 H 线：创作使能

| 步 | 内容 | 验收 |
|---|---|---|
| H0 | ~~`imed` + `ime` 接口~~ —— **2026-12-06 拍板：不做**（原生输入只收 ASCII/直接 UTF-8 粘贴，第三方输入法不在首版范围） | 取消，不验收 |
| H1 | `HOTKEY_REGISTER` + MIDI/踏板路由 | 宏/踏板在焦点应用生效，注册需用户确认 |
| H2 | `MOVE_REQUEST` 窗口位置请求 | 多窗口应用能表达布局意图（可被忽略） |
| H3 | 色彩校准（ICC + 输出 LUT） | 校色后 ΔE 达标（真机） |

---

## 13. 内核 ABI

### 13.1 显示（744-751）

| 号 | 名称 | 说明 |
|---|---|---|
| 746 | `SYS_FB_INFO` | 分辨率/stride/格式/buffer/plane |
| 747 | `SYS_FB_CLAIM` | compd 接管显示，console 静默 |
| 748 | `SYS_FB_RELEASE` | 交还 |
| 749 | `SYS_FB_PRESENT` | `(buf, rects, n, fence, target_time, plane)` |
| 750 | `SYS_FB_CURSOR` | 硬件光标 |
| 751 | `SYS_FB_VBLANK` | vblank 时间戳/帧完成订阅 |

### 13.2 会话（763-764）

| 号 | 名称 | 说明 |
|---|---|---|
| 763 | `SYS_SESSION_LOCK` | 锁定位 get/set；内核持有；`set` 仅 root/sessiond |
| 764 | `SYS_SESSION_QUERY` | 会话 id、锁定态、登录用户 |

### 13.3 Buffer / 同步 / 输入（756-762）

`SYS_GBUF_CREATE/MAP`（756/758）、`SYS_FENCE_*`（759）、`SYS_INPUT_SHM`（760）、
`SYS_INPUT_MODE`（761）、`SYS_INPUT_GRAB`（762）。

### 13.4 兼容面（765-767，v4.1 新增；**搁置，未实现**）

> 765 `SYS_MEMFD_CREATE` / 766 `FD_TO_SHM` / 767 `FD_TO_GBUF` 与 `SCM_RIGHTS` 白名单都是桥的
> 前置，随 W 线搁置；代码里尚未落地，推迟成本为零。恢复 W0 时先按本节评审，宁严不宽。

| 号 | 名称 | 说明 |
|---|---|---|
| **765** | **`SYS_MEMFD_CREATE`** | 建匿名共享内存，返回 ShmRegion 的 fd 视图（Wayland shm pool 用） |
| **766** | **`SYS_FD_TO_SHM`** | fd → ShmRegion cap；只接受 memfd/ShmRegion 视图，其余 `EPERM` |
| **767** | **`SYS_FD_TO_GBUF`** | fd → gbuf cap（dmabuf 导入，P2） |

- `SYS_GBUF_EXPORT`（757）保留「导出受限 fd」语义，但**仅供桥的客户端侧**使用；
  原生链路取 cap（`SYS_GBUF_HANDLE` 语义并入 757 的 flags）。
- `SYS_SENDMSG`（28）/`SYS_RECVMSG`（27）在 socket 族实现，`SCM_RIGHTS` 走白名单（§3.3）。

### 13.5 端口块（768-783）

| 号 | 名称 | 说明 |
|---|---|---|
| 768-777 | 现有 port 族 | `CREATE/SEND/RECV/POLL/TRYRECV/ACCEPT/SETOPT/RECV_TIMEOUT/CREATE_EX/SEND_EX` |
| **778** | **`SYS_PORT_PEER`** | 最近一条消息的 `(pid, uid)`；A0 前置 |
| 779-783 | 预留 | 批量投递、取消 |

> 分区：744-767 = 显示/缓冲/输入/会话/兼容面；768-783 = port；784 起 = 命名空间。
> 新增图形 syscall 只在 744-767 取号，实现前在 `abi/src/lib.rs` 按块写注释。

---

## 14. 偏离记录

### 14.1 v3.2 → v4.1 → v4.2

| 变更 | v3.2 | v4.1 | v4.2 |
|---|---|---|---|
| 系统协议 | Wayland socket（wayland-rs 全栈） | 自研 `wire`（port） | 不变 |
| Wayland 的位置 | 系统主干 | **边界翻译器 `wlbridge`** | 不变；**每用户一个实例** |
| X11 | 未讨论 | 不做（`wire-bridge` 独立立项） | **Xwayland 叠在桥上**，第三等公民 |
| 优先级 | 隐式 | 隐式「先保兼容」 | **原生第一**（§1.5 五条硬规则） |
| 窗口语义 | `xdg-shell` + `forma_shell` | `wire/window`；xdg-shell 状态机在桥内 | 不变 |
| 传输 | 全系统 unix+fd | 内部 port；fd 只在桥边界 | 不变（X11 的 fd 收在 Xwayland 内） |
| fd 安全 | §12.3 待评审 | **类型白名单**（shm/gbuf），其余 `EPERM` | 不变 |
| 缓冲 | wl_shm/dmabuf fd 直通 compd | fd → cap，compd 只见 cap | 不变 |
| 会话锁 | `ext-session-lock` | `role=lock` + `svc:session` cap；桥只转译 | 不变 |
| WSI | `VK_KHR_wayland_surface` | 同左（对桥），**不用自研** | 不变 |
| 生态 | stock 程序直接连 compd | stock 程序经桥；原生插件降 P2 | + X11 程序经 Xwayland（E4/W5） |
| 崩溃隔离 | compd 崩 = 全断 | 桥崩只断 Wayland 侧，原生存活 | 另加：Xwayland 崩只断 X11 侧 |
| 协议错误 | 致命断开 | 非致命 `ERROR`（内部）；桥对客户端仍按 wl 语义断开 | 不变 |

> 2026-12-06 的搁置**不改写历史表**：它把上表「Wayland 的位置」「X11」「WSI」「生态」
> 四行从「现行口径」改为「**恢复项**」，其余各行（协议、优先级、fd、锁屏、隔离）不变。

### 14.2 保留

- `Surface + Buffer + Sync + Presentation` 唯一模型；damage/直扫/帧调度。
- 锁屏位内核、compd 重启默认锁定、重连非恢复、不做 VT、恢复模式。
- `SYS_FB_*` / 763 / 输入数据面；V 线 + G 线暂缓；H 线四项。

### 14.3 作废

- `libwlcore` 作为系统协议栈（Wayland 库只进 `wlbridge`，不进 compd）。
- `forma_shell` 五字段白名单（不再是扩展）。
- 「全系统无 fd」的表述——准确说法是「系统主干无 fd，桥边界 fd 白名单」。

---

## 15. 未决项

> 2026-12-06：第 1、11、13、14 条属兼容层，**随 W 线搁置**（不再等结论）；第 2 条已定案
> （每用户一个实例），搁置期不实施。只留第 3–10 条作原生侧未决项。

1. **桥与 compd 的窗口状态同步**：xdg-shell 的 configure 序列与 `wire CONFIGURE` 的一一映射，
   尤其「客户端拒绝尺寸」与「服务端强制 tiling」的冲突规则。
2. ~~桥的进程模型~~：**已定（v4.2）——每用户一个实例**（§3.4）。残余：桥的「状态必须可重建」
   检查项与单点重启时间预算（目标 ≤300ms），进 W0 设计。
3. **`SYS_PORT_PEER` 形态**：只给最近一条，还是每条消息带 cred（后者要改 `PortMessage`）。
4. **事件背压分类**：CONFIGURE 覆盖、FRAME_DONE 丢弃、ERROR 必达，需实测定稿。
5. **shm 映射权限**：客户端写视图 / compd 只读视图是否要 W^X 级隔离。
6. **IME 引擎选型**（H0）：自研 vs 移植 fcitx5；桥侧 `text-input-v3` 的对齐。
7. **拖放语义**：拖动预览、MIME 协商、取消/超时；首版文本+PNG。
8. **无障碍**：AT-SPI 等价层无现成协议，单独立项。
9. **录屏/远程**：capture op 只管拿帧，编码传输另立项。
10. **dmabuf modifier 协商**：venus 是否支持 blob 导出，决定 W3 零拷贝还是拷贝回退。
11. **桥的上游协议版本窗口**：Qt 6.x / GTK 3.24 / Blender 4.2 的 wl 依赖差异。
12. ~~`wire-bridge`（X11）~~：**已改为 W5 的 Xwayland 路线**（§11.6），不再是「独立立项」。
13. **Xwayland 的 syscall 缺口清单**：`SCM_RIGHTS` 的 MIT-SHM/DRI3 语义、`waitpid/SIGCHLD`
    边界、X socket 的抽象路径与权限。W5 开工前必须先出清单，否则会卡在「差一个 syscall」。
14. **Xwayland 与桥的 display 号/生命周期**：`:0` 固定还是动态分配、随桥重启还是独立重启。

---

## 16. 已知问题与处置台账（v4.2 自审）

> 2026-12-06：16.1–16.3、16.6、16.10 属兼容层，**随 W 线搁置**；处置方案保留，恢复时照做。
> 搁置期这些风险面不存在（没有桥就没有桥的单点、攻击面与性能账）。16.7、16.11、16.12 仍有效。

### 16.1 P0 桥是新的单点与新的攻击面

桥持有所有 Wayland 客户端 buffer、输入与 fd 收口权。

**处置**：§3.4 五条硬规则；**每用户一个实例**、非 root；fd 类型白名单；捕获走 compd 授权；
桥崩只影响 Wayland 侧。**残余**：单用户内所有兼容程序仍共享一个桥，桥的内存漏洞等于
拿到该用户全部画面，必须进安全评审并做 fuzz（W0 起每步都跑）；「每客户端一个」的隔离
方案留作后续可选（uids 分桶或 seccomp 沙箱），不作为首版。

### 16.2 P0 双栈的语义漂移

`wire` 与 `xdg-shell` 两套窗口语义，桥负责对齐；一旦某边改了规则，另一边就错位。

**处置**：桥的映射表写成显式文档（`docs/modules/wlbridge-mapping.md`，W0 交付），
每条 wl 接口 → wire op 的字段对应与不可映射项逐条列出；不可映射项必须显式降级（如
xdg-shell 的 `set_min_size` 在策略拒绝时只作为提示）。

**残余**：Qt/GTK 的边角行为（如 popup 抓取、grab 序列）只能靠实测补，测试矩阵会长期存在。

### 16.3 P1 兼容层的性能不可口头保证

多一跳转发，输入延迟与帧节拍都可能退化。

**处置**：§3.6 给了四条可测指标与上限；W1/W3 各测一次并记录；不达标先优化桥
（批量、合并），不允许把桥并进 compd。

**残余**：venus 转发 + 桥转发叠加后，Blender 的帧率可能不达预期；这属于 V 线已知上限，
不能拿虚拟机数据当结论。

### 16.4 P1 内核兼容面是新的权限面

`SYS_FD_TO_SHM/GBUF`、`SCM_RIGHTS` 白名单、`SYS_MEMFD_CREATE` 都是新入口。

**处置**：白名单宁严不宽；`FD_TO_*` 只接受「由本进程持有、且导出时绑定对象」的 fd；
不接受任意 fd 猜测；每条 syscall 带 root/用户权限校验与审计日志。

**残余**：memfd 的「可写共享」语义天然允许同用户进程互写 buffer（Wayland 也是这样），
跨用户隔离靠会话 socket 目录 + uid 校验，需 W1 实测。

### 16.5 P1 协议冻结过早或过晚都错

冻太早，B 线发现缺字段；冻太晚，桥与 compd 一起漂。

**处置**：A2 冻结 v1（只许段尾追加）；B2.5 门禁之后允许一次「批量补字段」的窗口，
之后收紧。冻结记录进 `docs/modules/wire-protocol.md` 的版本表。

**残余**：`wire` 无第三方实现，协议合理性只能靠桥这一侧反向检验（W1 就是第一次检验）。

### 16.6 P2 恢复模式与桥的边界

恢复模式要求「不依赖 compd、不依赖 Wayland」；桥不能在恢复模式里被拉起。

**处置**：§7 的恢复模式只用内核最小显示；sessiond/桥都不在链上；组合键与认证待定。

**残余**：恢复 shell 的最小命令集、认证实现、攻击面仍缺，需与安全评审一起过。

### 16.7 P2 装饰双画

SSD 默认 + 工具包 CSD 可能双装饰，`xdg-decoration` 的协商结果必须被桥正确回传。

**处置**：桥把 `xdg-decoration` 的 `server_side` 结果如实回给客户端；compd 对
`SET_DECORATION` 的拒绝要变成桥侧的 `client_side` 结果，不许沉默。

**B4 已闭环（服务端一侧）**：`CREATE` 的段尾 32 字节带 `deco` 请求，compd 裁决后
立刻回 `EV_DECORATION{granted}`；`popup/menu/tooltip/notification` 一律降级 `none`。
授予 `ssd` 时客户端**只交内容区**（`ATTACH_SURFACE` 把 surface 绑到窗口，位置由
`CONFIGURE` 的 `(x,y+标题栏)` 决定），标题栏、底部分隔线、右上关闭按钮全部由 compd
按 z 序绘制——客户端不再自绘标题栏，因此不存在双画。`winroles` 用例的像素断言
（标题栏 `(56,56,66)`、关闭按钮 `(255,95,87)`、内容区 `(32,64,128)`）就是这条的回归证据。

**残余**：不同工具包默认不同，E0 实测后按客户端类型给默认值；桥一侧的
`xdg-decoration` 映射要等 W3 接上后才算全链闭环。

### 16.8 P2 编号与 ABI 注释尚未落地

§13 的分区（744-767 图形+兼容面、768-783 port、784 起命名空间）仍只在文档里。

**处置**：A0/W0 开工第一件事在 `abi/src/lib.rs` 按块写注释；765-767 与 778 同步登记。

**残余**：改号时必须扫 776 之后有无误插（v3.2 踩过 886/887 撞号）。

### 16.9 P1 「原生第一」缺执行机制（v4.2 新增）

§1.5 给了五条规则，但规则不会自己生效：只要桥的兼容压力一大，最常见的滑坡就是
「先给 `wire` 加个字段让某个 Wayland 程序能跑」，原生协议被迫背兼容包袱。

**处置**：① `wire` 变更必须回答「原生是否也受益」，答不出即拒；② 桥侧的已知限制
写入 `wlbridge-mapping.md` 的「不映射清单」，不因兼容改协议；③ PR/评审模板加一条
「本次改动是否只服务兼容侧」。**残余**：这套是流程约束，没有自动化检查；建议 A2 起在
`libwire` 加接口白名单断言（与 v3.2 §16.7 同款思路）。

### 16.10 P1 X11 是三层翻译，上限最低（v4.2 新增）

X11 → Xwayland → 桥 → `wire` → 显示，四段里三段是翻译。任何一段的语义丢失都会叠加。

**处置**：§11.6 写死五条上限（延迟/GL/剪贴板/3D 创作/崩溃隔离）；E4 只验「能开」；
不承诺 X11 用于创作。**残余**：GLX 依赖 Zink，而 Zink 又依赖 V2/V3 的 Vulkan 成熟度——
X11 的 GL 能力实际被 V 线卡住，不能排期承诺。

### 16.11 P1 §5 的时序与直扫只有设计没有实现（V5 记录）

§5 写的 `vblank → damage → 合成 → present(target_time, fence) → FRAME_DONE →
BUFFER_RELEASE` 是一条带时钟的流水线；V4/V5 实际做到的是「commit 当帧合成一次
+ `fb_blit`」，没有 vblank 节流、没有 fence 等待、`BUFFER_RELEASE` 也没有独立事件。

**已实现**：Vulkan 合成（V4）、窗口阴影与客户端 alpha 裁形（V5）、脏区重合成
（commit 只画 damage 并集，窗口平移只画旧∪新矩形）。

**未实现**：vblank 时钟（内核须提供 vblank 计数/时间戳）、`present(target_time,
fence)` 的节流与 fence 回传、`BUFFER_RELEASE` 生命周期、direct scanout。

**处置**：这些不塞进 compd 的 commit 路径假装「已有」——直扫要求「无遮挡 + 全屏
不透明」，在 Workbench 常驻的桌面上永远不成立；vblank 节流要内核先给出时基，否则
只是客户端自旋。等内核时基与 buffer 生命周期（gbuf/syncobj）到位后再实现，届时
`FRAME_DONE` 载荷里的 `take_rc/blit_rc` 保持不变，只加时序字段。

> **2026-12-09 补充**：直扫目前仍是"设计上留口子、实际不走"；但另一条被漏掉的成本已经量化——
> 每帧同步 `TRANSFER_TO_HOST_2D` 要 1.9–2.5 ms，比"不节流"造成的浪费更大。所以顺序反过来：
> 先做设计提案 0011 §12 第 1 项（双缓冲 + 异步 `TRANSFER`），再做本节的 vblank 节流；
> 两者一起设计，节流参数才有意义（否则限了帧、每帧仍堵在同一条同步命令上）。
>
> **同日夜间更正（0011 §13）**：异步 `TRANSFER` 已实现并实测否定——宿主 `TRANSFER` 与
> `FLUSH` 在同一设备线程串行，客机少等 2ms 只是把排队推后（`fl` 反涨到 1.7ms，拖动每帧
> 9.35 → 12.17ms）；双缓冲因需"镜像 + 两份 TRANSFER"同样否定。改动顺序因此改为：
> 先做 §12 第 2 项（compd 拖动 damage 搬移，压矩形面积），再谈 vblank 节流。
>
> **再更正（0011 §14，2026-12-10）**：上面两条只对 QEMU 见证机成立。实机上**双缓冲已经成立**
> ——compd 的 shm 就是后台，`SYS_FB_BLIT`/`TRANSFER` 是把前台交给线性 FB 或宿主纹理；
> 缺的是 vblank 节奏与零拷贝 page flip（需真 GPU 驱动）。交付方式已在
> `kernel/src/graphics/vga.rs` 显式化为 `PresentKind{texture, flip, direct-bar}`：
> 后端若真换了前台缓冲，`flush_rect` 返回 1，内核交换 `pixels`/`pixels2`（flip 钩子）。
>
> **同日夜（0011 §15）**：`SCANOUT_DIRECT` 已打通，合成器直接画进扫描输出内存
> （`SYS_FB_MAP` 必须映射成**可缓存**，UC 会让 980×648 的一块从 3.2 ms 变 48 ms）。
> 拖动每帧 present 13.7 → 3.5 ms、打字 1.68 → 0.52 ms；`pack`/`fb_blit` 两遍拷贝消掉。
> 注意：`DRAG_WALL_MS` 是探针 `sleep(25)`/步的节奏，**不能当性能指标**。
>
> **闭环（0011 §16，2026-12-10）**：§12 第 2 项「拖动只看露出边条」已落地并默认开启
> （`DRAG_SHIFT = true`）。做法是两阶段：① 目标缓冲里 `memmove`(旧→新)，**必须早于任何合成**；
> ② 合成只发生在"整块 damage − 新矩形"的四条边带里（`present_vk` 的 `clips` 列表），
> 新矩形那块像素任何 quad 都不画。四个实测打回来的坑：memmove 放在合成之后（竖直条纹拖影）、
> 逐行搬移的行序（向下移要倒序，否则斜向鬼影）、边带用 union 而非旧矩形切（漏阴影外沿）、
> 搬移块里带着的指针像素（要补一次 20×20 合成）。
> 本机总量与"整窗重画"同量级（102–273 ms vs 133 ms，QEMU 自身 2× 噪声），价值在把成本
> 从"窗口面积"改成"位移距离"——真机与高刷场景才兑现。打字路径未受影响（0.50 ms/present）。

**残余**：没有节流时高刷新客户端会以 commit 频率满负荷重合成（我们当前只重画
damage，代价随脏区面积走）；需要在 W1 桥接入后按真实提交频率再评估。

### 16.12 P1 窗口管理器「只做一半」到闭环（W-a/W-b/W-c 记录）

B4 只把**协议面**闭环了：窗口能建、装饰能裁决、状态能切、焦点能置。但「点了标题栏拖不动、
边框拉不大、点关闭没反应、没有任务栏、Alt-Tab 无反应、锁不了屏」——这些是用户可感知的
交互缺口，不是协议缺口，所以不能算 B4 完成。

**已实现（三条线一起落地，同一套 compd，不再新起窗口服务器）**：

- **W-a 交互式 WM**（`compd/src/objects.rs`）：按下先走 B4 同一条 `press_focus`（抬升+置焦），
  再按命中区决定 `Close` / 标题栏拖动 / 8 边框 resize（边框 6px，上边框只在标题栏下 1/3 内算
  resize，标题优先）。拖动只在本地改几何并画旧∪新脏区，**松手才发一次 `EV_CONFIGURE`**
  （避免每帧一条配置消息）；Move 时 x 夹到 `[-(w-80), sw-80]`、y 夹到 `[0, sh-TITLEBAR_H]`，
  resize 夹最小 `160×120`。双击标题栏在最大化/还原间切换，用 `float_rect` 记账。
- **W-b 外壳**（`desktop`）：`window::QUERY` 回 `EV_WINDOW_LIST`（count + 每窗 8 字
  `owner,id,x,y,w,h,state,role`，按 z 升序，只列 toplevel/panel，state 合入动态 FOCUSED）；
  **列表变化时 compd 主动推给拥有 panel 的客户端**（`list_cache` diff，不靠轮询）；
  `window::ACTIVATE{owner,id}` 校验发送者必须拥有 panel 窗口（否则 `EPERM`），通过则抬 z、
  置焦、投 `EV_CONFIGURE`。Workbench 底部 1920×40 的 `role=panel` dock 画槽位（`#id`），
  点击槽位按 `(lx-DOCK_PAD)/SLOT_W` 取格发 `ACTIVATE`。Alt-Tab 在 compd 键盘路径拦截
  （`sc=0x0F` + `mods & Alt`），按 z 序切焦点并推新旧 `EV_CONFIGURE`。
- **W-c 会话锁**：内核 `SYS_SESSION_LOCK(763)`（op 0 查询/1 锁定/2 解锁，1/2 仅 root，
  `AtomicU32` 存位）+ `sessiond`（先连 `svc:ui`，连不上不置锁；再 `session_lock(1)`；
  全屏 `role=LOCK`+`deco=NONE` 窗口 + `ATTACH_SURFACE`，画锁屏；Enter → `session_lock(2)`
  → 销毁对象退出）。compd 对 `role=LOCK`：锁位非 1 → `EPERM`；为 1 → 强制全屏、无装饰、
  置焦点。锁定期内其它窗口的指针按下被吞、Alt-Tab 失效、panel 让位、`seat.focus` 同步到锁屏。

**回归**：`winshell` 用例（`winhold` 对端：常驻 SSD 窗口，收到 `EV_CONFIGURE` 打印、
收到 `EV_CLOSE_REQUEST` 打印并退出）串口 + 像素双向断言：dock 底色/槽位色、拖动
`(200,200)→(399,400)`、resize `400→460`、关闭命中、dock 两槽、ACTIVATE 后标题栏/槽位/内容
三点像素、Alt-Tab、锁屏全屏盖住 dock（`(8,10,14)`）、Enter 解锁。像素断言用「抓屏→断言→
失败重抓」的轮询（TCG 下软件 Vulkan 一帧几十~上百 ms，固定 sleep 会随机假失败）。
2026-12-07 全量 GUI 回归 14 例：修复 `wireinput` 用例——B4 把焦点收成窗口级后，裸
`surface::CREATE` 的客户端点上去也拿不到 `seat.focus`，改为 `window::CREATE` +
`ATTACH_SURFACE` 后恢复 PASS（并顺带补触摸断言）。

**残余**：多输出实际摆放、双击还原到多屏（均按"暂时不做"放置）、
`objectui` 接入未开始。`svc:session` cap 认证已于 2026-12-07 落地（见 §6.2）：
锁屏判据 = 内核锁位 + `svc:session` 票主 pid + 随附票 cap，`winshell` PASS。
（touch 已于 2026-12-07 落地：`GET_TOUCH` 注册 + `EV_TOUCH_DOWN/MOTION/UP/FRAME`，
无真触摸设备时由指针按下/拖动/抬起合成单指流，`wireinput` 断言 DOWN→MOTION→UP + 3 条 FRAME。
B7 维护模式同日落地：连续 3 次连不上 compd → `[desktop] maintenance`，1s 探测恢复，
`wiremaint` PASS；重连阈值分两档——首启 `connect_ui` 200 次（10s）、重连 3 次（~150ms），
否则一次失败要卡 10s，"连续 3 次"根本凑不出来。
winshell 第 8 步改用串口模式打命令：Alt-Tab 之后 HID `send-key` 有已知丢键，
桌面收不到后续字符，会让"run sessiond"石沉大海（已复现 3 次）。）
键盘重复已在内核侧落地（2026-12-06，`kbdout::autorepeat_tick`），`winshell`
断言已补（`winhold` 注册 `GET_KEYBOARD` 打印事件，用例用 QMP `hold-time`
按住 1.2s，实测收到 `'a'` × 19）。
**IME 于 2026-12-06 拍板不做**（H0 取消），不再计入残余。

---

## 附：一页速查

- **一条主干**：`wire`（port + cap），compd 只认它；原生应用直连，无 fd。
- **两个翻译（已搁置）**：`wlbridge`（Wayland，每用户一个实例）+ `Xwayland`（X11 叠在桥上）——留档，不启动（§17）。
- **优先级**：原生 > Wayland > X11；兼容不得反向改 `wire`（§1.5 五条）。搁置期只有原生。
- **两处收口**：fd 只在桥/Xwayland 边界（白名单 shm/gbuf，搁置）；锁屏只在 `svc:session` cap。
- **四句边界**：桥不是第二个 compositor；fd 不裸透传；X11 是三层的三层；重连不是恢复。
- **借用七条**：间接渲染、双缓冲 commit、对象/版本、异步事件、damage+feedback、seat/焦点、不碰 scanout。
- **兼容的代价**：多一跳（≤0.3ms/帧，实测）、单点（只断对应兼容侧）、攻击面（fuzz + 白名单）、X11 最慢。
- **生态**：搁置期只跑原生 `wire` 程序；Wayland/X11 的原样运行属恢复项（§17）。
- **WSI**：原「`VK_KHR_wayland_surface` 对桥」随桥失效，V 线开工前重定（§17.3）。
- **门禁**：B2.5（Qt raster 经桥 + 中文）随 W 线冻结，不再阻塞 B4；A2 冻结 `wire` v1 仍然有效。
- **硬前置**：port（已有）+ 778；AF_UNIX / SCM_RIGHTS / `FD_TO_SHM` / X11 的 `waitpid` 全部归 W 线，搁置。

---

## 附二：UI 库资源 `D:\objectui`（ObjectUI）

工作区外的一个独立 Rust UI 库，**本仓库不 vendor、不复制，按需引用**。位置固定：
`D:\objectui`（workspace 根，`Cargo.toml` 里 `members` 25 个 crate）。

它是什么：

- 由 GPUI（Zed `91bf967`）**全融化**而来：`crates/objectui-core` 就是改名后的 GPUI
  内核（`oui::core` 即它），不是 patch 分支；11 个原 zed-internal 闭包 crate
  （`collections` / `refineable` / `scheduler` / `sum_tree` 等）已一并搬进 `crates/`。
- 上层：`objectui-kit`（控件补齐）、`objectui-theme`（token / 亮暗双模）、
  `objectui-dsl` + `objectui-interp` + `objectui-macros`/`codegen`（`.oui` 声明式
  DSL：构建期类型化代码生成 = 生产路径，runtime interpreter = 仅 dev 热重载）、
  `objectui-bridge`（Qt 式业务态↔UI 绑定）、`objectui-animation`、`objectui-render`。
- 后端：`objectui-win32`、`objectui-wayland`（wayland-rs client，不是 Smithay）、
  `objectui-vulkano`（Vulkan 渲染）。
- 工程约定：`edition = "2024"`、`rust-version = "1.85"`、`Apache-2.0`、
  `publish = false`；**没有**任何 `forma` 相关代码或后端。

与 FormaOS 的关系（写清楚，免得以后走偏）：

1. **接入点只有一个**：`crates/objectui-core/src/platform.rs` 的三个 trait —
   `Platform`（126 行，`open_window` 在 162）、`PlatformDisplay`（344）、
   `PlatformWindow`（816，`HasWindowHandle + HasDisplayHandle`）。Workbench 要做的是
   新增一个 **`objectui-forma` 后端**：`PlatformWindow` 的实现落到 `wire`
   （`SURFACE_CREATE/ATTACH/DAMAGE/COMMIT` + 未来的 `seat` 输入事件），
   `PlatformDisplay` 落到 compd 的 `GET_GLOBALS` / 输出枚举。
2. **不采用 `objectui-wayland`**：本项目的原生主干是 `wire`，Wayland 只在
   `wlbridge` 兼容侧出现（§1.5「原生第一」）。formasrc 侧不链接 wayland-rs。
3. **`objectui-vulkano` 留给 M4/M5**：它假设 Vulkan 驱动 + WSI；FormaOS 现在没有
   GPU 栈（`gpu-feasibility.md`），早期 Workbench 走 compd 的 CPU 合成 +
   `fb_blit`，GPU 路径等 `venus`/virtio-gpu 落地后再切。
4. **控件/主题/DSL 可以直接吃**：`objectui-kit` + `objectui-theme` + `.oui` 生成的
   view 函数只依赖 `objectui-core`，与平台后端解耦——所以「先做 Backend，再谈控件」
   的顺序是对的，别反过来先改内核去迁就某个控件。
5. **体积与依赖现实**：25 个 crate、`edition 2024`、`rust-version 1.85`。Forma 用户态
   目前是自定义 target（`x86_64-forma.json`）+ `-Zbuild-std`，`objectui-core` 作为
   依赖进来会牵一大批 `std` 设施（线程、时间、文件），需要先确认 Forma 的
   `std`/`libc` 垫片能否满足；不满足就先只借它的**设计**（控件分层、主题 token、
   `.oui` 结构），实现留在本仓库。

一句话：**控件与主题从这里拿，平台后端从 `wire` 长出来，二者在 `objectui-forma`
汇合；M4 的 `desktop` 文本/像素走 libsystem 的 `fb` 模块（见附四），接入 objectui
排到 M5（先要有 `objectui-forma` 的 `PlatformWindow`/`PlatformDisplay` 实现）。**
注：本仓库**不 vendor、不复制** `D:\objectui`，按需引用；原生主干仍只认 `wire`，
不链 `objectui-wayland`。

### 附二·实况（2026-12-07）：`objectui-forma` + `dockd` 已落地

- **后端**：`D:\objectui\crates\objectui-forma`（9 文件）实现 `Platform`/`PlatformDisplay`/`PlatformWindow`，窗口走 `wire`（shm 预分配 + `SURFACE/COMMIT` + panel 32 字节体 + seat 指针/键盘）；渲染是自研 **CPU 光栅器**（`render.rs`，tiny-skia），不链 `objectui-vulkano`。
- **依赖适配**（不动 core）：`psm` 交叉汇编走 clang + `--target=x86_64-unknown-linux-gnu`（并入 `build.js` 的 `dynamicEnv()`）；`getrandom 0.3.4` fork 到 `third_party/` 加 forma 后端；`libc` 垫片补 `MADV_*`/`MS_*` 与 `madvise`；`libwire` 补 `recv_timeout`。
- **内核**：`sys_mmap` 原先对 `prot == 0`（`PROT_NONE`）返 `EINVAL`，`stacker` 分配栈保护页失败直接 SIGABRT；已放开为合法 POSIX 语义（`stackdemo` 类深递归布局不再崩）。
- **服务**：`userspace/services/dockd`，开机自启（`service.conf` 紧随 desktop），缺失语义已登记 `REMOVABILITY.md`（叶子 optional，缺 desktop 自绘 dock 接管）。
- **视觉**：1920×40 panel，底色 `0x14161c`、焦点槽 `0x3a5a8a`、普通槽 `0x1a1c22`，5 个中文槽（工作台/文件/终端/设置/关于），圆角 6px；中文走 `NotoSansMonoCJKsc` + `MapleMono NF`。
- **交互**：`on_mouse_down` → 焦点切换，经 `wire` seat 指针送达，命中测试在 `objectui-core`。
- **验收**：`boot/test/cases/dockdemo.js` 像素断言「底色 + 焦点槽 + 点击后焦点迁移」三连，`node build.js test dockdemo` PASS。
- **光栅器已知缺口**：渐变/阴影/路径是近似实现；`StartLayer` 裁剪切已用 tiny-skia `Mask` 落地，旋转/子像素仍按轴对齐处理。

## 附三：里程碑实况（2026-12-04）

- **M1** 第一块像素：`BUFFER_CREATE_SHM(cap)` → `SURFACE_CREATE/ATTACH/COMMIT`
  → compd `fb_takeover` + `fb_blit` → `EV_FRAME_DONE`；`wiretest` / `wirepaint` PASS。
- **M2** 合成：z 序、damage 并集、`SURFACE_DAMAGE` 子矩形、owner（pid）命名空间、
  `window::MOVE_REQUEST` 真挪位；`wirezorder` / `wiredamage` / `wiremove` PASS。
- **M3** 输入面：seat 注册（`GET_POINTER`/`GET_KEYBOARD` 带 event cap）、
  `usbmouse` 环 → enter/leave/motion/button、"按下即给焦点 + owner 粒度"、
  760 原始 scancode 队列 → `EV_KEYBOARD_KEY`、软件指针（M3 是点阵实现，B4 已换成
  矢量路径光栅化：黑填充 + 白细边 + 黑色落影）；`wireinput` PASS。
- **M4** 会话自立（`desktop` / **Workbench**）：GUI 会话**不再寄生在 tty/pty 上**。
  sysmgr 按 BootTarget 分流服务表（`target any|gui|tty`）：GUI 目标不起
  `console`/`tty`/`login`，TTY 目标不起 `desktop`。`desktop` 自己连 `svc:ui` 开
  1024×640 surface + window、向 seat 注册键盘（GET_KEYBOARD 时 compd 在无焦点下
  直接把焦点给它）、从 760 收原始 Set-1 scancode 做行编辑（`run/clear/help/exit`、
  Tab 唯一前缀补全、Esc 清行）；`run <app> [args]` 用 `pipe+fork+execve` 起应用，
  读管道输出，一边进本地行缓冲渲染、一边镜像到内核 console（图形目标里这是唯一
  文本通路）；`waitpid(WNOHANG)` 回收并打印退出码。**文本与像素统一由 libsystem
  的 `fb` 模块出**：`fb_set_font_px` / `fb_target_attach`（surface 像素缓冲作为
  进程级渲染目标）/ `fb_target_clear` / `fb_fill_rect` / `fb_text_draw`（基线 +
  `fb_text_measure` 测宽）。`desktop` 不再自带任何字形表，也没有第二套绘制逻辑。
  `workbench` 用例 PASS：`WORKBENCH READY`、无 `login:`、标题栏/正文/文字像素、
  桌面里 `run wirepaint` 后 PASS 标记 + 应用像素。
  `winroles` 用例 PASS：协议面（CREATE/MAX/RESTORE/DECO/FOCUS/POPUP/MOVE）逐条命中，
  并像素验到 SSD 标题栏、关闭按钮、内容区三处。
- **B4** window 全量：`CREATE` 段尾 32 字节（`role/parent/flags/deco`）、
  `ATTACH_SURFACE`/`RAISE`/`FOCUS`/`SET_GROUP`/`SET_OUTPUT`、`CONFIGURE` 带 `state`、
  `EV_DECORATION` 裁决回传；状态机 最大化/全屏/平铺/还原，焦点位由点击与 `FOCUS` 请求
  合入并主动推给新旧两个 owner；SSD 标题栏由 compd 画（客户端只交内容区，无双画）；
  指针改为**矢量资源**（`CURSOR_PATH` 多边形，4×4 超采样光栅化：黑填充、1.4px 白边、
  右下落影 2px），不再是字符点阵。会话开场写明可用程序清单（`/Apps/system/tests` +
  `/Apps/system` 里 `X_OK` 可执行的都列出来，`programs`/`ls` 可重列）。
- 尚未开始：IME、touch/axis、多输出实际摆放（`SET_OUTPUT` 目前只记账）、
  `objectui` 接入（等 `objectui-forma` 后端）。
- **键盘重复已在 2026-12-06 落地内核侧**（`kernel/src/platform/kbdout.rs` 的 `autorepeat_tick`，
  与 Linux 输入层同位置；含 break 丢失后的封顶保护），`winshell` 的长按断言尚未补。
- **W-a/W-b/W-c**（B4 之后的三件交互事，同一次闭环）：标题栏拖动 / 8 边框 resize /
  关闭按钮命中（松手才发 `EV_CONFIGURE`，拖动中只画旧∪新脏区）、dock 任务栏 +
  `QUERY`/`EV_WINDOW_LIST`/`ACTIVATE` + panel 权限校验、Alt-Tab 切焦点、
  `SYS_SESSION_LOCK` + `sessiond` 全屏 `role=lock` 锁屏（锁定期吞指针、禁 Alt-Tab、
  panel 让位、键盘归锁屏）。细节见 §16.12。

全绿命令：`node build.js test wiretest wirecompd wirepaint wirepair wirezorder
wiredamage wiremove wireinput workbench wineshape winroles winshell`
（12/12 PASS，单用例 13–53 s；`winshell` 另需 `winhold` 对端程序）。

GUI 目标用例的驱动方式已改：`vm.inputMode='hid'` → `vm.type('run <app>')` →
`vm.key('ret')`，再等串口里应用自己的 PASS 标记；`waitPrompt` 只对 TTY 目标有效。
TTY 目标（`wiretest`/`wirecompd`）仍走串口 shell，作为分流另一侧的回归。

## 附四：libsystem 的渲染分层（2026-12-04 定稿）

原来 `fbconsole` 一个模块里混了两件事：console 的终端语义（滚动、选区、光标、
SGR、UCR、占位框）和“把字形画进一块像素缓冲”。前者只属于 console，后者是
所有要出字的进程都需要的。拆法：

- **`libsystem::fb`** — 唯一的 framebuffer 渲染模块。
  - `alpha_blend`：全库唯一实现（`fbconsole` 转发，不再各写一份）。
  - `GlyphStyle{fg,bg,bold,italic,dim,squeeze}` + `Canvas{buf,stride,clip_w,clip_h,row_base}`：
    `fill_rect`、`glyph`（保留 console 的基线/格内居中/xbearing/合成粗体/斜体 shear/
    宽松字符压缩语义）、`text`（按 advance 比例排版）、`text_width`。
    **裁剪以画布边界为准**，不按单个字形宽度裁（早期把 `cell_w` 传成 `g.w` 会把
    首字之后全部裁掉，是 `workbench` 文字像素为 0 的根因）。
  - 进程级渲染目标 C ABI：`fb_target_attach/clear`、`fb_fill_rect`、`fb_text_draw`、
    `fb_text_measure`、`fb_font_px`、`fb_set_font_px`。desktop 与 console 都走这一层。
- **`libsystem::fbconsole`** — 只留 console 语义：band 管理、换行/滚动、UCR/SGR、
  选区与光标、下划线、占位框；出字时构造 `fb::Canvas` 并调用 `cv.glyph()`。
- **字体** — `font` 仍是唯一字体栈（`px()`/`cell_advance_px()` 新增），
  `fb` 不缓存第二份字形表。

约束：desktop 不得再引入 `font8x16` 之类私有字形数据，也不得自己实现
`draw_char/draw_str`；出字只有 `fb_text_draw` 一条路径。

---

## 17. 兼容层搁置（2026-12-06 拍板）

### 17.1 决定

- **Wayland**（`wlbridge`，W 线 W0–W4）与 **X11**（Xwayland，W5）**暂时搁置**：不排期、不占人力、
  不接入启动链、不做 B2.5 门禁。
- 「暂时」≠「放弃」：设计全部留档（§3、§11、§12.2、`wlbridge-mapping.md`、`b2.5-acceptance.md`），
  代码一行不删、不新增。**实际上 W 线尚未写代码**（`userspace` 下没有 `wlbridge`），
  所以搁置对代码的影响为零，只是把排期与门禁撤下。
- 拍板 #2「必须兼容 Wayland/X11」由「首版必须」降为「**恢复项**」；恢复前系统是**原生单栈**。
- 本条不修改 `wire` 的任何语义；原生路径（A/B/S/H 线）照原计划推进。

### 17.2 连带影响（已在上文就地标注）

| 处 | 原口径 | 现口径 |
|---|---|---|
| §12.2 W 线 | 与 A/B 并行 | 全线冻结；表内步骤仅作恢复排期底稿 |
| B2.5 生态门禁 | 未放行阻塞 B4 | 随 W 线冻结；B4/B4a–c 已完成，不再受它阻塞（`b2.5-acceptance.md` 标 `SHELVED`） |
| §6.1 启动链 | 登录后拉桥，Wayland/X11 应用并入 | 只到 Workbench + 原生应用；桥与 Xwayland 不插回 |
| §13.4 内核兼容面 765–767 | v4.1 新增，W0 前置 | 缓上（**代码里本就没落地**，推迟成本为零）；`SCM_RIGHTS` 白名单不评审 |
| §15 未决项 1/11/13/14 | 待定 | 随桥挂起；第 2 条已定案但不实施 |
| §16.1–3、16.6、16.10 | 桥风险与处置 | 方案留档，恢复时照做；搁置期无此风险面 |
| V 线 V2 的 WSI | `VK_KHR_wayland_surface`（对桥） | 失效，须先重定（§17.3） |
| A0 硬前置 | port + 778 + AF_UNIX + SCM_RIGHTS | **收缩为 port + 778**，A0 可独立开工 |
| 生态验收 E0–E4 | 按档推进 | 冻结；恢复后从 E0 起 |

### 17.3 两个必须重新拍板的点（搁置的直接后果）

1. **V 线 WSI**：桥不在，`VK_KHR_wayland_surface` 没有对端。三条路，V2 开工前必须选一条：
   - `VK_KHR_forma_surface` 自研（原 P2 升为**唯一原生路径**，代价是自写 WSI 扩展）；
   - **离屏渲染 + `SYS_FB_BLIT` 回拷**（先能用，简单，性能差，1080p60 可能保不住）；
   - venus 换 headless surface（看 Mesa 是否给 `VK_EXT_headless_surface`，不保证）。
2. **「外来程序」的产品承诺**：首版只跑自研/`wire` 程序。若将来只是要「能跑 Qt」这个门面，
   最短路径已不是整座桥，而是 **Qt QPA 插件**（只覆盖 Qt，约 8–12 人周）——这与 §11.1 的
   旧判断相反，因为桥的 14–22 人周加长期兼容债，在「只要一个门面」的场景不划算。

### 17.4 恢复条件（满足任一即重新评估）

- 需要在 FormaOS 上跑**第三方成品软件**（不是自研 demo），且覆盖 ≥3 类工具包；或
- 生态推广成为明确目标（要对外发 SDK / 预装）；或
- A/B/S/H 线全部收口、原生无阻塞项，人力出现空档。

恢复时从 **W0** 重开：先补 AF_UNIX + `SENDMSG/RECVMSG` + `SCM_RIGHTS` 白名单（§3.3 / §13.4），
再按 §12.2 表推进；§16 的处置项逐条回填；B2.5 门禁恢复为「进 B4 的前置」——虽然 B4 已过，
但恢复兼容后必须补跑一次，否则桥的窗口语义没有验收锚点。

**搁置期的验收面**：只有原生用例（当前 12 例）+ 以后新增的原生用例；不设任何兼容类用例。

### 附二·实况（续 2026-12-07）：`workbench` 图形壳上屏

`desktop` 从 service.conf 换出，新的 `workbench`（`userspace/apps/workbench`）用 ObjectUI 画
1024→800×520 常规窗口（`WindowKind::Normal` + 显式 `window_bounds`），标题栏 + 四张应用卡 + 状态栏；
点卡片 `fork/execve` 拉起对应程序（`/Apps/system/{cmd}/{cmd}`）。命令行不再内嵌，交给 `terminal`。

验收：`node boot/test/run_tests.js workbench` PASS（约 20–30 s）；`dockdemo` 仍 PASS。

#### 这轮定位并修掉的四个渲染/内核问题

| # | 现场 | 根因 | 修法 |
|---|------|------|------|
| 1 | 应用卡整块变成 `0x24262e`，卡内图标和文字全不见 | gpui 的边框是**内容之后**单独一遍 Quad，四条边各一条且 `bounds` 都是整块；我在圆角分支里「整块 path 填边框色」，把子元素盖掉 | 无背景的纯边框 Quad 改成**描边成环**（新增 `Rasterizer::stroke_path`），有背景的仍走「外圈边框 + 内圈背景」 |
| 2 | 「工作台」显示成「工作」、terminal 显示成 teng | gpui text run 的层宽是 shaping 的**小数 advance 和**，按整数像素裁会吃掉最后一个字的墨迹 | `StartLayer` 的裁剪矩形四边各外扩 1 px（不影响布局，只不吃字形边缘） |
| 3 | 卡片图标被压成 40×18 | 卡高 120、内边距 14、gap 10：40+10+行高+10+行高 ≈ 100 > 92，flex 收缩压扁图标 | 卡高 134、gap 8 |
| 4 | workbench 首帧前内核 panic：`vmm_kernel.rs:75 out of low memory for physical-map page tables` | **256 MB 内存**下 compd 初始化 framebuffer/vulkan 时把低区帧吃干（panic 现场 PID=5 compd，cr2 对应 pte=0 而邻页已落在 `0x0fe1c000` 高位帧） | GUI 用例统一 `mem:'512M'`：512 MB 下 compd `backend=vulkan target=1920x1080` 正常，CPU 合成路径也正常 |

#### 时序（用例必须等的两件事）

1. compd 的 framebuffer/vulkan 场景是**懒初始化**的：启动后约 20 s 才在心跳里打出 `size=1920x1080`；
2. 真的有窗口合成过一帧之前，心跳的 `lrect=0x0`。用例要等 `size=1920x1080` **且** `lrect` 非 `0x0` 再截图，
   并且截图按"三处取样全中"重拍（模式切换那一两帧的 PPM 头尺寸会不对）。

点卡片后不能再用像素断言选中态：被点开的程序（`editor`）会在同一块屏幕上立刻开自己的窗，取样点拍到的是它。
选中态改用 shell 自己打的 `[workbench] select N` + `[workbench] launch <cmd> -> pid` 两条串口证据。

#### 仍然挂着的（非本节目标）

- 渐变/阴影仍是近似实现，旋转与子像素轴对齐未实现；
- dock 点击只切焦点、不启动程序（IPC 未接）；
- `desktop` 二进制仍在 programs 里（`required:true` 会被构建），彻底移除待拍板。

### 附二·实况（续 2026-12-07 晚）：交互失灵的真因是"damage 被提前清掉"

现场：`dockdemo` 点击槽位后焦点槽不变色（`26,28,34`），鼠标划过卡片也没有任何视觉反馈。
逐层取证（compd `btn` 命中日志 → 客户端 `[forma] btn` → dockd `mousedown slot 2` → `render focus=2`
→ 编码列表确有 7 个图元变化）后，问题不在输入、不在 notify、不在编码，而在 `compd`：

1. `raster_scene()` 结束时把 surface 的 `dmg`/`dmg_rects` **清掉**（"光栅器用完即清"）；
2. `COMMIT | SUBMIT_SCENE` 分支是在 `raster_scene()` **之后**才读 `had_dmg = s.dmg.is_some()`；
3. 于是每个"真有变化"的帧都判成空帧，走 `if !whole && !had_dmg && dmg_capable { 回 FRAME_DONE }`
   ——不合成、不上屏。**界面永远停在首帧**。

修法：进入 COMMIT 分支时先把 `(dmg, dmg_rects, dmg_capable)` 抄成局部快照，后续全部用快照；
`raster_scene` 继续按自己的那份 damage 限范围光栅。修后 `dockdemo` PASS（点击后 slot2 = `58,90,138`、
slot0 回落 `26,28,34`），`workbench` PASS。

**同时砍掉的两笔固定开销**：

| 项 | 原来 | 现在 |
|---|---|---|
| 空闲/无变化帧 | `request_frame` 带 `require_presentation: true`，gpui 每 2 ms 把**缓存场景**重发一次（编码 + 逐图元比对白跑 ~500 次/秒） | 改 `false`：只有 invalidator 脏了才真重画，空闲零编码 |
| 光标移动 | 老位置无指针重合成 + 新位置再合成，两次 blit，屏幕必经"指针消失"中间态（闪烁） | 老/新并成一个矩形、**一次** present；同位置直接返回 |

实测（WHPX + `-cpu qemu64`，512 MB）：鼠标在卡片间移动 18 次，compd `pr=36`（指针 18 + 内容 18），
单次 `pms≈3.7 ms`，damage 矩形 `285×26 / 506×147 / 426×185` 量级（不再是整窗 `800×520`）；
截图复验（`D:\wb_shot.png`）无黑块、无花屏，中文末字完整。

加速器：`FORMA_QEMU_ACCEL` 默认 **WHPX**（`-accel whpx` + `-cpu qemu64`）。`-cpu max`/`host` 会在
OVMF `PlatformPei` 崩，`qemu64` 可跑；`FORMA_QEMU_ACCEL=tcg` 仍可强制回 TCG（配 `-cpu max`）。
`workbench` 40–44 s → 10–13 s，`dockdemo` 13 s 级。

### 附二·实况（续 2026-12-07 夜）：`terminal` 迁到 ObjectUI，damage 改多重集差分

`userspace/apps/terminal` 整条链路换到 ObjectUI：`pty`（`session.rs`）与 VT 解析（`vt.rs`）
只产出 `Cell` 网格，渲染侧把它组织成元素树，`objectui-forma` 编码成显示列表交给 compd，
终端自己不再算像素。三个标签页 + 滚动缓冲（Shift+PageUp/Down）+ `+` 新建，键盘走
`objectui_forma::set_raw_key_sink`（pty 需要精确字节，不能从 Keystroke 反推）。

#### 这轮修掉的三件事

| # | 现场 | 根因 | 修法 |
|---|------|------|------|
| 1 | 块光标永远画在**行尾**，不在输入位置 | 光标是行 div 的最后一个子元素，flex 顺排就排到最后 | 行改固定格网：每段 run `.absolute().left(col*CELL_W).w(cells*CELL_W)`；光标按真实列把该段**切成三段**，中间那段反色成实心块 |
| 2 | 中英混排一路错位、末字被裁 | 文字节点宽度由 shaping 的 advance 决定，CJK 是 2 格但 advance ≠ 2×CELL_W | 宽度改成 `格数 × CELL_W`，位置由列号算出；宽字靠"下一格是 `\0`"判定占 2 格 |
| 3 | 终端开着就一直烧 CPU，每帧把 980×620 整窗重光栅 | 渲染里 `poll() + cx.notify()` 每帧无条件跑，元素树每帧重建、整帧编码 | 改成自续 tick（12 ms 节流）+ **只在有变化时 notify**：空闲时 gpui 不排渲染，整帧成本为零 |

#### damage 不再是"逐位置比对"

元素树每帧重建，图元**条数**会随内容增减（空白行不生成 run、光标遮挡一格就少一段）。
原来的 diff 在"条数不等"或"第 i 条对不上"时直接退回整窗 damage——终端每敲一个字都要重光栅
980×620（`sm=65ms`）。

改为**多重集差分**：每个图元折成一个稳定指纹（`tag` + 半像素量化包围盒 + 内容哈希，
三角网格只取 `tag`+包围盒），前后两帧用 `HashMap` 做计数差分，只把真正多出/缺少的图元
包围盒并成 damage。与条数、顺序无关，O(n) 且跨帧复用同一个 map，不额外分配。

实测（WHPX，512 MB，`terminal` 用例）：打字帧 `dmg=832x23`（一行）→ `sm=2ms`；
滚动/切标签时才出现 `962x250` 级别；`pr=47 / pms=321ms`（20 s 全程）。
`workbench` 9.7 s、`dockdemo` 12.3 s、`terminal` 19.8 s，三例全 PASS。

`terminal` 用例本身也修了两处：`mem` 补到 512 MB（256 MB 下 compd 初始化 framebuffer
直接 `out of low memory`），`+` 的点击坐标按实测布局改到 `WIN_X+110`，并把"新标签已开"的
判据放宽到"串口新增部分出现 `pts2`"——串口是多进程共写，`[terminal] tab open n=2`
这一行会被别的进程打印插进来甚至整行吞掉（实测见过 `tab open n=[terminal] child setsid=14`）。

### 附二·实况（续 2026-12-07 深夜）：指针跟手、窗口能关、"点卡片很久才出窗口"的三个真因

用户报的三个体感问题，逐条取证后的结论都很具体，和"编译没开优化 / 没走 GPU"无关。

#### 1. 鼠标不跟手：一条报表一次 `present` + 空闲退避把指针锁在 60 Hz

`compd` 的指针环是 `while let Some(report) = m.next()`，循环体里每收一条报表就
`objects.cursor_move(x, y)`——而它内部是**同步合成 + 上屏**（一次 3–5 ms）。鼠标一快，
一帧输入里就有十几条报表，于是指针的推进速率被"报表数 × 4 ms"锁死，肉眼就是拖尾。

另外主循环的空闲退避判活条件是 `n>=0 || 键盘字节数变化`，**鼠标报表不算活动**：纯移动
鼠标时 4 圈之后超时退到 16 ms，指针被锁在 ~60 Hz，还带 16 ms 量化抖动。

修法两处：
- 指针拆成 `cursor_set`（只记位置，记住本轮起点）与 `cursor_flush`（**一轮排空只呈现一次**）。
  位移小时老/新并成一个矩形一次 `present`；位移大时并集面积随距离增长，改成两个 26×26
  小方块各画一次（`hide_cursor` 让老位置那块不画指针），代价与移动距离无关。
- 拖动窗口同理：`pointer_motion` 只改几何，`drag_flush` 一次排空合一次（以前每条报表按
  "旧∪新"整窗重合成，拖窗口像幻灯片）。
- 主循环判活把"收到鼠标报表"也算进去，鼠标一动超时就回到 1 ms。

实测（`D:\sweep.js`，连发 120 步、步间 15 ms）：`dPR=77 / dPMS=21ms`（每次呈现 0.27 ms，
38 次/秒），落点 `target=(1152,272) got=(1151,271)`——**差 1 px**。改前同一条路径是
"120 次 present ≈ 500 ms 光栅"。

#### 2. 窗口关不掉：没有关闭按钮，而且 `EV_CLOSE_REQUEST` 客户端直接丢

两层原因叠在一起：
- `objectui-forma` 一直发 **16 字节**的 `window::CREATE`，按协议等于声明 "CSD（客户端自己
  画标题栏）"。可客户端根本没画标题栏，compd 又只对 `deco=SSD` 的窗口画标题栏和关闭框
  ——**屏幕上压根没有 X**。现在 toplevel 统一按 SSD 开窗（32 字节 body，`deco=SSD`），
  窗口矩形高 = 内容 + 28 px 标题栏，surface 落在 `y+28`，compd 的内容裁剪框正好等于内容区，
  拖动/双击最大化也随之生效。
- 即使命中了关闭框，`FormaWindow::handle_message` 里**没有 `EV_CLOSE_REQUEST` 分支**，
  事件收到就丢。现在收到即 `window::DESTROY` + 进程退出标志。
  注意**不能在这里同步调 gpui 的 `on_close`**：它内部走 `WindowHandle::update`，而我们正处在
  平台事件循环里（App 借用栈还没退出），实测会卡死——窗口没摘掉、后面的 DESTROY 也永远走不到，
  现场就是"点了 X 什么都不发生、进程还活着"。所以直接做"销毁窗口 + 退出进程"。
- `compd` 侧两处补齐：`window::DESTROY` 原来只摘窗口、**不摘它挂的 surface**，内容 surface
  会继续自己上屏，留下"没有标题栏的一块残留画面"；现在连带 surface 一起下线并按外扩矩形重合成。
  `system::GOODBYE` 原来只摘客户端登记，**进程走了窗口还钉在屏上**；现在 `objects.drop_owner`
  把该进程的窗口/surface/buffer 全摘掉并重合成桌面。
- 关闭框的绘制 y 原来用裁剪过的 `ry0+9`，damage 只覆盖半截标题栏时按钮会往下漂；
  改成用整窗的 `by+9`。

`terminal` 用例补了第 4 步：点右上关闭框 → 画面整块露出下面的工作台背景（`0x101014`），
并核对串口确实出现过 `[compd] close-request owner=`。

#### 3. "点击很久才呼出窗口"：不是字体、也不是子进程冷启动

冷启动打点（`[terminal] svc:ui connected t=` / `first frame t=`、`[forma] init`、`[text] init`）：
终端从 `exec` 进来到连上 `svc:ui` 是 **161 ms**，出首帧 **210 ms**；字体栈（Lilex 内嵌 +
16 MB Noto CJK OTF）总耗时 **≈300 ms**（`parse` 几乎为 0，主要花在读盘与建库）。
所以那"好几秒"来自输入链路本身：指针/点击事件排在一次次 `present` 后面，加上空闲退避
16 ms 的量化。指针路径修完，点卡片的响应随之回到百毫秒级。

#### 顺带：dock 变成真的任务栏

槽位不再写死五个名字，而是 `EV_WINDOW_LIST`（末尾追加了 `u32 len + utf8` 的标题块，
`window::SET_TITLE` 存进 `Window.title`）里每个 toplevel 一个槽；点槽位发
`window::ACTIVATE`（compd 只受理拥有 `role=panel` 窗口的发送者），把目标窗口抬到最高并给焦点。
工作台/终端各自在首帧 `set_window_title`，所以槽位显示「工作台」「终端」。
一个窗口都没有时退回默认入口名（仅视觉反馈，不假装能启动）。

`objectui-forma` 里对应加了 `FormaPlatform::window_list()` / `shell_activate(owner,id)`，
并在列表变化时用 `RequestFrameOptions{force_render:true}` 逼外壳重排一次
（`require_presentation` 必须是 false，否则空闲又会回到"每 2 ms 重发缓存场景"）。

四例实测（WHPX，512 MB）：`workbench` 9.0 s、`dockdemo` 12.2 s、`terminal` 21.0 s 全 PASS。

### 附二·实况（续 2026-12-07 收尾）：按 Windows DWM / macOS WindowServer 的分工重切三条边界

口径就是那张对比表的三个格子：**应用自己画进自己的后备缓冲**、**合成器每帧只贴一张纹理**、
**指针是独立平面**。之前是"客户端交显示列表、compd 光栅化"，所有像素成本都压在合成器上，
窗口内容一脏就整窗重光栅，指针一动就要重合成窗口内容——这三件事全是那份分工错位带来的。

#### 1. 应用侧后备缓冲（redirection surface / backing store）

`objectui-forma` 不再为窗口建 512 KiB 的显示列表 shm，也不再发 `surface::SUBMIT_SCENE`。
窗口只剩一张 `w*h*4` 的像素 shm，**这张就是它的 redirection surface**：

- `present()` 仍用 `Encoder` 编码（damage 差分保留：多重集指纹算出真正脏的包围盒），
  但**在本进程里**用 `scene::Raster` 光栅——`Raster` 跨帧保留（字形贴图缓存不重建），
  `begin_frame(Some(dmg))` 只清、只画脏的那块，然后把 premultiplied RGBA 只回写脏矩形
  （半透明按 source-over 叠在缓冲已有像素上，`a==0` 保留原值），最后只发
  `surface::DAMAGE + surface::COMMIT`。
- 光栅矩形与 DAMAGE 矩形必须是**同一个整数矩形**（`floor` 起点、`ceil` 终点后 clamp），
  否则"多写的像素合成器不呈现、多报的 damage 没人画"。
- 布局尺寸可能比 shm 大一截（窗口矩形含 28 px 标题栏）：`FormaWindow` 记 `buf_w/buf_h`
  为权威尺寸，`present()`/`resize()`/`EV_CONFIGURE` 一律 clamp 到它。**这一条是血换的**：
  按布局尺寸索引后备缓冲会越过 shm 一页直接 `#PF`，进程无声退出，现象是"终端收不到键、
  心跳冻结"，串口里只留一行 `EXC_PF ring-3 unresolvable fault`。

#### 2. compd 只做纹理合成

`objects.rs` 里约 160 行的 `raster_scene()`、`Surface.list_ptr/list_cap/raster`
三个字段、`SET_SCENE_BUF` / `SUBMIT_SCENE` 两个分支全部删除，`Cargo.toml` 去掉 `scene`
依赖。合成路径本来就是"每窗一个带纹理四边形"：`Image::from_ptr` 零拷贝采样客户端 shm，
配 `tex_pipe`（XRGB）/`argb_pipe`（alpha 裁形）/`plain_pipe`（指针）/`shadow_pipe`，
最后从整屏离屏 image 按 damage 打包 `fb_blit`。心跳里的 `q=` 就是本帧贴了几张窗口纹理。

#### 3. 指针独立平面（硬件光标平面的软件等价物）

`Objects` 新增 `cursor_bg / cursor_bg_at / cursor_bg_valid`：屏上那 26×26 一块的**底图**
（桌面 + 窗口内容，不含指针）。移动指针 = 贴回旧底图 + 存新底图 + 画指针 + 只 `fb_blit`
这一小块，**不重合成任何窗口内容**，成本与屏幕内容无关。底图失效的唯一条件是窗口内容
重合成覆盖过那一块（`present()` 里做矩形相交判定 → `cursor_bg_valid = false`），
此时退回"那一块重新合成一次（不画指针）"，代价有界且很少发生。

实测（WHPX，512 MB）：

| 指标 | 改前 | 改后 |
|---|---|---|
| 120 步横扫触发的窗口合成次数 `dPR` | 77 | **0** |
| 指针上屏次数 `dCP` / 总耗时 | — | 79 次 / **4 ms**（每次 0.05 ms） |
| 落点误差 | 1 px | 1 px（`FOLLOWS`） |

底图恢复精度（`D:\cursorplane.js`，指针压进窗口内容再移开）：覆盖时该点色差 152、
移开后与原内容**逐通道误差 0**、整个 26×26 块最坏差 0（无残影），新位置 165 个非桌面像素
（指针确实画在新位置）。

#### 4. 输入 / 呈现解耦

- 输入事件本来就直接 `send_to` 目标客户端，从不排队等呈现；一轮输入排空后
  `drag_flush()` + `cursor_flush()` 各一次，拖动与指针位移都不再按报表计费。
- 主循环每轮**只处理一条客户端消息**再轮询输入，消息风暴不会把键盘队列饿死
  （块内 `continue` 已统一改成 `break 'msg`，输入轮询每轮必跑）。
- 鼠标报表计入判活：纯移动鼠标不再退避到 16 ms。
- 键盘队列不受显示尺寸门控（`size()` 为 0 时指针换算跳过，键盘照取）。

#### 验收

`workbench` 10.3 s、`dockdemo` 12.4 s、`terminal` 20.5 s 全 PASS（build84）。
`dockdemo` 偶发一次"焦点槽位还是普通色"是首帧/焦点通知的竞态（重跑 PASS），
用例本身按"抓屏→断言→重抓"轮询，不受影响。




## 终端 UI：样式一律 `.oui`（2026-12-07）

`userspace/apps/terminal/src/view.oui` 是终端全部样式的唯一来源：

- `TermShell`：根背景（`background-color = ctl.bg_color`，运行期可换）+ 标签栏
  （标签项/关闭钮/新建钮/设置钮，选中态用 `if i == ctl.active` 切两套字面量）。
  字符网格与设置面板通过 slot（`<< body` / `<< overlay`）注入 —— 逐格绝对定位
  只能 Rust 算，DSL 表达不了。
- `TermSettings`：外观设置面板。字体/字号/背景三项都是「`-`/`+` 按钮 + 可下拉
  列表栏」双通道；列表默认收起，点当前值那一格展开（`ctl.toggle_*`），点选项
  落地并自动收起（`ctl.set_*`）。

### 两条必须遵守的框架事实

1. **`.oui` 视图不能读正在渲染的实体**。`render` 在 `cx` 被独占借用时执行，
   视图里 `ctl.read(cx)` 再读同一个实体就是 double lease，直接 panic
   （`cannot read … while it is already being updated`）。所以每个组件配一个
   **独立控制器实体**（`ShellCtl` / `PanelCtl`）：render 前把数据拍成快照推给
   控制器（`apply`），视图只读控制器，动作再 `update` 回 `Term`。
2. **`dsl!` 生成文件内全部 component**，`component = Name` 只做存在性校验；
   一个 `.oui` 文件只能调用一次宏，否则 `defined multiple times`。

### 为此改的 codegen

`objectui-codegen/src/dsl.rs::gen_color_expr` 现在接受成员表达式
（`bg = ctl.bg_color` → `Fill::from(ctl.read(cx).bg_color())`）：运行期可换的
配色（如终端背景预设、用户手改 settings.conf）不可能写成字面量。
返回值用 `objectui_core::Rgba`（`Fill: From<Rgba>`）。
