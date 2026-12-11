# 0012 compd 能力缺口清单（2026-12-10 审计）

本文件是一次按代码审计得出的 `compd` 尚缺能力的清单，口径是"用户能感知 / 生态能撞上"，
不是"和 GNOME 比功能多"。每条都给了代码依据与当前状态，后面按 §5 的顺序推进。

审计对象：`userspace/services/compd/src/{main.rs,objects.rs}`（46KB / 150KB）、
协议定义 `userspace/libs/libwire/src/proto.rs`。

## 1. 窗口管理（最大一块）

| # | 缺口 | 代码依据 | 影响 |
| --- | --- | --- | --- |
| 1.1 | ~~没有最小化~~ 已做（§6.21.1）：`window::state::MINIMIZED` 进 z 序与任务栏过滤 | `SET_STATE{MINIMIZED}` 后窗口不参与合成、dock 上仍留一个可点回来的条目；`restore` 回到原几何 | dock 点窗口不再是 `DESTROY`，"收起来再点回来"成立 |
| 1.2 | ~~`role=popup` 语义被复用~~ 已做（§6.21.2）：桌面判据改成"`role∈{POPUP,PANEL}` **且** `x=y=0` **且** `w≥screen.w` **且** `h≥screen.h`"，其余当浮层（`SKIP_TASKBAR|NO_FOCUS`） | `desktop`/`is_float` 判据在 `objects.rs` 的 `window::role` 分支；浮层不进任务栏、不抢焦点、不参与吸附 | 下拉菜单/候选窗/工具提示有地方放了 |
| 1.3 | ~~无父子锚定~~ 已做（§6.21.3）：`move_window_to` 里 `parent == wid` 且子窗 `role∈{POPUP,MENU,TOOLTIP}` 时带动子窗 | `CREATE` 的 `parent@20` 现在真的参与几何；拖动父窗，菜单跟着走 | 菜单/候选窗不再留在原地 |
| 1.4 | ~~无 pointer confine/grab~~ 已做（§6.10）：`seat::GRAB/UNGRAB` + confine | 全仓 `confine` 零命中 | 全屏游戏、拖滚动条出界、拖拽选区都会跑出窗口 |
| 1.5 | ~~无 workspace / 吸附 / 窗口动画~~ 吸附（§6.9：半屏 + 四分之一屏 + 预览框）、工作区（§6.11：Alt+1..4 + 顶栏桌面指示点选）、吸附落位 / 切桌面滑入的缓动（§6.16.2 / §6.17）、**收起动画**（§6.25：局部快照缩到程序坞槽，30fps：包围盒底图 + 局部 flush）已做；还原方向仍是硬切（§6.25.3 说明为什么） | `workspace`、`animation` 零命中 | 收起有过渡，还原是硬切（缺"客户端先提交一帧"的时序契约） |
| 1.6 | ~~无 DND、无 clipboard/selection~~ 已做（§6.15 拖放 + §6.16 剪贴板）：`data::START_DRAG/EV_DROP/EV_DRAG_OVER` 与 `clip::SET/GET/EV_DATA` | 跨应用拖放（落点由目标自绘高亮）与文本复制粘贴都有通路 | 复制粘贴、拖文本进终端都可用 |
| 1.7 | ~~任务栏/程序坞只有文字标签~~ **已做**（§6.24.3）：`window::SET_ICON` + `EV_WINDOW_LIST` 追加图标块 + dockd 光栅化缓存 | 之前协议里没有"设图标"这条，外壳只能拿标题当标签 | 槽位现在是「图标 + 文字」；缩略图（窗口内容小图）仍未做 |

## 2. 输入

| # | 缺口 | 代码依据 | 影响 |
| --- | --- | --- | --- |
| 2.1 | **无 IME** | `text_input`/`preedit` 零命中 | 中文输入在 Workbench 里没有落点，最容易被第一时间撞上 |
| 2.2 | 键位表写死 | **已做**（§6.17.4）：内核 `platform/keyboard.rs` 的 `MAP_NORMAL/MAP_SHIFT` 之外加了 Dvorak 两张表，`LAYOUT: AtomicU8` 选表、Alt+Shift 切换 | 多字节布局（德语/俄语/中日韩）仍缺：`KeyEvent::Char` 只吃 `&'static [u8]`，要支持得先改解码结果形态；`-k en-us` 只管 QEMU 侧的 HID 上报 |
| 2.3 | ~~无键盘 grab / 快捷键拦截~~ 已做（§6.12）：`seat::KEY_GRAB/KEY_UNGRAB` + exclusive 档 | — | 原缺 `grab` 通道，全屏应用与系统快捷键无仲裁 |
| 2.4 | ~~应用无法注册全局快捷键~~ **已做**（§6.24.2）：`system::HOTKEY_REGISTER/UNREGISTER` + `EV_HOTKEY_ACK/EV_HOTKEY_FIRED`，系统表优先、注册者退出即摘 | `hotkey` 在 compd 里原本零命中；只能靠 `SYS_KEYS` 写死那几条 | 只有 Alt 可用（字节通路分不出 Ctrl/Shift），多字节布局仍未做（条 2.2） |

## 3. 时序与合成（文档 §12 第 7 项那一族）

| # | 缺口 | 代码依据 | 影响 |
| --- | --- | --- | --- |
| 3.1 | vblank / frame pacing | **已做**：内核 `SYS_FB_VBLANK` 给相位稳定的显示时钟，compd 帧点对齐它（§6.5） | 帧点不再随合成耗时漂移 |
| 3.2 | 无 buffer release 生命周期 | **已修**：commit 上屏后发 `buffer::EV_RELEASE`，`DESTROY` 顺手摘掉仍挂着的 surface 指向（§6.5 记录） | 客户端拿不到"这帧用完了"的闭环 |
| 3.3 | 遮挡剔除 | **已做**：完整包含的不透明遮挡者整块跳过（`STAT_OCCL`）；部分遮挡按行带切分（§6.6） | — |
| 3.4 | 硬件光标平面未启用 | **已修**：`SYS_FB_CURSOR` / `SYS_FB_CURSOR_MOVE` + 驱动 `UPDATE_CURSOR`（§6.7） | 指针移动要合成，且 screendump 里才有指针 |
| 3.5 | 单 scanout | `SINGLE_SCANOUT=true` 其实是**单缓冲翻页**开关（双缓冲的前台/后备），不是显示器数量；多输出要靠 `SET_OUTPUT` + 每输出一套 resource/scanout | 多显示器、热插拔、输出模式切换都没实现（内核侧工作，compd 单侧做不完） |

## 4. 显示与健壮性

| # | 缺口 | 代码依据 | 影响 |
| --- | --- | --- | --- |
| 4.1 | 无 scale factor / HiDPI、无色彩管理 | **已做**（§6.21.1）：wire `output::INFO/EV_CHANGED` 带 `scale_milli`；compd 装饰/落影/指针全按 scale 画（`sc()/sxf()/scf()`），客户端按逻辑坐标排版；`FORMA_SCALE` + Alt+0 循环 100/125/150% 现场验收 | 色彩管理（gamma/HDR）仍未做 |
| 4.2 | 主题参数写死 | `BAR_*`、`SHADOW_PAD`、圆角常量 | 无主题/圆角可配（壁纸已改走 ObjectUI `Background`，见 §6.4） |
| 4.3 | 无 direct scanout | **两层都已做**：①"合成器整屏直写"——`ensure_vk()` 的 `SCANOUT_DIRECT` 分支把 `SYS_FB_MAP` 映射的扫描输出当合成目标（§6.17.2）；②"全屏独占直扫"——`direct_client()`/`present_direct()`；③**真零拷贝**：`SYS_SCANOUT_BIND` 把客户端 surface shm 的连续物理页直接 attach 成 scanout 0 的 resource，合成器那次整块 memcpy 消失（§6.23，`scanout=zero-copy 1920x1088`) | 宿主侧仍要一次 TRANSFER_TO_HOST_2D 拷贝（2D 模式的语义）；要"连宿主都不拷"得上 blob/virgl（`FORMA_GPU=virgl`），未做 |
| 4.6 | ~~指针形态只有一种~~ **已做**（§6.24.1）：协议 17 种形态、`assets/cursor/*.svg` 17 张、窗口边框三级判定（拖边 → 缩放形态）、ObjectUI `set_cursor_style` 全映射 | 硬件光标平面也已接上（§6.7）；形态像素不进 screendump，美术验收走宿主侧 `D:\cursorgallery` | 只剩动画（形态切换没有过渡）没做 |
| 4.4 | 无软件回退 | **已做 + A/B 已验**（§6.21.2）：`present_inner()` 里 `ensure_vk()` 失败就落到 `present_sw()`；`FORMA_NO_VK=1` 或 Alt+V 可把整机切到 CPU 路径对照，`present_sw` 现在补齐了标题栏/圆点/焦点框/落影（此前 SW 下"少一层"） | — |
| 4.5 | 每帧 `Vec` 分配 | **已修**：`v_surfs/v_bars/v_frames/v_clips/v_draw/v_order` 六张表挂在 `Objects` 上，`present_vk` 进出 `take`/还回，稳态零分配（§6.17.3） | — |

## 5. 推进顺序（按"日常一定会撞上"排序）

1. **最小化 + dock 回收**（1.1）：唯一"现在完全做不到、且每天都会碰到"的交互。
   计划：`state` 加 `MINIMIZED` 位 → 合成/命中/焦点全部跳过它 → SSD 标题栏加最小化按钮 →
   `window::ACTIVATE` 命中的最小化窗口自动还原。
2. **`role` 语义拆分 + 父子锚定**（1.2/1.3）：把"整屏 POPUP/PANEL = 桌面背景"和
   "真 popup/菜单/提示 = 最上层浮层"分开，父窗移动带动子窗。
3. **vblank 节流**（3.1）：要先有内核时基，做完这条前面的合成优化才兑现。
4. **IME + 候选窗**（2.1）：依赖第 2 条（候选窗就是个 popup）。

第 1、2 条本轮动工，见 §6 记录。

## 6. 本轮落地记录（2026-12-10）

### 6.1 最小化 + 程序坞回收（§5 第 1 项）

- 协议：`window::state` 新增 `MINIMIZED = 1 << 5`（`userspace/libs/libwire/src/proto.rs`）。
  语义写进常量注释：**不参与合成、不参与命中、不参与焦点轮转**，几何留在 `float_rect`。
- `compd`：
  - `minimize_window(owner,id)` / `restore_window(owner,id)` 两个入口，都会回
    `EV_CONFIGURE`（客户端要知道自己是被收了还是回来了）；
  - `SET_STATE` 带 `MINIMIZED` 位 → 收起；对一个还收着的窗口发其它 `SET_STATE` →
    先还原（否则 `move_window_to` 会去搬一个看不见的窗口）；
  - `shell_activate`（程序坞 `ACTIVATE`）命中最小化窗口 → 自动还原 + 抬升 + 聚焦，
    外壳不需要自己拼 `SET_STATE`；
  - 合成侧：`present_vk` 的 surf 收口处 `hidden = state & MINIMIZED`，标题栏/外框
    循环同样跳过；命中（`hit`）、`press_focus`、`pointer_press`、`focus_next`
    全部过滤。
- SSD 标题栏新增**最小化按钮**（关闭按钮左 16px，10×10，`BAR_MIN = #E0A83C`），
  `DragZone::Minimize` + `PressOutcome::Minimize{owner,id}`，主循环投 `EV_CONFIGURE`。

验收（`D:/minprobe.js m1`，WHPX 1G 1080p）：串口依次出现

```
[compd] create owner=11 id=3 role=0x0 rect=(470,170,980,648) z=7
[compd] minimize owner=11 id=3 rect=(470,170,980,648)
[compd] restore  owner=11 id=3 rect=(470,170,980,648)
```

截图 `MIN_A.png`（有窗）/ `MIN_B.png`（点最小化后：桌面干净、程序坞"终端"高亮、
原位置无残影）/ `MIN_C.png`（点程序坞回来：几何原样、标题栏两颗按钮在）。

### 6.2 `role` 语义拆分 + 父子锚定（§5 第 2 项）

- `CREATE` 里区分三种面：**桌面背景**（`pattern == (0,0) 且 >= 输出尺寸` 的
  `POPUP/PANEL`，仍压 z=0）、**浮层**（`MENU/TOOLTIP/NOTIFICATION` 与不铺满输出的
  `POPUP`）、**普通窗口**。浮层强制 `SKIP_TASKBAR | NO_FOCUS`：点菜单不再把前台
  窗口的焦点弄没（与 macOS/Windows 一致）。
- `move_window_to` 增加父子锚定：父窗平移时，`parent == 父窗 id` 的
  `POPUP/MENU/TOOLTIP` 递归跟随（连同自己的 surface 与下级），拖窗口时菜单/候选窗
  不再留在原地。
- 这一步是 §5 第 4 项（IME 候选窗）的地基：候选窗就是一个 `role=popup` 的浮层。

### 6.3 帧节流（软件 vblank）+ 全遮挡剔除（§3.1 / §3.3）

**节流（3.1 的第一步）**：内核还没有 vblank 时基，所以先做**按时间合帧**而不是假装
有 vblank。`compd` 里加 `frame_ms`（`FORMA_FRAME_MS`，默认 16 ≈ 60Hz，置 0 关掉）：

- `present()` 入口判 `now < next_frame_at` → 把这块 damage 并进 `pending` 直接返回，
  一个像素都不画；到点由 `frame_tick()`（主循环每轮调一次）一次性补合成；
- 攒的是并集矩形，迟一帧不会丢内容，只是把"每条消息各合一次"压成"每帧合一次"；
- 有 `pending` 时 `recv` 超时强制 1ms（否则空闲退避到 16ms 会错过帧点）。

实测（WHPX 1G 1080p，`perf_gui.js`）：36 个按键从 **36 次 present / 18ms**
降到 **14 次 / 6ms**；拖动 24 步从 28 次 present 收到 **22 次**（≈60Hz 上限生效），
整段合成时间仍在同一量级（191ms）。

**全遮挡剔除（3.3 的第一步）**：`present_vk` 里对每块 surface 判定"是否被更高 z 的
**不透明** surface 完整包含"，是则这一帧不贴内容（阴影照画，它探出在窗口外）。
只做"完整包含"这种一眼能定的情形——部分遮挡要按矩形切带，排在下一步。
计数在 `STAT_OCCL`。

> 已知局限：本场景（980×648 窗口浮在整屏壁纸上）不会触发完整包含，所以这一轮
> 数值上看不出去收益；它真正的目标是"最大化窗口压住壁纸/多窗口层叠"这种日常形态。

### 6.4 桌面壁纸 + 指针形态（§4.3 主题常量、§3.4 指针那条的正面回答）

这两项都**不走 compd 的像素代码**——用户要求"所有 GUI 程序都用 ObjectUI"，
所以壁纸是 ObjectUI 的 `Background`，指针形态是 ObjectUI 的 `CursorStyle`，
compd 只负责最后一步"按形态换纹理"。

**壁纸（workbench 桌面本体）**

- 桌面根视图的背景从写死的 `C_BG` 换成 `linear_gradient3(165°, #0a0d14 →
  #1a2536 → #2b2239)`，再加一层 `pattern_slash(白 2.5%, 1px, 9px)` 的斜纹，
  **两层都是 ObjectUI 的 `Background`**，由 forma 的 tiny-skia 光栅直接上色：
  没有 8MB 位图、没有额外采样、桌面重画不会因此变慢。
- 一个踩到的坑：纹理层如果作为根视图的绝对定位子元素铺满，它只会覆盖
  **内容盒**（根视图当时带着 `px(24)` 内边距），于是桌面上留了一道 24px 宽
  的"没有斜纹"的竖条，肉眼就是一道边框。修法是把内边距移到内容容器上，
  壁纸与纹理层都给整屏。
- 顺带说明：`DESKTOP`（compd 的底色常量）仍然保留，它是"没有任何桌面
  surface 时"的兜底颜色；正常启动下桌面整屏由 workbench 覆盖。

**指针形态（I 形文本光标）**

协议：`seat::SET_CURSOR = 0x0405`（原来定义了但没人用），载荷 `{shape: u32}`，
取值见新加的 `seat::cursor::{ARROW=0, TEXT=1}`。语义按**进程**而不是按
surface：一个进程所有窗口用同一形态（Wayland 是逐 surface 的 `set_cursor`，
这里简化；够用且不用多传一个 surface id）。

链路（三段，每段都薄）：

1. 应用侧：ObjectUI 的 `Styled::cursor_text()` 把 `CursorStyle::IBeam` 记在
   元素样式上（终端正文那个可交互 `div` 上加了这一行）；gpui 在鼠标移动后
   `reset_cursor_style()` 取当前 hover 元素的样式，调
   `Platform::set_cursor_style()`。
2. 平台侧：`objectui-forma` 的 `set_cursor_style` 把 `IBeam → TEXT`、其余
   `→ ARROW`，**去重后**发一条 `seat::SET_CURSOR`（`CURSOR_SHAPE_SENT`）。
   gpui 每次鼠标移动都会调一次，不去重就是一串 wire 消息。
3. compd：`Objects::set_cursor_shape(owner, shape)` 记进 `cursor_shapes`
   （逐 pid 一条，Vec 线性查）；合成时 `cursor_shape_at(pos)` 用命中窗口的
   owner 决定画哪张纹理，所以"指针从窗口移到桌面"不需要客户端再发一条
   箭头——桌面是别的 owner，天然回落到箭头。

纹理：`ibeam_texel()` 与箭头同一套 SDF 配方（黑填充 + 近白 1.05px 描边 +
0.13 落影），26×26 画布：竖线 x∈[12,14]、y∈[5,21]，上下横杠 x∈[8,18]、高
2px，并集取 min。热点不同：箭头在纹理左上角，I 形在**正中心**，所以
`cursor_box()` 会按形态把整块往左上挪半格（13px），并且返回纹理内偏移
`(tx,ty)`——指针贴屏幕边被裁掉时，采样起点要跟着挪，不能把纹理从 (0,0)
开始贴。指针平面的底图（`cursor_bg_at`）因此改成存**屏幕矩形**而不是指针
坐标：贴回旧底图时不需要再反推热点，跨形态移动也不会错位 13px。

验收（`D:/cursprobe.js`，WHPX 1G 1080p）：串口出现
`[compd] cursor shape pid=11 shape=1`；指针停在终端正文 → I 形（`CUR_T.png`），
移回桌面 → 箭头（`CUR_A2.png`）。

> **2026-12-10 追补**：这两张纹理后来按用户要求合并成"一个指针的两个形态、
> 且都是 SVG 素材"，本节描述的 `ibeam_texel` SDF 现算降级为兜底。见 §6.14 ②。
> 壁纸也从渐变 + 斜纹升级为可吃 jpg/png 图片，见 §6.14 ③。

### 6.5 vblank 时基（§3.1 后半）+ 一个"每帧白画一次"的 bug

**设计取舍**：QEMU/virtio-gpu 没有 vsync 事件可等，所以内核提供"锚点 + 整数周期"
的**显示时钟**，而不是让用户态自己 `now + 16ms`：

- 内核在帧缓冲就绪时写一次 `VBLANK_ANCHOR_NS`，周期 `VBLANK_PERIOD_NS` 默认
  16 666 667ns；
- 新系统调用 `SYS_FB_VBLANK = 758`，入参 `arg0=0` 沿用内核周期（非 0 且
  ≥1000ns 才改），出参 24B：`{seq, period_ns, next_ns}`，无帧缓冲返回 -1，
  出参不足 24B 返回 -22；
- `seq = (now - anchor) / period`、`next = anchor + (seq+1) * period`。
  这样帧点是**相位稳定**的：不会把每帧合成耗时叠进间隔（`now + 16ms` 会让
  实际节拍变成"16ms + 合成时间"，负载一重就越来越慢），而且真硬件上同一接口
  换成 CRTC vblank 中断即可，用户态代码不用动。

compd 侧：`next_frame_point()` 调 `fb_vblank()` 取内核给的 `next_ns`；
失败就回退 `now_ns() + frame_ns`（时钟坏了不能连累合成）。心跳里的 `vb=` 是
最近一次拿到的 `seq`，用来确认内核时钟在走。`frame_ms` 换成纳秒的
`frame_ns/next_frame_ns`——毫秒分辨率对 16.7ms 周期太粗。

**bug（这一轮的真实收获）**：换成 vblank 后先测出打字
`presents=32 / present_ms=109`（此前基线 14 / 6ms），明显回退。根因不是 vblank
本身，而是 `present()` 在"到帧点直接合成"那条分支上**没有消费 `pending`**：
同一块 damage 被这一帧合成一次、紧接着又被 `frame_tick()` 的旧路径合成一次，
每帧白画一遍。修法是把 `present` 拆成两层：

- `present(x,y,w,h)`：只做节流门。`frame_ns==0` 直通；没到帧点 → 并进 `pending`
  返回 0；到帧点 → `pending.take()` 与本次求并集、推进 `next_frame_ns`、
  交给 `present_frame`；
- `present_frame(rect)`：真正的合成 + 记账 + `flush_now`，`frame_tick()`
  也走它（`frame_tick` 拿 `pending` 后先比帧点，没到就**放回去**）。

修完复测（同一台 WHPX 1G 1080p）：打字 **16 次 / 2ms**，加完 §6.6 后
**13 次 / 4ms**，都优于节流引入前的 14 次 / 6ms。`vb=` 在整段运行里单调递增。

### 6.6 部分遮挡按带切分（§3.3 后半）

6.3 的剔除只认"矩形完整包含"。两个窗口**部分重叠**时，下层仍然整窗贴一遍，
被盖住的那半白采样、白 memcpy。现在 `present_vk` 里对每块 surface 算"可见
区域 = (damage ∩ 内容框) − 上面每块**真的会画内容的不透明** surface"：

- 遮挡者取 `z 更高 && !argb && !skip_content && !occl_hidden`。`occl_hidden`
  那块这一帧什么都没画，拿它当减数会漏像素；半透明内容不能当减数。
- 用遮挡者的 y 边界把可见区域切成**横带**，每带内把它们的 x 区间相减，
  得到 1..n 个小矩形，逐个 `blit_opaque`（或纹理 quad）。被遮住的像素
  一个都不碰，视觉结果与"整窗画一遍再被盖住"完全一致。
- 只减一层的正确性：若 j 又被 k 盖住，i 被 j∩k 盖住的部分必然落在 k 里，
  所以"j 整块 + k 整块"一起减不会多减。
- 遮挡者是在**每条边带**里现算的（边带数量最多 4），cost 是 O(n²) 小循环，
  没有全局状态；没有遮挡者时走原来的单条 quad 路径，零额外分配。

验收（`D:/bandprobe.js`）：开文件管理器 → 开终端（默认就把它盖住）→ 把终端
标题栏往右拖 500px，文件窗露出左侧一条竖带。`BAND2.png` 里露出的文件列表
（名称/日期列）内容正常、无旧像素、无黑条；串口里文件窗 owner 依旧是
原来的 pid，没有重新挂接。另外 `perf_gui` 的打字帧数与耗时未回退（见 6.5）。

### 6.7 硬件光标平面（3.4）

和 Win32（`SetCursor` + DWM 光标平面）、macOS（`NSCursor` + WindowServer 光标）对齐：
**应用只声明形态，系统平面负责那几个像素**，合成器不再把指针画进 scanout。
这一版把驱动里早就写好、但一直"停用"的光标 virtqueue（`UPDATE_CURSOR`）真正接上：

- 驱动：光标资源是 64×64 `B8G8R8A8_UNORM`（`CREATE_2D` + `ATTACH_BACKING` +
  `TRANSFER_TO_HOST_2D`），所以**换形态只是往同一块 DMA 页里写新像素再
  `TRANSFER` 一次**，不重建资源。新增回调 `cursor_image_cb(ptr,len,hot_x,hot_y)`，
  换完图会把位置缓存打成无效值，强制重发一次 `UPDATE_CURSOR`（否则
  "位置没变就不发"的短路会让新形态等到下次移动才出现）。
- 内核：`fb_enable_virtio` 多收一个 `cursor_img` 回调并登记进
  `CURSOR_IMG/CURSOR_MOVE`（`AtomicUsize`，读出来 transmute 回 fn）；
  新增 `SYS_FB_CURSOR`（换图，16KB 用户缓冲，走一次性堆缓冲）与
  `SYS_FB_CURSOR_MOVE`（只搬位置）。kmod ABI 版本 4→5。
- compd：`cursor_plane` 三态（0 未试 / 1 已接管 / 2 无平面）。第一次 flush 时
  试一次 `fb_cursor_img`，成功就**彻底不走软件路径**——移动只发
  `fb_cursor_move`，不再存底图、不再贴回、不再 `scanout`。位图把 26×26 美术
  摆在 64×64 画布左上角，热点按形态给（箭头 (0,0)、I 形 (13,13)），和软件路径
  `cursor_box` 的热点约定完全一致，所以坐标不用换算。
- 兜底：平面上传/换图失败那一刻整体退回软件 sprite（并 `fb_cursor_move(0,0,0)`
  收起平面，避免双指针）。`FORMA_CURSOR_SW=1` 可以一开始就强制软件路径，
  用来对照或本机平面不可用时救急。

实测（WHPX 1G 1080p，`perf_gui.js`）：鼠标 40 次移动从"每次都合成一块"
变成 **`presents=0`**——指针移动不再产生任何合成；心跳 `pl=`（平面搬位置次数）
一路递增（1 → 41），`cp=0`（软件指针合成次数保持 0），串口有
`[compd] cursor plane on shape=0/1`，没有 `UPDATE_CURSOR submit failed`。

> 已知代价：`screendump` 只抓 scanout，平面上的指针不在里面——**回放图里没有
> 指针是正常的**（这也正是驱动当初停用它的原因）。真机/实显才看得见。

### 6.8 仍未做（按顺序）

1. **多 scanout**（3.5）、syncobj/fence 显式同步线（gbuf 本身已补，见 §6.28）；
2. ~~pointer confine/grab（1.4）~~ 已做（§6.10）；~~workspace（1.5）~~ 已做（§6.11）；~~键盘 grab（2.3）~~ 已做（§6.12）；~~DND（1.6 的另一半）~~ 功能已做（§6.13，落点可视提示还没上屏）；~~窗口越过顶栏~~ 已夹住、~~指针两形态素材化~~ 已做、~~壁纸 jpg/png~~ 已做（§6.14）；还剩吸附/切桌面过渡动画与快捷键注册表；
3. IME（2.1，用户已明确"这个先不做"）。

### 6.9 窗口吸附（1.5 的"吸附"那一半）

**语义**（对齐 Windows Aero Snap，四档：半屏 + 上方两角四分之一屏）：

| 松手时指针 | 结果 | 状态位 |
| --- | --- | --- |
| 贴左沿（`px <= 2`） | 左半屏 | `TILED` + `snap=1` |
| 贴右沿（`px + 3 >= sw`） | 右半屏 | `TILED` + `snap=2` |
| 贴顶沿（`py <= 2`） | 最大化 | `MAXIMIZED` + `snap=0` |
| 贴顶且贴左沿 | 左上四分之一屏 | `TILED` + `snap=3` |
| 贴顶且贴右沿 | 右上四分之一屏 | `TILED` + `snap=4` |
| 其它 | 不吸附 | — |

角优先于半屏（Windows 11 同一套）。右下/左下两角**不做**：底沿被程序坞占着，
没有可用的"角"。右沿判定留 +1 像素余量，因为 usb-tablet 的量程换回像素只能到
1917，严格 `px + thr >= sw` 会让"真的推到底"判不出来（实测卡在这里，`side=0`）。

- 判定用**指针**不是窗口边：窗口允许一半在屏幕外（`pointer_motion` 的 clamp 就是
  这个语义），真正"推到墙"的是指针。
- **工作区**：`work_area()` 不靠配置，直接从几何反推停靠的 panel——横跨整屏宽度
  贴下沿的是底栏、贴上沿的是顶栏，竖跨整屏高度贴左右沿的是侧栏。本机实测
  `work=(0,32,1920,1008)`（顶栏 32 + 底坞 40），半屏是 `960×1008`，最大化是
  `1920×1008`——**不会压到程序坞下面**。`toggle_state`（双击标题栏）与
  `SET_STATE` 的 `MAXIMIZED/TILED` 也改走工作区，三处同一口径。
- **拖走还原**：`pointer_motion` 的 `Move` 分支发现状态是 `TILED/MAXIMIZED` 时，
  先按 `float_rect` 还原尺寸，指针按"抓取点占窗口宽度的比例"落回标题栏同一
  相对位置（Windows 手感），再把拖动基准换成还原后的矩形；所以半屏窗口拖出来
  不会保持半屏宽度跟手。状态回到 `FLOATING`、`snap=0`。
- 只在松手那一刻改几何（没有缩放动画），但**拖动途中有预览框**：`snap_target_at`
  用 8px 阈值（有迟滞，框不会在边上闪），命中的目标矩形记在 `snap_preview`，
  `present_vk` 在窗口之上画 2px 描边（`SNAP_ACCENT = 0x5C8FD6`）；松手/清空时
  把旧框区域重合成一次。预览只对 `TOPLEVEL + SSD + FLOATING` 显示。
  仍属"预览"而非"动画"：不动客户端几何，一帧只多四条边的 quad。
- **收尾补一帧**：拖动是"整块搬"画的，最后一步的边角落得比重合成晚，松手后
  会残留 1px 的旧框线与一块旧阴影（实测 `(0,680)` 与 `x=980` 各一条，宽 980、
  高 648 的旧位置）。`pointer_release` 于是整屏重合成一次，并把整屏塞进
  `pending` 让下一帧再合一次；一次拖动多两帧的量，残影不再留到用户眼里。

**验收**（`D:\snapprobe.js s2`，串口全 PASS）：

```
[compd] snap owner=11 id=3 side=1 rect=(0,32,960,1008) work=(0,32,1920,1008)
[compd] unsnap owner=11 id=3 rect=(69,76,980,648)      ← 从半屏拖走，还原成原尺寸
[compd] snap owner=11 id=3 side=2 rect=(960,32,960,1008)
[compd] unsnap owner=11 id=3 rect=(853,26,980,648)     ← 从右半屏拖到顶，先还原再最大化
[compd] snap owner=11 id=3 side=0 rect=(0,32,1920,1008)
```

界面三连拍：`D:\SNAP_A.png`（左半屏）、`D:\SNAP_B.png`（右半屏）、
`D:\SNAP_C.png`（顶沿最大化），终端内容在 960 宽下正常重排（`EV_CONFIGURE`
之后客户端换缓冲，没有拉伸）。

**四分之一屏 + 预览**（`D:\quarterprobe.js q6`，串口全 PASS）：

```
[compd] snap preview rect=(0,32,960,504)               ← 按住拖到左上角，框先出来
[compd] snap preview off                               ← 松手，预览收掉
[compd] snap owner=11 id=3 side=3 rect=(0,32,960,504)  ← 左上四分之一屏
[compd] unsnap owner=11 id=3 rect=(155,27,980,648)     ← 从四分之一屏拖走，还原原尺寸
[compd] snap preview rect=(960,32,960,504)
[compd] snap owner=11 id=3 side=4 rect=(960,32,960,504) ← 右上四分之一屏
```

界面：`D:\QPREV_A.png`（拖动中的预览描边，压在浮动窗口之上）、
`D:\QTR6_B.png`（左上四分之一屏）、`D:\QTR6_C.png`（右上四分之一屏）。

> 待复核：本轮 `screendump` 里**能看见指针**（左半屏图里箭头停在贴着左沿的
> 松手点），与 §6.7"平面不进 screendump"的结论相反；`cp=0` 说明不是合成器
> 画的软件指针。可能是 QEMU 11 的 screendump 会合成光标平面，需要单独确认。
>
> 已知小瑕疵（已处理）：拖动搬移只补边带，会在旧位置留 1px 旧框线/旧阴影；
> `pointer_release` 现在整屏补两帧把它收干净。
>
> 已修的"跟手延迟"：吸附后客户端还没提交新尺寸缓冲的那一秒里，阴影曾按
> **surface/后备缓冲**的旧尺寸画（980×648），在窗口下方留一条深色带，5 秒后
> 客户端换缓冲才自愈。现在阴影的尺寸与挖洞**只认窗口矩形**
> （`hole = (win.x, win.y, win.w, win.h)`，DWM / macOS 同一口径），现在松手
> 350ms 的截图里已无残留（`D:\SH_B0.png`），只剩窗口右侧正常的那圈投影。

### 6.10 指针 grab + confine（1.4）

**协议**（`seat`）：`GRAB = 0x0406`，载荷 `{flags:u32, surface:u32, x,y,w,h:u32}`
（屏幕坐标，`flags` bit0 = confine）；`UNGRAB = 0x0407` 无载荷。

**语义**对齐 Win32 `SetCapture` + `ClipCursor`：

- 设置后指针的 `MOTION/BUTTON` **只投给 grab owner**，不管指针在哪个窗口上；
  局部坐标按抓取 surface 的原点算（指针跑到窗口外时 `hit()` 已经什么都命中不到，
  所以不能靠 hit）。
- confine 置位时合成器把指针位置夹进矩形；夹紧会打
  `[compd] confine clamp (x,y) -> (nx,ny) n=`（前 3 次 + 每 64 次）。
- **隐式结束**：所有键松开就还指针（同 Win32）。也支持显式 `UNGRAB`；
  持有者进程退出时合成器自动释放（同系统 `ReleaseCapture`）。
- grab 期间合成器**不做**窗口抬升/聚焦/标题栏拖动：指针已经被客户端拿走，
  点窗口外面不应该开拖别人的窗。

**客户端**（ObjectUI）：

- `FormaWindow::grab_pointer(x0,y0,x1,y1)` / `release_pointer()`：矩形是
  **客户区局部坐标**，平台加上窗口原点换成屏幕坐标再发。
- `FormaPlatform::pointer_grab(...)` / `pointer_release()`：应用的鼠标回调只拿得到
  gpui 的 `Window` 门面（拿不到平台窗口），所以走一层 thread-local 弱引用
  `GRAB_WIN`（窗口创建时登记）。单窗口进程（终端、编辑器）直接用；
  多窗口的外壳要抓指针时，将来得改成按窗口传。

**第一个使用者**：终端的文本选择。正文按下 → `pointer_grab(0, TAB_H, vp_w, vp_h)`
（正文区，带 tab 栏以下），抬起 → `pointer_release()`。效果是拖到窗口外仍然继续选，
列号被夹在最后一列而不是"跟着指针跑到屏幕边上"。

**验收**（`D:\grabprobe.js g1`，全 PASS）：

```
[compd] grab owner=11 surface=2 origin=(470,198) confine=Some((470, 204, 980, 586)) at=(699,259)
[compd] confine clamp (1540,812) -> (1449,789) n=1
[compd] confine clamp (1645,880) -> (1449,789) n=2
[compd] confine clamp (1750,950) -> (1449,789) n=3
[compd] grab release (implicit)
```

截图 `D:\GRAB1.png`：指针被拖到窗口右下角外 300px，选区只铺到正文最后一列/最后一行，
没有溢出窗口。`surface=2` 是终端窗口自己的 surface（`1` 是 workbench 的桌面壁纸）。

> 仍未做：键盘 grab / 全局快捷键仲裁（2.3），以及"grab 期间滚轮也归 grab owner"
> （目前的滚轮仍按 `hit()` 投递，指针被夹住时通常还在自己窗口里，暂时够用）。

### 6.11 工作区 / 虚拟桌面（1.5 剩下的那一半）

和 macOS Spaces、Windows 虚拟桌面同一语义：每个窗口属于一个工作区，只有当前
工作区的窗口上屏；**panel（顶栏、程序坞）跨桌面常驻**，切桌面时不跟着走。

- `Window.ws`（创建时落成 `Objects.ws`）与 `Objects.ws`（当前下标）。新窗口落在
  切换那一刻的桌面上，切回来还是原样——切桌面不改任何几何/状态。
- 上屏过滤只有一条：`hidden = MINIMIZED || (win.ws != self.ws && role != PANEL)`。
  surface、标题栏、外框三处同一口径，所以别的桌面上的窗口连阴影一起不上屏。
- 切换就一次整屏重合成 + 整屏 `pending`（把拖动/吸附的边角顺手收干净），代价
  与"改一次壁纸"相同，不涉及客户端。
- 焦点：切过去后落在新桌面上 z 最高的 toplevel（没有就给空、按键丢掉），
  新旧两个 owner 各收一条 `EV_CONFIGURE`（FOCUSED 位翻转）。
- 触发在合成器：**Alt+1..4**（tty 字节流里 `ESC` 前缀 + `'1'..'4'`，和 Alt+Tab
  同一套拦截点）。不上 `Alt+0`、不做九个桌面——四个够用，也正好是热键范围。

**验收**（`D:\wsprobe.js w1`，全 PASS）：

```
[compd] workspace -> 1 focus=none windows=0
[compd] workspace -> 0 focus=11:3 windows=4
```

截图：`D:\WS_B.png`（第二桌面：壁纸 + 应用程序图标 + 顶栏 + 程序坞，终端不在）、
`D:\WS_C.png`（Alt+1 切回，终端与焦点都回来）。

**外壳侧入口（顶栏桌面指示）**：合成器给外壳开了一条请求通道，顶栏据此画 4 个
圆点（macOS Spaces 的样式），点一下就切过去。

- 协议 `window::SET_WORKSPACE = 0x020E`（`{index:u32}`）与 `window::EV_WORKSPACE =
  0x8000 | 0x02E5`（`{index:u32}`）。权限同 `ACTIVATE`：**只有名下带 `role=panel`
  窗口的客户端**能发，普通应用发过来直接忽略（`Objects::shell_owns_panel`）。
- 合成器改完桌面，把手写的焦点翻转/`EV_CONFIGURE` 做完之后，向所有 panel owner
  广播 `EV_WORKSPACE`（`broadcast_workspace`）。**热键 Alt+1..4 也走这条**，所以
  高亮不会只在鼠标路径上更新。
- ObjectUI：`FormaPlatform::shell_set_workspace(idx)`、`FormaPlatform::workspace()`
  （`EV_WORKSPACE` 落到平台级原子量 `CUR_WS`，并置 `FULL_REPAINT` 让面板当帧重画）。
- dockd 顶栏：`控制中心`按钮左侧 4 个 8px 圆点，当前桌面亮白、其余 `0x3a3d47`；
  点击发 `SET_WORKSPACE` 并打 `[dockd] workspace -> N`。

**验收**（`D:\wsdot.js d1`，全 PASS）：

```
[dockd] workspace -> 3
[compd] workspace -> 2 focus=none windows=0
[dockd] workspace -> 1
[compd] workspace -> 0 focus=11:3 windows=4
```

截图：`D:\WD_A.png`（第 1 个点高亮 = 桌面 1）、`D:\WD_B.png`（点第 3 个点：终端
从屏上消失，第 3 个点亮）、`D:\DOT_A.png`/`DOT_B.png`（顶栏圆点 6× 放大对比）、
`D:\WD_C.png`（点第 1 个点切回，终端与焦点都回来）。

> 搬窗口到别的桌面已补：`window::MOVE_TO_WORKSPACE` + `Alt+M`，见 §6.26。
> 仍未做：切桌面的横向滑动动画（属于 1.5 的"动画"那一半）。

### 6.12 键盘 grab + 快捷键仲裁（2.3）

和 Win32 的低层键盘钩子/`SetCapture` 的键盘侧、macOS 的 `CGEventTap` 对齐：
客户端可以要求"按键全部给我"，合成器不再按焦点分发。

- 协议：`seat::KEY_GRAB = 0x0408`，载荷 `{flags:u32}`，bit0 = **exclusive**；
  `seat::KEY_UNGRAB = 0x0409`。
- 合成器（`Seat.key_grab: Option<(pid, flags)>`）：
  - 按键投递目标改成 `key_grab.owner` 优先、否则焦点；焦点变化**不**解除 grab；
  - 系统快捷键（Alt+Tab、Alt+1..4）只在**非 exclusive** grab 时拦截，
    exclusive 时原样交给客户端（原始键流）；
  - 持有者进程退出自动释放（同 Win32 客户端退出时的隐式 Capture 归还）。
- 客户端（ObjectUI）：
  - `FormaWindow::key_grab(exclusive)` / `key_ungrab()`、
    `FormaPlatform::key_grab/key_ungrab`（同样走 `GRAB_WIN` 弱引用）；
  - **进程内分发**：compd 把键投给**进程**，进程里得挑窗口。`KEY_GRAB_WIN`
    记住 grab 窗口，`EV_KEYBOARD_KEY` 到达时先转交给它——这样"点一下桌面
    焦点飘走"之后按键仍然回到弹窗里，而不是被丢掉。
- 首个消费者：**dockd 的控制中心弹窗**。打开时 grab（非 exclusive）+ 取 gpui
  焦点，Esc 关闭。顺带修掉一个真 bug：`Window::remove_window()` 只是 gpui 侧
  标记，平台只在 `EV_CLOSE_REQUEST`（点标题栏 ×）时代发 DESTROY，所以弹窗
  自己关自己（× 按钮 / Esc）原来**根本不消失**。新增
  `FormaWindow::destroy()` + `FormaPlatform::window_destroy()`，dockd 的三条
  关闭路径都补上了它；顶栏按钮高亮也改成读 `CC_OPEN`，不会"关了还亮着"。

**验收**（`D:\kprobe.js k5`，全 PASS）：

```
[compd] key grab owner=7 exclusive=0
[dockd] control center key grab
[dockd] control center opened
[compd] key release owner=7       ← 点过桌面之后按 Esc，仍然回到弹窗里
```

截图 `D:\K_A.png`（控制中心打开，顶栏按钮高亮）、`D:\K5_B.png`（点一下桌面
再按 Esc：弹窗消失、按钮回到常态，时钟继续走，说明合成没卡）。

> 仍未做：快捷键**注册表**（现在 Alt+Tab / Alt+1..4 是合成器里写死的两条，
> 有了 grab 语义之后应该改成客户端可注册"我要 Ctrl+Alt+T"这类绑定）；
> grab 持有者换窗口时的自动转移（现在固定是最后创建/grab 的那个）。

### 6.13 拖放（DND，1.6 的另一半）

**取舍**：不做完整 data-offer 协商，只做**文本载荷的单次拖放**——和已有的
`clip::SET/GET` 同一层级，"拖一段选中的文字到别处"这一个动作够用。协议新增
三个 op：

| op | 值 | 载荷 |
| --- | --- | --- |
| `data::START_DRAG` | `0x0504` | `{len:u32, utf8}` |
| `data::EV_DRAG_END` | `0x8000\|0x05E2` | 发给源 `{ok:u32}` |
| `data::EV_DROP` | `0x8000\|0x05E3` | 发给落点 `{x:i32, y:i32, len:u32, utf8}` |

**合成器（`Seat.drag: Option<(u32, Vec<u8>)>`）**：`START_DRAG` 只校验长度并入座；
新增 `dnd_update(seat, clients, objects, btns)`，紧跟 `pointer_buttons` 之后每帧调用
——拖动中按 `objects.hit` 算落点（`owner != src` 才算），`btns == 0` 时取走载荷给
落点发 `EV_DROP`（局部坐标 + 文本）、给源发 `EV_DRAG_END`。

**ObjectUI**：`FormaWindow::start_drag(&str)` / `FormaPlatform::start_drag(text)`
（走 `GRAB_WIN` 弱引用）；`window.rs` 两个 thread-local sink +
`set_drop_sink` / `set_drag_end_sink`，`handle_message` 分发 `EV_DROP` / `EV_DRAG_END`。

**源与落点**：终端——`Sel::contains`，按在已有选区上就起拖（不重起选区），收到
`EV_DROP` 把文本推进 `keys` 队列（和键盘输入同一条路进 pty）；files —— 收到就
`[files] drop at ...` 留痕（"路径当导航目标"要等目录模型 API）。

实测（`D:\dndprobe.js`，全部 PASS）：

```
[compd] dnd start owner=12 bytes=13
[compd] dnd hover rect=(260,168,900,600)
[compd] dnd drop -> owner=11 at (89,232) bytes=13
[compd] dnd end ok=true
[files] drop at (89,232) bytes=13 text="Login on pts1"
```

> **仍未做**：落点可视提示。三种画法都没能上屏——① 带切分循环里的 2px 描边
> （被更高 z 的窗口盖住、又被 damage 裁掉，`ring paint` 只打了一次）；② 把落点
> 窗口标题栏整条染色（files 这类窗口是自绘 chrome，合成器画的 bar 根本不在它
> 身上）；③ 把框做成 `frames`（整窗外框）条目、z 取 `u32::MAX`（实测像素扫描
> 恒 0，说明拖动这条合成路径不落这块）。功能本身（`EV_DROP` 送达 + 载荷正确）
> 已验证通过，提示留作后续。另：窗口"拖动位移 → 吸附"组合后 damage 覆盖不全，
> 会留下旧内容与深色块（既有缺陷，见 §6.9 之后未修）。

### 6.14 真机观感三条：窗口不许越过顶栏、指针改成一张图集两个形态、壁纸吃 jpg/png

跑真机 QEMU 之后用户逐条报的三处观感问题。三处都落在 compd 与 ObjectUI，
各自独立，改法都尽量"少一层"。

**① 窗口上沿不得越过顶部 panel（1.2 几何约束的补齐）**

原来 `update_drag` 的自由拖动只夹 `y >= 0`，而顶栏 panel 占 `y ∈ [0,32)`，
于是窗口可以被拖到标题栏钻进 panel 里（真机一拖就看见半条标题栏被顶栏吃掉），
最大化/吸附后的还原也带着同一个问题（`snap` 的还原高度按 `0` 起算）。

改成按 `work_area()` 夹：`work_area()` 本来就是从 `role=PANEL` 窗口几何反推出
的可用桌面矩形（顶栏 32px、底栏 40px 都是从这里来的），拖动没理由不用它。

```rust
let (_wl, wtop, _ww, whgt) = self.work_area();
let min_y = wtop as i64;                                   // 32
let max_y = ((wtop + whgt) as i64 - TITLEBAR_H as i64).max(min_y);
```

四条路径一起换掉：unsnap 还原的 `ry`、自由拖动的 `ny`、Resize 上沿（下界 `0`
→ `min_y`）、Resize 下沿（上界 `sh - ny` → `(wtop+whgt) - ny`）。这样"状态"
与"拖动"用的是同一套边界，不会出现"拖不上去但吸附之后又跑上去"。

实测（`D:\wprobe.js`，把标题栏按住拖到 `y=4`）：窗口停在 `y=32`，
标题栏顶边正好贴住面板下沿，没有再越过去（`D:\CW1_clamp.png`）。

**② 指针：一个光标两个形态，两个形态都是素材**

用户两次纠正了这里的模型，最后落成一句话：**文本光标不是第二套光标，
只是同一个光标的另一个形态**；而且这个形态要跟箭头一样是 SVG/PNG 素材，
不是再写一套像素生成代码。

结构上从"两张纹理"收成"**一张竖排图集**"：

```rust
const CURSOR_FRAMES: u32 = 2;          // 帧 0 箭头、帧 1 I 形
cursor_sheet: Option<Image>,           // CURSOR_W × (CURSOR_H * CURSOR_FRAMES)
```

- 初始化：一次 `create_image(CURSOR_W, CURSOR_H*CURSOR_FRAMES)`，双帧循环填
  `cursor_texel_of(frame, x, y)`；CPU 指针平面与 GPU 纹理源仍然是同一个函数，
  所以"平面看到的"和"软件合成看到的"必然一致。
- 绘制：`present_vk` 里 `frame_y = shape * CURSOR_H`、`v = (frame_y + …)/sheet_h`，
  一次绑定、只换 v 区间——形态切换不需要换纹理对象。
- 素材：`assets/cursor/arrow.svg`、`assets/cursor/ibeam.svg`，都是 26×26、
  黑身 `#0b0d10` + 白边 `#f2f4f8`，热点一个在左上 `(1.6,1.4)`、一个在正中
  `(13,13)`。`include_bytes!` 编进二进制，启动时用 `resvg` 光栅化一次
  （`rasterize_cursor`：`usvg::Tree::from_data` → `resvg::render` → 把 tiny-skia
  的**预乘 RGBA** 反预乘并打包成 compd 的 `0xAARRGGBB`）。整帧 676 px，
  只算一次。
- 兜底：`cursor_art()` 里任一素材解析失败就退回原来那套 SDF（`cursor_texel` /
  `ibeam_texel`）——指针是"必须有"的东西，不能因为少一张图就消失。启动打一行
  `[compd] cursor art arrow=svg ibeam=svg (26x26)`，一眼看出走的是素材还是兜底。

实测：串口 `cursor art arrow=svg ibeam=svg (26x26)`；指针停在终端正文
（`shape=1`）→ 白边黑身 I 形（`D:\CW2_ibeam.png`，10× 放大）；拖窗口时指
针在标题栏上 → 同一套白边黑身箭头（`D:\CW1_arrow_zoom.png`）。

> 采样说明：指针走硬件平面（§6.7），QEMU `screendump` 只抓主平面，所以
> "指针现在在哪"要靠一次重绘把它合进当前帧才看得见（拖窗口、在正文点一下
> 都行）。这也顺带解释了"指针空闲时不跟手"的观感——不是没移，是没重绘。

**③ 壁纸吃 jpg / png 图片（§6.4 壁纸那段的追补）**

§6.4 的壁纸是 ObjectUI 的渐变 + 斜纹，用户要求"壁纸要能用 jpg png 图片"。
两处改动，都不碰 compd：

- ObjectUI `objectui-core/src/assets.rs` 新增
  `pub fn decode_image_bytes(&[u8]) -> Option<Arc<RenderImage>>`：
  `image::load_from_memory`（按内容嗅探格式，`jpg`/`png` 都在 workspace 的
  `image` features 里）→ `into_rgba8` → 逐像素 `swap(0,2)` 转 BGRA → `Frame` →
  `RenderImage`。RGBA→BGRA 这一步和 `platform.rs` 里既有的
  `decode_static_image_from_decoder` 是同一个范式，色序不能省（否则红蓝互换）。
- workbench：`Workbench.wallpaper: Option<Arc<RenderImage>>` +
  `load_wallpaper()`，找图顺序 `FORMA_WALLPAPER` →
  `/System/wallpapers/wall.{jpg,png}` → `/System/wallpapers/default.{jpg,png}`；
  找到就 `img(pic).object_fit(Cover).size_full()` 铺满整屏，找不到退回原来的
  渐变 + 斜纹。走的是 `Primitive::PolychromeSprite`（图标早就在用），
  **不是** `Primitive::Surface`（forma 后端里那个分支是空实现）。
- 镜像：`image_config.json` 的 `data_dirs` 加一条
  `assets/wallpapers → /System/wallpapers`（`required: false`，缺了不影响启动）；
  出厂图是 `wall.jpg`（295 KB）+ `wall.png`（2.8 MB）同一张图两种编码，
  加载按上表顺序先命中 jpg。
- 壁纸本身是一张深色极光渐变的生成图（2047×1152），`Cover` 铺满 1920×1080
  时左右各裁一点，不拉伸。

实测两种编码都过：
`[workbench] wallpaper /System/wallpapers/wall.jpg 2047x1152`（`D:\CW1_arrow_full.png`）、
只留 png 重打镜像后 `[workbench] wallpaper /System/wallpapers/wall.png 2047x1152`。

**顺带修的一个构建坑**：`build.js` 的 `stripFrameworkDylibs()` 在刚链接完的
18 MB `.so` 上直接 `strip`，会被 Defender/索引器/剪映 MCP 的文件监视抢锁，
报 `unable to copy file … reason: Device or resource busy` 把整个 `build-gui`
判失败。改成退避重试（最多 6 次、400 ms 递增），仍拿不到锁就跳过剥符号
（只影响镜像体积，不影响正确性），不再让构建失败。

## 6.15 拖动/吸附的 damage 覆盖，与拖放提示的真实链路

### 6.15.1 贴边拖动时窗口整块消失（damage 搬移的边界）

`drag_flush()` 在"最上层窗口、尺寸没变"时会给这一帧 arm `shift`：像素块整块
memmove、该窗口标 `skip_content` 不重画内容。但 `present_vk` 的 memmove 有一道
"源块和目标块都必须完整落在屏内"的检查，越界就**整块不搬**。两者叠加的结果：

- 贴边拖动（x 可以到 `sw-80`，980 宽的窗极易越界）→ 这次搬移不发生；
- 同帧又把窗口标了 `skip_content` → 内容不重画；
- 屏上留下"旧位置的窗口 + 一块深色空块"，而且松手后也不自愈（下一帧没有
  damage 覆盖那块旧内容）。

修法是在 arm `shift` 前先判死，不满足就退回常规整块重合成：

```rust
let (scr_w, scr_h) = self.screen_size();
let fits = |x: u32, y: u32, w: u32, h: u32| x + w <= scr_w && y + h <= scr_h;
if topmost && (nw, nh) == (ow, oh) && fits(ox, oy, ow, oh) && fits(nx, ny, nw, nh) {
    // 才允许走 shift
}
```

真机验收：把标题栏拖到 (1919,480) 停住——`D:\SD_S2_drag.png` 里窗口半出屏、
内容正常、无条纹无残影；松手吸附右半屏后 `D:\SD_S2_snap.png` 干净、蓝色预览框消失。

### 6.15.2 落点提示：合成器只通知，提示由应用自己画

**合成器直接画落点框这条路判死。** 四轮取证都指向同一个矛盾：

| 环节 | 实测 |
| --- | --- |
| 像素进了打包缓冲 | `[compd] dnd ring paint frame=(260,168,900,600)`，逐像素回读 `buf=0xFF22C08A want=0xFF22C08A` |
| flush 覆盖到该矩形 | `dnd flush (0,0,1186,801) px(261,169)=0xFF22C08A direct=true` |
| 真机截屏 | 全画面扫 34,192,138（含 BGR 交换）恒 0 |

同一帧走同一条 `frames` 路径的**吸附预览**（z=`u32::MAX-1`、`SNAP_ACCENT` 蓝框）
在 `SD_S1_drag.png` 里明明可见；把落点框的 z 也从 `u32::MAX` 降到 `u32::MAX-1`
仍然不可见。这条差异没查出原因，所以改成不赌它：

- `libwire::proto::data::EV_DRAG_OVER = 0x8000 | 0x05E4`，载荷 `{on:u32}`；
- compd 的 `dnd_update()` 算 `hover_owner`（`hit` 的 owner ≠ 源才算），只在
  "命中的人换了"时给旧/新各发一条（旧的 0、新的 1），几十 Hz 的移动不会变成
  事件洪水；落点提示的**样式与像素全部归落点应用**（ObjectUI + `.oui`），
  合成器不再碰这块像素；
- files 侧：`drag_over` 进 `Snap`/`FilesCtl`，`render()` 里翻转检测时
  `FormaPlatform::request_full_repaint()`，`.oui` 里工具栏下方一条常态存在的
  提示带（`height = ctl.band_h`，26 / 0），左侧 3×14 松石绿条 + 文案 + 路径。

### 6.15.3 三个把提示带卡住的真 bug

**① 悬停只在"按键状态变了"时更新。** `dnd_update()` 原来只挂在
`if changed != 0`（按下/抬起）分支里，纯移动的 motion 全被丢掉。于是拖起来之后
一路移动都不算落点，直到松手那一刻才发出第一条 `EV_DRAG_OVER`——落点应用收到的
是 on=1 紧跟 on=0，永远来不及画。修法两处：motion 分支里
`if seat.drag.is_some() { dnd_update(..., btns_now) }`；`START_DRAG` 处理完当场
也算一次（拖起来以后指针通常不动）。

**② ObjectUI 的悬停标志不能用 thread_local。** Wire 消息在平台线程分发，
`render` 跑在 UI 线程——thread_local 是两份副本，`render` 里恒读到 false。
改成进程级 `static DRAG_OVER: AtomicBool`（`objectui-forma/src/window.rs`，
`lib.rs` 导出 `drag_over()`）。

**③ 消息回调里不能同步重排。** `EV_DRAG_OVER` 分支最初直接
`self.request_frame_force()`，是在消息分发里重入 gpui。改成只置
`force_next: Cell<bool>`，由平台 tick 的 `request_frame()` 消费：
有标志的这一帧用 `force_render: true`，其余照旧 `false`（`require_presentation`
仍然必须为 false，见既有注释）。

### 6.15.4 一个被推翻的结论（写给下一个查这里的人）

中途量到"按住拖放的 6 秒里 `pr`/`pace`/`vb` 三个计数全冻结、顶栏时钟两帧 sha1
相同"，当时判断成"整段拖放期间屏幕不刷新"。加上 `rcv`（收到 Wire 消息数）之后
真相是：那 6 秒 **没有任何客户端提交**——按住不动时本来就没有内容变化，落点应用
也因为 ① 根本不知道自己该变。`rcv` 一动不动 + `kpas` 稳定 +64/s，说明主循环与
输入链路都正常，属于"静止"而不是"死锁"。真正需要盯的计数是 `rcv`（有没有人提交），
不是 `pr`（有没有合成）。

另一条同样的误判：`[HOG] exe=files …` 在正常重绘时也会出现，单看它不能证明卡死。

### 6.15.5 `.oui` / codegen 又踩到的两条

- 组件根/子级位置的 `if` **不产出子树**（写了也画不出来），所以提示带的显隐只能
  落在"尺寸 + 字符串内容"上（`height = ctl.band_h`、`text = ctl.band_text`）；
- `height = 0` **不裁子元素溢出**：`flex-grow = 1` 的空占位在 0 高带子里会把
  兄弟元素挤到带子外面。提示带最后去掉了那个空占位，直接"绿条 + 文案 + 路径"
  三段并排。

真机验收（`node D:\dndhold.js h9`）：按住不动时裁剪图里带子常显
"— 松开即放入当前目录 /"，松手后 `dnd drop -> owner=11 at (89,232) bytes=13`、
`[files] drop at (89,232) text="Login on pts1"`，带子消失、布局回到原样。

## 6.16 快捷键表、吸附过渡、剪贴板服务端

### 6.16.1 系统快捷键改成表（§6.8 剩下的"快捷键注册表"）

原来 Alt+Tab 与 Alt+1..4 是两段写死的 `if`，各自复制了一遍
`EV_CONFIGURE` 收发。现在是一张表 + 两个函数：

```rust
enum SysAction { FocusNext, SwitchWorkspace(u32) }
const SYS_KEYS: &[(u8, SysAction)] = &[
    (0x09, SysAction::FocusNext),
    (b'1', SysAction::SwitchWorkspace(0)), /* … b'4' */
];
fn sys_action(byte: u8) -> Option<SysAction>;
fn run_sys_action(a: SysAction, seat: &mut Seat, clients: &[Client], objects: &mut Objects);
```

键盘解码里只剩一条：`if sys_keys && esc_pend.is_some() { if let Some(a) = sys_action(b) { … } }`。
新增一条系统键（比如 Alt+F 全屏）只要往表里加一行，不用再碰消息循环。

真机验收 `node D:\wsprobe.js s2`：Alt+2 → `[compd] workspace -> 1 focus=none windows=0`、
Alt+1 → `[compd] workspace -> 0 focus=11:3 windows=4`，PASS。

### 6.16.2 吸附落位过渡（§6.8 剩下的"动画"）

`Objects.anim: Option<SnapAnim { idx, from, to, start, dur }>`，`frame_tick` 每轮推进：
**尺寸当场切到目标**（客户端立刻按新尺寸重排，只发一次 `EV_CONFIGURE`），
**位置用 ease-out cubic 插 140ms 滑过去**。

为什么不插值尺寸：客户端没有"按中间尺寸重排"的能力，每帧改宽高等于每帧逼它
重新布局 + 重新提交；只动 x/y 时它的缓冲一直合法，合成器直接按新位置 blit 就是
"滑过去"，和 Windows 11 的观感同源（它内部也是缩放旧内容 + 位移动画）。

真机验收 `node D:\snapdrag.js S4`：`[compd] snap owner=11 id=3 side=2
rect=(960,32,960,1008)`，落位后整屏干净、无残影（`D:\S4_snap.png`）。

切桌面（Alt+1..4）原来是整屏一次重合成、没有过渡——它要的是"整桌面交叉
淡入"，而那时合成是 CPU 逐四边形直接往扫描输出画，没有可独立缓存的图层。
合成层补上之后（§6.18）这条限制已经解除：现在是"旧桌面淡出 + 新桌面窗口
滑入"叠加。

### 6.16.3 剪贴板：协议与客户端早就有，缺的是服务端

`proto::clip`（`SET=0x0A01` / `GET=0x0A02` / `EV_DATA=0x8000|0x0AE1`）和
ObjectUI 的 `clipboard_set/clipboard_request/clipboard_take`、
终端里的 Ctrl+Shift+C/V 全都在——**compd 从来没实现过这两个请求**，所以
复制粘贴一直静默失败（终端日志是 `clip copy …` 之后 `clip paste got 0 bytes`）。

补的就是 compd 这一侧：`main` 里一个 `clipboard: Vec<u8>`，
`clip::SET` 收载荷留副本，`clip::GET` 回 `EV_DATA{len,bytes}`。

顺带把 gpui 的平台钩子接上（`objectui-forma/platform.rs`）：
`write_to_clipboard` → `clip::SET`，`read_from_clipboard` → 先取 `clipboard_take()`，
没有再发 `clip::GET` 并返回本进程刚写的副本（同步钩子 + 异步协议的折中）。

真机验收（`node D:\clipprobe3.js k4`）：终端里选中一行后 Ctrl+Shift+C →
`[terminal] clip copy 10 bytes`；回车后 Ctrl+Shift+V →
`[terminal] clip paste requested` / `got 10 bytes`，屏上提示符后面出现
`hello-clip`（`D:\clip_k4_paste.png`）。

## 6.17 切桌面滑入、每帧表的池化、键位表切换，以及 4.3/4.4 的复核

### 6.17.1 切桌面过渡：只有"窗口滑入"这一条路

整屏交叉淡入需要"把旧桌面整帧留一份、再按 alpha 逐像素混新帧"，而 compd 的
合成是 CPU 逐四边形光栅（Vulkan 侧也是 2D 管线，没有整屏采样），要做得再加
一块 1920×1080 的中间目标 + 一次全屏 blend。代价是一次几毫秒的额外合成，
换来的是每切一次桌面双倍帧时——不划算。

所以过渡改成"新桌面上的每扇顶层窗从右侧 160px 处滑回原位"：

- `SnapAnim` 从"单个 `Option`"扩成队列 `Objects.anims: Vec<SnapAnim>`；
  `frame_tick()` 每轮统一推进队列里所有条目，跑完的出队。
- `switch_workspace()` 在改完 `ws`、排完整屏重合成之后，给目标桌面上每扇
  `TOPLEVEL`（跳过 `MINIMIZED`）压一条 `from=(x+160,y)`、`to=(x,y)` 的动画。
- 时长 160ms、ease-out cubic，和吸附落位（140ms）共用一套步进代码。

**只插位置不插尺寸**这条约束在这里同样成立：滑入过程中客户端一次 `CONFIGURE`
都不发，它的缓冲一直合法，合成器只是把 blit 的落点每帧往前挪。

真机验收（`node D:\wsanim.js a1`）：Alt+2 切到空桌面 → Alt+1 切回，串口
`workspace -> 1` / `workspace -> 0` 两条都在；紧接着的心跳从 `pr=13 d=34 b=4`
跳到 `pr=21 d=101 b=35`（8 次呈现、67 个块、31 次 blit），再下一拍 `pr=21`
不再增长——说明队列确实跑了有限帧就收敛，没有空转。落位后的整帧与
`D:\_wa_a1_after.png` 完全一致（窗口回到 `(470,188)`，壁纸/dock/顶栏无残影）。

**一个取证上的限制**：`screendump` 本身要一两百毫秒，而过渡只有 160ms，
所以抓图中途帧（`_wa_a1_mid.png`）拍到的已经是落位后的画面——"过渡真的在动"
只能靠心跳里的呈现/块数跳变证明，不能靠单帧。这不是实现问题，是测试手段的
分辨率问题；要看中间帧得把时长临时调到 1s 以上。

### 6.17.2 4.3 direct scanout / 4.4 CPU 兜底：复核后是"早就做了"

此前表里把这两项记成"没做"，复核代码后更正：

- **4.3**：`ensure_vk()` 里 `const SCANOUT_DIRECT: bool = true`，`api::fb_map()`
  拿到的就是 `TRANSFER_TO_HOST_2D` 要读的那块客机 RAM，`Image::from_ptr` 直接
  当合成目标；`fb_direct=true` 时 `present_frame()` 只把矩形并进 `flush_pending`，
  批量收尾一次 `flush_now()`。串口实证：
  `[compd] scanout-map ptr=1d4032d55000 stride=1920 geom=1920x1080 want=1920x1080`
  + `[compd] compositor backend=vulkan target=1920x1080 scanout=direct-fb`。
  真正的"全屏独占直扫"（客户端缓冲直接挂到 scanout、连合成都不做）仍然没有。
- **4.4**：`present_inner()` 是 `if self.ensure_vk(sw, sh) { present_vk } else { present_sw }`，
  `present_sw` 是完整的逐像素光栅（内容 + 标题栏 + 阴影 + 软件指针 alpha 混合），
  最后 `fb_blit` 上屏。Vulkan 起不来时走的就是这条，不是"只剩串口"。
  缺的是**验收手段**：没有 `FORMA_NO_VK` 这类开关，没法主动验证兜底路径。

### 6.17.3 每帧表的池化（4.5）

`present_vk` 里原来每帧 `Vec::new()` 五张表（`surfs`/`bars`/`frames`/`clips`/`draw`），
外加一个 `order` 的 `(0..n).collect()`。按 60fps 算是一秒 360 次分配/释放。

改法：六张表挂到 `Objects` 上（`v_surfs`/`v_bars`/`v_frames`/`v_clips`/`v_draw`/`v_order`），
`present_vk()` 变成薄壳——进主体前 `core::mem::take` 出来，主体里只 `clear()` 保长度，
出口再还回去。

为什么包一层而不是在函数体里就地 `take`：主体有三处提前返回（`fb_direct` 直接返回、
`scene` 缺失返回 `-1`、正常 `fb_blit` 后返回），逐处手动还表容易漏一处就永久丢容量；
壳层保证"不管从哪条路出去，表都回池子"。

`order` 原来是 `for i in order`（消费掉），池化后改成 `for &i in order.iter()`——
不能把表 move 进循环，否则还不回来。

真机验收：`_build_r50` 全量构建 `EXIT=0`；`node D:\wsanim.js a1` 与
`node D:\snapdrag.js S5` 均通过，`D:\S5_snap.png` 吸附右半屏干净无残影
（池化没有把上一帧的残留带进下一帧——`clear()` 只清长度、`push` 覆盖写，
读的都还是本帧写进去的）。

### 6.17.4 键位表切换（2.2）：内核一张表变两张

键位解码不在 compd，也不在用户态——`main.rs` 里那句注释是准确的：
"用户态不再解码 scancode，也不再维护第二张键位表"。真正的映射表在
`kernel/src/platform/keyboard.rs`，两张静态表 `MAP_NORMAL` / `MAP_SHIFT`
（Set-1 scancode 直查）。所以 2.2 只能在内核侧做。

做法：

- 加两张同长（89）的 `MAP_DV_NORMAL` / `MAP_DV_SHIFT`（Dvorak）。
- `static LAYOUT: AtomicU8`（0 = US，1 = Dvorak）+ `fn map_normal(shift)`
  按当前布局 + Shift 状态选表；解码末尾改成 `let table = map_normal(shifted)`，
  越界检查对"当前布局的两张表"各查一次（原来只查 US 那两张，等于把
  "两张表等长"当隐式前提，任一表改动就会在中断上下文 panic）。
- 切换热键：Shift 按下（make code）时如果 `ALT` 已经按住，`LAYOUT.fetch_xor(1)`
  并打一行 `[kbd] layout -> dvorak|us`。Alt 先按、Shift 后按才算，平时
  Shift 选字/大写不受影响；切换后仍记 SHIFT 为按下，不吞这次按键。

**为什么先做 Dvorak 不做德语 QWERTZ**：`KeyEvent::Char` 的载荷是
`&'static [u8]`，表里只放得下单字节；德语要发 `ä/ö/ü/ß`，得把
"解码结果"从静态切片改成带缓冲的形态，牵动 `kbdout`/tty 整条链路。
Dvorak 是纯 ASCII，"布局可切换"这件事能完整落地并验收，多字节布局
（德语/俄语/中日韩）留给 IME 之外的另一条线。

真机验收（`node D:\kbdprobe.js k2`）：终端里先按物理 `a s d f` → 屏上
`asdf`（`sh: command not found: asdf`）；`alt+shift` → 串口
`[kbd] layout -> dvorak`；同样四个物理键 → 屏上 `aoeu`
（`sh: command not found: aoeu`，`D:\_kb_k2_dvc.png`）。
Dvorak 的 `a o e u` 正好是 home row 四个键的目标字母，一眼可判。

**踩到的坑**：第一次用物理 `a b c d` 验，切完出的是 `axje`，看着像表错了。
其实没错——Dvorak 里物理 `b` 在底排中间、输出 `x`，`c` 出 `j`，`d` 出 `e`；
"abcd" 本来就不是 Dvorak 的招牌样例，招牌是 `asdf → aoeu`。验收样例选错
会把自己坑进"表写错了"的假象里。

## 6.18 合成层：整屏快照 + 交叉淡入

### 6.18.1 之前为什么做不了

合成（compositing）本身一直有——z 序、遮挡剔除、圆角 alpha 裁形、阴影、
damage 搬移、直写扫描输出。缺的是**图层**：没有"一整帧画面能独立缓存、
再按不透明度整体叠回去"的东西。`present_vk` 是边排序边往扫描输出上画，
画完即弃，屏上那一帧没有副本可留。

所以切桌面只能让窗口滑进去（§6.17.1），不能"旧桌面淡出"。

### 6.18.2 做法：快照当图层，只在过渡期花这笔钱

`struct Layer { px: Vec<u32>, w, h, start, dur, frames }`，一块整屏 RGBA
（`0x00RRGGBB`，和扫描输出打包格式一致）离屏缓冲。

- **抓取**（`capture_scanout`）：只在直写扫描输出时可用——那种模式屏上
  一整帧就是客机内存里映射进来的 framebuffer，`fb_map()` 拿指针直接
  `extend_from_slice`，不需要任何读回命令。必须在"新桌面画上去之前"抓，
  所以调用点在 `switch_workspace` 里 `repaint_rects` 之前。
- **叠画**（`fade_apply`）：逐像素 lerp `dst = dst*(1-a) + layer*a`，
  `a = (1-t)*255`。调用点在 `present_frame` 里、`flush_now` **之前**——
  必须在这个窗口做：新桌面已经合进扫描输出、还没 flush，掺完一起推上去，
  否则屏上会先闪一帧纯新桌面。
- **推进**（`frame_tick`）：过渡期间把 `pending` 定成整屏、`next_frame_ns`
  清 0，强制每轮都"整屏重合成 + 叠旧桌面"。不等帧点是因为整个过渡只有
  220ms，等帧点会把帧数压到两三帧。`t>=1` 时撤层，再整屏合一次干净帧
  （否则最后一帧还带着 `a≈1/255` 的旧像素）。
- 叠在窗口滑入之上：旧桌面在淡出，新桌面的窗口同时滑到位。

**成本只在过渡期**：稳态每帧一个像素都不多画；220ms 里 9~11 帧整屏合成
+ lerp。这是选"快照 + 过渡期叠加"而不是"永远先合成到图层再拷到扫描输出"
的原因——后者要把现在的直写路径整条退化成多一次全屏拷贝。

### 6.18.3 边界

- 非直写模式（Vulkan 离屏 target / 软件回退）没有抓取路径：要读回得先
  `TRANSFER_FROM_HOST`，这一版不做，那两条路上切桌面只有窗口滑入。
- 没有做"每扇窗一层"：多层缓存要处理失效、内存、合成顺序，换来的是
  per-window opacity 和整窗 transform——现在没有需求推着做。
- 硬件指针平面不参与淡入（它在设备侧单独扫），观感和 Windows 一致：
  指针始终清晰。

### 6.18.4 验收

`node D:\wsanim.js a2`：串口 `workspace -> 1` 之后 `[compd] ws-fade done
frames=11`，切回后 `frames=9`——两次过渡分别跑了 11/9 帧整屏叠加。
心跳新增 `wf=`（累计叠画帧数）。

视觉上抓到两张中途帧（`D:\_wa_a2_mid.png`、`D:\_wa_a2_mid2.png`）：壁纸有
双重曝光、终端窗口是半透明幽灵，正是"旧桌面淡出、新桌面淡入"的中间态；
过渡结束后 `D:\_wa_a2_after.png` 干净落位。

## 6.19 缩放时"外框先变、内容后变"：两半都要补

现象：拖边框改窗口大小，SSD 外框（compositor 自己画的）立刻跟手，窗口内容
要过很久才变成新尺寸——中间那段时间右边/下边是一块空白。

算下来是两处各自独立的问题，任何一处不修都能重现这个现象。

### 6.19.1 compd 只在松手时通知客户端

`pointer_motion` 的 `Resize` 分支只改 `windows[idx]` 的几何 + 记 `drag_dirty`，
`EV_CONFIGURE` 是全流程**唯一**一次，发在 `pointer_release`（松手）里。
注释也写明了这个设计："拖动期间由 compd 本地改几何并重合成（跟手），松手才把
最终几何通过 EV_CONFIGURE 告诉客户端"——当初是为了省掉客户端的重排开销，
代价就是内容全程不知道新尺寸。

修法（`objects.rs`）：`Resize` 分支里，尺寸真的变了就攒一条 `live_conf`，
由主循环每轮输入排空后取走投递：

- 节流 **33ms**（≈30fps），不是每条 motion 都发。客户端一次重排 + 重交要
  几毫秒，逐条发会把它的帧队列灌满，反而更慢。
- 尺寸没变（只挪 x/y）不发——那种情况客户端不需要重排。
- `live_conf_size` 记住上次发出去的量，避免同尺寸重复发。

### 6.19.2 客户端收到 CONFIGURE 后没人要帧

`objectui-forma/window.rs` 的 `window::EV_CONFIGURE` 分支做得挺全（按新尺寸
`realloc` 后备缓冲、`renderer.resize`、作废光栅与上一帧列表、回调 `on_resize`），
但**没有任何"立刻要一帧"的动作**。而 gpui 的重绘是 invalidator 驱动的：
`on_resize` 回调不一定会让它变脏，于是这一帧会一直等到下一次真实输入
（敲键盘、动鼠标）才画——这正好解释了"过很久"：不是慢，是**没被叫醒**。

修法：分支末尾置 `self.force_next = true`。平台 tick 每 2ms 对每个窗口调一次
`request_frame()`，它消费这个标志、带 `force_render: true` 真重画一遍。
不能在这个分支里同步调 frame 回调——那是重入 gpui，§6.15 已经踩过一次。

### 6.19.3 验收

诊断计数：`buffer::CREATE_SHM` 里，若当前正拖着一个 `Resize` 且 owner 对得上，
打一条 `[compd] live-resize buffer=WxH`（只打前 8 条，`STAT_LIVEBUF`）。

`node D:\resizeprobe.js r2`：按住终端右边框从 x=1448 分三步拖到 1850，串口
```
[compd] live-resize buffer=1152x640
[compd] live-resize buffer=1344x640
[compd] live-resize buffer=1408x640
```
三块新缓冲分别对应窗口宽 1130 / 1280 / 1380（客户端按 64px 取整）——**按住
没松手时客户端就已经按新尺寸重排重交了**，这就是修好之前做不到的那件事。
帧上内容铺到新外框边（`D:\_rz_r2_s3c.png`）。

`node D:\resizeprobe.js r3` 把拖拽反向做了一次缩小（1850 → 900 → 700）：窗口
收到 231 宽、内容裁在框内不溢出、外框与三个圆角按钮都在新位置
（`D:\_rz_r3_s5c.png`）。缩小不触发 `realloc`（缓冲只增大不回收），所以
`live-resize` 那三条只在放大阶段出现，符合预期。

## 6.20 合成性能：先量，再砍（落影占 89%）

### 6.20.1 先给 draw 分段计时

`d=` 原来只有一个总毫秒数，看不出该往哪儿下手。`present_vk_body` 里把 draw 拆成
两段打点，心跳尾部加两列：

- `shd=`：落影段（`shadow_for` + 四条边带的 `cmd_draw_textured_clip`）。
- `cnt=`：内容 rects 循环。
- 后来为了分清"生成 SDF"和"混合上屏"，又单独加一列 `gen=`（`shadow_for` 内部那
  一笔，包含在 `shd` 里）。

真机取证（`node D:\resizeprobe.js p1`，按住右边框把终端拖到 1433 宽）：
`pr=21 pms=419 d=230 shd=188 cnt=18`。即 **每帧 draw 11ms，其中落影 9ms（89%）、
内容 0.9ms**。内容走的是 1:1 不透明直拷（XRGB，`blit_opaque` 逐行 memcpy），本来就
在带宽上界；落影是 `blend=true` 的 ARGB 源，掉在 `raster.rs` 的通用逐像素循环里：
每像素两次浮点（`u = ul + du_dx*(x+0.5-xmin)`、`(u*tw) as i32`）+ `blend_over`
（3 个闭包、每通道一次整数除法）。

### 6.20.2 三刀，都在 `libvk/src/raster.rs` 与落影绘制点

1. **`/255` 换成乘法**：`blend_over` 原来每通道 `(s*a + d*inv + 127)/255`。改成
   `((x+128)*257) >> 16`——在 `x <= 255*255` 上与四舍五入除法**逐值等价**，但没有
   硬件除法。落影环一帧十万级像素、每像素三次除法，这一条在 TCG 下是实打实的。
2. **1:1 轴对齐 + 需要混合的整数快速路径**：落影四条边带、圆角内容都是 1 纹素对
   1 像素，`u/v` 只随 x/y 走一步。把 `ty`/`tx0` 提到行外、行内整数 `+1` 步进，
   去掉每像素两次浮点乘加和一次越界判断；行首落在纹素网格之外时按同一套式子
   逐像素退回（绝不留空）。整行全不透明时直接整段拷贝。
3. **纯黑 alpha 源走打包压暗**：`TexPipeline` 加一个 `black_src` 标志，只有落影
   管线置真（落影纹理就是 `(a<<24)|0`）。命中时混合退化成
   `dst * (1 - a)`，三个通道两条打包乘法一次算完（B/R 走一条、G 走一条，
   `darken()`），并且**无分支**——`a==0` 时最多压暗 1 个 LSB（羽化区看不出来），
   `a==0xff` 正好得纯黑，省掉每像素两次 alpha 判断。
4. **边带内缩 8px**：SDF 的 alpha 只在 `sdf < SHADOW_FEATHER(18)` 处非零，而纹理
   四周留的是 `SHADOW_PAD(26)`，最外圈 8px 恒为 0。四条边带按内缩 8px 的矩形画
   （UV 仍按整张纹理归一化），环面积 114k → 60k px，像素一个不少地还在原来的
   位置上。

定点基准（`node D:\perfprobe.js`：抓终端标题栏左右横拖 ±30px，**窗口尺寸不变**，
每帧工作量恒定，看 `PER-PRESENT`）：

| 构建 | 每帧 draw | 其中落影 | 内容 |
|---|---|---|---|
| r57（只加了计时） | 6.00ms | 5.44ms | 0.33ms |
| r58（1+2+3） | 3.00ms | 2.33ms | 0.42ms |
| r61（再加 4） | 3.25ms | 2.75ms | 0.33ms |

**落影混合砍到 2.4ms 上下、整帧 draw 砍一半**。注意这台机器是 TCG 全模拟，
同一个构建连跑三次的 `d` 在 3.2 / 5.3 / 7.9ms 之间跳（宿主抢 CPU），所以上表取的是
多次运行的**最小值**，单次读数不可比。

### 6.20.3 真正的缩放瓶颈不在混合，在"每帧重算 SDF"

加上 `gen=` 之后真机数据立刻变脸：`node D:\resizeprobe.js p7` 得
`pr=21 d=167 shd=141 gen=133`——**`gen` 吃掉了 `shd` 的 94%**。原因很直白：
拖边框时窗口每变一个宽度就是一张新的 `(w+52)×(h+52)` SDF 图，1M 像素逐像素
`sqrt` + `t^2.5`，一张 ~16ms；一次手势 8 张，几百毫秒全花在重算同一形状的落影上。
混合那点钱反而已被压到 8ms/20 帧 = 0.4ms。

做法：`Objects.resizing`。`pointer_motion` 的 `Resize` 分支置真、`pointer_release`
置假；为真时**不生成**新 SDF，直接拿缓存里最近一张按当前"窗口+PAD"矩形拉伸铺上
（UV 一律按当前投影矩形归一化，所以精确纹理时等价于 1:1，拉伸时就是软阴影被
轻轻拽一下，看不出来），松手后再按最终尺寸精确生成一次。

`node D:\resizeprobe.js p8/p9`：

```
p7: pr=21 d=167 shd=141 gen=133 cnt=21
p9: pr=21 d=115 shd=62  gen=50  cnt=51
```

串口里 `[compd] shadow texture` 的条数从 8 条降到 3 条（顶栏、dock、终端各一次），
**整个拖拽过程零生成**；剩下的 `gen=50` 是收尾那一张 + 启动那几张。缩放帧 draw
11ms → 5.5ms、落影 9ms → 3ms。中途帧的边角（`D:\_p9_rb.png`）与松手后的静止帧
（`D:\_p9_end.png`）都没有接缝或错位。

### 6.20.4 还能再往下砍什么（没做，写在这免得重复试）

- 落影按 **1/2 分辨率**画再放大：像素 /4，但软阴影在 2× 最近邻下会出现 2px 台阶，
  用户对像素敏感，先不动。
- 内容这一侧已经没有可砍的：1:1 不透明直拷就是 memcpy，剩下的量级是帧面积本身。

## 6.20.5 把 SDF 生成也砍掉：可分离 + 就地复用（第二刀）

上一节把"混合"砍完之后，`gen=` 成了新的头号项：`node D:\resizeprobe.js p7` 里
`shd=141`、其中 `gen=133`。再把 `shadow_texture` 拆成 `alloc + fill` 两段计时，
真身露出来了：`1032x700 in 16ms (alloc 16 + fill 0)` —— **填一遍 SDF 只要 0~1ms
都不到，16ms 全在"新分配一张 3MB 图 + 首触零页"上**。

两件事一起改：

1. **生成按可分离性写**（`fill_shadow`）。圆角矩形 SDF 有两条退化：
   行落在窗口竖直中段（`qy <= 0`）时 `sdf = qx - r`，只跟 x 有关；列落在水平中段
   （`qx <= 0`）时 `sdf = qy - r`，只跟 y 有关；只有四个角上 `qx`、`qy` 都 > 0 才真
   要开方。于是：
   - 竖直中段每一行 = 一条预先算好的**列 profile**，整行 `copy_from_slice`；
   - 上下边带的中段整段 `fill` 一个常数；
   - 只有两端（`PAD + r` 列，各 ~36 列）逐像素算，且那里 `qx` 可能已经进到圆角带里，
     所以仍用原式 `sqrt(mx²+my²) + min(max(qx,qy),0) - r`，不能简化成 `sqrt(qx²+qy²)`。
   - `t^2.5` 里的 `sqrt` 换成 **1/4 像素量化的查表**（`SHADOW_LUT_N = 73`），量化误差
     两三级 alpha，羽化区看不出来。
   `sqrt` 从百万次降到几千次，fill 16ms → **0~1ms**。
2. **缓冲就地复用，不再分配**（`ensure_shadow`）。以前按尺寸缓存 8 张
   （8×3MB，且每换尺寸都要新 `create_image`）；现在最多留 4 张
   （面板 / dock / 终端 / 再来一个窗口），命中直接复用，没命中就把最旧那张
   **就地**改尺寸再重填（`Vec` 只增不减，容量够时不重新分配）。

`node D:\resizeprobe.js p15`（三次见到的生成全部发生在窗口首次出现/首次变大，
此时扩容仍要写一遍零页）：

```
[compd] shadow texture 1920x32  -> 1972x84  in 7ms  (reuse=false)
[compd] shadow texture 1920x40  -> 1972x92  in 3ms  (reuse=false)
[compd] shadow texture 980x648  -> 1032x700 in 29ms (reuse=true)
```

3. **别为零页付费**（`libvk::Image::resize_uninit` + `shadow_buffer`）。`Image::resize`
   扩容时 `v.resize(need, 0)` 先把新区域写一遍零，而落影紧接着会把每个像素都写一遍
   ——这一半是白写的。新增的 `resize_uninit` 只 `reserve` + `set_len`（调用方保证
   全覆盖写，SAFETY 注释写在方法上），新缓冲再用 `create_image(1,1)` + 一次把容量
   顶到"整屏 + PAD"，于是之后任何窗口尺寸都只是改 `width/height`：不重新分配、
   不清零，只有真正写到的那块区域才落页。

`node D:\resizeprobe.js p19`：

```
[compd] shadow texture 1920x32  -> 1972x84  in 8ms (reuse=false)
[compd] shadow texture 1920x40  -> 1972x92  in 4ms (reuse=false)
[compd] shadow texture 980x648  -> 1032x700 in 8ms (reuse=false)
心跳：pr=15 d=42 shd=33 gen=26 cnt=5
```

对比：

| 阶段 | 心跳每帧 d | gen（同一手势内累计） | 一张 1032×700 |
|---|---|---|---|
| r60（只加计时） | 167ms/21 帧 ≈ 8.0 | 133 | 16ms（alloc 16 + fill 0，那时 fill 还是逐像素 sqrt） |
| r62（可分离 + 量化 LUT） | — | — | fill 0~1ms，但 alloc 仍 16~29ms |
| r68（缓冲就地复用，4 张） | 3.25 | 46 | 29~33ms（扩容仍要零页） |
| r69（`resize_uninit` + 顶到整屏容量） | 2.8 | 26 | **8ms** |

缩放拖动期间依旧**零生成**（`stretched` 那条路）。定长基准 `d=3.25ms / shd=2.54ms`，
与可分离化之前持平——这一轮优化只动"首次出现/首次变大"的一次性成本，没有牺牲稳态。

正确性：`resize_uninit` 依赖"调用方全覆盖写"。`fill_shadow` 的覆盖是完备的——竖直
中段整行 memcpy，其余行"中段 fill + 两端逐列"，两端与中段的列区间在窗口比半径还窄时
会重叠而不是留空。`D:\_p18_full.png` / `D:\_p18_tr.png`（窗口右侧落影 3× 放大）
没有任何未初始化噪点。

剩下的一次性成本就是**这台机器上 2.9MB 的首次落页**，跟清零无关了。

**试过又回退的一条**：开机先把一张"整屏 + PAD"（1972×1132 = 2.23M px）的落影缓冲
预落页，让第一扇窗口的首次触页在启动时付掉。实测预热本身 `fill(0)` 2.23M px 要
**93ms**，而它省下的是每次窗口首次出现的 8~12ms——**93ms 换 8ms，亏**，且只保住
"第一个大窗口"（面板/dock 那种整宽窄条会把大缓冲吃掉，还得再按面积阈值挑，更绕）。
已回退（r70 → r71），落影缓冲保持"按需分配 + 整屏容量 + 不清零 + 就地复用"，
一次性成本留着。真要再压只能上共享页/超大页，这台 TCG 机器上不划算。

视觉核对：`D:\_p16_full.png` 全屏帧——四个圆角、四边落影、顶部下拉面板与 dock 的
阴影都在，角上没有缺口；`D:\_p14_bot.png`（3× 放大窗口下缘）梯度平滑无接缝。

## 6.21 §4.1 scale 三段 + §4.4 的 A/B 开关

前三轮已经把 §1 的 1.1/1.2/1.3、1.6 补完（§6.15/§6.16/§6.21 之外的章节）。这一轮
把 §4 里"能立刻验收"的三条一次做完：**4.1（比例因子）**、**4.4（A/B 开关）**、
4.3 的直扫（单列在 §6.22）。

### 6.21.1 4.1：scale 要打通三段，缺一段就是"半截 Hidpi"

比例因子不是一个常量，是**三段契约**，只改一段就会表现为"窗口放大了但字没变"或
"字放大了但标题栏还是 28px"：

1. **wire 段（`libwire::proto::output`）**。`output::INFO` 的请求/应答原本只有
   `(w, h)` 8 字节，现在应答带第三个 u32 `scale_milli`（1000 = 100%），
   配套 `info_body(w,h,scale_milli)` / `parse_info(payload) -> Option<(u32,u32,u32)>`：
   老服务端的 8 字节载荷解析成 scale=1000，取值 clamp 到 250~4000。compd 收到
   `INFO` 回一条 `EV_CHANGED`，载荷就是"当前屏幕尺寸 + 当前 scale"。
2. **compd 段（`objects.rs`）**。`SCALE_MILLI: AtomicU32` 默认 1000，
   `sc(v) = v * scale / 1000`、`sxf(f)`、`scf()` 三个换算函数，**所有装饰常量改成
   "逻辑值 × scale"**：`TITLEBAR_H`（顺带决定窗口内容矩形、拖拽命中带、最小高度）、
   关闭/最小化两颗圆点（直径/间距/内缩，命中判定与绘制两处同步改）、
   `RESIZE_BORDER`、`MIN_WIN_W/H`、标题栏 1px 分隔线（`sc(1).max(1)`，别在 100%
   以下消失）。落影的 `SHADOW_PAD/DROP/RADIUS/FEATHER` 也全部走 scale，LUT 从
   定长改成按最大 200% 预留（`SHADOW_LUT_MAX`）。指针最麻烦：`cursor_texel()` /
   `ibeam_texel()` 原来直接按物理像素算 SDF，放大后抗锯齿带宽会跟着变粗，改成
   **"物理 texel → 逻辑坐标（÷k）算 SDF，距离再 ×k"**，AA 仍是 1 物理像素；图集、
   光标平面位图、软 sprite、UV 全部改用 `cw()/ch()`；SVG 素材按物理尺寸光栅化
   （日志 `[compd] cursor art arrow=svg ibeam=svg (26x26)` 会随 scale 变尺寸）。
3. **客户端段（`objectui-forma`）**。`FormaPlatform::new_sized` 在 `Channel::connect`
   之后**先发 `output::INFO` 并轮询 60ms 等回复**（超时按 1.0 继续，打一行
   `[forma] output scale=1000‰`），若后续收到 `EV_CHANGED` 就更新静态
   `platform::SCALE_MILLI` 并给每扇窗 `notify_scale_changed()`。窗口侧
   `bounds()/content_size()` 返回"物理 ÷ scale"的逻辑尺寸，`resize(new_size)` 乘回
   scale，`scale_factor()` 返回 `scale()`，`create()` 的 bar 也乘 scale。**注意
   `notify_scale_changed()` 只触发 `on_resize` + 强制一帧，不能清 `raster`/`prev_list`**
   ——清了以后图集贴图与缓存尺寸对不上，实测表现是"图标只画出半截"。

现场验收：`FORMA_SCALE=1.5`（也接受 `150`/`150%`）启动，或运行期按 **Alt+0**
在 100 → 125 → 150 → 100 循环（`set_scale_milli` 会清落影缓存、整屏重画，并给所有
client 广播 `EV_CHANGED`，串口打 `[compd] scale=1500‰`）。

`D:\_sz_c1_s150.png`（带终端、150%）：磁贴/字号/dock/时钟整体放大，终端标题栏
28 → 42px，内容紧贴 bar 下方没有脱节，I 形指针同步放大且边缘仍清晰。
`D:\_sc_a2_s125.png` 是"清了 raster"那一版的失败样本（图标半截），
`D:\_sc_a3_s125.png` / `D:\_sc_a3_s150.png` 是修好之后的同一场景。

### 6.21.2 4.4：A/B 开关，以及"兜底路径少一层"的真缺口

加开关本身很小：`Objects` 加 `force_sw`（`FORMA_NO_VK=1` 时置位）与 `direct_logged`，
`present_inner` 变成

```
先试 present_direct（§6.22）
再 if !force_sw && ensure_vk(..) { present_vk } else { present_sw }
```

`toggle_present()` 翻位并整屏重合成一次，绑 **Alt+V**，动作里打 `[compd] present=sw|vk`。

真正的收获是**一开 A/B 就看见 SW 少一层**：`present_sw` 当时只画"桌面底色 + surface +
软指针"，**完全没有 SSD 标题栏、两颗圆点、焦点框、落影**——VK 崩了以后界面直接退化成
"无边框方块"。已把 `present_sw` 第二段重写成按 z 序走：

1. 每窗先落影（复用同一套 SDF：pad/drop/radius/feather 全按 scale），
2. 再贴内容，
3. 最后统一画标题栏 + 分隔线 + 两颗圆点 + 1px 外框（外加吸附预览框/拖放落点框）。

落影用局部闭包 `blend`/`solid` 直接混进 `scene.pack`，不额外分配。

验收：`D:\swprobe.js`（开终端 → Alt+V → 拖窗 → 切回 VK）。串口 `present=sw` /
`present=vk` 各一条；`D:\_sw_b2_sw.png` 与 `D:\_sw_b2_vk.png` 目视一致（标题栏、
黄/红两点、焦点框、落影、dock 高亮、软指针都在），SW 下拖窗 `D:\_sw_b2_swdrag_c.png`
无残影。修复前的对照是 `D:\_sw_b1_sw.png`（没有标题栏）与 `D:\_sw_b1_sw_tr.png`
（同区域只有灰点）。

## 6.22 §4.3 全屏独占直扫：四个"看起来都对"的判定条件

目标：**唯一一扇全屏窗、缓冲盖满屏幕时，不要再合成一遍**——damage 直接从客户端
缓冲逐行写进扫描输出（`fb_direct` 时 `vk.target` 就是映射进来的 fb），标题栏/圆角/
落影/外框一律不画，并把上一帧的 flush 并集一次性推给 GPU。

`direct_client()` 判定 + `present_direct()` 逐行 memcpy，`present_inner` 第一顺位就是它。
进快速路径的**第一帧强制整屏刷**（`direct_logged` 之前把 damage 扩成整屏），否则
fb 里还留着上一帧"桌面 + 小窗 + 落影"的旧像素。

实现只花了半天，调试花了三轮，全部是**判定条件写得太"直觉"**：

| 症状（串口） | 真因 | 修法 |
| --- | --- | --- |
| `fullscreen toggled` 一次都没有 | `toggle_fullscreen()` 用 `self.focus?`，而 `objects.focus` 只记"被点过的最上层顶层窗"；桌面外壳/纯键盘焦点情况下它是 `None`，Alt+F 直接静默 | 焦点窗口找不到时退到 z 序最上面的可见顶层窗（与 Alt+Tab 一致），并打 `[compd] fullscreen: no target window` |
| `composite (not-full)` 之后一直 `(buf)` | 判定要求 `buf == screen`，但客户端按 64 对齐分配：1920×1080 的窗拿到的是 **1920×1088** 的缓冲 | 改成"**盖满**"（`bw >= sw && bh >= sh`），逐行拷贝再按目标高度收边 |
| 仍然 `(buf)`，日志 `buf 980x620 surf=980x620` | 判定用 `b.w.min(s.w)`，而 **surface 的 w/h 是 CREATE 时那一份**（compd 至今没有 surface 改尺寸的请求，客户端 resize 只换 buffer）——全屏后 buffer 长到整屏了，`min()` 还停在窗口出生时的 980×620 | 判定只看**缓冲尺寸** `b.w/b.h` |
| 变成 `(rect)` | surface 的 x/y 也是 CREATE 时的值（含当时代标题栏偏移），全屏后停在 `y=28` 这种历史值上 | 直扫起源固定按缓冲 `(0,0)` 算：全屏窗没有装饰，客户区左上就是窗口左上 |

另外两处必须一起改，否则"进了快速路径但画面不对"：

- **客户端不再减标题栏**。`window.rs` 的 `EV_CONFIGURE` 原本无条件 `h -= TITLEBAR_H`；
  全屏窗没有 SSD 标题栏，减这一下缓冲永远比屏幕矮一条 bar，直扫条件永远不成立。
  现在会解析载荷里的 `state`，`FULLSCREEN` 时 `bar = 0` 并同步 `self.fullscreen`。
- **panel 完全不参与直扫判定**。全屏独占的语义就是"桌面外壳不出现"（macOS 全屏、
  Win32 全屏独占同义）；判定里只要有一扇可见的非全屏顶层窗就退回合成，panel
  本身既不计数也不比 z 序。

验收（`D:\dsprobe.js`，r87）：开终端 → Alt+F：

```
[compd] fullscreen toggled owner=11
[compd] scanout=direct-client 1920x1080 surf=2073600
[compd] scanout: composite (not-full)     ← 再按一次 Alt+F 还原
```

帧图：`D:\_ds_d8_fstyped.png`——终端铺满 1920×1080，**顶栏/程序坞全部消失**（独占），
在全屏里 `echo direct-scanout` 正常出字，I 形指针在；`D:\_ds_d8_back.png`——再按一次
Alt+F 回到浮动几何，壁纸、胎面标题栏三颗点、落影、内容全部完好，没有残像。

仍然没做的（写清楚免得下次又当成 bug）：**真正的零拷贝**（scanout resource 直接指向
客户端页）要 virtio_gpu 把客户端缓冲 attach 成 resource。本机 `[virtio-gpu] scanouts=0x1`、
present 只有 `TRANSFER_TO_HOST_2D + RESOURCE_FLUSH` 两条命令，所以现在省掉的是
"合成（混合/落影/装饰/圆角）"，留下的是一次**逐行 memcpy 进 fb**。

> **后续（§6.23，同日收口）**：那句"留下的 memcpy"已经不在了——客户端缓冲的连续物理页
> 现在直接 `RESOURCE_ATTACH_BACKING` 成 scanout 0 的资源，`present_direct` 在绑定成功后
> 只发 `TRANSFER_TO_HOST_2D`（包围盒）。本节描述的四个判定错误、客户端不减标题栏、
> panel 不参与判定**全部保留有效**，只是"写进 fb"换成了"写进资源"。

## 6.23 §6.23 真零拷贝：客户端 shm 直挂 scanout 0

§6.22 结束时留下的那句话是"还差一步：要 virtio_gpu 把客户端缓冲 attach 成 resource"。
这一步做完了，串口从

```
[compd] scanout=direct-client 1920x1080 surf=2073600        ← §6.22：逐行 memcpy 进 fb
```

变成

```
[virtio-gpu] scanout src=client rid=0x3 phys=0x1f69000       ← 资源背衬 = 客户端页
[compd] scanout=zero-copy 1920x1088 stride=1920 cap=21
[virtio-gpu] scanout src=fb (unbound)                        ← 退出全屏，scanout 还给 fb
```

### 6.23.1 接口：三条 syscall，参数卡在"没被占用的号段"

`0x3F8-0x3FF` 那段已被 `SYS_FB_*` 占掉，761 是 `SYS_INPUT_BYTE_POP`，758-760、762-763、
767 也都用了；**764/765/766** 是空的，就落在那里：

| 号 | 名字 | 参数 | 语义 |
| --- | --- | --- | --- |
| 764 | `SYS_SCANOUT_BIND` | `fd, stride` | 把 cap 指向的 shm 挂成 scanout 0 的源；只收**物理连续**区域（散页返回 `-95`） |
| 765 | `SYS_SCANOUT_FLUSH` | `x\|y<<32, w\|h<<32` | 只把这块矩形从绑定缓冲推到宿主纹理，**不读 framebuffer** |
| 766 | `SYS_SCANOUT_UNBIND` | — | scanout 0 还给 fb 资源，调用方随后整屏重画 |

权限与 `SYS_FB_MAP` 同一条规则：只有 `vga::takeover_owner()` 能改"屏幕在显示谁的内存"。
驱动侧的落地是 `Controller` 新增 `ext_rid/ext_stride/ext_w/ext_h`（`RESOURCE_INVALID`
表示未绑定），`ext_bind` 走 `RESOURCE_CREATE_2D(B8G8R8X8) + ATTACH_BACKING(单条 MemEntry)
+ SET_SCANOUT`，`ext_flush` 走 `transfer_and_flush_rect_rid_st`（显式 stride 版本，从
`transfer_and_flush_rect_rid` 里拆出来的），`ext_unbind` 先 `SET_SCANOUT` 回
`ctrl.resource_id` 再 detach/unref/free。

内核侧 `sys_scanout_bind` 拿 `CapObject::ShmRegion(id)` → `shm_scanout_phys(id)` →
`vga::scanout_bind(phys, bytes, stride)`；`vga.rs` 里三个 `AtomicUsize` 存 kmod 注册的
回调（`Kfn_fb_enable` 从 11 参扩到 14 参，尾部追加 bind/flush/unbind）。

### 6.23.2 三个真问题，都不是"驱动写错了"

**(1) 客户端 surface 的 shm 根本不连续。** 第一次真机就是 `bind rc=-95`：

```
[SHM] contig fail frames=0x7e9
[SHM] free frames=0x2e081  largest run frames=0x7c9
```

760 MB 空闲、最大连续段 1993 帧，而 1920×1080 要 2025 帧——**差 32 帧**，纯碎片化。
alloc 三级回退（`ContigOnNode`→`Contig`→`ContigBelow(4G)`）全落空，于是走 scatter，
`shm_scanout_phys` 只能返回"散页"。这不是驱动能救的，是**谁给客户端缓冲付物理账**的问题。

做法：`pmm` 里加**scanout 连续池**（§6.23.3），启动期一次性留 64 MiB 连续帧，之后的
`shm_create` 在三级回退之后再向池子要一段。

**(2) 池子的"一次性租借"被桌面底板抢走了。** 第一版池只允许一个租户，结果：

```
[PMM] scanout arena leased frames=0x7e9     ← 桌面底板 1920×1080 拿走了
[compd] bind shm id=6 bytes=0x7f8000 scatter=1   ← 全屏客户端 1920×1088 只能散页
```

桌面底板本身就要一整屏连续物理，全屏客户端缓冲也要——**两个租户同时存在**。改成池内
自带位图（first-fit，`ARENA_BITS`），可多租户，`scanout_arena_free(phys, frames)` 按
范围清位。

**(3) `stride` 的单位把人骗了。** 绑定成功、画面却是"左边一条"：

```
[compd] scanout=zero-copy 1920x1088 stride=1920
```

`ext_bind` 里写了 `w = stride / 4`（按字节理解），于是资源被建成 **480×1088**，
QEMU screendump 跟着变成 480×1080——一眼就能看出来，但没看帧图就会以为"绑定成功=做完了"。
`stride` 与 `ctrl.fb_stride` 同单位：**像素**（`TRANSFER` 的 offset 是 `y*stride*4 + x*4`）。
改成 `w = stride`。

### 6.23.3 连续池怎么写才不把内存记账搞坏

`kernel/src/mm/pmm.rs`：

- `scanout_arena_init()`：在 `init` 末尾、`reserve_kernel_image()` 之后调用（此时内存还近乎
  完整），`alloc_contig(16384)` 整段留 64 MiB；拿不到就逐级减半到 2048 帧。
- 这些帧在 PMM 位图里**永久是"已用"**，永不回到通用分配器；池内自己用 `ARENA_BITS`
  （`[u64; 256]`，1=已租）做 first-fit。
- 池内可多租户：桌面底板（2025 帧）+ 全屏客户端（2040 帧）同时在池里，容量够 8 个
  1920×1088 缓冲。
- `free_frame` 里加一条**锁自由**的拒绝：`scanout_arena_owns(phys)` 命中就打
  `[PMM] refused free of scanout arena frame` 并返回。这一条是安全阀——真把池帧放回通用
  分配器，下一个页表/堆分配就会复写正在扫描输出的像素。锁自由是必须的：`free_frame`
  已经持有 PMM 锁，池子的 base/cap 因此放在 `AtomicU64` 而不是第二把锁里。
- `shm.rs` 的 `shm_free_frames` 对池内区域只 `dec_refcount` + `scanout_arena_free`，
  不进 quarantine（quarantine 到期会 `mark_free`，那等于把池帧偷回通用分配器）。

### 6.23.4 compd 侧：绑定/续刷/解绑都在 `present_direct` 里

- 未绑定或 cap 变了 → `scanout_unbind`（若上一份还绑着）→ `scanout_bind(cap, stride)`
  → 成功就打 `[compd] scanout=zero-copy {bw}x{bh} stride={stride} cap={cap}`，并**首帧
  整屏** `scanout_flush(0,0,min(bw,sw),min(bh,sh))`（fb 资源切过来时纹理里没有旧像素，
  但客户端缓冲里可能只有脏区被画过）。
- 已绑定 → 只 `scanout_flush(damage)`。
- 绑定失败（`-95` 散页 / 池满 / 驱动 `-5`）→ 打 `[compd] scanout: bind rc={rc} -> memcpy path`
  并退回 §6.22 的逐行 memcpy + `flush_pending`，功能不降级。
- 退出全屏 / 目标窗换了 → `present_inner` 里 `scanout_unbind()`、清 `direct_bound/direct_cap`、
  `direct_logged=false`、整屏 `present(0,0,sw,sh)` 一次，把壁纸/装饰重新合成回来。

### 6.23.5 验收（r94，`D:\dsprobe.js zc5`）

```
[compd] compositor backend=vulkan target=1920x1080 scanout=direct-fb
[compd] fullscreen toggled owner=11
[virtio-gpu] scanout src=client rid=0x3 phys=0x1f69000
[compd] scanout=zero-copy 1920x1088 stride=1920 cap=21
[virtio-gpu] scanout src=fb (unbound)
[compd] fullscreen toggled owner=11
```

同时段心跳 `f=1 d=85 pms=164`（§6.22 的 memcpy 路径同条件为 `f=2 d=99 pms=360`）。
帧图 `D:\_ds_zc5_fstyped.png`——全屏 1920×1080、`echo direct-scanout` 出字、无顶栏/程序坞；
`D:\_ds_zc5_back.png`——还原后壁纸/标题栏/落影/panel/dock/指针全部完好，无残像。

### 6.23.6 边界（写清楚，别再当成 bug）

- 宿主侧那一次 `TRANSFER_TO_HOST_2D` 还在。2D 模式的语义就是"主机从客机内存取像素"，
  要连这一次都省掉得用 blob resource / virgl（`FORMA_GPU=virgl|venus` 才会挂
  `virtio-gpu-gl-pci`），本机默认 `-vga none` + 单 scanout 的配置下没有这条路。
- 只有**物理连续**的 shm 能绑。散页（池满 + 碎片化）时自动退回 memcpy，行为与 §6.22 一致。
- 池子按"启动期一次预留"付账：64 MiB 在 1G 机型上恒为已用。碎片化严重的机器上池可能只
  拿到 32/16 MiB（逐级减半），此时能绑 1920×1088 但绑不了 4K 双缓冲。
- `stride != w` 的缓冲仍然绑不了：compd 的 `CREATE_SHM` 对 `stride != w` 直接 `EINVAL`，
  所以"按像素 stride 建资源"这条路径只覆盖自己生成的缓冲。

## 6.24 指针形态集、全局热键、程序坞图标

三件事同一个动机：**合成器要把"系统级"的那一层自己做完**。指针形态决定用户知不知道自己
能拖边、能选中文字；全局热键决定应用有没有"系统在我之上"的感觉；程序坞图标决定任务栏是
文字列表还是任务栏。三处都按"合成器只做合成器该做的"分工：形态由 compd 决定、热键由
compd 仲裁、图标由客户端提供字节。

### 6.24.1 指针形态：从 2 种到 17 种（§4.6 的正面回答）

`proto::seat::cursor` 原来只有 `ARROW = 0 / TEXT = 1`，现在是 17 个常量（下标就是协议值，
`COUNT = 17`）：`ARROW / TEXT / CROSSHAIR / POINTING_HAND / OPEN_HAND / GRABBING_HAND /
NOT_ALLOWED / RESIZE_H / RESIZE_V / RESIZE_NWSE / RESIZE_NESW / MOVE / WAIT / HELP / COPY /
CONTEXT_MENU / VERTICAL_TEXT`。每个都带热点说明（箭头类贴 (0,0)，十字/缩放/移动/忙贴中心，
`POINTING_HAND` 贴指尖 (8.4, 2.6)，双手 (13, 7)）。

**素材**：`userspace/services/compd/assets/cursor/*.svg`，26×26 viewBox、黑身 `#0b0d10` +
白边 `#f2f4f8`、`stroke-width≈1.15`（在深色壁纸和浅色窗口上都能看清）。`cursor_art()` 按
`CURSOR_SVG[shape]` 逐个光栅化，启动打一行 `[compd] cursor art 17/17 svg (26x26)`；缺素材
时只有对应形态退到旧贴图并打 `fallback=` 行，不影响其他形态。

**形态从哪来（三级，顺序即优先级）**：

1. 窗口边框：`top_window_at(x,y)` 找到 z 最高的非最小化窗口，命中 `RESIZE_BORDER` 的边
   → `resize_cursor(edges)`。左右→`RESIZE_H`、上下→`RESIZE_V`、左|上 / 右|下→`RESIZE_NWSE`、
   右|上 / 左|下→`RESIZE_NESW`。这也是**为什么拖边框以前没有视觉反馈**：形态表里根本没有
   斜向/单轴的项。
2. 客户端声明：命中窗口的 owner 发过 `seat::SET_CURSOR` → 用它（ObjectUI 的
   `set_cursor_style` 全形态映射到上表，`IBeam→TEXT`、`PointingHand→POINTING_HAND`、
   `ResizeUpLeftDownRight→RESIZE_NESW` 等）。
3. 兜底箭头。

**验收**（r97，`D:\cursorprobe.js r97`）：串口 `cursor art 17/17 svg`；形态切换序列
`shape=0`（桌面）→ `1`（终端内容 I 形）→ `7`（左边框）→ `8`（底边）→ `9`（右下角 NWSE）
→ `7`（左上角，y=176 差 1px 只命中 left，符合判定）。美术验收走宿主侧 `D:\cursorgallery`
（resvg 把 17 张 SVG 渲成 6×3 对照图 `D:\cursor_gallery.png`，5× 放大）——**硬件光标平面
不进 screendump**，指望帧图看指针形态是白费：`cursor_plane==1` 时 compd 一个指针像素都不画。

### 6.24.2 全局热键 `HOTKEY_REGISTER`：从 0 命中到真能起程序

`system::HOTKEY_REGISTER = 0x0801` 协议里一直有、compd 一直不处理。现在：

- 载荷 `{mods:u8, code:u32}`，`code` 是**该键解码后的字节**（不是 scancode）——GUI 收到的
  就是内核解码后的字节流，`Alt+F` 就注册 `b'f'`。
- 应答 `EV_HOTKEY_ACK{status}`；命中投 `EV_HOTKEY_FIRED{mods,code}`，`object` 原样回传
  （一个进程注册多条靠它区分）。`HOTKEY_UNREGISTER = 0x0805` 注销，无应答。
- **只支持 Alt**，别的修饰位直接 `EINVAL`。原因写进协议注释了：用户态拿到的是字节，
  `Ctrl+F` 与 `0x06` 在这条通路上不可分；Alt 是唯一会被解码成前缀（`ESC` + 字节）的修饰键。
  假装注册成功但永远不触发，比明确拒绝更坏。
- 仲裁：`SYS_KEYS`（合成器自己的 Alt+Tab / Alt+1..4 / Alt+V / Alt+0 / Alt+F）优先，用户
  热键在系统表没命中时才吞；`KEY_GRAB` 独占档下两条都不生效（客户端要原始键流）。
- 单进程上限 16 条、全局 64 条（`ENOMEM`）；同组合重复注册 `EEXIST`；**注册者退出即摘掉**
  （否则那个键会被一个已死的 pid 永久吞掉——按了没反应，最难查的一种）。

客户端侧（ObjectUI）：`FormaPlatform::hotkey_register(mods, code, object)` /
`hotkey_unregister` / `hotkey_take() -> Option<(mods, code, object)>`，事件进
`HOTKEY_HITS` 队列。桌面（workbench）首帧注册 `Alt+T = 起终端`，`render` 开头 `take` 一次。

**一个真坑（值得单独记）**：先只在 `dispatch_message` 里置了 `FULL_REPAINT`（整窗重画标志），
真机上按 Alt+T —— 注册成功、compd 命中、事件到客户端，**终端就是不起来**。原因是
`FULL_REPAINT` 只是"这一帧要整窗重画"的标记，**它自己不触发 render**：桌面上什么都没变
（没指针移动、没输入），gpui 的 invalidator 一直是干净的，应用永远等不到下一次 render。
修法是收事件时对每个窗口 `request_frame_force()`（和 `EV_WINDOW_LIST` 变脏时同一个手段）。
这条对以后所有"外部事件要应用反应"的场景都成立。

**验收**（r104，`D:\hotkeyprobe.js r104`，不点任何图标）：

```
[forma] hotkey register sent mods=1 code=0x74 object=1 rc=10
[compd] hotkey register pid=6 alt+0x74 object=1 n=1
[compd] hotkey fired owner=6 alt+0x74 object=1
[forma] hotkey fired object=1 code=0x74
[workbench] hotkey alt+t -> terminal
TERMINAL READY
terminal via alt+t: true in 1561ms
```

随后 `Alt+Q`（没注册）无任何反应，也不影响焦点窗口收键。

### 6.24.3 程序坞图标 `SET_ICON`：从文字槽位到图标 + 文字

协议新增 `window::SET_ICON = 0x020F`，载荷 = 图像字节（SVG/PNG，`ICON_MAX = 16 KiB`），
`object` = 窗口 id，无应答。**为什么发字节而不是图标名**：合成器没有图标主题，也不知道
某个客户端把什么资源编进了二进制；客户端把自己那份图标发上来，外壳才画得出来。合成器
自己不解码（它不做通用图像），只存下来。

`EV_WINDOW_LIST` 是**追加块**格式，加图标不动老字段：`count` → 每窗 8 个 u32 →
标题块（`u32 len + utf8`）→ **图标块（`u32 len + 图像字节`，与标题块逐窗对齐，0 = 没设）**。
老解析器读完标题就停，多出来的尾巴自然被忽略。

外壳（dockd）侧：`WinInfo.icon` → `icon_image()` 用 `SvgRenderer` 光栅化，按
`(owner, id, 字节数)` 缓存（不发不重渲，换了图标长度变了才重渲），槽位画成 `图标 20×20 +
文字` 的横排。客户端侧 `FormaPlatform::window_icon_set(bytes)`（按"最近创建的窗口"投，同
`window_destroy` 的门面），终端首帧就把自己那份 Papirus `utilities-terminal.svg` 发上去。

**验收**（r104 帧 `D:\_hk_r104_after.png` + dock 局部 `D:\_hk_dock.png`）：任务栏左侧那个
槽是 `›_` 图标 + 「终端」，与桌面磁贴同一份图标；没发图标的窗口仍然只有文字。

### 6.24.4 这一轮没做的（别再当成已做）

- **最小化/还原动画**：收起方向已做（§6.25），**还原方向仍是硬切**——理由见 §6.25.3。
- ~~**`CREATE_GBUF`（0x0302）/ blob / virgl**~~：**已补**（§6.28）：`SYS_GBUF` 把每块
  客户端 shm 挂成独立 2D 纹理资源，真机四块（panel/dock/桌面/终端）全部 attach；
  blob(HOST3D_GUEST) 与 virgl 仍然没有（宿主建不出来，见 §6.28.2 / §4.4）。
  **注意**：合成路径仍走 memcpy，像素搬运的收益还没兑现（§6.28.6）。
- **多输出**：`SET_OUTPUT` 仍然只登记 `w.output` 字段，`SINGLE_SCANOUT` 仍是双缓冲翻页开关。
  真做要内核侧每输出一套 resource/scanout，不是 compd 单侧能完成的。
- **`SET_TRANSFORM` / `SET_COLOR`**：仍然零命中（无旋转、无 gamma/色温/HDR）。
- **`MOVE_TO_WORKSPACE`** 已补（§6.26：协议 + `Alt+M` + ObjectUI API）；**多字节键盘布局**
  已补（§6.27：德语 QWERTZ，`ü/ö/ä/ß/§` 能进命令行）。

## 6.25 收起动画：局部快照 + 缩放到程序坞槽位

### 6.25.1 为什么不是"再加一个 Layer"

§6.18 的 `Layer` 是**整屏**快照、`fade_apply` 只做 `dst = dst*(1-a) + layer*a` 的 1:1 lerp。
收起动画要的是"一块窗口大小的像素，按时间缩到一个 120×28 的槽里"，两件事它都做不到：
尺寸不同、要缩放采样。所以新加一个独立结构，而不是把 `Layer` 改造成通用图层
（通用图层要处理失效、每窗一层、合成顺序，收益是 per-window opacity，目前没有需求）。

```rust
struct ZoomAnim {
    px: Vec<u32>,                 // 窗口大小的快照（不是整屏，省 8 MB 拷贝）
    w: u32, h: u32,
    from: (i64, i64, u32, u32),   // 窗口原矩形
    to:   (i64, i64, u32, u32),   // 程序坞槽位
    start: u64, dur: u64, frames: u32,
}
```

### 6.25.2 三段改动

1. **抓快照必须在擦除之前**。`minimize_window` 里原来的顺序是"记 `float_rect` → 置
   `MINIMIZED` → `repaint_rects` 擦掉那块"。快照要插在 `repaint_rects` **之前**，否则抓到
   的是"这里已经没有窗口"的壁纸。`capture_rect(x,y,w,h)` 从 `SYS_FB_MAP` 的扫描输出上
   逐行拷这块矩形（越界自动裁）。
2. **终点是程序坞槽位**。`dock_slot_rect()` 按 dockd 的真实排法算：dock 是
   `(0, h-40, w, 40)`、左 padding 12、槽宽 120、间隔 8、上下 padding 6，槽顺序 =
   `EV_WINDOW_LIST` 里 toplevel 按 **z 升序**（必须与 `list_body` 的排序一致，否则动画
   会飞错格）。全部过 `sc()`，150% 缩放下也落在正确的位置。
3. **动画帧自己干，不进合成器主路径**。`zoom_tick()` 三件事：从干净底图**整行恢复**
   上一帧那块 → 叠新缩略图（最近邻反采样 + alpha 混合）→ 只 flush `上一帧 ∪ 这一帧`
   这一小块。目标矩形按 ease-out cubic 从 `from` 插值到 `to`，alpha 从 255 递减。

**关键：不能走整屏重合成**。第一版是"动画期间 `pending` 设整屏、每帧重合成"——真机只有
**4 帧 / 190ms**（1G 机型整屏重合成约 120ms/帧），而且整屏 flush 光搬运就 8 MB。改法：

- 擦掉窗口后 `present_pending_now()` 先把"擦干净"这一帧真正上屏（帧节流会把擦除压到下一个
  帧点，直接抓会抓到带窗口残影的像素）；
- 抓一张**包围盒底图**（`from ∪ to`，不是整屏：1438×904 而不是 1920×1080）；
- 之后每帧只动包围盒内的小块，单帧成本 = 恢复（memcpy）+ 混合（面积成正比）+ 局部 transfer。

`restore_window` 里 `zoom = None`：收起动画没跑完就点回来时，先把残留撤掉。

### 6.25.3 为什么只做"收起来"这一半

收起方向能抓到"窗口还在屏上"的那一帧；还原方向要抓的是"按下之前窗口的样子"，而那一刻
客户端内容还没合成进扫描输出，拿不到可信快照。没有快照的还原动画只能凭空画一块
（纯色块或上一帧的残影），比硬切更难看。要真做还原动画，得让客户端在 `ACTIVATE` 之后
**先提交一帧**再开始动画——那是一条跨客户端的时序契约，不属于本轮。

### 6.25.4 验收（r108，`D:\minprobe.js zm108`）

串口（`n` = 已叠帧数，`t` = 进度，`dst` = 当前目标矩形，`a` = alpha）：

```
[compd] zoom start box=(12,170,1438,904) dur=190ms
[compd] zoom frame n=1 t=0.02 dst=Some((443, 223, 928, 611)) a=240
[compd] zoom frame n=2 t=0.19 dst=Some((251, 588, 570, 352)) a=133
[compd] zoom frame n=3 t=0.44 dst=Some((91, 895, 268, 135)) a=44
[compd] zoom frame n=4 t=0.69 dst=Some((26, 1019, 147, 47)) a=8
[compd] zoom done frames=6 total=202ms
```

**6 帧 / 202ms = 33.7ms/帧 ≈ 29.7fps**（33ms 节流的上限是 30fps，实测贴着上限）。
对照组：改之前同样的机器是 4 帧 / ~500ms（≈8fps）。

矩形从 928×611 一路缩到 147×47、位置收敛到左下槽位（12,1046 附近），alpha 240→8。
帧图 `D:\_min_zm108_b.png`（动画首帧，缩略图还几乎是原尺寸）、`D:\_min_zm108_c.png`
（结束后桌面干净、无残影）、`D:\_min_zm108_d.png`（还原后窗口/落影/程序坞完好）。

**为什么能到 30fps（一句话）**：单帧成本从"整屏重合成 120ms"变成"包围盒内擦一块 + 画一块
+ 局部 transfer"，只与缩略图面积成正比；首帧最大（窗口面积 63 万像素），之后每帧面积按
平方衰减，所以松手前那几帧几乎不花时间。33ms 节流是上限，实测 33.7ms/帧已经贴着它。

---

## 6.26 跨桌面移动（`MOVE_TO_WORKSPACE`）

缺口清单里的 `MOVE_TO_WORKSPACE`。补它的理由不是"清单上少一条"，是**工作区只做了一半**：
能切（`SET_WORKSPACE` / Alt+1..4），不能把窗口带过去。用户想在第二个桌面放一扇常驻窗口，
只能关掉再在那个桌面重开——窗口背后的进程、终端里的会话、未保存的编辑全丢。

### 6.26.1 语义：只改"上不上屏"

窗口的 `ws` 字段本来就是 `Window` 的一部分（合成/命中/焦点轮转都在按它过滤），所以
移动就是**改一个 u32**，然后补两次重合成（旧桌面擦掉那块、新桌面画上那块）。不销毁、
不重建、不动 `float_rect`/`state`/`z`/surface——客户端的连接和它自己的状态全都保留。

一个容易写错的地方：**焦点**。挪走的正好是焦点窗口时，键盘不能继续发给一个不在屏上的
窗口（用户按什么都不会有反应，却以为程序卡了）。所以合成器在挪走后把焦点交给当前桌面
剩下 z 最高的顶层窗；没有就交空。

### 6.26.2 三个入口

| 入口 | 谁用 | 载荷 |
|---|---|---|
| `window::MOVE_TO_WORKSPACE = 0x0210` | 客户端挪**自己**的窗口 | `{index:u32}`，`object`=窗口 id |
| `Alt+M`（`SysAction::MoveToNextWorkspace`） | 系统级：焦点窗口 → 下一个桌面 | — |
| `FormaPlatform::window_move_to_workspace(ws)` | ObjectUI 应用 | 发上面的协议 |

权限规则比 `ACTIVATE` 松一档：`ACTIVATE` 能让外壳去动别人的窗口，所以必须持 panel；
`MOVE_TO_WORKSPACE` 只认自己的窗口（属主对不上静默丢弃），不需要特権——搬自己的东西
不该要管理员权限。

### 6.26.3 一个真实踩坑：`objects.focus` 与 `seat.focus` 不同步

第一版 `Alt+M` 直接读 `objects.focused_window()`，真机毫无反应，也没有错误日志。原因是
"刚建窗还没点过"的时序里，`seat.focus`（收键盘的 pid）已经指向新窗口，而
`objects.focus`（(owner,id)）还没落。修法：先读 `objects.focus`，没有再按 `seat.focus`
找该客户端在当前桌面 z 最高的顶层窗（`top_window_of`）。修完第一次按键就命中。

这条值得记下来：**"当前焦点窗口"在这套代码里有两种表示，系统动作不能只认其中一种。**

### 6.26.4 验收（r110，`D:\wsmoveprobe.js r110`）

```
[compd] move ws owner=11 id=3 from=0 to=1
[compd] workspace -> 1 focus=11:3 windows=1
[compd] workspace -> 0 focus=none windows=3
[compd] workspace -> 1 focus=11:3 windows=1
```

四张帧：`D:\_wsm_r110_a.png`（Alt+M 之后，桌面立刻空出来）、`_b`（Alt+2 切过去，终端
在原位，shell 会话和提示符都在）、`_c`（Alt+1 回 ws0，又空了）、`_d`（再回 ws1，窗口还在）。
`a` 与 `c` 的文件字节数完全一致（2262362），`b` 与 `d` 也一致（1535636）——像素级证明
"移出去/移回来"没有留下任何残影，窗口也没有被重建。

---

## 6.27 多字节键盘布局（德语 QWERTZ）

缺口清单最后一条。原计划写的是"要改内核 `KeyEvent::Char` 的解码结构"——**实际不需要**。
`Char` 本来就是 `&'static [u8]`，问题只在布局表是 `[u8; 89]`：一个下标只能装一个字节。
把德语表改成 `[&'static [u8]; 89]`（表项是 1–3 字节的 UTF-8 序列，`&[]` = 该物理键不出
字符），`Char` 的结构、`kbdout` 的拷贝逻辑一行都不用动。

### 6.27.1 三处"看起来通、其实丢字节"的地方

改的时候按链路一路试探，最后是**三个独立缺陷**叠在一起，任何一个不修都看不到 ü：

1. **`sh` 行编辑只要 ASCII**。`editor.rs` 的接收分支是 `c if (0x20..=0x7E).contains(&c)`，
   其余落入 `_ => {}`。字节一路到 sh 门口被扔掉，屏上只留后面那些 ASCII 键（`üö+` 只剩
   `+`，报错也就成了 `command not found: +`）。修法是新增 `c >= 0x80` 分支：按首字节推
   UTF-8 前缀长度，把后续字节**一次性收齐**再插入——按单字节插会把字符切断在光标中间，
   删除/高亮全都按"字节不是字符"算，整行会坏。
2. **ObjectUI 的 `deliver_keys` 逐字节喂 `byte_to_keystroke`**。0xC3/0xBC 映射不出 key，
   非 ASCII 整段被静默吞掉。终端走 `RAW_KEY_SINK` 先拿到原始字节，所以这条不影响终端，
   但任何用 gpui 键盘事件的窗口（编辑器、设置）都会丢。改成先按 UTF-8 解码，多字节直接
   构造 `Keystroke { key, key_char }`。
3. **compd 完全没问题**，顺手加了一行 `[compd] keybyte ..` 诊断，用来把"到没到合成器"
   和"合成器之后丢了"分开——没有这行，上面两个缺陷会互相掩护。

### 6.27.2 验收（r116，`D:\kbdprobe.js r116`）

```
[kbd] layout -> dvorak
[kbd] layout -> de-qwertz
[compd] keybyte c3 -> pid=Some(11)
[compd] keybyte bc -> pid=Some(11)
[compd] keybyte c3 -> pid=Some(11)
[compd] keybyte b6 -> pid=Some(11)
[compd] keybyte c3 -> pid=Some(11)
[compd] keybyte a4 -> pid=Some(11)
```

帧 `D:\_kb_de_crop.png`：德语布局下按 `[ ; ] '`，命令行回显 `üö+ä`，回车后 sh 把它当
命令名解析（`sh: command not found: üö+ä`）——**能进命令行、能回显、能参与解析**，
三件事都成立，不只是"字节到了"。

## 6.28 独立 GPU 可见缓冲（`CREATE_GBUF` / `SYS_GBUF`）

### 6.28.1 与 §6.23 的分工

§6.23 的 `SYS_SCANOUT_BIND` 解决的是"**整块屏幕**的源"，全局唯一，一个进程占着、
别人不能同时用。窗口级的需求不是这个：每个窗口一块缓冲，要能**同时存在很多块**，
各自独立更新。所以这条单独做一套：

| | `SYS_SCANOUT_BIND`（§6.23） | `SYS_GBUF`（本节） |
|---|---|---|
| 粒度 | 整个 scanout 0 | 单块 surface |
| 并发 | 全局唯一 | 32 块（`GBUF_MAX`） |
| 谁用 | 合成器的最终画面 | 每个窗口/面板/程序坞 |
| 解绑时机 | 会话结束 | 缓冲销毁 / 客户端退出 |

实现机制是同一个：把客户端 shm 的**连续物理帧** `RESOURCE_ATTACH_BACKING` 到一张
2D 资源上，之后对这个资源发 `TRANSFER_TO_HOST_2D(rect)` + `RESOURCE_FLUSH`。

### 6.28.2 为什么不是 blob（HOST3D_GUEST）

`RESOURCE_CREATE_BLOB` 才是"host 侧真的有一张 GL 纹理"的正路，但对当前宿主是死路：
§4.4 实测本机 `libvirglrenderer-1.dll` 连 `RESOURCE_CREATE_2D` 都失败，blob 一律
`ERR_INVALID_RESOURCE_ID`；没装 venus 的 Linux 宿主同理。所以这里的资源是
**2D + guest backing**——任何宿主上都成立，是唯一能真机跑通的形态。

`resource_create_blob_guest()` 留在驱动里（`#[allow(dead_code)]`），等宿主有 venus
时给这张纹理补一条 `CTX_ATTACH_RESOURCE` 就能让它同时被 GPU 采样，**接口不用改**。
现在写一条"必失败的 blob 分支"只会让代码看起来支持、实际永远降级，不如不写。

### 6.28.3 三层接口

内核 syscall（`abi::SYS_GBUF = 767`，`a` = `op`）：

- `op=0 ATTACH`：`b` = shm cap、`c` = `w | h<<32`、`d` = `stride`、
  `e` = `format`（1=XRGB8888，2=ARGB8888）→ 返回资源 id（>0）
- `op=1 FLUSH`：`b` = rid、`c` = `x | y<<32`、`d` = `w | h<<32`
- `op=2 DETACH`：`b` = rid

失败码：`-95` 宿主建不出纹理（调用方降级）、`-22` 参数、`-9` cap 不是 shm /
rid 不存在、`-16` 不是显示属主、`-12` 资源 id 或表槽用尽。

内核 → 驱动的钩子是一个**三合一回调** `Kfn_gpu_cb_gbuf(op, a, b, c, d)`（而不是三个
独立函数指针）：`Kfn_fb_enable` 的参数表已经有 14 个参数，再塞三个只会更难维护。

wire 协议：`buffer::CREATE_GBUF = 0x0302`，载荷与 cap 与 `CREATE_SHM` **完全一致**。
合成器额外调一次 `SYS_GBUF(ATTACH)`，成功就记在 `Buffer.gpu_rid`，失败静默降级为
`gpu_rid = 0`（行为退化成本来的纯内存缓冲），客户端**无需感知、也不该依赖它一定成功**。

### 6.28.4 一个真实踩坑：属主判定把早期请求挡掉了

第一版 `sys_gbuf` 的权限判据是"必须是显示属主"（照抄 `sys_scanout_bind`）：

```rust
if owner == 0 || owner != pid { return -16; }
```

真机 r122 的表现是**桌面/终端的窗口都成功，只有 panel(1920×40) 和 dock(1920×32)
两块降级**（串口 `[compd] gbuf degraded rc=-16`）。原因是启动顺序：workbench 在
`compd` 执行 `SYS_FB_TAKEOVER` **之前**就把 panel 和 dock 的 surface 建好了，那两帧
到达时 `takeover_owner()` 还是 0，于是被挡。窗口的请求晚几百毫秒，就成了。

判据改成与 `SYS_SCANOUT_UNBIND` 一致——**没人接管时放行**：

```rust
if owner != 0 && owner != pid { return -16; }
```

r123 四块全部 attach，`degraded=0`。教训：权限判据要按"这个资源真被谁在用"来写，
不能照抄另一条路径的判据——它们的调用时机不同。

### 6.28.5 验收（r123，`D:\gbufprobe.js r123`）

```
[virtio-gpu] gbuf attach rid=3 w=0x780 h=0x28 stride=0x780   → 1920×40   panel
[virtio-gpu] gbuf attach rid=4 w=0x780 h=0x20 stride=0x780   → 1920×32   dock
[virtio-gpu] gbuf attach rid=5 w=0x780 h=0x438 stride=0x780  → 1920×1080 桌面
[virtio-gpu] gbuf attach rid=6 w=0x3d4 h=0x26c stride=0x3d4  → 980×620   终端
[compd] gbuf attach rid=... owner=... 
PASS gbuf attach: 4 resource(s) / degraded: 0
```

帧 `D:\_gb_r123_b.png`：panel、dock、壁纸、终端窗口（980×620，标题栏 + 标签页 +
prompt + 光标）全部正常——**接上 gbuf 之后画面没有任何回归**。

### 6.28.6 还没兑现的那一半（写清楚，别当成已完成）

现在 attach 成功只代表"内核侧这张纹理存在、backing 指对了"。**合成路径仍然是
"memcpy 进 framebuffer + `SYS_FB_FLUSH`"**，所以目前**没有**省下像素搬运。

要真正拿到收益，下一步是把 `present_sw` / `present_vk_body` 里"从客户端 buffer
拷进 fb"改成"只对 damage 矩形发 `SYS_GBUF(FLUSH)`"。这条不做，本节就是"接口通了、
红利没到"。之所以分两步：合成路径是全系统最敏感的一段（指针卡顿、drag 残影、缩放
时序都在那儿），要单独一轮改 + 单独一轮压测，不能和协议层混在一次提交里。








