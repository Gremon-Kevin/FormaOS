const { spawnSync } = require('child_process');
const path = require('path');
const ROOT = 'D:/formasrc';
const USER = path.join(ROOT, 'userspace');
const TGT = path.join(USER, 'x86_64-forma-dynamic.json');
const cargo = 'C:/Users/Kevin Greenall/.rustup/toolchains/nightly-x86_64-pc-windows-gnu/bin/cargo.exe';
const rustc = 'C:/Users/Kevin Greenall/.rustup/toolchains/nightly-x86_64-pc-windows-gnu/bin/rustc.exe';
const pkgs = process.argv.slice(2);
if (pkgs.length === 0) { console.log('usage: node build-one.js pkg [pkg...]'); process.exit(1); }
const args = [
  'build', '--release', '--target', TGT,
  '-Zbuild-std=core,compiler_builtins,std,panic_abort',
  '-Zbuild-std-features=compiler-builtins-mem',
  '-Zjson-target-spec',
  '-vv',
  '--config', 'patch.crates-io.libc.path="D:/formasrc/userspace/libc"',
  '--config', 'patch.crates-io.rustix.path="D:/formasrc/third_party/rustix"',
  '--config', 'patch.crates-io.nix.path="D:/formasrc/third_party/nix"',
  '--config', 'patch.crates-io.getrandom.path="D:/formasrc/third_party/getrandom-0.4.3"',
];
for (const p of pkgs) args.push('-p', p);
const env = {
  ...process.env,
  RUSTC_BOOTSTRAP: '1',
  RUSTC: rustc,
  FORMA_RUSTC: rustc,
  FORMA_CARGO: cargo,
  STD_ENV_ARCH: 'x86_64',
  CARGO_BUILD_JOBS: '1',
  CARGO_TARGET_DIR: path.join(ROOT, 'userspace', 'target'),
  RUSTFLAGS: '--cfg curve25519_dalek_backend="serial" --cfg curve25519_dalek_bits="64" --cfg feature="precomputed-tables" --cfg f16_enabled --cfg backtrace_in_libstd -C link-arg=-pie -Z force-unstable-if-unmarked',
};
const r = spawnSync(cargo, args, { cwd: USER, env, stdio: 'inherit', shell: false });
console.log('exit=' + r.status);
process.exit(r.status === null ? 1 : r.status);
