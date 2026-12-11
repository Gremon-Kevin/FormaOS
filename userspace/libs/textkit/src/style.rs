//! 颜色、样式、主题与渲染模式。

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Color {
    Default,
    Basic(u8),
    Fixed(u8),
    Rgb(u8, u8, u8),
}

impl Color {
    fn write_sgr(self, out: &mut String, bg: bool) {
        match self {
            Color::Default => {}
            Color::Basic(n) => {
                let base = if bg { 40 } else { 30 };
                out.push_str(&format!("{}", base + (n & 7)));
            }
            Color::Fixed(n) => out.push_str(&format!("{};5;{n}", if bg { 48 } else { 38 })),
            Color::Rgb(r, g, b) => {
                out.push_str(&format!("{};2;{};{};{}", if bg { 48 } else { 38 }, r, g, b))
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Style {
    pub fg: Color,
    pub bg: Color,
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    pub underline: bool,
    pub reverse: bool,
}

impl Default for Style {
    fn default() -> Self {
        Self::new()
    }
}

impl Style {
    pub const fn new() -> Self {
        Self {
            fg: Color::Default,
            bg: Color::Default,
            bold: false,
            dim: false,
            italic: false,
            underline: false,
            reverse: false,
        }
    }

    pub const fn fg(mut self, color: Color) -> Self {
        self.fg = color;
        self
    }

    pub const fn bg(mut self, color: Color) -> Self {
        self.bg = color;
        self
    }

    pub const fn bold(mut self) -> Self {
        self.bold = true;
        self
    }

    pub const fn dim(mut self) -> Self {
        self.dim = true;
        self
    }

    pub const fn italic(mut self) -> Self {
        self.italic = true;
        self
    }

    pub const fn underline(mut self) -> Self {
        self.underline = true;
        self
    }

    pub const fn reverse(mut self) -> Self {
        self.reverse = true;
        self
    }

    pub fn is_plain(&self) -> bool {
        *self == Style::new()
    }

    pub fn write_prefix(&self, color: bool, out: &mut String) {
        if self.is_plain() {
            return;
        }
        if color {
            let mut codes = String::new();
            if self.fg != Color::Default {
                self.fg.write_sgr(&mut codes, false);
            }
            if self.bg != Color::Default {
                if !codes.is_empty() {
                    codes.push(';');
                }
                self.bg.write_sgr(&mut codes, true);
            }
            if !codes.is_empty() {
                out.push_str("\x1b[");
                out.push_str(&codes);
                out.push('m');
            }
        }
        // 属性逐条输出：保留独立的 ESC[3m（斜体）等序列。
        if self.bold {
            out.push_str("\x1b[1m");
        }
        if self.dim {
            out.push_str("\x1b[2m");
        }
        if self.italic {
            out.push_str("\x1b[3m");
        }
        if self.underline {
            out.push_str("\x1b[4m");
        }
        if self.reverse {
            out.push_str("\x1b[7m");
        }
    }

    pub fn write_suffix(&self, out: &mut String) {
        if self.bold || self.dim {
            out.push_str("\x1b[22m");
        }
        if self.italic {
            out.push_str("\x1b[23m");
        }
        if self.underline {
            out.push_str("\x1b[24m");
        }
        if self.reverse {
            out.push_str("\x1b[27m");
        }
        // 前景/背景必须逐 span 复位，否则带底色的 span（选中行、活动页签）
        // 会把颜色带到同一行的后续 span 上。
        if self.fg != Color::Default {
            out.push_str("\x1b[39m");
        }
        if self.bg != Color::Default {
            out.push_str("\x1b[49m");
        }
    }

    pub fn with_italic(mut self) -> Self {
        self.italic = true;
        self
    }

    pub fn with_underline(mut self) -> Self {
        self.underline = true;
        self
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Normal,
    Muted,
    Accent,
    Ok,
    Warn,
    Error,
    Danger,
}

impl Default for Tone {
    fn default() -> Self {
        Tone::Normal
    }
}

#[derive(Clone, Debug)]
pub struct Theme {
    pub text: Style,
    pub title: Style,
    pub title_right: Style,
    pub muted: Style,
    pub accent: Style,
    pub ok: Style,
    pub warn: Style,
    pub error: Style,
    pub border: Style,
    pub border_focus: Style,
    pub tab_active: Style,
    pub tab_inactive: Style,
    pub table_header: Style,
    pub table_rule: Style,
    pub selected: Style,
    pub hover: Style,
    pub status: Style,
    pub status_key: Style,
    pub status_text: Style,
    pub dialog: Style,
    pub dialog_title: Style,
    pub button: Style,
    pub button_focus: Style,
    pub button_danger: Style,
    pub input: Style,
    pub shade: Style,
    pub syntax_keyword: Style,
    pub syntax_string: Style,
    pub syntax_comment: Style,
    pub syntax_number: Style,
    pub syntax_type: Style,
    pub syntax_function: Style,
    pub syntax_constant: Style,
    pub syntax_key: Style,
    pub syntax_heading: Style,
    /// 括号配对高亮。
    pub syntax_matched: Style,
    /// 括号/分隔符染色。
    pub syntax_bracket: Style,
    /// 运算符。
    pub syntax_operator: Style,
    /// 标点（, ; . :）。
    pub syntax_punct: Style,
}

impl Default for Theme {
    fn default() -> Self {
        Self::dark()
    }
}

impl Theme {
    pub fn dark() -> Self {
        let white = Color::Rgb(230, 237, 243);
        let bar_bg = Color::Rgb(32, 40, 64);
        let dialog_bg = Color::Rgb(24, 30, 46);
        let accent = Color::Rgb(122, 162, 247);
        let muted = Color::Rgb(162, 170, 190);
        let border = Color::Rgb(86, 96, 132);
        let selected_bg = Color::Rgb(47, 59, 92);
        Self {
            text: Style::new().fg(white),
            title: Style::new().fg(white).bold(),
            title_right: Style::new().fg(muted),
            muted: Style::new().fg(muted),
            accent: Style::new().fg(accent).bold(),
            ok: Style::new().fg(Color::Rgb(158, 206, 106)),
            warn: Style::new().fg(Color::Rgb(224, 175, 104)),
            error: Style::new().fg(Color::Rgb(247, 118, 142)),
            border: Style::new().fg(border),
            border_focus: Style::new().fg(accent),
            tab_active: Style::new().fg(bar_bg).bg(accent).bold(),
            tab_inactive: Style::new().fg(muted),
            table_header: Style::new().fg(accent).bold(),
            table_rule: Style::new().fg(border),
            selected: Style::new().fg(white).bg(selected_bg).bold(),
            hover: Style::new().fg(white).bg(Color::Rgb(38, 46, 70)),
            status: Style::new().fg(white).bg(bar_bg),
            status_key: Style::new().fg(Color::Rgb(182, 200, 255)).bg(bar_bg).bold(),
            status_text: Style::new().fg(Color::Rgb(214, 222, 240)).bg(bar_bg),
            dialog: Style::new().fg(white).bg(dialog_bg),
            dialog_title: Style::new().fg(accent).bg(dialog_bg).bold(),
            button: Style::new().fg(white).bg(dialog_bg),
            button_focus: Style::new().fg(bar_bg).bg(accent).bold(),
            button_danger: Style::new()
                .fg(Color::Rgb(255, 230, 235))
                .bg(Color::Rgb(160, 48, 72))
                .bold(),
            input: Style::new().fg(white).bg(Color::Rgb(18, 23, 36)),
            shade: Style::new().fg(Color::Rgb(140, 148, 170)),
            syntax_keyword: Style::new().fg(Color::Rgb(198, 120, 221)).bold(),
            syntax_string: Style::new().fg(Color::Rgb(158, 206, 106)),
            syntax_comment: Style::new().fg(Color::Rgb(146, 154, 176)).italic(),
            syntax_number: Style::new().fg(Color::Rgb(255, 158, 100)),
            syntax_type: Style::new().fg(Color::Rgb(115, 201, 214)),
            syntax_function: Style::new().fg(Color::Rgb(122, 162, 247)),
            syntax_constant: Style::new().fg(Color::Rgb(224, 175, 104)),
            syntax_key: Style::new().fg(Color::Rgb(125, 207, 255)),
            syntax_heading: Style::new().fg(Color::Rgb(122, 162, 247)).bold().underline(),
            syntax_matched: Style::new()
                .fg(Color::Rgb(255, 224, 138))
                .bg(Color::Rgb(74, 62, 20))
                .bold(),
            syntax_bracket: Style::new().fg(Color::Rgb(255, 199, 119)),
            syntax_operator: Style::new().fg(Color::Rgb(137, 180, 250)),
            syntax_punct: Style::new().fg(Color::Rgb(154, 163, 184)),
        }
    }

    pub fn ascii() -> Self {
        let mut theme = Self::dark();
        for style in [
            &mut theme.text,
            &mut theme.title,
            &mut theme.title_right,
            &mut theme.muted,
            &mut theme.accent,
            &mut theme.ok,
            &mut theme.warn,
            &mut theme.error,
            &mut theme.border,
            &mut theme.border_focus,
            &mut theme.table_header,
            &mut theme.table_rule,
            &mut theme.status,
            &mut theme.status_text,
            &mut theme.status_key,
            &mut theme.dialog,
            &mut theme.dialog_title,
            &mut theme.button,
            &mut theme.input,
            &mut theme.shade,
            &mut theme.syntax_keyword,
            &mut theme.syntax_string,
            &mut theme.syntax_comment,
            &mut theme.syntax_number,
            &mut theme.syntax_type,
            &mut theme.syntax_function,
            &mut theme.syntax_constant,
            &mut theme.syntax_key,
            &mut theme.syntax_heading,
            &mut theme.syntax_matched,
            &mut theme.syntax_bracket,
            &mut theme.syntax_operator,
            &mut theme.syntax_punct,
        ] {
            style.fg = Color::Default;
            style.bg = Color::Default;
        }
        theme.selected = Style::new().reverse().bold();
        theme.hover = Style::new().reverse();
        theme.tab_active = Style::new().reverse().bold();
        theme.tab_inactive = Style::new().dim();
        theme.button_focus = Style::new().reverse().bold();
        theme.button_danger = Style::new().reverse().bold();
        theme
    }

    pub fn tone(&self, tone: Tone) -> Style {
        match tone {
            Tone::Normal => self.text,
            Tone::Muted => self.muted,
            Tone::Accent => self.accent,
            Tone::Ok => self.ok,
            Tone::Warn => self.warn,
            Tone::Error => self.error,
            Tone::Danger => self.error.bold(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RenderMode {
    pub color: bool,
    pub ascii: bool,
}

impl Default for RenderMode {
    fn default() -> Self {
        Self { color: true, ascii: false }
    }
}

impl RenderMode {
    pub fn detect(args: &[String]) -> Self {
        let mut ascii = false;
        let mut no_color = false;
        for arg in args {
            match arg.as_str() {
                "--ascii" => ascii = true,
                "--no-color" | "--no-colour" => no_color = true,
                _ => {}
            }
        }
        if std::env::var_os("FORMA_ASCII").is_some() {
            ascii = true;
        }
        if std::env::var_os("NO_COLOR").is_some() {
            no_color = true;
        }
        if std::env::var("TERM").map(|term| term == "dumb").unwrap_or(false) {
            no_color = true;
        }
        Self { color: !no_color, ascii }
    }

    pub fn theme(self) -> Theme {
        if self.ascii {
            Theme::ascii()
        } else {
            Theme::dark()
        }
    }

    pub fn hline_char(self) -> char {
        if self.ascii { '-' } else { '─' }
    }

    pub fn vline_char(self) -> char {
        if self.ascii { '|' } else { '│' }
    }

    /// 光标标记。`▸` 在控制台字体里缺字（渲染成方框），恒用 ASCII `>`。
    pub fn marker(self) -> &'static str {
        ">"
    }
}
