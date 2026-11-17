# FPM Bundle 生命周期

## 六、Bundle 生命周期

### 完整流程

```
  ┌──────────┐    fpm install     ┌──────────┐    commit transaction    ┌────────────┐
  │ bundle 分发│ ──────────────────→ │ Apps/.staged│ ────────────────────→ │ 内核注册表  │
  │ (目录/源)  │   复制到暂存区       │ <txn-id>/ │ rename → 注册 → 持久化  │ 分配 ID    │
  └──────────┘                      └──────────┘                          └────────────┘
                                        │                                       │
                                        │ journal 恢复/提交                         │ exec 查 entry
                                        ↓                                       ↓
                                   ┌──────────┐                          ┌────────────┐
                                   │ 已安装    │ ←────────────────────── │ 进程运行中  │
                                   │ <name>/    │ sys_bundle_query       └────────────┘
                                   └──────────┘                              │
                                        │                              fpm remove
                                        │                                    │
                                        ↓                                    ↓
                                   ┌──────────┐                          ┌────────────┐
                                   │ 已删除    │ ←────────────────────── │ 注册表注销  │
                                   │ (rm -r)   │    sys_bundle_uninstall  │ (dep_count)│
                                   └──────────┘                          └────────────┘
```

### 安装流程

1. **用户态预检**：
   - 计算 `files[]` 中每个文件的 SHA-256 校验和，与 manifest `checksums` 字段比对
   - 校验和不匹配 → 拒绝安装，提示文件损坏
   - **权限摘要提示**（macOS 风格）：`fpm install` 显示权限声明摘要，等待用户确认。提示中的 `$SELF` 占位符在显示时解析为**调用方用户 home 的实际路径**（如 `/Home/alice`），让用户直观看到该 bundle 访问的具体目录，而非裸占位符：
     ```
     Bundle MyApp 请求以下权限：
      • fs:read:/Home/alice
       • display
       • input:keyboard
     Proceed with installation? [y/N]
     ```
   - **高风险权限需 `--force` 标志**：以下权限需要用户显式传入 `--force` 才能安装：
     - 覆盖 `/System`、`/Config` 或 `/Apps/system` 的任意 `fs:write` 规则（包括 `fs:write:/`）
     - `network:listen`（监听端口）
     - `process:signal`（发送信号给其他进程）
     - `device:write:/dev/*`（写设备）
     - 若未提供 `--force` 且 manifest 包含上述权限 → 拒绝安装并提示
   - **名称冲突警告**：若 bundle 名称与 `/Apps/system/` 中已有命令或 PATH 条目同名（如安装一个 `ls` bundle，而 `/Apps/system/coreutils/ls` 已存在），给出明确警告：
     ```
     警告：已存在同名系统命令 ls，PATH 查找将优先命中 /Apps/system/coreutils/ls。
     请使用 `fpm run ls` 显式调用该 bundle 版本。
     ```
   - （不阻止安装，仅提示；屏蔽规则见第七节「Shell PATH 与 Registry 优先级」）
2. **磁盘空间预检**：复制前调用 `redoxfs::statfs()` 检查 `free_bytes`
   - 估算所需空间：`sum(file_sizes)` 按块大小向上取整（每文件 `ceil(size / block_size) * block_size`，补偿块对齐开销）+ 目录/inode 元数据开销（每条目至少一个 block）+ zstd 解压临时空间（`max(compressed_size, uncompressed_size)`，解压在暂存区写临时文件）+ 安全余量（取 `max(4 MiB, 15% * sum)`，兼顾小包的最小开销和大包的元数据膨胀）。最终所需 = 上界估计，非下界
   - 若 `free_bytes < 所需` → 拒绝安装，返回清晰错误：
     ```
     错误：磁盘空间不足（剩余 2 MB，需要 8 MB）。请删除部分 bundle 后重试。
     ```
   - 避免 `cp -r` / 解压在中间因磁盘满而失败，导致安装半截
3. 将已验证的 `.fap/.frp/.fsp` tar package 解包到 `/Apps/.staged/<txn-id>/payload/`；`txn-id` 必须随机且不复用。解包器只接受规范化归档，并以目录句柄方式创建条目，禁止归档路径逃逸。
   - 若为本地路径，先验证归档签名、哈希和 manifest 再解包
   - 若为源安装，先下载/验证再解包
4. 用户态在同一文件系统中创建事务 journal（`Prepared`），预留最终路径，并调用 `sys_bundle_install_prepare("/Apps/.staged/<txn-id>/payload/")`；`system: true` app 仍仅由 init 调用 `sys_bundle_install_system(manifest_path)`
5. 内核 prepare（获取**写锁**）：
   - 读取 manifest.json，验证 type/name/entry 必填字段
   - **`system: true` 分支**：`type == "app"` 且 `system == true` 时 manifest 来自 `/Config/manifests/system.jsonl` 中的一行（每行独立签名），`entry` 或每个 `commands.<name>.entry` 为 `/Apps/system/` 下的绝对路径，跳过 bundle 目录解析；设置 `SYSTEM` 标志，跳过依赖检查与 `dep_count` 逻辑（`system: true` app 不参与引用计数）。**关键约束**：`system: true` app 的 manifest 不得声明 `dependencies.runtimes`——它只能依赖 `dependencies.system_libs`（槽位作用域的 `/System/lib/*.so`，随 A/B 槽位切换回滚，不经 registry/`dep_count` 管理）。因此"跳过 dep_count"是安全的：system app 根本不持有 `/Runtimes/` 实例绑定，没有需要计数的引用。若 manifest 同时声明 `system: true` 与 `dependencies.runtimes`，prepare 阶段直接拒绝。权限来自 manifest 声明（不自动授全权限）
   - **循环依赖检测**：构建依赖图，运行 DFS 拓扑排序（`system: true` app 不入图）
     - 若检测到环 → 拒绝安装，返回错误消息列出环中所有节点
   - 检查依赖是否满足（runtime 已注册？版本范围匹配？）
   - 记录 prepare 时解析出的 runtime 实例 ID；引用计数仅由随后的 commit 递增，prepare 失败或崩溃不会留下计数
   - 解析权限声明，编译为能力位图 + 规范路径 ACL 的 `PermissionPolicy`
   - 分配 bundle 实例 ID，并解析每项 runtime 依赖到**精确实例 ID**；该解析结果连同约束写入 receipt
   - 不写入可见注册表，也不递增 `dep_count`；返回只对本次事务有效的 prepare token
6. 用户态：在 journal 中写入 `Prepared` + token，使用同文件系统原子 `rename` 将 payload 移至最终路径（app→`/Apps/user/<bundle-id>/<version>/`，`system: true` app→`/Apps/system/<install_root>/`，runtime→`/Runtimes/<bundle-id>/<version>/`），随后将目录设为 FPM/root 独占写入。
7. 调用 `sys_bundle_install_commit(token, final_path)`；内核以 prepare receipt 对 `final_path` 重新遍历并逐文件哈希，验证 manifest、路径、对象类型、符号链接声明和全部内容均一致，任一差异即回滚。通过后才在**一个写锁临界区**内写注册表、递增已绑定 runtime 实例的 `dep_count`、持久化 `registry.db`，最后把 journal 标记 `Committed`。
8. 任一步失败则通过 journal 回滚：未 commit 的 payload 可删除；已 commit 但未完成清理时，init 根据 journal 反向注销或完成提交。注册表从不记录 `.staged` 路径。

**依赖自动解析示例**（`fpm install MyApp.fap`，MyApp 依赖 `dotnet:>=8.0`）：
```
1. 解析依赖 → 发现 dotnet:>=8.0
2. 查询 runtime 实例索引 → 是否存在满足条件的 dotnet 实例？
   ├─ 已安装 → 选择确定的实例 ID（例如 dotnet@8.0.2#42）并记录到 MyApp receipt
   └─ 未安装 → 先以独立 bundle 事务安装 dotnet@8.0.2，再绑定其实例 ID
3. commit MyApp 时仅对实例 #42 递增 `dep_count`
```
**事务边界（关键）**：默认情况下，runtime 自动安装与 app 安装是**各自独立的 bundle 事务**（各自的 prepare/commit/receipt/`dep_count` 递增），并非一个父事务的子事务。这是因为：
- runtime 是共享、可被多个 app 引用的独立生命周期对象，把它捆进某个 app 的事务会让并发 install 与 `dep_count` 管理失去清晰边界。
- `--batch-prepare`（**不再提供 `--atomic` 别名**——该旧名易被误解为跨 bundle 原子，已移除）仅改变 prepare 阶段策略（全部 prepare 成功后才提交任一项，任一 prepare 失败则丢弃所有 token），**不提供跨 bundle 全局回滚**——已 commit 的 runtime 不会因后续 app commit 失败而回滚（commit 已持久化到 `registry.db` 不可逆）。`--help` 与文档中明确标注其语义为"批量 prepare"，不暗示跨 bundle 回滚。需要全局原子性的场景必须使用 `system-update.desc` 的 A/B 槽位事务。

因此：若 MyApp 的 prepare 成功、dotnet 已作为独立事务 commit，但随后 MyApp 的 commit 失败，dotnet 实例**不会被自动回滚**。注意 `dep_count` 只由依赖方的**成功 commit** 在同一写锁临界区内递增（见"安装流程"第 7 步；prepare 和 runtime 自身安装都不递增），因此 MyApp commit 失败时并没有为 #42 递增过 `dep_count`，无需任何撤销。dotnet 实例保持 `dep_count=0`，属于显式安装但暂无引用者的 runtime，按"ORPHANED 标记时机"**不**标记 `ORPHANED`；只有它曾经有引用者、之后引用者被卸载导致 `dep_count` 从 `>0` 降到 `0` 时才标记 `ORPHANED`，交由 `fpm gc` 按六条件谓词清理。

**ORPHANED 标记时机**：`ORPHANED` 只在 `dep_count` 从 `>0` 降至 `0` 的转换时设置——即曾经有 bundle 依赖此 runtime 实例、现在不再依赖。手动 `fpm install dotnet-8.0.0.frp` 安装一个尚无任何 app 引用的 runtime，其初始 `dep_count=0` **不**标记 `ORPHANED`：它是用户显式安装的未使用 runtime，不是孤儿。`ORPHANED` 语义是"自动安装后失去引用者"或"依赖者被卸载后变空"，区分于"用户主动安装但暂未使用"。GC 谓词中的 `flags & ORPHANED` 因此不会误删用户主动安装的独立 runtime。

若 runtime 自身的 commit 失败（在 MyApp commit 之前），则该 runtime 事务正常回滚，MyApp 因依赖无法绑定而整体失败。已有实例或被其他并发事务引用的 runtime 不删除，而是记录为自动安装孤儿供 `fpm gc` 处理。整个过程对用户透明，实现"随 bundle 安装而安装"。

### 循环依赖检测算法

```rust
fn detect_cycle(registry: &BundleRegistry, new_bundle: &BundleEntry) -> Option<Vec<u32>> {
    // 构建完整依赖图（含新 bundle）
    let mut graph: HashMap<u32, Vec<u32>> = HashMap::new();
    // ... 填充所有 bundle 的依赖关系 ...

    // DFS 三色标记法：0=白(未访问), 1=灰(访问中), 2=黑(已完)
    let mut color: HashMap<u32, u8> = HashMap::new();
    let mut parent: HashMap<u32, u32> = HashMap::new();

    fn dfs(node: u32, graph: &HashMap<u32, Vec<u32>>,
           color: &mut HashMap<u32, u8>, parent: &mut HashMap<u32, u32>,
           stack: &mut Vec<u32>) -> bool {
        color.insert(node, 1); // 灰
        stack.push(node);
        for &next in graph.get(&node).unwrap_or(&vec![]) {
            match color.get(&next).unwrap_or(&0) {
                1 => { // 发现回边 → 找到环
                    stack.push(next);
                    return true;
                }
                0 => {
                    parent.insert(next, node);
                    if dfs(next, graph, color, parent, stack) {
                        return true;
                    }
                }
                _ => {} // 黑节点跳过
            }
        }
        color.insert(node, 2); // 黑
        stack.pop();
        false
    }

    let mut stack = Vec::new();
    if dfs(new_bundle.id, &graph, &mut color, &mut parent, &mut stack) {
        // 提取环路径
        let cycle_start = stack.last().unwrap();
        let cycle: Vec<u32> = stack.iter().rev()
            .skip_while(|&&n| n != *cycle_start)
            .cloned()
            .collect();
        return Some(cycle);
    }
    None
}
```

### 移除流程

`fpm remove` 在用户态先完成进程 drain，再进入内核卸载临界区，两层职责分离：

1. **用户态读取 manifest**：获取待移除 bundle 的 `dependencies.runtimes` 列表与 `service` 块
2. **sysmgr drain 协调（用户态）**：若 manifest 声明 `service` 块，`fpm remove` 通过 IPC 通知 sysmgr `stop <bundle-id>`；sysmgr 按 Stopping 状态机停止服务（SIGTERM → 等待 `stop_timeout` → SIGKILL），回复 `stopped` 或 `failed`。sysmgr 不可达时回退到直接 `sys_bundle_uninstall` 的 `PendingUninstall` 路径（见 [fpm-services.md](fpm-services.md) "移除时的 drain 协调"与 [fpm-cli.md](fpm-cli.md) "清理移除流程"）。此处的 drain 是**用户态协调**，与下面的内核卸载临界区是两层
3. **移除应用自身 + 原子递减引用计数**：drain 完成后调用 `sys_bundle_uninstall(id)`（获取**写锁**），内核在**同一临界区**内完成：
   - 若 bundle 仍有运行中的进程：
     - 设置 `BundleEntryFlag::PendingUninstall` 标志
     - 发送 SIGTERM 到所有 `bundle_id` 匹配的进程
     - 不立即删除注册表条目，不递减依赖 runtime 的 `dep_count`（待 reaper 真正清理时再做）
     - 返回"待卸载"状态码
   - 若无运行中进程：
     - 对注册表 receipt 中每个 `resolved_runtime_id` 做 `dep_count -= 1`（内部 helper，不出锁）
     - 从注册表删除条目，持久化
     - 返回 `dep_count` 归零的 runtime 列表给调用方
4. **孤儿提示**：用户态依据内核返回的归零 runtime 列表，逐个提示：
   ```
   运行库 'dotnet' 已不被任何应用使用，是否一并卸载以释放空间？[Y/n]
   ```
   - 用户确认 → 调用 `sys_bundle_uninstall(dotnet_id)` 移除该 runtime
   - 用户拒绝 → 跳过，runtime 保留（`dep_count` 刚从 `>0` 降至 `0`，标记 `ORPHANED`，后续可被 `fpm gc` 按六条件谓词清理）
5. **PendingUninstall 阻塞规则**：一旦标记 `PendingUninstall`，内核必须立即拒绝该 bundle ID 发起的所有新操作：
   - `sys_bundle_install_prepare`（复用同一 active 名称或目标路径）→ 返回 `EBUSY`，提示"待卸载完成后重试"
   - `sys_open`（创建新文件/目录）→ 返回 `EPERM`
   - `sys_fork`（创建新进程）→ 返回 `EPERM`
   - 已有进程的 `read/write` 不受影响（允许正常退出前清理）
   - 该规则在 exec 入口处检查：`if entry.flags & PENDING_UNINSTALL { return Err(EBUSY); }`
6. 用户态：若为"待移除"状态，`fpm remove` 显示警告：
   ```
   Bundle MyApp 正在运行，已发送 SIGTERM 等待退出...
   ```
7. **内核 reaper 集成**：当进程退出时，检查其 bundle 是否标记 `PendingUninstall`
   - 若是，且该 bundle 无其他运行中进程 → 获取写锁，对依赖的 runtime 做 `dep_count -= 1`，从注册表删除条目，持久化
   - 删除对应 bundle 实例目录（若用户态未删除）

`fpm gc` 不得先在锁外检查再删除。它必须调用受写锁保护的 registry 操作，在同一临界区确认以下 GC 资格谓词全部满足：

```text
gc_eligible(instance) =
    flags & ORPHANED                          // 已标记为孤儿
    AND dep_count == 0                        // 无 bundle 依赖此实例
    AND process_refcount == 0                 // 无运行中进程绑定此实例
    AND active_mapping != instance.id         // active 名称未指向此实例（runtime 恒为真）
    AND rollback_retention_satisfied          // 回退保留期已过（app 至少保留一代）
    AND no_pending_prepare_token(instance.id) // 无 prepare token 预留此实例
```

`active_mapping` 只对 app 有意义；**runtime 不持有 active 映射**，故该条件对 runtime 实例恒为真（见 [fpm-versioning.md](fpm-versioning.md) 问题 A）。

所有条件在同一写锁临界区内原子求值。任一条件为假即跳过该实例，不删除。通过后才删除 registry 条目并持久化；目录删除由带有同一 journal ID 的用户态清理完成。并发 install 在 commit 前会持有 prepare token 预留（使 `no_pending_prepare_token` 为假），因此 GC 不会删除即将绑定的 runtime。`--dry-run` 模式仅输出满足谓词的实例列表，不获取写锁、不删除。

### 升级流程

1. 安装新版本到 `/Apps/.staged/<txn-id>/`（版本号不同，视为独立**实例**）
2. prepare → 原子 rename → commit，新实例获得不可复用实例 ID
3. `active` 名称映射在同一事务中从旧实例切换到新实例。旧实例继续由精确实例 ID 服务运行中进程和既有依赖者，直到引用/进程均归零后才可删除
4. **默认语义按类型分裂**（关键设计）：
   - **app**：默认保留恰好一个上一代已验证实例，直到下一次成功更新或显式 `--no-keep-old`；因此 `fpm update --rollback` 始终可回退一代。`system: true` app 不走普通 bundle 回退，只由 A/B 系统升级回滚。
   - **runtime**：默认保留旧实例；运行库具共享爆炸半径，旧实例必须继续服务其既有依赖者。`--replace` 仅在其 `dep_count==0` 且无运行进程时可用。
   - runtime 的保留期长度**自动由精确实例的 `dep_count` 决定**。**默认迁移行为**：`fpm update <app>` 安装 app 新版本时，prepare 阶段通过 `BundleResolver` 重新解析 `dependencies.runtimes` 约束，绑定到当前已安装实例中版本最高且满足约束的 runtime 实例——这可能仍是旧实例（若更高版本不满足 ABI/约束），也可能绑到新实例（若更高版本满足约束）。因此 app 更新**会**重绑 runtime，但只在更高版本满足约束时才前进。`fpm migrate-runtimes <app|--all>` 用于**不更新 app 本身**、仅把现有 app 的 receipt 重绑到新安装的兼容 runtime 实例（如 `fpm install dotnet-8.1.0.frp` 后把已有 app 迁到 8.1.0）。迁移成功后旧 runtime 的 `dep_count` 归零（`>0→0` 转换），标记 `ORPHANED`，随后 `fpm gc` 清理。名称级的”dotnet”引用不能用于 GC 决策
   - 对 runtime 使用 `fpm update --replace`（或 `fpm update --no-keep-old`）可显式关闭保留（仅在确认无依赖者或愿意承担风险时使用）
5. **回退**：普通 bundle 使用 `fpm update --rollback <name>`（pkg 域，按 bundle 回退一代）；系统整体使用 `fpm system rollback [update-id]`（system 域，A/B 槽位回滚）。两者职责分离，详见 [fpm-cli.md](fpm-cli.md) "历史与撤销"与 [fpm-upgrade.md](fpm-upgrade.md) "回退机制"。

### 普通包更新

`fpm update [<name|path>]` 只处理 `app` 和 `runtime` 的新 `.fap`/`.frp` 包：执行版本兼容性检查、prepare/rename/commit、active 实例切换和旧实例保留。它不得修改 kernel、系统库或 `system: true` app，也不读取 `system-update.desc`。

`fpm system upgrade <system-update.desc>` 专门处理系统升级编排（system 域）；传入普通 `.fap`/`.frp` 或缺少签名的描述文件时直接拒绝。`fpm refresh` 只刷新源索引和撤销列表，不安装任何包。

### System bundle 生命周期

`system: true` 应用 bundle（如 `sh`、`winserver`、`ttyd`、`terminal`）由镜像构建工具在构建镜像时预装。uutils/coreutils 是独立的 `.fap` 系统命令组件：其 payload 只可由系统升级部署到非活动槽位 `/Apps/system/coreutils/`，不参与用户 `fpm install/remove` 流程。

| 阶段 | 触发 | 说明 |
|------|------|------|
| **预装** | 镜像构建工具构建镜像 | 注入 `/Apps/system/` + `/Config/manifests/system.jsonl`，init 启动时批量注册 |
| **随系统升级更新** | `system-update.desc` | 按描述文件将 `uutils.fap` 部署到 `target: "apps/system/coreutils"`，并更新受限配置，不单独暴露系统命令组件卸载路径 |

**关键规则**：

- **无独立安装/移除路径**：`system: true` 应用 bundle 不可被用户 `fpm install` 覆盖，也不可 `fpm remove`。`sys_bundle_uninstall` 对 `SYSTEM` 标志返回拒绝。修改只通过 `fpm system upgrade <system-update.desc>` 到达
- **版本随系统走**：uutils/coreutils 由 `system-update.desc` 中的 `uutils.fap` 更新。升级时它只替换非活动槽位的 `/Apps/system/coreutils/` 文件，是否需要重启由描述文件声明。
- **不可被用户 bundle 依赖**：`system: true` 应用 bundle 是全权限系统工具，不开放给用户 app 作为 `dependencies.runtimes` 引用，避免泄露全权限
- **与 GUI 组件对齐**：GUI 组件的 winserver/ttyd/terminal 按此规则作为 `system: true` 应用 bundle 预装，termcore/iced-forma/SwiftShader 作为共享运行库（`.so`）放入 `/System/lib/` 随升级包整体替换（详见 `gui-tty-design.md` 2.1 节）

**运行为独立进程**：`system: true` 应用 bundle 虽随系统整体升级，但运行时是独立进程（进程隔离、故障隔离），与用户 bundle 无二致。例外是 init（PID 1）——它不使用 bundle 包装，在注册表加载前启动。

### Bundle 标志位

```rust
pub mod bundle_flags {
    pub const ENABLED:           u32 = 1 << 0;  // 启用状态
    pub const AUTOSTART:         u32 = 1 << 1;  // 开机自启
    pub const PENDING_UNINSTALL: u32 = 1 << 2;  // 待卸载（进程仍在运行）
    pub const SYSTEM:            u32 = 1 << 3;  // 系统 bundle，不可卸载
    pub const ORPHANED:          u32 = 1 << 4;  // 孤儿运行库（dep_count=0，可被 fpm gc 清理）
}
```

### 输出示例

```
# fpm list
ID  Type       Name                  Version   Path
──  ────       ────                  ───────   ────
 0  app(sys)   uutils                1.0.0     /Apps/system/com.forma.uutils/1.0.0
 1  app(sys)   sh                    1.0.0     /Apps/system/com.forma.sh/1.0.0
 2  runtime    dotnet                8.0.0     /Runtimes/org.dotnet.runtime/8.0.0
 3  app        MyApp                 1.0.0     /Apps/user/com.github.user1.MyApp/1.0.0

# fpm info MyApp
Name:        MyApp
ID:          com.github.user1.MyApp
Version:     1.0.0
Type:        app
Path:        /Apps/user/com.github.user1.MyApp/1.0.0/
Entry:       bin/main
Permissions: fs:read:/Home/user1, display, input:keyboard
Deps:        dotnet:>=8.0, libstd:>=1.0
Source:      local
```

---
