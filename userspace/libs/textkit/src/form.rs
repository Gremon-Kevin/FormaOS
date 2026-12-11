//! 详情页字段表：文本 / 整数 / 布尔 / 选择 / 动作 / 只读。
//!
//! 字段表只描述“这一行是什么”，不持有业务状态；修改由程序在
//! `FieldAction` 上处理后写回自己的暂存区。

use crate::app::{App, PromptCheck};
use crate::frame::Line;
use crate::style::{Style, Theme};
use crate::table::{Align, ColWidth, Column};
use crate::text::{truncate, width};

#[derive(Clone, Debug)]
pub enum FieldKind {
    Text,
    Int,
    Bool(bool),
    Choice { options: Vec<String>, current: usize },
    Action,
    /// 只读：`Reason` 在按下 Enter 时显示。
    ReadOnly(String),
}

#[derive(Clone, Debug)]
pub struct Field {
    pub label: String,
    /// 显示值。
    pub value: String,
    /// 右侧说明。
    pub note: String,
    pub kind: FieldKind,
    /// 是否有未保存修改：行尾 `*` 且整行斜体。
    pub staged: bool,
    /// 当前用户是否有权操作；false 时显示 `[—]`。
    pub enabled: bool,
    /// 危险动作使用 danger 样式。
    pub danger: bool,
}

impl Field {
    pub fn new(label: impl Into<String>, value: impl Into<String>, kind: FieldKind) -> Self {
        Self {
            label: label.into(),
            value: value.into(),
            note: String::new(),
            kind,
            staged: false,
            enabled: true,
            danger: false,
        }
    }

    pub fn text(label: impl Into<String>, value: impl Into<String>) -> Self {
        Self::new(label, value, FieldKind::Text)
    }

    pub fn int(label: impl Into<String>, value: i64) -> Self {
        Self::new(label, value.to_string(), FieldKind::Int)
    }

    pub fn boolean(label: impl Into<String>, value: bool) -> Self {
        let shown = crate::i18n::tr_text(if value { "是" } else { "否" });
        Self::new(label, shown, FieldKind::Bool(value))
    }

    pub fn choice(
        label: impl Into<String>,
        options: Vec<String>,
        current: usize,
    ) -> Self {
        let shown = options
            .get(current)
            .cloned()
            .unwrap_or_else(|| "-".to_string());
        let value = shown;
        Self::new(label, value, FieldKind::Choice { options, current })
    }

    pub fn action(label: impl Into<String>) -> Self {
        Self::new(label, "执行", FieldKind::Action)
    }

    pub fn readonly(label: impl Into<String>, value: impl Into<String>, reason: impl Into<String>) -> Self {
        let reason = reason.into();
        Self::new(label, value, FieldKind::ReadOnly(reason))
    }

    pub fn note(mut self, note: impl Into<String>) -> Self {
        self.note = note.into();
        self
    }

    pub fn staged(mut self, value: bool) -> Self {
        self.staged = value;
        self
    }

    pub fn enabled(mut self, value: bool) -> Self {
        self.enabled = value;
        self
    }

    pub fn danger(mut self) -> Self {
        self.danger = true;
        self
    }
}

/// 字段表渲染结果。`selectable` 是 `lines` 内的下标，只包含可操作字段
/// （`enabled == false` 的字段不进入选中序列）。
#[derive(Default)]
pub struct FieldRender {
    pub lines: Vec<Line>,
    pub selectable: Vec<usize>,
}

#[derive(Default)]
pub struct FieldTable {
    fields: Vec<Field>,
}

impl FieldTable {
    pub fn new() -> Self {
        Self { fields: Vec::new() }
    }

    pub fn push(mut self, field: Field) -> Self {
        self.fields.push(field);
        self
    }

    pub fn fields(&self) -> &[Field] {
        &self.fields
    }

    pub fn render(&self, cols: usize, theme: &Theme, ascii: bool) -> FieldRender {
        let columns = vec![
            Column::fixed("项目", 12),
            Column::new("值", ColWidth::Flex(3), Align::Left),
            Column::new("说明", ColWidth::Flex(2), Align::Left),
        ];
        let gap = 2usize;
        let indent = 2usize;
        let fixed = 12usize;
        let available = cols
            .saturating_sub(indent + fixed + gap * (columns.len() - 1));
        let value_w = (available * 3 / 5).max(8);
        let note_w = available.saturating_sub(value_w).max(4);
        let widths = [fixed, value_w, note_w];

        let mut out = FieldRender::default();
        for field in &self.fields {
            let disabled = !field.enabled;
            let value_text = if disabled {
                crate::i18n::tr_text("[—]")
            } else {
                field.value.clone()
            };
            let label = if field.staged {
                format!("{} *", field.label)
            } else {
                field.label.clone()
            };
            let cells = [label, value_text, field.note.clone()];
            let mut line = Line::styled(" ".repeat(indent), theme.text);
            for (index, cell) in cells.iter().enumerate() {
                if index > 0 {
                    line.push_styled("  ", theme.text);
                }
                let text = truncate(cell, widths[index]);
                let used = width(&text);
                let style = match index {
                    0 => theme.muted,
                    1 if disabled => theme.shade,
                    1 if field.danger => theme.error,
                    _ => theme.text,
                };
                line.push_styled(&text, style);
                if used < widths[index] {
                    line.push_styled(&" ".repeat(widths[index] - used), Style::new().fg(theme.text.fg));
                }
            }
            let _ = ascii;
            let mut line = line.pad_to(cols, theme.text).truncate(cols);
            if field.staged {
                line = line.italic();
            }
            let index = out.lines.len();
            if field.enabled {
                out.selectable.push(index);
            }
            out.lines.push(line);
        }
        out
    }

    /// `Enter` 分派。只读/无权限返回 `Blocked`，由程序写进消息行。
    pub fn activate<F>(&self, index: usize, app: &mut App, validate: F) -> FieldAction
    where
        F: Fn(&str) -> PromptCheck,
    {
        let Some(field) = self.fields.get(index) else {
            return FieldAction::None;
        };
        if !field.enabled {
            let reason = match &field.kind {
                FieldKind::ReadOnly(reason) => reason.clone(),
                _ => crate::i18n::tr_text("只读：没有权限修改该项"),
            };
            return FieldAction::Blocked(reason);
        }
        match &field.kind {
            FieldKind::ReadOnly(reason) => FieldAction::Blocked(reason.clone()),
            FieldKind::Bool(value) => FieldAction::SetBool(!*value),
            FieldKind::Text => match app.prompt_with(&field.label, &field.label, &field.value, &validate)
            {
                Some(text) => FieldAction::SetText(text),
                None => FieldAction::None,
            },
            FieldKind::Int => {
                let check = |text: &str| -> PromptCheck {
                    match text.trim().parse::<i64>() {
                        Ok(_) => validate(text),
                        Err(_) => PromptCheck::Error(
                            crate::i18n::tr_text("必须是整数"),
                        ),
                    }
                };
                match app.prompt_with(&field.label, &field.label, &field.value, &check) {
                    Some(text) => match text.trim().parse::<i64>() {
                        Ok(value) => FieldAction::SetInt(value),
                        Err(_) => FieldAction::None,
                    },
                    None => FieldAction::None,
                }
            }
            FieldKind::Choice { options, current } => {
                match app.pick(&field.label, options, Some(*current)) {
                    Some(index) => FieldAction::SetChoice(index, options[index].clone()),
                    None => FieldAction::None,
                }
            }
            FieldKind::Action => FieldAction::Run,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FieldAction {
    None,
    SetText(String),
    SetInt(i64),
    SetBool(bool),
    SetChoice(usize, String),
    Run,
    Blocked(String),
}
