//! 页面绘制、列表导航、鼠标命中与模态框。
//!
//! 固定区域（自 0009 起）：
//!
//! ```text
//! row 0        标题（左） / 上下文 · 身份 · 未保存 N（右）
//! row 1        分隔线
//! row 2        Tabs（可选）
//! row 2/3      subtitle（可选）
//! body ...     正文
//! row rows-2   消息行（最近一次结果）
//! row rows-1   StatusBar（键位）
//! ```

use std::time::{Duration, Instant};

use crate::event::{Event, Key, MouseEvent, MouseKind};
use crate::frame::{rule_line, two_ends, Frame, Line, Rect};
use crate::style::{RenderMode, Theme, Tone};
use crate::term::Terminal;
use crate::text::{pad, truncate, width, wrap};
use crate::widgets::{BarHit, Hint, StatusBar, TabHit, Tabs};

const TOAST_MS: u64 = 4000;
/// 空闲多久返回一次 `UiEvent::Tick`，让程序刷新数据。
const IDLE_MS: u64 = 2000;

#[derive(Clone, Debug, Default)]
pub struct Screen {
    pub title: String,
    /// 标题右侧的上下文（作用域、分组说明等）。
    pub right: String,
    /// 身份：`root` / `只读`。与上下文分开，避免被消息覆盖。
    pub identity: String,
    /// 未保存项数；> 0 时标题右侧常驻显示。
    pub pending: usize,
    pub tabs: Option<Tabs>,
    pub subtitle: Option<String>,
    pub body: Vec<Line>,
    pub selectable: Vec<usize>,
    pub italic: Vec<usize>,
    pub hints: Vec<Hint>,
    /// 消息行：最近一次操作结果。
    pub message: Option<(String, Tone)>,
}

#[derive(Clone, Debug, Default)]
pub struct ViewState {
    pub selected: usize,
    pub offset: usize,
    pub hover: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiEvent {
    Key(Key),
    Row(usize),
    Open(usize),
    /// `custom_draw` 页面的鼠标单击坐标（0 基）。
    Click(usize, usize),
    /// 点击页签：直接返回页签下标（不受数字快捷键限制）。
    Tab(usize),
    Scroll(i8),
    Resize,
    Tick,
    Ignored,
}

/// 确认框的默认焦点。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfirmDefault {
    /// 默认聚焦“取消”。危险动作必须用它。
    Cancel,
    /// 默认聚焦“确认”。只用于无副作用的操作。
    Confirm,
}

/// 输入框校验结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PromptCheck {
    Ok,
    /// 允许提交，但给出黄色警告。
    Warn(String),
    /// 阻止提交，显示红色错误。
    Error(String),
}

#[derive(Clone, Debug)]
struct Toast {
    text: String,
    tone: Tone,
    until: Instant,
}

#[derive(Clone, Debug, Default)]
struct Layout {
    body_h: usize,
    status_y: usize,
    visible: Vec<(usize, usize)>,
    bar_hits: Vec<BarHit>,
    tab_hits: Vec<TabHit>,
    tabs_y: Option<usize>,
}

pub struct App {
    pub term: Terminal,
    theme: Theme,
    prev: Frame,
    /// 最近一帧普通页面（不含模态框），作为嵌套模态框的底图。
    modal_bg: Frame,
    /// 最近一次绘制的页面，用于鼠标悬停时局部重绘。
    last_screen: Option<Screen>,
    layout: Layout,
    toast: Option<Toast>,
    last_click: Option<(Instant, usize)>,
}

impl App {
    pub fn enter(mode: RenderMode) -> Option<App> {
        let term = Terminal::enter(mode)?;
        let (cols, rows) = term.size();
        Some(App {
            theme: mode.theme(),
            prev: Frame::new(cols, rows),
            modal_bg: Frame::new(cols, rows),
            last_screen: None,
            layout: Layout::default(),
            toast: None,
            last_click: None,
            term,
        })
    }

    pub fn enter_with(args: &[String]) -> Option<App> {
        Self::enter(RenderMode::detect(args))
    }

    pub fn cols(&self) -> usize {
        self.term.cols()
    }

    pub fn rows(&self) -> usize {
        self.term.rows()
    }

    pub fn size(&self) -> (usize, usize) {
        self.term.size()
    }

    pub fn view_height(&self) -> usize {
        self.layout.body_h
    }

    pub fn theme(&self) -> &Theme {
        &self.theme
    }

    pub fn mode(&self) -> RenderMode {
        self.term.mode
    }

    pub fn set_title(&self, title: &str) {
        self.term.set_title(title);
    }

    pub fn invalidate(&mut self) {
        self.prev = Frame::new(0, 0);
    }

    /// 4 秒后自动消失的结果提示。
    pub fn notify(&mut self, text: impl Into<String>, tone: Tone) {
        self.toast = Some(Toast {
            text: text.into(),
            tone,
            until: Instant::now() + Duration::from_millis(TOAST_MS),
        });
    }

    pub fn clear_notify(&mut self) {
        self.toast = None;
    }

    /// 统一成功/失败提示，避免程序自己拼字符串再猜 Tone。
    pub fn notify_result<E: std::fmt::Display>(
        &mut self,
        result: Result<impl Into<String>, E>,
        error_prefix: &str,
    ) {
        match result {
            Ok(text) => self.notify(text, Tone::Ok),
            Err(error) => self.notify(format!("{error_prefix}: {error}"), Tone::Error),
        }
    }

    fn status_right(&self, screen: &Screen) -> String {
        let mut parts: Vec<String> = Vec::new();
        if !screen.right.is_empty() {
            parts.push(screen.right.clone());
        }
        if !screen.identity.is_empty() {
            parts.push(screen.identity.clone());
        }
        if screen.pending > 0 {
            parts.push(format!("{} {}", crate::i18n::tr_text("未保存"), screen.pending));
        }
        parts.join(" | ")
    }

    pub fn draw(&mut self, screen: &Screen, state: &mut ViewState) {
        let (cols, rows) = self.term.size();
        let ascii = self.term.mode.ascii;
        let theme = self.theme.clone();

        let mut header_h = 2usize;
        if screen.tabs.is_some() {
            header_h += 1;
        }
        if screen.subtitle.is_some() {
            header_h += 1;
        }
        let status_y = rows.saturating_sub(1);
        let message_y = rows.saturating_sub(2).max(status_y.saturating_sub(1));
        let body_y = header_h.min(message_y);
        let body_h = message_y.saturating_sub(body_y).max(1);

        if screen.selectable.is_empty() {
            state.selected = 0;
        } else if state.selected >= screen.selectable.len() {
            state.selected = screen.selectable.len() - 1;
        }
        let body_len = screen.body.len();
        let mut offset = state.offset.min(body_len.saturating_sub(1));
        if let Some(&line) = screen.selectable.get(state.selected) {
            if line < offset {
                offset = line;
            }
            if line >= offset + body_h {
                offset = line + 1 - body_h;
            }
        }
        let max_offset = body_len.saturating_sub(body_h);
        state.offset = offset.min(max_offset);

        let mut frame = Frame::new(cols, rows);
        frame.set_base(theme.text);
        frame.set_line(
            0,
            two_ends(
                &Line::styled(screen.title.clone(), theme.title),
                &Line::styled(self.status_right(screen), theme.title_right),
                cols,
                theme.text,
            ),
        );
        frame.set_line(1, rule_line(cols, &theme, ascii));

        let mut tabs_hits = Vec::new();
        let mut tabs_y = None;
        let mut y = 2usize;
        if let Some(tabs) = &screen.tabs {
            tabs_hits = tabs.draw(&mut frame, y, cols, &theme);
            tabs_y = Some(y);
            y += 1;
        }
        if let Some(subtitle) = &screen.subtitle {
            frame.set_line(y, Line::styled(format!("  {subtitle}"), theme.muted));
        }

        let mut visible = Vec::new();
        for row in 0..body_h {
            let index = state.offset + row;
            if index >= screen.body.len() {
                break;
            }
            let line = self.body_line(screen, state, index);
            frame.set_line(body_y + row, line);
            visible.push((index, body_y + row));
        }

        // 消息行：toast 优先，其次 screen.message。
        let toast_active = self
            .toast
            .as_ref()
            .map(|toast| toast.until > Instant::now())
            .unwrap_or(false);
        let message = if toast_active {
            self.toast
                .as_ref()
                .map(|toast| (toast.text.clone(), toast.tone))
        } else {
            screen.message.clone()
        };
        if let Some((text, tone)) = &message {
            let mut style = theme.text;
            style.fg = theme.tone(*tone).fg;
            let line = Line::styled(truncate(&format!("  {text}"), cols), style)
                .pad_to(cols, theme.text)
                .truncate(cols);
            frame.set_line(message_y, line);
        }

        let bar = StatusBar {
            left: None,
            hints: screen.hints.clone(),
            right: String::new(),
        };
        let bar_hits = bar.draw(&mut frame, status_y, cols, &theme);

        self.layout = Layout {
            body_h,
            status_y,
            visible,
            bar_hits,
            tab_hits: tabs_hits,
            tabs_y,
        };
        frame.flush(&mut self.term, &mut self.prev);
        self.modal_bg = frame;
        self.last_screen = Some(screen.clone());
    }

    /// 单行正文的最终样式：暂存斜体、选中反显、悬停高亮。
    ///
    /// 光标标记覆盖第 0 列，而不是前置插入：选中时其它内容不会右移。
    fn body_line(&self, screen: &Screen, state: &ViewState, index: usize) -> Line {
        let theme = &self.theme;
        let was_italic = screen.italic.binary_search(&index).is_ok();
        let mut line = screen.body[index].clone();
        if was_italic {
            line = line.italic();
        }
        let selected_line = screen.selectable.get(state.selected).copied();
        if selected_line == Some(index) {
            let marker = Line::styled(self.term.mode.marker(), theme.selected);
            line = line.splice(0, &marker, theme.selected);
            line = line.restyle(theme.selected).truncate(self.term.cols());
            if was_italic {
                line = line.italic();
            }
        } else if state.hover == Some(index) {
            line = line.restyle(theme.hover);
            if was_italic {
                line = line.italic();
            }
        }
        line
    }

    pub fn event(&mut self, screen: &Screen, state: &mut ViewState) -> UiEvent {
        let mut idle_since = Instant::now();
        loop {
            if self.term.refresh_size() {
                return UiEvent::Resize;
            }
            let timeout = match &self.toast {
                Some(toast) => {
                    let remain = toast.until.saturating_duration_since(Instant::now());
                    Some(remain.as_millis().min(200) as i32)
                }
                None => Some(200),
            };
            match self.term.read_event(timeout) {
                None => {
                    if self
                        .toast
                        .as_ref()
                        .map(|toast| toast.until <= Instant::now())
                        .unwrap_or(false)
                    {
                        self.toast = None;
                        return UiEvent::Tick;
                    }
                    if idle_since.elapsed() >= Duration::from_millis(IDLE_MS) {
                        idle_since = Instant::now();
                        return UiEvent::Tick;
                    }
                    continue;
                }
                Some(Event::Key(Key::Mouse(mouse))) => {
                    if let Some(event) = self.mouse(screen, state, mouse) {
                        return event;
                    }
                }
                Some(Event::Key(key)) => return UiEvent::Key(key),
                Some(Event::Resize) => return UiEvent::Resize,
                Some(Event::Tick) => return UiEvent::Tick,
                Some(Event::Unknown) => continue,
            }
        }
    }

    /// `custom_draw` 页面的事件入口：只做键位读取与底栏命中，不做列表导航。
    pub fn event_custom(&mut self, hints: &[Hint]) -> UiEvent {
        let mut idle_since = Instant::now();
        loop {
            if self.term.refresh_size() {
                return UiEvent::Resize;
            }
            match self.term.read_event(Some(200)) {
                None => {
                    if idle_since.elapsed() >= Duration::from_millis(IDLE_MS) {
                        return UiEvent::Tick;
                    }
                    continue;
                }
                Some(Event::Key(Key::Mouse(mouse))) => {
                    if mouse.kind == MouseKind::Press && mouse.wheel == 0 {
                        if mouse.y == self.term.rows().saturating_sub(1) {
                            let bar = StatusBar::from_hints(hints.to_vec());
                            if let Some(hit) =
                                bar.hits(self.term.cols()).into_iter().find(|hit| {
                                    mouse.x >= hit.start && mouse.x < hit.end
                                })
                            {
                                return UiEvent::Key(hit.key);
                            }
                        }
                        return UiEvent::Click(mouse.x, mouse.y);
                    }
                    if mouse.wheel != 0 {
                        return UiEvent::Scroll(mouse.wheel);
                    }
                    continue;
                }
                Some(Event::Key(key)) => return UiEvent::Key(key),
                Some(Event::Resize) => return UiEvent::Resize,
                Some(Event::Tick) => return UiEvent::Tick,
                Some(Event::Unknown) => continue,
            }
        }
    }

    fn mouse(&mut self, screen: &Screen, state: &mut ViewState, mouse: MouseEvent) -> Option<UiEvent> {
        match mouse.kind {
            MouseKind::Move => {
                let hover = self
                    .layout
                    .visible
                    .iter()
                    .find(|(_, row)| *row == mouse.y)
                    .map(|(index, _)| *index)
                    // 只有可选行显示悬停高亮：表头/说明行不接受悬停。
                    .filter(|index| screen.selectable.contains(index));
                if state.hover != hover {
                    state.hover = hover;
                    // 只重绘：差分刷新只会写变化的行，不惊动程序的数据加载。
                    if let Some(screen) = self.last_screen.clone() {
                        self.draw(&screen, state);
                    }
                }
                None
            }
            MouseKind::Release | MouseKind::Drag => None,
            MouseKind::Press => {
                if mouse.wheel != 0 {
                    let step = (mouse.wheel as i32) * 3;
                    if screen.selectable.is_empty() {
                        let body_len = screen.body.len();
                        let max = body_len.saturating_sub(self.layout.body_h);
                        let next = state.offset as i32 - step;
                        state.offset = next.clamp(0, max as i32) as usize;
                    } else {
                        let next = state.selected as i32 - step;
                        state.selected =
                            next.clamp(0, screen.selectable.len().saturating_sub(1) as i32) as usize;
                    }
                    return Some(UiEvent::Scroll(mouse.wheel));
                }
                if mouse.button == 2 {
                    return Some(UiEvent::Key(Key::Esc));
                }
                if mouse.y == self.layout.status_y {
                    return self
                        .layout
                        .bar_hits
                        .iter()
                        .find(|hit| mouse.x >= hit.start && mouse.x < hit.end)
                        .map(|hit| UiEvent::Key(hit.key))
                        .or(Some(UiEvent::Ignored));
                }
                if self.layout.tabs_y == Some(mouse.y) {
                    return self
                        .layout
                        .tab_hits
                        .iter()
                        .find(|hit| mouse.x >= hit.start && mouse.x < hit.end)
                        .map(|hit| UiEvent::Tab(hit.index))
                        .or(Some(UiEvent::Ignored));
                }
                let Some((body_index, _)) = self
                    .layout
                    .visible
                    .iter()
                    .find(|(_, row)| *row == mouse.y)
                    .copied()
                else {
                    return Some(UiEvent::Ignored);
                };
                let Some(position) = screen.selectable.iter().position(|line| *line == body_index)
                else {
                    return Some(UiEvent::Ignored);
                };
                let was = state.selected;
                state.selected = position;
                let now = Instant::now();
                let double = self
                    .last_click
                    .map(|(at, pos)| pos == position && now.duration_since(at) < Duration::from_millis(500))
                    .unwrap_or(false);
                if double || was == position {
                    self.last_click = None;
                    Some(UiEvent::Open(position))
                } else {
                    self.last_click = Some((now, position));
                    Some(UiEvent::Row(position))
                }
            }
        }
    }

    pub fn custom_draw<F: FnOnce(&mut Frame)>(&mut self, draw: F) {
        let (cols, rows) = self.term.size();
        let mut frame = Frame::new(cols, rows);
        frame.set_base(self.theme.text);
        draw(&mut frame);
        frame.flush(&mut self.term, &mut self.prev);
        self.modal_bg = frame;
        self.last_screen = None;
    }

    fn modal_rect(&self, width: usize, height: usize) -> Rect {
        let (cols, rows) = self.term.size();
        let w = width.min(cols.saturating_sub(2)).max(10);
        let h = height.min(rows.saturating_sub(2)).max(4);
        Rect::new((cols - w) / 2, (rows - h) / 2, w, h)
    }

    /// 模态框的底图：优先复用最近一帧普通页面；尺寸不符时新建空帧。
    fn modal_base(&self) -> Frame {
        let (cols, rows) = self.term.size();
        if self.modal_bg.width == cols && self.modal_bg.height == rows {
            self.modal_bg.clone()
        } else {
            Frame::new(cols, rows)
        }
    }

    fn flush_modal(&mut self, frame: &Frame) {
        frame.flush(&mut self.term, &mut self.prev);
    }

    /// 通用确认框：`ok_label` / `cancel_label` 必须写明后果（例如“停止”“取消”）。
    pub fn confirm_buttons(
        &mut self,
        title: &str,
        message: &str,
        danger: bool,
        ok_label: &str,
        cancel_label: &str,
        default: ConfirmDefault,
    ) -> bool {
        let (cols, _) = self.term.size();
        let max_w = cols.saturating_sub(2).max(24);
        let w = width(message)
            .max(width(title))
            .saturating_add(6)
            .min(max_w)
            .max(24);
        let lines = wrap(message, w.saturating_sub(6));
        let rect = self.modal_rect(w, lines.len() + 6);
        let base = self.modal_base();
        let ok = format!("[ {ok_label} ]");
        let cancel = format!("[ {cancel_label} ]");
        let total = width(&ok) + 3 + width(&cancel);
        let bx = rect.x + rect.w.saturating_sub(total) / 2;
        let by = rect.bottom().saturating_sub(2);
        // 0 = ok, 1 = cancel
        let mut selected = match default {
            ConfirmDefault::Cancel => 1usize,
            ConfirmDefault::Confirm => 0usize,
        };
        loop {
            let mut frame = base.clone();
            let theme = self.theme.clone();
            frame.boxed(
                rect,
                title,
                theme.dialog,
                theme.dialog_title,
                self.term.mode.ascii,
            );
            for (index, line) in lines.iter().enumerate() {
                frame.text(rect.x + 2, rect.y + 2 + index, line, theme.dialog);
            }
            let ok_style = if selected == 0 {
                if danger { theme.button_danger } else { theme.button_focus }
            } else {
                theme.button
            };
            let cancel_style = if selected == 1 {
                theme.button_focus
            } else {
                theme.button
            };
            frame.text(bx, by, &ok, ok_style);
            frame.text(bx + width(&ok) + 3, by, &cancel, cancel_style);
            self.flush_modal(&frame);
            match self.term.read_key() {
                Key::Left | Key::Right | Key::Tab | Key::BackTab => selected ^= 1,
                Key::Enter => {
                    self.invalidate();
                    return selected == 0;
                }
                Key::Esc | Key::CtrlC => {
                    self.invalidate();
                    return false;
                }
                Key::Char('y') | Key::Char('Y') => {
                    self.invalidate();
                    return true;
                }
                Key::Char('n') | Key::Char('N') => {
                    self.invalidate();
                    return false;
                }
                Key::Mouse(mouse) if mouse.kind == MouseKind::Move => {
                    if mouse.y == by {
                        if mouse.x >= bx && mouse.x < bx + width(&ok) {
                            selected = 0;
                        } else if mouse.x >= bx + width(&ok) + 3
                            && mouse.x < bx + width(&ok) + 3 + width(&cancel)
                        {
                            selected = 1;
                        }
                    }
                }
                Key::Mouse(mouse) if mouse.kind == MouseKind::Press && mouse.wheel == 0 => {
                    if mouse.y == by {
                        if mouse.x >= bx && mouse.x < bx + width(&ok) {
                            self.invalidate();
                            return true;
                        }
                        if mouse.x >= bx + width(&ok) + 3
                            && mouse.x < bx + width(&ok) + 3 + width(&cancel)
                        {
                            self.invalidate();
                            return false;
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// 危险动作确认：默认聚焦“取消”。
    pub fn confirm(&mut self, title: &str, message: &str, danger: bool) -> bool {
        self.confirm_buttons(title, message, danger, "确认", "取消", ConfirmDefault::Cancel)
    }

    pub fn alert(&mut self, title: &str, message: &str) {
        let (cols, _) = self.term.size();
        let max_w = cols.saturating_sub(2).max(24);
        let w = width(message)
            .max(width(title))
            .saturating_add(6)
            .min(max_w)
            .max(24);
        let lines = wrap(message, w.saturating_sub(6));
        let rect = self.modal_rect(w, lines.len() + 6);
        let base = self.modal_base();
        loop {
            let mut frame = base.clone();
            let theme = self.theme.clone();
            frame.boxed(
                rect,
                title,
                theme.dialog,
                theme.dialog_title,
                self.term.mode.ascii,
            );
            for (index, line) in lines.iter().enumerate() {
                frame.text(rect.x + 2, rect.y + 2 + index, line, theme.dialog);
            }
            let ok = "[ OK ]";
            let bx = rect.x + rect.w.saturating_sub(width(ok)) / 2;
            let by = rect.bottom().saturating_sub(2);
            frame.text(bx, by, ok, theme.button_focus);
            self.flush_modal(&frame);
            match self.term.read_key() {
                Key::Enter | Key::Esc | Key::CtrlC | Key::Char(' ') => {
                    self.invalidate();
                    return;
                }
                Key::Mouse(mouse) if mouse.kind == MouseKind::Press && mouse.wheel == 0 => {
                    if mouse.y == by && mouse.x >= bx && mouse.x < bx + width(ok) {
                        self.invalidate();
                        return;
                    }
                }
                _ => {}
            }
        }
    }

    pub fn prompt(&mut self, title: &str, label: &str, initial: &str) -> Option<String> {
        self.prompt_with(title, label, initial, &|_| PromptCheck::Ok)
    }

    /// 带校验的输入框：`Error` 阻止提交，`Warn` 允许提交但显示黄字。
    pub fn prompt_with(
        &mut self,
        title: &str,
        label: &str,
        initial: &str,
        check: &dyn Fn(&str) -> PromptCheck,
    ) -> Option<String> {
        let (cols, _) = self.term.size();
        let w = (width(label) + 24).max(44).min(cols.saturating_sub(2));
        let rect = self.modal_rect(w, 8);
        let base = self.modal_base();
        let mut value: Vec<char> = initial.chars().collect();
        let mut cursor = value.len();
        let mut scroll = 0usize;
        loop {
            let avail = rect.w.saturating_sub(4);
            scroll = scroll.min(value.len());
            while scroll < cursor
                && width(&value[scroll..cursor].iter().collect::<String>())
                    > avail.saturating_sub(1)
            {
                scroll += 1;
            }
            if scroll > cursor {
                scroll = cursor;
            }
            let shown: String = value[scroll..].iter().collect();
            let cursor_x = width(&value[scroll..cursor].iter().collect::<String>());
            let current: String = value.iter().collect();
            let state = check(&current);

            let mut frame = base.clone();
            let theme = self.theme.clone();
            frame.boxed(
                rect,
                title,
                theme.dialog,
                theme.dialog_title,
                self.term.mode.ascii,
            );
            frame.text(rect.x + 2, rect.y + 2, label, theme.muted);
            frame.fill(
                Rect::new(rect.x + 2, rect.y + 3, rect.w.saturating_sub(4), 1),
                theme.input,
            );
            frame.text(rect.x + 2, rect.y + 3, &truncate(&shown, avail), theme.input);
            let note_y = rect.y + 4;
            match &state {
                PromptCheck::Ok => {}
                PromptCheck::Warn(text) => {
                    frame.text(
                        rect.x + 2,
                        note_y,
                        &truncate(&format!("! {text}"), avail),
                        theme.warn,
                    );
                }
                PromptCheck::Error(text) => {
                    frame.text(
                        rect.x + 2,
                        note_y,
                        &truncate(&format!("x {text}"), avail),
                        theme.error,
                    );
                }
            }
            frame.text(
                rect.x + 2,
                rect.y + 6,
                "Enter 确认   Esc 取消",
                theme.muted,
            );
            frame.cursor(rect.x + 2 + cursor_x, rect.y + 3);
            self.flush_modal(&frame);

            match self.term.read_key() {
                Key::Enter => {
                    if matches!(state, PromptCheck::Error(_)) {
                        continue;
                    }
                    self.invalidate();
                    return Some(current);
                }
                Key::Esc | Key::CtrlC => {
                    self.invalidate();
                    return None;
                }
                Key::Backspace => {
                    if cursor > 0 {
                        value.remove(cursor - 1);
                        cursor -= 1;
                    }
                }
                Key::Delete => {
                    if cursor < value.len() {
                        value.remove(cursor);
                    }
                }
                Key::Left => cursor = cursor.saturating_sub(1),
                Key::Right => cursor = (cursor + 1).min(value.len()),
                Key::Home => cursor = 0,
                Key::End => cursor = value.len(),
                Key::Ctrl(b'u') => {
                    value.clear();
                    cursor = 0;
                    scroll = 0;
                }
                Key::Ctrl(b'w') => {
                    while cursor > 0 && value[cursor - 1] == ' ' {
                        value.remove(cursor - 1);
                        cursor -= 1;
                    }
                    while cursor > 0 && value[cursor - 1] != ' ' {
                        value.remove(cursor - 1);
                        cursor -= 1;
                    }
                }
                Key::Char(ch) => {
                    value.insert(cursor, ch);
                    cursor += 1;
                }
                Key::Mouse(mouse) if mouse.kind == MouseKind::Press && mouse.wheel == 0 => {
                    if mouse.y == rect.y + 3 && mouse.x >= rect.x + 2 && mouse.x < rect.right() - 2 {
                        let target = mouse.x - (rect.x + 2);
                        let mut used = 0usize;
                        let mut index = scroll;
                        for ch in &value[scroll..] {
                            let cw = crate::text::char_width(*ch);
                            if used + cw > target {
                                break;
                            }
                            used += cw;
                            index += 1;
                        }
                        cursor = index;
                    }
                }
                _ => {}
            }
        }
    }

    /// 单列选择器：返回选中下标。`Esc` 返回 `None`。
    pub fn pick(&mut self, title: &str, options: &[String], current: Option<usize>) -> Option<usize> {
        if options.is_empty() {
            return None;
        }
        let (cols, _) = self.term.size();
        let max_w = cols.saturating_sub(2).max(24);
        let w = options
            .iter()
            .map(|option| width(option))
            .max()
            .unwrap_or(10)
            .max(width(title))
            .saturating_add(8)
            .min(max_w)
            .max(24);
        let visible = options.len().min(self.term.rows().saturating_sub(6)).max(1);
        let rect = self.modal_rect(w, visible + 4);
        let base = self.modal_base();
        let mut selected = current.unwrap_or(0).min(options.len() - 1);
        let mut offset = 0usize;
        loop {
            if selected < offset {
                offset = selected;
            }
            if selected >= offset + visible {
                offset = selected + 1 - visible;
            }
            let mut frame = base.clone();
            let theme = self.theme.clone();
            frame.boxed(
                rect,
                title,
                theme.dialog,
                theme.dialog_title,
                self.term.mode.ascii,
            );
            for row in 0..visible {
                let index = offset + row;
                if index >= options.len() {
                    break;
                }
                let y = rect.y + 1 + row;
                let style = if index == selected {
                    theme.button_focus
                } else {
                    theme.dialog
                };
                let marker = if index == selected { ">" } else { " " };
                let text = format!(
                    "{marker} {}",
                    truncate(&options[index], rect.w.saturating_sub(6))
                );
                frame.fill(Rect::new(rect.x + 1, y, rect.w.saturating_sub(2), 1), style);
                frame.text(rect.x + 2, y, &text, style);
            }
            frame.text(
                rect.x + 2,
                rect.bottom().saturating_sub(2),
                "Enter 选择   Esc 取消",
                theme.muted,
            );
            self.flush_modal(&frame);
            match self.term.read_key() {
                Key::Enter => {
                    self.invalidate();
                    return Some(selected);
                }
                Key::Esc | Key::CtrlC => {
                    self.invalidate();
                    return None;
                }
                Key::Up | Key::Char('k') => selected = selected.saturating_sub(1),
                Key::Down | Key::Char('j') => {
                    selected = (selected + 1).min(options.len() - 1);
                }
                Key::Home => selected = 0,
                Key::End => selected = options.len() - 1,
                Key::PageUp => selected = selected.saturating_sub(visible),
                Key::PageDown => selected = (selected + visible).min(options.len() - 1),
                Key::Mouse(mouse) if mouse.kind == MouseKind::Press && mouse.wheel != 0 => {
                    let delta = (mouse.wheel as isize) * 1;
                    let next = selected as isize - delta;
                    selected = next.clamp(0, (options.len() - 1) as isize) as usize;
                }
                Key::Mouse(mouse) if mouse.kind == MouseKind::Press && mouse.wheel == 0 => {
                    if mouse.y > rect.y && mouse.y < rect.bottom().saturating_sub(2) {
                        let index = offset + (mouse.y - rect.y - 1);
                        if index < options.len() {
                            self.invalidate();
                            return Some(index);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    pub fn help(&mut self, title: &str, entries: &[(&str, &str)]) {
        let theme = self.theme.clone();
        let mut lines: Vec<Line> = Vec::new();
        lines.push(Line::new());
        for (key, desc) in entries {
            lines.push(Line::styled(
                format!("  {}  {}", pad(key, 14), desc),
                theme.text,
            ));
        }
        lines.push(Line::new());
        let max_width = lines.iter().map(Line::width).max().unwrap_or(20).saturating_add(6);
        let (cols, rows) = self.term.size();
        let w = max_width.min(cols.saturating_sub(2)).max(30);
        let rect = self.modal_rect(w, (lines.len() + 5).min(rows.saturating_sub(2)));
        let visible = rect.h.saturating_sub(4).max(1);
        let base = self.modal_base();
        let mut offset = 0usize;
        loop {
            let mut frame = base.clone();
            frame.boxed(
                rect,
                title,
                theme.dialog,
                theme.dialog_title,
                self.term.mode.ascii,
            );
            for row in 0..visible {
                let index = offset + row;
                if index >= lines.len() {
                    break;
                }
                let line = lines[index].truncate(rect.w.saturating_sub(4));
                frame.put(rect.x + 2, rect.y + 1 + row, &line);
            }
            frame.text(
                rect.x + 2,
                rect.bottom().saturating_sub(2),
                "↑/↓ PgUp/PgDn 滚动   Enter/Esc 关闭",
                theme.muted,
            );
            self.flush_modal(&frame);
            match self.term.read_key() {
                Key::Enter | Key::Esc | Key::CtrlC => {
                    self.invalidate();
                    return;
                }
                Key::Up | Key::Char('k') => offset = offset.saturating_sub(1),
                Key::Down | Key::Char('j') => {
                    offset = (offset + 1).min(lines.len().saturating_sub(visible))
                }
                Key::PageUp => offset = offset.saturating_sub(visible),
                Key::PageDown => {
                    offset = (offset + visible).min(lines.len().saturating_sub(visible))
                }
                Key::Home => offset = 0,
                Key::End => offset = lines.len().saturating_sub(visible),
                Key::Mouse(mouse) if mouse.kind == MouseKind::Press && mouse.wheel != 0 => {
                    let step = visible as i32 / 2;
                    let delta = (mouse.wheel as i32) * step;
                    offset = (offset as i32 - delta).clamp(0, lines.len().saturating_sub(visible) as i32)
                        as usize;
                }
                _ => {}
            }
        }
    }
}
