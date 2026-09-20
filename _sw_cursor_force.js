const fs = require('fs');
const p = 'D:/formasrc/src/modules/driver/virtio_gpu.rs';
let s = fs.readFileSync(p, 'utf8');
const old = '    ctrl.cursor_hw_ok = true;\r\n    ctrl.cursor_software = false;';
const nw = '    ctrl.cursor_hw_ok = true;\r\n    ctrl.cursor_software = true; // force software cursor for console';
if (s.includes(old)) {
    s = s.replace(old, nw);
    fs.writeFileSync(p, s, 'utf8');
    console.log('forced software cursor');
} else { console.log('NOT FOUND'); }
