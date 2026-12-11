// tools/build_zsh.js
//
// 交叉编译 zsh 5.9.2（third_party/zsh，由 tools/fetch_zsh.js 落地）到
// target/zsh/Src/zsh。zsh 自己的 configure/make 保留：feature 探测用
// `--host=x86_64-unknown-none`（交叉模式），编译走 clang 目标工具链，
// 链接直接调用 rust-lld（msys 的 clang 默认会拉 Cygwin 的 PE linker）。
//
// 用法：node tools/build_zsh.js

'use strict';
const fs = require('fs');
const path = require('path');
const { spawnSync } = require('child_process');

const ROOT = path.join(__dirname, '..');
const SRC = path.join(ROOT, 'third_party', 'zsh');
const WORK = path.join(ROOT, 'target', 'zsh');
const LIBDIR = path.join(WORK, 'lib');
const LLD_DIR = path.join(WORK, 'lld');
// 链接器文件名按平台取：Windows 是 .exe，其他平台无后缀。
const LLD_NAME = process.platform === 'win32' ? 'ld.lld.exe' : 'ld.lld';

function fail(msg) {
  console.error(`zsh: ${msg}`);
  process.exit(1);
}

function msys(p) {
  const abs = path.resolve(p).replace(/\\/g, '/');
  return abs.replace(/^([A-Za-z]):/, (_, d) => `/${d.toLowerCase()}`);
}

function sh(cmd, args, opts = {}) {
  const r = spawnSync(cmd, args, { stdio: 'inherit', ...opts });
  if (r.status !== 0) fail(`${cmd} ${args.join(' ')} failed (${r.status})`);
}

function which(cmd) {
  const suffixes = process.platform === 'win32' ? ['.exe', ''] : [''];
  for (const dir of (process.env.PATH || '').split(path.delimiter)) {
    if (!dir) continue;
    for (const suffix of suffixes) {
      const candidate = path.join(dir, cmd + suffix);
      if (fs.existsSync(candidate)) return candidate;
    }
  }
  return null;
}

function findBash() {
  const candidates = [
    process.env.FORMA_BASH,
    which('bash'),
    'C:/Program Files/Git/bin/bash.exe',
    'C:/msys64/usr/bin/bash.exe',
  ].filter(Boolean);
  for (const c of candidates) if (fs.existsSync(c)) return c;
  return null;
}

function hostTriple() {
  const r = spawnSync(process.env.FORMA_RUSTC || 'rustc', ['-vV'], { encoding: 'utf8' });
  const m = r.status === 0 && /host:\s*(\S+)/.exec(r.stdout);
  if (m) return m[1];
  return process.platform === 'win32' ? 'x86_64-pc-windows-gnu' : 'x86_64-unknown-linux-gnu';
}

function rustLld() {
  if (process.env.FORMA_LLD) return process.env.FORMA_LLD;
  // 通道名沿 build.js 的推导规则：显式覆盖 > Windows 的 *-windows-gnu > nightly。
  const host = hostTriple();
  const toolchain = process.env.FORMA_RUSTUP_TOOLCHAIN
    || (process.platform === 'win32' ? `nightly-${host.replace(/-msvc$/, '-gnu')}` : 'nightly');
  const r = spawnSync('rustup', ['run', toolchain, 'rustc', '--print', 'sysroot'], { encoding: 'utf8' });
  if (r.status !== 0) return null;
  const name = process.platform === 'win32' ? 'rust-lld.exe' : 'rust-lld';
  const p = path.join(r.stdout.trim(), 'lib', 'rustlib', host, 'bin', name);
  return fs.existsSync(p) ? p : null;
}

function syncSource() {
  if (fs.existsSync(path.join(WORK, 'Src', 'zsh.mdd'))) return;
  if (!fs.existsSync(path.join(SRC, 'Src', 'zsh.mdd'))) {
    fail('third_party/zsh missing; run node tools/fetch_zsh.js first');
  }
  console.log('zsh: copying source to target/zsh ...');
  fs.mkdirSync(WORK, { recursive: true });
  for (const name of fs.readdirSync(SRC)) {
    if (name === 'MANIFEST.sha256' || name === 'REVISION' || name.endsWith('.tar.xz')) continue;
    fs.cpSync(path.join(SRC, name), path.join(WORK, name), { recursive: true });
  }
}

function findClang() {
  const candidates = [
    which('clang'),
    which('clang.exe'),
    'C:/msys64/usr/bin/clang.exe',
  ].filter(Boolean);
  for (const c of candidates) if (fs.existsSync(c)) return c;
  fail('clang not found; install clang (MSYS2: pacman -S mingw-w64-x86_64-clang) or set FORMA_CLANG');
}

function writeWrapper() {
  const inc = path.join(ROOT, 'userspace', 'libs', 'libsystem', 'c', 'include');
  const compat = path.join(ROOT, 'userspace', 'libs', 'libsystem', 'c', 'bsdcompat');
  const fbsd = path.join(ROOT, 'third_party', 'freebsd', 'libc', 'include');
  const clang = process.env.FORMA_CLANG || findClang();
  const lld = path.join(LLD_DIR, LLD_NAME);
  const rust = rustLld();
  const text = `#!/bin/bash
# 由 tools/build_zsh.js 生成：交叉 CC（compile=clang，link=rust-lld）。
INC=${msys(inc)}
COMPAT=${msys(compat)}
FBSD=${msys(fbsd)}
LIBDIR=${msys(LIBDIR)}
LLD=${msys(lld)}
CLANG=${msys(clang)}
RUSTBIN="${rust ? msys(path.dirname(rust)) : ''}"
[ -n "$RUSTBIN" ] && export PATH="$RUSTBIN:$PATH"
# msys 会把 "/System/lib/dynlinker.so" 这类 argv 改写成 C:/msys64/...；
# 只豁免 /System 前缀，其余 /d/... 宿主路径仍需正常转换。
export MSYS2_ARG_CONV_EXCL="/System"

BASE=(--target=x86_64-unknown-none -nostdinc -isystem "$INC" -isystem "$COMPAT"
      -isystem "$FBSD" -fno-stack-protector -fno-common -fPIC -O1 -std=gnu11)

for a in "$@"; do
  if [ "$a" = "-c" ]; then
    exec "$CLANG" "\${BASE[@]}" "$@"
  fi
done

srcs=(); objs=(); linkflags=(); out=a.out; skip=0
for a in "$@"; do
  if [ $skip = 1 ]; then out=$a; skip=0; continue; fi
  case "$a" in
    -o) skip=1 ;;
    *.c) srcs+=("$a") ;;
    *.o|*.a) objs+=("$a") ;;
    -L*|-l*|-Wl,*|--*) linkflags+=("$a") ;;
    *) : ;;
  esac
done

tmpdir=$(mktemp -d)
compiled=(); ok=0
for s in "\${srcs[@]}"; do
  o="$tmpdir/$(basename "$s" .c).o"
  "$CLANG" "\${BASE[@]}" -c "$s" -o "$o" || ok=1
  compiled+=("$o")
done
[ $ok = 1 ] && exit 1
"$LLD" -flavor gnu --eh-frame-hdr -z noexecstack --allow-shlib-undefined -pie \\
  --dynamic-linker /System/lib/dynlinker.so \\
  --export-dynamic --export-dynamic-symbol=main \\
  -o "$out" "\${objs[@]}" "\${compiled[@]}" \\
  -L"$LIBDIR" -l:libsystem.so "\${linkflags[@]}"
rc=$?
rm -rf "$tmpdir"
exit $rc
`;
  fs.writeFileSync(path.join(WORK, 'fakecc.sh'), text);
  fs.chmodSync(path.join(WORK, 'fakecc.sh'), 0o755);
}

function main() {
  if (!fs.existsSync(path.join(ROOT, 'third_party', 'llvm'))) {
    console.log('zsh: third_party/llvm missing (needed for libsystem headers); skip');
    return;
  }
  syncSource();
  fs.mkdirSync(LIBDIR, { recursive: true });
  fs.mkdirSync(LLD_DIR, { recursive: true });

  const rust = rustLld();
  if (!rust) fail('找不到 rust-lld（用 FORMA_LLD 指定）');
  const lld = path.join(LLD_DIR, LLD_NAME);
  fs.copyFileSync(rust, lld);

  const patched = path.join(ROOT, 'target', 'libsystem.patched.so');
  if (!fs.existsSync(patched)) fail('缺少 target/libsystem.patched.so（先构建 userspace）');
  fs.copyFileSync(patched, path.join(LIBDIR, 'libsystem.so'));

  writeWrapper();

  const bash = findBash();
  if (!bash) fail('找不到 bash（用 FORMA_BASH 指定）');
  const cdWork = `cd ${msys(WORK)} && `;
  const run = (cmd) => sh(bash, ['-lc', cdWork + cmd], { cwd: WORK });

  if (!fs.existsSync(path.join(WORK, 'config.status'))) {
    console.log('zsh: configure --host=x86_64-unknown-none ...');
    run('CC=./fakecc.sh ./configure --host=x86_64-unknown-none ' +
        '--disable-dynamic --disable-gdbm --disable-pcre --disable-cap ' +
        '--without-tcsetpgrp --with-term-lib= >configure.out 2>&1');
  }

  fs.rmSync(path.join(WORK, 'Src', 'zsh'), { force: true });
  console.log('zsh: make ...');
  run(`make -j${process.env.FORMA_ZSH_JOBS || 4} CC=${msys(path.join(WORK, 'fakecc.sh'))} >make.out 2>&1`);
  const bin = path.join(WORK, 'Src', 'zsh');
  if (!fs.existsSync(bin)) fail('make 未生成 Src/zsh（见 target/zsh/make.out）');
  console.log(`zsh: ${bin}`);
}

main();
