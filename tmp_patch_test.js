const cp = require('child_process');
const args = ['run', 'stable-x86_64-pc-windows-gnu', 'cargo', 'build', '--release',
  '--target', 'x86_64-forma-dynamic.json',
  '-Zbuild-std=core,compiler_builtins,std,panic_abort',
  '-Zbuild-std-features=compiler-builtins-mem', '-Zjson-target-spec',
  '--config', `patch.crates-io.libc.path='D:/formasrc/userspace/libc'`,
  '-p', 'hello'];
try {
  cp.execFileSync('rustup', args, { stdio: 'inherit', cwd: 'userspace', env: { ...process.env, RUSTC_BOOTSTRAP: '1' } });
} catch (e) { console.log('BUILD FAILED'); }
