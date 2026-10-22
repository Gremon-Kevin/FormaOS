# FPM 安全与权限模型

## 五、权限模型

### 原则

1. Bundle 应用默认无权限，必须显式声明
2. 传统程序（`bundle_id = None`）默认基线：`PERM_FS_READ_SYSTEM | PERM_PROCESS_SPAWN`，非全 root
3. 权限由内核强制，用户态无法绕过
4. 粗粒度设计，不追求 Linux LSM 级别
5. **权限检查基于解析后的真实路径**，禁止符号链接绕过（TOCTOU 防护）
6. app 全局安装于 `/Apps/local/`，任何用户均可执行；系统管理 bundle 位于 `/Apps/system/`，运行时按调用方 uid 鉴权与计费，`$SELF` 绑定调用方 home。`/Apps/`、`/Runtimes/` 与 `/Config/fpm/` 仅 root/FPM 可写，普通用户只读与执行。全局 runtime 只能由满足依赖和权限规则的 app 加载。

### TOCTOU 防护：解析、授权、打开不可分割

不得先对字符串调用 `resolve_into()`、再对原始路径 `open()`：两者之间攻击者仍可替换符号链接或目录分量。VFS 必须在一次基于目录句柄的遍历中完成解析、授权和打开，并把已解析的对象句柄交给后续 I/O：

```rust
fn open_authorized(proc: &Process, dir: DirHandle, path: &Path, flags: OpenFlags) -> Result<FileHandle, PermissionError> {
    // VFS 逐段解析且持有父目录对象；禁止跟随未授权符号链接。
    let resolved = vfs::resolve_beneath(dir, path, ResolveFlags::NO_MAGICLINKS)?;
    if !proc.policy.allows_fs(resolved.canonical_path(), flags.required_access()) {
        return Err(PermissionError::Denied);
    }
    vfs::open_resolved(resolved, flags) // 只接受上一步返回的对象，不重新解析 raw path
}
```

核心逻辑：权限规则匹配解析出的规范绝对路径；VFS 保持对象引用直到打开完成，因此路径在检查之后被替换也不会改变实际访问的对象。

### 权限策略

```rust
const PERM_FS_READ_SYSTEM:    u64 = 1 << 0;  // 读 /System
const PERM_FS_READ_USERS:     u64 = 1 << 1;  // 读 /Users
const PERM_FS_WRITE_USERS:    u64 = 1 << 2;  // 写 /Users
const PERM_FS_READ_APPS:      u64 = 1 << 3;  // 读其他 bundle
const PERM_DISPLAY:           u64 = 1 << 4;
const PERM_INPUT_KEYBOARD:    u64 = 1 << 5;
const PERM_INPUT_MOUSE:       u64 = 1 << 6;
const PERM_NETWORK_CONNECT:   u64 = 1 << 7;
const PERM_NETWORK_LISTEN:    u64 = 1 << 8;
const PERM_PROCESS_SPAWN:     u64 = 1 << 9;
const PERM_PROCESS_SIGNAL:    u64 = 1 << 10;
const PERM_DEVICE_READ:       u64 = 1 << 11;
const PERM_DEVICE_WRITE:      u64 = 1 << 12;
const PERM_IPC_CONNECT:       u64 = 1 << 13;
const PERM_IPC_LISTEN:        u64 = 1 << 14;
```

位图作为**粗粒度类别闸门**（快速路径）：`PERM_NETWORK_*`、`PERM_PROCESS_*`、`PERM_DEVICE_READ/WRITE`、`PERM_IPC_*` 只判定类别访问是否被允许，不编码目标范围。精确目标范围由 `PermissionPolicy` 的规则集（`fs_rules`/`device_rules`/`network_rules`/`process_rules`/`ipc_rules`）编码；例如音频只能通过 `device:read:/dev/audio` 或 `device:write:/dev/audio` 规则授权，不能通过专用 audio 位授权。访问检查 = 位图闸门 AND 规则匹配，两者必须同时通过；任何未匹配目标的规则默认拒绝。`PERM_IPC_*` 也是类别闸门，`ipc_rules` 才是 namespace/目标 ACL，不存在第二套权限语义。不得把 `fs:read:/Users/$SELF` 压缩为“可读全部 `/Users`”的单一位。

`process:spawn:self` 只允许重启自身；跨 bundle spawn 必须同时满足调用方规则、目标 bundle `spawnable: true` 与目标的 `spawn_from` allowlist。system bundle 默认 `spawnable: false`，因此低权限 app 不能通过 exec `sh`、`fpm` 等工具提权。`process:signal` 默认只允许自身进程；`same-user` 仅允许同 uid 的非特权 bundle，跨 bundle 信号还需要目标 `signal_from` allowlist。

网络默认拒绝所有连接与监听。`network:connect`/`listen` 必须包含协议、主机匹配和端口范围；未显式声明时拒绝 loopback、私网和 DNS 解析后的地址漂移。访问 loopback 或其他 bundle 的监听服务还要求目标服务的 IPC/网络 ACL 接受调用方。Unix socket、共享内存和消息队列统一归入 `ipc`：内核在端点上附带 `(uid, bundle_id)` 凭证，默认仅允许同一 bundle namespace，跨 bundle 必须由服务端 allowlist 授权。

任何覆盖受保护前缀的写规则都属于高风险权限：`fs:write:/`、`fs:write:/System`、`fs:write:/Config`、`fs:write:/Apps/system` 的判定均基于规则覆盖关系，而非文字相等。用户 app 不得获得这些规则；system bundle 需要受信任系统签名和显式 privileged 审批。

**command 级权限子集校验**：`system: true` 多命令 app 的 `commands.<name>.permissions` 是可选的**收窄**声明，install/prepare 阶段必须校验它是 bundle 整体 `permissions` 的**子集**——command 级权限只能收紧（移除某些规则或收窄目标），不能放宽或新增 bundle 整体未声明的权限。若 `commands.<name>.permissions` 包含 bundle 级未声明的权限条目，prepare 直接拒绝，错误消息列出越权 command 与越权条目。省略 `commands.<name>.permissions` 时，该 command 继承 bundle 整体 `permissions`。此规则防止单个 command 通过可选字段获得超出 bundle 整体授权范围的能力。

### 检查点

| syscall | 检查权限 |
|---------|----------|
| `open("/System/...")` | `PERM_FS_READ_SYSTEM` |
| `open("/Users/...")` | `PERM_FS_READ_USERS` / `PERM_FS_WRITE_USERS` |
| `write(终端)` | `PERM_DISPLAY` |
| `read(键盘)` | `PERM_INPUT_KEYBOARD` |
| `socket/connect` | `PERM_NETWORK_CONNECT` |
| `fork/exec` | `PERM_PROCESS_SPAWN` + 目标 bundle spawn ACL |
| `kill` | `PERM_PROCESS_SIGNAL` + 目标进程 signal ACL |
| IPC connect/listen | 对应 `ipc` namespace ACL |

传统程序（`bundle_id = None`）默认使用 `TRADITIONAL_BASELINE_POLICY`：包含 `PERM_FS_READ_SYSTEM | PERM_PROCESS_SPAWN`，并显式带有 `process_rules` 的 `spawn:legacy` 规则，允许启动其他传统程序；该规则不允许目标为 bundle，bundle 目标仍必须满足目标 bundle 的 `spawnable`/`spawn_from` ACL。这样位图闸门 AND 规则匹配对传统程序同样成立，同时不会让传统程序通过空规则集失去 fork/exec 能力。传统程序策略**非全 root**。仅以下例外拥有全权限：
- **PID 1（init）**：系统启动时唯一裸机程序，无需注册表即可运行
- **显式标记的系统程序**：`/Apps/system/` 中标记为 `privileged: true` 的程序

**过渡路线**：
1. 第一阶段：传统程序基线权限 + init 全权限
2. 第二阶段：逐步将系统工具迁移为 system bundle（显式声明权限）
3. 第三阶段：消除所有传统程序例外

`default_user` 不是权限授予字段：它仅可用于镜像预装 bundle 的首次登录展示或 autostart 建议，必须解析为已存在 uid，不能让 bundle 跨用户安装或访问文件。

### TCB 边界与签名验证位置

Forma 的可信计算基（TCB）在引入内核态 Ed25519 验签后明确分层：

| 层 | 职责 | 信任边界 |
|----|------|----------|
| **内核态**（`sys_bundle_install_prepare`） | Ed25519 package 签名验证、信任根查询、key epoch 单调性、撤销快照查询、manifest 规范化哈希、文件树哈希、依赖解析、权限策略编译、实例 ID 分配 | 不可绕过——用户态无权跳过 |
| **bootloader** | `boot.state` 唯一写者、A/B 槽位选择、启动尝试次数递减 | 不可绕过——用户态无权直接写 |
| **用户态 `libfpm_core`** | manifest schema 解析、receipt 校验、`BundleRegistry` 读锁快照、`BundleResolver` active 名称定位、事务 journal 编排 | 退化为纯解析/编排库，不持有签名验证信任 |
| **用户态 `fpm` CLI** | pkg/system 域的命令编排、源索引管理、UX | 被 `libfpm_core` 调用；自身不验签 |
| **用户态 `sysmgr`** | service 域进程生命周期、`sysmgr.state` 持久化 | 只读 registry receipt，不验签、不写 registry/trust/boot.state |

**关键不变量**：

1. **签名验证在内核态执行**——`sys_bundle_install_prepare` 在写锁临界区内完成 Ed25519 验签。被攻陷的 `fpm` 进程无法让未签名或已撤销的 bundle 进入注册表，因为 commit 必须经过 prepare。**锁内不做文件系统 I/O**：trust 公钥与撤销快照以**内存快照**形式持有（boot 阶段与策略更新时载入），prepare 只读内存；registry 持久化在**释放写锁之后**两阶段完成。详见 [fpm-registry.md](fpm-registry.md) "签名验证位置"。
2. **bootloader 是 `boot.state` 唯一写者**——被攻陷的 `fpm`/init 无法直接写 `boot.state`；A/B 提交必须经 bootloader 受认证请求。
3. **三域进程隔离**——pkg（短生命周期 `fpm` 子命令）、system（短生命周期 `fpm system` 子命令）、service（常驻 `sysmgr`）是独立进程、独立故障域。任一域崩溃不拖垮其他域的持久化状态。详见 [fpm-services.md](fpm-services.md)。
4. **`libfpm_core` 不再是 TCB 的一部分**——它退化为共享 Rust crate，提供不可变原语（schema 解析、receipt 校验、`BundleRegistry` 读锁快照、`BundleResolver`），但不执行签名验证。攻陷 `libfpm_core` 的最坏后果是拒绝服务（构造失败事务、写入损坏 journal），不是信任逃逸。

**方案对比与选型（C1）**：

| 方案 | 防"用户态 fpm 绕过验签" | TCB / 成本 | 前置条件 |
|------|------------------------|-----------|----------|
| **A 内核验签（选定）** | 是（prepare 是注册表写入必经入口） | 内核引入 Ed25519（~10KB）+ FS/锁/密码学须早期就绪 | `RwLock` 实现、SMP 验证、启动早期可读 trust |
| B 独立 `fpm-trustd` | 否（与 `fpm` 同 uid、同故障域） | 不扩内核 TCB | 无 |

选 A 的理由：B 与 `fpm` 同 uid 同故障域，攻陷该 uid 即可伪造 trustd 的验签回答，内核无法验证回答真伪；A 消除了"验证结果是否真实"的信任传递。Ed25519 稳定成熟、体积小；签名 key epoch 与撤销策略层仍由用户态受控接口独立更新，不因内核密码学固化而失去轮换能力。

**选 A 的硬前置条件（必须同时满足，否则不得启用内核验签）**：

1. **并发修正（见 [fpm-registry.md](fpm-registry.md)）**：registry 写锁临界区内**只**做内存变更与 `dep_count` 原子调整；`registry.db` 持久化（tmp→fsync→rename→fsync_parent）必须在**释放写锁之后**执行（两阶段提交）。严禁在持锁时做 FS I/O / fsync——违反 `CONCURRENCY.md` 的"持锁不睡眠、不跑未知代码"与锁序。
2. **原语到位**：内核 `RwLock` 需实现并通过验证；SMP 需通过 `-smp N` 验证（当前仅 build-verified）。
3. **启动早期可达**：`/Config/fpm/trust/` 必须在 `sys_bundle_install_prepare` 可用前就绪（init 之后、首次安装之前）。
4. **验签不越权**：内核只做"验证原语"（trust/epoch/撤销查询 + Ed25519 + 哈希）；epoch 推进、撤销刷新、信任根轮换仍是用户态策略层，结果落盘后内核下一轮 prepare 才可见。

若上述任一前置不满足，应**降级为方案 B′**（用户态早期 verifier + 内核只做 registry/凭证原子性），并显式记录 TCB 变化。

**关于 `fpm/fpm-core` 与验签位置**：`fpm` 是 FormaOS 的**系统管理工具**（运行于设备），`fpm-core` 即本文所称的 `libfpm_core` 共享 crate，由 `fpm`/`sysmgr` 链接；`fpm-publisher` 是**发布期**工具（在构建机上生成签名 package、索引、`generation`/`closure`），不属于设备 TCB。目标态下，package 验签由内核 `sys_bundle_install_prepare` 完成，`libfpm_core` 只做解析/编排。**当前过渡期**内核尚无该 syscall，因此设备端 `fpm` 在本地安装路径上自行执行验签（`--key/--key-id`）；此验签属过渡实现，registry/验签内核化后将被 `sys_bundle_install_prepare` 取代，不与"`libfpm_core` 不持有签名验证信任"的**目标态**冲突。

### dynlinker 系统库验证与信任根合并

dynlinker（用户态动态链接器）在启动早期验证 `/State/cache/dynlinker.generation` 与 `dynlinker.closure` 的 Ed25519 签名，据此校验 `/System/lib/*.so` 的发布闭包完整性（socache digest 校验）。该验证**消费同一棵 fpm 信任根树**，不维护第二套信任根：

- **单一信任根**：dynlinker 与 fpm 共用 `/Config/fpm/trust/` 中的 root；不再在 dynlinker 二进制内硬编码任何验签公钥（**目标态**：删除旧实现的 `TRUSTED_PUBLIC_KEY` 常量；当前 `userspace/libs/dynlinker/src/generation.rs` 仍保留该常量）。镜像构建期注入初始 trust，fpm 的 `trust rotate`/`trust revoke` 同一流程覆盖 dynlinker。
- **独立 runtime signing key**：信任根树中派生**两把**签名 key，职责分离、可独立轮换：
  - **package signing key**——签发 `.fap`/`.frp` package，由 `sys_bundle_install_prepare` 内核态验签。
  - **runtime signing key**——签发 `dynlinker.generation`/`dynlinker.closure`（系统库发布闭包），由 dynlinker 启动时验签。
  - 两把 key 均派生自同一 root、受同一撤销列表与 epoch 单调性约束，但 key ID 与 epoch 独立——系统库可单独轮换而不牵动普通包验证，反之亦然。
- **dynlinker 作为信任根消费方**：它在 TCB 中是**只读消费方**，不持有写 trust/boot.state 的能力，也不参与包验签；其职责限定为"读 trust 配置 → 验 generation/closure → 据此授权系统库加载"。被攻陷的 dynlinker 最坏后果是拒绝加载系统库（DoS），不能让未授权库进入进程地址空间，因为 socache digest 必须被 signed generation 覆盖才生效。
- **发布工具职责**：`generation`/`closure` 文件由 fpm 发布工具（`fpm-publisher`）用 runtime signing key 签发；其内容（IMAGE digest 列表、SHARED digest、TARGET/ABI/PAGESIZE）在签发时冻结，运行时只验签不重算。
- **离线语义**：dynlinker 启动时读到的 trust 即当时 `/Config/fpm/trust/` 快照；离线设备无法获知最新撤销状态，这与 fpm 离线安装的妥协一致（见 [fpm-cli.md](fpm-cli.md) "源管理"离线段落）。超过 `max_stale` 或 key 本地已撤销时，dynlinker 拒绝该 generation 并回退逐库 ELF 直接加载的 untrusted 路径（不安装 packed 共享页）。

**为什么不保留第二套信任根**：dynlinker 验证的系统库与 fpm 验证的 bundle 同属"Forma 发布方对系统内容的授权"，签名主体相同；两套根意味着双倍轮换/撤销/审计账，且任一漏更新即信任裂缝。统一到一棵根后，轮换/撤销/审计单一来源，dynlinker 与 fpm 在同一 epoch 下自动一致。

### 权限 schema 版本化

manifest 中的 `permission_schema: u16` 字段声明本 bundle 编译其权限声明所依据的权限模型版本。**该字段仅适用于 `type: "app"`**——`runtime` 不声明权限，也不含此字段。它解决的问题是：权限位图含义、规则集结构、`$SELF`/`$RESOURCE` 占位符语义和高风险权限清单都可能随系统演进而调整；若没有版本号，内核无法判断一份旧 manifest 的权限字符串应按哪一代规则解析。

- `permission_schema` 由内核导出的 `KERNEL_PERMISSION_SCHEMA` 常量定义（见 [fpm-format.md](fpm-format.md)——manifest 字段表中该常量名与此处统一）；manifest 编译期把该常量写入 `permission_schema` 字段，运行时不可改写。
- app bundle install/commit 时校验 `manifest.permission_schema <= KERNEL_PERMISSION_SCHEMA`；高于当前 schema 的 bundle 拒绝安装，提示"需要更新的系统"。
- 内核保留每代 schema 的解析器；当 `permission_schema` 低于当前版本时，按其声明代次的规则解析权限字符串，再映射到当前 `PermissionPolicy` 结构。若某代 schema 已被显式废弃（在 `kernel_abi_min_compat` 等价机制下声明不兼容），则拒绝安装。
- `permission_schema` 与 `min_kernel_abi` 是两道独立闸门：ABI 闸门约束系统调用接口，权限 schema 闸门约束权限声明语义；两者都必须满足。
- 该字段缺失时视为 schema 版本 0（初始基线模型），仅用于兼容最早期的预装 bundle；新发布的 bundle 必须显式声明。

---



