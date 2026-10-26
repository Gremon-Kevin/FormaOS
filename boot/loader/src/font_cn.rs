//! Chinese font glyph data (auto-generated at build time).
include!("generated/font_cn.rs");

/// Runtime font data wrapper.
pub struct FontData {
    pub glyphs: &'static [GlyphEntry],
    pub max_width: u8,
    pub max_height: u8,
}

impl FontData {
    pub fn glyph(&self, ch: char) -> Option<&GlyphEntry> {
        self.glyphs.iter().find(|g| g.ch == ch as u32)
    }
}

/// Default (regular) font data built from TTF at compile time.
pub const CN_FONT: FontData = FontData {
    glyphs: FONT_GLYPHS,
    max_width: FONT_MAX_WIDTH,
    max_height: FONT_MAX_HEIGHT,
};
