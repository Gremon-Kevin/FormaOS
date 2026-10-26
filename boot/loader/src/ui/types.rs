//! Geometry types, event types, and action types for the widget system.

use uefi::proto::console::text::ScanCode;
use uefi::Char16;

use crate::bootinfo::BootTarget;

// ── Geometry ──────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Size {
    pub w: u32,
    pub h: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub origin: Point,
    pub size: Size,
}

impl Rect {
    pub fn new(x: i32, y: i32, w: u32, h: u32) -> Self {
        Self {
            origin: Point { x, y },
            size: Size { w, h },
        }
    }

    pub fn shrink(&self, padding: Padding) -> Self {
        Self {
            origin: Point {
                x: self.origin.x + padding.left as i32,
                y: self.origin.y + padding.top as i32,
            },
            size: Size {
                w: self.size.w.saturating_sub(padding.left + padding.right),
                h: self.size.h.saturating_sub(padding.top + padding.bottom),
            },
        }
    }

    #[allow(dead_code)]
    pub fn contains(&self, point: Point) -> bool {
        point.x >= self.origin.x
            && point.x < self.origin.x + self.size.w as i32
            && point.y >= self.origin.y
            && point.y < self.origin.y + self.size.h as i32
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Padding {
    pub left: u32,
    pub right: u32,
    pub top: u32,
    pub bottom: u32,
}

impl Padding {
    pub const fn new(v: u32) -> Self {
        Self {
            left: v,
            right: v,
            top: v,
            bottom: v,
        }
    }

    #[allow(dead_code)]
    pub const fn hv(h: u32, v: u32) -> Self {
        Self {
            left: h,
            right: h,
            top: v,
            bottom: v,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Start,
    Center,
    End,
    Stretch,
}

/// BGRA color (byte order: B, G, R, A).
#[derive(Debug, Clone, Copy)]
pub struct Color(pub [u8; 4]);

impl Color {
    pub const TRANSPARENT: Color = Color([0, 0, 0, 0]);
    pub const WHITE: Color = Color([0xFF, 0xFF, 0xFF, 0xFF]);
    pub const BLACK: Color = Color([0x00, 0x00, 0x00, 0xFF]);
}

// ── Events & Actions ──────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    KeyUp,
    KeyDown,
    KeyLeft,
    KeyRight,
    KeyEnter,
    Key(ScanCode),
    Char(Char16),
}

#[derive(Debug, Clone, Copy)]
pub enum Action {
    Select(BootTarget),
    Focus(i32),
    None,
}
