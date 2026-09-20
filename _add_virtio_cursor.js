const fs = require('fs');
const p = 'D:/formasrc/src/modules/driver/virtio_gpu.rs';
let s = fs.readFileSync(p, 'utf8');
const NL = s.includes('\r\n') ? '\r\n' : '\n';

// 1) 在 flush_rect 函数后加 cursor_move_cb
const anchor = 'pub extern "C" fn flush_rect(x: u32, y: u32, w: u32, h: u32) {';
const add =
'unsafe fn cursor_move_cb(x: u32, y: u32, visible: bool) {' + NL +
'    super::move_cursor(x, y);' + NL +
'    super::set_cursor_visible(visible);' + NL +
'}' + NL +
NL;

// 2) 改 enable_virtio_framebuffer 调用，加 cursor_move_cb
const old =
'        crate::vga::enable_virtio_framebuffer(' + NL +
'            ctrl.fb_va as usize,' + NL +
'            w as usize,' + NL +
'            h as usize,' + NL +
'            w as usize,' + NL +
'            true,' + NL +
'            flush_framebuffer,' + NL +
'            flush_rect,' + NL +
'        );';
const nw = old.replace('flush_rect,' + NL + '        );',
    'flush_rect,' + NL + '            cursor_move_cb,' + NL + '        );');

if (s.includes(anchor) && s.includes(old)) {
    // 在 flush_rect 前加 cursor_move_cb
    s = s.replace(anchor, add + anchor);
    s = s.replace(old, nw);
    fs.writeFileSync(p, s, 'utf8');
    console.log('virtio_gpu cursor_move_cb added');
} else { console.log('NOT FOUND'); }
