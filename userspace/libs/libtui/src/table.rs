//! 通用字符表格：列宽（固定/弹性）、对齐、CJK 显示宽度、行选中/斜体元数据。
//!
//! sysmgr/devmgr 等管理 TUI 共用同一套表格模型，避免页面各自用
//! `format!("{:<12}")` 拼空格导致中英文混排错位。

use crate::{truncate, width};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Left,
    Right,
    Center,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColWidth {
    /// 固定显示宽度（按终端单元格计，CJK=2）。
    Fixed(usize),
    /// 弹性列：按权重瓜分固定列之外的空间。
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
}

#[derive(Clone, Debug)]
pub struct Row {
    pub cells: Vec<String>,
    pub selectable: bool,
    pub italic: bool,
}

impl Row {
    pub fn new(cells: Vec<String>) -> Self {
        Self { cells, selectable: true, italic: false }
    }
    pub fn plain(cells: Vec<String>) -> Self {
        Self { cells, selectable: false, italic: false }
    }
    pub fn italic(mut self) -> Self {
        self.italic = true;
        self
    }
    pub fn selectable(mut self, value: bool) -> Self {
        self.selectable = value;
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
    pub lines: Vec<String>,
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
                    // 最后一个弹性列吃掉取整余数（只减已分配的弹性宽度，
                    // 不能减固定列总宽——否则会二次扣除，表格右半边留空）。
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

    pub fn render(&self, total: usize) -> TableRender {
        let widths = self.column_widths(total);
        let mut out = TableRender { widths: widths.clone(), ..Default::default() };
        let gap = if widths.len() > 1 { "  " } else { "" };
        let mut push_cells = |cells: &[String], align_from_columns: bool| -> String {
            let mut line = String::new();
            for i in 0..widths.len() {
                if i > 0 {
                    line.push_str(gap);
                }
                let cell = cells.get(i).map(String::as_str).unwrap_or("");
                let align = if align_from_columns {
                    self.columns[i].align
                } else {
                    Align::Left
                };
                line.push_str(&pad_cell(cell, widths[i], align));
            }
            line
        };
        if self.header {
            let titles: Vec<String> = self
                .columns
                .iter()
                .map(|c| c.title.to_string())
                .collect();
            out.lines.push(format!(
                "{}{}",
                " ".repeat(self.indent),
                push_cells(&titles, true)
            ));
        }
        if self.rule {
            out.lines.push(format!(
                "{}{}",
                " ".repeat(self.indent),
                "─".repeat(total.saturating_sub(self.indent))
            ));
        }
        if self.rows.is_empty() {
            if let Some(empty) = &self.empty {
                out.lines.push(format!(
                    "{}{}",
                    " ".repeat(self.indent),
                    truncate(empty, total.saturating_sub(self.indent))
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
            out.lines.push(format!(
                "{}{}",
                " ".repeat(self.indent),
                push_cells(&row.cells, true)
            ));
        }
        out
    }
}

fn pad_cell(text: &str, width: usize, align: Align) -> String {
    let text = truncate(text, width);
    let used = width_of(&text);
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

fn width_of(text: &str) -> usize {
    width(text)
}
