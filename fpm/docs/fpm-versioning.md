# FPM 版本与依赖

## 八、版本管理

### 版本号格式

所有 bundle 使用语义版本号 `MAJOR.MINOR.PATCH`（如 `1.0.0`）：

| 版本位 | 含义 | 何时递增 |
|--------|------|----------|
| MAJOR | 不兼容的 API/ABI 变更 | 破坏向后兼容时 |
| MINOR | 向下兼容的功能新增 | 添加新功能时 |
| PATCH | 向下兼容的 bug 修复 | 修 bug 时 |

### 版本范围声明

依赖声明格式 `name:version_range`，支持以下范围表达式：

| 表达式 | 含义 | 示例 |
|--------|------|------|
| `>=1.0` | 同 MAJOR 的最低版本要求；运行库依赖自动补上 `<2.0` 上界 | `dotnet:>=8.0` → 接受 8.0.0、8.1.0，不接受 9.0.0 |
| `^1.0` | 兼容性锁定（MAJOR 锁定） | `libstd:^1.0` → 接受 1.0.0~1.x.x，不接受 2.0.0 |
| `=1.0.0` | 精确版本 | `python:=3.12.0` → 只接受 3.12.0 |
| `>=1.0,<2.0` | 显式组合范围（同时满足） | `libstd:>=1.0,<2.0` → 接受 1.x，不接受 2.0 |
| `1.0` | 缩写，等价于 `^1.0`（MAJOR 锁定，非开放） | `libstd:1.0` → 接受 1.0.0~1.x.x |

> **注**：MAJOR 自动上界（`>=1.0` 补 `<2.0`）已在 `fpm-core::version_satisfies` / `select_package` 实现；设备端 `BundleResolver` 复用同一语义。

**解析规则**：安装时检查依赖是否满足范围，不满足时报错并列出可用版本。对于 runtime 和 system library，任何未显式写出更高 MAJOR 上界的范围都自动限制在声明版本的同一 MAJOR 内；需要跨 MAJOR 共存必须显式写出组合范围。默认表达式 `1.0` 等价于 `^1.0`，不会隐式绑定未来 MAJOR。

### BundleResolver：统一的实例与 package 解析器

FPM 中所有需要"从约束解析到一个具体实例或 package"的调用点——`fpm install <name>`、`fpm update`、`fpm run`、runtime 依赖自动绑定、init 恢复、`sys_bundle_query` 的 active 名称查询——**必须**通过同一个 `BundleResolver`，不得各自维护独立选择逻辑：

```rust
/// 唯一解析入口。约束包括版本范围、ABI、arch、system_libs、runtime 实例绑定。
/// context 提供当前 OsRelease、已安装实例索引、已验证源索引快照、调用方 uid 等。
fn resolve(
    bundle_id: &BundleId,
    constraint: &Constraint,
    context: &ResolveContext,
) -> Result<ResolvedTarget, ResolveError>;
```

`BundleResolver` 区分两类问题，二者裁决顺序不同，**绝不混用**：

**A. 已安装实例的 active 回退解析**（active 映射缺失或损坏时，从本地已安装实例中选一个）。权威来源：本节。裁决顺序：

1. **active 映射显式写入**：`sys_bundle_install_commit` 在写锁临界区内原子写入的 active 映射是唯一权威。若 active 已显式指向某一**满足当前约束**的实例，直接返回该实例——不重新选择、不比较版本。
2. **active 映射缺失**时按回退顺序在**已安装实例集合**中筛选：
   a. **ABI 门**：`min_kernel_abi`、`system_libs`、runtime 实例绑定均满足当前系统（`kernel_abi >= min_kernel_abi >= kernel_abi_min_compat`、system_lib 版本范围匹配）。不满足的实例直接剔除，不进入后续比较。
   b. **版本号最高**者优先。
   c. 版本号相同时，**实例 ID 最小**者（实例 ID 单调递增、不复用，最小者即最早创建、最接近 system）。
   d. MAJOR **不会被隐式跨越**：若约束未显式写出更高 MAJOR 上界，只在声明版本同一 MAJOR 内筛选。

精确绑定的实例 ID 写入 receipt 后，后续启动不重新选择。active 映射缺失或损坏时，回退解析结果在下次成功事务提交后被显式覆盖。`fpm run --instance <id>` 与 receipt 可显式锁定精确实例，绕过 active 解析。

**active 映射的适用范围**：active 映射只服务于 **app** 的名称/命令解析。**runtime 不持有 active 映射**——runtime 实例按"依赖约束 + 版本最高"解析（`BundleResolver`）。因此 GC 资格谓词中的 `active_mapping != instance.id` 对 runtime 实例**恒为真**，不会因 active 而保护 runtime。

**B. 跨源 package 选择**（`fpm install <name>`、`fpm update`、源搜索——从多个源的已验证索引中选一个 package 下载安装）。权威来源：本节 + [fpm-cli.md](fpm-cli.md)。裁决顺序为 **priority-first**，**不是**"把所有源的最高版本混在一起选全局最高"：

1. 按 **source priority 升序**（数值小者优先）逐源扫描已验证索引；同一 `bundle_id` 的候选 package。
2. 在**首个**含满足约束（arch/ABI/版本范围/system_libs/runtime）候选的源内，取该源中**版本最高**者；同版本同源时按源 key epoch 与 package 哈希稳定排序。
3. 只有当前一源无满足约束候选时，才前进到下一优先级源；**禁止**跨源拼凑不同 package。
4. 本地路径 package（`fpm install <path>`）绕过源选择，但仍过完整本地信任链与约束校验。
5. **安全更新例外（显式、可审计）**：priority-first 会把用户钉在高优先源的旧版本上（官方源有 1.0 满足约束时，社区源的 1.5 安全修复永不被选）。为此定义一条**受控例外**：仅当（a）用户显式传入 `--security-updates`（或源策略显式开启），且（b）低优先源的签名索引把该候选标记为安全修复（`channel: "security"` 或 `advisory.severity >= high` 且绑定 CVE），且（c）更高优先源没有"满足约束且版本不低于该修复"的候选时，`BundleResolver` 才**可以**选择该修复候选。选择结果必须写入 `audit.log` 与 `history`。默认关闭，**绝不静默跨源拼凑**。

priority-first 的动机：源 priority 表达信任梯度（官方源优先于社区源），跨源混选最高版本会破坏信任边界的可预测性，并使"哪个源提供了运行中的 bundle"难以审计。

MAJOR **不会被隐式跨越**，精确绑定的实例 ID 写入 receipt 后，后续启动不重新选择。`BundleResolver` 的判定对调用方不可绕过：任何尝试直接扫描目录或拼凑多源 package 的路径都视为非权威。

### 内核 ABI 版本

内核导出的系统调用接口有独立的 ABI 版本号，单调递增整数：

```rust
// 内核声明
pub const KERNEL_ABI_VERSION: u16 = 1;
```

`KERNEL_ABI_VERSION` 是内核 ABI 的**唯一权威来源**，只在内核构建时确定，并被运行中的内核在启动期直接导出。`/Config/os-release` 中冗余记录的 `kernel_abi` 字段仅供离线工具（如 `fpm check-update` 不启动内核时读取）使用，不作为运行时校验依据。bootloader 在选择槽位前必须校验 `os-release.kernel_abi` 与即将启动槽位内核一致；不一致视为该槽位损坏并回退 previous。

- 共享库在 manifest 中声明 `min_kernel_abi` 字段（语义："本 bundle 至少需要的内核 ABI 版本"）
- 内核升级时如果 ABI 变更，递增 `KERNEL_ABI_VERSION`，并在 `kernel_abi_min_compat` 声明本版本仍向后兼容的最低 ABI
- 加载/启动 bundle 时双向校验：`kernel_abi >= min_kernel_abi`（当前内核不比需求旧）**AND** `min_kernel_abi >= kernel_abi_min_compat`（bundle 没有索要一个连当前内核都不再支持的过旧 ABI）
- 任一不等式不满足时拒绝加载，并给出明确错误："bundle 要求 kernel ABI ≥ N（且 ≥ min_compat=M），当前 kernel_abi=K，kernel_abi_min_compat=L"

**为什么 FPM 管 kernel ABI**：ABI 检查有两层，FPM 不是唯一也不是权威的那层。**exec 时**（运行时权威）：内核在让进程启动前检查目标 bundle 的 `min_kernel_abi` 是否落在 `kernel_abi` 与 `kernel_abi_min_compat` 之间，不满足即拒绝 exec。**install 时**（早期失败）：FPM 装包前用 `min_kernel_abi` 对 `OsRelease.kernel_abi` 做预检，省得用户装完才发现跑不了。存在这层契约是因为 FormaOS 发的是**预编译 bundle**，不像源码发行版可以重新编译——bundle 二进制按某一版 syscall 接口编译，内核 ABI 一改 bundle 不会自动跟改，没有显式版本号就只会在运行时神秘崩溃（ENOSYS/SIGSYS）且无法诊断。`min_kernel_abi` 让系统能给出明确错误"bundle 需要 kernel ABI N，你的是 M"。这与 macOS 的 `macos_deployment_target`、Android 的 `minSdkVersion`、glibc 符号版本化同属预编译二进制的 ABI 契约；`kernel_abi_min_compat` 提供向后兼容窗口。FPM 只读内核导出的一个整数常量，不接触内核实现——边界源于"管理预编译二进制与内核的 ABI 契约"，不是越界管内核内部。

### 系统版本追踪

`/Config/os-release` 持久化系统层级版本信息：

```rust
pub struct OsRelease {
    pub os_name: String,           // "FormaOS"
    pub version_id: String,        // "1.1.0"（OS 发行版本）
    pub kernel_abi: u16,           // 内核 ABI 版本（单调递增，只增不减）
    pub kernel_abi_min_compat: u16,// 当前内核向后兼容的最低 ABI 版本（用于校验旧 bundle）
    pub libos_version: String,     // "1.1.0"
    pub system_lib_versions: BTreeMap<String, String>, // libos/libstd 等系统自举库版本
    pub system_lib_abis: BTreeMap<String, u16>,        // 对应库独立导出的 ABI 版本（单调递增）；字符串形式 system_libs 不约束此维度
}
```

**ABI 兼容性规则**：
- `kernel_abi` 单调递增；每次破坏性变更递增，并在 `kernel_abi_min_compat` 中声明本版本仍支持的最低 ABI
- bundle 加载校验：`bundle.min_kernel_abi <= kernel_abi` 且 `bundle.min_kernel_abi >= kernel_abi_min_compat`；`dependencies.system_libs` 中每个版本范围也必须匹配 `system_lib_versions`
- `system_libs` 的 ABI 维度：字符串形式（`"libstd:>=1.0,<2.0"`）不约束该库的独立 ABI；对象形式（`{"libstd": {"version": ">=2.0,<3.0", "abi": 4}}`）显式声明时，必须 `system_lib_abis["libstd"] >= abi` 且不跨越该库声明的兼容下界。两种形式可混用，解析器统一产出 `(version_range, Option<abi>)` 约束
- 仅当 `min_kernel_abi < kernel_abi_min_compat` 时拒绝加载，提示"bundle 过旧，需升级或更换新版本"
- 降级安装旧 bundle 时，按同规则判断，避免运行在新内核不存在的 syscall 上

### 版本比较

```rust
fn compare_versions(a: &str, b: &str) -> Ordering {
    // "1.2.3" → [1, 2, 3]，逐字段比较
}

fn version_satisfies(version: &str, range: &str) -> bool {
    // 检查 version 是否满足 range 表达式
    // >=1.0:  compare(version, "1.0") >= Equal
    // ^1.0:   compare(version, "1.0") >= Equal && version.major == 1
    // 1.0:    等价 ^1.0（caret 语义）
    // =1.0.0: compare(version, "1.0.0") == Equal
    // 组合范围: 全部子表达式均满足（AND 语义）
}
```

### 升级版本检查

`fpm check-update` 逻辑：
1. 读取所有已安装 bundle 的版本号
2. 搜索源（本地 + 远程），获取每个 bundle 的最新可用版本
3. 对比版本号，标记可升级的 bundle
4. 检查内核 ABI 兼容性：新版本声明的 `min_kernel_abi` 是否 ≤ 当前 `KERNEL_ABI_VERSION`

---

