#![feature(restricted_std)]

//! editor — 全屏文本编辑器。渲染、事件、底栏、弹窗统一走 textkit（0009）。

use std::vec::Vec;

use textkit::frame::Frame;
use textkit::style::Tone;
use textkit::text::{char_width, width};
use textkit::widgets::{Hint, StatusBar};
use textkit::{App, Key, UiEvent};

mod syntax;

const INDENT: usize = 4;

/// 输入开括号时，显示在光标后的“幽灵”闭括号（不写入缓冲区）。
fn ghost_closer(ch: char) -> Option<char> {
    match ch {
        '(' => Some(')'),
        '[' => Some(']'),
        '{' => Some('}'),
        '"' => Some('"'),
        _ => None,
    }
}

fn hints() -> Vec<Hint> {
    vec![
        Hint::clickable("Ctrl+S 保存", Key::Ctrl(b's')),
        Hint::clickable("Ctrl+C 退出", Key::CtrlC),
        Hint::clickable("Ctrl+F 查找", Key::Ctrl(b'f')),
        Hint::clickable("Ctrl+Z 撤销", Key::Ctrl(b'z')),
        Hint::clickable("Ctrl+G 跳行", Key::Ctrl(b'g')),
    ]
}

struct Snapshot {
    lines: Vec<String>,
    cy: usize,
    cx: usize,
}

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
    /// 读取失败/非 UTF-8：拒绝保存，避免把不可编辑内容覆盖成空文件。
    load_error: bool,
    /// 鼠标滚轮只移动视图；按键后再把光标带回视野。
    follow_cursor: bool,
    language: syntax::Language,
    state_cache: Vec<syntax::HighlightState>,
    syntax_dirty: bool,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    /// 连续输入的合并窗口。
    last_edit: Option<std::time::Instant>,
    find_active: bool,
    find_query: String,
    /// 幽灵闭括号：(行, 字符列, 字符)。仅显示，不写入缓冲区。
    ghost: Option<(usize, usize, char)>,
    /// true = 语言由内容推断（编辑时持续重判）；false = 由扩展名/用户确定。
    auto_language: bool,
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
            load_error: false,
            follow_cursor: true,
            language: syntax::Language::Plain,
            state_cache: vec![syntax::HighlightState::default()],
            syntax_dirty: false,
            undo: Vec::new(),
            redo: Vec::new(),
            last_edit: None,
            find_active: false,
            find_query: String::new(),
            ghost: None,
            auto_language: true,
        }
    }

    fn info(&mut self, text: impl Into<String>, tone: Tone) {
        self.message = Some((text.into(), tone));
    }

    fn load(&mut self, path: &str) {
        self.filename = Some(path.to_string());
        self.load_error = false;
        match std::fs::read(path) {
            Ok(bytes) => match String::from_utf8(bytes) {
                Ok(text) => {
                    self.lines = text.split('\n').map(|line| line.to_string()).collect();
                    if self.lines.is_empty() {
                        self.lines.push(String::new());
                    }
                    self.info(format!("已打开 {path}"), Tone::Ok);
                }
                Err(_) => {
                    self.lines = vec![String::new()];
                    self.load_error = true;
                    self.info("文件不是 UTF-8，已阻止保存以避免损坏", Tone::Error);
                }
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                self.lines = vec![String::new()];
                self.info("新文件", Tone::Normal);
            }
            Err(error) => {
                self.lines = vec![String::new()];
                self.load_error = true;
                self.info(format!("读取失败: {error}"), Tone::Error);
            }
        }
        self.dirty = false;
        self.cy = 0;
        self.cx = 0;
        self.row_off = 0;
        self.col_off = 0;
        self.follow_cursor = true;
        self.undo.clear();
        self.redo.clear();
        let mut language = syntax::Language::detect(path);
        if language == syntax::Language::Plain {
            let sample: Vec<&str> = self.lines.iter().map(String::as_str).collect();
            language = syntax::Language::detect_lines(&sample);
            self.auto_language = true;
        } else {
            self.auto_language = false;
        }
        self.set_language(language);
    }

    fn set_language(&mut self, language: syntax::Language) {
        self.language = language;
        self.state_cache = vec![syntax::HighlightState::default()];
        self.syntax_dirty = false;
    }

    /// 保存为无扩展名文件时，按内容再猜一次语言。
    fn refine_language(&mut self) {
        if self.language != syntax::Language::Plain {
            return;
        }
        let sample: Vec<&str> = self.lines.iter().map(String::as_str).collect();
        let guessed = syntax::Language::detect_lines(&sample);
        if guessed != syntax::Language::Plain {
            self.set_language(guessed);
        }
    }

    /// 自动语言模式下，编辑后按全文重判一次（第一行判错可由后续行纠正）。
    fn refresh_language(&mut self) {
        if !self.auto_language {
            return;
        }
        let sample: Vec<&str> = self.lines.iter().map(String::as_str).collect();
        let guessed = syntax::Language::detect_lines(&sample);
        if guessed != self.language {
            self.language = guessed;
            self.state_cache = vec![syntax::HighlightState::default()];
        }
    }

    fn invalidate_syntax(&mut self) {
        self.syntax_dirty = true;
    }

    fn save(&mut self) -> bool {
        if self.load_error {
            self.info("文件未成功读取，拒绝覆盖保存", Tone::Error);
            return false;
        }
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

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            lines: self.lines.clone(),
            cy: self.cy,
            cx: self.cx,
        }
    }

    /// 记录一次可撤销的操作。连续单字符输入在 800 ms 内合并成一步。
    fn begin_edit(&mut self, coalesce: bool) {
        let now = std::time::Instant::now();
        let merge = coalesce
            && self
                .last_edit
                .map(|at| now.duration_since(at).as_millis() < 800)
                .unwrap_or(false);
        if !merge {
            self.undo.push(self.snapshot());
            if self.undo.len() > 400 {
                self.undo.remove(0);
            }
        }
        self.last_edit = Some(now);
        self.redo.clear();
        self.dirty = true;
        self.invalidate_syntax();
    }

    fn undo(&mut self) {
        let Some(snapshot) = self.undo.pop() else {
            self.info("没有可撤销的操作", Tone::Muted);
            return;
        };
        self.redo.push(self.snapshot());
        self.lines = snapshot.lines;
        self.cy = snapshot.cy;
        self.cx = snapshot.cx;
        self.clamp();
        self.dirty = true;
        self.last_edit = None;
        self.invalidate_syntax();
        self.info("已撤销", Tone::Normal);
    }

    fn redo(&mut self) {
        let Some(snapshot) = self.redo.pop() else {
            self.info("没有可重做的操作", Tone::Muted);
            return;
        };
        self.undo.push(self.snapshot());
        self.lines = snapshot.lines;
        self.cy = snapshot.cy;
        self.cx = snapshot.cx;
        self.clamp();
        self.dirty = true;
        self.last_edit = None;
        self.invalidate_syntax();
        self.info("已重做", Tone::Normal);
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
        // 不自动插入后括号：只记下一个“幽灵”后括号，等用户自己输入时再落地。
        self.begin_edit(true);
        let index = byte_index(self.line(), self.cx);
        self.lines[self.cy].insert(index, ch);
        self.cx += 1;
        if let Some(closer) = ghost_closer(ch) {
            self.ghost = Some((self.cy, self.cx, closer));
        } else {
            self.ghost = None;
        }
    }

    fn insert_text(&mut self, text: &str) {
        self.begin_edit(false);
        self.ghost = None;
        for ch in text.chars() {
            let index = byte_index(self.line(), self.cx);
            self.lines[self.cy].insert(index, ch);
            self.cx += 1;
        }
    }

    fn insert_newline(&mut self) {
        self.begin_edit(false);
        let at = byte_index(self.line(), self.cx);
        let rest = self.lines[self.cy].split_off(at);
        self.cy += 1;
        self.lines.insert(self.cy, rest);
        self.cx = 0;
    }

    /// `Tab`：补到下一个缩进制表位。
    fn indent(&mut self) {
        let col = width(&self.line()[..byte_index(self.line(), self.cx)]);
        let spaces = INDENT - (col % INDENT);
        self.insert_text(&" ".repeat(spaces));
    }

    /// `Shift-Tab`：删除光标前最多一个缩进单位。
    fn unindent(&mut self) {
        let line = self.lines[self.cy].clone();
        let prefix_chars = line.chars().take_while(|ch| *ch == ' ').count();
        if prefix_chars == 0 {
            return;
        }
        self.begin_edit(false);
        let remove = prefix_chars.min(INDENT);
        for _ in 0..remove {
            self.lines[self.cy].remove(0);
            if self.cx > 0 {
                self.cx -= 1;
            }
        }
    }

    fn backspace(&mut self) {
        if self.cx > 0 {
            self.begin_edit(true);
            let index = byte_index(self.line(), self.cx - 1);
            self.lines[self.cy].remove(index);
            self.cx -= 1;
        } else if self.cy > 0 {
            self.begin_edit(false);
            let line = self.lines.remove(self.cy);
            self.cy -= 1;
            self.cx = self.line_len();
            self.lines[self.cy].push_str(&line);
        }
    }

    /// 光标处（或其左侧）的括号，及其配对位置：((行, 字符列), (行, 字符列))。
    fn matching_pair(&self) -> Option<((usize, usize), (usize, usize))> {
        let line = self.line();
        let (ch, at) = if let Some(ch) = line.chars().nth(self.cx) {
            if is_bracket(ch) {
                (ch, self.cx)
            } else if self.cx > 0 {
                (line.chars().nth(self.cx - 1)?, self.cx - 1)
            } else {
                return None;
            }
        } else if self.cx > 0 {
            (line.chars().nth(self.cx - 1)?, self.cx - 1)
        } else {
            return None;
        };
        if !is_bracket(ch) {
            return None;
        }
        let (open, close) = match ch {
            '(' => ('(', ')'),
            '[' => ('[', ']'),
            '{' => ('{', '}'),
            _ => return None,
        };
        let forward = ch == open;
        if forward {
            let mut depth = 0i32;
            for row in self.cy..self.lines.len() {
                let text = &self.lines[row];
                let start = if row == self.cy { at } else { 0 };
                for (idx, c) in text.chars().enumerate().skip(start) {
                    if c == open {
                        depth += 1;
                    } else if c == close {
                        depth -= 1;
                        if depth == 0 {
                            return Some(((self.cy, at), (row, idx)));
                        }
                    }
                }
            }
        } else {
            let mut depth = 0i32;
            for row in (0..=self.cy).rev() {
                let text = &self.lines[row];
                let end = if row == self.cy { at + 1 } else { text.chars().count() };
                let chars: Vec<char> = text.chars().collect();
                for idx in (0..end.min(chars.len())).rev() {
                    let c = chars[idx];
                    if c == close {
                        depth += 1;
                    } else if c == open {
                        depth -= 1;
                        if depth == 0 {
                            return Some(((row, idx), (self.cy, at)));
                        }
                    }
                }
            }
        }
        None
    }

    fn delete(&mut self) {
        if self.cx < self.line_len() {
            self.begin_edit(true);
            let index = byte_index(self.line(), self.cx);
            self.lines[self.cy].remove(index);
        } else if self.cy + 1 < self.lines.len() {
            self.begin_edit(false);
            let next = self.lines.remove(self.cy + 1);
            self.lines[self.cy].push_str(&next);
        }
    }

    fn delete_line(&mut self) {
        self.begin_edit(false);
        if self.lines.len() <= 1 {
            self.lines[0].clear();
        } else {
            self.lines.remove(self.cy);
            if self.cy >= self.lines.len() {
                self.cy = self.lines.len() - 1;
            }
        }
        self.cx = 0;
    }

    fn goto_line(&mut self, number: usize) {
        if number == 0 {
            return;
        }
        self.cy = (number - 1).min(self.lines.len().saturating_sub(1));
        self.cx = 0;
        self.follow_cursor = true;
    }

    /// 从光标处向后找 `query`；到末尾后回绕一次。
    fn find_next(&mut self, query: &str) -> bool {
        if query.is_empty() {
            return false;
        }
        let total = self.lines.len();
        let mut offset = 0usize;
        while offset < total {
            let index = (self.cy + offset) % total;
            let line = &self.lines[index];
            let start_char = if offset == 0 { self.cx } else { 0 };
            if let Some(found) = find_from(line, query, start_char) {
                self.cy = index;
                self.cx = found;
                self.follow_cursor = true;
                return true;
            }
            offset += 1;
        }
        false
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

    fn highlight_state_at(&mut self, index: usize) -> syntax::HighlightState {
        if self.language == syntax::Language::Plain {
            return syntax::HighlightState::default();
        }
        while self.state_cache.len() <= index {
            let prev = *self.state_cache.last().unwrap_or(&syntax::HighlightState::default());
            let line_index = self.state_cache.len().saturating_sub(1);
            let line = self.lines.get(line_index).map(String::as_str).unwrap_or("");
            let next = syntax::state_after(self.language, prev, line);
            self.state_cache.push(next);
        }
        self.state_cache[index]
    }

    fn draw(&mut self, frame: &mut Frame, theme: &textkit::Theme, mode: textkit::RenderMode) {
        if self.syntax_dirty {
            self.state_cache = vec![syntax::HighlightState::default()];
            self.syntax_dirty = false;
            self.refresh_language();
        }
        let cols = frame.width;
        let rows = frame.height;
        let bar_y = rows.saturating_sub(1);
        let message_y = rows.saturating_sub(2);
        let body_rows = message_y.saturating_sub(2).max(1);
        let digits = self.lines.len().to_string().len().max(3);
        let gutter = digits + 1;
        let text_cols = cols.saturating_sub(gutter).max(1);
        if self.follow_cursor {
            self.ensure_visible(body_rows, text_cols);
        }

        let name = self.filename.as_deref().unwrap_or("[No Name]");
        let mut left = textkit::Line::styled(format!(" {name}"), theme.title);
        if self.dirty {
            left.push_styled(" *", theme.warn);
        }
        let right = textkit::Line::styled(
            format!(
                "Ln {}, Col {} · {} ",
                self.cy + 1,
                self.cx + 1,
                self.language.label()
            ),
            theme.title_right,
        );
        frame.set_line(0, textkit::frame::two_ends(&left, &right, cols, theme.text));
        frame.set_line(1, textkit::frame::rule_line(cols, theme, mode.ascii));

        let mut highlight = self.highlight_state_at(self.row_off);
        let pair = self.matching_pair();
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
            let (styled, next) =
                syntax::highlight_line(self.language, highlight, &self.lines[file_row], theme);
            highlight = next;
            let mut styled = styled;
            // 括号配对：把光标所在括号与它的配对处改成高亮色。
            if let Some((a, b)) = pair {
                for (row, col) in [a, b] {
                    if row != file_row {
                        continue;
                    }
                    let text = &self.lines[file_row];
                    let Some(ch) = text.chars().nth(col) else { continue };
                    let byte = byte_index(text, col);
                    let disp = width(&text[..byte]);
                    styled = styled.splice(
                        disp,
                        &textkit::Line::styled(ch.to_string(), theme.syntax_matched),
                        theme.text,
                    );
                }
            }
            let visible = styled.slice(self.col_off, text_cols);
            frame.put(gutter, y, &visible);
            // 幽灵闭括号：画在真实内容之后，灰色提示，不写入缓冲区。
            if let Some(ghost) = self.ghost {
                if ghost.0 == file_row {
                    let len = self.lines[file_row].chars().count();
                    // 块光标占据插入点那一格，幽灵画在它右边一格（仅行尾时
                    // 显示），这样光标位置永远等于真实插入点。
                    if ghost.1 >= len && ghost.1 == self.cx {
                        let disp = width(&self.lines[file_row]) + 1;
                        if disp >= self.col_off && disp < self.col_off + text_cols {
                            let x = gutter + disp - self.col_off;
                            frame.text(x, y, &ghost.2.to_string(), theme.shade);
                        }
                    }
                }
            }
        }

        // 消息行（查找栏优先占用）。
        if self.find_active {
            let matches = self.count_matches(&self.find_query.clone());
            let text = format!(
                " 查找: [{}]   {}    Enter 下一个   Esc 关闭",
                self.find_query,
                matches
                    .map(|count| format!("{count} 处"))
                    .unwrap_or_else(|| "无匹配".to_string())
            );
            frame.set_line(
                message_y,
                textkit::Line::styled(textkit::truncate(&text, cols), theme.status_text)
                    .pad_to(cols, theme.status),
            );
        } else if let Some((text, tone)) = &self.message {
            let mut style = theme.text;
            style.fg = theme.tone(*tone).fg;
            frame.set_line(
                message_y,
                textkit::Line::styled(textkit::truncate(&format!("  {text}"), cols), style)
                    .pad_to(cols, theme.text),
            );
        }

        let bar = StatusBar::from_hints(hints());
        bar.draw(frame, bar_y, cols, theme);

        let prefix = &self.line()[..byte_index(self.line(), self.cx)];
        if self.cy >= self.row_off && self.cy < self.row_off + body_rows {
            let cursor_x = gutter + width(prefix).saturating_sub(self.col_off);
            let cursor_y = 2 + self.cy - self.row_off;
            frame.cursor(cursor_x.min(cols.saturating_sub(1)), cursor_y);
        }
    }

    fn count_matches(&self, query: &str) -> Option<usize> {
        if query.is_empty() {
            return None;
        }
        let count: usize = self
            .lines
            .iter()
            .map(|line| line.matches(query).count())
            .sum();
        if count == 0 { None } else { Some(count) }
    }
}

fn is_bracket(ch: char) -> bool {
    matches!(ch, '(' | ')' | '[' | ']' | '{' | '}')
}

fn find_from(line: &str, query: &str, start_char: usize) -> Option<usize> {    let start_byte = byte_index(line, start_char);
    let tail = &line[start_byte..];
    let offset = tail.find(query)?;
    Some(start_char + tail[..offset].chars().count())
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let Some(mut app) = App::enter_with(&args) else {
        eprintln!("editor: 需要交互终端");
        std::process::exit(2);
    };
    let mut editor = Editor::new();
    if let Some(path) = args.get(1) {
        editor.load(path);
    } else {
        editor.info("新文件：Ctrl-S 保存时询问路径", Tone::Muted);
    }
    app.set_title("FormaOS editor");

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

        match app.event_custom(&hints()) {
            UiEvent::Key(Key::CtrlC) => {
                if !editor.dirty || confirm_exit(&mut app, &editor) {
                    break;
                }
            }
            UiEvent::Key(key) => {
                if handle_key(&mut app, &mut editor, key, &args) {
                    break;
                }
            }
            UiEvent::Click(x, y) => {
                if y >= 2 && y < status_y {
                    let row = editor.row_off + y - 2;
                    if row < editor.lines.len() {
                        editor.cy = row;
                        let col = x.saturating_sub(gutter) + editor.col_off;
                        editor.cx = char_index_at(&editor.lines[row], col);
                        editor.message = None;
                        editor.follow_cursor = true;
                        editor.ghost = None;
                    }
                }
            }
            UiEvent::Scroll(wheel) => {
                let body_rows = status_y.saturating_sub(2).max(1);
                let delta = (wheel as isize) * 3;
                let max = editor.lines.len().saturating_sub(body_rows);
                editor.row_off =
                    (editor.row_off as isize - delta).clamp(0, max as isize) as usize;
                editor.follow_cursor = false;
            }
            UiEvent::Resize
            | UiEvent::Tick
            | UiEvent::Row(_)
            | UiEvent::Open(_)
            | UiEvent::Tab(_)
            | UiEvent::Ignored => {}
        }
    }
}

fn confirm_exit(app: &mut App, editor: &Editor) -> bool {
    let name = editor.filename.as_deref().unwrap_or("[No Name]");
    // 单个确认框：Enter 默认“取消”，避免误丢修改。
    app.confirm_buttons(
        "退出 editor",
        &format!("{name} 有未保存修改，退出将丢失这些修改。"),
        true,
        "放弃并退出",
        "取消",
        textkit::ConfirmDefault::Cancel,
    )
}

/// 返回 true 表示退出程序。
fn handle_key(app: &mut App, editor: &mut Editor, key: Key, args: &[String]) -> bool {
    // 查找栏优先消费按键。
    if editor.find_active {
        match key {
            Key::Esc | Key::CtrlC => {
                editor.find_active = false;
                return false;
            }
            Key::Enter => {
                let query = editor.find_query.clone();
                if !editor.find_next(&query) {
                    editor.info(format!("未找到 {query}"), Tone::Warn);
                }
                return false;
            }
            Key::Backspace => {
                editor.find_query.pop();
                return false;
            }
            Key::Char(ch) => {
                editor.find_query.push(ch);
                return false;
            }
            _ => return false,
        }
    }

    editor.follow_cursor = true;
    // 任何非插入动作都丢弃幽灵括号（它只服务于刚输入的那个开括号）。
    editor.ghost = None;
    match key {
        Key::CtrlC => {
            if !editor.dirty || confirm_exit(app, editor) {
                return true;
            }
        }
        Key::Ctrl(b's') => {
            let mut new_path = None;
            if editor.filename.is_none() {
                let initial = args.get(1).cloned().unwrap_or_default();
                if let Some(path) = app.prompt("保存", "路径", &initial) {
                    if !path.is_empty() {
                        new_path = Some(path);
                    }
                }
            }
            if let Some(path) = new_path {
                if std::path::Path::new(&path).exists()
                    && !app.confirm_buttons(
                        "覆盖文件",
                        &format!("{path} 已存在，确定覆盖？"),
                        true,
                        "覆盖",
                        "取消",
                        textkit::ConfirmDefault::Cancel,
                    )
                {
                    return false;
                }
                let language = syntax::Language::detect(&path);
                editor.filename = Some(path);
                editor.auto_language = language == syntax::Language::Plain;
                editor.set_language(language);
            }
            if editor.filename.is_some() {
                if editor.save() {
                    editor.refine_language();
                }
            }
        }
        Key::Ctrl(b'k') => editor.delete_line(),
        Key::Ctrl(b'z') => editor.undo(),
        Key::Ctrl(b'y') => editor.redo(),
        Key::Ctrl(b'f') => {
            editor.find_active = true;
            editor.message = None;
        }
        Key::Ctrl(b'g') => {
            if let Some(text) = app.prompt("跳行", "行号", "") {
                match text.trim().parse::<usize>() {
                    Ok(number) => editor.goto_line(number),
                    Err(_) => editor.info("行号必须是整数", Tone::Error),
                }
            }
        }
        Key::Esc => {
            editor.message = None;
        }
        Key::Tab => editor.indent(),
        Key::BackTab => editor.unindent(),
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
