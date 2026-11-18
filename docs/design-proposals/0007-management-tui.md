# 0007 devmgr / sysmgr 管理界面（前台程序）

> 状态：设计稿，2026-11-18。本文是 devmgr / sysmgr 前台管理程序的唯一 UI/交互基线；
> 实现前先改本文，再改代码。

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

### 3.4 驱动版本与生命周期

```text
installed --> current --> active
                |           |
                +-- rollback+-- stopped
```

- `installed`：文件已由 **fpm** 写入 `/State/drivers`，未选中。
- `current`：下次启动/重载使用的版本（`<name>/current`）。
- `active`：当前实际运行版本（`<name>/active`）。
- **包生命周期归 fpm**：安装、移除、升级、验签、版本文件、activate/rollback
  由 fpm 负责；devmgr 不提供 `driver add/remove/activate/rollback`。
- **运行态启停归 devmgr**：`driver start/stop/restart` 明确由 devmgr 控制；
  启停不改变包版本，只改变当前运行实例状态。
- devmgr 同时负责**设备侧**动作：bind/unbind/reset。
- 版本切换后，devmgr 负责在新版本上执行 start/rebind；fpm 只把版本文件放到
  `/State/drivers` 并更新 `current`。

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
  此时 RedoxFS 还未挂载，内核读不到 `/State`。它们的版本跟随系统镜像
  （A/B 更新），不能单独选版本。
- **盘上可选模块**（xhci/virtio_net/virtio_gpu）在挂载后装载，支持版本覆盖：

```text
/State/drivers/kernel/<name>/current        # 文本，内容是版本号
/State/drivers/kernel/<name>/<version>/<name>.kmod
/State/drivers/kernel/<name>/<version>/meta # version=... sha256=...
```

  `current` 缺失时回退 `/System/drivers/kernel/<name>.kmod`。`meta` 里的
  sha256 由内核在装载前校验；不匹配拒绝装载。
- fpm `driver install/activate/rollback` 是版本目录的唯一写入者；
  devmgr 只读展示。
- devmgr 的 `driver start/stop` 对 kmod 只改变“下次 boot 是否装载”，
  立即返回 `reboot required`，**不假装运行期生效**；
- 状态显示：`loaded` / `failed` / `disabled` / `pending-reboot`；
  内核状态文本经 `SYS_KMOD_STATUS` 暴露（`devmgr kmods`）。
- 阶段 B 的运行时 load/unload 由 devmgr 调用，fpm 不直接碰内核 slot。

**阶段 B：运行时装/卸（后续，内核工作）**

需要新增内核能力：

- 运行时 `kmod_load(path, slot)` / `kmod_unload(slot)`；
- 卸载前 quiesce IRQ、等待 DMA/引用归零、解绑设备、释放 slot VA；
- 有设备绑定/IRQ 注册/引用时拒绝 unload；
- 新版本先 load 到空闲 slot，设备重新绑定后再 unload 旧 slot；
- 失败自动回滚旧 slot，保留旧版本目录。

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
| fpm driver add/remove/version/rollback | ✓ | — | ✗ |
| devmgr 设备/驱动/版本/命名空间查看 | ✓ | — | ✓ |

`owner` 的比较使用 token 映射出的 uid，不使用服务运行 `uid`。

## 6. 通用 TUI 规范

### 6.1 框架

- 共用 `libtui`：alternate screen、raw termios、SGR 鼠标、按钮命中、模态确认。
- 全屏铺满；顶栏面包屑 + 右侧上下文；底栏唯一状态/操作栏。
- 配色沿用 A：底栏 `#202840`；不铺全局背景色。
- 支持 `--ascii`、`NO_COLOR=1`、窄终端折行/截断。

### 6.2 键位

| 键 | 行为 |
|---|---|
| `↑/↓` `j/k` | 移动 |
| `PgUp/PgDn` `Home/End` | 翻页/首尾 |
| `Enter` / `→` | 进入详情/执行当前按钮 |
| `Esc` / `←` / `0` | 返回上一级；主页面退出需确认 |
| `Tab` / `1..3` | 切换页面/分组 |
| `s` | start（启动） |
| `x` | stop（停止） |
| `r` | restart（重启） |
| `e` | enable/disable（仅 sysmgr，root） |
| `o` | 编辑 order（仅 sysmgr，root） |
| `l` | 日志/最近退出（sysmgr） |
| `b` / `u` / `R` | bind / unbind / reset（devmgr，root） |
| `?` | 帮助 |
| `q` / `Ctrl-C` | 退出（危险/未保存状态确认） |

鼠标：

- 单击列表行 = 选中；再次单击/双击 = 进入详情。
- 底栏按钮单击 = 对应动作。
- 危险动作点击后弹模态确认（Yes/No，默认 No）。
- 鼠标滚动 = 列表滚动/日志滚动。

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
     名称         owner  enabled  state     pid   order  restart
  >  devmgr       root   yes      running   3     -      yes
     usbdrv       root   yes      running   4     -      yes
     netstack     root   yes      stopped   0     -      yes
     console      root   yes      running   5     -      yes
     tty          root   yes      running   6    20      yes
     login        root   yes      running   7    30      yes
  ────────────────────────────────────────────────────────────────
  ↑↓ 移动  Enter 详情  s 启动  x 停止  r 重启  e 启停  o 顺序
  l 日志  Tab 分组  Esc 返回  q 退出
```

字段：

- `state` 来自管理协议，不靠 pid 猜。
- `owner` 显示用户名或 uid。
- `order` 空显示 `-`，数值右对齐。
- 故障服务用红色/`!`；owner 可操作但非 root 时顶部显示“owner 模式”。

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
  s 启动  x 停止  r 重启  e 启停  o 顺序  l 日志
  Esc/← 返回  q 退出
```

只读/owner 模式：

- 普通 owner 只显示 `s/x/r/l`；`e/o` 隐藏或置灰。
- 其他用户只显示只读字段和日志摘要。

### 7.3 启动顺序编辑

```text
  sysmgr › 启动顺序
  ────────────────────────────────────────────────────────────────
  最终顺序：devmgr → usbdrv → console → tty → login
  ────────────────────────────────────────────────────────────────
    服务        order   当前位置
  > devmgr      10      1
    usbdrv      20      2
    console     40      3
    tty         30      4
    login       50      5
  ────────────────────────────────────────────────────────────────
  ↑↓ 选择  +/- 调整  Enter 输入 order  r 预览  s 保存  Esc 取消
```

- 只在内存预览，`s` 才写 `service.conf`；冲突/外部修改拒绝并提示。
- 关键服务（devmgr/console/tty/login）顺序改动需要二次确认。
- 保存后通过管理协议通知 sysmgr；重启后生效的提示必须显示。

### 7.4 日志 / 最近退出

```text
  sysmgr › 服务 › login › 日志
  ────────────────────────────────────────────────────────────────
  2026-11-18 11:02:01 started pid=7
  2026-11-18 11:02:03 /dev/pts/0 open
  2026-11-18 11:20:11 exited code=0 signal=0
  ────────────────────────────────────────────────────────────────
  ↑↓/PgUp/PgDn 滚动  f 跟随  c 清空（root）  Esc 返回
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
  ↑↓ 移动  Enter 详情  b 绑定  u 解绑  R 重置  Tab 分组
  Esc 返回  q 退出
```

- `kind`: kernel / user。
- 状态颜色：present/bound/ready/faulted。
- 设备刷新：`F5` 或 `r`（与重启区分，devmgr 用 `F5`）。

### 8.2 驱动 / 服务视图与生命周期

驱动包**安装/移除/升级/验签/版本激活/回滚由 fpm 负责**；devmgr 负责运行态：
start/stop/restart、bind/unbind/reset，以及版本信息的只读展示。devmgr 不写
`current`，只写 `active`。

```text
  devmgr › 驱动                                        root
  ────────────────────────────────────────────────────────────────
  名称         class      version  ABI   state    refs  auto
> usbdrv       keyboard   0.1.0    1     ready    1     yes
  netstack     network    0.1.0    1     ready    1     yes
  ahci         block      0.1.0    1     kernel   -     -
  ────────────────────────────────────────────────────────────────
  Enter 详情  s 启动  x 停止  r 重启  v 版本（只读）
  b 绑定  u 解绑  R 重置  Tab 分组  Esc 返回
  # 驱动增删/版本选择/回滚由 fpm 负责
```

驱动详情：

```text
  devmgr › 驱动 › usbdrv
  ────────────────────────────────────────────────────────────────
  名称      usbdrv
  class     keyboard
  当前版本  0.1.0（active）
  已安装    0.1.0 / 0.2.0-rc1
  ABI       1（kernel ABI 1..1）
  state     ready        refs 1
  心跳      12s
  包        com.forma.usbdrv
  路径      /State/drivers/user/usbdrv/0.1.0/usbdrv
  设备      usbmouse, usb-kbd
  ────────────────────────────────────────────────────────────────
  s 启动  x 停止  r 重启  v 版本（只读）  b 绑定  u 解绑
  R 重置设备  Esc 返回
  驱动增删/版本激活/回滚：fpm
```

驱动数据模型：

```text
/State/drivers/
  kernel/<name>/<version>/<name>.kmod
  kernel/<name>/<version>/meta        # version、sha256（内核装载前校验）
  user/<name>/<version>/<name>
  <name>/current                    # 文本文件：下次启动/重载使用
  <name>/previous                   # 文本文件：回滚目标
  <name>/active                     # devmgr 回写：当前运行实例版本
```

版本规则与分工：

- **fpm 负责包**：`add`（验签 + ABI 兼容检查 + 写版本目录）、`remove`
  （只能删非 active、无 refs 的版本）、`activate <version>`（写 `current`）、
  `rollback`（切回上一个已验证版本）。这些操作 devmgr 不实现，也不接受绕过 fpm
  的文件。
- **devmgr 负责运行态**：`start` / `stop` / `restart` 控制驱动进程/服务实例；
  用户态驱动走 sysmgr 服务生命周期，内核 kmod 在内核支持运行时装载前只返回
  `reboot required`。
- **devmgr 负责设备侧**：`bind` / `unbind` / `reset`；执行前检查 refs 和设备状态，
  解绑正在使用的设备或重置驱动需要二次确认。
- **版本切换后的动作**：fpm 更新 `current` 后，devmgr 负责 `restart` 或重新
  `bind`；`active` 由 devmgr 在驱动实例真正启动后回写。
- 两者通过 `/State/drivers` 的版本目录和安装通知协作；`current` 只有 fpm 写，
  `active` 只有 devmgr 写，避免两个写者竞争同一指针。

权限：

- root：devmgr 的 start/stop/restart/bind/unbind/reset；fpm 的
  add/remove/activate/rollback。
- 普通用户：只读设备、驱动、版本和命名空间。
- 驱动包来源必须经过 fpm 的签名/哈希校验；devmgr 只消费 fpm 安装结果。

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
  b 绑定  u 解绑  R 重置  Esc 返回
```

危险动作：

- 解绑正在使用的设备、重置驱动：模态确认，默认 No。
- 非 root：动作隐藏，顶部“只读”。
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
```

驱动包增删/版本选择/回滚走 fpm：

```text
fpm driver list [name]                    # 已安装版本 + current
fpm driver install <file.kmod|*_kmod> <version>  # 校验 ELF，写版本目录/meta，设 current
fpm driver remove <name> [version]        # current 需先切换或 --force
fpm driver activate <name> <version>      # 写 current，旧版本记入 previous
fpm driver deactivate <name>              # 删除 current，回退系统镜像版本
fpm driver rollback <name>                # 切回 previous
fpm driver verify <name> [version]        # 校验 meta sha256
```

fpm 只写版本目录和 `current`/`previous`/`meta`；devmgr 只读这些文件并在
驱动实例启动后写 `active`。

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

驱动包同样由 fpm 管理：fpm 负责安装/移除/升级/验签和版本文件；
devmgr 只负责运行态 start/stop/restart 与设备绑定。kmod 的运行时启停在
内核支持前由 devmgr 明确返回 `reboot required`，不能假装已生效。

## 11. 测试计划

### 11.1 sysmgr

- TUI：列表/详情/日志/顺序页渲染；方向键、Tab、鼠标点行、点底栏按钮。
- root：start/stop/restart/enable/disable/order 生效；service.conf 行级保留注释。
- owner：user1 只能操作 owner=user1 的服务；不能 enable/order；伪造 token 被拒绝。
- 关键服务停用：二次确认；拒绝时状态不变。
- 失败路径：sysmgr 不可达、外部修改 service.conf、日志为空。

### 11.2 devmgr

- 设备表/驱动/命名空间渲染；`devmgr devices` 与 TUI 同数据。
- `devmgr kmods` 显示清单版本、装载状态、hash、错误原因。
- root bind/unbind/reset 成功/失败；危险确认。
- root `driver start/stop/restart`：用户态驱动立即生效；kmod 返回
  `reboot required` 且状态标为 `pending-reboot`。
- 非 root 只读；鼠标点击按钮。
- 设备热插拔后刷新。

### 11.3 kmod 装载

- 清单：ESP 与 `/System` 内容是同一份 `image_config.json` 派生结果；
  loader 只装载 `boot=1`，内核按 phase 装载其余模块。
- `/State/drivers/kernel/<name>/current` 指向有效版本时优先生效；
  `meta.sha256` 不匹配拒绝装载；缺失时回退 `/System`。
- W^X：text 页 RX、data 页 RW+NX；含 W+X 页的 ELF 被拒绝。
- 畸形 ELF（`filesz > memsz`、越界 offset、非页对齐冲突、入口不在段内）
  被拒绝且不破坏内核。
- 可选设备缺席时模块失败不阻塞启动。

### 11.4 回归

- `node build.js test`；`sysmgr`/`devmgr` 相关启动测试。
- `fpm service` 兼容转发提示。
- `fpm driver install/activate/rollback/verify` 在 `--root` 临时目录下的
  版本目录、`current`、`previous`、`meta` 行为。
- `service` 硬链接 argv0 派发。

## 12. 分阶段

| Phase | 内容 | 交付 |
|---|---|---|
| 0 | 清单/manifest、`SYS_KMOD_STATUS`、ELF 校验、W^X、owner/last-exit/log 数据模型；`svc:mgmt`/token；`/sys` 扩展 | 协议与状态可查 |
| 1 | sysmgr 只读 TUI + CLI | 列表/详情/顺序/日志可看 |
| 2 | sysmgr 动作 + 权限 + fpm 迁移 | start/stop/enable/order 可用 |
| 3 | devmgr 只读 TUI + `devmgr devices`/`kmods` | 设备/驱动/命名空间/kmod 可看 |
| 4 | devmgr bind/unbind/reset + 驱动运行态 start/stop/restart | 用户态驱动走 sysmgr；内核 kmod 先重启生效 |
| 4b | fpm 驱动包增删/版本/回滚 | `/State/drivers` 版本库、meta 校验、fpm 入口 |
| 4c | 内核 kmod 运行时装载/卸载 | devmgr 调用内核加载器；未完成前 kmod 启停=重启 |
| 5 | 测试、文档、性能/窄终端 | 全量回归 |

## 13. 风险与待确认

1. **IPC 无 peer credential**：必须用 token 文件；token 生命周期和轮换要定稿。
2. **devmgr bind/unbind/reset 后端接口**：若内核/IPC 没有现成能力，Phase 4 需要单独设计；Phase 3 先只读。
3. **sysmgr 写 service.conf**：与 `config` 工具并发写时使用同一行级编辑/冲突检测；不能整文件重写。
4. **owner 与运行 uid 分离**：owner 可启停但不改运行身份；避免普通用户借服务提权。
5. **`service` 硬链接到 sysmgr**：sysmgr 体积/启动时间增加；可接受，但需测 argv0 派发。
6. **日志容量**：64 KiB/服务，超出环覆盖；是否需要持久化到 `/State` 由后续决定。
7. **内核驱动运行时装载/卸载**：当前 kmod 是 boot 时固定装载；在内核加载器支持
   运行时 load/unload 前，devmgr 对 kmod 的 start/stop 只能标记“下次 boot 生效”
   并返回 `reboot required`。用户态驱动的 start/stop/restart 不受此限制。
8. **驱动版本目录写入权**：`/State/drivers` 的 `current` 只由 fpm 写入，devmgr
   只读；避免两个路径同时写版本指针。devmgr 需要重启驱动时，读 `current` 后
   执行运行态操作。
9. **驱动验签**：签名/哈希校验统一由 fpm 实现，devmgr 不重复实现，也不接受
   未经 fpm 安装的驱动路径。
10. **fpm driver 当前只做 ELF 头校验 + sha256 记录**：还没有把驱动包绑定到
   现有 Ed25519 信任链。`/State/drivers` 依赖 root 权限保护；在有签名驱动包
   格式之前，不能把 `fpm driver install` 暴露给普通用户。
