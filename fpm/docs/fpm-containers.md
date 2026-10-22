# FPM 容器格式

## 扩展名

| 扩展名 | 类型 | 用途 | 执行入口 |
|---|---|---|---|
| `.fap` | 单包 | app package | `fpm install` / `fpm update` |
| `.frp` | 单包 | runtime package | `fpm install` / `fpm update` |
| `.fsp` | 单包 | system 基础载荷 | 仅由 `fpm upgrade` 消费 |
| `.set` | 多包集合 | 普通软件套件或离线多包安装 | `fpm install` |
| `.fup` | 系统更新集合 | A/B、CoW、ABI 和回滚升级 | `fpm upgrade` |

`.set` 是通用多包集合，不能写入 `/System` 或 `/Apps/system`。其中的每个 `.fap/.frp/.fsp` 仍必须独立验证 Manifest、文件树 hash、package hash 和签名。

`.fup` 是 `.set` 的系统升级专用类型，必须包含签名的 `update.desc`、resolved lock、包签名、撤销快照和完整 fallback 包。它只能通过 `fpm upgrade` 执行，不能由 `fpm install` 或 `fpm update` 处理。

扩展名不是信任边界。FPM 必须验证容器内 canonical metadata 的签名 `kind`，并要求它与命令和文件扩展名一致：

```text
.set -> kind: package-set / offline-install
.fup -> kind: offline-update
```

## 与既有规范的关系

容器不重新定义嵌套 package 的格式。Manifest、`manifest_hash`、文件树 hash、package hash、Ed25519 package signature、key epoch、撤销策略和路径安全规则以 [fpm-format.md](fpm-format.md) 和 [fpm-security.md](fpm-security.md) 为唯一权威来源；`.set/.fup` 只定义外层集合的索引、绑定和执行边界。系统升级的 A/B、CoW、boot state 和 journal 状态机以 [fpm-upgrade.md](fpm-upgrade.md) 为唯一权威来源。

## 外层 Metadata Schema

`.set` 和 `.fup` 的 `metadata.json` 必须使用 canonical JSON，并拒绝未知字段。签名字段本身不参与 `metadata_hash`，但 `signature` 覆盖以下规范化对象：

```json
{
  "schema": 1,
  "kind": "package-set",
  "container_id": "com.example.office",
  "created_at": "2026-08-16T00:00:00Z",
  "arch": "x86_64",
  "os": "forma",
  "os_version": "1.1.0",
  "packages": [
    {
      "path": "packages/editor.fap",
      "type": "app",
      "id": "com.example.editor",
      "version": "1.1.0",
      "manifest_hash": "sha256-<64 hex>",
      "tree_hash": "sha256-<64 hex>",
      "package_hash": "sha256-<64 hex>"
    }
  ],
  "signature": {
    "key_id": "publisher-1",
    "epoch": 4,
    "sig": "<base64 or hex signature>"
  }
}
```

字段约束：`schema` 当前必须为 `1`；`kind` 只能是 `package-set`、`offline-install` 或 `offline-update`；`container_id` 必须满足 bundle id 规则；`arch`、`os_version` 必须与当前系统或描述文件目标一致；`packages` 不得为空、不得有重复 path/id，且 `type` 必须与 `.fap/.frp/.fsp/.img` 扩展名一致。每个 package 的三种 hash 都必须与实际嵌套内容和 Manifest 验证结果一致。

**delta 成员**：包条目带 `base_version`/`base_tree_hash` 时，该成员是 delta 容器（其字节非 `.fap`），以**目标 package 的逻辑路径与扩展名**寻址；条目里的 `manifest_hash`/`tree_hash` 记为**目标**的哈希，`package_hash` 记为 delta 字节的 SHA-256。是否为 delta 只由元数据判定，不得靠扩展名区分（见 [fpm-format.md](fpm-format.md)）。

`.fup` 的 metadata 还必须包含：

```json
{
  "kind": "offline-update",
  "update_id": "forma-2026-001",
  "from": "1.0.0",
  "to": "1.1.0",
  "desc_path": "update.desc",
  "target_arch": "x86_64",
  "target_os_version": "1.1.0",
  "revocations_path": "revocations.json"
}
```

`.fup` 的 `update_id/from/to` 必须与 `update.desc` 字段逐字相等；`packages[]` 必须与 `update.desc.packages[]` 和 `resolved_lock.packages[]` 一一对应。`update.desc` 仍须按 fpm-format 中的 `.desc` schema 校验，不能因为被包进 `.fup` 而降低校验要求。

## 签名覆盖和撤销

外层容器签名以 **`metadata.signature` 为唯一权威**：Ed25519 覆盖 `metadata_hash`、按 UTF-8 字典序排列的成员路径、成员字节 SHA-256 和成员 package hash。`signatures/container.sig` 若存在，**必须与 `metadata.signature.sig` 逐字节一致**，否则容器非法——它只是便于工具读取的副本，不是第二份权威。嵌套 package 仍必须验证自己的 package signature；外层签名不能替代 package 签名，也不能替代 `.desc` 签名。

验证顺序固定为：本地 trust root → key id/epoch → Ed25519 → repository/device 绑定 → 本地撤销快照 → 外层 `metadata_hash` 与 `metadata.signature`（并校验 `signatures/container.sig` 若存在则与之一致）→ 成员 hash（`package_hash`）→ 嵌套 package signature → `.fup` 的 `update.desc` signature。撤销快照必须未过期且 generation 不得回退；离线模式不得声称拥有远程最新撤销状态。

## 完整校验流程

FPM 在任何写入或安装动作前完成以下只读阶段：

1. 限制容器大小、成员数量、路径长度和 metadata 字符串长度。
2. 扫描外层归档，拒绝绝对路径、`..`、重复路径、符号链接、设备节点和未知顶层文件。
3. 解析并拒绝 metadata 未知字段，验证 `kind` 与扩展名、命令和目标操作一致。
4. 验证外层签名、撤销快照、generation、epoch 和所有成员 hash。
5. 逐个解包到隔离临时目录，执行 Manifest、扩展名、文件清单、文件 hash、tree hash、package hash 和 package signature 校验。
6. 对 `.set` 生成普通 `InstallPlan`；对 `.fup` 验证 `from`、ABI、resolved lock、delta 基线、fallback、配置白名单和目标槽位。
7. 只有完整计划无冲突时，才进入 prepare；任一步骤失败都删除临时内容并保持系统状态不变。

## 事务状态

`.set` 使用普通 bundle transaction：`Prepared → Committing → Committed`，失败进入 `RolledBack`。`.fup` 使用系统升级状态：`Verified → Prepared → PendingReboot → Booted → Applied`；校验失败停在 `Verified` 前，CoW 写入失败进入 `RolledBack`，健康启动失败由 bootloader 回到 `previous`。任何容器都不能直接写 `boot.state`，也不能在预检完成前设置 `pending`。

## 容器布局

`.set` 和 `.fup` 都使用规范化 `tar` 外层归档。归档内只允许普通文件，路径使用 UTF-8 相对路径、按字典序排列，不允许绝对路径、`..`、反斜杠、重复项、符号链接或设备节点。

```text
metadata.json
packages/<name>.fap
packages/<name>.frp
packages/<name>.fsp
signatures/container.sig
revocations.json              # 可选
update.desc                   # 仅 .fup 必须存在
```

`metadata.json` 使用 canonical JSON，最小字段如下：

```json
{
  "schema": 1,
  "kind": "package-set",
  "container_id": "com.example.office",
  "created_at": "2026-08-16T00:00:00Z",
  "packages": [
    {
      "path": "packages/editor.fap",
      "type": "app",
      "package_hash": "sha256-...",
      "manifest_hash": "sha256-..."
    }
  ],
  "signature": { "key_id": "publisher-1", "epoch": 4, "sig": "..." }
}
```

`.fup` 使用 `kind: "offline-update"`，并额外要求 `update_id`、`from`、`to`、`desc_path`、目标架构和目标系统版本。`packages[]` 必须与 `update.desc` 和 `resolved_lock` 一一对应。

## `.set` 语义

`.set` 面向普通软件套件或离线多包安装。FPM 先生成完整 `InstallPlan`，再按依赖顺序处理 app/runtime package；缺失依赖、循环依赖、架构不匹配或任一包验证失败时，整个集合失败，不允许部分提交。

`.set` 不得包含 `update.desc`、kernel image 或 `target: "system"`/`target: "apps/system/..."`。它只能产生 `/Apps/local` 或 `/Runtimes` 下的普通实例，并使用普通 bundle transaction；`.set` 本身不登记为 BundleRegistry 实例。

## `.fup` 语义

`.fup` 只能通过 `fpm upgrade` 执行，且执行阶段不访问源、不重新求解依赖：

1. 验证容器路径、metadata、容器签名、撤销快照和 key epoch。
2. 验证 `update.desc` 签名，确认 `from` 等于当前系统版本，检查 `update_id` 未重放。
3. 逐个验证嵌套 package 的扩展名、Manifest、签名、`manifest_hash`、`tree_hash` 和 `package_hash`。
4. 对 delta package 验证 `base_version` 和 `base_tree_hash`；不匹配时只能使用声明的完整 fallback。
5. 执行全局依赖、kernel ABI、system library ABI、配置白名单和目标路径预检。
6. 在非活动 A/B 槽位创建 CoW snapshot，完成所有 package 写入和最终文件树 hash 校验。
7. 写入 `upgrade.state` 和 `pending`，重启后由 init/bootloader 完成健康检查；失败则回滚旧槽位。

任何步骤失败都不得写入 pending。离线校验只使用本地 trust root 和未过期的撤销快照，不能声称已经获取远程最新撤销状态。

## 命令约束

```text
fpm install suite.set
fpm upgrade system-update.fup
```

`fpm update`、普通 `fpm install` 和 `fpm remove` 必须拒绝 `.fup`。普通 `.set` 也不能通过改名或伪造 metadata 进入系统升级路径；最终权限由签名的 `kind`、内部 package 类型和命令上下文共同决定。

`.fup` 中的 `.fsp` 只能写入非活动槽位 `/System`；系统命令组件使用目标为 `apps/system/<name>` 的 `.fap`。任何 package、集合或描述文件校验失败，都不能写入 pending 状态。
