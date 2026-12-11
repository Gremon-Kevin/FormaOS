//! 带样式的行缓冲、矩形区域与差分刷新。

use crate::style::{Style, Theme};
use crate::term::Terminal;
use crate::text::{char_width, width};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
    pub text: String,
    pub style: Style,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Line {
    pub spans: Vec<Span>,
}

impl Line {
    pub fn new() -> Self {
        Self { spans: Vec::new() }
    }

    pub fn plain(text: impl Into<String>) -> Self {
        let text = text.into();
        let mut line = Self::new();
        line.push(&text);
        line
    }

    pub fn styled(text: impl Into<String>, style: Style) -> Self {
        let mut line = Self::new();
        line.push_styled(&text.into(), style);
        line
    }

    pub fn push(&mut self, text: &str) {
        self.push_styled(text, Style::new());
    }

    pub fn push_styled(&mut self, text: &str, style: Style) {
        if text.is_empty() {
            return;
        }
        if let Some(last) = self.spans.last_mut() {
            if last.style == style {
                last.text.push_str(text);
                return;
            }
        }
        self.spans.push(Span { text: text.to_string(), style });
    }

    pub fn extend(&mut self, other: &Line) {
        for span in &other.spans {
            self.push_styled(&span.text, span.style);
        }
    }

    pub fn width(&self) -> usize {
        self.spans.iter().map(|span| width(&span.text)).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.width() == 0
    }

    pub fn truncate(&self, target: usize) -> Line {
        self.slice(0, target)
    }

    pub fn slice(&self, start: usize, max: usize) -> Line {
        let mut out = Line::new();
        let mut col = 0usize;
        let mut used = 0usize;
        for span in &self.spans {
            let mut buf = String::new();
            for ch in span.text.chars() {
                if ch == '\x1b' {
                    continue;
                }
                let w = char_width(ch);
                if col < start {
                    col += w;
                    continue;
                }
                if used + w > max {
                    if !buf.is_empty() {
                        out.push_styled(&buf, span.style);
                    }
                    return out;
                }
                buf.push(ch);
                used += w;
                col += w;
            }
            if !buf.is_empty() {
                out.push_styled(&buf, span.style);
            }
        }
        out
    }

    pub fn pad_to(&self, target: usize, style: Style) -> Line {
        let mut out = self.clone();
        let used = out.width();
        if used < target {
            out.push_styled(&" ".repeat(target - used), style);
        }
        out
    }

    pub fn restyle(&self, style: Style) -> Line {
        Line {
            spans: self
                .spans
                .iter()
                .map(|span| Span { text: span.text.clone(), style })
                .collect(),
        }
    }

    pub fn italic(&self) -> Line {
        Line {
            spans: self
                .spans
                .iter()
                .map(|span| Span { text: span.text.clone(), style: span.style.with_italic() })
                .collect(),
        }
    }

    pub fn underline(&self) -> Line {
        Line {
            spans: self
                .spans
                .iter()
                .map(|span| Span { text: span.text.clone(), style: span.style.with_underline() })
                .collect(),
        }
    }

    pub fn splice(&self, x: usize, other: &Line, base: Style) -> Line {
        let mut out = self.slice(0, x);
        let left_w = out.width();
        if left_w < x {
            out.push_styled(&" ".repeat(x - left_w), base);
        }
        out.extend(other);
        let end = x + other.width();
        let right = self.slice(end, usize::MAX);
        let cur = out.width();
        if cur < end {
            out.push_styled(&" ".repeat(end - cur), base);
        }
        out.extend(&right);
        out
    }

    pub fn render(&self, color: bool) -> String {
        let mut out = String::with_capacity(self.width() + 16);
        for span in &self.spans {
            if span.text.is_empty() {
                continue;
            }
            span.style.write_prefix(color, &mut out);
            out.push_str(&span.text);
            span.style.write_suffix(&mut out);
        }
        if color || !self.spans.iter().all(|span| span.style.is_plain()) {
            out.push_str("\x1b[0m");
        }
        out
    }
}

impl From<&str> for Line {
    fn from(text: &str) -> Self {
        Line::plain(text)
    }
}

impl From<String> for Line {
    fn from(text: String) -> Self {
        Line::plain(text)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
}

impl Rect {
    pub const fn new(x: usize, y: usize, w: usize, h: usize) -> Self {
        Self { x, y, w, h }
    }

    pub fn right(&self) -> usize {
        self.x + self.w
    }

    pub fn bottom(&self) -> usize {
        self.y + self.h
    }

    pub fn contains(&self, x: usize, y: usize) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }

    pub fn inset(&self, dx: usize, dy: usize) -> Rect {
        Rect {
            x: self.x + dx,
            y: self.y + dy,
            w: self.w.saturating_sub(dx * 2),
            h: self.h.saturating_sub(dy * 2),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Frame {
    pub width: usize,
    pub height: usize,
    rows: Vec<Line>,
    cursor: Option<(usize, usize)>,
    base: Style,
}

impl Frame {
    pub fn new(width: usize, height: usize) -> Frame {
        let width = width.max(1);
        let height = height.max(1);
        Frame {
            width,
            height,
            rows: vec![Line::new(); height],
            cursor: None,
            base: Style::new(),
        }
    }

    pub fn set_base(&mut self, style: Style) {
        self.base = style;
    }

    pub fn clear(&mut self) {
        self.rows = vec![Line::new(); self.height];
        self.cursor = None;
    }

    pub fn set_line(&mut self, y: usize, line: Line) {
        if let Some(slot) = self.rows.get_mut(y) {
            *slot = line;
        }
    }

    pub fn text(&mut self, x: usize, y: usize, text: &str, style: Style) {
        if y >= self.height {
            return;
        }
        let line = Line::styled(text, style);
        let row = &self.rows[y];
        self.rows[y] = row.splice(x, &line, self.base);
    }

    pub fn put(&mut self, x: usize, y: usize, line: &Line) {
        if y >= self.height {
            return;
        }
        let row = &self.rows[y];
        self.rows[y] = row.splice(x, line, self.base);
    }

    pub fn fill(&mut self, rect: Rect, style: Style) {
        let line = Line::styled(" ".repeat(rect.w), style);
        for y in rect.y..rect.bottom().min(self.height) {
            self.put(rect.x, y, &line);
        }
    }

    pub fn hline(&mut self, x: usize, y: usize, len: usize, style: Style, ch: char) {
        let text: String = std::iter::repeat(ch).take(len).collect();
        self.text(x, y, &text, style);
    }

    pub fn vline(&mut self, x: usize, y: usize, len: usize, style: Style, ch: char) {
        let text = ch.to_string();
        for row in y..(y + len).min(self.height) {
            self.text(x, row, &text, style);
        }
    }

    /// 弹窗边框。`--ascii` 用 `+ - |`，否则用制表符（字体已换成终端字体）。
    pub fn boxed(&mut self, rect: Rect, title: &str, style: Style, title_style: Style, ascii: bool) {
        if rect.w < 2 || rect.h < 2 {
            return;
        }
        let (tl, tr, bl, br, h, v) = if ascii {
            ('+', '+', '+', '+', '-', '|')
        } else {
            ('┌', '┐', '└', '┘', '─', '│')
        };
        self.fill(rect, style);
        self.hline(rect.x + 1, rect.y, rect.w - 2, style, h);
        self.hline(rect.x + 1, rect.bottom() - 1, rect.w - 2, style, h);
        self.vline(rect.x, rect.y + 1, rect.h - 2, style, v);
        self.vline(rect.right() - 1, rect.y + 1, rect.h - 2, style, v);
        self.text(rect.x, rect.y, &tl.to_string(), style);
        self.text(rect.right() - 1, rect.y, &tr.to_string(), style);
        self.text(rect.x, rect.bottom() - 1, &bl.to_string(), style);
        self.text(rect.right() - 1, rect.bottom() - 1, &br.to_string(), style);
        if !title.is_empty() && rect.w > 4 {
            let label = format!(" {title} ");
            let label = crate::text::truncate(&label, rect.w.saturating_sub(4));
            self.text(rect.x + 2, rect.y, &label, title_style);
        }
    }

    pub fn cursor(&mut self, x: usize, y: usize) {
        if x < self.width && y < self.height {
            self.cursor = Some((x, y));
        }
    }

    pub fn hide_cursor(&mut self) {
        self.cursor = None;
    }

    pub fn flush(&self, term: &mut Terminal, prev: &mut Frame) {
        let mut out = String::with_capacity(self.width * 4 + 32);
        if prev.width != self.width || prev.height != self.height {
            out.push_str("\x1b[2J");
            *prev = Frame::new(self.width, self.height);
        }
        let color = term.mode.color;
        for y in 0..self.height {
            let next = &self.rows[y];
            let old = &prev.rows[y];
            if next == old {
                continue;
            }
            out.push_str(&format!("\x1b[{};1H", y + 1));
            out.push_str(&next.render(color));
            out.push_str("\x1b[K");
        }
        if let Some((x, y)) = self.cursor {
            out.push_str(&format!("\x1b[{};{}H\x1b[?25h", y + 1, x + 1));
        } else {
            out.push_str("\x1b[?25l");
        }
        term.write(&out);
        *prev = self.clone();
    }
}

pub fn two_ends(left: &Line, right: &Line, total: usize, fill: Style) -> Line {
    let lw = left.width();
    let rw = right.width();
    if lw + rw + 1 >= total {
        let mut out = left.truncate(total.saturating_sub(rw + 1));
        let used = out.width();
        if used + rw < total {
            out.push_styled(&" ".repeat(total - used - rw), fill);
        }
        out.extend(right);
        return out;
    }
    let mut out = left.clone();
    out.push_styled(&" ".repeat(total - lw - rw), fill);
    out.extend(right);
    out
}

pub fn rule_line(len: usize, theme: &Theme, ascii: bool) -> Line {
    Line::styled(
        std::iter::repeat(if ascii { '-' } else { '─' })
            .take(len)
            .collect::<String>(),
        theme.table_rule,
    )
}
