#![feature(restricted_std)]

//! edit — 全屏文本编辑器。渲染、事件、底栏、弹窗统一走 textkit。

use std::vec::Vec;

use textkit::event::{Event, Key, MouseKind};
use textkit::frame::{Frame, Line};
use textkit::style::Tone;
use textkit::text::{char_width, slice_width, width};
use textkit::widgets::StatusBar;
use textkit::App;

const HINTS: &[(&str, Key)] = &[
    ("Ctrl-S 保存", Key::Ctrl(b's')),
    ("Ctrl-C 退出", Key::CtrlC),
    ("Ctrl-K 删除行", Key::Ctrl(b'k')),
    ("Ctrl-G 帮助", Key::Ctrl(b'g')),
];

struct Editor {
    lines: Vec<String>,
    cy: usize,
    /// 字符下标（不是字节）。
    cx: usize,
    row_off: usize,
    /// 水平滚动：显示列。
    col_off: usize,
    dirty: bool,
    filename: Option<String>,
    message: Option<(String, Tone)>,
}

fn byte_index(text: &str, char_index: usize) -> usize {
    text.char_indices()
        .nth(char_index)
        .map(|(index, _)| index)
        .unwrap_or(text.len())
}

fn char_index_at(text: &str, display_col: usize) -> usize {
    let mut used = 0usize;
    for (index, ch) in text.chars().enumerate() {
        let w = char_width(ch);
        if used + w > display_col {
            return index;
        }
        used += w;
    }
    text.chars().count()
}

impl Editor {
    fn new() -> Editor {
        Editor {
            lines: vec![String::new()],
            cy: 0,
            cx: 0,
            row_off: 0,
            col_off: 0,
            dirty: false,
            filename: None,
            message: None,
        }
    }

    fn info(&mut self, text: impl Into<String>, tone: Tone) {
        self.message = Some((text.into(), tone));
    }

    fn load(&mut self, path: &str) {
        self.filename = Some(path.to_string());
        match std::fs::read_to_string(path) {
            Ok(text) => {
                self.lines = text.split('\n').map(|line| line.to_string()).collect();
                if self.lines.is_empty() {
                    self.lines.push(String::new());
                }
                self.info(format!("已打开 {path}"), Tone::Ok);
            }
            Err(_) => {
                self.lines = vec![String::new()];
                self.info("新文件", Tone::Normal);
            }
        }
        self.dirty = false;
        self.cy = 0;
        self.cx = 0;
        self.row_off = 0;
        self.col_off = 0;
    }

    fn save(&mut self) -> bool {
        let Some(path) = self.filename.clone() else {
            return false;
        };
        let text = self.lines.join("\n");
        match std::fs::write(&path, text) {
            Ok(()) => {
                self.dirty = false;
                self.info(format!("已保存 {path}"), Tone::Ok);
                true
            }
            Err(error) => {
                self.info(format!("保存失败: {error}"), Tone::Error);
                false
            }
        }
    }

    fn line(&self) -> &str {
        self.lines.get(self.cy).map(String::as_str).unwrap_or("")
    }

    fn line_len(&self) -> usize {
        self.line().chars().count()
    }

    fn clamp(&mut self) {
        self.cy = self.cy.min(self.lines.len().saturating_sub(1));
        self.cx = self.cx.min(self.line_len());
    }

    fn move_up(&mut self) {
        if self.cy > 0 {
            self.cy -= 1;
            self.clamp();
        }
    }

    fn move_down(&mut self) {
        if self.cy + 1 < self.lines.len() {
            self.cy += 1;
            self.clamp();
        }
    }

    fn move_left(&mut self) {
        if self.cx > 0 {
            self.cx -= 1;
        } else if self.cy > 0 {
            self.cy -= 1;
            self.cx = self.line_len();
        }
    }

    fn move_right(&mut self) {
        if self.cx < self.line_len() {
            self.cx += 1;
        } else if self.cy + 1 < self.lines.len() {
            self.cy += 1;
            self.cx = 0;
        }
    }

    fn insert_char(&mut self, ch: char) {
        let index = byte_index(self.line(), self.cx);
        self.lines[self.cy].insert(index, ch);
        self.cx += 1;
        self.dirty = true;
    }

    fn insert_newline(&mut self) {
        let index = byte_index(self.line(), self.cx);
        let rest = self.lines[self.cy].split_off(index);
        self.cy += 1;
        self.lines.insert(self.cy, rest);
        self.cx = 0;
        self.dirty = true;
    }

    fn backspace(&mut self) {
        if self.cx > 0 {
            let index = byte_index(self.line(), self.cx - 1);
            self.lines[self.cy].remove(index);
            self.cx -= 1;
            self.dirty = true;
        } else if self.cy > 0 {
            let line = self.lines.remove(self.cy);
            self.cy -= 1;
            self.cx = self.line_len();
            self.lines[self.cy].push_str(&line);
            self.dirty = true;
        }
    }

    fn delete(&mut self) {
        if self.cx < self.line_len() {
            let index = byte_index(self.line(), self.cx);
            self.lines[self.cy].remove(index);
            self.dirty = true;
        } else if self.cy + 1 < self.lines.len() {
            let next = self.lines.remove(self.cy + 1);
            self.lines[self.cy].push_str(&next);
            self.dirty = true;
        }
    }

    fn delete_line(&mut self) {
        if self.lines.len() <= 1 {
            self.lines[0].clear();
        } else {
            self.lines.remove(self.cy);
            if self.cy >= self.lines.len() {
                self.cy = self.lines.len() - 1;
            }
        }
        self.cx = 0;
        self.dirty = true;
    }

    fn ensure_visible(&mut self, rows: usize, text_cols: usize) {
        let rows = rows.max(1);
        let text_cols = text_cols.max(1);
        if self.cy < self.row_off {
            self.row_off = self.cy;
        }
        if self.cy >= self.row_off + rows {
            self.row_off = self.cy + 1 - rows;
        }
        let prefix = &self.line()[..byte_index(self.line(), self.cx)];
        let cursor_col = width(prefix);
        if cursor_col < self.col_off {
            self.col_off = cursor_col;
        }
        if cursor_col >= self.col_off + text_cols {
            self.col_off = cursor_col + 1 - text_cols;
        }
    }

    fn draw(&mut self, frame: &mut Frame, theme: &textkit::Theme, mode: textkit::RenderMode) {
        let cols = frame.width;
        let rows = frame.height;
        let status_y = rows.saturating_sub(1);
        let body_rows = status_y.saturating_sub(2).max(1);
        let digits = self.lines.len().to_string().len().max(3);
        let gutter = digits + 1;
        let text_cols = cols.saturating_sub(gutter).max(1);
        self.ensure_visible(body_rows, text_cols);

        let name = self.filename.as_deref().unwrap_or("[No Name]");
        let mut left = Line::styled(format!(" {name}"), theme.title);
        if self.dirty {
            left.push_styled(" ●", theme.warn);
        }
        let right = Line::styled(
            format!(
                "Ln {}, Col {} ",
                self.cy + 1,
                self.cx + 1
            ),
            theme.title_right,
        );
        frame.set_line(
            0,
            textkit::frame::two_ends(&left, &right, cols, theme.text),
        );
        frame.set_line(1, textkit::frame::rule_line(cols, theme, mode.ascii));

        for screen_row in 0..body_rows {
            let file_row = self.row_off + screen_row;
            let y = 2 + screen_row;
            if file_row >= self.lines.len() {
                frame.text(gutter, y, "~", theme.shade);
                continue;
            }
            let number = format!("{:>digits$} ", file_row + 1);
            let style = if file_row == self.cy { theme.accent } else { theme.shade };
            frame.text(0, y, &number, style);
            let body = slice_width(&self.lines[file_row], self.col_off, text_cols);
            frame.text(gutter, y, &body, theme.text);
        }

        let mut msg_style = theme.status;
        msg_style.fg = theme.status_text.fg;
        let msg = if let Some((text, tone)) = &self.message {
            msg_style.fg = theme.tone(*tone).fg;
            text.clone()
        } else {
            String::new()
        };
        let left_text = format!(
            "  {}",
            HINTS
                .iter()
                .map(|(label, _)| *label)
                .collect::<Vec<_>>()
                .join("   ")
        );
        let bar = StatusBar {
            left: Some(left_text),
            hints: Vec::new(),
            right: String::new(),
        };
        bar.draw(frame, status_y, cols, theme);
        if !msg.is_empty() {
            let w = width(&msg);
            if w < cols {
                frame.text(cols - w, status_y, &msg, msg_style);
            }
        }

        let prefix = &self.line()[..byte_index(self.line(), self.cx)];
        let cursor_x = gutter + width(prefix).saturating_sub(self.col_off);
        let cursor_y = 2 + self.cy.saturating_sub(self.row_off);
        frame.cursor(cursor_x.min(cols.saturating_sub(1)), cursor_y);
    }
}

fn hint_at(left: &str, x: usize) -> Option<Key> {
    for (label, key) in HINTS {
        if let Some(offset) = left.find(label) {
            let start = width(&left[..offset]);
            if x >= start && x < start + width(label) {
                return Some(*key);
            }
        }
    }
    None
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let Some(mut app) = App::enter_with(&args) else {
        eprintln!("edit: 需要交互终端");
        std::process::exit(2);
    };
    let mut editor = Editor::new();
    if let Some(path) = args.get(1) {
        editor.load(path);
    } else {
        editor.info("新文件：Ctrl-S 保存时询问路径", Tone::Muted);
    }
    app.set_title("FormaOS edit");

    loop {
        let theme = app.theme().clone();
        let mode = app.mode();
        app.custom_draw(|frame| {
            editor.draw(frame, &theme, mode);
        });

        let size = app.size();
        let status_y = size.1.saturating_sub(1);
        let digits = editor.lines.len().to_string().len().max(3);
        let gutter = digits + 1;

        match app.term.read_event(Some(250)) {
            None => {
                app.term.refresh_size();
                continue;
            }
            Some(Event::Resize) => continue,
            Some(Event::Tick) | Some(Event::Unknown) => continue,
            Some(Event::Key(Key::Mouse(mouse))) => match mouse.kind {
                MouseKind::Press if mouse.wheel != 0 => {
                    let body_rows = status_y.saturating_sub(2).max(1);
                    let delta = (mouse.wheel as isize) * 3;
                    let max = editor.lines.len().saturating_sub(body_rows);
                    editor.row_off = (editor.row_off as isize - delta).clamp(0, max as isize) as usize;
                }
                MouseKind::Press => {
                    if mouse.y == status_y {
                        let left = format!(
                            "  {}",
                            HINTS
                                .iter()
                                .map(|(label, _)| *label)
                                .collect::<Vec<_>>()
                                .join("   ")
                        );
                        if let Some(key) = hint_at(&left, mouse.x) {
                            if handle_key(&mut app, &mut editor, key, &args) {
                                break;
                            }
                        }
                    } else if mouse.y >= 2 && mouse.y < status_y {
                        let row = editor.row_off + mouse.y - 2;
                        if row < editor.lines.len() {
                            editor.cy = row;
                            let col = mouse.x.saturating_sub(gutter) + editor.col_off;
                            editor.cx = char_index_at(&editor.lines[row], col);
                            editor.message = None;
                        }
                    }
                }
                _ => {}
            },
            Some(Event::Key(key)) => {
                if handle_key(&mut app, &mut editor, key, &args) {
                    break;
                }
            }
        }
    }
}

/// 返回 true 表示退出程序。
fn handle_key(app: &mut App, editor: &mut Editor, key: Key, args: &[String]) -> bool {
    match key {
        Key::CtrlC => {
            if !editor.dirty || app.confirm("退出 edit", "有未保存修改，退出并丢弃？", true) {
                return true;
            }
        }
        Key::Ctrl(b's') => {
            if editor.filename.is_none() {
                let initial = args.get(1).cloned().unwrap_or_default();
                if let Some(path) = app.prompt("保存", "路径", &initial) {
                    if !path.is_empty() {
                        editor.filename = Some(path);
                    }
                }
            }
            if editor.filename.is_some() {
                editor.save();
            }
        }
        Key::Ctrl(b'k') => editor.delete_line(),
        Key::Ctrl(b'g') => app.help(
            "edit 帮助",
            &[
                ("↑/↓ ←/→", "移动光标"),
                ("Home/End", "行首/行尾"),
                ("PgUp/PgDn", "翻页"),
                ("Ctrl-S", "保存（无文件名时询问路径）"),
                ("Ctrl-K", "删除当前行"),
                ("Ctrl-C", "退出（有修改时确认）"),
                ("鼠标", "点击定位；滚轮滚动"),
            ],
        ),
        Key::Up => editor.move_up(),
        Key::Down => editor.move_down(),
        Key::Left => editor.move_left(),
        Key::Right => editor.move_right(),
        Key::Home => editor.cx = 0,
        Key::End => editor.cx = editor.line_len(),
        Key::PageUp => {
            let rows = app.size().1.saturating_sub(3).max(1);
            editor.cy = editor.cy.saturating_sub(rows);
            editor.clamp();
        }
        Key::PageDown => {
            let rows = app.size().1.saturating_sub(3).max(1);
            editor.cy = (editor.cy + rows).min(editor.lines.len().saturating_sub(1));
            editor.clamp();
        }
        Key::Enter => editor.insert_newline(),
        Key::Backspace => editor.backspace(),
        Key::Delete => editor.delete(),
        Key::Char(ch) => editor.insert_char(ch),
        _ => {}
    }
    false
}
