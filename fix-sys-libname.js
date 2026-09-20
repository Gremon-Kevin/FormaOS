const fs = require('fs');
const p = 'D:/formasrc/userspace/libsystem/sys/Cargo.toml';
let t = fs.readFileSync(p, 'utf8');
t = t.replace('name = "system_bind"', 'name = "libsystem"');
fs.writeFileSync(p, t, 'utf8');
console.log(t.includes('name = "libsystem"') ? 'OK' : 'FAIL');
