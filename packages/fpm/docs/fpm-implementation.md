# FPM 实现路径

> **当前落地状态（2026-11-17）**：第一阶段内核注册表已落地——`/Config/fpm/registry.db`
> 为内核独占的 FPMR 帧；7 个公开 syscall（924-930）加上 931/932 已接通；
> prepare 在用户态 staging 上完成字段校验、manifest hash、Ed25519 验签、
> 全树文件哈希与 runtime 解析；commit 重读 `final_path` 复核；verify 锁外全量校验；
> 卸载支持 PendingUninstall + reaper；exec 注入 bundle 凭证并执行 ABI 门。
> 用户态 `fpm` 已切换到内核注册表（`packages/fpm/core/src/kernel.rs`）。
> `fpm run` 的用户 bundle 由 dynlinker 通过 AT_EXECFN 识别为内核已验证实例，走 trusted
> 依赖解析（系统库从 `/System/lib` 加载，bundle 私有库仍受 RUNPATH/策略约束）。
> 系统工具已改为真正的 system bundle：`/Config/manifests/system.jsonl` 中生成签名 manifest（每行一个），
> init 启动时调用 `sys_bundle_install_system` 幂等登记；每个系统程序（含 init/sysmgr/
> sh/fpm/fpmd/login/tty/console/devmgr/netdrv/netutils/usbdrv/sudo/su）各自成包，
> coreutils/shadow/tools/diskutils/tests 按目录分组。
> 仍为目标的：完整权限模型（network/ipc/device/process）、A/B 槽位、系统升级事务、
> 远程源与索引同步。

## 十、实现路径

### 第一阶段：内核注册表与签名验证原语（5-7 天）

实现 `BundleRegistry` 数据结构（`Vec<Option<BundleEntry>>` 动态扩容）、`RwLock` 并发保护、`save_registry/load_registry` 持久化、7 个公开 syscall（`sys_bundle_install_prepare`、`sys_bundle_install_commit`、`sys_bundle_install_system`、`sys_bundle_uninstall`、`sys_bundle_query`、`sys_bundle_list`、`sys_bundle_verify`；`sys_runtime_incr_ref`/`sys_runtime_decr_ref` 是内核内部 helper，不作为公开 syscall 暴露）。init 启动时加载注册表。

**方案 A：内核态 Ed25519 验签**：`sys_bundle_install_prepare` 在写锁临界区内执行 Ed25519 package 签名验证（而非在用户态 `libfpm_core` 或独立 `fpm-trustd` daemon 中）。内核持有 trust root 查询、key epoch 与撤销快照的只读视图（写入仍由 FPM 用户态受控接口管理），只承担 verify 原语——这是 TCB 最强边界：被攻破的用户态 fpm 也无法绕过验签。Ed25519 实现稳定（~10KB 代码），内核态性能与用户态相当。详见 [fpm-registry.md](fpm-registry.md) \"签名验证位置\"与 [fpm-security.md](fpm-security.md) TCB 边界。

```
┌─────────────────────────────────────────────────────────┐
│  里程碑：fpm list 能显示已注册的 system bundle        │
│  测试：init 启动后注册表包含 sh, ls, cat 等系统工具     │
│  并发测试：多核同时 install/query 不产生竞态条件        │
│  验签测试：篡改签名或 key epoch 过旧的包 prepare 拒绝   │
└─────────────────────────────────────────────────────────┘
```

### 第二阶段：权限模型（4-5 天）

Process 结构体添加 `bundle_id/policy`，exec 时整体注入不可变权限策略，open/fork 等 syscall 检查权限。VFS 以同一次句柄化解析、授权与打开阻断 TOCTOU。传统程序默认基线策略（非全 root）。

```
┌─────────────────────────────────────────────────────────┐
│  里程碑：bundle app 无法读取未授权的路径                │
│  测试：有限权限的 app 尝试 open("/System/...") 返回 EACCES│
│  TOCTOU 测试：符号链接指向高权限路径应被拒绝            │
└─────────────────────────────────────────────────────────┘
```

### 第三阶段：用户态工具（3-4 天）

`fpm install/remove/list/info/verify/export` 命令。安装时**文件哈希预检**（计算 `files[]` 每个文件的 SHA-256，与 manifest `checksums` 比对，不匹配即拒绝）、移除时 SIGTERM + `PendingUninstall` 标志、macOS 风格权限提示。文件完整性校验（`files`/`checksums`）在本阶段即作为安装前置条件，不推迟到第八阶段。

```
┌─────────────────────────────────────────────────────────┐
│  里程碑：能从命令行安装/移除应用 bundle                 │
│  测试：fpm install → fpm list → fpm remove               │
│  校验和测试：篡改文件后 install 应被拒绝                │
└─────────────────────────────────────────────────────────┘
```

### 第四阶段：系统集成（2 天）

sh 解析 bundle 名称查注册表（PATH 优先于 registry）、init 自动注册 system bundle、login 展示 bundle 列表。

```
┌─────────────────────────────────────────────────────────┐
│  里程碑：用户登录后能看到已安装的应用列表               │
│  测试：在 sh 中按名称启动 bundle 应用                   │
│  PATH 优先级测试：同名 PATH 条目优先于 registry         │
└─────────────────────────────────────────────────────────┘
```

### 第五阶段：sysmgr 服务管理（5-6 天）

实现 `sysmgr`（`system: true`、`privileged: true` 的 `com.forma.sysmgr` app bundle，常驻独立 PID）——**FormaOS 唯一的服务管理器**。服务定义只来自 manifest `service` 块 + BundleRegistry，**不读任何 `services.conf` 文件**；仓库历史中的声明式服务配置机制被 manifest/registry 模型直接取代，不并存、不迁移。sysmgr 链接 `libfpm_core` 只读原语（manifest schema、receipt 校验、`BundleRegistry` 读锁快照），**不**写 `registry.db`/`boot.state`/`trust/`/`upgrade.state`，只写 `/Config/fpm/sysmgr.state`（JSONL）。实现四种服务类型（`simple`/`forking`/`notify`/`oneshot`）、服务状态机（Stopped→Starting→Running→Stopping→Stopped，含 Failed/Restarting/Dead 分支）、`restart` 策略（`never`/`on-failure`/`always`）与 `max_restarts`/`restart_window` 限流。实现服务依赖图拓扑排序与环检测（DFS）。实现 `notify` 类型的受认证 IPC ready 门控（校验消息来源 `(uid, bundle_id)` 凭证）。实现崩溃恢复：从 `sysmgr.state` 重建服务表，按 `restart` 策略决定接管/重启/satisfied 保持，PID 接管通过 `(pid, bundle_id, start_time)` 三元组防 TOCTOU。实现 init 看门狗（`sysmgr_respawn_delay` 5s、`sysmgr_max_respawns` 5）。实现 `fpm service` CLI 与 sysmgr 的 IPC 通信，sysmgr 不可达时返回明确错误。详见 [fpm-services.md](fpm-services.md)。

**迁移注意（本阶段内完成，不单列 Phase）**：仓库现状 sysmgr 从 legacy 声明式配置文件读取服务表；本阶段实现后，sysmgr 的服务源切换为 manifest `service` 块 + registry，legacy 配置文件读取路径在该实现中删除。现有 devmgr/keybdmgr/login/tty 等服务逐步迁移为 `system: true` app bundle 的 `service` 块声明（行为不变，归属变 manifest）。此切换涉及 sysmgr 读写两端 + init 启动序列，**必须由用户 QEMU 独占宿主亲自验证启动链**。

```
┌─────────────────────────────────────────────────────────┐
│  里程碑：init fork+exec sysmgr → 启动 critical_service   │
│  测试：winserver/ttyd/networkd 按依赖序启动并报告 ready  │
│  崩溃恢复测试：sysmgr 重启后从 state 恢复服务表          │
│  TOCTOU 测试：PID 复用窗口被三元组校验关闭              │
└─────────────────────────────────────────────────────────┘
```

### 第六阶段：依赖自动解析（4-5 天）

`fpm install` 时先检测 `dependencies.system_libs` 与当前 `OsRelease.system_lib_versions`/ABI，再处理 `dependencies.runtimes`，查询注册表并自动安装缺失的 runtime。系统库版本不满足时拒绝安装并提示升级 OS；runtime 依赖则解析为实例 ID。实现 DFS 循环依赖检测，发现环时拒绝安装并列出环中节点。

```
┌─────────────────────────────────────────────────────────┐
│  里程碑：安装应用时自动补全依赖的 runtime               │
│  测试：fpm install MyApp.fap → 自动先装 dotnet      │
│  循环依赖测试：A→B→A 应被拒绝并显示环                  │
└─────────────────────────────────────────────────────────┘
```

### 第七阶段：升级系统（5-7 天）

`system-update.desc` 在 `fpm` 内部被解析为有类型的 `ExecutionPlan` AST（节点为 `InstallPackage`/`ApplyConfig`/`WriteSlot`/`SetPending` 枚举变体，携带强类型字段），而非松散 JSON→命令派发。验证阶段对整棵 AST 做类型检查与资源预算校验（未知节点类型、未知字段、签名 epoch 过旧、包哈希不匹配、目标槽位/配置 schema 不满足时拒绝执行），通过后才进入执行阶段。执行阶段按节点类型分派到固定处理函数，不递归解释任意嵌套表达式、不求值动态字符串、不做字符串拼接构造路径，保证执行语义封闭——无法通过恶意 `.desc` 扩展出 shell 调用、插件加载或路径逃逸。在此基础上完成各 `.fsp`/`.frp`/`.fap` 包的规范化 manifest 与文件树校验、`fpm system upgrade` 命令、journal 冷启动恢复、active 实例回退、升级历史记录、版本兼容性检查。

```
┌─────────────────────────────────────────────────────────┐
│  里程碑：fpm system upgrade 能完整升级系统组件         │
│  测试：升级内核 → 重启 → 新内核生效                    │
│  校验和测试：损坏升级包应在写入前被拒绝                │
└─────────────────────────────────────────────────────────┘
```

### 第八阶段：源管理（3-4 天 + 2 天远程）

`sources.conf` 解析、`fpm search/add-source/remove-source`、签名索引缓存、`fpm install <name>` 从源搜索安装、跨源去重。网络后扩展：`fpm refresh`、远程下载、增量更新、撤销列表同步和自动更新通知。

### 第九阶段：签名验证与信任链（4-6 天，后续阶段）

本阶段聚焦**密码学信任层**，在第三阶段已有的文件哈希校验（`files`/`checksums`）之上增加：规范化 manifest 哈希（`manifest_hash`）、Ed25519 package 签名验证、签名 key epoch 与撤销快照检查、源索引签名验证和 trust root 轮换。文件哈希校验本身不在此阶段引入——它从第三阶段起就是安装前置条件；本阶段补全的是签名验证与密钥信任链。本地未签名包只能在显式开发者模式安装。`fpm verify` 同时检查完整性、签名、密钥 epoch 和回滚约束。

**信任根树派生两把 key**：package signing key（本阶段内核 prepare 验签）与 runtime signing key（签发 `dynlinker.generation`/`dynlinker.closure`）。两者派生自同一 root、共用撤销列表与 epoch 单调性，但 key ID/epoch 独立、可分别轮换。详见 [fpm-security.md](fpm-security.md) "dynlinker 系统库验证与信任根合并"。

**dynlinker 代码迁移（启动链高危，本阶段子任务）**：删除 `userspace/libs/dynlinker/src/generation.rs` 中硬编码的 `TRUSTED_PUBLIC_KEY` 常量与内嵌验签逻辑，改为启动时从 `/Config/fpm/trust/` 读取 runtime signing key 验签 generation/closure。前置条件：镜像构建流程已注入初始 trust 文件，且 `/Config/fpm/trust/` 在 dynlinker 启动时序可达（init 之前/之后的文件系统就绪状态须验证）。此改动属启动链，**必须由用户在 QEMU 独占宿主下亲自验证**——dynlinker 是 PID 1 之后最早的组件，trust 文件缺失或路径不可达会导致系统无法启动。验证判据：release 镜像启动到 login、`fpm verify` 与 dynlinker generation 验签均通过、`/State/cache/dynlinker.generation` 签名 key 与 `/Config/fpm/trust/` 中 runtime signing key 一致。

```
┌─────────────────────────────────────────────────────────┐
│  里程碑：fpm verify 能检测篡改和签名验证             │
│  测试：篡改 manifest 后 verify 应失败                   │
│  签名测试：无签名 bundle 安装时发出警告                 │
│  dynlinker：TRUSTED_PUBLIC_KEY 删除，trust 文件注入后    │
│            启动链验签通过                                │
└─────────────────────────────────────────────────────────┘
```

### 第十阶段：sysmgr 配置迁移（可选，后续）

~~已并入第五阶段~~——sysmgr 是唯一服务管理器，服务定义只来自 manifest `service` 块 + registry，不读任何 `services.conf`；legacy 配置机制的取代在第五阶段实现时一次性完成，不单列迁移 Phase。

---

