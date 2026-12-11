# 设计提案 0011：GUI 通道性能（上屏路径与 damage 呈现）

状态：**第一、二、三刀均已落地**（① 驱动上屏路径 + compd damage 呈现 + 主循环清理；② 上屏改走
virtio 2D resource（纯 `virtio-gpu-pci`，不要 VGA 兼容层）+ `RESOURCE_FLUSH` 异步化；
③ 关掉 present 前 `clflush`、shm 散页回退让 1G 能起桌面）。**剩余未做的四项与过期表述见 §11.8 与 §12。**
阶段结论：瓶颈已从「每块 damage 一次 5 条同步合影命令」压到「每帧 1 条同步 `TRANSFER` + 1 条异步
`FLUSH`」。**第二轮实测否定了"异步 `TRANSFER` / 双缓冲能继续省"的判断**：宿主 `TRANSFER` 与
`FLUSH` 在同一设备线程串行，真正计价的是矩形面积与管道节拍，见 §13。拖动观感（24 步 0.92 s）
在全部构建里未变，下一刀应是 compd 的 damage 搬移（§12 第 2 项）。
日期：2026-12-09。
范围：virtio-gpu kmod 的 2D 上屏路径、compd 的 COMMIT 呈现与主循环、客户端提交侧的现状核对。
不包含：Wire 协议改版（不改 op 号/载荷语义）、syscall 编号调整、venus/virgl 3D 路径、硬件光标默认开启。

---

## 0. 一句话

瓶颈不在合成算法，而在**上屏路径被逐级放大**：一次 COMMIT 会退化成
「每块 damage 一次 `fb_blit` → 每次 `fb_blit` 在驱动里发 5 个**同步** virtio 命令
（TRANSFER + FLUSH、全屏 SET_SCANOUT、镜像拷贝、再 TRANSFER + FLUSH）」。
本轮把它压到「一个矩形 = 2 条命令」，并且让窗口稳定时只呈现 damage 子矩形：
终端连打 36 键的呈现耗时 **264 ms → 34 ms（约 7.8×）**。

## 1. 改前现状（用于对齐，不是新结论）

以终端窗口 1032×707、屏幕 1920×1080 为例，一次按键回显依次付：

| 环节 | 位置（改前） | 单帧成本 |
|---|---|---|
| 应用整帧写 shm | `libvk/src/wire.rs` / ObjectUI 后备缓冲 | 2.9 MB 级写 |
| compd 整窗合成 + 打包 | `compd/src/objects.rs:994`（`whole = true`）、`2525` pack | 2.9 MB 读 + 2.9 MB 写 |
| 内核落 framebuffer | `kernel/src/syscall/sys_fs.rs:1253` | copy_from_user 2.9 MB + fb memcpy 2.9 MB |
| 驱动上屏 | `virtio_gpu/src/driver.rs:2218` `present_rect`（flip 路径） | clflush + TRANSFER + FLUSH + **全屏 SET_SCANOUT** + 镜像 2.9 MB + 第二次 TRANSFER + FLUSH |

即：**5 个同步 virtio 命令 + 两遍全窗镜像 + 一次宿主整屏重绘，只为一个矩形**；
一帧报 2 块 damage 就 ×2（每个矩形各自 `fb_blit` → 各自 `fb_present`，批内不合并）。

指针同病：`objects.rs:2684` `cursor_flush` 一次移动发两次 scanout（擦旧 26×21 + 画新），
每次同样是一组 5 命令 + 全屏翻转。指针“发涩”的根因在这里，不在 50 Hz 的 motion 节流。

## 2. 已落地改动

### 2.1 驱动：单扫描资源（`drivers/kernel/virtio_gpu/src/driver.rs`）

- `const SINGLE_SCANOUT: bool = true;`（:2220）——模式开关，改回 `false` 即回到旧翻页路径。
- `present_rect` 新增单缓冲分支（:2253）：`TRANSFER_TO_HOST_2D(r)` + `RESOURCE_FLUSH(r)` 后直接返回，
  不再 `SET_SCANOUT` 全屏翻页、不再 `copy_rect` 镜像、不再第二次 TRANSFER + FLUSH。
- init 不再分配第二张 4 MB 后备（:2975 `let second_rid = if SINGLE_SCANOUT { None } else { ... }`）；
  `setup_scanout_resource` 已经把 scanout 0 指向控制台/合成器写的那张 `resource_id`，无需再翻。
- 启动日志改为 `[virtio-gpu] single scanout resource; present = TRANSFER + FLUSH only`（:3014），
  现场可据此确认模式，而不是靠猜。

结果：**一个矩形 5 → 2 条同步命令，去掉 4.8 MB/帧镜像拷贝，去掉每帧一次宿主整屏重绘。**

### 2.2 compd：窗口稳定时按 DAMAGE 呈现（`userspace/services/compd/src/objects.rs`）

- `const DAMAGE_WINDOW_PRESENT: bool = true;`（:34）——行为开关。
- COMMIT 的整窗判定（:1014 起）：`stable` = 与 `presented` 表里的几何、焦点都一致；
  `whole = !(DAMAGE_WINDOW_PRESENT && dmg_capable && had_dmg && stable && !rects.is_empty())`。
  即只有「几何/焦点变了」「客户端没声明 damage 能力」「本帧没有 damage」才整窗，
  其余情况按 `SURFACE_DAMAGE` 的子矩形逐块呈现。
- 为什么可以这么做：ObjectUI 侧的 forma 后端本来就持有跨帧后备缓冲，只重画、只上报真正变化的图元
  （`objectui-forma/src/window.rs` 的 damage 差分）；compd 的 `img` 也是常驻全屏图，
  矩形外的装饰/阴影/内容已经在屏上，不需要每帧重铺。
- 与旧注释（“一次提交 = 一次整窗合成”，DWM 式可靠性论证）的关系：整窗路径**没有删**，
  它保留给几何/焦点变化、以及客户端不报 damage 的场景；只是不再作为每个 COMMIT 的默认。

### 2.3 主循环固定开销（`userspace/services/compd/src/main.rs`）

- 窗口列表惰性化（:277 `list_dirty`，:322 消费，:785 仅在“活动轮”置位）：
  空闲轮不再每轮 `list_body()` 造 JSON + 逐字节比较 + `clone()`。
  “活动”判据沿用既有的 `active`（有消息 / 有键盘字节 / 有鼠标报表）——窗口生灭、几何、焦点、栈序
  只可能由这三者驱动。
- 心跳时间检查抽样（:288 `if hb_tick % 64 == 0`）：`now_ms()` 是两次 `clock_gettime`，
  不再每轮都付；64 轮在忙时（1 ms 超时）与空闲（16 ms 超时）都约等于 1 s 一行，心跳节奏不变。

## 3. 实测（QEMU TCG，1920×1080，终端 1032×707，HID 连打 36 键）

| | presents | 呈现总耗时 | 每帧 | draw | pack | blit |
|---|---|---|---|---|---|---|
| 改前（旧驱动 + 整窗呈现） | 31 | 264 ms | 8.5 ms | 151 | 34 | 76 |
| 改后（单扫描资源 + damage 呈现） | 31 | 34 ms | 1.1 ms | 18 | 3 | 11 |

- 每帧 **8.5 → 1.1 ms（7.8×）**；其中 draw 151 → 18（整窗合成 → damage 合成），pack 34 → 3，blit 76 → 11。
- 指针：40 次移动的 cursor present 合计约 5 ms（≈0.1 ms/次），改前每次移动要付两轮全屏 `SET_SCANOUT`。
- 像素回归：同一交互（开终端 → 打字 → 移动指针）改前/改后逐像素比对，
  1920×1080 全屏仅 **71 个像素**不同，且全部落在顶栏时钟数字上；无残影、无漏画，
  标题栏/边框/阴影/圆角/任务栏均与旧实现一致。

## 4. 复现

```
node build.js build-gui          # 内核 + kmod + GUI 用户态 + 重打包 disk.img（约 3 分钟）
node D:/perf_gui.js <tag>        # 空闲 / 打字 / 指针三段场景，串口写 D:/perf_<tag>_serial.txt
node D:/cmp_ppm.js a.ppm b.ppm   # 逐像素回归
```

`perf_gui.js` 从 `perf_<tag>_serial.txt` 的 `[compd] hb` 行解析 `pr/pms/f/d/p/b/cp/cpms`，
所以衡量口径就是 compd 自己报的呈现耗时，不依赖外部时钟。

## 5. 剩余工作（原清单，状态已在下标逐条标注）

> 本清单写于第一刀落地时。第 2/3/4 条已落地（见 §7 表），第 1 条仍在「已实现、默认关闭、待重开验证」，
> 第 5 条仍未做。**当前真正的待办以 §11.8 为准**，本节只留作历史对照。

1. **`SYS_FB_MAP` 直写扫描内存**：把 fb DMA 缓冲以 ShmRegion cap 暴露给 takeover 属主，
   compd 用 `Image::from_ptr` 包住它直接合成，删掉 `pack` 与 `sys_fb_blit` 的 `copy_from_user`。
   当前每帧还剩约 0.6 ms 的两遍拷贝。需要新 syscall + 属主校验（否则任意进程都能上屏）。
   **【现状：编号已改为 `SYS_FB_MAP=756` / `SYS_FB_FLUSH=757`；`SCANOUT_DIRECT=false`，未重开验证——见 §11.8-3】**
2. **批内一次 flush**：同一轮多条 COMMIT / 多块 damage 合并成一对 virtio 命令。
   需要把「写内存」与「上屏」拆成两个系统调用（`fb_blit` 不再在尾部 `fb_present`），
   内核侧 `mark_dirty` 已经能并集，成本低但要改 ABI。
   **【已落地 · 见 §7 表第 1 行】**
3. **pid 随消息头**：去掉每条消息一次 `port_peer` 系统调用（`WireHdr.rsv` 3 字节不够，需协议版本 +1）。
   **【已落地 · `WIRE_HDR_LEN=28` + `PORT_OPT_WIRE_SENDER=4`，见 §7 表第 2 行】**
4. **客户端**：ObjectUI 已直接画进 shm（无需改）；只剩 `libvk` 的 `create_forma_surface_swapchain`
   还在整帧 `copy_from_slice`，改 `Image::from_ptr(surface.map, ...)` 一行即可，影响面仅 vk 测试程序。
   **【已落地 · 见 §7 表第 3 行】**
5. **硬件光标做成运行期开关**：驱动已实现 `UPDATE_CURSOR`（`driver.rs:13` 注释、`2158`），
   但要 `FORMA_HW_CURSOR=1` 之类开关——QEMU 的光标平面在 `screendump`/VNC 里不可见，
   而现有 UI 验收脚本强依赖 screendump。
   **【仍未做 · 见 §12 表】**

## 6. 风险与回滚

- **两个开关都在**：`SINGLE_SCANOUT` / `DAMAGE_WINDOW_PRESENT`，各改一行重新打包即可 A/B，
  不需要 revert 代码。
- 单扫描资源消掉了旧双缓冲的“指针幽灵”隐患（`driver.rs:2267` 那段注释描述的问题）：
  不存在“翻到一张过期的第二资源”这回事。
- damage 呈现的唯一风险是**客户端少报 damage → 屏上留旧内容**。当前判据要求客户端先声明
  `dmg_capable`（只有发过 `SURFACE_DAMAGE` 的客户端才算），且几何/焦点变化时回退整窗；
  回归手段是第 4 节的逐像素对比。
- 心跳节奏从“每轮”变“每 64 轮”：忙时仍约 1 s 一行，空闲时最坏 1 s 一行；若后续有人依赖更密的
  心跳，改 `% 64` 即可。

## 7. 落地：四项改造的实际结果（2026-12-09）

| 项 | 状态 | 落点 |
| --- | --- | --- |
| 2 批内一次 flush | **已落地并生效** | `vga::fb_flush` 按并集记账；compd `Objects::batch` / `flush_pending` / `flush_now` 把一个 COMMIT 里多块 damage 合成一次 flush |
| 3 pid 随消息头 | **已落地并生效** | `WIRE_HDR_LEN=28`、`WIRE_HDR_SENDER_OFF=24`；内核 `PORT_OPT_WIRE_SENDER=4` + `sys_ipc::stamp_wire_sender` 盖章；compd 读 `WireHdr.sender`，省掉每条消息一次 `port_peer` |
| 4 libvk swapchain 零拷贝 | **已落地，未跑 vk 用例** | `FormaSwapchain { borrowed: true }` + `Image::from_ptr(surface.map_ptr())`；`present_to_surface` 只 `commit()`，不再整帧 `copy_slice` |
| 1 `SYS_FB_MAP` 直写扫描内存 | **已实现，默认关闭** | `SYS_FB_MAP=751` / `SYS_FB_FLUSH=752`；`compd::ensure_vk` 的 `const SCANOUT_DIRECT: bool = false` 控制 |

### 7.1 直写为什么关掉

实测（探针 `D:/vanish4.js`）用户态直接写映射内存**不出现在屏上**：心跳里读回合成目标
能读到窗口内容（`fb(534,364)=0x00101318`），`screendump` 同坐标却是桌面底色；固定位置的
洋红标记也不上屏，`fb_flush` 返回 0。根源已查清：**这一轮启动根本没有走 virtio-gpu 驱动**。

- 启动日志：`src\display.rs@455: GOP framebuffer_base=0x80000000`，kmod 列表只有
  `ahci` / `virtio_blk` / `nvme`，没有 `virtio_gpu.kmod`；`kernel/src/main.rs:567` 走的是
  `vga::enable_framebuffer`（GOP 线性帧缓冲），`flush`/`flush_rect` 都是 `None`。
  也就是说 `drivers/kernel/virtio_gpu` 的 `TRANSFER_TO_HOST_2D` + `RESOURCE_FLUSH`
  **在本机一次都没执行**，`fb_flush` 只是记账。
- 而 GOP 帧缓冲此前被 `vmm::ensure_phys_mapping` 按 **WB（回写缓存）** 映射。
  设备 MMIO 用 WB 就是错的：脏行滞留在 CPU 缓存，由任意时机的回写落地，
  旧行会覆盖刚画好的新像素。

**本次修复**：新增 `vmm::map_physical_range_wc`（PAT1 = WC），`FramebufferConsole::from_boot_info`
改用它映射帧缓冲（失败才退回 WB）；`fb_blit` 尾部与 `present_rect` 各加一条 `sfence` 排空
写合并缓冲；`SYS_FB_MAP` 的用户别名改成非缓存（`map_user_range(..., uc=true)`）。

### 7.2 仍未修掉：新窗口“几秒后消失”

`D:/vanish4.js` 仍复现：开终端 + 开文件 → 点文件内容区 → 文件窗口只剩右边框，
底部 dock/顶栏/终端右侧条正常。已排除的方向（都做过实验）：

- 不是 z 序/面板抬升：`panel_restack` 已用 `is_desktop_panel()` 把壁纸面板排除，`o6:3` 恒为 z=0。
- 不是合成漏画：`present_vk` 的对象表打印显示 `surf z=13 blit=true`，绘制后读回
  `px(534,364)=0x00101318` 就是文件列表底色。
- 不是直写引入的回归：`SCANOUT_DIRECT=false`（走 pack + `fb_blit`）症状完全相同。
- 不是单窗口问题：`D:/quitest.js`（只开终端、点自己标题栏）`T0..T4` 的
  `px(600,400)/px(1200,400)/px(534,364)` 恒为 `#0e1014`，diff 全在正常量级。

现有硬证据指向**“屏面冻结”而不是“画错”**：`C7→C8` 只有文件那块矩形变化（300000 px），
`C8→C9`（拖动 6 步，指针应移动）**逐像素零变化**——顶栏、dock、终端右侧条、指针全都不动；
同一时刻 compd 心跳继续（`hb t=35 ... focus=14`）、`fb_probe` 仍读到窗口内容。
即：属主进程活着、内存里内容正确、屏面停更。WC 修复后这一现象仍在，说明还有第二条路径
让帧缓冲/显示脱钩，最可能是**同一物理页存在第二种缓存属性别名**（用户态那份 `fb_map` 映射
＋内核 `phys_win` 别名），或 QEMU 侧该 BAR 区的 dirty 跟踪被停掉。

下一步（原计划：先彻底删掉 `fb_map` 调用再跑 `vanish4`，隔离"双别名"变量）。
**【已作废】** §7.3 已把 `fb_map` 整条路径关掉（`SCANOUT_DIRECT=false`）后症状照旧，双别名假设不成立；
真正原因是走 GOP 帧缓冲按 WB 映射（§7.1）以及宿主侧只画那块没人再画的默认 VGA，见 §9、§10。
本节结论保留作排错记录，不要再按这里的"下一步"执行。

### 7.3 第三轮插桩：合成链是干净的，坏在“矩形上屏”这一步

`SCANOUT_DIRECT=false`（`fb_map` 根本没调用）之后症状照旧，所以“双别名”这条已作废。
这一轮把三处都打了点并逐一对照同一帧（`D:/vanish4.js`，复现点：终端 + 文件，点文件内容区
(900,181)）：

1. **绘制顺序**（`present_vk` 里按 window z 重排后的 surface 表）：
   `o6.2 z=0` → `o11.2 z=7`（终端）→ `o14.2 z=13`（文件）→ `o7.2 z=14`（dock）→ `o7.5 z=15`（顶栏）。
   文件在最上层，顺序正确。
2. **打包**：`pack (234,114,952,687) img=0x00101318 pack=0x00101318` —— 合成目标里
   (534,364) 是文件列表底色，打包后的缓冲**同值**，没有错位。
3. **上屏**：`fb_blit rc=0 (234,114,952,687)` —— 内核接受并写完（越界/未接管都会返回负数）。
4. 同帧 screendump：该区域是**终端**的画面（`#10140e` 底色 + 终端底边框），不是桌面、也不是文件。

也就是说：**内容对、拷贝对、系统调用返回成功，屏上却是下层的旧画面**。再补一次
`fb_blit(0,0,1920,1080)`（同一帧、同一块目标内存、同一个系统调用）后，下一帧屏上
文件窗口完整正确（`D:/K9.png`：标题栏、工具栏、App/Config/Home… 全部到位）。

结论：**非零原点的矩形 blit 会丢，整屏(0,0)的 blit 能上屏**。这条把方向从“合成器画错”
彻底排除了——compositor 这一侧现在有逐像素证据是干净的。剩下两种可能：

- 内核/驱动侧：`sys_fb_blit` 的分块 `copy_from_user`（`CHUNK=32 KiB`，
  `rows_per_chunk = 32768 / (w*4)`；w=952 时 8 行一块、共 86 块）在中途某块失败后
  静默返回 0 之外还有别的语义问题；
- 宿主侧：QEMU 对 virtio-gpu legacy（GOP）扫描输出的刷新只认整面更新，局部
  `TRANSFER`/写回不触发重绘（这正是“要补整屏才出来”的现场）。

验证手段（下一步）：把 `sys_fb_blit` 的每块返回值打出来（若中途有块返回负值就是内核侧）；
若全为 0，就量一次“只整屏 blit、不画局部”的帧，确认宿主只为整面刷新，然后把 compd 的
上屏策略改成“脏区合并 + 结构性变化整屏”，或让内核在每次 `present` 尾部补一条
`RESOURCE_FLUSH(0,0,w,h)`。

本轮所有实验代码已回退，镜像与源码一致（`disk.img` 11:18 重新打包）。

## 9. WHPX 下的实测：瓶颈是"往 VGA BAR 写像素"

环境确认：`boot/test/testlib.js` 默认 `-accel whpx`（TGC 只在 `FORMA_QEMU_ACCEL=tcg` 时用），
显示设备是 `-vga std`（Bochs VBE），帧缓冲 `0x80000000` 是**一块 PCI BAR**，不是 RAM。
WHPX 下 guest 写 MMIO 每 64B 一次 VM exit。

`node D:/perf_gui.js whpx2` 的实测（compositor 自报口径）：

```
WORKBENCH_AFTER_MS=10278
TYPE: presents=31 present_ms=153 每帧=4.94ms  fill=0 draw=7 pack=1 blit=138
MOVE: presents=1  present_ms=0   （指针走 cursor 平面：40 次移动共 4ms）
```

拆开看：**每帧 4.94ms 里 4.45ms 是 `fb_blit`**，合成（fill 0 / draw 0.2 / pack 0.03）不到 0.5ms。
打字一帧的 damage 是 `871x76`（264KB），264KB / 4.45ms ≈ 59MB/s —— 这正是 4125 次
64B MMIO 突发 × ~1μs exit 的量级。整窗重合成 952x687（2.6MB）≈ 40ms，就是"卡、不流畅"。
（`TYPE_WALL_MS=2024/36 键 ≈ 56ms` 不能当延迟用：harness 的 `key()` 自己 `sleep(55)`。）

所以：**合成器已经不是瓶颈，瓶颈是上屏用的那块内存是 MMIO。**

### 9.1 为什么之前"WB 快但会消失、WC 正确但慢"

同一个根因的两面：VGA 帧缓冲是 MMIO。

- WB 映射：store 留在 CPU 缓存里、不 exit（快），但回写时机不可控，
  旧 cache line 会把新像素覆盖 → 就是那个"窗口几秒钟后消失"。
- WC 映射（当前）：store 以 64B 突发直接发给设备，正确，但每突发一次 exit（慢）。

### 9.2 唯一的根治方向：把合成目标搬到客机 RAM

三种可能，按可行性排序：

1. **`virtio_gpu.kmod` 接管（推荐）**：virtio-gpu 的 2D resource 在客机 RAM 里，
   写像素不 exit，上屏靠 `RESOURCE_FLUSH`（`SINGLE_SCANOUT` 已经把它压成 2 条命令）。
   驱动代码、`enable_virtio_framebuffer`、`Kfn_gpu_cb_flush_rect` 全都在，缺的是"绑定成功"。
2. `-device ramfb`：帧缓冲直接是客机 RAM，但没有 VBE/GOP，loader 的 `framebuffer_base` 会丢。
3. 保持现状：接受 ~4.4ms/小帧、~40ms/整窗。

试过的一次（`FORMA_QEMU_VGA=virtio-gpu` → `-device virtio-gpu-pci`）：能启动
（`WORKBENCH_AFTER_MS=7388`，比 `-vga std` 的 10278 快），但
`[compd] compositor backend=vulkan target=1280x800 scanout=pack+blit`——
**kmod 没有接管**（仍是 pack+blit），且 compd 拿到的是 1280x800 而不是 1920x1080，
dock 点击坐标全错（`FAIL no terminal`）。即：设备换了、接管没成。

开关已留在 `testlib.js`（`FORMA_QEMU_VGA=virtio-gpu`，默认不变）。

### 9.3 接管需要先查清的三件事

> 三条已于同日查清，结论与修法见 **第 10 节**（一句话：驱动没问题，是机器上还挂着
> 一块默认 VGA，加上 virtio 设备没给 `xres/yres`）。

1. `virtio_gpu.kmod` 到底有没有被 phase 2 装载：串口里 `[KMOD]` 一行都没有
   （`load_manifest_modules` 的失败日志走 `dmesg::log`，可能没打到串口），
   先把这一段的 dmesg 打到串口才能判断是"没装载"还是"装载了但没找到设备"。
2. 驱动绑定的 PCI ID / BAR 是否与 `virtio-gpu-pci` 匹配，以及它是否要求
   `-device virtio-gpu-pci` 在 `-vga std` 之外**追加**（现在的写法是替换）。
3. 接管成功后 `1280x800` 的来路：compd 的 scene 尺寸取的是 loader 写的 config，
   换设备后 loader 可能回落到默认分辨率。



## 8. 诊断代码清理

本轮临时插桩已全部删除：`objects.rs` 的 `STAT_DBG`~`STAT_DBG5` / `present_vk` 对象表 /
`surf z=` / `after-draw` / `fb_probe` / `diag_marker`、`main.rs` 心跳里的 `probe fb` 与
洋红标记、`driver.rs` 的 `[vgpu] t ...`。`flush_now` 恢复为按矩形 flush（不再整屏）。

## 10. 打通 virtio 上屏：真正的原因是"还有一块默认 VGA"

第 9 节的三条待查全部查清，结论比预想的关键：之前所有"virtio 接管了但屏上不动"的现象
不是驱动的问题，而是**显示设备选错了**。

### 10.1 三件事的答案

1. **kmod 装载了，设备也找到了。** `kmod::load_manifest_modules` 补上 per-entry 串口日志
   后（`[KMOD] phase N: loading X slot=… / image bytes=… / loaded … calling init`），
   串口是干净的接管链：
   ```
   [KMOD] phase 2: loading virtio_gpu slot=3
   [vgpu-kmod] init entered
   [vgpu] pci found at bus=0x0 dev=0x4 fun=0x0
   [virtio-gpu] scanouts=1  edid preferred=0x7800438  display=0x7800438
   [virtio-gpu] console retarget OK
   [vgpu-kmod] init ok: framebuffer handed to kernel
   ```
   PCI 匹配没有问题（`find_virtio_gpu()` 按 vendor 0x1AF4+device 0x0010 扫 0:0–0:31），
   BAR 走 modern capability（BIR）+ legacy BAR0 兜底，回执全部 `0x1100 RESP_OK_NONE`
   （`SET_SCANOUT` / `TRANSFER_TO_HOST_2D` / `RESOURCE_FLUSH` 都没有被拒）。
2. **PCI/ID 与追加方式都不是问题；问题在"机器自己还挂了一块 VGA"。** q35/pc 上不给
   `-vga` 参数时，QEMU 会**自动补一块默认 std VGA**——所以"把 `-vga std` 换成
   `-device virtio-gpu-pci`"其实变成了**两块显示设备**。OVMF 的 GOP 绑在 VGA 上，
   客机接管后把像素刷进 virtio 资源，而窗口/`screendump` 显示的是那块**再没人画**
   的 VGA 控制台，于是画面永远冻在 bootloader 那一帧。这就是"接管成功但屏上不动"。
   修法：`-vga none` 显式关掉默认 VGA。
3. **1280x800 的来路：`GET_DISPLAY_INFO` 的宿主默认值。** 驱动按
   `GET_DISPLAY_INFO`（有 EDID 时用 EDID 首选时序）决定扫描资源尺寸；`-display none`
   下 QEMU 的 virtio 设备默认报 1280x800，驱动照它建资源，compd 就拿到 1280x800、
   dock 坐标全歪。修法：给设备显式 `xres=1920,yres=1080`，驱动随即报
   `edid preferred=0x7800438` / `display=0x7800438`（1920×1080）。

### 10.2 最终形态：`virtio-vga`（同一块卡，VGA 兼容 + virtio 2D）

试过两种单设备形态：

| 形态 | GOP | 开机 | GUI 上屏 |
| --- | --- | --- | --- |
| `-device virtio-gpu-pci,xres=1920,yres=1080 -vga none` | **BltOnly**（`framebuffer_base=0x0`，无线性帧缓冲） | 300s+（loader 每个字形都要走一次 virtio Blt） | 可用 |
| `-device virtio-vga,xres=1920,yres=1080 -vga none` | 线性 1920×1080（`0x80000000`，`pixel_format=Bgr`） | 8.7s | 可用 |

所以默认走 **`virtio-vga`**：它是一块卡同时提供 VGA 兼容层（OVMF 出线性 GOP，开机照旧快）
和 virtio-gpu 2D（RAM 里的扫描资源，GUI 上屏走 `TRANSFER + FLUSH`）。
`testlib.js` 的开关：`FORMA_QEMU_VGA=virtio-vga`（默认仍是 `-vga std`，flag 打开时才切）。
`FORMA_QEMU_VGA_MODE=append` 只用于 A/B 取证（会把 `-vga std` 一起挂上，画面必然冻住）。

### 10.3 实测（WHPX，1920×1080，同一场景 A/B）

打字 36 键（`node D:/perf_gui.js <tag>`，compositor 自报口径）：

```
-vga std    TYPE: presents=31 present_ms=153 每帧=4.94ms  draw=7  pack=1  blit=138
virtio-vga  TYPE: presents=32 present_ms=87  每帧=2.72ms  draw=9  pack=3  blit=43
```

拖动窗口 24 步（`node D:/dragperf.js <tag>`，整窗重合成的最坏场景）：

```
-vga std    DRAG: presents=14 present_ms=583 每帧=41.64ms  draw=68  pack=9   blit=503
virtio-vga  DRAG: presents=46 present_ms=430 每帧=9.35ms   draw=118 pack=29  blit=269
```

即：**拖动一帧 41.6ms → 9.35ms（4.5×，15fps→约50fps）；打字一帧 4.94ms → 2.72ms（1.8×）**。
剩下的成本几乎全在 `blit`（= `TRANSFER` + `FLUSH` 的同步往返 + 整块 memcpy）：拖动一帧
damage 接近整窗（约 2.7MB），宿主侧 memcpy 加两条同步 virtio 命令 ≈ 5.8ms。
`pack`/`draw` 已经是 0.6ms 量级。

画面核对：`D:/P2.png`（virtio-vga 打字后整屏，1920×1080，dock 在第 2 槽、36 个字符全在、
无残影）；`D:/V1.png`（刚进桌面的整屏）。

### 10.4 顺手修掉的编号碰撞

`SYS_FB_MAP=751` / `SYS_FB_FLUSH=752` 与既有 `SYS_SCHEDSTAT=752` 撞号，
`node build.js verify` 直接 FAIL。已改为 **756 / 757**（紧接 `SYS_LAST_SCHED=755`，
744/745 是 GLYPH 废止槽位按约定不复用）。现在 `verify` 通过：325 个编号唯一。

### 10.5 `-vga std` 不再是默认

> **2026-12-09 补记：本节已被 §11 改写。** 现在默认是**纯 `virtio-gpu-pci`**（连
> `virtio-vga` 的 VGA 兼容层也不要），`virtio-vga` 只作为 A/B 可选形态保留。

`testlib.js` 的 GUI 默认显示设备改成 **`virtio-vga,xres=1920,yres=1080` + `-vga none`**；
`-vga std` 只有 `FORMA_QEMU_VGA=std` 显式指定才会出现（A/B 对比专用）。
带 `gpu:'venus'|'virgl'` 的 3D 试验仍保持原来的 `virtio-gpu-gl-pci` + `-vga std`，
那条路径的扫描输出不归 kmod 管，改默认风险大。

### 10.6 `RESOURCE_FLUSH` 异步化：拖动再降 31%

以前每帧是"提交 → 忙等 used ring"两次（TRANSFER、FLUSH 各一次）。但
**`RESOURCE_FLUSH` 不读客机内存**——它只是让宿主把已经 transfer 好的纹理重画到扫描面，
回执对下一帧没有任何用处，所以没必要为它付一次 WHPX VM exit + 一次轮询。

实现（`drivers/kernel/virtio_gpu/src/driver.rs`）：

* 一页 DMA 切成 4 组 cmd/resp 槽（`FLUSH_ASYNC_SLOTS=4`），每槽 cmd 128B、resp 32B；
* `flush_slot_begin()` 先非阻塞 `drain_used()` 回收已回来的链，再轮转拿一个空闲槽；
* `flush_slot_kick()` 只负责挂描述符 + `notify_queue(0)`，**不等待**；
* `drain_used()` 里认领 `flush_slot_of_head[head]`，把槽还回来（同一张表也是
  "命令缓冲没回来之前不能重用"的唯一保证）；
* 4 个槽全在飞（宿主严重落后）时退回原来的同步提交，**不丢帧**；
* `TRANSFER_TO_HOST_2D` 保持同步：它是那条真正**读客机内存**的命令，异步化会让宿主
  拷贝期间被下一帧写坏（撕裂）。

实测（同一套探针，默认配置已经是 virtio-vga）：

```
打字 36 键   TYPE: presents=34 present_ms=47  每帧=1.38ms  draw=14 pack=4 blit=26
拖窗 24 步   DRAG: presents=46 present_ms=295 每帧=6.41ms  draw=50 pack=17 blit=223
```

对比 §10.3 的同步版（打字 2.72ms / 拖动 9.35ms）：**打字 −49%，拖动 −31%**；
相对最初的 `-vga std` 基线（4.94ms / 41.64ms）累计 **3.6× / 6.5×**。
画面核对：`D:/A1.png`（打字后）、`D:/A2.png`（拖到右下后，旧位置无残留、无半帧）。

### 10.7 下一轮还能做的（按性价比）

> **【已被 §11.6 / §11.8 取代】** 本节写于 `virtio-vga` 阶段，优先级判断已被分相测量推翻：
> 第 3 条"`TRANSFER` 异步化优先级不高"现在恰恰是**剩下最大的一块**（每帧同步往返 1.9–2.5 ms），
> 而第 2 条（拖动 damage 搬移）被判为 userspace 侧最大的一块。后续只读 §11.8，本节不再更新。

1. `compd` 的 `SCANOUT_DIRECT`（`SYS_FB_MAP` 直写扫描资源）可以重新打开试：以前失败是
   因为写的是 VGA BAR，现在是真 RAM。省掉 `pack` + `fb_blit` 两次 2.7MB 拷贝。
2. 拖动时 damage 是"旧窗 ∪ 新窗"，压缩空间靠 `compd` 的搬移路径（把窗口内容整块
   scroll，只重画露出的边条），而不是重合成整个窗口。
3. `TRANSFER` 也能异步化，但要配 2~3 张 framebuffer 轮流上交（否则宿主拷贝期间被写坏），
   代价是显存 ×N；以现在的余量看优先级不高。

## 11. 默认改回纯 `virtio-gpu`（不要 VGA 兼容层）+ shm 碎片化回退

§10 的形态选择停在 `virtio-vga`（同一块卡兼有 VGA 兼容层与 virtio 2D）。用户否掉了这条路线：
**默认挂 VGA 兼容层是倒退**——GUI 上屏本来就该走 virtio 的 2D resource，VGA 只是给 OVMF 出
线性 GOP 的拐棍。于是这一轮把默认收敛到纯 `virtio-gpu-pci`，并顺路修掉它暴露的两个问题。

### 11.1 loader：BltOnly 时不上屏，只走串口

纯 `virtio-gpu-pci` 下 OVMF 给的 GOP 是 `PixelFormat::BltOnly`（`framebuffer_base=0x0`、
`framebuffer_bytes=0`），没有线性帧缓冲。老 loader 会给每个字形发一次 virtio Blt，
开机直接掉到 300s+（§10.2 表里那一行）。

`boot/loader/src/display.rs`：

* `Display` 新增 `pub headless: bool`（`new()` 里 `false`）；
* `init()` 末尾 `self.headless = matches!(fmt, PixelFormat::BltOnly);`，并打一行
  `GOP BltOnly: no linear framebuffer, loader presents to serial only`；
* `self.gop = if self.headless { None } else { Some(gop) }`——`blt()` 里 `gop.as_mut()` 为
  `None` 直接返回，所有绘制仍写内存 shadow（串口日志照旧），只是不再上屏。

实测：该日志确实打出，且纯 `virtio-gpu` 的开机从 300s+ 回到 **`READY_MS=9138`**（1920×1080、
WHPX、1G 内存）。

### 11.2 默认形态

`boot/test/testlib.js` 的 GUI 默认现在是：

```
-device virtio-gpu-pci,xres=1920,yres=1080 -vga none
```

* `FORMA_QEMU_VGA=virtio-vga` → 回到 `-device virtio-vga,xres=1920,yres=1080 -vga none`（A/B）；
* `FORMA_QEMU_VGA=std` → 老 MMIO 路径，仅对比用；
* `gpu:'venus'|'virgl'` 的 3D 试验仍保留 `-vga std`（那条路扫描输出不归 kmod 管）。

### 11.3 纯 virtio-gpu + 1G 内存暴露的真问题：shm 要 8.29MB **物理连续**

1G 下 workbench 起不来：

```
[workbench] open_window failed: forma: shm create failed (-12) size=1920x1080
```

`SYS_SHM_CREATE` 对 1920×1080 的窗口面要 2028 帧（≈8.29MB）**一段连续物理内存**。补了失败
现场日志后是铁证（`D:/vg_p4_serial.txt`）：

```
[SHM] contig fail frames=0x7e9      # 要 2028 帧
[SHM] free frames=0x2f85a           # 还有 ≈760MB 空闲
[SHM] largest run frames=0x7c9      # 最大连续段只有 1993 帧 —— 差 35 帧
```

不是内存不够，是**碎片化**：内核 heap extent（`[PMM] contig frames=0x2000/0x2031` 两块
32/34MB）、loader shadow、驱动 fb 把 MAP 切碎，最大空洞差 35 帧。同一镜像 `-m 2G` 时
`READY_MS=10212`、正常进桌面——因为 2G 里还留着一段 8MB 以上的连续空洞。

### 11.4 修法：三级连续回退 + 逐帧散页

`kernel/src/ipc/shm.rs`：

1. **连续分配三级回退**：`ContigOnNode(frames, numa_node)` → `Contig(frames)` →
   `ContigBelow(frames, 4G)`。NUMA 钉核只是亲和性优化，不该成为失败原因。
2. **全失败则散页（scatter）**：逐帧 `FrameKind::Any` 分配，帧表存进 `ShmRegion.scatter`
   （`phys` 置 0）。`shm_map_current` 本来就是逐帧 `map_user_frame`，所以用户态看到的
   仍是**一段线性 VA**，程序无感；差别只在物理页不连续。
3. 帧表的生命周期全程收口：`shm_try_free` 返回 `(phys, frames, Vec<u64>)`，
   统一由 `shm_reclaim()` 归还；`shm_resize` 对散页区域改成**尾部追加/弹出帧**（不搬内容，
   比连续块那次"新块+拷贝"更省）。
4. `shm_attrs` 对散页区域返回 `phys=0`（表示"不能直接当 DMA 缓冲"）；目前只有 ipctest 用它，
   GUI 路径不依赖。

1G 实测：`[SHM] scatter fallback frames=0x7e9` → `WORKBENCH READY`，桌面完整
（`D:/P5.png`：5 个图标、dock、时钟、1920×1080 全对）。

### 11.5 更正："散页比连续慢 3 倍"是测量噪声，不是散页的锅

> 这一节是本轮重新测过之后对上一版的**更正**。原来那句"1G 散页 21.59ms vs 2G 连续 7.53ms"
> 是各跑一次得到的，两次的 present 次数（22 vs 40）和 damage 面积都不同，不可比。多次
> 复跑同一配置，同一套探针给出 7.5ms / 11.6ms / 22.9ms / 35.8ms 四个不同的"每帧"值，
> 波动全在 compositor 合并帧的方式上。

真正可比的只有**内核侧分相计时**（`driver.rs` 的 `PD_*`，每 32 次 present 打一组累计）：

```
1G 散页 backing : tot=112514µs  cf=12545µs  tr=79816µs  fl=22200µs   （32 次 present）
2G 连续 backing : tot= 79311µs  cf= 9395µs  tr=59342µs  fl=13835µs   （32 次 present）
```

拆成每帧：**TRANSFER ≈ 1.9–2.5ms、FLUSH ≈ 0.4–0.7ms、clflush ≈ 0.3–0.4ms**，散页与连续
的差别只落在"矩形面积"上——散页并不额外收钱。所以 §11.6 原来列的两条（run 列表、
2MiB backing）**都治不了卡顿**，已作废；散页的价值只有一条：**1G 内存也能把桌面拉起来**。

### 11.6 真正的瓶颈：同步的 `TRANSFER_TO_HOST_2D`（每帧 1.9–2.5ms）

`TRANSFER` 是唯一**读客机内存**的命令，所以它必须同步：提交 → 等宿主把这块矩形从客机
RAM 拷进它的 pixmap → 回执。WHPX 下一次 VM exit 往返 + 一次 1–2.9MB 的宿主 memcpy，
就是那 2ms 的来源；`RESOURCE_FLUSH`（不读内存）上一轮已经改成异步发射，省下的是另外那一半。

两条能真正消掉它的路，按可行性排：

1. **零拷贝扫描输出（blob resource）**——客机内存直接当扫描后端，连 TRANSFER 都不用。
   **本机不可用**：QEMU 11.0.50 上给 `virtio-gpu-pci` 加 `blob=on` 会直接拒绝启动：
   `-device virtio-gpu-pci,...,blob=on: need rutabaga or udmabuf for blob resources`。
   Windows 宿主没有 udmabuf/rutabaga，这条路要等宿主换成 Linux + rutabaga。设备特性位
   也印证了这一点：`dev_features=0x0000010130000002`，`RESOURCE_BLOB`（bit4）根本没亮
   （`negotiated=0`，VIRGL/EDID/BLOB 全没谈到）。
2. **`TRANSFER` 异步化 + 双缓冲翻页**：两张 resource 轮流上交，第 N 帧踢 TRANSFER 就返回，
   等的是第 N-2 帧的回执（那会儿早完了），往返延迟被两帧摊掉。代价是 fb 显存 ×2，
   并且翻页要 `SET_SCANOUT`（也可异步）。§10.7 里把它排在"优先级不高"，现在看它才是
   剩下的最大一块。**【已实测否定，见 §13】**：客机侧确实能省 2ms，但宿主收不进去，
   并且双缓冲要"镜像 + 两份 TRANSFER"，只会更差。

### 11.7 本轮实际落地的改动

1. **关掉 present 前的 `clflush`**（`PRESENT_CLFLUSH = false`）。x86 的 CPU cache 对物理
   内存读取是一致的，WHPX 下 QEMU 读的就是同一块物理页，这条是历史保险；整窗 2.9MB
   每帧白付 0.3–0.4ms。正确性核对：`D:/P8.png`（启动整屏）、`D:/T9.png`（终端里打满
   `abcdefghijklmnopqrstuvwxyz0123456789`，36 个字符全在、dock 高亮、无缺行/残影）。
2. **分相计时留存**（`PD_DIAG=false` 时只累计不打印）：下轮做异步 TRANSFER 时直接打开
   开关就能 A/B，不用再插桩。
3. `virtio-gpu-pci,blob=on` 的试验已回滚（QEMU 拒绝启动），`testlib.js` 保持
   `virtio-gpu-pci,xres=1920,yres=1080`。

### 11.8 下一轮（按性价比，已按测量重排）

1. ~~双缓冲 + 异步 `TRANSFER`~~（目标：每帧再省 1.5–2ms）。**【已落地并实测否定，见 §13】**，代码保留、`XFER_ASYNC=false`。
2. `compd` 拖动时的 damage 搬移（旧窗 ∪ 新窗 ≈ 整窗重合成，是 userspace 侧最大的一块）。
3. 宿主换 Linux + rutabaga 后再谈 blob 零拷贝。
4. 内存策略：1G 靠散页回退能跑（桌面正确），但要让 present 面积小、帧率高，2G 更宽松。

## 12. 待办总表（本文件唯一权威口径，2026-12-09 收口）

行文到 §11 时，待办散在 §5、§10.7、§11.8 三处且互相矛盾；此表把它们合并成一份，**以本表为准**。

| # | 项 | 状态 | 收益 | 代价 / 阻塞 |
| --- | --- | --- | --- | --- |
| 1 | 双缓冲 + 异步 `TRANSFER` | **已试**：见证机无收益（§13）；实机"双缓冲已成立"，待做的是 page flip + vblank（§14） | 见证机：负优化，`XFER_ASYNC=false` 保留；实机：真 GPU 驱动到位后兑现 | 见证机的连续 8.29MB ×2 约束在实机不存在 |
| 2 | `compd` 拖动时 damage 搬移 | **已落地**（§16）：两阶段 + 边带合成，`DRAG_SHIFT = true` | 每帧成本改按"位移距离"而非"窗口面积"计；本机总量与整窗重画同量级 | 行序/次序/阴影外沿/指针残影四个坑已修 |
| 3 | `SCANOUT_DIRECT` 重开验证 | **已落地**（§15） | 拖动 present 13.7 → **3.5 ms**、打字 1.68 → **0.52 ms** | 关键是 `SYS_FB_MAP` 必须映射成**可缓存**，否则 UC 写反而 48 ms |
| 4 | 硬件光标运行期开关 | 未做 | 省软件指针合成与每帧搬移 | QEMU 光标平面在 `screendump`/VNC 不可见，需 `FORMA_HW_CURSOR` 类开关 |
| 5 | GUI 内存下限落进 `testlib.js` | 未做（只写在文档里） | 1G 走散页打折、2G 走连续快路径 | 需定默认策略 |
| 6 | blob 零拷贝 | 阻塞 | 彻底免掉 `TRANSFER` | QEMU 11 在 Windows 宿主需 rutabaga/udmabuf |
| 7 | vblank 节流 / `present(target_time, fence)` / `BUFFER_RELEASE` / direct scanout | 未做（详见 `docs/modules/gui-design.md` §5、§16.11） | 限帧、防止高刷新客户端按 commit 频率打满 | 内核尚无 vblank 计数与时间戳；direct scanout 在常驻桌面下不成立 |

衔接注意：第 1 项与第 7 项是同一问题的两个层次——**第 7 项管"什么时候上屏"（节奏），第 1 项管
"每帧上屏要不要等"（往返）**。只做节流会出现"有节奏但仍每帧等 TRANSFER"的伪优化，两者要一起设计。
**第 1 项已于 2026-12-09 实测否定，见 §13；不要再按"双缓冲救卡顿"去做。**

已作废 / 已落地的旧条目（不要再按原文执行）：§5 第 2/3/4 条（已落地）、§7.2 末尾"删 `fb_map` 隔离双别名"
（被 §7.3 作废）、§10.7 三条（优先级被 §11.6 测量推翻）、§11.5 的"散页慢 3 倍"（测量噪声）。

显示路径的现状（供其他文档引用）：默认 `-device virtio-gpu-pci,xres=1920,yres=1080 -vga none`，
**无 VGA 兼容层**；客机 RAM 里 1 张扫描 resource；每帧 = `pack` → `SYS_FB_BLIT`（内核并集 damage）
→ `SYS_FB_FLUSH`（同步 `TRANSFER_TO_HOST_2D` + 异步 `RESOURCE_FLUSH`，4 个槽轮转）；
`PRESENT_CLFLUSH=false`、`PD_DIAG=false`（计时照旧累计）；shm 三级连续回退 + 逐帧散页兜底。

## 13. 异步 `TRANSFER` 已实现并实测否定（2026-12-09 晚，WHPX 1G 1080p）

> **范围极重要**：本节所有数据都来自 QEMU/WHPX 见证机，**结论只对见证机成立**。
> 实机（线性 FB / 真 GPU）的双缓冲判断见 §14，两者不可互相推广。

### 13.1 做了什么

驱动侧把 `TRANSFER_TO_HOST_2D` 做成多槽异步发射：客机另划 1 页 DMA 当命令+回执槽，
`transfer_and_flush_rect_rid` 只 build + `notify_queue` 就返回，把"这块矩形能不能重写"
推到后面——ABI 新增 `Kfn_gpu_cb_prewrite(x,y,w,h)`，`fb_blit` 在写像素前回调驱动，
由 `wait_xfer_overlap` 只等**相交**的那几个槽（带 `CMD_TIMEOUT_US` 超时）。链路五处同步改：
`shared/abi/src/kmod.rs`、`drivers/kernel/support/src/lib.rs`、`kernel/src/core/kmod.rs`、
`kernel/src/graphics/vga.rs`、`drivers/kernel/virtio_gpu/src/driver.rs`。

### 13.2 分相数据（`PD_DIAG=true`，32 次聚合，hex→µs）

| 项 | 同步版（旧） | 3 槽异步 | 判断 |
| --- | --- | --- | --- |
| `tr`（TRANSFER kick） | 2.2 ms | 0.15–0.20 ms | 目标达成 |
| `xw`（写前确认） | 不存在 | ≈0 µs | 两帧摊掉了 |
| `fl`（FLUSH） | 0.4–0.7 ms | **1.7 ms** | 反而涨 3 倍 |
| 拖动每帧 | 9.35 ms | 12.17 ms | 净负收益 |

单槽版更差（`DRAG` 16.32 / 25.67 ms，`TYPE` 39.54 ms），原因清楚：只剩一个槽时相邻帧
必然争同一槽，`prewrite` 又要现场等它，回退成了"更贵的同步"。

### 13.3 为什么异步在见证机上救不动（**注意：这条不能推广到实机，见 §14**）

宿主（QEMU）一侧的 `TRANSFER` 内存拷贝与 `FLUSH` 重绘走**同一个 virtio 设备线程**，是串行
的半双工管道：客机少等 2ms 只是把排队往后推，管道吞吐不变，`fl` 那 1.7ms 就是排队外溢。
在这个见证机上，双缓冲还要多做"镜像 + 第二份 `TRANSFER`"，并且要两块**物理连续** 8.29MB
（`alloc_fb_dma` 不支持 scatter-gather），所以按 13.2 的管道模型只会更慢。**但这三条前提
在实机上全部消失**：翻页是改指针、缓冲在显存、没有 `TRANSFER`（§14）。所以 §12 第 1 项
的正确状态是"见证机上无收益、实机上仍然是目标形态"，不是"双缓冲没用"。

### 13.4 一个更值得注意的发现：`DRAG_WALL_MS` 在所有构建里都一样

三轮构建（旧同步、3 槽异步、单槽、回退后）的 `dragperf` 墙面时间全部是 **915–925 ms
（24 步移动）**。当时把这个当成"观感延迟没变"的证据，**这是错的**：`D:/dragperf.js`
每步 `sleep(25)`，24 步就是 600 ms 的探针自身节奏，加上 QEMU 每次注入 HID 报表的开销，
917 ms 是**探针的节拍**，不是系统的延迟。真正的指标是 `pms / presents`（每次上屏的
合成+搬运成本）和串口里的 `hb` 行。

同一条串口里还有一处对账不上的地方：某轮拖动 `pr=45 pms=618`，而 `b`(blit)=103、`d`(draw)=66，
差额约 450ms 没有任何计时覆盖。这部分在 §15 一并解决——它其实是 `pack`+`blit` 那条
"合成目标 → 打包缓冲 → fb_blit"的搬运链，只是记账点互相重叠。

### 13.5 结论与下一步

1. 驱动侧到这里为止：`PRESENT_CLFLUSH=false` + 异步 `FLUSH` 是已经拿到的全部收益，
   同步方式回到单 resource，**不再往"异步/双缓冲"投入**。
2. 真正的下一步是 userspace 的 damage 搬移（§12 第 2 项）：把拖动时的"旧∪新 ≈ 整窗重合成"
   改成整块 scroll + 只重画露出边条，把 **`pms` 的矩形面积** 压下来——面积才是宿主那条串行
   管道唯一计价的东西。
3. 同时给 present 补齐计时（compd 侧从 syscall 进入到返回，与驱动内 `tr/fl` 对齐），先把
   §13.4 那 10 ms 的"等"定位到具体一段，再决定还动哪里。

## 14. 实机形态：双缓冲在这套栈里的真实位置（2026-12-10，取代 §13 的推广结论）

### 14.1 为什么 §13 的结论不能带进实机

FormaOS 是要装实机的，QEMU/WHPX 只是见证机。三处结构性差异把 §13 的算术全部作废：

| | QEMU/WHPX 见证机 | 实机 |
| --- | --- | --- |
| 翻页 | `SET_SCANOUT` + 两条 resource，前面还压着 `TRANSFER` | 改 scanout base 指针，零拷贝 |
| 缓冲位置 | 客机 RAM（还要物理连续 ≤4G），宿主另存一份 pixmap | 显存 / iGPU 统一内存 |
| 上屏 | 每帧 `TRANSFER_TO_HOST_2D` 跨 VM 拷贝（按面积计价） | 无此拷贝；合成器直接写显存或整帧 `REP MOVSD` |

### 14.2 更正：**我们本来就是双缓冲**

这条必须写在最前面，否则会重复造一层：

- **GOP 路径**：compd 渲染到自己的 shm（**后台**），`SYS_FB_BLIT` 把脏矩形交给线性 FB BAR
  （**前台**）。这就是标准的 "render to back buffer + copy flip"，主流系统的 `dumb buffer`
  输出走的也是这个。
- **virtio 路径**：前台是宿主侧纹理，客机写的仍是 RAM 后台，`TRANSFER` 就是那次交付。
- 真正没做的不是"多一块缓冲"，而是 **vblank 节奏**（什么时候交付）和 **零拷贝翻页**
  （怎么交付，需要 i915/amdgpu 级 modeset 驱动）。

所以 §12 第 1 项的表述改成：**"双缓冲"已成立；待做的是把交付从"整帧/矩形拷贝"升级成
"page flip + vblank"**，那是真 GPU 驱动的工作，不是再分一块内存。

### 14.3 显存/内存账单（回答"会不会比别的系统高"）

| 模式 | 额外内存 | 说明 |
| --- | --- | --- |
| `direct-bar`（GOP，实机当前） | **0** | 后台就是 compd 的 shm，前台是 BAR |
| `texture`（virtio，见证机） | 0 | 前台在宿主侧，不计客机 |
| `flip`（真 GPU，将来） | 2 × 8.29 MB = **24.88 MB** VRAM | 1080p，两块扫描面 |

24.88 MB 在同类系统里是最省的一档：WDDM 的最低显存门槛就在 64 MB 量级，DWM 在 1080p 上
光桌面合成就吃几十 MB；Linux 全屏合成器（双缓冲 + 阴影/模糊）同量级。**之前"双缓冲很贵"的
印象来自 QEMU 的两个假约束（RAM 必须物理连续、每帧两份 `TRANSFER`），实机都不存在。**

### 14.4 契约落地（代码）

`kernel/src/graphics/vga.rs` 里把"前台怎么交付"显式化成 `PresentKind`：

- `texture` —— virtio 2D，present = `TRANSFER` + `RESOURCE_FLUSH`；
- `flip` —— 真 GPU，present = 换 scanout base，`flush_rect` 返回 1，内核交换 `pixels`/`pixels2`；
- `direct-bar` —— 线性 FB，没有 flip 原语，`flush_rect` 返回 0。

契约本身与后端无关：**渲染只写后台，present 一次性交给前台；后端若真的换了前台缓冲，
`flush_rect` 返回 1，内核负责交换缓冲指针**（这条 flip 钩子早就存在，只是之前没有后端用）。
启动时串口打 `[fb] present=<kind> backbuf=<yes|no>`，一眼能看出这台机器走的是哪条路。
将来接真 GPU 驱动时，只要实现 `flush_rect` 的 page flip（返回 1），上层 compd 一行不用改。

### 14.5 实机收益排序（按测量证据，不按直觉）

1. **vblank 节流**（内核先给时基）：实机上现在没有节奏，compd 按 commit 频率满负荷重合成，
   这是"卡"的第一嫌疑；需要内核 vblank 计数/时间戳 + `present(target_time, fence)`。
2. **compd damage 搬移**（§12 第 2 项）：拖动时旧∪新 ≈ 整窗，改成整块 scroll + 只重画露出
   边条。这条在实机与见证机上同时有效，是唯一"两边都赚"的改动。
3. **page flip + 三缓冲**：等真 GPU 驱动；收益是无撕裂与合成/扫描完全解耦，不是吞吐。
4. `blob` 零拷贝只剩见证机价值（QEMU 在 Windows 宿主需要 rutabaga/udmabuf），实机不需要。

## 15. 直写扫描输出打通：拖动上屏成本砍到 1/3（2026-12-10 实测）

### 15.1 起因

拖动时 `present` 的 78% 花在 `pack` + `blit`（`358/457 ms`，24 帧）：合成器把像素画进
离屏 image，再逐行拷进 `scene.pack`，再 `SYS_FB_BLIT` 拷进内核帧缓冲，最后驱动
`TRANSFER` 到宿主。前三步都是**同一块像素在三个地方各拷一遍**。`SCANOUT_DIRECT`
（合成目标直接借用 `SYS_FB_MAP` 映射的扫描输出）早就写好了，但 §7.3 时代因为
"写进去不出现在屏上"被关掉。

### 15.2 两个真问题（都不是"VIRTIO 不认这块内存"）

1. **`SYS_FB_MAP` 映射成了 UC（不可缓存）。** `sys_fs::sys_fb_map` 走
   `map_user_range(phys, pages, uc=true)`，那是给 MMIO 的习惯；可 virtio 2D 的扫描
   输出是**普通客机 RAM**（宿主 `TRANSFER` 读的就是这块物理页）。结果合成器每个像素
   都是一次 UC 写：`980×648` 一块从 3.2 ms 涨到 **48 ms**（`draw=768ms/24帧`），
   桌面看上去正确，但比原来还慢——"直写没收益"的印象就是这么来的。
2. 修法：改成 `uc=false`（可缓存）。x86 下宿主与客机 CPU 共享同一套 cache 一致性，
   不需要 `clflush` 兜底（`PRESENT_CLFLUSH=false` 仍然成立）。

### 15.3 实测（WHPX 1G 1080p，`dragperf` / `perf_gui`，同一镜像两种映射）

| 场景 | UC 映射（错） | 可缓存直写（现在） | 修前（pack+blit） |
| --- | --- | --- | --- |
| 拖动每帧 | **48–70 ms** | **3.48 / 4.45 ms** | 13.7–16.3 ms |
| 打字每帧 | 15.4 ms | **0.52 ms** | 1.68 ms |
| 24 帧拖动总 present | 770 ms | **167 ms** | 457–618 ms |

正确性:`D:/WB1.png` 整屏正常（桌面、图标、顶栏、dock 全在），启动 `READY_MS=7233`。
`[compd] scanout-map ptr=… stride=1920 geom=1920x1080 want=1920x1080` +
`[compd] compositor backend=vulkan target=1920x1080 scanout=direct-fb` 是自检行。

### 15.4 顺带纠正两条旧结论

- **§7.3「直写不生效」的真正原因不是映射错位**，而是当时还有别的路径混杂（双 resource /
  `fb_dma` 读到的物理页与 `TRANSFER` 源不一致）。现在单扫描 resource + 客机 RAM，
  直写与 `fb_blit` 完全等价，且少两次拷贝。
- **`DRAG_WALL_MS` 不能当性能指标**（§13.4 已更正）：探针自己 `sleep(25)`/步，
  24 步 ≈ 600 ms 是测量噪声的固定成分。以后看 `pms/presents`、`hb` 行的
  `d/b` 分量，以及实机上手感。

### 15.5 下一步

1. 直写已成立，`compd` 侧下一步就是 §12 第 2 项：拖动只重画"露出边条"（在扫描输出
   内存里整块 `memmove`，只重合成腾空区域），目标把 3.5 ms 再压到 1 ms 量级。
2. vblank 节流（§14.5 第 1 项）现在更有意义：上屏已经便宜，剩下的是"什么时候上屏"。

## 16. 拖动 damage 搬移：两阶段落地、默认开启（2026-12-10）

### 16.1 做了什么

`compd` 的 `present_vk` 增加一条"搬移"路径（`Shift { owner, id, ox, oy, nx, ny, w, h }` +
`Objects.shift`）：拖动是**纯平移**、尺寸不变、且被拖窗口是 z 序最上层（只数
`role::TOPLEVEL`，不能把 panel/dock 算进来）时，不重新合成整窗，而是两阶段：

1. **搬移**：在目标缓冲（直写时就是扫描输出内存）里把旧位置那整块像素
   `ptr::copy`（memmove 语义）搬进新位置——**必须早于任何合成**；
2. **补边**：合成只发生在"整块 damage 矩形 − 新矩形"的四条边带里，由
   `present_vk` 新增的 `clips: Vec<(i32,i32,i32,i32)>` 承担，新矩形那块像素任何
   quad 都不许再画上去。

`Drag` 里为此拆出两个字段：`rect` 是**按下时的基准**（`nx = sx + (指针 − grab)`，
逐帧推进会累加漂移，绝对不能动），`pos` 是"屏上那块像素**现在**在哪"，只在真正
`present` 过之后（`drag_flush` 末尾）才推进——在 `pointer_move` 里改 `pos` 会让
`drag_flush` 看到"旧 == 新"直接 return，整段拖动一个 `present` 都不做。

### 16.2 三个必须记住的坑（每一版都是实测打回来的）

1. **次序**：`memmove` 放在 fill/draw 之后 → 源块先被铺成底色，搬过去的是底色
   （`SI9.png`：整窗竖直条纹拖影）。
2. **逐行搬移的行序**：`ptr::copy` 只保证**单行内**的 memmove 语义，跨行重叠要
   自己控行序。向下移（`ny > oy`）必须**从最下面一行往上搬**，正序会把还没读的
   源行先覆盖掉（`S12.png`：一串斜向鬼影）。
3. **边带用 union 切，不用旧矩形切**：只用"旧矩形 − 新矩形"会漏掉新窗口外面那一
   圈阴影，留下上一帧的阴影外沿；正确口径是"整块 damage − 新矩形"，顺带把
   `SHADOW_PAD` 外扩区一起重画。
4. **指针残影**：搬移块里带着上一帧画在窗口内的指针像素，整块平移后在新位置留下
   一只旧箭头（`S13.png` 两个箭头）。修法是搬完之后对残影所在的 20×20 小矩形做
   一次常规合成（窗口内容按 texture 重画），代价可忽略。

### 16.3 实测（WHPX 1G 1080p，`dragperf`，同镜像四次采样）

```
presents=71 present_ms=102 每帧=1.44ms fill=2  draw=56  pack=1 blit=34
presents=59 present_ms=273 每帧=4.63ms fill=10 draw=102 pack=12 blit=71
presents=68 present_ms= 73 每帧=1.07ms fill=2  draw=56  pack=0 blit=30
presents=71 present_ms=156 每帧=2.20ms fill=8  draw=94  pack=0 blit=52
```

对照（关闭搬移时）：`presents=28 present_ms=133 每帧=4.75ms`。

**整段拖动的总合成时间与"整窗重画"同量级**（102–273 ms vs 133 ms，QEMU 噪声本身
就有 2× 波动），差别是**每帧工作量从"整窗面积"变成"边带面积"**：present 次数翻倍
（每步多一次 20×20 的指针补丁），单次成本明显下降。所以这条的价值在真机/高刷场景
下才兑现——它把成本与**位移距离**而不是**窗口面积**挂钩。打字路径未受影响
（`perf_gui`：36 键 0.50 ms/present，与 §15 的 0.52 一致）。

### 16.4 验收

`S14.png`：拖完 24 步的整屏——终端窗完整、标题栏/内容无残影、腾空区干净、只有一个
指针。当前镜像（`_build_s14.log`）即此版本，`DRAG_SHIFT = true` 默认开启。




