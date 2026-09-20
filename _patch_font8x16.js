const fs = require('fs');
const p = 'D:/formasrc/src/modules/graphics/vga.rs';
let s = fs.readFileSync(p, 'utf8');
const NL = s.includes('\r\n') ? '\r\n' : '\n';

// 1. 字体常量
s = s.replace(
  'const FONT_WIDTH: usize = 5;' + NL +
  'const FONT_HEIGHT: usize = 7;' + NL +
  'const FONT_TILES_PER_ROW: usize = 16;' + NL +
  'const FONT_BYTES_PER_ROW: usize = 10;' + NL +
  'const FONT_5X7: &[u8] = include_bytes!("assets/font_5x7.raw");',
  'const FONT_WIDTH: usize = 8;' + NL +
  'const FONT_HEIGHT: usize = 16;' + NL +
  'const FONT_8X16: &[u8] = include_bytes!("assets/font_8x16.bin");'
);

// 2. draw_cell 改用标准 VGA 字体布局
const oldDraw =
  '        let glyph = byte.saturating_sub(b\' \').min(95) as usize;' + NL +
  '        let tile_x = (glyph % FONT_TILES_PER_ROW) * FONT_WIDTH;' + NL +
  '        let tile_y = (glyph / FONT_TILES_PER_ROW) * FONT_HEIGHT;' + NL +
  '        for y in 0..FONT_HEIGHT {' + NL +
  '            for x in 0..FONT_WIDTH {' + NL +
  '                let font_byte = FONT_5X7[(tile_y + y) * FONT_BYTES_PER_ROW + (tile_x + x) / 8];' + NL +
  '                let on = font_byte & (0x80 >> ((tile_x + x) & 7)) != 0;';
const newDraw =
  '        let glyph = byte.saturating_sub(b\' \').min(95) as usize;' + NL +
  '        for y in 0..FONT_HEIGHT {' + NL +
  '            let row_byte = FONT_8X16[glyph * 16 + y];' + NL +
  '            for x in 0..FONT_WIDTH {' + NL +
  '                let on = row_byte & (0x80 >> x) != 0;';

if (s.includes(oldDraw)) {
  s = s.replace(oldDraw, newDraw);
  fs.writeFileSync(p, s, 'utf8');
  console.log('font patched to 8x16');
} else {
  console.log('draw_cell pattern not found');
  // debug
  const idx = s.indexOf('let glyph = byte.saturating_sub');
  console.log('glyph idx:', idx);
  if (idx >= 0) console.log(JSON.stringify(s.slice(idx, idx+400)));
}
