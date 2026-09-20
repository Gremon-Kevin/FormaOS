const fs = require('fs');
const path = require('path');
const base = 'D:/formasrc/userspace/target/x86_64-forma-dynamic/release';
let removed = 0;
function rm(p) {
  try {
    if (fs.existsSync(p)) { fs.rmSync(p, { recursive: true, force: true }); removed++; console.log('removed', path.basename(p)); }
  } catch (e) { console.log('ERR', p, e.message); }
}
const stdRoot = path.join(base, 'build', 'std');
if (fs.existsSync(stdRoot)) {
  for (const d of fs.readdirSync(stdRoot)) rm(path.join(stdRoot, d));
}
// fingerprint entries for std/libc/core/alloc/compiler_builtins/panic_abort
const fp = path.join(base, '.fingerprint');
if (fs.existsSync(fp)) {
  for (const d of fs.readdirSync(fp)) {
    if (/^(std|libc|core|alloc|compiler_builtins|panic_abort)-/.test(d)) rm(path.join(fp, d));
  }
}
// deps leftovers
const deps = path.join(base, 'deps');
if (fs.existsSync(deps)) {
  for (const f of fs.readdirSync(deps)) {
    if (f.startsWith('libstd-') || f.startsWith('liblibc-') || f.startsWith('libcore-') || f.startsWith('liballoc-')) rm(path.join(deps, f));
  }
}
console.log('done removed=' + removed);
