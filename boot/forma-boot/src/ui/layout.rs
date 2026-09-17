use crate::display::Display;
use crate::ui::{Action, Event, Rect, Size, Theme, Widget};
use alloc::vec::Vec;

#[derive(Debug)]
pub struct HStack {
    pub spacing: u32,
    pub selected: usize,
    pub bounds: Rect,
    pub children: Vec<Widget>,
}
impl HStack {
    pub fn new(children: Vec<Widget>) -> Self {
        Self {
            spacing: 16,
            selected: 0,
            bounds: Rect::new(0, 0, 0, 0),
            children,
        }
    }
    pub fn with_spacing(mut self, spacing: u32) -> Self {
        self.spacing = spacing;
        self
    }
    pub fn measure(&self, theme: &Theme, max: Size) -> Size {
        let mut w = 0;
        let mut h = 0;
        for (i, child) in self.children.iter().enumerate() {
            let size = child.measure(theme, max);
            w += size.w + if i == 0 { 0 } else { self.spacing };
            h = h.max(size.h);
        }
        Size { w, h }
    }
    pub fn layout(&mut self, theme: &Theme, rect: Rect) {
        self.bounds = rect;
        let mut x = rect.origin.x;
        for child in &mut self.children {
            let size = child.measure(theme, rect.size);
            child.layout(theme, Rect::new(x, rect.origin.y, size.w, size.h));
            x += size.w as i32 + self.spacing as i32;
        }
    }
    pub fn draw(&self, theme: &Theme, display: &mut Display) {
        for child in &self.children {
            child.draw(theme, display);
        }
    }
    pub fn handle_event(&mut self, event: &Event) -> Option<Action> {
        match event {
            Event::KeyRight | Event::KeyDown if self.selected + 1 < self.children.len() => {
                self.children[self.selected].set_selected(false);
                self.selected += 1;
                self.children[self.selected].set_selected(true);
                Some(Action::Focus(self.selected as i32))
            }
            Event::KeyLeft | Event::KeyUp if self.selected > 0 => {
                self.children[self.selected].set_selected(false);
                self.selected -= 1;
                self.children[self.selected].set_selected(true);
                Some(Action::Focus(self.selected as i32))
            }
            Event::KeyEnter => self
                .children
                .get_mut(self.selected)
                .and_then(|item| item.handle_event(event)),
            _ => None,
        }
    }
}
