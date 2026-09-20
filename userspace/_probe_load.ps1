$ErrorActionPreference = 'Continue'
$rustc = 'C:\Users\Kevin Greenall\.rustup\toolchains\nightly-x86_64-pc-windows-gnu\bin\rustc.exe'
$tgt = 'D:\formasrc\userspace\x86_64-forma-dynamic.json'
$b = 'D:\formasrc\userspace\target\x86_64-forma-dynamic\release\build'
$crates = @(
  'alloc\54a527b419b2dd65','cfg-if\9e48d391ee39d865','compiler_builtins\604983ff1a721e18',
  'core\816425d2a18c740f','hashbrown\4f8b06358c4fcd0a','libc\b2a8000197229c94',
  'libc\f5d965c88cdd9f14','panic_abort\753b3e330627f699','panic_unwind\39aa548801ece755',
  'proc_macro\d40722a4895c5f57','rustc-demangle\504516b0d768b7de','rustc-literal-escaper\52a877e3a3b85ae9',
  'rustc-std-workspace-alloc\8c250887a8e93f28','rustc-std-workspace-core\8817503695c9b1f3',
  'std\0556b12a03b0e478','std_detect\0b230aec6cf15949','unwind\aa6190dec8c969fd'
)
$args = @('D:\formasrc\userspace\_stdload.rs','--crate-type','lib','--edition=2021','--target',$tgt,'-Zunstable-options','--emit=metadata')
foreach ($c in $crates) { $args += '-L'; $args += ('dependency=' + $b + '\' + $c + '\out') }
$args += @(
  '--extern',('std=' + $b + '\std\0556b12a03b0e478\out\libstd-0556b12a03b0e478.rlib'),
  '--extern',('std=' + $b + '\std\0556b12a03b0e478\out\libstd-0556b12a03b0e478.rmeta'),
  '--extern',('core=' + $b + '\core\816425d2a18c740f\out\libcore-816425d2a18c740f.rlib'),
  '--extern',('core=' + $b + '\core\816425d2a18c740f\out\libcore-816425d2a18c740f.rmeta'),
  '--extern',('alloc=' + $b + '\alloc\54a527b419b2dd65\out\liballoc-54a527b419b2dd65.rlib'),
  '--extern',('alloc=' + $b + '\alloc\54a527b419b2dd65\out\liballoc-54a527b419b2dd65.rmeta'),
  '--extern',('compiler_builtins=' + $b + '\compiler_builtins\604983ff1a721e18\out\libcompiler_builtins-604983ff1a721e18.rlib'),
  '--extern',('compiler_builtins=' + $b + '\compiler_builtins\604983ff1a721e18\out\libcompiler_builtins-604983ff1a721e18.rmeta')
)
Write-Output ('CMD: ' + ($args -join ' '))
& $rustc @args 2>&1 | Select-Object -First 30
Write-Output ('EXIT=' + $LASTEXITCODE)
