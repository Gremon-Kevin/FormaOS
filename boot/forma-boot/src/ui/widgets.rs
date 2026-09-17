use alloc::vec::Vec;

use crate::bootinfo::BootTarget;
use crate::display::Display;
use crate::font_cn::CN_FONT;
use crate::generated_icons::IconData;
use crate::ui::{Action, Color, Event, Padding, Rect, Size, Theme, Widget};

/// One bootable system displayed in the horizontal selector.
#[derive(Debug, Clone, Copy)]
pub struct ListItem {
    pub label: &'static str,
    pub detail: &'static str,
    pub icon: &'static IconData,
    pub selected: bool,
    pub focus_alpha: u8,
    pub action: BootTarget,
    pub bounds: Rect,
}

impl ListItem {
    pub fn new(
        label: &'static str,
        detail: &'static str,
        icon: &'static IconData,
        action: BootTarget,
    ) -> Self {
        Self {
            label,
            detail,
            icon,
            selected: false,
            focus_alpha: 0,
            action,
            bounds: Rect::new(0, 0, 0, 0),
        }
    }

    pub fn measure(&self, _theme: &Theme, _max: Size) -> Size {
        let label_w = utf8_visual_width(self.label);
        let text_width = 12 * label_w as u32;
        Size {
            w: 48 + 24 + text_width,
            h: 68,
        }
    }

    pub fn layout(&mut self, _theme: &Theme, rect: Rect) {
        self.bounds = rect;
    }

    pub fn draw(&self, theme: &Theme, display: &mut Display) {
        let x = self.bounds.origin.x as usize;
        let y = self.bounds.origin.y as usize;
        let w = self.bounds.size.w as usize;
        let h = self.bounds.size.h as usize;
        let title_x = x + 64;
        display.fill_rect(x, y, w, h, &theme.card_bg.0);

        // Keyboard focus changes the selection marker, not item visibility.
        let alpha = 255;

        let icon_color = Self::blend_color(&theme.text_color.0, &theme.card_bg.0, alpha);
        let label_color = Self::blend_color(&theme.text_color.0, &theme.card_bg.0, alpha);
        let detail_color = Self::blend_color(&theme.dim_text.0, &theme.card_bg.0, alpha);
        let highlight_color = if self.selected {
            Self::blend_color(&theme.highlight.0, &theme.card_bg.0, alpha)
        } else {
            theme.highlight.0
        };

        display.draw_icon_svg(x + 8, y + 10, self.icon, &icon_color);
        display.draw_text_cn(title_x, y + 12, self.label, &label_color, &CN_FONT);
        if !self.detail.is_empty() {
            display.draw_text_cn_small(title_x, y + 40, self.detail, &detail_color, &CN_FONT);
        }
        if self.selected && self.focus_alpha != 0 {
            let center = x + w / 2;
            let marker_y = y + h - 7;
            for row in 0..5 {
                let half = row / 2 + 1;
                display.fill_rect(
                    center.saturating_sub(half),
                    marker_y + row,
                    half * 2,
                    1,
                    &highlight_color,
                );
            }
        }
    }

    #[inline]
    fn blend_color(fg: &[u8; 4], bg: &[u8; 4], alpha: u8) -> [u8; 4] {
        let a = alpha as u32;
        let inv = 255 - a;
        let b = ((fg[0] as u32 * a + bg[0] as u32 * inv) / 255) as u8;
        let g = ((fg[1] as u32 * a + bg[1] as u32 * inv) / 255) as u8;
        let r = ((fg[2] as u32 * a + bg[2] as u32 * inv) / 255) as u8;
        [b, g, r, 0xFF]
    }

    pub fn handle_event(&mut self, event: &Event) -> Option<Action> {
        matches!(event, Event::KeyEnter).then_some(Action::Select(self.action))
    }
}

/// A minimal surface for the horizontal boot selector.
#[derive(Debug)]
pub struct Card {
    pub children: Vec<Widget>,
    pub padding: Padding,
    pub bg: Color,
    pub bounds: Rect,
}

impl Card {
    pub fn new(children: Vec<Widget>) -> Self {
        Self {
            children,
            padding: Padding::new(12),
            bg: Color([0xF7, 0xF8, 0xFA, 0xFF]),
            bounds: Rect::new(0, 0, 0, 0),
        }
    }
    pub fn with_bg(mut self, bg: Color) -> Self {
        self.bg = bg;
        self
    }
    pub fn with_padding(mut self, padding: Padding) -> Self {
        self.padding = padding;
        self
    }
    pub fn measure(&self, theme: &Theme, max: Size) -> Size {
        let child = self
            .children
            .first()
            .map(|item| item.measure(theme, max))
            .unwrap_or(Size { w: 0, h: 0 });
        Size {
            w: child.w + self.padding.left + self.padding.right,
            h: child.h + self.padding.top + self.padding.bottom,
        }
    }
    pub fn layout(&mut self, theme: &Theme, rect: Rect) {
        self.bounds = rect;
        let inner = rect.shrink(self.padding);
        for child in &mut self.children {
            child.layout(theme, inner);
        }
    }
    pub fn draw(&self, theme: &Theme, display: &mut Display) {
        display.fill_rect(
            self.bounds.origin.x as usize,
            self.bounds.origin.y as usize,
            self.bounds.size.w as usize,
            self.bounds.size.h as usize,
            &self.bg.0,
        );
        self.draw_children(theme, display);
    }
    pub fn handle_event(&mut self, event: &Event) -> Option<Action> {
        self.children
            .iter_mut()
            .find_map(|item| item.handle_event(event))
    }
    pub fn draw_children(&self, theme: &Theme, display: &mut Display) {
        for child in &self.children {
            child.draw(theme, display);
        }
    }
    pub fn set_focus_alpha(&mut self, alpha: u8) {
        for child in &mut self.children {
            child.set_focus_alpha(alpha);
        }
    }

    pub fn hit_test(&self, x: i32, y: i32) -> Option<BootTarget> {
        let Widget::HStack(row) = self.children.first()? else {
            return None;
        };
        row.children.iter().find_map(|child| {
            let Widget::ListItem(item) = child else {
                return None;
            };
            let b = item.bounds;
            (x >= b.origin.x
                && y >= b.origin.y
                && x < b.origin.x + b.size.w as i32
                && y < b.origin.y + b.size.h as i32)
                .then_some(item.action)
        })
    }
}

/// Estimate visual width of a UTF-8 string for layout purposes.
/// ASCII counts as 1 unit; CJK (and other wide chars) count as 2.
pub fn utf8_visual_width(s: &str) -> usize {
    s.chars()
        .map(|c| {
            if c >= '\u{4E00}' && c <= '\u{9FFF}'
                || c >= '\u{3400}' && c <= '\u{4DBF}'
                || c >= '\u{3000}' && c <= '\u{303F}'
                || c >= '\u{FF00}' && c <= '\u{FFEF}'
            {
                2
            } else if c.is_ascii() {
                1
            } else {
                2
            }
        })
        .sum()
}
