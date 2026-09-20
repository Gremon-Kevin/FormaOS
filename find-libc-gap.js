// find-libc-gap.js — 对比 std/src 中 libc:: 引用 与 本地 libc forma 模块已导出符号，输出缺失清单
const fs = require('fs');
const path = require('path');

const stdSrc = 'C:/Users/Kevin Greenall/.rustup/toolchains/nightly-x86_64-pc-windows-gnu/lib/rustlib/src/rust/library/std/src';
const libcForma = 'D:/formasrc/userspace/libc/src/forma';

// 1. collect libc:: refs in std
const refs = new Set();
function walk(dir) {
  for (const e of fs.readdirSync(dir, { withFileTypes: true })) {
    const p = path.join(dir, e.name);
    if (e.isDirectory()) { if (!e.name.includes('tests')) walk(p); continue; }
    if (!e.name.endsWith('.rs')) continue;
    const t = fs.readFileSync(p, 'utf8');
    for (const m of t.matchAll(/\blibc::([A-Za-z_][A-Za-z0-9_]*)/g)) refs.add(m[1]);
  }
}
walk(stdSrc);

// 2. collect symbols defined in local libc forma
const defined = new Set();
for (const f of fs.readdirSync(libcForma)) {
  if (!f.endsWith('.rs')) continue;
  const t = fs.readFileSync(path.join(libcForma, f), 'utf8');
  for (const m of t.matchAll(/\bpub (?:const|fn|struct|type|enum|union|static|unsafe fn) ([A-Za-z_][A-Za-z0-9_]*)/g)) defined.add(m[1]);
  for (const m of t.matchAll(/^\s*pub fn ([A-Za-z_][A-Za-z0-9_]*)/gm)) defined.add(m[1]);
  for (const m of t.matchAll(/^\s*pub const ([A-Za-z_][A-Za-z0-9_]*)/gm)) defined.add(m[1]);
}
// also x86_64.rs + lib.rs forma root
const modrs = fs.readFileSync(path.join(libcForma, 'mod.rs'), 'utf8');
for (const m of modrs.matchAll(/\bpub (?:const|fn|struct|type|enum|union|static) ([A-Za-z_][A-Za-z0-9_]*)/g)) defined.add(m[1]);
const librs = fs.readFileSync('D:/formasrc/userspace/libc/src/lib.rs', 'utf8');
for (const m of librs.matchAll(/\bpub (?:const|fn|struct|type|enum|union|static) ([A-Za-z_][A-Za-z0-9_]*)/g)) defined.add(m[1]);

const missing = [...refs].filter(x => !defined.has(x)).sort();
console.log(`std libc refs: ${refs.size}, forma defined: ${defined.size}, missing: ${missing.length}`);
console.log(missing.join('\n'));
