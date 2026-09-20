const fs = require('fs');
const p = 'D:/formasrc/src/modules/graphics/vga.rs';
let s = fs.readFileSync(p, 'utf8');
const NL = s.includes('\r\n') ? '\r\n' : '\n';

// 1. 替换字体常量：用 mod 引入 BSD Terminus
const oldConst =
  'const FONT_WIDTH: usize = 8;' + NL +
  'const FONT_HEIGHT: usize = 16;' + NL +
  'const FONT_8X16: &[u8] = include_bytes!("assets/font_8x16.bin");';
const newConst =
  'mod font_8x16;' + NL +
  'const FONT_WIDTH: usize = 8;' + NL +
  'const FONT_HEIGHT: usize = 16;';

if (s.includes(oldConst)) {
  s = s.replace(oldConst, newConst);
} else {
  console.log('const pattern not found');
}

// 2. draw_cell 用 font_lookup
const oldDraw =
  '        let glyph = byte as usize;' + NL +
  '        for y in 0..FONT_HEIGHT {' + NL +
  '            let row_byte = FONT_8X16[glyph * 16 + y];';
const newDraw =
  '        let glyph = font_8x16::font_lookup(byte as u16);' + NL +
  '        for y in 0..FONT_HEIGHT {' + NL +
  '            let row_byte = font_8x16::FONT_BYTES[glyph * 16 + y];';

if (s.includes(oldDraw)) {
  s = s.replace(oldDraw, newDraw);
} else {
  console.log('draw pattern not found');
}

fs.writeFileSync(p, s, 'utf8');
console.log('vga.rs patched to BSD Terminus');
