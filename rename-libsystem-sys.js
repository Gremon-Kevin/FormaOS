const fs = require('fs');
const path = require('path');
const root = 'D:/formasrc/userspace';
let total = 0;
function walk(dir) {
  for (const e of fs.readdirSync(dir, { withFileTypes: true })) {
    const p = path.join(dir, e.name);
    if (e.isDirectory()) {
      if (e.name === 'target' || e.name === 'node_modules' || e.name === 'libsystem' || e.name === 'libc') continue;
      walk(p);
    } else if (e.name.endsWith('.rs') || e.name === 'Cargo.toml') {
      let t = fs.readFileSync(p, 'utf8');
      if (t.includes('libsystem_sys')) {
        const n = (t.match(/libsystem_sys/g) || []).length;
        t = t.replace(/libsystem_sys/g, 'libsystem');
        fs.writeFileSync(p, t, 'utf8');
        total += n;
        console.log(`${p}: ${n} replaced`);
      }
    }
  }
}
walk(root);
console.log('total replaced:', total);
