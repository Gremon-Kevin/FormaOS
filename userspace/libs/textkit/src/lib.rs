//! textkit — FormaOS 全屏文本界面的唯一组件库。
//!
//! 分层：term → event/style/text → frame → table/widgets → app → 程序。
//! 全屏程序只依赖这里，不再直接写 ANSI 控制序列。

pub mod app;
pub mod event;
pub mod form;
pub mod frame;
pub mod i18n;
pub mod style;
pub mod table;
pub mod term;
pub mod text;
pub mod widgets;

pub use app::{App, ConfirmDefault, PromptCheck, Screen, UiEvent, ViewState};
pub use event::{Event, Key, MouseEvent, MouseKind};
pub use form::{Field, FieldAction, FieldKind, FieldRender, FieldTable};
pub use frame::{Frame, Line, Rect, Span};
pub use style::{Color, RenderMode, Style, Theme, Tone};
pub use table::{Align, ColWidth, Column, Row, Table, TableRender};
pub use text::{char_width, pad, pad_left, slice_width, take_width, truncate, width, wrap};
pub use widgets::{BarHit, Hint, StatusBar, Tab, TabHit, Tabs};
