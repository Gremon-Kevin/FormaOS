const fs = require('fs');
const p = 'C:/Users/Kevin Greenall/.rustup/toolchains/nightly-x86_64-pc-windows-gnu/lib/rustlib/src/rust/library/std/src/lib.rs';
let t = fs.readFileSync(p, 'utf8');
const old = `#![cfg_attr(
    restricted_std,
    unstable(`;
const neu = `#![cfg_attr(
    all(restricted_std, not(target_os = "forma")),
    unstable(`;
if (t.includes(old)) {
  t = t.replace(old, neu);
  fs.writeFileSync(p, t, 'utf8');
  console.log('OK patched');
} else {
  console.log('MISS');
}
