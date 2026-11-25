# devmgr 设备管理器 · 完善方案

> 基线：docs/modules/service-architecture.md（2026-09-11 锁定）。本文件是 devmgr 的完整设计，覆盖
> 高性能 / 稳定 / 安全 / 可移植 / 开发便利 五项要求。改动本方案前先读基线。
>
> 内核 syscall 常量统一为 `SYS_DEVMGR_*`；编号 800–811 保持不变。
>
> devmgr 前台管理 TUI/CLI（设备表、驱动、/dev 命名空间、bind/unbind/reset）见
> [`docs/design-proposals/0007-management-tui.md`](../design-proposals/0007-management-tui.md)。
> 不再提供 `devlist` 命令；设备表入口是 `devmgr` 或 `devmgr devices`。
>
> 驱动包是普通 fpm 系统包（内容为 kmod），安装/升级/验签/回滚复用系统包与
> 系统 A/B 更新，落在 `/System/drivers/kernel/`；devmgr 只负责运行态
> start/stop/restart 与设备侧 bind/unbind/reset。内核 kmod 的清单由
> `image_config.json` 生成：ahci/virtio_blk/nvme 从 ESP 引导，其他模块在挂载后
> 从 `/System` 装载；非引导模块可在运行时用 `SYS_KMOD_LOAD`/`devmgr kmod-load`
> 装入空闲 slot，空闲模块可用 `SYS_KMOD_UNLOAD`/`devmgr kmod-unload` 卸载
> （要求驱动 shutdown 且无活跃设备；卸载会释放镜像帧）。活跃驱动的 stop 仍
> 返回 `reboot required`。
>
> **2026-11-25 现状（以 `MODULE-TREE.md` D1/§2.4/V18 为准）**：设备匹配/策略由
> devmgr 唯一拥有（`bindclass` + `/State/devmgr/bindings`），但控制面不是本文 §5 的
> `devmgr_driver_register`，而是内核强制的 `SYS_UDRV_DEVICE_GRANT/CLAIM` + 受限域
> （grant/claim、一个 BDF 一个 owner）；`libdevmgr` 只承载 RingHeader/FramePool（M1）。
> §3.2 的 `/System/etc/devices.toml` 未采用，设备发现走内核枚举。§7 的“驱动以专用
> 非 root uid 运行”已落地：`service.conf` 给 netdrv 配 uid 21 / usbdrv uid 22，
> `SYS_UDRV_*` 改为能力门（`DEVICE_GRANT` → `DEVICE_CLAIM`，硬件原语只认
> claim owner；HID 类能力走 `0xFE0C`）。
>
> 驱动分层按 macOS/Windows：AHCI/NVMe/virtio-blk/xHCI/virtio-gpu 主机控制器留
> ring-0 kmod；类驱动（netdrv、usbdrv/HID）在用户态。

## 0. 设计目标映射

| 要求 | 落点 |
|---|---|
| 高性能 | 共享内存零拷贝数据面 + SPSC 无锁环形缓冲 + 帧池双/三缓冲 + 批量事件聚合 |
| 稳定 | 进程隔离（驱动崩溃不拖垮 devmgr）+ 心跳/超时检测 + 状态机拒绝非法迁移 + 故障恢复矩阵 |
| 安全 | 能力句柄（Capability）+ 帧池按设备隔离 + 控制面/数据面分离 + MMIO 最小映射 |
| 可移植 | HAL 总线抽象（PCI/Virtio/Platform）+ 统一设备描述 + 驱动不触总线细节 |
| 开发便利 | 声明式设备表 + 驱动模板脚手架 + `libdevmgr` 统一 API + 调试查询接口 |

## 1. 分层与职责（锁定不变）

```text
业务服务层   合成/混音/输入处理……（独立进程，纯业务）
   ↕ libdevmgr：共享内存零拷贝（帧池 / 环形缓冲）
驱动服务层   纯寄存器操作 + DMA + 中断上报（无任何业务逻辑）
   ↕ 控制面 IPC（驱动只与 devmgr 通信）
devmgr         设备发现 / 生命周期 / 热插拔 / 共享内存通道管理
   ↕ 服务协议
SSM         服务生命周期 / 依赖 / 故障恢复（管辖 devmgr）
   ↕
init(PID1)  引导器 + 看门狗
```

关键语义（基线已钉死）：**驱动服务重启 = 设备重置**。devmgr 拉起驱动时必须重新枚举并复位设备，
驱动进程崩溃后设备状态视为脏。

## 2. 共享内存数据通道（核心）

复用内核 **MAP_SHARED**（S0 已完成）。devmgr 负责通道的分配、句柄分发、生命周期；数据面无内核中转。

### 2.1 两种通道形态

| 形态 | 适用 | 结构 |
|---|---|---|
| **SPSC 环形缓冲** | 字节流（串口、HID 事件、音频 PCM 流） | 头 + 数据区，单生产者（驱动）/ 单消费者（业务） |
| **帧池（双/三缓冲）** | 帧级数据（显示帧、音频块） | N 个固定帧槽，驱动填帧→提交→业务消费→归还 |

### 2.2 环形缓冲头（共享内存首部，64 字节对齐）

```rust
struct RingHeader {
    magic: u32,        // 0x444D_534D 'devmgr'，通道有效性校验
    version: u32,      // 布局版本
    capacity: u32,     // 数据区槽数（2 的幂，简化取模）
    slot_size: u32,    // 单槽字节数
    producer_pos: u64, // 驱动写位置（release 语义）
    consumer_pos: u64, // 业务读位置（acquire 语义）
    seq: u64,          // 总写入序号（检测环形覆盖/损坏）
    flags: u32,        // DEVMGR_CHAN_RDONLY / DEVMGR_CHAN_BLOCKING 等
    pad: [u32; 5],      // 对齐 64 字节（数据区自偏移 64 起）
}
```

- 生产者只写 `producer_pos`，消费者只写 `consumer_pos`（SPSC 无锁前提）。
- `producer_pos` 更新用 release 屏障，`consumer_pos` 读取用 acquire 屏障（Rust `AtomicU64`）。
- 容量为 2 的幂，位置索引 = `pos & (capacity - 1)`，避免除法。

### 2.3 帧池

```rust
struct FramePoolHeader {
    magic: u32, version: u32,
    count: u32, frame_size: u32,
    write_idx: u32,        // 驱动当前可写帧（release）
    read_idx: u32,         // 业务当前可读帧（acquire）
    ready_mask: u32,       // 位图：帧是否已提交
    seq: u64,
    flags: u32, pad: [u32; 6],   // 对齐 64 字节（帧区自偏移 64 起）
}
```

- 驱动提交帧 = `ready_mask |= 1<<idx` + release + 翻转 `write_idx`。
- 业务消费 = acquire 读 `ready_mask` → 处理 → `ready_mask &= ~bit` → 归还。
- 覆盖保护：业务未归还的帧驱动不得覆盖（`ready_mask` 校验）；满判定 = mask 中 1 的个数 == count（避免位图部分占用被误判为满）。

### 2.4 通知策略（高性能关键）

| 路径 | 策略 |
|---|---|
| 低延迟高频率（音频/输入） | 纯轮询共享内存，零系统调用（业务侧 busy-poll + `sched_yield`） |
| 低频或需省电 | 驱动写后发**一次**轻量 IPC 事件（批量：若干帧聚合一次） |
| 中断 → 用户态 | 内核 irq → 写事件队列 → 唤醒驱动服务线程（事件合并，防中断风暴） |

## 3. 设备模型

### 3.1 设备节点

```rust
struct Device {
    id: DeviceId,          // (bus: u8, bus_slot: u32, instance: u32)
    class: DeviceClass,    // Input / Display / Audio / Storage / Net / Serial / Unknown
    info: DeviceInfo,      // vendor, device, rev, regions: [MmioRegion; N], irq: Option<u32>
    state: DeviceState,
    driver: Option<DriverName>,   // 已绑定驱动
    chan: Option<ChanId>,         // 共享内存通道
    last_error: Option<DeviceError>,
}
```

### 3.2 声明式设备表（开发便利）

devmgr 启动读取 `/System/etc/devices.toml`（TOML 或自定格式），声明设备↔驱动绑定与启动参数：

```toml
[[device]]
class = "Serial"
driver = "uart16550"
mmio = [{ bus = "isa", base = 0x3F8, len = 8 }]
irq = 4

[[device]]
class = "Input"
driver = "ps2kbd"
mmio = [{ bus = "isa", base = 0x60, len = 1 }]
irq = 1
```

枚举结果与设备表做并集：表中有但未枚举到 = 设备缺失（告警）；枚举到但无表项 = 未认领设备（留待探测）。

## 4. 生命周期状态机

```text
         枚举成功            探测命中驱动表          驱动服务注册成功
Unknown ────────▶ Discovered ───────────▶ Probed ─────────────▶ Bound
  ▲                    │                      │                    │
  │                    │ 探测失败              │ 绑定失败            │ 通道就绪
  │                    ▼                      ▼                    ▼
  └───────────────── Removed ◀────────────── Failed ◀─────────── Ready
        下线/移除失败/重试耗尽         复位失败/驱动拒绝           │
                                                                  │ 下线/拔出
                                                                  ▼
                                                               Stopping → Removed
```

非法迁移一律拒绝：如 `Ready → Bound`、`Removed → Ready` 直接报错并记日志（稳定）。

### 4.1 热插拔上线流程

1. 内核总线事件（PCI hotplug / Virtio 设备添加）→ devmgr 收到 `DeviceAdded(bus, slot)`
2. devmgr 枚举：读配置空间 → 构造 `DeviceInfo` → `Unknown → Discovered`
3. 查设备表 → 命中 → `Probed`
4. 发 `NeedDriver(name)` 给 SSM → SSM 拉起驱动服务（未运行时）
5. 驱动服务启动 → 调 `devmgr_driver_register()` → devmgr 绑定 → `Bound`
6. 驱动 `devmgr_device_claim()` → 映射 MMIO / 挂中断 / 建共享通道 → `devmgr_device_ready()` → `Ready`

### 4.2 热插拔下线流程

1. devmgr 收到 `DeviceRemoved(bus, slot)`（或设备无响应重试耗尽）
2. 状态 `Ready → Stopping`：通知驱动 `devmgr_device_remove()` → 驱动停止 DMA、unmap
3. devmgr 回收共享通道帧（通知业务服务 detach）→ 释放句柄
4. `Stopping → Removed`，广播 `DeviceGone(class, id)`（业务服务可响应重连）

### 4.3 驱动重启 = 设备重置（锁定语义）

```text
驱动进程崩溃
  → devmgr 心跳超时 / SSM 通知 DriverExited
  → devmgr 将该设备所有共享通道标记失效（业务侧 detach/重连）
  → 通知 SSM 重启驱动服务
  → 驱动重启 → devmgr_driver_register()
  → devmgr 重新枚举该设备并复位（reset device）→ Probed → 重新绑定 → Ready
```

## 5. 用户态 API（libdevmgr）

### 驱动侧

```rust
devmgr_driver_register(&DriverDesc) -> Result<(), DevmgrError>   // 注册驱动能力
devmgr_device_claim(&DeviceId) -> Result<DeviceHandle, DevmgrError>
devmgr_mmio_map(&DeviceHandle, region_idx) -> Result<*mut u8, DevmgrError>  // 仅允许自身设备 MMIO
devmgr_irq_attach(&DeviceHandle, handler) -> Result<(), DevmgrError>         // 中断→事件循环
devmgr_shm_create(&DeviceHandle, ChanSpec) -> Result<ChanId, DevmgrError>    // 建共享通道（帧池/环形）
devmgr_device_ready(&DeviceHandle) -> Result<(), DevmgrError>
devmgr_device_error(&DeviceHandle, DeviceError)                            // 上报设备故障
devmgr_driver_unregister()
```

### 业务侧

```rust
devmgr_shm_attach(&ChanId) -> Result<&mut ChanView, DevmgrError>   // 按能力句柄映射
devmgr_ring_push/pop / devmgr_frame_acquire / devmgr_frame_release    // 数据面（无锁，见 §2）
devmgr_device_watch(DeviceClass) -> EventStream               // 订阅上线/下线/重置事件
```

### 管理/调试侧（开发便利）

```rust
devmgr devices / devmgr（shell） -> 设备表   // 不再使用 devlist 名称
devmgr_status(&DeviceId) -> DeviceStatus // 单设备详情（通道、驱动、错误）
devmgr_reset(&DeviceId)                  // 手动复位
devmgr_bind(&DeviceId, &DriverName)      // 手动绑定（调试）
devmgr_chan_dump(&ChanId)                // 通道水位/序号/损坏标志（性能与故障排查）
```

## 6. 故障恢复矩阵（稳定）

| 故障 | 检测手段 | 恢复动作 | 业务侧影响 |
|---|---|---|---|
| 驱动进程崩溃 | devmgr 心跳超时 / SSM 通知 | SSM 重启驱动 → devmgr 重枚举复位设备 | 通道失效 → 业务 detach，驱动就绪后重连 |
| devmgr 进程崩溃 | SSM 心跳/调度统计 | SSM 重启 devmgr → 全量重新枚举 | 短暂无设备视图，业务重订阅 |
| 设备无响应 | 驱动内部超时上报 | 驱动上报 → devmgr 复位设备 → 重试 N（默认 3）→ 失败转 Removed | 数据中断，可重连 |
| 共享内存损坏 | magic / seq 校验失败 | 重建通道（新 ChanId），通知双方 | 一次性数据丢失 |
| 通道饥饿 | 生产者/消费者长期不动（水位 0） | 告警 + 可选看门狗介入 | 业务侧自检 |

恢复策略参数（每设备可配）：`restart_limit`、`reset_retries`、`watchdog_timeout`，均入设备表。

## 7. 安全模型

| 层 | 机制 |
|---|---|
| 通道访问 | `ChanId` 经 devmgr 颁发的能力句柄（Caps）换取 fd；内核 mmap 校验 fd 与设备绑定，业务无法越权 attach 别的设备通道 |
| 帧池隔离 | 每设备独立共享帧池；句柄生命周期由 devmgr 管理，设备下线即吊销 |
| 控制面 | 驱动不向业务开放控制端口（业务不能直接驱动硬件）；驱动与内核之间走能力调用（`SYS_UDRV_*`），devmgr 只写匹配策略（现行 V18 模型；“控制命令一律经 devmgr 中转”是原设计，未采用） |
| 数据面 | 共享内存只承载数据，不含控制命令；命令一律走 devmgr |
| MMIO | `SYS_UDRV_MMIO_MAP` 由内核校验调用者 = 该 BDF 的 claim owner，且映射区间 ⊆ 设备 regions（防越界访问） |
| DMA | 已接 VT-d 受限域：`DMA_ALLOC` 登记 (pid,bdf,va,iova,phys,pages)，`DMA_FREE` 先撤用户映射再撤域映射；退出时 context `P=0`（fail-closed）；独立 IOVA 设备侧待验证（V17） |
| 标识 | 已落地：netdrv `uid 21`、usbdrv `uid 22`（`service.conf`，sysmgr 在 exec 前降权）；设备能力由 devmgr 写策略、驱动 claim（name + exe basename 校验），硬件原语只认 owner |

## 8. 可移植性（HAL）

### 8.1 总线抽象

```rust
trait Bus {
    fn enumerate(&self) -> Vec<DeviceInfo>;
    fn read_cfg(&self, slot: u32, off: u32, len: u32) -> u32;
    fn write_cfg(&self, slot: u32, off: u32, len: u32, val: u32);
    fn map_mmio(&self, region: &MmioRegion) -> Result<PhysAddr, DevmgrError>;
    fn attach_irq(&self, irq: u32) -> Result<IrqHandle, DevmgrError>;
}
```

实现：`PciBus`（CF8/CFC 或 ECAM）、`VirtioBus`、`PlatformBus`（设备树/ACPI 直供）、`IsaBus`（固定端口）。
驱动只见 `DeviceInfo`，不触总线细节。

### 8.2 驱动描述（统一入口）

```rust
struct DriverDesc {
    name: &'static str,
    class: DeviceClass,
    version: u32,
    probe: fn(&DeviceInfo) -> Result<(), DevmgrError>,
    start: fn(&DeviceHandle) -> Result<(), DevmgrError>,
    stop: fn(&DeviceHandle),
    reset: fn(&DeviceHandle) -> Result<(), DevmgrError>,
}
```

驱动模板脚手架（`devmgr driver new --name xxx`）生成以上骨架 + 共享通道接线示例，开发者只需填 probe/start/stop/reset 里的寄存器与 DMA 逻辑。

## 9. 内核原语对应

| devmgr 能力 | 内核现状 | 缺口 |
|---|---|---|
| 共享内存 | MAP_SHARED（S0 完成，匿名帧共享 + 文件共享） | 无（直接复用） |
| 设备 MMIO 映射 | mmap 设备区间需能力校验 | 新增：`sys_mmap` 设备 fd 分支 + VMA 绑定校验 |
| 中断到用户态 | 内核中断处理（irq → 事件） | 新增：irqfd/事件通道（驱动服务事件循环消费） |
| 设备枚举 | 内核 AHCI/键盘等静态驱动 | v1：devmgr 经内核接口枚举 PCI/Virtio；逐步迁移现有内核驱动为用户态驱动服务 |
| 能力句柄 | 现有 fd 表 | 新增：ChanCaps 表（devmgr 颁发，内核校验） |
| 进程通信 | 现有 IPC 消息 | 无（复用） |

## 10. 里程碑

| 阶段 | 内容 | 验证 |
|---|---|---|
| M1 | `libdevmgr` 共享通道库（RingHeader/FramePool + 无锁语义）用户态独立实现 | 扩展 shmstress：双进程 SPSC 环形压测 + 帧池翻转压测，串口 PASS |
| M2 | devmgr 骨架：设备表解析 + 设备节点/状态机 + `devlist/status` | 串口：枚举现有设备（串口/键盘）并列出状态 |
| M3 | 驱动注册/绑定/心跳 + 故障恢复矩阵 + 热插拔流程 | 模拟驱动崩溃 → 自动重启重绑定；热插拔事件注入 |
| M4 | 真实驱动迁移：串口/键盘从内核态迁为用户态驱动服务（HAL 落地） | 登录链路经用户态驱动服务仍可工作 |
| M5（预留） | IOMMU 式 DMA 隔离、多设备通道审计、性能调优 | 压测数据 |

## 11. 两态驱动与边界

> 现状：部分驱动在内核态（time/ahci/串口 console/virtio_gpu），部分将迁用户态。
> devmgr 必须对两态统一管理，不能出现两套设备模型。

### 11.1 统一管理模型：DriverEntity

devmgr 只认"驱动实体"（DriverEntity），**不区分驱动运行在内核态还是用户态**：

```rust
enum DriverKind { User, Kernel }

struct DriverEntity {
    name: DriverName,
    kind: DriverKind,             // User=用户态服务进程；Kernel=内核态驱动
    devices: Vec<DeviceId>,
    state: DriverState,           // Registered / Bound / Ready / Faulted / Unregistered
    // User → pid（SSM 提供）；Kernel → kernel_handle（内核代理接口句柄）
}
```

- **设备发现统一在内核**：硬件枚举需特权（PCI 配置空间 / ACPI / 设备树），内核枚举结果以
  `DeviceAdded` 事件上报 devmgr；devmgr 查设备表决定该设备绑定哪态驱动。
- **用户态驱动**：普通进程，SSM 管辖生命周期（拉启/重启/退出回收），devmgr 心跳检测 + 故障上报。
- **内核态驱动**：在内核驱动框架注册，devmgr 经内核代理接口（`devmgr_ctl` syscall）管理
  enable / disable / reset；**不可 kill/restart 进程**，异常恢复 = 设备重置或驱动框架重载。
- **共享内存通道对业务侧透明**：无论生产者在用户态驱动还是内核态驱动，业务侧
  `devmgr_shm_attach` 接口与 RingHeader / FramePool 布局完全一致（内核侧驱动用内核 API
  操作同一共享页，业务侧无感知）。

### 11.2 边界判定准则（按优先级）

| 准则 | 内核态 | 用户态 |
|---|---|---|
| 时钟源 / 中断控制器等时间关键设备 | **必须** | — |
| boot 早期 / 根文件系统依赖 | **必须** | — |
| 与 MMU / 物理内存 / 页表耦合 | **必须** | — |
| 高频中断 + 小包（网卡 RX 路径） | 倾向 | 需 VFIO / io_uring 级方案才划算 |
| 大块数据 + 低频（显示帧、音频块） | — | 倾向 |
| 复杂协议栈（USB、NVMe 队列管理） | — | 倾向（开发效率） |
| 崩溃重启代价低（键盘、声卡） | — | 倾向 |

判定顺序：① 时间关键 → ② boot 依赖 → ③ 内存管理耦合 → **内核态**；
否则按 中断频率/数据形态/协议复杂度 → **用户态**。

### 11.3 FormaOS 当前驱动映射

| 驱动 | 归属 | 理由 |
|---|---|---|
| time / RTC | 内核态 | 时钟源，调度时间关键 |
| AHCI（根盘） | 内核态 | boot 早期 + 根文件系统 |
| 串口 console（boot / panic 日志） | 内核态（极简路径） | boot 依赖，应急兜底 |
| 串口登录 / 交互 | 用户态驱动服务 | 低频、可重启（M4 迁移） |
| 键盘 ps2kbd | 用户态驱动服务 | 低频、可重启（M4 迁移） |
| virtio_gpu | 用户态驱动服务 | 大块帧缓冲（GUI 阶段） |

console 保留内核极简路径，语义与基线"panic 兜底帧缓冲路径"一致：正常运行日志走用户态驱动
服务，内核只在 boot / panic 直写串口（不依赖任何服务）。

## 12. 明确不做（当前范围外）

- GUI 合成服务 / GPU 驱动（基线锁定暂缓）
- 内核态设备模型（devfs/sysfs 语义全部由 devmgr 承担，不重建）
- 跨主机设备共享（无网络设备热迁移）
