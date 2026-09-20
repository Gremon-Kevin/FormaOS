const fs = require('fs');
const p = 'C:/Users/Kevin Greenall/.rustup/toolchains/nightly-x86_64-pc-windows-gnu/lib/rustlib/src/rust/library/Cargo.toml';
let t = fs.readFileSync(p, 'utf8');
const marker = `rustc-std-workspace-std = { path = 'rustc-std-workspace-std' }`;
if (!t.includes('libc = { path = "D:/formasrc/userspace/libc" }')) {
  t = t.replace(marker, marker + `\nlibc = { path = "D:/formasrc/userspace/libc" }`);
  fs.writeFileSync(p, t, 'utf8');
  console.log('patch added');
} else {
  console.log('already there');
}
