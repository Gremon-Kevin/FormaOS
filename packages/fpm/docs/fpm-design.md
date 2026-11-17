# FormaOS FPM 设计总览


> 目标：为 FormaOS 设计一套基于 bundle 的应用管理框架（**Forma Package Manager**，简称 **FPM**，CLI 命令 `fpm`），将操作系统从"能跑 shell 的裸机"转变为"能安装/移除应用的平台"。


> **现状说明（2026-11-17）**：本文档描述 **目标设计（target design）**。第一阶段内核设施已落地：内核 `BundleRegistry`（`/Config/fpm/registry.db`，FPMR 帧）、`sys_bundle_*`（924-932）、内核态 Ed25519 验签、文件树完整性校验、exec bundle 凭证注入与 fs 规则强制、PendingUninstall/reaper。仍为目标态的部分：完整权限模型（network/ipc/device/process/capabilities）、A/B 槽位、系统升级事务、remote 源与索引同步、sysmgr 的 manifest 服务定义。落地进度见 [fpm-implementation.md](fpm-implementation.md)。

## 文档索引

| 文档 | 内容 |
|------|------|
| [fpm-design.md](fpm-design.md) | 术语、总体架构、bundle 类型与过渡策略 |
| [fpm-format.md](fpm-format.md) | 目录布局、package、manifest、`.desc` 与 OTA delta 格式 |
| [fpm-containers.md](fpm-containers.md) | `.set` 通用多包集合与 `.fup` 离线系统更新集合 |
| [fpm-registry.md](fpm-registry.md) | 内核 BundleRegistry、syscall 与持久化 |
| [fpm-security.md](fpm-security.md) | 权限、凭证、IPC、审计与信任根 |
| [fpm-lifecycle.md](fpm-lifecycle.md) | 安装、移除、普通更新、runtime 与依赖解析 |
| [fpm-cli.md](fpm-cli.md) | `fpm` 命令、init、源管理、`fpm refresh` 与 PATH |
| [fpm-versioning.md](fpm-versioning.md) | 版本范围、ABI 与兼容性 |
| [fpm-upgrade.md](fpm-upgrade.md) | 系统升级、A/B、CoW、OTA delta 与回滚 |
| [fpm-implementation.md](fpm-implementation.md) | 分阶段实现路径与验证 |

文件名统一采用小写 kebab-case；`fpm-` 前缀表示 Forma Package Manager 设计文档。旧的 `bundle_manager_design.md` 已由本索引及上述专题文档替代。

## 跨文档引用索引

下表定义各概念的唯一权威来源。其他 FPM 文档可以举例或引用，但不得重新定义同一字段、状态或流程；出现冲突时以权威来源为准。

| 概念 | 唯一权威来源 | 约束范围 |
|------|--------------|----------|
| bundle/package/集合类型、扩展名、目录布局 | [fpm-format.md](fpm-format.md) | `app`、`runtime`、`system: true` 标志位、`.fap/.frp`、`.fsp` 载荷、`.set`、`.fup`、安装路径 |
| manifest 字段、`desc`、package 与 OTA delta 格式 | [fpm-format.md](fpm-format.md) | 字段必填性、类型、长度、签名覆盖范围和归档结构 |
| BundleRegistry、BundleEntry、注册表 syscall 与持久化 | [fpm-registry.md](fpm-registry.md) | 注册、查询、提交、注销、锁和磁盘记录 |
| 权限位图、规则、凭证、IPC、审计与信任根 | [fpm-security.md](fpm-security.md) | 权限检查、进程身份、签名验证、撤销与审计 |
| 安装、移除、普通更新、runtime 引用与依赖解析 | [fpm-lifecycle.md](fpm-lifecycle.md) | prepare/commit、journal、`dep_count`、GC 和运行中进程 |
| `fpm` 命令、init、源配置、索引刷新和 PATH | [fpm-cli.md](fpm-cli.md) | 命令语义、`sources.conf`、`fpm refresh` 和命令解析优先级 |
| 版本范围、kernel ABI、system library 兼容性 | [fpm-versioning.md](fpm-versioning.md) | 版本选择、MAJOR 规则、ABI 唯一权威与依赖约束 |
| 系统升级、A/B、CoW、OTA delta、boot/upgrade state 与回滚 | [fpm-upgrade.md](fpm-upgrade.md) | `system-update.desc`、预检、提交、重启和回滚 |
| 实现阶段、验证顺序与交付边界 | [fpm-implementation.md](fpm-implementation.md) | 开发计划，不改变上述规范定义 |

总览中的术语和架构图只提供上下文；涉及可执行规范时必须跳转到上表对应的权威文件。

---

## 附录：修订记录

### 与 Android Bundle 对比

| 方面 | Android APK | FormaOS Bundle |
|------|-------------|----------------|
| 格式 | zip 归档 | tar 归档（`.fap`/`.frp`）；`.fsp` 为升级载荷 |
| 类型 | 只有应用 | app + runtime（`system: true` 为标志位） |
| 运行库 | 系统内置 | 运行库也是 bundle，统一管理 |
| 安装 | PM 解析 APK 解压 | 暂存 → journal → 原子 rename → 注册提交（实例目录无扩展名） |
| 卸载 | PM 删文件 | 注销 + 删目录 |
| 权限 | 安装时用户确认 | manifest 声明，内核强制 |
| 签名 | APK 签名 + 证书链 | Ed25519 签名 + 本地信任根，在线同步撤销列表 |
| 数据 | 隔离 data/ 目录 | 文件系统权限限制 |

当前设计版本为 `v2.6`。风险表中的条目均已转化为正文中的约束、校验或处理流程，不再单独维护未决问题清单。

## 一、概述

### 术语与命令边界

- **bundle**：FormaOS 中已安装、可注册、可升级/回退的管理单元（app、runtime）。`system: true` 是 app 的标志位，不是独立类型。FPM 的用户-facing 术语是 package，内部生命周期对象仍称 bundle；不使用 Docker image 作为术语。
- **package**：用于分发 bundle 的文件格式（`.fap`、`.frp`）。一个 package 安装后产生或更新一个 bundle 实例。`.fsp` 是系统升级载荷，不安装为 bundle。
- **image**：包含整个系统文件树、内核和启动数据的磁盘/启动镜像，不是单个 bundle。
- **系统升级**：仍由 `fpm` 执行；`system-update.desc` 只是 `fpm` 读取的 Forma 编排描述文件，不是独立服务或注册表实体。

CLI 的规范名称是 `fpm`。文档中历史遗留的 `bundle ...` 命令均视为 `fpm ...` 的兼容别名。

### 核心理念

**所有可独立管理的用户态软件组件统一采用 bundle 生命周期模型。** 系统库（libos/libstd）、内核与磁盘镜像作为基础设施，不纳入 bundle 系统；系统升级由 `system-update.desc` 编排。bundle 类型有专属扩展名便于辨识：

| 类型 | 扩展名 | 含义 |
|------|--------|------|
| app | `.fap` | Forma App Package；`system: true` 标记不可移除的预装系统应用 |
| runtime | `.frp` | Forma Runtime Package |

`.fsp`（Forma System Package）不是 bundle 类型，而是写入非活动 A/B 槽位 `/System/` 的系统升级载荷，仅由受签名 `system-update.desc` 消费。泛指时不带类型扩展名，称"bundle 目录"。

一个 **bundle** 是自包含的目录单元，包含可执行文件、私有运行库、资源文件和 manifest（元数据 + 类型 + 权限声明）。bundle 通过 manifest 注册到内核安全子系统的 BundleRegistry，删除时一并注销。

**Registry 与文件系统的角色公理**：文件系统是 payload 存储，BundleRegistry 是 bundle 的运行时权威。目录存在于文件系统不等于 bundle 已安装——只有 BundleRegistry 中的条目才构成"已安装"状态。`fpm list` 查询注册表而非扫描目录；`sys_bundle_query` 是 identity 的唯一权威。文件系统中的孤儿目录由 init 恢复流程或 `fpm gc` 处理，不能自行为 bundle。

### 整体架构

```
┌──────────────────────────────────────────────────────────┐
│                       用户态                              │
│                                                          │
│  init (PID 1, 裸机)                                      │
│    ├── 加载 registry.db → 恢复注册表                      │
│    ├── 读取 /Config/manifests/system.jsonl → 注册 system: true app │
│    ├── 启动 autostart 项                                  │
│    └── 进入 wait() 主循环                                 │
│                                                          │
│  sh (system: true app)  fpm (Forma Package Manager)       │
│    ├── exec 查注册表        ├── install / remove         │
│    └── 按名称启动应用       ├── list / info / search      │
│                              ├── upgrade / check-update   │
│                              └── sources 管理              │
│                                                          │
│  ┌──────────────────────────────────────────────────────┐ │
│  │          内核安全子系统 (Security Subsystem)           │ │
│  │  ┌────────────────────────────────────────────────┐  │ │
│  │  │          BundleRegistry (权威索引)              │  │ │
│  │  │  install_prepare / install_commit / remove / query / list │  │ │
│  │  │  sys_bundle_verify                             │  │ │
│  │  └────────────────────────────────────────────────┘  │ │
│  │  ┌────────────────────────────────────────────────┐  │ │
│  │  │  权限强制 / dep_count 原子临界区 / reaper       │  │ │
│  │  │  cwd 沙箱 / bundle_flags 状态机                │  │ │
│  │  └────────────────────────────────────────────────┘  │ │
│  └──────────────────────────────────────────────────────┘ │
│                          │                                │
│                    ┌─────┴─────┐                         │
│                    │ 权限检查   │                         │
│                    │ (open/fork)│                         │
│                    └───────────┘                         │
└──────────────────────────────────────────────────────────┘
```

### 三层管理模型

| 层次 | 内容 | 管理方式 |
|------|------|----------|
| 第一层：系统运行库 | libos.so, libstd.so | 镜像构建工具注入裸文件，不纳入 bundle 系统 |
| 第二层：系统应用 bundle | sh, uutils 等（`type: "app", system: true`） | 镜像构建工具注入，init 启动时批量注册，**不可移除** |
| 第三层：用户 bundle | 应用（`app`）+ 运行库（`runtime`） | `fpm install/remove`，可安装/移除 |

**例外**：init（PID 1）是唯一裸机程序，必须在注册表加载前启动。启动后负责加载 `registry.db`、从 `/Config/manifests/system.jsonl` 批量注册系统应用 bundle、启动 autostart 项。

### Bundle 类型

bundle 只有两种类型：`app` 和 `runtime`。系统命令（sh、uutils 等）是 `type: "app"` 且 `system: true` 的预装应用 bundle，不是独立类型。`.fsp` 是系统升级载荷而非 bundle。

| 类型 | 扩展名 | 安装位置 | 特点 |
|------|--------|----------|------|
| `app` | `.fap` | `/Apps/user/<bundle-id>/<version>/`（用户）或 `/Apps/system/`（预装） | 有 entry（可执行）+ 权限声明；`system: true` 标记不可移除 |
| `runtime` | `.frp` | `/Runtimes/<bundle-id>/<version>/` | 有 entry（被依赖）+ exports，无权限声明 |

**非 bundle 基础设施**：系统运行库（libos.so、libstd.so）位于 `/System/lib/`，内核镜像和磁盘镜像也是裸文件，均由镜像构建工具注入、随系统升级整体替换，不纳入 bundle 系统。这些系统库的发布完整性由 dynlinker 验证（`dynlinker.generation`/`dynlinker.closure`），其验签信任**并入 fpm 信任根树**（独立 runtime signing key，派生自同一 root），不维护第二套信任根——详见 [fpm-security.md](fpm-security.md) "dynlinker 系统库验证与信任根合并"。

**关于 runtime bundle**：
- 由应用被动发现、自动安装，不直接运行
- 无权限声明——runtime 本身不访问用户数据，由依赖它的应用控制
- 通过 `exports` 字段声明 host 路径和库路径，被依赖时传递给应用
- 多个应用可共享同一个 runtime，`dep_count` 跟踪引用计数

**关于裸文件依赖（幽灵依赖的规避）**：

公共 runtime 可能依赖特定版本的系统自举库，因此依赖分为三类：

- `dependencies.system_libs`：声明 `libos`/`libstd` 等随 OS 整体升级的系统库及版本范围，例如 `"libstd:>=1.0,<2.0"`。安装和加载时与 `/Config/os-release` 中的实际版本、ABI 进行校验；它们不进入 `dep_count`，也不能被单独卸载。
- `dependencies.runtimes`：声明可独立安装、升级或卸载的公共 runtime。commit 时解析为精确 runtime 实例 ID，并写入 receipt 和 `dep_count`。
- bundle 内 `lib/`：私有库，必须随 bundle 自包含，不参与全局依赖解析。

禁止使用含义不明确的 `dependencies.libs`。若某个 `.so` 未来需要脱离 OS 独立升级，就必须迁移为 `runtime`；在迁移完成前只能作为 `system_libs` 随系统版本一起发布。

### 与传统程序的关系（过渡）

bundle 系统不是对现有程序的替代，而是渐进式扩展：

| 方面 | 传统程序（未迁移的 `/System/bin/*`） | Bundle 应用（含 `system: true` 应用） |
|------|---------------------------|-------------|
| 注册 | 无，init 直接 exec | 通过 manifest 注册到内核 |
| 权限 | 默认基线：`PERM_FS_READ_SYSTEM \| PERM_PROCESS_SPAWN` | 按 manifest 声明，内核强制 |
| 安装 | 编译时镜像构建工具注入 | 运行时 `fpm install` |
| 移除 | 不可移除 | `fpm remove` 完整清理 |
| 入口 | 直接路径 `/System/bin/sh` | 按名称查注册表 |

**过渡策略**：第一阶段所有现有程序保持传统方式，但授予默认基线权限而非全 root。bundle 系统上线后，新应用以 bundle 形式安装。逐步将部分系统工具（如 sh、uutils）迁移为 `system: true` 应用 bundle，但行为不变。

**权限过渡路线**：
- 阶段 1：传统程序默认基线 `PERM_FS_READ_SYSTEM | PERM_PROCESS_SPAWN`，PID 1（init）保持全权限
- 阶段 2：逐步将系统工具迁移为 `system: true` 应用 bundle，显式声明所需权限
- 阶段 3：所有程序（含 init 组件）通过 bundle 权限模型管理，消除传统程序例外

### 与现有设计的关系

- **动态链接**：正交互补。bundle 内 `lib/` 可包含 `.so`，由内核动态链接器加载。
- **权限系统**：bundle 引入首个权限模型。`/Apps/system/*` 中的 `system: true` 应用 bundle 也必须按 manifest 声明权限并由内核强制；只有尚未迁移的传统程序才使用过渡期基线权限。
- **RedoxFS**：文件系统层不再构成 bundle 容量瓶颈（RedoxFS inode 动态分配，无固定上限）。`.staged/` 目录 + rename 仍是原子安装的基础，RedoxFS 支持目录 rename 原子语义。
- **源管理**：bundle 的"上游"，`bundle_id` 是跨源去重关键。纯用户态，网络就绪后可独立扩展。

---
