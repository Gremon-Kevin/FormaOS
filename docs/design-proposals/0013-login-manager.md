# 0013 登录管理器（greetd）设计

- 状态：定稿（4 项决策已定，见 §11；`/textmode` 逃生通道已核实）
- 日期：2026-12-12
- 取代：`services/sessiond` 现有的 framebuffer 锁屏绘制
- 关联：`0012` §2.1（IME 缺口）、`gui-design` §6（启动链）、§7（恢复模式）、`service-architecture`（服务注册）

---

## 0 摘要

一句话：**把「开机即 root 桌面」改成「greetd 先锁住会话、ObjectUI 画登录页、认证通过后派生用户会话」**，锁定复用同一份界面与同一套认证，`sessiond` 退化为纯粹的会话主管。

四条硬约束：

1. 登录页与锁屏页是**同一个进程、同一份视图**，只有四处差异（§6.6）；
2. 界面**全部**由 ObjectUI + `objectui-kit` 组件构成，不自绘一个像素、不直接碰 framebuffer；
3. 认证只有一份实现：`libconfig::auth::verify_password`（登录页、锁屏、控制台 `login` 共用）；
4. 会话锁位（`session_lock`）与 `svc:session` 票**只有 greetd 一个持有者**。

已定四件事（§11）：中文用**比例版 Noto Sans SC**（按元素指定、不当全局字体）；**root 上列表并标「管理员」**；锁屏**支持切换账户**（首版语义 = 结束当前会话再登录）；GUI 与 TTY 是**互斥两组服务**，文本控制台靠登录页输入 `/textmode` 走 `forma-target` 换组，不留 F 键 VT 通道（§4.6）。

---

## 1 现状（审计结论）

| # | 事实 | 依据 | 后果 |
| --- | --- | --- | --- |
| 1.1 | `login` 是纯文本登录：开 `/dev/pts/0`、关回显、读 passwd 行、exec shell | `services/login/src/main.rs:119-252` | GUI 完全不经过认证 |
| 1.2 | 图形会话由 sysmgr 开机直接以 **root** 拉起，无人认证 | `boot/image/image_config.json:190`（service.conf：`workbench` / `dockd`，`target gui`，`after .bootready`） | 开机即拿到 root 桌面 |
| 1.3 | 锁屏是手绘像素：固定 1920×1080、`fb_text_draw`、整屏 shm、固定 root | `services/sessiond/src/main.rs:161-352`、`LOCK_USER` 在 `:315` | 换分辨率/换用户即失效；字体、排版、阴影全部缺失 |
| 1.4 | 锁屏没有任何入口服务：不在 service.conf，只有 dockd 的按钮 `exec` 它 | `services/dockd/src/main.rs:586-599` | 无法自动锁、无热键、无「锁定后重新登录」语义 |
| 1.5 | 锁定期间系统热键与客户端全局热键未被屏蔽 | `services/compd/src/main.rs:1141`（只判 `key_grab`） | 锁屏状态下 Alt+T 仍可在后台起终端 |
| 1.6 | ObjectUI 只会创建 `TOPLEVEL` / `PANEL` 两种角色 | `objectui-forma/src/window.rs:320,332` | 登录管理器无法用库开锁窗，只能绕回裸 wire |

结论：不是「登录界面不好看」，是**没有会话概念**——谁在登录、登录后属于谁、锁定后归谁，这三件事都没有落点。

---

## 2 目标与非目标

**目标**

1. 冷启动必须先认证，未认证时任何应用窗口都开不出来（由 compd 的锁位保证，不是靠 UI 遮挡）。
2. 登录页 3 秒内可见，正确口令 1.5 秒内见到桌面。
3. 会话中可锁定（控制中心按钮 + `Alt+L`），锁定后键盘/指针/热键全部被独占。
4. 解锁后窗口 z 序、焦点、几何**完全不变**。
5. 支持注销，回到登录页；登录页默认是**账户选择页**，`root`（标「管理员」）与 `user1` 直接点；支持在锁屏上「切换账户」（= 结束当前会话再登录，非并行快速切换）。
6. 三档 scale（100/125/150）与 1366×768…2560×1440 不破版。
7. 保留一条**不使用键盘组合键**的文本控制台入口：账户页输入 `/textmode`，按「换目标」的方式把 GUI 组整体停掉、把 TTY 组整体起起来（§4.6）。

**非目标（本版明确不做）**

- 多座席 / 多显示器登录（与 compd 单输出一致）；
- 并行快速用户切换（macOS 式多会话共存）——compd 是单会话模型，本版「切换账户」必然先结束当前会话；
- 指纹、人脸、智能卡（认证抽象留口，不实现）；
- 中文输入法输入的密码（系统 IME 未落地，见 0012 §2.1；密码限定 ASCII 可见字符）；
- 欢迎语、上次登录时间、头像上传；
- 桌面快照作为锁屏背景（`CAPTURE_REQUEST` 未实现，见 0012 §4）。

---

## 3 进程与启动链

### 3.1 进程职责

| 进程 | 身份 | 生命周期 | 职责 |
| --- | --- | --- | --- |
| `greetd`（新） | root | 常驻（无窗口时纯 idle） | 持有 `svc:session` 票；唯一调用 `session_lock`；画账户页/密码页/锁屏；认证；派生并回收 `sessiond`；`/textmode` 换目标；注册 `svc:greet` 与全局热键 `Alt+L` |
| `sessiond`（重写） | 目标 uid | 每次登录一份 | `setsid`；装配环境；起 `dockd` + `workbench`；监视与重启；注销时收尾 |
| `compd` | root | 常驻 | 不变；仅补「锁定期间屏蔽热键」与「锁窗自动聚焦」 |

`greetd` 常驻的理由：票只能有一个持有者，锁定若每次重启进程就要重新 `ACQUIRE` 并处理票竞争；常驻后登录与锁定是同一份状态机。

### 3.2 启动时序

```
compd ──(svc:ui)──┐
                  │  ① 连接成功
greetd ───────────┘
  ② ACQUIRE svc:session  → 拿到票 cap
  ③ session_lock(1)
  ④ CREATE window{role=LOCK, deco=NONE, 全屏} + 随附票
  ⑤ 出**账户选择页**（ObjectUI 首帧）

  —— 点账户 → 密码页 ——
  ⑥ 用户输入口令；verify_password 通过
  ⑦ session_lock(2)
  ⑧ fork → setgid/setuid → apply_login_env → exec sessiond <user> <uid> <gid>
  ⑨ DESTROY lock window（compd 随即露出会话窗口）
  ⑩ sessiond 起 dockd + workbench

  —— 控制中心「锁定」或 Alt+L ——
  ⑪ session_lock(1) → CREATE lock window（已有窗口原样在下面）
  ⑫ 解锁：session_lock(2) → DESTROY → 焦点回原窗口

  —— 锁定态点「切换账户」——
  ⑬ kit::Dialog 确认 → ⑭ 会话注销（同 LOGOUT）→ ⑮ 回 ⑤ 账户选择页

  —— 账户页「其他用户」输入 `/textmode` ——
  ⑯ session_lock(2) → 销毁锁窗 → exec `forma-target tty`（停 greetd/compd，起 console/tty/login，§4.6）
```

### 3.3 `service.conf` 变更

```diff
 compd     /Apps/system/compd/compd         true
-workbench /Apps/system/workbench/workbench true    -    -    -    target gui    after /State/.bootready
-dockd     /Apps/system/dockd/dockd         true    -    -    -    target gui    after /State/.bootready
+greetd    /Apps/system/greetd/greetd       true    -    -    -    target gui    after /State/.bootready   order 40
```

`workbench` / `dockd` 从开机自启里**删除**，改由 `sessiond` 在认证后拉起。这样「未登录时桌面起不来」不是 UI 遮挡，而是根本没有这些进程。

**组别（这条是硬约束，不是建议）**：

| target | 组内服务 | 说明 |
| --- | --- | --- |
| `gui` | `compd`、`greetd`（+ 认证后由 greetd 派生的 `sessiond → dockd/workbench`） | `console`/`tty`/`login` 是 `target tty`，在本目标下 `enabled=false`，**不启动** |
| `tty` | `console`、`tty`、`login` | `compd`/`greetd` 不启动 |

两组成员没有任何启动先后或让位关系，**互斥**；运行时切换只走 `forma-target`（§4.6），保证「先停旧组、再起新组」，绝不出现两个 fb owner 或 tty 与 compd 共存。

### 3.4 会话结束

- 注销：dockd 控制中心「用户」区新增「注销」→ 发 `svc:greet` 的 `LOGOUT`(0x02) → greetd `SIGTERM` 给 sessiond → sessiond 结束子进程并退出 → greetd 回 ⑤（账户页，不是密码页）。
- 锁定态切账户：确认框（§6.7）→ 同一条 `LOGOUT` → 回 ⑤。
- 崩溃：sessiond 发现 `workbench`/`dockd` 退出，重启一次；连续两次退出视为会话结束，回到账户页（原因写串口 `[greetd] session ended reason=crash`）。
- 断电/重启不在本文范围（走 dockd 既有系统操作）。

---

## 4 认证与安全模型

### 4.1 认证

- 唯一实现：`libconfig::auth::verify_password`（shadow 解析 + sha-crypt + 常量时间比较，`libconfig/src/auth.rs`）。
- 失败响应不区分「无此用户」与「口令错误」，统一 `密码不正确`（防用户枚举）。用户名是否存在只在「其他用户输入页」暴露（§6.3.1，账户列表本来就可见），密码环节永不泄露存在性。
- 口令生命周期：只在 `Vec<u8>` 里存活到认证返回，随后 `zeroize`；不写日志、不进 wtmp、不进 core dump 可读区（`mlock` 首版不做，记为后续）。
- 成功登录写 wtmp：`libconfig::wtmp_last_login(user, "greeter", now)`，`tty` 名固定 `greeter`。

### 4.2 失败节流

| 第 n 次失败 | 冷却 |
| --- | --- |
| 1–2 | 0 |
| 3 | 5 s |
| 4 | 15 s |
| 5 | 60 s |
| ≥6 | 60 s（封顶） |

冷却期间按钮禁用并显示倒计时，输入框禁用但保留内容（Windows 同款手感）。计数在进程内，重启清零——首版接受，记入风险（§10）。

### 4.3 降权与环境

`sessiond` 由 greetd fork，**先** `setgid`/`setuid` **再** `exec`，环境装配复用 `libconfig::apply_login_env`（与控制台 shell、终端同源，禁止第二份实现）。`HOME` 不可写或不存在时仍启动，只在串口告警，不阻断登录。

### 4.4 票与锁位

- greetd 启动即 `ACQUIRE svc:session`，拿到的 cap 在**每次** lock 窗口 `CREATE` 时随附（compd 判据见 `objects.rs:2071-2081`：锁位必须为 1 且票主本人随附票）。
- `session_lock(1)` 在建窗之前，`session_lock(2)` 在销毁窗口之前；顺序反了会出现「锁位已清、锁窗仍在」的空窗期。
- 票只在 greetd 退出时 `RELEASE`。

### 4.5 安全边界

| 问题 | 回答 |
| --- | --- |
| 谁能置锁位 | 只有 root 的 greetd；`sessiond` 不再碰 `session_lock` |
| 谁能画锁窗 | 只有持票者；`role=LOCK` 且锁位=1，其它客户端一律 `EPERM` |
| 锁定期间能否起新程序 | 不能从 UI 起（指针按下被吞）；热键在 compd 侧屏蔽（§5.4） |
| 文本控制台 | 不是 F 键 VT（内核无 VT 层），而是**换目标**：账户页输入 `/textmode` → 停 GUI 组（greetd+compd）、起 TTY 组（console/tty/login），两组互斥（§4.6）；文本侧仍要过 `login(1)` |
| 密码框输入范围 | ASCII `0x20..=0x7e`，其余字节丢弃（compd 只送解码后字节，无 IME） |

### 4.6 文本模式（`/textmode`）：`tty` 与 `gui` 是**互斥的两条路**

三条前提，先钉死：

1. `gui` 与 `tty` 是并列的 boot target，**不是从属关系**。`gui` 目标下 `console` / `tty` / `login` 根本不启动（`sysmgr/src/main.rs:1121-1129` 把 target 不匹配的服务置 `enabled=false`），GUI 的键盘走内核 `input_byte_pop`，不经过 tty；
2. 因此**不存在**「tty 先起、compd 再 force 抢显示」这条链——任何「tty 让位 / 重绘 / 被压着」的写法都是错的（旧稿犯过这个错，已删）；
3. 运行时「切 TTY」= **换目标**：停 GUI 组、起 TTY 组。任何时刻屏上只有一个 owner，两组不同时存在。

入口：账户页 →「其他用户」→ 输入 `/textmode`（忽略首尾空白、大小写敏感、完全相等）。

**进文本模式**（greetd 侧 `textmode.rs`，约 60 行）：

1. `session_lock(2)` 清锁位（锁窗马上销毁，先清位避免空窗期）；
2. DESTROY 自己的锁窗 → 屏幕上已无任何图形窗口；
3. `fork` + `exec` `/Apps/system/formasvc/forma-target tty`（**不要**在 greetd 里复制一份服务顺序表），它按固定顺序发 `svc:ctl`：
   - `disable greetd` —— 停用 + 停进程。这一条会 kill 掉父进程（greetd），所以必须由**子进程**发、greetd 发完就什么都不做；
   - `stop compd` —— 保留 `enabled`（回 GUI 时直接 `enable`），`stop` 会置 `stopped` 抑制重启重生；
   - `enable console` → `enable tty` → `enable login` —— `enable` 在 `pid==0` 时立即拉起（`main.rs:1276-1282`）。

4. `console` 启动时 `console_activate()` **一次成功**（fb 已无属主，不需要抢），`fb_snapshot` 拿内核 console 网格做种子，屏上直接是 `login:` 与 boot 文本；
5. 图形侧此刻已不存在：无 compd、无 greetd、无窗口、锁位已清。文本侧要过 `login(1)`，因此这不是绕过认证，而是**换了一个认证前端与一套会话**。

**回图形**（文本 shell 里，root）：`forma-target gui`

1. `disable tty`、`disable console`（先掐断文本渲染路径）；
2. `enable compd`（fb 已无主，干净接管，不需要 `fb_takeover_ex(1)` 去抢谁）；
3. `enable greetd`（重新 `ACQUIRE` 票、`session_lock(1)`、建锁窗、回账户页）；
4. 最后 `disable login` —— 这一步会 kill 掉正在执行命令的 shell，**是预期行为**：一个显示上只能有一个会话。

边界与失败处理：

| 问题 | 处置 |
| --- | --- |
| 谁可以切 | 只有 root：`svc:ctl` 的 `enable/disable` 是 root-only（`main.rs:1266`）；`stop` 另外要求「服务 owner」 |
| 顺序能否交换 | 不能。必须先停旧组再起新组；反了会出现两个 fb owner 抢 `fb_takeover`，后到者 `-EBUSY`，屏上花一下 |
| `enable console` 失败（无 fb / 字体加载失败） | `forma-target` 反向回滚：`disable console` → `enable compd` → `enable greetd`，串口 `[forma-target] tty rollback`；用户回到账户页，不会停在黑屏 |
| 用户名冲突 | 不可能：POSIX 用户名不以 `/` 开头 |
| 为什么值得 | 它救的是「登录页起不来 / ObjectUI 在 root 下 dlopen 失败 / 口令输不进去」这类没有 UI 的故障；所以它必须不依赖图形栈，只依赖 `svc:ctl` 一个文本协议 |

`forma-target` 是新增的 ~90 行 root-only 工具（`/Apps/system/formasvc/forma-target`），两侧共用，**只有它**被允许操作这两组服务。不要让人在 GUI 里手动 `enable tty`——那就是把两条路叠起来，正是本设计要求禁止的形态。

---

## 5 接口增量

### 5.1 `objectui-core`

```rust
// crates/objectui-core/src/platform.rs
pub enum WindowKind {
    Normal,
    PopUp,
    /// 全屏、无装饰、强制焦点、不进任务栏的锁屏窗口（Forma: role=LOCK）
    Lock,
    AnchoredPopup(popup::PopupOptions),
}
```

### 5.2 `objectui-forma`

```rust
// window.rs::create
let bar = if matches!(kind, WindowKind::PopUp | WindowKind::Lock) { 0 } else { TITLEBAR_H * scale };
let (role, deco) = match kind {
    WindowKind::Lock => (window::role::LOCK, window::deco::NONE),
    WindowKind::PopUp => (window::role::PANEL, window::deco::NONE),
    _ => (window::role::TOPLEVEL, window::deco::SSD),
};

// platform.rs
impl FormaPlatform {
    /// 领 `svc:session` 票；返回可随消息搬的 cap fd。已领过则返回同一个。
    pub fn session_ticket() -> Result<i64>;
    /// true = 置锁位（1），false = 解锁（2）。
    pub fn session_lock(locked: bool) -> Result<()>;
    pub fn session_locked() -> bool;
    /// 给外壳用：向 `svc:greet` 发 LOCK / LOGOUT，不自己置锁。
    pub fn greet_request(op: GreetOp) -> Result<()>;
}
```

锁窗几何：调用方用 `display.bounds()` 的逻辑尺寸创建，`default_rect` 会乘 scale 成物理像素，正好等于整屏（compd 也会强制改成整屏，两边一致才不会留边）。

### 5.3 `objectui-kit`

```rust
// text_input.rs
impl TextInputState {
    /// 遮蔽显示：真实字符仍参与编辑/选区/光标，渲染时每个字符画一个 mask。
    pub fn obscure(mut self, mask: char) -> Self;
}
```

注意：`kit::TextField`（`text_field.rs`）是 **v0 只读展示壳**，不能用于登录输入；登录页用 `TextInputState` + `render_input`。这是本设计对 kit 的第二个要求——**不要**为了「看起来像表单」去用 `TextField`。

`objectui-kit` 目前没有 `Spinner`（只有 `Progress` / `Skeleton`），「验证中」状态用文字 + 省略号步进，`Spinner` 列入 kit 待办而非本版阻塞项。

### 5.4 `compd`

```rust
// main.rs:1141
let sys_keys = !objects.locked()
    && !matches!(seat.key_grab, Some((_, f)) if f & 1 != 0);
// 客户端全局热键同样在锁定时不派发（hotkey_hit 之前加 !objects.locked()）
```

另确认：锁窗 `CREATE` 后把 `focus` 指向它（若现无显式设置），否则首帧打字无处可去。

目标切换不经过 compd，也就**不需要**给 compd 加任何「交还显示」op、不需要 tty 的 `SIGUSR1` / `console_repaint`：切组时 compd 直接退出，fb owner 随进程消亡释放。

### 5.5 `forma-target`（新增小工具）

```
forma-target tty   # GUI_DOWN（greetd、compd）→ TTY_UP（console、tty、login）
forma-target gui   # TTY_DOWN（tty、console）→ GUI_UP（compd、greetd）→ disable login（收尾，会 kill 调用者 shell）
```

> `login` 单独放在最后：它前台挂着正在执行本命令的 shell，先关它会把自己打断，GUI 就起不齐了。

实现要点（`userspace/tools/formasvc` 或 `services/formasvc`，约 90 行）：

- 连 `svc:ctl`（`abi::ipc::SVC_NS_CTL`），逐条写 `enable <name>` / `disable <name>` / `stop <name>`，每条一行，写完即走（不等回执）；
- 内置四张有序表（**拆组与起组顺序不同，别共用一张**）：`GUI_DOWN = ["greetd","compd"]`、`GUI_UP = ["compd","greetd"]`、`TTY_DOWN = ["tty","console"]`（`login` 收尾单列）、`TTY_UP = ["console","tty","login"]`；
- 失败回滚：起新组后 2 s 内用 `svc:mgmt` 查 `pid`，若新组任一项 `pid=0` → 反向执行并打 `[forma-target] <group> rollback`；
- root-only：非 root 直接拒绝（`svc:ctl` 也会二次拒绝）。

> 这也是为什么 `login` 在 `service.conf` 里仍然是 `target tty` 且**保持开机条目**：它在 TTY 目标下照常开机即起；GUI 目标下由 sysmgr 置 `enabled=false`，`/textmode` 才把它 `enable` 起来。两种目标的启动表都不用改，只多一个切换器。

### 5.6 `greetd` 自身接口

- 注册服务名 `svc:greet`（与 `svc:session` 同一套命名端口），op：
  - `0x01 LOCK`：请求锁定（幂等）
  - `0x02 LOGOUT`：请求注销当前会话
  - `0x03 QUERY`：返回 `{locked:u32, user_len:u32, user:utf8}`（外壳画状态用）
- 注册全局热键 `Alt+L`（`system::HOTKEY_REGISTER`，`mods=HK_ALT`，`code=b'l'`）。锁定时由 compd 屏蔽，不会自锁自解。

### 5.7 `sessiond` 命令行

```
sessiond <user> <uid> <gid>
```

`FORMA_SERVICE=sessiond` 由 sysmgr 设置；手动运行时提示 `service enable sessiond`（`libservice::require` 语义不变）。

---

## 6 界面设计

### 6.1 设计语言

| 项 | 取值 | 来源/理由 |
| --- | --- | --- |
| 字体 | 中文 **Noto Sans SC Regular（比例版，新增）**；拉丁/数字/密码掩码 Lilex Regular | 中文等宽（Noto Sans Mono CJK）在 20px 显示名、13px 文案上会显生硬；登录页是全系统第一屏，值得这一份 16 MB |
| 字体装配 | `assets/fonts/NotoSansSC-Regular.otf` → `/System/fonts/`，`image_config.json` 的 `directory_copies` 增加一条 `{"host_path","target_path"}` | 与现有 `NotoSansMonoCJKsc-Regular.otf` 条目同形状（`image_config.json:811-820`）；`forma/src/text.rs` 启动扫 `/System/fonts` 自动登记 |
| 圆角 | 卡片 16 / 输入框 8 / 按钮 8 / 头像 48（圆形） | 与 kit `radius_md` 一致，比窗口 SSD 的直角更软 |
| 阴影 | `0 24 64 rgba(0,0,0,.45)` | 与 compd 窗口落影同一量级；forma 若不支持 `.shadow()`，退到 1px 边框 + 内发光 |
| 层级 | 壁纸 → 遮罩 → 卡片；无第三层 | 锁屏不允许弹窗、不允许 Toast 覆盖 |
| 图标 | MaterialIcons（`assets/fonts/MaterialIcons-Regular.ttf`） | 与 dockd 控制中心同源 |
| 禁止 | 渐变按钮、emoji、彩色高光、超过 2 种强调色 | 与 Workbench 的克制调性一致 |

**字体按元素指定，不设全局中文 family。** 理由：ObjectUI forma 的文本节点一个 run 只带一个 family，跨 family 混排会落到不确定的 fallback；而登录页恰好是「大号数字 + 中文全句」同框的界面。

| 元素 | family | 理由 |
| --- | --- | --- |
| 时钟（`20:41`） | Lilex，`tabular` | 等宽数字，分钟跳变不左右抖 |
| 日期（`2026年12月12日 星期六`） | Noto Sans SC | 含中文 |
| 账户瓦片名 / 角色行 | Noto Sans SC | 中文与拉丁混排（`user1 · 管理员`） |
| 密码掩码 `•`、英文占位 `Password` | Lilex | 掩码点等距，视觉上不挤 |
| 状态行 / 错误语 / 提示语 | Noto Sans SC | 中文全句 |
| 主按钮中文「登录」「解锁」 | Noto Sans SC | — |
| 主按钮英文 `Sign In` / `Unlock` | Lilex | — |
| `/textmode` 字样 | Lilex，单独一个 span | 命令字面量必须字符可辨（`l` / `1` / `I`） |

实现约束：`.font_family("Noto Sans SC")` 走 `forma/src/text.rs::font_id()`（按家族名查已登记表），字体未挂载时回落到现有 CJK 字体并在串口打一次 `[loginui] font fallback: Noto Sans SC missing`——**不 panic、不 tofu 沉默**。

### 6.2 色彩 token

在 `loginui/src/theme.rs` 定义，基于 `objectui_theme::Theme::dark()` 覆写，值取自 Workbench 现有常量族（`workbench/src/main.rs:31-35`、`dockd/src/main.rs:25-27`）：

| token | 值 | 用途 |
| --- | --- | --- |
| `scrim` | `#0B0D12` @ 0.62 | 壁纸上的压暗层 |
| `scrim_bottom` | `#0B0D12` @ 0.80 | 底部 220px 渐变，保证底部控件可读 |
| `card_bg` | `#14161C` @ 0.92 | 卡片 |
| `card_border` | `#24262E` | 卡片 1px 描边 |
| `text` | `#D6DAE2` | 主文字 |
| `dim` | `#8A92A2` | 次要文字、日期、账户行 |
| `field_bg` | `#1A1C22` | 输入框 |
| `field_border` | `#24262E` | 输入框常态 |
| `field_focus` | `#5C8FD6` | 输入框聚焦（与 compd 吸附预览同色） |
| `btn` | `#3A5A8A` / hover `#4A6A9A` / pressed `#2F4A72` | 主按钮 |
| `btn_text` | `#E8ECF4` | 主按钮文字 |
| `error` | `#FF7A7A` | 错误行（沿用 sessiond 现用色） |
| `tile_bg` | `#1A1C22` | 账户瓦片常态 |
| `tile_hover` | `#1E2129` | 账户瓦片 hover |
| `tile_pressed` | `#22252E` | 账户瓦片按下 |
| `scrim_modal` | `#0B0D12` @ 0.55 | 切换账户确认框背后的压暗 |
| `clock` | `#E8ECF4` | 时钟 |

正文对比度：`#D6DAE2` on `#14161C` ≈ 11.8:1，`#8A92A2` ≈ 5.1:1，均过 WCAG AA。

### 6.3 视图结构：三页，一个进程

`loginui` 是一个状态机驱动的单视图，不是三个窗口、也不是路由；卡片尺寸与内容随状态变，时钟与底行不动。

| 页 | 何时 | 卡片 | 返回键 |
| --- | --- | --- | --- |
| **账户选择页**（默认） | 冷启动 / 注销后 / 锁屏点「切换账户」 | 576×224，横向账户瓦片 | — |
| **其他用户输入页** | 账户页点「其他用户」 | 360×238（§6.3.1） | 左上角 `‹` 回账户页 |
| **密码页** | 点某个账户后 / 输入页提交后 | 360×406（§6.5） | 左上角 `‹` 返回（24×24 图标按钮，x=card.x、y=card.y−36） |
| 密码页（锁定态） | 锁定 | 同上，文案与底部 ghost 不同（§6.6） | 无返回（不能回到账户页偷看列表，锁定态切账户走确认框，§6.7） |

时钟与日期**各页位置完全相同**（roomy 275/335、compact 由 §6.11 公式给出），避免换页时上半屏跳动；只有卡片区变化。

「其他用户」是账户列表里的**最后一个瓦片**，不是底部按钮——这样 `/textmode` 有地方输入（§4.6），而且 3 个瓦片正好排满一行，底行只留电源与辅助两个图标。

#### 6.3.1 其他用户输入页（360×238）

只做一件事：把一个用户名交给下一步。布局（逻辑像素，相对卡片）：

| 元素 | y | h | 说明 |
| --- | --- | --- | --- |
| 标题「用户名」 | 32 | 20 | 14px `dim`，同密码页的账户行调性 |
| 输入框 | 72 | 44 | 与密码页输入框同尺寸、同 r8；Lilex 13px，无掩码 |
| 提示 / 错误行 | 128 | 18 | 空=「输入用户名」；错误=`error` 11px |
| 「继续」按钮 | 162 | 44 | 与主按钮同款式；空输入 disabled |
| 内边距 | — | 32 | 节奏 `32/20/20/44/12/18/16/44/32 = 238` |

规则：

- 最长 32 字符，字符集 `[A-Za-z0-9._-]`（与 `useradd` 默认一致），其它字符直接丢弃不发红；
- 提交时判定顺序：① `trim` 后等于 `/textmode` → §4.6 交接，**不查账户**；② 账户存在 → 交叉淡入该账户密码页；③ 不存在 → 错误行「用户不存在」（账户列表本来就可见，这里不构成新的信息泄露，不做防枚举）；
- 该页不显示头像、不显示角色——还没有身份可显示；
- `Esc` 等价 `‹` 回账户页。

### 6.4 账户选择页线框（逻辑 1920×1080，100%，roomy）

```
 ┌──────────────────────────────────────────────────────────────────────────────┐
 │                                                                              │
 │                                20:41                                         │  y=275 h=56  48px Lilex
 │                         2026年12月12日 星期六                                  │  y=335 h=20  13px SC
 │                                                                              │
 │        ┌──────────────┐   ┌──────────────┐   ┌──────────────┐                │  瓦片 160×160
 │        │   ╭──────╮   │   │   ╭──────╮   │   │   ╭──────╮   │                │  间距 16
 │        │   │  R   │   │   │   │  U   │   │   │   ＋   │   │                │  头像 72 圆
 │        │   ╰──────╯   │   │   ╰──────╯   │   │   ╰──────╯   │                │
 │        │     root     │   │    user1     │   │   其他用户    │                │  y=+92  h=20 15px
 │        │    管理员     │   │    标准用户   │   │              │                │  y=+126 h=16 11px
 │        └──────────────┘   └──────────────┘   └──────────────┘                │
 │                        选择账户以登录 · 输入 /textmode 进入文本模式              │  y=647 h=20 13px dim
 │                                                                              │
 │  ( 电源 )                                                 ( ⏻ ) ( ♿ )        │  y=976 h=40
 └──────────────────────────────────────────────────────────────────────────────┘
        x=672                   x=848              x=1024
```

> 图中左下 `电源` 为占位：V1 **不放**底部左控件（与瓦片、卡片 ghost 重复），底行只留右侧电源与辅助两颗图标。

### 6.4.1 账户页标尺表（roomy，逻辑像素）

| 元素 | x | y | w | h | 备注 |
| --- | --- | --- | --- | --- | --- |
| 时钟 | 居中 | 275 | 自适应 | 56 | 与密码页同 |
| 日期 | 居中 | 335 | 自适应 | 20 | 与密码页同 |
| 瓦片 1 | 672 | 399 | 160 | 160 | root |
| 瓦片 2 | 848 | 399 | 160 | 160 | user1 |
| 瓦片 3 | 1024 | 399 | 160 | 160 | 其他用户（`＋` 图标为 `person_add`） |
| 提示行 | 居中 | 647 | 自适应 | 20 | 13px `dim`；`/textmode` 是独立 Lilex span |
| 底部右 | 1736 | 976 | 120 | 40 | 电源 + 辅助 |

**瓦片内部节奏**：`20 / 72 / 12 / 20 / 2 / 16 / 18 = 160`（上内边距 / 头像 / 间距 / 名称行 / 间距 / 角色行 / 下内边距）。
**卡片宽度公式**：`w = n*160 + (n−1)*16 + 64`（n=3 → 576；n=2 → 464；n=4 → 688），`x = (W − w) / 2`。
**行内 y 常量**：卡片顶 = 399（与密码页卡片顶相同），提示行 = `399 + 224 + 24`。
账户数 >4 时改为两行（第二行 y=399+184），卡片高 `32+160+24+160+32 = 408`，此处 §6.4 图不再适用——首版账户固定 2 个 + 其他用户，不实现换行，只留公式（附录 A）。

瓦片交互：`hover` 背景 `#1E2129`；`focus-visible` 1px `field_focus` 内描边；按下 `#22252E`；`Enter` / 空格 / 单击等价。瓦片是 `kit::Card` 手工组装（`Avatar` + 两行文本），**不用 `kit::Tile`**——`Tile` 的 glyph 是图标在上、标题在下，塞不下「名称 + 角色 + 头像」三件套。

### 6.5 密码页线框（逻辑 1920×1080，100%）

```
 ┌──────────────────────────────────────────────────────────────────────────────┐
 │                                                                              │
 │                                20:41                                         │  y=275 h=56  48px
 │                         2026年12月12日 星期六                                  │  y=335 h=20  13px
 │                                                                              │
 │                      ┌────────────────────────────────┐                      │
 │                      │                                │                      │
 │                      │            ╭──────╮            │                      │  头像 96 圆
 │                      │            │      │            │                      │
 │                      │            ╰──────╯            │                      │  y=431
 │                      │                                │                      │
 │                      │            user1               │                      │  20px  y=543
 │                      │        user1 · 管理员           │                      │  12px  y=575
 │                      │                                │                      │
 │                      │  ┌──────────────────────────┐  │                      │
 │                      │  │ ••••••••                 │  │                      │  输入 44 y=613
 │                      │  └──────────────────────────┘  │                      │
 │                      │        密码不正确               │                      │  12px  y=665
 │                      │  ┌──────────────────────────┐  │                      │
 │                      │  │           登录            │  │                      │  44    y=693
 │                      │  └──────────────────────────┘  │                      │
 │                      │         使用其他账户            │                      │  26    y=747
 │                      └────────────────────────────────┘                      │  360×406 @ (780,399)
 │                                                                              │
 │  ( 电源 )                                                 ( ⏻ ) ( ♿ )        │  y=976 h=40
 └──────────────────────────────────────────────────────────────────────────────┘
```

> 与账户页一致：底部左留空，底行只有右侧 `⏻` `♿`。

### 6.5.1 密码页标尺表（roomy，逻辑像素绝对值）

| 元素 | x | y | w | h | 备注 |
| --- | --- | --- | --- | --- | --- |
| 时钟 | 居中 | 275 | 自适应 | 56 | 48px，等宽数字（tabular），字距 −0.5 |
| 日期 | 居中 | 335 | 自适应 | 20 | 13px `dim` |
| 卡片 | 780 | 399 | 360 | 406 | r16、1px `card_border`、阴影 |
| 头像 | 906 | 431 | 96 | 96 | 圆形；有 `/Home/<u>/.face` 用图，否则首字母 40px |
| 显示名 | 812 | 543 | 296 | 28 | 20px `text`，居中，单行省略 |
| 账户行 | 812 | 575 | 296 | 18 | 12px `dim`：`<user> · 管理员/标准用户` |
| 密码框 | 812 | 613 | 296 | 44 | r8；内 padding 左右 14；密码 14px、字距 2 |
| 状态行 | 812 | 665 | 296 | 20 | 空=提示语，错误=`error` 色，退避=倒计时 |
| 主按钮 | 812 | 693 | 296 | 44 | r8，`btn` |
| 切换账户 | 812 | 747 | 296 | 26 | Ghost，13px；登录态点它回**账户页**（不是输入框）；锁定态点它走确认框（§6.7） |
| 返回 | card.x | card.y−36 | 24 | 24 | `‹` 图标按钮，仅登录态密码页有；Tab 序首位 |
| 底部右 | 1736 | 976 | 120 | 40 | 两个 40×40 图标按钮，间距 8（电源、辅助） |

**垂直节奏（卡片内部）**：`32 / 96 / 16 / 28 / 4 / 18 / 20 / 44 / 8 / 20 / 8 / 44 / 10 / 26 / 32 = 406`。
**整栈居中**：`56 + 4 + 20 + 44 + 406 = 530`，`top = (H − 530) / 2`，1080 下 = 275。

### 6.6 锁定态与登录态的差异

只允许下面四处不同，其余像素完全一致：

| 差异 | 登录态（密码页） | 锁定态 |
| --- | --- | --- |
| 账户行文字 | `<user> · 管理员` | `<user> · 已锁定` |
| 卡片底部 ghost | 「使用其他账户」→ 回账户页 | 「切换账户」→ 确认框（§6.7） |
| 主按钮文案 | 登录 | 解锁 |
| 状态行空态 | 「输入密码以登录」 | 「输入密码以解锁」 |

锁定态**不加**「锁头图标」「半透明磨砂」这类装饰：覆盖层是全屏不透明卡片 + 壁纸，越少越好，避免和会话内 UI 混淆。

### 6.7 切换账户确认框（锁定态专有）

点「切换账户」不是立刻注销——会话里有未保存内容，必须先问。用 `kit::Dialog`（`objectui-kit/src/dialog.rs`，`open/on_close/child/themed`），不用 `alert`（它没有取消路径）：

```
                    ┌────────────────────────────────────┐
                    │  切换账户将结束当前会话            │  16px semibold  y=+24 h=24
                    │                                    │
                    │  user1 中的程序会被关闭，未保存的   │  13px dim        y=+60 h=40
                    │  内容会丢失。                      │  （两行，行高 20）
                    │                                    │
                    │              [ 取消 ]  [ 切换账户 ] │  32px 按钮   y=+124 h=32
                    └────────────────────────────────────┘
                            400×188，居中，r12，scrim 0.55
```

| 项 | 值 |
| --- | --- |
| 尺寸 | 400×188，屏幕居中，`card_bg` + 1px `card_border` + 阴影同卡片 |
| 副按钮 | 「取消」 ghost，`Esc` 等价 |
| 主按钮 | 「切换账户」，`btn` 同色；**默认焦点在「取消」**（防手滑注销） |
| 键盘 | `Esc` 关闭；`Enter` 触发当前焦点按钮；Tab 在两颗按钮间循环（`Dialog` 自身不做焦点陷阱，由 greetd 的 `focus_handle` 手工限制） |
| 确认后 | 发 `svc:greet` 的 `LOGOUT` → sessiond 收尾 → 回账户页（§3.2 ⑬–⑮） |
| 拒绝 | 关闭对话框，焦点回密码框，口令内容保留 |

文案固定，不做「N 个程序未保存」这类探测（compd 没有会话内应用清单，见 0012 §3）。

### 6.8 状态机

```
        ┌──────── idle ────────┐
        │ 空口令：按钮 disabled │
        └─────────┬────────────┘
           键入    │ 全删
        ┌─────────▼────────────┐
        │        typing        │  Enter / 点按钮
        └─────────┬────────────┘
                  ▼
        ┌──── verifying ───────┐  最短展示 200ms（本地认证 1–3ms，太快会闪）
        │ 输入禁用，按钮「…」   │
        └───┬──────────────┬───┘
     失败   │              │ 成功
            ▼              ▼
     ┌─ error ─┐      ┌─ starting ─┐
     │ 抖动 240ms│      │ 淡出 120ms │
     │ 清空+聚焦 │      │ 销毁窗口    │
     └────┬────┘      └─────────────┘
     第 3 次起
          ▼
     ┌─ backoff ─┐  倒计时结束
     │ 按钮禁用   │──────────► idle
     └───────────┘
```

「最短展示 200ms」是唯一的人为延时；除此之外从按键到判定不做任何 sleep。

### 6.9 键盘与焦点

- 账户页首帧：焦点在第一张瓦片（root），`Tab` 在瓦片间横向走，`Enter` 进密码页；`→/←` **不可用**（同样是 ESC 序列问题，见下文）。
- 密码页首帧：`focus_handle` 直接落在密码框，**不需要点一下**（锁窗由 compd 强制聚焦）。
- `Tab` 顺序：返回 `‹` → 密码框 → 登录 → 切换账户 → 电源 → 辅助 → 回到返回。
- `Enter` 提交（用 `kit::Form::on_submit`，同时满足回车与按钮两条路径）。
- `Esc` 密码页 = 回账户页（等价「使用其他账户」）；锁定态 `Esc` 只清空输入（不能借此退出锁屏）。
- 方向键/Home/End **不支持**：compd 的字节流里方向键是 ESC 序列，ObjectUI 会拆成 3 个字符（`forma/src/window.rs:1400-1445` 只映射单字节）。密码框不需要，明确写进实现注释，别当成 bug。
- 「其他用户」输入框里输入 `/textmode`：按 `Enter` 即触发 §4.6；命中判定在**提交时**做，不做实时高亮（避免用户以为它是普通用户名）。

### 6.10 动效

| 场景 | 动效 | 时长 |
| --- | --- | --- |
| 首帧入场 | 卡片 y +8 → 0，opacity 0 → 1，ease-out | 120 ms |
| 账户页 → 密码页 | 交叉淡入（旧 0.6 → 0，新 0 → 1），不做横向滑 | 140 ms |
| 密码页 → 账户页 | 同上反向 | 140 ms |
| 口令错误 | 卡片 x 抖动 ±6px，3 段衰减 | 240 ms |
| 验证中 | 按钮文字后省略号 `.` / `..` / `...` 步进 | 200 ms/步 |
| 登录成功 | 卡片 opacity 1 → 0 | 120 ms（随后销毁窗口） |
| 锁定（进入） | 无动画 | 0（安全优先，瞬时覆盖） |
| 解锁 | 卡片 opacity 1 → 0 | 120 ms |
| 切换账户确认框 | scrim 0.55 淡入 + 对话框 scale 0.97 → 1 | 100 ms |
| 降级 | `FORMA_REDUCE_MOTION=1` 时全部改为瞬切 | — |

### 6.11 分辨率与 scale 适配

两档，只靠公式不靠手调。所有坐标都是**逻辑像素**，由 `display.bounds()` 直接给（物理尺寸由 forma 乘 scale，见 §5.2）。

| 档位 | 触发 | 时钟 | 密码卡片 | 账户卡片 | 瓦片 / 头像 | 底部行 y |
| --- | --- | --- | --- | --- | --- | --- |
| roomy | 逻辑高 ≥ 900 | 48px / h56 | 360×406 | 576×224 | 160 / 72 | `H − 104` |
| compact | 逻辑高 < 900 | 40px / h44 | 360×366（padding 28、头像 80、输入 42、按钮 42、间距 14/4/16/6/6/8） | 504×200 | 136 / 60 | `H − 96` |

纵向公式（各页共用时钟位置，卡片顶对齐）：

```
roomy   : clockY = (H − 530) / 2        cardY = clockY + 124
compact : clockY = (H − 466) / 2        cardY = clockY + 100
accountHintY = cardY + (roomy ? 248 : 216)
```

| 实际输出 | scale | 逻辑画布 | 档位 | 时钟 y | 卡片 y | 密码卡 x | 账户卡 x | 提示行 y | 底部行 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1920×1080 | 100% | 1920×1080 | roomy | 275 | 399 | 780 | 672 | 647 | 976 |
| 1920×1080 | 125% | 1536×864 | compact | 199 | 299 | 588 | 516 | 515 | 768 |
| 1920×1080 | 150% | 1280×720 | compact | 127 | 227 | 460 | 388 | 443 | 624 |
| 2560×1440 | 100% | 2560×1440 | roomy | 455 | 579 | 1100 | 992 | 827 | 1336 |
| 1366×768 | 100% | 1366×768 | compact | 151 | 251 | 503 | 431 | 467 | 672 |

宽度 < 1200 时密码卡片收窄到 320、内宽 256；账户卡片在 < 1000 时降为两行（`2 + 1`，见 §6.4.1 的换行公式，V1 不触发）。

### 6.12 文案

| 槽位 | 中文 | 英文 |
| --- | --- | --- |
| 输入占位 | 密码 | Password |
| 主按钮 | 登录 / 解锁 | Sign In / Unlock |
| 空态提示 | 输入密码以登录 / 输入密码以解锁 | Enter your password |
| 错误 | 密码不正确 | Incorrect password |
| 退避 | 请等待 N 秒 | Try again in Ns |
| 启动中 | 正在启动会话… | Starting session… |
| 切换 | 使用其他账户 / 切换账户 | Other user / Switch user |
| 账户角色 | 管理员 / 标准用户 | Administrator / Standard |
| 账户页提示 | 选择账户以登录 · 输入 `/textmode` 进入文本模式 | Select an account · type `/textmode` for text mode |
| 其他用户瓦片 | 其他用户 | Other user |
| 其他用户输入页标题 | 用户名 | Username |
| 确认框标题 | 切换账户将结束当前会话 | Switching users ends this session |
| 确认框正文 | `<user>` 中的程序会被关闭，未保存的内容会丢失。 | Programs in `<user>` will be closed and unsaved work will be lost. |
| 确认框按钮 | 取消 / 切换账户 | Cancel / Switch user |
| 文本模式不可用 | 文本模式不可用 | Text mode unavailable |

首版按 `LANG` 含 `zh` 取中文，否则英文；`C.UTF-8`（镜像默认）会落到英文，需要中文就在 `/Config/system/env` 里设 `LANG=zh_CN.UTF-8`。不做 locale 数据库（等 textkit i18n 统一）。

### 6.13 视觉验收要点

1. 卡片与 dock、Workbench 窗口同一灰度家族，截图并排看不出「另一个系统」；
2. 中文用 Noto Sans SC、不出现 tofu，且 20px 显示名与 13px 文案**不是等宽味**（与终端截图对比能看出比例差）；
3. 时钟数字等宽（Lilex tabular），不因分钟变化左右跳；
4. 登录态与锁定态并排截图，差异只有 §6.6 那四处；
5. 账户页与密码页**时钟、日期像素位置完全一致**（用截图叠差，应为 0 位移）；
6. 三档 scale 下卡片距顶/距底误差 ≤ 2px（用 `D:\greet_scale_*.png` 量）；
7. `/textmode` 字样在提示行里为等宽，且 `l` 与 `1` 可区分。

---

## 7 文件级改动清单

| 文件 | 动作 | 预估 |
| --- | --- | --- |
| `docs/design-proposals/0013-login-manager.md` | 新增（本文） | — |
| `userspace/services/greetd/Cargo.toml` | 新增 | 15 |
| `userspace/services/greetd/src/main.rs` | 新增：连接、票、锁位、窗口、事件循环 | 260 |
| `userspace/services/greetd/src/ui.rs` | 新增：视图（账户页 + 密码页 + 确认框，§6 全部） | 520 |
| `userspace/services/greetd/src/auth.rs` | 新增：账户枚举、退避、zeroize | 120 |
| `userspace/services/greetd/src/textmode.rs` | 新增：`/textmode` 换目标（发 `forma-target tty`，§4.6） | 60 |
| `userspace/services/greetd/src/power.rs` | 新增：电源菜单（复用 dockd 调用） | 80 |
| `userspace/services/greetd/src/theme.rs` | 新增：§6.2 token | 60 |
| `userspace/services/sessiond/src/main.rs` | 重写：删 fb 绘制/锁位/票，改为会话主管 | 331 → ~200 |
| `userspace/services/dockd/src/main.rs` | 改：锁定按钮改发 `svc:greet`；用户区加「注销」 | ±40 |
| `userspace/services/compd/src/main.rs` | 改：锁定时屏蔽系统键与全局热键；锁窗自动聚焦 | ±8 |
| `userspace/tools/formasvc/`（或 `services/formasvc/`） | 新增：`forma-target` 目标切换器（§5.5） | 90 |
| `userspace/libs/libwire/src/proto.rs` | 改：`greet` 命名空间 3 个 op | ±12 |
| `crates/objectui-core/src/platform.rs`（D:\ObjectUI） | 改：`WindowKind::Lock` | ±6 |
| `crates/objectui-forma/src/window.rs` | 改：Lock 的 bar/role/deco | ±15 |
| `crates/objectui-forma/src/platform.rs` | 改：session_ticket/session_lock/greet_request | ±90 |
| `crates/objectui-kit/src/text_input.rs` | 改：`obscure` | ±60 |
| `assets/fonts/NotoSansSC-Regular.otf` | 新增资产（比例版中文，OFL） | 16 MB |
| `boot/image/image_config.json` | 改：service.conf 三行、镜像多一个程序、`directory_copies` 加 Noto Sans SC 一条 | ±6 |
| `build.js` | 改：`GUI_PACKAGES` 加 `greetd`，GUI-only 构建清单 | ±2 |

---

## 8 实施步骤与验收

每步都能单独上机验，不做「攒到最后一起调」。

### P0 库侧（约 1 天）

`WindowKind::Lock` + forma 三个 API + kit `obscure`；写一个一次性探针 `greetprobe`：锁窗 + 纯色背景 + 打字回显。

验收：串口 `[greetprobe] ticket ok` / `lock-create owner=… locked=1 ticket=true`；屏上能看到键入的星号；`Alt+Tab` 切不走。

### P1 登录页骨架（约 1.5 天）

greetd 常驻 + **账户页 + 密码页 + 返回** + 时钟 + 焦点 + 电源菜单，认证写死失败（永远「密码不正确」）。同时落 Noto Sans SC 资产与 `image_config.json` 字体条目（先装字体，再调排版，否则反复返工字号）。

验收：冷启动 ≤3 s 见账户页（root 带「管理员」）；点 `user1` 交叉淡入密码页、`Esc` 回账户页且时钟无位移；Tab 六跳闭环；1366/1920/2560 三档截图不重叠；`Alt+T` 在登录页无效；串口无 `font fallback`。

### P2 认证与会话（约 1.5 天）

真认证、退避、派生 sessiond、注销回**账户页**。

验收：错 3 次开始 5 s 倒计时；正确口令 ≤1.5 s 见 dock；注销 ≤1 s 回账户页（不是密码页）；串口有 `[greetd] session started uid=<n>`。

### P3 锁定与两条出口（约 1 天）

dockd 改发消息、`Alt+L`、compd 屏蔽热键、删除 sessiond 旧代码；**锁定态「切换账户」确认框**；**`forma-target` + `/textmode` 换目标**（停 GUI 组、起 TTY 组，可双向）。

验收：锁定/解锁往返 10 次，`workbench` 窗口 z 序与焦点不变（串口 `[compd] focus` 前后一致）；锁定期间 `Alt+1..4` 不改桌面；锁定态点「切换账户」→ 确认 → 回账户页；账户页输 `/textmode` → `[sysmgr] started console/tty/login`、屏出 `login:`；文本 shell 里 `forma-target gui` → 回账户页且无 `-EBUSY`；全程无「tty 与 compd 同时活」的 `started` 行。

### P4 打磨（约 1 天）

头像（`/Home/<u>/.face`）、错误抖动、`FORMA_REDUCE_MOTION`、英文文案、compact 档微调；`forma-target` 的回滚日志与 `svc:mgmt` 校验打磨。

验收：无 `.face` 时首字母头像；`FORMA_REDUCE_MOTION=1` 下无动画但有反馈；`root` / `user1` 从账户页互切（各自新会话）。

---

## 9 测试与回归

**串口断言（WHPX 1G，1080p）**

```
[greetd] svc:ui connected
[greetd] session ticket acquired
[greetd] locked
[greetd] lock window sent
[greetd] picker accounts=2
[greetd] auth user=user1 ok
[greetd] session started uid=1000
[greetd] session ended reason=logout
[greetd] switch-user confirmed
[greetd] textmode requested
[sysmgr] ctl disable greetd
[sysmgr] ctl stop compd
[sysmgr] started console pid=…
[sysmgr] started tty pid=…
[sysmgr] started login pid=…
[forma-target] tty ok
```

必须为零的行：`event drop`、`EPERM`、`ticket timeout`、`font fallback`。

**截图**：`D:\greet_picker.png`、`D:\greet_login.png`、`D:\greet_locked.png`、`D:\greet_err.png`、`D:\greet_confirm.png`、`D:\greet_scale100/125/150.png`、`D:\greet_textmode.png`。注意 QEMU `screendump` 不含硬件光标平面（见 0012 §6.7），指针缺席属正常。

**回归面**：控制台 `login` 在 TTY 目标下仍能登录（文本路径不动）；`/textmode` 换组后 `forma-target gui` 能回账户页；`sessiond` 不再出现在任何锁位日志里；`dockd` 无 `sessiond spawn` 字样。

---

## 10 风险

| 风险 | 影响 | 处置 |
| --- | --- | --- |
| 单窗口全屏 shm = 8.3 MB（1080p）/ 33 MB（4K） | 用户态堆 16 MB，4K 会失败 | 首版限 1080p/1440p；4K 走分块上屏或 `SYS_SCANOUT_BIND`，另立项 |
| 冷启动 CJK 字体 16 MB 读盘 | 首帧 80–150 ms | 登录页可接受；先量再决定是否预热 |
| 退避计数在进程内 | 重启可绕过 | 记入后续：落 `/State/greetd/fails` |
| root 下跑 ObjectUI | dlopen `/System/lib` 失败则黑屏 | 已有 `workbench` 证明可行；失败时降级为「纯色 + 文字」最小页（不回到 fb 直绘） |
| `sessiond` 从 root 改为 uid 运行 | 首次可能撞权限（/Home、/dev） | P2 先以 root 会话验通路，再切 uid；差异逐条修 |
| 锁屏与 dock 的 z 序 | 面板压在锁窗上 | compd 已有 `panel_restack` 把 lock 顶到最上；验收必须包含 dock 可见性 |
| 两组服务被手动叠起来（GUI 里 `enable tty`） | 两个 fb owner 抢显示，`-EBUSY`，屏花/黑 | 只允许 `forma-target` 切组；写进 `REMOVABILITY`/运维说明；验收含「无同组共活」断言 |
| `forma-target gui` 最后一步 `disable login` 会 kill 自身 shell | 命令看似「失败」 | 文档写明是预期；GUI 已在前一步起来，回账户页可见 |
| 新组起失败 | 屏黑且两端都不服务 | 2 s 内查 `svc:mgmt` 的 pid，缺失即反向回滚并打串口 `[forma-target] … rollback` |
| 「切换账户」= 结束会话 | 用户可能以为能切回来 | 确认框正文明确写「程序会被关闭，未保存内容会丢失」，默认焦点在「取消」 |
| 新增 16 MB 中文字体 | 镜像变大、但登录页首帧字体加载从 80–150 ms 略增 | 只装 Regular 一个字重；`text.rs` 已有 LRU 字形缓存，实测后再决定是否裁子集 |

---

## 11 已定决策

| # | 决策 | 落地位置 | 后果 |
| --- | --- | --- | --- |
| 1 | 中文用**比例版 Noto Sans SC**（`assets/fonts/NotoSansSC-Regular.otf`，新增资产），但**按元素指定**、不做全局中文 family | §6.1、§7 | 镜像 +16 MB；`image_config.json` 多一条字体拷贝；不得把 `.font_family` 设成全局 |
| 2 | `root` **显示在账户列表**并标注「管理员」 | §6.4、§10 文案 | 用户能直接以 root 登录图形桌面（与镜像默认口令一致，风险由口令强度承担） |
| 3 | 锁定态**支持切换账户**，语义 = 结束当前会话再登录（非并行快速切换） | §3.2 ⑬–⑮、§6.7 | 必有确认框；`LOGOUT` 走会话注销链路；不实现多会话隔离 |
| 4 | 文本控制台**不是** F 键 VT 通道，也不是「tty 让位给 compd」：`gui` / `tty` 两组服务互斥，账户页输入 `/textmode` 经 `forma-target` 停 GUI 组、起 TTY 组，可反向 `forma-target gui` | §3.3、§4.6、§5.5 | 需要新增 90 行 `forma-target`；compd 不需要「交还显示」op，tty 不需要 `SIGUSR1`；任何时刻只有一个 fb owner |

四条都已写进正文与验收（§8 P1/P3），无遗留待定项。

---

## 附录 A：账户数 > 4 时的换行（V1 不触发，只留公式）

超过 4 张瓦片（含「其他用户」）时排两行，两行都居中，第二行可不满：

```
 w = 4*160 + 3*16 + 64 = 688            h = 32 + 160 + 24 + 160 + 32 = 408
 第一行 4 张：x = cardX, cardX+176, cardX+352, cardX+528   y = 399
 第二行 n 张（左对齐同列）：                                  y = 399+184
```

判定：`n = accounts.len() + 1`；`n ≤ 4` 单行（本文全部坐标）；`n ≥ 5` 双行，卡片 `688×408`，提示行下移 184px。V1 账户固定 2 个，不实现滚动与搜索——账户数到两位数量级时再上 `kit::VirtualList`。

## 附录 B：service.conf diff

见 §3.3。

## 附录 C：API 签名汇总

```rust
// objectui-core
WindowKind::Lock

// objectui-forma
FormaPlatform::session_ticket() -> Result<i64>
FormaPlatform::session_lock(bool) -> Result<()>
FormaPlatform::session_locked() -> bool
FormaPlatform::greet_request(GreetOp) -> Result<()>

// objectui-kit
TextInputState::obscure(char) -> Self

// 目标切换（不新增 wire op，复用 svc:ctl）
forma-target tty    // disable greetd → stop compd → enable console/tty/login
forma-target gui    // disable tty/console → enable compd → enable greetd → disable login

// libwire::proto::greet
const LOCK: u16 = 0x0B01;
const LOGOUT: u16 = 0x0B02;
const QUERY: u16 = 0x0B03;
```

---

## 12 实现记录与本稿的偏差（P0–P3 已落地）

本节只记**实际代码和上文不一致**的地方，不重复已实现的规格。验收口径以本节为准。

### 12.1 进程内结构

| 项 | 实现 | 与正文的差异 |
| --- | --- | --- |
| 锁窗生命周期 | 主线程 `Anchor` 统一开窗；`PENDING: Mutex<Option<Show>>` 存"下一扇画哪页" | 正文没规定谁开窗。集中到 `Anchor` 是因为按钮回调只有 `&mut App`（关窗要 `&mut Window`），且"进程里只能有一扇锁窗"必须由一个地方守 |
| 单窗约束 | `UI_UP: AtomicBool`：为真时 `open_login` 直接返回 | 新增。`window_destroy()` 打的是**最后创建**的窗口，叠两扇锁窗会销毁错的那扇 |
| 关窗 | `close_login(window)` = `window_destroy()` + `remove_window()` | 正文 §5.2 只写了"销毁窗口"。只 `resize` 到 1×1 不行（compd 的 `MOVE_REQUEST` 只读 x,y），只 `remove_window()` 也不行（平台侧还要发 DESTROY） |
| 跨线程唤醒 | `FormaPlatform::post_wake()`（模块级原子位，主循环下一轮强制出一帧） | 新增。`svc:greet` 在独立线程收包，拿不到 thread-local，不加这个就只能等 1 Hz 秒脉冲——点"锁定"要等一秒 |
| `svc:greet` 线程 | `greet.rs`：`port_create` + `port_setopt(4)` 盖章 + `ns_create("svc:greet")` + `ns_register`，500ms 超时循环；只压队列 + 回 `EV_OK`/`EV_STATE` | 正文 §5.6 只给了 op 表。权限判据落实为**进程组**（见 12.2） |
| 会话结束 | `waitpid` 守候线程置 `ended`；`Anchor` 每秒检查 → `clear()` → `session_lock(1)` → 回账户页 | 与 §3.4 一致；延迟 ≤1 s（秒脉冲），锁屏态由 `Greeter` 自己先察觉（`!session::is_running()`）直接换页 |

### 12.2 `svc:greet` 受理判据（正文只写了"按 peer_pid 判"）

`LOCK` / `LOGOUT` 要求**发送方进程组 == 当前 sessiond 的 pid**：

- `sessiond` 起会话时 `setsid()`，于是 `pgid == sessiond pid`，dockd / workbench / 终端都在这个组里；
- 会话外的进程（包括别的终端、登录页自己）一律拒绝，串口打 `greet LOCK denied pid=…`；
- 不用 uid：`root` 和 `user1` 各有一个会话时，uid 判据会让 root 的进程踢掉 user1 的会话；进程组天然按会话隔离；
- `QUERY` 不设限（只回 `locked/phase/user`，不含口令相关状态）。

`EV_STATE` 载荷：`{locked:u32, phase:u32, user_len:u32}` + user；`phase` 0=登录页、1=会话中、2=锁屏（与 §5.6 一致）。外壳当前只发 `LOCK`/`LOGOUT`，`QUERY` 的服务端已就绪、客户端未接。

### 12.3 锁定态 UI（§6.6 / §6.7 的落地细节）

- 四处差异全部实现：账户行尾词「已锁定」、ghost「切换账户」、主按钮「解锁」、空态「输入密码以解锁」；
- **额外少一颗按钮**：`‹` 返回在锁定态不画（§6.6 的"去向变化"自然结果：锁屏没有"退回去"）；
- 确认框**不用 `kit::Dialog`**：它现在是 v2 的"滑入抽屉"形态（无遮罩、`p16`、`min_w 240`），与 §6.7 的定尺（400×188、r12、0.55 遮罩、点遮罩不关）不同。改用 `Card` + `Button` 在页面根上叠一层 absolute，遮罩 `rgba(0,0,0,0.55)`；
- 焦点：确认框打开时把焦点收到根（`want_root`），否则文本输入框的 handler 会先吃掉字母；取消后焦点回密码框、口令保留（§6.7「拒绝」）；
- 默认焦点在「取消」，`Tab` 在两颗按钮间循环，`Enter` 触发当前焦点，`Esc` 取消——都在 `Greeter::on_key` 里，`Dialog` 不做焦点陷阱这件事按正文由 greetd 手工限制；
- 锁定态 `Esc` **不响应**（否则锁屏能被键盘关掉）。

### 12.4 compd（P3 补的三处）

| 位置 | 改动 |
| --- | --- |
| 键盘派发 | `sys_keys = !objects.locked() && !独占 grab`：锁定期间 `Alt+Tab` / `Alt+1..4` / 客户端全局热键全部不派发（§5.4） |
| Alt 前缀 | 锁定期间 `ESC + 字节` 整对丢弃，不让它作为字面字节漏进密码框（单独 Esc 仍按 20ms 超时下发） |
| 解锁焦点 | 检测到 `locked: 1→0` 时把 `objects.focus` / `seat.focus` 交还**最上层 toplevel**（`top_toplevel_focus()`），串口打 `[compd] unlock focus owner=… id=…`。不交还的话锁窗指针悬空，表现是"鼠标能点、打字没反应" |

### 12.5 dockd 控制中心

| 动作 | 现在 | 之前 |
| --- | --- | --- |
| 锁定屏幕 | `FormaPlatform::greet_request(GreetOp::Lock)`，副标题 `Alt+L` | fork `sessiond`（旧路径，会把会话起两遍） |
| 切换用户 | 同上（先锁屏，在锁屏页上确认后再换账户） | 灰显「需 userd」 |
| 注销 | `greet_request(GreetOp::Logout)`，副标题「结束当前会话」 | 灰显「需 userd」 |
| 用户卡片 | 读 `/Config/accounts/passwd` 里 `uid == geteuid()` 那行（缓存），按 uid 0 标「管理员」 | 写死 `root` / `R` |

### 12.6 仍未实现（不算 P3 缺口，属 P4 或后续）

- `FORMA_REDUCE_MOTION` 只覆盖 greetd 自己的动效（§13.3），不管 Workbench / dockd；
- `forma-target` 的实际安装路径是 `/Apps/system/forma-target/forma-target`（按 `image_config.json` 的 `programs` 约定），正文 §4.6 写的 `/Apps/system/formasvc/forma-target` 是示意；`greeter/src/ui.rs` 里的 exec 路径以实现的为准；
- 锁定期间指针按下被锁窗吞掉这一点依赖 compd 的 LOCK 窗口语义（已有），未额外加"指针独占"开关；
- 确认框只做了 scrim 淡入，没有 `scale 0.97 → 1`（`Styled` 只有 `translate_x/y`，没有 scale）。

### 12.7 验收时该看到的串口行

```
[greetd] svc:greet published
[greetd] greet client pid=<dockd pid>
[greetd] greet req Lock from pid=<dockd pid>
[greetd] lock requested user=<user>
[greetd] lock window up
[greetd] unlocked user=<user>              # 口令正确
[compd] unlock focus owner=<pid> id=<obj>
[greetd] switch-user confirmed (session logout)
[greetd] session ended, back to login
```

## 13 第二轮收尾：状态机 / 动效 / 落盘 / Query / 字体

§12.6 里挂着四件事，这一轮全部落地。下面只写**实现口径**，与正文冲突的地方以本节为准。

### 13.1 §6.8 verifying 的最短展示

判定仍然是同步的（`libconfig::auth::verify_password`，sha-crypt 在 QEMU 里 1–3 ms，
宿主机亚毫秒），但结果**不当场落地**：

```
submit_password → auth::verify → Verify{ at: now+200ms, ok }
             → 立刻 notify 一帧（用户看到「验证中…」，输入禁用、按钮「…」）
             → FormaPlatform::post_wake_after(208)
             → render 顶部发现 now >= at → apply_verify()
```

- 口令明文在 `verify_password` 返回后立刻 `burn`，压住的只是 `bool`；
- 期间再按回车 / 再点按钮都被 `self.verify.is_some()` 挡掉（幂等）；
- 省略号按 200 ms 一步走（`.` → `..` → `...`）：本地认证看不到第二、三步，
  慢口令能看到；它没有额外的定时器，只是拿 `at` 反算已过去的时间。

`apply_verify` 之后分两条路：

| 结果 | 立刻做 | 200ms 后 |
| --- | --- | --- |
| 失败 | 计数 +1、落盘、算退避、抖动 240 ms | — |
| 成功 | 计数清零、落盘 | 淡出 120 ms → `finish_commit` |

`finish_commit` 就是原来 `submit_password` 的后半段（解锁 / 写 wtmp / 派生
sessiond / `close_login`）。它需要 `&mut Window`，所以只能在 render 里跑。

### 13.2 §6.10 动效

平台没有 `with_animation`（`objectui-core` 只有文档注释，没有实现），所以动效
**自己算帧**：`Greeter` 存一条时间轴 `Anim{kind, start, ms}`，render 里按
`Instant::now()` 求值，未结束时用 `post_wake_after(16)` 排下一帧（≈60 fps）。
位移走 `translate_x/translate_y`（paint 层，不触发 taffy 重排，见 `styled.rs:759`
的注释），透明度走 `Styled::opacity`。

| 场景 | 实现 | 时长 |
| --- | --- | --- |
| 首帧入场 | 整页 y +8 → 0、opacity 0 → 1，`ease_out` 三次 | 120 ms |
| 账户页 ↔ 密码页 | 新页 opacity 0 → 1（**没有**旧页 0.6 → 0 的交叉淡入） | 140 ms |
| 口令错误 | 整页 x `6·(1−t)·sin(6πt)`，三段衰减 | 240 ms |
| 验证中 | 按钮「…」，状态行 `验证中.` 步进 | 200 ms/步 |
| 登录成功 / 解锁 | 整页 opacity 1 → 0，随后销毁窗口 | 120 ms |
| 切换账户确认框 | scrim + 卡片 opacity 0 → 1 | 100 ms |
| 锁定（进入） | 无动画 | 0 |
| 降级 | `FORMA_REDUCE_MOTION=1` → 不起时间轴，等于瞬切 | — |

已知偏差：交叉淡入只做了"进"的一半（同时画两页要复制整棵树，收益不抵复杂度）；
确认框没有 scale。两条都写进 §12.6。

`post_wake_after` 是平台新加的一行能力（`objectui-forma/src/platform.rs`）：
一条线程睡 `ms` 再置 `WAKE`。登录页一辈子用不到几十次，不值得为它造定时器轮。

### 13.3 失败计数落盘

`/State/greetd/fails`，每行 `account<TAB>n`，整表读改写：

- 读：进密码页时 `auth::fails_load(&user)`（`to_password` 与 `new_locked` 两处）；
- 写：失败 `fails_store(user, n)`，成功 `fails_store(user, 0)` 清行；
- 目录 `/State/greetd` 不存在就建；文件坏了就跳过坏行（最差退化成"本次开机以来"）。

为什么必须落盘：greetd 常驻，但**开机会清零**。只存进程内的话，离线爆破每次
失败后重启就能永远停在"1–2 次立即重试"档，§4.2 的节流形同虚设。

### 13.4 `svc:greet` 的 QUERY 客户端

服务端 §12.2 已就绪，这一轮补客户端：

```rust
pub fn greet_query() -> Option<GreetState>   // 200ms 上限，40 × 5ms
pub struct GreetState { locked: bool, phase: GreetPhase, user: Option<String> }
pub enum GreetPhase { Login, Session, Lock }
```

- 连接复用 `GREET_CH`（与 `greet_request` 同一条；`greet_channel()` 抽出来了）；
- 跳过 `EV_WELCOME` / `EV_OK` 等无关消息，只认 `EV_STATE`；
- 超时或连接断了就 `greet_drop()` 丢掉缓存，下次调用重连（greetd 重启后不会
  一直对着一条死连接）；
- 载荷 `{locked:u32, phase:u32, user_len:u32}` + user，长度对不上整条丢。

验证入口是 `greetprobe`：锁屏后打一行
`[greetprobe] query locked=true phase=Lock user=Some("root")`。`greetd` 没起来的
话打 `no EV_STATE`，锁窗照开——两条链路互不依赖。

### 13.5 字体

- `assets/fonts/NotoSansSC-Regular.otf`（8.3 MB，CFF/OTTO，与镜像里已有的
  `NotoSansMonoCJKsc-Regular.otf` 同格式），来自 `notofonts/noto-cjk` 的
  `Sans/SubsetOTF/SC`，许可证 `NotoSansSC-OFL.txt` 同目录；
- `boot/image/image_config.json` 的 `directory_copies` 加一条 → `/System/fonts/`；
- `FormaTextSystem` 是**扫目录**注册的（`text.rs:126`），不需要改代码，也不必动
  `CJK_PATHS`——终端仍拿 Mono CJK 兜底，不会被比例字面破坏等宽；
- 登录页在根节点写 `.font_family("Noto Sans SC")`：拉丁与 CJK 都从这个字面出；
  镜像里没有这个文件时 cosmic 自己回退，不会出方框。

代价：多 8 MB 字体解析。`text.rs` 的冷启动记账会多一段 `[text] font ... parse=Nms`，
QEMU 软件 CPU 上首帧会更慢——这是拿首帧换字形，可接受，但别在 QEMU 里把
"登录页好久才出来"当成新 bug。

## 14. 实机验收（P0–P3 全链路）

### 14.1 怎么跑

```text
node boot\test\_greetrun.js            # 默认口令 root
node boot\test\_greetboot.js 8         # 只到登录页，落 _gserial.txt + 一帧
```

`_greetrun.js` 用 HID（GUI 目标里 seat 只认 USB 键盘流，串口是 tty 的输入源），
每步落一帧 PPM（`boot/test/_g1.._g9`），失败时把串口尾部打到 stdout。
**截图必须等文件大小稳定**：`screendump` 异步写盘，文件一出现就读会拿到"头里写
1920×1080、实际只有前几百行"的半张图，看着像"屏幕全黑"——第一轮就是被这个
假象误导了半小时。鼠标用 `input-send-event` 的**绝对坐标 0..32767**，不是像素：
`(px/1920*32767)`，按像素直接传只会把光标钉在左上角。

### 14.2 通过的链路（26.2s，含两次锁屏）

```text
[greetd] start → svc:ui connected → ticket cap=8 → locked → svc:greet published
[greetd] anchor window up → accounts: ["root","user1"] → login window up
  ← 回车（Picker）→ 密码页 → 输入 root → 回车
[greetd] sessiond pid=10 user=root uid=0
WORKBENCH READY（dockd + workbench，顶栏/图标/坞都正常）
  ← Alt+L
[greetd] hotkey alt+l -> lock → lock screen for root (fails=0) → lock window up
  ← 输入 root → 回车
[greetd] unlocked user=root（回到桌面，焦点交还）
  ← Alt+L → 点「切换账户」→ Tab → 回车
[greetd] switch-user confirmed (session logout)
[greetd] session ended, back to login（回账户页，无残影）
```

### 14.3 实机才暴露的六个缺陷（都已修）

| # | 现象 | 根因 | 改动 |
|---|---|---|---|
| 1 | 登录页"上屏成功"但整屏只剩桌面底色 | compd 的 `scene` 是**懒建**的（第一次合成才建）。开机后登录页是第一扇窗口，此时 `screen_size()` 返回 `(0,0)`，LOCK 窗被强制登记成 0×0：surface 有像素、窗口矩形是空，合成时整块被裁掉 | `compd/objects.rs`：LOCK 分支先 `ensure_scene()`；取不到尺寸就退回客户端请求的矩形，绝不用 0 覆盖 |
| 2 | 屏幕最底一条 28px 黑边 | `EV_CONFIGURE` 只有 panel/fullscreen 不扣标题栏，锁窗照扣：客户区 = 1080-28 | `objectui-forma/window.rs`：`FormaWindow` 增 `is_lock`，扣栏条件加 `is_lock` |
| 3 | 登录页画得出来，**回车/字母全无反应** | 平台分发广播事件（`object == 0`）时用的是 `find(|w| w.id == win_id \|\| object == 0)`——`object==0` 对**第一扇**窗口恒真，于是所有按键都进了 1×1 锚窗被丢掉。单窗口 app 永远发现不了；greetd 是第一个两扇窗的 UI 消费者 | `objectui-forma/platform.rs`：显式 id → 锁窗 → 活动窗 → 第一扇 |
| 4 | 按键到了窗口，`on_key` 一次都没进 | Picker 页没有任何输入框，`want_focus: false`，gpui 的键只投给**有焦点**的元素 | `greetd/ui.rs`：`blank()` 里 `want_focus: true` |
| 5 | 密码页回车无反应；字母打了不显示 | ① `TextInputState` 的 `enter` 单行分支只是"忽略"，不冒泡给宿主；② 可打印字符只认"无 `key_char`"那条老路，而 Forma 的 `deliver_keys` 给每个可打印字节都带 `key_char`，注释假设的 `replace_text_in_range` 路径要窗口挂着 `PlatformInputHandler`，我们没在 paint 里 `window.handle_input(...)`，`take_input_handler()` 恒为 `None` → 既不插入也不冒泡 | `objectui-kit/text_input.rs`：新增 `on_submit`（单行回车回调）；可打印字符两条来源都认，优先 `key_char` |
| 6 | 账户页→密码页后，卡片右边框留下一条 1px 亮线 | 只按增量脏区合成，换页后旧页元素不重画 | `greetd/ui.rs`：三处换页都 `FormaPlatform::request_full_repaint()` |

第 3、5 条是**平台级**缺陷，不是登录页的：任何"一个进程开多扇窗"或"输入框打进字"
的场景都会踩（files 的行内重命名、终端标签重命名同理）。

### 14.4 仍未闭合（与登录页无关，别记在这套流程账上）

1. **客户端半透明混合有通道错位**。同一颗 `解锁` 按钮：无遮罩时是绿的，
   盖上确认框的 `rgba(0,0,0,0.55)` 之后变**蓝**；整屏"渐变 + 压暗层"渲染出来
   是橄榄绿而不是 §6.4 的深蓝。纯色不透明面正常，一旦 alpha 混合就偏色 →
   指向光栅/合成器的 BGRA-RGBA 混用，属全局问题（阴影、半透明面板都会中）。
2. **guest 墙上时钟偶发跳变**：同一次运行里出现过 `3238年12月11日`（比正确年份
   多 1212 年）、分钟回退 5 分；桌面顶栏与登录页同时偏，且整轮 QEMU 里 guest
   时间约以 70× 速度跑。这不是 greetd 的格式化问题（同一函数在上一帧还是对的），
   要查时间源/RTC。
3. `bash` 侧 CJK IME 仍缺：输入框目前靠 `key_char` 直插，没接
   `window.handle_input(...)`，中文候选串 commit 还进不来。
4. 登录页仍未处理 §6.10 的完整动效细节（只做了入场/换页/抖动/淡出四段）。


