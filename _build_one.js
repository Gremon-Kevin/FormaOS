// Build a single forma_std user program (nightly + build-std + userspace/target)
const { spawnSync } = require('child_process');
const fs = require('fs');
const path = require('path');

const ROOT = 'D:/formasrc';
const BIN = process.argv[2] || 'keybdmgr';
const NIGHTLY = 'C:/Users/Kevin Greenall/.rustup/toolchains/nightly-x86_64-pc-windows-gnu/bin';
const cargo = path.join(NIGHTLY, 'cargo.exe');
const rustc = path.join(NIGHTLY, 'rustc.exe');

const env = {
  ...process.env,
  RUSTC_BOOTSTRAP: '1',
  RUSTC: path.join(NIGHTLY, 'rustc.exe'),
  STD_ENV_ARCH: 'x86_64',
  CARGO_TARGET_DIR: path.join(ROOT, 'userspace', 'target'),
  FORMA_SYSTEM_LIB_DIR: path.join(ROOT, 'userspace', 'libsystem', 'target', 'x86_64-forma-dynamic', 'release', 'deps'),
  FORMA_LIBC_DIR: path.join(ROOT, 'userspace', 'libc', 'target', 'x86_64-forma-dynamic', 'release', 'deps'),
  RUSTFLAGS: '--cfg curve25519_dalek_backend="serial" --cfg curve25519_dalek_bits="64" --cfg feature="precomputed-tables" --cfg f16_enabled --cfg backtrace_in_libstd -C link-arg=-pie -Z force-unstable-if-unmarked',
};

const manifest = path.join(ROOT, 'userspace', BIN, 'Cargo.toml');
if (!fs.existsSync(manifest)) { console.error('no manifest: ' + manifest); process.exit(1); }

const targetSpec = path.join(ROOT, 'userspace', 'x86_64-forma-dynamic.json');
const args = ['build', '--release', '--target', targetSpec, '-Zjson-target-spec', '-Zbuild-std=core,compiler_builtins,std,panic_abort', '-Zbuild-std-features=compiler-builtins-mem', '--manifest-path', manifest];
try {
  const r = spawnSync(cargo, args, { env, stdio: ['ignore', 'pipe', 'pipe'] });
  const out = (r.stdout ? r.stdout.toString() : '') + (r.stderr ? r.stderr.toString() : '');
  const lines = out.split('\n').filter(l => l.trim());
  console.log(lines.slice(-12).join('\n'));
  if (r.status !== 0) { console.error('BUILD_FAIL ' + BIN); process.exit(1); }
  console.log('BUILD_OK ' + BIN);
} catch (e) {
  console.error(e.message);
  console.error('BUILD_FAIL ' + BIN);
  process.exit(1);
}
