# FormaOS 文本控制台系统设计（完整实例版）

> 基线：`src/modules/graphics/{vga.rs,glyph_store.rs,font_ttf.rs,font_8x16.rs}`、
> `userspace/libs/libsystem/src/font.rs`、`userspace/system/{sh,login,init,edit,ps}`。
>
> 覆盖：**数据模型 · 文本引擎 · 命令设计 · 输出渲染 · 帮助系统 · 错误设计 · 行编辑器 · 补全/历史/通配 · 进度与阶段 · 界面规范 · 文本程序架构 · 库**。
> 范围：**不是 GUI**，不开窗口、不碰合成器。不改 syscall ABI / 调用号 / 磁盘布局 / 用户地址布局。
> 原创：全部接口、令牌、组件为 FormaOS 自定义；不照抄任何现有项目，只借用开放协议（ANSI/VT100、Unicode East Asian Width）。

---

# 第 0 部分 · 第一原则：确保人类可读

> 控制台屏幕是给人看的，不是给机器解析的。

| # | 规则 | 反例 | 正例 |
|---|---|---|---|
| H1 | 屏幕默认只显示人需要看的；时序/遥测降级 `T_DIM` 或落 `/State/boot.log` | `[login] started t=1234ms` | 只见 `[ boot ] ok` |
| H2 | 错误说人话：发生了什么、在哪、怎么办；不抛裸 errno | `cannot open passwd` | `找不到账号文件（镜像未安装？）` |
| H3 | 不向屏面打印原始字节/hex/调试串 | `[font] malloc` | `[font] 未加载，回退默认字体` |
| H4 | UTF-8 人类语言；不切半个字符、不粘行、不乱码 | 宽字符行尾切半、漏 `\n` | 按列宽与字符边界换行 |
| H5 | 一屏不是一堵墙：空行、分组、对齐；颜色只分组 | 十几行全白滚动 | 阶段成组、状态色提示 |
| H6 | 人读面（控制台）与机读面（boot.log/procfs）分开 | — | key=value 落文件，不进屏 |

**验收**：新人只凭屏幕，不看文档，就知道——起没起来、在哪一步、出错看哪里。

---

# 第 1 部分 · 数据模型

| 类型 | 说明 |
|---|---|
| 标量 | 整数/字符串/布尔/路径 |
| 列表 | 同类型有序值 |
| 记录 | 字段名 → 值 |
| 表 | 记录列表（同字段） |
| 空 | 无输出（成功写操作默认静默） |

- 管道内传结构化数据；接外部命令/文件时才序列化。
- 程序不决定表宽，渲染器按 winsize 决定。

**实例**
```
内部：[{pid:1,name:"init"},{pid:2,name:"sysmgr"}]
渲染：
 ╭─pid─┬─name────╮
 │   1 │ init    │
 │   2 │ sysmgr  │
 ╰─────┴─────────╯
```

---

# 第 2 部分 · 文本引擎

```
用户态 fontd：字体发现 → 光栅化(fontdue) → SYS_GLYPH_PUT → 内核 glyph_store
应用程序 ── UTF-8+ANSI ──> forma_console_write
                              内核 vga: UTF-8 解码 → ANSI 状态机 → cell buffer → alpha 合成
```

- 边界：**TTF/OTF 解析、光栅化、字形 LRU 全在用户态**；内核只存 alpha 位图。
- 字体：`/System/fonts/NotoSansCJKsc-Regular.otf`（16 px），失败回退 Terminus；加载幂等；上限 32 MB。
- 字形：`console_ensure` 扫流光栅化推送；内核 `glyph_store` CELL 32×32、CAP 512 LRU；回退链 glyph_store → Terminus → 占位框。
- 列宽：`is_wide(cp)?2:1`，零宽组合符=0；`is_wide()` 24 段区间表；非法字符 `U+FFFD`。
- 换行：双宽不折半；按 char 边界切。
- 渲染：cell `{ch,attr,wide,wide_next}`，attr=`(bg<<4)|fg`，alpha 合成，光标 2 px 下划线，双缓冲 + dirty 矩形。

**实例**
```
A=1  中=2  あ=2  €=1  组合符=0  😀=2
meas_columns("a中") = 3
```

---

# 第 3 部分 · 命令设计

| 组成 | 说明 |
|---|---|
| 位置参数 | 必需/可选，带类型 |
| 标志 | 短/长，带或不带值 |
| 默认值 | 缺省（如 cd 默认 HOME） |
| 子命令 | `disk info|format|mount` |
| 输入/输出类型 | 管道接受与产出 |

- 参数/类型不对 → 用法错误（退出码 2）；未知标志给最接近建议。
- 非交互标志：`-y`（对所有确认默认"是"，供脚本用）。

**实例**
```
mkdir <目录>...
ps [--all]
chmod <模式> <文件>
disk <info|format|mount> ...
```

---

# 第 4 部分 · 输出渲染

**表格（窄屏）**
```
 ╭─pid─┬─name────┬─state─╮
 │   1 │ init    │ run   │
 │   2 │ sysmgr  │ run   │
 ╰─────┴─────────┴───────╯
```

**表格（截断双宽）**
```
 ╭─pid─┬─name──────────┬─note…………╮
 │   1 │ 中文进程名…   │ 很长的…   │
 ╰─────┴───────────────┴──────────╯
```

**记录视图**
```
 ╭─name──┬─value─╮
 │ pid   │ 1     │
 │ name  │ init  │
 ╰───────┴───────╯
```

- 空结果不打印；边框 `T_DIM`，表头 `T_ACCENT`；深色主题固定。

---

# 第 5 部分 · 帮助系统

```
mkdir — 创建目录

用法：
  mkdir <目录>...
参数：
  <目录>   要创建的目录（可多个）
标志：
  -p, --parents   递归创建父目录
示例：
  mkdir /tmp/foo
  mkdir -p /a/b/c
输出：
  成功无输出；失败诊断到 stderr
```

- 顶层帮助分组：命令 / 语法 / 行编辑（沿用 sh help 三段）。

---

# 第 6 部分 · 错误设计

## 6.1 错误结构
错误 = 错误码 + 消息 + 指向位置的标签 + 建议。

**指向位置 + 建议**
```
错误：未知命令
  mkd /tmp/foo
  ──┬─
    └─ 你是不是想输入 "mkdir"？
```

**权限不足**
```
mkdir: 无法创建 /tmp/foo（权限不足；需要对 /tmp 写权限）
```

**进程表读取失败**
```
ps: 无法读取进程表 /proc/process（procfs 未挂载？）
```

**命令不存在（127）**
```
sh: 找不到命令 foobar（要找 /Tools/coreutils/foobar？）
```

## 6.2 errno 映射

| errno | 值 | 类别 | 文案 |
|---|---|---|---|
| EPERM | -1 | 权限不足 | 需要 root/写权限 |
| ENOENT | -2 | 不存在 | 找不到路径 |
| EAGAIN | -11 | 忙/重试 | 忙，请重试 |
| ENOMEM | -12 | 内存不足 | 内存不足 |
| EACCES | -13 | 无访问权 | 无权限访问 |
| EEXIST | -17 | 已存在 | 已存在 |
| ENOTDIR/EISDIR | -20/-21 | 目录类型 | 不是目录 |
| EINVAL | -22 | 用法错 | 用法错误，码 2 |
| ENOTTY | -25 | 非终端 | 需在终端运行 |
| ENOSYS | — | 未实现 | 尚未实现 |

## 6.3 退出码
0 / 1 / 2 / 126 / 127。

## 6.4 纪律
禁止静默失败；禁止吞错；warn 不中断，error 按语义中断。

---

# 第 7 部分 · 行编辑器

## 7.1 编辑模型
- 单行/多行缓冲；光标在字符间移动；按键绑定到编辑动作（widget）。
- 键位：默认 emacs 约定（不做 vi 模式，保持单一约定）。
- 删除环（kill ring）：连续删除的文本累积，可拉回（yank）。

## 7.2 键位

| 键 | 动作 |
|---|---|
| 左/右 | 光标移动（跳过双宽按 2 列） |
| Home/End、Ctrl-A/E | 行首/尾 |
| Backspace/Delete | 删前/后字符 |
| Ctrl-K/U | 删到行尾/清行（进 kill ring） |
| Ctrl-W | 删前一个词 |
| Ctrl-Y | 拉回 kill ring |
| Ctrl-L | 清屏 |
| Ctrl-C | 取消当前行 |
| Enter | 提交 |

## 7.3 自动建议
- 输入时，用暗色显示最匹配的历史/补全后缀，按右方向键接受。
```
user@formaos:~$ cd /System
                 └ 暗色建议 "/bin"（来自历史），按右键接受
```

## 7.4 行内语法校验
- 输入时轻量校验：命令存在性、引号是否闭合、路径是否有效；不合法部分用暗色/下划线提示，不弹错（提交时才正式报错）。
```
user@formaos:~$ foobar /tmp
                 └──── 命令不存在（暗色下划线）
```

## 7.5 拼写纠正
- 提交时对最接近的命令/路径给纠正选择：
```
没有 "mkd"，你是指？
  n=否  y=mkdir  a=全部纠正  e=原样执行
```

---

# 第 8 部分 · 补全 · 历史 · 通配

## 8.1 补全系统
- 上下文感知：按位置（命令名/参数/路径）给不同候选；候选分组 + 说明；菜单选择。
- 匹配：大小写不敏感、前缀/子串匹配；双宽候选按列对齐。

**命令补全菜单**
```
mkdir    创建目录
mkfs     格式化文件系统
... and 3 more -- show all? (y/n)
```

**路径补全（分组）**
```
目录/
  System/  State/  Users/
文件/
  disk.img  boot.log
```

## 8.2 历史
- 持久化 `/State/.sh_history`；跨会话共享；去重（同命令相邻合并）。
- 上/下翻历史（先按当前前缀过滤）；增量搜索（Ctrl-R）。

## 8.3 通配
- `* ?` 基本通配；`**` 递归；简单限定符（如 `*(/` 只目录、`*(.` 只常规文件）。
- 无匹配时保留原样并提示，不报错展开。

---

# 第 9 部分 · 进度与阶段系统

## 9.1 阶段
- 每个阶段：`阶段名 ...`，结束补 `Done`（暗色）；逐条目状态行。

**实例：多阶段（读取/构建）**
```
读取配置 ... Done
构建依赖树 ... Done
```

## 9.2 逐条目与进度条
- 条目状态：`Get/Hit/Ign`（获取/命中/忽略）；进度条带百分比与预估剩余时间（ETA），原地刷新不滚屏。
```
Get:1 /System/fonts/NotoSansCJKsc.otf [42%]
  ##############................  8.2 MB/s  ETA 3s
```

## 9.3 行动前汇总
- 执行批量/破坏性操作前，先给汇总（数量、占用空间），再确认。
```
将执行：
  新建 3 项，删除 1 项
  需要空间 12 KB
继续？[Y/n]
```
- 默认 Y（交互），`-y` 自动 Y（脚本）。

## 9.4 资源占用（锁）
- 独占资源被占用时明确报错，不静默等待：
```
错误：资源被占用（另一个进程正在写磁盘），稍后重试
```

---

# 第 10 部分 · 界面规范

## 10.1 颜色令牌

| 令牌 | 用途 | SGR | CGA |
|---|---|---|---|
| `T_BASE` | 默认前景 | 0 重置 | 0x0f |
| `T_DIM` | 次要/边框/建议 | 30（暗） | 0x08 |
| `T_ACCENT` | 提示符尾/表头 | 36（青） | 3 |
| `T_PATH` | 路径/cwd | 32（绿） | 2/10 |
| `T_OK` | 成功/Done | 32（绿） | 2 |
| `T_WARN` | 警告 | 33（黄） | 6/14 |
| `T_ERR` | 错误 | 31（红） | 4 |

- 不裸写转义；`NO_COLOR` 全单色；不依赖颜色单独传达。

## 10.2 组件

**横幅**
```
FormaOS shell  v0.21
键入 help 查看可用命令
```

**提示符（左/右）**
```
user@formaos:/Users/user1$
root@formaos:/System/bin#
```
- 路径 `T_PATH`，尾 `$`/`#` `T_ACCENT`；右提示符暗色显示命令耗时，如 `12ms`。

**状态行/消息行**
```
main.rs [+]                                            12:40
已保存 main.rs
```

**确认/输入/补全/选择/进度**：见第 7、8、9 部分。

## 10.3 可访问性
NO_COLOR 降级；默认高对比；颜色只分组；所有程序共用 `forma_ui`。

---

# 第 11 部分 · 统一输出通道

## 11.1 问题
现状每个程序各自实现一套输出函数，通道分裂：

| 程序 | 私有通道（现状） |
|---|---|
| init / devmgr / sysmgr | 各自 `put_str` / `put_u64` |
| sh | `puts` / `eputs` / `print_u32` / `print_i32` |
| edit | `tty_write` |
| login / ps / tty / diskutils | `print!` / `println!` |
| font.rs | `crate::write(2, ...)` |

后果：颜色/格式/换行/NO_COLOR 处理各写各的，无法一处统一，也无法保证 H1–H6。

## 11.2 规则：唯一通道
- **所有程序只允许经 `forma_ui` 输出**，不允许保留私有 `put_str`/`puts`/`eputs`/`tty_write`，也不直接用 `println!`/`print!` 往人读面写。
- 通道只有两条：
  - `forma_ui::out(...)` → stdout（fd 1）：人读结果。
  - `forma_ui::err(...)` / `diag(...)` → stderr（fd 2）：诊断。
- 高层组件（banner/prompt/message/stage/confirm/progress）都构建在这两条通道之上。
- 通道内部统一处理：`console_ensure`、SGR 令牌、`NO_COLOR` 降级、宽字符换行、必要的缓冲——程序不重复实现。

## 11.3 通道 API
```rust
// 底层（两条通道）
fn out(text: &str);                       // fd1，纯文本/带令牌
fn out_num(v: u64);                      // 数字 → fd1
fn err(text: &str);                      // fd2
// 语义化（内部走 err）
fn diag(level, scope, msg);
fn diag_at(level, span, msg, suggest);
```

## 11.4 迁移对照

| 现状私有函数 | 统一为 |
|---|---|
| `put_str(s)` / `puts(s)` / `tty_write(s)` | `forma_ui::out(s)` |
| `put_u64` / `print_u32` / `print_i32` | `forma_ui::out_num(...)` |
| `eputs(s)` / `crate::write(2,...)` | `forma_ui::err(s)` 或 `diag(...)` |
| `println!`/`print!`（人读面） | 对应 `out`/`banner`/`message` |
| 裸调试串（`[font] malloc` 等） | 删除，或进 boot.log（H3） |

## 11.5 纪律
- 程序只 `use forma_ui::{...}`，不自己声明 `fn write/put/print`。
- 验证（grep）：除 `forma_ui` 外，不允许出现新的 `fn put_str`/`fn puts`/`fn tty_write`。
- 通道行为对所有程序一致；这是"统一"的落点，也是 H1–H6 能全局生效的前提。

---

# 第 12 部分 · 文本程序架构

## 12.1 分类

| 维度 | 流式 | 全屏式 |
|---|---|---|
| 特征 | 按行打印后退出 | 接管整个终端 |
| 例子 | ps/mkdir/ls/sh | edit |
| I/O | stdout 干净，可管道 | 清屏+光标定位+状态行 |
| 退出还原 | 无需 | 必须还原光标/属性 |

**文本程序定义**：通过 pty/stdio + ANSI 交互、渲染进 cell 网格。**不直接写 framebuffer、不开窗口、不碰合成器**（区别于未来 GUI 程序）。

## 12.2 生命周期
1. 打开 pty（login 经 argv[1]），dup2 到 0/1/2。
2. 加载配置/历史，进 raw（交互式）。
3. 事件循环：读键 → 改状态 → 渲染。
4. 退出：还原终端，flush 历史。

## 12.3 全屏实例（编辑器整屏）
```
 fn main() {
     println!("hello");
 }
 ~
 ~
 main.rs [+]                                            12:40
 已保存 main.rs
```

## 12.4 启动完整实例
```
读取配置 ... Done
[ boot ]      ok
[ accounts ]  ok
[ shell ]     ok

FormaOS shell  v0.21
键入 help 查看可用命令

user@formaos:/Users/user1$
```

## 12.5 信号与权限
- SIGINT 中断当前操作而非退程序；SIGPIPE 不崩。
- login 降权（setgid/setuid）并 chown pts；shell 不持 root。

---

# 第 13 部分 · 库 libforma_ui

位置：`userspace/libs/libsystem` 内新增 `forma_ui` 模块（字体栈已在此，零新增动态依赖）。

```rust
mod forma_ui {
    // 数据/引擎
    fn meas_columns(text: &str) -> usize;
    fn console_ensure(bytes: &[u8]);

    // 渲染
    fn render_table(rows: &[Record], opts: ViewOpts);
    fn render_record(rec: &Record);

    // 行编辑器（驱动一行输入）
    fn read_line(prompt: &str) -> Result<String>;
    fn read_line_with(editor: &mut Editor, prompt: &str) -> Result<usize>;

    // 补全/历史
    fn completion_menu(cands: &[Completion], shown: usize);
    // 补全回调由调用方提供：上下文 → 候选
    // 历史由调用方 load/push，库提供按前缀过滤/增量搜索

    // 帮助
    fn command_help(sig: &Signature);

    // 组件
    fn banner(title, version, hint);
    fn prompt(euid: i32, host: &str, cwd: &str) -> String;
    fn right_prompt(extra: &str);
    fn status_line(fname: &str, dirty: bool, row: usize, col: usize);
    fn message(msg: &str);
    fn confirm(question: &str, default: bool) -> bool;

    // 进度/阶段
    fn stage(name: &str) -> StageGuard;
    fn progress_bar(ratio: f32, rate: &str, eta: &str);

    // 诊断
    fn diag(level: Level, scope: &str, msg: &str);
    fn diag_at(level: Level, span: Span, msg: &str, suggest: Option<&str>);

    // 令牌
    const T_BASE: &str; const T_DIM: &str; const T_ACCENT: &str;
    const T_PATH: &str; const T_OK: &str; const T_WARN: &str;
    const T_ERR: &str; const T_RESET: &str;
}
```

**数据结构**：`Level{Error,Warn,Info}`、`StageGuard`(RAII)、`Signature{params,flags,subcommands,io_types}`、`ViewOpts{width,expanded}`、`Completion{value,desc,group}`。

**约束**：全部经 `write()`/`forma_console_write`，不裸 syscall；写前 `console_ensure()`；守 H1–H6。

---

# 第 14 部分 · 内核缺口与落地

## 14.1 缺口

| 缺口 | 现状 | 需要做 |
|---|---|---|
| SGR 颜色 | `dispatch_csi` 仅 `0/1/7` | 扩展 `m`：`30–37`→fg、`40–47`→bg、`1/22`→高亮（约 30 行） |
| winsize | `COLS=80/ROWS=24` 硬编码 | 读 pty winsize（见 tty-design） |

## 14.2 落地顺序
1. 内核 SGR + winsize。
2. `forma_ui`：统一通道 + 数据模型/渲染/行编辑器/补全/历史/进度/帮助/诊断。
3. 接入 sh/login/init（先删私有 put_str/puts/tty_write，改走通道）。
4. 清理 font.rs 调试串。
5. edit 去 80×24 硬编码，复用组件。

## 14.3 不变量
- 不改 syscall ABI / 调用号 / 磁盘布局 / 用户地址布局。
- 字体解析/光栅化在用户态，内核只存+合成。
- 不裸 syscall；输出只走 `forma_ui` 统一通道；错误走 stderr；颜色走令牌；人读面守 H1–H6。
