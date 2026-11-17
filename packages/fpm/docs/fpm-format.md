# FPM 包与描述文件格式

## 二、目录布局

```
/ (root)
├── System/
│   ├── bin/                    ← 传统程序区（未迁移程序，如 init/sysmgr/login，不经 registry）
│   └── lib/                    ← 系统运行库（裸文件，libos.so、libstd.so 等，经 dynlinker socache 校验）
├── Config/                    ← 系统级配置与持久化状态
│   ├── os-release             ← 系统版本元数据
│   ├── manifests/             ← 系统 bundle manifest
│   └── fpm/                    ← FPM 专属状态
│       ├── registry.db        ← 内核注册表持久化
│       ├── sources.conf       ← 源配置
│       ├── trust/              ← Ed25519 信任根、epoch、撤销列表
│       ├── transactions/      ← 安装/移除/更新 journal
│       ├── indexes/            ← 已验证的源索引与 package 缓存
│       ├── updates/            ← 系统升级 receipt、快照与事务状态
│       ├── boot.state         ← bootloader active/pending/previous 状态
│       ├── upgrade.state       ← 当前系统升级事务状态
│       ├── history.log         ← 操作历史
│       └── audit.log           ← 追加式安全审计哈希链
├── Runtimes/                  ← 公用运行库实例目录（由 .frp package 解包安装）
├── State/                     ← 可变运行时状态（非配置，跨会话持久）
│   ├── cache/                 ← dynlinker generation/closure/socache（runtime signing key 验签）、package 缓存
│   ├── temp/                  ← 临时文件（1777，重启可清）
│   └── security/              ← DAC 审计环、安全状态导出
├── Apps/
│   ├── system/                ← `system: true` 应用 bundle 载荷根目录（如 coreutils，不可卸载）
│   ├── user/                  ← 本机安装 bundle
│   └── .staged/               ← 安装中临时目录
├── Home/root/  user1/
└── tmp/
```

**命名约定**：`.fap`、`.frp`、`.fsp` 是**分发 package 文件**的扩展名（分别是 Forma App / Runtime / System Package），统一是规范化 `tar` 归档，如 `MyApp-1.0.0.fap`、`dotnet-8.0.0.frp`。解包安装后产生的 bundle 实例目录**不带扩展名**，按 `<bundle-id>/<version>/` 组织，如 `/Apps/user/com.example.MyApp/1.0.0/`、`/Runtimes/org.dotnet.runtime/8.0.0/`。`.fsp` 不是 bundle 类型，而是写入非活动 A/B 槽位 `/System/` 的系统升级载荷，仅由受签名 `system-update.desc` 消费。归档内路径必须相对、按 UTF-8 字典序排列，不得含 `..`、绝对路径、重复项、设备节点或未声明符号链接，权限位和时间戳也必须规范化。Forma 描述文件使用 `.desc`，系统升级编排文件例如 `system-update.desc`。`.desc` 是可由 `fpm` 验证并解释执行的签名声明式程序；`.state` 是 FPM/bootloader 的内部状态或日志文件，永远不可执行，也不作为 `fpm` 输入。普通源配置使用 `sources.conf`，同样不具备执行语义。`system: true` 应用 bundle 安装后载荷位于 `/Apps/system/`，不以 `.fsp` 目录形式常驻。

**系统组件与 `/Apps/system/`**：`/Apps/system/` 是系统命令载荷目录，不是普通用户 app 的安装目录。uutils/coreutils 作为 `type: "app"` 的 `uutils.fap` 组件发布；它可以携带多个命令文件（`ls`、`cat`、`cp` 等），但普通 `fpm install` 仍只能安装到 `/Apps/user/`。只有已签名 `system-update.desc` 中显式声明 `target: "apps/system/coreutils"` 的 `.fap`，才可写入非活动槽位的 `/Apps/system/coreutils/`，并在切槽后成为系统 PATH 的一部分。

如果希望把某个工具变成普通本机应用，必须使用独立的 `type: "app"` `.fap`，安装到 `/Apps/user/<bundle-id>/<version>/`，使用自己的 manifest、权限和 entry；系统管理实例位于 `/Apps/system/`，它与 `/System/bin/<install_root>/...` 是两个不同的 command，命令同名时遵循 PATH 优先规则。

`system: true` 应用 bundle 的 `commands` 是命令名到入口路径的映射；默认共享 bundle 权限，也可为单个 command 声明更窄的权限。shell 查询的是 command alias，权限归属和卸载归属仍是整个 `uutils` bundle。

### 典型 Bundle 目录结构

一个 bundle 目录包含以下内容：

```
/Apps/user/com.example.MyApp/1.0.0/ ← 应用 bundle 实例目录（无扩展名）
├── manifest.json                ← 元数据、权限声明
├── bin/main                     ← 可执行文件（entry）
├── lib/helper.so                ← 私有运行库
├── res/icon.bmp                 ← 资源文件
└── data/                        ← 默认数据（运行时不可写）

/Runtimes/org.dotnet.runtime/8.0.0/ ← 运行库 bundle 实例目录（无扩展名）
├── manifest.json
├── bin/dotnet                   ← runtime host
└── lib/                         ← 框架库

/Config/fpm/updates/1.1.0/
├── system-update.desc          ← 升级编排与配置变更
├── packages/uutils-1.1.0.fap
├── packages/dotnet-8.0.1.frp
└── packages/MyApp-1.1.0.fap
```

**多版本路径规则**：app/runtime 的 `version` 是完整语义版本，旧实例与新实例并列保存，不使用隐藏 `.old/` 目录；清理由 active 映射、receipt、进程数和 `dep_count` 决定。`bundle_id` 为规范反向域名且最长 255 字节，路径以组件形式存储和校验，绝不截断；任一最终路径超过 4096 字节即拒绝安装。

**active 实例选择规则**：active 名称映射的权威来源是**事务提交时的显式写入**（`sys_bundle_install_commit` 在写锁临界区内原子更新 active 映射）。当一个 `bundle_id` 存在多个并列实例且 active 映射未显式指向某一实例时（如恢复后 active 映射缺失），回退解析的**唯一权威**是 [fpm-versioning.md](fpm-versioning.md) 中的 `BundleResolver`（问题 A：已安装实例的 active 回退解析），裁决顺序为 active 显式写入 > ABI 门 > 版本号最高 > 实例 ID 最小；MAJOR 不会被隐式跨越。`sys_bundle_query` 按 active 名称查询、receipt 与 `fpm run --instance <id>` 显式锁定精确实例的语义，统一由 `BundleResolver` 裁决；active 映射缺失或损坏时，回退解析结果在下次成功事务提交后被显式覆盖。本节不再重复解析规则细节，任何与此处不一致的描述均以 `BundleResolver` 为准。**active 映射只适用于 app**；runtime 不持有 active 映射，按"约束 + 版本最高"解析。

**自包含原则**（macOS 风格）：bundle 目录必须完全自包含，所有私有运行库、资源文件、配置均位于 bundle 目录内。禁止将私有库安装到 `/Runtimes/` 等共享目录——`/Runtimes/` 仅用于声明为 `type: "runtime"` 的公共运行库。违反自包含原则的 bundle 将被拒绝安装。

---

## 三、Manifest 规范

### 应用 bundle（type: "app"）

```json
{
  "type": "app",
  "name": "MyApp",
  "id": "com.github.user1.MyApp",
  "version": "1.0.0",
  "arch": "x86_64",
  "min_kernel_abi": 1,
  "permission_schema": 1,
  "author": "user1",
  "description": "A sample application for FormaOS",
  "entry": "bin/main",
  "icon": "res/icon.bmp",
  "dependencies": {
    "system_libs": ["libstd:>=1.0,<2.0"],
    "runtimes": ["dotnet:>=8.0"]
  },
  "permissions": [
    "fs:read:/Home/$SELF",
    "fs:write:/Home/$SELF/Documents",
    "display",
    "input:keyboard"
  ],
  "categories": ["Utility", "TextEditor"],
  "default_user": "user1",
  "files": ["bin/main", "lib/helper.so", "res/icon.bmp"],
  "checksums": {
    "bin/main": "sha256-def456...",
    "lib/helper.so": "sha256-ghi789...",
    "res/icon.bmp": "sha256-jkl012..."
  },
  "integrity": { "manifest_hash": "sha256-abc123...", "files": ["bin/main", "lib/helper.so", "res/icon.bmp"] },
  "signature": { "key_id": "forma-release", "epoch": 1, "sig": "ed25519-..." },
  "source": { "type": "local", "url": "" }
}
```

### 运行库 bundle（type: "runtime"）

```json
{
  "type": "runtime",
  "name": "dotnet",
  "id": "com.dotnet.runtime",
  "version": "8.0.0",
  "arch": "x86_64",
  "min_kernel_abi": 1,
  "description": ".NET Runtime 8.0",
  "entry": "bin/dotnet",
  "dependencies": {
    "system_libs": ["libstd:>=1.0,<2.0"]
  },
  "exports": { "host": "bin/dotnet", "host_libs": "lib/" },
  "files": ["bin/dotnet", "lib/System.Runtime.dll"],
  "checksums": {
    "bin/dotnet": "sha256-...",
    "lib/System.Runtime.dll": "sha256-..."
  },
  "integrity": { "manifest_hash": "sha256-...", "files": ["bin/dotnet", "lib/System.Runtime.dll"] },
  "signature": { "key_id": "forma-release", "epoch": 1, "sig": "ed25519-..." },
  "source": { "type": "remote", "url": "https://packages.forma.org/v1/" }
}
```

> **注意**：`runtime` 类型的 manifest 不含 `permission_schema` 与 `permissions` 字段——权限模型仅适用于 `app`。runtime 的消费者（app）在自身 manifest 中声明权限，runtime host 进程继承调用方的权限策略。

### 系统命令组件（type: "app"，uutils 示例）

```json
{
  "type": "app",
  "name": "uutils",
  "id": "com.forma.uutils",
  "version": "1.0.0",
  "arch": "x86_64",
  "min_kernel_abi": 1,
  "permission_schema": 1,
  "system": true,
  "privileged": true,
  "install_root": "coreutils",
  "description": "uutils coreutils — multi-command system bundle",
  "categories": ["System", "Coreutils"],
  "commands": {
    "ls":   { "entry": "/Apps/system/coreutils/ls" },
    "cat":  { "entry": "/Apps/system/coreutils/cat" },
    "cp":   { "entry": "/Apps/system/coreutils/cp", "permissions": ["fs:read:/", "fs:write:/"] },
    "rm":   { "entry": "/Apps/system/coreutils/rm", "permissions": ["fs:write:/"] }
  },
  "permissions": ["fs:read:/", "fs:write:/", "process:spawn:self"],
  "files": ["ls", "cat", "cp", "rm"],
  "checksums": {
    "ls": "sha256-...",
    "cat": "sha256-...",
    "cp": "sha256-...",
    "rm": "sha256-..."
  },
  "integrity": { "manifest_hash": "sha256-...", "files": ["ls", "cat", "cp", "rm"] },
  "signature": { "key_id": "forma-release", "epoch": 1, "sig": "ed25519-..." },
  "source": { "type": "preinstalled", "url": "" }
}
```

`system: true` app 使用 `commands`（多命令映射）时，`entry` 与 `commands` 互斥；`commands.<name>.permissions` 为可选的更窄权限，省略时继承 bundle 整体 `permissions`。`install_root` 指定 `/Apps/system/` 下受校验目录名。

`system: true` 应用 bundle 的每个 `commands.<name>.entry` 为绝对路径，`system: true` 标记整个 bundle 不可移除，manifest 放在 `/Config/manifests/system.jsonl`（每行一个独立签名的 manifest）。`install_root` 是 `/Apps/system/` 下的受校验目录名（仅 ASCII 字母、数字、`.`、`_`、`-`，无路径分隔符），因此 uutils 可合法安装到 `/Apps/system/coreutils/`；省略时等于 `name`。单入口 `system: true` app（如 `sh`）仍可使用 `entry`，但 `commands` 与 `entry` 互斥。

### 系统升级描述文件（`system-update.desc`）

```json
{
  "update_id": "2026-08-16-abc123",
  "from": "1.0.0",
  "to": "1.1.0",
  "resolved_lock": {
    "kernel_abi": 1,
    "system_lib_versions": { "libos": "1.1.0", "libstd": "1.1.0" },
    "packages": [
      { "id": "com.forma.uutils", "version": "1.1.0", "artifact": "full", "sha256": "...", "dep_kernel_abi": 1, "reboot_required": false },
      { "id": "com.dotnet.runtime", "version": "8.0.1", "artifact": "full", "sha256": "...", "dep_kernel_abi": 1, "reboot_required": false },
      { "id": "com.forma.settings", "version": "1.1.0", "artifact": "full", "sha256": "...", "dep_kernel_abi": 1, "reboot_required": false }
    ]
  },
  "packages": [
    { "type": "app", "path": "packages/uutils-1.1.0.fap", "target": "apps/system/coreutils", "reboot_required": false },
    { "type": "runtime", "path": "packages/dotnet-8.0.1.frp", "reboot_required": false },
    { "type": "kernel", "path": "packages/kernel-1.1.0.img", "reboot_required": true }
  ],
  "config": [
    { "path": "/Config/os-release", "action": "replace", "sha256": "..." },
    { "path": "/Config/shell.json", "action": "merge", "value": { "default_path": ["/Apps/system/coreutils"] } }
  ]
}
```

`system-update.desc` 是由 `fpm` 解释执行的 Forma 声明式程序，不是被动配置文件，也不是 bundle，不进入 `BundleRegistry`。`fpm` 先验证描述文件的 Ed25519 签名（先解析 `key_id`/`epoch` 字段定位验证密钥，再验签）、schema、`from` 必须等于当前系统版本（防重放/降级）、`to` 目标版本和权限，再按 `kind` 执行固定指令集；描述文件不能调用 shell、加载插件或执行任意路径操作。`packages` 中的 `.fsp`、`.frp`、`.fap` 仍分别通过各自安装事务处理；`config` 仅允许 `replace`、`merge`、`delete` 等受限操作。解释器必须限制单个 `.desc` 最大 1 MiB、最多 256 个 package、256 个配置操作、对象合并深度 32、单个字符串 64 KiB，并在固定资源预算内完成校验；任何超限均在写入 pending 前拒绝。

**`.desc` 的 AST 模型**：`system-update.desc` 在 `fpm` 内部被解析为有类型的 `ExecutionPlan` AST，而非松散的 JSON→命令派发。每个节点是枚举类型 `ExecNode` 的一个变体（`InstallPackage`、`ApplyConfig`、`WriteSlot`、`SetPending`），携带强类型字段，不接受任意键。验证阶段对整棵 AST 做类型检查和资源预算校验，通过后才进入执行阶段。执行阶段按节点类型分派到固定处理函数，不递归解释任意嵌套表达式、不求值动态字符串、不做字符串拼接构造路径。未知节点类型、未知字段、签名 epoch 过旧、包哈希不匹配或目标状态不满足时，`fpm` 必须在写入 pending 状态前拒绝执行。AST 模型保证 `.desc` 的执行语义是封闭的——不能通过构造恶意 JSON 扩展出 shell 调用、插件加载或路径逃逸。

`reboot_required` 只允许出现在 `packages[]` 的单包记录中，是唯一权威来源；事务级冷升级状态由所有 package 的该字段逻辑 OR 得出。禁止另设顶层 `reboot_required`，`resolved_lock.packages[]` 只复制该值用于锁定和审计，不参与独立裁决。

`packages` 条目可以指定 `artifact: "full"` 或 `artifact: "delta"`。`full` 指向完整 `.fap/.frp/.fsp` 归档，是离线安装和增量失败后的恢复基线；`delta` 是针对一个精确基线版本和文件树哈希生成的文件级增量包，不改变最终 package 类型和 manifest 语义。增量包不能独立安装，也不能绕过完整目标文件树校验。

**delta 成员的寻址与扩展名（规范约束）**：delta artifact 在 `.desc`/`resolved_lock`/容器 metadata 中**以目标 package 的逻辑路径与扩展名寻址**（如 `packages/editor.fap`），其字节则是 delta 容器（tar）。是否为 delta **只能**由元数据判定——`.desc`/`resolved_lock` 用 `artifact: "delta"` + `base_version`/`base_tree_hash`，容器用包条目的 `base_version`/`base_tree_hash`——**不得**用文件扩展名区分。"包类型↔扩展名"约束针对的是**目标 package 的逻辑类型**，不是 delta 容器自身；容器包条目的 `manifest_hash`/`tree_hash` 记为**目标**的哈希。

`.desc` 的执行结果必须绑定 `update_id` 并写入 `/Config/fpm/upgrade.state`；未知指令、未知字段、签名 epoch 过旧、包哈希不匹配或目标状态不满足时，`fpm` 必须在写入 pending 状态前拒绝执行。`sources.conf` 只是源配置，不具备执行语义，也不允许包含指令字段。`.state` 文件只能由其所属组件按固定 schema 读写，`fpm` 不接受它们作为可执行输入。

### 系统升级依赖锁定

系统升级禁止在执行阶段根据远程源重新求解开放式依赖。`system-update.desc` 必须携带完整的 resolved lock：每个 `.fsp`、`.frp`、`.fap` 的精确 `version`、`artifact`、`sha256`、`dep_kernel_abi`、`system_libs` 版本约束，以及 `dependencies.runtimes` 的解析结果（`id` + 精确 `version`）。**resolved lock 锁定的是"约束与精确版本/哈希"，不锁定 bundle 实例 ID**——实例 ID 在 `commit` 时才分配并记入安装 receipt，`.desc` 阶段无法预知；`update_id` 绑定的是本次锁定的包集合与版本选择，而不是实例 ID。delta artifact 还必须锁定精确 `base_version`/`base_tree_hash`，并同时列出完整 fallback 的 `sha256`（`fallback_sha256`）。

`fpm upgrade` 在写入任何槽位前执行全局预检：

1. 校验所有 package 的签名、哈希、目标 ID 和 ABI。
2. 构建完整依赖图，检查循环、版本范围冲突、`system: true` app/runtime/app 的非法依赖方向和 runtime 实例冲突。
3. 验证新旧系统的迁移路径，以及所有现存 bundle 是否仍满足 ABI、系统库和 runtime 约束。
4. 将目标 `system_lib_versions` 与每个已安装 bundle 的 `dependencies.system_libs` 逐项匹配；任何不满足的 bundle 都列出 `bundle_id`、当前约束、目标库版本和可用迁移版本，并拒绝升级。
5. 只有全图满足时才生成本次 `update_id` 的锁定 receipt；执行阶段只消费 receipt，不访问源、不改变版本选择。system library 不提供运行时自动迁移；必须通过更新 bundle manifest/包声明兼容范围后再升级，或维持旧系统库版本。

> **实现字段**：`fpm-core` 的 resolved-lock 记录为 `{id, version, sha256, dep_kernel_abi, artifact, reboot_required, manifest_hash, system_libs, runtimes[{id, version}], base_version, base_tree_hash, target_tree_hash, fallback_sha256}`。其中 `runtimes` 记录"runtime 约束 → 精确版本"，**不含实例 ID**（实例 ID 在 commit 时分配并写入 receipt）。

`system: true` 应用 bundle 不得依赖用户 app；system update 只能显式选择兼容的 `system: true` app/runtime 实例。无法同时满足的组件必须整体拒绝升级并列出冲突链，禁止"先装一半、重启后再解决"。

`.fsp` 只能作为 `target: "system"` 的受签名系统升级载荷（非 bundle），写入非活动槽位的 `/System/`；不得写活动视图、用户目录、设备节点、符号链接目标或任意未声明路径。`target: "apps/system/<name>"` 的 `.fap` 负责系统命令组件（`system: true` app）的 `/Apps/system/<name>/` payload。两类载荷均不能携带安装脚本；需要配置变更时必须由 `system-update.desc` 的白名单操作完成。

### OTA 增量包与离线升级

Forma 的升级核心仍是 A/B 槽位、CoW 快照和 `system-update.desc`；OTA 增量包只是传输优化。FPM 在非 active 槽位上创建 CoW 快照，确认当前槽位版本、目标架构、ABI 和完整文件树哈希与 delta 的 `base` 完全匹配后，才应用文件级新增、替换和删除操作。应用完成后必须按目标 manifest 重新计算完整文件树、归档内容哈希和签名，验证失败则丢弃快照并改用对应的完整 package。

增量包元数据（`delta.json`）至少包含：`schema`、`base_version`、`base_tree_hash`、`target_version`、`target_tree_hash`、`target_manifest_hash`、`package_type`、`arch`、`generator`、`key_id`、`epoch`、`target_manifest`（**目标完整 `manifest.json` 原文**——目标 manifest 不属于 `files`，无法由操作表重建）、`operations`、`delta_hash`、`signature`。其中 `delta_hash = sha256(canonical_json(去掉 delta_hash 与 signature 的 delta.json))`，`signature` 是对 `canonical_json(去掉 signature 的 delta.json)` 的 Ed25519 签名。禁止使用未绑定基线的通用 patch 或块级写入来替代文件级校验。

delta 采用规范化 tar 容器：根部 `delta.json` 定义按 UTF-8 字典序排序的 `add`、`replace`、`delete`、`symlink` 操作，`payload/<sha256>` 保存 add/replace 的完整目标文件字节；不采用 rsync 或二进制块级差分。发布工具 `fpm-delta build <base-package> <target-package>` 只在两个已验证完整 package 之间生成 delta，并签发目标完整 manifest、目标文件树哈希与操作表。应用器按操作表重建 `files`，并把 `delta.json.target_manifest` **原样写回**为目标的 `manifest.json`，随后以目标完整 manifest、文件树哈希与 `target_manifest_hash` 校验；因此 delta 生成工具或传输内容不能扩大写入范围。

离线升级介质可以同时携带签名的 `system-update.desc`、完整 resolved lock、delta package 和完整 fallback package。离线执行阶段不访问源、不重新求解依赖；若当前系统不是声明的 base、delta 校验失败或缺少目标依赖，FPM 必须拒绝 delta 并使用完整 package，若完整 package 也不可用则整个事务失败，不进入 pending 状态。

生产信任链使用 Ed25519：系统镜像内置 root 公钥，root 签发 package signing key；源的 repository key 只签名索引，不能单独授权 package。每个 package 的签名 key 必须独立链至本地 trust root，且其 key ID、epoch、归档 SHA-256、manifest_hash 必须与已验证索引记录一致。描述文件和 package 使用 key ID、签名、签名 epoch 和目标 ID。密钥轮换必须由当前受信任 key 授权，撤销列表在线同步并持久化；离线安装仍验证本地信任根，但不能声称已知最新撤销状态。

**root key 紧急轮换**：当 root 私钥失窃或破坏性轮换无法由当前受信任 key 签发时，必须依赖镜像构建期烧录的 **recovery key** 配合**物理存在**完成。`/Config/fpm/trust/recovery.json` 记录 recovery key 公钥、当前 root 公钥指纹和当前最大 epoch；紧急轮换时 fpm 要求操作员在 bootloader 阶段或单用户模式下通过物理交互（固件确认按钮、可移动介质中的签发 token 或受密码保护的本地 console）显式确认。轮换事务必须由 recovery key 签发，绑定系统 ID、新 root 公钥、新 epoch 和旧 root 的最终撤销时间戳；写入后旧 root 及其签发的所有 package signing key 立即降级为不可信，但已安装 bundle 的运行不受影响。该路径不得用于常规在线更新，仅作为信任根失窃或镜像自举时的兜底机制。

### 字段说明

| 字段 | 类型 | 必填 | 说明 |
|------|------|------|------|
| `type` | string | 是 | `app` / `runtime`（`system` 已改为 `system: true` 标志位，不是独立类型） |
| `name` | string | 是 | bundle 名称。长度 ≤ 63 UTF-8 字节，不能作为物理路径唯一性依据 |
| `id` | string | 是 | 反向域名标识符，如 `com.forma.sh`。跨源去重、receipt 绑定和 active 名称解析的唯一锚点，长度 ≤ 255 UTF-8 字节；缺失或非法时拒绝安装 |
| `version` | string | 是 | 语义版本号 `MAJOR.MINOR.PATCH`，详见版本管理章节 |
| `arch` | string | 是 | 目标架构，如 `x86_64`、`aarch64`；安装时必须与当前系统架构匹配 |
| `min_kernel_abi` | u16 | app/runtime 必填 | 本 bundle 所需的**最低**内核 ABI 版本（"我至少需要 kernel ABI N"）。校验规则：`kernel_abi >= min_kernel_abi AND min_kernel_abi >= kernel_abi_min_compat`——前者保证当前内核不比需求旧，后者保证 bundle 没有声明一个连当前内核都不再兼容的过旧 ABI。加载与 install 预检均按此双向不等式校验 |
| `permission_schema` | u16 | app 必填；runtime 不适用 | 权限模型版本号；安装时校验 `permission_schema <= KERNEL_PERMISSION_SCHEMA`，不满足则拒绝。用于权限位图格式和 `$SELF` 语义的前向兼容；详见 [fpm-security.md](fpm-security.md)。**runtime 不声明此字段**：权限模型仅适用于 `app`，runtime host 进程继承调用方权限策略，不自行声明权限 |
| `author` | string | 否 | 作者标识，用于展示与审计 |
| `description` | string | 否 | 人类可读简介 |
| `icon` | string | 否 | 图标资源路径（相对 bundle 根），用于登录器与 launcher 展示 |
| `categories` | string[] | 否 | 分类标签，用于搜索与分组展示 |
| `entry` | string | app/runtime 必填；单入口 `system: true` app 必填 | 入口文件路径（相对于 bundle 根；`system: true` app 为绝对路径） |
| `cwd_mode` | string | 否 | `inherit`（默认）、`bundle` 或 `home`；控制 exec 初始 cwd，不改变后续权限检查 |
| `commands` | object | 多命令 `system: true` app 必填 | 命令名到 `{entry, permissions?, spawnable?, spawn_from?, signal_from?}` 的映射；与 `entry` 互斥 |
| `dependencies` | object | 否 | `system_libs` 与 `runtimes`。前者校验 OS 随附库版本/ABI，后者解析为 runtime 实例；禁止含义不明的 `libs` |

**`system_libs` ABI 维度**：当前字符串形式（如 `"libstd:>=1.0,<2.0"`）只表达版本范围。为支持同一 system library 在跨 MAJOR 或符号版本化破坏时并存，预留等价对象形式：`{"libstd": {"version": ">=2.0,<3.0", "abi": 4}}`，其中 `abi` 是该库独立导出的 ABI 版本整数，单调递增。两种形式可混用，解析器统一产出 `(version_range, Option<abi>)` 约束；匹配时版本范围必须满足，`abi` 缺省视为不约束该维度，`abi` 显式时必须 `system_lib_abi >= abi` 且不跨越对应库声明的兼容下界。新增 system library 时优先使用对象形式显式声明 `abi`；旧 manifest 的字符串形式继续受支持，不得视为已废弃。
| `permissions` | string[] | app 必填 | 权限声明列表（runtime 不需要） |
| `exports` | object | runtime 必填 | `{host, host_libs}`：`host` 必填，为 runtime 主可执行文件相对路径；`host_libs` 可选，为导出库目录相对路径。消费者按导出路径解析 runtime 入口与库 |
| `spawnable` | bool | 否 | 默认 `false`。标记本 bundle 是否允许被其他 bundle 通过 `process:spawn:<bundle-id>` 调起；`system: true` app 默认 `false` 防止提权 |
| `spawn_from` | string[] | 否 | 允许 spawn 本 bundle 的调用方 `bundle-id` allowlist；省略则仅允许 `self` |
| `signal_from` | string[] | 否 | 允许向本 bundle 进程发信号的调用方 `bundle-id` allowlist；省略则仅允许 `self`/`same-user` |
| `install_root` | string | `system: true` app 专用 | `/Apps/system/` 下的受校验目录名（仅 `[A-Za-z0-9._-]`，无路径分隔符）；省略时等于 `name` |
| `system` | bool | app 可选 | `true` 标记不可移除的预装系统应用 bundle（`type: "app"` 上的标志位，非独立类型） |
| `privileged` | bool | `system: true` app 专用 | `true` 标记拥有全权限的系统程序（如 init、fpm），仅 `/Apps/system/` 中受信任签名 bundle 可声明 |
| `critical_service` | bool | 否 | `system: true` app 是否必须在启动健康窗口内报告 ready；只能由受信任 system package 声明。ready 信号由 sysmgr 汇总后通知 init 门控 boot 提交，详见 [fpm-services.md](fpm-services.md) "启动序列" |
| `service` | object | `type: "app"` 可选 | 声明本 bundle 由 sysmgr 管理进程生命周期（不声明的为普通交互式应用）。对象 schema 与字段约束见下文「`service` 块字段」 |
| `default_user` | string | 否 | 镜像预装 bundle 的首次登录展示或 autostart 建议用户名；必须解析为已存在 uid，不是权限授予字段 |
| `reboot_required` | bool | 否 | 单包是否需要重启生效（冷组件必填 `true`）；`system-update.desc` 的事务级重启需求 = 任一 package 的 `reboot_required` 之 OR |
| `artifact` | string | `.desc` 专用 | `full`（完整归档）或 `delta`（增量包）；delta 必须同时列出 `base_version`/`base_tree_hash` 与完整 fallback 哈希 |
| `base_version` / `base_tree_hash` | string | delta 必填 | 增量包唯一允许应用的基线版本和完整文件树哈希 |
| `fallback_sha256` | string | delta 必填 | 对应完整目标 package 的归档 SHA-256 |
| `update_id` | string | `.desc` 专用 | 本次系统升级的唯一标识，绑定 resolved lock 与 boot.state；回滚与恢复按 `update_id` 定位 |
| `files` | string[] | 是 | 完整文件清单（receipt，不含 `manifest.json`），用于精确卸载和完整性校验；不得有重复、绝对路径或 `..` 分量 |
| `symlinks` | object[] | 否 | `{path, target}` 列表；path 必须位于 `files`，target 必须为 bundle 内相对路径 |
| `checksums` | object | 是 | `files` 中每个文件的 SHA-256 校验和，`{"filename": "sha256-<hex>"}`。manifest 自身使用下述规范化 manifest 哈希与签名保护 |
| `integrity` | object | 生产安装必填 | `{manifest_hash, files}` 安装时冻结的完整性 receipt；参与持久化与 `sys_bundle_verify`，但不计入 `manifest_hash` 计算 |
| `signature` | object | 生产安装必填 | Ed25519 签名，覆盖规范化 manifest_hash 与按路径排序的文件哈希表；含 `key_id`、`epoch`、`sig` 字段；不计入 `manifest_hash` |
| `source` | object | 否 | 来源信息 `{"type": "local"|"remote"|"preinstalled", "url": ""}` |

**完整性封装规则**：`manifest.json` 不得在自己的 `checksums` 中出现。安装器对移除 `integrity` 与 `signature` 字段后的规范化 JSON（UTF-8、键按字典序排列、无额外空白）计算 `manifest_hash`；`integrity.manifest_hash` 保存该值。`checksums` 的键集合必须与 `files` 完全相等：常规文件哈希其字节，声明的符号链接哈希其规范 target 字符串。安装目录中除 `manifest.json` 外不得存在未列入 `files` 的常规文件、符号链接或目录。生产安装必须同时验证该哈希、所有文件哈希和 Ed25519 签名；签名覆盖规范化 manifest 哈希和按路径排序的文件哈希表。`system: true` app 的 `files[]` 允许出现绝对路径，但该路径必须恰好等于 `entry` 或某个 `commands.*.entry`；相对路径仍按安装目录遍历校验，绝对路径逐文件直接校验。

runtime 的 `exports` schema 固定为 `{ "host": "bin/runtime", "host_libs": "lib/", "abi": { ... } }`：`host` 必填且必须是 bundle 内可执行常规文件；`host_libs` 可选且必须是 bundle 内目录；二者都不得为绝对路径、含 `..` 或指向外部符号链接。`abi` 可声明导出的语言/runtime ABI，消费者必须同时满足其 ABI 范围和 manifest 的 `min_kernel_abi`/`system_libs` 约束；未声明的导出路径不参与依赖解析。

### `service` 块字段

`type: "app"` 的 manifest 可选声明 `service` 块。声明 `service` 的 bundle 由 sysmgr 管理其进程生命周期；不声明的 bundle 是普通交互式应用，由用户/sh 显式启动。完整服务管理语义、状态机与 sysmgr 架构见 [fpm-services.md](fpm-services.md)。

| 字段 | 类型 | 必填 | 说明 |
|------|------|------|------|
| `service.type` | string | 是 | `simple`/`forking`/`notify`/`oneshot`；决定启动语义与就绪判定 |
| `service.ready_timeout` | u16 | `notify` 必填 | 等待 ready 消息的超时秒数；超时按启动失败处理 |
| `service.restart` | string | 否 | `never`（`oneshot` 默认）/`on-failure`/`always`；`oneshot` 只允许 `never` |
| `service.restart_delay` | u16 | 否 | 重启前等待秒数，默认 2 |
| `service.max_restarts` | u16 | 否 | `restart_window` 内最大重启次数，超限标记 `failed`，默认 5 |
| `service.restart_window` | u16 | 否 | 重启计数窗口秒数，默认 60 |
| `service.notify_endpoint` | string | `notify` 必填 | ready 消息目标 IPC namespace，必须为 `bundle:com.forma.sysmgr`；`notify` 服务还必须在 `permissions` 中声明 `ipc:connect:bundle:com.forma.sysmgr`，否则 prepare 拒绝 |
| `service.dependencies` | string[] | 否 | 本服务依赖的其他服务 bundle ID；sysmgr 按拓扑序启动，环拒绝。系统服务只能依赖 `system: true` app；用户服务只能依赖同用户的其他用户服务 |
| `service.environment` | object | 否 | 注入服务进程的环境变量键值；不得覆盖 `HOME`/`UID` |
| `service.cwd_mode` | string | 否 | 继承 manifest 顶层 `cwd_mode` 语义（`inherit`/`bundle`/`home`）；未声明时 `bundle` |
| `service.user` | string | 否 | 仅用户服务：以哪个 uid 运行；系统服务忽略，以 sysmgr uid 运行。不得指向 root uid（0） |
| `service.upgrade_strategy` | string | 否 | 热升级策略：`restart`（停止旧实例→启动新实例，默认）或 `roll`（启动新实例→等 ready→停止旧实例，零中断，要求双实例并存） |
| `service.autostart_install` | bool | 否 | 安装后是否自动启动；默认 `false`，需显式 `fpm service start`。`critical_service: true` 的系统服务由 sysmgr 在 boot 时按依赖序启动，不受此默认约束 |
| `service.stop_timeout` | u16 | 否 | 停止时 SIGTERM 后等待秒数，超时发 SIGKILL，默认 10 |

**字段约束**：

- `service` 块仅在 `type: "app"` 上有效；`runtime` 不声明服务（runtime host 进程由消费者 app 的权限策略驱动，不是独立服务）。
- `notify` 服务必须同时声明 `ipc:connect:bundle:com.forma.sysmgr` 权限，否则 prepare 拒绝。
- `service.restart` 为 `always` 时，`oneshot` 类型禁止；`simple`/`forking`/`notify` 允许。
- `service.user` 不得指向 root uid（0）；用户服务必须以非特权 uid 运行，系统服务以 sysmgr 自身 uid（非 0）运行。sysmgr 本身是 `privileged: true`，但服务进程**不**继承全权限——服务进程的 `PermissionPolicy` 来自其自身 manifest，exec 时由内核整体覆盖（见 [fpm-registry.md](fpm-registry.md) `exec_resolve_credentials`）。
- `service.dependencies` 不得引用 `system: true` app 之外的 bundle 作为系统服务依赖；用户服务只能依赖同用户的其他用户服务。环检测在 sysmgr 启动时对所有声明服务的 bundle 做 DFS，发现环则拒绝启动所有环中服务并列出节点。
- `forking` 类型的子进程必须调用 `setsid()` 脱离会话；父进程退出后 sysmgr 通过 `sys_proc_reap` 或等价机制捕获子进程 PID。父进程退出但子进程未脱离会话或未派生时标记 `failed`。`forking` 仅供传统 Unix daemon 使用；新服务优先采用 `notify` 或 `simple`。
- `oneshot` 服务退出 0 后标记 `satisfied`，不再启动；sysmgr 状态持久化 `satisfied` 标志，重启后不重新执行。`oneshot` 服务不得声明 `restart` 策略。

### 权限声明格式

`<category>:<action>:<target>`，如 `fs:read:/Home/$SELF`。`$SELF` 是每次权限检查时按**调用方 uid**动态展开的 home 目录，不在安装时绑定某个用户；因此同一个全局 app 可由不同用户运行而只访问各自 home。它只能作为完整路径组件或后续组件的前缀（例如 `/Home/$SELF/Documents`），展开后必须重新规范化；任何 `..`、空组件、符号链接逃逸、`/Home/$SELF/../other` 或把 `$SELF` 放入 host/port 等非路径目标的写法都在 manifest 校验阶段拒绝。展开和 `resolve_beneath` 在每次 syscall 的同一对象遍历中完成，不能通过字符串替换绕过授权。

| 类别 | 动作 | 目标 |
|------|------|------|
| `fs` | `read` / `write` | 路径前缀 |
| `display` | — | — |
| `input` | `keyboard` / `mouse` | — |
| `network` | `connect` / `listen` | `tcp://host:port` / `udp://host:port`；仅允许显式 endpoint |
| `process` | `spawn` / `signal` | bundle ID、`self` 或 `same-user` |
| `ipc` | `connect` / `listen` | `bundle:<bundle-id>` 或 `user:<uid>` namespace |
| `device` | `read` / `write` | 设备路径 |

> **`spawn:legacy` 语义**：上表中 `process:spawn` 的目标限于 `bundle:<id>`、`self` 或 `same-user`。内核 `TRADITIONAL_BASELINE_POLICY`（见 [fpm-registry.md](fpm-registry.md)）内部使用一个 `spawn:legacy` 规则，允许不在注册表中的传统程序 spawn 其他传统程序——这是**内核内部基线策略**，**不出现在任何 manifest 的 `permissions` 字段中**，也不能由 bundle 声明。manifest 校验阶段遇到 `spawn:legacy` 的写法直接拒绝。

---
