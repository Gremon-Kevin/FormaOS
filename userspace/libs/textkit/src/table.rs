//! 通用字符表格：列宽（固定/弹性）、对齐、CJK 显示宽度、行选中/斜体。

use crate::frame::Line;
use crate::style::{Style, Theme, Tone};
use crate::text::truncate;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Left,
    Right,
    Center,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColWidth {
    Fixed(usize),
    Flex(u16),
}

#[derive(Clone, Copy, Debug)]
pub struct Column {
    pub title: &'static str,
    pub width: ColWidth,
    pub align: Align,
}

impl Column {
    pub const fn new(title: &'static str, width: ColWidth, align: Align) -> Self {
        Self { title, width, align }
    }

    pub const fn fixed(title: &'static str, width: usize) -> Self {
        Self::new(title, ColWidth::Fixed(width), Align::Left)
    }

    pub const fn right(title: &'static str, width: usize) -> Self {
        Self::new(title, ColWidth::Fixed(width), Align::Right)
    }

    pub const fn flex(title: &'static str, weight: u16) -> Self {
        Self::new(title, ColWidth::Flex(weight), Align::Left)
    }

    pub const fn align(mut self, align: Align) -> Self {
        self.align = align;
        self
    }
}

#[derive(Clone, Debug)]
pub struct Row {
    pub cells: Vec<String>,
    pub selectable: bool,
    pub italic: bool,
    pub tone: Tone,
}

impl Row {
    pub fn new(cells: Vec<String>) -> Self {
        Self { cells, selectable: true, italic: false, tone: Tone::Normal }
    }

    pub fn plain(cells: Vec<String>) -> Self {
        Self { cells, selectable: false, italic: false, tone: Tone::Normal }
    }

    pub fn italic(mut self) -> Self {
        self.italic = true;
        self
    }

    pub fn selectable(mut self, value: bool) -> Self {
        self.selectable = value;
        self
    }

    pub fn tone(mut self, tone: Tone) -> Self {
        self.tone = tone;
        self
    }
}

pub struct Table {
    columns: Vec<Column>,
    rows: Vec<Row>,
    header: bool,
    rule: bool,
    indent: usize,
    empty: Option<String>,
}

#[derive(Default)]
pub struct TableRender {
    pub lines: Vec<Line>,
    pub selectable: Vec<usize>,
    pub italic: Vec<usize>,
    pub widths: Vec<usize>,
}

impl Table {
    pub fn new(columns: Vec<Column>) -> Self {
        Self {
            columns,
            rows: Vec::new(),
            header: true,
            rule: false,
            indent: 2,
            empty: None,
        }
    }

    pub fn header(mut self, value: bool) -> Self {
        self.header = value;
        self
    }

    pub fn rule(mut self, value: bool) -> Self {
        self.rule = value;
        self
    }

    pub fn indent(mut self, value: usize) -> Self {
        self.indent = value;
        self
    }

    pub fn empty(mut self, text: impl Into<String>) -> Self {
        self.empty = Some(text.into());
        self
    }

    pub fn row(mut self, row: Row) -> Self {
        self.rows.push(row);
        self
    }

    pub fn rows(mut self, rows: impl IntoIterator<Item = Row>) -> Self {
        self.rows.extend(rows);
        self
    }

    fn column_widths(&self, total: usize) -> Vec<usize> {
        let gap = if self.columns.len() > 1 { 2 } else { 0 };
        let available = total
            .saturating_sub(self.indent + gap * self.columns.len().saturating_sub(1));
        let fixed: usize = self
            .columns
            .iter()
            .map(|c| match c.width {
                ColWidth::Fixed(w) => w,
                ColWidth::Flex(_) => 0,
            })
            .sum();
        let flex_weight: u32 = self
            .columns
            .iter()
            .map(|c| match c.width {
                ColWidth::Flex(w) => w.max(1) as u32,
                ColWidth::Fixed(_) => 0,
            })
            .sum();
        let flex_space = available.saturating_sub(fixed);
        let mut widths = Vec::with_capacity(self.columns.len());
        let mut used_flex = 0usize;
        for (i, column) in self.columns.iter().enumerate() {
            let w = match column.width {
                ColWidth::Fixed(w) => w,
                ColWidth::Flex(weight) => {
                    let w = if flex_weight == 0 {
                        0
                    } else {
                        (flex_space as u32 * weight.max(1) as u32 / flex_weight) as usize
                    };
                    if i + 1 == self.columns.len() {
                        flex_space.saturating_sub(used_flex)
                    } else {
                        w.max(4)
                    }
                }
            };
            if matches!(column.width, ColWidth::Flex(_)) {
                used_flex += w;
            }
            widths.push(w);
        }
        widths
    }

    pub fn render(&self, total: usize, theme: &Theme, ascii: bool) -> TableRender {
        let widths = self.column_widths(total);
        let mut out = TableRender { widths: widths.clone(), ..Default::default() };
        let gap = if widths.len() > 1 { "  " } else { "" };
        let push_cells = |cells: &[String], align_from_columns: bool, style: Style| -> Line {
            let mut line = Line::new();
            for i in 0..widths.len() {
                if i > 0 {
                    line.push_styled(gap, style);
                }
                let cell = cells.get(i).map(String::as_str).unwrap_or("");
                let align = if align_from_columns {
                    self.columns[i].align
                } else {
                    Align::Left
                };
                line.push_styled(&pad_cell(cell, widths[i], align), style);
            }
            line
        };
        if self.header {
            let titles: Vec<String> = self
                .columns
                .iter()
                .map(|c| c.title.to_string())
                .collect();
            let mut line = Line::styled(" ".repeat(self.indent), theme.table_header);
            line.extend(&push_cells(&titles, true, theme.table_header));
            line = line.pad_to(total, theme.table_header).truncate(total);
            out.lines.push(line);
        }
        if self.rule {
            out.lines.push(Line::styled(
                format!(
                    "{}{}",
                    " ".repeat(self.indent),
                    std::iter::repeat(if ascii { '-' } else { '─' })
                        .take(total.saturating_sub(self.indent))
                        .collect::<String>()
                ),
                theme.table_rule,
            ));
        }
        if self.rows.is_empty() {
            if let Some(empty) = &self.empty {
                out.lines.push(Line::styled(
                    format!(
                        "{}{}",
                        " ".repeat(self.indent),
                        truncate(empty, total.saturating_sub(self.indent))
                    ),
                    theme.muted,
                ));
            }
            return out;
        }
        for row in &self.rows {
            let index = out.lines.len();
            if row.selectable {
                out.selectable.push(index);
            }
            if row.italic {
                out.italic.push(index);
            }
            let style = theme.tone(row.tone);
            let mut line = Line::styled(" ".repeat(self.indent), style);
            line.extend(&push_cells(&row.cells, true, style));
            line = line.pad_to(total, style).truncate(total);
            if row.italic {
                line = line.italic();
            }
            out.lines.push(line);
        }
        out
    }
}

fn pad_cell(text: &str, width: usize, align: Align) -> String {
    let text = truncate(text, width);
    let used = crate::text::width(&text);
    if used >= width {
        return text;
    }
    let pad = width - used;
    match align {
        Align::Left => format!("{text}{}", " ".repeat(pad)),
        Align::Right => format!("{}{text}", " ".repeat(pad)),
        Align::Center => {
            let left = pad / 2;
            format!("{}{text}{}", " ".repeat(left), " ".repeat(pad - left))
        }
    }
}
