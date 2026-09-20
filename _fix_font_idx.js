const fs = require('fs');
const p = 'D:/formasrc/src/modules/graphics/vga.rs';
let s = fs.readFileSync(p, 'utf8');
const NL = s.includes('\r\n') ? '\r\n' : '\n';

const old =
  '        let glyph = byte.saturating_sub(b\' \').min(95) as usize;' + NL +
  '        for y in 0..FONT_HEIGHT {' + NL +
  '            let row_byte = FONT_8X16[glyph * 16 + y];';
const newStr =
  '        let glyph = byte as usize;' + NL +
  '        for y in 0..FONT_HEIGHT {' + NL +
  '            let row_byte = FONT_8X16[glyph * 16 + y];';

if (s.includes(old)) {
  s = s.replace(old, newStr);
  fs.writeFileSync(p, s, 'utf8');
  console.log('fixed glyph index');
} else {
  console.log('not found');
}
