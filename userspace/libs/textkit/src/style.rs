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
        let muted = Color::Rgb(139, 147, 167);
        let border = Color::Rgb(59, 66, 97);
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
            shade: Style::new().fg(Color::Rgb(100, 108, 130)).dim(),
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

    pub fn marker(self) -> &'static str {
        if self.ascii { ">" } else { "▸" }
    }
}
