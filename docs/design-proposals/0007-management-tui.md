# 0007 devmgr / sysmgr 管理界面（前台程序）

> 状态：设计稿，2026-11-19；2026-11-26 交互对齐 `textkit`（0008）。本文是
> devmgr / sysmgr 前台管理程序的唯一 UI/交互基线；实现前先改本文，再改代码。
>
> UI 基线：与 `userspace/tools/config` 相同的 `textkit` 帧、页栈、底栏、鼠标
> 与模态确认；区别仅在于所有动作改成“Space/Enter 进入操作项，再用 ←/→
> 切换值或 Enter 执行”的两段式操作列表，不使用字母动作快捷键。
> 设计细节见 `docs/design-proposals/0008-textkit.md`。

## 0. 一句话

`devmgr` 和 `sysmgr` 仍然分别是 `/dev`、`/sys` 的服务化后端；同一个二进制在
shell 前台运行时提供全屏管理 TUI，由 init/sysmgr 以 `FORMA_SERVICE` 拉起时
才作为常驻 daemon。`devlist` 不再作为命令或页面名存在。

## 1. 定位与边界

| 组件 | 后端职责 | 前台职责 |
|---|---|---|
| `sysmgr` | `/sys` 转发、服务生命周期、依赖/顺序、故障恢复 | 服务列表、状态、启停、enable/order、依赖、日志 |
| `devmgr` | `/dev` 转发、设备枚举、设备与驱动的绑定关系、设备重置 | 设备表、驱动运行态视图、`/dev` 命名空间、**驱动 start/stop/restart**、bind/unbind/reset |
| `fpm` | 驱动包安装/移除/升级/验签、版本文件与回滚 | 驱动**包**增删/版本/验签的唯一入口；不直接启停运行实例 |

明确不做：

- 不把 `sysmgr` 变成通用进程管理器（不管理任意用户进程）。
- 不把 `devmgr` 变成 GUI 设备管理器；只做字符界面。
- 不重新引入 `devlist` 可执行文件、bundle 或子命令名。
- 不在前台程序里复制 daemon 状态；所有写操作经 daemon 的 IPC。

## 2. 入口与二进制

两个二进制保留在 `/System/bin`：

```text
/System/bin/sysmgr
/System/bin/devmgr
/Apps/system/service          -> 硬链接到 /System/bin/sysmgr（argv[0]=="service"）
/Apps/system/tools/service    -> 同一 inode（PATH 中的 service）
```

判定顺序：

```text
FORMA_SERVICE == sysmgr/devmgr  -> daemon 模式（只由 init/sysmgr 设置）
有子命令                        -> CLI 模式
无参数                          -> 全屏管理 TUI
```

- `service` 是 sysmgr 的多调用别名；`service` 无参数进入 **sysmgr 服务 TUI**。
- `fpm service` 只保留兼容转发：打印弃用提示后转给 sysmgr；不再读写服务状态。
- `devmgr devices` 是设备表的唯一命令名；`devlist` 不存在。

## 3. 数据模型

### 3.1 service.conf 字段

在现有 `service.conf` 行格式上新增：

```text
name  path  restart  [pipefrom] [bindclass] [args]
      [uid <n>] [gid <n>] [after <path>]
      [enabled <bool>] [order <n>] [owner <uid|name>]
```

- `owner`：允许启停该服务的用户；缺省为 root。`owner` 不是运行身份
  （运行身份仍是 `uid/gid`）。
- `enabled`：boot 是否启动；只有 root 可改。
- `order`：boot 顺序；只有 root 可改。
- 未知字段保留，config/sysmgr 都不得丢弃。

### 3.2 运行状态

`sysmgr` 维护：

```text
state: stopped | starting | running | stopping | faulted
pid
restarts
last_exit_code
last_signal
last_started_at
last_exit_at
```

只读兼容视图继续放在 `/sys/<name>`，文本扩展为：

```text
pid=N restart=yes enabled=true order=20 owner=0 state=running
last_exit=0 last_signal=0 restarts=0
```

`/sys/<name>` 是给外部脚本/兼容层看的；管理 UI 使用 `svc:mgmt` 的结构化回复。

### 3.3 日志

每个服务一个 ring buffer：

```text
/State/services/log/<name>      最近 64 KiB，文本
```

写入者：sysmgr（fork/exec 失败、退出码、重启、启动失败）。
读取：owner 或 root；UI 的 Logs 页面按 offset 拉取。

### 3.4 驱动包与版本

驱动包没有单独的包类型或命令：它就是**普通 fpm 系统包**，只是包内容包含
`.kmod`，安装后落在 `/System/drivers/kernel/`。因此驱动包的安装、移除、
升级、验签、版本选择和回滚都复用 fpm 的系统包/系统更新路径，不再有
`fpm driver ...` 子命令。

```text
fpm system upgrade <desc>       # 系统包更新：替换 /System/drivers/kernel 下的 kmod
fpm system rollback             # 回滚整个系统槽位（含 kmod）
```

- 版本由系统包版本/系统槽位决定，不维护 `/State/drivers/kernel/<name>/current`
  之类的独立版本指针。
- `kmods.manifest` 必须与 kmod 文件由**同一个系统包/系统更新**一起替换，
  保证清单里的 slot/version/sha256 与实际文件一致。
- devmgr 只负责**运行态** start/stop/restart 和设备侧 bind/unbind/reset；
  不安装、不删除、不切换驱动包版本。
- kmod 的运行态启停在内核支持运行时 load/unload 前返回 `reboot required`。

### 3.5 kmod 内核态驱动

kmod 与用户态驱动不同：当前内核**在 boot 时一次装载**，固定 slot VA，没有
运行时 unload/reload。模块清单是唯一来源：

```text
boot/image/image_config.json   kmods.list（slot/boot_critical/phase/source）
        │  build.js + kmod_manifest.js
        ├─ ESP: /EFI/FormaOS/kmods.manifest       （forma-boot 读）
        └─ /System/drivers/kernel/kmods.manifest （内核挂载后读）
```

清单每行：`name slot boot phase version sha256`。loader 只装载 `boot=1` 的
条目；内核按 `phase` 装载其余模块，不再在 `main.rs` 硬编码路径。

**阶段 A：boot 选择 + 重启生效（先做）**

- **引导关键**（ahci/virtio_blk/nvme）只能由 forma-boot 从 **ESP** 读入：
  此时 RedoxFS 还未挂载。它们随系统镜像（A/B）更新。
- **盘上可选模块**（xhci/virtio_net/virtio_gpu）在挂载后从
  `/System/drivers/kernel/<name>.kmod` 装载，装载前按 `kmods.manifest`
  校验 sha256；不匹配拒绝装载。
- 驱动包随普通 fpm 系统包更新；没有独立的版本目录/激活步骤。
- devmgr 的 `driver start/stop` 对 kmod 只改变“下次 boot 是否装载”，
  立即返回 `reboot required`，**不假装运行期生效**；
- 状态显示：`loaded` / `failed` / `disabled` / `pending-reboot`；
  内核状态文本经 `SYS_KMOD_STATUS` 暴露（`devmgr kmods`）。
- 阶段 B1 的运行时 load 由 devmgr 调用；unload/替换属于 B2，fpm 不直接碰内核 slot。

**阶段 B1：运行时装载（已实现）**

- `SYS_KMOD_LOAD(813)` / `devmgr kmod-load <name>`：root only。
- 只允许清单里的**非引导**模块，且目标 slot 尚未加载；已加载返回 `EEXIST`。
- 装载前校验清单 sha256；失败记录到 `devmgr kmods`。

**阶段 B2：运行时卸载（已实现，带安全前置）**

- `SYS_KMOD_UNLOAD(814)` / `devmgr kmod-unload <name>`：root only。
- 驱动必须提供 `KmodExports.shutdown`；否则返回 `EOPNOTSUPP`。
- 卸载前要求该 kmod 没有活跃驱动登记；否则返回 `EBUSY`。
- `shutdown` 负责停 DMA/IRQ/复位设备；内核随后注销该 slot 的 IRQ hook、
  清 exports、标记 `disabled`。
- 采用**完整卸载**：shutdown 成功后注销 IRQ hook、清 exports、解除该 slot
  的镜像页映射并释放物理帧；其他 CPU 的陈旧 TLB 项依赖“无活跃驱动”前置条件
  不会再次执行该代码。
- 装载失败也会回滚已映射的页并释放帧（不再泄漏失败镜像）。
- `devmgr kmods` 状态：`loaded` / `failed` / `disabled`。

在此之前：

- devmgr 对 kmod 的 start/stop 仍可调用，但只记录“下次 boot 是否装载”并返回
  `reboot required`；不调用不存在的内核能力；
- devmgr 的 bind/unbind/reset 对 kmod 设备仍按现有内核接口执行；
- fpm 对 kmod 只负责版本文件；activate/rollback 后同样提示重启生效；
- 不允许 `rm` 正在 loaded 的 kmod 文件。

## 4. 管理协议

新增 sysmgr 管理端口/命名空间：

```text
svc:mgmt        request/reply（带 reply port）
```

请求记录：

```text
token <hex>            # 权限凭据
verb                   # list | get | start | stop | restart | enable |
                       # disable | set-order | logs | deps | boot-order
service <name>         # 除 list/boot-order 外必填
value <...>            # set-order 等
offset <n>             # logs
```

回复：

```text
status <0|errno>
records...             # 键值/JSON 行，字段与 3.1/3.2 一致
```

`svc:ctl` 继续保留给 devmgr 的按需启动通知；管理 UI 不依赖它的 fire-and-forget 语义。

devmgr 新增同构的 `svc:devmgr`：

```text
list-devices | get-device <name> | list-namespace |
list-drivers | get-driver <name> |
driver-start|driver-stop|driver-restart <name> |
driver-versions <name> |                 # 只读：fpm 负责选择/回滚
bind <device> <driver> | unbind <device> | reset <device>
```

驱动的安装/移除/升级/版本选择不在本协议内，归 fpm；devmgr 只执行运行态
start/stop/restart 和设备绑定。

所有写动词都携带 token（与 sysmgr 相同的 `/State/services/ctl/<uid>.token`，
或把 token 目录改为 `/State/ctl/<uid>.token` 并保持单一实现）。

设备表读操作可先用内核 `sys_devmgr_devlist`；驱动/绑定/命名空间/操作走
`svc:devmgr`，避免 UI 直接猜 daemon 内存。

## 5. 权限

### 5.1 凭据

当前 port 消息没有调用者 uid，不能信任客户端自报。采用文件 token：

```text
/State/services/ctl/<uid>.token     mode 0600，属主 <uid>
```

- sysmgr 启动时按 `/Config/accounts/passwd` 为每个用户生成随机 token。
- `service`/TUI 启动时读自己的 token；请求携带 `token`。
- sysmgr 只接受当前启动周期内有效的 token，并映射到 uid。
- root 可以读取任意 token；普通用户只能读自己的。
- token 不落日志、不出现在 `--json` 输出。

### 5.2 权限矩阵

| 操作 | root | 服务 owner | 其他用户 |
|---|---|---|---|
| 查看服务列表/状态 | ✓ | ✓ | ✓（隐藏敏感 path？默认显示） |
| 查看日志/最近退出 | ✓ | ✓ | 只读摘要 |
| start / stop / restart | ✓ | ✓ | ✗ |
| enable / disable | ✓ | ✗ | ✗ |
| 改 order / 依赖 | ✓ | ✗ | ✗ |
| 关键服务停用 | ✓（二次确认） | ✗ | ✗ |
| devmgr bind/unbind/reset | ✓ | — | ✗ |
| devmgr driver start/stop/restart | ✓ | — | ✗ |
| fpm system upgrade/rollback（含 kmod 包） | ✓ | — | ✗ |
| devmgr 设备/驱动/版本/命名空间查看 | ✓ | — | ✓ |

`owner` 的比较使用 token 映射出的 uid，不使用服务运行 `uid`。

## 6. 通用 TUI 规范

### 6.1 框架

**直接复用 `config` 程序的 TUI 结构**，不另造一套：

- `textkit::App` + `App::draw(&Screen)`：
  内容行、当前行反显、未保存行斜体、唯一底栏（左键位/右上下文）。
- 页栈（`Vec<Page>`）+ `Esc`/`←` 返回上一级；**Esc 在主页面
  不退出程序**。退出程序用 `Ctrl-C`（有未保存修改时模态确认）。`q` 不退出。
- 列表页：顶部标题行（左标题、右上下文），固定列宽，右侧状态列；
  鼠标点行选中、双击进入详情。
- 详情页：字段区 + 操作项区；未保存/暂存项用 `*` + 斜体，状态栏显示
  `N 项未保存`。
- 危险动作（停用关键服务、重置设备、解绑在用设备、回滚）统一走
  `App::confirm`，不使用底栏 `[y/N]`。
- 配色沿用 `config`：底栏 `#202840`；不铺全局背景色。
- 支持 `--ascii`、`NO_COLOR=1`、窄终端折行/截断。

与 `config` 的差异：`config` 的详情页用 `Enter`/`→` 直接编辑当前值，
保存/撤销用 `Ctrl-S`/`Ctrl-Z`，没有操作项区；本管理界面**不使用动作
字母键**，所有动作放在详情页操作项列表中（见 6.2.1）。

### 6.2 键位

> **0009 修订（2026-11-28）**：取消两段式与 `Space` 别名。`Enter` 直接执行当前行
> 的主动作；`→` 进入下一层、`←` 返回上一层（不再切值）；`Tab` 在列表页切分组
> （sysmgr：全部/开机/按需/停用）。下表保留原始记录，实际以 0009 §3.2 为准。

| 键 | 行为 |
|---|---|
| `↑/↓` `j/k` | 移动 |
| `PgUp/PgDn` `Home/End` | 翻页/首尾 |
| `Space` / `Enter` | 选中/进入当前操作项（不是直接切换） |
| `←` | 布尔/开关/choice 项内：上一个值；其余情况：返回上一层 |
| `→` | 布尔/开关/choice 项内：下一个值；其余情况：进入下一层（等同 `Enter`） |
| `Enter`（action 项内） | 执行当前 action |
| `Esc` | 退出当前操作项 → 返回上一级；**在主页面不退出程序** |
| `Tab` / `1..3` | 切换页面/分组 |
| `/` | 查找/过滤服务 |
| `?` | 帮助/说明 |
| `Ctrl-C` | 退出程序（有未保存修改时确认） |

**Esc 只退出菜单层级**：操作项内按 Esc 回到行导航，子页面按 Esc 回到上一级，
主页面按 Esc 无操作。`q` 不退出；退出程序只走 `Ctrl-C`，底栏始终显示
`Ctrl-C 退出`。模态确认框里 Esc 只表示取消。

**`←/→` 上下文规则**：

| 当前上下文 | `←` | `→` |
|---|---|---|
| 行导航（未进入操作项） | 返回上一层 | 进入当前行（等同 `Enter`） |
| 已进入布尔/开关/choice 项 | 上一个值 | 下一个值 |
| 已进入 action 项 | 退出当前项（回到行导航） | 执行当前 action |
| 已进入只读/无权限项 | 退出当前项 | 无操作，状态栏说明原因 |
| 日志/帮助页 | 返回上一层 | 无操作（翻页用 `PgUp/PgDn`） |
| 主页面 | 无操作 | 进入选中项 |

即：**布尔值用左右选择；其他情况下左是上一层、右是下一层。**

**操作项采用两段式交互**：

1. `↑/↓` 选中行；
2. `Space`/`Enter` 进入该行；
3. 布尔/开关/choice 项：`←/→` 切换值；action 项：`→` 或 `Enter` 执行；
4. `Esc` 退回行导航。

**不再使用动作字母快捷键**：`s/x/r/e/o/l/b/u/R` 这类按键全部取消。
所有会改变状态的操作都放进详情页的**操作项列表**。

### 6.2.1 操作项（开关 / 动作 / 选择）

> **0009 修订（2026-11-28）**：操作项不再是“先进入、再操作”的两段式，而是
> 详情页字段表（`textkit::form`）：`Enter` 对当前字段做主动作——布尔翻转、
> 动作执行、选择器打开、文本/整数打开输入框。危险动作仍先确认，默认取消。
> 下表的两段式描述仅作历史参考。

详情页底部固定一块“操作”区域，渲染方式与 `config` 的列表/详情一致：
固定列宽、当前行反显、右侧状态列；每行是一个可选项：

```text
  操作
> 运行状态   [running]        Space/Enter 进入  ←/→ 启动/停止
  重启       [执行]           Space/Enter 进入  Enter 执行
  开机启动   [on]             Space/Enter 进入  ←/→ 切换（root）
  启动顺序   [30]             Space/Enter 进入  ←/→ 调整（root）
  日志       [查看]           Space/Enter 进入  Enter 打开
```

三种类型：

| 类型 | 显示 | 交互 |
|---|---|---|
| 开关 toggle | `[on]` / `[off]` / `[已绑定]` / `[未绑定]` | 进入后 `←/→` 切换 |
| 动作 action | `[执行]` | 进入后 `Enter` 执行；危险动作先弹确认 |
| 选择 choice | `[usbdrv >]` | 进入后 `←/→` 循环候选值 |

**未保存不应用**：`enabled` 等配置修改先进入暂存区，行尾加 `*`、整行斜体，
状态栏显示 `N 项未保存`；详情页出现 `保存` / `撤销` 两个 action 项，只有执行
`保存` 才写 `service.conf` 并通知 sysmgr。`start/stop/restart` 是运行态动作，
仍立即通过 `svc:ctl` 执行，不进入暂存。

**查找与帮助**：`/` 打开底栏查找，按名称/路径过滤列表；`?` 打开帮助页，
说明键位、暂存/保存语义和启动顺序。主页面没有“退出程序”项，退出统一用
`Ctrl-C`，底栏固定显示。

规则：

- 行导航时 `Space`/`Enter`/`→` 只负责**进入**当前项，不直接改值；
  `←` 返回上一层。
- 进入布尔/开关/choice 后用 `←/→` 切换；进入 action 后 `→`/`Enter`
  执行、`←` 退回行导航；`Esc` 始终退回行导航。
- 只读/无权限的项显示 `[—]` 并跳过，不响应进入。
- 开关切换后必须回读状态；失败则恢复原值并显示 errno。
- 绑定/解绑是同一个 choice 的两个值：`[未绑定] ↔ [usbdrv]`；`←/→`
  在候选驱动之间循环，选到 `[未绑定]` 即解绑。
- 重置、停用关键服务等不可逆动作放在 action 行，进入后 `Enter` 触发，
  并走 `config` 同款 Yes/No 模态确认。
- 暂存改动（如启动顺序）在行尾加 `*`、整行斜体；状态栏显示
  `N 项未保存`，保存/撤销作为 action 项，不使用 `s/u` 字母键。
- 鼠标：单击行选中；再次单击已选中行 = 进入详情/聚焦操作项；双击列表行 = 进入详情。
- 操作项聚焦后：单击布尔/choice 值 = 切换；单击 action = 执行。
- 悬停行高亮，不改变选中；滚轮滚动列表/日志。

鼠标：

- 单击列表行 = 选中；再次单击已选中行 = 进入详情；双击 = 进入详情。
- 操作项聚焦后：单击开关/choice 值 = 切换；单击 action 项 = 执行（危险动作弹确认）。
- 滚动 = 列表/日志滚动；悬停 = 行高亮，不改变选中。

### 6.3 状态与错误

- 空列表：显示原因和下一步（“没有服务声明”“没有设备”）。
- 只读用户：底栏动作按钮置灰/隐藏，顶部显示“只读”。
- 权限拒绝：弹提示“需要 root / 不是该服务 owner”，不改变状态。
- 动作进行中：按钮短暂显示 `starting…`；成功后重新拉取状态。
- 失败：保留当前页面，底栏显示 errno/原因。

## 7. sysmgr 页面设计

### 7.1 服务列表（首页）

```text
  sysmgr 服务                                        root / 只读
  ────────────────────────────────────────────────────────────────
  boot  devmgr → usbdrv → console → tty → login
  ────────────────────────────────────────────────────────────────
     名称         mode       state     pid   restart path
  >  devmgr       boot       running   3     yes     /System/bin/devmgr
     usbdrv       boot       running   4     yes     /State/services/usbdrv
     netstack     ondemand   stopped   0     yes     /State/services/netstack
     console      boot       running   5     yes     /State/services/console
     tty          boot       running   6     yes     /State/services/tty
     login        boot       running   7     yes     /State/services/login
  ────────────────────────────────────────────────────────────────
  说明：修改在“保存”前不写入；开机顺序按本表顺序显示。
  ↑/↓ 移动  Enter/→ 详情  / 查找  ? 帮助  Ctrl-C 退出
```

- 表格行序就是 boot 顺序：enabled 服务按 `order` 计算后展示，按需服务排在
  后面并标 `ondemand`，停用服务标 `disabled`。
- 不再单独显示 `boot ...` 摘要行，也没有独立的 order 列/编辑器。

### 7.2 服务详情

```text
  sysmgr › 服务 › login
  ────────────────────────────────────────────────────────────────
  名称      login
  路径      /State/services/login
  owner     root
  运行身份  root / root
  enabled   yes
  order     30
  依赖      after /State/.bootready
  输入      /dev/pts/0
  state     running
  pid       7
  最近退出  0（signal 0），重启 0 次
  ────────────────────────────────────────────────────────────────
  操作
> 运行状态   [running]      Space/Enter 进入  ←/→ 启动/停止
  重启       [执行]         Space/Enter 进入  Enter 执行
  开机启动   [on]           Space/Enter 进入  ←/→ 切换（暂存）
  日志       [查看]         Space/Enter 进入  Enter 打开
  保存       [执行]         Space/Enter 进入  Enter 写入（有暂存时）
  撤销       [执行]         Space/Enter 进入  Enter 丢弃（有暂存时）
  ────────────────────────────────────────────────────────────────
  ↑↓ 选择  Space/Enter 进入  ←/→ 切换  ←/Esc 返回  Ctrl-C 退出
```

- `enabled` 修改只进入暂存，行尾 `*` + 整行斜体；`保存` 才写
  `service.conf` 并 `svc:ctl enable/disable`。
- 非 root 时所有配置项显示 `[—]`；日志仍可查看。
```

只读/owner 模式：

- 普通 owner 只启用 `运行状态`、`重启`、`日志`；`开机启动`/`启动顺序`
  显示 `[—]`。
- 其他用户所有操作项都显示 `[—]`，只保留只读字段和日志摘要。

### 7.3 启动顺序

不再有独立的“启动顺序”页面或 order 列。服务列表的**行序就是 boot 顺序**：

- enabled 服务按 `order` 计算后排序；
- 按需服务排在其后，`mode=ondemand`；
- 停用服务排最后，`mode=disabled`。

修改 enabled 仍走详情页的暂存 + 保存；暂存期间列表按 effective enabled
显示 `*`，保存后重新排序。

### 7.4 日志 / 最近退出

```text
  sysmgr › 服务 › login › 日志
  ────────────────────────────────────────────────────────────────
  2026-11-18 11:02:01 started pid=7
  2026-11-18 11:02:03 /dev/pts/0 open
  2026-11-18 11:20:11 exited code=0 signal=0
  ────────────────────────────────────────────────────────────────
  操作
> 跟随        [on]      Space/Enter 进入  ←/→ 切换
  清空        [执行]    Space/Enter 进入  Enter 执行（root）
  ────────────────────────────────────────────────────────────────
  ↑↓/PgUp/PgDn 滚动  Space/Enter 进入  ←/→ 切换  ←/Esc 返回  Ctrl-C 退出
```

日志按 offset 拉取，UI 不直接读 daemon 内存；ring 大小 64 KiB。

## 8. devmgr 页面设计

不再有 `devlist` 名称；设备表就是 `devmgr` 首页/`devmgr devices`。

### 8.1 设备表（首页）

```text
  devmgr 设备                                        root / 只读
  ────────────────────────────────────────────────────────────────
  名称         class      state     kind    slot
> console      console    ready     kernel  0
  usbmouse     keyboard   ready     user    1
  ahci         block      ready     kernel  2
  ────────────────────────────────────────────────────────────────
  ↑↓ 移动  Enter 详情  Tab 分组
```

- `kind`: kernel / user。
- 状态颜色：present/bound/ready/faulted。
- 设备刷新：`F5`；刷新是导航/查看动作，不占用字母操作键。

### 8.2 驱动 / 服务视图与生命周期

驱动包是**普通 fpm 系统包**：安装/移除/升级/验签/版本回滚都走系统包路径，
内容落到 `/System/drivers/{kernel,user}/`。devmgr 不安装、不删除、不切换版本，
只负责运行态 start/stop/restart 和设备侧 bind/unbind/reset。

```text
  devmgr › 驱动                                        root
  ────────────────────────────────────────────────────────────────
  名称         class      version  state    refs  kind
> usbdrv       keyboard   0.1.0    ready    1     user
  netstack     network    0.1.0    ready    1     user
  ahci         block      0.1.0    kernel   -     kernel
  ────────────────────────────────────────────────────────────────
  Enter 详情  Tab 分组  Esc 返回
  # 驱动包的增删/升级/回滚由 fpm 系统包负责
```

驱动详情：

```text
  devmgr › 驱动 › xhci
  ────────────────────────────────────────────────────────────────
  名称      xhci
  class     usb
  版本      0.1.0（系统包）
  ABI       3
  state     loaded       refs 1
  包        com.forma.kmod.xhci
  路径      /System/drivers/kernel/xhci.kmod
  设备      usb0, usbmouse
  ────────────────────────────────────────────────────────────────
  操作
> 运行状态   [running]        Space/Enter 进入  ←/→ 启动/停止
  重启       [执行]           Space/Enter 进入  Enter 执行
  绑定状态   [已绑定: usbdrv]  Space/Enter 进入  ←/→ 选择/解绑
  重置设备   [执行]           Space/Enter 进入  Enter 执行
  版本       [0.1.0]          Space/Enter 进入  Enter 只读详情
  ────────────────────────────────────────────────────────────────
  ↑↓ 选择  Space/Enter 进入  ←/→ 切换  ←/Esc 返回
  驱动包增删/升级/回滚：fpm system upgrade / rollback
```

驱动来源：

```text
/System/drivers/kernel/<name>.kmod     # 内核态驱动（fpm 系统包内容）
/System/drivers/user/<name>            # 用户态驱动可执行
/System/drivers/kernel/kmods.manifest  # 内核装载清单（slot/version/sha256）
```

版本规则与分工：

- **fpm 负责包**：驱动包与普通系统包使用同一套 manifest、签名、事务和
  系统槽位；升级/回滚通过 `fpm system upgrade` / `fpm system rollback` 完成。
  没有 `fpm driver` 子命令，也没有独立的驱动版本指针。
- **清单原子性**：`kmods.manifest` 必须和 kmod 文件由同一个系统包/系统更新
  一起替换；否则内核按 sha256 拒绝装载。
- **devmgr 负责运行态**：`start` / `stop` / `restart` 控制驱动进程/服务实例；
  用户态驱动走 sysmgr 服务生命周期；内核 kmod 通过 `SYS_KMOD_LOAD` /
  `SYS_KMOD_UNLOAD` 控制，活跃设备返回 `EBUSY`。
- **devmgr 负责设备侧**：`bind` / `unbind` / `reset`；执行前检查 refs 和设备状态，
  解绑正在使用的设备或重置驱动需要二次确认。
- devmgr 不写任何驱动包/版本文件；状态来自驱动注册表和
  `SYS_KMOD_STATUS`（kmod）。

权限：

- root：devmgr 的 start/stop/restart/bind/unbind/reset；fpm 系统包
  upgrade/rollback。
- 普通用户：只读设备、驱动、版本和命名空间。
- 驱动包来源必须经过 fpm 系统包签名/哈希校验；devmgr 只消费已安装结果。

数据来自 `svc:devmgr`；心跳超时用 `!` 标注。

### 8.3 `/dev` 命名空间

```text
  devmgr › /dev 命名空间
  ────────────────────────────────────────────────────────────────
  dev/console       -> console 端口
  dev/usbmouse      -> usbmouse 环
  dev/ahci          -> ahci 端口
  ────────────────────────────────────────────────────────────────
  ↑↓ 滚动  Enter 查看  Esc 返回
```

只读；端口/环的 owner 由 devmgr 显示。

### 8.4 设备详情 / 操作

> **0009 修订（2026-11-28）**：已按本节实现——设备详情的「绑定到」是选择器
> （`Enter` 打开驱动列表，选「（未绑定）」即解绑），「解绑」「重置」是动作行。

```text
  devmgr › 设备 › usbmouse
  ────────────────────────────────────────────────────────────────
  名称      usbmouse
  class     keyboard
  state     ready
  kind      user
  driver    usbdrv
  slot      1
  namespace dev/usbmouse
  ────────────────────────────────────────────────────────────────
  操作
> 绑定状态   [已绑定: usbdrv]  Space/Enter 进入  ←/→ 选择/解绑
  重置设备   [执行]           Space/Enter 进入  Enter 执行
  ────────────────────────────────────────────────────────────────
  ↑↓ 选择  Space/Enter 进入  ←/→ 切换  ←/Esc 返回
```

危险动作：

- 解绑正在使用的设备、重置设备：走 `config` 同款 Yes/No 模态确认，默认 No。
- 非 root：操作项显示 `[—]`，顶部“只读”。
- 失败显示 errno，不改变列表状态。

## 9. 子命令 / JSON

### sysmgr

```text
sysmgr services [--json]          # 服务表 + boot 顺序
sysmgr status <name> [--json]
sysmgr start|stop|restart <name>
sysmgr enable|disable <name>
sysmgr order <name> <n>           # root
sysmgr logs <name> [--lines N]
sysmgr deps <name>
```

### devmgr

```text
devmgr devices [--json]           # 设备表；不要再叫 devlist
devmgr drivers [--json]
devmgr namespace [--json]
devmgr status <device>
devmgr bind <device> <driver>     # root
devmgr unbind <device>            # root
devmgr reset <device>             # root
devmgr driver start|stop|restart <name>  # root，运行态
devmgr driver versions <name>            # 只读
devmgr kmods                             # 内核 kmod 装载状态（SYS_KMOD_STATUS）
devmgr kmod-load <name>                  # root；运行时装载非引导模块（free slot）
devmgr kmod-unload <name>                # root；空闲 kmod 卸载（需 shutdown）
```

驱动包没有单独命令：它们是普通 fpm 系统包，安装/升级/回滚走：

```text
fpm system upgrade <desc>       # 系统包更新，替换 /System/drivers/kernel 下的 kmod
fpm system rollback             # 回滚系统槽位
fpm system history              # 查看包含驱动包的系统更新历史
```

devmgr 只读设备/驱动/kmod 状态；不写驱动包或版本文件。

`--json` 输出必须与 TUI 使用同一字段名；不输出 token。

## 10. fpm 迁移

- `fpm service ...` 保留兼容入口：
  - 打印一次“service management moved to sysmgr”提示；
  - 转发到 sysmgr 管理协议；
  - 不再读写 service.conf / AUTOSTART。
- `/Apps/system/service` 改为指向 `/System/bin/sysmgr`；`fpm` 不再负责 service namespace。
- fpm 安装/升级/卸载通知 sysmgr：
  - 方案：fpm 写 `/State/services/requests/` 记录，sysmgr 轮询；
  - 服务声明仍由 `service.conf`/镜像决定，fpm 不直接改 sysmgr 内存。

驱动包同样由 fpm 管理：它是普通系统包，安装/升级/回滚复用系统包事务；
devmgr 只负责运行态 start/stop/restart 与设备绑定。kmod 通过
`SYS_KMOD_LOAD`/`SYS_KMOD_UNLOAD` 控制，活跃设备返回 `EBUSY`。

## 11. 测试计划

### 11.1 sysmgr

- TUI：列表/详情/日志/顺序页渲染；方向键、Tab、鼠标点行、操作项切换。
- root：在详情页用 Space/Enter 操作 start/stop/restart/enable/order；
  service.conf 行级保留注释。
- owner：user1 只能操作 owner=user1 的服务；不能 enable/order；伪造 token 被拒绝。
- 关键服务停用：模态确认；拒绝时状态不变。
- 失败路径：sysmgr 不可达、外部修改 service.conf、日志为空。
- 动作项全部通过 Space/Enter 进入、←/→ 切换/Enter 执行，不依赖字母键。
- Esc 只退出当前菜单层级：操作项 → 详情 → 列表；主页面 Esc 无操作。
  程序退出统一用 Ctrl-C（底栏固定显示），q 不退出。

### 11.2 devmgr

- 设备表/驱动/命名空间渲染；`devmgr devices` 与 TUI 同数据。
- `devmgr kmods` 显示清单版本、装载状态、hash、错误原因。
- `devmgr kmod-unload`：空闲模块成功并显示 `disabled`；活跃设备返回 `EBUSY`。
- root bind/unbind/reset 通过设备详情的操作项切换/执行，危险动作模态确认。
- root `driver start/stop/restart`：用户态驱动立即生效；kmod 活跃设备返回
  `EBUSY`，空闲模块可 load/unload。
- 非 root 只读，操作项显示 `[—]`；鼠标点击操作项等同于进入/切换。
- 设备热插拔后刷新。

### 11.3 kmod 装载

- 清单：ESP 与 `/System` 内容是同一份 `image_config.json` 派生结果；
  loader 只装载 `boot=1`，内核按 phase 从 `/System/drivers/kernel/` 装载其余模块。
- `kmods.manifest` 的 sha256 与 `/System` 文件一致时装载；不一致拒绝。
- W^X：text 页 RX、data 页 RW+NX；含 W+X 页的 ELF 被拒绝。
- 畸形 ELF（`filesz > memsz`、越界 offset、非页对齐冲突、入口不在段内）
  被拒绝且不破坏内核。
- 可选设备缺席时模块失败不阻塞启动。
- fpm 系统包替换 kmod 后，清单与文件同批更新；旧清单/新文件不匹配会被拒绝。

### 11.4 回归

- `node build.js test`；`sysmgr`/`devmgr` 相关启动测试。
- `fpm service` 兼容转发提示。
- `service` 硬链接 argv0 派发。
- `devmgr kmods` 在正常启动/缺失模块/清单 hash 不匹配三种情况下的状态。
- `devmgr kmod-load <name>`：root 可调用；引导模块/已加载 slot/不存在模块分别
  返回 `EINVAL`/`EEXIST`/`ENOENT`；普通用户返回 `EPERM`。
- `devmgr kmod-unload <name>`：空闲驱动成功并显示 `disabled`；有活跃驱动返回
  `EBUSY`；无 shutdown 返回 `EOPNOTSUPP`。

## 12. 分阶段

| Phase | 内容 | 交付 |
|---|---|---|
| 0 | 清单/manifest、`SYS_KMOD_STATUS`、ELF 校验、W^X、owner/last-exit/log 数据模型；`svc:mgmt`/token；`/sys` 扩展 | 协议与状态可查 |
| 1 | sysmgr 只读 TUI + CLI | 列表/详情/顺序/日志可看 |
| 2 | sysmgr 动作 + 权限 + fpm 迁移 | start/stop/enable/order 可用 |
| 3 | devmgr 只读 TUI + `devmgr devices`/`kmods` | 设备/驱动/命名空间/kmod 可看 |
| 4 | devmgr bind/unbind/reset + 驱动运行态 start/stop/restart | 用户态驱动走 sysmgr；内核 kmod 先重启生效 |
| 4b | fpm 系统包中的 kmod 交付 | 复用系统包 manifest/签名/升级/回滚 |
| 4c | 内核 kmod 运行时装载（load-only） | `SYS_KMOD_LOAD`、`devmgr kmod-load`、错误语义 |
| 4d | 内核 kmod 运行时卸载 | `KmodExports.shutdown`、IRQ 注销、unmap/释放帧、`kmod-unload`、`disabled` |
| 5 | 测试、文档、性能/窄终端 | 全量回归 |

## 13. 风险与待确认

1. **IPC 无 peer credential**：必须用 token 文件；token 生命周期和轮换要定稿。
2. **devmgr bind/unbind/reset 后端接口**：若内核/IPC 没有现成能力，Phase 4 需要单独设计；Phase 3 先只读。
3. **sysmgr 写 service.conf**：与 `config` 工具并发写时使用同一行级编辑/冲突检测；不能整文件重写。
4. **owner 与运行 uid 分离**：owner 可启停但不改运行身份；避免普通用户借服务提权。
5. **`service` 硬链接到 sysmgr**：sysmgr 体积/启动时间增加；可接受，但需测 argv0 派发。
6. **日志容量**：64 KiB/服务，超出环覆盖；是否需要持久化到 `/State` 由后续决定。
7. **内核驱动运行时装载/卸载**：B1/B2 已提供 load/unload；unload 只对无活跃
   驱动且实现 `shutdown` 的模块生效，会 unmap 并释放镜像帧。活跃驱动仍需先
   解绑设备。用户态驱动的 start/stop/restart 不受此限制。
8. **系统包与清单原子性**：`kmods.manifest` 必须与 `/System/drivers/kernel`
   的 kmod 文件由同一个系统包/系统更新替换；否则内核按 sha256 拒绝装载。
9. **驱动验签**：签名/哈希校验复用 fpm 系统包信任链，devmgr 不重复实现，
   也不接受绕过系统包安装的驱动路径。
10. **kmod 与系统槽位**：驱动包版本跟随系统 A/B 槽位，不能单独降级某个 kmod；
    需要单驱动回滚时走系统回滚或后续运行时装载能力。
