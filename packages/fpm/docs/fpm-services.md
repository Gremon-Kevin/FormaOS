# FPM 服务管理（sysmgr）

## 十一、服务管理

### 架构定位

sysmgr 是 Forma 的服务管理器，是 `system: true` `privileged: true` 应用 bundle，独立 PID，由 init 看门狗监控。**（现状说明）** 当前仓库的 sysmgr 是 `/System/bin/sysmgr` 普通程序，服务表来自声明式配置文件（当前遗留路径 `/System/etc/services.conf`，设计目标为 `/Config/system/services.conf`），尚未作为 bundle 注册，也不支持四种服务类型/依赖图/ready 门控；下文描述该模块的**目标态**。它负责**运行时进程生命周期**——服务进程的启动、停止、重启、健康检查和就绪门控——与 FPM 的 pkg/system 域（安装时持久化状态）严格分工：

| 域 | 二进制 | 生命周期 | 写入面 |
|----|--------|----------|--------|
| pkg | `fpm` 子命令（短生命周期） | 命令退出即结束 | `registry.db`、journal、`/Apps/`、`/Runtimes/` |
| system | `fpm upgrade`/`rollback`（短生命周期） | 命令退出即结束 | `boot.state`（经 bootloader）、`upgrade.state`、槽位 |
| **service** | **sysmgr**（**常驻**） | init 启动到关机 | `/Config/fpm/sysmgr.state`、服务进程表 |

sysmgr 链接 `libfpm_core`（共享 Rust crate，**非 daemon**），复用其不可变原语：manifest schema 解析、receipt 校验、`BundleRegistry` 读锁快照、`BundleResolver` active 名称定位。sysmgr **不**做：package 安装、`system-update.desc` 解释、`boot.state` 写入、trust root 轮换。这些是 pkg/system 域的职责。sysmgr 只**读** Core 的不可变原语并消费其结果，不回写 registry/trust/boot.state。

**签名验证位置**：Ed25519 package 签名验证在内核态 `sys_bundle_install_prepare` 的写锁临界区内执行（方案 A），**不在** sysmgr 或 `libfpm_core` 中。sysmgr 只读 registry receipt（已通过内核验签后持久化的条目），崩溃恢复时确认 receipt 未变即可，不重新验签。详见 [fpm-registry.md](fpm-registry.md) "签名验证位置"与 [fpm-security.md](fpm-security.md) TCB 边界。

**信任边界**：sysmgr 崩溃只影响服务管理域，不拖垮 `fpm install` 或系统升级——后者是独立进程、独立故障域。反之 `fpm install` 崩溃也不影响已运行的服务，因为 sysmgr 只读 registry receipt，不依赖 fpm 进程存活。这正是"FPM Core = 共享库 + 三域各自独立进程"架构的核心收益。

### 服务类型

sysmgr 支持四种服务类型，覆盖系统服务和用户服务：

| 类型 | 启动语义 | 就绪判定 | 退出语义 |
|------|----------|----------|----------|
| `simple` | fork+exec 服务进程 | exec 成功即视为 running | 进程退出即服务停止 |
| `forking` | fork 父进程，父进程自行退出，子进程为服务 | 父进程退出即 ready（经典 Unix daemon） | 跟踪子进程退出 |
| `notify` | fork+exec，等待服务通过受认证 IPC 发送 ready | 收到 ready 消息或超时 | 进程退出即服务停止 |
| `oneshot` | fork+exec，等待进程退出 | 进程以 status 0 退出即 ready（成功） | 一次性，不重启 |

**`notify` 的受认证 IPC**：服务通过 `ipc:connect` namespace 向 sysmgr 发送 ready 消息。sysmgr 在 sysmgr bundle 的 manifest 中声明 `ipc:listen:bundle:com.forma.sysmgr`；服务 bundle 必须在其 manifest 的 `service.notify_endpoint` 中声明目标，且 sysmgr 校验消息来源的 `(uid, bundle_id)` 凭证必须匹配该服务实例的归属。未通过认证的 ready 消息忽略；超时（默认 30 秒，manifest 可配 `ready_timeout`）按启动失败处理。

**`forking` 的 PID 跟踪**：父进程退出后，sysmgr 必须捕获子进程 PID。子进程必须调用 `setsid()` 脱离会话，sysmgr 通过 `sys_proc_reap` 或等价机制获取子进程 PID。若父进程退出但子进程未脱离会话或未派生，sysmgr 标记服务为 `failed`。`forking` 类型仅供传统 Unix daemon 使用；新服务优先采用 `notify` 或 `simple`。

**`oneshot` 的幂等性**：`oneshot` 服务退出 0 后标记 `satisfied`，不再启动。sysmgr 状态持久化 `satisfied` 标志；重启后已满足的 oneshot 不重新执行。`oneshot` 服务不得声明 `restart` 策略。

### Manifest `service` 块

`type: "app"` 的 manifest 可选声明 `service` 块。声明 `service` 的 bundle 由 sysmgr 管理其进程生命周期；不声明的 bundle 是普通交互式应用，由用户/sh 显式启动。

```json
{
  "type": "app",
  "id": "com.forma.winserver",
  "system": true,
  "privileged": true,
  "critical_service": true,
  "service": {
    "type": "notify",
    "ready_timeout": 30,
    "restart": "on-failure",
    "restart_delay": 2,
    "max_restarts": 5,
    "restart_window": 60,
    "notify_endpoint": "bundle:com.forma.sysmgr",
    "dependencies": ["com.forma.ttyd"],
    "environment": { "FORMA_DISPLAY": "fb0" }
  },
  "permissions": [
    "fs:read:/System",
    "display",
    "input:keyboard",
    "input:mouse",
    "device:write:/dev/fb0",
    "ipc:connect:bundle:com.forma.sysmgr"
  ]
}
```

| 字段 | 类型 | 必填 | 说明 |
|------|------|------|------|
| `service.type` | string | 是 | `simple`/`forking`/`notify`/`oneshot` |
| `service.ready_timeout` | u16 | `notify` 必填 | 等待 ready 消息的超时秒数；超时按启动失败处理 |
| `service.restart` | string | 否 | `never`（默认 `oneshot`）/`on-failure`/`always`；`oneshot` 只允许 `never` |
| `service.restart_delay` | u16 | 否 | 重启前等待秒数，默认 2 |
| `service.max_restarts` | u16 | 否 | `restart_window` 内最大重启次数，超限标记 `failed`，默认 5 |
| `service.restart_window` | u16 | 否 | 重启计数窗口秒数，默认 60 |
| `service.notify_endpoint` | string | `notify` 必填 | ready 消息目标 IPC namespace，必须为 `bundle:com.forma.sysmgr` |
| `service.dependencies` | string[] | 否 | 本服务依赖的其他服务 bundle ID；sysmgr 按拓扑序启动，环拒绝 |
| `service.environment` | object | 否 | 注入服务进程的环境变量键值；不得覆盖 `HOME`/`UID` |
| `service.cwd_mode` | string | 否 | 继承 manifest 顶层 `cwd_mode` 语义；未声明时 `bundle` |
| `service.user` | string | 否 | 仅用户服务：以哪个 uid 运行；系统服务忽略，以 sysmgr uid 运行 |

**字段约束**：
- `service` 块仅在 `type: "app"` 上有效；`runtime` 不声明服务（runtime host 进程由消费者 app 的权限策略驱动，不是独立服务）。
- `notify` 服务必须同时声明 `ipc:connect:bundle:com.forma.sysmgr` 权限，否则 prepare 拒绝。
- `service.restart` 为 `always` 时，`oneshot` 类型禁止；`simple`/`forking`/`notify` 允许。
- `service.user` 不得指向 root uid（0）；用户服务必须以非特权 uid 运行，系统服务以 sysmgr 自身 uid（非 0）运行。sysmgr 本身是 `privileged: true`，但服务进程**不**继承全权限——服务进程的 `PermissionPolicy` 来自其自身 manifest，exec 时由内核整体覆盖（见 [fpm-registry.md](fpm-registry.md) exec_resolve_credentials）。
- `service.dependencies` 不得引用 `system: true` app 之外的 bundle 作为系统服务依赖；用户服务只能依赖同用户的其他用户服务。环检测在 sysmgr 启动时对所有声明服务的 bundle 做 DFS，发现环则拒绝启动所有环中服务并列出节点。

### 启动序列

init（PID 1）的完整启动序列在引入 sysmgr 后调整为：

```
0. 恢复 .staged/ journal 与 registry.db（见 fpm-cli.md "init 集成"）
1. 加载 registry.db → 恢复 BundleRegistry 到内存
2. 从 /Config/manifests/system.jsonl 批量注册 system: true app
3. 【新增】fork+exec sysmgr（system: true, privileged: true）
   → sysmgr 读取 registry，构建服务依赖图
   → 按拓扑序启动 critical_service: true 的服务
   → 每个服务按 type 执行启动语义，等待 ready
4. 【新增】init 等待所有 critical_service 在启动健康窗口内报告 ready
   → 全部 ready → init 向 bootloader 发认证请求写 boot.state = committed
   → 任一超时/失败 → init 不提交 committed，bootloader 自动回 previous slot
5. sysmgr 启动非 critical_service 的剩余服务（按依赖序）
6. init 进入 wait() 主循环，同时监控 sysmgr PID
```

**`critical_service` 与 boot 提交的耦合**：`critical_service: true` 的服务（如 winserver、ttyd、networkd）必须在启动健康窗口内报告 ready（默认 30 秒，由 bootloader 的 `attempts` 与看门狗共同约束）。这是 A/B 槽位 `Booted → Committed` 状态机的 ready 门控来源（见 [fpm-upgrade.md](fpm-upgrade.md) 系统升级提交状态机）：init 不直接校验每个服务，而是等待 sysmgr 汇总所有 critical_service ready 信号。sysmgr 通过与 init 的私有 IPC（或 pipe 继承）报告"all critical ready"或"failed: <bundle-id>"。

**init 看门狗**：init 在 `wait()` 主循环中监控 sysmgr PID。若 sysmgr 退出（崩溃或异常）：
- init 不进入 `Committed`（若尚未提交）——bootloader 超时自动回 previous slot
- init 等待 `sysmgr_respawn_delay`（默认 5 秒，避免崩溃循环烧 CPU），然后重新 fork+exec sysmgr
- sysmgr 重启后从 `/Config/fpm/sysmgr.state` 读取上次持久化的服务状态，按策略重启服务（见"崩溃恢复"）
- 若 sysmgr 在 `sysmgr_max_respawns`（默认 5）内连续崩溃，init 放弃重启，标记系统为 degraded，记录审计，不提交 committed

### 服务生命周期

sysmgr 管理每个服务实例的状态机：

```text
Stopped → Starting → Running → Stopping → Stopped
                ↓           ↓
            Failed      Restarting → Starting
                ↓
            Dead（max_restarts 耗尽）
```

- **Starting**：fork+exec 服务进程，按 type 等待 ready（`simple` 立即、`forking` 父退出、`notify` IPC 消息、`oneshot` 进程退出 0）
- **Running**：服务就绪，正常服务
- **Restarting**：进程退出且 `restart` 策略命中（`on-failure` 仅非 0 退出、`always` 任何退出）；检查 `max_restarts`/`restart_window`，超限转 `Dead`
- **Failed**：ready 超时或启动失败；按 `restart` 策略决定是否重试
- **Dead**：重启次数耗尽，不再启动；记录审计，可通过 `fpm service reset <name>` 清零计数后重试
- **Stopping**：收到停止请求（`fpm service stop` 或系统关机），发送 SIGTERM，等待 `stop_timeout`（默认 10 秒），超时发 SIGKILL

**停止语义**：`oneshot` 服务无 Stopping 状态（已退出）；`simple`/`forking`/`notify` 服务停止时 sysmgr 发 SIGTERM 给服务进程（`forking` 给子进程），等待退出。关机时 sysmgr 按**依赖逆序**停止所有服务，每个服务 `stop_timeout` 累计不超过系统关机预算（默认 60 秒总量）。

### 崩溃恢复

sysmgr 持久化状态到 `/Config/fpm/sysmgr.state`（JSONL，每行一个服务实例记录）：

```jsonl
{"bundle_id":"com.forma.winserver","instance_id":1,"state":"Running","pid":128,"restart_count":0,"last_ready":"2026-08-17T10:00:05Z"}
{"bundle_id":"com.forma.ttyd","instance_id":2,"state":"Running","pid":129,"restart_count":0,"last_ready":"2026-08-17T10:00:03Z"}
{"bundle_id":"com.forma.migration","instance_id":5,"state":"Satisfied","pid":null,"restart_count":0,"last_ready":null}
```

sysmgr 崩溃后被 init 看门狗重启。sysmgr 重启流程：
1. 读取 `/Config/fpm/sysmgr.state`，校验 JSONL 完整性（行号连续、哈希链可选）
2. 重新读取 registry.db 快照，确认 state 中记录的 `instance_id` 仍存在且 receipt 未变；receipt 变更（bundle 被升级）的服务按"旧实例已失效"处理，不重启旧 PID
3. 按 `restart` 策略决定重启：
   - `state == Running` 且 PID 仍存活 → 接管监控（不重启）
   - `state == Running` 但 PID 已死 → 按 `restart` 策略重启
   - `state == Satisfied`（oneshot）→ 不重启，保持 satisfied
   - `state == Dead` → 不重启，等待 `fpm service reset`
4. critical_service 优先重启，确保 boot 提交门控可在恢复后重新成立

**PID 接管的 TOCTOU 防护**：sysmgr 通过 `sys_proc_reap` 或等价机制确认 PID 仍归属同一 bundle 实例。若 PID 已被回收复用为其他进程，sysmgr 不得盲目发信号；按"PID 已死"处理。PID 复用窗口通过 `(pid, bundle_id, start_time)` 三元组校验关闭。

### FPM 与 sysmgr 的协调

#### 安装时的服务注册

`fpm install` 安装一个声明 `service` 块的 bundle 后，sysmgr 不会自动感知（registry.db 已更新但 sysmgr 持有的是启动时快照）。两种方式让 sysmgr 知晓新服务：

- **显式启动**：`fpm service start <name>` 通过 IPC 通知 sysmgr 加载该 bundle 的 service 块并启动
- **自动发现**：sysmgr 支持订阅 registry 变更事件（内核在 commit 后向订阅者推送增量）；`fpm install` 完成后 sysmgr 收到事件，按 `service.autostart_install`（可选字段，默认 `false`）决定是否自动启动

默认**不自动启动**新安装的服务——用户必须显式 `fpm service start`。这避免安装一个后台服务包后立即占用资源。`system: true` 的 critical_service 由 sysmgr 在 boot 时按依赖序启动，不受此默认约束。

#### 移除时的 drain 协调

`fpm remove <name>` 移除一个声明 `service` 块的 bundle 时，必须在卸载前协调 sysmgr drain 服务进程。完整流程在 [fpm-cli.md](fpm-cli.md) "清理移除流程"基础上增加：

1. `fpm remove` 读取 manifest，检测 `service` 块存在
2. 通过 IPC 通知 sysmgr `stop <bundle-id>`
3. sysmgr 按 Stopping 状态机停止服务（SIGTERM → 等待 `stop_timeout` → SIGKILL）
4. sysmgr 回复 `stopped` 或 `failed`（超时强杀）
5. `fpm remove` 收到 `stopped` 后继续既有 remove 流程（`sys_bundle_uninstall` → dep_count 递减 → 目录删除）
6. sysmgr 从其服务表中移除该实例，更新 `sysmgr.state`

**winserver 正在卸载的回退**：[fpm-cli.md](fpm-cli.md) 已规定 winserver 不可达时 GUI 应用回退到 SIGTERM 路径。sysmgr 自身正在卸载（或崩溃后未恢复）时，`fpm remove` 无法通过 IPC 协调 drain；此时回退到直接 `sys_bundle_uninstall` 的 `PendingUninstall` 标志路径——内核在 reaper 中处理进程退出，不依赖 sysmgr 存活。这是有意的降级：sysmgr 不可用时系统仍能卸载 bundle，只是失去优雅停止窗口。

#### 升级时的服务切换

`fpm update <app>` 或 `system-update.desc` 升级一个声明 `service` 块的 bundle 时：
- **热升级**（无 reboot）：新实例 commit 后 active 映射切换；sysmgr 收到 registry 变更事件，按 `service.upgrade_strategy`（可选，默认 `restart`）处理：
  - `restart`：停止旧实例服务 → 启动新实例服务（有短暂中断窗口）
  - `roll`：启动新实例服务 → 等待 ready → 停止旧实例服务（零中断，要求新实例支持双实例并存）
- **冷升级**（有 reboot，`.fsp`/kernel/系统库）：服务实例随槽位切换；init 重启后 sysmgr 从新槽位 manifest 读取服务定义并启动。旧槽位的服务进程随系统关机自然停止。

`system-update.desc` 的 `resolved_lock.packages[]` 中声明 `service` 的 bundle 升级时，`reboot_required` 字段决定冷热路径。热路径的 `restart`/`roll` 策略由 manifest `service.upgrade_strategy` 声明，`.desc` 不覆盖。

### CLI

```
fpm service list                        # 系统服务表（/Config/system/service.conf）
fpm service start <name>                # 启动服务
fpm service stop <name>                 # 停止服务（SIGTERM）
fpm service restart <name>              # 重启服务（stop + start）
fpm service status <name>               # 查看单个服务详细状态
fpm service reset <name>                # 重启（保留为兼容动词）
fpm service enable <name>               # 写 enabled=true 并立即启动
fpm service disable <name>              # 写 enabled=false 并停止
```

**namespace 别名**：`fpm service <verb>` 与 `service <verb>` 等价。
`/Apps/system/service` 是指向 `/System/bin/fpm` 的硬链接，二进制启动时按
`argv[0] == "service"` 派发到 service namespace，前缀可省略。shell 的
`/Config/system/shinit` 同时提供 `alias service='fpm service'`。

系统服务以 `/Config/system/service.conf` 为准；纯 daemon 可执行文件位于
`/State/services/`（`console`、`tty`、`login`、`netstack`、`usbdrv`），
不在 `PATH`；不强行加 `d` 后缀。`sysmgr`/`devmgr` 是守护进程 + 管理界面一体，
直接在 shell 运行只显示管理视图。

`fpm service` 通过 `svc:ctl` 与 sysmgr 通信；`enable/disable` 同时更新
service.conf 的 `enabled` 字段。没有 service.conf 的宿主/旧镜像才回退到
bundle `AUTOSTART` 语义。`fpm enable/disable` 仍只控制 bundle 是否可执行。

### 与 init 的职责边界

| 职责 | 归属 | 说明 |
|------|------|------|
| 加载 registry | init | PID 1 在 sysmgr 启动前完成 |
| 注册 system bundle | init | 从 /Config/manifests/system.jsonl 批量加载 |
| 启动 sysmgr | init | fork+exec，单次（崩溃后看门狗重启） |
| 等待 critical ready | init | 门控 boot 提交 |
| 监控 sysmgr PID | init | 看门狗，respawn |
| 服务进程生命周期 | sysmgr | start/stop/restart/health |
| 服务依赖图 | sysmgr | 拓扑排序、环检测 |
| `sysmgr.state` 持久化 | sysmgr | 服务表、restart_count、satisfied |
| boot.state 写入 | bootloader | 经 init 认证请求，sysmgr 不碰 |
| registry.db 写入 | fpm/syscalls | sysmgr 只读 |

**关键不变量**：sysmgr 永不写 `registry.db`、`boot.state`、`trust/`、`upgrade.state`。它只读 registry 快照并写自己的 `sysmgr.state`。这保证 service 域的崩溃不会损坏 pkg/system 域的持久化状态，反之亦然——这是 FPM Core 三域架构的信任边界基石。

---

## 驱动包生命周期（fpm driver）

驱动的**包**生命周期归 fpm；运行态 start/stop/restart 与设备绑定归 devmgr。
fpm 只写版本目录和指针，不启停驱动、不碰内核 slot。

```text
/State/drivers/kernel/<name>/current        # 文本：下次启动使用的版本
/State/drivers/kernel/<name>/previous       # 文本：rollback 目标
/State/drivers/kernel/<name>/<version>/<name>.kmod
/State/drivers/kernel/<name>/<version>/meta # version=...\nsha256=...
```

```text
fpm driver install <file.kmod|*_kmod> <version>
fpm driver list [name]
fpm driver remove <name> [version]
fpm driver activate <name> <version>
fpm driver deactivate <name>
fpm driver rollback <name>
fpm driver verify <name> [version]
```

规则：

- `install` 只接受 ELF64 / x86-64 / ET_EXEC；写 `meta` 的 sha256 后设 current。
- `activate` 把旧 current 写入 `previous`；`rollback` 交换两者。
- `remove` 不允许删除 current 版本，除非 `--force`；删除整个驱动要求无 current。
- 内核在装载 `/State` 版本前校验 `meta.sha256`；不匹配拒绝装载并记录
  `devmgr kmods` 的 `state=failed error=hash mismatch`。
- 引导关键 kmod（ahci/virtio_blk/nvme）只能从 ESP 装载，版本随系统镜像；
  `/State` 版本覆盖只对挂载后装载的模块（xhci/virtio_net/virtio_gpu）生效。
