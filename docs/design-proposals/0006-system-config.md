# 设计提案 0006：可选的系统配置助手 `config`

状态：**定稿（2026-11-17，第三版）**。本文是实现与验收的基线；后续改动以修订记录追加，不另起平行文档。
定位：**可有可无的效率工具**，不是配置权威，不是启动依赖，不是升级门禁。
范围：系统变量、用户变量、网络、服务声明、文件系统选项的**查看、编辑、校验**。
不在本批：包管理、服务运行时启停、账号数据库、sudoers、GUI 设置面板。

---

## 0. 一句话

`config` 是一个**帮助性**的统一入口：它认识常见的配置文件，提供漂亮的菜单和一致的批处理命令，帮你少记路径和格式；但它不拥有 `/Config`，不阻止任何其它工具写入。它本身是 **fpm 管理的 system bundle**，被禁用、升级失败或二进制损坏时，系统照常启动和运行。

**一分钟回答"改了文件还能认出键吗"：**

| 用户动作 | `config` 的反应 |
|----------|------------------|
| 改一个已知键的值 | 认得，显示新值 |
| 在已知文件里加一个环境变量 | 认得（`env.*` 是开放命名空间），可编辑 |
| 在 `service.conf` 里加一个新服务 | 认得（服务名开放，字段固定），可编辑已知字段 |
| 在已知文件里加一个封闭域的键（如 `net.mtu`） | 显示为"未识别项"，只读、原样保留 |
| 新增一个未注册的文件 | 列为"外部文件"，只读、原样保留 |
| 删除一个键 | 显示"未设置 / 继承 / 默认"，不自动补 |
| 删除一个文件 | 显示"文件缺失"，不自动创建 |
| 给键改名 / 把键移到未注册文件 | **不自动猜**：旧键显示缺失，新键显示未识别，并提示"可能是重命名" |
| 改变文件格式 / 列顺序 | 无法安全解析的文件整体只读，不重写 |

核心承诺：**认识的继续认识，不认识的只读保留，任何情况都不崩、不猜、不静默覆盖。**

---

## 1. 定位：助手，不是权威

| 是 | 不是 |
|----|------|
| 已知键的浏览/编辑/校验工具 | `/Config` 的唯一写入者 |
| 对多写入者保持容忍的观察者 | 配置状态的权威来源 |
| 让常见配置更易用的快捷方式 | 启动、安装、升级的必要组件 |
| 发现"和上次看到的不一样"的提示器 | 自动修复、自动迁移、自动清理的执行者 |
| 用户变量的一站式编辑入口 | 用户 dotfile / shell 函数的完整管理器 |

因此：

- **`config` bundle 被禁用/损坏/升级失败时，init、sysmgr、login、netstack、fpm 全部不受影响。**
- "可选"指**运行期不被依赖**，不是"用户自行安装/卸载"：它随镜像/系统升级部署，由 fpm 管理版本与完整性。
- `config` 不参与 boot 门控，不写 `.bootready`，不要求 init 调用它。
- `config` 不定义"谁可以写 `/Config`"。fpm、shadow、系统升级、驱动安装脚本都可以写；`config` 只是其中一个**可选的**写入者。
- `config` 只编辑它**明确认识且当前消费者真正读取**的键；不认识的键和文件原样保留、只读展示。
- `config` 的校验失败只影响它自己的命令退出码，不影响系统启动。

### 1.1 能力矩阵

每个键在注册表里带三个元数据：

```rust
KeyDef {
    key: "net.gateway",
    file: "/Config/system/network.conf",
    consumer: "netstack",
    wired: false,          // 当前构建的 netstack 是否真的读它
    kind: EditableLine,    // EditableLine | ReadOnly | Opaque
}
```

- `wired: false` 的键在 menu 中显示为灰色并标注"当前构建未接线"，批处理拒绝写入。
- 这样 `config` 永远不会让用户改一个"写了也不生效"的值。
- 随着消费者（netstack/sysmgr）后续接入，只需把 `wired` 打开，不改 UI 和命令。

---

## 2. 现状：配置本来就是多方共写

| 写入者 | 写什么 | 说明 |
|--------|--------|------|
| 镜像构建 | `/Config/system/*` 初始文件、`/Config/fpm/*` 种子 | `image_config.json` 的 `fixed_files` |
| init | 只读 `environment.conf`，运行期写 `/State` | 不写 `/Config` |
| login | 设置会话环境（当前硬编码 PATH/TERM/TERMINFO） | 未来读用户变量文件 |
| sysmgr / devmgr | 只读 `service.conf` | 本身不写 |
| netstack | 启动读 `network.conf` 的 mode/address/gateway | 不写；DNS 仅保留声明 |
| **fpm** | `/Config/fpm/*`、安装/升级时按 `.desc` 写 `/Config/*`、`/Config/manifests/*` | **会新增 config 不认识的文件和键** |
| shadow / sudo | `/Config/accounts/*`、`sudoers`、`login.defs` | 各自有专用工具 |
| 系统升级 | A/B 槽位内的 `/Config` 快照、`os-release`、服务配置 | 可能改变文件格式 |
| 管理员/脚本 | 任何文件 | `editor`、`echo >`、部署脚本 |

所以问题不是"没人统一写"，而是"工具太多，用户记不住哪个文件、哪个格式、哪个进程读"。

`config` 解决的是**发现与易用性**：

- 一个地方看到系统变量、用户变量、网络、服务、文件系统选项；
- 一个命令做常见的增量修改；
- 编辑前告诉你"这个键当前有没有消费者"；
- 编辑后告诉你"哪些服务需要重载/重启"；
- 其它工具新增的键/文件，不丢、不报错、能看到。

它**不解决**也无法解决"多方写入的一致性"——那由各写入者自己负责。

---

## 3. 设计原则

1. **可选**：不进入启动链，不是任何文件的唯一读者/写者。
2. **共存**：不认识的文件不改；不认识的键原样保留；不认识的格式只读。
3. **保守**：只做行级最小修改；绝不整文件重写；绝不自动修复/迁移/删除。
4. **诚实**：消费者没接线的键标"不生效"；写入失败明确说"没写"；运行时未重载明确说"未生效"。
5. **可逆**：每次写入前留 `.bak`；`restore` 明确标注"只恢复 config 自己的备份，可能覆盖别人后来的修改"。
6. **可发现**：`list`/`check`/`diff` 能回答"有哪些配置、哪些不认识、哪些和上次不同"。
7. **好看**：80 列友好、对齐、颜色克制、键位一致、错误可操作。

---

## 4. 配置空间模型

### 4.1 三个作用域

| 作用域 | 文件 | 谁读 | 权限 |
|--------|------|------|------|
| **系统变量** | `/Config/system/environment.conf` | init（PID 1）、login | 0644，root 写 |
| **用户变量** | `/Home/<user>/.config/environment.conf` | login（认证后按用户读） | 0600，用户写；root 用 `sudo -u` 以该用户身份写 |
| **会话变量** | 进程环境（`export`/`unset`） | 当前 shell 及其子进程 | 不持久化，`config` 不写 |

优先级：**账号默认 < 系统变量 < 用户变量 < 会话变量**。

- 账号默认：`HOME`、`USER`、`LOGNAME`、`SHELL` 由 login 按 passwd 设置。
- 系统变量提供所有用户共享的默认值。
- 用户变量覆盖系统变量（逐键覆盖，不是整份替换）。
- 会话变量只影响当前 shell，`config` 只读展示（`config env.X --session`）。

### 4.2 用户变量文件

```text
/Home/<user>/.config/environment.conf
```

- 格式与系统变量完全一致：`KEY=VALUE`，`#` 注释。
- 首次写入时创建 `.config/`（0700）与文件（0600），属主为目标用户。
- login 在认证成功、设置 `HOME/USER/SHELL` 之后读取：
  - 文件必须属于目标 uid；
  - 不能 group/world writable；
  - 打开时拒绝符号链接（`O_NOFOLLOW`），避免指向系统文件；
  - 否则忽略并打印一条警告，不阻断登录；
  - 用户变量只用于该用户的会话环境，**绝不能用于 login 自己的特权路径查找**（例如登录后 exec shell 的绝对路径）。
- 变量名限制与系统变量一致：`[A-Z_][A-Z0-9_]*`，值不能含 NUL/换行。
- **不管理** shell 别名、函数、提示符；这些属于 sh 启动文件，另立提案。

### 4.3 作用域选择规则

| 运行身份 | `config env.X` 默认作用域 | 显式切系统 | 显式切用户 |
|----------|---------------------------|------------|------------|
| 普通用户 | 自己（user） | `--system`（需要 root，否则报错） | `--user`（显式写自己） |
| root | 系统（system） | `--system` | `--user`（root 自己的用户变量） |

- menu 顶部始终显示当前作用域：`系统` / `用户: user1`。
- **不提供跨用户写入**：要改其他用户的变量，用 `sudo -u <user> config ...`，让工具以目标用户身份运行；用户目录由 `getpwuid(geteuid())` 解析，不信任 `$HOME`。
- 这同时满足 fpm 权限模型：`config` bundle 只需要 `/Home/$SELF/.config`，不需要危险的 `fs:write:/Home`。
- `config check` 只检查系统配置 + 当前用户；没有 `--all-users`（那需要过宽的 `/Home` 权限）。
- 批处理输出和 `--json` 都带 `scope` 与 `user` 字段，避免脚本歧义。

### 4.4 已知键 vs 未识别项

| 类别 | 例子 | `config` 行为 |
|------|------|----------------|
| 已知且已接线 | `env.PATH`、`fs.case_sensitive` | 可读写 |
| 已知但未接线 | `net.dns`（当前构建没有 DNS 解析器） | 只读，标注"仅保留声明" |
| 已知文件中的未知键 | fpm 新写的 `net.mtu` | 只读展示，原样保留 |
| 未知文件 | `/Config/system/acme.conf` | 列出文件名/大小，不解析，不改 |
| 其它工具管理的文件 | `/Config/fpm/*`、`accounts/*`、`sudoers` | 只读摘要，提示用对应工具 |

`config check` 对"未识别"只给提示，**不报错**；只有已知键的格式错误才报错。

---

## 5. 架构

```text
┌─────────────────────────────────────────────────────────────┐
│ config（fpm system bundle 的命令入口）                       │
│   TUI：全屏（alternate screen），方向键 + Enter/→ + 鼠标 + 暂存   │
│        暂存后 Ctrl-S 保存 / Ctrl-Z 撤销；Ctrl-C 退出恢复终端      │
│   批处理：config <键> [值] / list / check / diff / apply      │
└──────────────────────────┬──────────────────────────────────┘
                           │
┌──────────────────────────▼──────────────────────────────────┐
│ libconfig                                                    │
│   KeyRegistry：已知键 → 文件/消费者/是否接线/校验/生效方式     │
│   TolerantReader：容错解析，未知行原样保留                    │
│   LineEditor：只改目标行，保留注释、空行、其它修改             │
│   Probe：文件/用户/消费者能力探测                             │
└──────────────────────────┬──────────────────────────────────┘
                           │ 只读写文件，不依赖任何守护进程
      ┌────────────┬───────┴────────┬────────────┬───────────┐
      ▼            ▼                ▼            ▼           ▼
  environment   service.conf     network.conf  filesystem  用户变量
   (init/login)  (sysmgr/devmgr)  (netstack)    (sh)        (login)
```

`libconfig` 只依赖 `core`/`alloc`，不引入 serde；menu 与批处理共用同一套读写和校验。

### 5.1 代码落点

```text
userspace/libs/libconfig/     新 crate：容错解析、键注册表、行级编辑、探测
userspace/tools/config/       新 binary：menu + 批处理
userspace/services/login/     增加读取用户变量文件（Phase 1）
userspace/services/netstack/  已读 network.conf（mode/address/gateway）
userspace/services/sysmgr/    已支持 enabled/order（开机跳过与稳定排序）
boot/image/mk_redoxfs_disk.js 生成 system:true bundle manifest 与 payload
boot/image/system.jsonl       config bundle 注册（`system: true`）
boot/test/cases/config.js     启动测试
```

**不需要**改 init、内核、磁盘布局。除 login（用户变量）外，`config` 的读写都可以独立落地。

### 5.2 作为 fpm 管理的 system bundle

`config` 不是裸 `/System/bin` 程序，而是一个 `system: true` 的 app bundle；入口目录 `/Apps/system/config` 加入 PATH，所以直接敲 `config` 即可：

```json
{
  "id": "com.forma.config",
  "type": "app",
  "system": true,
  "privileged": true,
  "entry": "/Apps/system/config/<version>/bin/config",
  "permissions": [
    "fs:read:/Config",
    "fs:write:/Config/system",
    "fs:read:/Home/$SELF/.config",
    "fs:write:/Home/$SELF/.config"
  ]
}
```

> 单命令 bundle 用 `entry`；若 fpm 要求 `system: true` 统一走 `commands`，则改为
> `"commands": { "config": { "entry": "...", "permissions": [...] } }`，语义与权限不变。

| 方面 | 行为 |
|------|------|
| 安装/升级 | 由镜像/`fpm system upgrade` 部署；用户不单独 `fpm install` |
| 版本 | 二进制、键注册表、UI 同属一个 bundle 版本；`config --version` 显示 bundle 版本 + schema 版本 |
| 命令入口 | `/Apps/system/config` 加入系统 PATH；直接敲 `config`。不需要 `fpm run config`，也不在 `/System/bin` 放 shim；registry command 映射作为第二入口 |
| 权限 | 用户态只写自己的 `~/.config`；系统变量需要 root + `fs:write:/Config/system` |
| 卸载 | `system: true` 不可 `fpm remove`；**允许 `fpm disable`**，命令随即不可执行，`fpm enable com.forma.config` 恢复 |
| 损坏/禁用 | 系统不依赖它；命令解析给出可读原因（禁用/损坏/需升级）；用 `fpm enable` / `fpm system upgrade` / 回滚修复，或直接用 `editor` 改文件 |
| 自更新 | 不做。版本永远由 fpm 管理，`config` 不碰自己的文件 |
| 自身设置 | UI 语言/颜色等偏好放 `/Home/<user>/.config/config/settings.conf`，不进系统域 |

```text
$ config --version
com.forma.config 1.2.0（system bundle，schema 3）
  entry        /Apps/system/config/1.2.0/bin/config
  state        enabled / active
  permissions  fs:read:/Config
               fs:write:/Config/system
               fs:read:/Home/$SELF/.config
               fs:write:/Home/$SELF/.config
```

权限设计的直接后果：

- **只读整个 `/Config`**：外部配置页能一次读全（fpm、账号、sudoers、os-release）；代价是 config bundle 能读 `shadow`。它是 `system: true` + `privileged: true` + 系统签名的受信任组件，且**写入权限只有 `/Config/system` 和 `$SELF/.config`**，接受这个权衡。
- 写入只有 `fs:write:/Config/system` 和 `$SELF/.config` 两处；`/Config/fpm`、账号、sudoers 都只读。
- 不授予 `fs:write:/Home`，因此**不支持跨用户写**；改其他用户用 `sudo -u <user> config ...`。
- `fs:write:/Config/system` 是受保护前缀，要求系统签名 + `privileged: true`；普通 app 拿不到。
- 即使 root 运行，内核的 bundle 策略仍然生效；`config` 自己也做 uid 检查，给出可读错误而不是裸 `EACCES`。

### 5.3 自身版本与文件 schema

**键注册表编译进 bundle**，不放在 `/Config`，也不从文件内容动态生成：

- 避免注册表被手工改坏或与二进制版本不一致；
- fpm 升级/回滚时，二进制、注册表、UI 同版本原子切换；
- 文件头只表达"这份文件由哪个 schema 写"，不是注册表来源。

文件头可以带 `# schema = N`（没有则视为 1）：

- `N <= 工具支持版本`：正常解析；旧文件里缺的新键使用默认/继承值。
- `N > 工具支持版本`：该文件**整体只读**，提示"文件由更新版本的 config/系统写入，请通过 `fpm system upgrade` 更新 config"。
- `config` **不做迁移**：它不是文件 owner，迁移由系统升级或文件 owner 负责。
- 工具升级后，注册表里删掉的键变成"未识别项"，新增的键变成"已识别"；旧文件不需要改。
- 工具回滚后，新键变成"未识别项"，仍然只读保留；不会破坏文件。

```text
$ sudo fpm system upgrade ./system-update.desc
...
更新 com.forma.config 1.1.0 → 1.2.0（schema 2 → 3）

$ config --version
com.forma.config 1.2.0（system bundle，schema 3）
```

回滚：

```text
$ sudo fpm system rollback
...
com.forma.config 回滚到 1.1.0（schema 2）
$ config check
提示：network.conf 含 schema 3 的键 net.mtu，当前工具不认识，只读保留。
```

这就是"受 fpm 管理"带来的关键能力：**schema 版本跟着 bundle 走，升级/回滚是显式、可审计的，工具不需要自己搞一套迁移机制。**

---

## 6. 键清单（第一批）

| 键 | 作用域 | 文件 | 消费者 | 当前状态 |
|----|--------|------|--------|----------|
| `env.<NAME>` | 系统/用户 | environment.conf | init/login | 可写 |
| `env.PATH` | 系统/用户 | environment.conf | login | 可写 |
| `env.TERM` / `TERMINFO` / `LS_COLORS` / `COLORTERM` / `RUST_BACKTRACE` | 系统/用户 | environment.conf | login/程序 | 可写 |
| `fs.case_sensitive` | 系统 | filesystem.conf | sh 补全 | 可写 |
| `net.mode/address/gateway` | 系统 | network.conf | netstack | 可写（下次启动生效） |
| `net.dns` | 系统 | network.conf | — | **未接线**（只读；仅保留声明） |
| `svc.<name>.path/restart/pipefrom/bindclass/args/uid/gid/after` | 系统 | service.conf | sysmgr/devmgr | 可写 |
| `svc.<name>.enabled` / `.order` | 系统 | service.conf | sysmgr | 可写（下次启动生效） |
| `feature.network/usb/login/tty` | 系统 | 虚拟视图（`svc.*.enabled` 派生） | — | 只读 |
| `ui.language/color/ascii` | 用户 | `~/.config/config/settings.conf` | config 自身 | 可写 |

键注册表是 `config` 的内部知识，不是系统契约；fpm/升级可以随时写新键，`config` 不认识就只读展示。

### 6.1 命名空间开放度

| 域 | 开放度 | 结果 |
|----|--------|------|
| `env.*` | **变量名开放** | 用户新增任意合法环境变量都能识别、可编辑 |
| `svc.<name>.*` | **服务名开放，字段固定** | 新增服务条目能识别；新增未知字段只读保留 |
| `net.*`、`fs.*` | **封闭** | 未注册的键只读，避免写"没人读"的配置 |
| 外部文件 | **不解析** | 只列文件名/大小，原样保留 |

"开放"不等于"随便写"：仍然做变量名/服务名/字段值校验，只是不需要预先登记每一个名字。

### 6.2 未接线键的交互

`net.mode/address/gateway` 已由 netstack 读取（Phase 3），可写；`net.dns`
当前没有解析器，保持只读：

```text
配置 › 网络
  ──────────────────────────────────────────────────────────────
   net.mode         static                              可写
   net.address      10.0.2.15/24                        可写
   net.gateway      10.0.2.2                            可写
   net.dns                                              只读
  ──────────────────────────────────────────────────────────────
  mode/address/gateway 写入后下次启动生效。
  DNS：当前构建没有 DNS 解析器；只保留声明。
  0  返回
```

批处理拒绝只读键：

```text
$ config net.dns 1.1.1.1
错误：net.dns 当前不可写。
原因：当前构建没有 DNS 解析器；该键只保留声明。
退出码 2
```

这比"写进去但没效果"诚实。

---

## 7. 交互设计

### 7.0 为什么这样设计

- **一眼看懂现在在哪**：顶部永远有面包屑（`配置 › 用户变量`）和上下文（`用户: user1` / `系统`）。
- **渐进披露**：主菜单只放 6 个域；值、默认值、来源、影响放进详情页，不把主屏塞满。
- **输入即校验**：非法值当场说明"错在哪、格式是什么、怎么改"，不等到退出才报错。
- **危险的默认是 No**：关闭关键服务、覆盖文件、root 改系统变量，默认都不执行；安全的操作才默认 Yes。
- **不制造惊喜**：未接线的键标灰并说明原因；写入失败明确说"未写入"；运行时没重载明确说"未生效"。
- **键盘和脚本同权**：所有菜单操作都有等价的批处理命令，方便记忆、脚本和测试。

### 7.1 视觉语言

- **默认是全屏 TUI**：进入 `\x1b[?1049h` alternate screen，隐藏光标；退出（`Ctrl-C`）时恢复原屏幕与 termios。`q` 不再退出，`Esc`/`←` 只返回上一层。
- 铺满屏幕是基础设施职责：`fb_info` 的 UCR 网格按 framebuffer 实际尺寸计算，不再固定 80×24；TUI 只按 winsize 排版，不自己画背景补洞。
- 顶部固定标题/面包屑，底部固定键位提示，中间列表可滚动；不做逐行滚屏输出。
- 每次重绘按行做差分：只重写内容变化的行，一次 `write` 输出；避免整屏闪烁和 UTF-8 多字节被拆包。
- **鼠标是 TUI 基础设施**：所有全屏 TUI 共用 `textkit`，进入 alternate screen 时自动开启 `?1003h`（含悬停移动）+ `?1006h` SGR 鼠标上报；单击行选中，再次点击/双击进入，滚轮滚动，点击底栏按钮等同对应按键。退出时自动关闭鼠标上报并恢复 termios。
- **暂存后统一保存**：详情页 `Enter`/`→` 只暂存，不立即写盘；暂存行**整行斜体**，**项名后加 `*`**（详情页标题同样加 `*`，并显示 `未保存 *` 行）；主菜单分类若有暂存，分类名后加 `*`、整行斜体，状态列显示 `N 项未保存`。底栏显示 `N 项未保存 · Ctrl-S 保存 · Ctrl-Z 撤销`。`Ctrl-S` 才落盘，`Ctrl-Z` 撤销全部暂存；有暂存时退出需二次确认。
- **标明配置文件**：每个列表项显示所属配置文件（文件名），详情页显示完整路径与行号。
- 列表页 `Enter`/`→` 进入详情；详情页 `Enter`/`→` 直接编辑当前值（不再有 `e` 键）；编辑后仍回到同一详情页，`Ctrl-S` 统一保存。
- 非 TTY 不启动 TUI，直接报错并提示批处理。

| 元素 | 规则 |
|------|------|
| 宽度 | 默认 80 列；`min(终端宽度, 100)`；< 72 列切单列 |
| 对齐 | 编号 2 列、标签 18 列、值自适应、状态右对齐；CJK 按显示宽度 |
| 颜色 | 标题粗体青；值白；默认值灰；暂存斜体；错误红；成功绿；只读灰 |
| 符号 | `●` 启用、`○` 停用、`*` 暂存、`!` 警告、`?` 未识别、`▸` 当前行（整行反显） |
| ASCII 回退 | `[on]` / `[off]` / `*` / `!` / `?` / `>`（`--ascii` 或检测失败时） |
| 分隔 | 只用水平细线 `─`，不用满屏边框，避免 CJK 宽度错位 |
| 留白 | 标题上下各一空行；分组之间一空行；不放装饰性图案 |
| 截断 | 超宽用 `…`；`Enter`/`→` 进入详情页看全文 |
| 动效 | 不做闪烁/滚屏动画；耗时操作显示步骤列表 |
| 颜色关闭 | `--no-color`、`NO_COLOR=1`、非 TTY 自动关闭 |
| 键盘 | 数字 + Enter 永远可用；`↑/↓`/`j`/`k` 移动；布尔项 `←/→` 选择，其余情况 `←` 返回、`→` 进入；TTY 不可用时退化为批处理 |

### 7.2 主菜单（root）

> **0009 修订（2026-11-28）**：取消“主菜单 → 分类页”两层，改为**顶部 7 个分组
> 页签 + 列表 + 字段详情**；`Tab` / `Shift-Tab` / `1`–`7` 切分组，`Enter` / `→`
> 进详情，`←` 返回，`Esc` 清过滤。下面的主菜单草图已不再实现，交互以
> `0009-textkit-interaction-redesign.md` §5.1 / §6.2 为准。

下面展示的是**全屏 TUI 的屏幕内容**（实际运行时占满终端）：

- 选中行**整行反显**，行首显示 `>`；方向键移动时反显跟着走。
- **只读**只在最上方显示，底栏不重复。
- 底栏只有一条，固定在最后一行；左侧键位、右侧上下文。
- 底栏配色 A：`#202840`，视觉 alpha 0.85。

```text
  FormaOS 配置   系统                                          只读
  ──────────────────────────────────────────────────────────────
   1  系统变量      PATH、TERM、TERMINFO…                      6 项
   2  用户变量      user1（3 项覆盖）                            —
>   3  网络          静态 10.0.2.15/24 · 网关 10.0.2.2          可写
   4  服务与功能    5 项 · 4 项开机启用                         可写
   5  文件系统      大小写敏感: 否                               —
   6  检查与变化    校验、未识别项、和默认值的差异               —
   7  外部配置      fpm / 账号 / 系统升级                        只读

  ↑↓ 移动   Enter/→ 进入   数字直选   / 查找   ? 帮助   Ctrl-C 退出     系统
```

底栏（只有这一条）：

```html
<div style="background:rgba(32,40,64,0.85);color:#f2f5fa;padding:6px 10px;font-family:monospace">
↑↓ 移动&nbsp;&nbsp; Enter/→ 进入&nbsp;&nbsp; 数字直选&nbsp;&nbsp; / 查找&nbsp;&nbsp; ? 帮助&nbsp;&nbsp; Ctrl-C 退出&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp; 系统
</div>
```

### 7.3 主菜单（普通用户，只读系统）

```text
  FormaOS 配置   用户: user1                                   只读
  ──────────────────────────────────────────────────────────────
   1  用户变量      3 项覆盖 · PATH、EDITOR、PAGER               —
   2  系统变量      PATH、TERM、TERMINFO…（只读）                6 项
   3  网络          静态 10.0.2.15/24（只读）                    只读
   4  服务与功能    5 项（只读）                                 只读
   5  文件系统      大小写敏感: 否（只读）                        —
   6  外部配置      fpm / 账号 / 系统升级                        只读
   7  检查与变化    校验、未识别项、和默认值的差异                —

  ↑↓ 移动   Enter/→ 进入   数字直选   / 查找   ? 帮助   Ctrl-C 退出   用户 · user1
```

只读项仍可进入查看，但编辑动作隐藏，底部提示：

```text
  修改系统配置需要 root：sudo config
```

### 7.4 用户变量

用户变量始终是**当前运行身份**的变量。root 要看自己的用户变量，用 `sudo config` 后选择"用户变量"或 `config --user`；要看 user1 的，用 `sudo -u user1 config`。工具不跨用户写文件。

```text
 配置 › 用户变量                                  用户: user1
 ──────────────────────────────────────────────────────────────
   1  PATH       /Home/user1/bin:/Apps/system/coreutils:…   覆盖系统
   2  EDITOR     /System/bin/editor                        用户
   3  PAGER      （未设置）                                 继承系统
   4  添加变量
   5  删除变量
   0  返回
 ──────────────────────────────────────────────────────────────
  Enter 编辑   ←/Esc 返回   Ctrl-C 退出
```

编辑：

```text
选择> 1
  PATH
  ──────────────────────────────────────────────────────────────
  当前值    /Home/user1/bin:/Apps/system/coreutils:…
  系统值    /Apps/system/coreutils:/System/bin
  说明      冒号分隔；目录不存在只警告，不阻止保存
  ──────────────────────────────────────────────────────────────
  新值（Enter 保持，输入 - 清除用户覆盖）: /Home/user1/bin:/System/bin

  * 已暂存：用户 PATH 已修改（将覆盖系统 PATH）
```

详情页：

```text
 配置 › 用户变量 › PATH
 作用域    用户（user1）
 文件      /Home/user1/.config/environment.conf
 用户值    /Home/user1/bin:/System/bin
 系统值    /Apps/system/coreutils:/System/bin
 生效值    /Home/user1/bin:/System/bin
 影响      新的登录会话；当前 shell 不变
  ──────────────────────────────────────────────────────────────
 Enter 编辑 · ←/Esc 返回 · Ctrl-C 退出
```

添加与删除：

```text
选择> 4
  变量名: EDITOR
  值: /System/bin/editor
  * 已添加：env.EDITOR = /System/bin/editor

选择> 5
  删除哪个？编号或名称: 3
  PAGER 在用户域未设置（继承系统）。没有可删除的条目。
  [返回]
```

### 7.5 系统变量

```text
 配置 › 系统变量                                  作用域: 系统
 ──────────────────────────────────────────────────────────────
   1  PATH       /Apps/system/tests:/Apps/system/coreutils:…
   2  TERM       xterm-256color
   3  TERMINFO   /System/share/terminfo
   4  LS_COLORS  di=1;34:ln=1;36:so=1;35:…
   5  COLORTERM  truecolor
   6  RUST_BACKTRACE  1
   0  返回
```

编辑系统 PATH 时给出影响提示：

```text
选择> 1
  PATH（系统）
  影响：所有用户的默认 PATH；用户变量里的 PATH 会覆盖它。
  新值: /Apps/system/coreutils:/System/bin
  * 已暂存：系统 PATH 已修改
```

### 7.6 网络（Phase 3 已接线）

```text
 配置 › 网络
 ──────────────────────────────────────────────────────────────
   net.mode         static                              可写
   net.address      10.0.2.15/24                        可写
   net.gateway      10.0.2.2                            可写
   net.dns                                              只读
   0  返回
 ──────────────────────────────────────────────────────────────
  Enter 编辑；mode/address/gateway 在 netstack 下次启动时生效。
  DNS 当前没有解析器，只保留声明。
```

编辑示例：

```text
Enter → 2
  网关
  当前值  10.0.2.2
  说明    必须与 IPv4 地址同子网
  新值: 10.0.2.1
  确认写入 net.gateway = 10.0.2.1 ?   [ Yes ] [ No ]
  已写入 net.gateway = 10.0.2.1（下次启动生效）
```

### 7.7 服务与功能

```text
 配置 › 服务与功能
 ──────────────────────────────────────────────────────────────
   1  devmgr     开机启用 · 失败重启              关键
   2  usbdrv     开机启用 · 失败重启
   3  netstack   开机启用 · 失败重启 · 设备类 network
   4  tty        开机启用 · 失败重启
   5  login      开机启用 · 失败重启 · 等待 /State/.bootready
   0  返回
 ──────────────────────────────────────────────────────────────
  Enter/→ 详情   ←/Esc 返回   Ctrl-C 退出
```

Phase 4 起 sysmgr 读取 `enabled`/`order`；页面按字段展示，可直接编辑：

```text
  svc.login.enabled    true                              可写
  svc.login.order                                        可写
  svc.netstack.enabled true                              可写
```

停用关键服务（`devmgr`/`console`/`tty`/`login`）需要二次确认；批处理
要求 `--force`。声明修改在 sysmgr 下次启动时生效。

### 7.8 外部配置（只读）

```text
 配置 › 外部配置                                  只读，不由 config 管理
 ──────────────────────────────────────────────────────────────
   fpm 源           2 个（local-packages, forma-official）
   系统槽位         A（active）
   信任根           epoch 1 · 2 个 key
   账号             2 个用户（root, user1）
   sudoers          2 条规则
   未识别文件       1 个：/Config/system/acme.conf
 ──────────────────────────────────────────────────────────────
   用对应工具修改：fpm / passwd / visudo / 系统升级。
   未识别文件原样保留，config 不会改写。
   0  返回
```

### 7.9 检查与变化

```text
 配置 › 检查与变化
 ──────────────────────────────────────────────────────────────
   已知文件
     environment.conf    OK
     service.conf        OK
     network.conf        2 项未识别（原样保留）
     filesystem.conf     OK
   用户变量
     user1               OK
   外部文件（未校验，不影响）
     /Config/system/acme.conf   1.2 KiB
   自上次 config 写入后的变化
     net.gateway  10.0.2.2 → 10.0.3.1（来源未知）
  ──────────────────────────────────────────────────────────────
   结果：0 错误，2 提示。
   Enter 查看详情   b 返回
```

文件 schema 高于当前工具时：

```text
   已知文件
     network.conf        schema 4 > 工具支持 3 → 整体只读
   结果：1 个文件需要更新 config。
   处理：通过 fpm system upgrade 升级 com.forma.config；当前版本不会改写该文件。
```

有已知键错误时：

```text
   已知文件
     service.conf        1 个错误
      第 3 行：字段不足（需要 name path restart）
      原文：netstack  /System/bin/netstack
      → 修正该行，或 config restore --backup service.conf
```

### 7.10 退出与应用

> **0009 修订（2026-11-28）**：退出统一为 `Ctrl-C`；有暂存时弹确认框，默认
> 焦点在“取消”，按钮文字为「放弃并退出 / 取消」。不再有 `[y]/[d]/[n]/[c]`
> 四选一。保存用 `Ctrl-S`，撤销用 `Ctrl-Z`（默认取消），没有单独的“应用”步骤。

```text
选择> 0

  以下修改尚未写入：
    /Home/user1/.config/environment.conf
      env.PATH     已修改
    /Config/system/service.conf
      svc.usbdrv.restart   true → false

  应用后的动作：
    重载 sysmgr 服务表（如果当前构建支持）
    重启 usbdrv（如果当前构建支持）

  [y] 应用   [d] 查看差异   [n] 放弃   [c] 返回继续编辑
  > d

  --- /Home/user1/.config/environment.conf ---
  - PATH=/Home/user1/bin:/Apps/system/coreutils:…
  + PATH=/Home/user1/bin:/System/bin

  --- /Config/system/service.conf ---
  - usbdrv  /System/drivers/user/usbdrv  true
  + usbdrv  /System/drivers/user/usbdrv  false

  [y] 应用   [d] 查看差异   [n] 放弃   [c] 返回继续编辑
  > y

  写入 /Home/user1/.config/environment.conf   ✓
  写入 /Config/system/service.conf           ✓
  运行时动作                                 —（当前构建未接线）
  完成：2 个文件。
  提示：用户变量对新登录会话生效；服务声明的运行时重载需 sysmgr 支持。
```

### 7.11 搜索

```text
  / 搜索: gate

  匹配 3 项
   网络 › 网关             10.0.2.2
   检查与变化 › net.gateway  和上次不同
   ...

  Enter 打开第一个匹配   Esc 取消
```

### 7.12 菜单帮助

> **0009 修订**：帮助键为 `?`；`editor` 不设帮助快捷键（`Ctrl-H` 收不到）。

```text
 帮助
 ──────────────────────────────────────────────────────────────
  ↑/↓ j/k       移动             数字 + Enter  选择
  Enter / →     进入/编辑        ← / Esc       返回
  /             搜索             ?             帮助
  Ctrl-S        保存暂存         Ctrl-Z        撤销暂存
  Ctrl-C        退出
 ──────────────────────────────────────────────────────────────
  Enter 返回
```

### 7.13 批处理

查询：

```text
$ config env.PATH
env.PATH
  作用域   用户 user1
  用户值   /Home/user1/bin:/System/bin
  系统值   /Apps/system/coreutils:/System/bin
  生效值   /Home/user1/bin:/System/bin
  文件     /Home/user1/.config/environment.conf
  影响     新的登录会话
```

```text
$ config net
net.mode      = （当前硬编码）           只读
net.address   = 10.0.2.15/24（硬编码）   只读
net.gateway   = 10.0.2.2（硬编码）       只读
net.dns       = （未设置）               只读
```

当前会话只读视图（不持久化、不修改）：

```text
$ config env.PATH --session
env.PATH
  会话值   /Home/user1/bin:/System/bin
  来源     当前进程环境（只读）
  说明     用于排查"配置改了但当前 shell 没生效"
```

写入：

```text
$ config env.EDITOR /System/bin/editor
已写入 /Home/user1/.config/environment.conf: env.EDITOR 已设置
提示：对新的登录会话生效。

$ sudo config env.PATH "/Apps/system/coreutils:/System/bin"
已写入 /Config/system/environment.conf: env.PATH 已设置
影响：所有用户的默认 PATH；用户变量可覆盖。

$ sudo -u user1 config env.PAGER /System/bin/more
已写入 /Home/user1/.config/environment.conf（属主 user1:user1）
```

作用域错误：

```text
$ config --system env.PATH /x
错误：修改系统变量需要 root（当前 uid=1000）。
处理：sudo config --system env.PATH /x
      不加 --system 时默认修改你自己的用户变量。
退出码 3
```

未接线键：

```text
$ config net.gateway 10.0.2.1
错误：net.gateway 当前不可写。
原因：netstack 尚未读取 network.conf（当前构建未接线）。
处理：等待 netstack 接入，或通过系统升级更新。
退出码 2
```

未识别键（只读）：

```text
$ config net.mtu
net.mtu = 1500
  文件   /Config/system/network.conf
  状态   未识别项（当前 config 不认识，原样保留）
  提示   如果这是新组件写入的，请使用该组件的工具修改。
```

未知键（完全不存在）：

```text
$ config net.gatway
错误：未知配置项 'net.gatway'。
最接近的项：net.gateway
提示：config list net 查看网络相关项。
退出码 2
```

### 7.14 帮助与全局选项

```text
$ config help
用法
  config                          进入菜单（需要 TTY）
  config <键>                     查看；键前缀可查看一组
  config <键> <值>                写入（用户变量默认当前用户）
  config list [前缀] [--json]     列出已知项、未识别项、外部文件
  config check                    校验已知键；未识别项只提示
  config diff                     和 config 上次写入后的内容比较
  config apply                    只做运行时重载提示/尝试，不写文件
  config restore --backup <文件>  用 config 自己的 .bak 恢复
  config components               按组件查看服务声明与归属
  config menu                     显式进入菜单
  config --version                显示 bundle 版本、schema 版本、权限摘要
  config help                     本帮助

常用键
  env.PATH  env.TERM  env.EDITOR  env.PAGER
  fs.case_sensitive
  net.mode  net.address  net.gateway  net.dns
  svc.<名>.path  svc.<名>.restart  svc.<名>.args
  feature.network  feature.usb  feature.login  feature.tty

作用域
  --system            系统变量（需要 root）
  --user              写当前身份的用户变量（root 用 --user 写 root 自己的）
                      改其他用户：sudo -u <user> config ...
  --session           只读查看当前进程环境
  （都不给：root = 系统；普通用户 = 自己）

输出与安全
  --json              机器可读
  --dry-run           只显示计划
  --no-apply          只写文件，不尝试重载
  -y, --yes           接受危险操作（非交互环境必需）
  --force             覆盖同键的外部修改
  --no-color          关闭颜色
  --ascii             ASCII 符号
```

### 7.15 错误呈现

统一四段式，避免"只报错不给办法"：

```text
错误  service.conf:3 无法解析
原因  字段不足：至少需要 name、path、restart
处理  修正该行，或运行 config restore --backup service.conf
位置  /Config/system/service.conf:3
```

```text
错误  写入失败
原因  ENOSPC：设备没有空间
处理  清理 /State 或扩容后重试；未修改任何文件。
退出码 1
```

### 7.16 可访问性与国际化

- `--ascii` 强制 ASCII 符号；`NO_COLOR=1` 关闭颜色；非 TTY 自动纯文本。
- 中文标签按显示宽度对齐；窄终端自动转单列；不依赖 Nerd Font。
- 文案默认中文；`LC_ALL=C`（或 `LANG=C`）时自动切英文；词条集中在同一张表里维护。
- 所有交互都有非交互等价命令，便于脚本与测试。

### 7.17 退出码

| 码 | 含义 |
|----|------|
| 0 | 成功（`check` 只有提示、没有已知键错误时也算 0） |
| 1 | 通用错误（写盘失败、冲突未覆盖） |
| 2 | 用法错误、未知键、未接线键不可写 |
| 3 | 权限不足、已知键校验失败 |
| 7 | 用户取消 |
| 8 | 运行时重载失败（文件已写） |

---

## 8. 与 fpm 的关系

### 8.1 结论

**没有必要绑在一起。** `fpm` 继续做它的包管理并写 `/Config`；`config` 只是一个可选的查看/编辑助手。

| 维度 | 做法 |
|------|------|
| 写入 | 没有共享写入路径。fpm 写它的，config 写它认识的行。 |
| 读取 | config 只读展示 fpm 的权威状态（安装包、源、信任、槽位）；读不到就显示"不可用"，不影响 config 其它功能。 |
| 解析 | 可选共享 `libconfig` 的容错解析器；不强制 fpm 依赖。 |
| 审计 | 可选：config 的写入记到自己的日志；是否并入 fpm 审计链由后续决定，不作为前置条件。 |
| 状态 | config 不保存"已安装/已启用"的副本；一切以文件和 registry 为准。 |

### 8.2 为什么不做成 fpm 子命令

- **可选性**：fpm 坏了也要能改用户变量；config 坏了不能影响装包。
- **故障域**：fpm 依赖 registry/trust；config 只依赖文件系统。
- **权限**：fpm 需要写 `/Apps`、`/Runtimes`、`/Config/fpm`、bootloader；config 只需要用户自己的文件或 root 下的 `/Config/system`。
- **体积/依赖**：fpm 带 serde/tar/Ed25519；config 要小而快。
- **UX**：config 的菜单和 fpm 的事务输出是两种交互，硬合并会互相迁就。

### 8.3 为什么也不完全隔离

- 外部配置页要读 fpm 的状态，否则"一站式查看"是假的。
- `libconfig` 的容错解析器如果 fpm 愿意复用，可以减少"fpm 写出的格式 config 读不懂"的摩擦；但这是优化，不是依赖。
- 两者都不拥有 `/Config`，所以不需要"谁先谁后"的协调。

### 8.4 安装/卸载时的共存

```text
$ sudo fpm install ./acme-1.0.fap
...
已安装 acme 1.0.0
新增 /Config/system/acme.conf（由 acme 使用）
系统配置未经过 config，也不需要 config 参与。

$ config check
已知文件        OK
外部文件（未校验，不影响）
  /Config/system/acme.conf   1.2 KiB
结果：0 错误，1 提示。

$ config list
...
外部配置（只读）
  /Config/system/acme.conf   未识别格式，原样保留
```

| 场景 | fpm/升级的行为 | config 的行为 |
|------|----------------|---------------|
| 新增配置文件 | 写 `/Config/system/acme.conf` | 列为"外部文件"，不解析、不改 |
| 新增已知文件中的键 | 例如 `net.mtu = 1500` | 列为"未识别项"，只读展示、原样保留 |
| 新增服务条目 | 写 `service.conf` 一行 | 正常解析并展示；字段不认识则整行只读 |
| 删除组件 | 可能留下旧服务条目 | 提示"提供者可能已不在"，不自动清理 |
| 改变文件格式 | 新版本写入新列/JSON | 无法安全行编辑时拒绝修改，指向对应工具 |
| 升级写入坏值 | 由升级流程自己负责校验 | 事后 `check` 报告；不阻断启动 |

- **没有 reconcile、没有 pending、没有迁移门禁。**
- 升级写入的格式正确性由升级工具负责；`config` 不声称能替代它的校验。

---

## 9. 识别、增删与手工编辑

### 9.1 "识别"的严格定义

一个键被 `config` 识别，必须同时满足：

1. **文件匹配注册源**：路径在 `libconfig` 的 source 列表里（精确路径或注册过的 glob）。
2. **格式可解析**：文件语法与注册的格式版本一致，结构没有歧义。
3. **键可解析**：
   - 命中静态注册表；或
   - 命中开放命名空间规则（`env.<任意合法名>`、`svc.<任意服务名>.<固定字段>`）。

三者缺一，就不会被当作"可编辑的已知键"。这是刻意的：**不知道语义就不改**。

### 9.2 五种识别结果

| 结果 | 触发条件 | 显示 | 可编辑 | 写回 |
|------|----------|------|--------|------|
| 已识别·静态 | 文件+格式+静态键都匹配 | 正常值 | 是 | 行级替换 |
| 已识别·动态 | 开放命名空间（新环境变量、新服务名） | 正常值 | 是 | 行级替换/追加 |
| 未识别项 | 文件认识，但键不属于该域（如 `net.mtu`） | 值 + `?` | 否 | 原样保留 |
| 未识别文件/格式 | 文件不在注册源，或结构无法安全解析 | 文件名/大小/错误行 | 否 | 不碰 |
| 缺失 | 键曾经存在但现在找不到 | `（未设置/继承/默认）` | 视开放度 | 开放域可追加，封闭域报错 |

### 9.3 识别算法

```text
for source in registry.sources:                 # 精确路径 + 注册 glob
    if not exists: mark absent; continue
    doc = parse(source)                         # 返回 entries + structural errors
    if doc.structural_error: mark read_only; continue
    for entry in doc.entries:
        if matches_static(entry.key) or matches_open_rule(entry.key):
            collect(key, entry)
        else:
            collect_unknown(entry)

resolve(key):
    occ = occurrences(key)
    0 -> inherited/default/missing
    1 -> value + source(line)
    >1 -> conflict（只读，列出所有出现位置）
```

编辑时**重新按名字解析**，绝不缓存行号：

```text
edit(key, new_value):
    loc = resolve_for_write(key)
    0 -> 开放域：追加新行；封闭域：错误 "键已不存在"
    1 -> 校验该行语法；只替换这一行
    >1 -> 拒绝；先让用户解决重复定义
```

推论：

- 行号变化、插入删除其它行、调整顺序，都不影响识别。
- 键在**已注册的多个源**之间移动（例如以后支持 `environment.d/*.conf`），仍能识别。
- 键移动到**未注册文件**：旧位置变成"缺失"，新位置变成"未识别文件/项"，不会自动关联。
- 文件重命名到未注册路径：同上；不会靠 inode 或内容哈希去猜"这是同一个文件"。

### 9.4 增删改矩阵

| 用户的动作 | 识别结果 | 可编辑 |
|------------|----------|--------|
| 改已知键的值 | 同一键，新值 | 是 |
| 在 `environment.conf` 加 `MY_VAR=1` | `env.MY_VAR`，动态识别 | 是 |
| 在 `service.conf` 加一个新服务行 | `svc.<name>.*`，动态识别 | 已知字段可编辑 |
| 在服务行末尾加未知关键字 | 该关键字显示为未识别字段 | 否，保留 |
| 给服务行加一列/改列顺序 | 结构错误，整个文件只读 | 否 |
| 加 `net.mtu`（封闭域） | 未识别项 | 否 |
| 加未知文件 `/Config/system/acme.conf` | 外部文件 | 否 |
| 删除一个环境变量 | 用户域：回落到系统值；系统域：缺失 | 开放域可重新添加 |
| 删除一个服务行 | 该服务从列表消失 | 可重新添加 |
| 删除一个文件 | 该文件的键全部"缺失" | 不自动重建 |
| 给键改名 | 旧键缺失 + 新键未识别；提示"可能是重命名" | 不自动映射 |
| 把文件改名到未注册路径 | 旧文件缺失 + 新文件外部 | 不自动关联 |
| 调整行顺序/加注释 | 无影响 | 是 |
| 改成 JSON/新格式 | 结构错误，文件只读 | 否 |
| 文件 `schema` 高于当前工具 | 文件只读，提示升级 `com.forma.config` | 否 |
| 文件 `schema` 低于当前工具 | 按已知语法解析；新键用默认/继承 | 是 |
| 同一环境变量写两行 | 最后一行生效 + 警告 | 拒绝编辑，先消除重复 |
| 同一服务名写两行 | 冲突错误 | 拒绝编辑 |
| 值超长（超过消费者缓冲） | 显示警告 | 可写，但提示消费者可能截断 |

### 9.5 重复键与格式语法

| 文件 | 语法 | 注释 | 重复 | 消费者限制 |
|------|------|------|------|------------|
| `environment.conf` / 用户变量 | 第一个 `=` 分隔；不做引号/转义 | 仅行首 `#` | 最后一条生效 + 警告；编辑时拒绝 | key 64 / value 255（init 缓冲） |
| `service.conf` | 空白分隔的位置字段 + 尾缀关键字 | 行内 `#` 起注释 | 服务名重复 = 错误 | name 31 / path 128 / args 64 / after 64 / 最多 16 项 |
| `network.conf` | `key = value` | 仅行首 `#` | 重复 = 错误 | 由 netstack 接入时定义 |
| `filesystem.conf` | `key = value` | 仅行首 `#` | 重复 = 错误 | bool |

- 接受 CRLF 与 LF；写回时保留原文件风格。
- 值不做引号/转义：`PATH=/a:/b` 就是字面值；环境变量允许空格，服务字段不允许空格。
- 结构错误（字段不足、列顺序变化）→ 整个文件只读；单值错误 → 该键报错，其它键仍可用。
- 未知尾缀关键字/未知键 → 原样保留，不参与写回。
- 不做"自动纠错"；`config` 只报告。

### 9.6 重命名、移动与新增文件

- **不猜语义**：无法知道 `net.gw` 是不是 `net.gateway` 的新名字；猜测并写回可能把配置写坏。
- 提供线索而不自动操作：

```text
$ config check
提示  可能的重命名：
      net.gateway 已缺失；同时出现未识别项 net.gw = 10.0.2.2
      如果确认是重命名，请用对应工具修改；config 不会自动合并。
```

- **支持的新增文件方式**：只有注册过的 pattern 才算。例如未来若定义
  `environment.d/*.conf` 为注册源，放进去的新文件会被识别；否则一律按外部文件处理。
- 不扫描 `*.conf` 然后"猜格式"：那等于给任意文件做文本编辑，风险大于收益。
- 用户想编辑外部文件：用 `editor`，或推动该文件的 owner 把它纳入注册源。

### 9.7 菜单运行期刷新

- 每次进入页面重新扫描（文件只有几 KB，成本可忽略），不依赖启动时的缓存。
- 暂存项保存的是 `KeyId + 基准值 + 基准哈希`，不保存行号。
- 应用前重新解析；若某个暂存键的源行消失/变成未识别/出现重复：
  - 该键标记为 stale；
  - 整批不写，列出 stale 键和原因；
  - 用户可选择"丢弃该项/重新加载/取消"。
- 文件在菜单外被改：页面顶部出现一次性提示，不阻塞操作。

### 9.8 识别报告

```text
$ config check
识别结果
  已识别           18 项（静态 12，动态 6）
  未识别项          2 项（只读）
    network.conf:5   net.mtu = 1500
    service.conf:4   monitor.priority = 10
  未识别文件        1 个
    /Config/system/acme.conf   1.2 KiB
  缺失              1 项
    svc.monitor.path（服务行存在，但路径不存在）
  重复/冲突         0 项

结果：0 错误，4 提示。
```

### 9.9 config 如何写

1. 读取目标文件，记录内容哈希。
2. 定位目标键所在行；找不到则追加到末尾（带 `# added by config` 注释）。
3. 只替换该行；其它行、注释、空行、未识别项原样保留。
4. 写 `file.tmp` → fsync → `file.bak` → rename。
5. 再读一次校验；失败则用 `.bak` 回滚本次写入。
6. `.bak` 与目标文件保持原属主/模式；工具以谁的身份运行，文件就归谁，**从不改属主**（跨用户用 `sudo -u`）。

绝不整文件重写。若文件结构超出 `LineEditor` 能安全处理的范围（例如新增了列、改成 JSON），拒绝编辑：

```text
错误  该文件的格式已变化，config 无法安全地做行级修改。
原因  service.conf 第 1 行不是预期的表头/字段数。
处理  使用当前系统提供的工具修改；config 不会重写整个文件。
```

### 9.10 并发修改

只防止"覆盖同一个键"：

```text
$ config env.EDITOR /System/bin/editor
错误  env.EDITOR 在读取后被其他写入者修改（当前 /System/bin/vi）。
处理  重新执行；确认覆盖用 --force。
退出码 1
```

- 如果外部改的是**别的键**：在新内容上重放本次修改，保留外部修改。
- menu 的暂存按整体处理：任一目标键冲突则整批不写，列出冲突键。
- 不是"config 拥有这个键"，只是"不礼貌地覆盖别人刚写的东西"。

### 9.11 手工编辑后的流程

```text
编辑文件 → config check → config diff →（需要时）config apply
```

```text
$ sudo edit /Config/system/network.conf
$ config diff
自上次 config 写入后的变化：
  net.gateway   10.0.2.2 → 10.0.3.1   （来源未知：手工或其它工具）
  新增 net.mtu = 1500                 （未识别项，保留）
```

- `diff` 只是"和 config 上次看到的不一样"，不是"错了"。
- 重启后快照失效：`diff` 显示"本次启动没有 config 写入记录"，不假装知道谁改的。
- `config check` 只校验已知键；未识别项原样列出。

### 9.12 坏文件与缺失文件

```text
$ config check
已知文件
  service.conf   1 个错误
    第 3 行：字段不足（需要 name path restart）
    原文：netstack  /System/bin/netstack
```

- **不自动修复**；`config` 不是守护进程，不能在启动时兜底。
- 消费者自己负责容错（sysmgr 当前会跳过无法解析的行）；config 只报告。
- `config restore --backup service.conf` 可从 config 自己的 `.bak` 恢复，但提示：

```text
$ config restore --backup service.conf
将用 config 上次写入前的备份覆盖当前文件。
警告：这会覆盖其它工具或手工在该文件中的后续修改。
  [y/N]
```

- 文件缺失：`config list` 显示"文件不存在，以下为默认/继承值"；`config check` 提示；不自动创建。

### 9.13 快照与隐私

- `/State/config/last-seen/` 只存 config 自己写入/应用后的文件哈希与副本，用于 `diff`。
- 不记录谁改的；不把手工编辑当错误；不把快照当权威。
- 快照损坏/丢失：`diff` 退化为"无记录"，不影响任何功能。

---

## 10. 生效与重载

| 域 | 写入后 | config 的动作 | 当前构建 |
|----|--------|----------------|----------|
| 用户变量 | 新登录读取 | 无 | 已生效 |
| 系统变量 | 新登录读取；PID 1 环境下次启动 | 无 | 已生效 |
| `fs.case_sensitive` | 下次补全 | 无 | 已生效 |
| `svc.*` 已有字段 | sysmgr 启动时读取 | 提示"下次启动生效" | 已生效 |
| `svc.enabled/order` | sysmgr 启动时跳过/排序 | 提示"下次启动生效" | 已生效 |
| `net.mode/address/gateway` | netstack 启动时读取 | 提示"下次启动生效" | 已生效 |
| `net.dns` | 无消费者 | 只读 | 未接线 |
| `ui.*` | config 下次运行 | 提示"下次运行 config 生效" | 已生效 |

`config apply` 不写文件、不发信号；只打印上表的生效时机。sysmgr/netstack
没有重载协议，重启服务由管理员显式执行。

UI 偏好写在 `/Home/<user>/.config/config/settings.conf`：

```text
language = auto|zh|en    # auto 跟随 LC_ALL/LANG
color    = auto|true|false
ascii    = true|false
```

`LC_ALL=C` / `LANG=C` 自动切英文；`ui.language` 显式设置优先。英文词条
集中在 `userspace/tools/config/src/i18n.rs`。

`feature.network/usb/login/tty` 是 `svc.<name>.enabled` 的只读派生视图，
写入会被拒绝并提示编辑对应的 `svc.*.enabled`。

原则：

- **不假装立即生效**。菜单和批处理都明确写"新登录生效"或"下次启动生效"。
- 不要求增加 SIGHUP 才能上线 `config`；重载是消费者的事，`config` 只是提示。
- 若未来 sysmgr/netstack 支持重载，`config apply` 可以发信号；失败只提示，不影响已写入的文件。

---

## 11. 分阶段实施

### Phase 0：只读助手（零风险）

- `libconfig`：容错解析 environment/service/network/filesystem + 用户变量文件。
- `config list/get/check/diff/help`；`config components` 简版。
- TUI 主菜单与只读页（alternate screen、方向键/数字、退出恢复终端）；未接线键标灰。
- 生成 `com.forma.config` 的 `system: true` bundle manifest 与 payload，声明 §5.2 的权限；fpm command 解析直接暴露 `config`（无 shim）；文件头支持 `# schema = N`；允许 `fpm disable`。
- 验收：`fpm disable com.forma.config` 后 `config` 不可执行且给出恢复提示；系统行为不变；`config check` 对 fpm 新增的未知文件只提示不报错。

### Phase 1：用户变量写入

- login 增加读取 `/Home/<user>/.config/environment.conf`（属主/权限校验）。
- `config env.X` 默认为当前用户写；`--user` 写自己，`--system` 需要 root。
- 用户目录由 `getpwuid(geteuid())` 解析；改其他用户用 `sudo -u <user> config`。
- 行级写入、`.bak`、冲突检测、`restore`；bundle 权限只需 `/Home/$SELF/.config`。
- 验收：普通用户可改自己的 `EDITOR`；不能改系统变量；新登录生效。

### Phase 2：系统变量与文件系统

- `config` 写 `environment.conf` / `filesystem.conf`；menu 完整交互与视觉打磨。
- 验收：`sudo config env.PATH ...` 影响新登录；用户覆盖优先。

### Phase 3：网络接入（已完成）

- netstack 通过共享 `libconfig::read_network_config()` 读取 `network.conf`。
- `network.conf` 另有一个设备侧键 `iommu`（`auto|identity|iova`，默认
  `auto`）：`auto` 跟随设备是否提供 `VIRTIO_F_ACCESS_PLATFORM`，`identity`
  强制物理地址 DMA，`iova` 强制独立 IOVA（设备不支持时驱动**拒绝绑定**，
  不静默回落）。由 `netdrv` 读取，`libconfig::validate_net_value` 校验。
- `net.mode/address/gateway` 可写；`net.dns` 因没有解析器保持只读。
- 验收：静态地址/网关改动在 netstack 下次启动生效；缺文件/坏值回落旧默认。

### Phase 4：服务声明（已完成）

- sysmgr 解析 `enabled`/`order`：跳过停用服务，按 `order` 稳定排序。
- `config` 服务页按字段可编辑；关键服务停用需二次确认（批处理要求 `--force`）。
- `sysmgr services` 打印解析后的 `enabled/order` 与最终 boot 序列，便于核对。
- 验收：关闭/启用服务后重启生效；关键服务与管道生产者受保护。

### Phase 5：外部视图（已完成）

- `libconfig::external_view()` 读取 fpm 源、boot 槽位、信任根/撤销 generation、账号列表、升级历史和未识别文件。
- 外部配置页只读展示；`config external [--json]` 提供等价批处理。
- 不做审计合并、不做 reconcile、不做迁移门禁；不写 `/Config/fpm` 或账号文件。

每个 Phase 的完成标准都包含：更新 `image_config.json`、补测试、`rg` 确认没有残留路径。

---

## 12. 验证

### 12.1 单元测试

- 容错解析：坏行跳过并报错，其它行可用；无 panic。
- 行级编辑：只改目标行，保留注释/空行/未识别项/CRLF 或 LF 风格。
- 作用域：系统/用户/继承/覆盖；权限与属主校验。
- 冲突：同键冲突拒绝；不同键冲突重放并保留外部修改。
- 未接线：写入拒绝，退出码 2，文件不变。
- 未知文件：`check` 只提示，退出码 0。

### 12.2 启动测试

```text
config list                 → 包含 env.PATH、svc.*、未识别项
config env.EDITOR ...       → 写用户文件，属主/权限正确
sudo config env.PATH ...    → 写系统文件
config --system ...（非 root）→ 权限拒绝，退出码 3
sudo -u user1 config ...    → 以 user1 身份写 user1 文件
config check                → 干净镜像 0 错误
手工破坏 service.conf 一行  → check 报行号；login/sysmgr 仍能启动
fpm install 新增 acme.conf  → check 0 错误，列出外部文件
fpm system upgrade config   → schema 升级；新键可识别；旧键仍保留
回滚到旧 config               → 新键变为未识别项，只读、不丢失
文件 schema > 工具支持        → 该文件只读，提示升级 config
fpm disable com.forma.config → config 不可执行并给出恢复提示；系统不受影响
fpm enable com.forma.config  → config 恢复
损坏 config bundle           → 启动、登录、装包不受影响
```

menu 用伪 TTY 跑：进入 → 改用户变量 → 退出确认 → 新登录验证；再跑未接线键的只读分支。

补充验收（已自动化）：

- `LC_ALL=C config --version/--help/未知键` → 英文。
- `config ui.language en` → 下一次运行英文；`--reset` 恢复 `auto`。
- `config feature.login` → 派生值 `true`，写入被拒绝并提示改 `svc.login.enabled`。
- `sudo -u user1 config --user env.X ...` → 写 user1 自己的 `environment.conf`。
- `config apply --json` → 只返回生效时机，不发信号。

### 12.3 回归

- `node build.js test`
- `node boot/test/run_tests.js fpm`
- `rg` 确认 `config` 没有出现在 init/sysmgr 的启动依赖里。

---

## 13. 风险与取舍

| 风险 | 处理 |
|------|------|
| 用户以为 config 是唯一入口 | 文档和 UI 明确"外部配置只读"；未知文件原样保留 |
| 写了不生效 | `wired` 能力矩阵；未接线只读并说明原因 |
| 覆盖其它工具/手工修改 | 行级编辑 + 同键冲突检测 + `.bak`；绝不整文件重写 |
| 文件格式变化 | 无法安全解析时拒绝编辑，指向对应工具 |
| 用户变量安全 | 0600、属主校验、非 group/world writable；仅用于会话环境 |
| 管理员误改系统 PATH | 明确影响提示；用户变量可覆盖 |
| 与 fpm 状态不一致 | config 不保存安装状态，只读展示 |
| config 自身升级改变 schema | 文件带 `# schema = N`；高于工具则整文件只读，提示通过 fpm 升级；旧版本看到新键只读保留 |
| config bundle 被禁用/损坏 | 系统不依赖；`fpm enable` / 升级 / 回滚恢复，或直接用 `editor` 改文件 |
| 跨用户写越权 | 不授予 `fs:write:/Home`；只能写 `$SELF`，其他用户用 `sudo -u` |
| 只读整个 `/Config` 包含 shadow | 只读不写；bundle 为系统签名 + privileged；不联网；外部页只展示摘要，不显示密码哈希 |
| 菜单在窄终端错位 | 宽度自适应 + CJK 显示宽度 + `--ascii` |
| 颜色/字符不兼容 | `NO_COLOR`、`--ascii`、非 TTY 纯文本 |

---

## 14. 定稿决策记录

| # | 决策 | 结论 |
|---|------|------|
| 1 | 工具名 | `config` |
| 2 | 无参数 / 带参数 | 无参数进全屏 TUI（数字直选 + 方向键 + Enter）；`config <点分键> [值]` 是批处理 |
| 3 | 存储形态 | 保留多文件；统一入口、解析、校验，不合并成单文件 |
| 4 | 与 fpm 的边界 | 独立工具；共享 `libconfig` 是可选优化；只读展示 fpm 状态；不共享写入路径 |
| 5 | 服务分工 | 声明式（`service.conf`）归 config；运行时 `start/stop/restart/status` 归 `fpm service` |
| 6 | 用户变量文件 | `/Home/<user>/.config/environment.conf`（0600，属主校验） |
| 7 | root 默认作用域 | 默认系统；root 自己的用户变量用 `--user` |
| 8 | 未接线键 | 只读并标"未接线"，不隐藏 |
| 9 | 会话视图 | 提供 `config env.X --session`，只读、不持久化 |
| 10 | 界面语言 | 默认中文；`LC_ALL=C` / `LANG=C` 自动切英文 |
| 11 | bundle 权限 | `fs:read:/Config`；`fs:write:/Config/system`；`$SELF/.config` 读写 |
| 12 | UI 偏好 | `~/.config/config/settings.conf`，不进系统域 |
| 13 | fpm 复用解析器 | 可选，不强制 |
| 14 | config 自身 | `com.forma.config`，`system: true` + `privileged: true`；`/Apps/system/config` 在 PATH 中，直接 `config` 运行，无 shim、不需要 `fpm run config`；允许 `fpm disable` |
| 15 | 外部写入 | fpm/升级/其它工具可写 `/Config`；config 对未知文件/键只读保留，不阻塞、不清理 |

实现和验收以本表为准；若实现中发现与表冲突，先改本文并记录原因，再改代码。

---

## 15. 修订记录

| 版本 | 日期 | 内容 |
|------|------|------|
| v7 | 2026-11-18 | 完成收尾：`LC_ALL=C` 英文、`settings.conf` UI 偏好、`feature.*` 派生视图、`config apply` 生效说明；补跨用户写入与英文回归 |
| v7 | 2026-11-26 | TUI 迁移到 `textkit`：鼠标 1003/1006、差分刷新、滚动/悬停/帮助层；详情页 `Enter`/`→` 直接编辑；移除 `e`/`s`/`u` 字母动作键，保存/撤销改 `Ctrl-S`/`Ctrl-Z`；退出只走 `Ctrl-C`，`q` 不退出 |
| v6 | 2026-11-18 | Phase 5 外部只读视图；列表/详情都支持 `e` 编辑；每项标注配置文件；暂存项整行斜体并在项名/分类名后加 `*`，分类显示未保存项数 |
| v5 | 2026-11-18 | TUI 恢复暂存模型：`e` 只暂存，未保存行斜体 + `未保存 *`，`s` 统一保存、`u` 撤销；补 Phase 3/4 重启验收（netstack 读取新地址、sysmgr 跳过停用并按 order 启动） |
| v4 | 2026-11-18 | 实现 Phase 1–4：用户/系统变量、文件系统、网络（mode/address/gateway）、服务 enabled/order；net.dns 因无解析器保持只读；补 TUI 编辑与登录读取用户变量回归 |
| v3 | 2026-11-17 | 定稿：确认用户变量路径、root 默认作用域、未接线只读、`--session`、`LC_ALL=C`、`fs:read:/Config` 权限、UI 偏好、fpm 解析器可选；config 作为 fpm system bundle，直接 `config` 运行，允许 disable，无 shim |
| v2 | 2026-11-17 | 纠正定位：config 是可选助手，不拥有 `/Config`；fpm/其它工具可写；新增用户变量、识别/增删矩阵、美化交互 |
| v1 | 2026-11-17 | 初版：单一入口、menu + 批处理、多文件适配、fpm 边界 |
