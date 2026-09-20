const fs = require('fs');
const p = 'D:/formasrc/src/modules/driver/virtio_gpu.rs';
let s = fs.readFileSync(p, 'utf8');

// 删 move_cursor 里的 flush_locked
const old1 =
'    if ctrl.cursor_software {' + '\r\n' +
'        ctrl.cursor_pos_x = x;' + '\r\n' +
'        ctrl.cursor_pos_y = y;' + '\r\n' +
'        // Re-render + flush so the software cursor actually moves on screen.' + '\r\n' +
'        unsafe { flush_locked(ctrl); }' + '\r\n' +
'    } else {';
const new1 =
'    if ctrl.cursor_software {' + '\r\n' +
'        ctrl.cursor_pos_x = x;' + '\r\n' +
'        ctrl.cursor_pos_y = y;' + '\r\n' +
'        // flush deferred to write_str_raw batch flush' + '\r\n' +
'    } else {';

// 删 set_cursor_visible 里的 flush_locked
const old2 =
'    if ctrl.cursor_software {' + '\r\n' +
'        ctrl.cursor_visible = visible;' + '\r\n' +
'        // Erase (hide) or draw (show) the software cursor and flush.' + '\r\n' +
'        unsafe { flush_locked(ctrl); }' + '\r\n' +
'    } else {';
const new2 =
'    if ctrl.cursor_software {' + '\r\n' +
'        ctrl.cursor_visible = visible;' + '\r\n' +
'        // flush deferred' + '\r\n' +
'    } else {';

if (s.includes(old1) && s.includes(old2)) {
    s = s.replace(old1, new1).replace(old2, new2);
    fs.writeFileSync(p, s, 'utf8');
    console.log('flush removed from move_cursor/set_cursor_visible');
} else { console.log('NOT FOUND'); }
