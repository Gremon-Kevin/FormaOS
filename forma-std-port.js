// forma-std-port.js — 给官方 std 源码新增 forma target 支持（本地适配，备份在 forma-rust-std/std-src-backup）
// 规则：std/src 下所有 .rs 中 target_os = "linux" → any(target_os = "linux", target_os = "forma")
const fs = require('fs');
const path = require('path');

const stdSrc = 'C:/Users/Kevin Greenall/.rustup/toolchains/nightly-x86_64-pc-windows-gnu/lib/rustlib/src/rust/library/std/src';
const target = 'target_os = "linux"';
const replacement = 'any(target_os = "linux", target_os = "forma")';

let changedFiles = 0, changedCount = 0;
function walk(dir) {
  for (const e of fs.readdirSync(dir, { withFileTypes: true })) {
    const p = path.join(dir, e.name);
    if (e.isDirectory()) { walk(p); continue; }
    if (!e.name.endsWith('.rs')) continue;
    const orig = fs.readFileSync(p, 'utf8');
    if (!orig.includes(target)) continue;
    let count = 0;
    const out = orig.split(target).join(replacement).replace(/target_os = "linux"/g, (m) => { count++; return replacement; });
    // 上面 split/join 已替换，重新统计实际次数
    const actual = (orig.match(/target_os = "linux"/g) || []).length;
    if (out !== orig) {
      fs.writeFileSync(p, out, 'utf8');
      changedFiles++; changedCount += actual;
      console.log(`patched ${p.slice(stdSrc.length + 1)} (${actual})`);
    }
  }
}
walk(stdSrc);
console.log(`\nfiles=${changedFiles} replacements=${changedCount}`);
