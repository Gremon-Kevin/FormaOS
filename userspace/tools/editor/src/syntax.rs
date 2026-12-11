//! 轻量、逐行语法高亮：不引入第三方 parser，只覆盖本仓库常见的文本类型。
//!
//! 状态只跨行保存块注释 / Markdown 代码围栏 / Python 三引号字符串；
//! 其余 token 都在单行内解决。渲染只处理可见行。

use textkit::{Line, Style, Theme};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Language {
    Plain,
    Rust,
    C,
    Shell,
    Json,
    Config,
    Toml,
    Markdown,
    Python,
}

impl Language {
    pub fn detect(path: &str) -> Language {
        let name = path.rsplit(['/', '\\']).next().unwrap_or(path).to_ascii_lowercase();
        // 无扩展名的常见文件按名字识别。
        let by_name = match name.as_str() {
            "makefile" | "gnumakefile" | "dockerfile" | ".profile" | ".bashrc" | ".shrc" => {
                Some(Language::Shell)
            }
            "cargo.toml" | "cargo.lock" | "rust-toolchain.toml" => Some(Language::Toml),
            "config.toml" | "settings.conf" => Some(Language::Config),
            _ => None,
        };
        if let Some(language) = by_name {
            return language;
        }
        let ext = name.rsplit_once('.').map(|(_, ext)| ext).unwrap_or("");
        match ext {
            "rs" => Language::Rust,
            "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" => Language::C,
            "sh" | "bash" | "zsh" | "ksh" | "fish" | "profile" => Language::Shell,
            "json" | "jsonl" => Language::Json,
            "toml" | "lock" => Language::Toml,
            "conf" | "ini" | "cfg" | "service" | "desc" | "env" | "list" => Language::Config,
            "md" | "markdown" | "mdown" => Language::Markdown,
            "py" | "pyw" => Language::Python,
            _ => Language::Plain,
        }
    }

    /// 多行投票：第一行判错时，后续行可以纠正。空行/无法判定的行不计票。
    pub fn detect_lines(lines: &[&str]) -> Language {
        let mut votes = [0u32; 9];
        let slot = |language: Language| match language {
            Language::Plain => None,
            Language::Rust => Some(0),
            Language::C => Some(1),
            Language::Shell => Some(2),
            Language::Json => Some(3),
            Language::Toml => Some(4),
            Language::Config => Some(5),
            Language::Markdown => Some(6),
            Language::Python => Some(7),
        };
        for line in lines.iter().take(64) {
            if let Some(index) = slot(Self::detect_line(line)) {
                votes[index] += 1;
            }
        }
        let mut best = 0u32;
        let mut language = Language::Plain;
        for (index, count) in votes.iter().enumerate() {
            if *count > best {
                best = *count;
                language = match index {
                    0 => Language::Rust,
                    1 => Language::C,
                    2 => Language::Shell,
                    3 => Language::Json,
                    4 => Language::Toml,
                    5 => Language::Config,
                    6 => Language::Markdown,
                    _ => Language::Python,
                };
            }
        }
        language
    }

    /// 单行判定语言：新缓冲区/未知扩展名时，敲下第一行就能定高亮。
    pub fn detect_line(line: &str) -> Language {
        let text = line.trim();
        if text.is_empty() {
            return Language::Plain;
        }
        if text.starts_with("#!") {
            return Language::Shell;
        }
        // JSON：整行以 { 或 [ 开头且含 "key":
        if (text.starts_with('{') || text.starts_with('[')) && text.contains("\":") {
            return Language::Json;
        }
        // 分节头：[source "x"] / [section]
        if text.starts_with('[') && text.ends_with(']') && !text.contains(',') {
            return Language::Config;
        }
        // Markdown 标题 / 围栏
        if text.starts_with("# ") || text.starts_with("## ") || text.starts_with("```") {
            return Language::Markdown;
        }
        let rust = ["fn ", "pub fn ", "impl ", "use ", "let ", "&mut ", "::", "->", "#["];
        if rust.iter().any(|pat| text.contains(pat)) {
            return Language::Rust;
        }
        let c = ["#include", "#define", "int main", "printf(", "void ", "struct "];
        if c.iter().any(|pat| text.contains(pat)) {
            return Language::C;
        }
        let py = ["def ", "import ", "print(", "elif ", "self."];
        if py.iter().any(|pat| text.contains(pat)) {
            return Language::Python;
        }
        let sh = ["echo ", "then", "fi", "esac", "export ", "$("];
        if sh.iter().any(|pat| text.contains(pat)) {
            return Language::Shell;
        }
        // KEY=VALUE（大写键）→ 配置；key = value → TOML
        if text.contains(" = ") {
            return Language::Toml;
        }
        if let Some((key, _)) = text.split_once('=') {
            if !key.trim().is_empty()
                && key.trim().chars().all(|ch| ch.is_ascii_uppercase() || ch == '_')
            {
                return Language::Config;
            }
        }
        Language::Plain
    }

    pub fn label(self) -> &'static str {
        match self {
            Language::Plain => "text",
            Language::Rust => "rust",
            Language::C => "c",
            Language::Shell => "shell",
            Language::Json => "json",
            Language::Config => "config",
            Language::Toml => "toml",
            Language::Markdown => "markdown",
            Language::Python => "python",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HighlightState {
    block_comment: bool,
    fence: bool,
    /// 0 = none, 1 = ''' , 2 = """
    triple: u8,
}

pub fn highlight_line(
    lang: Language,
    mut state: HighlightState,
    text: &str,
    theme: &Theme,
) -> (Line, HighlightState) {
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() {
        return (Line::new(), state);
    }
    let line = match lang {
        Language::Plain => Line::plain(text),
        Language::Rust | Language::C => code_line(&chars, lang, &mut state, theme),
        Language::Shell => shell_line(&chars, theme),
        Language::Json => json_line(&chars, theme),
        Language::Config | Language::Toml => config_line(&chars, theme),
        Language::Markdown => markdown_line(&chars, &mut state, theme),
        Language::Python => python_line(&chars, &mut state, theme),
    };
    (recolor_symbols(line, theme), state)
}

/// 按符号类别补色（括号 / 运算符 / 标点），只作用于“普通正文”片段，
/// 不动关键字、字符串、数字、注释等已有颜色。
fn recolor_symbols(line: Line, theme: &Theme) -> Line {
    let mut out = Line::new();
    for span in &line.spans {
        if span.style != theme.text {
            out.push_styled(&span.text, span.style);
            continue;
        }
        let mut buf = String::new();
        for ch in span.text.chars() {
            let style = if matches!(ch, '(' | ')' | '[' | ']' | '{' | '}') {
                Some(theme.syntax_bracket)
            } else if matches!(
                ch,
                '+' | '-' | '*' | '/' | '%' | '=' | '<' | '>' | '!' | '&' | '|' | '^' | '~' | '?'
            ) {
                Some(theme.syntax_operator)
            } else if matches!(ch, ',' | ';' | '.' | ':') {
                Some(theme.syntax_punct)
            } else {
                None
            };
            match style {
                Some(style) => {
                    if !buf.is_empty() {
                        out.push_styled(&buf, span.style);
                        buf.clear();
                    }
                    out.push_styled(&ch.to_string(), style);
                }
                None => buf.push(ch),
            }
        }
        if !buf.is_empty() {
            out.push_styled(&buf, span.style);
        }
    }
    out
}

/// 只推进跨行状态，不生成样式；用于从文件开头定位到可见窗口。
pub fn state_after(lang: Language, mut state: HighlightState, text: &str) -> HighlightState {
    let chars: Vec<char> = text.chars().collect();
    let n = chars.len();
    match lang {
        Language::Rust | Language::C => {
            let mut i = 0usize;
            while i < n {
                if state.block_comment {
                    if let Some(pos) = find_pair(&chars, i, '*', '/') {
                        state.block_comment = false;
                        i = pos + 2;
                    } else {
                        break;
                    }
                } else if chars[i] == '/' && i + 1 < n && chars[i + 1] == '/' {
                    break;
                } else if chars[i] == '/' && i + 1 < n && chars[i + 1] == '*' {
                    state.block_comment = true;
                    i += 2;
                } else if chars[i] == '"' {
                    i = scan_quoted(&chars, i, '"');
                } else if lang == Language::C && chars[i] == '\'' {
                    i = scan_quoted(&chars, i, '\'');
                } else if lang == Language::Rust && chars[i] == 'r' {
                    if let Some((end, _)) = rust_raw(&chars, i) {
                        i = end;
                    } else {
                        i += 1;
                    }
                } else {
                    i += 1;
                }
            }
        }
        Language::Markdown => {
            if text.trim_start().starts_with("```") {
                state.fence = !state.fence;
            }
        }
        Language::Python => {
            let mut i = 0usize;
            while i < n {
                if state.triple != 0 {
                    let quote = if state.triple == 1 { '\'' } else { '"' };
                    if let Some(pos) = find_triple(&chars, i, quote) {
                        state.triple = 0;
                        i = pos + 3;
                    } else {
                        break;
                    }
                } else if chars[i] == '#' {
                    break;
                } else if chars[i] == '\'' || chars[i] == '"' {
                    let quote = chars[i];
                    if i + 2 < n && chars[i + 1] == quote && chars[i + 2] == quote {
                        state.triple = if quote == '\'' { 1 } else { 2 };
                        i += 3;
                    } else {
                        i = scan_quoted(&chars, i, quote);
                    }
                } else {
                    i += 1;
                }
            }
        }
        _ => {}
    }
    state
}

fn slice(chars: &[char], start: usize, end: usize) -> String {
    chars[start..end].iter().collect()
}

fn push(line: &mut Line, chars: &[char], start: usize, end: usize, style: Style) {
    if end > start {
        line.push_styled(&slice(chars, start, end), style);
    }
}

fn ident_start(ch: char) -> bool {
    ch.is_ascii_alphabetic() || ch == '_'
}

fn ident(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_'
}

fn scan_quoted(chars: &[char], start: usize, quote: char) -> usize {
    let n = chars.len();
    let mut i = start + 1;
    while i < n {
        if chars[i] == '\\' {
            i += 2;
            continue;
        }
        if chars[i] == quote {
            return i + 1;
        }
        i += 1;
    }
    n
}

fn find_pair(chars: &[char], start: usize, a: char, b: char) -> Option<usize> {
    let mut i = start;
    while i + 1 < chars.len() {
        if chars[i] == a && chars[i + 1] == b {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn find_triple(chars: &[char], start: usize, quote: char) -> Option<usize> {
    let mut i = start;
    while i + 2 < chars.len() {
        if chars[i] == quote && chars[i + 1] == quote && chars[i + 2] == quote {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Rust raw string：`r"..."`, `r#"..."#`, `r##"..."##`。
fn rust_raw(chars: &[char], start: usize) -> Option<(usize, u8)> {
    let n = chars.len();
    if start >= n || chars[start] != 'r' {
        return None;
    }
    let mut i = start + 1;
    let mut hashes = 0u8;
    while i < n && chars[i] == '#' {
        hashes = hashes.saturating_add(1);
        i += 1;
    }
    if i >= n || chars[i] != '"' {
        return None;
    }
    i += 1;
    while i < n {
        if chars[i] == '"' {
            let mut j = i + 1;
            let mut seen = 0u8;
            while j < n && chars[j] == '#' && seen < hashes {
                seen += 1;
                j += 1;
            }
            if seen == hashes {
                return Some((j, hashes));
            }
        }
        i += 1;
    }
    Some((n, hashes))
}

fn word_style(
    word: &str,
    lang: Language,
    next: Option<char>,
    theme: &Theme,
) -> Style {
    if is_keyword(word, lang) {
        return theme.syntax_keyword;
    }
    if is_type(word, lang) {
        return theme.syntax_type;
    }
    if is_constant(word) {
        return theme.syntax_constant;
    }
    if matches!(next, Some('(') | Some('!')) {
        return theme.syntax_function;
    }
    if word.len() > 1 && word.chars().next().is_some_and(|c| c.is_ascii_uppercase()) {
        return theme.syntax_type;
    }
    theme.text
}

fn code_line(
    chars: &[char],
    lang: Language,
    state: &mut HighlightState,
    theme: &Theme,
) -> Line {
    let n = chars.len();
    let mut line = Line::new();
    let mut i = 0usize;
    while i < n {
        if state.block_comment {
            if let Some(pos) = find_pair(chars, i, '*', '/') {
                push(&mut line, chars, i, pos + 2, theme.syntax_comment);
                state.block_comment = false;
                i = pos + 2;
            } else {
                push(&mut line, chars, i, n, theme.syntax_comment);
                i = n;
            }
            continue;
        }
        if chars[i] == '/' && i + 1 < n && chars[i + 1] == '/' {
            push(&mut line, chars, i, n, theme.syntax_comment);
            break;
        }
        if chars[i] == '/' && i + 1 < n && chars[i + 1] == '*' {
            state.block_comment = true;
            push(&mut line, chars, i, i + 2, theme.syntax_comment);
            i += 2;
            continue;
        }
        if chars[i] == '"' {
            let end = scan_quoted(chars, i, '"');
            push(&mut line, chars, i, end, theme.syntax_string);
            i = end;
            continue;
        }
        if lang == Language::C && chars[i] == '\'' {
            let end = scan_quoted(chars, i, '\'');
            push(&mut line, chars, i, end, theme.syntax_string);
            i = end;
            continue;
        }
        if lang == Language::Rust && chars[i] == 'r' {
            if let Some((end, _)) = rust_raw(chars, i) {
                push(&mut line, chars, i, end, theme.syntax_string);
                i = end;
                continue;
            }
        }
        if lang == Language::Rust && chars[i] == '\'' {
            // `'a` 生命周期 vs `'x'` 字符。只把完整字符字面量当 string。
            if i + 2 < n && chars[i + 2] == '\'' {
                push(&mut line, chars, i, i + 3, theme.syntax_string);
                i += 3;
                continue;
            }
        }
        if lang == Language::C && chars[i] == '#' && at_line_start(chars, i) {
            push(&mut line, chars, i, n, theme.syntax_keyword);
            break;
        }
        if chars[i].is_ascii_digit() {
            let mut j = i + 1;
            while j < n && (chars[j].is_ascii_alphanumeric() || matches!(chars[j], '.' | '_' | '\'')) {
                j += 1;
            }
            push(&mut line, chars, i, j, theme.syntax_number);
            i = j;
            continue;
        }
        if ident_start(chars[i]) {
            let mut j = i + 1;
            while j < n && ident(chars[j]) {
                j += 1;
            }
            let word: String = chars[i..j].iter().collect();
            let next = chars[j..].iter().find(|c| !c.is_whitespace()).copied();
            push(&mut line, chars, i, j, word_style(&word, lang, next, theme));
            i = j;
            continue;
        }
        push(&mut line, chars, i, i + 1, theme.text);
        i += 1;
    }
    line
}

fn shell_line(chars: &[char], theme: &Theme) -> Line {
    let n = chars.len();
    let mut line = Line::new();
    let mut i = 0usize;
    while i < n {
        let ch = chars[i];
        if ch == '#' && (i == 0 || chars[i - 1].is_whitespace()) {
            push(&mut line, chars, i, n, theme.syntax_comment);
            break;
        }
        if ch == '\'' || ch == '"' {
            let end = scan_quoted(chars, i, ch);
            push(&mut line, chars, i, end, theme.syntax_string);
            i = end;
            continue;
        }
        if ch == '$' {
            let mut j = i + 1;
            if j < n && chars[j] == '{' {
                j += 1;
                while j < n && chars[j] != '}' {
                    j += 1;
                }
                if j < n {
                    j += 1;
                }
            } else {
                while j < n && ident(chars[j]) {
                    j += 1;
                }
            }
            push(&mut line, chars, i, j, theme.syntax_key);
            i = j;
            continue;
        }
        if ch.is_ascii_digit() {
            let mut j = i + 1;
            while j < n && (chars[j].is_ascii_alphanumeric() || chars[j] == '.') {
                j += 1;
            }
            push(&mut line, chars, i, j, theme.syntax_number);
            i = j;
            continue;
        }
        if ident_start(ch) {
            let mut j = i + 1;
            while j < n && ident(chars[j]) {
                j += 1;
            }
            let word: String = chars[i..j].iter().collect();
            let style = if is_keyword(&word, Language::Shell) {
                theme.syntax_keyword
            } else if is_shell_builtin(&word) {
                theme.syntax_function
            } else {
                theme.text
            };
            push(&mut line, chars, i, j, style);
            i = j;
            continue;
        }
        push(&mut line, chars, i, i + 1, theme.text);
        i += 1;
    }
    line
}

fn json_line(chars: &[char], theme: &Theme) -> Line {
    let n = chars.len();
    let mut line = Line::new();
    let mut i = 0usize;
    while i < n {
        let ch = chars[i];
        if ch == '"' {
            let end = scan_quoted(chars, i, '"');
            let mut j = end;
            while j < n && chars[j].is_whitespace() {
                j += 1;
            }
            let style = if j < n && chars[j] == ':' {
                theme.syntax_key
            } else {
                theme.syntax_string
            };
            push(&mut line, chars, i, end, style);
            i = end;
            continue;
        }
        if ch.is_ascii_digit() || (ch == '-' && i + 1 < n && chars[i + 1].is_ascii_digit()) {
            let mut j = i + 1;
            while j < n && (chars[j].is_ascii_digit() || matches!(chars[j], '.' | 'e' | 'E' | '+' | '-')) {
                j += 1;
            }
            push(&mut line, chars, i, j, theme.syntax_number);
            i = j;
            continue;
        }
        if ident_start(ch) {
            let mut j = i + 1;
            while j < n && ident(chars[j]) {
                j += 1;
            }
            let word: String = chars[i..j].iter().collect();
            let style = if matches!(word.as_str(), "true" | "false" | "null") {
                theme.syntax_constant
            } else {
                theme.text
            };
            push(&mut line, chars, i, j, style);
            i = j;
            continue;
        }
        push(&mut line, chars, i, i + 1, theme.text);
        i += 1;
    }
    line
}

fn config_line(chars: &[char], theme: &Theme) -> Line {
    let n = chars.len();
    let mut line = Line::new();
    let mut i = 0usize;
    while i < n && chars[i].is_whitespace() {
        push(&mut line, chars, i, i + 1, theme.text);
        i += 1;
    }
    if i >= n {
        return line;
    }
    if matches!(chars[i], '#' | ';') {
        push(&mut line, chars, i, n, theme.syntax_comment);
        return line;
    }
    if chars[i] == '[' {
        let mut j = i;
        while j < n && chars[j] != ']' {
            j += 1;
        }
        if j < n {
            j += 1;
        }
        push(&mut line, chars, i, j, theme.syntax_heading);
        i = j;
        push(&mut line, chars, i, n, theme.text);
        return line;
    }
    // key = value / key: value
    let mut sep = None;
    let mut j = i;
    let mut quote: Option<char> = None;
    while j < n {
        let ch = chars[j];
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            }
        } else if ch == '"' || ch == '\'' {
            quote = Some(ch);
        } else if ch == '=' || ch == ':' {
            sep = Some(j);
            break;
        } else if ch == '#' || ch == ';' {
            break;
        }
        j += 1;
    }
    if let Some(sep_pos) = sep {
        let mut key_end = sep_pos;
        while key_end > i && chars[key_end - 1].is_whitespace() {
            key_end -= 1;
        }
        push(&mut line, chars, i, key_end, theme.syntax_key);
        push(&mut line, chars, key_end, sep_pos + 1, theme.text);
        i = sep_pos + 1;
    }
    while i < n {
        let ch = chars[i];
        if matches!(ch, '#' | ';') {
            push(&mut line, chars, i, n, theme.syntax_comment);
            break;
        }
        if ch == '"' || ch == '\'' {
            let end = scan_quoted(chars, i, ch);
            push(&mut line, chars, i, end, theme.syntax_string);
            i = end;
            continue;
        }
        if ch.is_ascii_digit() || (ch == '-' && i + 1 < n && chars[i + 1].is_ascii_digit()) {
            let mut j = i + 1;
            while j < n && (chars[j].is_ascii_alphanumeric() || matches!(chars[j], '.' | '-' | '_')) {
                j += 1;
            }
            push(&mut line, chars, i, j, theme.syntax_number);
            i = j;
            continue;
        }
        if ident_start(ch) {
            let mut j = i + 1;
            while j < n && ident(chars[j]) {
                j += 1;
            }
            let word: String = chars[i..j].iter().collect();
            let style = if matches!(
                word.as_str(),
                "true" | "false" | "on" | "off" | "yes" | "no" | "null"
            ) {
                theme.syntax_constant
            } else {
                theme.text
            };
            push(&mut line, chars, i, j, style);
            i = j;
            continue;
        }
        push(&mut line, chars, i, i + 1, theme.text);
        i += 1;
    }
    line
}

fn markdown_line(chars: &[char], state: &mut HighlightState, theme: &Theme) -> Line {
    let n = chars.len();
    let text: String = chars.iter().collect();
    let trimmed = text.trim_start();
    if state.fence {
        if trimmed.starts_with("```") {
            state.fence = false;
            return Line::styled(text, theme.syntax_comment);
        }
        return Line::styled(text, theme.syntax_string);
    }
    if trimmed.starts_with("```") {
        state.fence = true;
        return Line::styled(text, theme.syntax_comment);
    }
    if trimmed.starts_with('#') {
        return Line::styled(text, theme.syntax_heading);
    }
    let mut line = Line::new();
    let mut i = 0usize;
    while i < n && chars[i].is_whitespace() {
        push(&mut line, chars, i, i + 1, theme.text);
        i += 1;
    }
    if i < n && chars[i] == '>' {
        push(&mut line, chars, i, i + 1, theme.syntax_keyword);
        push(&mut line, chars, i + 1, n, theme.syntax_comment);
        return line;
    }
    if i + 1 < n && matches!(chars[i], '-' | '*' | '+') && chars[i + 1] == ' ' {
        push(&mut line, chars, i, i + 2, theme.syntax_keyword);
        i += 2;
    }
    while i < n {
        if chars[i] == '`' {
            let mut j = i + 1;
            while j < n && chars[j] != '`' {
                j += 1;
            }
            if j < n {
                j += 1;
            }
            push(&mut line, chars, i, j, theme.syntax_string);
            i = j;
        } else {
            push(&mut line, chars, i, i + 1, theme.text);
            i += 1;
        }
    }
    line
}

fn python_line(chars: &[char], state: &mut HighlightState, theme: &Theme) -> Line {
    let n = chars.len();
    let mut line = Line::new();
    let mut i = 0usize;
    while i < n {
        if state.triple != 0 {
            let quote = if state.triple == 1 { '\'' } else { '"' };
            if let Some(pos) = find_triple(chars, i, quote) {
                push(&mut line, chars, i, pos + 3, theme.syntax_string);
                state.triple = 0;
                i = pos + 3;
            } else {
                push(&mut line, chars, i, n, theme.syntax_string);
                i = n;
            }
            continue;
        }
        let ch = chars[i];
        if ch == '#' {
            push(&mut line, chars, i, n, theme.syntax_comment);
            break;
        }
        if ch == '\'' || ch == '"' {
            if i + 2 < n && chars[i + 1] == ch && chars[i + 2] == ch {
                state.triple = if ch == '\'' { 1 } else { 2 };
                push(&mut line, chars, i, i + 3, theme.syntax_string);
                i += 3;
                continue;
            }
            let end = scan_quoted(chars, i, ch);
            push(&mut line, chars, i, end, theme.syntax_string);
            i = end;
            continue;
        }
        if ch == '@' {
            let mut j = i + 1;
            while j < n && ident(chars[j]) {
                j += 1;
            }
            push(&mut line, chars, i, j, theme.syntax_function);
            i = j;
            continue;
        }
        if ch.is_ascii_digit() {
            let mut j = i + 1;
            while j < n && (chars[j].is_ascii_alphanumeric() || matches!(chars[j], '.' | '_')) {
                j += 1;
            }
            push(&mut line, chars, i, j, theme.syntax_number);
            i = j;
            continue;
        }
        if ident_start(ch) {
            let mut j = i + 1;
            while j < n && ident(chars[j]) {
                j += 1;
            }
            let word: String = chars[i..j].iter().collect();
            let next = chars[j..].iter().find(|c| !c.is_whitespace()).copied();
            let style = if is_keyword(&word, Language::Python) {
                theme.syntax_keyword
            } else if is_python_builtin(&word) || next == Some('(') {
                theme.syntax_function
            } else if matches!(word.as_str(), "True" | "False" | "None") {
                theme.syntax_constant
            } else if word.chars().next().is_some_and(|c| c.is_ascii_uppercase()) {
                theme.syntax_type
            } else {
                theme.text
            };
            push(&mut line, chars, i, j, style);
            i = j;
            continue;
        }
        push(&mut line, chars, i, i + 1, theme.text);
        i += 1;
    }
    line
}

fn at_line_start(chars: &[char], index: usize) -> bool {
    chars[..index].iter().all(|ch| ch.is_whitespace())
}

fn is_constant(word: &str) -> bool {
    matches!(
        word,
        "true" | "false" | "None" | "Some" | "Ok" | "Err" | "NULL" | "null"
    )
}

fn is_keyword(word: &str, lang: Language) -> bool {
    match lang {
        Language::Rust => matches!(
            word,
            "as" | "async" | "await" | "break" | "const" | "continue" | "crate" | "dyn"
                | "else" | "enum" | "extern" | "false" | "fn" | "for" | "if" | "impl"
                | "in" | "let" | "loop" | "match" | "mod" | "move" | "mut" | "pub"
                | "ref" | "return" | "self" | "Self" | "static" | "struct" | "super"
                | "trait" | "true" | "type" | "unsafe" | "use" | "where" | "while"
                | "macro_rules" | "union"
        ),
        Language::C => matches!(
            word,
            "auto" | "break" | "case" | "char" | "const" | "continue" | "default" | "do"
                | "double" | "else" | "enum" | "extern" | "float" | "for" | "goto" | "if"
                | "inline" | "int" | "long" | "register" | "restrict" | "return" | "short"
                | "signed" | "sizeof" | "static" | "struct" | "switch" | "typedef" | "union"
                | "unsigned" | "void" | "volatile" | "while" | "_Bool" | "bool" | "NULL"
                | "true" | "false"
        ),
        Language::Shell => matches!(
            word,
            "if" | "then" | "else" | "elif" | "fi" | "for" | "while" | "until" | "do"
                | "done" | "case" | "esac" | "function" | "in" | "export" | "local"
                | "return" | "break" | "continue" | "shift" | "source" | "alias"
                | "unset" | "readonly" | "declare" | "typeset"
        ),
        Language::Python => matches!(
            word,
            "and" | "as" | "assert" | "async" | "await" | "break" | "class" | "continue"
                | "def" | "del" | "elif" | "else" | "except" | "finally" | "for" | "from"
                | "global" | "if" | "import" | "in" | "is" | "lambda" | "nonlocal" | "not"
                | "or" | "pass" | "raise" | "return" | "try" | "while" | "with" | "yield"
                | "match" | "case"
        ),
        _ => false,
    }
}

fn is_type(word: &str, lang: Language) -> bool {
    match lang {
        Language::Rust => matches!(
            word,
            "bool" | "char" | "str" | "String" | "Vec" | "Option" | "Result" | "Box"
                | "Rc" | "Arc" | "Cell" | "RefCell" | "HashMap" | "BTreeMap" | "i8"
                | "i16" | "i32" | "i64" | "i128" | "isize" | "u8" | "u16" | "u32"
                | "u64" | "u128" | "usize" | "f32" | "f64"
        ),
        Language::C => matches!(
            word,
            "char" | "short" | "int" | "long" | "float" | "double" | "void" | "bool"
                | "size_t" | "ssize_t" | "uint8_t" | "uint16_t" | "uint32_t" | "uint64_t"
                | "int8_t" | "int16_t" | "int32_t" | "int64_t"
        ),
        _ => false,
    }
}

fn is_shell_builtin(word: &str) -> bool {
    matches!(
        word,
        "echo" | "printf" | "cd" | "pwd" | "read" | "set" | "shift" | "exec" | "eval"
            | "trap" | "umask" | "wait" | "test" | "true" | "false" | "exit" | "kill"
    )
}

fn is_python_builtin(word: &str) -> bool {
    matches!(
        word,
        "print" | "len" | "range" | "open" | "int" | "str" | "float" | "bool" | "list"
            | "dict" | "set" | "tuple" | "sum" | "min" | "max" | "enumerate" | "zip"
            | "isinstance" | "super" | "object" | "type"
    )
}
