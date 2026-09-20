const fs = require('fs');
const p = 'D:/formasrc/src/modules/graphics/vga.rs';
let s = fs.readFileSync(p, 'utf8');
const old = '        // self.paint_sw_cursor();';
const nw = '        self.paint_sw_cursor();';
if (s.includes(old)) {
    s = s.replace(old, nw);
    fs.writeFileSync(p, s, 'utf8');
    console.log('sw cursor enabled');
} else { console.log('NOT FOUND'); }
