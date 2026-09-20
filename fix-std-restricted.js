const fs = require('fs');
const p = 'C:/Users/Kevin Greenall/.rustup/toolchains/nightly-x86_64-pc-windows-gnu/lib/rustlib/src/rust/library/std/build.rs';
let t = fs.readFileSync(p, 'utf8');
const anchor = '    if target_os == "linux"';
const neu = '    if target_os == "linux"\n    || target_os == "forma"';
if (t.includes(anchor) && !t.includes('target_os == "forma"')) {
  t = t.replace(anchor, neu);
  fs.writeFileSync(p, t, 'utf8');
  console.log('OK');
} else {
  console.log('MISS or already');
}
