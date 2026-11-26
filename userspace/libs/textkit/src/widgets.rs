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

    fn left_text(&self) -> String {
        if let Some(left) = &self.left {
            return left.clone();
        }
        let labels: Vec<&str> = self.hints.iter().map(|hint| hint.label.as_str()).collect();
        format!("  {}", labels.join("   "))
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
        let right = self.right.clone();
        let right_w = width(&right);
        let left_avail = if right_w == 0 {
            total
        } else {
            total.saturating_sub(right_w + 1)
        };
        let left = truncate(&self.left_text(), left_avail);
        let mut line = Line::styled(" ".repeat(total), theme.status);
        line = line.splice(0, &Line::styled(left.clone(), theme.status_text), theme.status);
        if right_w > 0 && right_w < total {
            line = line.splice(
                total - right_w,
                &Line::styled(right, theme.status_text),
                theme.status,
            );
        }
        frame.set_line(y, line);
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
        let mut line = Line::new();
        let mut x = 2usize;
        let mut hits = Vec::new();
        for (index, tab) in self.tabs.iter().enumerate() {
            let text = match &tab.badge {
                Some(badge) => format!("{} {}", tab.label, badge),
                None => tab.label.clone(),
            };
            let label = format!(" {} {} ", index + 1, text);
            let label_w = width(&label);
            if x + label_w > total {
                break;
            }
            let style = if index == self.active {
                theme.tab_active
            } else {
                theme.tab_inactive
            };
            line = line.splice(x, &Line::styled(label, style), theme.text);
            hits.push(TabHit { start: x, end: x + label_w, index });
            x += label_w + 1;
        }
        frame.set_line(y, line);
        hits
    }
}
