//! 底栏键位提示、页签与命中区域。

use crate::event::Key;
use crate::frame::{Frame, Line};
use crate::style::{Theme};
use crate::text::{truncate, width};

#[derive(Clone, Debug)]
pub struct Hint {
    pub label: String,
    pub key: Key,
}

impl Hint {
    pub fn clickable(label: impl Into<String>, key: Key) -> Hint {
        Hint { label: label.into(), key }
    }

    pub fn info(label: impl Into<String>) -> Hint {
        Hint { label: label.into(), key: Key::Other }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BarHit {
    pub start: usize,
    pub end: usize,
    pub key: Key,
}

#[derive(Clone, Debug)]
pub struct StatusBar {
    /// 左侧完整文本；不填则由 hints 自动拼。
    pub left: Option<String>,
    pub hints: Vec<Hint>,
    pub right: String,
}

impl StatusBar {
    pub fn from_hints(hints: Vec<Hint>) -> StatusBar {
        StatusBar { left: None, hints, right: String::new() }
    }

    fn fitted_left(&self, avail: usize) -> String {
        if let Some(left) = &self.left {
            return truncate(left, avail);
        }
        let labels: Vec<&str> = self.hints.iter().map(|hint| hint.label.as_str()).collect();
        if labels.is_empty() {
            return String::new();
        }
        let full = format!("  {}", labels.join("   "));
        if width(&full) <= avail {
            return full;
        }
        let tight = format!("  {}", labels.join(" "));
        if width(&tight) <= avail {
            return tight;
        }
        // 窄终端：从尾部保留尽可能多的按键提示，优先保留“退出”等最后一项。
        let mut kept: Vec<&str> = Vec::new();
        for label in labels.iter().rev() {
            let mut candidate = Vec::with_capacity(kept.len() + 1);
            candidate.push(*label);
            candidate.extend(kept.iter().copied());
            if width(&format!("  {}", candidate.join(" "))) <= avail {
                kept.insert(0, label);
            } else {
                break;
            }
        }
        let mut out = if kept.is_empty() {
            truncate(&full, avail)
        } else {
            let text = format!("  {}", kept.join(" "));
            if kept.len() < labels.len() {
                format!("…{}", text.trim_start())
            } else {
                text
            }
        };
        if width(&out) > avail {
            out = truncate(&out, avail);
        }
        out
    }

    /// 计算底栏左文本与可点区域；`draw` 与 `hits` 共用同一份布局。
    fn layout(&self, total: usize) -> (String, Vec<BarHit>) {
        let right_w = width(&self.right);
        let left_avail = if right_w == 0 {
            total
        } else {
            total.saturating_sub(right_w + 1)
        };
        let left = self.fitted_left(left_avail);
        let mut hits = Vec::new();
        for hint in &self.hints {
            if hint.key == Key::Other {
                continue;
            }
            if let Some(offset) = left.find(&hint.label) {
                let start = width(&left[..offset]);
                hits.push(BarHit {
                    start,
                    end: start + width(&hint.label),
                    key: hint.key,
                });
            }
        }
        (left, hits)
    }

    /// 只取可点区域，不绘制。`custom_draw` 页面用它做底栏命中。
    pub fn hits(&self, total: usize) -> Vec<BarHit> {
        self.layout(total).1
    }

    pub fn draw(
        &self,
        frame: &mut Frame,
        y: usize,
        total: usize,
        theme: &Theme,
    ) -> Vec<BarHit> {
        if y >= frame.height {
            return Vec::new();
        }
        let (left, hits) = self.layout(total);
        let right_w = width(&self.right);
        let mut line = Line::styled(" ".repeat(total), theme.status);
        line = line.splice(0, &Line::styled(left, theme.status_text), theme.status);
        if right_w > 0 && right_w < total {
            line = line.splice(
                total - right_w,
                &Line::styled(self.right.clone(), theme.status_text),
                theme.status,
            );
        }
        frame.set_line(y, line);
        hits
    }
}

#[derive(Clone, Debug)]
pub struct Tab {
    pub label: String,
    pub badge: Option<String>,
}

impl Tab {
    pub fn new(label: impl Into<String>) -> Tab {
        Tab { label: label.into(), badge: None }
    }

    pub fn badge(mut self, badge: impl Into<String>) -> Tab {
        self.badge = Some(badge.into());
        self
    }
}

#[derive(Clone, Debug, Default)]
pub struct Tabs {
    pub tabs: Vec<Tab>,
    pub active: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TabHit {
    pub start: usize,
    pub end: usize,
    pub index: usize,
}

impl Tabs {
    pub fn new(tabs: Vec<Tab>, active: usize) -> Tabs {
        Tabs { tabs, active }
    }

    pub fn draw(
        &self,
        frame: &mut Frame,
        y: usize,
        total: usize,
        theme: &Theme,
    ) -> Vec<TabHit> {
        if y >= frame.height || self.tabs.is_empty() {
            return Vec::new();
        }
        let text_of = |tab: &Tab| match &tab.badge {
            Some(badge) => format!("{} {}", tab.label, badge),
            None => tab.label.clone(),
        };
        // 依次尝试：带编号 → 只带文字 → 只带编号。文字优先于编号，
        // 避免分组多了以后整条页签栏变成一串数字。
        let numbered: Vec<String> = self
            .tabs
            .iter()
            .enumerate()
            .map(|(index, tab)| format!(" {} {} ", index + 1, text_of(tab)))
            .collect();
        let plain: Vec<String> = self
            .tabs
            .iter()
            .map(|tab| format!(" {} ", text_of(tab)))
            .collect();
        let numbers: Vec<String> = self
            .tabs
            .iter()
            .enumerate()
            .map(|(index, _)| format!(" {} ", index + 1))
            .collect();
        let fits = |labels: &[String]| {
            2 + labels.iter().map(|label| width(label) + 1).sum::<usize>() <= total
        };
        let labels = if fits(&numbered) {
            numbered
        } else if fits(&plain) {
            plain
        } else {
            numbers
        };
        let mut line = Line::new();
        let mut x = 2usize;
        let mut hits = Vec::new();
        for (index, label) in labels.iter().enumerate() {
            let label_w = width(label);
            if x + label_w > total {
                break;
            }
            let style = if index == self.active {
                theme.tab_active
            } else {
                theme.tab_inactive
            };
            line = line.splice(x, &Line::styled(label.as_str(), style), theme.text);
            hits.push(TabHit { start: x, end: x + label_w, index });
            x += label_w + 1;
        }
        frame.set_line(y, line);
        hits
    }
}
