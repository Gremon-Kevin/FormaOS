const fs = require('fs');
const path = require('path');
const tgt = 'D:/formasrc/userspace/target/x86_64-forma-dynamic/release';
let n = 0;
// std-graph libc build dir
const bd = path.join(tgt, 'build', 'libc');
if (fs.existsSync(bd)) { fs.rmSync(bd, { recursive: true, force: true }); n++; console.log('rm build/libc'); }
// fingerprints
const fp = path.join(tgt, '.fingerprint');
if (fs.existsSync(fp)) {
  for (const d of fs.readdirSync(fp)) {
    if (d.toLowerCase().startsWith('libc-')) { fs.rmSync(path.join(fp, d), { recursive: true, force: true }); n++; }
  }
}
// deps liblibc artifacts
const deps = path.join(tgt, 'deps');
if (fs.existsSync(deps)) {
  for (const f of fs.readdirSync(deps)) {
    if (/^liblibc-/.test(f)) { fs.rmSync(path.join(deps, f), { force: true }); n++; }
  }
}
console.log('cleaned', n, 'entries');
