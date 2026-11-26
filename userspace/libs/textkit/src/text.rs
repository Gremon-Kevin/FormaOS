//! 文本宽度与切片工具：CJK 双宽、组合字符、ANSI 感知截断。

pub fn char_width(ch: char) -> usize {
    let c = ch as u32;
    if c == 0 || c < 0x20 || (0x7f..=0x9f).contains(&c) {
        return 0;
    }
    if (0x0300..=0x036f).contains(&c)
        || (0x1ab0..=0x1aff).contains(&c)
        || (0x1dc0..=0x1dff).contains(&c)
        || (0x20d0..=0x20ff).contains(&c)
        || (0xfe00..=0xfe0f).contains(&c)
        || (0xfe20..=0xfe2f).contains(&c)
        || (0x200b..=0x200f).contains(&c)
        || (0x202a..=0x202e).contains(&c)
        || (0x2060..=0x2064).contains(&c)
    {
        return 0;
    }
    if (0x1100..=0x115f).contains(&c)
        || (0x2e80..=0xa4cf).contains(&c)
        || (0xac00..=0xd7a3).contains(&c)
        || (0xf900..=0xfaff).contains(&c)
        || (0xfe30..=0xfe4f).contains(&c)
        || (0xff00..=0xff60).contains(&c)
        || (0xffe0..=0xffe6).contains(&c)
        || (0x1f300..=0x1f64f).contains(&c)
        || (0x1f900..=0x1f9ff).contains(&c)
        || (0x1f680..=0x1f6ff).contains(&c)
        || (0x1f1e6..=0x1f1ff).contains(&c)
        || (0x20000..=0x3fffd).contains(&c)
    {
        2
    } else {
        1
    }
}

pub fn width(text: &str) -> usize {
    let mut used = 0;
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            skip_escape(&mut chars);
            continue;
        }
        used += char_width(ch);
    }
    used
}

fn skip_escape(chars: &mut core::iter::Peekable<core::str::Chars<'_>>) {
    if chars.peek() == Some(&'[') {
        chars.next();
        while let Some(next) = chars.next() {
            if ('@'..='~').contains(&next) {
                return;
            }
        }
    } else if chars.peek() == Some(&']') {
        chars.next();
        while let Some(next) = chars.next() {
            if next == '\x07' {
                return;
            }
            if next == '\x1b' && chars.peek() == Some(&'\\') {
                chars.next();
                return;
            }
        }
    }
}

pub fn truncate(text: &str, target: usize) -> String {
    let mut out = String::with_capacity(text.len().min(target * 4 + 16));
    let mut used = 0usize;
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            out.push(ch);
            if chars.peek() == Some(&'[') {
                out.push(chars.next().unwrap());
                while let Some(next) = chars.next() {
                    out.push(next);
                    if ('@'..='~').contains(&next) {
                        break;
                    }
                }
            } else if chars.peek() == Some(&']') {
                out.push(chars.next().unwrap());
                while let Some(next) = chars.next() {
                    out.push(next);
                    if next == '\x07' {
                        break;
                    }
                    if next == '\x1b' && chars.peek() == Some(&'\\') {
                        out.push(chars.next().unwrap());
                        break;
                    }
                }
            }
            continue;
        }
        let w = char_width(ch);
        if used + w > target {
            break;
        }
        out.push(ch);
        used += w;
    }
    out
}

pub fn take_width(text: &str, target: usize) -> String {
    let mut out = String::new();
    let mut used = 0usize;
    for ch in text.chars() {
        let w = char_width(ch);
        if used + w > target {
            break;
        }
        out.push(ch);
        used += w;
    }
    out
}

pub fn slice_width(text: &str, skip: usize, max: usize) -> String {
    let mut out = String::new();
    let mut col = 0usize;
    let mut used = 0usize;
    for ch in text.chars() {
        let w = char_width(ch);
        if col + w <= skip {
            col += w;
            continue;
        }
        if used + w > max {
            break;
        }
        out.push(ch);
        used += w;
        col += w;
    }
    out
}

pub fn pad(text: &str, target: usize) -> String {
    let used = width(text);
    if used >= target {
        text.to_string()
    } else {
        format!("{text}{}", " ".repeat(target - used))
    }
}

pub fn pad_left(text: &str, target: usize) -> String {
    let used = width(text);
    if used >= target {
        text.to_string()
    } else {
        format!("{}{text}", " ".repeat(target - used))
    }
}

pub fn wrap(text: &str, target: usize) -> Vec<String> {
    let target = target.max(1);
    let mut out = Vec::new();
    for raw in text.split('\n') {
        if raw.is_empty() {
            out.push(String::new());
            continue;
        }
        let mut line = String::new();
        let mut used = 0usize;
        let mut last_space: Option<(usize, usize)> = None;
        for ch in raw.chars() {
            let w = char_width(ch);
            if used + w > target && !line.is_empty() {
                if let Some((byte, _)) = last_space {
                    let rest = line.split_off(byte);
                    out.push(line.clone());
                    line = rest.trim_start().to_string();
                    used = width(&line);
                    last_space = None;
                } else {
                    out.push(std::mem::take(&mut line));
                    used = 0;
                }
            }
            if ch == ' ' {
                last_space = Some((line.len(), used));
            }
            line.push(ch);
            used += w;
        }
        out.push(line);
    }
    if out.is_empty() {
        out.push(String::new());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cjk_width() {
        assert_eq!(width("abc"), 3);
        assert_eq!(width("中a"), 3);
        assert_eq!(truncate("中a", 1), "");
        assert_eq!(truncate("中a", 2), "中");
    }

    #[test]
    fn ansi_width_and_truncate() {
        let text = "\x1b[31mred\x1b[0m中";
        assert_eq!(width(text), 4);
        assert_eq!(truncate(text, 3), "\x1b[31mred\x1b[0m");
    }

    #[test]
    fn slice_columns() {
        assert_eq!(slice_width("abcdef", 2, 3), "cde");
        assert_eq!(slice_width("中文ab", 2, 2), "文");
    }
}
