# FPM 系统升级与回滚

## 九、系统升级

### 格式

系统升级由 `system-update.desc` 编排，包文件分别保持各自格式：

```
/Config/fpm/updates/v1.1.0/
├── system-update.desc         ← 包集合、配置变更和重启要求
├── packages/uutils-1.1.0.fap
├── packages/dotnet-8.0.1.frp
└── packages/MyApp-1.1.0.fap
```

### 升级流程

```
fpm system upgrade <system-update.desc>
  → 预检：验证描述文件、包版本兼容性、配置操作、磁盘空间和当前槽位基线
  → 对每个完整或 delta .fsp/.frp/.fap artifact 独立执行完整性与签名验证
    → 不匹配 → 拒绝升级，提示"文件校验失败，升级包可能已损坏"
  → delta：在 inactive 槽位创建 CoW 快照，校验 base_version/base_tree_hash 后应用
    → 基线不匹配或目标树校验失败 → 丢弃快照并使用对应完整 package
  → 按组件类型分流：

  ┌──────────────────────────────────────────────────────┐
  │  组件类型    │  处理方式                   │ 重启需要 │
  ├──────────────┼────────────────────────────┼──────────┤
  │  内核        │ 写入非 active 系统槽位   │  是      │
  │  系统库      │ 写入非 active 系统槽位   │  是      │
  │  `system: true` app │ 替换文件 + 更新 manifest  │  否      │
  │  runtime     │ 委托给 fpm install     │  否      │
  │  app         │ 委托给 fpm install     │  否      │
  └──────────────────────────────────────────────────────┘

  → 写升级历史到 /Config/fpm/history.log
  → 如有内核/库升级，提示重启
```

**组件分流与 `dep_count` 的关系**：表中"委托给 fpm install"的 runtime/app 组件走**普通安装路径**——`sys_bundle_install_prepare` 正常解析 `dependencies.runtimes`、绑定实例 ID、在 commit 时递增 `dep_count`、在卸载时递减。这与 `system: true` app 的"跳过 `dep_count`"无关：`system: true` app 只依赖槽位作用域的 `dependencies.system_libs`（`/System/lib/*.so`），不持有 `/Runtimes/` 实例绑定，因此没有需要计数的引用（见 [fpm-lifecycle.md](fpm-lifecycle.md) \"安装流程\"）。`.desc` 中随系统发布的 runtime 是普通 `/Runtimes/` 实例，其 `dep_count` 由依赖它的用户 app（及 `.desc` 中同时发布的 app）正常驱动，GC 谓词照常适用。

### 原子升级校验流程

```
fpm system upgrade → 选择 full/delta → CoW 应用到非 active 槽位 → 完整目标树校验 → 设置 pending → 重启

  1. 校验和验证：读取 manifest.checksums，对 kernel/forma-os 和 libs/*.so 计算 SHA-256
     → 不匹配 → 拒绝（防止损坏或篡改的升级包导致系统无法启动）
  2. 将 kernel、系统库和待生效组件写入非 active 槽位；delta 只能写入已验证的 CoW 快照
  3. 保存 `/Config/fpm/upgrade.state`（previous_slot、target_slot、update_id、配置快照和 bundle active 映射）
  4. 创建 pending 标记（仅在所有校验和签名通过后写入）
  5. 重启后 bootloader 选择 target_slot，并将启动尝试次数设为 3 次
  6. init 完成健康检查后写入 committed；失败或超时则 bootloader 自动回 previous_slot
  7. 提交成功前 previous_slot 不得擦除
```

**关键保证**：完整性和 Ed25519 签名验证、delta 基线校验以及最终目标文件树校验都必须在写入 pending 之前完成；只有健康检查成功才能提交新槽位。升级状态记录必须幂等，断电恢复时只能进入 previous、pending 或 committed 三种明确状态。delta 只是下载优化，完整 package 始终是恢复基线。

### 事务性升级（热/冷组件一致性）

一次 `system-update.desc` 可能同时列出「冷组件」（内核/系统库，重启生效）和「热组件」（app/runtime/`system: true` app，立即生效）。若 v2.0 应用被立即热更新，而运行它的 v1.0 内核尚未重启，应用可能调用 v1.0 内核不存在的系统调用而崩溃。**原子性悖论**的解决规则：

- **描述文件的组件一致性标记**：`system-update.desc` 增加每个 package 的 `reboot_required` 字段（内核/系统库已声明）。`fpm system upgrade` 检测到**任一冷组件**时，将整个更新事务视为「冷升级」：
  - **延迟热组件应用**：app / runtime / `system: true` app 的更新**不立即生效**，而是暂存到 `/Config/fpm/transactions/<update-id>/staged/`，待重启后由 init 统一应用
  - **严格热更新例外**：允许用户显式 `--no-reboot --apply-hot-only`，但必须单独建立 hot-only 事务，并同时证明所有新 app/runtime/`system: true` app 的 `min_kernel_abi`、`system_libs`、runtime 实例、权限策略和配置 schema 均兼容当前系统；任一证明缺失即拒绝。该模式不得修改 kernel、系统库或 boot slot，也不能绕过 package 签名与 rollback 约束。
- **ABI 防线**：所有 bundle 声明 `min_kernel_abi`。热组件应用前校验 `min_kernel_abi <= KERNEL_ABI_VERSION`；不满足则拒绝启动，提示"需要先升级内核并重启"
- **重启后统一生效**：init 检测 `/Config/fpm/transactions/<update-id>/staged/` → 校验 ABI → 应用全部热组件 → 清空对应暂存目录。从而保证新内核 + 新应用**原子地同时生效**

运行中的可执行文件和 runtime 不做原地覆盖：更新始终写入新版本实例或新槽位，完成校验后用目录级 temp+rename 原子切换 active 映射。已经运行的进程继续持有旧 inode/旧 runtime 实例，新的 exec 只解析新 active 实例；旧实例在进程、receipt 引用和 `dep_count` 均归零后再清理。

### 服务升级的热/冷路径切换

`system-update.desc` 中声明 `service` 块的 bundle 升级时，由 `reboot_required` 字段决定走热路径还是冷路径，热路径的切换策略由 manifest 的 `service.upgrade_strategy` 声明（`.desc` 不覆盖）：

- **热路径**（`reboot_required: false`，对应 app / runtime / `system: true` app 中非内核/系统库组件）：新实例 commit 后 active 映射切换；sysmgr 收到 registry 变更事件，按 `service.upgrade_strategy` 处理：
  - `restart`（默认）：停止旧实例服务 → 启动新实例服务，存在短暂中断窗口
  - `roll`：启动新实例服务 → 等待 ready → 停止旧实例服务，零中断，要求新实例支持双实例并存
- **冷路径**（`reboot_required: true`，对应 kernel / 系统库 / 受其约束的 `system: true` app）：服务实例随 A/B 槽位切换；init 重启后 sysmgr 从新槽位 manifest 读取服务定义并按依赖序启动，旧槽位的服务进程随系统关机自然停止

热路径受事务性升级「延迟热组件应用」约束：若同一 `system-update.desc` 同时含冷组件，则热组件不立即生效，而是暂存到 `/Config/fpm/transactions/<update-id>/staged/`，待重启后由 init 统一应用（见上文「事务性升级」）。`--no-reboot --apply-hot-only` 例外路径仍受 ABI 防线约束。详见 [fpm-services.md](fpm-services.md) \"升级时的服务切换\"。

### 冷启动 A/B 槽位策略

```
/System/slots/A/           ← kernel、系统库、Tools、Apps/system、manifests
/System/slots/B/           ← kernel、系统库、Tools、Apps/system、manifests
/Config/fpm/boot.state    ← active/pending/previous/attempts
```

bootloader 根据 `boot.state` 选择槽位，并将所选槽位的 `System/bin/`、`Apps/system/` 和 `manifests/` 挂载为活动视图 `/System/bin/`、`/Apps/system/` 和 `/Config/manifests/`；因此 `system: true` 应用 bundle 与 kernel、系统库一起回滚。`/Config/fpm/`、`/Apps/user/` 和 `/Runtimes/` 是跨槽位共享的管理数据，不由 `system: true` app 的 A/B 回滚直接覆盖。新槽位连续健康启动并由 init 提交后才成为 active；失败、看门狗超时或启动次数耗尽时自动回到 previous 槽位。

`boot.state` 只有 bootloader 能写。FPM/init 在 `PendingReboot` 阶段写入 `/Config/fpm/upgrade.state`，然后通过 bootloader 的受认证 IPC/系统调用提交 `set_pending(update_id, target_slot, attempts)` 请求；bootloader 校验请求与 upgrade journal 一致后，才原子更新 `boot.state`。用户态不能直接修改 boot.state 或启动尝试次数。

**为什么 FPM 介入 bootloader**：FPM 在本设计里不只是 app 包管理器，还承担系统更新器职责——原子升级内核与系统库。app 安装/移除/依赖计数是纯用户态的，不碰 bootloader；但内核与系统库的原子升级必然跨重启边界，而"跨重启的原子性 + 失败自动回滚"用户态自己做不到，受三条硬约束制约：① 用户态无法观测自身启动失败（坏内核可能让 init 起不来，无法自回滚）；② 启动尝试次数必须在任何用户态代码运行前递减，否则坏内核起不来、计数不动、系统砖；③ 若用户态能直接写 `boot.state`，坏的用户态就能把坏槽位标成 committed 绕过健康检查而永久砖机。因此职责严格分离：FPM 负责**准备 + 暂存**（写非 active 槽位、校验签名/哈希/目标树、写 `upgrade.state`），然后通过受认证请求让 bootloader 写 pending；bootloader 才是 `boot.state` 的唯一写者，选槽位、递减 attempts，init 健康检查通过才发认证请求写 committed，失败/超时由 bootloader 自动回 previous。这是 Android OTA / ChromeOS / coreboot 的标准 A/B 安全模型。若 FPM 只做 app 安装（如 npm/cargo），它根本不需要碰 bootloader——边界扩展源于承担系统更新职责。

### 系统升级提交状态机

`system-update.desc` 中的所有包、配置变更和 bundle active 映射共享同一个 `update_id`。提交状态只能按以下顺序推进：

```text
Prepared → Staged → PendingReboot → Booted → Committed
                                      └──────→ RolledBack
```

- `Prepared`：描述文件、所有包签名/哈希、配置目标和磁盘空间均已验证。
- `Staged`：包写入非 active 槽位或 bundle 暂存目录，配置写入 journal，不改变可见 active 状态。
- `PendingReboot`：upgrade journal 记录 `update_id`、previous/target slot、attempts；FPM/init 通过受认证 boot 请求让 bootloader 写入同样的字段，bootloader 完成双副本 fsync 后才允许重启。
- `Booted`：init 在 60 秒健康窗口内校验 kernel ABI、`registry.db` receipt、配置快照，fork+exec sysmgr 并**通过 sysmgr 汇总**所有 `critical_service: true` 的 `system: true` 应用 bundle 的 ready 信号——init 不直接逐个监控每个关键服务，而是等待 sysmgr 经私有 IPC/pipe 报告 `"all critical ready"` 或 `"failed: <bundle-id>"`。sysmgr 按服务依赖图拓扑序启动各关键服务，每个服务按其 `service.type` 的 ready 判定（`simple` exec 成功、`forking` 父进程退出、`notify` 收到受认证 IPC ready、`oneshot` 进程退出 0），单个关键服务 ready 超时默认 30 秒。init 收到 sysmgr 的 `"all critical ready"` 才提交 `Committed`；sysmgr 报告失败、init 健康窗口超时、kernel ABI/`registry.db` receipt/配置快照校验失败均视为启动失败。详见 [fpm-services.md](fpm-services.md) \"启动序列\"与 [fpm-cli.md](fpm-cli.md) \"init 集成\"。
- `Committed`：一次写锁事务提交 registry、active 映射和配置 journal，然后 bootloader 才清除 previous slot。

**升级租约（`install_system` 授权）**：`sys_bundle_install_system` 只接受 PID 1 或持有租约的进程。`fpm` 需要安装系统 bundle 时写 `/State/fpm/lease.request`（`pid` + `update_id` 两行），随后向 init 发送 `SIGUSR1`（init 注册空处理函数，用于打断轮询睡眠）；init 每次主循环检查该文件，调用 `sys_bundle_system_lease` 授予绑定 `(pid, spawn_serial)` 的 10 分钟租约并写 `/State/fpm/lease.granted`。fpm 在 25 秒窗口内轮询 `lease.granted`，每 2 秒重写一次 request 并重新通知 init（自愈丢失的唤醒）。租约只解除“谁能调用”的授权，系统包仍必须通过内核验签、epoch/撤销和文件树校验；目标进程退出或超时后租约自动失效。
- 任一阶段失败：幂等恢复到 previous slot、旧 active 映射和配置快照，删除 `/Config/fpm/transactions/<update-id>/staged/` 的未生效热组件与 CoW 快照，状态标记为 `RolledBack`。清理失败时保留带 `RolledBack` 标记的 journal，由下一次 init 在恢复前重试；绝不让暂存内容自动生效。

`/Config/fpm/boot.state` 由 bootloader 独占写入，使用双副本、序列号、校验和和不可回退的单调 epoch；普通用户态不能通过修改文件选择旧槽位或清零启动尝试次数。`/Config/fpm/upgrade.state` 由 `fpm/init` 写入，但每条记录必须绑定同一个 `update_id`，不能只依赖文件名或版本号；两者通过 `update_id` 和目标槽位交叉校验。

### 配置与持久化存储事务

系统升级可能同时修改系统配置文件和 `/Config/fpm/` 下的多个结构化持久化存储（数据库）。这些数据都在跨槽位共享的 `/Config/`（及 `/Config/fpm/` 子树）下，**不随 A/B 槽位切换自动回滚**，必须由 `fpm system upgrade` 显式建立事务性保护，否则断电或回滚后会出现"新内核 + 旧配置 / 旧数据库"的不一致状态。

#### 受升级事务保护的持久化存储

`/Config/fpm/` 下任何由 FPM/init 管理的结构化持久化存储都纳入升级事务保护，当前至少包括：

| 存储 | 路径 | 性质 | 升级期变更来源 |
|------|------|------|----------------|
| bundle 注册表 | `/Config/fpm/registry.db` | 用户 bundle 条目、active 映射、`dep_count` | 新增/替换实例、active 切换、依赖计数 |
| 信任状态 | `/Config/fpm/trust/` | 信任根指纹、已接受 key epoch | 根密钥轮换、recovery 授权 |
| 撤销快照 | `/Config/fpm/revocation.snapshot` | 已验证的撤销列表与 generation | 撤销列表刷新、generation 推进 |
| 源索引缓存 | `/Config/fpm/indexes/<source>/index.json` | 已验证远程索引 | 升级中刷新的源索引 |
| 源配置 | `/Config/fpm/sources.conf` | 源 endpoint、priority、key | 升级显式修改源集合 |
| 审计哈希链 | `/Config/fpm/audit.log` + `audit.genesis` | 只追加 JSONL 哈希链 | 升级动作本身追加记录 |

新引入的结构化存储必须在加入 `/Config/fpm/` 时同步登记到此表，并实现对应的事务接口；未登记的存储不得由升级修改。

**保护范围 ≠ 命令归属**：本表列的是"升级事务必须快照/回滚的存储"，不是命令 namespace 归属。日常写入的命令归属为：`registry.db`/`sources.conf`/`indexes/`/`revocation.snapshot` 由 **pkg 域**命令写入（`fpm install`/`remove`/`add-source`/`remove-source`/`source set`/`refresh`）；`trust/`/`audit.log` 由 **system 域**命令写入（`fpm system trust`/`audit`）。升级事务保护的是"`.desc` 可能修改这些存储时的原子性"，与平日哪个 namespace 写它无关——同一 `update_id` 下，pkg 域存储与 system 域存储必须一起提交或一起回滚。详见 [fpm-cli.md](fpm-cli.md) "命令结构与多调用二进制"的 namespace 映射表。

#### /System 槽位文件（槽位作用域，自动回滚）

与上表跨槽位共享的持久化存储不同，`/System` 下的文件是**槽位作用域**的，随 A/B 切换自动回滚，不需要单独快照。升级改动量最大的正是这一部分：

| 子树 | 路径 | 升级期变更 | 回滚方式 |
|------|------|-----------|----------|
| 内核镜像 | `/System/slots/<slot>/kernel` | 写入非 active 槽位 | 切回 previous 槽位 |
| 系统库 | `/System/slots/<slot>/lib/*.so` | 整体替换到非 active 槽位 | 切回 previous 槽位 |
| 系统工具 | `/System/slots/<slot>/Apps/system/<name>/` | `.fap` 部署到非 active 槽位 | 切回 previous 槽位 |
| system app | `/System/slots/<slot>/Apps/system/<bundle-id>/<ver>/` | 写入非 active 槽位 | 切回 previous 槽位 |
| 槽位 manifests | `/System/slots/<slot>/manifests/*.json` | 随组件更新写入非 active 槽位 | 切回 previous 槽位 |

`/System` 槽位文件的原子性由 CoW 快照 + 目标树校验 + pending 提交保证：delta 只能写入已验证 `base_version`/`base_tree_hash` 的 CoW 快照，基线不匹配或目标树校验失败则丢弃快照并改用完整 package。写入非 active 槽位、完成最终目标文件树校验、通过 Ed25519 签名后才设置 pending；init 健康检查通过才提交，失败或看门狗超时由 bootloader 自动回 previous。**bootloader 挂载语义**：所选槽位的 `System/bin/`、`Apps/system/` 和 `manifests/` 被挂载为活动视图 `/System/bin/`、`/Apps/system/` 和 `/Config/manifests/`，因此 `system: true` app 与 kernel、系统库一起随槽位切换回滚，不需要单独的配置 journal。

槽位作用域与跨槽位共享的边界是关键：`/System` 文件随槽位原子切换，`/Config/fpm/` 持久化存储则需要显式快照/journal。两者通过同一 `update_id` 关联：`Committed` 时槽位提交与跨槽位存储提交必须都完成，任一失败则整体进入 `RolledBack`。

#### 通用快照与回滚协议

所有受保护的持久化存储遵循同一套快照/回滚协议，`registry.db` 只是其中一个实例：

1. **快照写入**：`fpm system upgrade` 在 `Staged` 阶段对每个受影响的存储写入快照或 journal diff 到 `/Config/fpm/transactions/<update-id>/<store>.snapshot`（或 `<store>.journal`）。快照记录受影响条目的旧状态；只追加存储（如 `audit.log`）只记录新追加的起始偏移与哈希链锚点，不复制全文。
2. **原子持久化**：每个存储的写入复用各自既有协议——可重写存储走 `tmp → fsync → rename 覆盖 → fsync 父目录`，并在对应写锁临界区内完成；只追加存储只追加新行并 fsync。绕过受控接口的直接裸文件写入一律视为损坏并拒绝。
3. **延迟提交**：升级事务对持久化存储的全部修改必须在 `PendingReboot` 之前落入 journal/快照；`Booted` 健康检查通过后由 init 在 `Committed` 阶段一次性提交（对可重写存储即原子 rename，对只追加存储即确认保留）。
4. **回滚恢复**：`RolledBack` 时按快照逆序恢复每个存储到升级前状态；只追加存储通过截断到快照记录的偏移并重算哈希链锚点恢复。快照与 `upgrade.state` 共享同一 `update_id`，断电恢复时按 `update_id` 交叉校验后才执行恢复或清理。`Committed` 成功后快照可清理。

#### 配置文件三层所有权

`system-update.desc` 中的 `ApplyConfig` 节点按目标路径所属层级采用不同策略，路径归属在 `fpm` 内部以规范前缀判定，不接受 `.desc` 自行声明任意路径：

| 层级 | 路径前缀 | 允许操作 | 说明 |
|------|----------|----------|------|
| 系统所有 | `/Config/system/`、`/Config/os-release` 等 | `replace`、`merge`、`delete` | 由系统升级独占管理，用户和应用不得直接写入 |
| 共享 | `/Config/fpm/`、`/Config/manifests/` | `merge`（受限）、`replace`（仅升级 journal） | 升级可写入受控子项；`sources.conf`、`registry.db` 等通过专用接口而非裸文件操作 |
| 用户所有 | `/Home/<uid>/...`、`/Config/users/<uid>/` | 永不触碰 | 升级不得修改任何用户数据，即使用户请求 |

配置操作只允许经过 schema 校验的 `replace`、`merge`、`delete`。`merge` 采用对象键递归合并，数组默认整体替换，类型冲突直接失败；`delete` 必须精确匹配既有键，不得用通配符。每次操作在执行前把旧值（和键哈希）写入 `/Config/fpm/transactions/<update-id>/config.journal`，提交按 journal 顺序应用，回滚按 journal 逆序恢复。schema 未声明或校验失败的键拒绝写入；任何指向用户所有层的 `ApplyConfig` 节点直接拒绝整个 `.desc`。配置 journal 与 `upgrade.state` 共享同一 `update_id`，断电恢复时先交叉校验 `update_id` 与 journal 完整性，再决定重放或回滚。

#### registry.db 快照与回滚

系统升级中的 `system: true` app 条目是派生状态——init 从槽位 manifests 重建，A/B 回滚时自动跟随槽位切换。用户 bundle（app/runtime）条目则存储在跨槽位共享的 `/Config/fpm/registry.db` 中，不受 A/B 回滚直接覆盖。因此 `fpm system upgrade` 在 `Staged` 阶段必须将 `registry.db` 的快照（或 journal diff）写入 `/Config/fpm/transactions/<update-id>/registry.snapshot`，记录所有受影响条目的旧状态（active 映射、`dep_count`、`resolved_runtime_ids`、`flags`、`source_type`、`integrity`）。`Committed` 成功后快照可清理；`RolledBack` 时按快照逆序恢复用户 bundle 条目、active 映射和 `dep_count`，使注册表与文件系统 payload 一致。快照与 `upgrade.state` 共享同一 `update_id`，断电恢复时按 `update_id` 交叉校验后才执行恢复或清理。

**升级期 registry 单写者**：一旦进入 `Staged`（持有 `update_id`），**pkg 域的 registry 写入（`fpm install/remove/update` 的 commit）必须被拒绝或挂起**（返回 `EBUSY`），直到该事务 `Committed`/`RolledBack`；否则 pkg 域与 system 域会并发写同一 `registry.db`。`Committed` 由 init 在**同一 registry 写锁临界区**内一次性应用快照 diff + 槽位提交；`RolledBack` 在同一临界区按快照恢复。这条"单写者 + 提交点唯一"规则消除"新内核 + 旧 registry"的不一致。

`registry.db` 本身的写入复用既有持久化协议：写 `registry.db.tmp` → fsync → rename 覆盖 → fsync 父目录，并在同一写锁临界区内完成。升级事务对注册表的修改（新增/替换 active 映射、递增/重置 `dep_count`、写入新条目 receipt）必须在 `PendingReboot` 之前全部落入 journal 与快照，`Booted` 健康检查通过后由 init 在 `Committed` 阶段一次性提交。任何对 `registry.db` 的直接裸文件写入（绕过 `sys_bundle_install_commit` / 受控 registry 接口）均视为损坏并拒绝。

#### 配置与持久化存储的一致性边界

- **统一 `update_id`**：槽位、`upgrade.state`、配置 journal、各存储的 `<store>.snapshot`、boot.state 全部绑定同一 `update_id`，断电恢复按 `update_id` 交叉校验，缺一即进入 `RolledBack`。
- **不跨槽位自动回滚**：配置与持久化存储回滚只能由 `fpm system rollback` 按 journal/快照显式执行，不依赖槽位切换。
- **幂等恢复**：`Prepared`/`Staged` 的事务可安全丢弃；`PendingReboot`/`Booted` 未提交的事务按 journal 重放或回滚，绝不自动生效。
- **只追加存储特殊处理**：`audit.log` 等只追加存储不回滚已写入的记录，而是在 `RolledBack` 时追加一条 `rollback` 审计记录并截断未完成事务的悬挂行，保持哈希链连续。
- **用户数据不可触碰**：升级任何阶段都不得写入 `/Home/` 或 `/Config/users/`，违反该约束的 `.desc` 在 AST 校验阶段即被拒绝。
- **新存储登记制**：新引入 `/Config/fpm/` 下的结构化存储必须先登记到"受升级事务保护的持久化存储"表并实现事务接口，才能由升级修改；未登记存储的写入请求拒绝。

### 审计、符号链接与 epoch

FPM 将安装、移除、更新、回退、源修改、权限拒绝、签名/哈希验证失败和恢复动作追加写入 `/Config/fpm/audit.log`，采用**逐行 JSON（JSONL）**格式，每行一条独立记录。每条记录包含序列号、时间、uid、操作、bundle/update ID、结果、前一条哈希和本条哈希；首条记录的 `prev_hash` 锚定在 `/Config/fpm/audit.genesis`（镜像构建期写入、只追加、不可重写）以提供哈希链起点。仅 root/FPM 可写；启动时验证哈希链断裂并告警，并检测行数与文件大小异常跳变以标记可能的截断。`history.log` 仅用于用户可读的升级摘要，不能替代审计日志。

**链头锚定（B7）**：仅靠"内部连续性 + 行数跳变"**无法**检出"尾部截断后重算链"。因此每次事务提交（registry 变更或 `system upgrade`）都必须把当时的审计链头 `(seq, hash)` 写入 `upgrade.state`（或 registry 快照）作为锚点；`fpm system audit` 除校验内部连续性外，**还须与最近锚定链头匹配**，不匹配即报篡改/截断。

bundle 如需符号链接，manifest 必须在 `symlinks` 中逐项声明 `{path, target}`；`path` 位于 `files`，`target` 必须是相对路径，规范化后仍位于同一 bundle 根内，且目标字符串参与 manifest 哈希。未声明链接、绝对 target、`..` 逃逸和循环链接均拒绝。

签名 `epoch` 是每个 trust key 的单调递增发布世代，用于阻止已撤销或旧密钥材料/元数据被重放。FPM 持久化每个 key 已接受的最大 epoch；低于该值的索引、package 或 `.desc` 拒绝。合法 key 轮换或系统恢复只能由当前受信任 root/recovery key 签署并显式提高或授权例外，不能由服务器自行降低 epoch。

### 回退机制

- **内核/库/系统配置**：系统升级一般只能通过 A/B 槽位回滚；`fpm system rollback [update-id]` 将 active 槽位切回 previous，并恢复该升级事务保存的配置快照；启动失败时由 bootloader 自动回退。默认禁止直接安装旧版本系统包降级。
- **授权系统降级**：若 previous 槽位不可用或需要跨版本降级，`fpm system rollback` 必须接收由受信任 recovery/rollback key 签发的授权 `.desc`。授权必须绑定系统 ID、目标版本、`update_id`、全部 package 哈希、有效期和签名 epoch；没有授权时拒绝执行。
- **普通 bundle**：普通 app/runtime 不受系统 recovery key 约束。升级以新实例 prepare/commit 并原子切换 active 映射；`fpm update --rollback <name>` 可以切换到本地保留的旧实例，但旧 package 仍必须通过普通完整性、签名和 ABI 验证。app 默认保留恰好一个上一代已验证实例（`--no-keep-old` 才不保留），因此 `fpm update --rollback` 始终可回退一代；`system: true` app 不走普通 bundle 回退，只随 A/B 槽位切换；runtime 默认保留旧实例直至其精确 `dep_count` 与运行进程均归零，`--replace` 只对满足该条件的实例生效。
- **全盘**：保留已知良好的 `disk.img` 镜像作为最终兜底；它不替代 A/B 槽位的正常回退流程。

### 升级历史

```jsonl
// /Config/fpm/history.log （JSONL，每行一条记录）
{"date":"2026-08-06 10:00:00","from":"1.0.0","to":"1.1.0","components":["kernel","libos","sh"],"status":"completed"}
{"date":"2026-08-14 22:30:00","from":"1.1.0","to":"1.1.1","components":["sh"],"status":"rolled_back"}
```

---
