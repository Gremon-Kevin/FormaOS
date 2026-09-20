const fs = require('fs');
const p = 'D:/formasrc/src/modules/driver/virtio_gpu.rs';
let s = fs.readFileSync(p, 'utf8');
const old = "        flush_framebuffer,\r\n        flush_rect,\r\n    );\r\n    crate::idt::serial_line(";
const nw = "        flush_framebuffer,\r\n        flush_rect,\r\n        cursor_move_cb,\r\n    );\r\n    crate::idt::serial_line(";
if (s.includes(old)) {
    s = s.replace(old, nw);
    fs.writeFileSync(p, s, 'utf8');
    console.log('second caller fixed');
} else { console.log('NOT FOUND'); }
