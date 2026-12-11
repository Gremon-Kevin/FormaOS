// tools/build_libcxx.js
//
// 构建 FormaOS 的 C++ 运行时 libc++.so（libc++abi + 自写垫片）与
// C++ 回归程序 cxxhello。不依赖 cargo：clang++ 编译，rust-lld 链接。
//
// 用法：node tools/build_libcxx.js
//
// 输入：third_party/llvm（tools/fetch_libcxx.js 落地）
// 输出：
//   userspace/libs/libcxx/target/x86_64-forma/release/libc++.so
//   userspace/target/x86_64-forma/release/cxxhello

'use strict';
const fs = require('fs');
const path = require('path');
const { spawnSync } = require('child_process');

const ROOT = path.join(__dirname, '..');
const LLVM = path.join(ROOT, 'third_party', 'llvm');
const LIBCXX_INC = path.join(LLVM, 'libcxx', 'include');
const ABI_SRC = path.join(LLVM, 'libcxxabi', 'src');
const ABI_INC = path.join(LLVM, 'libcxxabi', 'include');
const CXX_SITE_INC = path.join(ROOT, 'userspace', 'libs', 'libcxx', 'include');
const C_INC = path.join(ROOT, 'userspace', 'libs', 'libsystem', 'c', 'include');
const SHIM_DIR = path.join(ROOT, 'userspace', 'libs', 'libcxx', 'c');
const OUT = path.join(ROOT, 'userspace', 'libs', 'libcxx', 'target');
const OBJ = path.join(OUT, 'obj');
const LIBDIR = path.join(OUT, 'x86_64-forma', 'release');
const LIBSYSTEM_DIR = path.join(ROOT, 'userspace', 'libs', 'libsystem', 'target', 'x86_64-forma', 'release');
const TEST_DIR = path.join(ROOT, 'userspace', 'tests', 'cxxhello');
const TESTS_DIR = path.join(ROOT, 'userspace', 'tests');
const TEST_OUT = path.join(ROOT, 'userspace', 'target', 'x86_64-forma', 'release');

function fail(msg) {
  console.error(msg);
  process.exit(1);
}

function findOnPath(name) {
  const r = spawnSync('where', [name], { encoding: 'utf8' });
  if (r.status !== 0) return null;
  return r.stdout.split(/\r?\n/).map(s => s.trim()).find(Boolean) || null;
}

function run(cmd, args, label) {
  const r = spawnSync(cmd, args, { stdio: 'inherit' });
  if (r.status !== 0) fail(`${label || cmd} failed (${r.status})`);
}

const clangxx = process.env.FORMA_CLANGXX || findOnPath('clang++') || findOnPath('clang');
if (!clangxx) fail('找不到 clang++（用 FORMA_CLANGXX 指定）');

function hostTriple() {
  const r = spawnSync(process.env.FORMA_RUSTC || 'rustc', ['-vV'], { encoding: 'utf8' });
  const m = r.status === 0 && /host:\s*(\S+)/.exec(r.stdout);
  if (m) return m[1];
  return process.platform === 'win32' ? 'x86_64-pc-windows-gnu' : 'x86_64-unknown-linux-gnu';
}

function rustLld() {
  if (process.env.FORMA_LLD) return process.env.FORMA_LLD;
  const host = hostTriple();
  const toolchain = process.env.FORMA_RUSTUP_TOOLCHAIN
    || (process.platform === 'win32' ? `nightly-${host.replace(/-msvc$/, '-gnu')}` : 'nightly');
  const sysroot = spawnSync('rustup', ['run', toolchain, 'rustc', '--print', 'sysroot'], { encoding: 'utf8' });
  if (sysroot.status !== 0) fail('rustup run ... rustc --print sysroot 失败');
  const name = process.platform === 'win32' ? 'rust-lld.exe' : 'rust-lld';
  const lld = path.join(sysroot.stdout.trim(), 'lib', 'rustlib', host, 'bin', name);
  if (!fs.existsSync(lld)) fail(`找不到 rust-lld: ${lld}（用 FORMA_LLD 指定）`);
  return lld;
}

// msys 的 clang 返回 Unix 风格路径，直接 path.join 会变成盘符相对路径；
// 能找到就追加（提供 stddef/stdarg 等内建头），找不到也没关系——我们
// 自己的 c/include 已覆盖所需头。
const resourceInclude = (() => {
  const r = spawnSync(clangxx, ['-print-resource-dir'], { encoding: 'utf8' });
  if (r.status !== 0) return null;
  const dir = path.join(r.stdout.trim(), 'include');
  return fs.existsSync(dir) ? dir : null;
})();

const CXX_FLAGS = [
  '--target=x86_64-unknown-none',
  '-fPIC',
  '-fexceptions',
  '-frtti',
  '-fno-stack-protector',
  '-fno-omit-frame-pointer',
  '-O2',
  // libc++abi 21 用到了 constinit（C++20）；同时它的 cxa_handlers.h 还引用
  // C++17 移除的 std::unexpected_handler，需要显式打开兼容宏。
  // libc++ 21 的库实现（std::expected/print 等）要求 C++23 头文件可见性。
  '-std=c++23',
  '-D_LIBCPP_ENABLE_CXX17_REMOVED_UNEXPECTED_FUNCTIONS=1',
  '-nostdinc',
  '-nostdinc++',
  '-D_LIBCPP_HAS_NO_CONFIG_SITE',
  // 没有并行后端：PSTL 用 serial 参考实现（纯头文件）。
  '-D_LIBCPP_PSTL_BACKEND_SERIAL=1',
  // 目标平台不在 libc++ 内置的 rune 表平台列表里：用 libc++ 自带的默认
  // ctype 位表（_LIBCPP_PROVIDES_DEFAULT_RUNE_TABLE 分支）。
  '-D_LIBCPP_PROVIDES_DEFAULT_RUNE_TABLE=1',
  // libc++abi 源文件之间的引号包含（abort_message.h 等），以及
  // 它从 libc++ 复用的 "include/atomic_support.h" / "include/refstring.h"。
  '-I', ABI_SRC,
  '-I', path.join(LLVM, 'libcxx', 'src'),
  '-I', path.join(LLVM, 'libcxx', 'src', 'filesystem'),
  '-I', path.join(LLVM, 'libcxx', 'src', 'ryu'),
  // experimental（std::chrono 的 tzdb）源码用 "include/tzdb/..." 引用私有头。
  '-I', path.join(LLVM, 'libcxx', 'src', 'experimental'),
  // charconv 浮点路径复用 llvm-libc 的 __support（FPBits/BigInt/str_to_float）。
  // libc-shim 必须排在 libc 之前：它覆盖 Linux 专有的 hdr/errno_macros.h。
  '-I', path.join(ROOT, 'userspace', 'libs', 'libcxx', 'libc-shim'),
  '-I', path.join(LLVM, 'libc'),
  // 目标配置必须排在 libc++ 头之前（<__config_site> 查找）。
  '-isystem', CXX_SITE_INC,
  '-isystem', LIBCXX_INC,
  '-isystem', ABI_INC,
  '-isystem', path.join(LLVM, 'libunwind', 'include'),
  '-isystem', C_INC,
  ...(resourceInclude ? ['-isystem', resourceInclude] : []),
];

function compile(src, obj, extra = []) {
  run(clangxx, [...CXX_FLAGS, ...extra, '-c', src, '-o', obj], `compile ${path.basename(src)}`);
}

function link(args, label) {
  run(rustLld(), ['-flavor', 'gnu', ...args], label);
}

function main() {
  if (!fs.existsSync(LIBCXX_INC)) fail('缺少 third_party/llvm/libcxx/include，先运行 node tools/fetch_libcxx.js');
  if (!fs.existsSync(path.join(LIBSYSTEM_DIR, 'libsystem.so'))) {
    fail(`缺少 libsystem.so：${LIBSYSTEM_DIR}（先构建 userspace）`);
  }
  fs.mkdirSync(OBJ, { recursive: true });
  fs.mkdirSync(LIBDIR, { recursive: true });
  fs.mkdirSync(TEST_OUT, { recursive: true });

  // cxa_demangle.cpp 之前因为依赖 <cstdio>/<cstdlib> 被跳过（P1/P2 之前
  // 没有 stdio）。P1/P2 落地后启用真实实现，垫片里的占位已删除。
  const SKIP = new Set();
  // libc++ 的实现源码：P5a 只编了 libc++abi；P5b/P5c/P5d 需要把
  // libcxx/src 一并编进 libc++.so（容器/算法/string/iostream/thread/
  // filesystem 的实现都在这里）。new.cpp/new_helpers.cpp 不取：operator
  // new/delete 已由 libc++abi 的 stdlib_new_delete.cpp 提供。
  const CXX_SRC = path.join(LLVM, 'libcxx', 'src');
  const CXX_SKIP = new Set([
    // operator new/delete 已由 libc++abi 的 stdlib_new_delete.cpp 提供；
    // new_helpers.cpp 仍然需要（它定义 std::__throw_bad_alloc() 与 nothrow）。
    'new.cpp',
  ]);
  const SKIP_DIRS = new Set(['pstl', 'support']);
  const cxxSources = [
    ...fs.readdirSync(CXX_SRC)
      .filter(f => f.endsWith('.cpp') && !CXX_SKIP.has(f))
      .sort()
      .map(f => path.join(CXX_SRC, f)),
    // experimental：std::chrono 的 IANA 时区数据库（tzdb/time_zone/zoned_time）。
    // 上游仍标“实验”，但 API 是 C++20 标准的一部分；开启后才是完整 libc++。
    ...['filesystem', 'ryu', 'experimental'].flatMap(dir =>
      fs.readdirSync(path.join(CXX_SRC, dir))
        .filter(f => f.endsWith('.cpp'))
        .sort()
        .map(f => path.join(CXX_SRC, dir, f)),
    ),
  ];
  void SKIP_DIRS;
  const sources = [
    ...fs.readdirSync(ABI_SRC).filter(f => f.endsWith('.cpp') && !SKIP.has(f)).sort().map(f => path.join(ABI_SRC, f)),
    ...fs.readdirSync(SHIM_DIR).filter(f => f.endsWith('.cpp')).sort().map(f => path.join(SHIM_DIR, f)),
    ...cxxSources,
  ];
  if (sources.length === 0) fail('没有 C++ 源文件');

  const objects = [];
  for (const src of sources) {
    const obj = path.join(OBJ, path.basename(src, '.cpp') + '.o');
    const isLibcxxSrc = src.startsWith(CXX_SRC + path.sep);
    const extra = isLibcxxSrc
      ? ['-D_LIBCPP_BUILDING_LIBRARY', '-DLIBCXX_BUILDING_LIBCXXABI']
      : [];
    // tzdb.cpp 的 __libcpp_tzdb_directory() 只在 __linux__ 下给出路径，其他
    // 平台直接 #error。单文件打开该宏即可；它返回 /usr/share/zoneinfo，
    // 由内核 VFS 映射到镜像内真实的 /System/share/zoneinfo（不造 /usr 树）。
    if (path.basename(src) === 'tzdb.cpp') extra.push('-D__linux__');
    compile(src, obj, extra);
    objects.push(obj);
  }

  const so = path.join(LIBDIR, 'libc++.so');
  const map = path.join(SHIM_DIR, '..', 'libc++.map');
  link([
    '-shared',
    '--eh-frame-hdr',
    '-z', 'noexecstack',
    '--allow-shlib-undefined',
    `--version-script=${map}`,
    '-o', so,
    ...objects,
    '-L', LIBSYSTEM_DIR,
    '-l:libsystem.so',
  ], 'link libc++.so');
  console.log(`libc++: ${so}`);

  const testSrc = path.join(TEST_DIR, 'main.cpp');
  if (fs.existsSync(testSrc)) {
    const testObj = path.join(OBJ, 'cxxhello-main.o');
    compile(testSrc, testObj);
    const exe = path.join(TEST_OUT, 'cxxhello');
    link([
      '-pie',
      '--eh-frame-hdr',
      '-z', 'noexecstack',
      '--allow-shlib-undefined',
      // libsystem.so 的 __std_trampoline 通过动态符号表调用 main，
      // 因此可执行文件必须导出自己的符号。
      '--export-dynamic',
      '--export-dynamic-symbol=main',
      '--dynamic-linker', '/System/lib/dynlinker.so',
      '-o', exe,
      testObj,
      '-L', LIBDIR,
      '-l:libc++.so',
      '-L', LIBSYSTEM_DIR,
      '-l:libsystem.so',
    ], 'link cxxhello');
    console.log(`cxxhello: ${exe}`);
  }

  // 其余 C++ 回归程序：目录名即产物名（userspace/tests/cxx*/main.cpp）。
  for (const name of ['cxxstltest', 'cxxiotest', 'cxxtest']) {
    const src = path.join(TESTS_DIR, name, 'main.cpp');
    if (!fs.existsSync(src)) continue;
    const obj = path.join(OBJ, `${name}-main.o`);
    compile(src, obj);
    const exe = path.join(TEST_OUT, name);
    link([
      '-pie',
      '--eh-frame-hdr',
      '-z', 'noexecstack',
      '--allow-shlib-undefined',
      '--export-dynamic',
      '--export-dynamic-symbol=main',
      '--dynamic-linker', '/System/lib/dynlinker.so',
      '-o', exe,
      obj,
      '-L', LIBDIR,
      '-l:libc++.so',
      '-L', LIBSYSTEM_DIR,
      '-l:libsystem.so',
    ], `link ${name}`);
    console.log(`${name}: ${exe}`);
  }
}

main();
