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
| `devmgr` | `/dev` 转发、设备枚举、驱动绑定/生命周期、设备重置 | 设备表、驱动视图、`/dev` 命名空间、bind/unbind/reset、驱动增删/启停/版本/回滚 |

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

- `installed`：文件已写入 `/State/drivers`，未选中。
- `current`：下次启动/重载使用的版本（`<name>/current`）。
- `active`：当前进程实际运行版本（`<name>/active`）。
- 内核 kmod 与用户态驱动共用同一版本目录规则；内核 kmod 的运行时替换需要
  内核装载器支持，未支持前只显示版本、不允许激活。
- 驱动包必须带版本、class、ABI 范围和签名；devmgr 校验后写版本目录。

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
driver-add <path|package> | driver-remove <name> [version] |
driver-start|driver-stop|driver-restart <name> |
driver-versions <name> | driver-activate <name> <version> |
driver-rollback <name> |
bind <device> <driver> | unbind <device> | reset <device>
```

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
| devmgr driver add/remove/start/stop/version/rollback | ✓ | — | ✗ |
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
  sysmgr › 服务 › logind › 日志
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

驱动清单、增删、启停、版本切换全部由 **devmgr** 承担；fpm 只负责把签名过的
驱动包放到版本库，不直接启用/绑定。

```text
  devmgr › 驱动                                        root
  ────────────────────────────────────────────────────────────────
  名称         class      version  ABI   state    refs  auto
> usbdrv       keyboard   0.1.0    1     ready    1     yes
  netstack     network    0.1.0    1     ready    1     yes
  ahci         block      0.1.0    1     kernel   -     -
  ────────────────────────────────────────────────────────────────
  Enter 详情  s 启动  x 停止  r 重启  a 添加  d 删除
  v 版本  R 回滚  b 绑定  u 解绑  Tab 分组  Esc 返回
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
  s 启动  x 停止  r 重启  v 版本  R 回滚  b 绑定  u 解绑
  d 删除（非 active）  Esc 返回
```

驱动数据模型：

```text
/State/drivers/
  kernel/<name>/<version>/<name>.kmod
  user/<name>/<version>/<name>
  <name>/current -> <version>        # 下次启动/重载使用
  <name>/active -> <version>         # 当前进程实际运行版本
  <name>/meta                        # semver、ABI 范围、class、package id
```

版本规则：

- `add`：只接受已签名、ABI 兼容的驱动包；先写版本目录，再更新 `current`。
- `remove`：只能删除非 active 且无 refs 的版本；删除 `current` 需先切版本。
- `activate <version>`：把它设为 `current`；重启驱动后变为 `active`。
- `rollback`：切回上一个已验证版本，保留两个版本目录。
- `start/stop/restart`：控制驱动进程/服务实例；用户态驱动走 sysmgr 服务生命周期，
  内核 kmod 需要运行时装载/卸载接口。
- bind/unbind/reset 仍由 devmgr 执行；解绑/重置前检查 refs 和设备状态。
- 任何会影响已绑定设备的删除/回滚都必须二次确认。

权限：

- root：add/remove/start/stop/restart/version/rollback/bind/unbind/reset。
- 普通用户：只读设备、驱动、版本和命名空间。
- 驱动包来源必须经过签名/哈希校验；devmgr 不信任未签名文件。

与 fpm 的分工：

- fpm：下载、验签、解包、安装驱动文件到 `/State/drivers/...`、记录包版本；
- devmgr：选择 active/current 版本、启停、绑定、回滚、失败恢复；
- 两者通过 `/State/drivers` 的版本目录和 fpm 的安装通知协作，不互相复制状态。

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
devmgr driver add <package|path>  # root，验签后写入 /State/drivers
devmgr driver remove <name> [ver] # root，active/refs 保护
devmgr driver start|stop|restart <name>  # root
devmgr driver versions <name>
devmgr driver activate <name> <ver>      # root
devmgr driver rollback <name>            # root
```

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

## 11. 测试计划

### 11.1 sysmgr

- TUI：列表/详情/日志/顺序页渲染；方向键、Tab、鼠标点行、点底栏按钮。
- root：start/stop/restart/enable/disable/order 生效；service.conf 行级保留注释。
- owner：user1 只能操作 owner=user1 的服务；不能 enable/order；伪造 token 被拒绝。
- 关键服务停用：二次确认；拒绝时状态不变。
- 失败路径：sysmgr 不可达、外部修改 service.conf、日志为空。

### 11.2 devmgr

- 设备表/驱动/命名空间渲染；`devmgr devices` 与 TUI 同数据。
- root bind/unbind/reset 成功/失败；危险确认。
- 非 root 只读；鼠标点击按钮。
- 设备热插拔后刷新。

### 11.3 回归

- `node build.js test`；`sysmgr`/`devmgr` 相关启动测试。
- `fpm service` 兼容转发提示。
- `service` 硬链接 argv0 派发。

## 12. 分阶段

| Phase | 内容 | 交付 |
|---|---|---|
| 0 | owner/last-exit/log 数据模型；`svc:mgmt`/token；`/sys` 扩展 | 协议与状态可查 |
| 1 | sysmgr 只读 TUI + CLI | 列表/详情/顺序/日志可看 |
| 2 | sysmgr 动作 + 权限 + fpm 迁移 | start/stop/enable/order 可用 |
| 3 | devmgr 只读 TUI + `devmgr devices` | 设备/驱动/命名空间可看 |
| 4 | devmgr bind/unbind/reset + 驱动启停 | 用户态驱动走 sysmgr；内核 kmod 需运行时接口 |
| 4b | 驱动增删/版本/回滚 | `/State/drivers` 版本库、验签、激活/回滚 |
| 4c | 内核 kmod 运行时卸载/替换 | 需要内核加载器扩展；未完成前内核驱动只读 |
| 5 | 测试、文档、性能/窄终端 | 全量回归 |

## 13. 风险与待确认

1. **IPC 无 peer credential**：必须用 token 文件；token 生命周期和轮换要定稿。
2. **devmgr bind/unbind/reset 后端接口**：若内核/IPC 没有现成能力，Phase 4 需要单独设计；Phase 3 先只读。
3. **sysmgr 写 service.conf**：与 `config` 工具并发写时使用同一行级编辑/冲突检测；不能整文件重写。
4. **owner 与运行 uid 分离**：owner 可启停但不改运行身份；避免普通用户借服务提权。
5. **`service` 硬链接到 sysmgr**：sysmgr 体积/启动时间增加；可接受，但需测 argv0 派发。
6. **日志容量**：64 KiB/服务，超出环覆盖；是否需要持久化到 `/State` 由后续决定。
7. **内核驱动运行时装载/卸载**：当前 kmod 是 boot 时固定装载；实现驱动版本切换前，
   devmgr 对内核驱动只能只读，用户态驱动可先做启停/版本。
8. **驱动版本目录**：`/State/drivers` 由 fpm 写入、devmgr 激活，必须统一锁/原子切换，
   禁止两个路径同时写 `current`。
9. **驱动验签**：devmgr 的 add 必须复用 fpm 的签名/哈希校验，不能只信任文件名。
