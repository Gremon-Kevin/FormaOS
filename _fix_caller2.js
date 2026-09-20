const fs = require('fs');
const p = 'D:/formasrc/src/modules/driver/virtio_gpu.rs';
let s = fs.readFileSync(p, 'utf8');
const old =
'    let fb_ok = crate::vga::enable_virtio_framebuffer(' + '\n' +
'        fb_pixels,' + '\n' +
'        fb_w,' + '\n' +
'        fb_h,' + '\n' +
'        fb_stride,' + '\n' +
'        true,' + '\n' +
'        flush_framebuffer,' + '\n' +
'        flush_rect,' + '\n' +
'    );';
const nw = old.replace('flush_rect,' + '\n' + '    );', 'flush_rect,' + '\n' + '        cursor_move_cb,' + '\n' + '    );');
if (s.includes(old)) {
    s = s.replace(old, nw);
    fs.writeFileSync(p, s, 'utf8');
    console.log('second caller fixed');
} else { console.log('NOT FOUND'); }
