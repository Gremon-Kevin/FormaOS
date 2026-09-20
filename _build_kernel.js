const { execSync } = require('child_process');
const cmd = 'rustup run stable-x86_64-pc-windows-gnu cargo build --release --target x86_64-unknown-none.json --features redoxfs -Zbuild-std=core,alloc,compiler_builtins -Zbuild-std-features=compiler-builtins-mem -Zjson-target-spec';
const env = { ...process.env, RUSTC_BOOTSTRAP: '1' };
try {
  execSync(cmd, { stdio: 'inherit', cwd: process.cwd(), env });
  console.log('KERNEL_BUILD_OK');
} catch (e) {
  console.log('KERNEL_BUILD_FAIL');
  process.exit(1);
}
