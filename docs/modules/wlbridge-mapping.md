# `wlbridge` 映射规格：Wayland → `wire`

> 版本：2026-12-03（W0 交付件）。上位文档：`gui-design.md v4.2` §2（`wire`）、§3（桥）、§11.2（档位）。
> 本文回答一个问题：**每个 Wayland 请求/事件，落到哪个 `wire` op，字段怎么对齐，映射不了怎么办。**
> 桥按本文实现；`wire` 侧不得为本文的方便而改语义（§1.5 规则 5）。
>
> **2026-12-06：搁置留档**。Wayland/X11 兼容层整体搁置（`gui-design.md` §17），本文**不驱动任何
> 当前工作**，仅作为恢复 W0 时的映射底稿。届时先按 §17.4 补 syscall 与 fd 白名单，再逐条核对本表
> ——上游 `wayland-rs` / 客户端版本漂移可能已让部分字段对不上。

---

## 0. 三条铁律

1. **桥只翻译 + 记账**，不做决策：摆放、Z 序、焦点、色彩、锁屏判定一律在 compd / sessiond。
2. **不可映射必须显式降级并回告客户端**（回一个语义等价的 wl 事件或协议错误），
   **不许沉默**——沉默在 Wayland 客户端侧表现为「卡住」，比报错更糟。
3. **`wire` 不为兼容加字段**。本文每个「缺口」只允许两种处置：补 `wire` 的 op（且原生也受益），
   或在桥侧降级并写进 §7。

---

## 1. 对象与命名空间

| 概念 | Wayland | `wire` | 桥的做法 |
|---|---|---|---|
| 对象标识 | `(client, id)`，服务端分配 | `object: u32`，**客户端分配** | 桥把自己的 `wire` 对象 id 与 wl id 做双向表；**不复用** wl id |
| 全局 | `wl_registry.global(name, interface, version)` | `GET_GLOBALS` → `{atom, interface, version}` | 桥只宣告它**真能翻译**的全局；不能翻译的不宣告（客户端自然不 bind） |
| 版本 | 客户端 `bind(name, interface, version)` | `BIND(obj, atom, version)` | 取 `min(客户端请求, 桥能力, compd 声明)`，`wl_registry.global` 里如实报低版本 |
| 生命周期 | 客户端 `destroy` / 服务端 `delete_id` | `DESTROY` + `object` 回收 | 桥维护引用计数；wl 对象销毁 → `wire DESTROY`（幂等） |
| 序号 | 无 | `seq` 单调 | 每条转发请求 `seq++`；`wire ERROR{op,seq}` 反查是哪个 wl 请求失败 |

**id 空间纪律**：桥给每个 wl 客户端开独立 `wire` 连接（一个 `HELLO`／一份对象表），
`client_id` = 桥自己分配的 u32，**不**透传客户端 pid 做身份（身份靠 cap + `SYS_PORT_PEER`）。

---

## 2. 表面与缓冲（P0）

### 2.1 `wl_compositor` / `wl_surface`

| Wayland | `wire` | 字段对齐 | 备注 |
|---|---|---|---|
| `wl_compositor.create_surface` | `surface CREATE` | 新 object | 1:1 |
| `wl_surface.attach(buffer, x, y)` | `surface ATTACH` | `buffer` → `buffer` object；`x,y` → `i32 x,y` | buffer 可为 null（解绑） |
| `wl_surface.damage(x,y,w,h)` | `surface DAMAGE` | 同序 4×i32；坐标是 **surface 本地** | 累计到 `COMMIT` 的 32 矩形上限 |
| `wl_surface.damage_buffer` | `surface DAMAGE` | 坐标先由桥按 `buffer_scale` 折算回 surface 空间 | 折算精度：整数；分数缩放时向外取整（多脏不欠脏） |
| `wl_surface.commit` | `surface COMMIT` | `flags.bit2`=帧边界 | 双缓冲语义由 compd 侧 `CONFIGURE`/`FRAME_DONE` 对齐，见 §4 |
| `wl_surface.set_buffer_scale` | `surface SET_SCALE` | `u32` fixed→整数 | HiDPI 只用整数缩放；分数缩放走 `fractional-scale`（P1） |
| `wl_surface.set_buffer_transform` | `surface SET_TRANSFORM` | 枚举 0–7 与 wl 一致 | 桥不做软件旋转；compd 不支持即回 `ERROR(ENOTSUP)` |
| `wl_surface.set_opaque_region` | `surface SET_OPAQUE` **(缺口 A1)** | region → 矩形列表 | 首版可降级为「全不透明」（只影响遮挡剔除，不影响正确性） |
| `wl_surface.set_input_region` | `surface SET_INPUT` **(缺口 A1)** | region → 矩形列表 | 首版降级为整表面可点；Qt 的 `setMask` 会因此多收点击，记为已知 |
| `wl_surface.frame(callback)` | `surface FRAME` | callback → `wire` 对象 id | `FRAME_DONE(callback)` 回来时桥发 `wl_callback.done` |
| `wl_surface.destroy` | `surface DESTROY` | —— | 先 detach，再销毁 buffer 引用 |

### 2.2 `wl_region`

| Wayland | `wire` | 备注 |
|---|---|---|
| `wl_region.add/ subtract/ multiply` | 桥内计算，**不下发** | 合成完再随 `SET_OPAQUE`/`SET_INPUT` 一次发出 |
| `wl_region.destroy` | 桥内释放 | 无 `wire` 对象 |

### 2.3 `wl_shm` / `wl_buffer`

| Wayland | `wire` | 字段对齐 | 备注 |
|---|---|---|---|
| `wl_shm.create_pool(fd, size)` | 桥：`SYS_FD_TO_SHM(fd)` → `ShmRegion` cap | fd 必须是 memfd 或 ShmRegion 视图 | 白名单外一律 `EPERM`（§3.3） |
| `wl_shm_pool.create_buffer(...)` | 桥内记账（pool 视图 + offset/size） | 不创建 `wire` 对象 | 首次 `attach` 时才建 `wire/buffer` |
| `wl_shm_pool.resize` | 桥内：重建视图 | 旧 buffer 引用的 region 继续有效 | 用引用计数，不做原地 resize |
| `wl_buffer`（被 attach 时） | `buffer CREATE_SHM(cap)` | `format/stride/offset/w,h` 原样进描述 | 同一 `(region,offset,w,h,stride,fmt)` 缓存复用，避免每帧重建 |
| `wl_buffer.release`（事件） | `buffer DESTROY` 由桥延迟执行；事件侧回 `wl_buffer.release` | 由 `wire BUFFER_RELEASE` 触发 | **释放权在 compd**，桥只转发 |
| `wl_buffer.destroy` | 引用计数减一 | —— | 客户端先销毁、compd 仍持有 → 等 `BUFFER_RELEASE` 再真释放 |
| `wl_shm.format`（事件） | 桥本地裁决 | 桥只宣告 compd 支持的格式 | 需要在 `WELCOME.features` 里带格式位图（**缺口 A2**） |

**格式集（首版）**：`ARGB8888`、`XRGB8888`；`rgb565` 只在不宣告 `ARGB8888` 的极端环境降级，
不做「宣告了但转码」（桥不读像素）。

### 2.4 `wl_callback`

| Wayland | `wire` |
|---|---|
| `wl_surface.frame` 产生的 callback | `surface FRAME` → `FRAME_DONE` 事件 |
| `wl_display.sync` | `display SYNC` → `SYNC_DONE{seq}` |

---

## 3. 窗口（P0）

### 3.1 `xdg_wm_base` / `xdg_surface` / `xdg_toplevel`

| Wayland | `wire` | 备注 |
|---|---|---|
| `xdg_wm_base.get_xdg_surface(surface)` | 桥内对象（不单独下发） | `xdg_surface` 是 wl 侧状态机 |
| `xdg_surface.get_toplevel` | `window CREATE(role=toplevel)` | role 由 wl 接口决定：`toplevel`/`popup` |
| `xdg_surface.get_popup(parent, positioner)` | `window CREATE(role=popup, parent)` + 桥算 `anchor/gravity` | positioner 的 `constraint_adjustment` 由桥按 compd 回的 `CONFIGURE` 结果模拟 |
| `xdg_toplevel.set_title` | `window SET_TITLE` | UTF-8 截断到载荷上限 |
| `xdg_toplevel.set_app_id` | `window SET_STATE{app_id}`（并入） | 首版塞进 `SET_STATE` 扩展字段；无独立 op |
| `xdg_toplevel.set_min_size / set_max_size` | `window SET_STATE{hints}` | **只是提示**；compd 可拒（见 §5） |
| `xdg_toplevel.set_maximized / unset_maximized` | `window SET_STATE{maximized}` | 请求；结果看 `CONFIGURE` |
| `xdg_toplevel.set_fullscreen(output)` | `window SET_STATE{fullscreen, output}` | output 用 `wire` 的 output atom |
| `xdg_toplevel.set_minimized` | `window SET_STATE{minimized}` | compd 侧只记账，不上屏 |
| `xdg_toplevel.show_window_menu` | `window MOVE_REQUEST{menu}` | 菜单由 compd 画（SSD）；桥不实现 |
| `xdg_toplevel.move(seat, serial)` | `window MOVE_REQUEST{move}` | 交互式拖动交给 compd（`serial` 不透传） |
| `xdg_toplevel.resize(seat, serial, edges)` | `window MOVE_REQUEST{resize, edges}` | 同上 |
| `xdg_toplevel.set_decorations`（KDE 扩展） | `window SET_DECORATION{ssd|csd}` | 与 `zxdg_decoration_manager_v1` 同源 |
| `xdg_toplevel.destroy` | `window DESTROY` | 先关 surface，再销毁 window |
| `xdg_surface.ack_configure(serial)` | 桥内：`seq` 回执 | `CONFIGURE` 的 `serial` 由桥生成，**不**等于 wl serial |

**事件方向**

| `wire` 事件 | wl 事件 | 说明 |
|---|---|---|
| `CONFIGURE{serial,w,h,state[]}` | `xdg_surface.configure(serial,w,h,states)` | `serial` 必须单调且与 `ack_configure` 对得上 |
| `CLOSE_REQUEST` | `xdg_toplevel.close` | 桥收到即转，客户端自己决定退不退 |
| `CONFIGURE_POPUP{x,y,w,h,anchor_rect}` | `xdg_popup.configure` | 位置来自 compd 的摆放结果 |

### 3.2 configure 序列（最容易错的地方）

```text
客户端 commit（无 window 内容）
  → 桥：wire window CREATE + surface COMMIT
  → compd：CONFIGURE(serial=1, w,h, none)
  → 桥：xdg_surface.configure(serial=1, w,h, [])
  → 客户端 ack_configure(1) + 重绘 + commit
  → 桥：surface ATTACH + COMMIT，并把 ack 记为 applied
  → compd：首帧上屏 → FRAME_DONE(serial=1)
```

规则：

1. **未 ack 不发下一帧**：桥在 `ack_configure` 前收到的 `CONFIGURE` 排队，只保留最新（旧的作废）。
2. **尺寸冲突**：compd 强制 tiling 时可能给出与客户端 `set_min_size` 不符的尺寸；
   桥**如实下发**（`set_min_size` 只作提示），客户端可拒绝 → 桥把「拒绝」翻译成
   `MOVE_REQUEST{float}`（请求浮动），由 compd 裁决。**不许桥自己改尺寸**。
3. `serial` 只在 wl 空间内单调；`wire seq` 与它无关，别混用（混用会导致 ack 对错帧）。

### 3.3 其余窗口 role

| role | 来源 | 谁能建 |
|---|---|---|
| `toplevel` / `popup` | `xdg-shell` | 任何客户端 |
| `panel` | `layer-shell`（P1） | 系统 UI（`svc:ui` 授权名单） |
| `lock` | `ext-session-lock`（P1） | **仅 sessiond 的 socket**；其他连接拿到 `EPERM` |
| `menu` / `tooltip` / `notification` | 桥内部由 `popup` 降级产生 | 普通客户端，受策略约束 |

---

## 4. 输入（P0）

### 4.1 `wl_seat` / `wl_pointer`

| Wayland | `wire` | 字段对齐 |
|---|---|---|
| `wl_seat.get_pointer` | `seat GET_POINTER` | —— |
| `wl_pointer.set_cursor(serial, surface, hot)` | `seat SET_CURSOR` | 光标 surface 走正常 `surface` 路径；hot 坐标原样 |
| `wl_pointer.enter/leave`（事件） | `POINTER_ENTER/LEAVE` | `surface` 用 wl id 反查；`(x,y)` 是 surface 本地 fixed→整数 |
| `wl_pointer.motion` | `POINTER_MOTION` | 时间戳单调（`wire` 用 u64 µs） |
| `wl_pointer.button` | `POINTER_BUTTON` | evdev code + state；`serial` 桥自己生成并记住 |
| `wl_pointer.axis`（`axis_source`/`axis_stop`/`axis_discrete`/`axis_value120`） | `POINTER_AXIS` | `value120` 优先保精度；`axis_stop` 作为 `frame` 内的标志位 |

### 4.2 `wl_keyboard`

| Wayland | `wire` | 字段对齐 |
|---|---|---|
| `wl_keyboard.keymap(format, fd, size)` | `KEYBOARD_KEYMAP(shm cap)` | XKB v1 文本，**cap 代替 fd**；桥把 compd 给的 cap 直接转成 fd 给客户端（白名单内） |
| `wl_keyboard.enter/leave` | `KEYBOARD_ENTER/LEAVE` | 与 pointer 同 |
| `wl_keyboard.key` | `KEYBOARD_KEY` | keycode（evdev+8 的 wl 约定由桥换算）+ state + serial |
| `wl_keyboard.modifiers` | `KEYBOARD_MODIFIERS` | 原样位域 |
| `wl_keyboard.repeat_info` | `KEYBOARD_REPEAT` | 速率/延迟由 compd 策略给（`SET_STATE` 里带），不在桥里定 |

**焦点归属**：`enter/leave` 由 compd 的焦点决策驱动，桥**只转发**；桥绝不自己判断谁是焦点。

### 4.3 触摸（P1 后）

| Wayland | `wire` |
|---|---|
| `wl_seat.get_touch` + `touch.down/up/motion/frame/cancel` | `seat GET_TOUCH` + `TOUCH_*`（与 pointer 同构） |

---

## 5. 剪贴板与拖放（P1）

`wire` 现有 `data OFFER/ACCEPT/RELEASE` 三个 op **只能表达「谁持有选择」**，不能搬内容。

| Wayland | `wire` | 说明 |
|---|---|---|
| `wl_data_device_manager.get_data_device(seat)` | `data OFFER`（绑定座位） | —— |
| `wl_data_device.set_selection(source)` | `data OFFER{mime[], owner}` | 只传 MIME 列表与持有者，不传内容 |
| `wl_data_device.selection`（事件） | `DATA_SELECTION{mime[], owner}` | 桥把它转成 `wl_data_offer` |
| `wl_data_device.start_drag(...)` | `data ACCEPT{action}` + `wire window`（拖影） | 拖影是 `role=popup` 的 window |
| `wl_data_offer.accept(serial, mime)` | `data ACCEPT{mime}` | —— |
| `wl_data_offer.receive(mime, fd)` | `DATA_REQUEST{mime}` → 内容经 `ShmRegion` cap 回来 → 桥写成 fd | **缺口 B1：需补 `DATA_REQUEST` / `DATA_SEND` / `DATA_CANCEL` 三个 op** |
| `wl_data_offer.destroy` | `data RELEASE` | 引用计数 |
| `wl_data_source.send(mime, fd)` | `DATA_SEND(shm cap)` | 反向同上 |

> **B1 是 P1 的硬前置**：不补这三个 op，剪贴板只能宣告「有内容」而不能真拷。
> 补法是纯增量（段尾追加），原生应用同样受益（`wire` 原生剪贴板也要搬内容）。
> 首版 MIME 只保证 `text/plain;charset=utf-8` 与 `image/png`。

---

## 6. 其余接口

### 6.1 P1

| 接口 | 映射 | 降级/缺口 |
|---|---|---|
| `zwp_text_input_v3` | `ime ENABLE(port_cap)` / `SET_CURSOR` / `DELETE_SURROUNDING`；`preedit_string`/`commit_string` 走 `IME_*` 事件 | `ime` 现有 op 不够表达 `content_hint`/`content_purpose`，**缺口 B2**（并入 `ENABLE` 字段即可，不改消息布局） |
| `wp_fractional_scale_v1` | `surface SET_SCALE`（分数走定点 8.8） | 需 `wire` 支持定点缩放；不支持时回 `wl_surface.preferred_buffer_scale`（整数）并**明确降级** |
| `wp_viewporter` | `surface ATTACH{src,dst}` 扩展字段 | 缺口 A3：`ATTACH` 加 `src/dst` 两组矩形 |
| `wp_presentation` | `surface FRAME` 的 `FRAME_DONE` 带 `presented_us` + `refresh_ns` | 需 `FRAME_DONE` 载 `presentation` 结构（缺口 A4） |
| `zxdg_decoration_manager_v1` | `window SET_DECORATION` | compd 拒绝 → 桥回 `client_side` 结果，**不许沉默** |
| `zwlr_layer_shell_v1` | `window CREATE(role=panel|menu|notification)` | 只对授权客户端开放；`exclusive zone` 由 compd 策略解释 |
| `ext_session_lock_v1` | `window CREATE(role=lock)` | 只有 sessiond 的 socket；其余 `EPERM`，compd 复检 `svc:session` cap |
| `zwp_relative_pointer_v1` | `POINTER_MOTION{dx,dy}` 增量字段 | 缺口 A5（也可桥内差分，零成本） |
| `zwp_pointer_constraints_v1` | `seat GET_POINTER{lock|confine}` | 锁定/ confine 由 compd 执行；桥只传意图 |

### 6.2 P2

| 接口 | 映射 | 备注 |
|---|---|---|
| `zwp_linux_dmabuf_v1` | `buffer CREATE_GBUF(cap)`；fd → `SYS_FD_TO_GBUF` | 依赖 G 线 + `gbuf` 导出；modifier 协商未定（§15.10） |
| `wp_drm_syncobj` / `linux-drm-syncobj-v1` | `fence`（port 消息型） | 内核需 fence 对象；A0 之后 |
| `zwp_tablet_v2` | `seat GET_TABLET`（缺口 A6） | 压感笔优先级最低 |
| `wp_color_management_v1` | `surface SET_COLOR`（已存在） | 只保 sRGB/线性；HDR 另立项 |
| `wp_commit_timing_v1` | `surface COMMIT{deadline_us}` | 缺口 A7 |
| `wp_content_type_v1` | `window SET_STATE{content_type}` | 视频/游戏提示，纯策略输入 |
| `wp_tearing_control_v1` | `window SET_STATE{tearing}` | 仅全屏直扫时生效 |
| `wl_drm` / `zwp_eglstream` | **不映射** | 桥不宣告；客户端自动回退 `wl_shm` 或 dmabuf |

---

## 7. 不可映射 / 降级清单（必须写进用户可见文档）

| # | 项 | 处置 | 用户可见后果 |
|---|---|---|---|
| D1 | `wl_surface.set_input_region` | 首版整表面可点 | 带 mask 的窗口，透明区也会吃点击 |
| D2 | `set_opaque_region` | 首版视为全不透明 | 仅影响遮挡剔除，可能多合成一点 |
| D3 | `wl_subsurface`（无对应） | **不支持**：subsurface 请求回 `ERROR(ENOTSUP)` | 用 subsurface 内嵌子窗口的程序（少数 GTK 组件）会失败；Qt raster 主路径不用 |
| D4 | `set_buffer_transform` 非 0 | compd 不支持即 `ERROR(ENOTSUP)` | 旋转的媒体播放器需自行旋转（多数默认已转） |
| D5 | 分数缩放 | 降级为整数 scale，如实回告 | 非 100%/200% 缩放下略糊 |
| D6 | `xdg_toplevel.set_min_size` | 只作提示 | 强制 tiling 时窗口可能被压得比客户端要求小 |
| D7 | 剪贴板 | 依赖 B1 缺口 | B1 未补前，剪贴板只能「看得见、拿不走」 |
| D8 | `axis_value120` 高精度 | 保留；旧客户端走 `axis` 整数 | —— |
| D9 | `wl_drm`/EGLStream | 不宣告 | 客户端回退 shm/dmabuf |

**长度上限**：`wl_surface.damage` 累计超 32 矩形 → 退化为整窗脏（合并不拆消息）。

---

## 8. 错误与断连

| 场景 | wl 侧 | `wire` 侧 |
|---|---|---|
| 客户端协议错（非法 id/越界） | `wl_display.error` + 关连接 | 桥内部记账错误，**不发** `wire ERROR`（是桥的锅就修桥） |
| compd 回 `ERROR{op, ENOENT/EEXIST}` | 桥转成 `wl_display.error(protocol_error)` 并关该客户端 | 只断这一个客户端 |
| compd 回 `ERROR{op, EPROTONOSUPPORT}` | 桥记降级日志，**不断开** | 与 `wire` 语义一致（未知 op 非致命） |
| compd 死（`EPIPE`） | 所有桥的 socket 断开 | 桥自己也退出，等 sessiond 重启；客户端看到「compositor 崩了」 |
| 桥死 | 客户端 socket 断开 | 与上面同一种体验（不区分，避免泄漏内部结构） |
| 单客户端卡住（不读事件） | 桥限流：事件队列上限 + 丢弃帧类事件 | 见 `wire` 事件背压分类（§15.4） |

**断连必须做的事**：释放该客户端所有 `wire` 对象、关闭其 fd、撤销其 clipboard 持有权、
不留悬空 surface（否则 compd 侧会一直等 `FRAME_DONE`）。

---

## 9. 验收（每条映射都要有用例）

| 编号 | 用例 | 判定 |
|---|---|---|
| M0 | `wire-trace` 抓一段 Qt raster 启动 | 每个 wl 请求都有对应 `wire` op，**无未知 op** |
| M1 | 窗口 resize 20 次 | `configure` 序列不丢、不重、ack 与帧对得上 |
| M2 | 键鼠各 1000 事件 | 顺序与时间戳单调，无丢键；`enter/leave` 与焦点一致 |
| M3 | shm 缓冲 attach/release 1000 次 | 无泄漏（`wire` 对象数回到基线），CPU ≤5% |
| M4 | 客户端强杀 | compd 侧对象归零，无悬挂 surface |
| M5 | compd 强杀 | 桥退出，客户端收到 socket 断，重启后能重连 |
| M6 | 剪贴板（B1 之后） | 文本双向；图片单向 |
| M7 | 三档降级 D1/D3/D5 | 客户端拿到明确的错误或回告，不出现静默卡死 |

---

## 10. 待补 op 汇总（A2 冻结前的窗口期一次补完）

| 缺口 | 需要的 `wire` 增项 | 原生是否受益 |
|---|---|---|
| A1 | `surface SET_OPAQUE` / `SET_INPUT`（矩形列表） | 是（原生也要设输入区） |
| A2 | `WELCOME.features` 带像素格式位图 | 是 |
| A3 | `ATTACH{src,dst}` 视口矩形 | 是（视频缩放） |
| A4 | `FRAME_DONE` 带 `presented_us/refresh_ns` | 是（帧调度） |
| A5 | `POINTER_MOTION{dx,dy}` 或桥内差分（零成本，优先后者） | 否 |
| A6 | `seat GET_TABLET` + `TABLET_*` | 是（压感） |
| A7 | `COMMIT{deadline_us}` | 是（低延迟） |
| B1 | `data DATA_REQUEST/DATA_SEND/DATA_CANCEL` | 是（原生剪贴板） |
| B2 | `ime ENABLE{content_hint,content_purpose}`（字段并入，不改布局） | 是 |

> 原则：**加字段优先，加 op 次之，改布局禁止**。A5 走桥内差分，不给 `wire` 加负担。

---

## 附：一页速查

- 请求方向：wl 请求 → `wire` op（`0x1_` surface、`0x2_` window、`0x3_` buffer、`0x4_` seat、`0x5_` data、`0x6_` ime）。
- 事件方向：`wire` 事件（`0x8000|op`）→ wl 事件；`serial` 只在 wl 空间里单调。
- 桥不宣告自己翻译不了的全局：客户端自然回退，比宣告了再报错干净。
- 不读像素、不做摆放、不定焦点、不判锁屏：这四件事一件都不许在桥里做。
- 降级必须回告；断连必须回收；`wire` 不为兼容改语义。
