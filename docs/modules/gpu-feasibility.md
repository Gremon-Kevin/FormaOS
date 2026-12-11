# G 线可行性评审：真机 GPU 与 HAL

> 版本：2026-12-02（v1；2026-12-03 引用校正为 `gui-design.md v4.2` §12.5）。V/G 线决策未变，只改了 WSI 的对接对象。
>
> **2026-12-06 校正**：`wlbridge`（Wayland/X11 兼容层）已整体搁置（`gui-design.md` §17）。
> 本文件凡写「`VK_KHR_wayland_surface` 对 `wlbridge`」处**全部作废**；V2 开工前必须先按
> `gui-design.md` §17.3 重定 WSI（`forma_surface` / 离屏回拷 / headless 三选一），
> 否则 venus 的呈现路径无处落地。
> 结论先行：**技术上可行，但工程量大于整个 GUI 线，且是「多媒体创作」定位能否成立的
> 唯一真前提。建议立即启动 G0 三周验证，用 Go/No-Go 门决定是否继续投入。**

---

## 0. 结论

| 项 | 结论 |
|---|---|
| 可行性 | 可行（Intel 路线最稳），但不是「顺手做」，是独立项目 |
| 规模 | 粗估 13–26 人月（±50%），1–2 人全职 1–2 年；不含媒体栈与 UMD 完整适配 |
| 3D API | **已定 Vulkan 1.0 最小集**（2026-12-03 拍板）；不做 GL，GL 应用后续靠 Zink/ANGLE 桥接 |
| UMD 来源 | 建议 **自研 KMD + Mesa `anv` 适配**；不移植 Linux 内核驱动（§3 R5 仍否决） |
| **阶段定位** | **虚拟化创作 OS（2026-12-03 起生效）**：先做 virtio-gpu + venus；真机 G 线**暂缓**，触发条件见 §4.4 |
| 最大风险 | 固件授权、显示 PHY/PLL 调试、IOMMU/SMMU；三者任一卡住都会拖过半年 |
| 当前状态 | **零起点**：只有 virtio-gpu（虚拟设备），真机一颗都没点过 |
| 建议 | **先跑 V 线（venus + virtio-gpu）**，G0 暂缓；V 线四步见 §4.4 |
| 与 GUI 关系 | V 线直接支撑 B5/B6（合成与 dmabuf）；真机 E3（Krita/Blender 实机）随 G 线一并推迟 |

---

## 1. 现状（已核实的源码事实）

| 项 | 事实 | 含义 |
|---|---|---|
| 显示 | `virtio_gpu.rs` 2668 行，双 DMA buffer、`flush_rect`、硬件光标 | 虚拟机内完整，**仅 virtio** |
| 帧缓冲 | `vga.rs` GOP framebuffer 镜像 + 文本 console | boot 期可用，不能当长期 scanout |
| 图形 API | 无 GL/Vulkan，无 Mesa 移植 | 3D 完全空白 |
| 显存 | 无 GPU 显存管理器、无 GGTT/PPGTT 等价物 | 需要从零设计 |
| 中断/同步 | 有基本中断与 fence 概念（`SYS_FENCE_*` 待实现） | 可复用语义，不可复用实现 |
| IOMMU | 未涉及 | 真机 GPU 必需，否则只能 identity map |
| 固件加载 | 未实现（无 `/lib/firmware` 语义、无 blob 校验） | Intel/AMD 都卡在这一步 |

> 换句话说：现在能做「QEMU 里的创作演示」，不能做「插上真显卡的创作系统」。
> 这两件事在文档里必须分开说，不能混为「GPU 支持」。

---

## 2. 为什么它比 GUI 大

GUI 线的难点是协议与合成，边界清楚、可增量、可回归。GPU 线的难点是**硬件黑盒**：

- 一本 2000 页的 PRM（编程参考手册）+ 逆向 + 试错，没有「看文档就能写对」的保证；
- 显示输出涉及 PHY、PLL、DDI、EDID、热插拔，错一步就是黑屏，且没有日志；
- 固件是二进制 blob，加载失败通常只给你一个超时；
- 电源管理（DMC/SMU）不做，功耗和稳定性都不过关，但做了又是一整套状态机；
- 同一厂商跨代差异大（Gen9 vs Xe 是两套东西），不能「写一个通吃」。

GUI 线做错可以回滚到上一版；GPU 线做错会让机器点不亮。这是量级差异。

---

## 3. 候选路线

| 路线 | 内容 | 优点 | 缺点 | 判定 |
|---|---|---|---|---|
| **R1 Intel 原生** | Gen9（Skylake 级）或 Xe 最小集：枚举、固件、GGTT、ring、display engine | 文档相对开放、参考实现多、二手机便宜、社区资料足 | 固件 blob、显示 PHY 调试、代际分裂 | **暂缓**（2026-12-03）；重启条件见 §4.4 |
| R2 AMD 原生 | PSP 固件、GFX ring、DCN、SMU | 开源驱动参考完整（amdgpu） | 复杂度更高、固件链更长、DCN 调试极难 | 备选，晚于 R1 |
| R3 virtio-gpu 深化 | virgl（GL）/ venus（Vulkan） | 已有 2668 行基础；**venus 可在虚拟机内提供真实 Vulkan 路径** | 永远上不了真机，不能支撑通用桌面定位 | **当前主线（V 线）**，见 §4.4 |
| R4 只做 2D/scanout | GOP 或简易 modeset + blit，不做 3D | 最快（数月），能点亮真机 | 「创作」不成立：无 GL、无硬解、无色彩管线 | 只作为 G0 的中间产物 |
| R5 移植 Linux KMD 到用户态 | 把 i915/amdgpu 搬成用户态驱动 | 理论上最快获得完整功能 | 依赖 DRM/TTM/workqueue 等内核子系统，等于造半个 Linux；**违反「不用 Linux 兼容层」的既有约束** | **否决** |

**R5 为什么明确否决**：它不是「借用代码」，是把 Linux 的驱动框架整体搬进来。
一搬，`syscall` 语义、内存模型、同步原语都要跟着兼容，自研内核的边界就没了。
这与 FormaOS 的立项前提冲突，不是权衡问题。

---

## 4. 路线详情：V 线（当前主线）与 R1（暂缓保留）

> §4.1 / §4.2 是 R1 的实施细节，**当前不执行**，留作 G 线重启时的作业单。
> 当前执行的是 §4.4 的 V 线。

### 4.1 分四步，每步都有可见产物

| 步 | 目标 | 产物 | 预估 |
|---|---|---|---|
| **G0** | 枚举 + 固件 + modeset + 第一帧 | 真机点亮，画出一个纯色矩形 + 读 EDID | 2–4 人月 |
| **G1** | 2D blit + 光标 + 双缓冲 | 软合成走 GPU 拷贝，光标硬件化 | 1–2 人月 |
| **G2** | 命令提交 + **Vulkan 1.0 最小集**（WSI + dmabuf 导入） | 一个三角形 / 一次纹理合成（Vulkan 路径） | 6–12 人月 |
| **G3** | 视频硬解 | 4K 硬解 + 零拷贝进合成 | 4–8 人月 |

G0 是关键：**它决定这件事有没有下半场**。G0 不通，G1–G3 都是空谈。

### 4.2 G0 的具体工作项（三周 spike 范围）

1. PCI 枚举，找到 VGA/display class，映射 BAR0/BAR2；
2. 读 `GTTMMADR`，确认 GPU 型号与 revision（区分 Gen9 / Gen9.5 / Xe）；
3. 从固件区加载 GuC/HuC blob（先只验「能读、能校验、能写入」）；
4. 简易 modeset：选一个 DDI、配 PLL、读 EDID、设 timing；
5. 写一帧纯色到 scanout，QMP/实拍确认；
6. 记录：哪些寄存器值来自 PRM、哪些来自试错（这份记录就是后续文档的基础）。

> 三周内做不到第 5 步不算失败，但必须能明确回答「卡在哪」——
> 卡在固件、卡在 PLL、还是卡在根本不支持的平台。含糊的「还在调」等于 No-Go。

### 4.3 Vulkan 路线（2026-12-03 拍板）

**为什么 Vulkan 比 GL 更适合自研 KMD**

| 维度 | GL | Vulkan |
|---|---|---|
| 命令模型 | 隐式状态机，驱动要推断意图 | 显式 command buffer，与 ring 一一对应 |
| 同步 | 驱动隐式同步 | 显式 fence/semaphore，可直接映射 `SYS_FENCE_*` |
| 内存 | 驱动代管分配 | 应用声明 memory type，直接映射 GGTT/本地内存 |
| 多线程 | 上下文绑线程，驱动内部加锁 | 外部同步，驱动可无锁 |
| WSI | GLX/EGL/DRI 三层 | `VK_KHR_wayland_surface` 对接 `wlbridge`（兼容桥），compd 不见 Wayland（v4.2） |
| 正确性 | 无一致性测试，靠应用反馈 | **Vulkan CTS**，可量化「实现对不对」 |

结论：Vulkan 的显式性与自研内核的 ABI 风格一致；GL 的隐式语义要在用户态补大量启发式，
反而更难做对。**这是选 Vulkan 的真实理由，不是「Vulkan 更新」。**

**最小可用集（目标：一个三角形 + 一次纹理合成）**

- 核心：Instance / Device / Queue、DeviceMemory、Buffer / Image、CommandBuffer、
  Pipeline（SPIR-V）、RenderPass、Fence / Semaphore、Swapchain；
- WSI：`VK_KHR_wayland_surface` + `VK_KHR_swapchain`（对 `wlbridge`；`gui-design.md v4.2` §11.4）
- 与合成器对接：`VK_KHR_external_memory_fd` + `VK_EXT_external_memory_dma_buf` +
  `VK_EXT_image_drm_format_modifier`（dmabuf 导入/导出，对应 `linux-dmabuf`）；
- 同步对接：`VK_KHR_timeline_semaphore` + `VK_KHR_synchronization2`（映射 drm syncobj）；
- 着色器前端：GLSL → SPIR-V（移植 `glslang`，纯用户态库，不引入内核代码）。

**UMD 从哪来（这条比 API 选择更影响工期）**

| 方案 | 内容 | 增量估工 | 判定 |
|---|---|---|---|
| 自研 UMD | 从零写 Vulkan 驱动 | +12–20 人月 | 不推荐，等于再开一个项目 |
| **Mesa `anv` 适配** | 复用 Intel Vulkan 驱动，把 ioctl 后端换成本项目 KMD 接口 | +3–6 人月 | **推荐** |
| 移植 Linux KMD | 搬 i915/xe | 违反立项前提 | 否决（§3 R5） |

`anv` 适配的边界要说清：它依赖 `libdrm` 的 ioctl 语义（gem create/mmap、execbuffer、
vm bind）。我们在自研 KMD 上实现**同语义接口**即可，不引入任何 Linux 内核代码。
这是「驱动 ABI 适配」，不是「Linux 兼容层」——与 R5 的否决理由不同，不能混为一谈。

**语言边界**：KMD 用 Rust，`anv` 用 C（跟随上游），两者只经 `forma-ffi` 交互。
「全 Rust」等于自研 UMD（+12–20 人月，且不如 anv 成熟），已在 `language-policy.md` §6 否决。

**生态后果（选 Vulkan 就必须提前接受）**

| 应用 | 需要的 API | Vulkan-only 首版 |
|---|---|---|
| Blender 4.2+ | Vulkan 后端（实验→稳定） | ✅ 可跑 |
| Qt 6（RHI Vulkan） | Vulkan | ✅ 可跑 |
| Qt Widgets（raster） | 无 | ✅ 可跑（B2.5 路径，与 GPU 无关） |
| 终端 / mpv（Vulkan 输出） | Vulkan | ✅ 可跑 |
| Krita 5.x | OpenGL canvas | ❌ 需 Zink |
| GIMP 3 | GEGL / GL | ❌ 需 Zink |
| GTK3 / GTK4 | GL（GSK） | ❌ 需 Zink 或 ANGLE |

**结论（必须原样写进产品说明）**：Vulkan-only 首版 = 「Blender + Qt6 + 终端」可用，
「Krita + GIMP + GTK」不可用。这是明确取舍，不是 bug。

要补 GL 就得排 **G4（Zink）**：它需要 `VK_EXT_descriptor_indexing`、
`VK_EXT_robustness2`、`VK_KHR_dynamic_rendering` 等一整组扩展，
实质是「把驱动做完整」，+6–10 人月。**不要在 G2 阶段为了「生态看起来全」就背 Zink**——
先让 Vulkan 路径真的稳，再评估值不值。

**对 G2 验收的修正**：G2 的验收不再是「跑 GL 三角形」，而是

1. Vulkan CTS 1.0 核心子集通过率 ≥ 90%（记录未通过项）；
2. `vkcube` 在 compd 上出画面，帧率 ≥ 60（1080p）；
3. dmabuf 导入导出往返一次，无拷贝；
4. timeline semaphore 与 `SYS_FENCE` 对齐，无死锁。

**开发期怎么省真机时间**：先接 `venus`（virtio-gpu 的 Vulkan 转发），在虚拟机里把
compd ↔ Vulkan ↔ 合成的整条链路跑通；真机阶段只替换 KMD 与 UMD 后端，验证面小得多。
顺序建议：`venus 打通链路（1–2 月）→ G0 真机点亮 → 换 KMD → 复用已验证的 UMD 接口`。
这样 G2 的风险从「驱动 + UMD 一起摸黑」降为「只摸驱动」。

### 4.4 V 线：先做 virtio + venus（2026-12-03 拍板）

**拍板内容**：真机 G 线暂缓，当前开发基线改为 **virtio-gpu + venus（Vulkan 转发）**。
产品阶段定位随之变为「**虚拟化创作 OS**」——只承诺 QEMU/KVM 环境，不承诺真机。

**四步**

| 步 | 内容 | 验收 | 估工 |
|---|---|---|---|
| **V0** | 环境盘点：QEMU 的 venus 能力、宿主 Mesa/virglrenderer、guest 侧 blob resource 特性位 | 能确认「venus context 可创建、blob resource 可用」两项事实 | 1 周 |
| **V1** | 内核 3D 通道（Rust）：`CTX_CREATE` / `RESOURCE_CREATE_3D` / `SUBMIT_3D` / `TRANSFER_*` / `CTX_ATTACH` | guest 内 Vulkan 能提交一次空 command buffer 并被宿主确认 | 1–2 人月 |
| **V2** | guest Vulkan ICD：Mesa `venus`（C，跟随上游）+ 薄 loader（Rust） | `vkcube` 在 compd 上出画面 | 0.5–1 人月 |
| **V3** | compd 用 Vulkan **离屏合成**，结果交显示端口 scanout | 1080p60 合成；导出路径二选一（见约束 2） | 1–2 人月 |

**四条硬约束（不写清就会返工）**

1. **venus 没有桌面 WSI 的原生路径**。虚拟机里没有 DRM；v4.1 起 guest 侧有一个
   **`wlbridge` 提供的 Wayland socket**，venus 的 `wsi_common_wayland` 可以对接它，
   但 swapchain image 仍需走 blob/dmabuf 导出。compd 自己不能按「Vulkan 应用 +
   swapchain」做，它走「**离屏渲染 → 导出 → 显示端口 scanout**」。
   这条在 V2 就要定死，V3 只是实现它。
2. **导出有两条路，先验证再选**：
   - 零拷贝：blob resource（`VIRTIO_GPU_BLOB_MEM_HOST3D`）+ `VK_EXT_external_memory_dma_buf`
     导出 dmabuf；
   - 回退：`TRANSFER_FROM_HOST_3D` 把像素拷回 guest 内存，再当普通 buffer 上屏。
   V0 必须查清 venus 是否支持前者；不支持就走后者，**并在文档里记为「无零拷贝」**，
   不能含糊成「有 dmabuf」。
3. **venus 是转发，性能不代表真机**。V3 的 60fps 只证明链路通；转发开销可能让
   1080p60 吃紧，届时降级软件合成，并明确这是虚拟机的上限。
4. **不做 virgl 替代**。virgl 是 GL，与 Vulkan 决策冲突。若 QEMU/宿主不支持 venus，
   V 线只能停在「软件合成 + 无 3D」，3D 应用（Blender）移出首版范围——
   这个降级要当场承认，不许用 virgl 偷偷绕过。

**V0 盘点结果（2026-12-06）**：QEMU 侧没问题——11.0.x 在 `venus=on` 时会传
`VIRGL_RENDERER_VENUS | VIRGL_RENDERER_RENDER_SERVER`。瓶颈在宿主 DLL：
`libvirglrenderer-1.dll`（881380B，两处安装同 SHA256 `DF0D6A26…`）编译时裁掉了
venus/render server，只有报错串没有实现；`venus=on` 时 QEMU virgl 初始化失败，
guest 连 BIOS 都不出。Mesa 文档明确 “The Venus renderer requires Linux platform”，
所以这不是换一份 DLL 能补的，Windows 宿主上 venus 不在支持范围。因此 V0 的
「venus context 可创建」在本机**不成立**；要推进 V 线必须换 Linux 宿主 +
带 venus 的 virglrenderer 构建（且宿主要有真 GPU / passthrough，否则只是
lavapipe 软件 Vulkan，合成仍不走 GPU）。virgl（GL）通道本身可初始化，驱动侧
`0x1203` 已按「显示面恒 2D、3D 只做离屏」修掉，但按第 4 条不作为 Vulkan 主线。

**G 线重启条件（写死，防止「暂缓」变成「无限期」）**

三条同时满足才重启 G0：

1. 有明确硬件型号 + 一块可拆机测试的机器；
2. V2/V3 已稳定（不是「在调」）；
3. 有 1–2 人可全职投入 ≥6 个月。

任一条不满足，维持虚拟化定位，不启动真机工作。

**对定位的诚实表述**：现阶段 FormaOS 是「QEMU 内的创作环境」，不是通用创作 OS。
Blender（Vulkan）、Qt6、终端可用；Krita/GIMP/GTK（GL）本来就不在 Vulkan-only 范围内。
这条要出现在对外说明里，不能只写在内部文档。

---

## 5. 风险表

| 风险 | 概率 | 影响 | 缓解 |
|---|---|---|---|
| 固件 blob 不可得/不可分发 | 中 | 直接阻断 G0 | 选开源可再分发的平台；先验证许可，再选硬件 |
| 显示 PHY/PLL 调不通 | 高 | 黑屏，无日志 | 先只做一种分辨率/一种接口（eDP 或 HDMI 单口） |
| IOMMU/SMMU 未支持导致 DMA 越界 | 中 | 花屏/死机 | G0 阶段先 identity map + 物理连续页，G2 再上 IOMMU |
| 代际分裂（Gen9 vs Xe） | 高 | 一套代码不通吃 | 明确只承诺一代，文档写清支持列表 |
| 电源管理缺失导致过热/降频 | 中 | 长跑不稳 | G1 只做基本 clock gating；完整 PM 后置 |
| 多 GPU / 热插拔 | 低 | 复杂度上升 | 首版单 GPU、不支持热插拔 |
| 缺少 UMD（Vulkan 驱动） | 高 | 有 KMD 也跑不了 3D | 方向已定：Mesa `anv` 适配（§4.3）；G0 期间同步验证其 ioctl 依赖可映射 |
| Vulkan-only 生态窄 | 已发生（确定性） | Krita / GIMP / GTK 首版跑不了 | 接受取舍并写入产品说明；G4（Zink）+6–10 人月，后置评估 |

**最容易低估的是最后一条**：G2 不是「内核驱动写完就完」，还要一个用户态 GL 实现。
Mesa 移植是另一条独立的大工作流，需要单独评估。

---

## 6. Go / No-Go 判定（仅在 G 线重启时适用）

三周 G0 spike 结束时，按这三条判：

| 条件 | Go 标准 | No-Go 标准 |
|---|---|---|
| 硬件 | 至少一块真卡完成枚举 + 读到型号 | 三块卡都枚举失败 |
| 显示 | 至少一种接口（eDP 或 HDMI）出图 | 全部黑屏且定位不到原因 |
| 可复现 | 换同型号第二块卡也能出图 | 只有一块能出，换卡就挂 |

- **3/3 满足** → Go，排 G1，同时启动 `anv` 适配可行性核查（读它的 `libdrm` 依赖清单）；
- **2/3** → 有条件 Go，先补短板再排 G1；
- **≤1/3** → No-Go，进入 §7 的定位调整。

---

## 7. 定位决策（2026-12-03 已采纳退路 1）

必须诚实面对：没有真机 GPU，FormaOS 是**虚拟机内的创作环境**，不是通用创作 OS。
三条退路中，**已选择第 1 条**：

1. **明确定位为「虚拟化创作 OS」**（✅ 2026-12-03 采纳）：只承诺 QEMU/KVM + virtio-gpu
   （venus），把「真机」从路线图拿掉。这仍然是个有价值的产品，但不能叫通用桌面 OS。
2. **绑定特定硬件**：只支持某一款已验证的机型（含固件与显示），做 appliance。
3. **只做 2D 创作**（写作、排版、终端、轻量绘图），放弃 3D/视频编辑。

三条都可以，但**必须在当时就选**，不能一边说「以后会支持真机」一边交付虚拟机版本。
2026-12-03 已选第 1 条；只有将来重启 G 线并真正点亮真机，才可以改口，
否则对外一律只讲虚拟化定位。

---

## 8. 排期建议

```
现在 ── V0（1 周，纯盘点）── V1（1–2 月）── V2（0.5–1 月）── V3（1–2 月）
                                                      └─ 与 B5/B6 合并验收
H0（imed）── B2.5 D 组解锁（并行，不依赖 V 线）

真机 G 线：暂缓，不排期；三条重启条件见 §4.4
```

- **V0 现在就能做**：纯环境盘点（QEMU 版本、宿主 Mesa/virglrenderer、feature 位），不改代码。
- V1 可与 B0 并行；**V3 必须等 B5 的合成后端接口稳定**，否则合成线返工。
- V 线与 H 线互不依赖，可并行。
- **V 线不跑 GL**：Krita/GIMP/GTK 的 GL 路径属于 G4（Zink），不在 V 线范围；
  E2（GTK 评估）记为「不支持，待 Zink」。
- E3 里的 Blender 走 Vulkan，可在 V3 后验（venus 环境）；不能拿它证明真机性能。

---

## 9. 明确不做

| 不做 | 理由 |
|---|---|
| NVIDIA 闭源驱动 | 无文档、无许可、逆向成本不可控 |
| 全型号 / 全代际支持 | 一套代码不通吃，支持列表必须显式 |
| 多 GPU / 热插拔 / 独显切换 | 首版复杂度不值 |
| 移植 Linux DRM 框架 | 违反立项前提（§3 R5） |
| 用虚拟机数据证明真机性能 | 两者不可比（§1） |

---

## 10. 当前决策与后续触发

1. ~~第一块目标硬件型号~~：**不再是当前阻塞项**。它是 G 线重启条件之一（§4.4），V 线不需要。
2. ~~G2 的 UMD 路线~~：V 线阶段用 Mesa `venus` ICD（C，跟随上游）+ Rust 薄 loader；
   `anv` 适配推迟到 G 线重启时再评估。
3. ~~是否先做 venus~~：**已拍板，就是当前主线**（§4.4）。
4. 待定（由 V 线自己产出结论，不需要先拍板）：
   - V0：venus 是否支持 blob/dmabuf 导出（决定 V3 零拷贝还是拷贝回退）；
   - V2：`naga` 能否翻译 Blender/mpv 的着色器（不达标回退 glslang，留痕）；
   - V3：转发开销下 1080p60 是否成立（不成立则降级软件合成，并写明上限）。

其余（G0 的具体寄存器调试、固件许可核查）可以由执行侧自行推进，不需要再拍板。

---

## 11. V0/V1 实测结论（2026-12-04，本机 QEMU 11.0.50）

这一节只记事实，用来把「venus 主线」和「宿主依赖」分开，避免再把环境问题算成内核进度。

**V1：guest 侧探测链路成立（可复现）**

- `virtio-gpu` 驱动已做 device feature 读回（Modern 读 `DEVICE_FEATURE_SEL 0/1`，
  Legacy 读 `HOST_FEATURES`），只协商 host 真正提供的
  `VIRGL(bit0) | BLOB(bit3) | CONTEXT_INIT(bit4)`。
- 随后枚举 capset（`GET_CAPSET_INFO 0x0108`，index 0..8）。看到 venus(id=4)
  时建 ctx 1 验证后立刻销毁；没有 venus 但协商到 VIRGL 时建 ctx 2
  （`context_init=0`）并**保留**，供 3D 纹理资源使用。
- 输出压成**一行**（R3 约束：`serial_line`/`serial_hex_line` 按文件只减不增）：
  `[virtio-gpu] 3d=0x<16 hex>`，bits0..3=协商位，bit8=venus 可见，
  bit9=venus ctx 成功，bit10=virgl ctx 成功，bit11=空 `Submit3D` 成功，
  bits16..23=capset id，bits24..31=max_version。
- 实测（`-device virtio-gpu-gl-pci`，不带 venus）：
  `3d=0x0000000000000c01` → VIRGL 协商成功、venus 不可见、virgl ctx 与
  空 command buffer 提交都成立。说明 feature 读回 / capset 握手 / 3D 命令
  通道这条链路本身没有 bug。

**硬阻塞：本机 host 的 virglrenderer 不含 venus**

- `-device virtio-gpu-gl-pci,venus=on,blob=on,hostmem=1G -display egl-headless,gl=on`
  → host stderr：`Render server support was not enabled in virglrenderer`、
  `failed to initialize venus renderer`、`virgl could not be initialized: -1`；
  QEMU 直接退出，guest 串口 0 字节。
- 结论：**guest 看到 venus capset 在当前宿主上不可能**，与内核代码无关；
  V0「3 秒存活」的旧结论当时没看 stderr，属误判，已作废。

**第二个事实：virgl 协商成功，但资源建立失败（已定位到 API 错误 + 宿主 export 限制）**

- 2026-12-04 复核发现两个**真实的 guest 侧 API 错误**（与宿主无关）：
  1. `CTX_CREATE` 结构体字段顺序写反了。规范是
     `hdr, nlen, context_init, debug_name[64]`，驱动写成了
     `hdr, debug_name[64], context_init`。两者同为 96 字节，QEMU 的尺寸检查
     不报错，但 `context_init` 会被解析成 `debug_name` 的前 4 字节。
  2. 3D 命令操作码错位：`0x0202` 是 `CTX_ATTACH_RESOURCE`，`SUBMIT_3D` 是
     `0x0207`；`RESOURCE_CREATE_3D=0x0204`、`TRANSFER_TO_HOST_3D=0x0205`；
     BLOB 那组是 `0x010c/0x010d/0x0208/0x0209`。驱动原先按 `0x0202` 提交
     “空 command buffer”，实际发给设备的是 `CTX_ATTACH_RESOURCE`。
- 修正后用 QEMU `-trace` 验证命令已完全正确：
  `virtio_gpu_cmd_ctx_create ctx 0x2, name v1-empty-submit`、
  `virtio_gpu_cmd_res_create_3d res 0x1, fmt 0x2, w 1280, h 800, d 1`、
  `virtio_gpu_cmd_set_scanout id 0, res 0x1, w 1280, h 800`。
  空 `Submit3D` 成功（打包行 `3d=0x…0c01`：bit10=ctx、bit11=submit）。
- 之后驱动补上「virgl 设备用 3D 纹理资源」的适配：
  `RESOURCE_CREATE_3D(target=2,bind=RENDER_TARGET,fmt=B8G8R8X8)` +
  `CTX_ATTACH_RESOURCE` + `TRANSFER_TO_HOST_3D`（扫描输出仍走 `SET_SCANOUT`）。
  但 `SET_SCANOUT` 依旧返回 `0x1203`（`ERR_INVALID_RESOURCE_ID`）——
  `virgl_renderer_resource_get_info(res 0x1)` 取不到信息，说明宿主
  virglrenderer 根本没把这张纹理建出来（QEMU 不检查 create 返回值，
  错误延后暴露）。
- 宿主侧取证：
  - `C:\Program Files\qemu`（11.0.50 类）与 `D:\qemu-msys2\mingw64\bin`
    （11.0.3 stable）**用的是同一个 `libvirglrenderer-1.dll`**
    （SHA256 `DF0D6A26…BE6C`，881380 字节）。两个版本行为逐字节一致，
    不是版本差异。
  - `-display gtk,gl=on` 时 QEMU 自己打印
    `GtkGLArea console lacks DMABUF support`。Windows 宿主的 GL 控制台
    不提供 dmabuf 纹理导出，virgl 扫描输出正依赖它；`egl-headless,gl=on`
    走同一套 export 路径。
- 结论：**guest 命令编码现已与规范一致（可用 trace 复核），剩下的失败点在
  宿主 GL 纹理导出能力，不在驱动 API**。在 Windows 宿主上 `virtio-gpu-gl-pci`
  的 virgl scanout 不可用；`plain virtio-gpu`（2D）全链路正常，是当前可用路径。

**关键对照实验（2026-12-04 晚）：连 2D 资源都建不出来**

为了排除「3D 参数写错」，把 `create_scanout_resource` 里 3D/blob 分支整段短路
（临时 `if false && ctrl.virgl_ctx != 0`），让驱动在 `virtio-gpu-gl-pci` 上
**只发 `RESOURCE_CREATE_2D`**——也就是 QEMU 自己 `virgl_cmd_create_resource_2d`
用的同一条命令、同一套参数（`target=2, bind=RENDER_TARGET, flags=Y_0_TOP`）。
结果 `SET_SCANOUT` 仍然返回 `0x1203`，QEMU 日志仍是
`virgl_cmd_set_scanout: illegal resource specified 1`。

对照 QEMU 源码（`hw/display/virtio-gpu-virgl.c`）可以确认这个报错的唯一来源：

```c
ret = virgl_renderer_resource_get_info(ss.resource_id, &info);
if (ret) {
    qemu_log_mask(LOG_GUEST_ERROR,
                  "%s: illegal resource specified %d\n", ...);
```

`virgl_cmd_create_resource_2d/3d` 都**不检查** `virgl_renderer_resource_create`
的返回值，只把资源塞进 `reslist`。因此这条报错 100% 等于
「host 的 `virgl_renderer_resource_create` 失败了」。既然最朴素的 2D 资源
也失败，就不是参数问题，而是本机 `libvirglrenderer-1.dll` 没有可用的
GL 后端：该 DLL 只导入 `epoxy`，不导入 `opengl32.dll`/`libEGL.dll`/
`d3d11.dll`/`dxgi.dll`/`vulkan-1.dll`（已用二进制字符串扫描确认），
Windows 上它拿不到真实 GL context，`vrend` 建纹理全部 EINVAL。

blob 路径同样印证：`RESOURCE_CREATE_BLOB` 不论
`HOST3D(2)`、`HOST3D_GUEST(3)+内联 MemEntry`、`blob_id=0/rid`、`ctx_id=0/ctx2`
都返回 `virgl blob create error: Invalid argument`（QEMU 打印的是
`virgl_renderer_resource_create_blob` 的 `-ret`）。

结论收敛为一条：**内核侧 virtio-gpu 驱动当前与规范一致（3D 纹理、blob、
scanout、transfer 都按 spec 编码），失败发生在宿主 virglrenderer 的建资源调用**。
继续在 guest 里改参数不会改变结果。

**仍在内核侧修掉的真问题：resource id 复用**

对照 Linux 源码 `drivers/gpu/drm/virtio/virtgpu_object.c` 发现一条我们漏掉的约束：

```c
/* Hack to avoid re-using resource IDs.
 * virglrenderer versions up to (and including) 0.7.0 can't deal with that. */
static atomic_t seqno = ATOMIC_INIT(0);
int handle = atomic_inc_return(&seqno);
*resid = handle + 1;
```

Linux 用一个**进程级单调原子计数器**发资源号，从不复用。我们原来是位图分配器，
create 失败就把号还回去，于是 `rid=1` 被 probe、正式 scanout、3D/blob 失败后的
2D 重试反复使用。更糟的是 `init()` 重试会重建 `Controller`，计数器跟着回到 1，
所以 trace 里能看到同一句 `res_create_2d res 0x1, fmt 0x2, w 640, h 480` 连发四次，
最后 1280×800 的 3D 资源也还是 `res 0x1`。

已按 Linux 的做法改成 `static AtomicU32` 单调分配（`free` 不再回收号）。这个改动
本身是对的（W1 之后任何资源都不会再用同一个 handle），但本机 `SET_SCANOUT`
仍然报 `illegal resource specified 1`，说明它只是众多必要条件之一，不是本机
失败的唯一原因。

**宿主侧再确认**

- QEMU 目录里带的是 ANGLE（`libEGL.dll` / `libGLESv2.dll`），`-display egl-headless,gl=on`
  能被接受、`virgl_renderer_init` 返回 0，所以「GL 完全不可用」的说法不准确；
  但 `virgl_renderer_resource_create` 对 **2D/3D/blob 全部失败**，blob 是 EGLImage/dmabuf
  路径（ANGLE 不提供 dmabuf），2D/3D 是纹理路径，也一并失败。
- 因此可复现的对照只有两类：`plain virtio-gpu`（软件 2D）全链路正常；
  `virtio-gpu-gl-pci` 在本机任何资源都建不出来。要在 guest 侧排除最后一点，
  需要拿同一份 `disk.img` 在 **Linux 宿主 + Mesa(virgl)** 上跑一次——这一步还没做。

**测试侧**

- `boot/test/cases/gpucap.js` 只等 `3d=` 一行（早前等的 `features=` 行已删除）。
  venus 是宿主属性：默认 `FORMA_EXPECT_VENUS=0`（本机事实），换到带 render server
  的宿主时设 `FORMA_EXPECT_VENUS=1`，断言升级为「venus 可见 + ctx 建立成功」。
- R3 例外（需披露）：V1 让 `drivers/kernel/virtio_gpu/src/driver.rs` 的串口输出
  38→39 行，已 `node tools/arch_check.js --update` 更新基线，git diff 仅 1 行。

**由此产生的三条路（等用户拍板，不自行选）**

1. 换一个 virglrenderer 有真实 GL 后端的宿主（Linux QEMU + Mesa，或自己编译
   带 vrend/EGL 的 Windows 版 virglrenderer）——同一份 disk.img 直接验证，
   内核不需要再改；
2. guest 侧 lavapipe 软件 Vulkan：链路真、无硬件加速，不能对外称「3D 加速」；
3. 暂放 host 侧 3D，先把 Workbench 图形栈在 `plain virtio-gpu`（2D）上收尾，
   GPU 能力的对外表述按「软件合成」而不是「3D 加速」。

