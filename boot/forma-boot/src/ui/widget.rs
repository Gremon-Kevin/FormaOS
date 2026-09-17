use crate::display::Display;
use crate::ui::{Action, Card, Event, HStack, ListItem, Rect, Size, Theme};

#[derive(Debug)]
pub enum Widget {
    ListItem(ListItem),
    Card(Card),
    HStack(HStack),
}

impl Widget {
    pub fn measure(&self, theme: &Theme, max: Size) -> Size {
        match self {
            Self::ListItem(w) => w.measure(theme, max),
            Self::Card(w) => w.measure(theme, max),
            Self::HStack(w) => w.measure(theme, max),
        }
    }
    pub fn layout(&mut self, theme: &Theme, rect: Rect) {
        match self {
            Self::ListItem(w) => w.layout(theme, rect),
            Self::Card(w) => w.layout(theme, rect),
            Self::HStack(w) => w.layout(theme, rect),
        }
    }
    pub fn draw(&self, theme: &Theme, display: &mut Display) {
        match self {
            Self::ListItem(w) => w.draw(theme, display),
            Self::Card(w) => w.draw(theme, display),
            Self::HStack(w) => w.draw(theme, display),
        }
    }
    pub fn handle_event(&mut self, event: &Event) -> Option<Action> {
        match self {
            Self::ListItem(w) => w.handle_event(event),
            Self::Card(w) => w.handle_event(event),
            Self::HStack(w) => w.handle_event(event),
        }
    }
    pub fn set_selected(&mut self, selected: bool) {
        if let Self::ListItem(item) = self {
            item.selected = selected;
        }
    }
    pub fn focusable(&self) -> bool {
        matches!(self, Self::ListItem(_) | Self::HStack(_))
    }
    pub fn set_focus_alpha(&mut self, alpha: u8) {
        match self {
            Self::ListItem(item) if item.selected => item.focus_alpha = alpha,
            Self::Card(card) => card.set_focus_alpha(alpha),
            Self::HStack(row) => {
                for child in &mut row.children {
                    child.set_focus_alpha(alpha)
                }
            }
            _ => {}
        }
    }
}
