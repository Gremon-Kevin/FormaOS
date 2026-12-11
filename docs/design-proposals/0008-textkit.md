# 0008 textkit：全屏 TUI 统一组件库

> 状态：已确认并实现，2026-11-26。本文是 textkit 与四个全屏程序的实现基线。
>
> 目标读者：实现 `config` / `sysmgr` / `devmgr` / `editor` 的维护者。
>
> 配套文档：`docs/modules/textkit.md`（维护手册）。

## 0. 一句话

用**一个**组件库 `textkit` 替换现在的 `libtui`，把 `config`、`sysmgr`、
`devmgr`、`editor` 四个全屏程序的终端、样式、事件、布局、表格、状态栏、
模态框和交互全部统一；同时把两套 i18n 合并成一套。

## 1. 背景与问题

现状不是一个库，而是“四份相似实现 + 一个很薄的公共层”：

| 程序 | 现状 | 问题 |
|---|---|---|
| `config` | 自己拼 `Vec<String>` + `libtui::Tui::frame`，自己实现模态框 | 行拼接散落、无 `Table`、无滚动、无悬停 |
| `sysmgr` | 自己拼行 + `libtui::Table` + 自己的页栈 | 列表超过一屏会被截断；鼠标只命中行，不能点底栏 |
| `devmgr` | 自己拼行 + `libtui::Table` + 自己的页栈 | 同上；`Tab` 用 `Ctrl-i` 判断，语义不统一 |
| `editor` | **完全不用 libtui 的渲染**，直接写 ANSI，固定 80×24 | 终端变大不跟随；无动态尺寸；行号/底栏/弹窗各一套 |
| `libtui` | 只有 `Tui`、`Key`、`Table`、`i18n` | 没有布局、样式、输入框、对话框、状态栏、滚动模型 |

具体缺陷：

1. **重复**：`tui_top` / `dt_top` / `top_line` 三个函数做同一件事；
   `dt_rule` / `tui_rule` / `format!("  {}", "─".repeat(...))` 三套分隔线。
2. **交互不统一**：`config` 单击行立即进入，`sysmgr`/`devmgr` 单击先选中；
   `config` 底栏可点，`sysmgr`/`devmgr` 底栏不可点；只有部分程序支持滚轮。
3. **没有滚动模型**：`sysmgr`/`devmgr` 表格行数超过 `rows - 3` 时直接丢掉，
   没有 `offset`、没有 `PgUp/PgDn`、没有滚动条提示。
4. **没有动态尺寸**：`editor` 固定 80×24；`config`/`sysmgr`/`devmgr` 只在
   进入时读一次 `winsize`，窗口变化后不重建布局。
5. **没有样式层**：每个程序自己写 `\x1b[7m`、`\x1b[3m`、`\x1b[48;2;...m`，
   `--ascii` / `NO_COLOR` 的处理各写一遍。
6. **两套 i18n**：`libtui::i18n` 和 `config::i18n` 词表不同、匹配规则不同。
7. **没有可测试的单元边界**：宽度计算、事件解析、表格布局都埋在程序里。

## 2. 目标与非目标

### 2.1 目标

- 四个程序只依赖 `textkit`；删除 `libtui`，不保留平行实现。
- 所有全屏程序共用同一套：终端生命周期、事件解析、主题、行缓冲、
  标题栏、页签、表格、状态栏、输入框、确认框、提示消息、帮助层。
- 交互统一（见第 7 节）：键位、鼠标、滚轮、悬停、模态框、两段式操作。
- 列表/日志支持滚动（`offset` + `PgUp/PgDn` + 滚轮），窗口变化自动重排。
- `editor` 使用动态终端尺寸和同一套底栏/弹窗/帮助，不再固定 80×24。
- i18n 合并为 `textkit::i18n` 一份。
- 文档、测试与代码同批更新。

### 2.2 非目标

- 不做 GUI/图形界面；不引入第三方 TUI 框架。
- 不做多窗口、分屏、鼠标拖拽选择文本（文本选择仍归 console）。
- 不改 syscall ABI、磁盘布局、用户地址布局。
- 不把 `textkit` 做成通用终端模拟器；它只服务本仓库的全屏程序。
- 不改变各程序的后端协议与权限模型（`svc:mgmt`、token、`/sys` 等）。

## 3. 总体架构

```text
┌──────────────────────────────────────────────────────────────┐
│ 程序层：config / sysmgr / devmgr / editor                    │
│   只负责：加载数据 → 组装 Screen / Frame → 处理 UiEvent      │
├──────────────────────────────────────────────────────────────┤
│ app：Screen、ViewState、UiEvent、App（绘制/事件/模态框）      │
├──────────────────────────────────────────────────────────────┤
│ widgets：Header / Rule / Tabs / StatusBar / Dialog / Help    │
│ table：列宽/对齐/弹性列/选中/斜体/语义色                     │
│ frame：Line/Span/Rect/Frame + 差分刷新                       │
├──────────────────────────────────────────────────────────────┤
│ text：CJK 宽度/截断/切片/折行                                 │
│ style：Color/Style/Theme/Tone/RenderMode                     │
│ event：Key/MouseEvent/Event 解析（SGR 1006）                 │
│ term：alternate screen / raw termios / winsize / 标题 / 光标 │
│ i18n：唯一词条层                                             │
└──────────────────────────────────────────────────────────────┘
```

依赖方向只能向下；`textkit` 只依赖 `libc` + `std`，不依赖
`libconfig` / `libsystem` / 任何服务。

## 4. API 草案

> 下面是**草案签名**，用于确认职责边界；实现时可以调整参数顺序，
> 但不应改变分层和语义。

### 4.1 `textkit::term`

```rust
pub struct Terminal { /* saved termios, size, RenderMode */ }

impl Terminal {
    pub fn enter(mode: RenderMode) -> Option<Terminal>;
    pub fn leave(&mut self);
    pub fn cols(&self) -> usize;
    pub fn rows(&self) -> usize;
    pub fn size(&self) -> (usize, usize);
    /// 重新读 winsize；变化返回 true。
    pub fn refresh_size(&mut self) -> bool;
    /// 用真实控制台网格覆盖 ioctl 回退值。
    pub fn resize(&mut self, cols: usize, rows: usize);
    pub fn set_title(&self, title: &str);
    pub fn read_event(&mut self, timeout_ms: Option<i32>) -> Option<Event>;
    pub fn read_key(&mut self) -> Key;
    pub fn write(&self, text: &str);
}
```

进入时发送：

```text
ESC[?1049h  alternate screen
ESC[?25l    隐藏光标
ESC[?7l     关自动换行
ESC[2J ESC[H
ESC[?1003h  任意移动上报（悬停）
ESC[?1006h  SGR 鼠标
```

退出时逆序关闭并恢复 termios；`Drop` 兜底。
`Terminal::enter` 同时安装 `SIGINT` 处理器：若 tty 行规程仍把 `^C`
变成信号，`read_event` 会把它转成 `Key::CtrlC`，避免进程被杀后不恢复屏幕。

### 4.2 `textkit::event`

```rust
pub enum Key {
    Up, Down, Left, Right,
    Enter, Esc, Backspace, Home, End, Insert, Delete,
    PageUp, PageDown, Tab, BackTab, F(u8),
    CtrlC, Ctrl(u8), Alt(char), Char(char),
    Mouse(MouseEvent), Other,
}

impl Key {
    pub fn is_tab(self) -> bool;      // Tab | Ctrl-i
    pub fn is_back(self) -> bool;     // Esc | Backspace | Left
    pub fn is_enter(self) -> bool;    // Enter | Space
    pub fn is_quit(self) -> bool;     // CtrlC | q（仅便捷判断）
}

pub enum MouseKind { Press, Release, Drag, Move }
pub struct MouseEvent {
    pub x: usize, pub y: usize,
    pub button: u8, pub kind: MouseKind,
    pub wheel: i8,
    pub shift: bool, pub alt: bool, pub ctrl: bool,
}
pub enum Event { Key(Key), Resize, Tick, Unknown }

pub fn read(timeout_ms: Option<i32>) -> Option<Event>;
pub fn read_key() -> Option<Key>;
pub fn poll_in(timeout_ms: Option<i32>) -> bool;
```

解析要求：

- `ESC [ A/B/C/D/H/F`、`ESC O A..D`、`CSI 1~8 ~`、`CSI Z`（Shift-Tab）。
- SGR 鼠标 `ESC [ < b ; x ; y M|m`：坐标转 0 基；滚轮 64/65；
  motion 位 0x20；Shift/Alt/Ctrl 位 4/8/16。
- `ESC` 后 40ms 无输入才算 Esc；`ESC` + 可打印字符识别为 `Alt(char)`，
  不能把字符吞掉。
- UTF-8 多字节字符完整读取。
- 只读 `fd 0`；不假设 fd 1 可读。

### 4.3 `textkit::style`

```rust
pub enum Color { Default, Basic(u8), Fixed(u8), Rgb(u8, u8, u8) }

pub struct Style {
    pub fg: Color, pub bg: Color,
    pub bold: bool, pub dim: bool, pub italic: bool,
    pub underline: bool, pub reverse: bool,
}

pub enum Tone { Normal, Muted, Accent, Ok, Warn, Error, Danger }

pub struct Theme { /* text/title/muted/accent/ok/warn/error/... */ }
impl Theme {
    pub fn dark() -> Theme;
    pub fn ascii() -> Theme;
    pub fn tone(&self, tone: Tone) -> Style;
}

pub struct RenderMode { pub color: bool, pub ascii: bool }
impl RenderMode {
    pub fn detect(args: &[String]) -> RenderMode;
    pub fn theme(self) -> Theme;
    pub fn hline_char(self) -> char;
    pub fn vline_char(self) -> char;
    pub fn marker(self) -> &'static str;
}
```

规则：

- 颜色默认关闭条件：`NO_COLOR`、`TERM=dumb`、`--no-color`、非 TTY。
- ASCII 条件：`--ascii`、`FORMA_ASCII`。
- 属性逐条输出（`ESC[1m` / `ESC[2m` / `ESC[3m` / `ESC[4m` / `ESC[7m`），
  保留现有测试对 `ESC[3m`（暂存斜体）的字面断言。
- 底栏配色固定 `#202840`；不铺全局背景色。
- `Theme::ascii()` 只用反显/粗体，不输出 RGB。

### 4.4 `textkit::text`

```rust
pub fn char_width(ch: char) -> usize;
pub fn width(text: &str) -> usize;               // ANSI 感知
pub fn truncate(text: &str, target: usize) -> String; // ANSI 感知
pub fn take_width(text: &str, target: usize) -> String;
pub fn slice_width(text: &str, skip: usize, max: usize) -> String;
pub fn pad(text: &str, target: usize) -> String;
pub fn pad_left(text: &str, target: usize) -> String;
pub fn wrap(text: &str, target: usize) -> Vec<String>;
```

CJK 双宽、组合字符零宽、宽字符跨边界整字丢弃；`width` 忽略 ANSI。

### 4.5 `textkit::frame`

```rust
pub struct Span { pub text: String, pub style: Style }

pub struct Line { pub spans: Vec<Span> }
impl Line {
    pub fn plain(text: impl Into<String>) -> Line;
    pub fn styled(text: impl Into<String>, style: Style) -> Line;
    pub fn push(&mut self, text: &str);
    pub fn push_styled(&mut self, text: &str, style: Style);
    pub fn width(&self) -> usize;
    pub fn truncate(&self, cols: usize) -> Line;
    pub fn slice(&self, start: usize, max: usize) -> Line;
    pub fn pad_to(&self, cols: usize, style: Style) -> Line;
    pub fn restyle(&self, style: Style) -> Line;
    pub fn italic(&self) -> Line;
    pub fn underline(&self) -> Line;
    pub fn splice(&self, x: usize, other: &Line, base: Style) -> Line;
    pub fn render(&self, color: bool) -> String;
}

pub struct Rect { pub x, y, w, h: usize }

pub struct Frame {
    pub width: usize, pub height: usize,
    /* rows, cursor, base style */
}
impl Frame {
    pub fn new(width: usize, height: usize) -> Frame;
    pub fn set_base(&mut self, style: Style);
    pub fn clear(&mut self);
    pub fn set_line(&mut self, y: usize, line: Line);
    pub fn text(&mut self, x: usize, y: usize, text: &str, style: Style);
    pub fn put(&mut self, x: usize, y: usize, line: &Line);
    pub fn fill(&mut self, rect: Rect, style: Style);
    pub fn hline(&mut self, x: usize, y: usize, len: usize, style: Style, ch: char);
    pub fn vline(&mut self, x: usize, y: usize, len: usize, style: Style, ch: char);
    pub fn boxed(&mut self, rect: Rect, title: &str,
                 style: Style, title_style: Style, ascii: bool);
    pub fn cursor(&mut self, x: usize, y: usize);
    pub fn hide_cursor(&mut self);
    pub fn flush(&self, term: &mut Terminal, prev: &mut Frame);
}
```

`flush` 语义：

1. 若尺寸变化 → `ESC[2J` 并丢弃旧帧。
2. 逐行比较 `Line`；**只重写变化的行**，每行 `ESC[{row};1H` + 内容 + `ESC[K`。
3. 一次 `write` 输出整批变化，避免多字节被拆包。
4. 需要光标时 `ESC[{row};{col}H ESC[?25h`，否则 `ESC[?25l`。
5. 状态栏等需要整行底色的行由构建者补满宽度。

### 4.6 `textkit::table`

```rust
pub enum Align { Left, Right, Center }
pub enum ColWidth { Fixed(usize), Flex(u16) }
pub struct Column { pub title: &'static str, pub width: ColWidth, pub align: Align }
pub struct Row {
    pub cells: Vec<String>,
    pub selectable: bool,
    pub italic: bool,
    pub tone: Tone,
}

pub struct Table { /* columns, rows, header, rule, indent, empty */ }
impl Table {
    pub fn new(columns: Vec<Column>) -> Table;
    pub fn header(self, value: bool) -> Table;
    pub fn rule(self, value: bool) -> Table;
    pub fn indent(self, value: usize) -> Table;
    pub fn empty(self, text: impl Into<String>) -> Table;
    pub fn row(self, row: Row) -> Table;
    pub fn render(&self, total: usize, theme: &Theme, ascii: bool) -> TableRender;
}

pub struct TableRender {
    pub lines: Vec<Line>,
    pub selectable: Vec<usize>,
    pub italic: Vec<usize>,
    pub widths: Vec<usize>,
}
```

`render` 返回的 `selectable` / `italic` 是 `lines` 内的下标；页面拼接多个
表格时由调用者加偏移。

### 4.7 `textkit::widgets`

```rust
pub struct Hint { pub label: String, pub key: Key }
impl Hint {
    pub fn clickable(label: impl Into<String>, key: Key) -> Hint;
    pub fn info(label: impl Into<String>) -> Hint; // 等价于 key=Key::Other
}

pub struct StatusBar {
    /// 左侧完整文本；不填则由 hints 自动拼。
    pub left: Option<String>,
    pub hints: Vec<Hint>,
    pub right: String,
}
impl StatusBar {
    pub fn from_hints(hints: Vec<Hint>) -> StatusBar;
    pub fn draw(&self, frame: &mut Frame, y: usize, width: usize,
                theme: &Theme, mode: RenderMode) -> Vec<BarHit>;
}
pub struct BarHit { pub start: usize, pub end: usize, pub key: Key }

pub struct Tab { pub label: String, pub badge: Option<String> }
pub struct Tabs { pub tabs: Vec<Tab>, pub active: usize }
impl Tabs {
    pub fn draw(&self, frame: &mut Frame, y: usize, width: usize,
                theme: &Theme, mode: RenderMode) -> Vec<TabHit>;
}
pub struct TabHit { pub start: usize, pub end: usize, pub index: usize }
```

- `Hint.key == Key::Other` 表示“只展示、不可点”。
- 底栏左边默认 `"  " + labels.join("   ")`，与现有 `config` 菜单字符串
  保持同样的列位置；右侧状态右对齐。
- `StatusBar` 整行填 `theme.status` 背景，保证点击区域和视觉一致。
- 窄终端：左侧提示优先保持原间距，放不下时先压成单空格；仍放不下则从尾部
  保留尽量多的键位（退出类提示优先），前面加 `…`；右侧状态始终右对齐。
- `Tabs` 在总宽不足时退化为纯编号页签（` 1 ` ` 2 ` …），命中区同步缩小。

### 4.8 `textkit::app`

```rust
pub struct Screen {
    pub title: String,
    pub right: String,
    pub tabs: Option<Tabs>,
    pub subtitle: Option<String>,     // 查找词、只读提示等
    pub body: Vec<Line>,
    pub selectable: Vec<usize>,       // body 内下标
    pub italic: Vec<usize>,           // body 内下标
    pub hints: Vec<Hint>,
    pub status: String,
}

#[derive(Default)]
pub struct ViewState {
    pub selected: usize,   // selectable 内下标
    pub offset: usize,     // body 起始行
    pub hover: Option<usize>, // body 下标
}

pub enum UiEvent {
    Key(Key),
    Row(usize),     // 单击某行（已更新 selected）
    Open(usize),    // 双击 / 再次点击已选中行
    Scroll(i8),
    Resize,
    Tick,
    Ignored,
}

pub struct App { /* terminal, theme, mode, prev frame, toast, last click */ }

impl App {
    pub fn enter(mode: RenderMode) -> Option<App>;
    pub fn enter_with(args: &[String]) -> Option<App>;

    pub fn cols(&self) -> usize;
    pub fn rows(&self) -> usize;
    pub fn size(&self) -> (usize, usize);
    pub fn view_height(&self) -> usize;
    pub fn theme(&self) -> &Theme;
    pub fn mode(&self) -> RenderMode;

    pub fn draw(&mut self, screen: &Screen, state: &mut ViewState);
    pub fn event(&mut self, screen: &Screen, state: &mut ViewState) -> UiEvent;
    pub fn redraw(&mut self);

    pub fn notify(&mut self, text: impl Into<String>, tone: Tone);
    pub fn clear_notify(&mut self);

    pub fn confirm(&mut self, title: &str, message: &str, danger: bool) -> bool;
    pub fn prompt(&mut self, title: &str, label: &str, initial: &str) -> Option<String>;
    pub fn alert(&mut self, title: &str, message: &str);
    pub fn help(&mut self, title: &str, entries: &[(&str, &str)]);

    pub fn set_title(&self, title: &str);
    pub fn invalidate(&mut self);
    pub fn custom_draw<F: FnOnce(&mut Frame)>(&mut self, f: F);
}
```

`draw` 布局：

```text
row 0            title（左） / right（右）
row 1            rule（主题色水平线）
row 2            Tabs（可选）
row 2/3          subtitle（可选）
body ...         正文，按 state.offset 滚动
row rows-1       StatusBar（整行 #202840）
```

- `selected` 超界自动收敛；`offset` 保证选中项可见。
- 选中行：整行 `theme.selected` + 行首 `▸`（ASCII `>`）。
- 悬停行：`theme.hover`；斜体行叠加 `ESC[3m`。
- `event` 内部循环处理 `MouseKind::Move`（更新 hover 并返回 `Ignored`），
  200ms 超时检查尺寸变化；尺寸变化返回 `Resize`。
- 滚轮：有可选行时移动 `selected`（±3，保证可见）；没有可选行时移动
  `offset`（日志/帮助）。
- 单击：若点中可选行 → 更新 `selected`，返回 `Row`；若该行原本已选中
  或 500ms 内第二次点击同一行 → 返回 `Open`。
- 底栏点击：命中 `BarHit` 后返回 `UiEvent::Key(hit.key)`。
- 页签点击：命中 `TabHit` 后返回 `UiEvent::Key(Key::Char('1' + index))`，
  与数字直选共用页面切换逻辑。
- 模态框期间只处理模态框事件；Esc = 取消/关闭，不退出程序。

### 4.9 `textkit::i18n`

```rust
pub fn init_from_env();
pub fn init_from_system();
pub fn set_english(on: bool);
pub fn english() -> bool;
pub fn tr(text: &str) -> Cow<'_, str>;
pub fn tr_text(text: &str) -> String;
pub fn tr_output(text: &str) -> String; // JSON（{ / [ 开头）不翻译
```

合并 `libtui::i18n` 与 `config::i18n` 的词表，保留：

- `EXACT` 整行优先；
- `FRAGMENTS` 最长片段优先；
- `ui.language` / `LC_ALL` / `LANG` 初始化顺序；
- 测试：中文默认、英文替换、JSON 不翻译。

## 5. 渲染模型

1. **不整屏清空**：首帧后只重写变化行；尺寸变化才 `ESC[2J`。
2. **样式表达在 `Span` 里**，不再由页面拼 ANSI；唯一例外是 `Ui` 的批处理
   彩色输出（非全屏）。
3. **宽字符**：`Line::slice` / `Table` 按显示列处理，跨边界宽字符整字丢弃，
   不会把中文劈成半个。
4. **底栏**：整行填充 `#202840`，左侧键位、右侧上下文；键位中的可点片段
   由 `Hint` 显式声明，不再靠页面 `text.find(label)` 猜。
5. **弹窗**：在上一帧上覆盖绘制，关闭后 `invalidate` 强制下一帧全量重绘，
   避免残留。
6. **无动画**：不做闪烁、滚屏；耗时操作在状态栏显示步骤文本。

## 6. 组件清单

| 组件 | 用途 | 替换现有 |
|---|---|---|
| `Header` / `rule_line` | 标题 + 右侧上下文 + 分隔线 | `tui_top` / `dt_top` / `top_line` / 各种 `rule` |
| `Tabs` | 页面/分组切换 | devmgr 的 `Tab` 逻辑、config 主菜单分类 |
| `Table` | 列表、详情字段、操作项 | `libtui::Table` + 各程序 `row3` |
| `StatusBar` | 底栏 + 可点键位 | `Tui::frame` 的 menu/status、`libtui::buttons/hit` |
| `App::confirm` | 危险动作确认 | `Tui::confirm_dialog` / `Tui::confirm` |
| `App::prompt` | 单行输入 | `Tui::prompt`（新增光标移动/删除/Home/End） |
| `App::alert` | 错误/权限提示 | 各程序的 `message` 状态文本 |
| `App::help` | 帮助层 | `build_help` / `dt_help` / config 帮助页 |
| `App::notify` | 成功/失败提示（定时） | `message: Option<String>` |
| `Frame` + `custom_draw` | 编辑器正文/自定义页面 | `editor` 的全部 ANSI 输出 |

## 7. 交互基线（四个程序统一）

### 7.1 键盘

| 键 | 行为 |
|---|---|
| `↑/↓` `j/k` | 移动选中行 |
| `PgUp/PgDn` | 翻页 |
| `Home/End` | 首/尾 |
| `Enter` / `Space` | 选中/进入当前项；操作项内执行 action |
| `←` | 布尔/开关/choice 项内：切到上一个值；其余情况：返回上一层 |
| `→` | 布尔/开关/choice 项内：切到下一个值；其余情况：进入下一层（等同 `Enter`） |
| `Esc` | **只返回层级**：操作项 → 详情 → 列表；主页面无操作 |
| `Tab` / `Shift-Tab` | 切换页面/分组（devmgr 三页、config 分类） |
| `/` | 打开过滤输入 |
| `?` | 帮助层 |
| `Ctrl-C` | 退出程序（有暂存时确认）；**`q` 不再退出** |

程序专有键（不进入公共基线）：

| 程序 | 键 | 行为 |
|---|---|---|
| `config` | `Enter` / `→`（详情页） | 编辑当前值（暂存）；不再有 `e` 键 |
| `config` | `Ctrl-S` | 保存全部暂存 |
| `config` | `Ctrl-Z` | 撤销全部暂存 |
| `sysmgr`/`devmgr` | `Space/Enter` 两段式 | 进入操作项后 `←/→` 切值、`Enter` 执行 |
| `devmgr` | `F5` | 重新枚举设备 |
| `editor` | `Ctrl-S` | 保存 |
| `editor` | `Ctrl-C` | 退出（有未保存修改时确认） |
| `editor` | `Ctrl-K` | 删除当前行 |
| `editor` | `Ctrl-G` | 帮助 |

### 7.2 鼠标

- **单击行**：选中；若该行原本已选中，等同 `Enter`。
- **双击**：等同 `Enter`（进入详情/执行 action）。
- **悬停**：行高亮（`theme.hover`），不改变选中。
- **滚轮**：列表/日志滚动；有选中行时移动选中行。
- **底栏**：可点键位与对应按键完全等价；不可点提示（`Key::Other`）无动作。
- **弹窗**：按钮可点、可悬停；Yes/No 默认 No；危险动作按钮用 danger 样式。
- **输入框**：点击定位光标，支持 Home/End/←/→/Delete/Backspace/
  `Ctrl-U`/`Ctrl-W`。
- **Tab**：可点切换。

### 7.3 焦点与两段式操作（sysmgr/devmgr）

> **0009 修订（2026-11-28）**：**取消两段式焦点**。详情页改为字段表，`Enter`
> 直接执行当前字段的主动作；`←/→` 只做层级（返回 / 进入），不再切值；`Space`
> 不再是 `Enter` 的别名。本节其余内容保留作历史设计记录。

1. `↑/↓` 选行；
2. `Space/Enter` 进入当前行（`focus=true`）；
3. 布尔/开关/choice 项：`←/→` 切换值；action 项：`→`/`Enter` 执行；
4. `Esc` 退回行导航；再 `Esc` 返回上一级。

**`←/→` 是上下文相关的，规则只有一条：**

| 当前上下文 | `←` | `→` |
|---|---|---|
| 行导航（未进入操作项） | 返回上一层 | 进入当前行（等同 `Enter`） |
| 已进入布尔/开关/choice 项 | 上一个值（off → on、上一候选） | 下一个值（on → off、下一候选） |
| 已进入 action 项 | 退出当前项（回到行导航） | 执行当前 action |
| 已进入只读/无权限项 | 退出当前项 | 无操作，状态栏说明原因 |
| 日志/帮助页 | 返回上一层 | 无操作（翻页用 `PgUp/PgDn`） |
| 主页面 | 无操作 | 进入选中项 |

即：**布尔值用左右选择；其他情况下左是上一层、右是下一层。**
`Enter`/`Space` 始终等价于“进入当前行”，不直接改布尔值；必须先进入
操作项，再用 `←/→` 切换。这样不会在浏览列表时误改状态。

`config` 的详情页没有操作项区，是这条规则的单层特例：`Enter`/`→` 就是
“进入下一层”——直接打开当前值的编辑输入框；`←`/`Esc` 返回列表。
`config` 不再保留 `e` 编辑、`s` 保存、`u` 撤销；保存/撤销统一为
`Ctrl-S` / `Ctrl-Z`。

鼠标：单击行进入并聚焦；再次单击同一行（或双击）执行。
危险动作（停用关键服务、解绑在用设备、重置、回滚）一律 `confirm`，默认 No。

### 7.4 暂存语义（config/sysmgr）

- 修改先暂存，行尾 `*` + 整行斜体；
- 状态栏显示 `N 项未保存`；
- `Ctrl-S`（或保存操作项）才写盘；
- `Ctrl-Z`（或撤销操作项）丢弃；
- 退出时若有暂存，`Ctrl-C` 弹确认。

## 8. 四个程序的迁移映射

### 8.1 `config`

- 删除 `src/i18n.rs`，改用 `textkit::i18n`。
- 删除 `Screen` / `tui_main` 里的手写帧逻辑，改用 `App` + `Screen`。
- 列表页改用 `Table`：
  - 主菜单：`编号 / 名称 / 值 / 文件 / 状态`，并在标题下加一行分类 `Tabs`；
  - 变量/网络/服务/文件系统：`键 / 值 / 来源 / 状态`。
- 详情页：字段 `Table` + 未保存行（斜体）；`Enter`/`→` **直接编辑当前值**，
  不再有 `e` 键，也没有独立的“编辑”操作项。
- `selected_key` 改为由构建器返回 `Vec<Option<String>>`，不再从渲染文本反解析。
- 键位：移除 `e/s/u`；保存统一 `Ctrl-S`，撤销统一 `Ctrl-Z`；
  `q` 不再退出；`Esc`/`←` 逐级返回；`Ctrl-C` 退出。
  行导航时 `←` 返回上一层、`→` 进入当前行（等同 `Enter`）。
- 新增 `/` 过滤、`?` 帮助层、滚轮/悬停、窗口变化重排。
- 底栏提示改为 `Ctrl-C 退出`；同步更新 `boot/test/cases/config.js`：
  编辑改用 `Enter`，保存改 `Ctrl-S`，撤销改 `Ctrl-Z`，退出改 `Ctrl-C`，
  鼠标列坐标从“q 退出”改为“Ctrl-C 退出”。

### 8.2 `sysmgr`

- `build_list` / `build_detail` / `build_logs` / `build_help` 返回
  `textkit::Screen`；删除 `tui_top` / `tui_rule`。
- 表格用 `Table` + `ViewState`，修复“超过一屏丢行”。
- 日志页用 `ViewState.offset` 滚动，支持 `PgUp/PgDn`、滚轮、`Home/End`；
  进入默认跟随末尾，`End` 重新跟随，`Ctrl-K` 确认后清空
  `/State/services/log/<name>`。
- 详情页新增“启动顺序”（`order`）操作项：`←/→` 增减、`Enter` 输入整数；
  与 `enabled` 一样先暂存（行尾 `*`），保存时一并写 `service.conf`。
- 操作项顺序固定：运行、重启、enabled、order、日志、保存、撤销。
- 操作项两段式不变；鼠标单击聚焦、再次点击执行。
- 布尔/开关/choice 项内 `←/→` 切值；行导航时 `←` 返回、`→` 进入。
- 底栏可点：`Enter 详情`、`/ 查找`、`? 帮助`、`Ctrl-C 退出`。
- `Esc` 在列表页无操作；`q` 忽略；`Ctrl-C` 退出并确认暂存。

### 8.3 `devmgr`

- `DevPage` 保留；`Tab`/`Shift-Tab` 统一切换 `Devices / Kmods / Namespace`。
- 设备表/kmod 表/命名空间表改用 `Table` + `ViewState`，支持滚动。
- 设备详情/操作项改用 `Table`；鼠标单击聚焦、再次点击执行。
- 无 `bindclass` 且非内核设备的行：操作提示“操作不可用”，不发任何内核请求。
- 内核设备操作（解绑/重置/卸载）仅 root；解绑/重置/卸载先 `confirm`。
- 布尔/开关/choice 项内 `←/→` 切值；行导航时 `←` 返回、`→` 进入。
- `F5` 刷新；`/` 过滤；`?` 帮助；`Ctrl-C` 退出；`q` 忽略。
- 保留 `boot/test/cases/devmgr_tui.js` 对底栏 `Ctrl-C` 的断言。

### 8.4 `editor`（原 `edit`，命令已重命名）

> **0009 修订（2026-11-28）**：帮助键**取消**（`0x08` 被解析为 `Backspace`，
> 程序收不到 `Ctrl-H`；`?` 是输入字符）；`Ctrl-G` 改为跳到行；新增 `Ctrl-F`
> 查找、`Ctrl-Z`/`Ctrl-Y` 撤销重做、`Tab`/`Shift-Tab` 缩进、`Esc` 关闭查找或
> 清消息。事件走 `App::event_custom`，底栏命中走 `StatusBar::hits`。

- 删除全部 `tty_*` ANSI 函数，改用 `Frame` + `custom_draw`。
- 动态尺寸：正文行数 = `rows - 3`（标题/分隔/底栏），宽度按 `winsize`。
- 行号槽宽度按总行数动态计算。
- 光标由 `Frame::cursor` 统一显示，输入/滚动后自动校正；滚轮只移动视图。
- 底栏用 `StatusBar`：`Ctrl-S 保存`、`Ctrl-C 退出`、`Ctrl-K 删除行`、
  `Ctrl-G 帮助`；不再保留 `Ctrl-Q`。
- 无文件名保存时用 `App::prompt` 询问路径；退出前用 `App::confirm`。
- 支持 UTF-8 文本（按字符移动/删除，宽字符按显示列渲染）。
- **非 UTF-8 / 读取失败**：拒绝覆盖保存，状态栏显示原因，不再当作“新文件”清空。
- **语法高亮**：按扩展名选择 Rust/C/Shell/JSON/Config/TOML/Markdown/Python；
  关键字、字符串、注释、数字、类型、函数、常量、键、标题使用独立主题色；
  块注释 / Markdown 围栏 / Python 三引号状态跨行缓存；只处理可见行。
- 命令名统一为 `editor`；`/System/bin/editor`，fpm bundle 为 `com.forma.editor`。

## 9. 迁移步骤（确认后一次性执行）

1. 新建 `userspace/libs/textkit`，完成第 4 节 API 与单元测试。
2. 更新 `userspace/Cargo.toml`：移除 `libs/libtui`，加入 `libs/textkit`。
3. 迁移 `config`：删本地 i18n、换 `App/Screen/Table`。
4. 迁移 `sysmgr`：换 `App/Screen/Table`，加滚动/鼠标/帮助。
5. 迁移 `devmgr`：同上，加 Tabs/F5。
6. 重写 `editor`：`Frame/custom_draw` + 动态尺寸 + 模态框。
7. 删除 `userspace/libs/libtui` 与所有 `libtui` 引用。
8. 更新 `boot/test`：
   - `config` 编辑改 `Enter`，保存改 `Ctrl-S`，撤销改 `Ctrl-Z`，退出改 `Ctrl-C`；
   - 调整 `config` 鼠标坐标（`Ctrl-C 退出`）；
   - `config` 单击行仍进入（保持现有断言）；
   - `devmgr_tui` 保持 `q`/`Esc` 不退出；
   - 新增 `textkit_tui` 回归：Tabs、详情编辑、确认框、暂存斜体/`*`、
     保存/撤销、鼠标行/底栏命中、Ctrl-C 退出。
9. 文档：更新 0006/0007/tty-design/AGENTS.md 路由，新增
   `docs/modules/textkit.md`。
10. 验证：`node build.js build` + `node build.js test config`、
    `node build.js test devmgr_tui`、`node boot/test/run_tests.js ...`；
    改调度/输入后按仓库要求跑 `node tools/soak.js --core 2 --fpm 5`。

## 10. 测试计划

### 10.1 textkit 单元测试

- `text`：ASCII/CJK/组合字符宽度；ANSI 截断；按列切片；折行。
- `event`：方向键、Home/End、PgUp/PgDn、Shift-Tab、Alt+字符、
  UTF-8、SGR 鼠标按下/释放/拖动/滚轮、修饰键。
- `frame`：`Line::splice` 宽字符边界；`Frame::flush` 只写变化行；
  尺寸变化整屏重画；光标位置。
- `table`：固定/弹性列、右对齐、CJK、空表、`selectable/italic` 下标。
- `widgets`：状态栏列位置与点击命中；Tabs 命中；ASCII 回退。
- `i18n`：中文默认、英文替换、JSON 不翻译。

### 10.2 boot 回归

| 用例 | 断言 |
|---|---|
| `config` | 进入/退出 alternate screen；详情页 `Enter` 编辑；`Ctrl-S` 保存；`Ctrl-Z` 撤销；暂存斜体 `ESC[3m`；持久化校验 |
| `sysmgr` | 列表/详情/日志；方向键、Tab、鼠标；操作项切换；Esc 不退出主页面；q 不退出；Ctrl-C 退出 |
| `sysmgr_order` | 详情页 `order` 暂存 + 未保存计数；日志 `Ctrl-K` 确认清空；暂存退出确认 |
| `devmgr_tui` | 设备表渲染；底栏含 `Ctrl-C`；q/Esc 不退出；`F5` 刷新 |
| `editor` | 动态尺寸、保存、退出确认、鼠标定位、滚轮、非 UTF-8 拒写 |
| `editor_highlight` | `.rs` 关键字使用独立 SGR 着色，Ctrl-C 退出 |
| `textkit_tui` | Tabs、详情编辑、确认框、暂存斜体/`*`、Ctrl-S 保存、Ctrl-Z 撤销、鼠标行/底栏命中、Ctrl-C 退出 |

### 10.3 兼容性

- 保留 `ESC[?1049h` / `ESC[?1049l`。
- 保留暂存斜体 `ESC[3m`。
- 保留 `--ascii` / `NO_COLOR` / `--no-color` 行为。
- `config` 单击行仍直接进入（现有回归依赖）。

## 11. 文档更新清单

| 文件 | 改动 |
|---|---|
| `docs/design-proposals/0008-textkit.md` | 本文 |
| `docs/modules/textkit.md` | 新增：模块地图、API 用法、加页面步骤、排障 |
| `docs/design-proposals/0006-system-config.md` | `libtui`→`textkit`；1002→1003；退出键统一；帮助/鼠标/滚动 |
| `docs/design-proposals/0007-management-tui.md` | `libtui`→`textkit`；`Tui::frame`→`App::draw`；鼠标/滚动/Tabs |
| `docs/modules/tty-design.md` | 14 节改为 textkit + 1003/1006 + 命中模型 |
| `AGENTS.md` | Task Routing 增加 `docs/modules/textkit.md` |

## 12. 风险与对策

| 风险 | 对策 |
|---|---|
| 一次性迁移 4 个程序，编译面大 | 先完成 textkit 单元测试，再逐个程序迁移并即时 `cargo check -p` |
| 差分刷新漏行导致残影 | `Frame::flush` 每行比较；模态关闭 `invalidate`；尺寸变化整屏重画 |
| 宽字符拼接错位 | 所有切片走 `Line::slice`/`text::slice_width`；表格单元先截断再补白 |
| 鼠标 1003 事件过多 | fbconsole 只在单元格变化时上报；`App::event` 合并 Move，不重绘全帧 |
| `editor` 字节模型改字符模型引入回归 | 先按字符移动/删除，保存仍写 UTF-8；保留 Ctrl-K/保存/退出语义 |
| 旧测试依赖底栏列位置 | 只改与退出键相关的坐标；其余键位文本保持不变 |
| `libtui` 删除后遗漏引用 | 全仓 `rg libtui` 清零；Cargo/workspace 同步 |

## 13. 确认状态

### 13.1 已确认（2026-11-26）

1. **textkit 完全替换 libtui**：删除 `userspace/libs/libtui`，不保留
   re-export 兼容层。
2. **四个程序一次性迁移**：`config` / `sysmgr` / `devmgr` / `editor` 同批改。
3. **退出键统一**：`q` 不再退出，`Ctrl-C` 退出；`Esc` 只返回层级。
4. **鼠标语义**：单击选中、再次点击/双击进入、悬停高亮、滚轮滚动、
   底栏可点。
5. **`config` 单击行保持直接进入**：兼容现有回归。
6. **移除 `e` 编辑**：`config` 详情页 `Enter`/`→` 直接编辑当前值。
7. **`s`/`u` 改为 `Ctrl-S`/`Ctrl-Z`**：不再使用单字母保存/撤销。
8. **sysmgr/devmgr 保留两段式操作**：先 `Space/Enter` 进入操作项，
   布尔/choice 再用 `←/→` 切值；`config` 详情页是单层特例。

### 13.2 已确认的实现约定（2026-11-26）

1. **`editor` 改为 UTF-8 字符模型**：按字符移动/删除，宽字符按显示列渲染。
2. **`editor` 只保留 `Ctrl-C` 退出**：不再保留 `Ctrl-Q`。
3. **`config` 主菜单加入 `Tabs`**：分类页签显示在标题分隔线下，正文随之下移一行；
   鼠标回归坐标同步调整。
4. **不保留 `Ctrl-L` 强制重绘**：依赖差分刷新和尺寸变化自愈。
5. **`config` 删除“0 退出”行**：退出只走 `Ctrl-C`；子页面 `0 返回` 保留为
   兼容快捷键，但不写入底栏提示。
6. **`F5` 作为刷新键**：`Key::F(u8)` 解析 CSI `11~..24~` 与 SS3 `P..S`。

## 14. 变更记录

| 版本 | 日期 | 内容 |
|---|---|---|
| v6 | 2026-11-27 | sysmgr 详情页新增 `order` 暂存项、日志 `Ctrl-K` 清空；devmgr 无 bindclass 行改为明确不可用；底栏/Tabs 增加窄终端压缩 |
| v7 | 2026-11-28 | 交互层按 0009 修订：取消两段式与 `←/→` 切值、`Space` 别名；`Enter` 直接执行；`Screen` 增加 `message/identity/pending`；新增 `form`/`pick`/`confirm_buttons`/`prompt_with`/`event_custom`；editor 帮助键取消、新增查找与撤销 |
| v5 | 2026-11-27 | `edit` 重命名为 `editor`（命令/fpm bundle/镜像路径/测试同步）；新增 Rust/C/Shell/JSON/Config/TOML/Markdown/Python 语法高亮与 `editor_highlight` 回归 |
| v4 | 2026-11-27 | 修复嵌套模态底图/主菜单表头；editor 非 UTF-8 拒绝覆盖、滚轮只移动视图；devmgr 内核操作开放并给解绑/重置/卸载加确认；sysmgr 日志默认跟随、stop/restart/关键停用加确认 |
| v3 | 2026-11-27 | 修复嵌套模态框底图（prompt→confirm 被画进 1×1）；config 主菜单移除多余表头；新增 `textkit_tui` 回归，config/sysmgr/devmgr/editor/textkit_tui 全绿 |
| v2 | 2026-11-26 | 实现落地：textkit 全量替换 libtui；config 加 Tabs、移除 e/s/u、Ctrl-S/Ctrl-Z；editor 改 UTF-8 字符模型并只保留 Ctrl-C；devmgr F5/Tabs；`Key::F(u8)`、SIGINT 兜底 |
| v1 | 2026-11-26 | 初稿：现状问题、分层、API 草案、交互基线、迁移映射、测试与待确认项 |
