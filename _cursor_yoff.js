const fs = require('fs');
const p = 'D:/formasrc/src/modules/graphics/vga.rs';
let s = fs.readFileSync(p, 'utf8');
const old =
'                let x = (self.col * FONT_WIDTH as usize * scale as usize) as u32;\r\n' +
'                let y = (self.row * FONT_HEIGHT as usize * scale as usize) as u32;';
const nw =
'                let x = (self.col * FONT_WIDTH as usize * scale as usize) as u32;\r\n' +
'                // glyph is 11px tall, cell is 16px; offset so underline sits at cell bottom\r\n' +
'                let yoff = ((FONT_HEIGHT - 11) as usize) * scale as usize;\r\n' +
'                let y = (self.row * FONT_HEIGHT as usize * scale as usize + yoff) as u32;';
if (s.includes(old)) {
    s = s.replace(old, nw);
    fs.writeFileSync(p, s, 'utf8');
    console.log('cursor y offset fixed');
} else { console.log('NOT FOUND'); }
