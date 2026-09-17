//! Theme: color palette and layout constants for macOS-style widgets.

use crate::ui::types::Color;

/// 图标渲染尺寸（与 SVG 源文件一致）
pub const ICON_SIZE: u32 = 48;

/// 主题：调色板 + 间距/圆角 + 字体引用
pub struct Theme {
    pub text_color: Color,
    pub dim_text: Color,
    pub card_bg: Color,
    pub highlight: Color,
    pub disabled: Color,
    pub track: Color,
    /// Integer UI density used by the boot manager on high-DPI GOP modes.
    pub scale: u32,
    pub spacing: u32,
}

impl Theme {
    /// macOS 风格预设
    pub fn macos() -> Theme {
        Theme {
            text_color: Color([0x18, 0x18, 0x1C, 0xFF]),
            dim_text: Color([0x86, 0x88, 0x92, 0xFF]),
            // 半透明深色卡片底（真 alpha 混合，由 blend_rect 处理）
            card_bg: Color([0xF7, 0xF8, 0xFA, 0xFF]),
            highlight: Color([0x28, 0x78, 0xD8, 0xFF]),
            disabled: Color([0xA0, 0xA2, 0xAA, 0xFF]),
            track: Color([0xD8, 0xDA, 0xE0, 0xFF]),
            scale: 1,
            spacing: 12,
        }
    }

    /// 根据显示器宽度选择合适的 UI 缩放级别。
    /// 1080p 及以下保持 1x，2K+ 自动放大到 2x 以保证可读性。
    pub fn for_display(width: u32) -> Theme {
        let mut theme = Self::macos();
        theme.scale = if width >= 1920 { 2 } else { 1 };
        theme.spacing *= theme.scale;
        theme
    }
}
