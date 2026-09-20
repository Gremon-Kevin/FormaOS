const cp = require('child_process');
const env = {
  ...process.env,
  FORMA_RUSTC: 'C:/Users/Kevin Greenall/.rustup/toolchains/nightly-x86_64-pc-windows-gnu/bin/rustc.exe',
  FORMA_CARGO: 'C:/Users/Kevin Greenall/.rustup/toolchains/nightly-x86_64-pc-windows-gnu/bin/cargo.exe',
  RUSTC: 'C:/Users/Kevin Greenall/.rustup/toolchains/nightly-x86_64-pc-windows-gnu/bin/rustc.exe',
  RUSTC_BOOTSTRAP: '1',
  STD_ENV_ARCH: 'x86_64',
  CARGO_TARGET_DIR: 'D:/formasrc/userspace/target',
  CARGO_BUILD_JOBS: '1',
};
const args = [
  'build', '--release',
  '--target', 'D:/formasrc/userspace/x86_64-forma-dynamic.json',
  '-Zbuild-std=core,compiler_builtins,std,panic_abort',
  '-Zbuild-std-features=compiler-builtins-mem',
  '-Zjson-target-spec',
  '-p', 'shmstress',
];
const out = cp.spawnSync(env.FORMA_CARGO, args, { cwd: 'D:/formasrc/userspace', env, encoding: 'utf8' });
console.log('exit', out.status);
const lines = (out.stdout + out.stderr).split('\n');
// print each error block: line + next 8 lines
for (let i = 0; i < lines.length; i++) {
  if (/^error(\[|:)/.test(lines[i])) {
    console.log('----');
    console.log(lines.slice(i, Math.min(i + 9, lines.length)).join('\n'));
  }
}
