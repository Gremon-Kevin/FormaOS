# FPM 用户态工具与 CLI

## 七、用户态工具

### 命令结构与多调用二进制

FPM 是 Forma Package Manager 的统一入口，单个二进制位于 `/Apps/system/fpm`，通过 **BusyBox/uutils 多调用模式**对外暴露三个 namespace：`fpm`、`system`、`service`。`/Apps/system/system` 与 `/Apps/system/service` 是指向同一 inode 的硬链接，二进制启动时按 `argv[0]` 派发到对应 namespace：

```
/Apps/system/fpm      ← 单一二进制（链接 libfpm_core）
/Apps/system/system ← 硬链接到 /Apps/system/fpm，argv[0]=="system" 时进入 system namespace
/Apps/system/service ← 硬链接到 /Apps/system/fpm，argv[0]=="service" 时进入 service namespace
```

因此以下两种写法等价：

```
fpm service start com.forma.ttyd
service start com.forma.ttyd
```

namespace 映射规则：

| namespace | 主调用形式 | 别名形式（argv[0] 派发） | 语义 |
|-----------|------------|---------------------------|------|
| **pkg** | `fpm <verb>`（扁平动词，无子 namespace） | — | 包管理：安装/移除/列表/校验/导出/搜索/更新/gc/enable/disable/sources |
| **system** | `fpm system <verb>` | `system <verb>` | 系统管理：upgrade/rollback/history/check-update/boot/trust/audit |
| **service** | `fpm service <verb>` | `service <verb>` | 服务管理：start/stop/restart/list/status/reset/enable/disable |

`fpm` 不带 namespace 前缀的动词（`install`/`remove`/`list`/...）默认进入 pkg namespace，以保持包管理是最常用路径的扁平 UX。`system` 与 `service` 作为子 namespace 前缀出现；当 `argv[0]` 为 `system` 或 `service` 时，前缀可省略。

三个 namespace 共享 `libfpm_core`（共享 Rust crate，**非 daemon**）的不可变原语：manifest schema 解析、receipt 校验、`BundleRegistry` 读锁快照、`BundleResolver` active 名称定位。但它们是**独立进程、独立故障域**：pkg 与 system 命令是短生命周期（命令退出即结束），service 由常驻 `sysmgr` daemon 处理。详见 [fpm-services.md](fpm-services.md)。

### pkg 命令（包管理）

```
fpm install <path>            # 安装本地 .fap/.frp package 归档
fpm install <name>            # 从已配置的源搜索安装（网络就绪后）
fpm remove <name>             # 移除
fpm list                      # 列出所有已安装 bundle
fpm info <name>               # 查看详情
fpm verify <name>             # 完整性验证
fpm run <name>                # 显式按 registry 调用，跳过 PATH 查找；身份取自当前会话 uid。active 映射由事务提交显式写入，版本最高仅为回退候选
fpm export <name> <path>      # 导出为完整 tar package，不重新签名
fpm search <keyword>          # 在所有源中搜索
fpm update [<name|path>]      # 无参数时更新所有未 pin 的普通 app/runtime；每个 bundle 独立事务
fpm update --rollback <name> # 回退普通 bundle 的上一版本
fpm gc [--dry-run]            # 扫描并清理满足 GC 资格谓词的孤儿实例（ORPHANED ∧ dep_count=0 ∧ process_refcount=0 ∧ active_mapping≠instance ∧ rollback_retention_satisfied ∧ no_pending_prepare_token，六条件在同一写锁临界区原子求值）；--dry-run 仅列出不清除
fpm migrate-runtimes <app|--all> # 将兼容依赖重绑定到新 runtime 实例
fpm enable <name>             # 启用 bundle（设置 ENABLED）
fpm disable <name>            # 禁用 bundle（清除 ENABLED，不删除文件）
fpm autostart <name> on|off   # 设置或清除 AUTOSTART
fpm sources                   # 列出源配置
fpm add-source <name> <url_or_path>
fpm remove-source <name>
fpm source set <name> [--priority N] [--key ID] [--channel stable|testing]
fpm refresh                   # 刷新源索引（网络就绪后）
```

### system 命令（系统管理）

```
fpm system upgrade <system-update.desc>    # 按描述文件升级多个组件；旧实例按策略保留
fpm system rollback [update-id]            # A/B 回退系统升级；跨版本降级需 recovery rollback .desc
fpm system check-update                    # 检查可更新的系统组件
fpm system history                         # 查看系统升级历史
fpm system boot status                     # 查询当前 active/pending/previous 槽位与启动尝试次数
fpm system trust list                      # 列出信任根、key epoch、撤销快照 generation
fpm system trust revoke <key-id>           # 撤销指定签名 key（受 recovery key 授权）
fpm system trust rotate <new-root>        # 受信任 root 签发新 root；紧急轮换经 recovery key
fpm system audit                           # 查看审计哈希链
```

`fpm system upgrade` 接受签名的 `system-update.desc`；`fpm system rollback` 接受 `[update-id]` 可选参数，缺省回退最近一次升级；跨版本降级需要受信任 recovery/rollback key 签发的授权 `.desc`。

### service 命令（服务管理）

```
fpm service list                       # 列出所有已注册服务及其状态
fpm service start <name>                # 启动服务
fpm service stop <name>                 # 停止服务（SIGTERM → SIGKILL）
fpm service restart <name>             # 重启服务（stop + start）
fpm service status <name>               # 查看单个服务详细状态
fpm service reset <name>                # 清零 restart_count，从 Dead 恢复
fpm service enable <name>               # 设置 AUTOSTART（boot 时自动启动）
fpm service disable <name>              # 清除 AUTOSTART
```

`fpm service` 子命令通过 IPC 与 sysmgr 通信；sysmgr 不可达时返回明确错误，不阻塞 fpm 主流程（除 `fpm remove` 的 drain 协调外，见下文回退路径）。service 命令的完整语义、状态机与 sysmgr 架构见 [fpm-services.md](fpm-services.md)。

### 命令分层与共享原语

三个 namespace 不是三个独立二进制，而是同一 `fpm` 二进制的三种入口；这避免了"三个二进制各自链接 `libfpm_core` 不同版本"的版本漂移问题。`libfpm_core` 是不可变原语层：

| 原语 | 使用者 |
|------|--------|
| manifest schema 解析 | pkg（install/info/verify）、system（upgrade）、service（启动时读 service 块） |
| receipt 校验 | pkg（verify/remove）、system（upgrade 回滚）、service（崩溃恢复时确认 receipt 未变） |
| `BundleRegistry` 读锁快照 | 三个 namespace 均只读 |
| `BundleResolver` active 名称定位 | pkg（run/resolve）、system（active 切换）、service（按 active 实例定位服务进程） |

**信任边界**：`libfpm_core` 不执行签名验证——Ed25519 验签在内核态 `sys_bundle_install_prepare` 中执行，用户态只解析与编排。详见 [fpm-registry.md](fpm-registry.md) "签名验证位置"与 [fpm-security.md](fpm-security.md) TCB 边界。

`fpm install/remove/update` 默认交互确认；`-y/--yes` 接受权限与移除提示，`--no-confirm` 仅跳过非安全提示，`--purge` 在 remove 时一并移除满足安全条件的自动安装孤儿。`fpm export` 以已提交 receipt 重建规范化 tar，保留原 manifest、文件哈希和原签名；它不产生受信任的新签名，导入端仍按原 key 验证。**`fpm export` 的定位是同一信任域内的备份/迁移**：原 package 的签名 key 必须已在目标机器的本地信任根中，否则导入端验签失败。跨信任域使用时，目标机器必须先通过 `fpm add-source`/信任根轮换流程信任对应 key，或对导出包用目标域的 key 重新签名（重新签名超出 `fpm export` 职责，需用发布工具）。无参数 `fpm update` 先生成全局更新计划，但 app/runtime 分别提交；一个失败不会回滚已提交项目，最终输出成功、跳过和失败清单。`--batch-prepare` 改变提交策略为"全部 prepare 成功后才提交任一项"：任一 prepare 失败则整个批次不提交，已 prepare 的 token 全部丢弃；**该选项非真正原子——已提交的 bundle 不会因后续 bundle 失败而回滚**，因为 commit 已持久化到 registry.db 并不可逆。如需全局原子性，用户应使用 `system-update.desc` 的 A/B 槽位事务。`--help` 与文档中明确标注其语义为"批量 prepare"，不暗示跨 bundle 回滚。**（旧别名 `--atomic` 因语义误导已移除，不再接受。）**

### 本地已下载 package 的安装

`fpm install <path>` 专门安装用户已经持有的本地 `.fap` 或 `.frp` package。它不通过源名称解析，也不要求远程索引可用；但本地 package 仍必须通过完整的本地信任链验证。路径必须指向一个普通文件，不能是目录、符号链接或未知扩展名。

```text
fpm install ./editor-1.1.0.fap
fpm install /media/usb/runtime-8.0.1.frp
```

本地安装步骤固定为：

1. 读取 tar package，拒绝绝对路径、`..`、反斜杠、重复条目、设备节点和未声明符号链接。
2. 解析 `manifest.json`，校验 package 扩展名与 `manifest.type`、当前架构、Forma 版本和 kernel ABI 一致。
3. 计算规范化 `manifest_hash`、文件树 hash 和 package hash。
4. 使用本地 trust root 验证 package signing key、key epoch、Ed25519 签名和本地撤销快照；撤销快照过期时拒绝安装。
5. 解析 `dependencies.runtimes` 和 `dependencies.system_libs`，生成精确 runtime instance 绑定；循环依赖或 ABI 冲突直接拒绝。
6. 在同一文件系统创建 `/Apps/.staged/<transaction-id>/` 和 `Prepared` journal，完成 prepare、原子 rename、commit 和 receipt 持久化。
7. 任一步失败都删除未提交暂存内容并将 journal 标记为 `RolledBack`；已经提交但清理中断的事务由 init 按 journal 恢复。

本地 package 不得绕过签名、hash、ABI 或依赖检查。`--force` 只能跳过交互确认，不能跳过安全验证；开发者模式下允许的未签名 package 必须显式记录审计事件。

`.fsp` system package 不能用 `fpm install` 安装；它仅能由签名 `system-update.desc` 写入非活动槽位的 `/System`。coreutils 等 `/Apps/system` 组件使用 `.fap`，同样只能在签名 `system-update.desc` 中以 `target: "apps/system/<name>"` 部署。

```text
fpm system upgrade ./system-update.desc
```

区别如下：`fpm install <path>` 处理单个本地 app/runtime package；`fpm install <name>` 从已配置源解析名称；`fpm system upgrade <system-update.desc>` 才能编排 system package、kernel、system libraries、配置变更和 A/B 回滚。

### 清理移除流程（macOS 风格）

`fpm remove <name>` 的完整流程：

1. 读取被卸载应用的 manifest.json，获取 `dependencies.runtimes` 列表
2. 查询 `/proc/<pid>/bundle_id`，检查是否有进程属于该 bundle
3. 若有运行中进程：
   - **GUI 应用**（有窗口系统连接且 winserver 可达）：发送"关闭请求"事件（winserver 转发），等待应用自行退出，超时 5 秒
   - **winserver 不可达时的回退**：headless 系统、单用户模式或 winserver 自身正在卸载时，winserver IPC 不可用。此时 GUI 应用回退到与 CLI 应用相同的 SIGTERM 路径（等待 3 秒），不因窗口系统缺失而阻塞卸载流程
   - **CLI 应用或无窗口系统**：发送 SIGTERM，等待 3 秒（`sleep 3`）
   - 也可选择提示用户手动关闭后重试，而非默认暴力关闭：
     ```
     Bundle MyApp 正在运行（PID 1234），请手动关闭后重试。
使用 `fpm remove --force MyApp` 强制关闭并移除。
     ```
4. 再次检查进程是否已退出
   - 若仍在运行 → 发送 SIGKILL，警告用户"进程未响应，已强制终止。**未保存的数据可能丢失**"
5. 调用 `sys_bundle_uninstall(app_id)` 从注册表注销应用
   - 内核在**同一写锁临界区内**对每个依赖的 runtime 做 `dep_count -= 1`，并返回 `dep_count` 归零的 runtime 列表（避免用户态多次 syscall 之间的 TOCTOU 窗口）
   - 用户态依据内核返回的归零列表，逐个提示用户"运行库 'dotnet' 已不被任何应用使用，是否一并卸载？[Y/n]"
   - 用户确认 → 调用 `sys_bundle_uninstall(runtime_instance_id)` + 删除该实例目录
   - 用户拒绝 → runtime 保留，标记为孤儿（`flags & ORPHANED`）
6. 删除已注销实例目录（`rm -r <bundle_path>/`）
7. 若为 runtime，检查该 runtime 实例的 `dep_count` 是否归零

### init 集成

init（PID 1）是唯一裸机程序，在注册表加载前启动。启动后执行以下步骤：

0. **恢复安装 journal 与 `.staged/` 目录**：遍历 `/Apps/.staged/` 中的事务目录
   - `Prepared` 但未 commit 的事务删除 payload 与 journal
   - `Committing` 事务依据 final_path、prepare token 与 registry receipt 幂等完成 commit 或回滚
   - `Committed` 事务仅清理已完成的 journal；不得在未判定状态前递归删除暂存目录
   - 恢复完成后才加载注册表，确保不会删除已注册但尚待清理的 payload
1. 加载 `registry.db` → 恢复注册表到内存
2. 读取 `/Config/manifests/system.jsonl`，批量注册所有 system bundle
   - 遍历目录中的 manifest.json 文件
   - 检查 `type == "app" && system == true` 标志位（`system: true` 是 app 上的标志位，不是独立类型；遗留的 `type: "system"` 已废弃）
   - 验证 entry 文件存在
   - 逐条调用 `sys_bundle_install_system`（或批量加载）
3. **不**做 `/Apps/system/` 与 `/Apps/user/` 的全目录扫描自动注册。Registry 是 bundle 的运行时权威（见 [fpm-design.md](fpm-design.md) 公理），目录存在不等于已安装；任意残留目录自动注册会让孤儿目录（注册表已删、文件未清）复活，违反公理。init 只恢复以下两类未完成事务，不做无 journal 的目录复活：
   - 遍历 `/Apps/.staged/` 中**带有效 `Prepared`/`Committing` journal 但未完成 commit** 的事务目录，依据 journal 的 final_path、prepare token 与 registry receipt 幂等完成 commit 或回滚（已在步骤 0 处理，此处仅对步骤 0 未覆盖的散落 staged 目录兜底）
   - 不重建无 journal receipt 的孤儿目录；孤儿目录由 `fpm gc` 在写锁临界区内按六条件谓词判定后清理
4. **fork+exec sysmgr**（`system: true`、`privileged: true` 的 `com.forma.sysmgr` app bundle）
   - sysmgr 读取 `registry.db` 快照，构建服务依赖图
   - 按拓扑序启动 `critical_service: true` 的服务
   - 每个服务按 `service.type`（`simple`/`forking`/`notify`/`oneshot`）执行启动语义，等待 ready
5. **等待 critical_service ready 门控**
   - init 等待 sysmgr 汇总所有 `critical_service: true` 服务 ready（默认 30 秒健康窗口）
   - 全部 ready → init 通过受认证请求让 bootloader 写 `boot.state = committed`
   - 任一超时/失败 → init 不提交 committed，bootloader 超时自动回 previous slot
6. sysmgr 启动非 `critical_service` 的剩余服务（按依赖序）
7. 启动 autostart 项（非 service 块的普通 `flags & AUTOSTART` app）
   - 遍历注册表中 `flags & AUTOSTART` 的条目
   - fork + exec 启动
8. 进入 `wait()` 主循环，同时监控 sysmgr PID（看门狗）
   - sysmgr 崩溃 → 等待 `sysmgr_respawn_delay`（默认 5 秒，避免崩溃循环烧 CPU），重新 fork+exec
   - sysmgr 从 `/Config/fpm/sysmgr.state` 读取上次持久化的服务状态，按 `restart` 策略恢复
   - 连续 `sysmgr_max_respawns`（默认 5）内崩溃 → init 放弃重启，标记系统 degraded，记录审计，不提交 committed

sysmgr 的完整架构、服务类型、状态机、崩溃恢复与 init 职责边界见 [fpm-services.md](fpm-services.md)。

### 源管理

源配置 `/Config/fpm/sources.conf` 是 FPM 专用的普通配置文件，不是 `.desc`，也不包含可执行指令。每个源使用一个 stanza；`priority` 越小越优先，`key` 指向已安装的源签名公钥或信任根指纹。

```conf
[source "local-packages"]
type = local
path = /Config/fpm/pkgcache
priority = 10
enabled = true

[source "forma-official"]
type = remote
url = https://packages.forma.org/v1/
priority = 20
key = forma-release
enabled = true
```

#### 客户端读取与缓存

FPM 启动或执行 `search/install/update/upgrade` 时，先解析 `sources.conf`，拒绝未知字段、重复名称、无效 URL/路径和不可用信任 key。远程源必须使用 HTTPS、固定 host 和固定 API 前缀；禁止 `file://`、跨 host 重定向、未声明端口和任意代理跳转。`local` 源直接读取其固定目录中的索引和 package；本地源配置、trust 目录和索引缓存只能由 root/FPM 写入。

`fpm add-source`、`remove-source` 和源 priority/key/channel 修改必须通过 FPM 受控接口执行；`/Config/fpm/sources.conf`、`/Config/fpm/trust/`、`/Config/fpm/indexes/`、`/Config/fpm/registry.db` 和事务 journal 的写权限仅授予 root/FPM。普通用户只能读取允许公开的源信息，不能直接改写源配置或信任根。

每个远程源至少提供以下资源：

```text
GET /v1/index.json       → 包元数据索引（含版本、类型、包 URL、SHA-256、签名 key/epoch）
GET /v1/index.sig        → index.json 的 Ed25519 签名
GET /v1/keys/<key-id>    → 可选的轮换公钥（必须由本地信任根授权）
GET /v1/revocations.json → 撤销列表及其签名
GET /v1/packages/<file>  → .fap/.frp/.fsp 文件
GET /v1/deltas/<file>    → 针对精确 base 的 delta package
```

`revocations.json` 的规范格式为：`{"repository_id": "...", "generation": 12, "issued_at": "...", "expires_at": "...", "keys": [{"key_id": "...", "revoked_epoch": 3, "reason": "..."}], "packages": [{"sha256": "...", "reason": "..."}]}`。整个对象由当前 repository key 签名；FPM 只接受 repository ID、generation 不回退且签名链有效的撤销列表，并将其与本地 trust 状态原子保存。

`index.json` 只是一种传输数据格式，不是可执行 `.desc`；签名覆盖规范化后的完整索引内容。索引必须包含 `repository_id`、单调递增的 `generation`、`issued_at` 和 `expires_at`。FPM 将验证源签名、信任 key、generation、索引有效期和每个 package 的哈希，已保存 generation 更高时拒绝旧索引，之后才把索引写入 `/Config/fpm/indexes/<source>/index.json` 等缓存文件。默认 `max_stale` 为 7 天；过期索引只能用于显式指定的本地、已签名 package，不能用于名称解析或自动更新。下载的 package 先写入临时文件，完成归档哈希、manifest_hash 和独立 package 签名验证后才进入 package 缓存；索引或包验证失败不得更新缓存。

搜索/安装流程：

```
fpm search <keyword>
  → 遍历 enabled 源
    → 读取本地缓存索引；过期时按策略刷新远程索引
    → 本地源：读取固定索引或扫描 path 中的 package manifest
    → 远程源：下载并验证 index.json/index.sig
  → 按 bundle_id、类型和版本去重；去重与候选选择统一走 [fpm-versioning.md](fpm-versioning.md) 的 `BundleResolver`（问题 B：跨源 package 选择），采用 **priority-first**：按源 priority 升序逐源扫描，在首个含满足约束候选的源内取版本最高者，禁止跨源拼凑
  → 显示匹配结果

fpm install <name>
  → 通过 `BundleResolver`（问题 B）在已验证索引中选择满足 OS/ABI 和依赖约束的精确 package；采用 priority-first，不跨源拼凑
  → 下载 package（或命中本地 package cache）
  → 验证 package 签名、manifest_hash、文件树哈希和 source 绑定
  → 进入既有 prepare/commit 事务
```

`fpm refresh [source]` 只刷新指定源（省略则刷新全部 enabled 源）的签名索引、轮换 key 和撤销列表，不安装或更新任何 bundle。`fpm update` 支持 `--channel <stable|testing>`、`--arch <target>` 和 `--pin <version>`，默认使用 `stable` 与当前系统 ABI，只使用已验证索引选择普通 app/runtime 包；`fpm system upgrade` 仍只接受签名的 `system-update.desc`，其中列出的 `.fsp` 包必须来自已验证索引或本地显式指定路径。

离线时 `fpm install`/`fpm update`/`fpm system upgrade` 可使用未过期的本地索引和 package cache，并始终使用本地信任根验证包签名；离线不能获知最新撤销状态，因此缓存索引超过 `max_stale` 或 key 已本地撤销时必须拒绝。显式路径提供的本地包不依赖远程索引，但仍必须通过 package 签名、哈希和 ABI 验证。网络只负责新鲜度和撤销状态，不能替代本地 Ed25519 包签名验证。

离线接受本地 trust root 和最近一次已验证撤销状态通过的 package，即使该密钥可能已在远程被撤销；这是有意接受的离线安全妥协，因为设备无法获知远程最新状态。超过 `max_stale`、本地已撤销或介质携带更新后的撤销列表时必须拒绝；安全关键环境应通过预置新 trust/revocation snapshot 缩短该窗口，而不能把离线安装描述为实时撤销检查。

#### 源服务器端约定

源服务器是静态文件服务或只读对象存储，不需要运行 FPM。发布工具在服务器外生成 `index.json`、`index.sig`、`revocations.json`、完整 package 和 delta package：索引中的每条记录必须包含 `repository_id`、`generation`、`bundle_id`、`type`、精确 `version`、目标 Forma/ABI、package 相对 URL、归档 `sha256`、`manifest_hash`、package signing `key_id` 与 `epoch`；delta 记录还必须包含 `base_version`、`base_tree_hash`、目标文件树哈希和 delta 哈希。发布流程先上传不可变完整/增量 package，再上传索引，最后原子替换一个带 generation 的索引指针，避免客户端看到半发布状态。

服务器不得接受客户端上传、执行 package 内脚本或根据请求动态改写索引。CDN/镜像可以缓存这些文件，但必须保留字节内容和签名；FPM 以签名内容为准，不以 TLS、HTTP 状态码或服务器域名作为包信任依据。

信任根轮换分为正常和紧急路径：正常轮换由当前 root 签署新 root/key manifest；紧急轮换使用系统镜像内置的 recovery public key 验证一次性的 recovery bundle/授权 `.desc`，该授权必须绑定设备系统 ID、旧 root 指纹、新 root 指纹、物理在场生成的 nonce 和有效期。bootloader/FPM 在授权成功后原子替换 trust root，并保留旧 root 指纹与审计记录；远程源不能单独触发根密钥替换。

### Shell PATH 与 Registry 优先级

```
命令执行查找顺序（sh 内置）：
  1. 绝对路径（以 / 开头）→ 直接执行
  2. 相对路径（包含 /）→ 按 CWD 拼接后执行
  3. PATH 环境变量 → 遍历 PATH 目录查找可执行文件
  4. Registry 别名 → 按名称查询 BundleRegistry
```

系统 PATH 至少包含 `/Apps/system/coreutils` 以及其他已批准的 system bundle command 目录。用户 `.fap` 不写入 `/Apps/system`；其 command 由 BundleRegistry 解析并在 PATH 未命中时按 active 用户 bundle 提供，或由用户 profile 显式加入对应的 bundle command 目录。任何用户入口仍受该 bundle 的 manifest 权限和 cwd 沙箱约束。

用户 CLI 的 registry 入口绑定全局键 `(command_name, bundle_instance_id)`：app 是全局的，任意用户均可执行，运行时以**调用方 uid** 鉴权，`$SELF` 绑定到调用方用户 home。active 映射的权威来源是事务提交时的显式写入（`sys_bundle_install_commit` 在写锁内原子更新）；当 active 映射缺失时，按 [fpm-versioning.md](fpm-versioning.md) 的 `BundleResolver`（问题 A：已安装实例的 active 回退解析）裁决：ABI 门 > 版本最高 > 实例 ID 最小，MAJOR 不隐式跨越。用户 profile 可生成受控 shim，shim 只调用 `fpm run <command>`（不携带 `--uid`，身份来自当前会话）；删除或切换 active 实例时同步失效旧 shim，避免命令悬挂到已移除 bundle。

**设计原则**：
- `sh` 的 PATH 查找优先于 registry，保证传统脚本行为不变
- `fpm run <name>` 作为显式 registry 调用，跳过 PATH 查找
- 若 PATH 命中，不检查 registry，避免歧义

**示例**：
```
# 按名称执行（sh 查找顺序：PATH → registry）
sh$ myapp

# 显式调用 registry（跳过 PATH）
sh$ fpm run myapp

# 绝对路径始终优先
sh$ /System/bin/sh
```

**冲突处理**：若 PATH 和 registry 中存在同名条目，PATH 优先。用户可通过 `fpm run` 强制使用 registry 版本。

### UX 设计

FPM 的命令行 UX 借鉴 nushell（结构化输出）、apt（事务摘要）、dnf（问题/解决方案格式），目标是让普通用户在终端里完成包/系统/服务管理的全部日常操作，而不必记忆大量开关。

#### 事务摘要（apt 风格）

任何会改变持久化状态的命令（`install`/`remove`/`update`/`system upgrade`/`service enable` 等）在执行前显示**事务摘要**，列出将要做的事，等待用户确认（`-y`/`--yes` 跳过）：

```
$ fpm install ./MyApp-1.2.0.fap
将执行以下操作：
  安装   com.example.MyApp 1.2.0           (app, 4.2 MiB)
  依赖   org.dotnet.runtime 8.0.2 已安装    (跳过)
  依赖   libstd>=1.0 由当前系统满足         (跳过)

总计：+4.2 MiB（净增），1 个新 bundle，0 个回退实例
需要下载：0 B（本地 package）
Proceed? [Y/n]
```

摘要显式区分**新增/依赖/跳过/回退实例保留**四类，让用户看到磁盘空间净增、依赖是否已满足、是否会保留旧实例——这是 apt 的核心 UX。

#### 问题/解决方案格式（dnf 风格）

依赖冲突、ABI 不满足、签名 key 过期等场景不直接报错，而是列出**问题**与可选**解决方案**：

```
$ fpm install MyApp-1.2.0.fap
问题：MyApp 1.2.0 要求 dotnet:>=8.1，但当前系统仅有 dotnet 8.0.2
解决方案：
  [1] 同时安装 dotnet 8.1.0（来自 forma-official 源，12 MiB）
  [2] 安装 MyApp 1.1.5（兼容 dotnet 8.0.x，来自同一源）
  [3] 中止
选择 [1/2/3]: _
```

#### 结构化输出（nushell 风格）

所有只读查询命令（`list`/`info`/`search`/`service list`/`system boot status`/`system trust list`/`system audit`）支持 `--json` 标志输出规范化 JSON，便于脚本与管道消费：

```
$ fpm list --json | jq '.[] | select(.type=="runtime")'
[
  {"id":2,"type":"runtime","name":"dotnet","bundle_id":"org.dotnet.runtime",...}
]
```

不带 `--json` 时输出人类可读表格（默认对齐、颜色区分类型/状态）。`--json` 输出**稳定 schema**，字段顺序与命名跨版本不变；新增字段作为可选键追加，不破坏旧脚本。

#### 进度条（apt 风格）

长耗时操作（下载、解包、`system upgrade` 写槽位）显示**进度条**与阶段标签，避免用户误判为挂起：

```
[##########··········] 50%  下载 MyApp-1.2.0.fap (2.1/4.2 MiB)
[##############······] 70%  校验签名与文件树哈希
[####################] 100% 提交注册表
```

进度条只输出到 TTY；管道或 `--json` 模式下退化为阶段性 JSON 事件行 `{"phase":"download","progress":0.5,...}`。

#### 颜色规则

- **绿**：成功、新增安装
- **黄**：警告、跳过、回退保留
- **红**：错误、失败、待卸载
- **青**：信息（依赖解析、源选择）
- **灰**：进度条背景、辅助说明

`NO_COLOR` 环境变量或 `--no-color` 标志关闭颜色，保证日志管道可读。

#### 退出码

| 退出码 | 含义 |
|--------|------|
| 0 | 成功 |
| 1 | 通用错误 |
| 2 | 参数/用法错误 |
| 3 | 签名/哈希/权限验证失败 |
| 4 | 依赖冲突或 ABI 不满足 |
| 5 | 磁盘空间不足 |
| 6 | 网络或源不可达 |
| 7 | 用户取消（非 `--yes` 时未确认） |
| 8 | sysmgr/bootloader 不可达（service/system 命令降级） |

退出码**稳定不变**，便于脚本判断分支。详细错误消息仍写到 stderr；`--json` 模式下错误也以 JSON 对象 `{"error":"...","code":3,...}` 输出到 stdout。

#### 全局标志

| 标志 | 说明 |
|------|------|
| `-y`/`--yes` | 接受权限与移除提示（非安全提示可被 `--no-confirm` 单独跳过） |
| `--no-confirm` | 跳过非安全提示（仍保留高风险权限 `--force` 要求） |
| `--force` | 接受高风险权限（`fs:write:/System`、`network:listen`、`process:signal`、`device:write`） |
| `--json` | 只读查询输出规范化 JSON |
| `--no-color` / `NO_COLOR=1` | 关闭颜色 |
| `--dry-run` | 列出将执行的操作，不修改状态（`gc`/`update`/`system upgrade` 适用） |
| `--channel <stable\|testing>` | 选择源 channel |
| `--arch <target>` | 指定目标架构 |
| `--pin <version>` | 固定版本 |
| `--security-updates` | 允许"安全更新例外"：当高优先源无满足约束的等价或更新候选时，可选用低优先源签名标记的安全修复（`channel: security`）；选择写入 audit/history。默认关闭（见 [fpm-versioning.md](fpm-versioning.md) 问题 B） |

#### 历史与撤销

`fpm system history` 显示**人类可读**升级摘要；`fpm system audit` 显示**哈希链校验**过的审计细节。普通 bundle 的"撤销"通过 `fpm update --rollback <name>` 回退到保留的旧实例；系统级撤销通过 `fpm system rollback [update-id]`。FPM 不提供"任意时间点撤销"——所有回退都受签名/ABI/槽位约束，但用户始终能看到历史与可回退点。

**两条回退路径的边界**（关键，避免混淆）：

| 维度 | `fpm update --rollback <name>` | `fpm system rollback [update-id]` |
|------|--------------------------------|----------------------------------|
| 域 | pkg | system |
| 粒度 | 单个普通 bundle（app/runtime），回退一代 | 整次系统升级事务（kernel + 系统库 + `system: true` app + 配置 + active 映射） |
| 回退对象 | 本地保留的上一代已验证实例 | A/B 槽位切回 previous + 恢复该 `update_id` 的配置/registry 快照 |
| 约束 | 旧实例仍在本机、通过签名/哈希/ABI 验证 | previous 槽位可用；跨版本降级需 recovery key 签发的授权 `.desc` |
| 是否触碰 boot.state | 否（纯用户态 active 映射切换） | 是（经 bootloader 受认证请求切槽位） |
| 是否触碰 `system: true` app | 否（`system: true` app 不走普通 bundle 回退） | 是（随槽位切换回滚） |

简记：**普通 bundle 回退一代**用 `fpm update --rollback`；**整个系统升级事务撤销**用 `fpm system rollback`。两者不可互相替代——`fpm update --rollback` 不能回退内核/系统库/`system: true` app，`fpm system rollback` 不操作单个用户 bundle 的实例级 active 映射（但随事务恢复 registry 快照时，该事务期间变更的 active 映射会一并回到快照值）。

---
