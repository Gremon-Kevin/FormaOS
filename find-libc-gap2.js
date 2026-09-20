// find-libc-gap2.js — 只扫描 forma 会编译的 std unix/linux 分支文件，对比本地 libc forma 已导出符号
const fs = require('fs');
const path = require('path');

const stdSrc = 'C:/Users/Kevin Greenall/.rustup/toolchains/nightly-x86_64-pc-windows-gnu/lib/rustlib/src/rust/library/std/src';
const libcForma = 'D:/formasrc/userspace/libc/src/forma';

// files under unix/linux cfg reachable for forma (family=unix + any(linux,forma) ported branches)
const includeSuffix = [
  'os/linux/fs.rs', 'os/linux/mod.rs', 'os/linux/process.rs',
  'os/unix/mod.rs', 'os/mod.rs',
  'sys/args/mod.rs', 'sys/args/unix.rs',
  'sys/fd/mod.rs', 'sys/fd/unix.rs',
  'sys/fs/mod.rs', 'sys/fs/unix.rs',
  'sys/helpers/mod.rs',
  'sys/io/mod.rs',
  'sys/net/mod.rs', 'sys/net/unix.rs', 'sys/net/addr.rs',
  'sys/pipe/mod.rs', 'sys/pipe/unix.rs',
  'sys/process/mod.rs',
  'sys/random/mod.rs',
  'sys/thread/mod.rs', 'sys/thread/unix.rs',
  'sys/thread_local/mod.rs',
  'sys/time/mod.rs', 'sys/time/unix.rs',
  'sys/env_consts.rs', 'sys/exit.rs', 'sys/mod.rs', 'sys/pal/mod.rs',
  'sys/stdio.rs', 'sys/env.rs', 'sys/os.rs', 'sys/thread_local/dtor.rs',
  'fs.rs', 'time.rs', 'env.rs', 'process/mod.rs', 'thread/mod.rs',
  'io/error.rs', 'io/stdio.rs', 'io/mod.rs',
  'sys/sync/mutex/unix.rs', 'sys/sync/rwlock/unix.rs',
  'sys/pal/unix/process.rs', 'sys/pal/unix/process/process_unix.rs', 'sys/pal/unix/process/process_vm.rs',
  'sys/pal/unix/thread.rs', 'sys/pal/unix/futex.rs', 'sys/pal/unix/fs.rs',
  'sys/pal/unix/net.rs', 'sys/pal/unix/pipe.rs', 'sys/pal/unix/stdio.rs',
  'sys/pal/unix/time.rs', 'sys/pal/unix/rand.rs', 'sys/pal/unix/env.rs',
  'sys/pal/unix/path.rs', 'sys/pal/unix/sync.rs', 'sys/pal/unix/mod.rs',
  'sys/pal/unix/os.rs', 'sys/pal/unix/args.rs',
  'sys/pal/unix/process/process_common.rs', 'sys/pal/unix/process/process_unix/timespec.rs',
  'sys/pal/unix/weak.rs', 'sys/pal/unix/syscall.rs',
];
const refs = new Set();
for (const suffix of includeSuffix) {
  const p = path.join(stdSrc, suffix);
  if (!fs.existsSync(p)) continue;
  const t = fs.readFileSync(p, 'utf8');
  for (const m of t.matchAll(/\blibc::([A-Za-z_][A-Za-z0-9_]*)/g)) refs.add(m[1]);
}

const defined = new Set();
for (const f of fs.readdirSync(libcForma)) {
  if (!f.endsWith('.rs')) continue;
  const t = fs.readFileSync(path.join(libcForma, f), 'utf8');
  for (const m of t.matchAll(/^\s*pub (?:const|fn|struct|type|enum|union|static|unsafe fn) ([A-Za-z_][A-Za-z0-9_]*)/gm)) defined.add(m[1]);
}
const modrs = fs.readFileSync(path.join(libcForma, 'mod.rs'), 'utf8');
for (const m of modrs.matchAll(/\bpub (?:const|fn|struct|type|enum|union|static|unsafe fn) ([A-Za-z_][A-Za-z0-9_]*)/g)) defined.add(m[1]);
const librs = fs.readFileSync('D:/formasrc/userspace/libc/src/lib.rs', 'utf8');
for (const m of librs.matchAll(/\bpub (?:const|fn|struct|type|enum|union|static|unsafe fn) ([A-Za-z_][A-Za-z0-9_]*)/g)) defined.add(m[1]);
// raw consts in extern blocks / cfg_if branches of mod.rs (non-pub pattern like `pub const` inside blocks)
for (const m of modrs.matchAll(/pub (?:const|fn|struct|type|enum|union|static) ([A-Za-z_][A-Za-z0-9_]*)/g)) defined.add(m[1]);

const missing = [...refs].filter(x => !defined.has(x)).sort();
console.log(`scanned refs=${refs.size}, missing=${missing.length}`);
console.log(missing.join(' '));
