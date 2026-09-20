const fs = require('fs');
const p = 'D:/formasrc/src/modules/driver/virtio_gpu.rs';
let s = fs.readFileSync(p, 'utf8');
const old = 'ctrl.cursor_software = true; // force software cursor for console';
const neu = 'ctrl.cursor_software = false; // use hardware cursor plane';
if (!s.includes(old)) { console.log('old not found'); process.exit(1); }
s = s.replace(old, neu);
fs.writeFileSync(p, s);
console.log('hardware cursor re-enabled');
