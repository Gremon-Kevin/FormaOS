const fs = require('fs');
const p = 'D:/formasrc/src/modules/driver/virtio_gpu.rs';
let s = fs.readFileSync(p, 'utf8');
const old = `const ARROW_GLYPH: [[u8; CURSOR_GLYPH]; CURSOR_GLYPH] = [\r
    [1,0,0,0,0,0,0,0,0,0,0],\r
    [1,1,0,0,0,0,0,0,0,0,0],\r
    [1,1,1,0,0,0,0,0,0,0,0],\r
    [1,1,1,1,0,0,0,0,0,0,0],\r
    [1,1,1,1,1,0,0,0,0,0,0],\r
    [1,1,1,1,1,1,0,0,0,0,0],\r
    [1,1,1,1,1,1,1,0,0,0,0],\r
    [1,1,1,1,1,1,1,1,0,0,0],\r
    [1,1,1,1,1,1,1,1,1,0,0],\r
    [1,1,1,1,1,0,0,0,0,0,0],\r
    [1,1,1,1,0,0,0,0,0,0,0],\r
];`;
const nw = `const ARROW_GLYPH: [[u8; CURSOR_GLYPH]; CURSOR_GLYPH] = [\r
    [0,0,0,0,0,0,0,0,0,0,0],\r
    [0,0,0,0,0,0,0,0,0,0,0],\r
    [0,0,0,0,0,0,0,0,0,0,0],\r
    [0,0,0,0,0,0,0,0,0,0,0],\r
    [0,0,0,0,0,0,0,0,0,0,0],\r
    [0,0,0,0,0,0,0,0,0,0,0],\r
    [0,0,0,0,0,0,0,0,0,0,0],\r
    [0,0,0,0,0,0,0,0,0,0,0],\r
    [0,0,0,0,0,0,0,0,0,0,0],\r
    [1,1,1,1,1,1,1,1,1,1,1],\r
    [1,1,1,1,1,1,1,1,1,1,1],\r
];`;
if (s.includes(old)) {
    s = s.replace(old, nw);
    fs.writeFileSync(p, s, 'utf8');
    console.log('underline glyph set');
} else { console.log('NOT FOUND'); }
