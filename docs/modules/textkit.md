# textkit：全屏 TUI 组件库

> 状态：随 `docs/design-proposals/0008-textkit.md` 落地，交互层按
> `docs/design-proposals/0009-textkit-interaction-redesign.md` 修订（2026-11-28）。
> 本文是实现后的维护手册；设计与取舍以 0008/0009 为准。
>
> 适用程序：`userspace/tools/config`、`userspace/tools/editor`、
> `userspace/services/sysmgr`、`userspace/services/devmgr`，以及后续新增的
> 全屏 TUI。

## 1. 定位

`textkit` 是 FormaOS 全屏文本界面的**唯一**组件库。它负责：

- 终端进入/退出、raw termios、尺寸、标题、光标；
- 键盘/鼠标/滚轮事件解析（SGR 1006）；
- 颜色、样式、主题、ASCII/`NO_COLOR` 回退；
- CJK 显示宽度、截断、补白、按列切片；
- 行缓冲、矩形覆盖、差分刷新；
- 表格、标题栏、页签、状态栏、消息行、输入框、确认框、选择器、帮助层；
- **字段表**（文本/整数/布尔/选择/动作/只读）与 `Enter` 分派；
- 中英词条（唯一 i18n 实现）。

它**不负责**：业务数据加载、权限判断、服务协议、文件写入。这些仍归各程序。

## 2. 目录

```text
userspace/libs/textkit/src/
├── lib.rs        # 导出与分层说明
├── term.rs       # Terminal
├── event.rs      # Key / MouseEvent / Event
├── style.rs      # Color / Style / Theme / Tone / RenderMode
├── text.rs       # 宽度 / 截断 / 切片 / 折行
├── frame.rs      # Span / Line / Rect / Frame
├── table.rs      # Table / Row / Column
├── form.rs       # Field / FieldTable / FieldAction（0009 新增）
├── widgets.rs    # Hint / StatusBar / Tabs
├── app.rs        # Screen / ViewState / UiEvent / App（含确认框、输入框、选择器）
└── i18n.rs       # 唯一词条层
```

依赖只允许向下：`app/form → table/widgets → frame → text/style/event/term/i18n`。
`textkit` 只依赖 `libc` + `std`。

## 3. 布局（0009 起的固定区域）

```text
row 0        标题（左）：程序 > 对象
             标题（右）：上下文 | 身份 | 未保存 N
row 1        分隔线 `-`
row 2        Tabs（可选）
row 2/3      subtitle（可选）：过滤词 / 只读原因 / 分组说明
body ...     正文；按 ViewState.offset 滚动
row rows-2   消息行：最近一次结果（Tone 着色），4 秒后消失
row rows-1   StatusBar（整行 #202840）：键位
```

- 标题右侧由 `Screen.right`、`Screen.identity`、`Screen.pending` 用 ` | `
  拼成，**不会被消息覆盖**。
- **不要重复**：列表页标题只写程序名（分组由页签表达）；`Screen.right` 只放
  真正新增的上下文（例如详情的 `文件:行号`）。
- 消息行与底栏分开；`App::notify` 写消息行，`Screen.message` 提供常驻提示
  （toast 优先）。
- `view_height()` 返回正文可见行数。

## 4. 最小页面

```rust
use textkit::{App, Line, Screen, UiEvent, ViewState};
use textkit::widgets::Hint;
use textkit::event::Key;

fn main() -> i32 {
    let Some(mut app) = App::enter_with(&std::env::args().collect::<Vec<_>>()) else {
        eprintln!("需要终端");
        return 2;
    };
    let mut state = ViewState::default();
    loop {
        let screen = Screen {
            title: "示例 › 列表".into(),
            right: "分组".into(),
            identity: "root".into(),
            pending: 0,
            tabs: None,
            subtitle: None,
            body: vec![Line::plain("  第一行"), Line::plain("  第二行")],
            selectable: vec![0, 1],
            italic: Vec::new(),
            hints: vec![
                Hint::clickable("↑/↓ 移动", Key::Other),
                Hint::clickable("Enter 进入", Key::Enter),
                Hint::clickable("Ctrl-C 退出", Key::CtrlC),
            ],
            message: None,
        };
        app.draw(&screen, &mut state);
        match app.event(&screen, &mut state) {
            UiEvent::Key(Key::CtrlC) => break,
            UiEvent::Key(Key::Enter) | UiEvent::Open(_) => app.alert("提示", "你按了 Enter"),
            UiEvent::Row(_) => {}
            _ => {}
        }
    }
    0
}
```

循环约定：

1. 每轮重新构建 `Screen`（数据可能变化）；
2. `app.draw` 负责布局、选中、滚动、消息行、底栏和差分刷新；
3. `app.event` 负责把鼠标/键盘变成 `UiEvent`，并顺手更新
   `ViewState.selected/offset/hover`；
4. 程序只处理业务动作，不直接写 ANSI。

## 5. 键位与鼠标基线

四个程序统一（详见 0009 §3）：

| 键 | 行为 |
|---|---|
| `Up/Down` `j/k` | 移动（日志/报告页为滚动） |
| `PgUp/PgDn` `Home/End` | 翻页/首尾 |
| `Enter` | 主动作：进入 / 编辑 / 切换暂存 / 执行 |
| `Right` | 进入下一层（字段上等同 `Enter`） |
| `Left` | 返回上一层 |
| `Esc` | 关闭对话框 → 清除过滤 → 返回上一层 |
| `Tab` / `Shift-Tab` | 切换分组；`1`–`7` 直选；列表首行再按 `↑` 进入分组栏，`←/→` 切换，`↓` 返回列表 |
| `/` | 过滤（副标题显示过滤词） |
| `?` | 帮助 |
| `F5` | 立即刷新 |
| `Ctrl-S` | 保存（config/sysmgr 暂存；editor 文件） |
| `Ctrl-Z` | 撤销（config/sysmgr 全部暂存；editor 编辑） |
| `Ctrl-C` | 退出程序 |

已取消：`Space`（不再等于 `Enter`）、`Left/Right` 切值、`q` 退出。

### 5.1 符号与信息密度（硬约束）

**制表符和键位箭头可以用；缺字字形和 emoji 不用。** 判定标准只有一条：
控制台字体里必须有这个字形。实测 `▸` 没有（渲染成方框），`─ │ ┌ ┐ ├ ┤ ↑ ↓ ← → › …`
都有。

| 用途 | 用 | 不用 |
|---|---|---|
| 光标 | `>` | `▸` |
| 表格横线 | `─` | `━` |
| 弹窗边框 | `+ - \|` | `┌ ┐ └ ┘ │`（`│` 断线） |
| 层级 | `›` | `»` |
| 截断 | `…` | — |
| 开关 | `[on]` / `[off]` | `✓` `✗` |
| 键位 | `↑/↓` `←` `→` `Enter` `Esc` | 图标式键帽、emoji |

`RenderMode::hline_char()` / `vline_char()` 在 `--ascii` 时退化为 `-` / `|`；
`marker()` 恒为 `>`；`Frame::boxed` 的竖边恒用 `|`（`│` 在控制台字体里是
断续短划线）。

**同一信息不在同一页面重复**：

- 列表页标题只写程序名；分组由页签表达，不在标题里重复。
- 身份只在标题右侧出现一次，底栏不重复。
- 未保存数量只在标题右侧；行尾 `*` 表示具体哪几行。
- 过滤词只在副标题；键位只在底栏。

细节：

- 没有两段式焦点：光标所在行就是 `Enter` 的目标。
- 光标标记覆盖行首缩进格（不是前置插入），选中时其它列不右移。
- `Key::is_enter()` 只认 `Enter`；`Key::is_quit()` 只认 `CtrlC`。
- `Ctrl-H` 收不到：`event.rs` 把 `0x08` 解析为 `Backspace`，程序不会收到
  `Key::Ctrl(b'h')`。

鼠标：

- 单击行：选中；单击已选中的行或双击：等同 `Enter`。
- 悬停：`App` 内部重绘高亮行，**不返回事件**，因此不会触发程序重新加载数据。
- 滚轮：有可选行时移动选中行；否则滚动视图。
- 底栏：命中 `Hint.key`，等同对应按键。
- 右键：等同 `Esc`。
- 页签：点击后以 `UiEvent::Key(Char('1'+index))` 返回，与数字直选共用逻辑。

## 6. 组件用法

### 6.1 Header / rule

`Screen.title` / `Screen.right` / `Screen.identity` / `Screen.pending` 由
`App::draw` 绘制；正文分隔线也由 `App` 统一画。程序不要再自己实现
`tui_top` / `dt_top` / `top_line`。

需要单行左右布局时用：

```rust
let line = textkit::frame::two_ends(&left, &right, cols, theme.text);
```

### 6.2 Tabs

```rust
let tabs = Tabs::new(
    vec![Tab::new("设备"), Tab::new("驱动").badge("3")],
    0,
);
```

`App` 把页签放在标题分隔线下一行。宽度不足时按 **带编号 → 只带文字 → 只带编号**
的顺序退化：先保证分组名可见，名字都放不下才退成数字。点击页签返回
`UiEvent::Tab(index)`（真实下标，不受数字快捷键限制）；数字 `1`–`9` 仍然可用。

### 6.3 Table

```rust
let table = Table::new(vec![
    Column::fixed("名称", 14),
    Column::flex("路径", 1),
    Column::right("pid", 6),
])
.empty("（没有匹配的服务）")
.row(Row::new(vec!["login".into(), "/State/services/login".into(), "7".into()]));

let render = table.render(cols, theme, ascii);
screen.body = render.lines;
screen.selectable = render.selectable;
screen.italic = render.italic;
```

- **表头默认开启**，分隔线也默认开启（0009 F12）。字段表用
  `.header(false).rule(false)` 关闭。
- `Row::tone(Tone)` 用于语义色（就绪/故障/只读）。
- 拼接多个区域时给下标加偏移。

### 6.4 StatusBar

```rust
screen.hints = vec![
    Hint::clickable("↑/↓ 移动", Key::Other),
    Hint::clickable("Enter 详情", Key::Enter),
    Hint::clickable("Ctrl-C 退出", Key::CtrlC),
];
```

左侧默认 `"  " + labels.join("   ")`；窄终端先压成单空格，再从尾部保留
（退出类优先）并加 `…` 前缀。

`custom_draw` 页面需要底栏命中时用 `StatusBar::hits(total)`（唯一命中实现），
不要自己 `find(label)`。

### 6.5 字段表（详情页）

```rust
use textkit::{Field, FieldAction, FieldTable, PromptCheck};

let fields = FieldTable::new()
    .push(Field::action("运行").danger().note("Enter 停止（需确认）"))
    .push(Field::boolean("开机启动", enabled).enabled(root).staged(staged))
    .push(Field::int("启动顺序", order as i64).enabled(root))
    .push(Field::choice("绑定到", options, current))
    .push(Field::text("编辑值", current.clone()))
    .push(Field::readonly("版本", "0.1.0", "由系统包提供"));

let render = fields.render(cols, theme, ascii);
body.extend(render.lines);
selectable = render.selectable.iter().map(|i| i + offset).collect();

// Enter：
match fields.activate(state.selected, &mut app, |text| PromptCheck::Ok) {
    FieldAction::SetText(value) => { /* 暂存 */ }
    FieldAction::SetBool(next) => { /* 暂存或确认后写 */ }
    FieldAction::SetInt(value) => { /* 暂存 */ }
    FieldAction::SetChoice(index, value) => { /* 绑定/解绑 */ }
    FieldAction::Run => { /* 执行动作，危险动作先 confirm */ }
    FieldAction::Blocked(reason) => app.notify(reason, Tone::Warn),
    FieldAction::None => {}
}
```

`activate` 只负责“打开输入框/选择器/翻转布尔”，不写业务状态。程序在
`FieldAction` 上决定暂存、确认或调用后端。

- `enabled(false)` 的字段仍会渲染（显示 `[—]` 与原因），但**不进入
  `selectable`**，`Up/Down` 会跳过它。
- 字段区每行恰好一个字段，所以程序可用
  `field = screen.selectable[state.selected] - offset` 把选中位置换算成字段下标。

### 6.6 输入 / 确认 / 提示 / 帮助

```rust
if let Some(value) = app.prompt("编辑", "net.gateway", &initial) { /* 暂存 */ }

// 带校验：Error 阻止提交，Warn 允许但显示黄字。
if let Some(value) = app.prompt_with("编辑", "order", &initial, &|text| {
    match text.trim().parse::<u32>() {
        Ok(_) => PromptCheck::Ok,
        Err(_) => PromptCheck::Error("必须是整数".into()),
    }
}) { /* 暂存 */ }

// 危险动作：默认焦点在“取消”，按钮文字写明后果。
if app.confirm_buttons("停止服务", "停止 login 会中断当前登录会话。确定停止？",
                       true, "停止", "取消", ConfirmDefault::Cancel) { /* ... */ }

// 普通确认（等价于默认取消）。
if app.confirm("撤销全部", "将丢弃 2 项暂存。", true) { /* ... */ }

if let Some(index) = app.pick("绑定到", &options, Some(current)) { /* ... */ }

app.alert("权限不足", "该操作需要 root。");
app.help("帮助", &[("↑/↓", "移动"), ("Ctrl-C", "退出")]);
app.notify("已保存 3 项", Tone::Ok);
app.notify_result(result, "保存失败");   // Ok → Ok 色，Err → Error 色
```

- `confirm_buttons(..., default)`：`default` 决定初始焦点；危险动作必须
  `ConfirmDefault::Cancel`。
- `prompt_with` 的错误行以 `x ` 开头，警告行以 `! ` 开头。
- `pick` 是单列选择器：`↑/↓`、`Enter` 选择、`Esc` 取消、鼠标点击选择。

### 6.7 自定义页面（editor）

编辑器正文不适合 `Screen` 的“行列表”模型，用：

```rust
app.custom_draw(|frame| {
    frame.text(0, 0, "标题", theme.title);
    // 正文...
    frame.set_line(rows - 2, message_line);   // 消息行
    StatusBar::from_hints(hints()).draw(frame, rows - 1, cols, theme);
    frame.cursor(cursor_x, cursor_y);
});

match app.event_custom(&hints()) {
    UiEvent::Key(key) => { /* ... */ }
    UiEvent::Click(x, y) => { /* 点击定位光标 */ }
    UiEvent::Scroll(wheel) => { /* 滚动视图 */ }
    _ => {}
}
```

- `event_custom` 只做键位读取、底栏命中（`Hint` → 按键）与鼠标坐标返回；
  不返回 `Row`/`Open`。
- 自定义页面同样享受空闲 `Tick` 与尺寸变化。

### 6.8 语法高亮（editor）

`editor` 内置轻量逐行高亮（`userspace/tools/editor/src/syntax.rs`）：

- 按扩展名识别 Rust / C / Shell / JSON / Config / TOML / Markdown / Python；
- 关键字、字符串、注释、数字、类型、函数、常量、键、标题使用
  `Theme::syntax_*`；
- 跨行只跟踪块注释、Markdown 围栏、Python 三引号；
- 状态按行缓存，编辑后从变化点重算；只处理可见行。

新增语言时扩展 `Language`、`highlight_line` 与关键字表，不要在 editor 里
再写第二套渲染/滚动逻辑。

## 7. 样式与主题

### 7.1 字体栈（三层回退）

控制台只加载真实字体文件，不自造字形：

| 层 | 文件 | 覆盖 |
|---|---|---|
| 默认（西文） | `MapleMono-NF-Regular.ttf` | 拉丁字母、数字、制表符、Nerd 图标 |
| CJK | `NotoSansMonoCJKsc-Regular.otf` | 中文/日文/韩文、全角标点 |
| 符号 | `SymbolsNerdFont-Regular.ttf` | 前两层都缺的图形 |

`font::glyph` 的查找顺序：CJK 码点先查 CJK 字体，其余先查西文字体，再 CJK、
再符号。`glyph_index` 返回 gid 0（`.notdef`）一律视为缺字，否则主字体会用
空框挡住回退字体（`▸` 显示成方框的真实原因）。

线框字符（`│ ┌ ┐ └ ┘ ├ ┤ ┬ ┴ ┼`）由 `fit_cell_height` 把字体字形**纵向
拉伸到整格高**：字体自带的线框常常只覆盖 em 框（约 70% 格高），逐行拼接会
出现断缝。这是缩放字体位图，不是自绘字形。

```rust
let mode = RenderMode::detect(&args);
let app = App::enter(mode);
let theme = app.theme();
```

- `Theme::dark()`：默认真彩；底栏 `#202840`。
- `Theme::ascii()`：只保留反显/粗体。
- `Tone::{Normal,Muted,Accent,Ok,Warn,Error,Danger}` 由调用者显式传入，
  不再根据文本内容猜测。
- 属性逐条输出，保留 `ESC[3m`（斜体）等独立序列。
- 颜色默认关闭条件：`NO_COLOR`、`TERM=dumb`、`--no-color`、非 TTY。
- ASCII 条件：`--ascii`、`FORMA_ASCII`（制表符退化为 `- | +`，箭头改为文字）。
- **每个 span 结束必须复位前景/背景**（`ESC[39m` / `ESC[49m`）。否则带底色的
  span（活动页签、选中行）会把颜色带到同一行后面的文字上——这是 0009 修复的
  真实 bug：整条页签栏都变成蓝色。

## 8. i18n

`textkit::i18n` 是唯一实现。

```rust
textkit::i18n::init_from_system();     // ui.language > LC_ALL/LANG
let text = textkit::i18n::tr_text("只读");
```

规则：

- 中文默认；`ui.language=en` 或 `LC_ALL=C`/`LANG=C` 切英文。
- `EXACT` 整行优先；`FRAGMENTS` 最长片段优先。
- **标题要用完整中文串翻译一次**：`t("系统管理器 · 服务")` 或
  `t(&format!("系统管理器 › 服务 › {name}"))`。拆成
  `format!("{} · {}", t("系统管理器"), t("服务"))` 会绕过 `EXACT` 表，
  英文模式下仍是中文。
- 新增词条同时补 `EXACT`/`FRAGMENTS` 与单元测试。

## 9. 新增一个页面

1. 定义数据加载函数，返回纯业务结构。
2. 构建 `Screen`：
   - `title`/`right`/`identity`/`pending`：面包屑、上下文、身份、未保存数；
   - `body`：用 `Table`、`FieldTable` 或 `Line` 组装；
   - `selectable`/`italic`：相对 `body` 的下标；
   - `hints`：至少包含 `Ctrl-C 退出`，可点的用 `Hint::clickable`。
3. 在 `App::event` 的返回值里处理：
   - `Key::CtrlC` 退出（有暂存时 `confirm_buttons`，默认取消）；
   - `Key::Esc`：子视图 → 列表 → 清过滤；
   - `Key::Enter`：列表进入详情；详情交给 `FieldTable::activate`；
   - `UiEvent::Row` 只选中，`UiEvent::Open` 才是“进入/执行”；
   - `UiEvent::Tick` 重新加载数据。
4. 危险动作一律 `confirm_buttons(..., ConfirmDefault::Cancel)`。
5. 失败用 `app.notify(..., Tone::Error)`，不要改列表状态。
6. 补 boot 回归：进入/退出、键位、鼠标、滚动、窄终端。

## 10. 单一职责约束

- 全屏程序**不得**直接写 `\x1b[...`；唯一例外是 `Frame` 内部和
  `editor` 的 `custom_draw`（仍通过 `Frame`）。
- 不得新增第二套按键解析、第二套宽度计算、第二套 i18n、第二套底栏、
  第二套确认框或第二套命中逻辑。
- 暂停/恢复、栅格宽度、确认默认值、校验规则只有 `textkit` 一处实现。
- 不得保留 `libtui` 的 re-export 兼容层。
- 需要新组件时，先扩展 `textkit`，再改程序。

## 11. 测试

### 11.1 单元

`text` / `frame` / `table` / `form` / `i18n` 的纯逻辑用 `#[cfg(test)]` 覆盖。
仓库的 Forma 目标按 `AGENTS.md` 的 `-Zbuild-std` 方式做 `cargo check -p textkit`；
宿主可编译时再跑 `cargo test -p textkit --lib`。

覆盖：

- `text`：ASCII/CJK/组合字符/ANSI/切片/折行；
- `event`：方向键、Home/End、PgUp/PgDn、Shift-Tab、Alt、UTF-8、SGR 鼠标；
- `frame`：splice 宽字符、差分只写变化行、光标；
- `table`：固定/弹性列、对齐、空表、下标、表头/分隔线默认值；
- `form`：各字段类型的 `Enter` 分派、暂存标记、只读原因；
- `widgets`：状态栏列位置与命中、`hits()`、Tabs 命中、ASCII；
- `i18n`：中文默认、英文替换、JSON 不翻译。

### 11.2 boot 回归

```bash
node build.js build
node boot/test/run_tests.js textkit_tui
node boot/test/run_tests.js config
node boot/test/run_tests.js sysmgr_tui sysmgr_order
node boot/test/run_tests.js devmgr_tui
node boot/test/run_tests.js editor editor_highlight
```

重点：

- `textkit_tui`：分组直选、详情字段编辑、暂存斜体/`*`、`Ctrl-Z` 后 `Ctrl-C`
  直接退出、鼠标底栏；
- `config`：分组页签、编辑不弹确认、`Ctrl-S`/`Ctrl-Z`、详情文件/行号；
- `sysmgr`：列表/详情/日志、`Enter` 直接执行、`order` 输入、日志 `Ctrl-K`；
- `devmgr`：三页 Tab、设备详情、`q`/`Esc` 不退出；
- `editor`：动态尺寸、保存、未保存退出确认、鼠标定位、语法高亮。

> 串口日志会把中文 UTF-8 字节与内核事件行交错，因此**不要用中文做串口断言**；
> 用 ASCII（`fs.case_sensitive`、`Ctrl-S`、`\x1b[3m`）或行为断言（是否退出）。

## 12. 排障

| 现象 | 排查 |
|---|---|
| 整屏闪烁 | 是否在程序里直接 `write("\x1b[2J")`；应只用 `Frame::flush` |
| 中文错位 | 是否用 `len()`/`chars().count()` 代替 `width()`；表格单元是否先截断 |
| 点击位置偏一行 | `MouseEvent` 是 0 基；检查 header 行数和消息行 |
| 底栏点击无效 | `Hint.key` 是否为 `Key::Other`；标签是否被截断 |
| Esc 键无反应 | `read_escape` 40ms 超时；终端是否把 Esc 与其他字节粘连 |
| `Ctrl-H` 没反应 | 正常：`0x08` 被解析为 `Backspace`，程序收不到 `Ctrl-H` |
| Ctrl-C 不退出 | 串口测试可能不转发 `0x03`；textkit 已加 SIGINT 兜底 |
| 退出后终端花屏 | `Terminal::leave`/`Drop` 是否执行；是否绕过 `App` 直接 `exit` |
| 出现两个光标 | 控制台在光标换行/换列时是否把旧行标脏（fbconsole 已修）；程序不应自己画第二个光标 |
| 窗口变化不重排 | 是否在循环里处理 `UiEvent::Resize` |
| 残留未保存数 | `Screen.pending` 是否随暂存区一起更新 |
| 悬停时数据被反复读取 | 程序不应处理悬停；`Move` 已在 `App` 内部消化 |
| 消息出现后底栏丢字 | 消息走 `H-2`，底栏走 `H-1`，不要再写入 `Screen.status` |

## 13. 迁移对照

| 旧 | 新 |
|---|---|
| `libtui::Tui::enter` | `textkit::App::enter` |
| `Tui::frame(lines, highlight, italic, menu, status)` | `App::draw(&Screen, &mut ViewState)` |
| `Tui::prompt` | `App::prompt` / `App::prompt_with` |
| `Tui::confirm_dialog` / `confirm` | `App::confirm` / `App::confirm_buttons` |
| `Tui::read_key` | `App::event`（返回 `UiEvent`） |
| 程序自绘详情字段 | `Field` / `FieldTable` |
| 程序自写选择器 | `App::pick` |
| `Screen.status` | `Screen.message` + `Screen.pending` |
| `libtui::Table::render(cols)` | `Table::render(cols, theme, ascii)` |
| `libtui::buttons` / `hit` | `Hint` / `StatusBar::hits` |
| 手写 `tui_top`/`dt_top`/`top_line` | `Screen.title/right/identity/pending` |
