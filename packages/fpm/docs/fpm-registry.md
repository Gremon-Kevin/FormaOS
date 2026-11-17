# FPM 内核注册表

## 四、内核注册表

### 数据结构

```rust
#[derive(Clone)]
pub struct BundleEntry {
    pub id: u32,                    // 不可复用的 bundle 实例 ID（注册时分配）
    pub type_: u8,                  // 0=app, 1=runtime（`system: true` 是 app 上的标志位，不是独立类型）
    pub name: [u8; 64],             // bundle 名称，最长 63 UTF-8 字节，末字节保留 NUL 终止符
    pub bundle_id: String,           // 规范反向域名标识符，最大 255 UTF-8 字节
    pub version_major: u16,         // 语义版本号
    pub version_minor: u16,
    pub version_patch: u16,
    pub path: PathBuf,              // 规范绝对路径，最大 4096 字节，永不截断
    pub commands: Vec<BundleCommand>, // app/runtime 为一个隐式 entry；uutils 等 `system: true` app 可有多个
    pub policy: Arc<PermissionPolicy>, // 不可变能力位图 + 路径规则
    pub flags: u32,                 // 启用/禁用、autostart、PendingUninstall 等
    pub resolved_runtime_ids: Vec<u32>, // receipt：本实例实际绑定的 runtime 实例 ID
    pub dep_count: u32,              // 依赖此 runtime 实例的 bundle 数（u32 上限 ~4.2 亿）
    pub process_refcount: u32,       // 当前绑定此实例的进程数（fork/exec/exit 维护）
    pub source_type: u8,            // 0=preinstalled, 1=local, 2=remote
    pub min_kernel_abi: u16,        // 需要的内核 ABI 版本
    pub integrity: BundleIntegrity, // 安装时冻结的完整性 receipt（manifest_hash + files 哈希表）
}

`BundleEntry.source_type` 是内核内部的**实例来源枚举**，对应已安装实例的 `manifest.source.type`：`preinstalled → 0`、`local → 1`、`remote → 2`。它不是 `/Config/fpm/sources.conf` 中 `[source]` 的 endpoint 类型；后者描述下载源配置，不能改变已安装实例的 provenance。`source_type` 在 install/commit 时从已验证的 manifest 或系统升级 receipt 生成，并随实例 receipt 持久化；实例来源不可在原地修改。预装 `system: true` 应用 bundle 只有在新的、独立的本地/远程 package 成功替换并产生新实例时才会得到 `local`/`remote` 来源，原 preinstalled 实例保持不可变；active 映射切换不改变旧实例的 source_type。

**Registry 与文件系统的角色公理**：文件系统是 payload 存储，BundleRegistry 是 bundle 的运行时权威。目录存在于文件系统不等于 bundle 已安装——只有 BundleRegistry 中的条目才构成"已安装"状态。`fpm list` 查询注册表而非扫描目录；`sys_bundle_query` 是 identity 的唯一权威。文件系统中的孤儿目录由 init 恢复流程或 `fpm gc` 处理，不能自行为 bundle。安装事务的 prepare/commit 跨越两个领域：prepare 在文件系统中暂存 payload 并验证完整性，commit 在注册表中原子写入条目并持久化——只有 commit 成功后 bundle 才"存在"。

pub struct BundleIntegrity {
    pub manifest_hash: [u8; 32],     // 排除 integrity/signature 后的规范化 manifest SHA-256
    pub files: BTreeMap<String, [u8; 32]>, // files 清单 → SHA-256，与 manifest.checksums 一致
}

pub struct BundleCommand {
    pub name: [u8; 64],
    pub entry_path: String,             // 规范绝对路径（exec 按此匹配）
    pub entry_object_id: Option<u64>,   // ABI 暴露 ino 时的强化定位（可选）
    pub entry_parent: Option<u64>,
    pub policy: Option<Arc<PermissionPolicy>>, // None 时继承 BundleEntry.policy
}

pub struct PermissionPolicy {
    pub capabilities: u64,          // display、network、process 等非路径能力
    pub fs_rules: Vec<FsRule>,      // 解析后绝对路径前缀 + read/write，最长前缀优先
    pub device_rules: Vec<DeviceRule>,
    pub network_rules: Vec<NetworkRule>,
    pub process_rules: Vec<ProcessRule>,
    pub ipc_rules: Vec<IpcRule>,
}

pub struct BundleRegistry {
    pub entries: Vec<Option<BundleEntry>>,  // 动态扩容，起始容量 64
    pub count: usize,
}
```

### SMP 并发锁

内核全局 `BundleRegistry` 通过 `RwLock` 保护（**目标态**：`RwLock` 尚未实现；当前 `kernel/src/sync/` 仅有 condvar/gate/mutex/spinlock，`docs/CONCURRENCY.md` 将其列为待实现原语）：

```rust
use crate::sync::rwlock::RwLock;

// `RwLock::new` 非 const fn，不能直接用于 static 初始化。
// 实际实现采用 lazy 初始化：boot 阶段在内核 main 中 `Box::leak(Box::new(RwLock::new(...)))`
// 取得 &'static 引用，或用 once_cell/Lazy 包装。此处伪代码仅示意。
static BUNDLE_REGISTRY: Lazy<RwLock<BundleRegistry>> = Lazy::new(|| RwLock::new(BundleRegistry::new()));
```

**加锁协议**：

| 操作 | 获取锁 | 说明 |
|------|--------|------|
| `sys_bundle_install_prepare` / `commit` | **写锁** | prepare 解析并冻结输入；commit 修改注册表，均需等待所有读锁释放 |
| `sys_bundle_uninstall` | **写锁** | 修改注册表，需等待所有读锁释放 |
| `sys_bundle_query` | **读锁** | 只读查询，允许多核并发 |
| `sys_bundle_list` | **读锁** | 只读遍历，允许多核并发 |
| `sys_bundle_verify` | **读锁** | 校验操作不修改注册表 |
| `exec_resolve_credentials` | **读锁** | 每次 exec 时一次性查询目标 bundle 权限策略与 bundle_id（覆盖凭证） |
| `init 恢复注册表` | **写锁** | 启动时一次性写入 |

**死锁防范**：所有 syscall 入口在最外层获取锁，禁止在持有锁时调用其他需要锁的 syscall。锁获取顺序严格遵循"先外层后内层"原则。**registry 写锁内禁止 FS I/O**：写锁只做内存变更；`registry.db` 持久化在释放写锁后由独立提交互斥量串行完成（两阶段提交，见"注册表持久化"）。

**boot 阶段说明**：init 恢复注册表时（`init 恢复注册表`行），SMP 尚未启动或次核被 IPI 暂停，实际单核串行执行，此时写锁为形式约束。SMP 完全启动后，所有 syscall 走标准加锁协议。

### 系统调用

| 调用 | 功能 | 锁 |
|------|------|-----|
| `sys_bundle_install_prepare(path)` | 读取暂存 manifest，**在内核态执行 Ed25519 package 签名验证**（查询 `/Config/fpm/trust/` 中的信任根、校验 key epoch、查询撤销快照），再验证字段/文件树/依赖，把每项 runtime 约束解析为精确实例 ID；不写可见注册表、不改变引用计数、**不分配实例 ID** | 写锁 |
| `sys_bundle_install_commit(token, final_path)` | 校验 payload 已原子移动到 final_path 且与 prepare 结果一致，**在同一写锁临界区分配实例 ID**、写 active 映射并递增所绑定 runtime 实例的 `dep_count`，随后持久化 | 写锁 |
| `sys_bundle_install_system(manifest_path)` | 仅供 init 与已验证系统升级事务调用；走与 prepare/commit 相同的完整性、权限和持久化校验，但从 `/Config/manifests/` 下的单个 manifest 与 `/Apps/system/<install_root>/` 构造 `system: true` app entry | 写锁 |
| `sys_bundle_install_system_index(index_path)` | init 启动专用：读取 `/Config/manifests/system.jsonl`，逐行验签并执行与 `install_system` 相同的校验/幂等登记，返回登记条数 | 写锁 |
| `sys_bundle_uninstall(id)` | 从注册表删除。runtime 检查 `dep_count==0`；app 在**同一写锁临界区内**对其依赖的每个 runtime 做 `dep_count -= 1`，并收集返回值为 0 的 runtime 列表返回给调用方（供用户态提示孤儿清理）。`SYSTEM` 标志位条目拒绝卸载。不删文件 | 写锁 |
| `sys_runtime_incr_ref(runtime_id)` | 对指定 runtime **实例**引用计数 +1，返回最新值。内核内部 helper，仅在 `sys_bundle_install_commit` 写锁内调用，不作为公开 syscall 暴露 | 写锁 |
| `sys_runtime_decr_ref(runtime_id)` | 对指定 runtime 引用计数 -1，返回最新值。**内核内部 helper**，仅在 `sys_bundle_uninstall` 写锁内调用，避免用户态两次 syscall 之间的 TOCTOU 窗口 | 写锁 |
| `sys_bundle_query(selector)` | 按实例 ID、`bundle_id@version`、active 名称或 command alias 查询；alias 返回所属 bundle 与精确 command entry | 读锁 |
| `sys_bundle_list(buf, size)` | 列出所有已注册 bundle | 读锁 |
| `sys_bundle_verify(id)` | 检查 manifest/入口/依赖是否存在，验证文件 checksum | 读锁 |
| `sys_bundle_set_flags(id, mask, value)` | 修改 ENABLED/AUTOSTART 等标志位；仅 root | 写锁 |
| `sys_bundle_set_active(id)` | 显式切换 app 的 active 实例（rollback）；仅 root | 写锁 |
| `sys_bundle_set_runtime_binding(id, ids[])` | 重绑 app 的 runtime 实例并在同一临界区维护 `dep_count`/ORPHANED；仅 root | 写锁 |
| `sys_bundle_system_lease(op, pid, update_id)` | 仅 PID 1 授予/撤销系统升级租约（`install_system` 授权） | 内存 |

### 签名验证位置：内核态原语

Ed25519 package 签名验证**在内核态** `sys_bundle_install_prepare` 的写锁临界区内执行，**不在用户态 `libfpm_core` 中**。这是有意的信任边界决策：

- 用户态 `fpm` 进程（即使被攻陷）**无法跳过签名验证**——prepare 是注册表写入的必经入口，绕过 prepare 即绕过 commit。
- 内核读取 `/Config/fpm/trust/` 中的信任根公钥、`/Config/fpm/revocation.snapshot` 撤销快照，并在同一临界区完成：规范化 manifest 哈希、文件树哈希、签名 key epoch 单调性、撤销列表查询、Ed25519 签名验证。任一失败立即拒绝并返回错误码，不分配实例 ID。信任快照在 boot 阶段预热（`trust::prime`），并按其 `mtime/size` 自动重载；失败路径统一走 `diag::Domain::Security` 域码，不输出密钥材料。
- **信任根树派生两把签名 key**（详见 [fpm-security.md](fpm-security.md) "dynlinker 系统库验证与信任根合并"）：**package signing key**（签发 `.fap`/`.frp`，由本处 `sys_bundle_install_prepare` 验签）与 **runtime signing key**（签发 `dynlinker.generation`/`dynlinker.closure`，由 dynlinker 启动时验签）。两把 key 均派生自同一 root、受同一撤销列表与 epoch 单调性约束，但 key ID 与 epoch 独立，可分别轮换。内核 prepare 只消费 package signing key；runtime signing key 的消费方是用户态 dynlinker，不经过内核 prepare。
- 内核只负责"验签"这一**原语**；签名 key epoch 推进、撤销列表刷新、信任根轮换等**策略层**仍由用户态受控接口（`fpm add-source`、`fpm trust` 等）管理，但策略层的最终执行结果（写入 `trust/` 与 `revocation.snapshot`）必须落盘后内核才能在下次 prepare 中读取到新状态。
- 之所以不用独立 `fpm-trustd` 守护进程（方案 B）：trustd 仍在用户态运行，与 `fpm` 同 uid 同故障域；攻击者攻陷该 uid 即可伪造 trustd 的验签回答，内核无法验证回答真伪。内核态验签消除了这一窗口。Ed25519 已稳定成熟，内核实现体积约 10KB，与 Linux `crypto_ed25519`、Redox 等同源；算法升级风险极低，且签名 key epoch 与撤销策略层仍可独立更新。
- **TCB 边界**：内核 TCB 现包含 Ed25519 验签原语与 trust/revocation 读取逻辑；用户态 `libfpm_core` 退化为纯解析/编排库（manifest schema、receipt、`BundleRegistry` 读快照、`BundleResolver`），不持有签名验证信任。`fpm` 进程被攻陷的最坏后果是**拒绝服务**（构造失败的事务、写入损坏的 journal），但无法让**未签名或已撤销**的 bundle 进入注册表——因为 commit 前必须经过内核 prepare 的验签。

详见 [fpm-security.md](fpm-security.md) TCB 边界。

### 注册表持久化

```rust
fn save_registry(registry: &BundleRegistry) -> Result<(), RedoxFsError> {
    // 固定帧格式：magic "FPMR"、schema_version、序列号、长度、payload、SHA-256。
    // payload 是显式编码的 RegistryRecord，不是 BundleEntry 的内存镜像。
    let tmp = "/Config/fpm/registry.db.tmp";
    let fd = redoxfs::open(tmp, REDOXFS_CREATE | REDOXFS_WRITE)?;
    let bytes = serialize_registry(registry);
    redoxfs::write(fd, &bytes)?;
    redoxfs::fsync(fd)?;
    redoxfs::rename(tmp, "/Config/fpm/registry.db")?;
    redoxfs::close(fd);
    redoxfs::fsync_parent("/Config/fpm")?; // rename 的持久化边界
    Ok(())
}

fn load_registry() -> BundleRegistry {
    // 读取 /Config/fpm/registry.db
    // 验证 magic/schema_version/长度/哈希，反序列化显式 RegistryRecord。
    // records 包含 Vec、ACL 和命令；加载时重建 Arc<PermissionPolicy>。
    // 文件不存在则返回空注册表（初始容量 64）
    let mut registry = BundleRegistry { entries: Vec::with_capacity(64), count: 0 };
    // ... 反序列化逻辑 ...
    registry
}
```

**两阶段提交（C1，关键）**：旧的"在写锁临界区内 tmp→fsync→rename→fsync_parent"违反 `CONCURRENCY.md`（持锁不睡眠/不跑未知代码；FS 为 level 4 锁）。改为**两阶段**：

1. **阶段一（持写锁，纯内存）**：`commit`/`uninstall` 在写锁临界区内**只**修改内存注册表（entries/active/`dep_count`），并把"待持久化的显式编码字节 + 序列号"冻结进一个 `PendingCommit`，然后**释放写锁**。锁内不做任何 FS I/O / fsync。
2. **阶段二（锁外，串行）**：由独立的 `REGISTRY_COMMIT` 互斥量（或提交队列）串行执行 `open(tmp) → write → fsync → rename → fsync_parent`。多核并发提交在此排队，磁盘顺序即序列号顺序。

**锁层级**：registry 写锁与 `REGISTRY_COMMIT` 是**两把不同的锁**——写锁只保护内存注册表、必须在 FS 锁之外持有；阶段二在**不持有 registry 写锁**的前提下获取 FS（level 4）锁。二者共同满足锁序，且持锁期间不睡眠。

**失败与恢复**：阶段二失败时磁盘保留旧 `registry.db`，注册表标记 `resync_required`（journal 记可恢复失败）；内存新状态在下次恢复中按"以磁盘为准回滚 + 重放 journal"与磁盘对齐。启动恢复时 `Prepared` 事务不暴露，`Committing` 事务按 final_path 与 registry receipt 幂等完成或回滚。

**单写者（C4）**：系统升级事务期间（[fpm-upgrade.md](fpm-upgrade.md)）pkg 域的 `commit`/`uninstall` 被拒绝（`EBUSY`），直到升级 `Committed`/`RolledBack`；跨槽位提交与快照恢复都在同一写锁临界区内一次性完成。

### sys_bundle_verify 实现

```rust
fn sys_bundle_verify(id: u32) -> Result<VerifyResult, BundleError> {
    // 1. 在锁内快速拷贝出所需数据（已提交 bundle 的路径和预期完整性元数据）
    let (bundle_path, integrity) = {
        let registry = BUNDLE_REGISTRY.read();
        let entry = registry.entries.iter()
            .find(|e| e.as_ref().map_or(false, |e| e.id == id))
            .ok_or(BundleError::NotFound)?
            .unwrap();

        // 只接受安装事务已提交到最终位置的条目。
        let mpath = format!("{}/manifest.json", entry.path_str());
        if !redoxfs::exists(&mpath) {
            return Ok(VerifyResult { id, valid: false, reason: "manifest 缺失" });
        }

        (entry.path_str().to_string(), entry.integrity.clone())
    }; // ★ 读锁在此释放 ★

    // 2. 锁外进行 I/O 密集的完整性验证。缺失、额外或类型不符的条目均失败。
    let manifest = read_and_validate_manifest(&bundle_path)?;
    if canonical_manifest_hash_without_integrity_and_signature(&manifest)? != integrity.manifest_hash {
        return Ok(VerifyResult { id, valid: false, reason: "manifest 校验和不匹配" });
    }
    if manifest.files != integrity.files || !same_path_set(manifest.checksums.keys(), manifest.files.iter()) {
        return Ok(VerifyResult { id, valid: false, reason: "文件清单不一致" });
    }
    for file_path in &manifest.files {
        let full_path = join_bundle_path(&bundle_path, file_path)?;
        if manifest.symlinks.contains_path(file_path) {
            if !is_declared_internal_symlink(&full_path, &manifest.symlinks)? {
                return Ok(VerifyResult { id, valid: false, reason: "符号链接声明或目标非法" });
            }
        } else if !redoxfs::is_regular_file(&full_path) {
            return Ok(VerifyResult { id, valid: false, reason: "文件缺失或类型非法" });
        }
        let actual_hash = hash_file_or_declared_symlink(&full_path, &manifest.symlinks)?;
        if actual_hash != manifest.checksums[file_path] {
            return Ok(VerifyResult { id, valid: false, reason: "文件校验和不匹配" });
        }
    }
    if contains_unlisted_entries(&bundle_path, &manifest.files)? {
        return Ok(VerifyResult { id, valid: false, reason: "存在未声明条目" });
    }

    Ok(VerifyResult { id, valid: true, reason: "完整" })
}
```

**锁粒度要点**：
- 读锁只保护注册表查询 + manifest 元数据读取（微秒级）
- 所有耗时 I/O（`sha256::hash_file` 遍历大型文件）在锁外执行
- 若校验后需要更新注册表状态（如标记已验证），再单独申请写锁

### 进程凭证扩展

```rust
pub struct Process {
    // ... 现有字段 ...
    pub bundle_id: Option<u32>,     // 所属 bundle（None = 传统程序）
    pub policy: Arc<PermissionPolicy>, // exec 时整体替换为 manifest 策略
}
```

exec 时逻辑必须是「**覆盖**而非继承」：一旦通过 BundleRegistry 找到目标应用，就必须把进程的 `policy` 字段**整体替换**为 Manifest 编译出的权限策略，严禁保留父进程的路径规则或能力位图。否则会出现「父进程欺骗」：高权限 shell fork 后 exec 一个低权限应用时，若不重置凭证，应用会继承 shell 的高权限策略。

```rust
/// 传统程序默认策略：读 /System + spawn 子进程
/// 仅 PID 1 (init) 和显式标记的系统程序拥有全权限
static TRADITIONAL_BASELINE_POLICY: Lazy<PermissionPolicy> = Lazy::new(|| PermissionPolicy::baseline_system_read_and_spawn());

/// exec 时一次性解析目标凭证：**单次读锁**内同时返回 policy 与 bundle_id，
/// 避免两次独立加锁之间的 TOCTOU（policy 取自 bundle A、bundle_id 取自 bundle B）。
/// `parent_bundle_id` 只在同一已解析可执行文件被多个登记项引用时用于 tie-break。
///
/// **定位方式（C2）**：以 exec 已解析出的**规范绝对路径** `target.canonical_path` 匹配
/// `BundleCommand.entry_path`。当前 ABI **不暴露 inode**（`stat` 不带 `ino`、`getdents` 的
/// `d_ino` 为合成序号），故不做对象 ID 匹配；TOCTOU 由 exec 既有的"按路径加载后重新 stat 同一
/// inode，变化即 EAGAIN"来关闭。未来若 ABI 暴露真实 `ino`，注册表可额外记录并校验
/// `(entry_object_id, entry_parent)` 作为强化（字段保留为可选）。
fn exec_resolve_credentials(target: &ResolvedExecutable, parent_bundle_id: Option<u32>) -> Result<(Arc<PermissionPolicy>, Option<u32>), ScheduleError> {
    let registry = BUNDLE_REGISTRY.read();
    let mut candidates: Vec<_> = registry.entries.iter()
        .filter_map(|e| e.as_ref())
        .flat_map(|e| e.commands.iter().map(move |c| (e, c)))
        .filter(|(_, c)| c.entry_path == target.canonical_path)
        .collect();
    // 若已记录对象 ID（ABI 支持时），进一步要求与本次解析到的对象一致，防止路径被复用。
    if let (Some(object_id), Some(parent)) = (target.object_id, target.parent) {
        candidates.retain(|(_, c)| c.entry_object_id.is_none() || (c.entry_object_id == Some(object_id) && c.entry_parent == Some(parent)));
    }
    // tie-break：父进程 bundle_id 命中优先；否则取 id 最小者（最早安装，最接近 system）
    candidates.sort_by_key(|(e, _)| (e.id != parent_bundle_id.unwrap_or(u32::MAX), e.id));
    Ok(match candidates.first().copied() {
        Some((e, c)) => (c.policy.clone().unwrap_or_else(|| e.policy.clone()), Some(e.id)),
        None    => (Arc::clone(&TRADITIONAL_BASELINE_POLICY), None), // 传统程序 → 基线策略（非全 root）
    })
}

/// exec 时调用：单次原子替换进程凭证（policy + bundle_id），**不保留父进程策略**。
/// 全局 app 按调用方 uid 运行，不改变进程 uid/gid（无 setuid 语义）。
fn sys_exec_replace_credentials(proc: &mut Process, target: &ResolvedExecutable) -> Result<(), ScheduleError> {
    let parent_bundle_id = proc.bundle_id;
    let (policy, bundle_id) = exec_resolve_credentials(target, parent_bundle_id)?;
    proc.policy = policy;
    proc.bundle_id = bundle_id; // None = 传统程序
    Ok(())
}
```

**关键规则**：
- exec 目标来自注册表（按 VFS 已解析对象定位）时，凭证必须整体替换，丢弃父进程策略
- 传统程序（目标不在注册表）→ 固定基线策略，同样不继承父进程
- 进程 fork 时**继承**父进程权限（fork 不改变地址空间与凭证语义）；exec 时**覆盖**（只有 exec 才更换程序边界）
- **cwd 上下文**：exec 默认继承父进程 cwd，不强制重置，以保持 shell、脚本和用户工作流语义。相对路径每次都从当前 cwd 解析为规范对象，再经过同一套 `PermissionPolicy` 授权和 `resolve_beneath` 防逃逸检查；继承 cwd 不会扩大 bundle 权限。manifest/command 可显式声明 `cwd_mode: "inherit"|"bundle"|"home"`，其中 `bundle` 使用 `/Apps/user/<bundle-id>/<version>/`，`home` 使用调用方 `/Home/<uid>/`；未声明时为 `inherit`。system service 默认使用 `bundle`，传统程序保持原有 cwd。
- 例外：仅 PID 1（init）auth bootstrap 阶段保留全权限，其余任何 exec 都走覆盖逻辑

---

