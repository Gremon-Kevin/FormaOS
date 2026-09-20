const fs = require('fs');
const p = 'D:/formasrc/src/modules/driver/virtio_gpu.rs';
let s = fs.readFileSync(p, 'utf8');
const old =
'unsafe fn cursor_move_cb(x: u32, y: u32, visible: bool) {' + '\r\n' +
'    super::move_cursor(x, y);' + '\r\n' +
'    super::set_cursor_visible(visible);' + '\r\n' +
'}';
const nw =
'unsafe fn cursor_move_cb(x: u32, y: u32, visible: bool) {' + '\r\n' +
'    move_cursor(x, y);' + '\r\n' +
'    set_cursor_visible(visible);' + '\r\n' +
'}';
if (s.includes(old)) {
    s = s.replace(old, nw);
    fs.writeFileSync(p, s, 'utf8');
    console.log('fixed');
} else { console.log('NOT FOUND'); }
