const { execSync } = require('child_process');
const path = require('path');
const ROOT = 'D:/formasrc';
const NIGHTLY = 'C:/Users/Kevin Greenall/.rustup/toolchains/nightly-x86_64-pc-windows-gnu/bin';
const cargo = path.join(NIGHTLY, 'cargo.exe');
const env = {
  ...process.env,
  RUSTC_BOOTSTRAP: '1',
  RUSTC: path.join(NIGHTLY, 'rustc.exe'),
  STD_ENV_ARCH: 'x86_64',
  CARGO_TARGET_DIR: path.join(ROOT, 'userspace', 'libc', 'target'),
  RUSTFLAGS: '--cfg f16_enabled --cfg backtrace_in_libstd -C link-arg=-pie -Z force-unstable-if-unmarked',
  CARGO_BUILD_JOBS: '1',
};
const args = ['build', '--release', '--target', path.join(ROOT, 'userspace', 'x86_64-forma-dynamic.json'),
  '-Zbuild-std=core,compiler_builtins,std,panic_abort',
  '-Zbuild-std-features=compiler-builtins-mem',
  '-Zjson-target-spec',
  '--manifest-path', path.join(ROOT, 'userspace', 'libc', 'Cargo.toml')];
try {
  execSync('"' + cargo + '" ' + args.map(a => JSON.stringify(a)).join(' '), { stdio: 'inherit', cwd: path.join(ROOT, 'userspace', 'libc'), env, shell: 'cmd.exe' });
  console.log('LIBC_BUILD_OK');
} catch (e) { console.log('LIBC_BUILD_FAIL'); process.exit(1); }
