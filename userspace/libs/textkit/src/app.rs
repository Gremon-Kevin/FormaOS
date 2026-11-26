//! 页面绘制、列表导航、鼠标命中与模态框。

use std::time::{Duration, Instant};

use crate::event::{Event, Key, MouseEvent, MouseKind};
use crate::frame::{rule_line, two_ends, Frame, Line, Rect};
use crate::style::{RenderMode, Theme, Tone};
use crate::term::Terminal;
use crate::text::{pad, truncate, width, wrap};
use crate::widgets::{BarHit, Hint, StatusBar, TabHit, Tabs};

const TOAST_MS: u64 = 4000;

#[derive(Clone, Debug, Default)]
pub struct Screen {
    pub title: String,
    pub right: String,
    pub tabs: Option<Tabs>,
    pub subtitle: Option<String>,
    pub body: Vec<Line>,
    pub selectable: Vec<usize>,
    pub italic: Vec<usize>,
    pub hints: Vec<Hint>,
    pub status: String,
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
    Scroll(i8),
    Resize,
    Tick,
    Ignored,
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
        let body_y = header_h.min(status_y);
        let body_h = status_y.saturating_sub(body_y).max(1);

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
                &Line::styled(screen.right.clone(), theme.title_right),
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
        let selected_line = screen.selectable.get(state.selected).copied();
        for row in 0..body_h {
            let index = state.offset + row;
            if index >= screen.body.len() {
                break;
            }
            let mut line = screen.body[index].clone();
            let was_italic = screen.italic.binary_search(&index).is_ok();
            if was_italic {
                line = line.italic();
            }
            if selected_line == Some(index) {
                let mut marked =
                    Line::styled(format!("{} ", self.term.mode.marker()), theme.selected);
                marked.extend(&line);
                line = marked.restyle(theme.selected).truncate(cols);
                if was_italic {
                    line = line.italic();
                }
            } else if state.hover == Some(index) {
                line = line.restyle(theme.hover);
                if was_italic {
                    line = line.italic();
                }
            }
            frame.set_line(body_y + row, line);
            visible.push((index, body_y + row));
        }

        let toast_active = self
            .toast
            .as_ref()
            .map(|toast| toast.until > Instant::now())
            .unwrap_or(false);
        let status_text = if toast_active {
            self.toast.as_ref().map(|toast| toast.text.clone()).unwrap_or_default()
        } else {
            screen.status.clone()
        };
        let bar = StatusBar {
            left: None,
            hints: screen.hints.clone(),
            right: status_text.clone(),
        };
        let bar_hits = bar.draw(&mut frame, status_y, cols, &theme);
        if toast_active {
            let right_w = width(&status_text);
            if right_w > 0 && right_w < cols {
                let mut style = theme.status;
                if let Some(toast) = &self.toast {
                    style.fg = theme.tone(toast.tone).fg;
                }
                frame.text(cols - right_w, status_y, &status_text, style);
            }
        }

        self.layout = Layout {
            body_h,
            status_y,
            visible,
            bar_hits,
            tab_hits: tabs_hits,
            tabs_y,
        };
        frame.flush(&mut self.term, &mut self.prev);
    }

    pub fn event(&mut self, screen: &Screen, state: &mut ViewState) -> UiEvent {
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

    fn mouse(&mut self, screen: &Screen, state: &mut ViewState, mouse: MouseEvent) -> Option<UiEvent> {
        match mouse.kind {
            MouseKind::Move => {
                let hover = self
                    .layout
                    .visible
                    .iter()
                    .find(|(_, row)| *row == mouse.y)
                    .map(|(index, _)| *index);
                if state.hover != hover {
                    state.hover = hover;
                    return Some(UiEvent::Ignored);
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
                        .map(|hit| {
                            let code = b'1' + (hit.index.min(8) as u8);
                            UiEvent::Key(Key::Char(code as char))
                        })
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
    }

    fn modal_rect(&self, width: usize, height: usize) -> Rect {
        let (cols, rows) = self.term.size();
        let w = width.min(cols.saturating_sub(2)).max(10);
        let h = height.min(rows.saturating_sub(2)).max(4);
        Rect::new((cols - w) / 2, (rows - h) / 2, w, h)
    }

    fn flush_modal(&mut self, frame: &Frame) {
        frame.flush(&mut self.term, &mut self.prev);
    }

    pub fn confirm(&mut self, title: &str, message: &str, danger: bool) -> bool {
        let (cols, _) = self.term.size();
        let max_w = cols.saturating_sub(2).max(24);
        let w = width(message)
            .max(width(title))
            .saturating_add(6)
            .min(max_w)
            .max(24);
        let lines = wrap(message, w.saturating_sub(6));
        let rect = self.modal_rect(w, lines.len() + 6);
        let base = self.prev.clone();
        let mut selected = 1usize; // 0=Yes, 1=No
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
            let yes = "[ Yes ]";
            let no = "[ No ]";
            let total = width(yes) + 3 + width(no);
            let bx = rect.x + rect.w.saturating_sub(total) / 2;
            let by = rect.bottom().saturating_sub(2);
            let yes_style = if selected == 0 {
                if danger { theme.button_danger } else { theme.button_focus }
            } else {
                theme.button
            };
            let no_style = if selected == 1 {
                theme.button_focus
            } else {
                theme.button
            };
            frame.text(bx, by, yes, yes_style);
            frame.text(bx + width(yes) + 3, by, no, no_style);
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
                        if mouse.x >= bx && mouse.x < bx + width(yes) {
                            selected = 0;
                        } else if mouse.x >= bx + width(yes) + 3
                            && mouse.x < bx + width(yes) + 3 + width(no)
                        {
                            selected = 1;
                        }
                    }
                }
                Key::Mouse(mouse) if mouse.kind == MouseKind::Press && mouse.wheel == 0 => {
                    if mouse.y == by {
                        if mouse.x >= bx && mouse.x < bx + width(yes) {
                            self.invalidate();
                            return true;
                        }
                        if mouse.x >= bx + width(yes) + 3
                            && mouse.x < bx + width(yes) + 3 + width(no)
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
        let base = self.prev.clone();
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
                Key::Enter | Key::Esc | Key::CtrlC => {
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
        let (cols, _) = self.term.size();
        let w = (width(label) + 24).max(44).min(cols.saturating_sub(2));
        let rect = self.modal_rect(w, 7);
        let base = self.prev.clone();
        let mut value: Vec<char> = initial.chars().collect();
        let mut cursor = value.len();
        let mut scroll = 0usize;
        loop {
            let avail = rect.w.saturating_sub(4);
            scroll = scroll.min(value.len());
            while scroll < cursor && width(&value[scroll..cursor].iter().collect::<String>()) > avail.saturating_sub(1) {
                scroll += 1;
            }
            if scroll > cursor {
                scroll = cursor;
            }
            let shown: String = value[scroll..].iter().collect();
            let cursor_x = width(&value[scroll..cursor].iter().collect::<String>());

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
            frame.fill(Rect::new(rect.x + 2, rect.y + 3, rect.w.saturating_sub(4), 1), theme.input);
            frame.text(rect.x + 2, rect.y + 3, &truncate(&shown, avail), theme.input);
            frame.text(
                rect.x + 2,
                rect.y + 5,
                "Enter 确认   Esc 取消",
                theme.muted,
            );
            frame.cursor(rect.x + 2 + cursor_x, rect.y + 3);
            self.flush_modal(&frame);

            match self.term.read_key() {
                Key::Enter => {
                    self.invalidate();
                    return Some(value.iter().collect());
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
        let base = self.prev.clone();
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
