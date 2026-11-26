# 网络归属：NIC 在用户态

状态：2026-11-19。本文是网络方向的权威基线；与 `service-architecture.md` 冲突时以本文为准。

## 1. 决策

**网卡驱动不放在内核态。** 内核只保留"机制"，协议栈与 NIC 驱动都在用户态：

```text
应用
  │  socket fd（POSIX）
内核 socket shim（只做 fd/端口转发，不跑协议栈）
  │  port / 共享环
netstack（用户态，smoltcp；唯一协议栈 owner）
  │  net0-rx / net0-tx 共享环
netdrv（用户态，唯一 NIC owner；纯寄存器/DMA/中断上报）
  │  PCI BAR / IRQ / DMA（内核只给授权与映射原语）
硬件
```

归属：

| 功能 | owner | 说明 |
|---|---|---|
| 协议栈（TCP/UDP/IP/ARP/loopback） | `netstack` | 唯一实现；eth 与 medium-ip loopback 两个接口 |
| NIC 硬件（virtio-net/e1000/…） | `netdrv` | 用户态服务；按设备类别由 devmgr 绑定 |
| socket ABI（fd 语义） | 内核 | 只做 fd → netstack 端口的转发与等待 |
| PCI 资源 / IRQ / DMA 授权 | 内核 | 只提供机制（MSI-X 表项 + irq-safe 唤醒）；不解析网络包、不碰 virtqueue 业务 |

## 2. 现状与差距

- 内核态网络驱动已删除：`virtio-net` 由用户态 `netdrv`（services/netdrv）接管。
- `netstack` 是用户态唯一协议栈，消费 `net0-rx` / `net0-tx` 共享环。
- 内核 `socket` 仍包含 loopback 与 UDP/TCP 记录转发（N2 待下沉协议策略）。
- 中断已路由到 `netdrv`（V18）：IRQ 只做原子计数，`netdrv` 在自建端口上等消息；
  5ms 轮询已删除。中断等待只有端口事件一种模式（旧 `IRQ_WAIT` 已删除）。

## 3. 迁移步骤

### N1a：IOMMU 与用户驱动原语（进行中）

已完成（2026-11-19）：

- QEMU 启动参数：`-device intel-iommu,intremap=off,eim=off` +
  `-global intel-iommu.caching-mode=on`（`build.js` 与 `boot/test/testlib.js` 一致）；
- 内核 ACPI 解析 DMAR，记录 DRHD 单元数/基址/CAP（`acpi::iommu_*`）；
- **VT-d 翻译已启用**：root/context + identity SLPT（AW=0/39-bit、1 GiB 页、
  0–64 GiB），全部 BDF 使用同一 identity 域；
- `hello`、`fpm` 回归通过（AHCI/USB DMA 在翻译下正常）。

### N1a.2 已完成（2026-11-19）

- 单 BDF 受限域：`iommu::create_domain/map/destroy`（AW=1/39-bit/3-level、
  4 KiB 页、context 切换 + CCMD 全局失效），bus 255 自检；2026-11-26
  修正 context entry 的 DID(bits 23:8)/AW(bits 2:0) 编码，独立 IOVA 设备侧
  端到端通过。
- 内核原语（root only）：
  - `SYS_UDRV_PCI_INFO`（vendor/device/index → BDF/BAR/IRQ）
  - `SYS_UDRV_DOMAIN_CREATE`（BDF → 受限域）
  - `SYS_UDRV_MMIO_MAP`（BAR → 用户 UC 映射）
  - `SYS_UDRV_DMA_ALLOC`（连续低端帧 → 用户映射 + 域内 IOVA=PA）
  - `SYS_UDRV_IRQ_SUBSCRIBE`：已实现（MSI-X 表项 + IRQ→端口事件，见 N1b/V18）
- `DMA_ALLOC` 对未建域的 BDF 直接 `EPERM`（fail-closed）。
- `hello` 回归通过。

### N1b：用户态 netdrv（已完成 2026-11-19）

落地位置：`userspace/services/netdrv`（用户态服务，与 usbdrv 同层）。

- PCI 枚举/配置空间：`SYS_UDRV_PCI_INFO` + `SYS_UDRV_PCI_CFG_READ/WRITE`
  （capability 链 + command 寄存器；legacy CF8/CFC）；
- BAR：`SYS_UDRV_MMIO_MAP`（UC）；
- 队列/缓冲区：`SYS_UDRV_DMA_ALLOC` 映射进该 BDF 的受限 IOMMU 域，
  未建域直接失败（fail-closed）；
- 数据面：`net0-rx/tx/req/res` 命名 SHM 环布局不变，netstack 代码不改；
- 内核写 `net0-req` 改为按名字查共享对象（不再依赖 kmod 回调）；
- netstack→内核 demux 由 netdrv 从 `net0-res` 取出后经
  `SYS_NET_RES_DELIVER` 交给 `kernel::socket::net_res_record`（单一实现）；
- 中断：`SYS_UDRV_IRQ_SUBSCRIBE(bdf,port_fd)` 配置 MSI-X 表项 0 → 向量 69；
  IRQ 只做原子计数，`port_recv_timeout` 在驱动自建端口上合成 1 字节事件
  （`KIND_PORT_WAIT` 完成槽：到期 `EAGAIN`、不重放）；旧 thread-wake
  `IRQ_WAIT` 连同 syscall 号已删除。IRQ 归属随进程退出自动回收。
- 身份：netdrv 以 `uid 21` 运行（`service.conf`）；它先 `DEVICE_CLAIM`，
  之后 `PCI_CFG_*` / MMIO / DMA / IRQ 才被内核放行（不再要求 root）。
- 已删除 `virtio_net.kmod`、image kmod 条目与 `drivers/kernel/virtio_net` 源码；
- 验收：`node build.js test netdrv`（QEMU user NIC + 宿主 UDP 回显，
  netstd 全绿；`[netdrv] irq wake path active` 证明走的是中断路径）。

### N2：socket 下沉（已完成 2026-11-20）

1. UDP loopback 已在 `netstack` 反射：内核 `udp_send` 不再有 127/8 直达分支，
   所有 UDP（含 ::1）都走 `net0-req`；netstack 生成 type=2 res 记录，
   内核只按 dst 端口查绑定表。
2. TCP loopback 使用独立的 medium-ip `Loopback` 接口 + 独立 `SocketSet`：
   `127.0.0.1` 的 listen/connect/accept/读写都在同一个 smoltcp 栈内完成。
3. 内核 `socket` 保留 fd 表、阻塞/唤醒、到 netstack 的记录转发；
   `SYS_SOCKET_*` 语义不变。
4. 验收：`nettest`（UDP loopback + TCP 无监听拒绝）与 `tcploop`
   （TCP listen/accept/connect/双向读写）PASS。

顺带修复：`socket_conn_id` 对出站连接把 `conn_id=0` 当成了真实 id（应为
"0 = 用槽位号"），导致 TCP 发送记录投到 id 0；外部 TCP 与 loopback 都受影响。

### N3：稳定性验收（已完成 2026-11-19）

用例（`node build.js test <name>`）：

- `netdrv_kill`：SIGTERM netdrv → sysmgr 用新 PID 重启；netstack 检测到
  net0 环 id 变化后退出并由 sysmgr 重启，重新 attach 新环；随后 netstd
  （含 UDP egress）恢复全绿。PASS。
- `netstack_kill`：SIGTERM netstack → sysmgr 重启；非网络功能不受影响。PASS。
- `fpmd_kill`：SIGTERM fpmd → sysmgr 重启；`hello` 不受影响。PASS。

netdrv 的所有队列/缓冲区均在 `SYS_UDRV_DOMAIN_CREATE` 建立的受限 IOMMU 域内
（DMA_ALLOC 对未建域 BDF 返回 EPERM），越界 DMA 只会触发 IOMMU fault 打掉
该设备，不会写穿内核内存。IOMMU 失效完成位按 VT-d 规范轮询 CCMD.ICC
（不是 0x2C），避免每次映射跑满超时。

## 4. CI 约束

- **R11**：`image_config.kmods` 中不得新增网络类内核模块。
  virtio_net 例外已随 N1b 迁移删除（`kernel-driver-exceptions.txt` 为空）。
- 新网络驱动必须是用户态服务，并在适用性矩阵（`REMOVABILITY.md`）登记缺失语义。
