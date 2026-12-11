# 可摘除性与故障隔离原则

状态：2026-11-19 定稿。本文是模块边界之外的**第二层约束**：
`MODULE-TREE.md` 规定"功能只有一个 owner"，本文规定"owner 崩溃或被摘除时，
系统其余部分必须继续运行"。

**最终目标不是"能删"，而是稳定性：任何一个子项崩溃，不会导致整体大崩溃。**

## 0. 一句话

**移除、崩溃或重启任意一个子项，只改变它自己的能力；其他子项的启动、核心用例和错误语义不变。**

"影响"的判定只有三条：

1. 其他子项还能启动/继续运行；
2. 其他子项的核心用例仍通过；
3. 调用被移除/崩溃子项的入口返回**已声明**的错误（ENOSYS/ENODEV/超时），而不是 panic、挂起或静默错误。

## 1. 五条规则

1. **缺失语义必须显式声明，且不能是第二份实现**
   每个子项在本文矩阵里写明"不存在时"的行为：返回 `ENOSYS/ENODEV`、整棵子树一起移除，
   或降级到**同一个 owner 的另一个传输**（同一份实现换链路）。
   **禁止**用另一套代码"兜底"同一个功能——那不是可摘除性，是双实现。
   禁止：未声明依赖、无限重试、启动挂死、panic 扩散。

2. **启动不得强依赖可选组件**
   可选服务必须能 `enabled false`；依赖门（`after`）必须有超时且 fail-open。
   任何可选组件的缺失都不能阻止基础链路（内核 → init → sysmgr → tty/shell）。

3. **能力丧失 ≠ 系统损坏，也 ≠ 换一套实现**
   移除 `fpmd` = 包管理入口返回 `ENOSYS`，**不是**回退到内核里的第二套包管理器；
   移除 `netstack` = 没有网络；移除 `console` = 没有图形控制台（tty 仍运行，但不再渲染）。
   这些都不允许影响 `hello`、shell、登录、已有文件的读写。

4. **内核只保留 boot/exec 必需机制**
   可选策略与业务留在服务里。删除一个服务，不得要求同时删除内核机制；
   反过来，内核不得把"服务必须存在"作为启动条件。
   内核可以保留**只读快照/解码/查找**（exec 需要），但不得保留同一功能的第二套写实现。

5. **单一 owner + 单一实现 + 单一出口**
   一个功能只有一个公开入口（syscall/port/设备节点），也只有一个实现。
   替代实现走同一 trait/ABI，不能并存；禁止通过全局可变状态隐式耦合（双写者、共享表）。
   依赖方向：**子依赖父的契约**（trait/ABI/端口），**父不得依赖具体子实现**。
   父 = owner/接口，子 = 实现；移除子时父仍存在并返回 `ENOSYS`。
   父直接引用具体子类型（例如 VFS 枚举里写死某个 FS、内核直接引用某个驱动）就是
   父依赖子，属于违规。

6. **崩溃隔离是硬指标**
   非核心组件崩溃 = 能力丧失，不是系统崩溃：
   - 崩溃的 peer 不能永久阻塞调用方（所有跨组件等待必须有界）；
   - 服务崩溃由 `sysmgr`/`init` 检测并重启，状态必须可恢复（落盘或可重建）；
   - 内核不得因用户态输入（manifest、网络包、文件内容、设备数据）而 panic；
   - 高风险解析（包、文件系统、网络、设备）优先放在用户态；ring-0 只保留机制。

## 2. 树形摘除规则

移除以**子树**为单位：

- 移除父节点 → 其声明的子节点一起移除，这是允许的（例如 `tty` 子树包含 `login`）；
- 移除**叶子** → 不得影响父节点、兄弟节点或无关子树；
- 不允许"删 A 必须同时删 B"的隐式配对。

### 2.1 核心必需组件（不适用可摘除性）

可摘除性只约束**可选**子项。以下组件是系统定义的一部分，移除它们等于换一个系统，
因此不提供 disabled 变体，也不要求"缺失语义"：

- 内核、`init`（PID 1）、`sysmgr`（服务编排）
- `devmgr`（设备接线：没有它驱动/设备无法接入）
- `tty`（终端链路：没有它交互入口不存在）

对 mandatory 组件的要求不是"可摘除"，而是**最小、单一实现、无隐式耦合**：
它们不能把可选组件的存在当作自己的启动条件。

## 3. 缺失矩阵（权威）

| 子项 | 类型 | 缺失时行为 | 对其他子项的影响 | 验证 |
|---|---|---|---|---|
| `fpmd` | 服务（叶子） | 包管理入口返回 `ENOSYS`；boot/exec 只读预烘焙 registry 快照 | 无；devmgr/tty/netstack/init 不受影响 | `fpmd enabled false` → `hello` 通过；包管理按设计不可用 |
| `compd` | 服务（叶子，optional） | 无图形会话：`svc:ui` 不注册，wire 客户端 connect 得到 NotFound；tty/shell 不受影响 | 无；不引入第二套合成实现 | `compd enabled false` → `hello` 通过；wire 客户端按设计不可用 |
| `desktop` | 服务（叶子，optional，仅 BootTarget GUI） | 无桌面会话宿主：GUI 目标没有命令入口（无 shell/pty 可言），应用只能由用例/其他客户端直连 `svc:ui` 启动；tty 目标本来不启动它，不受影响 | 无；不引入第二套终端/渲染实现（文本渲染是 desktop 自己的位图字体，不走 fbconsole） | `target gui` 下 `workbench` PASS；缺失时 `workbench` 按设计失败，tty 用例仍绿 |
| `dockd` | 服务（叶子，optional，仅 BootTarget GUI） | 无 ObjectUI dock：桌面由 desktop 自绘 dock 接管底部 panel；objectui 后端不进镜像 | 无；dock 只是 desktop 的替代渲染，不引入第二套合成 | `target gui` 下 `dockdemo` PASS；`dockd enabled false` 时 `workbench`/`winshell` 仍绿 |
| `workbench` | 服务（叶子，optional，仅 BootTarget GUI） | 无图形 shell：桌面无主窗口，`terminal` 仍可从 console 直接运行 | 无；GUI 壳只是既有 wire 窗口的消费者 | `target gui` 下 `workbench` 用例 PASS；`workbench enabled false` 时 `dockdemo` 仍绿 |
| `devmgr` | 核心必需（子树） | 不适用：移除等于换系统（设备无法接线） | 系统定义的一部分 | 不做 disabled 用例 |
| `usbdrv` | 服务（叶子，optional） | USB HID 输入不可用（键盘/鼠标） | 无；串口输入仍可用 | 待补：usbdrv disabled 变体 |
| `netstack` | 服务（叶子，optional） | socket 返回 `ENOSYS`/无网络 | 无 | 待补：netstack disabled 变体 |
| `netdrv` | 服务（叶子，optional） | 无 NIC：驱动不注册设备，net0-* 环不出现，netstack 保持等待 | 无；hello/shell/fpmd 不受影响 | `netdrv` 在无 virtio-net 的机器上只记录 absent |
| `console` | 服务（tty 子节点，optional） | tty 不渲染控制台（pty/行规程仍运行） | 无；不引入第二份渲染实现 | 现有启动日志可确认 absent |
| `tty` | 核心必需（子树，含 login） | 不适用：移除等于换系统（无交互入口） | 系统定义的一部分 | 不做 disabled 用例 |
| `login` | 服务（tty 子节点，optional） | 无登录会话；已有 shell/服务不受影响 | 无 | 待补 |
| `kmod`（ahci/xhci/nvme/virtio_*） | 内核模块（叶子） | 对应设备不可用 | 其他设备与内核服务不受影响 | `kmod_manifest` 可单独禁用 |
| 挂载表项（`/dev` `/sys` `/proc` 等） | 内核加速器 | 回退根挂载（Redox）；对应视图不可用 | 其他路径不受影响 | 现有 `vfs_mount` 最长前缀 + 根兜底 |

> "待补"表示缺口；补法不是改代码，而是按第 4 节的流程补一个 disabled 变体用例。

## 3.3 崩溃矩阵（稳定性）

| 崩溃项 | 期望行为 | 现状 |
|---|---|---|
| `fpmd` | 包管理入口返回 `ENOSYS`/超时；`hello`/shell 不受影响；sysmgr 重启它 | 已实现；`fpmd_kill` PASS |
| `console` | tty 仍运行，只是不渲染；pty/行规程不受影响 | sysmgr 重启；待补 kill 用例 |
| `netstack` | socket 返回错误；其他功能不受影响 | 已实现；`netstack_kill` PASS |
| `netdrv` | NIC 数据面停止；netstack 收不到帧；sysmgr 重启后重新建环 | 已实现；`netdrv_kill` PASS（含 netstack 重挂与 egress 恢复） |
| `usbdrv` | USB 输入丢失；串口 shell 仍可用 | 待补 kill 用例 |
| `devmgr` | `/dev`/`/sys` RPC 有界超时（10s）后返回 EIO；根 FS 与 shell 不受影响 | 有界等待已实现；待补 kill 用例 |
| `tty` | 交互终端丢失；内核串口控制台仍可输出；sysmgr 重启 | 待补 |
| `sysmgr` | init 重启 sysmgr；服务短暂暂停 | 已实现（init waitpid 兜底） |
| `init` | 不适用（PID 1 退出 = 系统终止） | mandatory |
| ring-0 `kmod` 崩溃 | **当前 = 内核 panic（违规）** | 需要用户态驱动 + IOMMU；C3/阶段 5 |
| 内核 FS/socket 解析崩溃 | **当前 = 内核 panic（违规）** | 需要 VFS/FS 服务化；长期项 |

## 3.4 故障注入用例（目标）

每个非核心服务都要有一个 kill 用例：

1. 启动到 shell；
2. `ps` 找到 pid，`kill -9 <pid>`；
3. 等待 1–2 s；
4. 跑 `hello`/`echo`：必须仍通过；
5. 调该服务的入口：必须返回声明错误或由 sysmgr 重启后恢复；
6. 全程 QEMU 不得退出、内核不得 panic。

建议用例名：`fpmd_kill`、`console_kill`、`netstack_kill`、`devmgr_kill`、`usbdrv_kill`。


## 3.1 反例（明确禁止）

- `fpmd` + 内核 `transaction/trust/integrity` 各做一套包管理（当前 C2c 的回退路径）。
- `console` 缺失时 tty 里再写一个渲染器（UCR fallback 若成为第二份实现，必须改成同一份渲染库或直接不渲染）。
- `/dev` 同时有内核驱动路径和 devmgr 服务路径，各自实现 open/read/write。
- 诊断日志同时有 `diag`、`serial_line`、`dmesg`、`klog` 多条并行通道。

判定：这两个实现是否会在不同输入下产生不同语义？如果是，就是"各司其职"，必须删掉一个。

## 3.2 当前已知违规（必须在 C3 删除）

`SYS_BUNDLE_QUERY/LIST/PREPARE/COMMIT` 目前保留"fpmd 优先，内核引擎回退"。
这是为了在引擎抽取期间保持绿色，**不是目标架构**。C3 必须：

1. 删除内核 `transaction.rs` / `trust.rs` / `integrity.rs` 的写路径与回退；
2. 内核只留 `exec_gate` + 只读快照解码；
3. `fpmd` 缺失时包管理入口统一 `ENOSYS`；
4. 预烘焙 `/Config/fpm/registry.db`，让 boot 不依赖内核包管理。


## 4. 验证流程（每个子项都要做）

1. 构建变体：**只对 optional 子项**把该子项从启动表移除（服务用 `enabled false`；kmod 用 manifest 禁用；挂载项从 `MOUNTS` 去掉）。mandatory 组件不做此测试。
2. 跑基础用例：`hello`、`shell`（或 `shfeat`）。
3. 跑无关子项用例：至少一个与它无关的服务/驱动用例。
4. 调它的入口：确认返回声明的错误，而不是 panic/挂起。
5. 恢复默认配置，确保默认镜像仍然全绿。

CI 规则 **R9**：`service.conf` 里的每个服务必须在本文矩阵里出现；新增服务不写"缺失语义"会直接构建失败。

## 5. 对 FPM C3 的硬约束

C3 要删除内核包管理引擎，必须同时满足：

1. **boot 不依赖 fpmd**：`/Config/fpm/registry.db` 在镜像构建期预烘焙，
   或保留一个明确标记的 boot-only 引导安装器；`init` 的 `install_system_index`
   不能是注册表的唯一来源。
2. **内核只保留只读快照**：`exec_gate` 读预烘焙/落盘的注册表做策略判断，
   不含解析、验签、事务、reaper 等可摘除逻辑。
3. **fpmd 缺失 = 包管理不可用**：所有 `SYS_BUNDLE_*` 返回 `ENOSYS`；
   boot/login/shell 与已安装 bundle 的执行必须照常。

这三条把"删除内核注册表"从"让 fpmd 变成必需依赖"变成"删除一个可选能力"，
从而满足本文原则。

## 6. 与现有文档的关系

- `MODULE-TREE.md`：功能归属树（谁拥有什么）。
- 本文：摘除规则（owner 能否被单独拿掉）。
- `fpm-migration.md`：FPM 的具体迁移阶段，受本文第 5 节约束。
