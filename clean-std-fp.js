const fs = require('fs');
const path = require('path');

// 1. remove EXT marker from posix_std_ext.rs
const p = 'D:/formasrc/userspace/libc/src/forma/posix_std_ext.rs';
let t = fs.readFileSync(p, 'utf8');
t = t.replace('    compile_error!("EXT_SYMS_COMPILED");\n', '');
fs.writeFileSync(p, t, 'utf8');
console.log('marker removed:', !t.includes('EXT_SYMS_COMPILED'));

// 2. remove libc + std fingerprints under the forma-dynamic release target
const fp = 'D:/formasrc/userspace/target/x86_64-forma-dynamic/release/.fingerprint';
if (fs.existsSync(fp)) {
  let n = 0;
  for (const d of fs.readdirSync(fp)) {
    const name = d.toLowerCase();
    if (name.startsWith('libc-') || name.startsWith('std-')) {
      fs.rmSync(path.join(fp, d), { recursive: true, force: true });
      n++;
    }
  }
  console.log('removed fingerprints:', n);
} else {
  console.log('no fingerprint dir');
}
