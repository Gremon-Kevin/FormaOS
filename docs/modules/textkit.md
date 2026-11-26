# textkit：全屏 TUI 组件库

> 状态：随 `docs/design-proposals/0008-textkit.md` 落地。本文是实现后的
> 维护手册；设计与取舍以 0008 为准。
>
> 适用程序：`userspace/tools/config`、`userspace/tools/edit`、
> `userspace/services/sysmgr`、`userspace/services/devmgr`，以及后续新增的
> 全屏 TUI。

## 1. 定位

`textkit` 是 FormaOS 全屏文本界面的**唯一**组件库。它负责：

- 终端进入/退出、raw termios、尺寸、标题、光标；
- 键盘/鼠标/滚轮事件解析（SGR 1006）；
- 颜色、样式、主题、ASCII/`NO_COLOR` 回退；
- CJK 显示宽度、截断、补白、按列切片；
- 行缓冲、矩形覆盖、差分刷新；
- 表格、标题栏、页签、状态栏、输入框、确认框、帮助层；
- 中英词条（唯一 i18n 实现）。

它**不负责**：业务数据加载、权限判断、服务协议、文件写入。这些仍归各程序。

## 2. 目录

```text
userspace/libs/textkit/
├── Cargo.toml
└── src/
    ├── lib.rs        # 导出与分层说明
    ├── term.rs       # Terminal
    ├── event.rs      # Key / MouseEvent / Event
    ├── style.rs      # Color / Style / Theme / Tone / RenderMode
    ├── text.rs       # 宽度 / 截断 / 切片 / 折行
    ├── frame.rs      # Span / Line / Rect / Frame
    ├── table.rs      # Table / Row / Column
    ├── widgets.rs    # Hint / StatusBar / Tabs
    ├── app.rs        # Screen / ViewState / UiEvent / App
    └── i18n.rs       # 唯一词条层
```

依赖只允许向下：`app → widgets/table/frame → text/style/event/term/i18n`。
`textkit` 只依赖 `libc` + `std`。

## 3. 最小页面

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
            title: "示例".into(),
            right: "root".into(),
            tabs: None,
            subtitle: None,
            body: vec![
                Line::plain("  第一行"),
                Line::plain("  第二行"),
            ],
            selectable: vec![0, 1],
            italic: Vec::new(),
            hints: vec![
                Hint::clickable("↑/↓ 移动", Key::Other),
                Hint::clickable("Enter 进入", Key::Enter),
                Hint::clickable("Ctrl-C 退出", Key::CtrlC),
            ],
            status: String::new(),
        };
        app.draw(&screen, &mut state);
        match app.event(&screen, &mut state) {
            UiEvent::Key(Key::CtrlC) => break,
            UiEvent::Key(Key::Enter) | UiEvent::Open(_) => {
                app.alert("提示", "你按了 Enter");
            }
            UiEvent::Row(_) => {}
            UiEvent::Scroll(_) | UiEvent::Tick | UiEvent::Resize | UiEvent::Ignored => {}
            UiEvent::Key(_) => {}
        }
    }
    0
}
```

循环约定：

1. 每轮重新构建 `Screen`（数据可能变化）；
2. `app.draw` 负责布局、选中、滚动、底栏和差分刷新；
3. `app.event` 负责把鼠标/键盘变成 `UiEvent`，并顺手更新
   `ViewState.selected/offset/hover`；
4. 程序只处理业务动作，不直接写 ANSI。

## 4. 布局

```text
row 0        title（左） / right（右）
row 1        rule
row 2        Tabs（可选）
row 2/3      subtitle（可选）
body ...     正文；按 ViewState.offset 滚动
row rows-1   StatusBar（整行 #202840）
```

- `body` 的每一行是 `Line`；`selectable` / `italic` 都是 `body` 内下标。
- 选中行由 `App` 叠加 `theme.selected` 并加 `▸`（ASCII `>`）。
- `view_height()` 返回正文可见行数，日志页翻页时使用。
- 窗口尺寸变化由 `App::event` 通过 `Terminal::refresh_size` 检测，返回
  `UiEvent::Resize`；程序下一轮重建 `Screen` 即可。

## 5. 键位与鼠标基线

四个程序统一（详见 0008 第 7 节）：

| 键 | 行为 |
|---|---|
| `↑/↓` `j/k` | 移动 |
| `PgUp/PgDn` `Home/End` | 翻页/首尾 |
| `Enter` / `Space` | 进入当前行；操作项内执行 action |
| `←` | 布尔/开关/choice 项内：上一个值；否则返回上一层 |
| `→` | 布尔/开关/choice 项内：下一个值；否则进入下一层 |
| `Esc` | 只返回层级；主页面无操作 |
| `Tab` / `Shift-Tab` | 切换页签/分组 |
| `/` | 过滤 |
| `?` | 帮助层 |
| `Ctrl-C` | 退出程序（有暂存时确认）；`q` 不退出 |

`sysmgr`/`devmgr` 保留两段式：先 `Space/Enter` 进入操作项，布尔/choice
再用 `←/→` 切值。`config` 详情页是单层特例：`Enter`/`→` 直接编辑当前值。
`config` 不再有 `e/s/u`：保存 `Ctrl-S`，撤销 `Ctrl-Z`。

鼠标：

- 单击行：选中；若该行原本已选中，等同 `Enter`。
- 双击：等同 `Enter`。
- 悬停：`theme.hover` 高亮，不改变选中。
- 滚轮：列表/日志滚动；有可选行时移动选中行。
- 底栏：`Hint` 命中后等价于对应按键；`Key::Other` 只展示不可点。
- 弹窗：按钮可点/可悬停；Yes/No 默认 No；危险动作 danger 样式。

## 6. 组件用法

### 6.1 Header / rule

`Screen.title` / `Screen.right` 由 `App::draw` 绘制；正文分隔线由 `App`
统一画。程序不要再自己实现 `tui_top` / `dt_top` / `top_line`。

需要单行左右布局时用：

```rust
let line = textkit::frame::two_ends(&left, &right, cols, theme.text);
```

### 6.2 Tabs

```rust
let tabs = Tabs {
    tabs: vec![
        Tab { label: "设备".into(), badge: None },
        Tab { label: "驱动".into(), badge: Some("3".into()) },
    ],
    active: 0,
};
```

`App` 会把页签放在标题分隔线下一行；点击命中返回 `TabHit.index`，程序
在 `UiEvent::Key` 之外通过 `App::tab_at` 或自行保存命中表处理。当前
`App` 的 `Screen` 只携带 `Tabs`，点击页签会以 `UiEvent::Key(Key::Char('1'+i))`
形式返回（与数字直选一致）。

### 6.3 Table

```rust
let table = Table::new(vec![
    Column::fixed("名称", 14),
    Column::flex("路径", 1),
    Column::right("pid", 6),
])
.empty("（没有匹配的服务）")
.row(Row::new(vec!["login".into(), "/State/services/login".into(), "7".into()]));

let render = table.render(cols, app.theme(), app.mode().ascii);
screen.body = render.lines;
screen.selectable = render.selectable;
screen.italic = render.italic;
```

拼接多个区域时给下标加偏移：

```rust
let offset = screen.body.len();
screen.body.extend(ops.lines);
screen.selectable = ops.selectable.iter().map(|i| i + offset).collect();
```

### 6.4 StatusBar

```rust
screen.hints = vec![
    Hint::clickable("↑/↓ 移动", Key::Other),
    Hint::clickable("Enter 详情", Key::Enter),
    Hint::clickable("Ctrl-C 退出", Key::CtrlC),
];
screen.status = format!("{} 项未保存", pending.len());
```

左边默认是 `"  " + labels.join("   ")`，与旧 config 菜单列位置兼容。
需要整行替换时用 `StatusBar { left: Some(text), .. }`。

### 6.5 输入 / 确认 / 提示 / 帮助

```rust
if let Some(value) = app.prompt("编辑", "net.gateway", &initial) { /* 暂存 */ }
if app.confirm("停用关键服务", "停用 login 后可能无法登录。仍然停用？", true) { /* ... */ }
app.alert("权限不足", "该操作需要 root。");
app.help("帮助", &[("↑/↓", "移动"), ("Ctrl-C", "退出")]);
app.notify("已保存 3 项", Tone::Ok);
```

- `prompt`：支持 Home/End/←/→/Delete/Backspace/`Ctrl-U`/`Ctrl-W`，
  鼠标点击定位光标；Enter 确认、Esc 取消。
- `confirm`：Yes/No 按钮，左右/Tab 切换，默认 No；`y/n` 快捷键；
  危险动作按钮使用 `button_danger`。
- `alert`：Enter/Esc/点击 OK 关闭。
- `help`：↑/↓/PgUp/PgDn 滚动，Enter/Esc 关闭。
- `notify`：状态栏右侧彩色提示，定时消失；`App::event` 在超时时返回
  `UiEvent::Tick`，程序重绘即可。

### 6.6 自定义页面（edit）

编辑器正文不适合 `Screen` 的“行列表”模型，用：

```rust
app.custom_draw(|frame| {
    frame.text(0, 0, "标题", theme.title);
    frame.text(0, 1, &"─".repeat(frame.width), theme.table_rule);
    // 正文...
    frame.cursor(cursor_x, cursor_y);
});
```

`custom_draw` 内部走同一个 `Frame::flush`，仍然只重写变化行。

## 7. 样式与主题

```rust
let mode = RenderMode::detect(&args);
let app = App::enter(mode);
let theme = app.theme();
```

- `Theme::dark()`：默认真彩；底栏 `#202840`。
- `Theme::ascii()`：只保留反显/粗体。
- `Tone::{Normal,Muted,Accent,Ok,Warn,Error,Danger}` 用于表格行和状态。
- 属性逐条输出，保留 `ESC[3m`（斜体）等独立序列。
- 颜色关闭条件：`NO_COLOR`、`TERM=dumb`、`--no-color`、非 TTY。
- ASCII 条件：`--ascii`、`FORMA_ASCII`。

## 8. i18n

`textkit::i18n` 是唯一实现，替代旧的 `libtui::i18n` 与 `config::i18n`。

```rust
textkit::i18n::init_from_system();     // ui.language > LC_ALL/LANG
let text = textkit::i18n::tr_text("只读");
let cow = textkit::i18n::tr("详情");
```

规则：

- 中文默认；`ui.language=en` 或 `LC_ALL=C`/`LANG=C` 切英文。
- `EXACT` 整行优先；`FRAGMENTS` 最长片段优先。
- `tr_output` 对 `{`/`[` 开头的 JSON 原样返回。
- 新增词条同时补 `EXACT`/`FRAGMENTS` 与单元测试。

## 9. 新增一个页面

1. 定义数据加载函数，返回纯业务结构。
2. 构建 `Screen`：
   - `title`/`right`：面包屑和权限；
   - `body`：用 `Table` 或 `Line` 组装；
   - `selectable`/`italic`：相对 `body` 的下标；
   - `hints`：至少包含 `Ctrl-C 退出`，可点的用 `Hint::clickable`。
3. 在 `App::event` 的返回值里处理：
   - `Key::CtrlC` 退出（必要时 `confirm`）；
   - `Key::Esc`/`Key::Left` 返回；
   - `Key::Enter`/`Key::Right` 进入；
   - `UiEvent::Row`/`Open` 鼠标；
   - `UiEvent::Scroll`/`Resize` 一般无需处理（`App` 已更新状态）。
4. 危险动作一律 `app.confirm(..., danger=true)`。
5. 失败用 `app.notify(..., Tone::Error)`，不要改列表状态。
6. 补 boot 回归：进入/退出、键位、鼠标、滚动、窄终端。

## 10. 单一职责约束

- 全屏程序**不得**直接写 `\x1b[...`；唯一例外是 `Frame` 内部和
  `edit` 的 `custom_draw`（仍通过 `Frame`）。
- 不得新增第二套按键解析、第二套宽度计算、第二套 i18n、第二套底栏。
- 不得保留 `libtui` 的 re-export 兼容层；迁移完成即删除。
- 需要新组件时，先扩展 `textkit`，再改程序；不要先在程序里复制一份。

## 11. 测试

### 11.1 单元

`text` / `frame` / `table` / `i18n` 的纯逻辑用 `#[cfg(test)]` 覆盖。仓库的
Forma 目标按 `AGENTS.md` 的 `-Zbuild-std` 方式做 `cargo check -p textkit`；
宿主可编译时再跑 `cargo test -p textkit --lib`。

覆盖：

- `text`：ASCII/CJK/组合字符/ANSI/切片/折行；
- `event`：方向键、Home/End、PgUp/PgDn、Shift-Tab、Alt、UTF-8、SGR 鼠标；
- `frame`：splice 宽字符、差分只写变化行、光标；
- `table`：固定/弹性列、对齐、空表、下标；
- `widgets`：状态栏列位置与命中、Tabs 命中、ASCII；
- `i18n`：中文默认、英文替换、JSON 不翻译。

### 11.2 boot 回归

```bash
node build.js build
node build.js test config
node build.js test devmgr_tui
node boot/test/run_tests.js <case>
```

重点：

- `config`：详情页 `Enter` 编辑、`Ctrl-S` 保存、`Ctrl-Z` 撤销、
  `Ctrl-C` 退出、暂存斜体 `ESC[3m`、鼠标点击主菜单/底栏；
- `sysmgr`：列表/详情/日志、两段式操作、Esc 层级、q 不退出；
- `devmgr`：三页 Tab、滚动、F5、q/Esc 不退出；
- `edit`：动态尺寸、保存/退出确认、鼠标定位；
- 新增 `textkit_ui`：悬停、双击、滚轮、PgUp/PgDn、resize。

## 12. 排障

| 现象 | 排查 |
|---|---|
| 整屏闪烁 | 是否在程序里直接 `write("\x1b[2J")`；应只用 `Frame::flush` |
| 中文错位 | 是否用 `len()`/`chars().count()` 代替 `width()`；表格单元是否先截断 |
| 点击位置偏一行 | `MouseEvent` 是 0 基；`Frame` 行也是 0 基；检查 header 行数 |
| 底栏点击无效 | `Hint.key` 是否为 `Key::Other`；标签是否被截断 |
| Esc 键无反应 | `read_escape` 40ms 超时；终端是否把 Esc 与其他字节粘连 |
| Ctrl-C 不退出 | 串口测试可能不转发 `0x03`；textkit 已加 SIGINT 兜底，仍不行就用键盘直接验证 |
| 退出后终端花屏 | `Terminal::leave`/`Drop` 是否执行；是否绕过 `App` 直接 `exit` |
| 窗口变化不重排 | 是否在循环里处理 `UiEvent::Resize`；是否每轮重建 `Screen` |
| 隐藏残留 | 模态关闭后是否 `App::invalidate()` |

## 13. 迁移对照

| 旧 | 新 |
|---|---|
| `libtui::Tui::enter` | `textkit::App::enter` |
| `Tui::frame(lines, highlight, italic, menu, status)` | `App::draw(&Screen, &mut ViewState)` |
| `Tui::prompt` | `App::prompt` |
| `Tui::confirm` / `confirm_dialog` | `App::confirm` |
| `Tui::read_key` | `App::event`（返回 `UiEvent`） |
| `libtui::Table::render(cols)` | `Table::render(cols, theme, ascii)` |
| `libtui::buttons` / `hit` | `Hint` / `StatusBar` 内部命中 |
| `libtui::width` / `truncate` | `textkit::width` / `truncate` |
| `libtui::i18n` / `config::i18n` | `textkit::i18n` |
| 手写 `tui_top`/`dt_top`/`top_line` | `Screen.title/right` + `App::draw` |
